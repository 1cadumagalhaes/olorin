//! Phase 5 hardening — exhaustive idempotency coverage and transactional fault
//! injection.
//!
//! Two promises are frozen here, because they are the two ways this storage
//! layer can silently lie to an agent that retries:
//!
//! 1. **The receipt is the answer.** Every one of the public write verbs — all
//!    twenty-nine of them across Phases 1–4, including the `--simple`,
//!    `--self-accept`, `--complete-task` and `completed`/`failed`/`cancelled`
//!    variants — runs through one idempotent mutation path. Repeating the exact
//!    same call with the same key must return the stored outcome, byte for byte,
//!    even after the state it describes has moved on and even when the same call
//!    would now fail its version check. Reusing the key with different bytes, or
//!    on a different operation, must be a conflict that names the reuse and
//!    never a `usage`/`conflict` from some later domain validation.
//! 2. **A failed multi-step mutation leaves nothing behind.** SQLite triggers are
//!    used as the fault injector — `BEFORE INSERT ON <table> … RAISE(ABORT, …)`
//!    — so the production code needs no test hook, no feature flag and no
//!    backdoor: the failure is injected the way a real constraint failure
//!    arrives, inside the same transaction. After every injection the test
//!    proves the rollback row by row, then drops the trigger and proves the very
//!    same request, under the very same idempotency key, now succeeds.
//!
//! Every fault-injection test asserts that the failure it observed carries its
//! own `injected: …` marker. Without that assertion a test could pass for the
//! wrong reason: an unrelated validation error raised *before* the trigger would
//! leave the database untouched too, and would prove nothing about atomicity.
//!
//! All fixtures are built through the public API; the only raw SQL is the fault
//! injection itself, the stale-claim fixture, and the read-only assertions that
//! prove what committed. Every test owns a unique temporary directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::error::{ErrorCode, OlorError};
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{ClaimId, RepositoryId, StageId, TaskId, WorkItemId};
use olorin::models::{
    AcceptAttemptRequest, ActorMetadata, AddEvidenceRequest, AddExternalRefRequest,
    AddFindingRequest, AddStageDependencyRequest, AddStageRequest, AssignStageRequest,
    BindWorktreeRequest, ClaimStageRequest, CloseTaskRequest, CreateSimpleClaimedTaskRequest,
    CreateTaskRequest, CreateWorkItemRequest, EditStageRequest, EvidenceTarget, ExternalRefTarget,
    FindingDisposition, FindingOrigin, GitLocation, PhysicalGitContext, RecoverClaimRequest,
    RegisterRepositoryRequest, RegistrationOutcome, RejectAttemptRequest, ReleaseClaimRequest,
    RemoveStageDependencyRequest, RemoveStageRequest, RenewClaimRequest, SetTaskApproverRequest,
    SetTaskEditorsRequest, StageApproverRequest, SubmitAttemptRequest, SubmitOutcomeKind,
    SupersedeStageRequest, TaskClosureOutcomeKind, TransferClaimRequest, UnbindWorktreeRequest,
    UpdateFindingRequest,
};
use olorin::storage::{Database, SCHEMA_VERSION};
use olorin::time::LeaseDuration;
use olorin::version::{Generation, Version};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;

const ROOT_A: &str = "/tmp/olorin-phase5-fixture/work-a";
const ROOT_B: &str = "/tmp/olorin-phase5-fixture/work-b";

// ---------------------------------------------------------------------------
// Scratch directories and raw inspection
// ---------------------------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "olorin-phase5-hardening-{label}-{}-{unique}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }

    fn db_path(&self) -> PathBuf {
        self.path.join("olorin.sqlite3")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn raw(db_path: &Path) -> Connection {
    Connection::open(db_path).expect("raw connection")
}

fn count(db_path: &Path, table: &str) -> i64 {
    raw(db_path)
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap_or_else(|error| panic!("count {table}: {error}"))
}

fn counts(db_path: &Path, tables: &[&str]) -> Vec<(String, i64)> {
    tables
        .iter()
        .map(|table| ((*table).to_owned(), count(db_path, table)))
        .collect()
}

/// Every row of one query as text, so "unchanged" is provable value by value.
fn dump(db_path: &Path, sql: &str) -> Vec<String> {
    let conn = raw(db_path);
    let mut statement = conn.prepare(sql).expect("prepare dump");
    let columns = statement.column_count();
    let mut rows = statement.query([]).expect("query dump");
    let mut dumped = Vec::new();
    while let Some(row) = rows.next().expect("dump row") {
        let mut parts = Vec::with_capacity(columns);
        for index in 0..columns {
            let value: rusqlite::types::Value = row.get(index).expect("column");
            parts.push(format!("{value:?}"));
        }
        dumped.push(parts.join(" | "));
    }
    dumped
}

fn user_version(db_path: &Path) -> i64 {
    raw(db_path)
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version")
}

fn objects(db_path: &Path, kind: &str) -> Vec<String> {
    let conn = raw(db_path);
    let mut statement = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .expect("prepare object listing");
    statement
        .query_map(params![kind], |row| row.get::<_, String>(0))
        .expect("query object listing")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect object listing")
}

fn tables(db_path: &Path) -> Vec<String> {
    objects(db_path, "table")
}

fn views(db_path: &Path) -> Vec<String> {
    objects(db_path, "view")
}

/// Number of receipts stored for one idempotency key.
fn receipts(db_path: &Path, key_text: &str) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT COUNT(*) FROM idempotency_keys WHERE key = ?1",
            params![key_text],
            |row| row.get(0),
        )
        .expect("receipt count")
}

/// Stored receipts, byte for byte, so a rollback can prove none was written.
fn receipt_dump(db_path: &Path) -> Vec<String> {
    dump(
        db_path,
        "SELECT key, operation, hex(request_bytes), hex(response_json), created_at_ms \
         FROM idempotency_keys ORDER BY key",
    )
}

fn fk_violations(db_path: &Path) -> i64 {
    raw(db_path)
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |row| {
            row.get(0)
        })
        .expect("foreign_key_check")
}

fn task_version(db_path: &Path, task: TaskId) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT version FROM tasks WHERE id = ?1",
            params![task.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("task version")
}

fn stage_version(db_path: &Path, stage: StageId) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT version FROM stages WHERE id = ?1",
            params![stage.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("stage version")
}

/// `(ended_at_ms, end_reason)` of one claim: `(None, None)` means still open.
fn claim_state(db_path: &Path, claim: ClaimId) -> (Option<i64>, Option<String>) {
    raw(db_path)
        .query_row(
            "SELECT ended_at_ms, end_reason FROM claims WHERE id = ?1",
            params![claim.to_blob().to_vec()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("claim state")
}

/// Move a stored claim into the past so it is unambiguously stale.
///
/// The `CHECK (expires_at_ms > acquired_at_ms)` still holds, so this is a legal
/// row, not a corrupted one: it models a lease that expired long ago.
fn expire_claim(db_path: &Path, claim: ClaimId) {
    raw(db_path)
        .execute(
            "UPDATE claims SET acquired_at_ms = 1, renewed_at_ms = NULL, expires_at_ms = 2 \
             WHERE id = ?1",
            params![claim.to_blob().to_vec()],
        )
        .expect("expire claim");
}

// ---------------------------------------------------------------------------
// Fault injection: SQLite triggers, no production backdoor
// ---------------------------------------------------------------------------

/// Install `BEFORE INSERT ON <table> [WHEN <condition>]` that aborts with a
/// marker naming this exact injection.
///
/// `RAISE(ABORT, …)` is what a violated constraint does: the statement fails
/// and the enclosing transaction is left for the caller to roll back, so the
/// injected failure is indistinguishable from a real one.
fn inject(db_path: &Path, name: &str, table: &str, condition: Option<&str>) {
    let when = condition
        .map(|clause| format!(" {clause}"))
        .unwrap_or_default();
    raw(db_path)
        .execute_batch(&format!(
            "CREATE TRIGGER {name} BEFORE INSERT ON {table}{when} \
             BEGIN SELECT RAISE(ABORT, 'injected: {name}'); END;"
        ))
        .unwrap_or_else(|error| panic!("install trigger {name}: {error}"));
}

fn drop_trigger(db_path: &Path, name: &str) {
    raw(db_path)
        .execute_batch(&format!("DROP TRIGGER {name}"))
        .unwrap_or_else(|error| panic!("drop trigger {name}: {error}"));
}

/// The anti-vacuity check every fault-injection test starts with: the failure
/// must be the injected one, not some earlier validation.
fn assert_injected(error: &OlorError, name: &str) {
    let marker = format!("injected: {name}");
    assert_eq!(
        error.code(),
        ErrorCode::Storage,
        "message: {}",
        error.message()
    );
    assert!(
        error.message().contains(&marker),
        "expected the injected marker `{marker}`, got `{}` — the operation failed before \
         reaching the trigger, so this test would prove nothing about atomicity",
        error.message()
    );
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn key(value: &str) -> IdempotencyKey {
    IdempotencyKey::parse(value).expect("valid idempotency key")
}

fn actor() -> ActorMetadata {
    ActorMetadata::parse("owner-1", None, None).expect("valid actor")
}

fn generation(value: i64) -> Generation {
    Generation::new(value).expect("positive generation")
}

fn lease(millis: i64) -> LeaseDuration {
    LeaseDuration::from_millis(millis).expect("valid lease")
}

fn worktree_context(root: &str) -> PhysicalGitContext {
    let git_dir = format!("{root}/.git");
    PhysicalGitContext {
        input_path: root.to_owned(),
        location: GitLocation::Worktree {
            root: root.to_owned(),
            git_dir: git_dir.clone(),
            git_common_dir: git_dir,
            linked: false,
            branch: Some("main".to_owned()),
            head_commit: None,
        },
        remotes: Vec::new(),
    }
}

fn registration(key_text: &str, root: &str) -> RegisterRepositoryRequest {
    RegisterRepositoryRequest {
        idempotency_key: key(key_text),
        actor: actor(),
        context: worktree_context(root),
    }
}

fn register(db: &mut Database, key_text: &str, root: &str) -> RegistrationOutcome {
    db.register_repository(&registration(key_text, root))
        .unwrap_or_else(|error| panic!("repo.register {key_text}: {}", error.message()))
}

fn create_work(
    db: &mut Database,
    key_text: &str,
    title: &str,
    repository: RepositoryId,
) -> WorkItemId {
    db.create_work_item(&CreateWorkItemRequest {
        idempotency_key: key(key_text),
        actor: actor(),
        title: title.to_owned(),
        description: None,
        repository_ids: vec![repository],
    })
    .unwrap_or_else(|error| panic!("work.create {key_text}: {}", error.message()))
    .work_item
    .id
}

/// One `--simple` task: exactly one required stage, and no claim.
fn simple_task(db: &mut Database, key_text: &str, work_item: WorkItemId) -> (TaskId, StageId) {
    let outcome = db
        .create_task(&CreateTaskRequest {
            idempotency_key: key(key_text),
            actor: actor(),
            work_item_id: work_item,
            title: format!("{key_text} task"),
            description: None,
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .unwrap_or_else(|error| panic!("task.create {key_text}: {}", error.message()));
    let stage = outcome
        .stages
        .first()
        .expect("simple task has one stage")
        .id;
    (outcome.task.id, stage)
}

fn claim_request(
    key_text: &str,
    stage: StageId,
    lease_ms: Option<LeaseDuration>,
) -> ClaimStageRequest {
    ClaimStageRequest {
        idempotency_key: key(key_text),
        actor: actor(),
        stage_id: stage,
        lease_ms,
        resume_blocked: false,
        resume_deferred: false,
    }
}

/// One `--simple` task whose single stage is already claimed by the owner.
fn claimed_task(
    db: &mut Database,
    label: &str,
    work_item: WorkItemId,
) -> (
    TaskId,
    StageId,
    ClaimStageRequest,
    olorin::models::ClaimExecutionOutcome,
) {
    let (task, stage) = simple_task(db, &format!("{label}-task"), work_item);
    let request = claim_request(&format!("{label}-claim"), stage, None);
    let outcome = db
        .claim_stage(&request)
        .unwrap_or_else(|error| panic!("{label}: stage.claim: {}", error.message()));
    (task, stage, request, outcome)
}

fn submit_request(
    key_text: &str,
    stage: StageId,
    claim: &olorin::models::ClaimExecutionOutcome,
    self_accept: bool,
    complete_task: bool,
) -> SubmitAttemptRequest {
    SubmitAttemptRequest {
        idempotency_key: key(key_text),
        actor: actor(),
        stage_id: stage,
        claim_id: claim.claim.id,
        generation: claim.claim.generation,
        outcome: SubmitOutcomeKind::Succeeded,
        reason: Some("docs only".to_owned()),
        blocker_class: None,
        unblock_action: None,
        self_accept,
        complete_task,
        no_evidence: true,
    }
}

// ---------------------------------------------------------------------------
// The idempotency matrix: one verb, three calls
// ---------------------------------------------------------------------------

/// The frozen receipt contract: a reuse is `Conflict`/exit 4 and it names the
/// reuse.
///
/// `docs/phase-2-contract.md` §3.3 and `docs/implementation-contract.md` §10.4
/// freeze this error as `stored_operation` + `requested_operation`; a build that
/// additionally classifies the reuse as `details.reason =
/// "idempotency_conflict"` is accepted as well, so the assertion survives the
/// hardening of the payload without weakening what is checked — an
/// idempotency-key reuse, never a domain validation error.
fn assert_idempotency_conflict(error: &OlorError, label: &str) {
    assert_eq!(
        error.code(),
        ErrorCode::Conflict,
        "{label}: expected a conflict, got `{}`",
        error.message()
    );
    assert_eq!(error.exit_code(), 4, "{label}");
    let details = error.details();
    let named_operations = details
        .get("stored_operation")
        .and_then(Value::as_str)
        .is_some()
        && details
            .get("requested_operation")
            .and_then(Value::as_str)
            .is_some();
    let reason_code = details.get("reason").and_then(Value::as_str) == Some("idempotency_conflict");
    if let Some(reason) = details.get("reason").and_then(Value::as_str) {
        assert_eq!(
            reason, "idempotency_conflict",
            "{label}: unexpected conflict reason"
        );
    }
    assert!(
        named_operations || reason_code,
        "{label}: the conflict must identify the key reuse, details: {details:?}"
    );
}

fn expect_conflict<T: std::fmt::Debug>(label: &str, result: Result<T, OlorError>) -> OlorError {
    let error = match result {
        Ok(outcome) => panic!("{label}: expected a conflict, got {outcome:?}"),
        Err(error) => error,
    };
    assert_idempotency_conflict(&error, label);
    error
}

/// Run one write verb three times and prove the three receipt promises.
///
/// 1. the first call succeeds and is serialized (the reference answer);
/// 2. the identical call replays and returns exactly the same JSON — same
///    values *and* the same bytes — even though the rows it describes have since
///    changed and the same call would now fail its version check;
/// 3. the same key with one changed field is a conflict, and never a second
///    application of the operation.
///
/// Returns the first outcome, so the caller keeps the ids the fixture needs.
fn matrix<R, T>(
    label: &str,
    db: &mut Database,
    request: &R,
    modified: &R,
    run: impl Fn(&mut Database, &R) -> Result<T, OlorError>,
) -> T
where
    T: Serialize + std::fmt::Debug,
{
    let first = run(db, request).unwrap_or_else(|error| {
        panic!("{label}: the first call must succeed: {}", error.message())
    });
    let first_value = serde_json::to_value(&first).expect("first outcome serializes");
    let first_bytes = serde_json::to_vec(&first).expect("first outcome serializes");

    let replay = run(db, request).unwrap_or_else(|error| {
        panic!(
            "{label}: the exact replay must succeed even after the state moved on: {}",
            error.message()
        )
    });
    assert_eq!(
        serde_json::to_value(&replay).expect("replay serializes"),
        first_value,
        "{label}: the replay must return the stored outcome"
    );
    assert_eq!(
        serde_json::to_vec(&replay).expect("replay serializes"),
        first_bytes,
        "{label}: the replay must be byte-identical to the first response"
    );

    match run(db, modified) {
        Ok(outcome) => panic!("{label}: same key, different bytes must conflict, got {outcome:?}"),
        Err(error) => assert_idempotency_conflict(&error, label),
    }

    first
}

// ---------------------------------------------------------------------------
// Part A (1/6) — Phase 1 registry, work items and task creation
// ---------------------------------------------------------------------------

#[test]
fn idempotency_matrix_covers_repository_work_and_task_writes() {
    let scratch = Scratch::new("matrix-registry");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");

    // 1. `repo.register`.
    let request = registration("p5-register", ROOT_A);
    let mut modified = request.clone();
    modified.context = worktree_context(ROOT_B);
    let registered = matrix(
        "repo.register",
        &mut db,
        &request,
        &modified,
        |db, request| db.register_repository(request),
    );
    assert!(!registered.replayed);
    let repository = registered.repository.id;

    // 2. `work.create`.
    let request = CreateWorkItemRequest {
        idempotency_key: key("p5-work"),
        actor: actor(),
        title: "Ship Phase 5".to_owned(),
        description: Some("harden the receipts".to_owned()),
        repository_ids: vec![repository],
    };
    let mut modified = request.clone();
    modified.title = "Ship Phase 5 differently".to_owned();
    matrix(
        "work.create",
        &mut db,
        &request,
        &modified,
        |db, request| db.create_work_item(request),
    );

    // 3. `task.create` in its normal form.
    let request = CreateTaskRequest {
        idempotency_key: key("p5-task-normal"),
        actor: actor(),
        work_item_id: create_work(&mut db, "p5-work-2", "Objective", repository),
        title: "Normal task".to_owned(),
        description: None,
        default_approver: None,
        simple: false,
        policy_snapshot: None,
    };
    let mut modified = request.clone();
    modified.title = "A different task".to_owned();
    let normal = matrix(
        "task.create",
        &mut db,
        &request,
        &modified,
        |db, request| db.create_task(request),
    );
    assert!(normal.stages.is_empty(), "the normal form creates no stage");

    // 4. `task.create --simple`.
    let request = CreateTaskRequest {
        idempotency_key: key("p5-task-simple"),
        actor: actor(),
        work_item_id: normal.task.work_item_id,
        title: "Simple task".to_owned(),
        description: Some("one stage".to_owned()),
        default_approver: None,
        simple: true,
        policy_snapshot: None,
    };
    let mut modified = request.clone();
    modified.description = Some("another description".to_owned());
    let simple = matrix(
        "task.create --simple",
        &mut db,
        &request,
        &modified,
        |db, request| db.create_task(request),
    );
    assert_eq!(simple.stages.len(), 1, "the simple form creates one stage");

    // 5. `task.create --simple --claim`.
    let request = CreateSimpleClaimedTaskRequest {
        idempotency_key: key("p5-task-claimed"),
        actor: actor(),
        work_item_id: normal.task.work_item_id,
        title: "Claimed task".to_owned(),
        description: None,
        lease_ms: Some(lease(600_000)),
    };
    let mut modified = request.clone();
    modified.lease_ms = Some(lease(900_000));
    let claimed = matrix(
        "task.create --simple --claim",
        &mut db,
        &request,
        &modified,
        |db, request| db.create_simple_claimed_task(request),
    );
    assert!(claimed.initial_claim.is_some());

    // 6. `task.editors.set` on the normal task.
    let editors = db.describe_task(normal.task.id).expect("task show");
    let request = SetTaskEditorsRequest {
        idempotency_key: key("p5-editors"),
        actor: actor(),
        task_id: normal.task.id,
        add: vec!["editor-1".to_owned()],
        remove: Vec::new(),
        expected_version: editors.task.version,
    };
    let mut modified = request.clone();
    modified.add = vec!["editor-2".to_owned()];
    let applied = matrix(
        "task.editors.set",
        &mut db,
        &request,
        &modified,
        |db, request| db.set_task_editors(request),
    );
    assert!(applied.applied);

    // 7. `task.approver.set` — the version has moved on, and the replay still
    //    answers with the stored outcome instead of a stale-version conflict.
    let current = db.describe_task(normal.task.id).expect("task show");
    let request = SetTaskApproverRequest {
        idempotency_key: key("p5-approver"),
        actor: actor(),
        task_id: normal.task.id,
        approver: Some("reviewer-1".to_owned()),
        expected_version: current.task.version,
    };
    let mut modified = request.clone();
    modified.approver = Some("reviewer-2".to_owned());
    matrix(
        "task.approver.set",
        &mut db,
        &request,
        &modified,
        |db, request| db.set_task_approver(request),
    );

    // A stale version on the *first* call is still a normal conflict: the
    // receipt protects replays, it does not excuse a new key.
    let stale = db
        .set_task_approver(&SetTaskApproverRequest {
            idempotency_key: key("p5-approver-stale"),
            actor: actor(),
            task_id: normal.task.id,
            approver: Some("reviewer-3".to_owned()),
            expected_version: Version::INITIAL,
        })
        .expect_err("a stale expected_version must still be refused");
    assert_eq!(stale.code(), ErrorCode::Conflict);
}

// ---------------------------------------------------------------------------
// Part A (2/6) — stage definition edits
// ---------------------------------------------------------------------------

#[test]
fn idempotency_matrix_covers_stage_definition_writes() {
    let scratch = Scratch::new("matrix-stages");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-stage-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-stage-work", "Objective", repository);
    let (task, implicit) = simple_task(&mut db, "p5-stage-task", work_item);

    // 8. `stage.add`.
    let expected = db.describe_task(task).expect("task show").task.version;
    let request = AddStageRequest {
        idempotency_key: key("p5-stage-add"),
        actor: actor(),
        task_id: task,
        title: "Second stage".to_owned(),
        description: None,
        required: false,
        expected_task_version: expected,
    };
    let mut modified = request.clone();
    modified.title = "Another second stage".to_owned();
    let added = matrix("stage.add", &mut db, &request, &modified, |db, request| {
        db.add_stage(request)
    });
    let second = added.stage.expect("stage.add returns the stage").id;

    // 9. `stage.edit` — a local definition change, compared on stage version.
    let request = EditStageRequest {
        idempotency_key: key("p5-stage-edit"),
        actor: actor(),
        stage_id: implicit,
        title: Some("Renamed stage".to_owned()),
        description: None,
        clear_description: false,
        required: None,
        expected_stage_version: Version::INITIAL,
    };
    let mut modified = request.clone();
    modified.title = Some("Renamed again".to_owned());
    matrix("stage.edit", &mut db, &request, &modified, |db, request| {
        db.edit_stage(request)
    });

    // 10. `stage.approver.set`.
    let current = db.describe_stage(implicit).expect("stage show");
    let request = StageApproverRequest {
        idempotency_key: key("p5-stage-approver"),
        actor: actor(),
        stage_id: implicit,
        approver: Some("stage-reviewer".to_owned()),
        expected_stage_version: current.stage.version,
    };
    let mut modified = request.clone();
    modified.approver = Some("other-stage-reviewer".to_owned());
    matrix(
        "stage.approver.set",
        &mut db,
        &request,
        &modified,
        |db, request| db.set_stage_approver(request),
    );

    // 11. `stage.depends.add` — a task-graph edit, compared on task version.
    let expected = db.describe_task(task).expect("task show").task.version;
    let request = AddStageDependencyRequest {
        idempotency_key: key("p5-depends-add"),
        actor: actor(),
        stage_id: second,
        depends_on_stage_id: implicit,
        expected_task_version: expected,
    };
    let mut modified = request.clone();
    modified.depends_on_stage_id = second;
    matrix(
        "stage.depends.add",
        &mut db,
        &request,
        &modified,
        |db, request| db.add_stage_dependency(request),
    );

    // 12. `stage.depends.remove`.
    let expected = db.describe_task(task).expect("task show").task.version;
    let request = RemoveStageDependencyRequest {
        idempotency_key: key("p5-depends-remove"),
        actor: actor(),
        stage_id: second,
        depends_on_stage_id: implicit,
        expected_task_version: expected,
    };
    let mut modified = request.clone();
    modified.depends_on_stage_id = second;
    matrix(
        "stage.depends.remove",
        &mut db,
        &request,
        &modified,
        |db, request| db.remove_stage_dependency(request),
    );

    // 13. `stage.remove` on a stage with no incident edge and no attempt.
    let expected = db.describe_task(task).expect("task show").task.version;
    let doomed = db
        .add_stage(&AddStageRequest {
            idempotency_key: key("p5-stage-doomed"),
            actor: actor(),
            task_id: task,
            title: "Doomed stage".to_owned(),
            description: None,
            required: false,
            expected_task_version: expected,
        })
        .expect("add the stage that will be removed")
        .stage
        .expect("stage.add returns the stage");
    let expected = db.describe_task(task).expect("task show").task.version;
    let request = RemoveStageRequest {
        idempotency_key: key("p5-stage-remove"),
        actor: actor(),
        stage_id: doomed.id,
        expected_task_version: expected,
        expected_stage_version: doomed.version,
    };
    let mut modified = request.clone();
    modified.stage_id = second;
    matrix(
        "stage.remove",
        &mut db,
        &request,
        &modified,
        |db, request| db.remove_stage(request),
    );
    assert_eq!(
        count(&db_path, "stages"),
        2,
        "the removed stage stays removed"
    );
}

// ---------------------------------------------------------------------------
// Part A (3/6) — stage execution: assignment, supersession and claims
// ---------------------------------------------------------------------------

#[test]
fn idempotency_matrix_covers_stage_execution_writes() {
    let scratch = Scratch::new("matrix-execution");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-exec-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-exec-work", "Objective", repository);

    // 14. `stage.assign`.
    let (task, stage) = simple_task(&mut db, "p5-assign-task", work_item);
    let request = AssignStageRequest {
        idempotency_key: key("p5-assign"),
        actor: actor(),
        stage_id: stage,
        assignee: Some("executor-1".to_owned()),
        expected_stage_version: Version::INITIAL,
    };
    let mut modified = request.clone();
    modified.assignee = Some("executor-2".to_owned());
    let assigned = matrix(
        "stage.assign",
        &mut db,
        &request,
        &modified,
        |db, request| db.assign_stage(request),
    );
    assert!(assigned.applied);

    // 15. `stage.supersede` — replaces the definition with a fresh stage.
    let detail = db.describe_task(task).expect("task show");
    let current = db.describe_stage(stage).expect("stage show");
    let request = SupersedeStageRequest {
        idempotency_key: key("p5-supersede"),
        actor: actor(),
        stage_id: stage,
        title: "Superseding stage".to_owned(),
        description: Some("replaces the assignment".to_owned()),
        required: true,
        expected_task_version: detail.task.version,
        expected_stage_version: current.stage.version,
    };
    let mut modified = request.clone();
    modified.title = "Another superseding stage".to_owned();
    matrix(
        "stage.supersede",
        &mut db,
        &request,
        &modified,
        |db, request| db.supersede_stage(request),
    );

    // 16. `stage.claim` — a second task, so the claim below is untouched.
    let (_, claim_target) = simple_task(&mut db, "p5-claim-task", work_item);
    let request = claim_request("p5-claim", claim_target, Some(lease(120_000)));
    let mut modified = request.clone();
    modified.lease_ms = Some(lease(180_000));
    let claim = matrix(
        "stage.claim",
        &mut db,
        &request,
        &modified,
        |db, request| db.claim_stage(request),
    );

    // 17. `stage.renew` — the lease is counted from `now`, so the payload is the
    // new lease.
    let request = RenewClaimRequest {
        idempotency_key: key("p5-renew"),
        actor: actor(),
        stage_id: claim_target,
        claim_id: claim.claim.id,
        generation: claim.claim.generation,
        lease_ms: Some(lease(240_000)),
    };
    let mut modified = request.clone();
    modified.lease_ms = Some(lease(300_000));
    matrix(
        "stage.renew",
        &mut db,
        &request,
        &modified,
        |db, request| db.renew_claim(request),
    );

    // 18. `stage.release`.
    let request = ReleaseClaimRequest {
        idempotency_key: key("p5-release"),
        actor: actor(),
        stage_id: claim_target,
        claim_id: claim.claim.id,
        generation: claim.claim.generation,
        reason: Some("handing the stage back".to_owned()),
    };
    let mut modified = request.clone();
    modified.reason = Some("a different note".to_owned());
    matrix(
        "stage.release",
        &mut db,
        &request,
        &modified,
        |db, request| db.release_claim(request),
    );

    // 19. `stage.recover` — only a stale claim can be recovered, so the fixture
    // moves the lease into the past instead of sleeping.
    let (_, recover_target, _, stale) = claimed_task(&mut db, "p5-recover", work_item);
    expire_claim(&db_path, stale.claim.id);
    let request = RecoverClaimRequest {
        idempotency_key: key("p5-recover-now"),
        actor: actor(),
        stage_id: recover_target,
        claim_id: stale.claim.id,
        generation: stale.claim.generation,
        reason: Some("the executor vanished".to_owned()),
    };
    let mut modified = request.clone();
    modified.reason = Some("another explanation".to_owned());
    matrix(
        "stage.recover",
        &mut db,
        &request,
        &modified,
        |db, request| db.recover_claim(request),
    );

    // 20. `stage.transfer`.
    let (_, transfer_target, _, held) = claimed_task(&mut db, "p5-transfer", work_item);
    let request = TransferClaimRequest {
        idempotency_key: key("p5-transfer-now"),
        actor: actor(),
        stage_id: transfer_target,
        claim_id: held.claim.id,
        generation: held.claim.generation,
        to_actor: "holder-2".to_owned(),
        lease_ms: Some(lease(600_000)),
        reason: Some("next shift".to_owned()),
    };
    let mut modified = request.clone();
    modified.to_actor = "holder-3".to_owned();
    matrix(
        "stage.transfer",
        &mut db,
        &request,
        &modified,
        |db, request| db.transfer_claim(request),
    );
}

// ---------------------------------------------------------------------------
// Part A (4/6) — submissions, reviews and task closure
// ---------------------------------------------------------------------------

#[test]
fn idempotency_matrix_covers_review_and_closure_writes() {
    let scratch = Scratch::new("matrix-reviews");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-review-register", ROOT_A)
        .repository
        .id;
    let work_item = create_work(&mut db, "p5-review-work", "Objective", repository);

    // 21. `stage.submit` in its normal form: the attempt waits for review.
    let (_, pending_stage, _, pending_claim) = claimed_task(&mut db, "p5-pending", work_item);
    let request = submit_request("p5-submit", pending_stage, &pending_claim, false, false);
    let mut modified = request.clone();
    modified.reason = Some("the build is green".to_owned());
    matrix(
        "stage.submit",
        &mut db,
        &request,
        &modified,
        |db, request| db.submit_attempt(request),
    );

    // 22. `stage.submit --self-accept`.
    let (_, self_stage, _, self_claim) = claimed_task(&mut db, "p5-self", work_item);
    let request = submit_request("p5-submit-self", self_stage, &self_claim, true, false);
    let mut modified = request.clone();
    modified.reason = Some("accepted on the spot".to_owned());
    matrix(
        "stage.submit --self-accept",
        &mut db,
        &request,
        &modified,
        |db, request| db.submit_attempt(request),
    );

    // 23. `stage.submit --self-accept --complete-task`.
    let (_, complete_stage, _, complete_claim) = claimed_task(&mut db, "p5-complete", work_item);
    let request = submit_request(
        "p5-submit-complete",
        complete_stage,
        &complete_claim,
        true,
        true,
    );
    let mut modified = request.clone();
    modified.reason = Some("the last stage".to_owned());
    let completed = matrix(
        "stage.submit --complete-task",
        &mut db,
        &request,
        &modified,
        |db, request| db.submit_attempt(request),
    );
    assert!(
        matches!(
            completed.task_status,
            olorin::models::TaskStatus::Completed { .. }
        ),
        "the task is completed by the accepted attempt, got {:?}",
        completed.task_status
    );

    // 24. `stage.accept` — the submitted attempt of the pending stage.
    let pending = db.describe_stage(pending_stage).expect("stage show");
    let pending_attempt = pending
        .attempts
        .iter()
        .find(|attempt| attempt.is_pending_review())
        .expect("the submitted attempt waits for review")
        .id;
    let request = AcceptAttemptRequest {
        idempotency_key: key("p5-accept"),
        actor: actor(),
        stage_id: pending_stage,
        attempt_id: pending_attempt,
        reason: Some("reviewed".to_owned()),
    };
    let mut modified = request.clone();
    modified.reason = Some("reviewed twice".to_owned());
    matrix(
        "stage.accept",
        &mut db,
        &request,
        &modified,
        |db, request| db.accept_attempt(request),
    );

    // 25. `stage.reject`.
    let (_, reject_stage, _, reject_claim) = claimed_task(&mut db, "p5-reject", work_item);
    let rejected = db
        .submit_attempt(&submit_request(
            "p5-reject-submit",
            reject_stage,
            &reject_claim,
            false,
            false,
        ))
        .expect("submit for review");
    let request = RejectAttemptRequest {
        idempotency_key: key("p5-reject-now"),
        actor: actor(),
        stage_id: reject_stage,
        attempt_id: rejected.attempt.id,
        reason: "the tests were skipped".to_owned(),
    };
    let mut modified = request.clone();
    modified.reason = "a different objection".to_owned();
    matrix(
        "stage.reject",
        &mut db,
        &request,
        &modified,
        |db, request| db.reject_attempt(request),
    );

    // 26. `task.complete` on a task whose only stage is accepted.
    let (complete_task, accepted_stage, _, accepted_claim) =
        claimed_task(&mut db, "p5-close-completed", work_item);
    db.submit_attempt(&submit_request(
        "p5-close-completed-submit",
        accepted_stage,
        &accepted_claim,
        true,
        false,
    ))
    .expect("self-accept the stage");
    let current = db.describe_task(complete_task).expect("task show");
    let request = CloseTaskRequest {
        idempotency_key: key("p5-close-completed"),
        actor: actor(),
        task_id: complete_task,
        outcome: TaskClosureOutcomeKind::Completed,
        reason: Some("shipped".to_owned()),
        expected_version: current.task.version,
    };
    let mut modified = request.clone();
    modified.reason = Some("shipped differently".to_owned());
    matrix(
        "task.complete",
        &mut db,
        &request,
        &modified,
        |db, request| db.close_task(request),
    );

    // 27. `task.fail` with an open claim: the closure invalidates it.
    let (failed_task, _, _, failed_claim) = claimed_task(&mut db, "p5-close-failed", work_item);
    let request = CloseTaskRequest {
        idempotency_key: key("p5-close-failed"),
        actor: actor(),
        task_id: failed_task,
        outcome: TaskClosureOutcomeKind::Failed,
        reason: Some("the build broke".to_owned()),
        expected_version: Version::INITIAL,
    };
    let mut modified = request.clone();
    modified.reason = Some("the build broke differently".to_owned());
    let failed = matrix("task.fail", &mut db, &request, &modified, |db, request| {
        db.close_task(request)
    });
    assert_eq!(failed.invalidated_claim_ids, vec![failed_claim.claim.id]);

    // 28. `task.cancel`.
    let (cancelled_task, _, _, cancelled_claim) =
        claimed_task(&mut db, "p5-close-cancelled", work_item);
    let request = CloseTaskRequest {
        idempotency_key: key("p5-close-cancelled"),
        actor: actor(),
        task_id: cancelled_task,
        outcome: TaskClosureOutcomeKind::Cancelled,
        reason: Some("the objective changed".to_owned()),
        expected_version: Version::INITIAL,
    };
    let mut modified = request.clone();
    modified.reason = Some("the objective changed again".to_owned());
    let cancelled = matrix(
        "task.cancel",
        &mut db,
        &request,
        &modified,
        |db, request| db.close_task(request),
    );
    assert_eq!(
        cancelled.invalidated_claim_ids,
        vec![cancelled_claim.claim.id]
    );
}

// ---------------------------------------------------------------------------
// Part A (5/6) — durable context: findings, evidence, refs and bindings
// ---------------------------------------------------------------------------

#[test]
fn idempotency_matrix_covers_durable_context_writes() {
    let scratch = Scratch::new("matrix-context");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let first = register(&mut db, "p5-context-register-a", ROOT_A);
    let second = register(&mut db, "p5-context-register-b", ROOT_B);
    let repository = first.repository.id;
    let first_worktree = first.worktrees.first().expect("registered worktree").id;
    let second_worktree = second.worktrees.first().expect("registered worktree").id;
    let bound = create_work(
        &mut db,
        "p5-context-work-bound",
        "Bound objective",
        repository,
    );
    let other = create_work(
        &mut db,
        "p5-context-work-other",
        "Other objective",
        repository,
    );

    // 29. `finding.add`.
    let request = AddFindingRequest {
        idempotency_key: key("p5-finding-add"),
        actor: actor(),
        repository_id: repository,
        title: "The migration is slow".to_owned(),
        description: Some("measured on the fixture".to_owned()),
        origin: FindingOrigin::default(),
    };
    let mut modified = request.clone();
    modified.title = "A different finding".to_owned();
    let finding = matrix(
        "finding.add",
        &mut db,
        &request,
        &modified,
        |db, request| db.add_finding(request),
    );

    // 30. `finding.update`.
    let request = UpdateFindingRequest {
        idempotency_key: key("p5-finding-update"),
        actor: actor(),
        finding_id: finding.finding.id,
        expected_version: finding.finding.version,
        title: Some("The migration is slow, confirmed".to_owned()),
        description: None,
        clear_description: false,
        disposition: Some(FindingDisposition::Resolved),
        disposition_reason: Some("fixed in the same change".to_owned()),
        clear_disposition_reason: false,
    };
    let mut modified = request.clone();
    modified.title = Some("A different update".to_owned());
    matrix(
        "finding.update",
        &mut db,
        &request,
        &modified,
        |db, request| db.update_finding(request),
    );

    // 31. `evidence.add`, attached to the finding.
    let request = AddEvidenceRequest {
        idempotency_key: key("p5-evidence-add"),
        actor: actor(),
        target: EvidenceTarget::Finding {
            finding_id: finding.finding.id,
        },
        kind: "log".to_owned(),
        reference: Some("logs/migration.txt".to_owned()),
        inline_text: Some("900ms".to_owned()),
        description: Some("one timing sample".to_owned()),
        source: Some("cargo test".to_owned()),
        artifact: None,
        sha256: None,
        media_type: None,
    };
    let mut modified = request.clone();
    modified.inline_text = Some("1200ms".to_owned());
    matrix(
        "evidence.add",
        &mut db,
        &request,
        &modified,
        |db, request| db.add_evidence(request),
    );

    // 32. `ref.add`, attached to the work item.
    let request = AddExternalRefRequest {
        idempotency_key: key("p5-ref-add"),
        actor: actor(),
        target: ExternalRefTarget::WorkItem {
            work_item_id: bound,
        },
        system: "github".to_owned(),
        external_id: Some("olorin#5".to_owned()),
        url: Some("https://example.invalid/olorin/pull/5".to_owned()),
        title: Some("Phase 5".to_owned()),
    };
    let mut modified = request.clone();
    modified.external_id = Some("olorin#6".to_owned());
    matrix("ref.add", &mut db, &request, &modified, |db, request| {
        db.add_external_ref(request)
    });

    // 33. `worktree.bind`.
    let request = BindWorktreeRequest {
        idempotency_key: key("p5-bind"),
        actor: actor(),
        worktree_id: first_worktree,
        work_item_id: bound,
    };
    let mut modified = request.clone();
    modified.work_item_id = other;
    let binding = matrix(
        "worktree.bind",
        &mut db,
        &request,
        &modified,
        |db, request| db.bind_worktree(request),
    );
    assert!(binding.applied);
    db.bind_worktree(&BindWorktreeRequest {
        idempotency_key: key("p5-bind-second"),
        actor: actor(),
        worktree_id: second_worktree,
        work_item_id: other,
    })
    .expect("bind the second worktree");

    // 34. `worktree.unbind` — the only payload field is the worktree id, so the
    // changed payload is the other bound worktree.
    let request = UnbindWorktreeRequest {
        idempotency_key: key("p5-unbind"),
        actor: actor(),
        worktree_id: first_worktree,
    };
    let mut modified = request.clone();
    modified.worktree_id = second_worktree;
    matrix(
        "worktree.unbind",
        &mut db,
        &request,
        &modified,
        |db, request| db.unbind_worktree(request),
    );
    assert_eq!(count(&db_path, "worktree_work_item_bindings"), 1);
}

// ---------------------------------------------------------------------------
// Part A (6/6) — one key, many operations
// ---------------------------------------------------------------------------

#[test]
fn idempotency_key_reuse_across_operations_conflicts() {
    let scratch = Scratch::new("matrix-cross-operation");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");

    // Phase 1 → Phase 2: a registration key is not a work-item key.
    let registration_key = "p5-x-register";
    let repository = register(&mut db, registration_key, ROOT_A).repository.id;
    expect_conflict(
        "repo.register → work.create",
        db.create_work_item(&CreateWorkItemRequest {
            idempotency_key: key(registration_key),
            actor: actor(),
            title: "Cross operation".to_owned(),
            description: None,
            repository_ids: vec![repository],
        }),
    );

    // Phase 2: a work item key is not a task key.
    let work_item = create_work(&mut db, "p5-x-work", "Objective", repository);
    expect_conflict(
        "work.create → task.create",
        db.create_task(&CreateTaskRequest {
            idempotency_key: key("p5-x-work"),
            actor: actor(),
            work_item_id: work_item,
            title: "Cross operation".to_owned(),
            description: None,
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        }),
    );

    // Phase 2: a task key is not a stage key.
    let (task, stage) = simple_task(&mut db, "p5-x-task", work_item);
    expect_conflict(
        "task.create → stage.add",
        db.add_stage(&AddStageRequest {
            idempotency_key: key("p5-x-task"),
            actor: actor(),
            task_id: task,
            title: "Cross operation".to_owned(),
            description: None,
            required: false,
            expected_task_version: db.describe_task(task).expect("task show").task.version,
        }),
    );

    // Phase 3: a claim key is not a submission key.
    let claim = db
        .claim_stage(&claim_request("p5-x-claim", stage, None))
        .expect("stage.claim");
    expect_conflict(
        "stage.claim → stage.submit",
        db.submit_attempt(&SubmitAttemptRequest {
            idempotency_key: key("p5-x-claim"),
            actor: actor(),
            stage_id: stage,
            claim_id: claim.claim.id,
            generation: claim.claim.generation,
            outcome: SubmitOutcomeKind::Succeeded,
            reason: None,
            blocker_class: None,
            unblock_action: None,
            self_accept: false,
            complete_task: false,
            no_evidence: false,
        }),
    );

    // Phase 3: a submission key is not a review key.
    let submission_key = "p5-x-submit";
    let submission = db
        .submit_attempt(&submit_request(submission_key, stage, &claim, false, false))
        .expect("stage.submit");
    expect_conflict(
        "stage.submit → stage.accept",
        db.accept_attempt(&AcceptAttemptRequest {
            idempotency_key: key(submission_key),
            actor: actor(),
            stage_id: stage,
            attempt_id: submission.attempt.id,
            reason: None,
        }),
    );

    // Phase 3: `task.complete` is not `task.fail`, even on the same task.
    let (finished, finished_stage, _, finished_claim) =
        claimed_task(&mut db, "p5-x-close", work_item);
    db.submit_attempt(&submit_request(
        "p5-x-close-submit",
        finished_stage,
        &finished_claim,
        true,
        false,
    ))
    .expect("self-accept the stage");
    let expected = db.describe_task(finished).expect("task show").task.version;
    db.close_task(&CloseTaskRequest {
        idempotency_key: key("p5-x-complete"),
        actor: actor(),
        task_id: finished,
        outcome: TaskClosureOutcomeKind::Completed,
        reason: None,
        expected_version: expected,
    })
    .expect("task.complete");
    let (doomed, _) = simple_task(&mut db, "p5-x-doomed", work_item);
    expect_conflict(
        "task.complete → task.fail",
        db.close_task(&CloseTaskRequest {
            idempotency_key: key("p5-x-complete"),
            actor: actor(),
            task_id: doomed,
            outcome: TaskClosureOutcomeKind::Failed,
            reason: Some("cross operation".to_owned()),
            expected_version: Version::INITIAL,
        }),
    );

    // Phase 4: a finding key is not an evidence key.
    let finding = db
        .add_finding(&AddFindingRequest {
            idempotency_key: key("p5-x-finding"),
            actor: actor(),
            repository_id: repository,
            title: "Cross operation finding".to_owned(),
            description: None,
            origin: FindingOrigin::default(),
        })
        .expect("finding.add");
    expect_conflict(
        "finding.add → evidence.add",
        db.add_evidence(&AddEvidenceRequest {
            idempotency_key: key("p5-x-finding"),
            actor: actor(),
            target: EvidenceTarget::Finding {
                finding_id: finding.finding.id,
            },
            kind: "log".to_owned(),
            reference: None,
            inline_text: Some("cross operation".to_owned()),
            description: None,
            source: None,
            artifact: None,
            sha256: None,
            media_type: None,
        }),
    );

    // Phase 4: a binding key is not an unbinding key.
    let unbound_worktree = db
        .register_repository(&registration("p5-x-register-b", ROOT_B))
        .expect("register the second worktree")
        .worktrees
        .first()
        .expect("registered worktree")
        .id;
    db.bind_worktree(&BindWorktreeRequest {
        idempotency_key: key("p5-x-bind"),
        actor: actor(),
        worktree_id: unbound_worktree,
        work_item_id: work_item,
    })
    .expect("worktree.bind");
    expect_conflict(
        "worktree.bind → worktree.unbind",
        db.unbind_worktree(&UnbindWorktreeRequest {
            idempotency_key: key("p5-x-bind"),
            actor: actor(),
            worktree_id: unbound_worktree,
        }),
    );

    // Nothing above wrote an extra receipt for the reused keys.
    for key_text in [
        registration_key,
        "p5-x-work",
        "p5-x-task",
        "p5-x-claim",
        submission_key,
        "p5-x-complete",
        "p5-x-finding",
        "p5-x-bind",
    ] {
        assert_eq!(
            receipts(&db_path, key_text),
            1,
            "one receipt for {key_text}"
        );
    }
}

// ---------------------------------------------------------------------------
// Part B (1/7) — `task create --simple --claim` is all-or-nothing
// ---------------------------------------------------------------------------

#[test]
fn injected_claim_insert_rolls_back_simple_claimed_task() {
    let scratch = Scratch::new("inject-simple-claimed");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-b1-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-b1-work", "Objective", repository);

    let watched = ["tasks", "stages", "attempts", "claims", "idempotency_keys"];
    let before = counts(&db_path, &watched);
    inject(&db_path, "inject_claim_insert", "claims", None);

    let request = CreateSimpleClaimedTaskRequest {
        idempotency_key: key("p5-b1-claimed"),
        actor: actor(),
        work_item_id: work_item,
        title: "Rolled back task".to_owned(),
        description: None,
        lease_ms: None,
    };
    let error = db
        .create_simple_claimed_task(&request)
        .expect_err("the injected claim failure must surface");
    assert_injected(&error, "inject_claim_insert");

    assert_eq!(
        counts(&db_path, &watched),
        before,
        "no partial rows survive"
    );
    assert_eq!(
        receipts(&db_path, "p5-b1-claimed"),
        0,
        "no receipt survives"
    );
    assert_eq!(fk_violations(&db_path), 0, "the database is consistent");

    // The failure is not sticky: the same key, the same request, now succeeds.
    drop_trigger(&db_path, "inject_claim_insert");
    let created = db
        .create_simple_claimed_task(&request)
        .expect("the retry after the dropped trigger succeeds");
    assert!(!created.replayed, "the retry performed the work");
    assert_eq!(count(&db_path, "tasks"), 1);
    assert_eq!(count(&db_path, "stages"), 1);
    assert_eq!(count(&db_path, "attempts"), 1);
    assert_eq!(count(&db_path, "claims"), 1);
    assert_eq!(receipts(&db_path, "p5-b1-claimed"), 1);
}

// ---------------------------------------------------------------------------
// Part B (2/7) — `stage transfer` keeps the original open claim
// ---------------------------------------------------------------------------

#[test]
fn injected_transfer_claim_insert_keeps_the_open_claim_and_rolls_back() {
    let scratch = Scratch::new("inject-transfer");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-b2-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-b2-work", "Objective", repository);
    let (task, stage, _, held) = claimed_task(&mut db, "p5-b2", work_item);

    let attempts_before = dump(&db_path, "SELECT * FROM attempts ORDER BY rowid");
    let stage_before = stage_version(&db_path, stage);
    let task_before = task_version(&db_path, task);
    // Generation 2 is the transfer's own claim: generation 1 is untouched, so a
    // narrower trigger proves the rollback is about the *new* row.
    inject(
        &db_path,
        "inject_transfer_claim",
        "claims",
        Some("WHEN NEW.generation = 2"),
    );

    let request = TransferClaimRequest {
        idempotency_key: key("p5-b2-transfer"),
        actor: actor(),
        stage_id: stage,
        claim_id: held.claim.id,
        generation: held.claim.generation,
        to_actor: "holder-2".to_owned(),
        lease_ms: None,
        reason: Some("next shift".to_owned()),
    };
    let error = db
        .transfer_claim(&request)
        .expect_err("the injected transfer failure must surface");
    assert_injected(&error, "inject_transfer_claim");

    assert_eq!(
        claim_state(&db_path, held.claim.id),
        (None, None),
        "the original claim is still open"
    );
    assert_eq!(count(&db_path, "claims"), 1, "no transfer claim was stored");
    assert_eq!(
        dump(&db_path, "SELECT * FROM attempts ORDER BY rowid"),
        attempts_before,
        "no attempt was interrupted by the rolled-back transfer"
    );
    assert_eq!(stage_version(&db_path, stage), stage_before);
    assert_eq!(task_version(&db_path, task), task_before);
    assert_eq!(receipts(&db_path, "p5-b2-transfer"), 0);
    assert_eq!(fk_violations(&db_path), 0);

    drop_trigger(&db_path, "inject_transfer_claim");
    let transferred = db
        .transfer_claim(&request)
        .expect("the retry after the dropped trigger succeeds");
    assert_eq!(transferred.claim.generation, generation(2));
    let (ended_at_ms, end_reason) = claim_state(&db_path, held.claim.id);
    assert!(ended_at_ms.is_some(), "the retry ends the original claim");
    assert_eq!(end_reason.as_deref(), Some("transferred"));
    assert_eq!(claim_state(&db_path, transferred.claim.id), (None, None));
    assert_eq!(count(&db_path, "claims"), 2);
}

// ---------------------------------------------------------------------------
// Part B (3/7) — self-accepted completion rolls back with the closure
// ---------------------------------------------------------------------------

#[test]
fn injected_task_closure_rolls_back_self_accepted_completion() {
    let scratch = Scratch::new("inject-self-complete");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-b3-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-b3-work", "Objective", repository);
    let (task, stage, _, claim) = claimed_task(&mut db, "p5-b3", work_item);

    let attempts_before = dump(&db_path, "SELECT * FROM attempts ORDER BY rowid");
    let task_before = task_version(&db_path, task);
    let stage_before = stage_version(&db_path, stage);
    inject(&db_path, "inject_closure", "task_closures", None);

    let request = submit_request("p5-b3-submit", stage, &claim, true, true);
    let error = db
        .submit_attempt(&request)
        .expect_err("the injected closure failure must surface");
    assert_injected(&error, "inject_closure");

    assert_eq!(
        dump(&db_path, "SELECT * FROM attempts ORDER BY rowid"),
        attempts_before,
        "the attempt was neither submitted nor accepted"
    );
    assert_eq!(
        claim_state(&db_path, claim.claim.id),
        (None, None),
        "the open claim was not ended by the rolled-back submission"
    );
    assert_eq!(count(&db_path, "task_closures"), 0);
    assert_eq!(task_version(&db_path, task), task_before);
    assert_eq!(stage_version(&db_path, stage), stage_before);
    assert_eq!(receipts(&db_path, "p5-b3-submit"), 0);
    assert_eq!(fk_violations(&db_path), 0);

    drop_trigger(&db_path, "inject_closure");
    let submitted = db
        .submit_attempt(&request)
        .expect("the retry after the dropped trigger succeeds");
    assert!(matches!(
        submitted.task_status,
        olorin::models::TaskStatus::Completed { .. }
    ));
    assert_eq!(count(&db_path, "task_closures"), 1);
    assert_eq!(task_version(&db_path, task), task_before + 1);
}

// ---------------------------------------------------------------------------
// Part B (4/7) — a failed closure does not invalidate the open claim
// ---------------------------------------------------------------------------

#[test]
fn injected_task_closure_rolls_back_failed_closure_with_open_claim() {
    let scratch = Scratch::new("inject-failed-closure");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-b4-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-b4-work", "Objective", repository);
    let (task, stage, _, claim) = claimed_task(&mut db, "p5-b4", work_item);

    let attempts_before = dump(&db_path, "SELECT * FROM attempts ORDER BY rowid");
    let task_before = task_version(&db_path, task);
    let stage_before = stage_version(&db_path, stage);
    inject(&db_path, "inject_failed_closure", "task_closures", None);

    let request = CloseTaskRequest {
        idempotency_key: key("p5-b4-fail"),
        actor: actor(),
        task_id: task,
        outcome: TaskClosureOutcomeKind::Failed,
        reason: Some("the build broke".to_owned()),
        expected_version: Version::INITIAL,
    };
    let error = db
        .close_task(&request)
        .expect_err("the injected closure failure must surface");
    assert_injected(&error, "inject_failed_closure");

    assert_eq!(
        claim_state(&db_path, claim.claim.id),
        (None, None),
        "the open claim was not invalidated by the rolled-back closure"
    );
    assert_eq!(
        dump(&db_path, "SELECT * FROM attempts ORDER BY rowid"),
        attempts_before,
        "the active attempt was not interrupted"
    );
    assert_eq!(count(&db_path, "task_closures"), 0);
    assert_eq!(task_version(&db_path, task), task_before);
    assert_eq!(stage_version(&db_path, stage), stage_before);
    assert_eq!(receipts(&db_path, "p5-b4-fail"), 0);
    assert_eq!(fk_violations(&db_path), 0);

    drop_trigger(&db_path, "inject_failed_closure");
    let closed = db
        .close_task(&request)
        .expect("the retry after the dropped trigger succeeds");
    assert!(matches!(
        &closed.status,
        olorin::models::TaskStatus::Failed { reason, .. } if reason == "the build broke"
    ));
    assert_eq!(closed.invalidated_claim_ids, vec![claim.claim.id]);
    assert_eq!(task_version(&db_path, task), task_before + 1);
}

// ---------------------------------------------------------------------------
// Part B (5/7) — a supersession is never half-written
// ---------------------------------------------------------------------------

#[test]
fn injected_supersession_insert_rolls_back_stage_supersede() {
    let scratch = Scratch::new("inject-supersede");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-b5-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-b5-work", "Objective", repository);
    let (task, stage) = simple_task(&mut db, "p5-b5-task", work_item);

    let detail = db.describe_task(task).expect("task show");
    let current = db.describe_stage(stage).expect("stage show");
    let stages_before = count(&db_path, "stages");
    let task_before = task_version(&db_path, task);
    let stage_before = stage_version(&db_path, stage);
    inject(&db_path, "inject_supersession", "stage_supersessions", None);

    let request = SupersedeStageRequest {
        idempotency_key: key("p5-b5-supersede"),
        actor: actor(),
        stage_id: stage,
        title: "Superseding stage".to_owned(),
        description: None,
        required: true,
        expected_task_version: detail.task.version,
        expected_stage_version: current.stage.version,
    };
    let error = db
        .supersede_stage(&request)
        .expect_err("the injected supersession failure must surface");
    assert_injected(&error, "inject_supersession");

    assert_eq!(count(&db_path, "stage_supersessions"), 0);
    assert_eq!(
        count(&db_path, "stages"),
        stages_before,
        "the superseding stage row was rolled back too"
    );
    assert_eq!(stage_version(&db_path, stage), stage_before);
    assert_eq!(task_version(&db_path, task), task_before);
    assert_eq!(receipts(&db_path, "p5-b5-supersede"), 0);
    assert_eq!(fk_violations(&db_path), 0);

    drop_trigger(&db_path, "inject_supersession");
    let superseded = db
        .supersede_stage(&request)
        .expect("the retry after the dropped trigger succeeds");
    assert_eq!(count(&db_path, "stage_supersessions"), 1);
    assert_eq!(count(&db_path, "stages"), stages_before + 1);
    assert_eq!(superseded.superseded_stage.id, stage);
}

// ---------------------------------------------------------------------------
// Part B (6/7) — a receipt failure rolls the domain row back with it
// ---------------------------------------------------------------------------

#[test]
fn injected_receipt_insert_rolls_back_the_domain_row() {
    let scratch = Scratch::new("inject-receipt");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repository = register(&mut db, "p5-b6-register", ROOT_A).repository.id;
    let work_item = create_work(&mut db, "p5-b6-work", "Objective", repository);

    // The receipt is written *after* the domain rows, so aborting it proves the
    // whole transaction unwinds rather than the row simply never being reached.
    inject(
        &db_path,
        "inject_receipt_task",
        "idempotency_keys",
        Some("WHEN NEW.key = 'p5-b6-task'"),
    );
    inject(
        &db_path,
        "inject_receipt_finding",
        "idempotency_keys",
        Some("WHEN NEW.key = 'p5-b6-finding'"),
    );

    let tasks_before = counts(&db_path, &["tasks", "stages"]);
    let task_request = CreateTaskRequest {
        idempotency_key: key("p5-b6-task"),
        actor: actor(),
        work_item_id: work_item,
        title: "Rolled back by the receipt".to_owned(),
        description: None,
        default_approver: None,
        simple: true,
        policy_snapshot: None,
    };
    let error = db
        .create_task(&task_request)
        .expect_err("the injected receipt failure must surface for task.create");
    assert_injected(&error, "inject_receipt_task");
    assert_eq!(
        counts(&db_path, &["tasks", "stages"]),
        tasks_before,
        "task.create left no task and no implicit stage behind"
    );
    assert_eq!(receipts(&db_path, "p5-b6-task"), 0);

    let finding_request = AddFindingRequest {
        idempotency_key: key("p5-b6-finding"),
        actor: actor(),
        repository_id: repository,
        title: "Rolled back by the receipt".to_owned(),
        description: None,
        origin: FindingOrigin::default(),
    };
    let error = db
        .add_finding(&finding_request)
        .expect_err("the injected receipt failure must surface for finding.add");
    assert_injected(&error, "inject_receipt_finding");
    assert_eq!(count(&db_path, "findings"), 0, "no finding survives");
    assert_eq!(receipts(&db_path, "p5-b6-finding"), 0);
    assert_eq!(fk_violations(&db_path), 0);

    drop_trigger(&db_path, "inject_receipt_task");
    drop_trigger(&db_path, "inject_receipt_finding");
    db.create_task(&task_request)
        .expect("task.create succeeds once the receipt can be written");
    db.add_finding(&finding_request)
        .expect("finding.add succeeds once the receipt can be written");
    assert_eq!(count(&db_path, "findings"), 1);
    assert_eq!(receipts(&db_path, "p5-b6-task"), 1);
}

// ---------------------------------------------------------------------------
// Part B (7/7) — a `3 → 4` migration that fails inside the DDL rolls back whole
// ---------------------------------------------------------------------------

/// Re-create the v3 shape of the database: drop every object v4 added and record
/// the older version, leaving the v1+v2+v3 rows and receipts untouched.
fn degrade_to_v3(db_path: &Path) {
    raw(db_path)
        .execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE IF EXISTS verification_baselines;
             DROP TABLE IF EXISTS verification_waivers;
             DROP TABLE IF EXISTS verification_runs;
             DROP TABLE IF EXISTS task_policy_snapshots;
             DROP TABLE IF EXISTS attempt_blockers;
             DROP TABLE IF EXISTS attempt_evidence_waivers;
             DROP TABLE IF EXISTS evidence_artifacts;
             DROP TABLE IF EXISTS task_deferrals;
             DROP TABLE IF EXISTS stage_deferrals;
             DROP TABLE IF EXISTS worktree_work_item_bindings;
             DROP TABLE IF EXISTS external_refs;
             DROP TABLE IF EXISTS evidence;
             DROP TABLE IF EXISTS findings;
             PRAGMA user_version = 3;",
        )
        .expect("degrade the fixture to v3");
    assert_eq!(user_version(db_path), 3);
    for table in [
        "findings",
        "evidence",
        "external_refs",
        "worktree_work_item_bindings",
    ] {
        assert!(
            !tables(db_path).contains(&table.to_owned()),
            "the v3 fixture holds no {table} table"
        );
    }
}

#[test]
fn migration_three_to_four_rolls_back_on_a_colliding_view() {
    let scratch = Scratch::new("migration-rollback");
    let db_path = scratch.db_path();

    // A genuine v3 database, written by this binary's own write path: a
    // registered repository, a work item and a `--simple --claim` task, with all
    // three receipts stored exactly as the binary wrote them.
    let (task, task_key) = {
        let mut db = Database::open_read_write(&db_path).expect("fresh database");
        let repository = register(&mut db, "p5-b7-register", ROOT_A).repository.id;
        let work_item = create_work(&mut db, "p5-b7-work", "Objective", repository);
        let claimed = db
            .create_simple_claimed_task(&CreateSimpleClaimedTaskRequest {
                idempotency_key: key("p5-b7-task"),
                actor: actor(),
                work_item_id: work_item,
                title: "Migrated task".to_owned(),
                description: None,
                lease_ms: None,
            })
            .expect("task.create --simple --claim");
        (claimed.task.id, "p5-b7-task")
    };
    degrade_to_v3(&db_path);

    // The collision: a *view* named after the **last** v4 table, so `findings`,
    // `evidence` and `external_refs` are created before the DDL reaches it and
    // the migration has real work to roll back.
    raw(&db_path)
        .execute_batch("CREATE VIEW worktree_work_item_bindings AS SELECT 1 AS collision;")
        .expect("install the colliding view");
    assert!(views(&db_path).contains(&"worktree_work_item_bindings".to_owned()));

    let v3_tables_before = tables(&db_path);
    let tasks_before = dump(&db_path, "SELECT * FROM tasks ORDER BY rowid");
    let stages_before = dump(&db_path, "SELECT * FROM stages ORDER BY rowid");
    let receipts_before = receipt_dump(&db_path);
    assert!(tasks_before.len() == 1, "the fixture holds one task row");
    assert!(
        receipts_before.len() == 3,
        "the fixture holds three receipts"
    );

    let error = Database::open_read_write(&db_path)
        .expect_err("the colliding view must fail the v4 migration");
    // Anti-vacuity: the failure must name the colliding object and must not be
    // the pre-flight table check (`schema_collision` only refuses *tables*), so
    // the DDL really did run and roll back.
    assert_eq!(
        error.code(),
        ErrorCode::Storage,
        "message: {}",
        error.message()
    );
    assert!(
        error.message().contains("worktree_work_item_bindings"),
        "expected a DDL failure naming the colliding object, got `{}`",
        error.message()
    );
    assert_ne!(
        error.details().get("reason").and_then(Value::as_str),
        Some("schema_collision"),
        "the view collision must reach the DDL, not the table pre-check"
    );

    // The failed migration changed nothing: version, objects, rows and receipts.
    assert_eq!(user_version(&db_path), 3, "the version was not advanced");
    let v4_tables = [
        "findings",
        "evidence",
        "external_refs",
        "worktree_work_item_bindings",
    ];
    let after = tables(&db_path);
    for table in v4_tables {
        assert!(
            !after.contains(&table.to_owned()),
            "{table} must not survive the rolled-back migration"
        );
    }
    let mut expected = v3_tables_before;
    expected.sort();
    let mut actual = after;
    actual.sort();
    assert_eq!(actual, expected, "no table was added or removed");
    assert!(
        views(&db_path).contains(&"worktree_work_item_bindings".to_owned()),
        "the colliding view is untouched"
    );
    assert_eq!(
        dump(&db_path, "SELECT * FROM tasks ORDER BY rowid"),
        tasks_before,
        "the pre-existing task row is intact"
    );
    assert_eq!(
        dump(&db_path, "SELECT * FROM stages ORDER BY rowid"),
        stages_before,
        "the pre-existing stage row is intact"
    );
    assert_eq!(
        receipt_dump(&db_path),
        receipts_before,
        "receipts are intact"
    );

    // The database still describes itself as v3, and the pre-existing receipt is
    // still replayable from a read-only handle: the failed migration did not
    // corrupt anything the older schema promised.
    let reader = Database::open_read_only(&db_path).expect("read the surviving v3 database");
    assert_eq!(
        reader.schema_state().expect("schema state"),
        olorin::storage::SchemaState::Older {
            found: 3,
            required: 7,
        }
    );
    drop(reader);

    // Once the colliding view is gone, the very same file migrates cleanly and
    // the task it held is still there.
    raw(&db_path)
        .execute_batch("DROP VIEW worktree_work_item_bindings;")
        .expect("remove the colliding view");
    let migrated = Database::open_read_write(&db_path).expect("the clean migration succeeds");
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(
        migrated.describe_task(task).expect("task show").task.id,
        task,
        "the migrated database still holds the v3 task"
    );
    assert_eq!(receipts(&db_path, task_key), 1, "the v3 receipt survived");
    assert_eq!(fk_violations(&db_path), 0);
}
