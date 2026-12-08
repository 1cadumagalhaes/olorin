//! Phase 2 work model — slice 1 tests.
//!
//! Two concerns live here, because they are the same commit's promise:
//!
//! 1. the v2 migration is additive and lossless: a genuine v1 database (the
//!    exact frozen v1 DDL, real registry rows, a real receipt) migrates to v2
//!    without rewriting a single v1 row, and the receipt still replays byte for
//!    byte; a failing DDL statement rolls the whole migration back and leaves
//!    the version behind;
//! 2. work items are created and queried with explicit, already registered
//!    repository ids, validated text, deterministic ordering and the shared
//!    idempotent mutation path.
//!
//! Every test owns a unique temporary directory; nothing is written outside it
//! and no fixture is a copy of the developer's real state database.

use std::fs;
use std::path::{Path, PathBuf};

use olorin::error::{ErrorCode, OlorError};
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{RepositoryId, WorkItemId};
use olorin::models::{
    ActorMetadata, CreateWorkItemRequest, GitLocation, PhysicalGitContext,
    RegisterRepositoryRequest, RegistrationOutcome,
};
use olorin::storage::{Database, SCHEMA_VERSION, SchemaState};
use olorin::version::Version;
use rusqlite::Connection;
use serde_json::json;

/// The frozen v1 DDL, copied verbatim from `docs/implementation-contract.md`
/// §10.3. It is fixture-local on purpose: this is what an existing database on
/// disk already contains, and the migration must accept exactly it.
const V1_FIXTURE_DDL: &str = r#"
CREATE TABLE repositories (
    id                       BLOB    NOT NULL PRIMARY KEY
                                     CHECK (typeof(id) = 'blob' AND length(id) = 16),
    canonical_git_common_dir TEXT    NOT NULL UNIQUE
                                     CHECK (length(canonical_git_common_dir) > 0),
    created_at_ms            INTEGER NOT NULL,
    registered_by_actor      TEXT    NOT NULL,
    registered_by_session    TEXT,
    registered_by_harness    TEXT
) STRICT;

CREATE TABLE repository_remotes (
    repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                       CHECK (length(repository_id) = 16),
    name          TEXT NOT NULL CHECK (length(name) > 0),
    url           TEXT NOT NULL CHECK (length(url) > 0),
    PRIMARY KEY (repository_id, name)
) STRICT;

CREATE INDEX repository_remotes_url ON repository_remotes (url);

CREATE TABLE worktrees (
    id               BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    repository_id    BLOB    NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                             CHECK (length(repository_id) = 16),
    canonical_path   TEXT    NOT NULL CHECK (length(canonical_path) > 0),
    git_dir          TEXT    NOT NULL CHECK (length(git_dir) > 0),
    linked           INTEGER NOT NULL CHECK (linked IN (0, 1)),
    branch           TEXT,
    head_commit      TEXT,
    registered_at_ms INTEGER NOT NULL,
    UNIQUE (repository_id, canonical_path)
) STRICT;

CREATE TABLE idempotency_keys (
    key           TEXT    NOT NULL PRIMARY KEY CHECK (length(key) > 0),
    operation     TEXT    NOT NULL CHECK (length(operation) > 0),
    request_bytes BLOB    NOT NULL,
    response_json BLOB    NOT NULL,
    created_at_ms INTEGER NOT NULL
) STRICT;
"#;

/// The v1 fixture's fixed paths, so the hand-written canonical bytes below are
/// exact rather than interpolated.
const V1_ROOT: &str = "/tmp/olorin-v1-fixture/work";
const V1_GIT_DIR: &str = "/tmp/olorin-v1-fixture/work/.git";
const V1_RECEIPT_KEY: &str = "v1-register-1";
/// v1 repository blob: fixed bytes, so the fixture is reproducible.
const V1_REPOSITORY: [u8; 16] = [0x11; 16];
const V1_WORKTREE: [u8; 16] = [0x22; 16];
const V1_REPOSITORY_TEXT: &str = "repo_11111111-1111-1111-1111-111111111111";
const V1_WORKTREE_TEXT: &str = "wt_22222222-2222-2222-2222-222222222222";
const V1_CREATED_AT_MS: i64 = 1_763_500_000_000;

/// Canonical `repo.register` bytes as the v1 binary wrote them. Hand-written
/// from `docs/implementation-contract.md` §10.5/`storage::codec`, not produced by
/// the code under test: the migration must accept the stored bytes exactly, and
/// the shared mutation runner must not re-encode them.
const V1_REQUESTS_BYTES: &str = concat!(
    r#"{"operation":"repo.register","actor":{"actor":"agent-1","session":null,"harness":null},"#,
    r#""context":{"kind":"worktree","worktree_root":"/tmp/olorin-v1-fixture/work","#,
    r#""git_dir":"/tmp/olorin-v1-fixture/work/.git","#,
    r#""git_common_dir":"/tmp/olorin-v1-fixture/work/.git"}}"#
);

/// The v1 response JSON stored with that receipt, field order and all.
const V1_RESPONSE_JSON: &str = concat!(
    r#"{"repository":{"id":"repo_11111111-1111-1111-1111-111111111111","#,
    r#""canonical_git_common_dir":"/tmp/olorin-v1-fixture/work/.git","#,
    r#""created_at_ms":1763500000000},"worktrees":[{"#,
    r#""id":"wt_22222222-2222-2222-2222-222222222222","#,
    r#""repository_id":"repo_11111111-1111-1111-1111-111111111111","#,
    r#""canonical_path":"/tmp/olorin-v1-fixture/work","#,
    r#""git_dir":"/tmp/olorin-v1-fixture/work/.git","linked":false,"branch":"main","#,
    r#""head_commit":null,"registered_at_ms":1763500000000}]}"#
);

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
            "olorin-phase2-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }

    fn db_path(&self) -> PathBuf {
        self.path.join("olorin.sqlite3")
    }

    fn child(&self, name: &str) -> String {
        self.path.join(name).to_string_lossy().into_owned()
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

fn table_names(db_path: &Path) -> Vec<String> {
    let conn = raw(db_path);
    let mut statement = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .expect("prepare");
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .expect("query")
        .collect::<Result<Vec<_>, _>>()
        .expect("collect")
}

fn count(db_path: &Path, table: &str) -> i64 {
    raw(db_path)
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .expect("count")
}

/// Every row of a table as text, so "unchanged" is provable value by value.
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

fn stored_request_bytes(db_path: &Path, key: &str) -> Vec<u8> {
    raw(db_path)
        .query_row(
            "SELECT request_bytes FROM idempotency_keys WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get(0),
        )
        .expect("request bytes")
}

fn stored_response_json(db_path: &Path, key: &str) -> Vec<u8> {
    raw(db_path)
        .query_row(
            "SELECT response_json FROM idempotency_keys WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get(0),
        )
        .expect("response json")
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

fn registration(key: &str, actor: &str, context: PhysicalGitContext) -> RegisterRepositoryRequest {
    RegisterRepositoryRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: ActorMetadata::parse(actor, None, None).expect("valid actor"),
        context,
    }
}

fn create(db: &mut Database, name: &str) -> RegistrationOutcome {
    db.register_repository(&registration(
        name,
        "agent-1",
        worktree_context(&format!("/src/{name}")),
    ))
    .expect("registration succeeds")
}

fn work_item_request(
    key: &str,
    title: &str,
    description: Option<&str>,
    repository_ids: Vec<RepositoryId>,
) -> CreateWorkItemRequest {
    CreateWorkItemRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: ActorMetadata::parse("agent-1", None, None).expect("valid actor"),
        title: title.to_owned(),
        description: description.map(str::to_owned),
        repository_ids,
    }
}

fn reasons(error: &OlorError) -> &serde_json::Value {
    &error.details()["reason"]
}

/// Write the genuine v1 fixture: frozen v1 DDL, one repository, one worktree and
/// one receipt whose bytes and response were produced by the v1 binary.
fn write_v1_fixture(db_path: &Path) {
    let conn = raw(db_path);
    conn.execute_batch(V1_FIXTURE_DDL).expect("v1 DDL");
    conn.pragma_update(None, "user_version", 1_i64)
        .expect("v1 version");
    conn.execute(
        "INSERT INTO repositories (id, canonical_git_common_dir, created_at_ms, \
         registered_by_actor, registered_by_session, registered_by_harness) \
         VALUES (?1, ?2, ?3, 'agent-1', 'session-1', NULL)",
        rusqlite::params![V1_REPOSITORY.to_vec(), V1_GIT_DIR, V1_CREATED_AT_MS],
    )
    .expect("v1 repository");
    conn.execute(
        "INSERT INTO repository_remotes (repository_id, name, url) VALUES (?1, 'origin', ?2)",
        rusqlite::params![
            V1_REPOSITORY.to_vec(),
            "https://example.com/acme/olorin.git"
        ],
    )
    .expect("v1 remote");
    conn.execute(
        "INSERT INTO worktrees (id, repository_id, canonical_path, git_dir, linked, branch, \
         head_commit, registered_at_ms) VALUES (?1, ?2, ?3, ?4, 0, 'main', NULL, ?5)",
        rusqlite::params![
            V1_WORKTREE.to_vec(),
            V1_REPOSITORY.to_vec(),
            V1_ROOT,
            V1_GIT_DIR,
            V1_CREATED_AT_MS
        ],
    )
    .expect("v1 worktree");
    conn.execute(
        "INSERT INTO idempotency_keys (key, operation, request_bytes, response_json, \
         created_at_ms) VALUES (?1, 'repo.register', ?2, ?3, ?4)",
        rusqlite::params![
            V1_RECEIPT_KEY,
            V1_REQUESTS_BYTES.as_bytes().to_vec(),
            V1_RESPONSE_JSON.as_bytes().to_vec(),
            V1_CREATED_AT_MS
        ],
    )
    .expect("v1 receipt");
}

/// The v1 rows, in a stable order, for before/after comparison.
fn v1_rows(db_path: &Path) -> Vec<(&'static str, Vec<String>)> {
    vec![
        (
            "repositories",
            dump(
                db_path,
                "SELECT id, canonical_git_common_dir, created_at_ms, registered_by_actor, \
                 registered_by_session, registered_by_harness FROM repositories ORDER BY id",
            ),
        ),
        (
            "repository_remotes",
            dump(
                db_path,
                "SELECT repository_id, name, url FROM repository_remotes ORDER BY name",
            ),
        ),
        (
            "worktrees",
            dump(
                db_path,
                "SELECT id, repository_id, canonical_path, git_dir, linked, branch, \
                 head_commit, registered_at_ms FROM worktrees ORDER BY id",
            ),
        ),
        (
            "idempotency_keys",
            dump(
                db_path,
                "SELECT key, operation, request_bytes, response_json, created_at_ms \
                 FROM idempotency_keys ORDER BY key",
            ),
        ),
    ]
}

fn v1_replay_request() -> RegisterRepositoryRequest {
    registration(V1_RECEIPT_KEY, "agent-1", worktree_context(V1_ROOT))
}

// ---------------------------------------------------------------------------
// Migration: v1 → v2 is additive and lossless
// ---------------------------------------------------------------------------

#[test]
fn a_v1_database_migrates_to_v2_and_still_replays_its_receipt_byte_for_byte() {
    let scratch = Scratch::new("v1-migrate");
    let db_path = scratch.db_path();
    write_v1_fixture(&db_path);
    let before = v1_rows(&db_path);
    assert_eq!(user_version(&db_path), 1);
    // The fixture's fixed blobs and their canonical text agree.
    assert_eq!(
        RepositoryId::from_blob(&V1_REPOSITORY)
            .expect("repo id")
            .to_string(),
        V1_REPOSITORY_TEXT
    );
    assert_eq!(
        olorin::ids::WorktreeId::from_blob(&V1_WORKTREE)
            .expect("worktree id")
            .to_string(),
        V1_WORKTREE_TEXT
    );

    // A read handle classifies v1 as older and never migrates it.
    let reader = Database::open_read_only(&db_path).expect("read path opens");
    assert_eq!(
        reader.schema_state().expect("state"),
        SchemaState::Older {
            found: 1,
            required: SCHEMA_VERSION
        }
    );
    drop(reader);
    assert_eq!(user_version(&db_path), 1, "reads never migrate");
    assert_eq!(v1_rows(&db_path), before, "reads never rewrite a v1 row");

    // The write path performs the additive migration.
    let mut db = Database::open_read_write(&db_path).expect("v1 migrates");
    assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(journal_mode(&db_path).to_lowercase(), "wal");
    assert_eq!(v1_rows(&db_path), before, "no v1 row may change");
    assert_eq!(
        table_names(&db_path),
        vec![
            "attempt_blockers".to_owned(),
            "attempt_evidence_waivers".to_owned(),
            "attempts".to_owned(),
            "claims".to_owned(),
            "evidence".to_owned(),
            "evidence_artifacts".to_owned(),
            "external_refs".to_owned(),
            "findings".to_owned(),
            "idempotency_keys".to_owned(),
            "repositories".to_owned(),
            "repository_remotes".to_owned(),
            "stage_assignments".to_owned(),
            "stage_deferrals".to_owned(),
            "stage_dependencies".to_owned(),
            "stage_supersessions".to_owned(),
            "stages".to_owned(),
            "task_closures".to_owned(),
            "task_deferrals".to_owned(),
            "task_editors".to_owned(),
            "task_policy_snapshots".to_owned(),
            "tasks".to_owned(),
            "verification_baselines".to_owned(),
            "verification_runs".to_owned(),
            "verification_waivers".to_owned(),
            "work_item_repositories".to_owned(),
            "work_items".to_owned(),
            "worktree_work_item_bindings".to_owned(),
            "worktrees".to_owned(),
        ],
        "the migration adds all tables through schema v7"
    );
    for table in [
        "work_items",
        "work_item_repositories",
        "tasks",
        "task_editors",
        "stages",
        "stage_dependencies",
    ] {
        assert_eq!(count(&db_path, table), 0, "{table} starts empty");
    }

    // The v1 receipt replays: same bytes in, identical stored JSON out.
    let replayed = db
        .register_repository(&v1_replay_request())
        .expect("a v1 receipt must still replay");
    assert!(replayed.replayed);
    assert_eq!(
        serde_json::to_string(&replayed).expect("json"),
        V1_RESPONSE_JSON
    );
    assert_eq!(
        stored_request_bytes(&db_path, V1_RECEIPT_KEY),
        V1_REQUESTS_BYTES.as_bytes(),
        "replay must not re-encode the stored v1 request"
    );
    assert_eq!(
        stored_response_json(&db_path, V1_RECEIPT_KEY),
        V1_RESPONSE_JSON.as_bytes()
    );
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 1);
    assert_eq!(count(&db_path, "idempotency_keys"), 1);
    assert_eq!(v1_rows(&db_path), before, "replay writes no row either");
}

#[test]
fn a_failing_v2_statement_rolls_the_whole_migration_back() {
    let scratch = Scratch::new("v1-ddl-rollback");
    let db_path = scratch.db_path();
    write_v1_fixture(&db_path);
    let before = v1_rows(&db_path);
    {
        // A view named like a v2 table is not a table, so the pre-check does not
        // refuse it; SQLite fails at `CREATE TABLE stages`, after work_items,
        // work_item_repositories, tasks and task_editors were already created in
        // the same transaction. Everything must roll back.
        let conn = raw(&db_path);
        conn.execute_batch("CREATE VIEW stages AS SELECT 1 AS n;")
            .expect("colliding view");
    }

    let error = Database::open_read_write(&db_path).expect_err("v2 DDL cannot succeed");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(user_version(&db_path), 1, "the version must not advance");
    assert_eq!(
        table_names(&db_path),
        vec![
            "idempotency_keys".to_owned(),
            "repositories".to_owned(),
            "repository_remotes".to_owned(),
            "worktrees".to_owned(),
        ],
        "no partially created v2 table may survive"
    );
    assert_eq!(v1_rows(&db_path), before, "v1 rows are untouched");
    let views: i64 = raw(&db_path)
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'view' AND name = 'stages'",
            [],
            |row| row.get(0),
        )
        .expect("view count");
    assert_eq!(views, 1, "the pre-existing object is untouched");

    // The next open still sees a v1 database that can be migrated once the
    // collision is gone, and the fixture's receipt is still intact.
    raw(&db_path)
        .execute_batch("DROP VIEW stages;")
        .expect("drop view");
    let db = Database::open_read_write(&db_path).expect("v1 migrates after cleanup");
    assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(v1_rows(&db_path), before);
}

#[test]
fn a_v1_database_holding_a_v2_name_is_refused_as_a_collision() {
    let scratch = Scratch::new("v1-collision");
    let db_path = scratch.db_path();
    write_v1_fixture(&db_path);
    let before = v1_rows(&db_path);
    {
        let conn = raw(&db_path);
        conn.execute_batch(
            "CREATE TABLE work_items (id BLOB NOT NULL PRIMARY KEY, note TEXT) STRICT;",
        )
        .expect("colliding table");
    }

    let error = Database::open_read_write(&db_path).expect_err("collision is refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("schema_collision"));
    assert_eq!(error.details()["name"], json!("work_items"));
    assert_eq!(user_version(&db_path), 1);

    // Everything that existed before the refusal is untouched, including the
    // foreign table's own shape and the v1 rows.
    let conn = raw(&db_path);
    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('work_items')",
            [],
            |row| row.get(0),
        )
        .expect("columns");
    assert_eq!(columns, 2);
    drop(conn);
    assert_eq!(
        table_names(&db_path),
        vec![
            "idempotency_keys".to_owned(),
            "repositories".to_owned(),
            "repository_remotes".to_owned(),
            "work_items".to_owned(),
            "worktrees".to_owned(),
        ]
    );
    assert_eq!(v1_rows(&db_path), before);
}

#[test]
fn a_current_database_missing_a_v2_table_is_refused() {
    let scratch = Scratch::new("v2-incomplete");
    let db_path = scratch.db_path();
    drop(Database::open_read_write(&db_path).expect("write path opens"));
    raw(&db_path)
        .execute_batch("DROP TABLE stage_dependencies;")
        .expect("damage the schema");

    let error = Database::open_read_write(&db_path).expect_err("incomplete v2 is refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("schema_incomplete"));
    assert_eq!(error.details()["table"], json!("stage_dependencies"));

    raw(&db_path)
        .execute_batch("CREATE VIEW stage_dependencies AS SELECT 1;")
        .expect("substitute a view without restoring the missing table");
    let error = Database::open_read_write(&db_path).expect_err("a view is not a table");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("schema_incomplete"));
    assert_eq!(error.details()["table"], json!("stage_dependencies"));
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(count(&db_path, "work_items"), 0);
}

// ---------------------------------------------------------------------------
// Work items: creation, associations, ordering, validation
// ---------------------------------------------------------------------------

#[test]
fn work_items_are_created_with_explicit_associations_and_version_one() {
    let scratch = Scratch::new("work-create");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    let alpha = create(&mut db, "alpha").repository;
    let beta = create(&mut db, "beta").repository;

    // Order and duplicates carry no meaning; the association set is stored once.
    let outcome = db
        .create_work_item(&work_item_request(
            "work-1",
            "Ship the work model",
            Some("multi-line\nbody"),
            vec![beta.id, alpha.id, beta.id],
        ))
        .expect("work item is created");

    assert!(!outcome.replayed);
    assert!(outcome.work_item.id.to_string().starts_with("work_"));
    assert_eq!(outcome.work_item.title, "Ship the work model");
    assert_eq!(
        outcome.work_item.description.as_deref(),
        Some("multi-line\nbody")
    );
    assert_eq!(outcome.work_item.version, Version::INITIAL);
    assert_eq!(outcome.repositories.len(), 2);
    assert_eq!(
        outcome.repositories[0].canonical_git_common_dir,
        alpha.canonical_git_common_dir
    );
    assert_eq!(
        outcome.repositories[1].canonical_git_common_dir,
        beta.canonical_git_common_dir
    );

    assert_eq!(count(&db_path, "work_items"), 1);
    assert_eq!(count(&db_path, "work_item_repositories"), 2);
    let stored = db
        .describe_work_item(outcome.work_item.id)
        .expect("describe");
    assert_eq!(stored.work_item, outcome.work_item);
    assert_eq!(stored.repositories, outcome.repositories);
    assert_eq!(
        db.list_work_items(None).expect("list"),
        vec![stored.clone()]
    );
    assert_eq!(
        db.list_work_items(Some(alpha.id)).expect("list"),
        vec![stored]
    );
}

#[test]
fn a_work_item_needs_no_repository_and_rejects_unknown_ones_atomically() {
    let scratch = Scratch::new("work-repository-validation");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    // Zero repositories is valid.
    let bare = db
        .create_work_item(&work_item_request("work-empty", "Standalone", None, vec![]))
        .expect("zero repositories is valid");
    assert!(bare.repositories.is_empty());
    assert_eq!(count(&db_path, "work_item_repositories"), 0);

    // An unknown repository id fails the whole creation.
    let unknown = RepositoryId::generate();
    let error = db
        .create_work_item(&work_item_request(
            "work-unknown",
            "Broken",
            None,
            vec![unknown],
        ))
        .expect_err("unknown repository is rejected");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["reason"], json!("unknown_repository"));
    assert_eq!(error.details()["id"], json!(unknown.to_string()));
    assert_eq!(error.exit_code(), 3);

    assert_eq!(count(&db_path, "work_items"), 1, "no partial work item");
    assert_eq!(count(&db_path, "work_item_repositories"), 0);
    let receipts: i64 = raw(&db_path)
        .query_row(
            "SELECT COUNT(*) FROM idempotency_keys WHERE key = 'work-unknown'",
            [],
            |row| row.get(0),
        )
        .expect("receipt count");
    assert_eq!(receipts, 0, "a failed creation leaves no receipt");
}

#[test]
fn replay_is_byte_identical_and_a_different_payload_conflicts() {
    let scratch = Scratch::new("work-replay");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let alpha = create(&mut db, "alpha").repository;

    let first = db
        .create_work_item(&work_item_request(
            "same-key",
            "Title",
            None,
            vec![alpha.id],
        ))
        .expect("created");
    // Same key, same effective request written in a different order.
    let second = db
        .create_work_item(&work_item_request(
            "same-key",
            "Title",
            None,
            vec![alpha.id, alpha.id],
        ))
        .expect("replayed");
    assert!(!first.replayed);
    assert!(second.replayed);
    assert_eq!(first.work_item, second.work_item);
    assert_eq!(
        serde_json::to_string(&first).expect("json"),
        serde_json::to_string(&second).expect("json"),
        "replay must be byte-identical"
    );
    assert_eq!(count(&db_path, "work_items"), 1);
    assert_eq!(count(&db_path, "work_item_repositories"), 1);

    // A different payload on the same key is a conflict, and writes nothing.
    let error = db
        .create_work_item(&work_item_request("same-key", "Other", None, vec![]))
        .expect_err("different payload conflicts");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.details()["stored_operation"], json!("work.create"));
    assert_eq!(error.details()["requested_operation"], json!("work.create"));
    assert_eq!(count(&db_path, "work_items"), 1);
    assert_eq!(count(&db_path, "work_item_repositories"), 1);
}

#[test]
fn one_key_shared_across_operations_is_a_conflict_in_both_directions() {
    let scratch = Scratch::new("work-cross-operation");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    db.create_work_item(&work_item_request("shared-key", "Title", None, vec![]))
        .expect("work item is created");
    let root = scratch.child("shared");
    let error = db
        .register_repository(&registration(
            "shared-key",
            "agent-1",
            worktree_context(&root),
        ))
        .expect_err("the key already belongs to work.create");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.details()["stored_operation"], json!("work.create"));
    assert_eq!(
        error.details()["requested_operation"],
        json!("repo.register")
    );
    assert_eq!(count(&db_path, "repositories"), 0);

    db.register_repository(&registration(
        "register-key",
        "agent-1",
        worktree_context(&root),
    ))
    .expect("registration succeeds");
    let error = db
        .create_work_item(&work_item_request("register-key", "Title", None, vec![]))
        .expect_err("the key already belongs to repo.register");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.details()["stored_operation"], json!("repo.register"));
    assert_eq!(error.details()["requested_operation"], json!("work.create"));
    assert_eq!(count(&db_path, "work_items"), 1);
}

#[test]
fn work_titles_and_descriptions_are_validated_at_the_storage_boundary() {
    let scratch = Scratch::new("work-validation");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    for (title, description) in [
        ("", None),
        (" padded", None),
        ("line\nbreak", None),
        ("ok", Some("")),
        ("ok", Some(" ends with space ")),
        ("ok", Some("bell\u{7}")),
    ] {
        let error = db
            .create_work_item(&work_item_request("invalid", title, description, vec![]))
            .expect_err("invalid text is rejected");
        assert_eq!(error.code(), ErrorCode::Usage, "title={title:?}");
        assert_eq!(error.exit_code(), 2);
        assert!(error.details()["field"].is_string());
    }

    let long_title = "t".repeat(201);
    let error = db
        .create_work_item(&work_item_request("long", &long_title, None, vec![]))
        .expect_err("overlong title is rejected");
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["field"], json!("title"));

    assert_eq!(count(&db_path, "work_items"), 0);
    assert_eq!(count(&db_path, "idempotency_keys"), 0);
}

#[test]
fn work_list_is_stably_ordered_filters_per_repository_and_never_writes() {
    let scratch = Scratch::new("work-list");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let alpha = create(&mut db, "alpha").repository;
    let beta = create(&mut db, "beta").repository;

    let first = db
        .create_work_item(&work_item_request("w1", "one", None, vec![alpha.id]))
        .expect("created");
    let second = db
        .create_work_item(&work_item_request(
            "w2",
            "two",
            None,
            vec![alpha.id, beta.id],
        ))
        .expect("created");
    let third = db
        .create_work_item(&work_item_request("w3", "three", None, vec![]))
        .expect("created");

    let all = db.list_work_items(None).expect("list");
    assert_eq!(all.len(), 3);
    // `created_at_ms` can collide; the id is the deterministic tie-break.
    let mut expected = all.clone();
    expected.sort_by(|left, right| {
        left.work_item
            .created_at_ms
            .cmp(&right.work_item.created_at_ms)
            .then_with(|| left.work_item.id.cmp(&right.work_item.id))
    });
    assert_eq!(all, expected, "list order is creation time, then id");

    let by_alpha = db.list_work_items(Some(alpha.id)).expect("filtered list");
    let mut ids: Vec<WorkItemId> = by_alpha.iter().map(|entry| entry.work_item.id).collect();
    ids.sort();
    let mut expected_ids = vec![first.work_item.id, second.work_item.id];
    expected_ids.sort();
    assert_eq!(ids, expected_ids);
    assert_eq!(by_alpha.len(), 2);
    assert_eq!(
        by_alpha
            .iter()
            .find(|entry| entry.work_item.id == second.work_item.id)
            .expect("second item")
            .repositories
            .len(),
        2
    );

    let by_beta = db.list_work_items(Some(beta.id)).expect("filtered list");
    assert_eq!(by_beta.len(), 1);
    assert_eq!(by_beta[0].work_item.id, second.work_item.id);

    let unknown = RepositoryId::generate();
    assert!(
        db.list_work_items(Some(unknown))
            .expect("unknown repository filter is empty")
            .is_empty()
    );

    // Listing never writes a row or a receipt.
    let receipts_before = count(&db_path, "idempotency_keys");
    let work_items_before = count(&db_path, "work_items");
    let version_before = user_version(&db_path);
    let snapshot_a = serde_json::to_string(&db.list_work_items(None).expect("list")).expect("json");
    let snapshot_b = serde_json::to_string(&db.list_work_items(None).expect("list")).expect("json");
    assert_eq!(snapshot_a, snapshot_b, "listing is stable JSON");
    assert_eq!(count(&db_path, "idempotency_keys"), receipts_before);
    assert_eq!(count(&db_path, "work_items"), work_items_before);
    assert_eq!(user_version(&db_path), version_before);

    // A read-only handle produces the same answer; the third item has no
    // repository, which is a valid, printable state.
    let reader = Database::open_read_only(&db_path).expect("read path opens");
    assert_eq!(
        serde_json::to_string(&reader.list_work_items(None).expect("list")).expect("json"),
        snapshot_a
    );
    assert_eq!(
        reader
            .describe_work_item(third.work_item.id)
            .expect("describe")
            .repositories,
        Vec::new()
    );
    drop(reader);
}

#[test]
fn work_show_reports_not_found_and_creation_needs_a_write_handle() {
    let scratch = Scratch::new("work-errors");
    let db_path = scratch.db_path();
    let db = Database::open_read_write(&db_path).expect("write path opens");

    let unknown = WorkItemId::generate();
    let error = db.describe_work_item(unknown).expect_err("unknown id");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["entity"], json!("work item"));
    assert_eq!(error.details()["id"], json!(unknown.to_string()));
    assert_eq!(error.exit_code(), 3);

    drop(db);
    let mut reader = Database::open_read_only(&db_path).expect("read path opens");
    let error = reader
        .create_work_item(&work_item_request("readonly", "Title", None, vec![]))
        .expect_err("a read-only handle cannot create");
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(count(&db_path, "work_items"), 0);
}

#[test]
fn a_receipt_for_work_creation_stores_its_own_operation_and_response() {
    let scratch = Scratch::new("work-receipt");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let created = db
        .create_work_item(&work_item_request("receipt", "Title", None, vec![]))
        .expect("created");

    let (operation, response): (String, Vec<u8>) = raw(&db_path)
        .query_row(
            "SELECT operation, response_json FROM idempotency_keys WHERE key = 'receipt'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("receipt");
    assert_eq!(operation, "work.create");
    assert_eq!(
        String::from_utf8(response).expect("utf-8"),
        serde_json::to_string(&created).expect("json"),
        "the receipt stores exactly the document that was returned"
    );
    assert_eq!(
        dump(
            &db_path,
            "SELECT operation, created_at_ms > 0 FROM idempotency_keys ORDER BY key"
        ),
        vec!["Text(\"work.create\") | Integer(1)".to_owned()]
    );
}
