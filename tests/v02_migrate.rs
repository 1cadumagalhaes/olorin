//! Integration tests for `olor migrate` (v0.2 explicit schema upgrade command).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use olorin::storage::SCHEMA_VERSION;
use rusqlite::Connection;
use serde_json::{Value, json};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "olorin-v02-migrate-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("state")).expect("create state directory");
        fs::create_dir_all(path.join("home")).expect("create home directory");
        fs::create_dir_all(path.join("non_git")).expect("create non-git directory");
        Self(path)
    }

    fn db(&self) -> PathBuf {
        self.0.join("state/olorin/olorin.sqlite3")
    }

    fn non_git(&self) -> PathBuf {
        self.0.join("non_git")
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_in(&self.non_git(), args)
    }

    fn run_in(&self, cwd: &Path, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_olor"));
        command.current_dir(cwd);
        command.args(args);
        for key in [
            "XDG_STATE_HOME",
            "HOME",
            "LOCALAPPDATA",
            "APPDATA",
            "OLOR_ACTOR",
            "OLOR_SESSION",
            "OLOR_HARNESS",
        ] {
            command.env_remove(key);
        }
        command
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("HOME", self.0.join("home"))
            .env("OLOR_ACTOR", "test-agent")
            .env("OLOR_SESSION", "test-session")
            .env("OLOR_HARNESS", "test-harness")
            .env("OLOR_TELEMETRY", "0");
        let output = command.output().expect("run compiled olor binary");
        assert!(
            output.stderr.is_empty(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Run {
            code: output.status.code().expect("process exit code"),
            stdout: String::from_utf8(output.stdout).expect("UTF-8 stdout"),
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Run {
    code: i32,
    stdout: String,
}

impl Run {
    fn json(&self) -> Value {
        serde_json::from_str(&self.stdout).expect("one JSON response")
    }
}

fn user_version(path: &Path) -> i64 {
    Connection::open(path)
        .expect("open raw database")
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read schema version")
}

fn journal_mode(path: &Path) -> String {
    Connection::open(path)
        .expect("open raw database")
        .query_row("PRAGMA journal_mode", [], |row| row.get(0))
        .expect("read journal mode")
}

fn receipt(path: &Path, key: &str) -> (String, Vec<u8>, Vec<u8>, i64) {
    Connection::open(path)
        .expect("open raw database")
        .query_row(
            "SELECT operation, request_bytes, response_json, created_at_ms \
             FROM idempotency_keys WHERE key = ?1",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .expect("receipt exists")
}

fn work_item_row(path: &Path, id: &[u8]) -> (Vec<u8>, String, Option<String>, i64, i64, String) {
    Connection::open(path)
        .expect("open raw database")
        .query_row(
            "SELECT id, title, description, version, created_at_ms, created_by_actor \
             FROM work_items WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("work item exists")
}

fn seed_v4_database(sandbox: &Sandbox) -> (PathBuf, String, Vec<u8>) {
    let db_path = sandbox.db();
    let created = sandbox.run(&[
        "work",
        "create",
        "--db-path",
        db_path.to_str().expect("UTF-8 path"),
        "--idempotency-key",
        "migrate-seed-work",
        "--actor",
        "v02-migrate-test",
        "--title",
        "Historical v4 work item",
        "--description",
        "Survives upgrade byte-identically",
    ]);
    assert_eq!(created.code, 0, "{}", created.stdout);
    let work_id = created.json()["result"]["work_item"]["id"]
        .as_str()
        .expect("work item id")
        .to_owned();

    let conn = Connection::open(&db_path).expect("open fixture");
    let raw_id: Vec<u8> = conn
        .query_row("SELECT id FROM work_items LIMIT 1", [], |row| row.get(0))
        .expect("fetch raw work item id");
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF; \
         DROP TABLE verification_baselines; \
         DROP TABLE verification_waivers; \
         DROP TABLE verification_runs; \
         DROP TABLE task_policy_snapshots; \
         DROP TABLE attempt_blockers; \
         DROP TABLE attempt_evidence_waivers; \
         DROP TABLE evidence_artifacts; \
         DROP TABLE stage_deferrals; \
         DROP TABLE task_deferrals; \
         PRAGMA user_version = 4;",
    )
    .expect("downgrade fixture to schema v4");
    drop(conn);
    assert_eq!(user_version(&db_path), 4);
    (db_path, work_id, raw_id)
}

#[test]
fn v4_migrates_atomically_preserving_rows_and_receipts_and_second_run_is_noop() {
    let sandbox = Sandbox::new("v4-upgrade");
    let (db_path, work_id, raw_id) = seed_v4_database(&sandbox);
    let db_str = db_path.to_str().expect("UTF-8 path");

    let row_before = work_item_row(&db_path, &raw_id);
    let receipt_before = receipt(&db_path, "migrate-seed-work");

    let first = sandbox.run(&["migrate", "--db-path", db_str]);
    assert_eq!(first.code, 0, "{}", first.stdout);
    let first_json = first.json();
    assert_eq!(first_json["schema_version"], json!(1));
    assert_eq!(first_json["ok"], json!(true));
    assert_eq!(first_json["command"], json!("migrate"));
    assert_eq!(
        first_json["result"],
        json!({
            "applied": true,
            "from": 4,
            "to": 7,
            "reason": null
        })
    );
    assert_eq!(user_version(&db_path), SCHEMA_VERSION);

    assert_eq!(work_item_row(&db_path, &raw_id), row_before);
    assert_eq!(receipt(&db_path, "migrate-seed-work"), receipt_before);

    let shown = sandbox.run(&["work", "show", &work_id, "--db-path", db_str]);
    assert_eq!(shown.code, 0, "{}", shown.stdout);
    assert_eq!(
        shown.json()["result"]["work_item"]["title"],
        json!("Historical v4 work item")
    );

    let second = sandbox.run(&["migrate", "--db-path", db_str]);
    assert_eq!(second.code, 0, "{}", second.stdout);
    assert_eq!(
        second.json()["result"],
        json!({
            "applied": false,
            "from": 7,
            "to": 7,
            "reason": null
        })
    );
}

#[test]
fn absent_database_succeeds_without_creating_file_or_parent() {
    let sandbox = Sandbox::new("absent");
    let absent_dir = sandbox.0.join("does-not-exist");
    let absent_db = absent_dir.join("olorin.sqlite3");

    let run = sandbox.run(&["migrate", "--db-path", absent_db.to_str().expect("UTF-8")]);
    assert_eq!(run.code, 0, "{}", run.stdout);
    let json = run.json();
    assert_eq!(json["ok"], json!(true));
    assert_eq!(json["command"], json!("migrate"));
    assert_eq!(
        json["result"],
        json!({
            "applied": false,
            "from": null,
            "to": 7,
            "reason": "storage_not_initialized"
        })
    );
    assert!(
        !absent_db.exists(),
        "migrate must never create a missing db"
    );
    assert!(
        !absent_dir.exists(),
        "migrate must never create missing parent directories"
    );

    // Also verify default resolution via XDG_STATE_HOME when no DB exists.
    let default_run = sandbox.run(&["migrate"]);
    assert_eq!(default_run.code, 0, "{}", default_run.stdout);
    assert_eq!(
        default_run.json()["result"],
        json!({
            "applied": false,
            "from": null,
            "to": 7,
            "reason": "storage_not_initialized"
        })
    );
    assert!(!sandbox.db().exists());
}

#[test]
fn future_schema_refuses_with_schema_too_new_and_leaves_database_untouched() {
    let sandbox = Sandbox::new("future");
    let db_path = sandbox.db();
    fs::create_dir_all(db_path.parent().expect("parent")).expect("create parent");
    let conn = Connection::open(&db_path).expect("create future db");
    conn.execute_batch("PRAGMA journal_mode = DELETE; PRAGMA user_version = 99;")
        .expect("set future user_version");
    drop(conn);

    let run = sandbox.run(&["migrate", "--db-path", db_path.to_str().expect("UTF-8")]);
    assert_eq!(run.code, 6, "{}", run.stdout);
    let json = run.json();
    assert_eq!(json["ok"], json!(false));
    assert_eq!(json["command"], json!("migrate"));
    assert_eq!(json["error"]["code"], json!("schema_too_new"));
    assert_eq!(json["error"]["details"]["found_version"], json!(99));
    assert_eq!(json["error"]["details"]["supported_version"], json!(7));
    assert_eq!(user_version(&db_path), 99);
    assert_eq!(journal_mode(&db_path), "delete");
}

#[test]
fn status_on_v4_file_still_refuses_with_migration_required() {
    let sandbox = Sandbox::new("status-refuses-v4");
    let (db_path, _, _) = seed_v4_database(&sandbox);

    let run = sandbox.run(&[
        "status",
        "--path",
        sandbox.non_git().to_str().expect("UTF-8"),
        "--db-path",
        db_path.to_str().expect("UTF-8"),
    ]);
    assert_eq!(run.code, 6, "{}", run.stdout);
    let json = run.json();
    assert_eq!(json["ok"], json!(false));
    assert_eq!(json["command"], json!("status"));
    assert_eq!(json["error"]["code"], json!("migration_required"));
    assert_eq!(user_version(&db_path), 4, "status must never migrate");
}

#[test]
fn damaged_partial_v5_refuses_with_schema_incomplete_and_leaves_database_untouched() {
    let sandbox = Sandbox::new("partial-v5");
    let (db_path, _, _) = seed_v4_database(&sandbox);
    let conn = Connection::open(&db_path).expect("open fixture");
    conn.execute_batch("PRAGMA journal_mode = DELETE; PRAGMA user_version = 5;")
        .expect("mark incomplete db as v5");
    drop(conn);

    let run = sandbox.run(&["migrate", "--db-path", db_path.to_str().expect("UTF-8")]);
    assert_eq!(run.code, 6, "{}", run.stdout);
    let json = run.json();
    assert_eq!(json["ok"], json!(false));
    assert_eq!(json["command"], json!("migrate"));
    assert_eq!(json["error"]["code"], json!("storage"));
    assert_eq!(
        json["error"]["details"]["reason"],
        json!("schema_incomplete")
    );
    assert_eq!(user_version(&db_path), 5);
    assert_eq!(journal_mode(&db_path), "delete");
}

#[test]
fn failing_migration_rolls_back_completely_leaving_old_user_version() {
    let sandbox = Sandbox::new("rollback");
    let (db_path, _, _) = seed_v4_database(&sandbox);
    let conn = Connection::open(&db_path).expect("open fixture");
    // Creating a view named `task_deferrals` passes the table-only pre-check
    // and fails mid-migration inside `V5_DDL` after `stage_deferrals` is
    // created, proving the entire transaction rolls back cleanly.
    conn.execute_batch("CREATE VIEW task_deferrals AS SELECT 1 AS sentinel;")
        .expect("inject colliding view");
    drop(conn);

    let run = sandbox.run(&["migrate", "--db-path", db_path.to_str().expect("UTF-8")]);
    assert_eq!(run.code, 6, "{}", run.stdout);
    assert_eq!(run.json()["error"]["code"], json!("storage"));
    assert_eq!(
        user_version(&db_path),
        4,
        "failed migration must roll back user_version"
    );
    let conn = Connection::open(&db_path).expect("inspect rolled-back db");
    let stage_deferrals_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'stage_deferrals'",
            [],
            |row| row.get(0),
        )
        .expect("query sqlite_master");
    assert_eq!(
        stage_deferrals_exists, 0,
        "partial DDL must roll back with user_version"
    );
}

#[test]
fn migrate_rejects_positional_args_and_ledger_flags_and_handles_paths() {
    let sandbox = Sandbox::new("flags");
    let (db_path, _, _) = seed_v4_database(&sandbox);
    let db_str = db_path.to_str().expect("UTF-8");

    let pos = sandbox.run(&["migrate", "extra", "--db-path", db_str]);
    assert_eq!(pos.code, 2, "{}", pos.stdout);
    assert_eq!(pos.json()["error"]["code"], json!("usage"));

    let with_key = sandbox.run(&[
        "migrate",
        "--idempotency-key",
        "k1",
        "--actor",
        "bot",
        "--db-path",
        db_str,
    ]);
    assert_eq!(with_key.code, 2, "{}", with_key.stdout);
    assert_eq!(with_key.json()["error"]["code"], json!("usage"));

    let missing_path = sandbox.run(&[
        "migrate",
        "--path",
        sandbox.0.join("missing-dir").to_str().expect("UTF-8"),
        "--db-path",
        db_str,
    ]);
    assert_eq!(missing_path.code, 3, "{}", missing_path.stdout);
    assert_eq!(missing_path.json()["error"]["code"], json!("not_found"));

    // Explicit --path to a non-git directory succeeds and upgrades the database.
    let non_git_path = sandbox.run(&[
        "migrate",
        "--path",
        sandbox.non_git().to_str().expect("UTF-8"),
        "--db-path",
        db_str,
    ]);
    assert_eq!(non_git_path.code, 0, "{}", non_git_path.stdout);
    assert_eq!(non_git_path.json()["result"]["applied"], json!(true));

    // Unreadable/invalid --db-path (a directory) returns storage error (exit 6).
    let dir_db = sandbox.run(&[
        "migrate",
        "--db-path",
        sandbox.non_git().to_str().expect("UTF-8"),
    ]);
    assert_eq!(dir_db.code, 6, "{}", dir_db.stdout);
    assert_eq!(dir_db.json()["error"]["code"], json!("storage"));

    // Help text explains why neither --idempotency-key nor --actor is taken.
    let help = sandbox.run(&["migrate", "--help"]);
    assert_eq!(help.code, 0, "{}", help.stdout);
    assert!(
        help.stdout.contains("--idempotency-key") && help.stdout.contains("--actor"),
        "help must document why key/actor are absent: {}",
        help.stdout
    );
}
