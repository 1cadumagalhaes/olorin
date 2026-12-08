//! Phase 2 task model — slice 2 tests.
//!
//! Two concerns, because they are one commit's promise:
//!
//! 1. storage: `task create` (normal form), `task show`, `task editors set` and
//!    `task approver set` against a real SQLite database — version boundaries,
//!    owner-only role management, no-op semantics, replay/stale ordering, and a
//!    `task show` that reports the stage and edge rows that really exist;
//! 2. the assembled binary: the installed `task` verbs, one JSON document,
//!    frozen exit codes, and the absence of the verbs that belong to later
//!    slices (`--simple`, `task edit`).
//!
//! Fixtures write stage and edge rows directly with SQL. That is deliberate:
//! the v2 DDL is published and frozen, stage/DAG mutations belong to later
//! slices, and `task show` must be proven against rows it did not write. Nothing
//! here mutates a real state database: every case owns a temporary directory.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command as Process;

use olorin::error::ErrorCode;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{StageId, TaskId, WorkItemId};
use olorin::models::{
    ActorMetadata, CreateTaskRequest, CreateWorkItemRequest, SetTaskApproverRequest,
    SetTaskEditorsRequest, TaskRecord, validate_actor,
};
use olorin::roles::{self, TaskRole};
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
            "olorin-phase2-task-{label}-{}-{nanos}",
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

fn stored_version(db_path: &Path, table: &str, column: &str, id: &[u8; 16]) -> i64 {
    raw(db_path)
        .query_row(
            &format!("SELECT version FROM {table} WHERE {column} = ?1"),
            rusqlite::params![id.to_vec()],
            |row| row.get(0),
        )
        .expect("stored version")
}

/// Deterministic stage id: bytes are the canonical text order the contract
/// promises, so ordering assertions are not incidental.
fn fixed_stage(index: u8) -> StageId {
    let mut bytes = [0u8; 16];
    bytes[0] = index;
    bytes[15] = 0x11;
    StageId::from_uuid(uuid::Uuid::from_bytes(bytes))
}

/// Insert one stage row for a task: the published v2 columns, nothing invented.
fn insert_stage(
    db_path: &Path,
    task: TaskId,
    stage: StageId,
    title: &str,
    required: bool,
    created_at_ms: i64,
) {
    raw(db_path)
        .execute(
            "INSERT INTO stages (id, task_id, title, description, required, approver_actor, \
             definition_revision, version, created_at_ms, created_by_actor, \
             created_by_session, created_by_harness) \
             VALUES (?1, ?2, ?3, NULL, ?4, NULL, 1, 1, ?5, 'fixture', NULL, NULL)",
            rusqlite::params![
                stage.to_blob().to_vec(),
                task.to_blob().to_vec(),
                title,
                i64::from(required),
                created_at_ms
            ],
        )
        .expect("fixture stage");
}

fn insert_edge(db_path: &Path, task: TaskId, stage: StageId, depends_on: StageId, at: i64) {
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

// ---------------------------------------------------------------------------
// Public-API request builders
// ---------------------------------------------------------------------------

fn actor(name: &str) -> ActorMetadata {
    ActorMetadata::parse(name, None, None).expect("valid actor")
}

fn create_work(db: &mut Database, key: &str, title: &str) -> WorkItemId {
    db.create_work_item(&CreateWorkItemRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("agent-1"),
        title: title.to_owned(),
        description: None,
        repository_ids: Vec::new(),
    })
    .expect("work item is created")
    .work_item
    .id
}

fn task_request(
    key: &str,
    work_item: WorkItemId,
    title: &str,
    description: Option<&str>,
) -> CreateTaskRequest {
    CreateTaskRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        work_item_id: work_item,
        title: title.to_owned(),
        description: description.map(str::to_owned),
        default_approver: None,
        simple: false,
        policy_snapshot: None,
    }
}

fn editors_request(
    key: &str,
    task: TaskId,
    expected: i64,
    add: &[&str],
    remove: &[&str],
) -> SetTaskEditorsRequest {
    SetTaskEditorsRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        task_id: task,
        add: add.iter().map(|value| (*value).to_owned()).collect(),
        remove: remove.iter().map(|value| (*value).to_owned()).collect(),
        expected_version: Version::new(expected).expect("positive version"),
    }
}

fn approver_request(
    key: &str,
    task: TaskId,
    expected: i64,
    approver: Option<&str>,
) -> SetTaskApproverRequest {
    SetTaskApproverRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: actor("owner-1"),
        task_id: task,
        approver: approver.map(str::to_owned),
        expected_version: Version::new(expected).expect("positive version"),
    }
}

/// One task under one work item, version 1, owner `owner-1`.
fn prepare(db: &mut Database, label: &str) -> TaskRecord {
    let work_item = create_work(db, &format!("work-{label}"), "Objective");
    db.create_task(&task_request(
        &format!("task-{label}"),
        work_item,
        "Task title",
        None,
    ))
    .expect("task is created")
    .task
}

fn stored_task(db_path: &Path, task: TaskId) -> TaskRecord {
    Database::open_read_only(db_path)
        .expect("read path opens")
        .describe_task(task)
        .expect("task exists")
        .task
}

// ---------------------------------------------------------------------------
// Task creation and query
// ---------------------------------------------------------------------------

#[test]
fn task_creation_makes_the_caller_the_owner_and_starts_at_version_one() {
    let scratch = Scratch::new("create");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let work_item = create_work(&mut db, "w-1", "Ship the task model");

    let outcome = db
        .create_task(&task_request(
            "t-1",
            work_item,
            "Write the task vertical",
            Some("description\nwith a newline"),
        ))
        .expect("task is created");

    assert!(!outcome.replayed);
    assert!(outcome.task.id.to_string().starts_with("task_"));
    assert_eq!(outcome.task.id.to_string().len(), "task_".len() + 36);
    assert_eq!(outcome.task.work_item_id, work_item);
    assert_eq!(outcome.task.title, "Write the task vertical");
    assert_eq!(
        outcome.task.description.as_deref(),
        Some("description\nwith a newline")
    );
    assert_eq!(outcome.task.owner, "owner-1");
    assert_eq!(
        outcome.task.default_approver, None,
        "no approver is invented"
    );
    assert_eq!(outcome.task.editors, Vec::<String>::new());
    assert_eq!(outcome.task.version, Version::INITIAL);

    // Nothing about execution, acceptance or a stage is created.
    assert_eq!(count(&db_path, "tasks"), 1);
    assert_eq!(count(&db_path, "task_editors"), 0);
    assert_eq!(count(&db_path, "stages"), 0);
    assert_eq!(count(&db_path, "stage_dependencies"), 0);
    assert_eq!(receipt_count(&db_path, "task.create"), 1);
    assert_eq!(count(&db_path, "work_items"), 1);

    let detail = db.describe_task(outcome.task.id).expect("describe");
    assert_eq!(detail.task, outcome.task);
    assert_eq!(detail.stages, Vec::new());
    assert_eq!(detail.dependencies, Vec::new());
    // The empty graph is real absence, not a suppressed read.
    assert_eq!(count(&db_path, "stages"), 0);

    // The default approver falls back to the owner at resolution time.
    assert_eq!(
        roles::effective_approver(
            None,
            detail.task.default_approver.as_deref(),
            &detail.task.owner
        ),
        "owner-1"
    );
    assert_eq!(
        roles::task_role("owner-1", &detail.task.owner, &detail.task.editors),
        TaskRole::Owner
    );
}

#[test]
fn a_task_requires_an_existing_work_item_and_writes_nothing_on_failure() {
    let scratch = Scratch::new("unknown-work");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    let unknown = WorkItemId::generate();
    let error = db
        .create_task(&task_request("t-unknown", unknown, "Orphan", None))
        .expect_err("an unknown work item is refused");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.exit_code(), 3);
    assert_eq!(error.details()["reason"], json!("unknown_work_item"));
    assert_eq!(error.details()["entity"], json!("work item"));
    assert_eq!(error.details()["id"], json!(unknown.to_string()));

    assert_eq!(count(&db_path, "tasks"), 0, "no partial task row");
    assert_eq!(count(&db_path, "idempotency_keys"), 0, "no receipt");
}

#[test]
fn task_text_is_validated_at_the_storage_boundary() {
    let scratch = Scratch::new("validation");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let work_item = create_work(&mut db, "w-1", "Objective");

    for (title, description) in [
        ("", None),
        (" leading", None),
        ("tab\there", None),
        ("ok", Some("")),
        ("ok", Some(" trailing ")),
        ("ok", Some("bell\u{7}")),
        ("ok", Some("carriage\rreturn")),
    ] {
        let error = db
            .create_task(&task_request("invalid", work_item, title, description))
            .expect_err("invalid text is refused");
        assert_eq!(error.code(), ErrorCode::Usage, "title={title:?}");
        assert_eq!(error.exit_code(), 2);
        assert!(error.details()["field"].is_string());
    }

    let long_title = "t".repeat(201);
    let error = db
        .create_task(&task_request("invalid", work_item, &long_title, None))
        .expect_err("overlong title is refused");
    assert_eq!(error.details()["field"], json!("title"));

    assert_eq!(count(&db_path, "tasks"), 0);
    assert_eq!(receipt_count(&db_path, "task.create"), 0);
}

#[test]
fn task_creation_replays_byte_identically_and_rejects_a_changed_payload() {
    let scratch = Scratch::new("replay");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let work_item = create_work(&mut db, "w-1", "Objective");

    let first = db
        .create_task(&task_request("same-key", work_item, "Title", Some("body")))
        .expect("created");
    let replay = db
        .create_task(&task_request("same-key", work_item, "Title", Some("body")))
        .expect("replayed");
    assert!(!first.replayed);
    assert!(replay.replayed);
    assert_eq!(first.task, replay.task);
    assert_eq!(
        serde_json::to_string(&first).expect("json"),
        serde_json::to_string(&replay).expect("json"),
        "a replay returns the original document"
    );
    assert_eq!(count(&db_path, "tasks"), 1);
    assert_eq!(receipt_count(&db_path, "task.create"), 1);

    let error = db
        .create_task(&task_request("same-key", work_item, "Title", None))
        .expect_err("a different payload conflicts");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["stored_operation"], json!("task.create"));
    assert_eq!(error.details()["requested_operation"], json!("task.create"));
    assert_eq!(count(&db_path, "tasks"), 1);

    // A key already used by another operation is a conflict in that direction
    // too: receipts are per operation, not per verb family.
    let second_work_item = create_work(&mut db, "shared-key", "Another objective");
    let error = db
        .create_task(&task_request("shared-key", second_work_item, "Title", None))
        .expect_err("the key belongs to work.create");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.details()["stored_operation"], json!("work.create"));
    assert_eq!(error.details()["requested_operation"], json!("task.create"));
    assert_eq!(count(&db_path, "tasks"), 1);
}

#[test]
fn task_show_reads_stages_and_edges_from_one_snapshot_in_contract_order() {
    let scratch = Scratch::new("show-graph");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    let first = prepare(&mut db, "alpha");
    let second = prepare(&mut db, "beta");
    drop(db);

    // Later stages with earlier timestamps prove the ordering rule is
    // (created_at_ms, id) and not insertion order.
    let late = fixed_stage(0x30);
    let early = fixed_stage(0x20);
    let middle = fixed_stage(0x10);
    insert_stage(&db_path, first.id, late, "third", true, 300);
    insert_stage(&db_path, first.id, early, "first", false, 100);
    insert_stage(&db_path, first.id, middle, "second", true, 200);
    insert_edge(&db_path, first.id, late, early, 300);
    insert_edge(&db_path, first.id, middle, early, 200);

    // Another task's graph must never leak into this task's detail.
    let foreign_root = fixed_stage(0x40);
    let foreign = fixed_stage(0x41);
    insert_stage(&db_path, second.id, foreign_root, "foreign root", false, 50);
    insert_stage(&db_path, second.id, foreign, "foreign", true, 60);
    insert_edge(&db_path, second.id, foreign, foreign_root, 65);

    let reader = Database::open_read_only(&db_path).expect("read path opens");
    let detail = reader.describe_task(first.id).expect("describe");

    assert_eq!(
        detail
            .stages
            .iter()
            .map(|stage| stage.title.as_str())
            .collect::<Vec<_>>(),
        vec!["first", "second", "third"],
        "stages are ordered by created_at_ms, then id"
    );
    assert_eq!(detail.stages[0].id, early);
    assert!(!detail.stages[0].required);
    assert!(detail.stages[1].required);
    assert_eq!(detail.stages[0].definition_revision, Version::INITIAL);
    assert_eq!(detail.stages[0].version, Version::INITIAL);
    assert_eq!(detail.stages[0].approver, None);
    assert_eq!(detail.stages[0].task_id, first.id);
    assert_eq!(
        detail.dependencies,
        vec![
            olorin::models::StageDependency {
                stage_id: middle,
                depends_on_stage_id: early,
                created_at_ms: olorin::time::Timestamp::from_unix_millis(200),
            },
            olorin::models::StageDependency {
                stage_id: late,
                depends_on_stage_id: early,
                created_at_ms: olorin::time::Timestamp::from_unix_millis(300),
            },
        ],
        "edges are ordered by both canonical stage ids"
    );

    let other = reader.describe_task(second.id).expect("describe");
    assert_eq!(other.stages.len(), 2);
    assert_eq!(other.dependencies.len(), 1);
    assert_eq!(other.dependencies[0].stage_id, foreign);
    assert_eq!(other.dependencies[0].depends_on_stage_id, foreign_root);

    // Reads never write: repeated reads are identical JSON and change nothing.
    let before = (
        count(&db_path, "stages"),
        count(&db_path, "stage_dependencies"),
        count(&db_path, "idempotency_keys"),
    );
    let snapshot_a =
        serde_json::to_string(&reader.describe_task(first.id).expect("describe")).expect("json");
    let snapshot_b =
        serde_json::to_string(&reader.describe_task(first.id).expect("describe")).expect("json");
    assert_eq!(snapshot_a, snapshot_b);
    assert_eq!(
        (
            count(&db_path, "stages"),
            count(&db_path, "stage_dependencies"),
            count(&db_path, "idempotency_keys"),
        ),
        before
    );

    let unknown = TaskId::generate();
    let error = reader.describe_task(unknown).expect_err("unknown task");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["entity"], json!("task"));
    assert_eq!(error.details()["id"], json!(unknown.to_string()));
    assert_eq!(error.exit_code(), 3);
}

#[test]
fn creation_requires_a_write_handle_and_describe_works_read_only() {
    let scratch = Scratch::new("handles");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db, "handles");
    drop(db);

    let mut reader = Database::open_read_only(&db_path).expect("read path opens");
    let error = reader
        .create_task(&task_request("readonly", task.work_item_id, "Title", None))
        .expect_err("a read-only handle cannot create");
    assert_eq!(error.code(), ErrorCode::Internal);
    let error = reader
        .set_task_editors(&editors_request("readonly", task.id, 1, &["alice"], &[]))
        .expect_err("a read-only handle cannot edit roles");
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(reader.describe_task(task.id).expect("describe").task, task);
    assert_eq!(count(&db_path, "tasks"), 1);
    assert_eq!(receipt_count(&db_path, "task.editors.set"), 0);
}

// ---------------------------------------------------------------------------
// Role metadata: authorization, no-ops, ordering
// ---------------------------------------------------------------------------

#[test]
fn only_the_owner_manages_roles_and_a_denial_reveals_no_version() {
    let scratch = Scratch::new("auth");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db, "auth");

    // The owner appoints an editor; the editor still cannot manage roles.
    let promoted = db
        .set_task_editors(&editors_request(
            "editors-1",
            task.id,
            1,
            &["editor-1"],
            &[],
        ))
        .expect("owner edits roles");
    assert!(promoted.applied);
    assert_eq!(promoted.task.editors, vec!["editor-1".to_owned()]);

    let mut as_editor = editors_request(
        "editors-2",
        task.id,
        promoted.task.version.get(),
        &["carol"],
        &[],
    );
    as_editor.actor = actor("editor-1");
    let error = db
        .set_task_editors(&as_editor)
        .expect_err("an editor cannot manage roles");
    assert_eq!(error.code(), ErrorCode::InvalidTransition);
    assert_eq!(error.exit_code(), 5);
    assert_eq!(error.details()["reason"], json!("actor_not_owner"));
    assert!(
        !error.details().contains_key("current_version"),
        "a denial must not leak the current version: {error:?}"
    );

    // A reader with a wrong expected version still learns only that it is not
    // the owner: authorization is checked before the version.
    let mut as_stranger = editors_request("editors-3", task.id, 99, &["carol"], &[]);
    as_stranger.actor = actor("stranger");
    let error = db
        .set_task_editors(&as_stranger)
        .expect_err("a reader cannot manage roles");
    assert_eq!(error.details()["reason"], json!("actor_not_owner"));
    assert!(!error.details().contains_key("expected_version"));
    assert!(!error.details().contains_key("current_version"));

    let mut approver_as_editor = approver_request(
        "approver-1",
        task.id,
        promoted.task.version.get(),
        Some("editor-1"),
    );
    approver_as_editor.actor = actor("editor-1");
    let error = db
        .set_task_approver(&approver_as_editor)
        .expect_err("an editor cannot set the approver");
    assert_eq!(error.details()["reason"], json!("actor_not_owner"));

    // Nothing changed and no receipt was written for the denied requests.
    let after = stored_task(&db_path, task.id);
    assert_eq!(after.version, promoted.task.version);
    assert_eq!(after.editors, vec!["editor-1".to_owned()]);
    assert_eq!(after.default_approver, None);
    assert_eq!(receipt_count(&db_path, "task.editors.set"), 1);
    assert_eq!(receipt_count(&db_path, "task.approver.set"), 0);
}

#[test]
fn editor_changes_are_ordered_versioned_and_noops_are_receipted() {
    let scratch = Scratch::new("editors");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db, "editors");

    // Order and duplicates carry no meaning; the stored list is sorted.
    let first = db
        .set_task_editors(&editors_request(
            "e-1",
            task.id,
            1,
            &["bob", "alice", "alice"],
            &[],
        ))
        .expect("editors are added");
    assert!(first.applied);
    assert_eq!(first.task.version.get(), 2);
    assert_eq!(
        first.task.editors,
        vec!["alice".to_owned(), "bob".to_owned()]
    );
    assert_eq!(
        stored_version(&db_path, "tasks", "id", &task.id.to_blob()),
        2
    );

    // The same effective set is a successful no-op: no version bump, but a
    // receipt for this distinct request.
    let before_noop_receipts = receipt_count(&db_path, "task.editors.set");
    let noop = db
        .set_task_editors(&editors_request("e-2", task.id, 2, &["bob"], &[]))
        .expect("adding an existing editor is a no-op");
    assert!(!noop.applied);
    assert_eq!(noop.task.version.get(), 2);
    assert_eq!(noop.task.editors, first.task.editors);
    assert_eq!(
        receipt_count(&db_path, "task.editors.set"),
        before_noop_receipts + 1
    );
    assert_eq!(
        stored_version(&db_path, "tasks", "id", &task.id.to_blob()),
        2
    );

    // Removing an absent actor is likewise a no-op, and it must not suppress a
    // productive addition in the same request.
    let productive = db
        .set_task_editors(&editors_request("e-3", task.id, 2, &["carol"], &["nobody"]))
        .expect("an unrelated no-op does not cancel a real change");
    assert!(productive.applied);
    assert_eq!(productive.task.version.get(), 3);
    assert_eq!(
        productive.task.editors,
        vec!["alice".to_owned(), "bob".to_owned(), "carol".to_owned()]
    );

    // The owner is never a stored editor: adding it changes nothing.
    let owner_noop = db
        .set_task_editors(&editors_request("e-4", task.id, 3, &["owner-1"], &[]))
        .expect("adding the owner is a no-op");
    assert!(!owner_noop.applied);
    assert_eq!(owner_noop.task.version.get(), 3);
    assert!(!owner_noop.task.editors.iter().any(|name| name == "owner-1"));

    // Removing an editor advances the version and the row disappears.
    let removed = db
        .set_task_editors(&editors_request("e-5", task.id, 3, &[], &["alice"]))
        .expect("an editor is removed");
    assert!(removed.applied);
    assert_eq!(removed.task.version.get(), 4);
    assert_eq!(
        removed.task.editors,
        vec!["bob".to_owned(), "carol".to_owned()]
    );
    assert_eq!(count(&db_path, "task_editors"), 2);
    assert_eq!(stored_task(&db_path, task.id), removed.task);

    // A stale expected version is a conflict that names both versions.
    let error = db
        .set_task_editors(&editors_request("e-6", task.id, 3, &["dave"], &[]))
        .expect_err("stale version is refused");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["entity"], json!("task"));
    assert_eq!(error.details()["expected_version"], json!(3));
    assert_eq!(error.details()["current_version"], json!(4));
    assert_eq!(count(&db_path, "task_editors"), 2);
    assert_eq!(receipt_count(&db_path, "task.editors.set"), 5);
}

#[test]
fn ambiguous_add_and_remove_is_rejected_before_any_state_changes() {
    let scratch = Scratch::new("overlap");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db, "overlap");
    let seeded = db
        .set_task_editors(&editors_request("seed", task.id, 1, &["alice"], &[]))
        .expect("seed editor");

    // Same actor in both lists, together with a productive unrelated change:
    // the request is refused as a whole and nothing is applied.
    let error = db
        .set_task_editors(&editors_request(
            "overlap-1",
            task.id,
            seeded.task.version.get(),
            &["carol", "alice"],
            &["alice"],
        ))
        .expect_err("overlap is ambiguous");
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.exit_code(), 2);
    assert_eq!(error.details()["reason"], json!("conflicting_role_change"));
    assert_eq!(error.details()["actor"], json!("alice"));
    assert_eq!(stored_task(&db_path, task.id), seeded.task);
    assert_eq!(receipt_count(&db_path, "task.editors.set"), 1);

    // Actor text is validated at the storage boundary for both lists.
    for (add, remove) in [
        (vec![""], vec![]),
        (vec![], vec![" padded "]),
        (vec!["bell\u{7}"], vec![]),
    ] {
        let error = db
            .set_task_editors(&editors_request(
                "invalid-actor",
                task.id,
                seeded.task.version.get(),
                &add,
                &remove,
            ))
            .expect_err("invalid actor text is refused");
        assert_eq!(error.code(), ErrorCode::Usage);
    }
    assert_eq!(stored_task(&db_path, task.id), seeded.task);
    assert_eq!(receipt_count(&db_path, "task.editors.set"), 1);
}

#[test]
fn the_default_approver_can_be_set_cleared_and_is_never_required() {
    let scratch = Scratch::new("approver");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db, "approver");
    assert_eq!(task.default_approver, None);

    let set = db
        .set_task_approver(&approver_request("a-1", task.id, 1, Some("reviewer")))
        .expect("approver is set");
    assert!(set.applied);
    assert_eq!(set.task.default_approver.as_deref(), Some("reviewer"));
    assert_eq!(set.task.version.get(), 2);
    assert_eq!(
        roles::effective_approver(None, set.task.default_approver.as_deref(), &set.task.owner),
        "reviewer"
    );
    assert_eq!(
        roles::task_role("reviewer", &set.task.owner, &set.task.editors),
        TaskRole::Reader,
        "the approver is not an editor"
    );

    let same = db
        .set_task_approver(&approver_request("a-2", task.id, 2, Some("reviewer")))
        .expect("an identical approver is a no-op");
    assert!(!same.applied);
    assert_eq!(same.task.version.get(), 2);
    assert_eq!(receipt_count(&db_path, "task.approver.set"), 2);

    let cleared = db
        .set_task_approver(&approver_request("a-3", task.id, 2, None))
        .expect("the approver is cleared");
    assert!(cleared.applied);
    assert_eq!(cleared.task.default_approver, None);
    assert_eq!(cleared.task.version.get(), 3);
    assert_eq!(
        roles::effective_approver(
            None,
            cleared.task.default_approver.as_deref(),
            &cleared.task.owner
        ),
        "owner-1",
        "clearing falls back to the owner, never to nobody"
    );

    let clear_again = db
        .set_task_approver(&approver_request("a-4", task.id, 3, None))
        .expect("clearing a clear approver is a no-op");
    assert!(!clear_again.applied);
    assert_eq!(clear_again.task.version.get(), 3);

    // Approver text is validated too.
    let error = db
        .set_task_approver(&approver_request("a-5", task.id, 3, Some(" padded")))
        .expect_err("invalid approver text is refused");
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(stored_task(&db_path, task.id).version.get(), 3);

    assert_eq!(validate_actor("reviewer").expect("valid"), "reviewer");
}

// ---------------------------------------------------------------------------
// Replay, staleness and checked counters after later edits
// ---------------------------------------------------------------------------

#[test]
fn replay_wins_over_a_stale_version_and_a_new_key_is_evaluated_on_its_merits() {
    let scratch = Scratch::new("replay-stale");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db, "replay-stale");

    let original = db
        .set_task_editors(&editors_request("k-1", task.id, 1, &["alice"], &[]))
        .expect("editors are added");
    assert!(original.applied);
    assert_eq!(original.task.version.get(), 2);

    let later = db
        .set_task_approver(&approver_request("k-2", task.id, 2, Some("reviewer")))
        .expect("a later edit advances the version");
    assert_eq!(later.task.version.get(), 3);

    // The receipt is checked before authorization and version: replaying the
    // original request (whose expected version is now stale) still returns the
    // original document and writes nothing.
    let replay = db
        .set_task_editors(&editors_request("k-1", task.id, 1, &["alice"], &[]))
        .expect("the original request replays");
    assert!(replay.replayed);
    assert_eq!(
        serde_json::to_string(&replay).expect("json"),
        serde_json::to_string(&original).expect("json")
    );
    assert_eq!(stored_task(&db_path, task.id).version.get(), 3);

    // A new key carrying the old expectation is a fresh request and loses.
    let error = db
        .set_task_editors(&editors_request("k-3", task.id, 1, &["bob"], &[]))
        .expect_err("a stale expectation with a new key is refused");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.details()["reason"], json!("stale_version"));
    assert_eq!(error.details()["expected_version"], json!(1));
    assert_eq!(error.details()["current_version"], json!(3));
    assert_eq!(receipt_count(&db_path, "task.editors.set"), 1);
    assert_eq!(
        stored_task(&db_path, task.id).editors,
        vec!["alice".to_owned()]
    );

    // Same key, different payload: a conflict that names both operations.
    let error = db
        .set_task_editors(&editors_request("k-1", task.id, 2, &["alice"], &[]))
        .expect_err("a reused key with different bytes conflicts");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(
        error.details()["requested_operation"],
        json!("task.editors.set")
    );
    assert_eq!(count(&db_path, "tasks"), 1);
}

#[test]
fn version_overflow_is_reported_and_never_wraps() {
    let scratch = Scratch::new("overflow");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let task = prepare(&mut db, "overflow");

    raw(&db_path)
        .execute(
            "UPDATE tasks SET version = ?1 WHERE id = ?2",
            rusqlite::params![i64::MAX, task.id.to_blob().to_vec()],
        )
        .expect("simulate an exhausted counter");

    let error = db
        .set_task_approver(&approver_request(
            "overflow-1",
            task.id,
            i64::MAX,
            Some("x"),
        ))
        .expect_err("overflow is an error, not a wrap");
    assert_eq!(error.code(), ErrorCode::Internal);
    assert!(error.message().contains("cannot advance"));
    assert_eq!(
        stored_version(&db_path, "tasks", "id", &task.id.to_blob()),
        i64::MAX
    );
    assert_eq!(receipt_count(&db_path, "task.approver.set"), 0);
}

#[test]
fn the_pure_role_module_never_depends_on_storage() {
    let source = include_str!("../src/roles.rs");
    for forbidden in ["rusqlite", "crate::storage", "Database"] {
        assert!(
            !source.contains(forbidden),
            "src/roles.rs must stay pure, found `{forbidden}`"
        );
    }
    // The role decision has no approver input: an approver never grants edits.
    assert!(!source.contains("effective_approver: &str"));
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
            "olorin-cli-task-{label}-{}-{nanos}",
            std::process::id()
        ));
        for directory in ["state", "home", "scratch"] {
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

    fn git_repo(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(&path).expect("repository directory");
        let output = Process::new("git")
            .args(["init", "--quiet"])
            .current_dir(&path)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env(
                "GIT_CONFIG_GLOBAL",
                if cfg!(windows) { "NUL" } else { "/dev/null" },
            )
            .output()
            .expect("git is required for the CLI tests");
        assert!(output.status.success(), "git init failed");
        fs::canonicalize(path).expect("canonical repository path")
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

/// One registered repository, one work item, one task: the whole write chain.
fn seeded_task(sandbox: &Sandbox) -> (String, String) {
    let repository = sandbox.git_repo("repository");
    let db = sandbox.db_path();
    let registered = sandbox.run(&[
        "repo",
        "register",
        "--idempotency-key",
        "r-1",
        "--actor",
        "owner-1",
        "--path",
        text(&repository),
        "--db-path",
        text(&db),
    ]);
    assert_eq!(registered.exit, 0, "{}", registered.stdout);

    let work = sandbox.run(&[
        "work",
        "create",
        "--idempotency-key",
        "w-1",
        "--actor",
        "owner-1",
        "--title",
        "Ship the task model",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(work.exit, 0, "{}", work.stdout);
    let work_id = work.json()["result"]["work_item"]["id"]
        .as_str()
        .expect("work item id")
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
        "Write the task vertical",
        "--description",
        "phase 2, slice 2",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(task.exit, 0, "{}", task.stdout);
    let document = task.json();
    assert_eq!(document["command"], json!("task.create"));
    assert_eq!(document["ok"], json!(true));
    assert_eq!(document["result"]["task"]["version"], json!(1));
    assert_eq!(document["result"]["task"]["owner"], json!("owner-1"));
    assert_eq!(document["result"]["task"]["default_approver"], Value::Null);
    assert_eq!(document["result"]["task"]["editors"], json!([]));
    let task_id = document["result"]["task"]["id"]
        .as_str()
        .expect("task id")
        .to_owned();
    (task_id, work_id)
}

#[test]
fn the_binary_creates_shows_and_manages_roles_with_frozen_exit_codes() {
    let sandbox = Sandbox::new("end-to-end");
    let db = sandbox.db_path();
    let (task_id, _) = seeded_task(&sandbox);

    // task show is a read: real (empty) graph, no invented counts.
    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    let document = shown.json();
    assert_eq!(document["command"], json!("task.show"));
    assert_eq!(document["result"]["task"]["id"], json!(task_id));
    assert_eq!(document["result"]["stages"], json!([]));
    assert_eq!(document["result"]["dependencies"], json!([]));

    // The owner appoints an editor.
    let added = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "1",
        "--add",
        "editor-1",
        "--add",
        "bob",
        "--idempotency-key",
        "e-1",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(added.exit, 0, "{}", added.stdout);
    let document = added.json();
    assert_eq!(document["command"], json!("task.editors.set"));
    assert_eq!(document["result"]["applied"], json!(true));
    assert_eq!(document["result"]["task"]["version"], json!(2));
    assert_eq!(
        document["result"]["task"]["editors"],
        json!(["bob", "editor-1"])
    );

    // An editor cannot manage roles; exit 5 and no version in the error.
    let denied = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "2",
        "--add",
        "carol",
        "--idempotency-key",
        "e-2",
        "--actor",
        "editor-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(denied.exit, 5, "{}", denied.stdout);
    let document = denied.json();
    assert_eq!(document["ok"], json!(false));
    assert_eq!(document["error"]["code"], json!("invalid_transition"));
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("actor_not_owner")
    );
    assert!(document["error"]["details"]["current_version"].is_null());

    // An ambiguous request is refused as usage before anything is written.
    let ambiguous = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "2",
        "--add",
        "carol",
        "--remove",
        "carol",
        "--idempotency-key",
        "e-3",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(ambiguous.exit, 2, "{}", ambiguous.stdout);
    assert_eq!(
        ambiguous.json()["error"]["details"]["reason"],
        json!("conflicting_role_change")
    );

    // The owner sets and then clears the default approver.
    let approver = sandbox.run(&[
        "task",
        "approver",
        "set",
        &task_id,
        "--expected-version",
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
    assert_eq!(document["command"], json!("task.approver.set"));
    assert_eq!(
        document["result"]["task"]["default_approver"],
        json!("reviewer")
    );
    assert_eq!(document["result"]["task"]["version"], json!(3));

    let cleared = sandbox.run(&[
        "task",
        "approver",
        "set",
        &task_id,
        "--expected-version",
        "3",
        "--clear-approver",
        "--idempotency-key",
        "a-2",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(cleared.exit, 0, "{}", cleared.stdout);
    assert_eq!(
        cleared.json()["result"]["task"]["default_approver"],
        Value::Null
    );

    // No approver flag is not a request.
    let silent = sandbox.run(&[
        "task",
        "approver",
        "set",
        &task_id,
        "--expected-version",
        "4",
        "--idempotency-key",
        "a-3",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(silent.exit, 2, "{}", silent.stdout);

    // A stale version names both versions and changes nothing.
    let stale = sandbox.run(&[
        "task",
        "approver",
        "set",
        &task_id,
        "--expected-version",
        "2",
        "--approver",
        "other",
        "--idempotency-key",
        "a-4",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(stale.exit, 4, "{}", stale.stdout);
    let document = stale.json();
    assert_eq!(document["error"]["code"], json!("conflict"));
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("stale_version")
    );
    assert_eq!(document["error"]["details"]["expected_version"], json!(2));
    assert_eq!(document["error"]["details"]["current_version"], json!(4));

    // Replaying the original editor request returns the original document even
    // though its expected version is stale now.
    let replayed = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "1",
        "--add",
        "bob",
        "--add",
        "editor-1",
        "--idempotency-key",
        "e-1",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(replayed.exit, 0, "{}", replayed.stdout);
    assert_eq!(replayed.stdout, added.stdout, "replay is byte-identical");

    // The stored graph is still real and empty.
    let final_show = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(final_show.exit, 0);
    assert_eq!(final_show.json()["result"]["task"]["version"], json!(4));
    assert_eq!(final_show.json()["result"]["stages"], json!([]));
}

#[test]
fn the_binary_refuses_unknown_ids_and_the_verbs_of_later_slices() {
    let sandbox = Sandbox::new("errors");
    let db = sandbox.db_path();
    let (task_id, _) = seeded_task(&sandbox);

    // Unknown work item: exit 3, structured reason, no task created.
    let unknown_work = WorkItemId::generate().to_string();
    let run = sandbox.run(&[
        "task",
        "create",
        "--idempotency-key",
        "t-unknown",
        "--actor",
        "owner-1",
        "--work",
        &unknown_work,
        "--title",
        "Orphan",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(run.exit, 3, "{}", run.stdout);
    let document = run.json();
    assert_eq!(document["command"], json!("task.create"));
    assert_eq!(document["error"]["code"], json!("not_found"));
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("unknown_work_item")
    );

    // A malformed id is usage, never not_found.
    let run = sandbox.run(&["task", "show", "task_not-a-uuid", "--db-path", text(&db)]);
    assert_eq!(run.exit, 2, "{}", run.stdout);
    let run = sandbox.run(&[
        "task",
        "show",
        &TaskId::generate().to_string(),
        "--db-path",
        text(&db),
    ]);
    assert_eq!(run.exit, 3, "{}", run.stdout);
    assert_eq!(run.json()["error"]["details"]["entity"], json!("task"));

    // Reads refuse a missing database without creating it.
    let missing = sandbox.root.join("scratch").join("missing.sqlite3");
    let run = sandbox.run(&["task", "show", &task_id, "--db-path", text(&missing)]);
    assert_eq!(run.exit, 6, "{}", run.stdout);
    assert_eq!(run.json()["error"]["details"]["reason"], json!("missing"));
    assert!(!missing.exists());

    // `task edit` belongs to no Phase 2 slice and stays absent. `--simple`
    // moves to the stage slice, whose own suite proves it.
    let edit = sandbox.run(&[
        "task",
        "edit",
        &task_id,
        "--expected-version",
        "1",
        "--title",
        "Renamed",
        "--idempotency-key",
        "t-edit",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(edit.exit, 2, "{}", edit.stdout);

    // Nothing was created for the refused attempt.
    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0);
    assert_eq!(
        shown.json()["result"]["task"]["title"],
        json!("Write the task vertical")
    );
    assert_eq!(
        receipt_count(&db, "task.create"),
        1,
        "only the seeded task has a receipt"
    );
}

#[test]
fn task_show_reports_stage_rows_created_outside_the_cli() {
    let sandbox = Sandbox::new("show-rows");
    let db = sandbox.db_path();
    let (task_id, _) = seeded_task(&sandbox);
    let task = TaskId::parse(&task_id).expect("task id");
    let root = fixed_stage(0x01);
    let child = fixed_stage(0x02);
    insert_stage(&db, task, root, "design", true, 10);
    insert_stage(&db, task, child, "build", true, 20);
    insert_edge(&db, task, child, root, 30);

    let shown = sandbox.run(&["task", "show", &task_id, "--db-path", text(&db)]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    let document = shown.json();
    let stages = document["result"]["stages"].as_array().expect("stage list");
    assert_eq!(stages.len(), 2);
    assert_eq!(stages[0]["title"], json!("design"));
    assert_eq!(stages[1]["title"], json!("build"));
    assert_eq!(stages[0]["task_id"], json!(task_id));
    assert_eq!(stages[0]["required"], json!(true));
    assert_eq!(stages[0]["definition_revision"], json!(1));
    assert_eq!(
        document["result"]["dependencies"],
        json!([{
            "stage_id": child.to_string(),
            "depends_on_stage_id": root.to_string(),
            "created_at_ms": 30,
        }])
    );
    // The set of visible editors is the owner-managed set, sorted.
    assert_eq!(document["result"]["task"]["editors"], json!([]));
}

#[test]
fn cli_role_lists_are_treated_as_sets_not_sequences() {
    let sandbox = Sandbox::new("sets");
    let db = sandbox.db_path();
    let (task_id, _) = seeded_task(&sandbox);

    let added = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "1",
        "--add",
        "zoe",
        "--add",
        "adam",
        "--add",
        "zoe",
        "--idempotency-key",
        "s-1",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(added.exit, 0, "{}", added.stdout);
    assert_eq!(
        added.json()["result"]["task"]["editors"],
        json!(["adam", "zoe"])
    );

    // Repeating the same effective request under a new key is a no-op.
    let noop = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "2",
        "--add",
        "adam",
        "--idempotency-key",
        "s-2",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(noop.exit, 0, "{}", noop.stdout);
    let document = noop.json();
    assert_eq!(document["result"]["applied"], json!(false));
    assert_eq!(document["result"]["task"]["version"], json!(2));

    // Removing both in one ordered list works and sorts the remainder.
    let removed = sandbox.run(&[
        "task",
        "editors",
        "set",
        &task_id,
        "--expected-version",
        "2",
        "--remove",
        "zoe",
        "--remove",
        "adam",
        "--idempotency-key",
        "s-3",
        "--actor",
        "owner-1",
        "--db-path",
        text(&db),
    ]);
    assert_eq!(removed.exit, 0, "{}", removed.stdout);
    let document = removed.json();
    assert_eq!(document["result"]["applied"], json!(true));
    assert_eq!(document["result"]["task"]["editors"], json!([]));
    assert_eq!(document["result"]["task"]["version"], json!(3));

    let stored: BTreeSet<String> = {
        let connection = Connection::open(&db).expect("raw");
        let mut statement = connection
            .prepare("SELECT actor FROM task_editors")
            .expect("prepare");
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .collect::<Result<_, _>>()
            .expect("collect")
    };
    assert!(stored.is_empty(), "removed editors are gone: {stored:?}");
}
