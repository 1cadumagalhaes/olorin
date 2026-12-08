//! Phase 4 schema v4 — additive migrations, collisions and SQLite constraints.
//!
//! Four concerns live here, because they are the same commit's promise:
//!
//! 1. the v4 migration is additive and lossless in every direction the contract
//!    allows: a fresh file initialises `0 → 4`, and genuine v1, v2 and v3
//!    databases migrate `1 → 4`, `2 → 4` and `3 → 4` without rewriting a single
//!    stored row or idempotency receipt;
//! 2. older databases are read-only `migration_required` and newer databases are
//!    refused as `schema_too_new`, without modifying the file or its version;
//! 3. a v4 table name that an older database already uses is refused as
//!    `schema_collision` before the migration starts, and a colliding view fails
//!    the DDL inside the transaction and rolls the whole migration back;
//! 4. the v4 `CHECK` constraints, partial indexes and foreign keys refuse the
//!    contradictory durable-context rows the storage API must never observe,
//!    even when the write bypasses the binary.
//!
//! The older fixtures are built by driving this binary's own write path — real
//! `repo.register`, `work.create` and `task.create --simple --claim` receipts
//! included — and then removing the objects and rows the older version could
//! not have held. That keeps the fixture's v1/v2/v3 DDL equal to the frozen
//! contracts without copying their text a fifth time, while every receipt is
//! still the exact byte string the binary wrote.
//!
//! Every test owns a unique temporary directory; nothing is written outside it
//! and no fixture is a copy of the developer's real state database.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::error::{ErrorCode, OlorError};
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{RepositoryId, TaskId, WorkItemId};
use olorin::models::{
    ActorMetadata, CreateSimpleClaimedTaskRequest, CreateWorkItemRequest, GitLocation,
    PhysicalGitContext, RegisterRepositoryRequest,
};
use olorin::storage::{Database, SCHEMA_VERSION, SchemaState};
use rusqlite::Connection;
use serde_json::json;

/// Every table this binary owns, in creation order.
const OWNED_TABLES: [&str; 28] = [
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
    "attempt_blockers",
    "attempt_evidence_waivers",
    "evidence_artifacts",
    "task_policy_snapshots",
    "verification_runs",
    "verification_waivers",
    "verification_baselines",
];

/// The four v1 tables.
const V1_TABLES: [&str; 4] = [
    "repositories",
    "repository_remotes",
    "worktrees",
    "idempotency_keys",
];

/// The ten v1 + v2 tables.
const V2_TABLES: [&str; 10] = [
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
];

/// The fifteen v1 + v2 + v3 tables.
const V3_TABLES: [&str; 15] = [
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
];

/// The four tables v4 adds.
const V4_TABLES: [&str; 4] = [
    "findings",
    "evidence",
    "external_refs",
    "worktree_work_item_bindings",
];

/// The ten indexes v4 adds; two of them are partial.
const V4_INDEXES: [&str; 10] = [
    "findings_created",
    "findings_repository_disposition",
    "evidence_attempt",
    "evidence_finding",
    "external_refs_work_item",
    "external_refs_task",
    "external_refs_stage",
    "external_refs_attempt",
    "external_refs_finding",
    "worktree_bindings_work_item",
];

const ROOT: &str = "/tmp/olorin-phase4-fixture/work";
const REGISTER_KEY: &str = "phase4-register-1";
const WORK_KEY: &str = "phase4-work-1";
const TASK_KEY: &str = "phase4-task-1";
const WORK_TITLE: &str = "Ship the durable context model";
const TASK_TITLE: &str = "finding slice";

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
            "olorin-phase4-schema-{label}-{}-{unique}-{nanos}",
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

fn user_version(db_path: &Path) -> i64 {
    raw(db_path)
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version")
}

fn journal_mode(db_path: &Path) -> String {
    raw(db_path)
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("journal_mode")
}

fn objects(db_path: &Path, kind: &str) -> Vec<String> {
    let conn = raw(db_path);
    let mut statement = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .expect("prepare");
    statement
        .query_map(rusqlite::params![kind], |row| row.get::<_, String>(0))
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect")
}

fn table_names(db_path: &Path) -> Vec<String> {
    objects(db_path, "table")
}

fn index_names(db_path: &Path) -> Vec<String> {
    objects(db_path, "index")
}

fn count(db_path: &Path, table: &str) -> i64 {
    raw(db_path)
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count")
}

/// Every row of a query as text, so "unchanged" is provable value by value.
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

fn snapshot(db_path: &Path, tables: &[&str]) -> Vec<(String, Vec<String>)> {
    tables
        .iter()
        .map(|table| {
            (
                (*table).to_owned(),
                dump(db_path, &format!("SELECT * FROM {table} ORDER BY rowid")),
            )
        })
        .collect()
}

fn stored_bytes(db_path: &Path, key: &str, column: &str) -> Vec<u8> {
    raw(db_path)
        .query_row(
            &format!("SELECT {column} FROM idempotency_keys WHERE key = ?1"),
            rusqlite::params![key],
            |row| row.get(0),
        )
        .expect("stored receipt column")
}

fn tables_owned_at(version: i64) -> &'static [&'static str] {
    match version {
        1 => &V1_TABLES,
        2 => &V2_TABLES,
        3 => &V3_TABLES,
        other => panic!("no fixture table list for schema v{other}"),
    }
}

fn key(value: &str) -> IdempotencyKey {
    IdempotencyKey::parse(value).expect("valid idempotency key")
}

fn actor() -> ActorMetadata {
    ActorMetadata::parse("agent-1", None, None).expect("valid actor")
}

fn worktree_context() -> PhysicalGitContext {
    let git_dir = format!("{ROOT}/.git");
    PhysicalGitContext {
        input_path: ROOT.to_owned(),
        location: GitLocation::Worktree {
            root: ROOT.to_owned(),
            git_dir: git_dir.clone(),
            git_common_dir: git_dir,
            linked: false,
            branch: Some("main".to_owned()),
            head_commit: None,
        },
        remotes: Vec::new(),
    }
}

fn registration() -> RegisterRepositoryRequest {
    RegisterRepositoryRequest {
        idempotency_key: key(REGISTER_KEY),
        actor: actor(),
        context: worktree_context(),
    }
}

fn work_item_request(repository_id: RepositoryId) -> CreateWorkItemRequest {
    CreateWorkItemRequest {
        idempotency_key: key(WORK_KEY),
        actor: actor(),
        title: WORK_TITLE.to_owned(),
        description: None,
        repository_ids: vec![repository_id],
    }
}

fn task_request(work_item_id: WorkItemId) -> CreateSimpleClaimedTaskRequest {
    CreateSimpleClaimedTaskRequest {
        idempotency_key: key(TASK_KEY),
        actor: actor(),
        work_item_id,
        title: TASK_TITLE.to_owned(),
        description: None,
        lease_ms: None,
    }
}

fn reasons(error: &OlorError) -> &serde_json::Value {
    &error.details()["reason"]
}

/// The three idempotency receipts a v3 database holds, and the ids the fixture
/// wrote them against, so a migration test can replay every verb.
struct Fixture {
    repository: RepositoryId,
    work_item: WorkItemId,
    task: TaskId,
    register_request: Vec<u8>,
    register_response: Vec<u8>,
    work_request: Vec<u8>,
    work_response: Vec<u8>,
    task_request: Vec<u8>,
    task_response: Vec<u8>,
}

/// Build a current (v4) database with real v1, v2 and v3 rows and receipts.
fn build_fixture(db_path: &Path) -> Fixture {
    let mut db = Database::open_read_write(db_path).expect("fresh v4 database");

    let registered = db
        .register_repository(&registration())
        .expect("repo.register");
    assert!(!registered.replayed, "a fresh fixture never replays");
    let repository = registered.repository.id;

    let work = db
        .create_work_item(&work_item_request(repository))
        .expect("work.create");
    assert!(!work.replayed);
    let work_item = work.work_item.id;

    let task = db
        .create_simple_claimed_task(&task_request(work_item))
        .expect("task.create --simple --claim");
    assert!(!task.replayed);
    let task_id = task.task.id;
    drop(db);

    Fixture {
        repository,
        work_item,
        task: task_id,
        register_request: stored_bytes(db_path, REGISTER_KEY, "request_bytes"),
        register_response: stored_bytes(db_path, REGISTER_KEY, "response_json"),
        work_request: stored_bytes(db_path, WORK_KEY, "request_bytes"),
        work_response: stored_bytes(db_path, WORK_KEY, "response_json"),
        task_request: stored_bytes(db_path, TASK_KEY, "request_bytes"),
        task_response: stored_bytes(db_path, TASK_KEY, "response_json"),
    }
}

/// Re-create the older database the fixture was built on: drop every object a
/// version cannot hold and its receipts, then record that version.
fn degrade(db_path: &Path, target: i64) {
    let keep = tables_owned_at(target);
    let mut statements = vec!["PRAGMA foreign_keys = OFF;".to_owned()];
    for table in OWNED_TABLES.iter().rev() {
        if !keep.contains(table) {
            statements.push(format!("DROP TABLE IF EXISTS {table};"));
        }
    }
    if target < 3 {
        statements.push(format!(
            "DELETE FROM idempotency_keys WHERE key = '{TASK_KEY}';"
        ));
    }
    if target < 2 {
        statements.push(format!(
            "DELETE FROM idempotency_keys WHERE key = '{WORK_KEY}';"
        ));
    }
    statements.push(format!("PRAGMA user_version = {target};"));
    raw(db_path)
        .execute_batch(&statements.join("\n"))
        .expect("degrade the fixture");
    assert_eq!(user_version(db_path), target);
    let mut present: Vec<String> = table_names(db_path);
    present.sort();
    let mut expected: Vec<String> = keep.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(
        present, expected,
        "the v{target} fixture holds only its tables"
    );
}

// ---------------------------------------------------------------------------
// Fresh database: 0 → 7 in one transaction
// ---------------------------------------------------------------------------

#[test]
fn a_fresh_database_initialises_directly_to_v7_with_all_twenty_eight_tables() {
    let scratch = Scratch::new("fresh");
    let db_path = scratch.db_path();
    assert_eq!(
        olorin::storage::database_presence(&db_path).expect("presence"),
        olorin::storage::DatabasePresence::Missing
    );

    {
        let db = Database::open_read_write(&db_path).expect("write path creates the database");
        assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    }

    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(SCHEMA_VERSION, 7, "v0.4 writes schema v7");
    assert_eq!(journal_mode(&db_path).to_lowercase(), "wal");

    let mut expected: Vec<String> = OWNED_TABLES.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(
        table_names(&db_path),
        expected,
        "exactly the nineteen owned tables"
    );

    let indexes = index_names(&db_path);
    for index in V4_INDEXES {
        assert!(indexes.iter().any(|name| name == index), "missing {index}");
    }
    for table in V4_TABLES {
        assert_eq!(count(&db_path, table), 0, "{table} starts empty");
    }

    // A second open is a no-op: no duplicated DDL, same version, same tables.
    drop(Database::open_read_write(&db_path).expect("second open"));
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(table_names(&db_path), expected);
}

// ---------------------------------------------------------------------------
// v1 → v4, v2 → v4 and v3 → v4: additive and lossless
// ---------------------------------------------------------------------------

/// Migrate a genuine v`target` database to v4, prove every row survived, and
/// replay every receipt it could hold byte for byte.
fn migrate_from(target: i64) {
    let scratch = Scratch::new(&format!("v{target}-to-v4"));
    let db_path = scratch.db_path();
    let fixture = build_fixture(&db_path);
    degrade(&db_path, target);

    let tables = tables_owned_at(target);
    let before = snapshot(&db_path, tables);
    // The fixture must carry the rows the migration is supposed to preserve.
    if target >= 2 {
        assert!(
            count(&db_path, "work_items") >= 1,
            "the fixture holds a work item"
        );
        assert!(count(&db_path, "tasks") >= 1, "the fixture holds a task");
    }
    if target >= 3 {
        assert!(
            count(&db_path, "attempts") >= 1,
            "the fixture holds an attempt"
        );
        assert!(count(&db_path, "claims") >= 1, "the fixture holds a claim");
    }
    let bytes_before = fs::read(&db_path).expect("read the fixture");

    // A read handle classifies the older schema and never migrates it.
    let reader = Database::open_read_only(&db_path).expect("read path opens");
    assert_eq!(
        reader.schema_state().expect("state"),
        SchemaState::Older {
            found: target,
            required: SCHEMA_VERSION
        },
        "schema v{target} must report migration_required(required_version = 5)"
    );
    drop(reader);
    assert_eq!(user_version(&db_path), target, "reads never migrate");
    assert_eq!(
        fs::read(&db_path).expect("reread"),
        bytes_before,
        "a read-only open must not modify the file"
    );

    // The write path performs every additive migration in one transaction.
    let mut db = Database::open_read_write(&db_path).expect("an older schema migrates to v7");
    assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(journal_mode(&db_path).to_lowercase(), "wal");
    assert_eq!(
        snapshot(&db_path, tables),
        before,
        "no v1/v2/v3 row may change"
    );
    let mut expected: Vec<String> = OWNED_TABLES.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(table_names(&db_path), expected);
    let indexes = index_names(&db_path);
    for index in V4_INDEXES {
        assert!(indexes.iter().any(|name| name == index), "missing {index}");
    }
    for table in V4_TABLES {
        assert_eq!(count(&db_path, table), 0, "{table} starts empty");
    }

    // The v1 receipt replays: same bytes in, identical stored JSON out.
    let replayed = db
        .register_repository(&registration())
        .expect("a v1 receipt must still replay");
    assert!(replayed.replayed);
    assert_eq!(replayed.repository.id, fixture.repository);
    assert_eq!(
        serde_json::to_string(&replayed).expect("json"),
        String::from_utf8(fixture.register_response.clone()).expect("utf-8 receipt")
    );
    assert_eq!(
        stored_bytes(&db_path, REGISTER_KEY, "request_bytes"),
        fixture.register_request,
        "replay must not re-encode the stored v1 request"
    );
    assert_eq!(
        stored_bytes(&db_path, REGISTER_KEY, "response_json"),
        fixture.register_response
    );

    if target >= 2 {
        let replayed = db
            .create_work_item(&work_item_request(fixture.repository))
            .expect("the v2 receipt must still replay");
        assert!(replayed.replayed);
        assert_eq!(replayed.work_item.id, fixture.work_item);
        assert_eq!(
            serde_json::to_string(&replayed).expect("json"),
            String::from_utf8(fixture.work_response.clone()).expect("utf-8 receipt")
        );
        assert_eq!(
            stored_bytes(&db_path, WORK_KEY, "request_bytes"),
            fixture.work_request
        );
        assert_eq!(
            stored_bytes(&db_path, WORK_KEY, "response_json"),
            fixture.work_response
        );
    }

    if target >= 3 {
        let replayed = db
            .create_simple_claimed_task(&task_request(fixture.work_item))
            .expect("the v3 receipt must still replay");
        assert!(replayed.replayed);
        assert_eq!(replayed.task.id, fixture.task);
        assert_eq!(
            serde_json::to_string(&replayed).expect("json"),
            String::from_utf8(fixture.task_response.clone()).expect("utf-8 receipt")
        );
        assert_eq!(
            stored_bytes(&db_path, TASK_KEY, "request_bytes"),
            fixture.task_request
        );
        assert_eq!(
            stored_bytes(&db_path, TASK_KEY, "response_json"),
            fixture.task_response
        );
    }
    drop(db);

    assert_eq!(
        snapshot(&db_path, tables),
        before,
        "a replay writes no row either"
    );
}

#[test]
fn a_v1_database_migrates_directly_to_v4_and_replays_its_receipt_byte_for_byte() {
    migrate_from(1);
}

#[test]
fn a_v2_database_migrates_to_v4_preserving_every_v2_row_and_receipt() {
    migrate_from(2);
}

#[test]
fn a_v3_database_migrates_to_v4_preserving_every_v3_row_and_receipt() {
    migrate_from(3);
}

// ---------------------------------------------------------------------------
// Older and newer schemas: refuse without modifying
// ---------------------------------------------------------------------------

#[test]
fn read_only_open_on_an_older_schema_reports_migration_required_without_modifying_it() {
    let scratch = Scratch::new("older");
    for found in [0_i64, 1, 2, 3] {
        let db_path = scratch.path.join(format!("schema-{found}.sqlite3"));
        match found {
            0 => {
                // A version-0 database with no schema: readable, never migrated.
                drop(raw(&db_path));
            }
            other => {
                build_fixture(&db_path);
                degrade(&db_path, other);
            }
        }
        let bytes_before = fs::read(&db_path).expect("read the fixture");

        let reader = Database::open_read_only(&db_path).expect("read path opens");
        assert_eq!(
            reader.schema_state().expect("state"),
            SchemaState::Older {
                found,
                required: SCHEMA_VERSION
            },
            "schema v{found} must report migration_required(required_version = {SCHEMA_VERSION})"
        );
        drop(reader);

        assert_eq!(user_version(&db_path), found, "reads never migrate");
        assert_eq!(
            fs::read(&db_path).expect("reread"),
            bytes_before,
            "a read-only open on v{found} must not modify the file"
        );
    }
}

#[test]
fn a_newer_schema_is_refused_as_schema_too_new_without_modifying_it() {
    let scratch = Scratch::new("newer");
    for found in [SCHEMA_VERSION + 1, 99] {
        let db_path = scratch.path.join(format!("schema-{found}.sqlite3"));
        {
            let conn = raw(&db_path);
            conn.pragma_update(None, "user_version", found)
                .expect("newer version");
        }
        let bytes_before = fs::read(&db_path).expect("read the fixture");

        // The write path probes read-only first, so it never opens a future
        // schema for writing or changes its journal mode.
        let error = Database::open_read_write(&db_path).expect_err("a future schema is refused");
        assert_eq!(error.code(), ErrorCode::SchemaTooNew);
        assert_eq!(error.details()["found_version"], json!(found));
        assert_eq!(error.details()["supported_version"], json!(SCHEMA_VERSION));
        assert_eq!(user_version(&db_path), found, "the version is untouched");
        assert_eq!(fs::read(&db_path).expect("reread"), bytes_before);
        assert_eq!(
            journal_mode(&db_path).to_lowercase(),
            "delete",
            "a refused database must not be switched to WAL"
        );

        // Read-only access still classifies it as future without writing.
        let reader = Database::open_read_only(&db_path).expect("read path opens");
        assert_eq!(
            reader.schema_state().expect("state"),
            SchemaState::Future {
                found,
                supported: SCHEMA_VERSION
            }
        );
        drop(reader);
        assert_eq!(user_version(&db_path), found);
        assert_eq!(fs::read(&db_path).expect("reread"), bytes_before);
    }
}

// ---------------------------------------------------------------------------
// Collisions: refused before the migration, or rolled back inside it
// ---------------------------------------------------------------------------

#[test]
fn an_older_database_holding_a_v4_table_name_is_refused_as_a_collision() {
    for (target, colliding) in [(3_i64, "findings"), (2, "evidence"), (1, "findings")] {
        let scratch = Scratch::new(&format!("collision-v{target}-{colliding}"));
        let db_path = scratch.db_path();
        build_fixture(&db_path);
        degrade(&db_path, target);
        let tables = tables_owned_at(target);
        let before = snapshot(&db_path, tables);
        {
            let conn = raw(&db_path);
            conn.execute_batch(&format!(
                "CREATE TABLE {colliding} (id BLOB NOT NULL PRIMARY KEY, note TEXT) STRICT;"
            ))
            .expect("colliding v4 table");
        }

        let error = Database::open_read_write(&db_path).expect_err("collision is refused");
        assert_eq!(error.code(), ErrorCode::Storage);
        assert_eq!(reasons(&error), &json!("schema_collision"));
        assert_eq!(error.details()["name"], json!(colliding));
        assert_eq!(error.details()["kind"], json!("table"));
        assert_eq!(
            user_version(&db_path),
            target,
            "the version must not advance"
        );

        // Nothing was created: the foreign table keeps its own shape and no v4
        // (or, for v1/v2, v3) table appeared beside it.
        let conn = raw(&db_path);
        let columns: i64 = conn
            .query_row(
                &format!("SELECT COUNT(*) FROM pragma_table_info('{colliding}')"),
                [],
                |row| row.get(0),
            )
            .expect("columns");
        assert_eq!(columns, 2);
        drop(conn);
        let present = table_names(&db_path);
        for table in V4_TABLES {
            if table != colliding {
                assert!(
                    !present.iter().any(|name| name == table),
                    "{table} must not be created after a refused collision"
                );
            }
        }
        if target < 3 {
            for table in V3_TABLES.iter().skip(V2_TABLES.len()) {
                assert!(
                    !present.iter().any(|name| name == table),
                    "{table} must not be created after a refused collision"
                );
            }
        }
        assert_eq!(snapshot(&db_path, tables), before);
    }
}

#[test]
fn a_colliding_view_rolls_the_v3_to_v4_migration_back_completely() {
    let scratch = Scratch::new("v4-rollback");
    let db_path = scratch.db_path();
    build_fixture(&db_path);
    degrade(&db_path, 3);
    let before = snapshot(&db_path, &V3_TABLES);
    {
        // A view is not a table, so the pre-check does not refuse it; SQLite
        // fails at the last `CREATE TABLE`, after `findings`, `evidence` and
        // `external_refs` were already created inside the same transaction.
        // Everything must roll back.
        let conn = raw(&db_path);
        conn.execute_batch("CREATE VIEW worktree_work_item_bindings AS SELECT 1 AS n;")
            .expect("colliding view");
    }

    let error = Database::open_read_write(&db_path).expect_err("v4 DDL cannot succeed");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(user_version(&db_path), 3, "the version must not advance");
    let present = table_names(&db_path);
    for table in ["findings", "evidence", "external_refs"] {
        assert!(
            !present.iter().any(|name| name == table),
            "{table} must not survive the rolled-back migration"
        );
    }
    let indexes = index_names(&db_path);
    for index in V4_INDEXES {
        assert!(
            !indexes.iter().any(|name| name == index),
            "{index} must not survive the rolled-back migration"
        );
    }
    assert_eq!(
        raw(&db_path)
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'view' \
                 AND name = 'worktree_work_item_bindings'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .expect("view count"),
        1,
        "the pre-existing object is untouched"
    );
    assert_eq!(snapshot(&db_path, &V3_TABLES), before);

    // With the collision gone, the same database migrates cleanly.
    raw(&db_path)
        .execute_batch("DROP VIEW worktree_work_item_bindings;")
        .expect("drop the view");
    drop(Database::open_read_write(&db_path).expect("v3 migrates after cleanup"));
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(snapshot(&db_path, &V3_TABLES), before);
    for table in V4_TABLES {
        assert_eq!(count(&db_path, table), 0, "{table} starts empty");
    }
}

// ---------------------------------------------------------------------------
// SQLite constraints: the rows the durable context must never observe
// ---------------------------------------------------------------------------

const REPOSITORY: [u8; 16] = [0x11; 16];
const WORK_ITEM: [u8; 16] = [0x12; 16];
const OTHER_WORK_ITEM: [u8; 16] = [0x13; 16];
const WORKTREE: [u8; 16] = [0x14; 16];
const TASK: [u8; 16] = [0x15; 16];
const STAGE: [u8; 16] = [0x16; 16];
const ATTEMPT: [u8; 16] = [0x17; 16];
const FINDING: [u8; 16] = [0x21; 16];

/// A raw v4 connection with foreign keys enforced and the graph every v4 row
/// needs already present.
fn constrained_v4(scratch: &Scratch) -> Connection {
    let db_path = scratch.db_path();
    drop(Database::open_read_write(&db_path).expect("v4 database"));
    let conn = raw(&db_path);
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("pragma");
    conn.execute(
        "INSERT INTO repositories (id, canonical_git_common_dir, created_at_ms, \
         registered_by_actor) VALUES (?1, '/src/repo', 1, 'agent-1')",
        rusqlite::params![REPOSITORY.to_vec()],
    )
    .expect("repository");
    for (id, title) in [(&WORK_ITEM, "work"), (&OTHER_WORK_ITEM, "other work")] {
        conn.execute(
            "INSERT INTO work_items (id, title, description, version, created_at_ms, \
             created_by_actor) VALUES (?1, ?2, NULL, 1, 1, 'agent-1')",
            rusqlite::params![id.to_vec(), title],
        )
        .expect("work item");
    }
    conn.execute(
        "INSERT INTO worktrees (id, repository_id, canonical_path, git_dir, linked, branch, \
         head_commit, registered_at_ms) VALUES (?1, ?2, '/src/repo', '/src/repo/.git', 0, \
         'main', NULL, 1)",
        rusqlite::params![WORKTREE.to_vec(), REPOSITORY.to_vec()],
    )
    .expect("worktree");
    conn.execute(
        "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
         default_approver_actor, version, created_at_ms, created_by_actor) \
         VALUES (?1, ?2, 'task', NULL, 'agent-1', NULL, 1, 1, 'agent-1')",
        rusqlite::params![TASK.to_vec(), WORK_ITEM.to_vec()],
    )
    .expect("task");
    conn.execute(
        "INSERT INTO stages (id, task_id, title, description, required, approver_actor, \
         definition_revision, version, created_at_ms, created_by_actor) \
         VALUES (?1, ?2, 'stage', NULL, 1, NULL, 1, 1, 1, 'agent-1')",
        rusqlite::params![STAGE.to_vec(), TASK.to_vec()],
    )
    .expect("stage");
    conn.execute(
        "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
         executor_actor, definition_revision, definition_title, definition_required, \
         started_at_ms, lifecycle) VALUES (?1, ?2, ?3, 1, ?4, 1, 'agent-1', 1, 'stage', 1, 1, \
         'active')",
        rusqlite::params![
            ATTEMPT.to_vec(),
            TASK.to_vec(),
            STAGE.to_vec(),
            [0x18_u8; 16].to_vec()
        ],
    )
    .expect("attempt");
    conn
}

#[test]
fn the_v4_check_constraints_refuse_contradictory_context_rows() {
    let scratch = Scratch::new("constraints");
    let conn = constrained_v4(&scratch);

    let finding = |id: u8,
                   disposition: &str,
                   reason: Option<&str>,
                   title: &str,
                   description: Option<&str>,
                   repository: &[u8]| {
        conn.execute(
            "INSERT INTO findings (id, repository_id, title, description, disposition, \
             disposition_reason, version, created_at_ms, created_by_actor, updated_at_ms, \
             updated_by_actor) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, 100, 'agent-1', 100, \
             'agent-1')",
            rusqlite::params![
                vec![id; 16],
                repository.to_vec(),
                title,
                description,
                disposition,
                reason
            ],
        )
    };

    // A finding may be open with no reason, resolved with or without one, and
    // dismissed/deferred only with one.
    finding(0x21, "open", None, "finding", None, &REPOSITORY).expect("open finding");
    finding(0x22, "resolved", None, "resolved", None, &REPOSITORY).expect("resolved finding");
    finding(
        0x23,
        "dismissed",
        Some("not a defect"),
        "dismissed",
        None,
        &REPOSITORY,
    )
    .expect("dismissed finding");
    finding(0x24, "open", Some("because"), "finding", None, &REPOSITORY)
        .expect_err("an open finding cannot carry a reason");
    finding(0x25, "dismissed", None, "finding", None, &REPOSITORY)
        .expect_err("a dismissed finding owes a reason");
    finding(0x26, "deferred", None, "finding", None, &REPOSITORY)
        .expect_err("a deferred finding owes a reason");
    finding(0x27, "open", None, "", None, &REPOSITORY).expect_err("an empty title is refused");
    finding(0x28, "open", None, "finding", Some(""), &REPOSITORY)
        .expect_err("an empty description is refused");
    finding(0x29, "dismissed", Some(""), "finding", None, &REPOSITORY)
        .expect_err("an empty reason is refused");
    finding(0x2a, "shelved", None, "finding", None, &REPOSITORY)
        .expect_err("an unknown disposition is refused");
    finding(0x2b, "open", None, "finding", None, &[0xff_u8; 16])
        .expect_err("an unknown repository is refused");

    let evidence = |id: u8,
                    target: &str,
                    attempt: Option<&[u8]>,
                    finding: Option<&[u8]>,
                    reference: Option<&str>,
                    inline_text: Option<&str>| {
        conn.execute(
            "INSERT INTO evidence (id, target_entity, attempt_id, finding_id, kind, reference, \
             inline_text, created_at_ms, created_by_actor) VALUES (?1, ?2, ?3, ?4, 'test', ?5, \
             ?6, 100, 'agent-1')",
            rusqlite::params![
                vec![id; 16],
                target,
                attempt.map(<[u8]>::to_vec),
                finding.map(<[u8]>::to_vec),
                reference,
                inline_text
            ],
        )
    };

    evidence(
        0x31,
        "attempt",
        Some(&ATTEMPT),
        None,
        Some("artifacts/log.txt"),
        None,
    )
    .expect("attempt evidence");
    evidence(0x32, "finding", None, Some(&FINDING), None, Some("inline"))
        .expect("finding evidence");
    evidence(0x33, "finding", None, Some(&FINDING), None, None)
        .expect_err("evidence owes a reference or inline text");
    evidence(
        0x34,
        "attempt",
        Some(&ATTEMPT),
        Some(&FINDING),
        Some("ref"),
        None,
    )
    .expect_err("an attempt target cannot carry a finding id");
    evidence(0x35, "attempt", None, None, Some("ref"), None)
        .expect_err("an attempt target owes an attempt id");
    evidence(
        0x36,
        "finding",
        Some(&ATTEMPT),
        Some(&FINDING),
        Some("ref"),
        None,
    )
    .expect_err("a finding target cannot carry an attempt id");
    evidence(0x37, "finding", None, None, Some("ref"), None)
        .expect_err("a finding target owes a finding id");
    evidence(0x38, "bogus", Some(&ATTEMPT), None, Some("ref"), None)
        .expect_err("an unknown target entity is refused");
    evidence(0x39, "attempt", Some(&ATTEMPT), None, Some(""), None)
        .expect_err("an empty reference is refused");

    let external_ref = |id: u8,
                        target: &str,
                        work_item: Option<&[u8]>,
                        task: Option<&[u8]>,
                        stage: Option<&[u8]>,
                        attempt: Option<&[u8]>,
                        finding: Option<&[u8]>,
                        external_id: Option<&str>,
                        url: Option<&str>| {
        conn.execute(
            "INSERT INTO external_refs (id, target_entity, work_item_id, task_id, stage_id, \
             attempt_id, finding_id, system, external_id, url, title, created_at_ms, \
             created_by_actor) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'github', ?8, ?9, NULL, 100, \
             'agent-1')",
            rusqlite::params![
                vec![id; 16],
                target,
                work_item.map(<[u8]>::to_vec),
                task.map(<[u8]>::to_vec),
                stage.map(<[u8]>::to_vec),
                attempt.map(<[u8]>::to_vec),
                finding.map(<[u8]>::to_vec),
                external_id,
                url
            ],
        )
    };

    external_ref(
        0x41,
        "work_item",
        Some(&WORK_ITEM),
        None,
        None,
        None,
        None,
        Some("acme/olorin#7"),
        None,
    )
    .expect("work item ref");
    external_ref(
        0x42,
        "task",
        None,
        Some(&TASK),
        None,
        None,
        None,
        None,
        Some("https://example.com/1"),
    )
    .expect("task ref");
    external_ref(
        0x43,
        "stage",
        None,
        None,
        Some(&STAGE),
        None,
        None,
        Some("1"),
        None,
    )
    .expect("stage ref");
    external_ref(
        0x44,
        "attempt",
        None,
        None,
        None,
        Some(&ATTEMPT),
        None,
        Some("1"),
        None,
    )
    .expect("attempt ref");
    external_ref(
        0x45,
        "finding",
        None,
        None,
        None,
        None,
        Some(&FINDING),
        None,
        Some("https://example.com/2"),
    )
    .expect("finding ref");
    external_ref(
        0x46,
        "work_item",
        Some(&WORK_ITEM),
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .expect_err("a ref owes an external id or a url");
    external_ref(
        0x47,
        "work_item",
        Some(&WORK_ITEM),
        Some(&TASK),
        None,
        None,
        None,
        Some("1"),
        None,
    )
    .expect_err("a work item target cannot carry a task id");
    external_ref(
        0x48,
        "task",
        Some(&WORK_ITEM),
        Some(&TASK),
        None,
        None,
        None,
        Some("1"),
        None,
    )
    .expect_err("a task target cannot carry a work item id");
    external_ref(0x49, "stage", None, None, None, None, None, Some("1"), None)
        .expect_err("a stage target owes a stage id");
    external_ref(
        0x4a,
        "attempt",
        None,
        None,
        None,
        Some(&ATTEMPT),
        Some(&FINDING),
        Some("1"),
        None,
    )
    .expect_err("an attempt target cannot carry a finding id");
    external_ref(
        0x4b,
        "finding",
        None,
        None,
        None,
        None,
        None,
        Some("1"),
        None,
    )
    .expect_err("a finding target owes a finding id");
    external_ref(
        0x4f,
        "task",
        None,
        Some(&TASK),
        Some(&STAGE),
        None,
        None,
        Some("1"),
        None,
    )
    .expect_err("a task target cannot carry a stage id");
    external_ref(
        0x50,
        "stage",
        Some(&WORK_ITEM),
        None,
        Some(&STAGE),
        None,
        None,
        Some("1"),
        None,
    )
    .expect_err("a stage target cannot carry a work item id");
    external_ref(
        0x51,
        "attempt",
        None,
        None,
        Some(&STAGE),
        Some(&ATTEMPT),
        None,
        Some("1"),
        None,
    )
    .expect_err("an attempt target cannot carry a stage id");
    external_ref(
        0x4c,
        "bogus",
        Some(&WORK_ITEM),
        None,
        None,
        None,
        None,
        Some("1"),
        None,
    )
    .expect_err("an unknown target entity is refused");
    external_ref(
        0x4d,
        "work_item",
        Some(&WORK_ITEM),
        None,
        None,
        None,
        None,
        Some(""),
        None,
    )
    .expect_err("an empty external id is refused");
    external_ref(
        0x4e,
        "work_item",
        Some(&WORK_ITEM),
        None,
        None,
        None,
        None,
        None,
        Some(""),
    )
    .expect_err("an empty url is refused");
}

#[test]
fn the_v4_binding_constraints_enforce_one_work_item_per_worktree() {
    let scratch = Scratch::new("bindings");
    let conn = constrained_v4(&scratch);

    let bind = |worktree: &[u8], work_item: &[u8], actor: &str| {
        conn.execute(
            "INSERT INTO worktree_work_item_bindings (worktree_id, work_item_id, bound_at_ms, \
             bound_by_actor) VALUES (?1, ?2, 100, ?3)",
            rusqlite::params![worktree.to_vec(), work_item.to_vec(), actor],
        )
    };

    bind(&WORKTREE, &WORK_ITEM, "agent-1").expect("explicit binding");
    bind(&WORKTREE, &OTHER_WORK_ITEM, "agent-1")
        .expect_err("a worktree holds at most one work item binding");
    bind(&[0xfe_u8; 16], &WORK_ITEM, "agent-1")
        .expect_err("an unknown worktree is refused by the foreign key");
    bind(&[0xfd_u8; 16], &[0xfc_u8; 16], "agent-1")
        .expect_err("an unknown work item is refused by the foreign key");
    bind(&[0xfb_u8; 16], &WORK_ITEM, "").expect_err("an empty actor is refused");

    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM worktree_work_item_bindings",
            [],
            |row| row.get(0),
        )
        .expect("binding count");
    assert_eq!(count, 1, "only the first, valid binding survived");
}
