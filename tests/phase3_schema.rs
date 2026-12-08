//! Phase 3 schema v3 — additive migrations, collisions and SQLite constraints.
//!
//! Three concerns live here, because they are the same commit's promise:
//!
//! 1. the v3 migration is additive and lossless in every direction the contract
//!    allows: a fresh file initialises `0 → 3`, a genuine v1 database migrates
//!    `1 → 3`, a genuine v2 database migrates `2 → 3`, and neither rewrites a
//!    single stored row or idempotency receipt;
//! 2. older databases are read-only `migration_required` and newer databases are
//!    refused as `schema_too_new`, without modifying the file or its version;
//! 3. the v3 `CHECK` constraints and partial unique indexes refuse the
//!    contradictory rows the execution state machine must never observe, even
//!    when the write bypasses the binary.
//!
//! The v1 and v2 DDL below are fixture-local on purpose: they are copied
//! verbatim from `docs/implementation-contract.md` §10.3 and
//! `docs/phase-2-contract.md` §3.1, because that is what already exists on disk.
//! The v3 schema is created through [`Database`], so the fixture cannot drift
//! from the binary that writes it.
//!
//! Every test owns a unique temporary directory; nothing is written outside it
//! and no fixture is a copy of the developer's real state database.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::error::ErrorCode;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::RepositoryId;
use olorin::models::{
    ActorMetadata, CreateWorkItemRequest, GitLocation, PhysicalGitContext,
    RegisterRepositoryRequest,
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

/// The five tables v3 adds.
const V3_TABLES: [&str; 5] = [
    "task_closures",
    "stage_assignments",
    "stage_supersessions",
    "attempts",
    "claims",
];

/// The seven indexes v3 adds; three of them are partial unique constraints.
const V3_INDEXES: [&str; 7] = [
    "stage_assignments_task",
    "stage_supersessions_task",
    "attempts_task_stage",
    "attempts_one_accepted_per_stage",
    "attempts_one_pending_review_per_stage",
    "claims_one_open_per_stage",
    "claims_open_by_task",
];

/// The frozen v1 DDL, verbatim from `docs/implementation-contract.md` §10.3.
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

/// The frozen v2 DDL, verbatim from `docs/phase-2-contract.md` §3.1.
const V2_FIXTURE_DDL: &str = r#"
CREATE TABLE work_items (
    id                 BLOB    NOT NULL PRIMARY KEY
                               CHECK (typeof(id) = 'blob' AND length(id) = 16),
    title              TEXT    NOT NULL CHECK (length(title) > 0),
    description        TEXT,
    version            INTEGER NOT NULL CHECK (version > 0),
    created_at_ms      INTEGER NOT NULL,
    created_by_actor   TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session TEXT,
    created_by_harness TEXT
) STRICT;

CREATE INDEX work_items_created ON work_items (created_at_ms, id);

CREATE TABLE work_item_repositories (
    work_item_id  BLOB NOT NULL REFERENCES work_items(id) ON DELETE RESTRICT
                       CHECK (length(work_item_id) = 16),
    repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                       CHECK (length(repository_id) = 16),
    PRIMARY KEY (work_item_id, repository_id)
) STRICT;

CREATE INDEX work_item_repositories_repository
    ON work_item_repositories (repository_id, work_item_id);

CREATE TABLE tasks (
    id                      BLOB    NOT NULL PRIMARY KEY
                                    CHECK (typeof(id) = 'blob' AND length(id) = 16),
    work_item_id            BLOB    NOT NULL REFERENCES work_items(id) ON DELETE RESTRICT
                                    CHECK (length(work_item_id) = 16),
    title                   TEXT    NOT NULL CHECK (length(title) > 0),
    description             TEXT,
    owner_actor             TEXT    NOT NULL CHECK (length(owner_actor) > 0),
    default_approver_actor  TEXT,
    version                 INTEGER NOT NULL CHECK (version > 0),
    created_at_ms           INTEGER NOT NULL,
    created_by_actor        TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session      TEXT,
    created_by_harness      TEXT
) STRICT;

CREATE INDEX tasks_work_item ON tasks (work_item_id, created_at_ms, id);

CREATE TABLE task_editors (
    task_id BLOB NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT
                 CHECK (length(task_id) = 16),
    actor   TEXT NOT NULL CHECK (length(actor) > 0),
    PRIMARY KEY (task_id, actor)
) STRICT;

CREATE TABLE stages (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    task_id             BLOB    NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT
                                CHECK (length(task_id) = 16),
    title               TEXT    NOT NULL CHECK (length(title) > 0),
    description         TEXT,
    required            INTEGER NOT NULL CHECK (required IN (0, 1)),
    approver_actor      TEXT,
    definition_revision INTEGER NOT NULL CHECK (definition_revision > 0),
    version             INTEGER NOT NULL CHECK (version > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    UNIQUE (task_id, id)
) STRICT;

CREATE INDEX stages_task ON stages (task_id, created_at_ms, id);

CREATE TABLE stage_dependencies (
    task_id             BLOB    NOT NULL CHECK (length(task_id) = 16),
    stage_id            BLOB    NOT NULL CHECK (length(stage_id) = 16),
    depends_on_stage_id BLOB    NOT NULL CHECK (length(depends_on_stage_id) = 16),
    created_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (stage_id, depends_on_stage_id),
    CHECK (stage_id <> depends_on_stage_id),
    FOREIGN KEY (task_id, stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, depends_on_stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_dependencies_predecessor
    ON stage_dependencies (task_id, depends_on_stage_id);
"#;

// ---------------------------------------------------------------------------
// Fixture values: fixed blobs, so every canonical byte string below is exact.
// ---------------------------------------------------------------------------

const V1_ROOT: &str = "/tmp/olorin-v1-fixture/work";
const V1_GIT_DIR: &str = "/tmp/olorin-v1-fixture/work/.git";
const V1_RECEIPT_KEY: &str = "v1-register-1";
const V1_REPOSITORY: [u8; 16] = [0x11; 16];
const V1_WORKTREE: [u8; 16] = [0x22; 16];
const V1_CREATED_AT_MS: i64 = 1_763_500_000_000;

const V2_WORK_ITEM: [u8; 16] = [0x33; 16];
const V2_TASK: [u8; 16] = [0x44; 16];
const V2_STAGE_FIRST: [u8; 16] = [0x55; 16];
const V2_STAGE_SECOND: [u8; 16] = [0x66; 16];
const V2_RECEIPT_KEY: &str = "v2-work-1";

/// Canonical `repo.register` bytes as the v1 binary wrote them (§10.5).
const V1_REQUEST_BYTES: &str = concat!(
    r#"{"operation":"repo.register","actor":{"actor":"agent-1","session":null,"harness":null},"#,
    r#""context":{"kind":"worktree","worktree_root":"/tmp/olorin-v1-fixture/work","#,
    r#""git_dir":"/tmp/olorin-v1-fixture/work/.git","#,
    r#""git_common_dir":"/tmp/olorin-v1-fixture/work/.git"}}"#
);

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

/// Canonical `work.create` bytes as the v2 binary wrote them (§6.3).
const V2_REQUEST_BYTES: &str = concat!(
    r#"{"operation":"work.create","actor":{"actor":"agent-1","session":null,"harness":null},"#,
    r#""title":"Ship the work model","description":null,"#,
    r#""repository_ids":["repo_11111111-1111-1111-1111-111111111111"]}"#
);

const V2_RESPONSE_JSON: &str = concat!(
    r#"{"work_item":{"id":"work_33333333-3333-3333-3333-333333333333","#,
    r#""title":"Ship the work model","description":null,"version":1,"#,
    r#""created_at_ms":1763500000000},"repositories":[{"#,
    r#""id":"repo_11111111-1111-1111-1111-111111111111","#,
    r#""canonical_git_common_dir":"/tmp/olorin-v1-fixture/work/.git","#,
    r#""created_at_ms":1763500000000}]}"#
);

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
            "olorin-phase3-schema-{label}-{}-{unique}-{nanos}",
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

fn stored_bytes(db_path: &Path, key: &str, column: &str) -> Vec<u8> {
    raw(db_path)
        .query_row(
            &format!("SELECT {column} FROM idempotency_keys WHERE key = ?1"),
            rusqlite::params![key],
            |row| row.get(0),
        )
        .expect("stored receipt column")
}

/// Write the genuine v1 fixture: frozen v1 DDL, one repository with a remote,
/// one worktree and one receipt whose bytes came from the v1 binary.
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
            V1_REQUEST_BYTES.as_bytes().to_vec(),
            V1_RESPONSE_JSON.as_bytes().to_vec(),
            V1_CREATED_AT_MS
        ],
    )
    .expect("v1 receipt");
}

/// Write a genuine v2 fixture: the v1 rows above, the v2 DDL, one work item
/// associated with the v1 repository, one task with two editors, two stages,
/// one dependency and one real `work.create` receipt.
fn write_v2_fixture(db_path: &Path) {
    write_v1_fixture(db_path);
    let conn = raw(db_path);
    conn.execute_batch(V2_FIXTURE_DDL).expect("v2 DDL");
    conn.pragma_update(None, "user_version", 2_i64)
        .expect("v2 version");
    conn.execute(
        "INSERT INTO work_items (id, title, description, version, created_at_ms, \
         created_by_actor, created_by_session) VALUES (?1, 'Ship the work model', NULL, 1, ?2, \
         'agent-1', 'session-1')",
        rusqlite::params![V2_WORK_ITEM.to_vec(), V1_CREATED_AT_MS],
    )
    .expect("v2 work item");
    conn.execute(
        "INSERT INTO work_item_repositories (work_item_id, repository_id) VALUES (?1, ?2)",
        rusqlite::params![V2_WORK_ITEM.to_vec(), V1_REPOSITORY.to_vec()],
    )
    .expect("v2 association");
    conn.execute(
        "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
         default_approver_actor, version, created_at_ms, created_by_actor) \
         VALUES (?1, ?2, 'task', 'body', 'agent-1', 'reviewer', 2, ?3, 'agent-1')",
        rusqlite::params![V2_TASK.to_vec(), V2_WORK_ITEM.to_vec(), V1_CREATED_AT_MS],
    )
    .expect("v2 task");
    for editor in ["editor-2", "editor-1"] {
        conn.execute(
            "INSERT INTO task_editors (task_id, actor) VALUES (?1, ?2)",
            rusqlite::params![V2_TASK.to_vec(), editor],
        )
        .expect("v2 editor");
    }
    for (stage, title, required, approver, revision, version) in [
        (V2_STAGE_FIRST, "first", 1_i64, None, 2_i64, 3_i64),
        (
            V2_STAGE_SECOND,
            "second",
            0_i64,
            Some("reviewer"),
            1_i64,
            1_i64,
        ),
    ] {
        conn.execute(
            "INSERT INTO stages (id, task_id, title, description, required, approver_actor, \
             definition_revision, version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, ?3, NULL, ?4, ?5, ?6, ?7, ?8, 'agent-1')",
            rusqlite::params![
                stage.to_vec(),
                V2_TASK.to_vec(),
                title,
                required,
                approver,
                revision,
                version,
                V1_CREATED_AT_MS
            ],
        )
        .expect("v2 stage");
    }
    conn.execute(
        "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, created_at_ms) \
         VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            V2_TASK.to_vec(),
            V2_STAGE_FIRST.to_vec(),
            V2_STAGE_SECOND.to_vec(),
            V1_CREATED_AT_MS
        ],
    )
    .expect("v2 dependency");
    conn.execute(
        "INSERT INTO idempotency_keys (key, operation, request_bytes, response_json, \
         created_at_ms) VALUES (?1, 'work.create', ?2, ?3, ?4)",
        rusqlite::params![
            V2_RECEIPT_KEY,
            V2_REQUEST_BYTES.as_bytes().to_vec(),
            V2_RESPONSE_JSON.as_bytes().to_vec(),
            V1_CREATED_AT_MS
        ],
    )
    .expect("v2 receipt");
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
                "SELECT id, repository_id, canonical_path, git_dir, linked, branch, head_commit, \
                 registered_at_ms FROM worktrees ORDER BY id",
            ),
        ),
    ]
}

/// The v2 rows, in a stable order, for before/after comparison.
fn v2_rows(db_path: &Path) -> Vec<(&'static str, Vec<String>)> {
    vec![
        (
            "work_items",
            dump(
                db_path,
                "SELECT id, title, description, version, created_at_ms, created_by_actor, \
                 created_by_session, created_by_harness FROM work_items ORDER BY id",
            ),
        ),
        (
            "work_item_repositories",
            dump(
                db_path,
                "SELECT work_item_id, repository_id FROM work_item_repositories \
                 ORDER BY repository_id",
            ),
        ),
        (
            "tasks",
            dump(
                db_path,
                "SELECT id, work_item_id, title, description, owner_actor, \
                 default_approver_actor, version, created_at_ms, created_by_actor \
                 FROM tasks ORDER BY id",
            ),
        ),
        (
            "task_editors",
            dump(
                db_path,
                "SELECT task_id, actor FROM task_editors ORDER BY actor",
            ),
        ),
        (
            "stages",
            dump(
                db_path,
                "SELECT id, task_id, title, description, required, approver_actor, \
                 definition_revision, version, created_at_ms FROM stages ORDER BY id",
            ),
        ),
        (
            "stage_dependencies",
            dump(
                db_path,
                "SELECT task_id, stage_id, depends_on_stage_id, created_at_ms \
                 FROM stage_dependencies ORDER BY stage_id",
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

fn registration(key: &str, context: PhysicalGitContext) -> RegisterRepositoryRequest {
    RegisterRepositoryRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: ActorMetadata::parse("agent-1", None, None).expect("valid actor"),
        context,
    }
}

fn work_item_request(
    key: &str,
    title: &str,
    repository_ids: Vec<RepositoryId>,
) -> CreateWorkItemRequest {
    CreateWorkItemRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid key"),
        actor: ActorMetadata::parse("agent-1", None, None).expect("valid actor"),
        title: title.to_owned(),
        description: None,
        repository_ids,
    }
}

fn reasons(error: &olorin::error::OlorError) -> &serde_json::Value {
    &error.details()["reason"]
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
    for index in V3_INDEXES {
        assert!(indexes.iter().any(|name| name == index), "missing {index}");
    }

    // A second open is a no-op: no duplicated DDL, same version, same tables.
    drop(Database::open_read_write(&db_path).expect("second open"));
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(table_names(&db_path), expected);
}

// ---------------------------------------------------------------------------
// v1 → v3 and v2 → v3: additive and lossless
// ---------------------------------------------------------------------------

#[test]
fn a_v1_database_migrates_directly_to_v3_and_replays_its_receipt_byte_for_byte() {
    let scratch = Scratch::new("v1-to-v3");
    let db_path = scratch.db_path();
    write_v1_fixture(&db_path);
    let before = v1_rows(&db_path);
    let bytes_before = fs::read(&db_path).expect("read the fixture");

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
    assert_eq!(
        fs::read(&db_path).expect("reread"),
        bytes_before,
        "a read-only open must not modify the file"
    );

    // The write path performs both additive migrations in one transaction.
    let mut db = Database::open_read_write(&db_path).expect("v1 migrates to v3");
    assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(journal_mode(&db_path).to_lowercase(), "wal");
    assert_eq!(v1_rows(&db_path), before, "no v1 row may change");
    let mut expected: Vec<String> = OWNED_TABLES.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(table_names(&db_path), expected);
    for table in V3_TABLES {
        assert_eq!(count(&db_path, table), 0, "{table} starts empty");
    }

    // The v1 receipt replays: same bytes in, identical stored JSON out.
    let replayed = db
        .register_repository(&registration(V1_RECEIPT_KEY, worktree_context(V1_ROOT)))
        .expect("a v1 receipt must still replay");
    assert!(replayed.replayed);
    assert_eq!(
        serde_json::to_string(&replayed).expect("json"),
        V1_RESPONSE_JSON
    );
    assert_eq!(
        stored_bytes(&db_path, V1_RECEIPT_KEY, "request_bytes"),
        V1_REQUEST_BYTES.as_bytes(),
        "replay must not re-encode the stored v1 request"
    );
    assert_eq!(
        stored_bytes(&db_path, V1_RECEIPT_KEY, "response_json"),
        V1_RESPONSE_JSON.as_bytes()
    );
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 1);
    assert_eq!(v1_rows(&db_path), before, "a replay writes no row either");
}

#[test]
fn a_v2_database_migrates_to_v3_preserving_every_v2_row_and_receipt() {
    let scratch = Scratch::new("v2-to-v3");
    let db_path = scratch.db_path();
    write_v2_fixture(&db_path);
    let before_v1 = v1_rows(&db_path);
    let before_v2 = v2_rows(&db_path);
    assert_eq!(user_version(&db_path), 2);

    let reader = Database::open_read_only(&db_path).expect("read path opens");
    assert_eq!(
        reader.schema_state().expect("state"),
        SchemaState::Older {
            found: 2,
            required: SCHEMA_VERSION
        }
    );
    drop(reader);
    assert_eq!(user_version(&db_path), 2, "reads never migrate");

    let mut db = Database::open_read_write(&db_path).expect("v2 migrates to v3");
    assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(journal_mode(&db_path).to_lowercase(), "wal");
    assert_eq!(v1_rows(&db_path), before_v1, "no v1 row may change");
    assert_eq!(v2_rows(&db_path), before_v2, "no v2 row may change");

    let mut expected: Vec<String> = OWNED_TABLES.iter().map(|name| (*name).to_owned()).collect();
    expected.sort();
    assert_eq!(table_names(&db_path), expected);
    for table in V3_TABLES {
        assert_eq!(count(&db_path, table), 0, "{table} starts empty");
    }

    // The stored v2 `work.create` receipt replays byte for byte.
    let repository = RepositoryId::from_blob(&V1_REPOSITORY).expect("repository id");
    let replayed = db
        .create_work_item(&work_item_request(
            V2_RECEIPT_KEY,
            "Ship the work model",
            vec![repository],
        ))
        .expect("a v2 receipt must still replay");
    assert!(replayed.replayed);
    assert_eq!(
        serde_json::to_string(&replayed).expect("json"),
        V2_RESPONSE_JSON
    );
    assert_eq!(
        stored_bytes(&db_path, V2_RECEIPT_KEY, "request_bytes"),
        V2_REQUEST_BYTES.as_bytes(),
        "replay must not re-encode the stored v2 request"
    );
    assert_eq!(
        stored_bytes(&db_path, V2_RECEIPT_KEY, "response_json"),
        V2_RESPONSE_JSON.as_bytes()
    );
    assert_eq!(count(&db_path, "work_items"), 1, "a replay writes no row");
    assert_eq!(v2_rows(&db_path), before_v2);

    // The v1 receipt in the same database still replays too.
    let replayed = db
        .register_repository(&registration(V1_RECEIPT_KEY, worktree_context(V1_ROOT)))
        .expect("the v1 receipt still replays");
    assert!(replayed.replayed);
    assert_eq!(
        serde_json::to_string(&replayed).expect("json"),
        V1_RESPONSE_JSON
    );

    // The migrated database accepts a new v2 write with normal v3 semantics.
    let created = db
        .create_work_item(&work_item_request(
            "after-v3-migration",
            "Second work item",
            vec![repository],
        ))
        .expect("work create works after migration");
    assert!(!created.replayed);
    assert_eq!(count(&db_path, "work_items"), 2);
    assert_eq!(created.repositories.len(), 1);
}

// ---------------------------------------------------------------------------
// Older and newer schemas: refuse without modifying
// ---------------------------------------------------------------------------

#[test]
fn read_only_open_on_an_older_schema_reports_migration_required_without_modifying_it() {
    let scratch = Scratch::new("older");
    for found in [0_i64, 1, 2] {
        let db_path = scratch.path.join(format!("schema-{found}.sqlite3"));
        match found {
            0 => {
                // A version-0 database with no schema: readable, never migrated.
                drop(raw(&db_path));
            }
            1 => write_v1_fixture(&db_path),
            _ => write_v2_fixture(&db_path),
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
fn a_v2_database_holding_a_v3_table_name_is_refused_as_a_collision() {
    let scratch = Scratch::new("v3-collision");
    let db_path = scratch.db_path();
    write_v2_fixture(&db_path);
    let before_v1 = v1_rows(&db_path);
    let before_v2 = v2_rows(&db_path);
    {
        let conn = raw(&db_path);
        conn.execute_batch("CREATE TABLE claims (id BLOB NOT NULL PRIMARY KEY, note TEXT) STRICT;")
            .expect("colliding table");
    }

    let error = Database::open_read_write(&db_path).expect_err("collision is refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("schema_collision"));
    assert_eq!(error.details()["name"], json!("claims"));
    assert_eq!(error.details()["kind"], json!("table"));
    assert_eq!(user_version(&db_path), 2, "the version must not advance");

    // Nothing was created: the foreign table keeps its own shape and no v3
    // table appeared beside it.
    let conn = raw(&db_path);
    let columns: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('claims')",
            [],
            |row| row.get(0),
        )
        .expect("columns");
    assert_eq!(columns, 2);
    drop(conn);
    for table in [
        "task_closures",
        "stage_assignments",
        "stage_supersessions",
        "attempts",
    ] {
        assert!(
            !table_names(&db_path).iter().any(|name| name == table),
            "{table} must not be created after a refused collision"
        );
    }
    assert_eq!(v1_rows(&db_path), before_v1);
    assert_eq!(v2_rows(&db_path), before_v2);
}

#[test]
fn a_colliding_view_rolls_the_v2_to_v3_migration_back_completely() {
    let scratch = Scratch::new("v3-rollback");
    let db_path = scratch.db_path();
    write_v2_fixture(&db_path);
    let before_v1 = v1_rows(&db_path);
    let before_v2 = v2_rows(&db_path);
    {
        // A view is not a table, so the pre-check does not refuse it; SQLite
        // fails at `CREATE TABLE claims`, after `task_closures`,
        // `stage_assignments`, `stage_supersessions` and `attempts` were already
        // created inside the same transaction. Everything must roll back.
        let conn = raw(&db_path);
        conn.execute_batch("CREATE VIEW claims AS SELECT 1 AS n;")
            .expect("colliding view");
    }

    let error = Database::open_read_write(&db_path).expect_err("v3 DDL cannot succeed");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(user_version(&db_path), 2, "the version must not advance");
    for table in [
        "task_closures",
        "stage_assignments",
        "stage_supersessions",
        "attempts",
    ] {
        assert!(
            !table_names(&db_path).iter().any(|name| name == table),
            "{table} must not survive the rolled-back migration"
        );
    }
    assert_eq!(
        raw(&db_path)
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type = 'view' AND name = 'claims'",
                [],
                |row| row.get::<_, i64>(0)
            )
            .expect("view count"),
        1,
        "the pre-existing object is untouched"
    );
    assert_eq!(v1_rows(&db_path), before_v1);
    assert_eq!(v2_rows(&db_path), before_v2);

    // With the collision gone, the same database migrates cleanly.
    raw(&db_path)
        .execute_batch("DROP VIEW claims;")
        .expect("drop the view");
    drop(Database::open_read_write(&db_path).expect("v2 migrates after cleanup"));
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(v1_rows(&db_path), before_v1);
    assert_eq!(v2_rows(&db_path), before_v2);
}

#[test]
fn a_v1_database_holding_a_v3_table_or_view_refuses_or_rolls_back() {
    let scratch = Scratch::new("v1-to-v3-collision");
    let db_path = scratch.db_path();
    write_v1_fixture(&db_path);
    let before_v1 = v1_rows(&db_path);
    {
        let conn = raw(&db_path);
        conn.execute_batch("CREATE TABLE claims (id BLOB NOT NULL PRIMARY KEY, note TEXT) STRICT;")
            .expect("colliding v3 table in v1 db");
    }

    let error = Database::open_read_write(&db_path).expect_err("v3 table collision is refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("schema_collision"));
    assert_eq!(error.details()["name"], json!("claims"));
    assert_eq!(user_version(&db_path), 1, "version must stay at 1");
    assert!(
        !table_names(&db_path)
            .iter()
            .any(|name| name == "work_items" || name == "attempts"),
        "neither v2 nor v3 tables may survive"
    );
    assert_eq!(v1_rows(&db_path), before_v1);

    // Swap the colliding table for a colliding view: DDL fails mid-transaction
    // after creating v2 + earlier v3 tables, and everything rolls back to v1.
    raw(&db_path)
        .execute_batch("DROP TABLE claims; CREATE VIEW claims AS SELECT 1 AS n;")
        .expect("colliding v3 view");
    let error = Database::open_read_write(&db_path).expect_err("colliding v3 view rolls back");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(user_version(&db_path), 1, "version must roll back to 1");
    assert!(
        !table_names(&db_path)
            .iter()
            .any(|name| name == "work_items" || name == "attempts"),
        "rolled-back 1->3 migration must leave no v2 or v3 table behind"
    );
    assert_eq!(v1_rows(&db_path), before_v1);
}

// ---------------------------------------------------------------------------
// SQLite constraints: the rows the state machine must never observe
// ---------------------------------------------------------------------------

const TASK: [u8; 16] = [0xa2; 16];
const OTHER_TASK: [u8; 16] = [0xa3; 16];
const STAGE: [u8; 16] = [0xb1; 16];
const OTHER_TASK_STAGE: [u8; 16] = [0xb2; 16];
const SPARE_STAGE: [u8; 16] = [0xb3; 16];
const ANOTHER_SPARE_STAGE: [u8; 16] = [0xb4; 16];

/// A migrated v3 database, opened raw so tests can bypass every Rust guard.
fn v3_database(scratch: &Scratch) -> Connection {
    let db_path = scratch.db_path();
    drop(Database::open_read_write(&db_path).expect("write path opens"));
    let conn = Connection::open(&db_path).expect("raw connection");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("foreign keys");
    seed_graph(&conn);
    conn
}

/// Two tasks in one work item; one stage each, plus a second stage on `TASK`.
fn seed_graph(conn: &Connection) {
    conn.execute(
        "INSERT INTO work_items (id, title, description, version, created_at_ms, \
         created_by_actor) VALUES (?1, 'work', NULL, 1, 1, 'agent-1')",
        rusqlite::params![vec![0xa1_u8; 16]],
    )
    .expect("work item");
    for task in [TASK, OTHER_TASK] {
        conn.execute(
            "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
             default_approver_actor, version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, 'task', NULL, 'agent-1', NULL, 1, 1, 'agent-1')",
            rusqlite::params![task.to_vec(), vec![0xa1_u8; 16]],
        )
        .expect("task");
    }
    for (stage, task) in [
        (STAGE, TASK),
        (OTHER_TASK_STAGE, OTHER_TASK),
        (SPARE_STAGE, TASK),
        (ANOTHER_SPARE_STAGE, TASK),
    ] {
        conn.execute(
            "INSERT INTO stages (id, task_id, title, description, required, approver_actor, \
             definition_revision, version, created_at_ms, created_by_actor) \
             VALUES (?1, ?2, 'stage', NULL, 1, NULL, 1, 1, 1, 'agent-1')",
            rusqlite::params![stage.to_vec(), task.to_vec()],
        )
        .expect("stage");
    }
}

/// Insert an `active` attempt with its claim identifier and attempt number.
fn insert_active_attempt(conn: &Connection, id: u8, claim: u8, stage: &[u8], number: i64) {
    conn.execute(
        "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
         executor_actor, definition_revision, definition_title, definition_required, \
         started_at_ms, lifecycle) VALUES (?1, ?2, ?3, ?4, ?5, ?4, 'agent-1', 1, 'stage', 1, 1, \
         'active')",
        rusqlite::params![
            vec![id; 16],
            TASK.to_vec(),
            stage.to_vec(),
            number,
            vec![claim; 16]
        ],
    )
    .expect("attempt");
}

/// Insert an open claim on `stage`; the claim id must equal the attempt's
/// stored `claim_id`, which `insert_active_attempt` writes.
fn insert_open_claim(conn: &Connection, claim: u8, attempt: u8, stage: &[u8], generation: i64) {
    conn.execute(
        "INSERT INTO claims (id, task_id, stage_id, attempt_id, generation, holder_actor, \
         lease_ms, acquired_at_ms, expires_at_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, 'agent-1', 1_000, 1_000, 2_000)",
        rusqlite::params![
            vec![claim; 16],
            TASK.to_vec(),
            stage.to_vec(),
            vec![attempt; 16],
            generation
        ],
    )
    .expect("claim");
}

#[test]
fn one_open_claim_per_stage_is_enforced_even_when_the_first_has_expired() {
    let scratch = Scratch::new("claims-open");
    let conn = v3_database(&scratch);
    // The first claim is already expired (1_001 < now), and still open.
    insert_active_attempt(&conn, 0xc1, 0xd1, &STAGE, 1);
    conn.execute(
        "INSERT INTO claims (id, task_id, stage_id, attempt_id, generation, holder_actor, \
         lease_ms, acquired_at_ms, expires_at_ms) \
         VALUES (?1, ?2, ?3, ?4, 1, 'agent-1', 1, 1_000, 1_001)",
        rusqlite::params![
            vec![0xd1_u8; 16],
            TASK.to_vec(),
            STAGE.to_vec(),
            vec![0xc1_u8; 16]
        ],
    )
    .expect("the first claim is open");

    insert_active_attempt(&conn, 0xc2, 0xd2, &STAGE, 2);
    let error = conn
        .execute(
            "INSERT INTO claims (id, task_id, stage_id, attempt_id, generation, holder_actor, \
             lease_ms, acquired_at_ms, expires_at_ms) \
             VALUES (?1, ?2, ?3, ?4, 2, 'agent-2', 1_000, 3_000, 4_000)",
            rusqlite::params![
                vec![0xd2_u8; 16],
                TASK.to_vec(),
                STAGE.to_vec(),
                vec![0xc2_u8; 16]
            ],
        )
        .expect_err("an expired open claim still occupies the stage");
    assert!(
        error.to_string().to_lowercase().contains("unique"),
        "unexpected error: {error}"
    );

    // Ending the first claim frees the stage for the second one.
    conn.execute(
        "UPDATE claims SET ended_at_ms = 1_002, end_reason = 'released', \
         ended_by_actor = 'agent-1' WHERE id = ?1",
        rusqlite::params![vec![0xd1_u8; 16]],
    )
    .expect("end the first claim");
    insert_open_claim(&conn, 0xd2, 0xc2, &STAGE, 2);
}

#[test]
fn the_attempt_lifecycle_check_refuses_contradictory_submissions() {
    let scratch = Scratch::new("attempts-check");
    let conn = v3_database(&scratch);

    let submitted = |id: u8,
                     claim: u8,
                     number: i64,
                     outcome: &str,
                     outcome_reason: Option<&str>,
                     review_state: Option<&str>,
                     review_reason: Option<&str>,
                     reviewed: bool| {
        conn.execute(
            "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
             executor_actor, definition_revision, definition_title, definition_required, \
             started_at_ms, lifecycle, execution_outcome, outcome_reason, submitted_at_ms, \
             review_state, review_reason, reviewed_at_ms, reviewed_by_actor) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?4, 'agent-1', 1, 'stage', 1, 1, 'submitted', ?6, ?7, 2, \
             ?8, ?9, ?10, ?11)",
            rusqlite::params![
                vec![id; 16],
                TASK.to_vec(),
                STAGE.to_vec(),
                number,
                vec![claim; 16],
                outcome,
                outcome_reason,
                review_state,
                review_reason,
                if reviewed { Some(3_i64) } else { None },
                if reviewed { Some("agent-1") } else { None }
            ],
        )
    };

    // `failed`/`blocked` can never carry an accepted review.
    let error = submitted(
        0xc1,
        0xd1,
        1,
        "failed",
        Some("boom"),
        Some("accepted"),
        None,
        true,
    )
    .expect_err("failed + accepted must be rejected");
    assert!(
        error.to_string().to_lowercase().contains("check"),
        "unexpected error: {error}"
    );
    submitted(
        0xc1,
        0xd1,
        1,
        "blocked",
        Some("waiting"),
        Some("accepted"),
        None,
        true,
    )
    .expect_err("blocked + accepted must be rejected");

    // A succeeded submission must carry a non-NULL review_state (guard against
    // SQLite 3-valued logic passing CHECK on UNKNOWN).
    let null_review = submitted(0xc1, 0xd1, 1, "succeeded", None, None, None, false)
        .expect_err("succeeded with NULL review_state must be rejected");
    assert!(
        null_review.to_string().to_lowercase().contains("check"),
        "unexpected error: {null_review}"
    );

    // A submitted failure owes a reason, and so does a rejection.
    submitted(0xc1, 0xd1, 1, "failed", None, None, None, false)
        .expect_err("failed without a reason must be rejected");
    submitted(
        0xc1,
        0xd1,
        1,
        "succeeded",
        None,
        Some("rejected"),
        None,
        true,
    )
    .expect_err("rejected without a reason must be rejected");

    // A pending review carries no reviewer and no reason.
    submitted(
        0xc1,
        0xd1,
        1,
        "succeeded",
        None,
        Some("pending_review"),
        Some("why"),
        false,
    )
    .expect_err("a pending review must not carry a reason");

    // The consistent shapes are accepted, one per stage.
    submitted(
        0xc1,
        0xd1,
        1,
        "succeeded",
        None,
        Some("pending_review"),
        None,
        false,
    )
    .expect("pending review is valid");
    conn.execute(
        "UPDATE attempts SET review_state = 'rejected', review_reason = 'not yet', \
         reviewed_at_ms = 3, reviewed_by_actor = 'agent-1' WHERE id = ?1",
        rusqlite::params![vec![0xc1_u8; 16]],
    )
    .expect("a rejected review with a reason is valid");
}

#[test]
fn one_accepted_and_one_pending_review_per_stage_are_enforced() {
    let scratch = Scratch::new("attempts-review-unique");
    let conn = v3_database(&scratch);

    let insert_reviewed =
        |id: u8, claim: u8, number: i64, review_state: &str| {
            conn.execute(
            "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
             executor_actor, definition_revision, definition_title, definition_required, \
             started_at_ms, lifecycle, execution_outcome, submitted_at_ms, review_state, \
             review_reason, reviewed_at_ms, reviewed_by_actor) \
              VALUES (?1, ?2, ?3, ?4, ?5, ?4, 'agent-1', 1, 'stage', 1, 1, 'submitted', \
             'succeeded', 2, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                vec![id; 16],
                TASK.to_vec(),
                STAGE.to_vec(),
                number,
                vec![claim; 16],
                review_state,
                if review_state == "pending_review" { None } else { Some("not yet") },
                if review_state == "pending_review" { None } else { Some(3_i64) },
                if review_state == "pending_review" { None } else { Some("agent-1") }
            ],
        )
        };

    insert_reviewed(0xc1, 0xd1, 1, "accepted").expect("one accepted attempt");
    let error = insert_reviewed(0xc2, 0xd2, 2, "accepted")
        .expect_err("a stage accepts exactly one attempt");
    assert!(
        error.to_string().to_lowercase().contains("unique"),
        "unexpected error: {error}"
    );

    insert_reviewed(0xc3, 0xd3, 3, "pending_review").expect("one pending review");
    insert_reviewed(0xc4, 0xd4, 4, "pending_review")
        .expect_err("a stage holds exactly one pending review");

    // A superseded history keeps working: one accepted, one rejected and one
    // pending attempt can coexist on the same stage in that order.
    conn.execute(
        "UPDATE attempts SET review_state = 'rejected', review_reason = 'not yet', \
         reviewed_at_ms = 3, reviewed_by_actor = 'agent-1' WHERE id = ?1",
        rusqlite::params![vec![0xc3_u8; 16]],
    )
    .expect("the pending review becomes a rejection");
    insert_reviewed(0xc5, 0xd5, 5, "pending_review").expect("a fresh pending review");
}

#[test]
fn a_task_closes_once_and_only_with_its_reason() {
    let scratch = Scratch::new("task-closures");
    let conn = v3_database(&scratch);

    conn.execute(
        "INSERT INTO task_closures (task_id, outcome, reason, closed_at_ms, closed_by_actor) \
         VALUES (?1, 'completed', NULL, 10, 'agent-1')",
        rusqlite::params![TASK.to_vec()],
    )
    .expect("completed needs no reason");
    let error = conn
        .execute(
            "INSERT INTO task_closures (task_id, outcome, reason, closed_at_ms, closed_by_actor) \
             VALUES (?1, 'failed', 'boom', 11, 'agent-1')",
            rusqlite::params![TASK.to_vec()],
        )
        .expect_err("a task closes exactly once");
    assert!(
        error.to_string().to_lowercase().contains("unique"),
        "unexpected error: {error}"
    );

    for outcome in ["failed", "cancelled"] {
        conn.execute(
            "INSERT INTO task_closures (task_id, outcome, reason, closed_at_ms, closed_by_actor) \
             VALUES (?1, ?2, NULL, 12, 'agent-1')",
            rusqlite::params![OTHER_TASK.to_vec(), outcome],
        )
        .expect_err("a failed or cancelled closure owes a reason");
    }
    conn.execute(
        "INSERT INTO task_closures (task_id, outcome, reason, closed_at_ms, closed_by_actor) \
         VALUES (?1, 'cancelled', 'abandoned', 13, 'agent-1')",
        rusqlite::params![OTHER_TASK.to_vec()],
    )
    .expect("a cancelled closure with a reason is valid");
}

#[test]
fn supersession_refuses_self_replacement_and_cross_task_edges() {
    let scratch = Scratch::new("supersessions");
    let conn = v3_database(&scratch);

    let supersede = |superseded: &[u8], superseding: &[u8], task: &[u8]| {
        conn.execute(
            "INSERT INTO stage_supersessions (superseded_stage_id, superseding_stage_id, task_id, \
             superseded_at_ms, superseded_by_actor) VALUES (?1, ?2, ?3, 1, 'agent-1')",
            rusqlite::params![superseded.to_vec(), superseding.to_vec(), task.to_vec()],
        )
    };

    // A stage cannot supersede itself, and a stage cannot be superseded twice.
    supersede(&STAGE, &STAGE, &TASK).expect_err("self-supersession must be rejected");
    // A stage of another task cannot supersede a stage of this one.
    let error = supersede(&STAGE, &OTHER_TASK_STAGE, &TASK)
        .expect_err("cross-task supersession must be rejected");
    assert!(
        error.to_string().to_lowercase().contains("foreign key"),
        "unexpected error: {error}"
    );
    supersede(&STAGE, &SPARE_STAGE, &TASK).expect("a same-task supersession is valid");
    supersede(&STAGE, &ANOTHER_SPARE_STAGE, &TASK)
        .expect_err("a stage can only be superseded once");
    supersede(&ANOTHER_SPARE_STAGE, &SPARE_STAGE, &TASK)
        .expect_err("a superseding stage can only replace one stage");
}

#[test]
fn assignments_and_supersessions_require_a_stage_of_the_same_task() {
    let scratch = Scratch::new("assignments");
    let conn = v3_database(&scratch);

    conn.execute(
        "INSERT INTO stage_assignments (stage_id, task_id, assignee_actor, assigned_at_ms, \
         assigned_by_actor) VALUES (?1, ?2, 'agent-2', 1, 'agent-1')",
        rusqlite::params![STAGE.to_vec(), TASK.to_vec()],
    )
    .expect("a same-task assignment is valid");
    conn.execute(
        "INSERT INTO stage_assignments (stage_id, task_id, assignee_actor, assigned_at_ms, \
         assigned_by_actor) VALUES (?1, ?2, 'agent-2', 1, 'agent-1')",
        // Two valid ids, but the stage belongs to TASK, not OTHER_TASK.
        rusqlite::params![STAGE.to_vec(), OTHER_TASK.to_vec()],
    )
    .expect_err("an assignment must reference its own task's stage");

    // The stage id is the primary key: one assignee per stage.
    conn.execute(
        "INSERT INTO stage_assignments (stage_id, task_id, assignee_actor, assigned_at_ms, \
         assigned_by_actor) VALUES (?1, ?2, 'agent-3', 1, 'agent-1')",
        rusqlite::params![STAGE.to_vec(), TASK.to_vec()],
    )
    .expect_err("a stage holds one assignment");
}
