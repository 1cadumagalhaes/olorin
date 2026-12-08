//! Phase 3 Wave 2A — eligibility, assignment, supersession and claims.
//!
//! One promise per group, all against a real SQLite database:
//!
//! 1. eligibility is derived from the DAG and from accepted attempts only — an
//!    optional predecessor blocks exactly like a required one;
//! 2. assignment is coordination metadata: it advances the stage version and
//!    nothing else, and it is a successful no-op when unchanged;
//! 3. a claim is exclusive for as long as its row is open, expired or not, and
//!    the attempt it fences carries an immutable definition snapshot;
//! 4. renew, release, recover and transfer respect the lease and the
//!    `(claim_id, generation)` fence, and each of them leaves the attempt
//!    history intact while freeing or reassigning the stage;
//! 5. supersession replaces a definition without rewriting history or any other
//!    stage's edges, and it advances both versions;
//! 6. the Phase 2 verbs are frozen while a stage is claimed and refuse to touch a
//!    closed task at all;
//! 7. every verb replays its receipt before reading state, and a key reused with
//!    different bytes is a conflict.
//!
//! Fixtures write closure rows, attempt rows and assignments with raw SQL where
//! Phase 3 Wave 2B (submission/review/closure) or another slice owns the write
//! path. That is deliberate: these tests must be provable without the neighbouring
//! slice, and the persisted rows are exactly the ones its writes will produce.

use std::fs;
use std::path::{Path, PathBuf};

use olorin::error::{ErrorCode, OlorError};
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{AttemptId, ClaimId, StageId, TaskId, WorkItemId};
use olorin::models::{
    ActorMetadata, AddStageDependencyRequest, AssignStageRequest, AttemptInterruptionReason,
    AttemptLifecycle, AttemptRecord, ClaimEndReason, ClaimStageRequest,
    CreateSimpleClaimedTaskRequest, CreateTaskRequest, CreateWorkItemRequest, EditStageRequest,
    RecoverClaimRequest, ReleaseClaimRequest, RemoveStageRequest, RenewClaimRequest,
    StageExecutionState, TaskDetail, TaskRecord, TaskStatus, TransferClaimRequest,
};
use olorin::storage::Database;
use olorin::time::LeaseDuration;
use olorin::version::{Generation, Version};
use rusqlite::Connection;
use serde_json::Value;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Sandbox, raw SQL and assertion helpers
// ---------------------------------------------------------------------------

struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "olorin-phase3-claims-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }

    fn db_path(&self) -> PathBuf {
        self.path.join("olorin.sqlite3")
    }

    fn open(&self) -> Database {
        Database::open_read_write(&self.db_path()).expect("write path opens")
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
        .expect("count")
}

fn receipt_count(db_path: &Path, operation: &str) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT COUNT(*) FROM idempotency_keys WHERE operation = ?1",
            rusqlite::params![operation],
            |row| row.get(0),
        )
        .expect("receipt count")
}

fn stored_stage_version(db_path: &Path, stage: StageId) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT version FROM stages WHERE id = ?1",
            rusqlite::params![stage.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("stored stage version")
}

fn stored_task_version(db_path: &Path, task: TaskId) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT version FROM tasks WHERE id = ?1",
            rusqlite::params![task.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("stored task version")
}

fn error_of<T: std::fmt::Debug>(result: Result<T, OlorError>) -> OlorError {
    match result {
        Ok(value) => panic!("expected an error, got {value:?}"),
        Err(error) => error,
    }
}

/// Assert the frozen `(code, exit)` pair and the stable `details.reason`.
fn assert_error<T: std::fmt::Debug>(
    result: Result<T, OlorError>,
    code: ErrorCode,
    reason: &str,
) -> OlorError {
    let error = error_of(result);
    assert_eq!(error.code(), code, "message: {}", error.message());
    assert_eq!(error.exit_code(), code.exit_code());
    assert_eq!(
        error.details().get("reason").and_then(Value::as_str),
        Some(reason),
        "message: {}",
        error.message()
    );
    error
}

/// Assert the frozen idempotency-key conflict: same key, different bytes.
///
/// The receipt contract carries the stored and requested operations instead of a
/// `reason` code, so this checks what the contract actually publishes.
fn assert_idempotency_conflict<T: std::fmt::Debug>(
    result: Result<T, OlorError>,
    operation: &str,
) -> OlorError {
    let error = error_of(result);
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(
        detail_text(&error, "requested_operation"),
        Some(operation),
        "message: {}",
        error.message()
    );
    error
}

fn detail_text<'a>(error: &'a OlorError, key: &str) -> Option<&'a str> {
    error.details().get(key).and_then(Value::as_str)
}

fn detail_number(error: &OlorError, key: &str) -> Option<i64> {
    error.details().get(key).and_then(Value::as_i64)
}

// ---------------------------------------------------------------------------
// Fixtures
// ---------------------------------------------------------------------------

fn actor(name: &str) -> ActorMetadata {
    ActorMetadata::parse(name, None, None).expect("valid actor")
}

fn version(value: i64) -> Version {
    Version::new(value).expect("positive version")
}

fn generation(value: i64) -> Generation {
    Generation::new(value).expect("positive generation")
}

fn lease(millis: i64) -> LeaseDuration {
    LeaseDuration::from_millis(millis).expect("valid lease")
}

fn key(value: &str) -> IdempotencyKey {
    IdempotencyKey::parse(value).expect("valid key")
}

/// Deterministic stage id: UUID byte order is canonical text order, so
/// fixture ordering assertions are not incidental.
fn fixed_stage(index: u8) -> StageId {
    let mut bytes = [0u8; 16];
    bytes[0] = index;
    bytes[15] = 0x33;
    StageId::from_uuid(Uuid::from_bytes(bytes))
}

fn insert_fixture_stage(db_path: &Path, task: TaskId, stage: StageId, title: &str, at: i64) {
    raw(db_path)
        .execute(
            "INSERT INTO stages (id, task_id, title, description, required, approver_actor, \
             definition_revision, version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, ?3, NULL, 1, NULL, 1, 1, ?4, 'fixture')",
            rusqlite::params![stage.to_blob().to_vec(), task.to_blob().to_vec(), title, at],
        )
        .expect("fixture stage");
}

fn describe_fixture_stage(db_path: &Path, stage: StageId, description: &str, revision: i64) {
    raw(db_path)
        .execute(
            "UPDATE stages SET description = ?1, definition_revision = ?2 WHERE id = ?3",
            rusqlite::params![description, revision, stage.to_blob().to_vec()],
        )
        .expect("describe fixture stage");
}

fn insert_fixture_edge(db_path: &Path, task: TaskId, stage: StageId, depends_on: StageId, at: i64) {
    raw(db_path)
        .execute(
            "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                task.to_blob().to_vec(),
                stage.to_blob().to_vec(),
                depends_on.to_blob().to_vec(),
                at
            ],
        )
        .expect("fixture edge");
}

fn insert_fixture_editor(db_path: &Path, task: TaskId, editor: &str) {
    raw(db_path)
        .execute(
            "INSERT INTO task_editors (task_id, actor) VALUES (?1, ?2)",
            rusqlite::params![task.to_blob().to_vec(), editor],
        )
        .expect("fixture editor");
}

fn edges_of(db_path: &Path, task: TaskId) -> Vec<(Vec<u8>, Vec<u8>)> {
    let conn = raw(db_path);
    let mut statement = conn
        .prepare(
            "SELECT stage_id, depends_on_stage_id FROM stage_dependencies WHERE task_id = ?1 \
             ORDER BY stage_id, depends_on_stage_id",
        )
        .expect("prepare edge listing");
    let rows = statement
        .query_map(rusqlite::params![task.to_blob().to_vec()], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .expect("read edges");
    rows.map(|row| row.expect("edge row")).collect()
}

/// An accepted `succeeded` attempt, written the way Wave 2B will write it.
fn insert_accepted_attempt(
    db_path: &Path,
    task: TaskId,
    stage: StageId,
    attempt_number: i64,
    generation_number: i64,
    at: i64,
) -> AttemptId {
    let attempt = AttemptId::generate();
    let claim = ClaimId::generate();
    raw(db_path)
        .execute(
            "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
             executor_actor, definition_revision, definition_title, definition_description, \
             definition_required, started_at_ms, lifecycle, execution_outcome, submitted_at_ms, \
             review_state, reviewed_at_ms, reviewed_by_actor) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'fixture-executor', 1, 'fixture stage', NULL, 1, ?7, \
             'submitted', 'succeeded', ?7, 'accepted', ?7, 'fixture-approver')",
            rusqlite::params![
                attempt.to_blob().to_vec(),
                task.to_blob().to_vec(),
                stage.to_blob().to_vec(),
                attempt_number,
                claim.to_blob().to_vec(),
                generation_number,
                at
            ],
        )
        .expect("accepted attempt fixture");
    attempt
}

/// A `succeeded` attempt awaiting review, written the way Wave 2B will write it.
fn insert_pending_review_attempt(
    db_path: &Path,
    task: TaskId,
    stage: StageId,
    attempt_number: i64,
    generation_number: i64,
    at: i64,
) -> AttemptId {
    let attempt = AttemptId::generate();
    let claim = ClaimId::generate();
    raw(db_path)
        .execute(
            "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
             executor_actor, definition_revision, definition_title, definition_description, \
             definition_required, started_at_ms, lifecycle, execution_outcome, submitted_at_ms, \
             review_state) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'fixture-executor', 1, 'fixture stage', NULL, 1, ?7, \
             'submitted', 'succeeded', ?7, 'pending_review')",
            rusqlite::params![
                attempt.to_blob().to_vec(),
                task.to_blob().to_vec(),
                stage.to_blob().to_vec(),
                attempt_number,
                claim.to_blob().to_vec(),
                generation_number,
                at
            ],
        )
        .expect("pending-review attempt fixture");
    attempt
}

/// A `failed` submission: an execution outcome, not an interruption.
fn insert_failed_attempt(
    db_path: &Path,
    task: TaskId,
    stage: StageId,
    attempt_number: i64,
    generation_number: i64,
    at: i64,
) -> AttemptId {
    let attempt = AttemptId::generate();
    let claim = ClaimId::generate();
    raw(db_path)
        .execute(
            "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
             executor_actor, definition_revision, definition_title, definition_description, \
             definition_required, started_at_ms, lifecycle, execution_outcome, outcome_reason, \
             submitted_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'fixture-executor', 1, 'fixture stage', NULL, 1, ?7, \
             'submitted', 'failed', 'the check failed', ?7)",
            rusqlite::params![
                attempt.to_blob().to_vec(),
                task.to_blob().to_vec(),
                stage.to_blob().to_vec(),
                attempt_number,
                claim.to_blob().to_vec(),
                generation_number,
                at
            ],
        )
        .expect("failed attempt fixture");
    attempt
}

fn close_task_row(
    db_path: &Path,
    task: TaskId,
    outcome: &str,
    reason: Option<&str>,
    at: i64,
    closed_by: &str,
) {
    raw(db_path)
        .execute(
            "INSERT INTO task_closures (task_id, outcome, reason, closed_at_ms, closed_by_actor) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![task.to_blob().to_vec(), outcome, reason, at, closed_by],
        )
        .expect("fixture closure");
}

/// Move a stored claim into the past so `now >= expires_at_ms` (stale).
fn expire_claim(db_path: &Path, claim: ClaimId) {
    raw(db_path)
        .execute(
            "UPDATE claims SET acquired_at_ms = 1, renewed_at_ms = NULL, expires_at_ms = 2 \
             WHERE id = ?1",
            rusqlite::params![claim.to_blob().to_vec()],
        )
        .expect("expire claim");
}

fn stored_claim_end(db_path: &Path, claim: ClaimId) -> (Option<i64>, Option<String>) {
    raw(db_path)
        .query_row(
            "SELECT ended_at_ms, end_reason FROM claims WHERE id = ?1",
            rusqlite::params![claim.to_blob().to_vec()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored claim")
}

fn stored_attempt_lifecycle(db_path: &Path, attempt: AttemptId) -> AttemptRecord {
    // Reading the attempt back through the public read path proves the decoder
    // accepted what the claim verb wrote.
    let conn = raw(db_path);
    let stage: Vec<u8> = conn
        .query_row(
            "SELECT stage_id FROM attempts WHERE id = ?1",
            rusqlite::params![attempt.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("attempt stage");
    let stage_id = StageId::from_blob(&stage).expect("stage id");
    let detail = Database::open_read_only(db_path)
        .expect("read path opens")
        .describe_stage(stage_id)
        .expect("stage exists");
    detail
        .attempts
        .into_iter()
        .find(|record| record.id == attempt)
        .expect("attempt exists")
}

// ---------------------------------------------------------------------------
// Request builders and domain helpers
// ---------------------------------------------------------------------------

fn create_work(db: &mut Database, idempotency_key: &str) -> WorkItemId {
    db.create_work_item(&CreateWorkItemRequest {
        idempotency_key: key(idempotency_key),
        actor: actor("owner-1"),
        title: "Objective".to_owned(),
        description: None,
        repository_ids: Vec::new(),
    })
    .expect("work item is created")
    .work_item
    .id
}

fn create_task(db: &mut Database, idempotency_key: &str, work_item: WorkItemId) -> TaskRecord {
    db.create_task(&CreateTaskRequest {
        idempotency_key: key(idempotency_key),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: "Task title".to_owned(),
        description: Some("Task description".to_owned()),
        default_approver: None,
        simple: false,
        policy_snapshot: None,
    })
    .expect("task is created")
    .task
}

/// One task with fixture stages `A`..`H` at distinct creation instants.
fn task_with_stages(scratch: &Scratch, stages: &[StageId]) -> (Database, TaskId) {
    let mut db = scratch.open();
    let work_item = create_work(&mut db, "k-work");
    let task = create_task(&mut db, "k-task", work_item);
    for (index, stage) in stages.iter().enumerate() {
        insert_fixture_stage(
            &scratch.db_path(),
            task.id,
            *stage,
            &format!("stage-{index}"),
            1_000 + index as i64,
        );
    }
    (db, task.id)
}

fn assign_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    assignee: Option<&str>,
    expected_stage_version: i64,
) -> AssignStageRequest {
    AssignStageRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        assignee: assignee.map(str::to_owned),
        expected_stage_version: version(expected_stage_version),
    }
}

fn claim_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    lease_ms: Option<LeaseDuration>,
) -> ClaimStageRequest {
    ClaimStageRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        lease_ms,
        resume_blocked: false,
        resume_deferred: false,
    }
}

fn renew_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    claim_id: ClaimId,
    generation_number: i64,
    lease_ms: Option<LeaseDuration>,
) -> RenewClaimRequest {
    RenewClaimRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        claim_id,
        generation: generation(generation_number),
        lease_ms,
    }
}

fn release_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    claim_id: ClaimId,
    generation_number: i64,
    reason: Option<&str>,
) -> ReleaseClaimRequest {
    ReleaseClaimRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        claim_id,
        generation: generation(generation_number),
        reason: reason.map(str::to_owned),
    }
}

fn recover_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    claim_id: ClaimId,
    generation_number: i64,
    reason: Option<&str>,
) -> RecoverClaimRequest {
    RecoverClaimRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        claim_id,
        generation: generation(generation_number),
        reason: reason.map(str::to_owned),
    }
}

// One hand-over request needs both identities, the target, the lease and the
// note: grouping them into a struct here would only move the same fields.
#[allow(clippy::too_many_arguments)]
fn transfer_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    claim_id: ClaimId,
    generation_number: i64,
    to_actor: &str,
    lease_ms: Option<LeaseDuration>,
    reason: Option<&str>,
) -> TransferClaimRequest {
    TransferClaimRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        claim_id,
        generation: generation(generation_number),
        to_actor: to_actor.to_owned(),
        lease_ms,
        reason: reason.map(str::to_owned),
    }
}

fn edit_stage_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    title: Option<&str>,
    expected_stage_version: i64,
) -> EditStageRequest {
    EditStageRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        title: title.map(str::to_owned),
        description: None,
        clear_description: false,
        required: None,
        expected_stage_version: version(expected_stage_version),
    }
}

fn remove_stage_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    expected_task_version: i64,
    expected_stage_version: i64,
) -> RemoveStageRequest {
    RemoveStageRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        expected_task_version: version(expected_task_version),
        expected_stage_version: version(expected_stage_version),
    }
}

fn add_edge_request(
    idempotency_key: &str,
    stage: StageId,
    depends_on: StageId,
    actor_name: &str,
    expected_task_version: i64,
) -> AddStageDependencyRequest {
    AddStageDependencyRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        depends_on_stage_id: depends_on,
        expected_task_version: version(expected_task_version),
    }
}

fn supersede_request(
    idempotency_key: &str,
    stage: StageId,
    actor_name: &str,
    title: &str,
    expected_task_version: i64,
    expected_stage_version: i64,
) -> olorin::models::SupersedeStageRequest {
    olorin::models::SupersedeStageRequest {
        idempotency_key: key(idempotency_key),
        actor: actor(actor_name),
        stage_id: stage,
        title: title.to_owned(),
        description: None,
        required: true,
        expected_task_version: version(expected_task_version),
        expected_stage_version: version(expected_stage_version),
    }
}

fn simple_claimed_request(
    idempotency_key: &str,
    work_item: WorkItemId,
    title: &str,
    lease_ms: Option<LeaseDuration>,
) -> CreateSimpleClaimedTaskRequest {
    CreateSimpleClaimedTaskRequest {
        idempotency_key: key(idempotency_key),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: title.to_owned(),
        description: Some("Simple task description".to_owned()),
        lease_ms,
    }
}

fn state_of(detail: &TaskDetail, stage: StageId) -> StageExecutionState {
    detail
        .stage_states
        .iter()
        .find(|summary| summary.stage_id == stage)
        .unwrap_or_else(|| panic!("stage {stage} is not summarised"))
        .state
}

fn sorted_stages(stages: &[StageId]) -> Vec<StageId> {
    let mut sorted = stages.to_vec();
    sorted.sort();
    sorted
}

// ---------------------------------------------------------------------------
// Eligibility over the DAG
// ---------------------------------------------------------------------------

#[test]
fn linear_dependencies_report_one_eligible_stage_and_block_the_successor() {
    let scratch = Scratch::new("linear");
    let (first, second) = (fixed_stage(1), fixed_stage(2));
    let (db, task) = task_with_stages(&scratch, &[first, second]);
    insert_fixture_edge(&scratch.db_path(), task, second, first, 2_000);

    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.status, TaskStatus::Open);
    assert_eq!(detail.eligible_stage_ids, vec![first]);
    assert_eq!(state_of(&detail, first), StageExecutionState::Eligible);
    assert_eq!(
        state_of(&detail, second),
        StageExecutionState::BlockedByDependencies
    );
    // One summary per stage, index-aligned with `stages`.
    assert_eq!(detail.stage_states.len(), detail.stages.len());

    // Accepting the predecessor unblocks exactly its successor.
    insert_accepted_attempt(&scratch.db_path(), task, first, 1, 1, 3_000);
    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.eligible_stage_ids, vec![second]);
    assert_eq!(state_of(&detail, first), StageExecutionState::Accepted);
}

#[test]
fn diamond_dependencies_become_eligible_in_accepted_order() {
    let scratch = Scratch::new("diamond");
    let (root, left, right, join) = (
        fixed_stage(1),
        fixed_stage(2),
        fixed_stage(3),
        fixed_stage(4),
    );
    let (db, task) = task_with_stages(&scratch, &[root, left, right, join]);
    let path = scratch.db_path();
    insert_fixture_edge(&path, task, left, root, 2_000);
    insert_fixture_edge(&path, task, right, root, 2_001);
    insert_fixture_edge(&path, task, join, left, 2_002);
    insert_fixture_edge(&path, task, join, right, 2_003);

    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.eligible_stage_ids, vec![root]);

    insert_accepted_attempt(&path, task, root, 1, 1, 3_000);
    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.eligible_stage_ids, sorted_stages(&[left, right]));
    assert_eq!(
        state_of(&detail, join),
        StageExecutionState::BlockedByDependencies
    );

    insert_accepted_attempt(&path, task, left, 1, 1, 3_100);
    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.eligible_stage_ids, vec![right]);

    insert_accepted_attempt(&path, task, right, 1, 1, 3_200);
    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.eligible_stage_ids, vec![join]);
}

#[test]
fn an_optional_predecessor_still_blocks_its_successor() {
    let scratch = Scratch::new("optional");
    let (optional, successor) = (fixed_stage(1), fixed_stage(2));
    let (db, task) = task_with_stages(&scratch, &[optional, successor]);
    // The predecessor is optional, and so is the successor: `required` governs
    // `task complete`, never eligibility (contract §1.6).
    raw(&scratch.db_path())
        .execute(
            "UPDATE stages SET required = 0 WHERE task_id = ?1",
            rusqlite::params![task.to_blob().to_vec()],
        )
        .expect("optional stages");
    insert_fixture_edge(&scratch.db_path(), task, successor, optional, 2_000);

    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.eligible_stage_ids, vec![optional]);
    assert_eq!(
        state_of(&detail, successor),
        StageExecutionState::BlockedByDependencies
    );

    insert_accepted_attempt(&scratch.db_path(), task, optional, 1, 1, 3_000);
    let detail = db.describe_task(task).expect("task describes");
    assert_eq!(detail.eligible_stage_ids, vec![successor]);
}

#[test]
fn describe_stage_reports_the_derived_state_and_eligibility() {
    let scratch = Scratch::new("describe-stage");
    let (first, second) = (fixed_stage(1), fixed_stage(2));
    let (db, task) = task_with_stages(&scratch, &[first, second]);
    insert_fixture_edge(&scratch.db_path(), task, second, first, 2_000);

    let detail = db.describe_stage(second).expect("stage describes");
    assert_eq!(detail.stage.task_id, task);
    assert_eq!(detail.task_status, TaskStatus::Open);
    assert_eq!(detail.state, StageExecutionState::BlockedByDependencies);
    assert!(!detail.eligible);
    assert_eq!(detail.assignee, None);
    assert_eq!(detail.superseded_by, None);
    assert_eq!(detail.open_claim, None);
    assert!(detail.attempts.is_empty());
    // The predecessor edge is incident to the stage and therefore reported.
    assert_eq!(detail.dependencies.len(), 1);

    let detail = db.describe_stage(first).expect("stage describes");
    assert_eq!(detail.state, StageExecutionState::Eligible);
    assert!(detail.eligible);
}

// ---------------------------------------------------------------------------
// Assignment
// ---------------------------------------------------------------------------

#[test]
fn stage_assign_sets_clears_and_never_touches_the_definition_revision() {
    let scratch = Scratch::new("assign");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);
    describe_fixture_stage(&scratch.db_path(), stage, "body", 3);

    let outcome = db
        .assign_stage(&assign_request(
            "k-assign-1",
            stage,
            "owner-1",
            Some("alice"),
            1,
        ))
        .expect("assignee is set");
    assert!(outcome.applied);
    assert!(!outcome.replayed);
    assert_eq!(outcome.assignee.as_deref(), Some("alice"));
    assert_eq!(outcome.stage.version.get(), 2);
    // Coordination metadata: the executable definition and the task graph keep
    // their own counters.
    assert_eq!(outcome.stage.definition_revision.get(), 3);
    assert_eq!(stored_task_version(&scratch.db_path(), task), 1);
    assert_eq!(receipt_count(&scratch.db_path(), "stage.assign"), 1);

    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.assignee.as_deref(), Some("alice"));
    assert_eq!(detail.stage.version.get(), 2);

    let cleared = db
        .assign_stage(&assign_request("k-assign-2", stage, "owner-1", None, 2))
        .expect("assignee is cleared");
    assert!(cleared.applied);
    assert_eq!(cleared.assignee, None);
    assert_eq!(cleared.stage.version.get(), 3);
    assert_eq!(cleared.stage.definition_revision.get(), 3);
    assert_eq!(
        db.describe_stage(stage).expect("stage describes").assignee,
        None
    );
}

#[test]
fn stage_assign_is_a_successful_no_op_when_unchanged() {
    let scratch = Scratch::new("assign-noop");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    db.assign_stage(&assign_request(
        "k-assign-1",
        stage,
        "owner-1",
        Some("alice"),
        1,
    ))
    .expect("assignee is set");

    let noop = db
        .assign_stage(&assign_request(
            "k-assign-2",
            stage,
            "owner-1",
            Some("alice"),
            2,
        ))
        .expect("unchanged assignee is a no-op");
    assert!(!noop.applied);
    assert_eq!(noop.stage.version.get(), 2);
    assert_eq!(stored_stage_version(&scratch.db_path(), stage), 2);
    // A no-op still writes its receipt, so a retry is a replay rather than an
    // ambiguous second attempt.
    assert_eq!(receipt_count(&scratch.db_path(), "stage.assign"), 2);
}

#[test]
fn stage_assign_requires_an_editor_and_an_open_task() {
    let scratch = Scratch::new("assign-auth");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);
    insert_fixture_editor(&scratch.db_path(), task, "editor-1");

    // A reader learns nothing about versions: the authorization error comes
    // before any version comparison, even with a deliberately wrong version.
    let error = assert_error(
        db.assign_stage(&assign_request(
            "k-assign-reader",
            stage,
            "carol",
            Some("alice"),
            99,
        )),
        ErrorCode::InvalidTransition,
        "actor_not_owner_or_editor",
    );
    assert_eq!(
        detail_text(&error, "task_id"),
        Some(task.to_string().as_str())
    );

    let edited = db
        .assign_stage(&assign_request(
            "k-assign-editor",
            stage,
            "editor-1",
            Some("bob"),
            1,
        ))
        .expect("an editor may assign");
    assert_eq!(edited.stage.version.get(), 2);

    close_task_row(
        &scratch.db_path(),
        task,
        "cancelled",
        Some("abandoned"),
        5_000,
        "owner-1",
    );
    assert_error(
        db.assign_stage(&assign_request(
            "k-assign-closed",
            stage,
            "owner-1",
            Some("alice"),
            2,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    // The refusal changed nothing.
    assert_eq!(stored_stage_version(&scratch.db_path(), stage), 2);
}

#[test]
fn an_assigned_stage_may_only_be_claimed_by_its_assignee() {
    let scratch = Scratch::new("assign-claim");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);
    db.assign_stage(&assign_request(
        "k-assign-1",
        stage,
        "owner-1",
        Some("alice"),
        1,
    ))
    .expect("assignee is set");

    let error = assert_error(
        db.claim_stage(&claim_request("k-claim-bob", stage, "bob", None)),
        ErrorCode::InvalidTransition,
        "actor_not_assignee",
    );
    assert_eq!(detail_text(&error, "assignee"), Some("alice"));
    assert_eq!(count(&scratch.db_path(), "claims"), 0);

    let claim = db
        .claim_stage(&claim_request("k-claim-alice", stage, "alice", None))
        .expect("the assignee may claim");
    db.release_claim(&release_request(
        "k-release-1",
        stage,
        "alice",
        claim.claim.id,
        1,
        None,
    ))
    .expect("the holder releases");

    // Clearing the assignee frees the stage for anyone.
    db.assign_stage(&assign_request("k-assign-2", stage, "owner-1", None, 2))
        .expect("assignee is cleared");
    db.claim_stage(&claim_request("k-claim-bob-2", stage, "bob", None))
        .expect("an unassigned stage is claimable by anyone");
}

#[test]
fn assignment_does_not_disturb_an_existing_claim() {
    let scratch = Scratch::new("assign-claim-live");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    db.assign_stage(&assign_request(
        "k-assign-1",
        stage,
        "owner-1",
        Some("bob"),
        1,
    ))
    .expect("assignment is coordination, not execution");

    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.assignee.as_deref(), Some("bob"));
    assert_eq!(
        detail
            .open_claim
            .as_ref()
            .map(|claim| claim.holder.actor.as_str()),
        Some("alice")
    );
    assert_eq!(detail.state, StageExecutionState::Claimed);
    assert_eq!(claim.claim.generation.get(), 1);
}

// ---------------------------------------------------------------------------
// Claims: exclusivity, snapshots, leases
// ---------------------------------------------------------------------------

#[test]
fn a_claim_is_exclusive_and_reports_the_current_holder() {
    let scratch = Scratch::new("claim-exclusive");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);

    let first = db
        .claim_stage(&claim_request(
            "k-claim-alice",
            stage,
            "alice",
            Some(lease(60_000)),
        ))
        .expect("first claim wins");
    assert_eq!(first.claim.generation.get(), 1);
    assert_eq!(first.attempt.attempt_number.get(), 1);

    let error = assert_error(
        db.claim_stage(&claim_request("k-claim-bob", stage, "bob", None)),
        ErrorCode::Conflict,
        "stage_already_claimed",
    );
    assert_eq!(
        detail_text(&error, "claim_id"),
        Some(first.claim.id.to_string().as_str())
    );
    assert_eq!(detail_number(&error, "generation"), Some(1));
    assert_eq!(detail_text(&error, "holder"), Some("alice"));
    assert_eq!(
        detail_text(&error, "stage_id"),
        Some(stage.to_string().as_str())
    );
    assert_eq!(count(&scratch.db_path(), "claims"), 1);
    assert_eq!(count(&scratch.db_path(), "attempts"), 1);

    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.state, StageExecutionState::Claimed);
    assert!(!detail.eligible);
    assert_eq!(detail.task_status, TaskStatus::Open);
    assert_eq!(task, detail.stage.task_id);
}

#[test]
fn an_expired_claim_still_occupies_the_stage() {
    let scratch = Scratch::new("claim-stale");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-alice", stage, "alice", None))
        .expect("claimed");
    expire_claim(&scratch.db_path(), claim.claim.id);

    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.state, StageExecutionState::Stale);
    assert!(!detail.eligible);
    assert_eq!(
        detail.open_claim.as_ref().map(|claim| claim.status.clone()),
        Some(olorin::models::ClaimStatus::Stale)
    );

    let error = assert_error(
        db.claim_stage(&claim_request("k-claim-bob", stage, "bob", None)),
        ErrorCode::Conflict,
        "stage_claim_stale",
    );
    assert_eq!(
        detail_text(&error, "claim_id"),
        Some(claim.claim.id.to_string().as_str())
    );
}

#[test]
fn a_claim_records_an_attempt_snapshot_and_the_default_lease() {
    let scratch = Scratch::new("claim-snapshot");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);
    describe_fixture_stage(&scratch.db_path(), stage, "body", 2);

    let outcome = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");

    assert_eq!(outcome.claim.lease_ms, LeaseDuration::default());
    assert_eq!(outcome.claim.lease_ms.as_millis(), 900_000);
    assert_eq!(
        outcome.claim.expires_at_ms.unix_millis() - outcome.claim.acquired_at_ms.unix_millis(),
        900_000
    );
    assert_eq!(outcome.claim.renewed_at_ms, None);
    assert_eq!(outcome.claim.status, olorin::models::ClaimStatus::Active);
    assert_eq!(outcome.claim.task_id, task);
    assert_eq!(outcome.claim.stage_id, stage);

    // The attempt is the immutable snapshot of what the executor was told to do.
    assert_eq!(outcome.attempt.task_id, task);
    assert_eq!(outcome.attempt.stage_id, stage);
    assert_eq!(outcome.attempt.attempt_number.get(), 1);
    assert_eq!(outcome.attempt.generation.get(), 1);
    assert_eq!(outcome.attempt.claim_id, outcome.claim.id);
    assert_eq!(outcome.attempt.executor.actor, "alice");
    assert_eq!(outcome.attempt.definition.definition_revision.get(), 2);
    assert_eq!(outcome.attempt.definition.title, "stage-0");
    assert_eq!(
        outcome.attempt.definition.description.as_deref(),
        Some("body")
    );
    assert!(outcome.attempt.definition.required);
    assert_eq!(outcome.attempt.state, AttemptLifecycle::Active);

    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.attempts.len(), 1);
    assert_eq!(detail.attempts[0].id, outcome.attempt.id);
}

#[test]
fn an_omitted_lease_and_the_default_lease_are_the_same_request() {
    let scratch = Scratch::new("claim-lease-bytes");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let request = claim_request("k-claim-1", stage, "alice", None);
    let first = db.claim_stage(&request).expect("claimed");
    assert!(!first.replayed);

    // The same key with the explicitly-default lease is the same request bytes:
    // normalization happens before the receipt comparison.
    let replay = db
        .claim_stage(&claim_request(
            "k-claim-1",
            stage,
            "alice",
            Some(LeaseDuration::default()),
        ))
        .expect("replayed");
    assert!(replay.replayed);
    assert_eq!(replay.claim.id, first.claim.id);

    // A different lease is different bytes, so the same key conflicts.
    let error = assert_idempotency_conflict(
        db.claim_stage(&claim_request(
            "k-claim-1",
            stage,
            "alice",
            Some(lease(1_000)),
        )),
        "stage.claim",
    );
    // The stored side is named too, so the caller can tell which intent won.
    assert_eq!(detail_text(&error, "stored_operation"), Some("stage.claim"));
}

// ---------------------------------------------------------------------------
// Renew
// ---------------------------------------------------------------------------

#[test]
fn renew_extends_the_lease_from_now_and_keeps_the_attempt() {
    let scratch = Scratch::new("renew");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request(
            "k-claim-1",
            stage,
            "alice",
            Some(lease(1_000)),
        ))
        .expect("claimed");
    let renewed = db
        .renew_claim(&renew_request(
            "k-renew-1",
            stage,
            "alice",
            claim.claim.id,
            1,
            Some(lease(600_000)),
        ))
        .expect("renewed");

    assert_eq!(renewed.claim.id, claim.claim.id);
    assert_eq!(renewed.claim.lease_ms, lease(600_000));
    assert!(renewed.claim.renewed_at_ms.is_some());
    assert_eq!(
        renewed.claim.expires_at_ms.unix_millis()
            - renewed.claim.renewed_at_ms.unwrap().unix_millis(),
        600_000
    );
    assert_eq!(renewed.claim.status, olorin::models::ClaimStatus::Active);
    // Renewing extends the claim; it never restarts the attempt.
    assert_eq!(renewed.attempt.id, claim.attempt.id);
    assert_eq!(renewed.attempt.attempt_number.get(), 1);
    assert_eq!(count(&scratch.db_path(), "attempts"), 1);
    assert_eq!(receipt_count(&scratch.db_path(), "stage.renew"), 1);
}

#[test]
fn renew_refuses_a_stale_claim_and_a_non_holder() {
    let scratch = Scratch::new("renew-refusals");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");

    let error = assert_error(
        db.renew_claim(&renew_request(
            "k-renew-bob",
            stage,
            "bob",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "actor_not_claim_holder",
    );
    assert_eq!(detail_text(&error, "holder"), Some("alice"));

    expire_claim(&scratch.db_path(), claim.claim.id);
    let error = assert_error(
        db.renew_claim(&renew_request(
            "k-renew-stale",
            stage,
            "alice",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "claim_stale",
    );
    assert_eq!(detail_number(&error, "generation"), Some(1));
    assert_eq!(detail_number(&error, "expires_at_ms"), Some(2));
    // The refusal left the claim open and stale: renewal cannot resurrect it.
    let (ended, _) = stored_claim_end(&scratch.db_path(), claim.claim.id);
    assert_eq!(ended, None);
}

#[test]
fn renew_refuses_a_foreign_claim_identity() {
    let scratch = Scratch::new("renew-fence");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");

    let error = assert_error(
        db.renew_claim(&renew_request(
            "k-renew-generation",
            stage,
            "alice",
            claim.claim.id,
            2,
            None,
        )),
        ErrorCode::Conflict,
        "claim_fenced",
    );
    assert_eq!(detail_number(&error, "expected_generation"), Some(2));
    assert_eq!(detail_number(&error, "current_generation"), Some(1));
    assert_eq!(
        detail_text(&error, "current_claim_id"),
        Some(claim.claim.id.to_string().as_str())
    );

    let foreign = ClaimId::generate();
    let error = assert_error(
        db.renew_claim(&renew_request(
            "k-renew-claim-id",
            stage,
            "alice",
            foreign,
            1,
            None,
        )),
        ErrorCode::Conflict,
        "claim_fenced",
    );
    assert_eq!(
        detail_text(&error, "expected_claim_id"),
        Some(foreign.to_string().as_str())
    );
}

#[test]
fn renew_on_a_closed_task_reports_task_closed() {
    let scratch = Scratch::new("renew-closed");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    // Closing a task invalidates its open claims (Wave 2B); this fixture closes
    // the task without touching the claim to prove the verb's own check order.
    close_task_row(
        &scratch.db_path(),
        task,
        "failed",
        Some("boom"),
        5_000,
        "owner-1",
    );

    assert_error(
        db.renew_claim(&renew_request(
            "k-renew-closed",
            stage,
            "alice",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
}

// ---------------------------------------------------------------------------
// Release
// ---------------------------------------------------------------------------

#[test]
fn release_ends_the_claim_and_frees_the_stage_with_a_higher_generation() {
    let scratch = Scratch::new("release");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    let released = db
        .release_claim(&release_request(
            "k-release-1",
            stage,
            "alice",
            claim.claim.id,
            1,
            Some("switching tasks"),
        ))
        .expect("released");

    match &released.claim.status {
        olorin::models::ClaimStatus::Ended {
            end_reason,
            ended_by,
            ..
        } => {
            assert_eq!(*end_reason, ClaimEndReason::Released);
            assert_eq!(ended_by.actor, "alice");
        }
        other => panic!("expected an ended claim, got {other:?}"),
    }
    match &released.attempt.state {
        AttemptLifecycle::Interrupted {
            interruption_reason,
            reason,
            ..
        } => {
            assert_eq!(
                *interruption_reason,
                AttemptInterruptionReason::ClaimReleased
            );
            assert_eq!(reason.as_deref(), Some("switching tasks"));
        }
        other => panic!("expected an interrupted attempt, got {other:?}"),
    }
    // The attempt is preserved as history, never deleted.
    assert_eq!(count(&scratch.db_path(), "attempts"), 1);

    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.state, StageExecutionState::Eligible);
    assert!(detail.eligible);
    assert_eq!(detail.open_claim, None);
    assert_eq!(detail.attempts.len(), 1);

    let second = db
        .claim_stage(&claim_request("k-claim-2", stage, "bob", None))
        .expect("the stage is claimable again");
    assert_eq!(second.claim.generation.get(), 2);
    assert_eq!(second.attempt.attempt_number.get(), 2);
    assert_ne!(second.claim.id, claim.claim.id);
}

#[test]
fn an_owner_or_editor_may_release_a_claim_it_does_not_hold() {
    let scratch = Scratch::new("release-editor");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);
    insert_fixture_editor(&scratch.db_path(), task, "editor-1");

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    db.release_claim(&release_request(
        "k-release-editor",
        stage,
        "editor-1",
        claim.claim.id,
        1,
        None,
    ))
    .expect("an editor may release another actor's claim");
    let (ended, end_reason) = stored_claim_end(&scratch.db_path(), claim.claim.id);
    assert!(ended.is_some());
    assert_eq!(end_reason.as_deref(), Some("released"));
    // The interruption is attributed to the actor that released it.
    let attempt = stored_attempt_lifecycle(&scratch.db_path(), claim.attempt.id);
    match attempt.state {
        AttemptLifecycle::Interrupted { interrupted_by, .. } => {
            assert_eq!(interrupted_by.actor, "editor-1");
        }
        other => panic!("expected an interrupted attempt, got {other:?}"),
    }
}

#[test]
fn release_refuses_a_reader_and_works_on_a_stale_claim() {
    let scratch = Scratch::new("release-stale");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");

    let error = assert_error(
        db.release_claim(&release_request(
            "k-release-reader",
            stage,
            "carol",
            ClaimId::generate(),
            99,
            None,
        )),
        ErrorCode::InvalidTransition,
        "actor_not_holder_or_editor",
    );
    assert!(
        error.details().get("current_claim_id").is_none()
            && error.details().get("current_generation").is_none()
            && error.details().get("holder").is_none(),
        "an unauthorized release must not leak active claim identity: {error}"
    );

    expire_claim(&scratch.db_path(), claim.claim.id);
    let released = db
        .release_claim(&release_request(
            "k-release-stale",
            stage,
            "owner-1",
            claim.claim.id,
            1,
            None,
        ))
        .expect("an owner may release a stale claim");
    assert!(matches!(
        released.claim.status,
        olorin::models::ClaimStatus::Ended {
            end_reason: ClaimEndReason::Released,
            ..
        }
    ));
    assert_eq!(
        db.describe_stage(stage).expect("stage describes").state,
        StageExecutionState::Eligible
    );
}

// ---------------------------------------------------------------------------
// Recover
// ---------------------------------------------------------------------------

#[test]
fn recover_refuses_an_active_claim() {
    let scratch = Scratch::new("recover-active");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    let error = assert_error(
        db.recover_claim(&recover_request(
            "k-recover-1",
            stage,
            "owner-1",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "claim_not_stale",
    );
    assert_eq!(
        detail_text(&error, "claim_id"),
        Some(claim.claim.id.to_string().as_str())
    );
    // A live lease is never overridden.
    let (ended, _) = stored_claim_end(&scratch.db_path(), claim.claim.id);
    assert_eq!(ended, None);
}

#[test]
fn recover_ends_a_stale_claim_and_interrupts_its_attempt() {
    let scratch = Scratch::new("recover");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    expire_claim(&scratch.db_path(), claim.claim.id);

    let recovered = db
        .recover_claim(&recover_request(
            "k-recover-1",
            stage,
            "owner-1",
            claim.claim.id,
            1,
            Some("holder disappeared"),
        ))
        .expect("an owner may recover a stale claim");
    assert!(matches!(
        recovered.claim.status,
        olorin::models::ClaimStatus::Ended {
            end_reason: ClaimEndReason::Recovered,
            ..
        }
    ));
    match &recovered.attempt.state {
        AttemptLifecycle::Interrupted {
            interruption_reason,
            reason,
            ..
        } => {
            assert_eq!(
                *interruption_reason,
                AttemptInterruptionReason::ClaimRecovered
            );
            assert_eq!(reason.as_deref(), Some("holder disappeared"));
        }
        other => panic!("expected an interrupted attempt, got {other:?}"),
    }
    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.state, StageExecutionState::Eligible);
    assert_eq!(detail.attempts.len(), 1);

    let next = db
        .claim_stage(&claim_request("k-claim-2", stage, "bob", None))
        .expect("the stage is claimable again");
    assert_eq!(next.claim.generation.get(), 2);
    assert_eq!(next.attempt.attempt_number.get(), 2);
}

#[test]
fn recover_requires_an_editor_and_a_stale_claim() {
    let scratch = Scratch::new("recover-auth");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    expire_claim(&scratch.db_path(), claim.claim.id);

    assert_error(
        db.recover_claim(&recover_request(
            "k-recover-reader",
            stage,
            "carol",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "actor_not_owner_or_editor",
    );

    // With no open claim at all the identity is fenced, not "not stale".
    db.release_claim(&release_request(
        "k-release-1",
        stage,
        "owner-1",
        claim.claim.id,
        1,
        None,
    ))
    .expect("released");
    let error = assert_error(
        db.recover_claim(&recover_request(
            "k-recover-fenced",
            stage,
            "owner-1",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::Conflict,
        "claim_fenced",
    );
    assert_eq!(detail_text(&error, "current_claim_id"), None);
    assert_eq!(detail_number(&error, "current_generation"), None);
    assert_eq!(
        task,
        db.describe_stage(stage).expect("describes").stage.task_id
    );
}

// ---------------------------------------------------------------------------
// Transfer
// ---------------------------------------------------------------------------

#[test]
fn transfer_hands_the_claim_to_another_actor_and_fences_the_old_identity() {
    let scratch = Scratch::new("transfer");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request(
            "k-claim-1",
            stage,
            "alice",
            Some(lease(1_000)),
        ))
        .expect("claimed");
    let transferred = db
        .transfer_claim(&transfer_request(
            "k-transfer-1",
            stage,
            "owner-1",
            claim.claim.id,
            1,
            "bob",
            Some(lease(900_000)),
            Some("handing over"),
        ))
        .expect("transferred");

    assert!(matches!(
        transferred.previous_claim.status,
        olorin::models::ClaimStatus::Ended {
            end_reason: ClaimEndReason::Transferred,
            ..
        }
    ));
    match &transferred.previous_attempt.state {
        AttemptLifecycle::Interrupted {
            interruption_reason,
            reason,
            ..
        } => {
            assert_eq!(
                *interruption_reason,
                AttemptInterruptionReason::ClaimTransferred
            );
            assert_eq!(reason.as_deref(), Some("handing over"));
        }
        other => panic!("expected an interrupted attempt, got {other:?}"),
    }

    assert_eq!(transferred.claim.holder.actor, "bob");
    assert_eq!(transferred.claim.holder.session, None);
    assert_eq!(transferred.claim.holder.harness, None);
    assert_eq!(transferred.claim.generation.get(), 2);
    assert_eq!(transferred.attempt.attempt_number.get(), 2);
    assert_eq!(transferred.attempt.generation.get(), 2);
    assert_eq!(transferred.attempt.executor.actor, "bob");
    assert_eq!(transferred.claim.lease_ms, lease(900_000));
    assert_ne!(transferred.claim.id, claim.claim.id);

    // The old identity is fenced for good.
    assert_error(
        db.renew_claim(&renew_request(
            "k-renew-old",
            stage,
            "alice",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::Conflict,
        "claim_fenced",
    );
    // The new holder can renew the claim it now owns.
    db.renew_claim(&renew_request(
        "k-renew-new",
        stage,
        "bob",
        transferred.claim.id,
        2,
        None,
    ))
    .expect("the new holder renews");

    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(
        detail
            .open_claim
            .as_ref()
            .map(|claim| claim.holder.actor.as_str()),
        Some("bob")
    );
    assert_eq!(detail.attempts.len(), 2);
}

#[test]
fn transfer_accepts_a_stale_claim() {
    let scratch = Scratch::new("transfer-stale");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");
    expire_claim(&scratch.db_path(), claim.claim.id);

    let transferred = db
        .transfer_claim(&transfer_request(
            "k-transfer-1",
            stage,
            "owner-1",
            claim.claim.id,
            1,
            "bob",
            None,
            None,
        ))
        .expect("a stale claim is transferable");
    assert_eq!(transferred.claim.generation.get(), 2);
    assert_eq!(
        db.describe_stage(stage).expect("describes").state,
        StageExecutionState::Claimed
    );
}

#[test]
fn transfer_requires_an_editor_and_validates_the_target() {
    let scratch = Scratch::new("transfer-auth");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");

    // The holder alone may not transfer: transfer is an administrative verb.
    assert_error(
        db.transfer_claim(&transfer_request(
            "k-transfer-holder",
            stage,
            "alice",
            claim.claim.id,
            1,
            "bob",
            None,
            None,
        )),
        ErrorCode::InvalidTransition,
        "actor_not_owner_or_editor",
    );

    let error = error_of(db.transfer_claim(&transfer_request(
        "k-transfer-bad-target",
        stage,
        "owner-1",
        claim.claim.id,
        1,
        " padded",
        None,
        None,
    )));
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.exit_code(), 2);
    // The invalid target changed nothing: the claim is still alice's.
    assert_eq!(
        db.describe_stage(stage)
            .expect("describes")
            .open_claim
            .map(|open| open.id),
        Some(claim.claim.id)
    );
    assert_eq!(
        task,
        db.describe_stage(stage).expect("describes").stage.task_id
    );
}

// ---------------------------------------------------------------------------
// Supersession
// ---------------------------------------------------------------------------

#[test]
fn supersede_replaces_the_definition_and_preserves_history_and_edges() {
    let scratch = Scratch::new("supersede");
    let (first, second) = (fixed_stage(1), fixed_stage(2));
    let (mut db, task) = task_with_stages(&scratch, &[first, second]);
    insert_fixture_edge(&scratch.db_path(), task, second, first, 2_000);
    let edges_before = edges_of(&scratch.db_path(), task);
    let accepted = insert_accepted_attempt(&scratch.db_path(), task, first, 1, 1, 3_000);

    let outcome = db
        .supersede_stage(&supersede_request(
            "k-supersede-1",
            first,
            "owner-1",
            "Replacement design",
            1,
            1,
        ))
        .expect("an accepted stage may be superseded");

    assert_eq!(outcome.superseded_stage.id, first);
    assert_eq!(outcome.superseded_stage.version.get(), 2);
    assert_eq!(outcome.task_version.get(), 2);
    assert_ne!(outcome.superseding_stage.id, first);
    assert_eq!(outcome.superseding_stage.task_id, task);
    assert_eq!(outcome.superseding_stage.title, "Replacement design");
    assert_eq!(outcome.superseding_stage.version.get(), 1);
    assert_eq!(outcome.superseding_stage.definition_revision.get(), 1);
    assert_eq!(outcome.superseding_stage.approver, None);
    assert_eq!(stored_task_version(&scratch.db_path(), task), 2);
    assert_eq!(stored_stage_version(&scratch.db_path(), first), 2);

    // No edge is rewritten, including the one pointing at the superseded stage.
    assert_eq!(edges_of(&scratch.db_path(), task), edges_before);
    // The accepted attempt is history and stays exactly as it was.
    let detail = db
        .describe_stage(first)
        .expect("superseded stage describes");
    assert_eq!(detail.attempts.len(), 1);
    assert_eq!(detail.attempts[0].id, accepted);
    assert_eq!(detail.superseded_by, Some(outcome.superseding_stage.id));
    assert_eq!(detail.state, StageExecutionState::Superseded);
    assert!(!detail.eligible);

    let superseding = db
        .describe_stage(outcome.superseding_stage.id)
        .expect("superseding stage describes");
    assert_eq!(superseding.superseded_by, None);
    // An edge is honoured as written: its predecessor was accepted before being
    // superseded, so the replacement starts eligible rather than blocked.
    assert_eq!(superseding.state, StageExecutionState::Eligible);
    let task_detail = db.describe_task(task).expect("task describes");
    assert!(!task_detail.eligible_stage_ids.contains(&first));
    assert!(
        task_detail
            .eligible_stage_ids
            .contains(&outcome.superseding_stage.id)
    );
}

#[test]
fn supersede_refuses_an_open_claim_a_pending_review_and_a_second_supersede() {
    let scratch = Scratch::new("supersede-refusals");
    let (claimed, pending, twice) = (fixed_stage(1), fixed_stage(2), fixed_stage(3));
    let (mut db, task) = task_with_stages(&scratch, &[claimed, pending, twice]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", claimed, "alice", None))
        .expect("claimed");
    let error = assert_error(
        db.supersede_stage(&supersede_request(
            "k-supersede-claimed",
            claimed,
            "owner-1",
            "Replacement",
            1,
            1,
        )),
        ErrorCode::InvalidTransition,
        "stage_has_active_attempt",
    );
    assert_eq!(
        detail_text(&error, "claim_id"),
        Some(claim.claim.id.to_string().as_str())
    );

    insert_pending_review_attempt(&scratch.db_path(), task, pending, 1, 1, 3_000);
    assert_error(
        db.supersede_stage(&supersede_request(
            "k-supersede-pending",
            pending,
            "owner-1",
            "Replacement",
            1,
            1,
        )),
        ErrorCode::Conflict,
        "stage_pending_review",
    );

    db.supersede_stage(&supersede_request(
        "k-supersede-once",
        twice,
        "owner-1",
        "Replacement",
        1,
        1,
    ))
    .expect("superseded once");
    let error = assert_error(
        db.supersede_stage(&supersede_request(
            "k-supersede-twice",
            twice,
            "owner-1",
            "Replacement again",
            2,
            2,
        )),
        ErrorCode::InvalidTransition,
        "stage_superseded",
    );
    assert_eq!(
        detail_text(&error, "stage_id"),
        Some(twice.to_string().as_str())
    );
    // Only the one successful supersession is stored.
    assert_eq!(count(&scratch.db_path(), "stage_supersessions"), 1);
}

#[test]
fn supersede_accepts_accepted_failed_and_untouched_stages() {
    let scratch = Scratch::new("supersede-kinds");
    let (accepted, failed, untouched) = (fixed_stage(1), fixed_stage(2), fixed_stage(3));
    let (mut db, task) = task_with_stages(&scratch, &[accepted, failed, untouched]);

    insert_accepted_attempt(&scratch.db_path(), task, accepted, 1, 1, 3_000);
    insert_failed_attempt(&scratch.db_path(), task, failed, 1, 1, 3_000);

    for (index, stage) in [accepted, failed, untouched].into_iter().enumerate() {
        db.supersede_stage(&supersede_request(
            &format!("k-supersede-{index}"),
            stage,
            "owner-1",
            "Replacement",
            1 + index as i64,
            1,
        ))
        .unwrap_or_else(|error| panic!("stage {stage} should be supersedable: {error:?}"));
    }
    assert_eq!(count(&scratch.db_path(), "stage_supersessions"), 3);
    // Accepted and failed attempts survive their stage's supersession.
    assert_eq!(count(&scratch.db_path(), "attempts"), 2);
}

#[test]
fn supersede_checks_authorization_before_both_versions() {
    let scratch = Scratch::new("supersede-order");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);
    insert_fixture_editor(&scratch.db_path(), task, "editor-1");

    // A reader learns nothing about versions, however wrong they are.
    assert_error(
        db.supersede_stage(&supersede_request(
            "k-supersede-reader",
            stage,
            "carol",
            "Replacement",
            99,
            99,
        )),
        ErrorCode::InvalidTransition,
        "actor_not_owner_or_editor",
    );

    let error = assert_error(
        db.supersede_stage(&supersede_request(
            "k-supersede-task-version",
            stage,
            "owner-1",
            "Replacement",
            9,
            1,
        )),
        ErrorCode::Conflict,
        "stale_version",
    );
    assert_eq!(detail_text(&error, "entity"), Some("task"));

    let error = assert_error(
        db.supersede_stage(&supersede_request(
            "k-supersede-stage-version",
            stage,
            "owner-1",
            "Replacement",
            1,
            9,
        )),
        ErrorCode::Conflict,
        "stale_version",
    );
    assert_eq!(detail_text(&error, "entity"), Some("stage"));
    assert_eq!(count(&scratch.db_path(), "stage_supersessions"), 0);
}

#[test]
fn a_superseded_stage_is_frozen_for_every_definition_and_execution_verb() {
    let scratch = Scratch::new("superseded-freeze");
    let stage = fixed_stage(1);
    let (mut db, task) = task_with_stages(&scratch, &[stage]);

    let outcome = db
        .supersede_stage(&supersede_request(
            "k-supersede-1",
            stage,
            "owner-1",
            "Replacement",
            1,
            1,
        ))
        .expect("superseded");
    assert_eq!(outcome.superseded_stage.version.get(), 2);

    // Outdated expected_stage_version is checked (step 4) before domain
    // supersession (step 5) consistently across assign, approver, edit, remove.
    assert_error(
        db.assign_stage(&assign_request(
            "k-assign-stale",
            stage,
            "owner-1",
            Some("alice"),
            1,
        )),
        ErrorCode::Conflict,
        "stale_version",
    );
    assert_error(
        db.set_stage_approver(&olorin::models::StageApproverRequest {
            idempotency_key: key("k-approver-stale"),
            actor: actor("owner-1"),
            stage_id: stage,
            approver: Some("reviewer".to_owned()),
            expected_stage_version: version(1),
        }),
        ErrorCode::Conflict,
        "stale_version",
    );

    assert_error(
        db.assign_stage(&assign_request(
            "k-assign",
            stage,
            "owner-1",
            Some("alice"),
            2,
        )),
        ErrorCode::InvalidTransition,
        "stage_superseded",
    );
    assert_error(
        db.edit_stage(&edit_stage_request(
            "k-edit",
            stage,
            "owner-1",
            Some("Renamed"),
            2,
        )),
        ErrorCode::InvalidTransition,
        "stage_superseded",
    );
    assert_error(
        db.set_stage_approver(&olorin::models::StageApproverRequest {
            idempotency_key: key("k-approver"),
            actor: actor("owner-1"),
            stage_id: stage,
            approver: Some("reviewer".to_owned()),
            expected_stage_version: version(2),
        }),
        ErrorCode::InvalidTransition,
        "stage_superseded",
    );
    assert_error(
        db.claim_stage(&claim_request("k-claim", stage, "alice", None)),
        ErrorCode::InvalidTransition,
        "stage_superseded",
    );
    assert_error(
        db.remove_stage(&remove_stage_request("k-remove", stage, "owner-1", 2, 2)),
        ErrorCode::InvalidTransition,
        "stage_superseded",
    );
    // The replacement is untouched by any of the refusals.
    assert_eq!(count(&scratch.db_path(), "stage_assignments"), 0);
    assert_eq!(count(&scratch.db_path(), "claims"), 0);
    assert_eq!(stored_stage_version(&scratch.db_path(), stage), 2);
    assert_eq!(stored_task_version(&scratch.db_path(), task), 2);
}

// ---------------------------------------------------------------------------
// Freeze and Phase 2 guards
// ---------------------------------------------------------------------------

#[test]
fn edit_is_frozen_by_a_claim_active_or_stale_and_thaws_after_release() {
    let scratch = Scratch::new("edit-freeze");
    let stage = fixed_stage(1);
    let (mut db, _task) = task_with_stages(&scratch, &[stage]);
    describe_fixture_stage(&scratch.db_path(), stage, "body", 1);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", stage, "alice", None))
        .expect("claimed");

    let error = assert_error(
        db.edit_stage(&edit_stage_request(
            "k-edit-claimed",
            stage,
            "owner-1",
            Some("Renamed while running"),
            1,
        )),
        ErrorCode::InvalidTransition,
        "stage_has_active_attempt",
    );
    assert_eq!(
        detail_text(&error, "claim_id"),
        Some(claim.claim.id.to_string().as_str())
    );

    // A stale claim is still an open claim: it keeps the definition frozen.
    expire_claim(&scratch.db_path(), claim.claim.id);
    assert_error(
        db.edit_stage(&edit_stage_request(
            "k-edit-stale",
            stage,
            "owner-1",
            Some("Renamed while stale"),
            1,
        )),
        ErrorCode::InvalidTransition,
        "stage_has_active_attempt",
    );

    db.release_claim(&release_request(
        "k-release-1",
        stage,
        "owner-1",
        claim.claim.id,
        1,
        None,
    ))
    .expect("released");

    let edited = db
        .edit_stage(&edit_stage_request(
            "k-edit-released",
            stage,
            "owner-1",
            Some("Renamed after release"),
            1,
        ))
        .expect("an unclaimed stage is editable");
    assert!(edited.applied);
    let edited_stage = edited.stage.expect("stage is returned");
    assert_eq!(edited_stage.definition_revision.get(), 2);
    assert_eq!(edited_stage.version.get(), 2);

    // The attempt keeps the snapshot it was started with, forever.
    let detail = db.describe_stage(stage).expect("stage describes");
    assert_eq!(detail.attempts.len(), 1);
    assert_eq!(detail.attempts[0].definition.definition_revision.get(), 1);
    assert_eq!(detail.attempts[0].definition.title, "stage-0");
    assert_eq!(
        detail.attempts[0].definition.description.as_deref(),
        Some("body")
    );
}

#[test]
fn remove_is_refused_once_a_stage_has_any_attempt() {
    let scratch = Scratch::new("remove-guard");
    let (used, fresh) = (fixed_stage(1), fixed_stage(2));
    let (mut db, task) = task_with_stages(&scratch, &[used, fresh]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", used, "alice", None))
        .expect("claimed");
    db.release_claim(&release_request(
        "k-release-1",
        used,
        "alice",
        claim.claim.id,
        1,
        None,
    ))
    .expect("released");

    // An interrupted attempt is still an immutable fact about the stage.
    let error = assert_error(
        db.remove_stage(&remove_stage_request(
            "k-remove-used",
            used,
            "owner-1",
            1,
            1,
        )),
        ErrorCode::InvalidTransition,
        "stage_has_attempts",
    );
    assert_eq!(detail_number(&error, "attempt_count"), Some(1));

    let removed = db
        .remove_stage(&remove_stage_request(
            "k-remove-fresh",
            fresh,
            "owner-1",
            1,
            1,
        ))
        .expect("an attempt-free stage is removable");
    assert!(removed.applied);
    assert_eq!(stored_task_version(&scratch.db_path(), task), 2);
}

#[test]
fn edges_are_frozen_on_a_claimed_dependent_and_allowed_onto_an_accepted_predecessor() {
    let scratch = Scratch::new("edge-freeze");
    let (accepted, dependent) = (fixed_stage(1), fixed_stage(2));
    let (mut db, task) = task_with_stages(&scratch, &[accepted, dependent]);

    let claim = db
        .claim_stage(&claim_request("k-claim-1", dependent, "alice", None))
        .expect("claimed");
    let error = assert_error(
        db.add_stage_dependency(&add_edge_request(
            "k-edge-claimed",
            dependent,
            accepted,
            "owner-1",
            1,
        )),
        ErrorCode::InvalidTransition,
        "stage_has_active_attempt",
    );
    assert_eq!(
        detail_text(&error, "claim_id"),
        Some(claim.claim.id.to_string().as_str())
    );
    db.release_claim(&release_request(
        "k-release-1",
        dependent,
        "alice",
        claim.claim.id,
        1,
        None,
    ))
    .expect("released");

    // An accepted predecessor may take a new dependent: only the dependent side
    // is the one being edited.
    insert_accepted_attempt(&scratch.db_path(), task, accepted, 1, 1, 3_000);
    let outcome = db
        .add_stage_dependency(&add_edge_request(
            "k-edge-accepted",
            dependent,
            accepted,
            "owner-1",
            1,
        ))
        .expect("a fresh dependent may wait for an accepted predecessor");
    assert!(outcome.applied);
    assert_eq!(edges_of(&scratch.db_path(), task).len(), 1);

    // A claimed dependent refuses the removal of its edge too.
    let claim = db
        .claim_stage(&claim_request("k-claim-2", dependent, "alice", None))
        .expect("claimed again");
    assert_error(
        db.remove_stage_dependency(&olorin::models::RemoveStageDependencyRequest {
            idempotency_key: key("k-edge-remove-claimed"),
            actor: actor("owner-1"),
            stage_id: dependent,
            depends_on_stage_id: accepted,
            expected_task_version: version(2),
        }),
        ErrorCode::InvalidTransition,
        "stage_has_active_attempt",
    );
    assert_eq!(claim.claim.generation.get(), 2);
}

#[test]
fn every_phase_two_and_phase_three_verb_is_refused_on_a_closed_task() {
    let scratch = Scratch::new("closed-task");
    let (claimed, editable, removable, unused) = (
        fixed_stage(1),
        fixed_stage(2),
        fixed_stage(3),
        fixed_stage(4),
    );
    let (mut db, task) = task_with_stages(&scratch, &[claimed, editable, removable, unused]);
    insert_fixture_edge(&scratch.db_path(), task, removable, unused, 2_000);
    let claim = db
        .claim_stage(&claim_request("k-claim-1", claimed, "alice", None))
        .expect("claimed");
    close_task_row(
        &scratch.db_path(),
        task,
        "completed",
        None,
        5_000,
        "owner-1",
    );

    // Task role metadata.
    assert_error(
        db.set_task_editors(&olorin::models::SetTaskEditorsRequest {
            idempotency_key: key("k-editors"),
            actor: actor("owner-1"),
            task_id: task,
            add: vec!["editor-1".to_owned()],
            remove: Vec::new(),
            expected_version: version(1),
        }),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.set_task_approver(&olorin::models::SetTaskApproverRequest {
            idempotency_key: key("k-approver"),
            actor: actor("owner-1"),
            task_id: task,
            approver: Some("reviewer".to_owned()),
            expected_version: version(1),
        }),
        ErrorCode::InvalidTransition,
        "task_closed",
    );

    // Stage definitions and graph.
    assert_error(
        db.add_stage(&olorin::models::AddStageRequest {
            idempotency_key: key("k-add-stage"),
            actor: actor("owner-1"),
            task_id: task,
            title: "Late stage".to_owned(),
            description: None,
            required: true,
            expected_task_version: version(1),
        }),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.edit_stage(&edit_stage_request(
            "k-edit",
            editable,
            "owner-1",
            Some("Late rename"),
            1,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.set_stage_approver(&olorin::models::StageApproverRequest {
            idempotency_key: key("k-stage-approver"),
            actor: actor("owner-1"),
            stage_id: editable,
            approver: Some("reviewer".to_owned()),
            expected_stage_version: version(1),
        }),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.remove_stage(&remove_stage_request(
            "k-remove", removable, "owner-1", 1, 1,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.add_stage_dependency(&add_edge_request(
            "k-edge-add",
            editable,
            unused,
            "owner-1",
            1,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.remove_stage_dependency(&olorin::models::RemoveStageDependencyRequest {
            idempotency_key: key("k-edge-remove"),
            actor: actor("owner-1"),
            stage_id: removable,
            depends_on_stage_id: unused,
            expected_task_version: version(1),
        }),
        ErrorCode::InvalidTransition,
        "task_closed",
    );

    // Phase 3 coordination and execution verbs.
    assert_error(
        db.assign_stage(&assign_request(
            "k-assign",
            editable,
            "owner-1",
            Some("alice"),
            1,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.supersede_stage(&supersede_request(
            "k-supersede",
            editable,
            "owner-1",
            "Replacement",
            1,
            1,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.claim_stage(&claim_request("k-claim-2", editable, "alice", None)),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.renew_claim(&renew_request(
            "k-renew",
            claimed,
            "alice",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.release_claim(&release_request(
            "k-release",
            claimed,
            "owner-1",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.recover_claim(&recover_request(
            "k-recover",
            claimed,
            "owner-1",
            claim.claim.id,
            1,
            None,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );
    assert_error(
        db.transfer_claim(&transfer_request(
            "k-transfer",
            claimed,
            "owner-1",
            claim.claim.id,
            1,
            "bob",
            None,
            None,
        )),
        ErrorCode::InvalidTransition,
        "task_closed",
    );

    // Nothing was written by any refusal.
    assert_eq!(count(&scratch.db_path(), "attempts"), 1);
    assert_eq!(stored_stage_version(&scratch.db_path(), editable), 1);
    assert_eq!(stored_task_version(&scratch.db_path(), task), 1);
    assert_eq!(count(&scratch.db_path(), "stage_supersessions"), 0);
    assert_eq!(count(&scratch.db_path(), "stage_assignments"), 0);
}

#[test]
fn describe_reports_the_closed_task_and_keeps_accepted_states() {
    let scratch = Scratch::new("closed-describe");
    let (accepted, open) = (fixed_stage(1), fixed_stage(2));
    let (db, task) = task_with_stages(&scratch, &[accepted, open]);
    insert_accepted_attempt(&scratch.db_path(), task, accepted, 1, 1, 3_000);
    close_task_row(
        &scratch.db_path(),
        task,
        "failed",
        Some("infrastructure"),
        5_000,
        "owner-1",
    );

    let detail = db.describe_task(task).expect("task describes");
    match &detail.status {
        TaskStatus::Failed { reason, .. } => assert_eq!(reason, "infrastructure"),
        other => panic!("expected a failed task, got {other:?}"),
    }
    // Precedence: acceptance is history and outranks task closure.
    assert_eq!(state_of(&detail, accepted), StageExecutionState::Accepted);
    assert_eq!(state_of(&detail, open), StageExecutionState::TaskClosed);
    assert!(detail.eligible_stage_ids.is_empty());
    assert_eq!(
        db.describe_stage(open).expect("stage describes").state,
        StageExecutionState::TaskClosed
    );
}

// ---------------------------------------------------------------------------
// task create --simple --claim
// ---------------------------------------------------------------------------

#[test]
fn simple_claimed_task_is_one_transaction_with_one_stage_and_one_claim() {
    let scratch = Scratch::new("simple-claimed");
    let mut db = scratch.open();
    let work_item = create_work(&mut db, "k-work");

    let outcome = db
        .create_simple_claimed_task(&simple_claimed_request(
            "k-simple-claimed",
            work_item,
            "Two commands to a running task",
            Some(lease(120_000)),
        ))
        .expect("simple claimed task is created");

    assert!(!outcome.replayed);
    assert_eq!(outcome.task.owner, "owner-1");
    assert_eq!(outcome.task.version.get(), 1);
    assert_eq!(outcome.stages.len(), 1);
    let stage = &outcome.stages[0];
    assert!(stage.required);
    assert_eq!(stage.task_id, outcome.task.id);
    assert_eq!(stage.title, outcome.task.title);
    assert_eq!(stage.definition_revision.get(), 1);

    let initial = outcome
        .initial_claim
        .expect("the initial claim is returned");
    assert_eq!(initial.claim.holder.actor, "owner-1");
    assert_eq!(initial.claim.generation.get(), 1);
    assert_eq!(initial.claim.lease_ms, lease(120_000));
    assert_eq!(initial.claim.status, olorin::models::ClaimStatus::Active);
    assert_eq!(initial.attempt.attempt_number.get(), 1);
    assert_eq!(initial.attempt.generation.get(), 1);
    assert_eq!(initial.attempt.stage_id, stage.id);
    assert_eq!(initial.attempt.definition.title, outcome.task.title);

    // One of each row, all under one `task.create` receipt.
    assert_eq!(count(&scratch.db_path(), "tasks"), 1);
    assert_eq!(count(&scratch.db_path(), "stages"), 1);
    assert_eq!(count(&scratch.db_path(), "attempts"), 1);
    assert_eq!(count(&scratch.db_path(), "claims"), 1);
    assert_eq!(receipt_count(&scratch.db_path(), "task.create"), 1);

    let detail = db.describe_task(outcome.task.id).expect("task describes");
    assert_eq!(detail.status, TaskStatus::Open);
    assert!(detail.eligible_stage_ids.is_empty());
    assert_eq!(state_of(&detail, stage.id), StageExecutionState::Claimed);
}

#[test]
fn simple_claimed_task_replays_byte_identically() {
    let scratch = Scratch::new("simple-claimed-replay");
    let mut db = scratch.open();
    let work_item = create_work(&mut db, "k-work");
    let request = simple_claimed_request("k-simple", work_item, "Replay me", None);

    let first = db.create_simple_claimed_task(&request).expect("created");
    let replay = db.create_simple_claimed_task(&request).expect("replayed");
    assert!(replay.replayed);
    assert_eq!(replay.task, first.task);
    assert_eq!(replay.stages, first.stages);
    assert_eq!(replay.initial_claim, first.initial_claim);
    assert_eq!(count(&scratch.db_path(), "tasks"), 1);
    assert_eq!(count(&scratch.db_path(), "claims"), 1);
    assert_eq!(receipt_count(&scratch.db_path(), "task.create"), 1);
}

#[test]
fn a_key_shared_with_another_task_create_flavour_conflicts() {
    let scratch = Scratch::new("simple-claimed-conflict");
    let mut db = scratch.open();
    let work_item = create_work(&mut db, "k-work");

    // A plain `--simple` task takes the key first.
    db.create_task(&CreateTaskRequest {
        idempotency_key: key("k-shared"),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: "Plain simple".to_owned(),
        description: None,
        default_approver: None,
        simple: true,
        policy_snapshot: None,
    })
    .expect("plain simple task is created");

    let error = assert_idempotency_conflict(
        db.create_simple_claimed_task(&simple_claimed_request(
            "k-shared",
            work_item,
            "Claimed simple",
            None,
        )),
        "task.create",
    );
    assert_eq!(detail_text(&error, "stored_operation"), Some("task.create"));
    assert_eq!(count(&scratch.db_path(), "tasks"), 1);
    assert_eq!(count(&scratch.db_path(), "claims"), 0);

    // The opposite direction conflicts too: `claim` is part of the identity.
    db.create_simple_claimed_task(&simple_claimed_request(
        "k-shared-2",
        work_item,
        "Claimed simple",
        None,
    ))
    .expect("claimed simple task is created");
    assert_idempotency_conflict(
        db.create_task(&CreateTaskRequest {
            idempotency_key: key("k-shared-2"),
            actor: actor("owner-1"),
            work_item_id: work_item,
            title: "Claimed simple".to_owned(),
            description: Some("Simple task description".to_owned()),
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        }),
        "task.create",
    );
}

#[test]
fn simple_claimed_task_rolls_back_when_the_work_item_is_unknown() {
    let scratch = Scratch::new("simple-claimed-rollback");
    let mut db = scratch.open();
    let unknown = WorkItemId::generate();

    let error = assert_error(
        db.create_simple_claimed_task(&simple_claimed_request(
            "k-orphan",
            unknown,
            "No work item",
            None,
        )),
        ErrorCode::NotFound,
        "unknown_work_item",
    );
    assert_eq!(
        detail_text(&error, "id"),
        Some(unknown.to_string().as_str())
    );

    for table in ["tasks", "stages", "attempts", "claims"] {
        assert_eq!(count(&scratch.db_path(), table), 0, "{table} must be empty");
    }
    assert_eq!(receipt_count(&scratch.db_path(), "task.create"), 0);
}

// ---------------------------------------------------------------------------
// Idempotency across the claim verbs
// ---------------------------------------------------------------------------

#[test]
fn every_claim_verb_replays_its_receipt_before_touching_state() {
    let scratch = Scratch::new("replay-all");
    let (assignment, claimable, renewable, releasable, recoverable, transferable, supersedable) = (
        fixed_stage(1),
        fixed_stage(2),
        fixed_stage(3),
        fixed_stage(4),
        fixed_stage(5),
        fixed_stage(6),
        fixed_stage(7),
    );
    let (mut db, task) = task_with_stages(
        &scratch,
        &[
            assignment,
            claimable,
            renewable,
            releasable,
            recoverable,
            transferable,
            supersedable,
        ],
    );

    // assign
    let request = assign_request("k-replay-assign", assignment, "owner-1", Some("alice"), 1);
    let first = db.assign_stage(&request).expect("assign");
    let replay = db.assign_stage(&request).expect("assign replays");
    assert!(replay.replayed);
    assert_eq!(replay.stage, first.stage);
    assert!(replay.applied);
    assert_eq!(receipt_count(&scratch.db_path(), "stage.assign"), 1);

    // claim
    let request = claim_request("k-replay-claim", claimable, "alice", Some(lease(5_000)));
    let first = db.claim_stage(&request).expect("claim");
    let replay = db.claim_stage(&request).expect("claim replays");
    assert!(replay.replayed);
    assert_eq!(replay.claim, first.claim);
    assert_eq!(replay.attempt, first.attempt);

    // renew: the second call must not renew a second time
    let claim = db
        .claim_stage(&claim_request("k-claim-renew", renewable, "alice", None))
        .expect("claimed");
    let request = renew_request(
        "k-replay-renew",
        renewable,
        "alice",
        claim.claim.id,
        1,
        Some(lease(60_000)),
    );
    let first = db.renew_claim(&request).expect("renew");
    let replay = db.renew_claim(&request).expect("renew replays");
    assert!(replay.replayed);
    assert_eq!(replay.claim, first.claim);

    // release: replay must not touch the already-ended claim
    let claim = db
        .claim_stage(&claim_request("k-claim-release", releasable, "alice", None))
        .expect("claimed");
    let request = release_request(
        "k-replay-release",
        releasable,
        "alice",
        claim.claim.id,
        1,
        Some("done"),
    );
    let first = db.release_claim(&request).expect("release");
    let replay = db.release_claim(&request).expect("release replays");
    assert!(replay.replayed);
    assert_eq!(replay.claim, first.claim);

    // recover
    let claim = db
        .claim_stage(&claim_request(
            "k-claim-recover",
            recoverable,
            "alice",
            None,
        ))
        .expect("claimed");
    expire_claim(&scratch.db_path(), claim.claim.id);
    let request = recover_request(
        "k-replay-recover",
        recoverable,
        "owner-1",
        claim.claim.id,
        1,
        None,
    );
    let first = db.recover_claim(&request).expect("recover");
    let replay = db.recover_claim(&request).expect("recover replays");
    assert!(replay.replayed);
    assert_eq!(replay.claim, first.claim);

    // transfer
    let claim = db
        .claim_stage(&claim_request(
            "k-claim-transfer",
            transferable,
            "alice",
            None,
        ))
        .expect("claimed");
    let request = transfer_request(
        "k-replay-transfer",
        transferable,
        "owner-1",
        claim.claim.id,
        1,
        "bob",
        None,
        None,
    );
    let first = db.transfer_claim(&request).expect("transfer");
    let replay = db.transfer_claim(&request).expect("transfer replays");
    assert!(replay.replayed);
    assert_eq!(replay.claim, first.claim);
    assert_eq!(replay.previous_claim, first.previous_claim);

    // supersede
    let request = supersede_request(
        "k-replay-supersede",
        supersedable,
        "owner-1",
        "Replacement",
        1,
        1,
    );
    let first = db.supersede_stage(&request).expect("supersede");
    let replay = db.supersede_stage(&request).expect("supersede replays");
    assert!(replay.replayed);
    assert_eq!(replay.superseding_stage, first.superseding_stage);

    // Exactly one row per verb: replay never executed the action twice.
    assert_eq!(count(&scratch.db_path(), "stage_assignments"), 1);
    assert_eq!(count(&scratch.db_path(), "claims"), 6);
    assert_eq!(count(&scratch.db_path(), "stage_supersessions"), 1);
    assert_eq!(count(&scratch.db_path(), "attempts"), 6);
    assert_eq!(stored_task_version(&scratch.db_path(), task), 2);
}

#[test]
fn a_reused_key_with_different_bytes_conflicts_across_claim_verbs() {
    let scratch = Scratch::new("conflict-all");
    let (assignment, claimable, supersedable) = (fixed_stage(1), fixed_stage(2), fixed_stage(3));
    let (mut db, _task) = task_with_stages(&scratch, &[assignment, claimable, supersedable]);

    let request = assign_request("k-key", assignment, "owner-1", Some("alice"), 1);
    db.assign_stage(&request).expect("assign");
    assert_idempotency_conflict(
        db.assign_stage(&assign_request(
            "k-key",
            assignment,
            "owner-1",
            Some("bob"),
            2,
        )),
        "stage.assign",
    );

    let request = supersede_request("k-key-2", supersedable, "owner-1", "First title", 1, 1);
    db.supersede_stage(&request).expect("supersede");
    assert_idempotency_conflict(
        db.supersede_stage(&supersede_request(
            "k-key-2",
            supersedable,
            "owner-1",
            "Second title",
            2,
            2,
        )),
        "stage.supersede",
    );

    let request = claim_request("k-key-3", claimable, "alice", Some(lease(1_000)));
    db.claim_stage(&request).expect("claim");
    assert_idempotency_conflict(
        db.claim_stage(&claim_request(
            "k-key-3",
            claimable,
            "bob",
            Some(lease(1_000)),
        )),
        "stage.claim",
    );
    assert_eq!(count(&scratch.db_path(), "stage_supersessions"), 1);
    assert_eq!(count(&scratch.db_path(), "claims"), 1);
}
