//! Storage lane tests: schema v1, connection policy, registration, replay,
//! conflict, rollback and strict decoding.
//!
//! Every test owns a unique temporary directory; nothing is written outside it.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;

use olorin::error::{ErrorCode, OlorError};
use olorin::idempotency::IdempotencyKey;
use olorin::ids::RepositoryId;
use olorin::models::{
    ActorMetadata, GitLocation, PhysicalGitContext, RegisterRepositoryRequest, RegistrationOutcome,
    RemoteRef,
};
use olorin::storage::{Database, DatabasePresence, SCHEMA_VERSION, SchemaState, database_presence};
use rusqlite::Connection;
use serde_json::json;

const HEAD: &str = "0123456789abcdef0123456789abcdef01234567";
const OTHER_HEAD: &str = "fedcba9876543210fedcba9876543210fedcba98";
const ORIGIN_URL: &str = "https://example.com/acme/olorin.git";
const UPSTREAM_URL: &str = "https://example.com/upstream/olorin.git";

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
            "olorin-storage-{label}-{}-{unique}-{nanos}",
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

fn location(
    root: &str,
    git_dir: &str,
    git_common_dir: &str,
    linked: bool,
    branch: Option<&str>,
    head_commit: Option<&str>,
) -> GitLocation {
    GitLocation::Worktree {
        root: root.to_owned(),
        git_dir: git_dir.to_owned(),
        git_common_dir: git_common_dir.to_owned(),
        linked,
        branch: branch.map(str::to_owned),
        head_commit: head_commit.map(str::to_owned),
    }
}

fn worktree_context(root: &str, branch: Option<&str>) -> PhysicalGitContext {
    let git_dir = format!("{root}/.git");
    PhysicalGitContext {
        input_path: root.to_owned(),
        location: location(root, &git_dir, &git_dir, false, branch, Some(HEAD)),
        remotes: vec![RemoteRef {
            name: "origin".to_owned(),
            url: ORIGIN_URL.to_owned(),
        }],
    }
}

fn request(key: &str, actor: &str, context: PhysicalGitContext) -> RegisterRepositoryRequest {
    RegisterRepositoryRequest {
        idempotency_key: IdempotencyKey::parse(key).expect("valid idempotency key"),
        actor: ActorMetadata::parse(actor, None, None).expect("valid actor metadata"),
        context,
    }
}

fn register(db: &mut Database, request: &RegisterRepositoryRequest) -> RegistrationOutcome {
    db.register_repository(request)
        .expect("registration succeeds")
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

fn receipt_bytes(db_path: &Path, key: &str) -> Vec<u8> {
    raw(db_path)
        .query_row(
            "SELECT request_bytes FROM idempotency_keys WHERE key = ?1",
            rusqlite::params![key],
            |row| row.get(0),
        )
        .expect("request bytes")
}

fn reasons(error: &OlorError) -> &serde_json::Value {
    &error.details()["reason"]
}

#[test]
fn migration_creates_schema_v7_atomically_and_idempotently() {
    let scratch = Scratch::new("migrate");
    let db_path = scratch.db_path();
    assert_eq!(
        database_presence(&db_path).expect("presence"),
        DatabasePresence::Missing
    );

    {
        let db = Database::open_read_write(&db_path).expect("write path creates the database");
        assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    }

    assert!(db_path.exists(), "the write path creates the file");
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(journal_mode(&db_path).to_lowercase(), "wal");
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
            "worktrees".to_owned()
        ]
    );

    // A second open is a no-op: no duplicate DDL, same version.
    drop(Database::open_read_write(&db_path).expect("second open"));
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);
    assert_eq!(table_names(&db_path).len(), 28);
}

#[test]
fn a_colliding_object_at_version_zero_is_refused_without_changes() {
    let scratch = Scratch::new("rollback-ddl");
    let db_path = scratch.db_path();
    {
        let conn = raw(&db_path);
        // A view whose name this binary owns: the database declares no schema
        // version but already holds something of ours, so it is partial, not
        // adoptable. Refusing before any DDL is what keeps the version behind.
        conn.execute_batch("CREATE VIEW idempotency_keys AS SELECT 1 AS n;")
            .expect("conflicting view");
    }

    let error = Database::open_read_write(&db_path).expect_err("a partial schema is refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("partial_schema"));
    assert_eq!(error.details()["name"], json!("idempotency_keys"));

    assert_eq!(user_version(&db_path), 0, "the version must not advance");
    assert_eq!(
        table_names(&db_path),
        Vec::<String>::new(),
        "no table may be created beside a foreign object"
    );
    let views: i64 = raw(&db_path)
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'view' AND name = 'idempotency_keys'",
            [],
            |row| row.get(0),
        )
        .expect("view count");
    assert_eq!(views, 1, "the pre-existing object is untouched");
    // A rollback at the DDL level (a view colliding only once the migration has
    // begun) is proven in `tests/phase2_work.rs`.
}

#[test]
fn a_partial_schema_is_refused_without_changes() {
    let scratch = Scratch::new("partial");
    let db_path = scratch.db_path();
    {
        let conn = raw(&db_path);
        conn.execute_batch(
            "CREATE TABLE repositories (id BLOB NOT NULL PRIMARY KEY, note TEXT) STRICT;",
        )
        .expect("partial schema");
    }

    let error = Database::open_read_write(&db_path).expect_err("partial schema is refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("partial_schema"));
    assert_eq!(error.details()["table"], json!("repositories"));
    assert_eq!(user_version(&db_path), 0);
    assert_eq!(table_names(&db_path), vec!["repositories".to_owned()]);
    let columns: i64 = raw(&db_path)
        .query_row(
            "SELECT COUNT(*) FROM pragma_table_info('repositories')",
            [],
            |row| row.get(0),
        )
        .expect("columns");
    assert_eq!(columns, 2, "the pre-existing table keeps its shape");
}

#[test]
fn a_foreign_schema_is_refused_without_changes() {
    let scratch = Scratch::new("foreign");
    let db_path = scratch.db_path();
    {
        let conn = raw(&db_path);
        conn.execute_batch("CREATE TABLE notes (body TEXT);")
            .expect("foreign schema");
    }

    let error = Database::open_read_write(&db_path).expect_err("foreign schema is refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("foreign_schema"));
    assert_eq!(user_version(&db_path), 0);
    assert_eq!(table_names(&db_path), vec!["notes".to_owned()]);
}

#[test]
fn a_future_schema_is_reported_and_never_modified() {
    let scratch = Scratch::new("future");
    let db_path = scratch.db_path();
    {
        let conn = raw(&db_path);
        conn.execute_batch("CREATE TABLE legacy (value TEXT); PRAGMA user_version = 8;")
            .expect("future schema");
    }

    let db = Database::open_read_only(&db_path).expect("read path opens");
    assert_eq!(
        db.schema_state().expect("state"),
        SchemaState::Future {
            found: 8,
            supported: SCHEMA_VERSION
        }
    );
    drop(db);

    let error = Database::open_read_write(&db_path).expect_err("future schema is refused");
    assert_eq!(error.code(), ErrorCode::SchemaTooNew);
    assert_eq!(error.details()["found_version"], json!(8));
    assert_eq!(error.details()["supported_version"], json!(SCHEMA_VERSION));

    assert_eq!(user_version(&db_path), 8, "the version is untouched");
    assert_eq!(journal_mode(&db_path).to_lowercase(), "delete");
    assert_eq!(table_names(&db_path), vec!["legacy".to_owned()]);
}

#[test]
fn an_incomplete_v1_schema_is_refused() {
    let scratch = Scratch::new("incomplete");
    let db_path = scratch.db_path();
    {
        let conn = raw(&db_path);
        conn.execute_batch("PRAGMA user_version = 1;")
            .expect("declared version without tables");
    }

    let error = Database::open_read_write(&db_path).expect_err("missing v1 tables are refused");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("schema_incomplete"));
    assert_eq!(user_version(&db_path), 1);
    assert_eq!(table_names(&db_path), Vec::<String>::new());
}

#[test]
fn an_older_schema_is_reported_and_never_migrated_by_a_read() {
    let scratch = Scratch::new("older");
    let db_path = scratch.db_path();
    {
        let conn = raw(&db_path);
        conn.execute_batch("CREATE TABLE legacy (value TEXT); PRAGMA user_version = 0;")
            .expect("older schema");
    }

    let db = Database::open_read_only(&db_path).expect("read path opens");
    assert_eq!(
        db.schema_state().expect("state"),
        SchemaState::Older {
            found: 0,
            required: SCHEMA_VERSION
        }
    );
    drop(db);

    assert_eq!(user_version(&db_path), 0, "reads never migrate");
    assert_eq!(table_names(&db_path), vec!["legacy".to_owned()]);
}

#[test]
fn a_missing_database_is_storage_missing_and_creates_nothing() {
    let scratch = Scratch::new("missing");
    let db_path = scratch.path.join("state").join("olorin.sqlite3");

    assert_eq!(
        database_presence(&db_path).expect("presence"),
        DatabasePresence::Missing
    );

    let error = Database::open_read_only(&db_path).expect_err("a missing file has no handle");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(reasons(&error), &json!("missing"));
    assert_eq!(error.exit_code(), 6);
    assert_eq!(
        error.details()["db_path"],
        json!(db_path.to_string_lossy().into_owned())
    );
    assert!(
        !scratch.path.join("state").exists(),
        "no directory is created"
    );
    assert!(!db_path.exists(), "no file is created");
}

#[test]
fn register_creates_the_registry_rows_and_a_receipt() {
    let scratch = Scratch::new("register");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    let outcome = register(
        &mut db,
        &request(
            "register-1",
            "agent-1",
            worktree_context(&root, Some("main")),
        ),
    );
    assert!(!outcome.replayed);
    assert!(outcome.repository.id.to_string().starts_with("repo_"));
    assert_eq!(
        outcome.repository.canonical_git_common_dir,
        format!("{root}/.git")
    );
    assert_eq!(outcome.worktrees.len(), 1);
    let worktree = &outcome.worktrees[0];
    assert!(worktree.id.to_string().starts_with("wt_"));
    assert_eq!(worktree.canonical_path, root);
    assert_eq!(worktree.git_dir, format!("{root}/.git"));
    assert!(!worktree.linked);
    assert_eq!(worktree.branch.as_deref(), Some("main"));
    assert_eq!(worktree.head_commit.as_deref(), Some(HEAD));

    let found = db
        .lookup_repository_by_common_dir(&format!("{root}/.git"))
        .expect("lookup")
        .expect("registered");
    assert_eq!(found, outcome.repository);

    let detail = db
        .describe_repository(outcome.repository.id)
        .expect("describe");
    assert_eq!(detail.repository, outcome.repository);
    assert_eq!(detail.worktrees, outcome.worktrees);

    let listed = db.list_repositories().expect("list");
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0], detail);

    assert_eq!(
        db.list_worktrees(outcome.repository.id).expect("worktrees"),
        outcome.worktrees
    );
    assert_eq!(
        db.find_worktree(outcome.repository.id, &root)
            .expect("find"),
        Some(worktree.clone())
    );
    assert_eq!(
        db.find_worktree(outcome.repository.id, &scratch.child("elsewhere"))
            .expect("find"),
        None
    );

    let by_url = db
        .find_repositories_by_remote_url(ORIGIN_URL)
        .expect("by url");
    assert_eq!(by_url, vec![outcome.repository.clone()]);
    assert!(
        db.find_repositories_by_remote_url("https://example.com/other.git")
            .expect("by url")
            .is_empty()
    );

    let summary = db.summary().expect("summary");
    assert_eq!(summary.schema_version, SCHEMA_VERSION);
    assert_eq!(summary.repositories, 1);
    assert_eq!(summary.worktrees, 1);
    assert_eq!(summary.db_path, db_path.to_string_lossy().into_owned());

    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 1);
    assert_eq!(count(&db_path, "repository_remotes"), 1);
    assert_eq!(count(&db_path, "idempotency_keys"), 1);
    let actor: String = raw(&db_path)
        .query_row(
            "SELECT registered_by_actor FROM repositories WHERE id = ?1",
            rusqlite::params![outcome.repository.id.to_blob().to_vec()],
            |row| row.get(0),
        )
        .expect("stored actor");
    assert_eq!(actor, "agent-1");
}

#[test]
fn replay_returns_the_original_rows_and_identical_json_without_new_rows() {
    let scratch = Scratch::new("replay");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let first_request = request("same-key", "agent-1", worktree_context(&root, Some("main")));

    let first = register(&mut db, &first_request);
    let second = register(&mut db, &first_request);

    assert!(!first.replayed);
    assert!(second.replayed);
    assert_eq!(first.repository, second.repository);
    assert_eq!(first.worktrees, second.worktrees);
    assert_eq!(
        serde_json::to_string(&first).expect("json"),
        serde_json::to_string(&second).expect("json"),
        "replay must produce identical wire JSON"
    );
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 1);
    assert_eq!(count(&db_path, "idempotency_keys"), 1);
}

#[test]
fn replay_survives_observed_git_metadata_change() {
    let scratch = Scratch::new("replay-metadata");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let first = register(
        &mut db,
        &request("same-key", "agent-1", worktree_context(&root, Some("main"))),
    );

    // New commit, renamed branch, an extra remote and a nested working directory:
    // none of them is part of the fingerprint.
    let mut drifted = worktree_context(&root, Some("renamed"));
    let git_dir = format!("{root}/.git");
    drifted.input_path = format!("{root}/crates/nested/");
    drifted.location = location(
        &root,
        &git_dir,
        &git_dir,
        false,
        Some("renamed"),
        Some(OTHER_HEAD),
    );
    drifted.remotes = vec![
        RemoteRef {
            name: "upstream".to_owned(),
            url: UPSTREAM_URL.to_owned(),
        },
        RemoteRef {
            name: "origin".to_owned(),
            url: ORIGIN_URL.to_owned(),
        },
    ];

    let replay = register(&mut db, &request("same-key", "agent-1", drifted));
    assert!(replay.replayed, "a metadata change must not conflict");
    assert_eq!(replay.repository, first.repository);
    assert_eq!(replay.worktrees, first.worktrees);
    assert_eq!(replay.worktrees[0].branch.as_deref(), Some("main"));
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "repository_remotes"), 1);
}

#[test]
fn the_same_key_with_a_different_actor_conflicts_and_writes_nothing() {
    let scratch = Scratch::new("conflict-actor");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    register(
        &mut db,
        &request(
            "shared-key",
            "agent-1",
            worktree_context(&root, Some("main")),
        ),
    );

    let error = db
        .register_repository(&request(
            "shared-key",
            "agent-2",
            worktree_context(&root, Some("main")),
        ))
        .expect_err("a different actor is a different request");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(error.details()["idempotency_key"], json!("shared-key"));
    assert_eq!(error.details()["stored_operation"], json!("repo.register"));
    assert_eq!(
        error.details()["requested_operation"],
        json!("repo.register")
    );
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "idempotency_keys"), 1);
}

#[test]
fn the_same_key_for_another_checkout_conflicts() {
    let scratch = Scratch::new("conflict-target");
    let db_path = scratch.db_path();
    let first_root = scratch.child("first");
    let second_root = scratch.child("second");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    register(
        &mut db,
        &request(
            "shared-key",
            "agent-1",
            worktree_context(&first_root, Some("main")),
        ),
    );

    let error = db
        .register_repository(&request(
            "shared-key",
            "agent-1",
            worktree_context(&second_root, Some("main")),
        ))
        .expect_err("another target is a different request");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 1);
    assert!(
        db.lookup_repository_by_common_dir(&format!("{second_root}/.git"))
            .expect("lookup")
            .is_none(),
        "the conflicting target is never registered"
    );
}

#[test]
fn a_new_key_reuses_identity_without_rewriting_stored_rows() {
    let scratch = Scratch::new("new-key");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let first = register(
        &mut db,
        &request("key-1", "agent-1", worktree_context(&root, Some("main"))),
    );

    let git_dir = format!("{root}/.git");
    let drifted = PhysicalGitContext {
        input_path: root.clone(),
        location: location(
            &root,
            &git_dir,
            &git_dir,
            false,
            Some("topic"),
            Some(OTHER_HEAD),
        ),
        remotes: vec![RemoteRef {
            name: "upstream".to_owned(),
            url: UPSTREAM_URL.to_owned(),
        }],
    };
    let second = register(&mut db, &request("key-2", "agent-1", drifted));

    assert!(!second.replayed);
    assert_eq!(second.repository, first.repository);
    assert_eq!(
        second.worktrees, first.worktrees,
        "branch drift is not synchronized"
    );
    assert_eq!(second.worktrees[0].branch.as_deref(), Some("main"));
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 1);
    assert_eq!(count(&db_path, "repository_remotes"), 1);
    assert_eq!(count(&db_path, "idempotency_keys"), 2);
}

#[test]
fn a_linked_worktree_shares_the_repository_row_and_is_marked_linked() {
    let scratch = Scratch::new("linked");
    let db_path = scratch.db_path();
    let main_root = scratch.child("main");
    let linked_root = scratch.child("feature");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let main = register(
        &mut db,
        &request(
            "main-key",
            "agent-1",
            worktree_context(&main_root, Some("main")),
        ),
    );

    let main_git = format!("{main_root}/.git");
    let mut linked_context = worktree_context(&linked_root, Some("feature"));
    linked_context.location = location(
        &linked_root,
        &format!("{main_git}/worktrees/feature"),
        &main_git,
        true,
        Some("feature"),
        Some(OTHER_HEAD),
    );
    let linked = register(&mut db, &request("linked-key", "agent-1", linked_context));

    assert!(!linked.replayed);
    assert_eq!(
        linked.repository, main.repository,
        "one local storage instance"
    );
    assert_eq!(linked.worktrees.len(), 2);
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 2);

    let sorted: Vec<&str> = linked
        .worktrees
        .iter()
        .map(|worktree| worktree.canonical_path.as_str())
        .collect();
    let mut expected = vec![main_root.as_str(), linked_root.as_str()];
    expected.sort_unstable();
    assert_eq!(sorted, expected, "worktrees are sorted by canonical path");

    let linked_row = linked
        .worktrees
        .iter()
        .find(|worktree| worktree.canonical_path == linked_root)
        .expect("linked worktree row");
    assert!(linked_row.linked);
    assert_eq!(linked_row.git_dir, format!("{main_git}/worktrees/feature"));
    assert_eq!(
        linked_row.repository_id, main.repository.id,
        "no work-item binding and no extra repository"
    );
}

#[test]
fn a_moved_checkout_adds_a_worktree_row_and_keeps_history() {
    let scratch = Scratch::new("moved");
    let db_path = scratch.db_path();
    let old_root = scratch.child("old");
    let new_root = scratch.child("new");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let first = register(
        &mut db,
        &request(
            "key-old",
            "agent-1",
            worktree_context(&old_root, Some("main")),
        ),
    );

    // Same common dir, different working tree: the old row stays as history.
    let common = format!("{old_root}/.git");
    let moved = PhysicalGitContext {
        input_path: new_root.clone(),
        location: location(
            &new_root,
            &format!("{common}/worktrees/moved"),
            &common,
            false,
            Some("main"),
            Some(HEAD),
        ),
        remotes: Vec::new(),
    };
    let second = register(&mut db, &request("key-new", "agent-1", moved));

    assert_eq!(second.repository, first.repository);
    assert_eq!(second.worktrees.len(), 2);
    assert_eq!(count(&db_path, "worktrees"), 2);
    let old_row = second
        .worktrees
        .iter()
        .find(|worktree| worktree.canonical_path == old_root)
        .expect("historical row");
    assert_eq!(old_row.id, first.worktrees[0].id);
    assert_eq!(
        old_row.registered_at_ms,
        first.worktrees[0].registered_at_ms
    );
    assert!(
        second
            .worktrees
            .iter()
            .any(|worktree| worktree.canonical_path == new_root)
    );
}

#[test]
fn a_bare_repository_gets_no_worktree_row() {
    let scratch = Scratch::new("bare");
    let db_path = scratch.db_path();
    let bare_dir = scratch.child("olorin.git");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    let context = PhysicalGitContext {
        input_path: bare_dir.clone(),
        location: GitLocation::Bare {
            git_dir: bare_dir.clone(),
            head_commit: Some(HEAD.to_owned()),
        },
        remotes: vec![RemoteRef {
            name: "origin".to_owned(),
            url: ORIGIN_URL.to_owned(),
        }],
    };
    let outcome = register(&mut db, &request("bare-key", "agent-1", context));

    assert_eq!(outcome.repository.canonical_git_common_dir, bare_dir);
    assert!(
        outcome.worktrees.is_empty(),
        "a bare repository has no worktree"
    );
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "worktrees"), 0);
    assert_eq!(db.summary().expect("summary").worktrees, 0);
}

#[test]
fn a_not_git_context_is_usage_and_writes_no_registry_row() {
    let scratch = Scratch::new("not-git");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    let context = PhysicalGitContext {
        input_path: scratch.child("plain"),
        location: GitLocation::NotGit,
        remotes: Vec::new(),
    };
    let error = db
        .register_repository(&request("not-git-key", "agent-1", context))
        .expect_err("a non-Git path cannot be registered");

    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.exit_code(), 2);
    assert_eq!(count(&db_path, "repositories"), 0);
    assert_eq!(count(&db_path, "worktrees"), 0);
    assert_eq!(count(&db_path, "idempotency_keys"), 0);
}

#[test]
fn registration_is_refused_on_a_read_only_handle() {
    let scratch = Scratch::new("read-only-handle");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    {
        let mut db = Database::open_read_write(&db_path).expect("write path opens");
        register(
            &mut db,
            &request("key-1", "agent-1", worktree_context(&root, Some("main"))),
        );
    }

    let mut db = Database::open_read_only(&db_path).expect("read path opens");
    let error = db
        .register_repository(&request(
            "key-2",
            "agent-1",
            worktree_context(&root, Some("main")),
        ))
        .expect_err("a read-only handle cannot register");
    assert_eq!(error.code(), ErrorCode::Internal);
    assert_eq!(count(&db_path, "idempotency_keys"), 1);
}

#[test]
fn a_corrupt_id_blob_decodes_as_invalid_persisted_data() {
    let scratch = Scratch::new("corrupt-id");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let outcome = register(
        &mut db,
        &request("key-1", "agent-1", worktree_context(&root, Some("main"))),
    );

    {
        let conn = raw(&db_path);
        // Foreign keys are enabled by default, so the child rows must not be
        // checked while the parent id is deliberately corrupted.
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF; \
             PRAGMA ignore_check_constraints = ON; \
             UPDATE repositories SET id = x'00112233445566778899aabbccddee';",
        )
        .expect("corrupt id");
    }

    let error = db.list_repositories().expect_err("a 15-byte id is corrupt");
    assert_eq!(error.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(error.exit_code(), 6);
    assert_eq!(error.details()["table"], json!("repositories"));
    assert_eq!(error.details()["column"], json!("id"));
    assert_eq!(error.details()["reason"], json!("id_blob_length"));
    // The handle is still usable; the row is simply undecodable.
    assert_eq!(
        db.describe_repository(outcome.repository.id)
            .map(|detail| detail.repository),
        Err(OlorError::not_found(
            RepositoryId::ENTITY,
            outcome.repository.id
        ))
    );
}

#[test]
fn a_corrupt_worktree_path_decodes_as_invalid_persisted_data() {
    let scratch = Scratch::new("corrupt-path");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let outcome = register(
        &mut db,
        &request("key-1", "agent-1", worktree_context(&root, Some("main"))),
    );

    {
        let conn = raw(&db_path);
        conn.execute_batch(
            "PRAGMA ignore_check_constraints = ON; UPDATE worktrees SET canonical_path = '';",
        )
        .expect("corrupt path");
    }

    let error = db
        .list_worktrees(outcome.repository.id)
        .expect_err("an empty path is corrupt");
    assert_eq!(error.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(error.details()["table"], json!("worktrees"));
    assert_eq!(error.details()["column"], json!("canonical_path"));
    assert_eq!(error.details()["reason"], json!("empty_text"));
}

#[test]
fn a_corrupt_linked_flag_decodes_as_invalid_persisted_data() {
    let scratch = Scratch::new("corrupt-linked");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let outcome = register(
        &mut db,
        &request("key-1", "agent-1", worktree_context(&root, Some("main"))),
    );

    {
        let conn = raw(&db_path);
        conn.execute_batch(
            "PRAGMA ignore_check_constraints = ON; UPDATE worktrees SET linked = 2;",
        )
        .expect("corrupt flag");
    }

    let error = db
        .find_worktree(outcome.repository.id, &root)
        .expect_err("linked = 2 is corrupt");
    assert_eq!(error.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(error.details()["column"], json!("linked"));
    assert_eq!(error.details()["reason"], json!("not_a_boolean"));
}

#[test]
fn a_failing_receipt_insert_rolls_back_the_whole_registration() {
    let scratch = Scratch::new("rollback-receipt");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    drop(Database::open_read_write(&db_path).expect("write path opens"));
    {
        let conn = raw(&db_path);
        conn.execute_batch(
            "CREATE TRIGGER reject_receipt BEFORE INSERT ON idempotency_keys \
             WHEN NEW.key = 'boom-key' \
             BEGIN SELECT RAISE(ABORT, 'injected receipt failure'); END;",
        )
        .expect("injected failure");
    }

    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let error = db
        .register_repository(&request(
            "boom-key",
            "agent-1",
            worktree_context(&root, Some("main")),
        ))
        .expect_err("the injected failure aborts the transaction");
    assert_eq!(error.code(), ErrorCode::Storage);

    assert_eq!(
        count(&db_path, "repositories"),
        0,
        "no repository row survives"
    );
    assert_eq!(count(&db_path, "worktrees"), 0, "no worktree row survives");
    assert_eq!(count(&db_path, "repository_remotes"), 0);
    assert_eq!(
        count(&db_path, "idempotency_keys"),
        0,
        "no receipt survives"
    );

    {
        let conn = raw(&db_path);
        conn.execute_batch("DROP TRIGGER reject_receipt;")
            .expect("drop the injection");
    }

    // No receipt was left behind, so the same key is a fresh registration.
    let outcome = register(
        &mut db,
        &request("boom-key", "agent-1", worktree_context(&root, Some("main"))),
    );
    assert!(!outcome.replayed);
    assert_eq!(count(&db_path, "repositories"), 1);
    assert_eq!(count(&db_path, "idempotency_keys"), 1);
}

#[test]
fn canonical_request_bytes_ignore_observed_metadata_and_remote_order() {
    let scratch = Scratch::new("canonical");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let git_dir = format!("{root}/.git");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");

    register(
        &mut db,
        &request("key-a", "agent-1", worktree_context(&root, Some("main"))),
    );

    let mut variant = worktree_context(&root, Some("topic"));
    variant.input_path = format!("{root}/nested/");
    variant.location = location(
        &root,
        &git_dir,
        &git_dir,
        false,
        Some("topic"),
        Some(OTHER_HEAD),
    );
    variant.remotes = vec![
        RemoteRef {
            name: "upstream".to_owned(),
            url: UPSTREAM_URL.to_owned(),
        },
        RemoteRef {
            name: "origin".to_owned(),
            url: ORIGIN_URL.to_owned(),
        },
    ];
    register(&mut db, &request("key-b", "agent-1", variant));

    register(
        &mut db,
        &request("key-c", "agent-2", worktree_context(&root, Some("main"))),
    );

    let base = receipt_bytes(&db_path, "key-a");
    assert_eq!(
        base,
        receipt_bytes(&db_path, "key-b"),
        "nested paths, branch, HEAD and remote order are not part of the fingerprint"
    );
    assert_ne!(
        base,
        receipt_bytes(&db_path, "key-c"),
        "a different actor must change the fingerprint"
    );
    let decoded: serde_json::Value = serde_json::from_slice(&base).expect("utf-8 JSON");
    assert_eq!(decoded["operation"], json!("repo.register"));
    assert_eq!(decoded["actor"]["actor"], json!("agent-1"));
    assert_eq!(decoded["context"]["kind"], json!("worktree"));
    assert_eq!(decoded["context"]["git_common_dir"], json!(git_dir));
    assert!(decoded["context"].get("remotes").is_none());
    assert!(
        !serde_json::to_string(&decoded)
            .expect("json")
            .contains("head_commit")
    );
}

#[test]
fn remote_matches_are_unique_and_sorted() {
    let scratch = Scratch::new("remote-matches");
    let db_path = scratch.db_path();
    let first_root = scratch.child("a");
    let second_root = scratch.child("b");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let first = register(
        &mut db,
        &request(
            "key-a",
            "agent-1",
            worktree_context(&first_root, Some("main")),
        ),
    );
    let second = register(
        &mut db,
        &request(
            "key-b",
            "agent-1",
            worktree_context(&second_root, Some("main")),
        ),
    );

    // A second remote on the first repository pointing at the same URL must not
    // duplicate the match.
    {
        let conn = raw(&db_path);
        conn.execute(
            "INSERT INTO repository_remotes (repository_id, name, url) VALUES (?1, ?2, ?3)",
            rusqlite::params![first.repository.id.to_blob().to_vec(), "mirror", ORIGIN_URL],
        )
        .expect("second remote row");
    }

    let matches = db
        .find_repositories_by_remote_url(ORIGIN_URL)
        .expect("matches");
    assert_eq!(matches.len(), 2);
    assert_eq!(
        matches,
        vec![first.repository.clone(), second.repository.clone()]
    );
}

#[test]
fn describe_repository_is_not_found_for_an_unknown_id() {
    let scratch = Scratch::new("unknown");
    let db = Database::open_read_write(&scratch.db_path()).expect("write path opens");
    let missing = RepositoryId::generate();
    let error = db.describe_repository(missing).expect_err("unknown id");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.details()["entity"], json!("repository"));
    assert_eq!(error.details()["id"], json!(missing.to_string()));
}

#[test]
fn read_snapshot_composes_reads_and_recovers_from_errors() {
    let scratch = Scratch::new("snapshot");
    let db_path = scratch.db_path();
    let first_root = scratch.child("a");
    let second_root = scratch.child("b");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    register(
        &mut db,
        &request(
            "key-a",
            "agent-1",
            worktree_context(&first_root, Some("main")),
        ),
    );

    let count_in_snapshot = db
        .read_snapshot(|db| {
            let repositories = db.list_repositories()?;
            let nested = db.read_snapshot(|db| Ok(db.summary()?.worktrees))?;
            Ok((repositories.len(), nested))
        })
        .expect("snapshot reads succeed");
    assert_eq!(count_in_snapshot, (1, 1));

    let error = db
        .read_snapshot(|_| Err::<(), OlorError>(OlorError::usage("closed early")))
        .expect_err("the closure error propagates");
    assert_eq!(error.code(), ErrorCode::Usage);

    // The failed snapshot left no transaction open: a write still works.
    register(
        &mut db,
        &request(
            "key-b",
            "agent-1",
            worktree_context(&second_root, Some("main")),
        ),
    );
    assert_eq!(db.list_repositories().expect("list").len(), 2);
}

#[test]
fn read_snapshot_sees_one_stable_view_across_a_concurrent_write() {
    let scratch = Scratch::new("snapshot-concurrent");
    let db_path = scratch.db_path();
    let first_root = scratch.child("a");
    let second_root = scratch.child("b");
    {
        let mut db = Database::open_read_write(&db_path).expect("write path opens");
        register(
            &mut db,
            &request(
                "key-a",
                "agent-1",
                worktree_context(&first_root, Some("main")),
            ),
        );
    }

    let reader = Database::open_read_only(&db_path).expect("read path opens");
    let (established_tx, established_rx) = mpsc::channel();
    let (written_tx, written_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        reader
            .read_snapshot(|db| {
                let before = db.list_repositories()?.len();
                established_tx.send(()).expect("signal");
                written_rx.recv().expect("wait for the writer");
                let after = db.list_repositories()?.len();
                Ok((before, after))
            })
            .expect("snapshot reads succeed")
    });

    established_rx.recv().expect("reader is in its snapshot");
    {
        let mut writer = Database::open_read_write(&db_path).expect("write path opens");
        register(
            &mut writer,
            &request(
                "key-b",
                "agent-1",
                worktree_context(&second_root, Some("main")),
            ),
        );
    }
    written_tx.send(()).expect("release the reader");

    let (before, after) = handle.join().expect("reader thread");
    assert_eq!(before, 1);
    assert_eq!(after, 1, "one snapshot must hide a concurrent commit");
    assert_eq!(count(&db_path, "repositories"), 2);
}

#[cfg(unix)]
#[test]
fn read_only_open_works_when_the_directory_is_not_writable() {
    use std::os::unix::fs::PermissionsExt;

    let scratch = Scratch::new("readonly-dir");
    let db_path = scratch.db_path();
    {
        let mut db = Database::open_read_write(&db_path).expect("write path opens");
        register(
            &mut db,
            &request(
                "key-a",
                "agent-1",
                worktree_context(&scratch.child("a"), Some("main")),
            ),
        );
    }

    let original = fs::metadata(&scratch.path)
        .expect("dir metadata")
        .permissions();
    let mut read_only = original.clone();
    read_only.set_mode(0o500);
    fs::set_permissions(&scratch.path, read_only).expect("chmod the directory");

    let probe = fs::File::create(scratch.path.join("probe"));
    let enforced = probe.is_err();
    if probe.is_ok() {
        fs::remove_file(scratch.path.join("probe")).expect("remove the probe");
    }
    // No silent skip: the case is required, so an environment where permission
    // bits are not enforced (root) fails here instead of passing vacuously.
    assert!(
        enforced,
        "this test needs a process whose permission bits are enforced (uid != 0); \
         running as root would prove nothing"
    );

    let opened = Database::open_read_only(&db_path);
    fs::set_permissions(&scratch.path, original).expect("restore the directory");
    let db = opened.expect("a read-only open must not need write access");
    assert_eq!(db.schema_state().expect("state"), SchemaState::Current);
    assert_eq!(db.summary().expect("summary").repositories, 1);
}

/// Directory entries with size and modification time, for "created nothing" checks.
#[cfg(unix)]
fn directory_snapshot(directory: &Path) -> Vec<(String, u64)> {
    let mut entries = fs::read_dir(directory)
        .expect("read the fixture directory")
        .map(|entry| {
            let entry = entry.expect("fixture entry");
            let metadata = fs::symlink_metadata(entry.path()).expect("fixture metadata");
            (
                entry.file_name().to_string_lossy().into_owned(),
                metadata.len(),
            )
        })
        .collect::<Vec<_>>();
    entries.sort();
    entries
}

#[cfg(unix)]
struct RestrictedEntry {
    path: PathBuf,
    permissions: fs::Permissions,
}

#[cfg(unix)]
impl Drop for RestrictedEntry {
    fn drop(&mut self) {
        // Robust cleanup: permission bits are restored even when an assertion
        // inside the restriction window panics.
        let _ = fs::set_permissions(&self.path, self.permissions.clone());
    }
}

#[cfg(unix)]
fn restrict_permissions(path: &Path, mode: u32) -> RestrictedEntry {
    use std::os::unix::fs::PermissionsExt;

    let permissions = fs::metadata(path)
        .expect("restricted path metadata")
        .permissions();
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("chmod the restricted path");
    RestrictedEntry {
        path: path.to_path_buf(),
        permissions,
    }
}

#[cfg(unix)]
#[test]
fn a_reader_uses_existing_wal_sidecars_in_a_non_writable_directory() {
    let scratch = Scratch::new("wal-reader");
    let db_path = scratch.db_path();

    // The writer stays open so `-wal`/`-shm` are real, live sidecars rather than
    // files this test imagined.
    let mut writer = Database::open_read_write(&db_path).expect("write path opens");
    register(
        &mut writer,
        &request(
            "key-a",
            "agent-1",
            worktree_context(&scratch.child("a"), Some("main")),
        ),
    );
    for sidecar in ["olorin.sqlite3-wal", "olorin.sqlite3-shm"] {
        assert!(
            scratch.path.join(sidecar).exists(),
            "the write path must use WAL, so {sidecar} must exist"
        );
    }
    let before = directory_snapshot(&scratch.path);

    // The restriction stays in place for the open *and* for the reads: a reader
    // that could only answer after the directory became writable would prove
    // nothing about a read-only deployment.
    let guard = restrict_permissions(&scratch.path, 0o500);
    let enforced = fs::File::create(scratch.path.join("probe")).is_err();
    let observed = Database::open_read_only(&db_path).map(|db| {
        let state = db.schema_state();
        let summary = db.summary();
        (state, summary)
    });
    let after = directory_snapshot(&scratch.path);
    drop(guard);

    assert!(
        enforced,
        "this test needs a process whose permission bits are enforced (uid != 0); \
         running as root would prove nothing"
    );
    let (state, summary) = observed
        .expect("SQLite reads a WAL database through existing sidecars without write access");
    assert_eq!(state.expect("state"), SchemaState::Current);
    let summary = summary.expect("summary");
    assert_eq!(summary.repositories, 1, "committed rows stay visible");
    assert_eq!(summary.worktrees, 1);
    assert_eq!(
        before, after,
        "a read must not create or rewrite files in a read-only directory"
    );
    drop(writer);
}

#[cfg(unix)]
#[test]
fn a_reader_that_cannot_read_the_wal_reports_storage_not_absence() {
    let scratch = Scratch::new("wal-unreadable");
    let db_path = scratch.db_path();
    // The writer stays open: closing the last connection checkpoints the WAL and
    // removes the sidecars, leaving nothing to copy.
    let mut writer = Database::open_read_write(&db_path).expect("write path opens");
    register(
        &mut writer,
        &request(
            "key-a",
            "agent-1",
            worktree_context(&scratch.child("a"), Some("main")),
        ),
    );

    // A read-only copy of the database plus its WAL, without the transient
    // `-shm` index: coordination exists, but SQLite cannot read it here.
    let copy = scratch.path.join("copy");
    fs::create_dir_all(&copy).expect("create copy directory");
    for name in ["olorin.sqlite3", "olorin.sqlite3-wal"] {
        fs::copy(scratch.path.join(name), copy.join(name)).expect("copy the database file");
    }
    let copied_db = copy.join("olorin.sqlite3");
    let copied_wal = copy.join("olorin.sqlite3-wal");
    assert!(
        copied_wal.exists(),
        "the WAL sidecar must be part of the copy"
    );

    // Both permissions are restored on drop, so a panic cannot leave an
    // unreadable fixture behind.
    let _wal_guard = restrict_permissions(&copied_wal, 0o000);
    let directory_guard = restrict_permissions(&copy, 0o500);
    let before = directory_snapshot(&copy);
    // The failure must happen while the directory is still non-writable, so the
    // error cannot come from a later, unrelated permission change.
    let opened = Database::open_read_only(&copied_db);
    let observed: Result<(), OlorError> = match opened {
        Err(error) => Err(error),
        Ok(db) => match db.schema_state() {
            Ok(state) => panic!("an unreadable WAL cannot report {state:?}"),
            Err(error) => Err(error),
        },
    };
    let after = directory_snapshot(&copy);
    drop(directory_guard);

    let error = observed.expect_err("an unreadable WAL cannot be treated as an empty database");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(error.exit_code(), 6);
    assert_eq!(
        error.details()["reason"],
        json!("cannot_open"),
        "the failure is reported as an unreadable database, not as absence: {error:?}"
    );
    assert_eq!(
        error.details()["db_path"],
        json!(copied_db.display().to_string())
    );
    assert_ne!(error.code(), ErrorCode::NotFound);
    assert_ne!(error.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(before, after, "a failed open must not create files");
    assert!(
        copied_db.exists(),
        "a failed open must not remove the database"
    );
    drop(writer);
}

#[test]
fn persisted_remote_urls_never_keep_credentials_or_query_parts() {
    let scratch = Scratch::new("remote-sanitize");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let context = PhysicalGitContext {
        input_path: root.clone(),
        location: location(
            &root,
            &format!("{root}/.git"),
            &format!("{root}/.git"),
            false,
            Some("main"),
            None,
        ),
        // The storage request DTO is public, so a caller can hand over a raw URL.
        remotes: vec![RemoteRef {
            name: "origin".to_owned(),
            url: "https://user:token@example.com/acme/olorin.git?ref=main#readme".to_owned(),
        }],
    };

    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    register(&mut db, &request("key-1", "agent-1", context));

    let stored: String = raw(&db_path)
        .query_row("SELECT url FROM repository_remotes", [], |row| row.get(0))
        .expect("stored url");
    assert_eq!(stored, "https://example.com/acme/olorin.git");
    assert_eq!(
        db.find_repositories_by_remote_url("https://example.com/acme/olorin.git")
            .expect("lookup")
            .len(),
        1
    );
}

#[test]
fn concurrent_fresh_opens_migrate_once_and_every_registration_succeeds() {
    use std::sync::{Arc, Barrier};

    let scratch = Scratch::new("concurrent-migration");
    let db_path = scratch.db_path();
    let writers = 4_usize;
    let start = Arc::new(Barrier::new(writers));
    let mut handles = Vec::new();
    for index in 0..writers {
        let db_path = db_path.clone();
        let start = Arc::clone(&start);
        let root = scratch.child(&format!("work-{index}"));
        handles.push(thread::spawn(move || -> Result<(), String> {
            start.wait();
            let mut db = Database::open_read_write(&db_path).map_err(|error| error.to_string())?;
            let state = db.schema_state().map_err(|error| error.to_string())?;
            if state != SchemaState::Current {
                return Err(format!("concurrent open saw {state:?} instead of Current"));
            }
            let request = request(
                &format!("key-{index}"),
                "agent-1",
                worktree_context(&root, Some("main")),
            );
            let outcome = db
                .register_repository(&request)
                .map_err(|error| error.to_string())?;
            if outcome.replayed {
                return Err("a first registration must not be a replay".to_owned());
            }
            let replay = db
                .register_repository(&request)
                .map_err(|error| error.to_string())?;
            if !replay.replayed || replay.repository != outcome.repository {
                return Err("a repeated key must replay the original outcome".to_owned());
            }
            Ok(())
        }));
    }
    for handle in handles {
        handle
            .join()
            .expect("no writer may panic during a concurrent first open")
            .expect("every concurrent fresh open and registration must succeed");
    }

    assert_eq!(
        user_version(&db_path),
        SCHEMA_VERSION,
        "the current schema version must be recorded exactly once"
    );
    assert_eq!(
        journal_mode(&db_path).to_lowercase(),
        "wal",
        "the first write path must leave the database in WAL mode"
    );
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
        "concurrent initialisers must not leave a partial or duplicated schema"
    );
    assert_eq!(count(&db_path, "repositories"), writers as i64);
    assert_eq!(count(&db_path, "worktrees"), writers as i64);
    assert_eq!(count(&db_path, "idempotency_keys"), writers as i64);
}

#[test]
fn the_same_key_with_a_different_stored_operation_conflicts_and_writes_nothing() {
    let scratch = Scratch::new("operation-collision");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let request = request("same-key", "agent-1", worktree_context(&root, Some("main")));
    register(&mut db, &request);

    // Synthetic persisted state: the bytes are exactly the ones this request
    // produces, but the stored discriminator names another operation.
    let bytes = receipt_bytes(&db_path, "same-key");
    raw(&db_path)
        .execute(
            "UPDATE idempotency_keys SET operation = 'repo.other' WHERE key = 'same-key'",
            [],
        )
        .expect("rewrite the stored operation");
    assert_eq!(receipt_bytes(&db_path, "same-key"), bytes);
    let repositories = count(&db_path, "repositories");
    let worktrees = count(&db_path, "worktrees");
    let receipts = count(&db_path, "idempotency_keys");

    let error = db
        .register_repository(&request)
        .expect_err("equal bytes with a different operation must conflict");
    assert_eq!(error.code(), ErrorCode::Conflict);
    assert_eq!(error.exit_code(), 4);
    assert_eq!(
        error.details()["idempotency_key"],
        serde_json::json!("same-key")
    );
    assert_eq!(
        error.details()["stored_operation"],
        serde_json::json!("repo.other"),
        "the conflict must report the stored discriminator"
    );
    assert_eq!(
        error.details()["requested_operation"],
        serde_json::json!("repo.register")
    );
    assert_eq!(count(&db_path, "repositories"), repositories);
    assert_eq!(count(&db_path, "worktrees"), worktrees);
    assert_eq!(count(&db_path, "idempotency_keys"), receipts);
}

#[test]
fn a_corrupt_stored_response_is_invalid_persisted_data_and_writes_nothing() {
    let scratch = Scratch::new("corrupt-receipt");
    let db_path = scratch.db_path();
    let root = scratch.child("work");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    let request = request("same-key", "agent-1", worktree_context(&root, Some("main")));
    register(&mut db, &request);

    raw(&db_path)
        .execute(
            "UPDATE idempotency_keys SET response_json = CAST('not json' AS BLOB) \
             WHERE key = 'same-key'",
            [],
        )
        .expect("corrupt the stored response");
    let repositories = count(&db_path, "repositories");
    let worktrees = count(&db_path, "worktrees");
    let receipts = count(&db_path, "idempotency_keys");

    let error = db
        .register_repository(&request)
        .expect_err("an undecodable stored response is corruption, not a replay");
    assert_eq!(error.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(error.exit_code(), 6);
    assert_eq!(
        error.details()["table"],
        serde_json::json!("idempotency_keys")
    );
    assert_eq!(
        error.details()["column"],
        serde_json::json!("response_json")
    );
    assert_eq!(
        error.details()["reason"],
        serde_json::json!("undecodable_receipt")
    );
    assert_eq!(count(&db_path, "repositories"), repositories);
    assert_eq!(count(&db_path, "worktrees"), worktrees);
    assert_eq!(count(&db_path, "idempotency_keys"), receipts);
}

#[test]
fn listing_repositories_groups_worktrees_in_stable_sorted_order() {
    let scratch = Scratch::new("list-order");
    let db_path = scratch.db_path();
    // Register out of lexical order, with two worktrees in one repository.
    let second = scratch.child("b");
    let first = scratch.child("a");
    let mut db = Database::open_read_write(&db_path).expect("write path opens");
    register(
        &mut db,
        &request("key-b", "agent-1", worktree_context(&second, Some("main"))),
    );
    register(
        &mut db,
        &request("key-a", "agent-1", worktree_context(&first, Some("main"))),
    );
    let moved = scratch.child("a-moved");
    let common = format!("{first}/.git");
    register(
        &mut db,
        &request(
            "key-a-moved",
            "agent-1",
            PhysicalGitContext {
                input_path: moved.clone(),
                location: location(
                    &moved,
                    &format!("{common}/worktrees/moved"),
                    &common,
                    false,
                    Some("topic"),
                    Some(HEAD),
                ),
                remotes: Vec::new(),
            },
        ),
    );

    let listed = db.list_repositories().expect("list");
    assert_eq!(listed.len(), 2);
    let common_dirs: Vec<&str> = listed
        .iter()
        .map(|detail| detail.repository.canonical_git_common_dir.as_str())
        .collect();
    let mut sorted = common_dirs.clone();
    sorted.sort_unstable();
    assert_eq!(
        common_dirs, sorted,
        "repositories stay sorted by common dir"
    );

    let first_detail = listed
        .iter()
        .find(|detail| {
            detail
                .repository
                .canonical_git_common_dir
                .contains("/a/.git")
        })
        .expect("the first checkout is listed");
    let paths: Vec<&str> = first_detail
        .worktrees
        .iter()
        .map(|worktree| worktree.canonical_path.as_str())
        .collect();
    assert_eq!(
        paths,
        vec![first.as_str(), moved.as_str()],
        "worktrees stay sorted by canonical path and grouped under their repository"
    );
    assert_eq!(
        db.describe_repository(first_detail.repository.id)
            .expect("detail")
            .worktrees,
        first_detail.worktrees,
        "a single detail carries the same worktrees as the listing"
    );
}
