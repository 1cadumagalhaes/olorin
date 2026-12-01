//! Phase 4 CLI — Wave 3 end-to-end tests.
//!
//! Everything here drives the **real compiled binary** (`CARGO_BIN_EXE_olor`):
//! no storage API is called, so the tests prove the assembled command surface —
//! typed argument parsing, the frozen `command` ids, the exit-code mapping, one
//! JSON document per invocation and an always-empty stderr.
//!
//! The cases are the Phase 4 invariants that only a process boundary can prove:
//!
//! * **invariant #12 (durability)** — a finding and the evidence/references
//!   attached to it outlive the task that produced them: they stay readable,
//!   listable and editable after the task closes, while the closed task itself
//!   accepts no new context (`task_closed`, exit 5);
//! * **invariant #13 (explicit binding, read-only status)** — a worktree is
//!   bound to a work item only by `worktree bind`, never by `repo register`,
//!   `stage claim` or any read verb; `olor status` reports the binding, the
//!   repository's active tasks and its unresolved findings without writing
//!   anything;
//! * **usage** — every malformed invocation is `usage`/exit 2 *before* any
//!   database is created;
//! * **read-only storage** — every Phase 4 read verb refuses a missing database
//!   with `storage`/exit 6 and creates nothing.
//!
//! Every case owns a temporary directory: state, HOME and the SQLite file are
//! private to the test, so nothing ever reads or writes a real user state dir.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::sleep;
use std::time::{Duration, SystemTime};

use olorin::ids::{AttemptId, FindingId, RepositoryId, WorkItemId, WorktreeId};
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

/// Lease of the task that must go stale; the sleep beside it must be longer
/// than this even on a loaded machine.
const SHORT_LEASE_MS: i64 = 30;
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
            "olorin-phase4-cli-{label}-{}-{unique}",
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

    /// The one Git checkout every case registers.
    fn repository_dir(&self) -> PathBuf {
        self.root.join("repository")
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

    /// Whether any storage exists at the default path. Written *and* read
    /// commands are checked against this, so a `usage` failure that touches
    /// storage is caught.
    fn database_exists(&self) -> bool {
        self.db_path().exists()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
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

/// Assert success, the frozen envelope id and return `result`.
fn succeeded(run: &Run, command: &str) -> Value {
    assert_eq!(
        run.exit, 0,
        "expected success for {command}, got exit {}: {}",
        run.exit, run.stdout
    );
    let document = run.json();
    assert_eq!(document["ok"], json!(true), "{}", run.stdout);
    assert_eq!(document["command"], json!(command), "{}", run.stdout);
    document["result"].clone()
}

fn id_of(value: &Value, pointer: &str) -> String {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing id at {pointer} in {value}"))
        .to_owned()
}

// ---------------------------------------------------------------------------
// Seeding
// ---------------------------------------------------------------------------

struct Registered {
    repository: String,
    worktree: String,
    path: String,
}

/// One registered repository plus the physical worktree it was registered
/// through.
fn register(sandbox: &Sandbox) -> Registered {
    let repository_dir = sandbox.repository_dir();
    fs::create_dir_all(&repository_dir).expect("repository directory");
    let output = Process::new("git")
        .args(["init", "--quiet"])
        .current_dir(&repository_dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .output()
        .expect("git is required for the CLI tests");
    assert!(output.status.success(), "git init failed");

    let path = repository_dir
        .to_str()
        .expect("test paths are UTF-8")
        .to_owned();
    let registered = succeeded(
        &sandbox.run(&[
            "repo",
            "register",
            "--idempotency-key",
            "register-1",
            "--actor",
            "owner-1",
            "--path",
            &path,
        ]),
        "repo.register",
    );
    Registered {
        repository: id_of(&registered, "/repository/id"),
        worktree: id_of(&registered, "/worktrees/0/id"),
        path,
    }
}

fn create_work(sandbox: &Sandbox, repository: &str, title: &str, key: &str) -> String {
    let created = succeeded(
        &sandbox.run(&[
            "work",
            "create",
            "--idempotency-key",
            key,
            "--actor",
            "owner-1",
            "--title",
            title,
            "--repository",
            repository,
        ]),
        "work.create",
    );
    id_of(&created, "/work_item/id")
}

/// One `task create --simple` chain: task, its single stage, and — when
/// `lease_ms` is given — the initial claim and its `active` attempt.
struct SimpleTask {
    task: String,
    stage: String,
    claim: Option<String>,
    attempt: Option<String>,
}

fn create_simple_task(
    sandbox: &Sandbox,
    work: &str,
    title: &str,
    key: &str,
    lease_ms: Option<i64>,
) -> SimpleTask {
    let mut args = vec![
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
        "--simple",
    ];
    let lease = lease_ms.map(|value| value.to_string());
    if let Some(lease) = lease.as_deref() {
        args.extend_from_slice(&["--claim", "--lease-ms", lease]);
    }

    let created = succeeded(&sandbox.run(&args), "task.create");
    let claim = created
        .pointer("/initial_claim/claim/id")
        .map(|_| id_of(&created, "/initial_claim/claim/id"));
    let attempt = created
        .pointer("/initial_claim/attempt/id")
        .map(|_| id_of(&created, "/initial_claim/attempt/id"));
    SimpleTask {
        task: id_of(&created, "/task/id"),
        stage: id_of(&created, "/stages/0/id"),
        claim,
        attempt,
    }
}

/// A task with two required stages where the second waits on the first: one
/// eligible stage and one blocked by dependencies.
struct BlockedTask {
    task: String,
    predecessor: String,
    dependent: String,
}

fn create_blocked_task(sandbox: &Sandbox, work: &str) -> BlockedTask {
    let created = succeeded(
        &sandbox.run(&[
            "task",
            "create",
            "--idempotency-key",
            "task-blocked",
            "--actor",
            "owner-1",
            "--work",
            work,
            "--title",
            "Blocked by a predecessor",
        ]),
        "task.create",
    );
    let task = id_of(&created, "/task/id");

    let first = succeeded(
        &sandbox.run(&[
            "stage",
            "add",
            "--task",
            &task,
            "--title",
            "Predecessor",
            "--required",
            "--expected-task-version",
            "1",
            "--idempotency-key",
            "stage-predecessor",
            "--actor",
            "owner-1",
        ]),
        "stage.add",
    );
    let predecessor = id_of(&first, "/stage/id");
    let after_predecessor = first["task_version"].as_i64().expect("task version");

    let second = succeeded(
        &sandbox.run(&[
            "stage",
            "add",
            "--task",
            &task,
            "--title",
            "Dependent",
            "--required",
            "--expected-task-version",
            &after_predecessor.to_string(),
            "--idempotency-key",
            "stage-dependent",
            "--actor",
            "owner-1",
        ]),
        "stage.add",
    );
    let dependent = id_of(&second, "/stage/id");
    let after_dependent = second["task_version"].as_i64().expect("task version");

    succeeded(
        &sandbox.run(&[
            "stage",
            "depends",
            "add",
            &dependent,
            "--on",
            &predecessor,
            "--expected-task-version",
            &after_dependent.to_string(),
            "--idempotency-key",
            "depends-1",
            "--actor",
            "owner-1",
        ]),
        "stage.depends.add",
    );

    BlockedTask {
        task,
        predecessor,
        dependent,
    }
}

// ---------------------------------------------------------------------------
// Assertions
// ---------------------------------------------------------------------------

/// The read-only repo-aware workflow block of `olor status`.
fn workflow(sandbox: &Sandbox, path: &str) -> Value {
    succeeded(&sandbox.run(&["status", "--path", path]), "status")["workflow"].clone()
}

/// One active task of the workflow summary.
fn active_task<'a>(workflow: &'a Value, task: &str) -> &'a Value {
    let summary = &workflow["summary"];
    summary["active_tasks"]
        .as_array()
        .unwrap_or_else(|| panic!("no active tasks in {summary}"))
        .iter()
        .find(|entry| entry["task_id"] == json!(task))
        .unwrap_or_else(|| panic!("task {task} missing from {summary}"))
}

/// Identity of the database file: size and modification time. Used to prove a
/// read verb wrote nothing at all.
fn file_stamp(path: &Path) -> (u64, Option<SystemTime>) {
    let metadata = fs::metadata(path).expect("database metadata");
    (metadata.len(), metadata.modified().ok())
}

// ---------------------------------------------------------------------------
// Invariant #12 — findings outlive the task that produced them
// ---------------------------------------------------------------------------

#[test]
fn findings_and_their_context_outlive_the_task() {
    let sandbox = Sandbox::new("finding-durability");
    let registered = register(&sandbox);
    let work = create_work(
        &sandbox,
        &registered.repository,
        "Durable context",
        "work-1",
    );
    let simple = create_simple_task(&sandbox, &work, "Ship the fix", "task-1", Some(60_000));
    let attempt = simple.attempt.clone().expect("initial attempt");
    let claim = simple.claim.clone().expect("initial claim");

    // One finding, linked to all four origin levels.
    let added = succeeded(
        &sandbox.run(&[
            "finding",
            "add",
            "--repository",
            &registered.repository,
            "--title",
            "Retry loop drops the last attempt",
            "--description",
            "observed after three consecutive failures",
            "--work",
            &work,
            "--task",
            &simple.task,
            "--stage",
            &simple.stage,
            "--attempt",
            &attempt,
            "--idempotency-key",
            "finding-1",
            "--actor",
            "owner-1",
            "--session",
            "session-1",
            "--harness",
            "harness-1",
        ]),
        "finding.add",
    );
    assert_eq!(
        added["finding"]["repository_id"],
        json!(registered.repository)
    );
    assert_eq!(added["finding"]["disposition"], json!("open"));
    assert_eq!(added["finding"]["disposition_reason"], Value::Null);
    assert_eq!(added["finding"]["version"], json!(1));
    assert_eq!(added["finding"]["origin"]["work_item_id"], json!(work));
    assert_eq!(added["finding"]["origin"]["task_id"], json!(simple.task));
    assert_eq!(added["finding"]["origin"]["stage_id"], json!(simple.stage));
    assert_eq!(added["finding"]["origin"]["attempt_id"], json!(attempt));
    assert_eq!(
        added["finding"]["created_by"]["session"],
        json!("session-1")
    );
    let finding = id_of(&added, "/finding/id");

    // Evidence and references on the attempt and on the finding itself.
    let attempt_evidence = succeeded(
        &sandbox.run(&[
            "evidence",
            "add",
            "--attempt",
            &attempt,
            "--kind",
            "log",
            "--ref",
            "artifacts/run.log",
            "--description",
            "the full execution log",
            "--idempotency-key",
            "evidence-attempt",
            "--actor",
            "owner-1",
        ]),
        "evidence.add",
    );
    assert_eq!(
        attempt_evidence["evidence"]["target"]["entity"],
        json!("attempt")
    );
    assert_eq!(
        attempt_evidence["evidence"]["reference"],
        json!("artifacts/run.log")
    );
    succeeded(
        &sandbox.run(&[
            "evidence",
            "add",
            "--finding",
            &finding,
            "--kind",
            "snippet",
            "--inline",
            "panicked at retry.rs:88",
            "--source",
            "agent stderr",
            "--idempotency-key",
            "evidence-finding",
            "--actor",
            "owner-1",
        ]),
        "evidence.add",
    );
    succeeded(
        &sandbox.run(&[
            "ref",
            "add",
            "--attempt",
            &attempt,
            "--system",
            "github",
            "--external-id",
            "acme/olorin#12",
            "--url",
            "https://example.test/acme/olorin/pull/12",
            "--title",
            "Pull request 12",
            "--idempotency-key",
            "ref-attempt",
            "--actor",
            "owner-1",
        ]),
        "ref.add",
    );
    succeeded(
        &sandbox.run(&[
            "ref",
            "add",
            "--finding",
            &finding,
            "--system",
            "linear",
            "--url",
            "https://example.test/linear/OLO-7",
            "--idempotency-key",
            "ref-finding",
            "--actor",
            "owner-1",
        ]),
        "ref.add",
    );

    // The task finishes and closes: the finding is what remains.
    let closed = succeeded(
        &sandbox.run(&[
            "stage",
            "submit",
            &simple.stage,
            "--claim-id",
            &claim,
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--no-evidence",
            "--reason",
            "legacy test fixture has no evidence",
            "--self-accept",
            "--complete-task",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "submit-1",
        ]),
        "stage.submit",
    );
    assert_eq!(closed["task_status"]["state"], json!("completed"));

    // Readable, with exactly its own evidence and references.
    let detail = succeeded(&sandbox.run(&["finding", "show", &finding]), "finding.show");
    assert_eq!(detail["finding"]["id"], json!(finding));
    assert_eq!(detail["finding"]["disposition"], json!("open"));
    let evidence = detail["evidence"].as_array().expect("evidence");
    assert_eq!(
        evidence.len(),
        1,
        "only the finding's own evidence: {detail}"
    );
    assert_eq!(evidence[0]["kind"], json!("snippet"));
    assert_eq!(evidence[0]["inline_text"], json!("panicked at retry.rs:88"));
    let external_refs = detail["external_refs"].as_array().expect("external refs");
    assert_eq!(
        external_refs.len(),
        1,
        "only the finding's own references: {detail}"
    );
    assert_eq!(external_refs[0]["system"], json!("linear"));

    // Still listable as unresolved, and still counted by `olor status`.
    let listed = succeeded(
        &sandbox.run(&[
            "finding",
            "list",
            "--repository",
            &registered.repository,
            "--unresolved-only",
        ]),
        "finding.list",
    );
    assert_eq!(listed["findings"].as_array().expect("findings").len(), 1);
    assert_eq!(id_of(&listed, "/findings/0/id"), finding);

    let after_closure = workflow(&sandbox, &registered.path);
    assert_eq!(after_closure["implemented"], json!(true));
    assert_eq!(
        after_closure["summary"]["repository_id"],
        json!(registered.repository)
    );
    assert_eq!(
        after_closure["summary"]["active_tasks"],
        json!([]),
        "a completed task is not active"
    );
    assert_eq!(after_closure["summary"]["unresolved_findings"], json!(1));
    assert_eq!(after_closure["summary"]["bound_work_item_id"], Value::Null);

    // Independently editable after the task is gone: open -> deferred -> resolved.
    let deferred = succeeded(
        &sandbox.run(&[
            "finding",
            "update",
            &finding,
            "--expected-version",
            "1",
            "--disposition",
            "deferred",
            "--reason",
            "waiting for the retry redesign",
            "--idempotency-key",
            "finding-defer",
            "--actor",
            "owner-1",
        ]),
        "finding.update",
    );
    assert_eq!(deferred["applied"], json!(true));
    assert_eq!(deferred["finding"]["disposition"], json!("deferred"));
    assert_eq!(
        deferred["finding"]["disposition_reason"],
        json!("waiting for the retry redesign")
    );
    assert_eq!(deferred["finding"]["version"], json!(2));

    let resolved = succeeded(
        &sandbox.run(&[
            "finding",
            "update",
            &finding,
            "--expected-version",
            "2",
            "--disposition",
            "resolved",
            "--idempotency-key",
            "finding-resolve",
            "--actor",
            "owner-1",
        ]),
        "finding.update",
    );
    assert_eq!(resolved["applied"], json!(true));
    assert_eq!(resolved["finding"]["disposition"], json!("resolved"));
    assert_eq!(resolved["finding"]["version"], json!(3));

    // A stale expected version is a conflict, never a silent overwrite.
    let stale = sandbox.run(&[
        "finding",
        "update",
        &finding,
        "--expected-version",
        "1",
        "--title",
        "Late overwrite",
        "--idempotency-key",
        "finding-stale",
        "--actor",
        "owner-1",
    ]);
    let stale_error = stale.failure_reason(4, "conflict", "stale_version");
    assert_eq!(stale_error["details"]["current_version"], json!(3));

    // Resolved is not unresolved: the counter and the list agree, and the
    // finding itself is still stored.
    let unresolved = succeeded(
        &sandbox.run(&[
            "finding",
            "list",
            "--repository",
            &registered.repository,
            "--unresolved-only",
        ]),
        "finding.list",
    );
    assert_eq!(unresolved["findings"], json!([]));
    let every_finding = succeeded(&sandbox.run(&["finding", "list"]), "finding.list");
    assert_eq!(
        every_finding["findings"]
            .as_array()
            .expect("findings")
            .len(),
        1
    );
    assert_eq!(
        every_finding["findings"][0]["disposition"],
        json!("resolved")
    );
    let resolved_only = succeeded(
        &sandbox.run(&["finding", "list", "--disposition", "resolved"]),
        "finding.list",
    );
    assert_eq!(
        resolved_only["findings"]
            .as_array()
            .expect("findings")
            .len(),
        1
    );
    assert_eq!(
        workflow(&sandbox, &registered.path)["summary"]["unresolved_findings"],
        json!(0)
    );

    // The finding keeps accepting context after the task closed; the closed
    // task and its stage/attempt accept nothing more.
    succeeded(
        &sandbox.run(&[
            "evidence",
            "add",
            "--finding",
            &finding,
            "--kind",
            "note",
            "--inline",
            "closed, but still documented",
            "--idempotency-key",
            "evidence-after-closure",
            "--actor",
            "owner-1",
        ]),
        "evidence.add",
    );
    succeeded(
        &sandbox.run(&[
            "ref",
            "add",
            "--finding",
            &finding,
            "--system",
            "github",
            "--url",
            "https://example.test/acme/olorin/issues/99",
            "--idempotency-key",
            "ref-finding-after-closure",
            "--actor",
            "owner-1",
        ]),
        "ref.add",
    );
    // A work item is not closed by its task, so it still accepts references.
    succeeded(
        &sandbox.run(&[
            "ref",
            "add",
            "--work",
            &work,
            "--system",
            "github",
            "--url",
            "https://example.test/acme/olorin/issues/100",
            "--idempotency-key",
            "ref-work-after-closure",
            "--actor",
            "owner-1",
        ]),
        "ref.add",
    );

    let detail_after = succeeded(&sandbox.run(&["finding", "show", &finding]), "finding.show");
    assert_eq!(
        detail_after["evidence"].as_array().expect("evidence").len(),
        2
    );
    assert_eq!(
        detail_after["external_refs"]
            .as_array()
            .expect("external refs")
            .len(),
        2
    );

    let late_evidence = sandbox.run(&[
        "evidence",
        "add",
        "--attempt",
        &attempt,
        "--kind",
        "log",
        "--ref",
        "artifacts/late.log",
        "--idempotency-key",
        "evidence-late",
        "--actor",
        "owner-1",
    ]);
    let late_evidence = succeeded(&late_evidence, "evidence.add");
    assert_eq!(late_evidence["evidence"]["late"], json!(true));
    assert_eq!(
        late_evidence["next_actions"][0]["code"],
        json!("finding-add")
    );
    for (target, value) in [
        ("--task", simple.task.as_str()),
        ("--stage", simple.stage.as_str()),
        ("--attempt", attempt.as_str()),
    ] {
        let late_ref = sandbox.run(&[
            "ref",
            "add",
            target,
            value,
            "--system",
            "github",
            "--url",
            "https://example.test/acme/olorin/issues/101",
            "--idempotency-key",
            &format!("ref-late-{target}"),
            "--actor",
            "owner-1",
        ]);
        late_ref.failure_reason(5, "invalid_transition", "task_closed");
    }

    // And the evidence/ref lists of the closed attempt still read back.
    let attempt_evidence_list = succeeded(
        &sandbox.run(&["evidence", "list", "--attempt", &attempt]),
        "evidence.list",
    );
    assert_eq!(attempt_evidence_list["target"]["entity"], json!("attempt"));
    assert_eq!(
        attempt_evidence_list["evidence"]
            .as_array()
            .expect("evidence")
            .len(),
        2
    );
    assert_eq!(attempt_evidence_list["evidence"][1]["late"], json!(true));
    let attempt_refs = succeeded(
        &sandbox.run(&["ref", "list", "--attempt", &attempt]),
        "ref.list",
    );
    assert_eq!(attempt_refs["target"]["entity"], json!("attempt"));
    assert_eq!(
        attempt_refs["external_refs"]
            .as_array()
            .expect("external refs")
            .len(),
        1
    );
}

// ---------------------------------------------------------------------------
// Invariant #13 — explicit binding and a read-only status
// ---------------------------------------------------------------------------

#[test]
fn worktree_binding_is_explicit_and_status_stays_read_only() {
    let sandbox = Sandbox::new("worktree-binding");
    let registered = register(&sandbox);
    let first_work = create_work(
        &sandbox,
        &registered.repository,
        "Bound objective",
        "work-1",
    );
    let second_work = create_work(
        &sandbox,
        &registered.repository,
        "Other objective",
        "work-2",
    );

    // An unbound worktree: status says so and never invents a binding.
    let unbound = workflow(&sandbox, &registered.path);
    assert_eq!(unbound["implemented"], json!(true));
    assert_eq!(unbound["summary"]["bound_work_item_id"], Value::Null);
    assert_eq!(unbound["summary"]["active_tasks"], json!([]));
    assert_eq!(
        succeeded(&sandbox.run(&["work", "show", &first_work]), "work.show")["bound_worktree_ids"],
        json!([])
    );

    // One task per stage shape the summary must classify.
    let eligible = create_simple_task(&sandbox, &first_work, "Eligible", "task-eligible", None);
    let claimed = create_simple_task(
        &sandbox,
        &first_work,
        "Claimed",
        "task-claimed",
        Some(60_000),
    );
    let stale = create_simple_task(
        &sandbox,
        &first_work,
        "Stale",
        "task-stale",
        Some(SHORT_LEASE_MS),
    );
    let submitted = create_simple_task(
        &sandbox,
        &first_work,
        "Submitted",
        "task-submitted",
        Some(60_000),
    );
    succeeded(
        &sandbox.run(&[
            "stage",
            "submit",
            &submitted.stage,
            "--claim-id",
            submitted.claim.as_deref().expect("submit claim"),
            "--generation",
            "1",
            "--outcome",
            "succeeded",
            "--no-evidence",
            "--reason",
            "legacy test fixture has no evidence",
            "--actor",
            "owner-1",
            "--idempotency-key",
            "submit-1",
        ]),
        "stage.submit",
    );
    let blocked = create_blocked_task(&sandbox, &first_work);
    // A second work item of the same repository: the summary is repository
    // scoped, so its open task is reported too.
    let other = create_simple_task(&sandbox, &second_work, "W2 task", "task-w2", None);
    sleep(STALE_SLEEP);

    // Binding happens only through the explicit write verb.
    let bind = [
        "worktree",
        "bind",
        &registered.worktree,
        "--work",
        &first_work,
        "--idempotency-key",
        "bind-1",
        "--actor",
        "owner-1",
    ];
    let bound = sandbox.run(&bind);
    let applied = succeeded(&bound, "worktree.bind");
    assert_eq!(applied["applied"], json!(true));
    assert_eq!(
        applied["binding"]["worktree_id"],
        json!(registered.worktree)
    );
    assert_eq!(applied["binding"]["work_item_id"], json!(first_work));

    // The same request replays byte for byte; a fresh key is a no-op.
    let replay = sandbox.run(&bind);
    assert_eq!(replay.stdout, bound.stdout, "replay must be byte-identical");
    let noop = succeeded(
        &sandbox.run(&[
            "worktree",
            "bind",
            &registered.worktree,
            "--work",
            &first_work,
            "--idempotency-key",
            "bind-2",
            "--actor",
            "owner-1",
        ]),
        "worktree.bind",
    );
    assert_eq!(noop["applied"], json!(false));

    // Re-binding to a different work item is refused, not silently replaced.
    let conflicting = sandbox.run(&[
        "worktree",
        "bind",
        &registered.worktree,
        "--work",
        &second_work,
        "--idempotency-key",
        "bind-3",
        "--actor",
        "owner-1",
    ]);
    let conflict = conflicting.failure_reason(4, "conflict", "worktree_already_bound");
    assert_eq!(
        conflict["details"]["worktree_id"],
        json!(registered.worktree)
    );
    assert_eq!(
        conflict["details"]["current_work_item_id"],
        json!(first_work)
    );

    // Work items expose their bindings.
    assert_eq!(
        succeeded(&sandbox.run(&["work", "show", &first_work]), "work.show")["bound_worktree_ids"],
        json!([registered.worktree])
    );
    assert_eq!(
        succeeded(&sandbox.run(&["work", "show", &second_work]), "work.show")["bound_worktree_ids"],
        json!([])
    );

    // Status reports the binding and every stage shape without writing.
    let stamp_before = file_stamp(&sandbox.db_path());
    let summary = workflow(&sandbox, &registered.path);
    let summary_again = workflow(&sandbox, &registered.path);
    // Claim age is intentionally computed against each read's snapshot time;
    // compare the stable status shape while checking ages remain populated.
    let mut stable_summary = summary.clone();
    let mut stable_summary_again = summary_again.clone();
    for (first, second) in [(&mut stable_summary, &mut stable_summary_again)] {
        for task in first["summary"]["active_tasks"]
            .as_array_mut()
            .expect("active tasks")
        {
            for stage in task["stages"].as_array_mut().expect("stages") {
                if !stage["claim_age_ms"].is_null() {
                    assert!(stage["claim_age_ms"].as_i64().unwrap() >= 0);
                    stage["claim_age_ms"] = Value::Null;
                }
            }
        }
        for task in second["summary"]["active_tasks"]
            .as_array_mut()
            .expect("active tasks")
        {
            for stage in task["stages"].as_array_mut().expect("stages") {
                stage["claim_age_ms"] = Value::Null;
            }
        }
    }
    assert_eq!(
        stable_summary, stable_summary_again,
        "status must not mutate state"
    );
    assert_eq!(
        file_stamp(&sandbox.db_path()),
        stamp_before,
        "status wrote to the database file"
    );

    assert_eq!(
        summary["summary"]["bound_work_item_id"],
        json!(first_work),
        "the bound work item is reported: {summary}"
    );
    assert_eq!(
        summary["summary"]["stage_counts"],
        json!({
            "eligible": 3,
            "claimed": 1,
            "stale": 1,
            "submitted": 1,
            "blocked_by_dependencies": 1,
            "externally_blocked": 0,
            "externally_blocked_unclassified": 0,
            "deferred": 0,
            "accepted": 0,
        })
    );
    assert_eq!(
        active_task(&summary, &eligible.task)["eligible_stage_ids"],
        json!([eligible.stage])
    );
    assert_eq!(
        active_task(&summary, &claimed.task)["claimed_stage_ids"],
        json!([claimed.stage])
    );
    assert_eq!(
        active_task(&summary, &stale.task)["stale_stage_ids"],
        json!([stale.stage])
    );
    assert_eq!(
        active_task(&summary, &submitted.task)["submitted_stage_ids"],
        json!([submitted.stage])
    );
    let blocked_task = active_task(&summary, &blocked.task);
    assert_eq!(
        blocked_task["eligible_stage_ids"],
        json!([blocked.predecessor]),
        "the dependent stage ({}) is blocked by its predecessor, not eligible",
        blocked.dependent
    );
    assert_eq!(blocked_task["claimed_stage_ids"], json!([]));
    assert_eq!(blocked_task["submitted_stage_ids"], json!([]));
    assert_eq!(
        active_task(&summary, &other.task)["eligible_stage_ids"],
        json!([other.stage])
    );
    assert_eq!(
        active_task(&summary, &other.task)["work_item_id"],
        json!(second_work)
    );

    // Unbinding reports the previous binding; a second unbind is `not_found`.
    let unbound_now = succeeded(
        &sandbox.run(&[
            "worktree",
            "unbind",
            &registered.worktree,
            "--idempotency-key",
            "unbind-1",
            "--actor",
            "owner-1",
        ]),
        "worktree.unbind",
    );
    assert_eq!(unbound_now["worktree_id"], json!(registered.worktree));
    assert_eq!(unbound_now["previous_work_item_id"], json!(first_work));
    let unbound_again = sandbox.run(&[
        "worktree",
        "unbind",
        &registered.worktree,
        "--idempotency-key",
        "unbind-2",
        "--actor",
        "owner-1",
    ]);
    unbound_again.failure_reason(3, "not_found", "worktree_not_bound");
    assert_eq!(
        workflow(&sandbox, &registered.path)["summary"]["bound_work_item_id"],
        Value::Null
    );

    // Only after the unbind may the worktree take the second objective.
    let rebound = succeeded(
        &sandbox.run(&[
            "worktree",
            "bind",
            &registered.worktree,
            "--work",
            &second_work,
            "--idempotency-key",
            "bind-4",
            "--actor",
            "owner-1",
        ]),
        "worktree.bind",
    );
    assert_eq!(rebound["applied"], json!(true));
    assert_eq!(rebound["binding"]["work_item_id"], json!(second_work));
    assert_eq!(
        workflow(&sandbox, &registered.path)["summary"]["bound_work_item_id"],
        json!(second_work)
    );
}

// ---------------------------------------------------------------------------
// Usage — validation precedes storage
// ---------------------------------------------------------------------------

#[test]
fn malformed_write_verbs_fail_before_storage_exists() {
    let sandbox = Sandbox::new("usage");
    let attempt = AttemptId::generate().to_string();
    let finding = FindingId::generate().to_string();
    let work = WorkItemId::generate().to_string();
    let worktree = WorktreeId::generate().to_string();
    let repository = RepositoryId::generate().to_string();

    // `details.field` is asserted where the contract names one; clap's own
    // rejections carry no `details`.
    let cases: Vec<(Vec<String>, Option<&str>)> = vec![
        // At least one of --ref/--inline, and exactly one target.
        (
            vec![
                "evidence",
                "add",
                "--attempt",
                &attempt,
                "--kind",
                "log",
                "--idempotency-key",
                "usage-1",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("evidence"),
        ),
        (
            vec![
                "evidence",
                "add",
                "--kind",
                "log",
                "--ref",
                "a.log",
                "--idempotency-key",
                "usage-2",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("target"),
        ),
        (
            vec!["evidence", "list"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            Some("target"),
        ),
        (
            vec![
                "evidence",
                "add",
                "--attempt",
                &attempt,
                "--finding",
                &finding,
                "--kind",
                "log",
                "--ref",
                "a.log",
                "--idempotency-key",
                "usage-3",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            None,
        ),
        // At least one of --external-id/--url, and exactly one target.
        (
            vec![
                "ref",
                "add",
                "--finding",
                &finding,
                "--system",
                "github",
                "--idempotency-key",
                "usage-4",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("reference"),
        ),
        (
            vec![
                "ref",
                "add",
                "--work",
                &work,
                "--task",
                &work,
                "--system",
                "github",
                "--url",
                "https://example.test/1",
                "--idempotency-key",
                "usage-5",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("target"),
        ),
        (
            vec![
                "ref",
                "add",
                "--system",
                "github",
                "--url",
                "https://example.test/1",
                "--idempotency-key",
                "usage-5b",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("target"),
        ),
        (
            vec!["ref", "list"].into_iter().map(str::to_owned).collect(),
            Some("target"),
        ),
        // Field validators run before storage is opened.
        (
            vec![
                "evidence",
                "add",
                "--attempt",
                &attempt,
                "--kind",
                "",
                "--ref",
                "a.log",
                "--idempotency-key",
                "usage-6",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("kind"),
        ),
        (
            vec![
                "ref",
                "add",
                "--finding",
                &finding,
                "--system",
                "not a system",
                "--url",
                "https://example.test/1",
                "--idempotency-key",
                "usage-7",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("system"),
        ),
        (
            vec![
                "finding",
                "add",
                "--repository",
                &repository,
                "--title",
                "",
                "--idempotency-key",
                "usage-8",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("title"),
        ),
        // dismissed/deferred never stand without a reason.
        (
            vec![
                "finding",
                "update",
                &finding,
                "--expected-version",
                "1",
                "--disposition",
                "dismissed",
                "--idempotency-key",
                "usage-9",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("reason"),
        ),
        (
            vec![
                "finding",
                "update",
                &finding,
                "--expected-version",
                "1",
                "--disposition",
                "deferred",
                "--idempotency-key",
                "usage-10",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("reason"),
        ),
        // clap-rejected flag pairs and missing required flags.
        (
            vec![
                "finding",
                "update",
                &finding,
                "--expected-version",
                "1",
                "--description",
                "x",
                "--clear-description",
                "--idempotency-key",
                "usage-11",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            None,
        ),
        (
            vec![
                "finding",
                "update",
                &finding,
                "--expected-version",
                "1",
                "--reason",
                "x",
                "--clear-reason",
                "--idempotency-key",
                "usage-12",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            None,
        ),
        (
            vec![
                "finding",
                "list",
                "--disposition",
                "open",
                "--unresolved-only",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            None,
        ),
        (
            vec!["finding", "list", "--disposition", "sideways"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            None,
        ),
        (
            vec![
                "finding",
                "add",
                "--title",
                "no repository",
                "--idempotency-key",
                "usage-13",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            None,
        ),
        (
            vec![
                "worktree",
                "bind",
                &worktree,
                "--idempotency-key",
                "usage-14",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            None,
        ),
        (
            vec!["worktree", "unbind", &worktree]
                .into_iter()
                .map(str::to_owned)
                .collect(),
            None,
        ),
        (
            vec![
                "finding",
                "update",
                &finding,
                "--expected-version",
                "1",
                "--disposition",
                "dismissed",
                "--clear-reason",
                "--idempotency-key",
                "usage-15",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("reason"),
        ),
        (
            vec![
                "finding",
                "update",
                &finding,
                "--expected-version",
                "1",
                "--disposition",
                "open",
                "--reason",
                "not allowed when open",
                "--idempotency-key",
                "usage-16",
                "--actor",
                "owner-1",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            Some("reason"),
        ),
    ];

    for (case, field) in cases {
        let borrowed: Vec<&str> = case.iter().map(String::as_str).collect();
        let error = sandbox.run(&borrowed).failure(2, "usage");
        let label = case.join(" ");
        if let Some(field) = field {
            assert_eq!(error["details"]["field"], json!(field), "{label}");
        }
        assert!(
            !sandbox.database_exists(),
            "`{label}` must not create storage"
        );
    }
}

#[test]
fn malformed_ids_fail_before_storage_exists() {
    let sandbox = Sandbox::new("usage-ids");
    let work = WorkItemId::generate().to_string();
    let finding = FindingId::generate().to_string();
    let attempt = AttemptId::generate().to_string();
    let worktree = WorktreeId::generate().to_string();

    // The wrong prefix, or an id-shaped string that is not a UUID.
    let cases: [Vec<String>; 8] = [
        // `ev_` where a finding id is expected.
        vec![
            "finding".to_owned(),
            "show".to_owned(),
            attempt.replacen("att_", "ev_", 1),
        ],
        // `ref_` where a finding id is expected.
        vec![
            "ref".to_owned(),
            "list".to_owned(),
            "--finding".to_owned(),
            work.clone().replacen("work_", "ref_", 1),
        ],
        // `find_` where a worktree id is expected.
        vec![
            "worktree".to_owned(),
            "bind".to_owned(),
            finding.clone(),
            "--work".to_owned(),
            work.clone(),
            "--idempotency-key".to_owned(),
            "bad-1".to_owned(),
            "--actor".to_owned(),
            "owner-1".to_owned(),
        ],
        // `worktree_id` without the prefix.
        vec![
            "worktree".to_owned(),
            "unbind".to_owned(),
            worktree.trim_start_matches("wt_").to_owned(),
            "--idempotency-key".to_owned(),
            "bad-2".to_owned(),
            "--actor".to_owned(),
            "owner-1".to_owned(),
        ],
        // Not a UUID at all.
        vec![
            "evidence".to_owned(),
            "list".to_owned(),
            "--attempt".to_owned(),
            "att_not-a-uuid".to_owned(),
        ],
        vec![
            "finding".to_owned(),
            "update".to_owned(),
            "find_not-a-uuid".to_owned(),
            "--expected-version".to_owned(),
            "1".to_owned(),
            "--title".to_owned(),
            "x".to_owned(),
            "--idempotency-key".to_owned(),
            "bad-3".to_owned(),
            "--actor".to_owned(),
            "owner-1".to_owned(),
        ],
        vec![
            "finding".to_owned(),
            "add".to_owned(),
            "--repository".to_owned(),
            "repo_not-a-uuid".to_owned(),
            "--title".to_owned(),
            "x".to_owned(),
            "--idempotency-key".to_owned(),
            "bad-4".to_owned(),
            "--actor".to_owned(),
            "owner-1".to_owned(),
        ],
        vec![
            "finding".to_owned(),
            "add".to_owned(),
            "--repository".to_owned(),
            finding.clone(),
            "--title".to_owned(),
            "x".to_owned(),
            "--idempotency-key".to_owned(),
            "bad-5".to_owned(),
            "--actor".to_owned(),
            "owner-1".to_owned(),
        ],
    ];

    for case in cases {
        let borrowed: Vec<&str> = case.iter().map(String::as_str).collect();
        let error = sandbox.run(&borrowed).failure(2, "usage");
        assert!(
            error["details"]["id"].is_string(),
            "`{}` must report the offending id: {error}",
            case.join(" ")
        );
        assert!(
            !sandbox.database_exists(),
            "`{}` must not create storage",
            case.join(" ")
        );
    }
}

// ---------------------------------------------------------------------------
// Read-only storage
// ---------------------------------------------------------------------------

#[test]
fn read_verbs_require_an_existing_database() {
    let sandbox = Sandbox::new("missing-database");
    let attempt = AttemptId::generate().to_string();
    let finding = FindingId::generate().to_string();
    let work = WorkItemId::generate().to_string();

    let cases: [Vec<String>; 4] = [
        vec!["finding".to_owned(), "list".to_owned()],
        vec!["finding".to_owned(), "show".to_owned(), finding],
        vec![
            "evidence".to_owned(),
            "list".to_owned(),
            "--attempt".to_owned(),
            attempt,
        ],
        vec![
            "ref".to_owned(),
            "list".to_owned(),
            "--work".to_owned(),
            work,
        ],
    ];

    for case in cases {
        let borrowed: Vec<&str> = case.iter().map(String::as_str).collect();
        let error = sandbox
            .run(&borrowed)
            .failure_reason(6, "storage", "missing");
        assert!(
            error["details"]["db_path"].is_string(),
            "`{}` must name the missing database: {error}",
            case.join(" ")
        );
        assert!(
            !sandbox.database_exists(),
            "`{}` must not create storage",
            case.join(" ")
        );
    }
}
