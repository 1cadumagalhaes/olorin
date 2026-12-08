//! Phase 2 stage model — slice 3 tests.
//!
//! Two concerns, because they are one commit's promise:
//!
//! 1. storage: `stage add/show/edit/approver set/remove` and the `task create
//!    --simple` composition against a real SQLite database — task vs stage
//!    version boundaries, definition-revision accounting, owner/editor rights,
//!    no-op semantics, incident-edge refusal, exact replay and atomic rollback;
//! 2. the assembled binary: the installed `stage` verbs, frozen exit codes,
//!    `--simple`, and the flags the contract makes `usage`.
//!
//! Fixtures write dependency edges directly with SQL. That is deliberate: the
//! v2 DDL is published and frozen, edge mutations belong to the DAG slice, and
//! `stage show`/`stage remove` must be proven against rows they did not write.
//! Nothing here touches a real state database: every case owns a temporary
//! directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use olorin::error::ErrorCode;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{StageId, TaskId, WorkItemId};
use olorin::models::{
    ActorMetadata, AddStageRequest, CreateTaskRequest, CreateWorkItemRequest, EditStageRequest,
    RemoveStageRequest, StageApproverRequest, StageRecord, TaskRecord,
};
use olorin::roles;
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
            "olorin-phase2-stage-{label}-{}-{nanos}",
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

fn stored_task_version(db_path: &Path, task: TaskId) -> i64 {
    raw(db_path)
        .query_row(
            "SELECT version FROM tasks WHERE id = ?1",
            rusqlite::params![task.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("stored task version")
}

fn stored_stage(db_path: &Path, stage: StageId) -> StageRecord {
    Database::open_read_only(db_path)
        .expect("read path opens")
        .describe_stage(stage)
        .expect("stage exists")
        .stage
}

/// Deterministic stage id: UUID byte order is canonical text order, so fixture
/// ordering assertions are not incidental.
fn fixed_stage(index: u8) -> StageId {
    let mut bytes = [0u8; 16];
    bytes[0] = index;
    bytes[15] = 0x22;
    StageId::from_uuid(uuid::Uuid::from_bytes(bytes))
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

fn delete_fixture_edges(db_path: &Path, task: TaskId) {
    raw(db_path)
        .execute(
            "DELETE FROM stage_dependencies WHERE task_id = ?1",
            rusqlite::params![task.to_blob().to_vec()],
        )
        .expect("delete fixture edges");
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

// ---------------------------------------------------------------------------
// Public-API request builders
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

fn create_task(db: &mut Database, key: &str, work_item: WorkItemId, simple: bool) -> TaskRecord {
    db.create_task(&CreateTaskRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: "Task title".to_owned(),
        description: Some("Task description".to_owned()),
        default_approver: None,
        simple,
        policy_snapshot: None,
    })
    .expect("task is created")
    .task
}

fn add_stage_request(
    key: &str,
    task: TaskId,
    title: &str,
    required: bool,
    expected_task_version: i64,
) -> AddStageRequest {
    AddStageRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        task_id: task,
        title: title.to_owned(),
        description: None,
        required,
        expected_task_version: version(expected_task_version),
    }
}

fn edit_stage_request(key: &str, stage: StageId, expected_stage_version: i64) -> EditStageRequest {
    EditStageRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        stage_id: stage,
        title: None,
        description: None,
        clear_description: false,
        required: None,
        expected_stage_version: version(expected_stage_version),
    }
}

fn approver_request(
    key: &str,
    stage: StageId,
    expected_stage_version: i64,
    approver: Option<&str>,
) -> StageApproverRequest {
    StageApproverRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        stage_id: stage,
        approver: approver.map(str::to_owned),
        expected_stage_version: version(expected_stage_version),
    }
}

fn remove_stage_request(
    key: &str,
    stage: StageId,
    expected_task_version: i64,
    expected_stage_version: i64,
) -> RemoveStageRequest {
    RemoveStageRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        stage_id: stage,
        expected_task_version: version(expected_task_version),
        expected_stage_version: version(expected_stage_version),
    }
}

fn prepare(db: &mut Database) -> TaskRecord {
    let work_item = create_work(db, "w-1");
    create_task(db, "t-1", work_item, false)
}

fn add_stage(
    db: &mut Database,
    task: TaskId,
    key: &str,
    title: &str,
    expected: i64,
) -> StageRecord {
    db.add_stage(&add_stage_request(key, task, title, true, expected))
        .expect("stage is added")
        .stage
        .expect("add returns the stage")
}

// ---------------------------------------------------------------------------
// stage add
// ---------------------------------------------------------------------------

#[test]
fn stage_addition_advances_the_task_version_and_starts_at_one() {
    let scratch = Scratch::new("add");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);

    let outcome = db
        .add_stage(&add_stage_request("s-1", task.id, "Implement", true, 1))
        .expect("stage is added");

    assert!(!outcome.replayed);
    assert!(outcome.applied);
    assert_eq!(outcome.task_version, version(2));
    let stage = outcome.stage.expect("add returns the stage");
    assert!(stage.id.to_string().starts_with("stage_"));
    assert_eq!(stage.task_id, task.id);
    assert_eq!(stage.title, "Implement");
    assert_eq!(stage.description, None);
    assert!(stage.required);
    assert_eq!(stage.approver, None);
    assert_eq!(
        stage.version,
        Version::INITIAL,
        "the new stage starts at version 1"
    );
    assert_eq!(stage.definition_revision, Version::INITIAL);

    assert_eq!(count(&db_path, "stages"), 1);
    assert_eq!(receipt_count(&db_path, "stage.add"), 1);
    assert_eq!(stored_task_version(&db_path, task.id), 2);
    assert_eq!(count(&db_path, "stage_dependencies"), 0);

    // `task show` reports the same row, ordered and complete.
    let detail = db.describe_task(task.id).expect("describe");
    assert_eq!(detail.stages, vec![stage.clone()]);
    assert_eq!(detail.task.version, version(2));
}

#[test]
fn stage_requests_replay_exactly_and_changed_bytes_conflict() {
    let scratch = Scratch::new("add-replay");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);

    let first = db
        .add_stage(&add_stage_request("s-replay", task.id, "Replay", true, 1))
        .expect("stage is added");
    assert!(!first.replayed);
    let again = db
        .add_stage(&add_stage_request("s-replay", task.id, "Replay", true, 1))
        .expect("same request replays");
    assert!(again.replayed);
    assert_eq!(again.stage, first.stage);
    assert_eq!(again.task_version, first.task_version);
    assert_eq!(count(&db_path, "stages"), 1, "replay writes no stage");
    assert_eq!(stored_task_version(&db_path, task.id), 2);
    assert_eq!(receipt_count(&db_path, "stage.add"), 1);

    // Same key, different semantic flag: different bytes, so a conflict.
    let error = db
        .add_stage(&add_stage_request("s-replay", task.id, "Replay", false, 2))
        .expect_err("different bytes cannot reuse the key");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(count(&db_path, "stages"), 1);
}

#[test]
fn stage_addition_requires_owner_or_editor_and_a_current_task_version() {
    let scratch = Scratch::new("add-auth");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);

    // A reader is refused before the version is compared.
    let mut request = add_stage_request("s-reader", task.id, "Nope", true, 99);
    request.actor = actor("intruder");
    let error = db.add_stage(&request).expect_err("a reader may not add");
    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(error.exit_code(), 5);
    assert_eq!(
        error.details()["reason"],
        json!(roles::REASON_ACTOR_NOT_OWNER_OR_EDITOR)
    );
    assert_eq!(count(&db_path, "stages"), 0);
    assert_eq!(receipt_count(&db_path, "stage.add"), 0);

    // An owner with a stale version is a conflict that reports the current one.
    let error = db
        .add_stage(&add_stage_request("s-stale", task.id, "Stale", true, 99))
        .expect_err("stale version");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["entity"], json!("task"));
    assert_eq!(error.details()["expected_version"], json!(99));
    assert_eq!(error.details()["current_version"], json!(1));
    assert_eq!(count(&db_path, "stages"), 0);

    // Unknown task: not_found, nothing written.
    let error = db
        .add_stage(&add_stage_request(
            "s-missing",
            TaskId::generate(),
            "Missing",
            true,
            1,
        ))
        .expect_err("unknown task");
    assert_eq!(error.code(), ErrorCode::NotFound);

    // Adding the editor is an owner role edit; the editor may then add a stage.
    db.set_task_editors(&olorin::models::SetTaskEditorsRequest {
        idempotency_key: IdempotencyKey::parse("e-1").expect("valid key"),
        actor: actor("owner-1"),
        task_id: task.id,
        add: vec!["editor-1".to_owned()],
        remove: Vec::new(),
        expected_version: Version::INITIAL,
    })
    .expect("editor is added");

    let mut request = add_stage_request("s-editor", task.id, "By editor", false, 2);
    request.actor = actor("editor-1");
    let outcome = db
        .add_stage(&request)
        .expect("an editor may edit the graph");
    assert!(outcome.applied);
    assert_eq!(outcome.task_version, version(3));
    assert!(!outcome.stage.expect("stage").required);
}

#[test]
fn stage_title_and_description_are_validated_and_write_nothing() {
    let scratch = Scratch::new("add-validation");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);

    let mut request = add_stage_request("s-empty", task.id, " ", true, 1);
    request.title = " ".to_owned();
    let error = db.add_stage(&request).expect_err("blank title");
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["field"], json!("title"));

    let mut request = add_stage_request("s-control", task.id, "ok", true, 1);
    request.description = Some("bad\u{7}description".to_owned());
    let error = db.add_stage(&request).expect_err("control character");
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["field"], json!("description"));

    assert_eq!(count(&db_path, "stages"), 0);
    assert_eq!(stored_task_version(&db_path, task.id), 1);
    assert_eq!(receipt_count(&db_path, "stage.add"), 0);
}

// ---------------------------------------------------------------------------
// stage edit: local definition changes
// ---------------------------------------------------------------------------

#[test]
fn local_stage_edits_advance_only_the_stage_and_its_definition() {
    let scratch = Scratch::new("edit");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let first = add_stage(&mut db, task.id, "s-1", "First", 1);
    let second = add_stage(&mut db, task.id, "s-2", "Second", 2);
    let task_version_after_adds = 3;
    assert_eq!(
        stored_task_version(&db_path, task.id),
        task_version_after_adds
    );

    let mut request = edit_stage_request("e-1", first.id, 1);
    request.title = Some("First, renamed".to_owned());
    request.description = Some("now with a description".to_owned());
    request.required = Some(false);
    let outcome = db.edit_stage(&request).expect("edit applies");

    assert!(outcome.applied);
    assert_eq!(
        outcome.task_version,
        version(task_version_after_adds),
        "a local edit never bumps the task version"
    );
    let edited = outcome.stage.expect("stage");
    assert_eq!(edited.title, "First, renamed");
    assert_eq!(
        edited.description.as_deref(),
        Some("now with a description")
    );
    assert!(!edited.required);
    assert_eq!(edited.version, version(2));
    assert_eq!(edited.definition_revision, version(2));
    assert_eq!(
        stored_task_version(&db_path, task.id),
        task_version_after_adds
    );

    // The independently added stage is untouched.
    let untouched = db.describe_stage(second.id).expect("second").stage;
    assert_eq!(untouched, second);
    assert_eq!(untouched.version, Version::INITIAL);
    assert_eq!(untouched.definition_revision, Version::INITIAL);

    // Clearing the description is a real definition change.
    let mut request = edit_stage_request("e-2", first.id, 2);
    request.clear_description = true;
    let outcome = db.edit_stage(&request).expect("clear applies");
    assert!(outcome.applied);
    let cleared = outcome.stage.expect("stage");
    assert_eq!(cleared.description, None);
    assert_eq!(cleared.version, version(3));
    assert_eq!(cleared.definition_revision, version(3));
    assert_eq!(outcome.task_version, version(task_version_after_adds));
}

#[test]
fn an_unchanged_stage_edit_is_a_no_op_that_still_needs_authority() {
    let scratch = Scratch::new("edit-noop");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let stage = add_stage(&mut db, task.id, "s-1", "Same", 1);

    let mut request = edit_stage_request("e-noop", stage.id, 1);
    request.title = Some("Same".to_owned());
    request.required = Some(true);
    let outcome = db.edit_stage(&request).expect("no-op succeeds");
    assert!(!outcome.applied);
    assert_eq!(outcome.stage.as_ref().expect("stage").version, version(1));
    assert_eq!(
        outcome.stage.as_ref().expect("stage").definition_revision,
        version(1)
    );
    assert_eq!(outcome.task_version, version(2));
    assert_eq!(receipt_count(&db_path, "stage.edit"), 1);

    // A no-op is not a way around the version check.
    let mut request = edit_stage_request("e-noop-stale", stage.id, 9);
    request.title = Some("Same".to_owned());
    let error = db.edit_stage(&request).expect_err("stale no-op");
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["current_version"], json!(1));

    // Nor around authorization.
    let mut request = edit_stage_request("e-noop-reader", stage.id, 1);
    request.actor = actor("intruder");
    let error = db.edit_stage(&request).expect_err("reader no-op");
    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(
        error.details()["reason"],
        json!(roles::REASON_ACTOR_NOT_OWNER_OR_EDITOR)
    );
}

#[test]
fn contradictory_stage_edit_flags_are_usage_and_write_nothing() {
    let scratch = Scratch::new("edit-shape");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let stage = add_stage(&mut db, task.id, "s-1", "Defined", 1);

    let mut request = edit_stage_request("e-shape", stage.id, 1);
    request.description = Some("text".to_owned());
    request.clear_description = true;
    let error = db.edit_stage(&request).expect_err("contradictory flags");
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.exit_code(), 2);
    assert_eq!(error.details()["field"], json!("description"));

    assert_eq!(receipt_count(&db_path, "stage.add"), 1);
    assert_eq!(stored_stage(&db_path, stage.id).version, version(1));
}

#[test]
fn a_stale_stage_version_is_a_conflict_with_the_current_version() {
    let scratch = Scratch::new("edit-stale");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let stage = add_stage(&mut db, task.id, "s-1", "Defined", 1);

    let error = db
        .edit_stage(&edit_stage_request("e-stale", stage.id, 7))
        .expect_err("stale stage version");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["entity"], json!("stage"));
    assert_eq!(error.details()["id"], json!(stage.id.to_string()));
    assert_eq!(error.details()["expected_version"], json!(7));
    assert_eq!(error.details()["current_version"], json!(1));

    let error = db
        .edit_stage(&edit_stage_request("e-missing", StageId::generate(), 1))
        .expect_err("unknown stage");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["reason"], json!("unknown_stage"));
}

// ---------------------------------------------------------------------------
// stage approver override
// ---------------------------------------------------------------------------

#[test]
fn the_stage_approver_override_bumps_only_the_stage_version() {
    let scratch = Scratch::new("approver");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let stage = add_stage(&mut db, task.id, "s-1", "Review", 1);
    let task_version = stored_task_version(&db_path, task.id);

    let outcome = db
        .set_stage_approver(&approver_request("a-1", stage.id, 1, Some("reviewer")))
        .expect("override applies");
    assert!(outcome.applied);
    let overridden = outcome.stage.expect("stage");
    assert_eq!(overridden.approver.as_deref(), Some("reviewer"));
    assert_eq!(overridden.version, version(2));
    assert_eq!(
        overridden.definition_revision,
        version(1),
        "an approver-only change is not a definition change"
    );
    assert_eq!(outcome.task_version, version(task_version));

    // The effective approver now prefers the override.
    assert_eq!(
        db.describe_stage(stage.id)
            .expect("stage show")
            .effective_approver,
        "reviewer"
    );
    let task_record = db.describe_task(task.id).expect("task").task;
    assert_eq!(
        roles::effective_approver(
            overridden.approver.as_deref(),
            task_record.default_approver.as_deref(),
            &task_record.owner
        ),
        "reviewer"
    );

    // Repeating the same override is a no-op receipt, not a bump.
    let outcome = db
        .set_stage_approver(&approver_request("a-2", stage.id, 2, Some("reviewer")))
        .expect("no-op");
    assert!(!outcome.applied);
    assert_eq!(outcome.stage.as_ref().expect("stage").version, version(2));

    // Clearing falls back to the task default, then the owner.
    let outcome = db
        .set_stage_approver(&approver_request("a-3", stage.id, 2, None))
        .expect("clear applies");
    assert!(outcome.applied);
    let cleared = outcome.stage.expect("stage");
    assert_eq!(cleared.approver, None);
    assert_eq!(cleared.version, version(3));
    assert_eq!(cleared.definition_revision, version(1));
    assert_eq!(
        roles::effective_approver(
            cleared.approver.as_deref(),
            None,
            &db.describe_task(task.id).expect("task").task.owner
        ),
        "owner-1"
    );
    assert_eq!(
        db.describe_stage(stage.id)
            .expect("stage show")
            .effective_approver,
        "owner-1"
    );

    // A task default approver is the second step of the resolution.
    db.set_task_approver(&olorin::models::SetTaskApproverRequest {
        idempotency_key: IdempotencyKey::parse("ta-1").expect("valid key"),
        actor: actor("owner-1"),
        task_id: task.id,
        approver: Some("task-approver".to_owned()),
        expected_version: version(2),
    })
    .expect("task default approver");
    assert_eq!(
        db.describe_stage(stage.id)
            .expect("stage show")
            .effective_approver,
        "task-approver"
    );

    // A no-op still requires a current stage version.
    let outcome = db
        .set_stage_approver(&approver_request("a-4", stage.id, 3, None))
        .expect("second no-op");
    assert!(!outcome.applied);
    let error = db
        .set_stage_approver(&approver_request("a-stale", stage.id, 1, None))
        .expect_err("stale");
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["current_version"], json!(3));

    assert_eq!(receipt_count(&db_path, "stage.approver.set"), 4);
}

#[test]
fn stage_edits_belong_to_the_owner_or_an_editor_but_the_override_only_to_the_owner() {
    let scratch = Scratch::new("approver-rights");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let stage = add_stage(&mut db, task.id, "s-1", "Review", 1);

    db.set_stage_approver(&approver_request("a-1", stage.id, 1, Some("reviewer")))
        .expect("owner sets the override");

    let mut request = approver_request("a-reviewer", stage.id, 2, Some("reviewer"));
    request.actor = actor("reviewer");
    let error = db
        .set_stage_approver(&request)
        .expect_err("the approver may not edit");
    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(
        error.details()["reason"],
        json!(roles::REASON_ACTOR_NOT_OWNER)
    );

    let mut request = edit_stage_request("e-reviewer", stage.id, 2);
    request.title = Some("Reviewer edit".to_owned());
    request.actor = actor("reviewer");
    let error = db
        .edit_stage(&request)
        .expect_err("the approver may not edit definitions");
    assert_eq!(
        error.details()["reason"],
        json!(roles::REASON_ACTOR_NOT_OWNER_OR_EDITOR)
    );

    // The override is role metadata, so an editor is refused even though the
    // same editor may edit the stage's definition.
    db.set_task_editors(&olorin::models::SetTaskEditorsRequest {
        idempotency_key: IdempotencyKey::parse("e-1").expect("valid key"),
        actor: actor("owner-1"),
        task_id: task.id,
        add: vec!["editor-1".to_owned()],
        remove: Vec::new(),
        expected_version: version(2),
    })
    .expect("editor is added");
    let mut request = approver_request("a-editor", stage.id, 2, Some("second"));
    request.actor = actor("editor-1");
    let error = db
        .set_stage_approver(&request)
        .expect_err("an editor may not set the override");
    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(
        error.details()["reason"],
        json!(roles::REASON_ACTOR_NOT_OWNER)
    );

    let mut request = edit_stage_request("e-editor", stage.id, 2);
    request.title = Some("Editor definition edit".to_owned());
    request.actor = actor("editor-1");
    let outcome = db
        .edit_stage(&request)
        .expect("the same editor may edit the definition");
    assert!(outcome.applied);

    // The owner sets the override normally (the editor's definition edit moved
    // the stage to version 3).
    let outcome = db
        .set_stage_approver(&approver_request("a-owner", stage.id, 3, Some("second")))
        .expect("the owner sets the override");
    assert!(outcome.applied);
}

// ---------------------------------------------------------------------------
// stage remove
// ---------------------------------------------------------------------------

#[test]
fn stage_removal_refuses_while_edges_are_incident_in_either_direction() {
    let scratch = Scratch::new("remove-edges");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let target = add_stage(&mut db, task.id, "s-1", "Target", 1);
    let predecessor = fixed_stage(1);
    let dependent = fixed_stage(2);
    insert_fixture_stage(&db_path, task.id, predecessor, "Predecessor", 10);
    insert_fixture_stage(&db_path, task.id, dependent, "Dependent", 11);
    insert_fixture_edge(&db_path, task.id, target.id, predecessor, 12);
    insert_fixture_edge(&db_path, task.id, dependent, target.id, 13);
    let task_version = stored_task_version(&db_path, task.id);

    let error = db
        .remove_stage(&remove_stage_request("r-1", target.id, task_version, 1))
        .expect_err("incident edges block removal");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["reason"], json!("stage_has_dependencies"));
    assert_eq!(
        error.details()["dependent_stage_ids"],
        json!([dependent.to_string()])
    );
    assert_eq!(
        error.details()["predecessor_stage_ids"],
        json!([predecessor.to_string()])
    );
    assert_eq!(count(&db_path, "stages"), 3, "nothing was deleted");
    assert_eq!(
        count(&db_path, "stage_dependencies"),
        2,
        "no edge was edited"
    );
    assert_eq!(stored_task_version(&db_path, task.id), task_version);

    // The version checks run before the domain check.
    let error = db
        .remove_stage(&remove_stage_request("r-stale-task", target.id, 99, 1))
        .expect_err("stale task version");
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["entity"], json!("task"));
    assert_eq!(error.details()["current_version"], json!(task_version));

    let error = db
        .remove_stage(&remove_stage_request(
            "r-stale-stage",
            target.id,
            task_version,
            9,
        ))
        .expect_err("stale stage version");
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["entity"], json!("stage"));
    assert_eq!(error.details()["current_version"], json!(1));

    // Authorization comes before the version and the edge listing.
    let mut request = remove_stage_request("r-reader", target.id, 99, 9);
    request.actor = actor("intruder");
    let error = db.remove_stage(&request).expect_err("reader");
    assert_eq!(
        error.details()["reason"],
        json!(roles::REASON_ACTOR_NOT_OWNER_OR_EDITOR)
    );

    // Once the caller detaches both edges, removal succeeds and advances the
    // task version, leaving no edge behind.
    delete_fixture_edges(&db_path, task.id);
    let outcome = db
        .remove_stage(&remove_stage_request("r-2", target.id, task_version, 1))
        .expect("removal applies");
    assert!(outcome.applied);
    assert_eq!(outcome.stage, None);
    assert_eq!(outcome.task_version, version(task_version + 1));
    assert_eq!(stored_task_version(&db_path, task.id), task_version + 1);
    assert_eq!(count(&db_path, "stages"), 2);
    assert_eq!(count(&db_path, "stage_dependencies"), 0);

    let error = db.describe_stage(target.id).expect_err("stage is gone");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["reason"], json!("unknown_stage"));
}

// ---------------------------------------------------------------------------
// stage show
// ---------------------------------------------------------------------------

#[test]
fn stage_show_returns_the_stage_and_its_incident_edges_in_order() {
    let scratch = Scratch::new("show");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db);
    let target = add_stage(&mut db, task.id, "s-1", "Target", 1);
    let low = fixed_stage(1);
    let high = fixed_stage(9);
    insert_fixture_stage(&db_path, task.id, low, "Low", 10);
    insert_fixture_stage(&db_path, task.id, high, "High", 11);
    // Two incoming edges (both predecessors) and one outgoing edge.
    insert_fixture_edge(&db_path, task.id, target.id, high, 12);
    insert_fixture_edge(&db_path, task.id, target.id, low, 13);
    insert_fixture_edge(&db_path, task.id, high, target.id, 14);

    let detail = db.describe_stage(target.id).expect("stage show");
    assert_eq!(detail.stage, target);
    assert_eq!(
        detail.effective_approver, "owner-1",
        "no override and no task default resolves to the owner"
    );
    let edges: Vec<(String, String)> = detail
        .dependencies
        .iter()
        .map(|edge| {
            (
                edge.stage_id.to_string(),
                edge.depends_on_stage_id.to_string(),
            )
        })
        .collect();
    assert_eq!(
        edges,
        vec![
            (target.id.to_string(), low.to_string()),
            (target.id.to_string(), high.to_string()),
            (high.to_string(), target.id.to_string()),
        ],
        "edges are ordered by both canonical stage ids"
    );

    // A stage with no edges prints an empty list; it is not invented data.
    let lone = add_stage(&mut db, task.id, "s-2", "Lone", 2);
    let detail = db.describe_stage(lone.id).expect("lone stage");
    assert!(detail.dependencies.is_empty());
}

// ---------------------------------------------------------------------------
// task create --simple
// ---------------------------------------------------------------------------

#[test]
fn a_simple_task_creates_exactly_one_required_stage_in_the_same_commit() {
    let scratch = Scratch::new("simple");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let work_item = create_work(&mut db, "w-1");

    let outcome = db
        .create_task(&CreateTaskRequest {
            idempotency_key: IdempotencyKey::parse("t-simple").expect("valid key"),
            actor: actor("owner-1"),
            work_item_id: work_item,
            title: "Simple task".to_owned(),
            description: Some("one stage".to_owned()),
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .expect("simple task is created");

    assert!(!outcome.replayed);
    assert_eq!(outcome.task.version, Version::INITIAL);
    assert_eq!(outcome.stages.len(), 1);
    let stage = &outcome.stages[0];
    assert_eq!(stage.task_id, outcome.task.id);
    assert_eq!(stage.title, outcome.task.title);
    assert_eq!(stage.description, outcome.task.description);
    assert!(stage.required, "the implicit stage is required");
    assert_eq!(stage.approver, None);
    assert_eq!(stage.version, Version::INITIAL);
    assert_eq!(stage.definition_revision, Version::INITIAL);
    assert_eq!(
        stage.created_at_ms, outcome.task.created_at_ms,
        "one transaction, one timestamp"
    );

    assert_eq!(count(&db_path, "tasks"), 1);
    assert_eq!(count(&db_path, "stages"), 1);
    assert_eq!(count(&db_path, "stage_dependencies"), 0);
    assert_eq!(count(&db_path, "task_editors"), 0);
    assert_eq!(receipt_count(&db_path, "task.create"), 1);

    // The effective approver falls back to the owner; nothing is accepted.
    let task = db.describe_task(outcome.task.id).expect("task").task;
    assert_eq!(
        roles::effective_approver(
            stage.approver.as_deref(),
            task.default_approver.as_deref(),
            &task.owner
        ),
        "owner-1"
    );
    assert_eq!(
        db.describe_task(task.id).expect("task").stages,
        vec![stage.clone()]
    );

    // The wire JSON carries the stage list; a replay returns the same bytes.
    let value = serde_json::to_value(&outcome).expect("serializable");
    assert_eq!(value["stages"].as_array().expect("stages").len(), 1);
    let replay = db
        .create_task(&CreateTaskRequest {
            idempotency_key: IdempotencyKey::parse("t-simple").expect("valid key"),
            actor: actor("owner-1"),
            work_item_id: work_item,
            title: "Simple task".to_owned(),
            description: Some("one stage".to_owned()),
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .expect("replay");
    assert!(replay.replayed);
    assert_eq!(
        serde_json::to_vec(&replay).expect("serializable"),
        serde_json::to_vec(&outcome).expect("serializable")
    );
    assert_eq!(count(&db_path, "tasks"), 1, "replay writes no row");
}

#[test]
fn a_normal_task_keeps_its_shipped_receipt_bytes_and_json() {
    let scratch = Scratch::new("normal-bytes");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let work_item = create_work(&mut db, "w-1");

    let outcome = db
        .create_task(&CreateTaskRequest {
            idempotency_key: IdempotencyKey::parse("t-normal").expect("valid key"),
            actor: actor("owner-1"),
            work_item_id: work_item,
            title: "Task title".to_owned(),
            description: None,
            default_approver: None,
            simple: false,
            policy_snapshot: None,
        })
        .expect("normal task is created");

    // Canonical request bytes are exactly the pre-slice bytes: no `simple` key.
    let expected_request = format!(
        concat!(
            r#"{{"operation":"task.create","actor":{{"actor":"owner-1","session":null,"harness":null}},"#,
            r#""work_item_id":"{work}","title":"Task title","description":null}}"#
        ),
        work = work_item
    );
    // Response JSON is exactly the pre-slice shape: no `stages` key.
    let expected_response = format!(
        concat!(
            r#"{{"task":{{"id":"{task}","work_item_id":"{work}","title":"Task title","#,
            r#""description":null,"owner":"owner-1","default_approver":null,"editors":[],"#,
            r#""version":1,"created_at_ms":{at}}}}}"#
        ),
        task = outcome.task.id,
        work = work_item,
        at = outcome.task.created_at_ms.unix_millis()
    );
    let (request_bytes, response_bytes) = stored_receipt(&db_path, "t-normal");
    assert_eq!(
        String::from_utf8(request_bytes).expect("utf-8"),
        expected_request
    );
    assert_eq!(
        String::from_utf8(response_bytes).expect("utf-8"),
        expected_response
    );
    assert!(
        !serde_json::to_value(&outcome)
            .expect("serializable")
            .as_object()
            .expect("object")
            .contains_key("stages")
    );
}

#[test]
fn a_receipt_written_before_this_slice_replays_byte_for_byte() {
    let scratch = Scratch::new("old-receipt");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    // The exact bytes the task slice stored at 4f9f7bf, written by hand into an
    // otherwise empty database: the work item and task rows do not exist, just
    // as they would not need to for a replay.
    let work_item = WorkItemId::generate();
    let task = TaskId::generate();
    let request_bytes = format!(
        concat!(
            r#"{{"operation":"task.create","actor":{{"actor":"owner-1","session":null,"harness":null}},"#,
            r#""work_item_id":"{work}","title":"Old task","description":null}}"#
        ),
        work = work_item
    );
    let response_bytes = format!(
        concat!(
            r#"{{"task":{{"id":"{task}","work_item_id":"{work}","title":"Old task","#,
            r#""description":null,"owner":"owner-1","default_approver":null,"editors":[],"#,
            r#""version":1,"created_at_ms":1794974739391}}}}"#
        ),
        task = task,
        work = work_item
    );
    raw(&db_path)
        .execute(
            "INSERT INTO idempotency_keys (key, operation, request_bytes, response_json, \
             created_at_ms) VALUES (?1, 'task.create', ?2, ?3, 1)",
            rusqlite::params!["t-old", request_bytes.as_bytes(), response_bytes.as_bytes()],
        )
        .expect("old receipt");

    let outcome = db
        .create_task(&CreateTaskRequest {
            idempotency_key: IdempotencyKey::parse("t-old").expect("valid key"),
            actor: actor("owner-1"),
            work_item_id: work_item,
            title: "Old task".to_owned(),
            description: None,
            default_approver: None,
            simple: false,
            policy_snapshot: None,
        })
        .expect("old receipt replays");

    assert!(outcome.replayed);
    assert_eq!(outcome.task.id, task);
    assert_eq!(
        serde_json::to_vec(&outcome).expect("serializable"),
        response_bytes.as_bytes(),
        "replay must reproduce the stored bytes, without a stages key"
    );
    assert_eq!(count(&db_path, "tasks"), 0);
    assert_eq!(count(&db_path, "stages"), 0);
    assert_eq!(count(&db_path, "idempotency_keys"), 1);
}

#[test]
fn simple_and_normal_intents_never_share_an_idempotency_key() {
    let scratch = Scratch::new("simple-toggle");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let work_item = create_work(&mut db, "w-1");

    let normal = CreateTaskRequest {
        idempotency_key: IdempotencyKey::parse("shared").expect("valid key"),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: "Task".to_owned(),
        description: None,
        default_approver: None,
        simple: false,
        policy_snapshot: None,
    };
    db.create_task(&normal).expect("normal task");

    let mut toggled = normal.clone();
    toggled.simple = true;
    let error = db
        .create_task(&toggled)
        .expect_err("normal receipt does not satisfy the simple intent");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["stored_operation"], json!("task.create"));

    // The reverse direction is a conflict too.
    let mut simple = CreateTaskRequest {
        idempotency_key: IdempotencyKey::parse("shared-simple").expect("valid key"),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: "Task two".to_owned(),
        description: None,
        default_approver: None,
        simple: true,
        policy_snapshot: None,
    };
    db.create_task(&simple).expect("simple task");
    simple.simple = false;
    let error = db
        .create_task(&simple)
        .expect_err("simple receipt does not satisfy the normal intent");
    assert_eq!(error.code(), ErrorCode::Conflict);

    assert_eq!(count(&db_path, "tasks"), 2);
    assert_eq!(count(&db_path, "stages"), 1);
    assert_eq!(count(&db_path, "idempotency_keys"), 3, "w-1 plus two tasks");
}

#[test]
fn a_failing_stage_insert_rolls_back_the_task_the_stage_and_the_receipt() {
    let scratch = Scratch::new("simple-rollback");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let work_item = create_work(&mut db, "w-1");
    assert_eq!(count(&db_path, "idempotency_keys"), 1);

    // Inject a failure after the task row has been written.
    raw(&db_path)
        .execute(
            "CREATE TRIGGER fail_implicit_stage BEFORE INSERT ON stages \
             BEGIN SELECT RAISE(ABORT, 'injected stage failure'); END",
            [],
        )
        .expect("failing trigger");

    let request = CreateTaskRequest {
        idempotency_key: IdempotencyKey::parse("t-fail").expect("valid key"),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: "Rolled back".to_owned(),
        description: None,
        default_approver: None,
        simple: true,
        policy_snapshot: None,
    };
    let error = db
        .create_task(&request)
        .expect_err("the injected stage failure aborts the transaction");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(error.exit_code(), 6);

    assert_eq!(count(&db_path, "tasks"), 0, "no partial task");
    assert_eq!(count(&db_path, "stages"), 0, "no partial stage");
    assert_eq!(count(&db_path, "idempotency_keys"), 1, "no success receipt");
    assert_eq!(
        count(&db_path, "work_items"),
        1,
        "the work item is untouched"
    );

    // Removing the injected failure lets the same intent succeed cleanly.
    raw(&db_path)
        .execute("DROP TRIGGER fail_implicit_stage", [])
        .expect("drop trigger");
    let outcome = db
        .create_task(&CreateTaskRequest {
            idempotency_key: IdempotencyKey::parse("t-fail-retry").expect("valid key"),
            ..request
        })
        .expect("retry succeeds");
    assert_eq!(outcome.stages.len(), 1);
    assert_eq!(count(&db_path, "tasks"), 1);
    assert_eq!(count(&db_path, "stages"), 1);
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
            "olorin-cli-stage-{label}-{}-{nanos}",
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

    fn db_path(&self) -> PathBuf {
        self.state_dir().join("olorin").join("olorin.sqlite3")
    }

    fn run(&self, args: &[&str]) -> Run {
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
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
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

/// One work item and one task, created through the binary.
fn seeded_task(sandbox: &Sandbox) -> (String, String) {
    let db = sandbox.db_path();
    let work = sandbox.run(&[
        "work",
        "create",
        "--idempotency-key",
        "w-1",
        "--actor",
        "owner-1",
        "--title",
        "Ship stages",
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
        "Stage task",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(task.exit, 0, "{}", task.stdout);
    let task_id = task.json()["result"]["task"]["id"]
        .as_str()
        .expect("task id")
        .to_owned();
    (task_id, work_id)
}

fn add_stage_cli<'a>(sandbox: &Sandbox, db: &Path, task: &'a str, key: &'a str) -> Value {
    let added = sandbox.run(&[
        "stage",
        "add",
        "--task",
        task,
        "--title",
        "Implement",
        "--description",
        "the real work",
        "--required",
        "--expected-task-version",
        "1",
        "--idempotency-key",
        key,
        "--actor",
        "owner-1",
        "--db-path",
        text(db),
    ]);
    assert_eq!(added.exit, 0, "{}", added.stdout);
    added.json()
}

#[test]
fn the_binary_adds_shows_edits_sets_the_approver_and_removes_stages() {
    let sandbox = Sandbox::new("end-to-end");
    let db = sandbox.db_path();
    let (task_id, _) = seeded_task(&sandbox);

    let document = add_stage_cli(&sandbox, &db, &task_id, "s-1");
    assert_eq!(document["command"], json!("stage.add"));
    assert_eq!(document["result"]["task_version"], json!(2));
    assert_eq!(document["result"]["applied"], json!(true));
    let stage_id = document["result"]["stage"]["id"]
        .as_str()
        .expect("stage id")
        .to_owned();
    assert_eq!(document["result"]["stage"]["required"], json!(true));
    assert_eq!(document["result"]["stage"]["version"], json!(1));
    assert_eq!(document["result"]["stage"]["definition_revision"], json!(1));
    assert_eq!(document["result"]["stage"]["approver"], Value::Null);

    // task show reports the stage row.
    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    assert_eq!(shown.json()["result"]["stages"][0]["id"], json!(stage_id));

    // stage show: the stage and an empty incident-edge list.
    let shown = sandbox.run(&["stage", "show", &stage_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    let document = shown.json();
    assert_eq!(document["command"], json!("stage.show"));
    assert_eq!(document["result"]["stage"]["id"], json!(stage_id));
    assert_eq!(document["result"]["dependencies"], json!([]));
    assert_eq!(document["result"]["effective_approver"], json!("owner-1"));

    // stage edit is local: title and required change, task_version stays 2.
    let edited = sandbox.run(&[
        "stage",
        "edit",
        &stage_id,
        "--expected-stage-version",
        "1",
        "--title",
        "Implement, renamed",
        "--clear-description",
        "--optional",
        "--idempotency-key",
        "e-1",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(edited.exit, 0, "{}", edited.stdout);
    let document = edited.json();
    assert_eq!(document["command"], json!("stage.edit"));
    assert_eq!(
        document["result"]["stage"]["title"],
        json!("Implement, renamed")
    );
    assert_eq!(document["result"]["stage"]["description"], Value::Null);
    assert_eq!(document["result"]["stage"]["required"], json!(false));
    assert_eq!(document["result"]["stage"]["version"], json!(2));
    assert_eq!(document["result"]["stage"]["definition_revision"], json!(2));
    assert_eq!(document["result"]["task_version"], json!(2));

    // Approver override bumps the stage version, not the definition revision.
    let approver = sandbox.run(&[
        "stage",
        "approver",
        "set",
        &stage_id,
        "--expected-stage-version",
        "2",
        "--approver",
        "reviewer",
        "--idempotency-key",
        "a-1",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(approver.exit, 0, "{}", approver.stdout);
    let document = approver.json();
    assert_eq!(document["command"], json!("stage.approver.set"));
    assert_eq!(document["result"]["stage"]["approver"], json!("reviewer"));
    assert_eq!(document["result"]["stage"]["version"], json!(3));
    assert_eq!(document["result"]["stage"]["definition_revision"], json!(2));
    let shown = sandbox.run(&["stage", "show", &stage_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    assert_eq!(
        shown.json()["result"]["effective_approver"],
        json!("reviewer")
    );

    // Removal with the current versions succeeds and leaves no stage behind.
    let removed = sandbox.run(&[
        "stage",
        "remove",
        &stage_id,
        "--expected-task-version",
        "2",
        "--expected-stage-version",
        "3",
        "--idempotency-key",
        "r-1",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(removed.exit, 0, "{}", removed.stdout);
    let document = removed.json();
    assert_eq!(document["command"], json!("stage.remove"));
    assert_eq!(document["result"]["stage"], Value::Null);
    assert_eq!(document["result"]["task_version"], json!(3));

    let gone = sandbox.run(&["stage", "show", &stage_id, "--db-path", text(&db)]);
    assert_eq!(gone.exit, 3, "{}", gone.stdout);
    assert_eq!(
        gone.json()["error"]["details"]["reason"],
        json!("unknown_stage")
    );
}

#[test]
fn stage_flags_and_versions_use_frozen_usage_and_conflict_exit_codes() {
    let sandbox = Sandbox::new("flags");
    let db = sandbox.db_path();
    let (task_id, _) = seeded_task(&sandbox);

    // stage add without --required/--optional is usage, not a default.
    let missing = sandbox.run(&[
        "stage",
        "add",
        "--task",
        &task_id,
        "--title",
        "No flag",
        "--expected-task-version",
        "1",
        "--idempotency-key",
        "s-missing-flag",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(missing.exit, 2, "{}", missing.stdout);
    assert_eq!(missing.json()["error"]["code"], json!("usage"));

    let both = sandbox.run(&[
        "stage",
        "add",
        "--task",
        &task_id,
        "--title",
        "Both flags",
        "--required",
        "--optional",
        "--expected-task-version",
        "1",
        "--idempotency-key",
        "s-both",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(both.exit, 2, "{}", both.stdout);

    // A stale task version is a conflict that reports the current one.
    let stale = sandbox.run(&[
        "stage",
        "add",
        "--task",
        &task_id,
        "--title",
        "Stale",
        "--required",
        "--expected-task-version",
        "9",
        "--idempotency-key",
        "s-stale",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(stale.exit, 4, "{}", stale.stdout);
    assert_eq!(
        stale.json()["error"]["details"]["reason"],
        json!("stale_version")
    );
    assert_eq!(
        stale.json()["error"]["details"]["current_version"],
        json!(1)
    );

    // A reader is refused with the stable role reason.
    let reader = sandbox.run(&[
        "stage",
        "add",
        "--task",
        &task_id,
        "--title",
        "Reader",
        "--required",
        "--expected-task-version",
        "1",
        "--idempotency-key",
        "s-reader",
        "--actor",
        "intruder",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(reader.exit, 5, "{}", reader.stdout);
    assert_eq!(
        reader.json()["error"]["details"]["reason"],
        json!("actor_not_owner_or_editor")
    );

    let document = add_stage_cli(&sandbox, &db, &task_id, "s-1");
    let stage_id = document["result"]["stage"]["id"]
        .as_str()
        .expect("stage id")
        .to_owned();

    // Description + clear-description is a usage error.
    let contradictory = sandbox.run(&[
        "stage",
        "edit",
        &stage_id,
        "--expected-stage-version",
        "1",
        "--description",
        "text",
        "--clear-description",
        "--idempotency-key",
        "e-shape",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(contradictory.exit, 2, "{}", contradictory.stdout);

    // The approver verb requires one of its two flags.
    let silent = sandbox.run(&[
        "stage",
        "approver",
        "set",
        &stage_id,
        "--expected-stage-version",
        "1",
        "--idempotency-key",
        "a-silent",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(silent.exit, 2, "{}", silent.stdout);

    // A stage id with a bad prefix is usage, never not_found.
    let bad_id = sandbox.run(&[
        "stage",
        "show",
        "task_00000000-0000-7000-8000-000000000000",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(bad_id.exit, 2, "{}", bad_id.stdout);
}

#[test]
fn stage_removal_lists_incident_edges_until_they_are_detached() {
    let sandbox = Sandbox::new("remove-edges");
    let db = sandbox.db_path();
    let (task_id, _) = seeded_task(&sandbox);
    let added = add_stage_cli(&sandbox, &db, &task_id, "s-1");
    let stage_id = added["result"]["stage"]["id"]
        .as_str()
        .expect("stage id")
        .to_owned();
    let task = TaskId::parse(&task_id).expect("task id");
    let stage = StageId::parse(&stage_id).expect("stage id");
    let predecessor = fixed_stage(1);
    let dependent = fixed_stage(2);
    insert_fixture_stage(&db, task, predecessor, "Predecessor", 1);
    insert_fixture_stage(&db, task, dependent, "Dependent", 2);
    insert_fixture_edge(&db, task, stage, predecessor, 3);
    insert_fixture_edge(&db, task, dependent, stage, 4);

    let refused = sandbox.run(&[
        "stage",
        "remove",
        &stage_id,
        "--expected-task-version",
        "2",
        "--expected-stage-version",
        "1",
        "--idempotency-key",
        "r-blocked",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(refused.exit, 4, "{}", refused.stdout);
    let details = &refused.json()["error"]["details"];
    assert_eq!(details["reason"], json!("stage_has_dependencies"));
    assert_eq!(
        details["dependent_stage_ids"],
        json!([dependent.to_string()])
    );
    assert_eq!(
        details["predecessor_stage_ids"],
        json!([predecessor.to_string()])
    );

    delete_fixture_edges(&db, task);
    let removed = sandbox.run(&[
        "stage",
        "remove",
        &stage_id,
        "--expected-task-version",
        "2",
        "--expected-stage-version",
        "1",
        "--idempotency-key",
        "r-detached",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(removed.exit, 0, "{}", removed.stdout);
    assert_eq!(removed.json()["result"]["task_version"], json!(3));
}

#[test]
fn the_binary_creates_simple_tasks_and_replays_exactly() {
    let sandbox = Sandbox::new("simple");
    let db = sandbox.db_path();
    let (_, work_id) = seeded_task(&sandbox);

    // The normal form has no `stages` key at all.
    let normal = sandbox.run(&[
        "task",
        "create",
        "--idempotency-key",
        "t-normal",
        "--actor",
        "owner-1",
        "--work",
        &work_id,
        "--title",
        "Normal",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(normal.exit, 0, "{}", normal.stdout);
    assert!(
        !normal.json()["result"]
            .as_object()
            .expect("result object")
            .contains_key("stages")
    );

    let simple_args = [
        "task",
        "create",
        "--idempotency-key",
        "t-simple",
        "--actor",
        "owner-1",
        "--work",
        &work_id,
        "--title",
        "Simple",
        "--description",
        "one implicit stage",
        "--simple",
        "--db-path",
        text(&db),
    ];
    let first = sandbox.run(&simple_args);
    assert_eq!(first.exit, 0, "{}", first.stdout);
    let document = first.json();
    assert_eq!(document["command"], json!("task.create"));
    assert_eq!(document["result"]["task"]["version"], json!(1));
    let stages = document["result"]["stages"]
        .as_array()
        .expect("simple result carries stages");
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0]["title"], json!("Simple"));
    assert_eq!(stages[0]["description"], json!("one implicit stage"));
    assert_eq!(stages[0]["required"], json!(true));
    assert_eq!(stages[0]["approver"], Value::Null);
    assert_eq!(stages[0]["version"], json!(1));
    assert_eq!(stages[0]["definition_revision"], json!(1));
    assert_eq!(
        stages[0]["created_at_ms"],
        document["result"]["task"]["created_at_ms"]
    );

    // Exact replay: same command, same document, no new rows.
    let second = sandbox.run(&simple_args);
    assert_eq!(second.exit, 0, "{}", second.stdout);
    assert_eq!(second.stdout, first.stdout);
    assert_eq!(count(&db, "stages"), 1);
    assert_eq!(count(&db, "tasks"), 3, "seeded + normal + simple");

    // Toggling the intent reuses a key with different bytes: conflict.
    let toggled = sandbox.run(&[
        "task",
        "create",
        "--idempotency-key",
        "t-simple",
        "--actor",
        "owner-1",
        "--work",
        &work_id,
        "--title",
        "Simple",
        "--description",
        "one implicit stage",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(toggled.exit, 4, "{}", toggled.stdout);
    assert_eq!(toggled.json()["error"]["code"], json!("conflict"));

    // task show reports the implicit stage it created.
    let task_id = document["result"]["task"]["id"].as_str().expect("task id");
    let shown = sandbox.run(&["task", "show", task_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    assert_eq!(shown.json()["result"]["stages"][0]["required"], json!(true));
}
