//! Phase 3 CLI — Wave 3 end-to-end tests.
//!
//! Everything here drives the **real compiled binary** (`CARGO_BIN_EXE_olor`):
//! no storage API is called, so the tests prove the assembled command surface —
//! typed argument parsing, the frozen `command` ids, the exit-code mapping, one
//! JSON document per invocation and an always-empty stderr.
//!
//! The cases are the Phase 3 invariants that only a process boundary can prove:
//!
//! * **concurrency** — 7 concurrent `stage claim` OS processes on one eligible
//!   stage must elect exactly one winner (invariant #1), and a concurrent
//!   `stage transfer` / `stage submit` must produce exactly one atomic winner
//!   while fencing the previous holder for good (invariant #5);
//! * **wall clock** — a real short lease expires, the stage becomes `stale`,
//!   `renew`/`submit`/`claim` refuse, and only an explicit
//!   `recover`/`release`/`transfer` frees the stage (invariant #6);
//! * **the graph** — optional predecessors block through edges, submission
//!   never implies acceptance, a rejection preserves its attempt, an active
//!   attempt freezes the definition, and closure invalidates open claims while
//!   preserving `pending_review` history (invariants #7, #8, #9, #11);
//! * **the simple task** — two commands from nothing to a completed task
//!   (invariant #14), both replayable byte for byte;
//! * **usage** — every malformed invocation is `usage`/exit 2 *before* any
//!   database is created.
//!
//! Every case owns a temporary directory: state, HOME and the SQLite file are
//! private to the test, so nothing ever reads or writes a real user state dir.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command as Process, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::sleep;
use std::time::Duration;

use olorin::ids::{ClaimId, StageId, TaskId};
use rusqlite::Connection;
use serde_json::{Value, json};

/// Environment variables that could leak the developer's real state, HOME or
/// Git repository into a test process.
const ISOLATED_ENV: [&str; 12] = [
    "XDG_STATE_HOME",
    "HOME",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "OLOR_ACTOR",
    "OLOR_SESSION",
    "OLOR_HARNESS",
];

/// Short lease used by the wall-clock test; the sleep beside it must be longer
/// than this even on a loaded machine.
const SHORT_LEASE_MS: i64 = 40;
const STALE_SLEEP: Duration = Duration::from_millis(400);

static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let unique = NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "olorin-phase3-cli-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        for directory in ["state", "home", "scratch"] {
            fs::create_dir_all(root.join(directory)).expect("sandbox directory");
        }
        Self { root }
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    /// The default state database path this sandbox resolves to.
    fn db_path(&self) -> PathBuf {
        self.state_dir().join("olorin").join("olorin.sqlite3")
    }

    fn scratch(&self) -> PathBuf {
        self.root.join("scratch")
    }

    /// One isolated `olor` invocation, with `--db-path` pinned explicitly so a
    /// stray environment can never redirect the test at a real database.
    fn command(&self, db: &Path, args: &[&str]) -> Process {
        let mut command = Process::new(env!("CARGO_BIN_EXE_olor"));
        command.args(args);
        for key in ISOLATED_ENV {
            command.env_remove(key);
        }
        command.env("XDG_STATE_HOME", self.state_dir());
        command.env("HOME", self.root.join("home"));
        command.env("OLOR_ACTOR", "test-agent");
        command.env("OLOR_SESSION", "test-session");
        command.env("OLOR_HARNESS", "test-harness");
        command.arg("--db-path").arg(db);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_on(&self.db_path(), args)
    }

    fn run_on(&self, db: &Path, args: &[&str]) -> Run {
        Run::new(
            self.command(db, args)
                .output()
                .expect("spawn the olor binary"),
        )
    }

    /// `stage submit` with `--outcome`, forwarding any extra flags
    /// (`--self-accept`, `--complete-task`, `--reason`).
    fn submit(
        &self,
        stage: &str,
        fence: Fence<'_>,
        outcome: &str,
        extra: &[&str],
        actor: &str,
        key: &str,
    ) -> Run {
        let generation = fence.generation.to_string();
        let mut args = vec![
            "stage",
            "submit",
            stage,
            "--claim-id",
            fence.claim,
            "--generation",
            generation.as_str(),
            "--outcome",
            outcome,
        ];
        args.extend_from_slice(extra);
        if outcome == "succeeded" && !extra.contains(&"--no-evidence") {
            args.push("--no-evidence");
            if !extra.contains(&"--reason") {
                args.extend_from_slice(&["--reason", "legacy test fixture has no evidence"]);
            }
        }
        args.extend_from_slice(&["--actor", actor, "--idempotency-key", key]);
        self.run(&args)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A claim identity: the `(claim_id, generation)` pair that fences a submit.
#[derive(Debug, Clone, Copy)]
struct Fence<'a> {
    claim: &'a str,
    generation: i64,
}

/// One finished invocation.
#[derive(Debug)]
struct Run {
    exit: i32,
    stdout: String,
}

impl Run {
    fn new(output: Output) -> Self {
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(stderr.is_empty(), "stderr must stay empty, got: {stderr}");
        Self {
            exit: output.status.code().expect("olor exits with a status code"),
            stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        }
    }

    fn from_child(child: Child) -> Self {
        Self::new(child.wait_with_output().expect("wait for the olor binary"))
    }

    fn json(&self) -> Value {
        let mut lines = self.stdout.lines();
        let first = lines
            .next()
            .unwrap_or_else(|| panic!("no JSON on stdout (exit {})", self.exit));
        assert!(
            lines.next().is_none(),
            "stdout must hold exactly one document: {:?}",
            self.stdout
        );
        serde_json::from_str(first)
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {first}"))
    }

    /// Assert success and return `result`.
    fn ok(&self) -> Value {
        assert_eq!(
            self.exit, 0,
            "expected success, got exit {}: {}",
            self.exit, self.stdout
        );
        let document = self.json();
        assert_eq!(document["ok"], json!(true), "{}", self.stdout);
        document["result"].clone()
    }

    /// Assert a failure class and return `error`.
    fn failure(&self, exit: i32, code: &str) -> Value {
        assert_eq!(
            self.exit, exit,
            "expected exit {exit}, got {}: {}",
            self.exit, self.stdout
        );
        let document = self.json();
        assert_eq!(document["ok"], json!(false), "{}", self.stdout);
        assert_eq!(document["error"]["code"], json!(code), "{}", self.stdout);
        document["error"].clone()
    }

    /// Assert a failure class **and** its stable `details.reason` code.
    fn failure_reason(&self, exit: i32, code: &str, reason: &str) -> Value {
        let error = self.failure(exit, code);
        assert_eq!(error["details"]["reason"], json!(reason), "{}", self.stdout);
        error
    }
}

// ---------------------------------------------------------------------------
// Seeding and assertions
// ---------------------------------------------------------------------------

/// One registered repository plus one work item: the Phase 2 chain a task needs.
fn seed_work_item(sandbox: &Sandbox) -> String {
    let repository = sandbox.root.join("repository");
    fs::create_dir_all(&repository).expect("repository directory");
    let output = Process::new("git")
        .args(["init", "--quiet"])
        .current_dir(&repository)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .expect("git is required for the CLI tests");
    assert!(output.status.success(), "git init failed");

    let path = repository.to_str().expect("test paths are UTF-8");
    sandbox
        .run(&[
            "repo",
            "register",
            "--idempotency-key",
            "register-1",
            "--actor",
            "owner-1",
            "--path",
            path,
        ])
        .ok();
    sandbox
        .run(&[
            "work",
            "create",
            "--idempotency-key",
            "work-1",
            "--actor",
            "owner-1",
            "--title",
            "Phase 3 execution",
        ])
        .ok()["work_item"]["id"]
        .as_str()
        .expect("work item id")
        .to_owned()
}

fn create_task(sandbox: &Sandbox, work: &str, title: &str, key: &str) -> (String, i64) {
    let result = sandbox
        .run(&[
            "task",
            "create",
            "--idempotency-key",
            key,
            "--actor",
            "owner-1",
            "--work",
            work,
            "--title",
            title,
        ])
        .ok();
    (
        result["task"]["id"].as_str().expect("task id").to_owned(),
        result["task"]["version"].as_i64().expect("task version"),
    )
}

/// Add one stage and return `(stage id, task version after the edit)`.
fn add_stage(
    sandbox: &Sandbox,
    task: &str,
    title: &str,
    required: bool,
    expected_task_version: i64,
    key: &str,
) -> (String, i64) {
    let flag = if required { "--required" } else { "--optional" };
    let result = sandbox
        .run(&[
            "stage",
            "add",
            "--task",
            task,
            "--title",
            title,
            flag,
            "--expected-task-version",
            &expected_task_version.to_string(),
            "--idempotency-key",
            key,
            "--actor",
            "owner-1",
        ])
        .ok();
    (
        result["stage"]["id"].as_str().expect("stage id").to_owned(),
        result["task_version"]
            .as_i64()
            .expect("task version after add"),
    )
}

/// Record `stage depends on predecessor` and return the new task version.
fn add_edge(
    sandbox: &Sandbox,
    stage: &str,
    on: &str,
    expected_task_version: i64,
    key: &str,
) -> i64 {
    let result = sandbox
        .run(&[
            "stage",
            "depends",
            "add",
            stage,
            "--on",
            on,
            "--expected-task-version",
            &expected_task_version.to_string(),
            "--idempotency-key",
            key,
            "--actor",
            "owner-1",
        ])
        .ok();
    result["task"]["version"]
        .as_i64()
        .expect("task version after edge")
}

fn claim(sandbox: &Sandbox, stage: &str, actor: &str, key: &str, lease_ms: Option<i64>) -> Value {
    let mut args = vec![
        "stage",
        "claim",
        stage,
        "--actor",
        actor,
        "--idempotency-key",
        key,
    ];
    let lease = lease_ms.map(|value| value.to_string());
    if let Some(lease) = lease.as_deref() {
        args.push("--lease-ms");
        args.push(lease);
    }
    sandbox.run(&args).ok()
}

/// Submit with `--outcome`, forwarding any extra flags (`--self-accept`, ...).
fn schema_v5_row_counts(path: &Path) -> Vec<(String, i64)> {
    let connection = Connection::open(path).expect("open schema-v5 fixture");
    [
        "repositories",
        "repository_remotes",
        "worktrees",
        "idempotency_keys",
        "work_items",
        "work_item_repositories",
        "tasks",
        "task_editors",
        "stages",
        "stage_dependencies",
        "task_closures",
        "stage_assignments",
        "stage_supersessions",
        "attempts",
        "claims",
        "findings",
        "evidence",
        "external_refs",
        "worktree_work_item_bindings",
        "stage_deferrals",
        "task_deferrals",
    ]
    .iter()
    .map(|table| {
        let count = connection
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .expect("count fixture rows");
        ((*table).to_owned(), count)
    })
    .collect()
}

fn show_stage(sandbox: &Sandbox, stage: &str) -> Value {
    sandbox.run(&["stage", "show", stage]).ok()
}

fn show_task(sandbox: &Sandbox, task: &str) -> Value {
    sandbox.run(&["task", "show", task]).ok()
}

/// The derived execution state of one stage inside a `task show` payload.
fn stage_state(detail: &Value, stage: &str) -> Value {
    detail["stage_states"]
        .as_array()
        .expect("stage states")
        .iter()
        .find(|state| state["stage_id"] == json!(stage))
        .unwrap_or_else(|| panic!("stage {stage} missing from {detail}"))["state"]
        .clone()
}

fn id_of(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing id at {pointer} in {value}"))
        .to_owned()
}

// ---------------------------------------------------------------------------
// Invariant #1 — one claimant per stage
// ---------------------------------------------------------------------------

#[test]
fn concurrent_claims_elect_exactly_one_winner() {
    let sandbox = Sandbox::new("claim-race");
    let work = seed_work_item(&sandbox);
    let (task, mut version) = create_task(&sandbox, &work, "Race the claim", "task-race");

    // Three independent required stages: one genuine race per round.
    let mut stages = Vec::new();
    for round in 0..3 {
        let (stage, next) = add_stage(
            &sandbox,
            &task,
            &format!("round {round}"),
            true,
            version,
            &format!("add-round-{round}"),
        );
        stages.push(stage);
        version = next;
    }

    for (round, stage) in stages.iter().enumerate() {
        // Build every command first, then spawn the whole field at once, so the
        // processes really contend instead of arriving one by one.
        let commands: Vec<Process> = (0..7)
            .map(|racer| {
                let actor = format!("racer-{racer}");
                let key = format!("claim-{round}-{racer}");
                sandbox.command(
                    &sandbox.db_path(),
                    &[
                        "stage",
                        "claim",
                        stage,
                        "--actor",
                        &actor,
                        "--idempotency-key",
                        &key,
                    ],
                )
            })
            .collect();
        let runs: Vec<Run> = commands
            .into_iter()
            .map(|mut command| Run::from_child(command.spawn().expect("spawn a racer")))
            .collect();

        let winners: Vec<&Run> = runs.iter().filter(|run| run.exit == 0).collect();
        assert_eq!(
            winners.len(),
            1,
            "round {round} must elect exactly one claimant: {:?}",
            runs.iter()
                .map(|run| (run.exit, run.json()))
                .collect::<Vec<_>>()
        );

        let winner = winners[0].ok();
        assert_eq!(winner["claim"]["generation"], json!(1));
        assert_eq!(winner["claim"]["status"]["state"], json!("active"));
        assert_eq!(winner["attempt"]["attempt_number"], json!(1));
        assert_eq!(winner["attempt"]["state"]["lifecycle"], json!("active"));

        for loser in runs.iter().filter(|run| run.exit != 0) {
            assert_eq!(loser.json()["command"], json!("stage.claim"));
            loser.failure_reason(4, "conflict", "stage_already_claimed");
        }

        // One open claim, one attempt: nothing was half-written by a loser.
        let shown = show_stage(&sandbox, stage);
        assert_eq!(shown["state"], json!("claimed"));
        assert_eq!(shown["open_claim"]["generation"], json!(1));
        assert_eq!(shown["open_claim"]["status"]["state"], json!("active"));
        assert_eq!(
            shown["attempts"].as_array().expect("attempts").len(),
            1,
            "a losing claim must never write an attempt"
        );
    }
}

// ---------------------------------------------------------------------------
// Invariant #5 — fencing across transfer and submit
// ---------------------------------------------------------------------------

#[test]
fn transfer_fences_the_previous_holder_and_the_race_has_one_winner() {
    let sandbox = Sandbox::new("transfer-fence");
    let work = seed_work_item(&sandbox);
    let (task, mut version) = create_task(&sandbox, &work, "Hand over the claim", "task-fence");
    let (handover, next) = add_stage(&sandbox, &task, "handover", true, version, "add-handover");
    version = next;
    let (contested, _) = add_stage(&sandbox, &task, "contested", true, version, "add-contested");
    // --- Deterministic handover: the old identity is fenced from then on. ---
    let first = claim(&sandbox, &handover, "holder-a", "claim-handover", None);
    let first_claim = id_of(&first, "/claim/id");
    let transferred = sandbox
        .run(&[
            "stage",
            "transfer",
            &handover,
            "--claim-id",
            &first_claim,
            "--generation",
            "1",
            "--to",
            "holder-b",
            "--reason",
            "handover",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "transfer-handover",
        ])
        .ok();
    assert_eq!(
        transferred["previous_claim"]["status"]["end_reason"],
        json!("transferred")
    );
    assert_eq!(
        transferred["previous_attempt"]["state"]["interruption_reason"],
        json!("claim_transferred")
    );
    assert_eq!(transferred["claim"]["generation"], json!(2));
    assert_eq!(transferred["claim"]["holder"]["actor"], json!("holder-b"));
    assert_eq!(transferred["attempt"]["attempt_number"], json!(2));
    assert_eq!(
        transferred["attempt"]["state"]["lifecycle"],
        json!("active")
    );

    // The previous holder's late verbs are fenced, not silently accepted.
    let late_submit = [
        "stage",
        "submit",
        &handover,
        "--claim-id",
        &first_claim,
        "--generation",
        "1",
        "--outcome",
        "succeeded",
        "--actor",
        "holder-a",
        "--idempotency-key",
        "late-submit-handover",
    ];
    sandbox
        .run(&late_submit)
        .failure_reason(4, "conflict", "claim_fenced");
    let late_renew = [
        "stage",
        "renew",
        &handover,
        "--claim-id",
        &first_claim,
        "--generation",
        "1",
        "--actor",
        "holder-a",
        "--idempotency-key",
        "late-renew-handover",
    ];
    sandbox
        .run(&late_renew)
        .failure_reason(4, "conflict", "claim_fenced");

    let shown = show_stage(&sandbox, &handover);
    let attempts = shown["attempts"].as_array().expect("attempts");
    assert_eq!(attempts.len(), 2, "the fenced submit added no attempt");
    assert_eq!(attempts[0]["state"]["lifecycle"], json!("interrupted"));
    assert_eq!(attempts[1]["state"]["lifecycle"], json!("active"));
    assert_eq!(attempts[1]["executor"]["actor"], json!("holder-b"));

    // The new holder owns the only working identity.
    let submitted = sandbox.submit(
        &handover,
        Fence {
            claim: &id_of(&transferred, "/claim/id"),
            generation: 2,
        },
        "succeeded",
        &[],
        "holder-b",
        "submit-handover",
    );
    assert_eq!(
        submitted.ok()["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );

    // --- Genuine race: transfer and submit cannot both win. ---
    let contested_claim = id_of(
        &claim(&sandbox, &contested, "holder-a", "claim-contested", None),
        "/claim/id",
    );
    let racers = [
        sandbox.command(
            &sandbox.db_path(),
            &[
                "stage",
                "transfer",
                &contested,
                "--claim-id",
                &contested_claim,
                "--generation",
                "1",
                "--to",
                "holder-b",
                "--actor",
                "owner-1",
                "--idempotency-key",
                "race-transfer",
            ],
        ),
        sandbox.command(
            &sandbox.db_path(),
            &[
                "stage",
                "submit",
                &contested,
                "--claim-id",
                &contested_claim,
                "--generation",
                "1",
                "--outcome",
                "succeeded",
                "--actor",
                "holder-a",
                "--idempotency-key",
                "race-submit",
            ],
        ),
    ];
    let runs: Vec<Run> = racers
        .into_iter()
        .map(|mut command| Run::from_child(command.spawn().expect("spawn a racer")))
        .collect();

    let winners: Vec<&Run> = runs.iter().filter(|run| run.exit == 0).collect();
    assert_eq!(
        winners.len(),
        1,
        "transfer and submit are mutually exclusive: {:?}",
        runs.iter()
            .map(|run| (run.exit, run.json()))
            .collect::<Vec<_>>()
    );
    let transfer_won = runs[0].exit == 0;
    let loser = if transfer_won { &runs[1] } else { &runs[0] };
    loser.failure_reason(4, "conflict", "claim_fenced");

    let shown = show_stage(&sandbox, &contested);
    let attempts = shown["attempts"].as_array().expect("attempts");
    if transfer_won {
        // The transfer won: the new holder's attempt is the only live one, and
        // the fenced submit never overwrote it.
        assert_eq!(shown["open_claim"]["holder"]["actor"], json!("holder-b"));
        assert_eq!(shown["open_claim"]["generation"], json!(2));
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0]["state"]["lifecycle"], json!("interrupted"));
        assert_eq!(attempts[1]["state"]["lifecycle"], json!("active"));
        assert_eq!(attempts[1]["executor"]["actor"], json!("holder-b"));
        assert_eq!(attempts[1]["attempt_number"], json!(2));
    } else {
        // The submit won: the claim is ended and the attempt awaits review; the
        // fenced transfer created nothing.
        assert_eq!(shown["open_claim"], Value::Null);
        assert_eq!(attempts.len(), 1);
        assert_eq!(
            attempts[0]["state"]["submission"]["review"]["state"],
            json!("pending_review")
        );
    }
}

// ---------------------------------------------------------------------------
// Invariant #6 — wall-clock expiration is not release
// ---------------------------------------------------------------------------

#[test]
fn an_expired_lease_is_stale_and_only_explicit_verbs_free_the_stage() {
    let sandbox = Sandbox::new("stale");
    let work = seed_work_item(&sandbox);
    let (task, mut version) = create_task(&sandbox, &work, "Expire the lease", "task-stale");
    let mut stages = Vec::new();
    for name in ["recover", "release", "transfer", "live"] {
        let (stage, next) = add_stage(&sandbox, &task, name, true, version, &format!("add-{name}"));
        stages.push(stage);
        version = next;
    }
    let (recoverable, releasable, transferable, live) = (
        stages[0].clone(),
        stages[1].clone(),
        stages[2].clone(),
        stages[3].clone(),
    );

    let expiring = |stage: &str, key: &str, actor: &str| {
        id_of(
            &claim(&sandbox, stage, actor, key, Some(SHORT_LEASE_MS)),
            "/claim/id",
        )
    };
    let recoverable_claim = expiring(&recoverable, "claim-recover", "holder-a");
    let releasable_claim = expiring(&releasable, "claim-release", "holder-a");
    let transferable_claim = expiring(&transferable, "claim-transfer", "holder-a");
    let live_claim = id_of(
        &claim(&sandbox, &live, "holder-a", "claim-live", None),
        "/claim/id",
    );

    sleep(STALE_SLEEP);

    // Expiration is derived, never written: the claim is still open, just stale.
    let shown = show_stage(&sandbox, &recoverable);
    assert_eq!(shown["state"], json!("stale"));
    assert_eq!(shown["open_claim"]["status"]["state"], json!("stale"));
    assert_eq!(shown["eligible"], json!(false));

    // A second actor cannot simply take a stale stage.
    sandbox
        .run(&[
            "stage",
            "claim",
            &recoverable,
            "--actor",
            "holder-b",
            "--idempotency-key",
            "claim-stale-denied",
        ])
        .failure_reason(4, "conflict", "stage_claim_stale");

    // The holder cannot resurrect its own expired claim.
    sandbox
        .run(&[
            "stage",
            "renew",
            &recoverable,
            "--claim-id",
            &recoverable_claim,
            "--generation",
            "1",
            "--actor",
            "holder-a",
            "--idempotency-key",
            "renew-stale",
        ])
        .failure_reason(5, "invalid_transition", "claim_stale");
    sandbox
        .submit(
            &recoverable,
            Fence {
                claim: &recoverable_claim,
                generation: 1,
            },
            "succeeded",
            &[],
            "holder-a",
            "submit-stale",
        )
        .failure_reason(5, "invalid_transition", "claim_stale");

    // Recovery is explicit, administrative, and preserved as history.
    let recovered = sandbox
        .run(&[
            "stage",
            "recover",
            &recoverable,
            "--claim-id",
            &recoverable_claim,
            "--generation",
            "1",
            "--reason",
            "abandoned",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "recover-stale",
        ])
        .ok();
    assert_eq!(
        recovered["claim"]["status"]["end_reason"],
        json!("recovered")
    );
    assert_eq!(
        recovered["attempt"]["state"]["interruption_reason"],
        json!("claim_recovered")
    );
    let shown = show_stage(&sandbox, &recoverable);
    assert_eq!(shown["state"], json!("eligible"));
    assert_eq!(shown["open_claim"], Value::Null);
    assert_eq!(
        shown["attempts"][0]["state"]["interruption_reason"],
        json!("claim_recovered")
    );

    // A recovered stage is claimable again with a strictly higher identity.
    let re_claim = claim(&sandbox, &recoverable, "holder-b", "claim-recovered", None);
    assert_eq!(re_claim["claim"]["generation"], json!(2));
    assert_eq!(re_claim["attempt"]["attempt_number"], json!(2));

    // A stale claim may also be released by its own holder...
    let released = sandbox
        .run(&[
            "stage",
            "release",
            &releasable,
            "--claim-id",
            &releasable_claim,
            "--generation",
            "1",
            "--reason",
            "gave up",
            "--actor",
            "holder-a",
            "--idempotency-key",
            "release-stale",
        ])
        .ok();
    assert_eq!(released["claim"]["status"]["end_reason"], json!("released"));
    assert_eq!(
        released["attempt"]["state"]["interruption_reason"],
        json!("claim_released")
    );

    // ...or transferred by an authorized actor.
    let transferred = sandbox
        .run(&[
            "stage",
            "transfer",
            &transferable,
            "--claim-id",
            &transferable_claim,
            "--generation",
            "1",
            "--to",
            "holder-b",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "transfer-stale",
        ])
        .ok();
    assert_eq!(
        transferred["previous_claim"]["status"]["end_reason"],
        json!("transferred")
    );
    assert_eq!(transferred["claim"]["generation"], json!(2));
    assert_eq!(transferred["attempt"]["attempt_number"], json!(2));

    // A live lease is never overridden by `recover`.
    sandbox
        .run(&[
            "stage",
            "recover",
            &live,
            "--claim-id",
            &live_claim,
            "--generation",
            "1",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "recover-live",
        ])
        .failure_reason(5, "invalid_transition", "claim_not_stale");

    // Exactly one attempt per actual claim: no administrative verb invented
    // execution history. `release` ends the single attempt it had; `recover` and
    // `transfer` were each followed by a fresh claim (a new attempt).
    for (stage, attempts) in [(&recoverable, 2), (&releasable, 1), (&transferable, 2)] {
        assert_eq!(
            show_stage(&sandbox, stage)["attempts"]
                .as_array()
                .expect("attempts")
                .len(),
            attempts,
            "stage {stage}"
        );
    }
    assert_eq!(
        show_stage(&sandbox, &live)["attempts"]
            .as_array()
            .expect("attempts")
            .len(),
        1
    );
}

// ---------------------------------------------------------------------------
// Invariants #7, #8, #9 — DAG execution, review, rejection history
// ---------------------------------------------------------------------------

#[test]
fn optional_predecessor_graph_review_and_rejection_keep_their_history() {
    let sandbox = Sandbox::new("dag-review");
    let work = seed_work_item(&sandbox);
    let (task, mut version) = create_task(&sandbox, &work, "Optional predecessor", "task-dag");

    // A (optional) <- B (required) plus an independent C (optional).
    let (a, next) = add_stage(&sandbox, &task, "A", false, version, "add-a");
    version = next;
    let (b, next) = add_stage(&sandbox, &task, "B", true, version, "add-b");
    version = next;
    version = add_edge(&sandbox, &b, &a, version, "edge-b-a");
    let (c, next) = add_stage(&sandbox, &task, "C", false, version, "add-c");
    version = next;
    assert_eq!(version, 5, "create=1, add A=2, add B=3, edge=4, add C=5");

    // Eligibility follows edges, not the `required` flag.
    let shown = show_task(&sandbox, &task);
    assert_eq!(shown["eligible_stage_ids"], json!([a, c]));
    assert_eq!(stage_state(&shown, &b), json!("blocked_by_dependencies"));

    // A finishes; submission is not acceptance and unlocks nothing.
    let first_a = claim(&sandbox, &a, "worker-1", "claim-a-1", None);
    let first_a_claim = id_of(&first_a, "/claim/id");
    let first_a_attempt = id_of(&first_a, "/attempt/id");
    let submitted = sandbox
        .submit(
            &a,
            Fence {
                claim: &first_a_claim,
                generation: 1,
            },
            "succeeded",
            &[],
            "worker-1",
            "submit-a-1",
        )
        .ok();
    assert_eq!(
        submitted["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );
    assert_eq!(show_stage(&sandbox, &a)["state"], json!("submitted"));
    let shown = show_task(&sandbox, &task);
    assert_eq!(shown["eligible_stage_ids"], json!([c]));
    assert_eq!(stage_state(&shown, &b), json!("blocked_by_dependencies"));

    // Only the effective approver (the owner here) may review.
    sandbox
        .run(&[
            "stage",
            "accept",
            &a,
            "--attempt",
            &first_a_attempt,
            "--actor",
            "worker-1",
            "--idempotency-key",
            "accept-a-denied",
        ])
        .failure_reason(5, "invalid_transition", "actor_not_approver");

    // Rejection preserves the attempt and returns the stage to eligible.
    let rejected = sandbox
        .run(&[
            "stage",
            "reject",
            &a,
            "--attempt",
            &first_a_attempt,
            "--reason",
            "needs fix",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "reject-a-1",
        ])
        .ok();
    assert_eq!(
        rejected["attempt"]["state"]["submission"]["review"]["state"],
        json!("rejected")
    );
    let shown_a = show_stage(&sandbox, &a);
    assert_eq!(shown_a["state"], json!("eligible"));
    let attempts = shown_a["attempts"].as_array().expect("attempts");
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0]["id"], json!(first_a_attempt));
    assert_eq!(
        attempts[0]["state"]["submission"]["review"]["state"],
        json!("rejected")
    );

    // The second attempt is a new, higher generation.
    let second_a = claim(&sandbox, &a, "worker-1", "claim-a-2", None);
    assert_eq!(second_a["claim"]["generation"], json!(2));
    assert_eq!(second_a["attempt"]["attempt_number"], json!(2));
    let second_a_claim = id_of(&second_a, "/claim/id");
    let second_a_attempt = id_of(&second_a, "/attempt/id");
    sandbox
        .submit(
            &a,
            Fence {
                claim: &second_a_claim,
                generation: 2,
            },
            "succeeded",
            &[],
            "worker-1",
            "submit-a-2",
        )
        .ok();
    let accepted = sandbox
        .run(&[
            "stage",
            "accept",
            &a,
            "--attempt",
            &second_a_attempt,
            "--actor",
            "owner-1",
            "--idempotency-key",
            "accept-a-2",
        ])
        .ok();
    assert_eq!(
        accepted["attempt"]["state"]["submission"]["review"]["state"],
        json!("accepted")
    );
    // Accepting the last unmet predecessor unlocks B.
    assert!(
        accepted["eligible_stage_ids"]
            .as_array()
            .expect("eligible")
            .contains(&json!(b))
    );

    // --- An active attempt freezes the definition; the edit cannot rewrite it.
    let first_b = claim(&sandbox, &b, "worker-1", "claim-b-1", None);
    let first_b_claim = id_of(&first_b, "/claim/id");
    sandbox
        .run(&[
            "stage",
            "edit",
            &b,
            "--expected-stage-version",
            "1",
            "--title",
            "B renamed",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "edit-b-frozen",
        ])
        .failure_reason(5, "invalid_transition", "stage_has_active_attempt");

    sandbox
        .run(&[
            "stage",
            "release",
            &b,
            "--claim-id",
            &first_b_claim,
            "--generation",
            "1",
            "--actor",
            "worker-1",
            "--idempotency-key",
            "release-b-1",
        ])
        .ok();

    // A stage with attempts is history: it cannot be removed.
    sandbox
        .run(&[
            "stage",
            "remove",
            &b,
            "--expected-task-version",
            &version.to_string(),
            "--expected-stage-version",
            "1",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "remove-b",
        ])
        .failure_reason(5, "invalid_transition", "stage_has_attempts");

    // Once released, the definition may evolve — without rewriting the past.
    let edited = sandbox
        .run(&[
            "stage",
            "edit",
            &b,
            "--expected-stage-version",
            "1",
            "--title",
            "B renamed",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "edit-b",
        ])
        .ok();
    assert_eq!(edited["stage"]["definition_revision"], json!(2));
    assert_eq!(edited["stage"]["version"], json!(2));
    let shown_b = show_stage(&sandbox, &b);
    assert_eq!(
        shown_b["attempts"][0]["definition"]["definition_revision"],
        json!(1)
    );
    assert_eq!(shown_b["attempts"][0]["definition"]["title"], json!("B"));

    // The next attempt snapshots the new definition.
    let second_b = claim(&sandbox, &b, "worker-1", "claim-b-2", None);
    assert_eq!(second_b["attempt"]["attempt_number"], json!(2));
    assert_eq!(
        second_b["attempt"]["definition"]["definition_revision"],
        json!(2)
    );
    assert_eq!(
        second_b["attempt"]["definition"]["title"],
        json!("B renamed")
    );
    let second_b_claim = id_of(&second_b, "/claim/id");
    let second_b_attempt = id_of(&second_b, "/attempt/id");
    assert_eq!(second_b["claim"]["generation"], json!(2));
    sandbox
        .submit(
            &b,
            Fence {
                claim: &second_b_claim,
                generation: 2,
            },
            "succeeded",
            &[],
            "worker-1",
            "submit-b-2",
        )
        .ok();
    sandbox
        .run(&[
            "stage",
            "accept",
            &b,
            "--attempt",
            &second_b_attempt,
            "--actor",
            "owner-1",
            "--idempotency-key",
            "accept-b-2",
        ])
        .ok();

    // C keeps a live claim while the task completes: optional work is ended, and
    // its claim id is reported.
    let live_c = claim(&sandbox, &c, "worker-2", "claim-c-1", None);
    let live_c_claim = id_of(&live_c, "/claim/id");
    let completed = sandbox
        .run(&[
            "task",
            "complete",
            &task,
            "--expected-version",
            &version.to_string(),
            "--reason",
            "delivered",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "complete-task",
        ])
        .ok();
    assert_eq!(completed["status"]["state"], json!("completed"));
    assert_eq!(completed["status"]["reason"], json!("delivered"));
    assert_eq!(completed["invalidated_claim_ids"], json!([live_c_claim]));

    let shown_c = show_stage(&sandbox, &c);
    assert_eq!(shown_c["state"], json!("task_closed"));
    assert_eq!(shown_c["open_claim"], Value::Null);
    assert_eq!(
        shown_c["attempts"][0]["state"]["interruption_reason"],
        json!("task_completed")
    );

    let shown = show_task(&sandbox, &task);
    assert_eq!(shown["status"]["state"], json!("completed"));
    assert_eq!(shown["eligible_stage_ids"], json!([]));
}

// ---------------------------------------------------------------------------
// Invariant #14 — the two-command simple task
// ---------------------------------------------------------------------------

#[test]
fn the_simple_task_goes_from_nothing_to_completed_in_two_commands() {
    let sandbox = Sandbox::new("simple");
    let work = seed_work_item(&sandbox);

    // Command 1: task + one required stage + active claim + attempt, one tx.
    let created_run = sandbox.run(&[
        "task",
        "create",
        "--idempotency-key",
        "simple-create",
        "--actor",
        "me",
        "--work",
        &work,
        "--title",
        "Fix bug",
        "--simple",
        "--claim",
        "--lease-ms",
        "60000",
        "--session",
        "session-1",
        "--harness",
        "harness-1",
    ]);
    let created = created_run.ok();
    assert_eq!(created["task"]["owner"], json!("me"));
    assert_eq!(created["task"]["version"], json!(1));
    let stages = created["stages"].as_array().expect("stages");
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0]["required"], json!(true));
    assert_eq!(created["initial_claim"]["claim"]["lease_ms"], json!(60000));
    assert_eq!(
        created["initial_claim"]["claim"]["status"]["state"],
        json!("active")
    );
    assert_eq!(
        created["initial_claim"]["claim"]["holder"]["session"],
        json!("session-1")
    );
    assert_eq!(
        created["initial_claim"]["attempt"]["state"]["lifecycle"],
        json!("active")
    );
    let task = id_of(&created, "/task/id");
    let stage = id_of(&created, "/stages/0/id");
    let claim_id = id_of(&created, "/initial_claim/claim/id");

    // Command 2: submit + self-accept + complete the task, one tx.
    let finished = sandbox.submit(
        &stage,
        Fence {
            claim: &claim_id,
            generation: 1,
        },
        "succeeded",
        &["--self-accept", "--complete-task"],
        "me",
        "simple-finish",
    );
    let finished_result = finished.ok();
    assert_eq!(finished_result["task_status"]["state"], json!("completed"));
    assert_eq!(
        finished_result["attempt"]["state"]["submission"]["review"]["state"],
        json!("accepted")
    );
    assert_eq!(finished_result["eligible_stage_ids"], json!([]));

    let shown_task = show_task(&sandbox, &task);
    assert_eq!(shown_task["status"]["state"], json!("completed"));
    assert_eq!(shown_task["eligible_stage_ids"], json!([]));
    assert_eq!(shown_task["stage_states"][0]["state"], json!("accepted"));
    assert_eq!(show_stage(&sandbox, &stage)["state"], json!("accepted"));

    // Both commands replay byte for byte.
    let replayed_create = sandbox.run(&[
        "task",
        "create",
        "--idempotency-key",
        "simple-create",
        "--actor",
        "me",
        "--work",
        &work,
        "--title",
        "Fix bug",
        "--simple",
        "--claim",
        "--lease-ms",
        "60000",
        "--session",
        "session-1",
        "--harness",
        "harness-1",
    ]);
    assert_eq!(replayed_create.exit, 0, "{}", replayed_create.stdout);
    assert_eq!(
        replayed_create.stdout, created_run.stdout,
        "a replayed `task.create` must return the stored result byte for byte"
    );
    let replayed_submit = sandbox.submit(
        &stage,
        Fence {
            claim: &claim_id,
            generation: 1,
        },
        "succeeded",
        &["--self-accept", "--complete-task"],
        "me",
        "simple-finish",
    );
    assert_eq!(replayed_submit.exit, 0, "{}", replayed_submit.stdout);
    assert_eq!(replayed_submit.stdout, finished.stdout);

    // Reusing the same idempotency key with different payload conflicts (exit 4).
    let conflict_create = sandbox.run(&[
        "task",
        "create",
        "--idempotency-key",
        "simple-create",
        "--actor",
        "me",
        "--work",
        &work,
        "--title",
        "Different title",
        "--simple",
        "--claim",
    ]);
    assert_eq!(conflict_create.exit, 4, "{}", conflict_create.stdout);
    assert_eq!(conflict_create.json()["error"]["code"], json!("conflict"));
}

// ---------------------------------------------------------------------------
// Invariant #11 — terminal tasks are immutable
// ---------------------------------------------------------------------------

#[test]
fn a_closed_task_preserves_history_and_refuses_every_later_verb() {
    let sandbox = Sandbox::new("terminal");
    let work = seed_work_item(&sandbox);
    let (task, mut version) = create_task(&sandbox, &work, "Close it hard", "task-terminal");
    let (claimed, next) = add_stage(&sandbox, &task, "claimed", true, version, "add-claimed");
    version = next;
    let (reviewed, next) = add_stage(&sandbox, &task, "reviewed", true, version, "add-reviewed");
    version = next;

    // One stage holds a live claim, the other awaits review.
    let active = claim(&sandbox, &claimed, "worker-1", "claim-active", None);
    let active_claim = id_of(&active, "/claim/id");
    let pending = claim(&sandbox, &reviewed, "worker-2", "claim-pending", None);
    let pending_claim = id_of(&pending, "/claim/id");
    let pending_attempt = id_of(&pending, "/attempt/id");
    sandbox
        .submit(
            &reviewed,
            Fence {
                claim: &pending_claim,
                generation: 1,
            },
            "succeeded",
            &[],
            "worker-2",
            "submit-pending",
        )
        .ok();
    let pending_before = show_stage(&sandbox, &reviewed)["attempts"].clone();

    let failed = sandbox
        .run(&[
            "task",
            "fail",
            &task,
            "--expected-version",
            &version.to_string(),
            "--reason",
            "abandoned",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "fail-task",
        ])
        .ok();
    assert_eq!(failed["status"]["state"], json!("failed"));
    assert_eq!(failed["status"]["reason"], json!("abandoned"));
    assert_eq!(failed["invalidated_claim_ids"], json!([active_claim]));

    // The active attempt was closed administratively, never as an execution outcome.
    let shown = show_stage(&sandbox, &claimed);
    assert_eq!(shown["open_claim"], Value::Null);
    assert_eq!(shown["state"], json!("task_closed"));
    assert_eq!(
        shown["attempts"][0]["state"]["interruption_reason"],
        json!("task_failed")
    );
    assert_eq!(
        shown["attempts"][0]["state"]["lifecycle"],
        json!("interrupted")
    );
    assert!(
        shown["attempts"][0]["state"].get("submission").is_none(),
        "an interrupted attempt must not fabricate an execution outcome: {shown}"
    );

    // The pending review is preserved verbatim: not accepted, not rejected.
    let shown = show_stage(&sandbox, &reviewed);
    assert_eq!(shown["attempts"], pending_before);
    assert_eq!(
        shown["attempts"][0]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );

    // Every mutating verb now refuses with `task_closed` / exit 5. The owner
    // calls each one, so authorization passes and terminal closure is the first
    // refusal; the claim verb is attempted by an unrelated actor, which also
    // learns only that the task is closed.
    let version_text = version.to_string();
    let closed: Vec<Vec<&str>> = vec![
        vec![
            "stage",
            "add",
            "--task",
            &task,
            "--title",
            "Late",
            "--required",
            "--expected-task-version",
            &version_text,
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "edit",
            &claimed,
            "--expected-stage-version",
            "1",
            "--title",
            "Late",
            "--actor",
            "owner-1",
        ],
        vec!["stage", "claim", &claimed, "--actor", "worker-1"],
        vec![
            "stage",
            "submit",
            &claimed,
            "--claim-id",
            &active_claim,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--actor",
            "worker-1",
        ],
        vec![
            "stage",
            "renew",
            &claimed,
            "--claim-id",
            &active_claim,
            "--generation",
            "1",
            "--actor",
            "worker-1",
        ],
        vec![
            "stage",
            "release",
            &claimed,
            "--claim-id",
            &active_claim,
            "--generation",
            "1",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "recover",
            &claimed,
            "--claim-id",
            &active_claim,
            "--generation",
            "1",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "transfer",
            &claimed,
            "--claim-id",
            &active_claim,
            "--generation",
            "1",
            "--to",
            "worker-9",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "approver",
            "set",
            &claimed,
            "--expected-stage-version",
            "1",
            "--approver",
            "reviewer",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "remove",
            &claimed,
            "--expected-task-version",
            &version_text,
            "--expected-stage-version",
            "1",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "depends",
            "add",
            &claimed,
            "--on",
            &reviewed,
            "--expected-task-version",
            &version_text,
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "depends",
            "remove",
            &claimed,
            "--on",
            &reviewed,
            "--expected-task-version",
            &version_text,
            "--actor",
            "owner-1",
        ],
        vec![
            "task",
            "editors",
            "set",
            &task,
            "--expected-version",
            &version_text,
            "--add",
            "alice",
            "--actor",
            "owner-1",
        ],
        vec![
            "task",
            "approver",
            "set",
            &task,
            "--expected-version",
            &version_text,
            "--approver",
            "reviewer",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "accept",
            &reviewed,
            "--attempt",
            &pending_attempt,
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "reject",
            &reviewed,
            "--attempt",
            &pending_attempt,
            "--reason",
            "late",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "assign",
            &claimed,
            "--expected-stage-version",
            "1",
            "--assignee",
            "worker-9",
            "--actor",
            "owner-1",
        ],
        vec![
            "stage",
            "supersede",
            &claimed,
            "--title",
            "Late",
            "--required",
            "--expected-task-version",
            &version_text,
            "--expected-stage-version",
            "1",
            "--actor",
            "owner-1",
        ],
        vec![
            "task",
            "complete",
            &task,
            "--expected-version",
            &version_text,
            "--actor",
            "owner-1",
        ],
        vec![
            "task",
            "fail",
            &task,
            "--expected-version",
            &version_text,
            "--reason",
            "again",
            "--actor",
            "owner-1",
        ],
        vec![
            "task",
            "cancel",
            &task,
            "--expected-version",
            &version_text,
            "--reason",
            "again",
            "--actor",
            "owner-1",
        ],
    ];
    for verb in closed {
        let mut args = verb.clone();
        args.extend_from_slice(&["--idempotency-key", "closed-verb"]);
        sandbox
            .run(&args)
            .failure_reason(5, "invalid_transition", "task_closed");
    }

    // A second task cancelled while a stage is claimed reports the same way,
    // with its own interruption reason.
    let (other, other_version) = create_task(&sandbox, &work, "Cancel me", "task-cancel");
    let (other_stage, other_version) = add_stage(
        &sandbox,
        &other,
        "cancel-claimed",
        true,
        other_version,
        "add-cancel",
    );
    let other_claim = id_of(
        &claim(&sandbox, &other_stage, "worker-3", "claim-cancel", None),
        "/claim/id",
    );
    let cancelled = sandbox
        .run(&[
            "task",
            "cancel",
            &other,
            "--expected-version",
            &other_version.to_string(),
            "--reason",
            "no longer needed",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "cancel-task",
        ])
        .ok();
    assert_eq!(cancelled["status"]["state"], json!("cancelled"));
    assert_eq!(cancelled["invalidated_claim_ids"], json!([other_claim]));
    let shown = show_stage(&sandbox, &other_stage);
    assert_eq!(
        shown["attempts"][0]["state"]["interruption_reason"],
        json!("task_cancelled")
    );
}

// ---------------------------------------------------------------------------
// Usage validation never touches storage
// ---------------------------------------------------------------------------

#[test]
fn malformed_invocations_are_usage_errors_that_create_nothing() {
    let sandbox = Sandbox::new("usage");
    let db = sandbox.scratch().join("never-created.sqlite3");
    assert!(!db.exists());
    let work = seed_work_item(&sandbox);
    let (task, version) = create_task(&sandbox, &work, "Usage probes", "task-usage");
    let stage = StageId::generate().to_string();
    let claim_id = ClaimId::generate().to_string();

    // `--claim` without `--simple`, and `--lease-ms` without `--claim`.
    let run = sandbox.run_on(
        &db,
        &[
            "task",
            "create",
            "--idempotency-key",
            "u1",
            "--actor",
            "me",
            "--work",
            &work,
            "--title",
            "X",
            "--claim",
        ],
    );
    assert_eq!(run.json()["command"], json!("task.create"));
    assert_eq!(run.failure(2, "usage")["details"]["field"], json!("claim"));

    let run = sandbox.run_on(
        &db,
        &[
            "task",
            "create",
            "--idempotency-key",
            "u2",
            "--actor",
            "me",
            "--work",
            &work,
            "--title",
            "X",
            "--lease-ms",
            "5",
        ],
    );
    assert_eq!(
        run.failure(2, "usage")["details"]["field"],
        json!("lease_ms")
    );

    // A lease below the frozen minimum.
    let run = sandbox.run_on(
        &db,
        &[
            "task",
            "create",
            "--idempotency-key",
            "u3",
            "--actor",
            "me",
            "--work",
            &work,
            "--title",
            "X",
            "--simple",
            "--claim",
            "--lease-ms",
            "0",
        ],
    );
    assert_eq!(
        run.failure(2, "usage")["details"]["field"],
        json!("lease_ms")
    );

    // `--complete-task` requires `--self-accept`.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "submit",
            &stage,
            "--claim-id",
            &claim_id,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--complete-task",
            "--actor",
            "me",
            "--idempotency-key",
            "u4",
        ],
    );
    assert_eq!(run.json()["command"], json!("stage.submit"));
    assert_eq!(
        run.failure(2, "usage")["details"]["field"],
        json!("complete_task")
    );

    // `failed`/`blocked` must explain themselves.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "submit",
            &stage,
            "--claim-id",
            &claim_id,
            "--generation",
            "1",
            "--outcome",
            "failed",
            "--actor",
            "me",
            "--idempotency-key",
            "u5",
        ],
    );
    assert_eq!(run.failure(2, "usage")["details"]["field"], json!("reason"));

    // `--self-accept` only makes sense on success.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "submit",
            &stage,
            "--claim-id",
            &claim_id,
            "--generation",
            "1",
            "--outcome",
            "blocked",
            "--reason",
            "blocked on review",
            "--blocker-class",
            "external",
            "--unblock-action",
            "resume after review clears",
            "--self-accept",
            "--actor",
            "me",
            "--idempotency-key",
            "u6",
        ],
    );
    assert_eq!(
        run.failure(2, "usage")["details"]["field"],
        json!("self_accept")
    );

    // A claim id where an attempt id belongs is a typed parse error.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "accept",
            &stage,
            "--attempt",
            &claim_id,
            "--actor",
            "me",
            "--idempotency-key",
            "u7",
        ],
    );
    assert_eq!(run.json()["command"], json!("stage.accept"));
    run.failure(2, "usage");

    // A generation of zero is not a counter.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "renew",
            &stage,
            "--claim-id",
            &claim_id,
            "--generation",
            "0",
            "--actor",
            "me",
            "--idempotency-key",
            "u8",
        ],
    );
    assert_eq!(
        run.failure(2, "usage")["details"]["field"],
        json!("generation")
    );

    // An attempt id where a claim id belongs is the mirror case.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "renew",
            &stage,
            "--claim-id",
            "att_0192f0c0-0000-7000-8000-000000000000",
            "--generation",
            "1",
            "--actor",
            "me",
            "--idempotency-key",
            "u8b",
        ],
    );
    assert_eq!(run.json()["command"], json!("stage.renew"));
    run.failure(2, "usage");

    // `--outcome` is a closed enum, refused by clap before dispatch.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "submit",
            &stage,
            "--claim-id",
            &claim_id,
            "--generation",
            "1",
            "--outcome",
            "maybe",
            "--actor",
            "me",
            "--idempotency-key",
            "u8c",
        ],
    );
    assert_eq!(run.exit, 2);
    assert_eq!(run.json()["error"]["code"], json!("usage"));

    // `stage assign` must name one direction.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "assign",
            &stage,
            "--expected-stage-version",
            "1",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "u9",
        ],
    );
    assert_eq!(run.json()["command"], json!("stage.assign"));
    run.failure(2, "usage");
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "assign",
            &stage,
            "--expected-stage-version",
            "1",
            "--assignee",
            "worker-1",
            "--clear-assignee",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "u10",
        ],
    );
    assert_eq!(run.exit, 2);
    run.failure(2, "usage");

    // `stage supersede` must state the resulting requirement.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "supersede",
            &stage,
            "--title",
            "Replacement",
            "--expected-task-version",
            &version.to_string(),
            "--expected-stage-version",
            "1",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "u11",
        ],
    );
    assert_eq!(run.json()["command"], json!("stage.supersede"));
    run.failure(2, "usage");

    // An empty rejection reason is not a reason.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "reject",
            &stage,
            "--attempt",
            "att_0192f0c0-0000-7000-8000-000000000000",
            "--reason",
            "",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "u12",
        ],
    );
    assert_eq!(run.json()["command"], json!("stage.reject"));
    run.failure(2, "usage");

    // A malformed stage id never reaches storage.
    let run = sandbox.run_on(
        &db,
        &[
            "stage",
            "claim",
            "stage_not-a-uuid",
            "--actor",
            "me",
            "--idempotency-key",
            "u13",
        ],
    );
    assert_eq!(
        run.failure(2, "usage")["details"]["id"],
        json!("stage_not-a-uuid")
    );

    // `task fail` without a reason is refused by clap before dispatch.
    let run = sandbox.run_on(
        &db,
        &[
            "task",
            "fail",
            &task,
            "--expected-version",
            "2",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "u14",
        ],
    );
    assert_eq!(run.exit, 2);
    assert_eq!(run.json()["error"]["code"], json!("usage"));

    assert!(
        !db.exists(),
        "a usage error must never create a database: {}",
        db.display()
    );

    // Read-only probes against a missing database report storage, never
    // creating it.
    let run = sandbox.run_on(&db, &["stage", "show", &stage]);
    assert_eq!(run.exit, 6, "{}", run.stdout);
    assert_eq!(run.json()["command"], json!("stage.show"));
    assert_eq!(run.json()["error"]["details"]["reason"], json!("missing"));
    assert!(!db.exists(), "a read must never create a database");

    // An unregistered, non-Git path has no fabricated workflow summary.
    let non_git_path = sandbox.scratch();
    let status = sandbox
        .run(&["status", "--path", non_git_path.to_str().expect("path")])
        .ok();
    assert_eq!(status["workflow"]["implemented"], json!(true));
    assert!(
        status["workflow"]["summary"].is_null(),
        "workflow should have no summary for an unregistered path: {status}"
    );
}

#[test]
fn status_json_stays_backwards_compatible_for_existing_fields() {
    let sandbox = Sandbox::new("status-claim-attribution");
    let repository = sandbox.root.join("repository");
    fs::create_dir_all(&repository).expect("repository directory");
    let output = Process::new("git")
        .args(["init", "--quiet"])
        .current_dir(&repository)
        .output()
        .expect("git is required for the CLI tests");
    assert!(output.status.success(), "git init failed");
    let repo_path = repository.to_str().expect("repo path");
    let repo = sandbox
        .run(&[
            "repo",
            "register",
            "--idempotency-key",
            "status-register",
            "--actor",
            "owner-1",
            "--path",
            repo_path,
        ])
        .ok();
    let work = sandbox
        .run(&[
            "work",
            "create",
            "--idempotency-key",
            "status-work",
            "--actor",
            "owner-1",
            "--title",
            "Status claims",
            "--repository",
            id_of(&repo, "/repository/id").as_str(),
        ])
        .ok();
    let work = id_of(&work, "/work_item/id");
    let (task, version) = create_task(&sandbox, &work, "Status claims", "status-task");
    let (claimed_stage, version) = add_stage(
        &sandbox,
        &task,
        "Claimed stage",
        true,
        version,
        "status-stage-claimed",
    );
    let (open_stage, _) = add_stage(
        &sandbox,
        &task,
        "Open stage",
        true,
        version,
        "status-stage-open",
    );
    claim(
        &sandbox,
        &claimed_stage,
        "claim-holder",
        "status-claim",
        Some(40),
    );

    let status = || {
        sandbox
            .run(&[
                "status",
                "--path",
                sandbox.root.join("repository").to_str().expect("repo path"),
            ])
            .ok()
    };
    std::thread::sleep(Duration::from_millis(5));
    let result = status();
    let task_json = &result["workflow"]["summary"]["active_tasks"][0];
    let claimed = task_json["stages"]
        .as_array()
        .unwrap_or_else(|| panic!("stages missing from {result}"))
        .iter()
        .find(|stage| stage["stage_id"] == json!(claimed_stage))
        .expect("claimed stage");
    let open = task_json["stages"]
        .as_array()
        .unwrap_or_else(|| panic!("stages missing from {result}"))
        .iter()
        .find(|stage| stage["stage_id"] == json!(open_stage))
        .expect("open stage");
    assert_eq!(claimed["holder"], json!("claim-holder"));
    assert!(claimed["claim_age_ms"].as_i64().unwrap() > 0);
    assert!(claimed["claim_expires_at_ms"].is_i64());
    assert!(open["holder"].is_null());
    assert!(open["claim_age_ms"].is_null());
    assert!(open["claim_expires_at_ms"].is_null());
    // Existing status keys remain present and retain their prior JSON shapes.
    for field in [
        "stage_id",
        "title",
        "required",
        "state",
        "assignee",
        "effective_approver",
        "blocker_reason",
        "blocker_class",
        "unblock_action",
        "deferral",
    ] {
        assert!(
            claimed.get(field).is_some(),
            "existing field {field} missing: {claimed}"
        );
    }
    assert!(task_json["stale_stage_ids"].is_array());

    std::thread::sleep(STALE_SLEEP);
    let stale_result = status();
    let stale_task = &stale_result["workflow"]["summary"]["active_tasks"][0];
    let stale_stage = stale_task["stages"]
        .as_array()
        .expect("stages")
        .iter()
        .find(|stage| stage["stage_id"] == json!(claimed_stage))
        .expect("stale stage");
    assert_eq!(stale_stage["state"], json!("stale"));
    assert_eq!(stale_stage["holder"], json!("claim-holder"));
    assert!(stale_stage["claim_age_ms"].as_i64().unwrap() > 0);
    assert!(stale_stage["claim_expires_at_ms"].is_i64());
    assert_eq!(stale_task["stale_stage_ids"], json!([claimed_stage]));
}

// ---------------------------------------------------------------------------
// Parameterized shortcuts
// ---------------------------------------------------------------------------

#[test]
fn superseding_a_required_stage_moves_the_completion_requirement() {
    let sandbox = Sandbox::new("supersede");
    let work = seed_work_item(&sandbox);
    let (task, version) = create_task(&sandbox, &work, "Supersede it", "task-supersede");
    let (original, _) = add_stage(&sandbox, &task, "original", true, version, "add-original");
    // create=1, add=2
    let version = 2;

    // Accept the original, so `task complete` would succeed right now.
    let original_claim = claim(&sandbox, &original, "worker-1", "claim-original", None);
    let original_claim_id = id_of(&original_claim, "/claim/id");
    let original_attempt = id_of(&original_claim, "/attempt/id");
    sandbox
        .submit(
            &original,
            Fence {
                claim: &original_claim_id,
                generation: 1,
            },
            "succeeded",
            &[],
            "worker-1",
            "submit-original",
        )
        .ok();
    sandbox
        .run(&[
            "stage",
            "accept",
            &original,
            "--attempt",
            &original_attempt,
            "--actor",
            "owner-1",
            "--idempotency-key",
            "accept-original",
        ])
        .ok();

    // Supersede: only the definition moves, history stays.
    let superseded = sandbox
        .run(&[
            "stage",
            "supersede",
            &original,
            "--title",
            "replacement",
            "--description",
            "same intent, new definition",
            "--required",
            "--expected-task-version",
            &version.to_string(),
            "--expected-stage-version",
            "1",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "supersede-original",
        ])
        .ok();
    let replacement = id_of(&superseded, "/superseding_stage/id");
    assert_eq!(superseded["superseded_stage"]["id"], json!(original));
    assert_eq!(superseded["superseding_stage"]["required"], json!(true));
    assert_eq!(
        superseded["superseding_stage"]["definition_revision"],
        json!(1)
    );
    assert_eq!(superseded["task_version"], json!(3));

    let shown = show_stage(&sandbox, &original);
    assert_eq!(shown["state"], json!("superseded"));
    assert_eq!(shown["superseded_by"], json!(replacement));
    assert_eq!(shown["attempts"].as_array().expect("attempts").len(), 1);
    assert_eq!(
        shown["attempts"][0]["state"]["submission"]["review"]["state"],
        json!("accepted")
    );

    // A superseded stage can never be claimed, edited or superseded again.
    sandbox
        .run(&[
            "stage",
            "claim",
            &original,
            "--actor",
            "worker-1",
            "--idempotency-key",
            "claim-superseded",
        ])
        .failure_reason(5, "invalid_transition", "stage_superseded");
    sandbox
        .run(&[
            "stage",
            "supersede",
            &original,
            "--title",
            "again",
            "--required",
            "--expected-task-version",
            "3",
            "--expected-stage-version",
            "2",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "supersede-twice",
        ])
        .failure_reason(5, "invalid_transition", "stage_superseded");

    // Completion now depends on the superseding stage.
    sandbox
        .run(&[
            "task",
            "complete",
            &task,
            "--expected-version",
            "3",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "complete-early",
        ])
        .failure_reason(5, "invalid_transition", "required_stages_incomplete");

    let replacement_claim = claim(
        &sandbox,
        &replacement,
        "worker-1",
        "claim-replacement",
        None,
    );
    let replacement_claim_id = id_of(&replacement_claim, "/claim/id");
    let replacement_attempt = id_of(&replacement_claim, "/attempt/id");
    sandbox
        .submit(
            &replacement,
            Fence {
                claim: &replacement_claim_id,
                generation: 1,
            },
            "succeeded",
            &[],
            "worker-1",
            "submit-replacement",
        )
        .ok();
    sandbox
        .run(&[
            "stage",
            "accept",
            &replacement,
            "--attempt",
            &replacement_attempt,
            "--actor",
            "owner-1",
            "--idempotency-key",
            "accept-replacement",
        ])
        .ok();

    let completed = sandbox
        .run(&[
            "task",
            "complete",
            &task,
            "--expected-version",
            "3",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "complete-superseded",
        ])
        .ok();
    assert_eq!(completed["status"]["state"], json!("completed"));
    assert_eq!(completed["invalidated_claim_ids"], json!([]));
}

#[test]
fn an_assignee_restricts_claiming_until_it_is_cleared() {
    let sandbox = Sandbox::new("assign");
    let work = seed_work_item(&sandbox);
    let (task, version) = create_task(&sandbox, &work, "Assign it", "task-assign");
    let (stage, _) = add_stage(&sandbox, &task, "assigned", true, version, "add-assigned");

    let assigned = sandbox
        .run(&[
            "stage",
            "assign",
            &stage,
            "--expected-stage-version",
            "1",
            "--assignee",
            "worker-2",
            "--actor",
            "owner-1",
            "--session",
            "session-9",
            "--idempotency-key",
            "assign-worker-2",
        ])
        .ok();
    assert_eq!(assigned["assignee"], json!("worker-2"));
    assert_eq!(assigned["applied"], json!(true));
    assert_eq!(
        assigned["stage"]["version"],
        json!(2),
        "assignment advances the stage version only"
    );
    assert_eq!(assigned["stage"]["definition_revision"], json!(1));

    // The same assignee again is a successful no-op, not a version bump.
    let noop = sandbox
        .run(&[
            "stage",
            "assign",
            &stage,
            "--expected-stage-version",
            "2",
            "--assignee",
            "worker-2",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "assign-worker-2-again",
        ])
        .ok();
    assert_eq!(noop["applied"], json!(false));
    assert_eq!(noop["stage"]["version"], json!(2));

    // Another actor is refused before it can claim anything.
    sandbox
        .run(&[
            "stage",
            "claim",
            &stage,
            "--actor",
            "worker-1",
            "--idempotency-key",
            "claim-wrong-assignee",
        ])
        .failure_reason(5, "invalid_transition", "actor_not_assignee");

    let claimed = claim(&sandbox, &stage, "worker-2", "claim-assignee", None);
    let claim_id = id_of(&claimed, "/claim/id");
    assert_eq!(claimed["claim"]["holder"]["actor"], json!("worker-2"));

    // Clearing the assignee opens claiming to everyone again.
    sandbox
        .run(&[
            "stage",
            "release",
            &stage,
            "--claim-id",
            &claim_id,
            "--generation",
            "1",
            "--actor",
            "worker-2",
            "--idempotency-key",
            "release-assigned",
        ])
        .ok();
    let cleared = sandbox
        .run(&[
            "stage",
            "assign",
            &stage,
            "--expected-stage-version",
            "2",
            "--clear-assignee",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "clear-assignee",
        ])
        .ok();
    assert_eq!(cleared["assignee"], Value::Null);
    assert_eq!(cleared["applied"], json!(true));
    assert_eq!(cleared["stage"]["version"], json!(3));

    let claimed = claim(&sandbox, &stage, "worker-1", "claim-cleared", None);
    assert_eq!(claimed["claim"]["holder"]["actor"], json!("worker-1"));
}

// ---------------------------------------------------------------------------
// Failure and cancellation outcomes
// ---------------------------------------------------------------------------

#[test]
fn blocker_class_errors_route_to_defer_failed_or_require_an_action() {
    let sandbox = Sandbox::new("typed-blocker-errors");
    let work = seed_work_item(&sandbox);
    let (task, version) = create_task(&sandbox, &work, "Blocker classes", "task-blocker-classes");
    let (deprioritized_stage, version) = add_stage(
        &sandbox,
        &task,
        "deprioritized",
        true,
        version,
        "add-deprioritized",
    );
    let (failed_stage, version) =
        add_stage(&sandbox, &task, "failed", true, version, "add-failed-class");
    let (missing_action_stage, _) = add_stage(
        &sandbox,
        &task,
        "missing action",
        true,
        version,
        "add-missing-action",
    );

    for (stage, actor_name, claim_key, outcome_key, class, expected_reason) in [
        (
            &deprioritized_stage,
            "worker-d",
            "claim-deprioritized",
            "submit-deprioritized",
            "deprioritized",
            "blocker_class_deprioritized",
        ),
        (
            &failed_stage,
            "worker-f",
            "claim-failed-class",
            "submit-failed-class",
            "failed",
            "blocker_class_failed",
        ),
    ] {
        let claimed = claim(&sandbox, stage, actor_name, claim_key, None);
        let error = sandbox
            .submit(
                stage,
                Fence {
                    claim: &id_of(&claimed, "/claim/id"),
                    generation: 1,
                },
                "blocked",
                &["--reason", "not external", "--blocker-class", class],
                actor_name,
                outcome_key,
            )
            .failure_reason(2, "usage", expected_reason);
        assert!(error["next_actions"][0]["hint"].as_str().unwrap().contains(
            if class == "deprioritized" {
                "--until"
            } else {
                "--outcome failed"
            }
        ));
    }

    let claimed = claim(
        &sandbox,
        &missing_action_stage,
        "worker-a",
        "claim-missing-action",
        None,
    );
    let error = sandbox
        .submit(
            &missing_action_stage,
            Fence {
                claim: &id_of(&claimed, "/claim/id"),
                generation: 1,
            },
            "blocked",
            &["--reason", "external", "--blocker-class", "external"],
            "worker-a",
            "submit-missing-action",
        )
        .failure(2, "usage");
    assert_eq!(error["details"]["field"], json!("unblock_action"));
}

#[test]
fn v5_blocked_attempts_read_as_unclassified_and_still_refuse_claim() {
    let sandbox = Sandbox::new("legacy-blocked");
    let work = seed_work_item(&sandbox);
    let (task, version) = create_task(&sandbox, &work, "Legacy blocker", "task-legacy-blocker");
    let (stage, _) = add_stage(
        &sandbox,
        &task,
        "blocked",
        true,
        version,
        "add-legacy-blocker",
    );
    let claimed = claim(&sandbox, &stage, "worker", "claim-legacy-blocker", None);
    let submitted = sandbox
        .submit(
            &stage,
            Fence {
                claim: &id_of(&claimed, "/claim/id"),
                generation: 1,
            },
            "blocked",
            &[
                "--reason",
                "waiting",
                "--blocker-class",
                "external",
                "--unblock-action",
                "publish dependency",
            ],
            "worker",
            "submit-legacy-blocker",
        )
        .ok();
    let attempt_id = submitted["attempt"]["id"].as_str().expect("attempt id");
    sandbox
        .run(&[
            "evidence",
            "add",
            "--attempt",
            attempt_id,
            "--kind",
            "test",
            "--inline",
            "legacy evidence",
            "--idempotency-key",
            "legacy-evidence",
            "--actor",
            "worker",
        ])
        .ok();

    let before_counts = schema_v5_row_counts(&sandbox.db_path());
    Connection::open(sandbox.db_path()).expect("open fixture")
        .execute_batch("PRAGMA foreign_keys=OFF; DROP TABLE verification_baselines; DROP TABLE verification_waivers; DROP TABLE verification_runs; DROP TABLE task_policy_snapshots; DROP TABLE attempt_blockers; DROP TABLE attempt_evidence_waivers; DROP TABLE evidence_artifacts; PRAGMA user_version=5;")
        .expect("downgrade fixture to v5");
    sandbox
        .run(&["stage", "show", &stage])
        .failure(6, "migration_required");
    let repo_path = sandbox.root.join("repository");
    sandbox
        .run(&["status", "--path", repo_path.to_str().expect("repo path")])
        .failure(6, "migration_required");
    sandbox.run(&["migrate"]).ok();
    assert_eq!(
        schema_v5_row_counts(&sandbox.db_path()),
        before_counts,
        "migration preserves every v5 table row count"
    );
    let evidence_rows: i64 = Connection::open(sandbox.db_path())
        .expect("open migrated fixture")
        .query_row("SELECT COUNT(*) FROM evidence", [], |row| row.get(0))
        .expect("count evidence");
    assert_eq!(evidence_rows, 1, "migration preserves pre-v6 evidence rows");

    let shown = show_stage(&sandbox, &stage);
    assert_eq!(shown["state"], json!("externally_blocked"));
    assert!(
        shown["attempts"][0].get("blocker").is_none(),
        "legacy blocker stays unclassified"
    );
    let refusal = sandbox
        .run(&[
            "stage",
            "claim",
            &stage,
            "--actor",
            "worker",
            "--idempotency-key",
            "legacy-blocked-claim",
        ])
        .failure_reason(5, "invalid_transition", "stage_externally_blocked");
    assert!(refusal["details"]["blocker_class"].is_null());
    assert!(refusal["details"]["unblock_action"].is_null());
    let defer = sandbox.run(&[
        "stage",
        "defer",
        &stage,
        "--reason",
        "later",
        "--expected-stage-version",
        "1",
        "--idempotency-key",
        "legacy-defer-no-deadline",
        "--actor",
        "planner",
    ]);
    let error = defer.failure(2, "usage");
    assert_eq!(error["details"]["field"], json!("until"));
}

#[test]
fn failed_and_blocked_submissions_require_their_reason() {
    let sandbox = Sandbox::new("outcomes");
    let work = seed_work_item(&sandbox);
    let (task, mut version) = create_task(&sandbox, &work, "Outcomes", "task-outcomes");
    let (failed_stage, next) = add_stage(&sandbox, &task, "fails", true, version, "add-fails");
    version = next;
    let (blocked_stage, _) = add_stage(&sandbox, &task, "blocks", true, version, "add-blocks");

    let failed_claim = claim(&sandbox, &failed_stage, "worker-1", "claim-fails", None);
    let failed = sandbox
        .submit(
            &failed_stage,
            Fence {
                claim: &id_of(&failed_claim, "/claim/id"),
                generation: 1,
            },
            "failed",
            &["--reason", "the build broke"],
            "worker-1",
            "submit-failed",
        )
        .ok();
    assert_eq!(
        failed["attempt"]["state"]["submission"]["outcome"],
        json!("failed")
    );
    assert_eq!(
        failed["attempt"]["state"]["submission"]["reason"],
        json!("the build broke")
    );
    // A failed submission carries no review state at all and leaves the stage
    // eligible: only `succeeded` enters review.
    assert!(
        failed["attempt"]["state"]["submission"]
            .get("review")
            .is_none(),
        "a failed submission must not carry a review state: {failed}"
    );

    let blocked_claim = claim(&sandbox, &blocked_stage, "worker-2", "claim-blocks", None);
    let fence = Fence {
        claim: &id_of(&blocked_claim, "/claim/id"),
        generation: 1,
    };
    let attempts_before = show_stage(&sandbox, &blocked_stage)["attempts"]
        .as_array()
        .expect("attempts")
        .len();
    sandbox
        .submit(
            &blocked_stage,
            fence,
            "blocked",
            &["--reason", "waiting on review"],
            "worker-2",
            "submit-blocked-without-class",
        )
        .failure(2, "usage");
    assert_eq!(
        show_stage(&sandbox, &blocked_stage)["attempts"]
            .as_array()
            .unwrap()
            .len(),
        attempts_before
    );
    let equal_action = sandbox
        .submit(
            &blocked_stage,
            fence,
            "blocked",
            &[
                "--reason",
                "waiting on review",
                "--blocker-class",
                "external",
                "--unblock-action",
                "waiting on review",
            ],
            "worker-2",
            "submit-blocked-equal-action",
        )
        .failure(2, "usage");
    assert_eq!(equal_action["details"]["field"], json!("unblock_action"));
    assert_eq!(
        show_stage(&sandbox, &blocked_stage)["attempts"]
            .as_array()
            .unwrap()
            .len(),
        attempts_before
    );
    let blocked = sandbox
        .submit(
            &blocked_stage,
            fence,
            "blocked",
            &[
                "--reason",
                "waiting on review",
                "--blocker-class",
                "external",
                "--unblock-action",
                "resume after dependency publishes",
            ],
            "worker-2",
            "submit-blocked",
        )
        .ok();
    assert_eq!(
        blocked["attempt"]["state"]["submission"]["outcome"],
        json!("blocked")
    );
    assert_eq!(
        show_stage(&sandbox, &failed_stage)["state"],
        json!("eligible")
    );

    // Neither stage may be reviewed: there is nothing pending.
    let shown = show_stage(&sandbox, &failed_stage);
    assert_eq!(shown["state"], json!("eligible"));
    assert_eq!(shown["attempts"].as_array().expect("attempts").len(), 1);
    let shown = show_stage(&sandbox, &blocked_stage);
    assert_eq!(shown["state"], json!("externally_blocked"));
    assert_eq!(shown["eligible"], json!(false));
    assert_eq!(shown["blocker_reason"], json!("waiting on review"));
    assert_eq!(shown["attempts"].as_array().expect("attempts").len(), 1);
    assert_eq!(shown["attempts"][0]["blocker"]["class"], json!("external"));
    assert_eq!(
        shown["attempts"][0]["blocker"]["unblock_action"],
        json!("resume after dependency publishes")
    );
    assert!(
        shown["attempts"][0]["blocker"]["recorded_at_ms"].is_i64(),
        "expected recorded_at_ms on blocker: {shown}"
    );
    assert!(
        shown["attempts"][0]["blocker"].get("recorded_at").is_none(),
        "unexpected legacy recorded_at key: {shown}"
    );
    let refused = sandbox
        .run(&[
            "stage",
            "claim",
            &blocked_stage,
            "--actor",
            "worker-2",
            "--idempotency-key",
            "blocked-plain-claim",
        ])
        .failure_reason(5, "invalid_transition", "stage_externally_blocked");
    assert_eq!(refused["details"]["blocker_class"], json!("external"));
    assert_eq!(
        refused["details"]["unblock_action"],
        json!("resume after dependency publishes")
    );
    let resumed = sandbox
        .run(&[
            "stage",
            "claim",
            &blocked_stage,
            "--actor",
            "worker-2",
            "--idempotency-key",
            "blocked-resume",
            "--resume-blocked",
        ])
        .ok();
    assert_eq!(resumed["attempt"]["attempt_number"], json!(2));
    let second_block = sandbox
        .submit(
            &blocked_stage,
            Fence {
                claim: &id_of(&resumed, "/claim/id"),
                generation: 2,
            },
            "blocked",
            &[
                "--reason",
                "dependency still unavailable",
                "--blocker-class",
                "external",
                "--unblock-action",
                "publish dependency version 2",
            ],
            "worker-2",
            "blocked-again",
        )
        .ok();
    assert_eq!(second_block["attempt"]["attempt_number"], json!(2));
    let again = show_stage(&sandbox, &blocked_stage);
    assert_eq!(again["attempts"].as_array().expect("attempts").len(), 2);
    assert_eq!(again["attempts"][1]["blocker"]["class"], json!("external"));
    assert_eq!(
        again["attempts"][1]["blocker"]["unblock_action"],
        json!("publish dependency version 2")
    );
}

#[test]
fn defer_missing_deadline_and_invalid_submit_blocker_flags_fail_before_opening_db() {
    let sandbox = Sandbox::new("pre-db-usage");
    assert!(!sandbox.db_path().exists());

    let stage_id = StageId::generate().to_string();
    let stage_defer = sandbox
        .run(&[
            "stage",
            "defer",
            &stage_id,
            "--reason",
            "later",
            "--expected-stage-version",
            "1",
            "--idempotency-key",
            "pre-db-stage-defer",
            "--actor",
            "planner",
        ])
        .failure(2, "usage");
    assert_eq!(stage_defer["details"]["field"], json!("until"));
    assert!(!sandbox.db_path().exists());

    let task_id = TaskId::generate().to_string();
    let task_defer = sandbox
        .run(&[
            "task",
            "defer",
            &task_id,
            "--reason",
            "later",
            "--expected-version",
            "1",
            "--idempotency-key",
            "pre-db-task-defer",
            "--actor",
            "planner",
        ])
        .failure(2, "usage");
    assert_eq!(task_defer["details"]["field"], json!("until"));
    assert!(!sandbox.db_path().exists());

    let claim_id = ClaimId::generate().to_string();
    let bad_blocker_class = sandbox
        .run(&[
            "stage",
            "submit",
            &stage_id,
            "--claim-id",
            &claim_id,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--blocker-class",
            "external",
            "--idempotency-key",
            "pre-db-submit-blocker-class",
            "--actor",
            "worker",
        ])
        .failure(2, "usage");
    assert_eq!(
        bad_blocker_class["details"]["field"],
        json!("blocker_class")
    );
    assert!(!sandbox.db_path().exists());

    let bad_unblock_action = sandbox
        .run(&[
            "stage",
            "submit",
            &stage_id,
            "--claim-id",
            &claim_id,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--unblock-action",
            "do something else",
            "--idempotency-key",
            "pre-db-submit-unblock-action",
            "--actor",
            "worker",
        ])
        .failure(2, "usage");
    assert_eq!(
        bad_unblock_action["details"]["field"],
        json!("unblock_action")
    );
    assert!(!sandbox.db_path().exists());
}

#[test]
fn succeeded_submit_enforces_evidence_until_artifact_or_waiver_is_recorded() {
    let sandbox = Sandbox::new("submit-evidence");
    let work = seed_work_item(&sandbox);
    let (task, version) = create_task(&sandbox, &work, "Evidence gate", "task-evidence-gate");
    let (artifact_stage, version) = add_stage(
        &sandbox,
        &task,
        "artifact stage",
        true,
        version,
        "add-artifact-stage",
    );
    let (waived_stage, _) = add_stage(
        &sandbox,
        &task,
        "waived stage",
        true,
        version,
        "add-waived-stage",
    );

    let claimed_artifact = claim(
        &sandbox,
        &artifact_stage,
        "worker-1",
        "claim-artifact-stage",
        None,
    );
    let artifact_claim_id = id_of(&claimed_artifact, "/claim/id");
    let artifact_attempt_id = id_of(&claimed_artifact, "/attempt/id");

    sandbox
        .run(&[
            "stage",
            "submit",
            &artifact_stage,
            "--claim-id",
            &artifact_claim_id,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--actor",
            "worker-1",
            "--idempotency-key",
            "submit-missing-evidence",
        ])
        .failure_reason(5, "invalid_transition", "evidence_required");

    let digest = "a".repeat(64);
    let added = sandbox
        .run(&[
            "evidence",
            "add",
            "--attempt",
            &artifact_attempt_id,
            "--kind",
            "artifact",
            "--artifact",
            "https://artifacts.example/report.json",
            "--sha256",
            &digest,
            "--media-type",
            "application/json",
            "--actor",
            "worker-1",
            "--idempotency-key",
            "add-artifact-evidence",
        ])
        .ok();
    assert_eq!(
        added["evidence"]["reference"],
        json!("https://artifacts.example/report.json")
    );

    let submitted_artifact = sandbox
        .run(&[
            "stage",
            "submit",
            &artifact_stage,
            "--claim-id",
            &artifact_claim_id,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--actor",
            "worker-1",
            "--idempotency-key",
            "submit-with-artifact-evidence",
        ])
        .ok();
    assert_eq!(
        submitted_artifact["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );

    let claimed_waived = claim(
        &sandbox,
        &waived_stage,
        "worker-1",
        "claim-waived-stage",
        None,
    );
    let waived_claim_id = id_of(&claimed_waived, "/claim/id");
    let submitted_waived = sandbox
        .run(&[
            "stage",
            "submit",
            &waived_stage,
            "--claim-id",
            &waived_claim_id,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--no-evidence",
            "--reason",
            "verified without standalone artifact",
            "--actor",
            "worker-1",
            "--idempotency-key",
            "submit-with-no-evidence",
        ])
        .ok();
    assert_eq!(
        submitted_waived["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );
    let shown_waived = show_stage(&sandbox, &waived_stage);
    assert_eq!(shown_waived["attempts"][0]["evidence_waived"], json!(true));
}
