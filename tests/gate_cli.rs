//! `olor gate` — the pre-stop decision, exercised through the binary.
//!
//! The gate is a decision, not a report: the JSON is the answer and the exit
//! code is the consequence (0 may stop, 10 may not). Every test here builds
//! durable state with the library, then reads it through the process so the
//! exit code, the envelope and the read-only guarantee are what is proven.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use olorin::discovery;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{RepositoryId, StageId, WorkItemId};
use olorin::models::{
    AcceptAttemptRequest, ActorMetadata, AddStageRequest, BlockerClass, ClaimExecutionOutcome,
    ClaimStageRequest, CreateTaskRequest, CreateWorkItemRequest, DeferStageRequest,
    RegisterRepositoryRequest, StageEditOutcome, SubmitAttemptRequest, SubmitOutcomeKind,
    TaskRecord,
};
use olorin::storage::Database;
use olorin::time::{LeaseDuration, Timestamp};
use olorin::version::Version;
use serde_json::{Value, json};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "olorin-gate-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("home")).unwrap();
        fs::create_dir_all(path.join("state")).unwrap();
        Self(path)
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("state/olorin/olorin.sqlite3")
    }

    fn repo(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "--quiet"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        path
    }

    fn run(&self, path: &Path, extra: &[&str]) -> (i32, Value) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_olor"));
        cmd.args(["gate", "--db-path"])
            .arg(self.db_path())
            .arg("--path")
            .arg(path)
            .args(extra)
            .env_remove("OLOR_ACTOR")
            .env_remove("OLOR_SESSION")
            .env_remove("OLOR_HARNESS")
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("OLOR_TELEMETRY", "0");
        let out = cmd.output().unwrap();
        assert!(
            out.stderr.is_empty(),
            "gate wrote to stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        (
            out.status.code().unwrap(),
            serde_json::from_slice(&out.stdout).unwrap_or_else(|_| {
                panic!(
                    "gate stdout was not JSON: {}",
                    String::from_utf8_lossy(&out.stdout)
                )
            }),
        )
    }

    fn open(&self) -> Database {
        Database::open_read_write(&self.db_path()).expect("open database")
    }

    /// `status` payload of the same repository, for the read-only comparison.
    fn status(&self, path: &Path) -> Value {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_olor"));
        cmd.args(["status", "--db-path"])
            .arg(self.db_path())
            .arg("--path")
            .arg(path)
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("OLOR_TELEMETRY", "0");
        let out = cmd.output().unwrap();
        assert!(out.status.success(), "status failed");
        serde_json::from_slice(&out.stdout).expect("status JSON")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn actor(name: &str) -> ActorMetadata {
    ActorMetadata::parse(name, None, None).expect("actor")
}

fn key(value: &str) -> IdempotencyKey {
    IdempotencyKey::parse(value).expect("idempotency key")
}

fn register(db: &mut Database, path: &Path, key_value: &str) -> RepositoryId {
    let context = discovery::inspect(path).expect("inspect Git repository");
    db.register_repository(&RegisterRepositoryRequest {
        idempotency_key: key(key_value),
        actor: actor("planner"),
        context,
    })
    .expect("register repository")
    .repository
    .id
}

fn make_work(db: &mut Database, repository: RepositoryId, key_value: &str) -> WorkItemId {
    db.create_work_item(&CreateWorkItemRequest {
        idempotency_key: key(key_value),
        actor: actor("planner"),
        title: "gate work".to_owned(),
        description: None,
        repository_ids: vec![repository],
    })
    .expect("create work item")
    .work_item
    .id
}

fn make_task(db: &mut Database, work: WorkItemId, title: &str, key_value: &str) -> TaskRecord {
    db.create_task(&CreateTaskRequest {
        idempotency_key: key(key_value),
        actor: actor("planner"),
        work_item_id: work,
        title: title.to_owned(),
        description: None,
        default_approver: None,
        simple: false,
        policy_snapshot: None,
    })
    .expect("create task")
    .task
}

fn add_stage(
    db: &mut Database,
    task: &TaskRecord,
    title: &str,
    required: bool,
    expected_task_version: Version,
    key_value: &str,
) -> StageEditOutcome {
    db.add_stage(&AddStageRequest {
        idempotency_key: key(key_value),
        actor: actor("planner"),
        task_id: task.id,
        title: title.to_owned(),
        description: None,
        required,
        expected_task_version,
    })
    .expect("add stage")
}

fn claim_request(
    db: &mut Database,
    stage_id: StageId,
    lease: Option<LeaseDuration>,
    who: &str,
) -> ClaimExecutionOutcome {
    db.claim_stage(&ClaimStageRequest {
        idempotency_key: key(&format!("claim-{}-{who}", stage_id)),
        actor: actor(who),
        stage_id,
        lease_ms: lease,
        resume_blocked: false,
        resume_deferred: false,
    })
    .expect("claim stage")
}

fn submit(
    db: &mut Database,
    stage_id: StageId,
    claim: &ClaimExecutionOutcome,
    who: &str,
    outcome: SubmitOutcomeKind,
    blocker_class: Option<BlockerClass>,
    unblock_action: Option<&str>,
) -> olorin::models::SubmitAttemptOutcome {
    db.submit_attempt(&SubmitAttemptRequest {
        idempotency_key: key(&format!("submit-{stage_id}")),
        actor: actor(who),
        stage_id,
        claim_id: claim.claim.id,
        generation: claim.claim.generation,
        outcome,
        reason: Some("gate fixture".to_owned()),
        blocker_class,
        unblock_action: unblock_action.map(str::to_owned),
        self_accept: false,
        complete_task: false,
        no_evidence: outcome == SubmitOutcomeKind::Succeeded,
    })
    .expect("submit attempt")
}

/// Deferred-with-deadline, externally blocked with an action, and accepted.
fn seed_classed_state(sandbox: &Sandbox, repo: &Path) -> Database {
    let mut db = sandbox.open();
    let repository = register(&mut db, repo, "register");
    let work = make_work(&mut db, repository, "work");

    let deferred = make_task(&mut db, work, "deferred task", "task-deferred");
    let deferred_stage = add_stage(
        &mut db,
        &deferred,
        "wait for the operator",
        true,
        Version::INITIAL,
        "stage-deferred",
    )
    .stage
    .expect("stage");
    db.defer_stage(&DeferStageRequest {
        idempotency_key: key("defer-stage"),
        actor: actor("planner"),
        stage_id: deferred_stage.id,
        reason: "operator priority".to_owned(),
        until_ms: Some(Timestamp::from_unix_millis(
            Timestamp::now().expect("now").unix_millis() + 3_600_000,
        )),
        snooze_ms: None,
        expected_stage_version: deferred_stage.version,
        claim_id: None,
        generation: None,
    })
    .expect("defer stage");

    let blocked = make_task(&mut db, work, "blocked task", "task-blocked");
    let blocked_stage = add_stage(
        &mut db,
        &blocked,
        "publish the image",
        true,
        Version::INITIAL,
        "stage-blocked",
    )
    .stage
    .expect("stage");
    let blocked_claim = claim_request(&mut db, blocked_stage.id, None, "worker");
    submit(
        &mut db,
        blocked_stage.id,
        &blocked_claim,
        "worker",
        SubmitOutcomeKind::Blocked,
        Some(BlockerClass::External),
        Some("publish registry.example/image:abc"),
    );

    let accepted = make_task(&mut db, work, "accepted task", "task-accepted");
    let accepted_stage = add_stage(
        &mut db,
        &accepted,
        "landed already",
        true,
        Version::INITIAL,
        "stage-accepted",
    )
    .stage
    .expect("stage");
    let accepted_claim = claim_request(&mut db, accepted_stage.id, None, "worker");
    let accepted_submission = submit(
        &mut db,
        accepted_stage.id,
        &accepted_claim,
        "worker",
        SubmitOutcomeKind::Succeeded,
        None,
        None,
    );
    db.accept_attempt(&AcceptAttemptRequest {
        idempotency_key: key("accept-stage"),
        actor: actor("planner"),
        stage_id: accepted_stage.id,
        attempt_id: accepted_submission.attempt.id,
        reason: None,
    })
    .expect("accept stage");

    db
}

fn gate(value: &Value) -> &Value {
    &value["result"]["gate"]
}

#[test]
fn gate_allows_a_stop_when_every_open_stage_is_deferred_or_classed() {
    let sandbox = Sandbox::new("allows");
    let repo = sandbox.repo("repo");
    drop(seed_classed_state(&sandbox, &repo));

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["command"], json!("gate"));
    assert_eq!(gate(&value)["can_stop"], json!(true));
    assert_eq!(gate(&value)["runnable"], json!([]));
    let blocked = gate(&value)["blocked"].as_array().expect("blocked list");
    assert_eq!(blocked.len(), 2, "{value}");
    let mut states = blocked
        .iter()
        .map(|stage| stage["state"].as_str().expect("state"))
        .collect::<Vec<_>>();
    states.sort_unstable();
    assert_eq!(states, ["deferred", "externally_blocked"]);
    assert!(gate(&value)["explanation"].is_null());

    let (code, explained) = sandbox.run(&repo, &["--explain"]);
    assert_eq!(code, 0);
    let explanation = gate(&explained)["explanation"]
        .as_str()
        .expect("explanation");
    assert!(explanation.contains("you may stop"), "{explanation}");
    assert!(explanation.contains("publish the image"), "{explanation}");
}

#[test]
fn gate_refuses_a_stop_while_a_required_stage_is_eligible() {
    let sandbox = Sandbox::new("eligible");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "open task", "task");
    let stage = add_stage(
        &mut db,
        &task,
        "write the parser",
        true,
        Version::INITIAL,
        "stage",
    )
    .stage
    .expect("stage");
    drop(db);

    let (code, value) = sandbox.run(&repo, &["--explain"]);
    assert_eq!(code, 10);
    assert_eq!(gate(&value)["can_stop"], json!(false));
    let runnable = gate(&value)["runnable"].as_array().expect("runnable");
    assert_eq!(runnable.len(), 1, "{value}");
    assert_eq!(runnable[0]["stage_id"], json!(stage.id));
    assert_eq!(runnable[0]["task_id"], json!(task.id));
    assert_eq!(runnable[0]["title"], json!("write the parser"));
    assert_eq!(runnable[0]["required"], json!(true));
    assert_eq!(runnable[0]["state"], json!("eligible"));
    assert_eq!(gate(&value)["blocked"], json!([]));
    assert!(
        gate(&value)["reason"]
            .as_str()
            .expect("reason")
            .contains("1 runnable stage (1 required)")
    );
    assert!(
        gate(&value)["explanation"]
            .as_str()
            .expect("explanation")
            .contains("may not stop")
    );
}

#[test]
fn gate_refuses_with_a_stale_claim_and_names_the_holder() {
    let sandbox = Sandbox::new("stale");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "abandoned task", "task");
    let stage = add_stage(
        &mut db,
        &task,
        "recover me",
        true,
        Version::INITIAL,
        "stage",
    )
    .stage
    .expect("stage");
    claim_request(
        &mut db,
        stage.id,
        Some(LeaseDuration::from_millis(1).expect("lease")),
        "worker-7",
    );
    std::thread::sleep(std::time::Duration::from_millis(5));
    drop(db);

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 10);
    assert_eq!(gate(&value)["can_stop"], json!(false));
    let runnable = gate(&value)["runnable"].as_array().expect("runnable");
    assert_eq!(runnable.len(), 1, "{value}");
    assert_eq!(runnable[0]["state"], json!("stale"));
    assert_eq!(runnable[0]["holder"], json!("worker-7"));
    assert!(
        runnable[0]["claim_age_ms"].as_i64().expect("age") > 0,
        "{value}"
    );
}

#[test]
fn gate_holds_when_the_caller_holds_a_live_claim() {
    let sandbox = Sandbox::new("own-claim");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "live task", "task");
    let stage = add_stage(&mut db, &task, "mine", true, Version::INITIAL, "stage")
        .stage
        .expect("stage");
    claim_request(
        &mut db,
        stage.id,
        Some(LeaseDuration::from_millis(3_600_000).expect("lease")),
        "worker-me",
    );
    drop(db);

    let (code, value) = sandbox.run(&repo, &["--actor", "worker-me"]);
    assert_eq!(code, 10, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(false));
    assert_eq!(
        gate(&value)["runnable"].as_array().expect("runnable").len(),
        0
    );
    let reason = gate(&value)["reason"].as_str().expect("reason");
    assert!(reason.contains("you hold a live claim"), "{reason}");
}

#[test]
fn gate_reports_a_peer_claim_without_holding_the_turn() {
    let sandbox = Sandbox::new("peer-claim");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "peer task", "task");
    let stage = add_stage(&mut db, &task, "theirs", true, Version::INITIAL, "stage")
        .stage
        .expect("stage");
    claim_request(
        &mut db,
        stage.id,
        Some(LeaseDuration::from_millis(3_600_000).expect("lease")),
        "worker-peer",
    );
    drop(db);

    // A turn that cannot act on someone else's live claim has no reason to be
    // held open by it: the stage is reported, and the turn may end.
    for extra in [&["--actor", "worker-me"][..], &[][..]] {
        let (code, value) = sandbox.run(&repo, extra);
        assert_eq!(code, 0, "{value}");
        assert_eq!(gate(&value)["can_stop"], json!(true), "{value}");
        let blocked = gate(&value)["blocked"].as_array().expect("blocked");
        assert_eq!(blocked.len(), 1, "{value}");
        assert_eq!(blocked[0]["holder"], json!("worker-peer"));
        let reason = gate(&value)["reason"].as_str().expect("reason");
        assert!(reason.contains("held by another actor"), "{reason}");
    }
}

#[test]
fn gate_is_read_only_and_never_creates_state() {
    let sandbox = Sandbox::new("readonly");
    let unregistered = sandbox.repo("unregistered");
    let db_path = sandbox.db_path();
    assert!(!db_path.exists());

    let (code, value) = sandbox.run(&unregistered, &[]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(true));
    assert!(!db_path.exists(), "gate created the state database");
    assert!(
        !db_path.parent().expect("db parent").exists(),
        "gate created the state directory"
    );

    // With a real state file, the database bytes and the reported state
    // survive one read. SQLite creates its own `-shm`/`-wal` sidecars on any
    // read in WAL mode, `status` included, so those are not the assertion.
    let repo = sandbox.repo("registered");
    drop(seed_classed_state(&sandbox, &repo));
    let db_path = sandbox.db_path();
    let before_bytes = fs::read(&db_path).expect("read database");
    let before_status = sandbox.status(&repo);
    let (code, _) = sandbox.run(&repo, &[]);
    assert_eq!(code, 0);
    let (code, _) = sandbox.run(&repo, &[]);
    assert_eq!(code, 0);
    assert_eq!(
        fs::read(&db_path).expect("read database"),
        before_bytes,
        "gate changed the database file"
    );
    assert_eq!(before_status, sandbox.status(&repo), "gate changed state");
}

#[test]
fn gate_on_an_unregistered_repository_allows_a_stop() {
    let sandbox = Sandbox::new("unregistered");
    let registered = sandbox.repo("registered");
    let other = sandbox.repo("other");
    let mut db = sandbox.open();
    register(&mut db, &registered, "register");
    drop(db);

    let (code, value) = sandbox.run(&other, &[]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(true));
    assert!(
        gate(&value)["reason"]
            .as_str()
            .expect("reason")
            .contains("not registered"),
        "{value}"
    );
}

#[test]
fn gate_exit_code_is_ten_when_work_remains() {
    let sandbox = Sandbox::new("exit-ten");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "review task", "task");
    let stage = add_stage(
        &mut db,
        &task,
        "await review",
        true,
        Version::INITIAL,
        "stage",
    )
    .stage
    .expect("stage");
    // `submitted` awaiting review is runnable work, exactly like `eligible`.
    let pending = claim_request(&mut db, stage.id, None, "worker");
    submit(
        &mut db,
        stage.id,
        &pending,
        "worker",
        SubmitOutcomeKind::Succeeded,
        None,
        None,
    );
    drop(db);

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 10, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(false));
    assert_eq!(gate(&value)["runnable"][0]["state"], json!("submitted"));
    assert_eq!(value["ok"], json!(true));
    assert!(value["error"].is_null());
}

#[test]
fn gate_scans_past_status_page_boundary_for_runnable_work() {
    let sandbox = Sandbox::new("page-boundary");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");

    for index in 0..55 {
        make_task(
            &mut db,
            work,
            &format!("earlier task {index}"),
            &format!("task-{index}"),
        );
    }
    // Ensure the 56th open task sorts past the 50-task `status` page boundary.
    std::thread::sleep(std::time::Duration::from_millis(2));
    let tail_task = make_task(&mut db, work, "tail task", "task-55");
    let tail_stage = add_stage(
        &mut db,
        &tail_task,
        "past page boundary",
        true,
        Version::INITIAL,
        "stage-55",
    )
    .stage
    .expect("tail stage");
    drop(db);

    let status = sandbox.status(&repo);
    let summary = &status["result"]["workflow"]["summary"];
    assert_eq!(summary["active_tasks_total"], json!(56));
    assert_eq!(summary["active_tasks_has_more"], json!(true));
    let page = summary["active_tasks"].as_array().expect("active_tasks");
    assert_eq!(page.len(), 50);
    assert!(
        page.iter()
            .all(|item| item["task_id"] != json!(tail_task.id)),
        "tail task should sit past the 50-task status page"
    );

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 10, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(false));
    let runnable = gate(&value)["runnable"].as_array().expect("runnable");
    assert_eq!(runnable.len(), 1, "{value}");
    assert_eq!(runnable[0]["stage_id"], json!(tail_stage.id));
    assert_eq!(runnable[0]["task_id"], json!(tail_task.id));
}

#[test]
fn gate_holds_for_legacy_v5_unclassified_externally_blocked_attempt() {
    let sandbox = Sandbox::new("legacy-blocked");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "legacy blocked task", "task");
    let stage = add_stage(
        &mut db,
        &task,
        "unclassified block",
        true,
        Version::INITIAL,
        "stage",
    )
    .stage
    .expect("stage");
    let claim = claim_request(&mut db, stage.id, None, "worker");
    submit(
        &mut db,
        stage.id,
        &claim,
        "worker",
        SubmitOutcomeKind::Blocked,
        Some(BlockerClass::External),
        Some("publish artifact"),
    );
    drop(db);

    let conn = rusqlite::Connection::open(sandbox.db_path()).expect("open sqlite");
    conn.execute("DELETE FROM attempt_blockers", [])
        .expect("remove v6 blocker row to simulate legacy v5 attempt");
    drop(conn);

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 10, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(false));
    assert_eq!(gate(&value)["runnable"], json!([]));
    let blocked = gate(&value)["blocked"].as_array().expect("blocked");
    assert_eq!(blocked.len(), 1, "{value}");
    assert_eq!(blocked[0]["stage_id"], json!(stage.id));
    assert_eq!(blocked[0]["state"], json!("externally_blocked"));
}

#[test]
fn gate_holds_for_indefinite_task_deferral_even_with_dated_stage_deferral() {
    let sandbox = Sandbox::new("indefinite-task-deferral");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "indefinitely deferred task", "task");
    let stage = add_stage(
        &mut db,
        &task,
        "deferred stage",
        true,
        Version::INITIAL,
        "stage",
    )
    .stage
    .expect("stage");
    drop(db);

    let now = Timestamp::now().expect("now").unix_millis();
    let conn = rusqlite::Connection::open(sandbox.db_path()).expect("open sqlite");
    conn.execute(
        "INSERT INTO task_deferrals (task_id, reason, until_ms, deferred_at_ms, deferred_by_actor) \
         VALUES (?1, 'indefinite deferral', NULL, ?2, 'planner')",
        rusqlite::params![task.id.to_blob().to_vec(), now],
    )
    .expect("seed indefinite task deferral");
    drop(conn);

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 10, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(false));
    assert_eq!(gate(&value)["runnable"], json!([]));
    let blocked = gate(&value)["blocked"].as_array().expect("blocked");
    assert_eq!(blocked.len(), 1, "{value}");
    assert_eq!(blocked[0]["stage_id"], json!(stage.id));
    assert_eq!(blocked[0]["state"], json!("deferred"));

    let mut db = sandbox.open();
    db.defer_stage(&DeferStageRequest {
        idempotency_key: key("defer-stage-with-future-deadline"),
        actor: actor("planner"),
        stage_id: stage.id,
        reason: "stage deadline added on top of indefinite task deferral".to_owned(),
        until_ms: Some(Timestamp::from_unix_millis(now + 3_600_000)),
        snooze_ms: None,
        expected_stage_version: stage.version,
        claim_id: None,
        generation: None,
    })
    .expect("defer stage");
    drop(db);

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 10, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(false));
    assert_eq!(gate(&value)["runnable"], json!([]));
    let blocked = gate(&value)["blocked"].as_array().expect("blocked");
    assert_eq!(blocked.len(), 1, "{value}");
    assert_eq!(blocked[0]["stage_id"], json!(stage.id));
    assert_eq!(blocked[0]["state"], json!("deferred"));
}

#[test]
fn gate_in_non_git_directory_allows_a_stop() {
    let sandbox = Sandbox::new("non-git");
    let plain_dir = sandbox.0.join("plain");
    fs::create_dir_all(&plain_dir).expect("create non-git directory");

    let (code, value) = sandbox.run(&plain_dir, &[]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(true));
    assert_eq!(gate(&value)["runnable"], json!([]));
    assert_eq!(gate(&value)["blocked"], json!([]));
    assert!(!sandbox.db_path().exists());
}

#[test]
fn gate_refuses_an_older_v5_database_without_migrating() {
    let sandbox = Sandbox::new("older-v5");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    register(&mut db, &repo, "register");
    drop(db);

    let conn = rusqlite::Connection::open(sandbox.db_path()).expect("open sqlite");
    conn.execute_batch(
        "PRAGMA foreign_keys=OFF; \
         DROP TABLE verification_baselines; \
         DROP TABLE verification_waivers; \
         DROP TABLE verification_runs; \
         DROP TABLE task_policy_snapshots; \
         DROP TABLE attempt_blockers; \
         DROP TABLE attempt_evidence_waivers; \
         DROP TABLE evidence_artifacts; \
         PRAGMA user_version = 5;",
    )
    .expect("downgrade fixture to v5");
    drop(conn);

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 6, "{value}");
    assert_eq!(value["ok"], json!(false));
    assert_eq!(value["error"]["code"], json!("migration_required"));

    let version: i64 = rusqlite::Connection::open(sandbox.db_path())
        .expect("reopen sqlite")
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read user_version");
    assert_eq!(version, 5, "gate must never migrate an older database");
}

#[test]
fn gate_rejects_blank_actor_without_creating_state() {
    let sandbox = Sandbox::new("blank-actor");
    let repo = sandbox.repo("repo");
    let db_path = sandbox.db_path();
    assert!(!db_path.exists());

    let (code, value) = sandbox.run(&repo, &["--actor", ""]);
    assert_eq!(code, 2, "{value}");
    assert_eq!(value["ok"], json!(false));
    assert_eq!(value["error"]["code"], json!("usage"));
    assert!(!db_path.exists(), "blank actor must not create state");
    assert!(
        !db_path.parent().expect("db parent").exists(),
        "blank actor must not create state directory"
    );
}

#[test]
fn gate_includes_explicit_null_explanation_when_explain_is_omitted() {
    let sandbox = Sandbox::new("null-explanation");
    let repo = sandbox.repo("repo");
    drop(seed_classed_state(&sandbox, &repo));

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(
        gate(&value)
            .as_object()
            .expect("gate object")
            .get("explanation"),
        Some(&Value::Null),
        "explanation key must be serialized as explicit null when --explain is omitted: {value}"
    );
}

#[test]
fn gate_holds_for_optional_eligible_stage_with_zero_required_count() {
    let sandbox = Sandbox::new("optional-eligible");
    let repo = sandbox.repo("repo");
    let mut db = sandbox.open();
    let repository = register(&mut db, &repo, "register");
    let work = make_work(&mut db, repository, "work");
    let task = make_task(&mut db, work, "optional work", "task");
    let stage = add_stage(
        &mut db,
        &task,
        "optional check",
        false,
        Version::INITIAL,
        "stage",
    )
    .stage
    .expect("stage");
    drop(db);

    let (code, value) = sandbox.run(&repo, &[]);
    assert_eq!(code, 10, "{value}");
    assert_eq!(gate(&value)["can_stop"], json!(false));
    let runnable = gate(&value)["runnable"].as_array().expect("runnable");
    assert_eq!(runnable.len(), 1, "{value}");
    assert_eq!(runnable[0]["stage_id"], json!(stage.id));
    assert_eq!(runnable[0]["required"], json!(false));
    assert_eq!(runnable[0]["state"], json!("eligible"));
    assert!(
        gate(&value)["reason"]
            .as_str()
            .expect("reason")
            .contains("1 runnable stage (0 required)"),
        "{value}"
    );
}
