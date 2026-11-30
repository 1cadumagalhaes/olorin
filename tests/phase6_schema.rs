//! Schema-v6 migration regression coverage.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::storage::{Database, SCHEMA_VERSION};
use rusqlite::Connection;

static NEXT: AtomicU64 = AtomicU64::new(0);

fn database_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "olorin-phase6-schema-{}-{}.sqlite3",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

const V5_TABLES: [&str; 21] = [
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
];

fn row_counts(path: &PathBuf) -> Vec<(String, i64)> {
    let conn = Connection::open(path).expect("open fixture");
    V5_TABLES
        .iter()
        .map(|table| {
            let sql = format!("SELECT COUNT(*) FROM {table}");
            let count = conn
                .query_row(&sql, [], |row| row.get(0))
                .expect("count table rows");
            ((*table).to_owned(), count)
        })
        .collect()
}

#[test]
fn migration_from_v5_fixture_preserves_every_row_and_reaches_v6() {
    let path = database_path();
    {
        let _db = Database::open_read_write(&path).expect("create schema-v6 fixture");
    }
    let conn = Connection::open(&path).expect("open fixture");
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DROP TABLE attempt_blockers;
         DROP TABLE attempt_evidence_waivers;
         DROP TABLE evidence_artifacts;
         PRAGMA user_version = 5;",
    )
    .expect("downgrade fixture to v5");
    drop(conn);
    let before = row_counts(&path);

    let migrated = Database::migrate_only(&path).expect("migrate v5 fixture");
    assert!(migrated.applied);
    assert_eq!(migrated.from, Some(5));
    assert_eq!(migrated.to, SCHEMA_VERSION);
    assert_eq!(
        row_counts(&path),
        before,
        "migration must not rewrite or add rows"
    );
    let conn = Connection::open(&path).expect("inspect migrated database");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("version");
    assert_eq!(version, 6);
    for table in [
        "attempt_blockers",
        "attempt_evidence_waivers",
        "evidence_artifacts",
    ] {
        let exists: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                [table],
                |row| row.get(0),
            )
            .expect("table existence");
        assert_eq!(exists, 1, "missing {table}");
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn schema_v6_creates_the_sha256_index_and_rejects_non_external_blockers() {
    let path = database_path();
    let _db = Database::open_read_write(&path).expect("create schema");
    let conn = Connection::open(&path).expect("open schema");
    let index_exists: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='evidence_artifacts_sha256'",
        [], |row| row.get(0),
    ).expect("index existence");
    assert_eq!(index_exists, 1);
    let insert = conn.execute(
        "INSERT INTO attempt_blockers (attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor) VALUES (?1, 'deprioritized', 'resume later', 1, 'actor')",
        [vec![1_u8; 16]],
    );
    assert!(insert.is_err(), "only external blockers are storable");
    drop(conn);
    drop(_db);
    let _ = std::fs::remove_file(path);
}
