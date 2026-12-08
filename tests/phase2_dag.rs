//! Phase 2 dependency graph — slice 4 tests.
//!
//! Two concerns, because they are one commit's promise:
//!
//! 1. storage: `stage depends add/remove` against a real SQLite database — task
//!    version boundary, task-local endpoints, duplicate/self/cycle/absent-edge
//!    diagnostics, authorization, replay, version overflow and rollback;
//! 2. the assembled binary: the installed verbs, frozen exit codes, and two
//!    real processes racing on one expected version.
//!
//! The pure graph decision is tested inside `src/dag.rs`; the query plans of the
//! task-scoped graph reads are asserted inside `src/storage/dag.rs`. Nothing
//! here touches a real state database: every case owns a temporary directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::{Arc, Barrier};
use std::thread;

use olorin::error::ErrorCode;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{StageId, TaskId, WorkItemId};
use olorin::models::{
    ActorMetadata, AddStageDependencyRequest, AddStageRequest, CreateTaskRequest,
    CreateWorkItemRequest, RemoveStageDependencyRequest, RemoveStageRequest,
    SetTaskApproverRequest, SetTaskEditorsRequest, StageRecord, TaskRecord,
};
use olorin::storage::Database;
use olorin::version::Version;
use rusqlite::Connection;
use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Sandbox and raw-SQL helpers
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
            "olorin-phase2-dag-{label}-{}-{nanos}",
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

fn receipt_for_key(db_path: &Path, key: &str) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT COUNT(*) FROM idempotency_keys WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get(0),
        )
        .expect("receipt lookup")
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

fn stored_receipt(db_path: &Path, key: &str) -> (Vec<u8>, Vec<u8>) {
    raw(db_path)
        .query_row(
            "SELECT request_bytes, response_json FROM idempotency_keys WHERE key = ?1",
            rusqlite::params![key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored receipt")
}

fn stored_stage_version(db_path: &Path, stage: StageId) -> (i64, i64) {
    raw(db_path)
        .query_row(
            "SELECT version, definition_revision FROM stages WHERE id = ?1",
            rusqlite::params![stage.to_blob().to_vec()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("stored stage version")
}

/// Deterministic stage id: UUID byte order is canonical text order.
fn fixed_stage(index: u8) -> StageId {
    let mut bytes = [0u8; 16];
    bytes[0] = index;
    bytes[15] = 0x44;
    StageId::from_uuid(uuid::Uuid::from_bytes(bytes))
}

// ---------------------------------------------------------------------------
// Public-API builders
// ---------------------------------------------------------------------------

fn actor(name: &str) -> ActorMetadata {
    ActorMetadata::parse(name, None, None).expect("valid actor")
}

fn version(value: i64) -> Version {
    Version::new(value).expect("positive version")
}

fn create_work(db: &mut Database, key: &str) -> WorkItemId {
    db.create_work_item(&CreateWorkItemRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        title: "Objective".to_owned(),
        description: None,
        repository_ids: Vec::new(),
    })
    .expect("work item is created")
    .work_item
    .id
}

fn create_task(db: &mut Database, key: &str, work_item: WorkItemId, title: &str) -> TaskRecord {
    db.create_task(&CreateTaskRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: title.to_owned(),
        description: None,
        default_approver: None,
        simple: false,
        policy_snapshot: None,
    })
    .expect("task is created")
    .task
}

fn add_stage(
    db: &mut Database,
    task: TaskId,
    key: &str,
    title: &str,
    required: bool,
) -> StageRecord {
    let expected = db.describe_task(task).expect("describe task").task.version;
    db.add_stage(&AddStageRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        task_id: task,
        title: title.to_owned(),
        description: None,
        required,
        expected_task_version: expected,
    })
    .expect("stage is added")
    .stage
    .expect("add returns the stage")
}

fn edge_request(
    key: &str,
    stage: StageId,
    on: StageId,
    expected_task_version: i64,
) -> AddStageDependencyRequest {
    AddStageDependencyRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        stage_id: stage,
        depends_on_stage_id: on,
        expected_task_version: version(expected_task_version),
    }
}

fn remove_edge_request(
    key: &str,
    stage: StageId,
    on: StageId,
    expected_task_version: i64,
) -> RemoveStageDependencyRequest {
    RemoveStageDependencyRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        stage_id: stage,
        depends_on_stage_id: on,
        expected_task_version: version(expected_task_version),
    }
}

/// One task with three independent stages, all written through the public API.
fn prepared_graph(db: &mut Database) -> (TaskRecord, StageRecord, StageRecord, StageRecord) {
    let work_item = create_work(db, "w-1");
    let task = create_task(db, "t-1", work_item, "Graph task");
    let first = add_stage(db, task.id, "s-1", "First", true);
    let second = add_stage(db, task.id, "s-2", "Second", true);
    let third = add_stage(db, task.id, "s-3", "Third", false);
    (task, first, second, third)
}

fn current_task_version(db: &Database, task: TaskId) -> Version {
    db.describe_task(task).expect("describe task").task.version
}

// ---------------------------------------------------------------------------
// stage depends add
// ---------------------------------------------------------------------------

#[test]
fn an_edge_advances_only_the_task_version_and_is_visible_in_reads() {
    let scratch = Scratch::new("add");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, third) = prepared_graph(&mut db);
    assert_eq!(current_task_version(&db, task.id), version(4));

    let outcome = db
        .add_stage_dependency(&edge_request("d-1", second.id, first.id, 4))
        .expect("edge is recorded");

    assert!(!outcome.replayed);
    assert!(outcome.applied);
    assert_eq!(
        outcome.task.version,
        version(5),
        "an edge advances the task version and reports it"
    );
    assert_eq!(stored_task_version(&db_path, task.id), 5);
    assert_eq!(
        stored_stage_version(&db_path, second.id),
        (1, 1),
        "an edge never bumps the stage version or its definition revision"
    );

    let detail = db.describe_task(task.id).expect("describe task");
    assert_eq!(detail.task.version, version(5));
    assert_eq!(detail.dependencies.len(), 1);
    let edge = &detail.dependencies[0];
    assert_eq!(edge.stage_id, second.id);
    assert_eq!(edge.depends_on_stage_id, first.id);
    assert!(edge.created_at_ms.unix_millis() > 0);

    // `stage show` reports the edge on both endpoints.
    let dependent = db.describe_stage(second.id).expect("describe second");
    assert_eq!(dependent.dependencies.len(), 1);
    let predecessor = db.describe_stage(first.id).expect("describe first");
    assert_eq!(predecessor.dependencies.len(), 1);
    assert_eq!(
        db.describe_stage(third.id)
            .expect("describe third")
            .dependencies,
        Vec::new(),
        "a stage with no incident edge prints []"
    );

    assert_eq!(count(&db_path, "stage_dependencies"), 1);
    assert_eq!(receipt_count(&db_path, "stage.depends.add"), 1);
}

#[test]
fn multiple_roots_disconnected_components_and_an_optional_predecessor_are_valid() {
    let scratch = Scratch::new("roots");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, optional) = prepared_graph(&mut db);

    // `optional` is a root; `second` depends on it even though it is optional,
    // because `required` governs closure, never edge force.
    db.add_stage_dependency(&edge_request("d-1", second.id, optional.id, 4))
        .expect("an optional stage is a normal predecessor");
    // `first` stays a second root with no edge at all.
    let detail = db.describe_task(task.id).expect("describe task");
    assert_eq!(detail.dependencies.len(), 1);
    assert_eq!(current_task_version(&db, task.id), version(5));

    let roots: Vec<StageId> = detail
        .stages
        .iter()
        .filter(|stage| {
            !detail
                .dependencies
                .iter()
                .any(|edge| edge.stage_id == stage.id)
        })
        .map(|stage| stage.id)
        .collect();
    assert_eq!(roots.len(), 2, "optional and first are independent roots");
    assert!(roots.contains(&first.id));
    assert!(roots.contains(&optional.id));
    assert_eq!(optional.version, Version::INITIAL);
}

#[test]
fn a_self_dependency_is_usage_and_writes_nothing() {
    let scratch = Scratch::new("self");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, ..) = prepared_graph(&mut db);

    let error = db
        .add_stage_dependency(&edge_request("d-self", first.id, first.id, 4))
        .expect_err("a stage cannot depend on itself");

    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.exit_code(), 2);
    assert_eq!(error.details()["reason"], json!("self_dependency"));
    assert_eq!(error.details()["stage_id"], json!(first.id.to_string()));
    assert_eq!(count(&db_path, "stage_dependencies"), 0);
    assert_eq!(stored_task_version(&db_path, task.id), 4);
    assert_eq!(receipt_for_key(&db_path, "d-self"), 0);
}

#[test]
fn a_duplicate_edge_is_a_conflict_and_touches_nothing() {
    let scratch = Scratch::new("duplicate");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, _) = prepared_graph(&mut db);

    db.add_stage_dependency(&edge_request("d-1", second.id, first.id, 4))
        .expect("edge is recorded");
    assert_eq!(current_task_version(&db, task.id), version(5));

    // A fresh key with the current version is a new request, evaluated on its
    // merits: it is a duplicate, not a no-op.
    let error = db
        .add_stage_dependency(&edge_request("d-2", second.id, first.id, 5))
        .expect_err("a stored edge is not added twice");

    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["reason"], json!("duplicate_dependency"));
    assert_eq!(error.details()["stage_id"], json!(second.id.to_string()));
    assert_eq!(
        error.details()["depends_on_stage_id"],
        json!(first.id.to_string())
    );
    assert_eq!(count(&db_path, "stage_dependencies"), 1);
    assert_eq!(current_task_version(&db, task.id), version(5));
    assert_eq!(receipt_for_key(&db_path, "d-2"), 0);
}

/// Every consecutive pair of a witness must be a stored edge or the proposed
/// edge that closed the loop, and the walk must close on itself without
/// repeating an interior stage.
fn assert_closed_walk(
    path: &[StageId],
    task: &olorin::models::TaskDetail,
    proposed: &[(StageId, StageId)],
) {
    assert!(
        path.len() >= 3,
        "a cycle needs at least two distinct stages"
    );
    assert_eq!(path.first(), path.last(), "the walk must close on itself");
    for pair in path.windows(2) {
        let stored = task
            .dependencies
            .iter()
            .any(|edge| edge.stage_id == pair[0] && edge.depends_on_stage_id == pair[1]);
        assert!(
            stored || proposed.contains(&(pair[0], pair[1])),
            "{} -> {} is neither stored nor the proposed edge",
            pair[0],
            pair[1]
        );
    }
    let mut interior = path[..path.len() - 1].to_vec();
    let count = interior.len();
    interior.sort_unstable();
    interior.dedup();
    assert_eq!(
        interior.len(),
        count,
        "the witness repeats an interior stage"
    );
}

#[test]
fn a_longer_cycle_is_refused_with_a_deterministic_real_witness() {
    let scratch = Scratch::new("cycle");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, third) = prepared_graph(&mut db);

    // first <- second <- third, then third -> first closes the loop.
    db.add_stage_dependency(&edge_request("d-1", second.id, first.id, 4))
        .expect("edge is recorded");
    db.add_stage_dependency(&edge_request("d-2", third.id, second.id, 5))
        .expect("edge is recorded");
    assert_eq!(current_task_version(&db, task.id), version(6));

    let error = db
        .add_stage_dependency(&edge_request("d-3", first.id, third.id, 6))
        .expect_err("the third edge closes a cycle");

    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(error.exit_code(), 5);
    assert_eq!(error.details()["reason"], json!("dependency_cycle"));
    let path: Vec<StageId> = error.details()["cycle"]
        .as_array()
        .expect("cycle path is an array")
        .iter()
        .map(|value| StageId::parse(value.as_str().expect("cycle id is text")).expect("stage id"))
        .collect();
    // The witness is the newly closing loop in real edge direction; the walk
    // may start at any of its stages, so assert the loop, not one rotation.
    assert_eq!(path.len(), 4);
    for stage in [first.id, second.id, third.id] {
        assert!(path.contains(&stage), "the witness must include {stage}");
    }

    let detail = db.describe_task(task.id).expect("describe task");
    assert_eq!(detail.dependencies.len(), 2, "the refused edge is absent");
    assert_eq!(detail.task.version, version(6), "the version did not move");
    let proposed = [(first.id, third.id)];
    assert!(
        path.windows(2)
            .any(|pair| pair[0] == proposed[0].0 && pair[1] == proposed[0].1),
        "the witness must pass through the refused edge"
    );
    assert_closed_walk(&path, &detail, &proposed);
    assert_eq!(receipt_for_key(&db_path, "d-3"), 0);

    // A refused cycle is a new request every time: repeating it with a new key
    // and the same current version fails the same way.
    let again = db
        .add_stage_dependency(&edge_request("d-4", first.id, third.id, 6))
        .expect_err("repeating a refused cycle is refused again");
    assert_eq!(again.details()["reason"], json!("dependency_cycle"));
    assert_eq!(count(&db_path, "stage_dependencies"), 2);
    assert_eq!(stored_task_version(&db_path, task.id), 6);
}

#[test]
fn a_cross_task_predecessor_is_not_found_and_writes_nothing() {
    let scratch = Scratch::new("cross-task");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, ..) = prepared_graph(&mut db);
    let other_task = create_task(&mut db, "t-2", task.work_item_id, "Other task");
    let foreign = add_stage(&mut db, other_task.id, "x-1", "Elsewhere", true);
    let before = current_task_version(&db, task.id);

    let error = db
        .add_stage_dependency(&edge_request("d-cross", first.id, foreign.id, before.get()))
        .expect_err("both endpoints must live in the same task");

    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.exit_code(), 3);
    assert_eq!(error.details()["reason"], json!("stage_not_in_task"));
    assert_eq!(error.details()["stage_id"], json!(foreign.id.to_string()));
    assert_eq!(error.details()["task_id"], json!(task.id.to_string()));
    assert_eq!(count(&db_path, "stage_dependencies"), 0);
    assert_eq!(current_task_version(&db, task.id), before);
    assert_eq!(receipt_for_key(&db_path, "d-cross"), 0);

    // The DDL enforces the same rule a second time: the composite foreign key
    // rejects a cross-task row even when application validation is bypassed.
    let rejected = raw(&db_path).execute(
        "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, created_at_ms) \
         VALUES (?1, ?2, ?3, 1)",
        rusqlite::params![
            task.id.to_blob().to_vec(),
            first.id.to_blob().to_vec(),
            foreign.id.to_blob().to_vec()
        ],
    );
    assert!(rejected.is_err(), "the composite foreign key must hold");
    assert_eq!(count(&db_path, "stage_dependencies"), 0);
}

#[test]
fn unknown_stage_ids_are_not_found_on_either_endpoint() {
    let scratch = Scratch::new("unknown");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, ..) = prepared_graph(&mut db);
    let before = current_task_version(&db, task.id);

    let unknown = fixed_stage(0xf0);
    let error = db
        .add_stage_dependency(&edge_request(
            "d-unknown-dependent",
            unknown,
            first.id,
            before.get(),
        ))
        .expect_err("an unknown dependent stage is not found");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["reason"], json!("unknown_stage"));

    let error = db
        .add_stage_dependency(&edge_request(
            "d-unknown-on",
            first.id,
            unknown,
            before.get(),
        ))
        .expect_err("an unknown predecessor stage is not found");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["reason"], json!("unknown_stage"));
    assert_eq!(error.details()["entity"], json!("stage"));

    assert_eq!(count(&db_path, "stage_dependencies"), 0);
    assert_eq!(current_task_version(&db, task.id), before);
    assert_eq!(receipt_for_key(&db_path, "d-unknown-dependent"), 0);
}

#[test]
fn a_stale_task_version_is_a_conflict_and_leaves_the_graph_receipt_free() {
    let scratch = Scratch::new("stale");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, _) = prepared_graph(&mut db);

    let error = db
        .add_stage_dependency(&edge_request("d-stale", second.id, first.id, 1))
        .expect_err("the expected version is not the current one");

    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["entity"], json!("task"));
    assert_eq!(error.details()["id"], json!(task.id.to_string()));
    assert_eq!(error.details()["expected_version"], json!(1));
    assert_eq!(
        error.details()["current_version"],
        json!(4),
        "the current version is reported so the caller can retry"
    );
    assert_eq!(count(&db_path, "stage_dependencies"), 0);
    assert_eq!(stored_task_version(&db_path, task.id), 4);
    assert_eq!(receipt_for_key(&db_path, "d-stale"), 0);
}

#[test]
fn only_the_owner_or_an_editor_edits_the_graph_and_a_reader_learns_no_version() {
    let scratch = Scratch::new("roles");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, third) = prepared_graph(&mut db);

    // Owner adds alice as editor at the current version.
    let version_after_stages = current_task_version(&db, task.id).get();
    db.set_task_editors(&SetTaskEditorsRequest {
        idempotency_key: IdempotencyKey::parse("e-1").expect("key"),
        actor: actor("owner-1"),
        task_id: task.id,
        add: vec!["alice".to_owned()],
        remove: Vec::new(),
        expected_version: version(version_after_stages),
    })
    .expect("owner adds an editor");

    // An editor may edit the graph.
    let mut editor_request = edge_request(
        "d-alice",
        second.id,
        first.id,
        current_task_version(&db, task.id).get(),
    );
    editor_request.actor = actor("alice");
    let outcome = db
        .add_stage_dependency(&editor_request)
        .expect("an editor may edit the graph");
    assert!(outcome.applied);

    // The owner removes alice again: the former editor keeps no authority, and
    // the refusal comes before the version check, so a stale expectation is not
    // disclosed either.
    db.set_task_editors(&SetTaskEditorsRequest {
        idempotency_key: IdempotencyKey::parse("e-2").expect("key"),
        actor: actor("owner-1"),
        task_id: task.id,
        add: Vec::new(),
        remove: vec!["alice".to_owned()],
        expected_version: current_task_version(&db, task.id),
    })
    .expect("owner removes an editor");

    let mut former_request = edge_request("d-alice-2", third.id, first.id, 1);
    former_request.actor = actor("alice");
    let error = db
        .add_stage_dependency(&former_request)
        .expect_err("a former editor may not edit the graph");
    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(error.exit_code(), 5);
    assert_eq!(
        error.details()["reason"],
        json!("actor_not_owner_or_editor")
    );
    assert_eq!(error.details()["task_id"], json!(task.id.to_string()));
    assert!(
        error.details().get("current_version").is_none(),
        "a caller without authority must not learn the current version"
    );
    assert!(error.details().get("expected_version").is_none());
    assert_eq!(count(&db_path, "stage_dependencies"), 1);

    // The task's default approver alone holds no graph edit right.
    db.set_task_approver(&SetTaskApproverRequest {
        idempotency_key: IdempotencyKey::parse("a-1").expect("key"),
        actor: actor("owner-1"),
        task_id: task.id,
        approver: Some("reviewer".to_owned()),
        expected_version: current_task_version(&db, task.id),
    })
    .expect("owner sets the default approver");

    let mut reviewer_request = edge_request(
        "d-reviewer",
        third.id,
        first.id,
        current_task_version(&db, task.id).get(),
    );
    reviewer_request.actor = actor("reviewer");
    let error = db
        .add_stage_dependency(&reviewer_request)
        .expect_err("the approver is not an editor");
    assert_eq!(
        error.details()["reason"],
        json!("actor_not_owner_or_editor")
    );
    assert_eq!(count(&db_path, "stage_dependencies"), 1);
    assert_eq!(receipt_for_key(&db_path, "d-reviewer"), 0);
}

#[test]
fn an_edge_receipt_replays_byte_for_byte_after_later_edits() {
    let scratch = Scratch::new("replay");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, third) = prepared_graph(&mut db);

    let first_outcome = db
        .add_stage_dependency(&edge_request("d-1", second.id, first.id, 4))
        .expect("edge is recorded");
    let stored = stored_receipt(&db_path, "d-1");

    // Later edits advance the task version beyond the receipt's expectation.
    db.add_stage_dependency(&edge_request("d-2", third.id, first.id, 5))
        .expect("second edge is recorded");
    assert_eq!(current_task_version(&db, task.id), version(6));

    let replay = db
        .add_stage_dependency(&edge_request("d-1", second.id, first.id, 4))
        .expect("the same request replays even after later edits");
    assert!(replay.replayed);
    assert!(replay.applied);
    assert_eq!(
        replay.task.version, first_outcome.task.version,
        "the replay returns the stored outcome, not the current state"
    );
    assert_eq!(stored_receipt(&db_path, "d-1"), stored);
    assert_eq!(count(&db_path, "stage_dependencies"), 2);
    assert_eq!(receipt_count(&db_path, "stage.depends.add"), 2);

    // The same key with different bytes is a conflict, not a replay.
    let error = db
        .add_stage_dependency(&edge_request("d-1", second.id, first.id, 6))
        .expect_err("reusing a key for different bytes is refused");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(
        error.details()["requested_operation"],
        json!("stage.depends.add")
    );
    assert_eq!(count(&db_path, "stage_dependencies"), 2);
}

#[test]
fn version_overflow_on_the_task_is_reported_and_the_edge_is_not_written() {
    let scratch = Scratch::new("overflow");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, _) = prepared_graph(&mut db);

    raw(&db_path)
        .execute(
            "UPDATE tasks SET version = ?1 WHERE id = ?2",
            rusqlite::params![i64::MAX, task.id.to_blob().to_vec()],
        )
        .expect("simulate an exhausted counter");

    let error = db
        .add_stage_dependency(&edge_request("d-overflow", second.id, first.id, i64::MAX))
        .expect_err("overflow is an error, not a wrap");

    assert_eq!(error.code(), ErrorCode::Internal);
    assert!(error.message().contains("cannot advance"));
    assert_eq!(stored_task_version(&db_path, task.id), i64::MAX);
    assert_eq!(
        count(&db_path, "stage_dependencies"),
        0,
        "a failed version advance rolls the edge back"
    );
    assert_eq!(receipt_for_key(&db_path, "d-overflow"), 0);
}

#[test]
fn the_pure_dag_module_never_depends_on_storage() {
    let source = include_str!("../src/dag.rs");
    for forbidden in [
        "rusqlite",
        "crate::storage",
        "Database",
        "std::fs",
        "std::io",
    ] {
        assert!(
            !source.contains(forbidden),
            "src/dag.rs must stay pure, found `{forbidden}`"
        );
    }
    assert!(
        source.contains("pub fn validate("),
        "the frozen signature lives in the pure module"
    );
}

// ---------------------------------------------------------------------------
// stage depends remove
// ---------------------------------------------------------------------------

#[test]
fn removing_an_edge_advances_the_task_version_and_an_absent_edge_is_not_found() {
    let scratch = Scratch::new("remove");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, _) = prepared_graph(&mut db);

    db.add_stage_dependency(&edge_request("d-1", second.id, first.id, 4))
        .expect("edge is recorded");
    assert_eq!(current_task_version(&db, task.id), version(5));

    let outcome = db
        .remove_stage_dependency(&remove_edge_request("d-2", second.id, first.id, 5))
        .expect("the stored edge is removed");
    assert!(outcome.applied);
    assert!(!outcome.replayed);
    assert_eq!(outcome.task.version, version(6));
    assert_eq!(count(&db_path, "stage_dependencies"), 0);
    assert_eq!(stored_task_version(&db_path, task.id), 6);
    assert_eq!(
        stored_stage_version(&db_path, second.id),
        (1, 1),
        "removing an edge never bumps a stage version"
    );

    // Removing it again with a new key and the current version: the edge is
    // absent, which is not a no-op.
    let error = db
        .remove_stage_dependency(&remove_edge_request("d-3", second.id, first.id, 6))
        .expect_err("an absent edge is not removed");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.exit_code(), 3);
    assert_eq!(error.details()["reason"], json!("dependency_not_found"));
    assert_eq!(error.details()["stage_id"], json!(second.id.to_string()));
    assert_eq!(
        error.details()["depends_on_stage_id"],
        json!(first.id.to_string())
    );
    assert_eq!(stored_task_version(&db_path, task.id), 6);
    assert_eq!(receipt_for_key(&db_path, "d-3"), 0);
    assert_eq!(receipt_count(&db_path, "stage.depends.remove"), 1);

    // A self edge can never be stored, so removing one names the model rule.
    let error = db
        .remove_stage_dependency(&remove_edge_request("d-self", first.id, first.id, 6))
        .expect_err("a stage cannot depend on itself");
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["reason"], json!("self_dependency"));
    assert_eq!(stored_task_version(&db_path, task.id), 6);
}

#[test]
fn a_stage_with_incident_edges_survives_until_the_edge_is_removed() {
    let scratch = Scratch::new("remove-protection");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let (task, first, second, _) = prepared_graph(&mut db);

    db.add_stage_dependency(&edge_request("d-1", second.id, first.id, 4))
        .expect("edge is recorded");
    let task_version = current_task_version(&db, task.id);
    let stage_version = db
        .describe_stage(second.id)
        .expect("describe stage")
        .stage
        .version;

    let error = db
        .remove_stage(&RemoveStageRequest {
            idempotency_key: IdempotencyKey::parse("r-1").expect("key"),
            actor: actor("owner-1"),
            stage_id: second.id,
            expected_task_version: task_version,
            expected_stage_version: stage_version,
        })
        .expect_err("an incident edge protects the stage");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.details()["reason"], json!("stage_has_dependencies"));
    assert_eq!(
        error.details()["predecessor_stage_ids"],
        json!([first.id.to_string()])
    );
    assert_eq!(count(&db_path, "stages"), 3);

    let removed = db
        .remove_stage_dependency(&remove_edge_request(
            "d-2",
            second.id,
            first.id,
            task_version.get(),
        ))
        .expect("the edge is detached first");
    assert_eq!(removed.task.version, version(task_version.get() + 1));

    db.remove_stage(&RemoveStageRequest {
        idempotency_key: IdempotencyKey::parse("r-2").expect("key"),
        actor: actor("owner-1"),
        stage_id: second.id,
        expected_task_version: current_task_version(&db, task.id),
        expected_stage_version: stage_version,
    })
    .expect("without incident edges the stage can be removed");
    assert_eq!(count(&db_path, "stages"), 2);
}

// ---------------------------------------------------------------------------
// The assembled binary
// ---------------------------------------------------------------------------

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

#[derive(Debug)]
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let root = std::env::temp_dir().join(format!(
            "olorin-cli-dag-{label}-{}-{nanos}",
            std::process::id()
        ));
        for directory in ["state", "home"] {
            fs::create_dir_all(root.join(directory)).expect("sandbox directory");
        }
        Self { root }
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    fn home_dir(&self) -> PathBuf {
        self.root.join("home")
    }

    fn db_path(&self) -> PathBuf {
        self.state_dir().join("olorin").join("olorin.sqlite3")
    }

    fn run(&self, args: &[&str]) -> Run {
        run_isolated(&self.state_dir(), &self.home_dir(), args)
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Run the binary against an isolated state/home pair.
///
/// Separate from [`Sandbox`] so two threads can start two processes on the same
/// database without sharing the fixture.
fn run_isolated(state: &Path, home: &Path, args: &[&str]) -> Run {
    let mut command = Process::new(env!("CARGO_BIN_EXE_olor"));
    command.args(args);
    for key in ISOLATED_ENV {
        command.env_remove(key);
    }
    command.env("XDG_STATE_HOME", state);
    command.env("HOME", home);
    command.env("OLOR_ACTOR", "test-agent");
    command.env("OLOR_SESSION", "test-session");
    command.env("OLOR_HARNESS", "test-harness");
    let output = command.output().expect("spawn the olor binary");
    assert!(
        output.stderr.is_empty(),
        "stderr must stay empty, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Run {
        exit: output.status.code().expect("olor exits with a status code"),
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
    }
}

#[derive(Debug)]
struct Run {
    exit: i32,
    stdout: String,
}

impl Run {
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
}

fn text(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

/// One work item, one task and two stages, created through the binary.
fn seeded_graph(sandbox: &Sandbox) -> (String, String, String) {
    let db = sandbox.db_path();
    let work = sandbox.run(&[
        "work",
        "create",
        "--idempotency-key",
        "w-1",
        "--actor",
        "owner-1",
        "--title",
        "Ship the DAG",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(work.exit, 0, "{}", work.stdout);
    let work_id = work.json()["result"]["work_item"]["id"]
        .as_str()
        .expect("work id")
        .to_owned();

    let task = sandbox.run(&[
        "task",
        "create",
        "--idempotency-key",
        "t-1",
        "--actor",
        "owner-1",
        "--work",
        &work_id,
        "--title",
        "Graph task",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(task.exit, 0, "{}", task.stdout);
    let task_id = task.json()["result"]["task"]["id"]
        .as_str()
        .expect("task id")
        .to_owned();

    let mut stages = Vec::new();
    for (index, title) in [(1, "First"), (2, "Second")] {
        let added = sandbox.run(&[
            "stage",
            "add",
            "--task",
            &task_id,
            "--title",
            title,
            "--required",
            "--expected-task-version",
            &index.to_string(),
            "--idempotency-key",
            &format!("s-{index}"),
            "--actor",
            "owner-1",
            "--db-path",
            text(&db),
        ]);
        assert_eq!(added.exit, 0, "{}", added.stdout);
        stages.push(
            added.json()["result"]["stage"]["id"]
                .as_str()
                .expect("stage id")
                .to_owned(),
        );
    }
    (task_id, stages[0].clone(), stages[1].clone())
}

/// The two `stage depends` verbs differ only in their first subcommand word.
fn depends_args<'a>(
    verb: &'a str,
    stage: &'a str,
    on: &'a str,
    expected: &'a str,
    key: &'a str,
    actor: &'a str,
    db: &'a str,
) -> [&'a str; 14] {
    [
        "stage",
        "depends",
        verb,
        stage,
        "--on",
        on,
        "--expected-task-version",
        expected,
        "--idempotency-key",
        key,
        "--actor",
        actor,
        "--db-path",
        db,
    ]
}

#[test]
fn the_binary_adds_and_removes_dependency_edges() {
    let sandbox = Sandbox::new("end-to-end");
    let db = sandbox.db_path();
    let (task_id, first, second) = seeded_graph(&sandbox);

    let added = sandbox.run(&depends_args(
        "add",
        &second,
        &first,
        "3",
        "d-1",
        "owner-1",
        text(&db),
    ));
    assert_eq!(added.exit, 0, "{}", added.stdout);
    let document = added.json();
    assert_eq!(document["command"], json!("stage.depends.add"));
    assert_eq!(document["ok"], json!(true));
    assert_eq!(document["result"]["applied"], json!(true));
    assert_eq!(document["result"]["task"]["version"], json!(4));

    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    let dependencies = shown.json()["result"]["dependencies"].clone();
    assert_eq!(dependencies.as_array().expect("array").len(), 1);
    assert_eq!(dependencies[0]["stage_id"], json!(second));
    assert_eq!(dependencies[0]["depends_on_stage_id"], json!(first));

    let shown = sandbox.run(&["stage", "show", &second, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    assert_eq!(
        shown.json()["result"]["dependencies"][0]["stage_id"],
        json!(second)
    );

    let removed = sandbox.run(&depends_args(
        "remove",
        &second,
        &first,
        "4",
        "d-2",
        "owner-1",
        text(&db),
    ));
    assert_eq!(removed.exit, 0, "{}", removed.stdout);
    let document = removed.json();
    assert_eq!(document["command"], json!("stage.depends.remove"));
    assert_eq!(document["result"]["task"]["version"], json!(5));

    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(shown.json()["result"]["dependencies"], json!([]));
}

#[test]
fn dependency_errors_use_frozen_codes_and_exit_codes() {
    let sandbox = Sandbox::new("errors");
    let db = sandbox.db_path();
    let (task_id, first, second) = seeded_graph(&sandbox);
    let db_text = text(&db).to_owned();
    let db_text = db_text.as_str();

    let added = sandbox.run(&depends_args(
        "add", &second, &first, "3", "d-1", "owner-1", db_text,
    ));
    assert_eq!(added.exit, 0, "{}", added.stdout);

    // Duplicate: exit 4, conflict, duplicate_dependency.
    let duplicate = sandbox.run(&depends_args(
        "add", &second, &first, "4", "d-2", "owner-1", db_text,
    ));
    assert_eq!(duplicate.exit, 4, "{}", duplicate.stdout);
    let document = duplicate.json();
    assert_eq!(document["error"]["code"], json!("conflict"));
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("duplicate_dependency")
    );

    // Cycle: exit 5, invalid_transition, dependency_cycle with the witness.
    let cycle = sandbox.run(&depends_args(
        "add", &first, &second, "4", "d-3", "owner-1", db_text,
    ));
    assert_eq!(cycle.exit, 5, "{}", cycle.stdout);
    let document = cycle.json();
    assert_eq!(document["error"]["code"], json!("invalid_transition"));
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("dependency_cycle")
    );
    let path = document["error"]["details"]["cycle"]
        .as_array()
        .expect("cycle array");
    assert_eq!(path.first(), path.last());

    // Self edge: exit 2, usage, self_dependency.
    let self_edge = sandbox.run(&depends_args(
        "add", &first, &first, "4", "d-4", "owner-1", db_text,
    ));
    assert_eq!(self_edge.exit, 2, "{}", self_edge.stdout);
    assert_eq!(
        self_edge.json()["error"]["details"]["reason"],
        json!("self_dependency")
    );

    // Absent edge: exit 3, not_found, dependency_not_found.
    let absent = sandbox.run(&depends_args(
        "remove", &second, &second, "4", "d-5", "owner-1", db_text,
    ));
    assert_eq!(absent.exit, 2, "a self edge is usage even on remove");
    let absent = sandbox.run(&depends_args(
        "remove", &first, &second, "4", "d-6", "owner-1", db_text,
    ));
    assert_eq!(absent.exit, 3, "{}", absent.stdout);
    assert_eq!(
        absent.json()["error"]["details"]["reason"],
        json!("dependency_not_found")
    );

    // Stale version: exit 4 with the current version, no receipt.
    let stale = sandbox.run(&depends_args(
        "add", &first, &second, "1", "d-7", "owner-1", db_text,
    ));
    assert_eq!(stale.exit, 4, "{}", stale.stdout);
    let document = stale.json();
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("stale_version")
    );
    assert_eq!(document["error"]["details"]["current_version"], json!(4));
    assert_eq!(receipt_for_key(&db, "d-7"), 0);

    // A reader is refused before any version is disclosed.
    let editors = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "4",
        "--add",
        "alice",
        "--idempotency-key",
        "e-1",
        "--actor",
        "owner-1",
        "--db-path",
        db_text,
    ]);
    assert_eq!(editors.exit, 0, "{}", editors.stdout);
    let denied = sandbox.run(&[
        "stage",
        "depends",
        "add",
        &first,
        "--on",
        &second,
        "--expected-task-version",
        "5",
        "--idempotency-key",
        "d-8",
        "--actor",
        "bob",
        "--db-path",
        db_text,
    ]);
    assert_eq!(denied.exit, 5, "{}", denied.stdout);
    let document = denied.json();
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("actor_not_owner_or_editor")
    );
    assert!(
        document["error"]["details"]
            .get("current_version")
            .is_none()
    );

    // A malformed predecessor id is usage, never not_found.
    let malformed = sandbox.run(&depends_args(
        "add",
        &first,
        "task_00000000-0000-0000-0000-000000000000",
        "5",
        "d-9",
        "owner-1",
        db_text,
    ));
    assert_eq!(malformed.exit, 2, "{}", malformed.stdout);
    assert_eq!(malformed.json()["error"]["code"], json!("usage"));

    // The graph and the version survived every refusal.
    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", db_text]);
    assert_eq!(shown.json()["result"]["task"]["version"], json!(5));
    assert_eq!(
        shown.json()["result"]["dependencies"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(receipt_count(&db, "stage.depends.add"), 1);
}

// ---------------------------------------------------------------------------
// Concurrency: two real processes, one expected version
// ---------------------------------------------------------------------------

#[test]
fn two_processes_racing_on_the_same_version_let_exactly_one_edge_win() {
    let sandbox = Sandbox::new("race");
    let db = sandbox.db_path();
    let db_text = text(&db).to_owned();
    let (task_id, first, second) = seeded_graph(&sandbox);
    assert_eq!(
        stored_task_version(&db, TaskId::parse(&task_id).expect("task id")),
        3
    );

    // No sleeps: both processes are spawned behind one barrier, so they hit
    // `BEGIN IMMEDIATE` as close together as the OS allows. The invariant under
    // test is deterministic regardless of who wins.
    let barrier = Arc::new(Barrier::new(2));
    let mut handles = Vec::new();
    for (stage, on, key) in [
        (second.clone(), first.clone(), "race-forward"),
        (first.clone(), second.clone(), "race-inverse"),
    ] {
        let barrier = Arc::clone(&barrier);
        let state = sandbox.state_dir();
        let home = sandbox.home_dir();
        let db_text = db_text.clone();
        handles.push(thread::spawn(move || {
            let args = [
                "stage",
                "depends",
                "add",
                stage.as_str(),
                "--on",
                on.as_str(),
                "--expected-task-version",
                "3",
                "--idempotency-key",
                key,
                "--actor",
                "owner-1",
                "--db-path",
                db_text.as_str(),
            ];
            barrier.wait();
            (key.to_owned(), run_isolated(&state, &home, &args))
        }));
    }

    let results: Vec<(String, Run)> = handles
        .into_iter()
        .map(|handle| handle.join().expect("no process panics"))
        .collect();

    let mut winners = 0;
    let mut losers = 0;
    for (key, run) in &results {
        match run.exit {
            0 => {
                winners += 1;
                assert_eq!(run.json()["result"]["task"]["version"], json!(4));
            }
            4 => {
                losers += 1;
                let document = run.json();
                assert_eq!(
                    document["error"]["details"]["reason"],
                    json!("stale_version")
                );
                assert_eq!(document["error"]["details"]["entity"], json!("task"));
                assert_eq!(document["error"]["details"]["expected_version"], json!(3));
                assert_eq!(document["error"]["details"]["current_version"], json!(4));
                assert_eq!(
                    receipt_for_key(&db, key),
                    0,
                    "the losing request commits no receipt"
                );
            }
            other => panic!(
                "a racing edge mutation must win or observe a stale version, got exit {other}: {}",
                run.stdout
            ),
        }
    }
    assert_eq!((winners, losers), (1, 1), "exactly one edge may win");

    let winner_key = results
        .iter()
        .find(|(_, run)| run.exit == 0)
        .map(|(key, _)| key.clone())
        .expect("one winner");
    let winner_stage = match winner_key.as_str() {
        "race-forward" => second.clone(),
        "race-inverse" => first.clone(),
        _ => unreachable!(),
    };
    let winner_on = if winner_stage == second {
        first.clone()
    } else {
        second.clone()
    };

    assert_eq!(count(&db, "stage_dependencies"), 1);
    assert_eq!(receipt_count(&db, "stage.depends.add"), 1);
    assert_eq!(
        stored_task_version(&db, TaskId::parse(&task_id).expect("task id")),
        4
    );

    // Repeating the losing request with a fresh key and the current version is
    // a new request: it would close the loop, so it is refused and leaves the
    // graph, the version and the receipt table exactly as they are.
    let total_receipts = count(&db, "idempotency_keys");
    let inverse = sandbox.run(&depends_args(
        "add",
        &winner_on,
        &winner_stage,
        "4",
        "race-inverse-retry",
        "owner-1",
        text(&db),
    ));
    assert_eq!(inverse.exit, 5, "{}", inverse.stdout);
    assert_eq!(
        inverse.json()["error"]["details"]["reason"],
        json!("dependency_cycle")
    );
    assert_eq!(receipt_for_key(&db, "race-inverse-retry"), 0);
    assert_eq!(count(&db, "stage_dependencies"), 1);
    assert_eq!(count(&db, "idempotency_keys"), total_receipts);
    assert_eq!(
        stored_task_version(&db, TaskId::parse(&task_id).expect("task id")),
        4
    );

    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    assert_eq!(shown.json()["result"]["task"]["version"], json!(4));
    assert_eq!(
        shown.json()["result"]["dependencies"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}
