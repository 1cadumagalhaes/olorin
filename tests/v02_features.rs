//! Olorin v0.2 integration coverage for legacy v4 upgrade behavior.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use olorin::idempotency::IdempotencyKey;
use olorin::models::{
    ActorMetadata, CreateTaskRequest, CreateWorkItemRequest, DeferStageRequest, ResumeStageRequest,
};
use olorin::storage::{Database, SCHEMA_VERSION};
use rusqlite::Connection;
use serde_json::{Value, json};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "olorin-v02-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("state")).expect("create state directory");
        fs::create_dir_all(path.join("home")).expect("create home directory");
        Self(path)
    }

    fn db(&self) -> PathBuf {
        self.0.join("state/olorin/olorin.sqlite3")
    }

    fn run(&self, args: &[&str]) -> Run {
        let mut command = Command::new(env!("CARGO_BIN_EXE_olor"));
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
            json: serde_json::from_slice(&output.stdout).expect("one JSON response"),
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
    json: Value,
}

fn user_version(path: &Path) -> i64 {
    Connection::open(path)
        .expect("open raw database")
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read schema version")
}

fn receipt(path: &Path, key: &str) -> (Vec<u8>, Vec<u8>) {
    Connection::open(path)
        .expect("open raw database")
        .query_row(
            "SELECT request_bytes, response_json FROM idempotency_keys WHERE key = ?1",
            [key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("receipt exists")
}

fn create_work(sandbox: &Sandbox, key: &str, title: &str) -> Run {
    let db = sandbox.db();
    sandbox.run(&[
        "work",
        "create",
        "--db-path",
        db.to_str().expect("UTF-8 path"),
        "--idempotency-key",
        key,
        "--actor",
        "v02-test",
        "--title",
        title,
    ])
}

#[test]
fn v4_read_refusal_and_first_write_migrate_atomically_without_changing_receipts() {
    let sandbox = Sandbox::new();
    let db_path = sandbox.db();
    let created = create_work(&sandbox, "v02-work-before", "Historical v4 row");
    assert_eq!(created.code, 0, "{}", created.json);

    let second = create_work(&sandbox, "v02-work-second", "Second historical row");
    assert_eq!(second.code, 0, "{}", second.json);
    let historical_receipt = receipt(&db_path, "v02-work-before");
    let second_receipt = receipt(&db_path, "v02-work-second");
    let historical_rows: i64 = Connection::open(&db_path)
        .expect("open fixture")
        .query_row("SELECT COUNT(*) FROM work_items", [], |row| row.get(0))
        .expect("count historical work rows");
    let historical_receipts: i64 = Connection::open(&db_path)
        .expect("open fixture")
        .query_row("SELECT COUNT(*) FROM idempotency_keys", [], |row| {
            row.get(0)
        })
        .expect("count historical receipts");
    let conn = Connection::open(&db_path).expect("open fixture");
    conn.execute_batch(
        "DROP TABLE verification_baselines; DROP TABLE verification_waivers; DROP TABLE verification_runs; DROP TABLE task_policy_snapshots; DROP TABLE attempt_blockers; DROP TABLE attempt_evidence_waivers; DROP TABLE evidence_artifacts; DROP TABLE stage_deferrals; DROP TABLE task_deferrals; PRAGMA user_version = 4;",
    )
    .expect("make a schema-v4 fixture");
    drop(conn);
    assert_eq!(user_version(&db_path), 4);

    let read = sandbox.run(&[
        "work",
        "list",
        "--db-path",
        db_path.to_str().expect("UTF-8 path"),
    ]);
    assert_eq!(read.code, 6, "{}", read.json);
    assert_eq!(read.json["error"]["code"], json!("migration_required"));
    assert_eq!(user_version(&db_path), 4, "reads do not migrate");

    let write = create_work(&sandbox, "v02-work-after", "First current-schema write");
    assert_eq!(write.code, 0, "{}", write.json);
    assert_eq!(
        user_version(&db_path),
        SCHEMA_VERSION,
        "first write reaches the current schema"
    );
    assert_eq!(receipt(&db_path, "v02-work-before"), historical_receipt);
    assert_eq!(receipt(&db_path, "v02-work-second"), second_receipt);
    let conn = Connection::open(&db_path).expect("inspect migrated rows");
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM work_items", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        historical_rows + 1
    );
    assert_eq!(
        conn.query_row("SELECT COUNT(*) FROM idempotency_keys", [], |row| row
            .get::<_, i64>(0))
            .unwrap(),
        historical_receipts + 1
    );
    drop(conn);
    assert_eq!(
        sandbox
            .run(&[
                "work",
                "show",
                created.json["result"]["work_item"]["id"]
                    .as_str()
                    .expect("work item id"),
                "--db-path",
                db_path.to_str().expect("UTF-8 path"),
            ])
            .code,
        0,
        "the historical row remains readable after migration"
    );
}

#[test]
fn stage_deferral_is_derived_on_reads_and_resume_is_idempotent() {
    let sandbox = Sandbox::new();
    let db_path = sandbox.db();
    let mut db = Database::open_read_write(&db_path).expect("open storage API");
    let actor = ActorMetadata::parse("worker", Some("session-1".into()), Some("harness-1".into()))
        .expect("actor");
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: IdempotencyKey::parse("defer-work").expect("key"),
            actor: actor.clone(),
            title: "Deferral fixture".into(),
            description: None,
            repository_ids: Vec::new(),
        })
        .expect("work item")
        .work_item;
    let task = db
        .create_task(&CreateTaskRequest {
            idempotency_key: IdempotencyKey::parse("defer-task-create").expect("key"),
            actor: actor.clone(),
            work_item_id: work.id,
            title: "Task".into(),
            description: None,
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .expect("simple task");
    let stage = task.stages[0].clone();
    let deferred = db
        .defer_stage(&DeferStageRequest {
            idempotency_key: IdempotencyKey::parse("defer-stage").expect("key"),
            actor: actor.clone(),
            stage_id: stage.id,
            reason: "waiting for input".into(),
            until_ms: Some(olorin::time::Timestamp::from_unix_millis(9_999_999_999_999)),
            snooze_ms: None,
            expected_stage_version: stage.version,
            claim_id: None,
            generation: None,
        })
        .expect("defer stage");
    assert!(deferred.applied);
    let version = deferred.stage.version;
    let detail = db.describe_stage(stage.id).expect("read stage");
    assert_eq!(detail.state, olorin::models::StageExecutionState::Deferred);
    assert!(!detail.eligible);
    assert_eq!(
        detail.deferral.as_ref().unwrap().reason,
        "waiting for input"
    );

    let duplicate = db
        .defer_stage(&DeferStageRequest {
            idempotency_key: IdempotencyKey::parse("defer-stage-again").expect("key"),
            actor: actor.clone(),
            stage_id: stage.id,
            reason: "waiting for input".into(),
            until_ms: Some(olorin::time::Timestamp::from_unix_millis(9_999_999_999_999)),
            snooze_ms: None,
            expected_stage_version: version,
            claim_id: None,
            generation: None,
        })
        .expect("identical defer is a no-op");
    assert!(!duplicate.applied);
    assert_eq!(duplicate.stage.version, version);

    let resumed = db
        .resume_stage(&ResumeStageRequest {
            idempotency_key: IdempotencyKey::parse("resume-stage").expect("key"),
            actor: actor.clone(),
            stage_id: stage.id,
            expected_stage_version: version,
        })
        .expect("resume stage");
    assert!(resumed.applied);
    let no_op = db
        .resume_stage(&ResumeStageRequest {
            idempotency_key: IdempotencyKey::parse("resume-stage-again").expect("key"),
            actor: actor.clone(),
            stage_id: stage.id,
            expected_stage_version: resumed.stage.version,
        })
        .expect("resuming an active stage is a no-op");
    assert!(!no_op.applied);
    assert_eq!(no_op.stage.version, resumed.stage.version);
    assert_eq!(
        db.describe_stage(stage.id).expect("read stage").state,
        olorin::models::StageExecutionState::Eligible
    );

    let expiring_task = db
        .create_task(&CreateTaskRequest {
            idempotency_key: IdempotencyKey::parse("expire-task-create").expect("key"),
            actor: actor.clone(),
            work_item_id: work.id,
            title: "Expiring task".into(),
            description: None,
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .expect("expiring task");
    let expiring_stage = expiring_task.stages[0].clone();
    let expiring_defer = db
        .defer_stage(&DeferStageRequest {
            idempotency_key: IdempotencyKey::parse("expire-stage-defer").expect("key"),
            actor,
            stage_id: expiring_stage.id,
            reason: "expire by clock fixture".into(),
            until_ms: Some(olorin::time::Timestamp::from_unix_millis(i64::MAX)),
            snooze_ms: None,
            expected_stage_version: expiring_stage.version,
            claim_id: None,
            generation: None,
        })
        .expect("defer expiring stage");
    Connection::open(&db_path)
        .expect("open clock fixture")
        .execute(
            "UPDATE stage_deferrals SET until_ms = 1 WHERE stage_id = ?1",
            [expiring_stage.id.to_blob().to_vec()],
        )
        .expect("advance deadline past current clock without sleeping");
    let expired = db
        .describe_stage(expiring_stage.id)
        .expect("read expired stage");
    assert!(expired.eligible, "expiry is derived on read");
    assert_eq!(expired.state, olorin::models::StageExecutionState::Eligible);
    assert_eq!(
        expired.stage.version, expiring_defer.stage.version,
        "expiry did not write or advance the stage"
    );
}

#[test]
fn v4_to_v7_migration_rolls_back_partial_tables_and_retries_cleanly() {
    let sandbox = Sandbox::new();
    let created = create_work(&sandbox, "rollback-seed", "Seed");
    assert_eq!(created.code, 0, "{}", created.json);
    let db_path = sandbox.db();
    let conn = Connection::open(&db_path).expect("open fixture");
    conn.execute_batch(
        "DROP TABLE verification_baselines; DROP TABLE verification_waivers; DROP TABLE verification_runs; DROP TABLE task_policy_snapshots; DROP TABLE attempt_blockers; DROP TABLE attempt_evidence_waivers; DROP TABLE evidence_artifacts; DROP TABLE stage_deferrals; DROP TABLE task_deferrals; \
         CREATE VIEW task_deferrals AS SELECT 1 AS collision; PRAGMA user_version = 4;",
    )
    .expect("install a late migration obstacle");
    drop(conn);

    let failed = create_work(&sandbox, "rollback-fail", "Must roll back");
    assert_eq!(failed.code, 6, "{}", failed.json);
    assert_eq!(user_version(&db_path), 4, "failed migration keeps v4");
    let conn = Connection::open(&db_path).expect("inspect rolled-back database");
    let v5_table_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' \
             AND name IN ('stage_deferrals','task_deferrals')",
            [],
            |row| row.get(0),
        )
        .expect("count v5 tables");
    assert_eq!(v5_table_count, 0, "partial v5 tables are rolled back");
    conn.execute_batch("DROP VIEW task_deferrals;")
        .expect("remove obstacle");
    drop(conn);

    let retried = create_work(&sandbox, "rollback-retry", "Migration retry");
    assert_eq!(retried.code, 0, "{}", retried.json);
    assert_eq!(
        user_version(&db_path),
        SCHEMA_VERSION,
        "migration retry succeeds"
    );
}

#[test]
fn task_graph_cli_builds_fan_out_join_with_approvers() {
    let sandbox = Sandbox::new();
    let work = create_work(&sandbox, "graph-work", "Graph work");
    assert_eq!(work.code, 0, "{}", work.json);
    let work_id = work.json["result"]["work_item"]["id"]
        .as_str()
        .expect("work item id");
    let db_path = sandbox.db();
    let graph = json!({"stages":[
        {"key":"design","title":"Design","required":true,"assignee":"worker"},
        {"key":"left","title":"Left","required":true,"assignee":"worker","depends_on":["design"]},
        {"key":"right","title":"Right","required":false,"depends_on":["design"]},
        {"key":"review","title":"Review","required":true,"approver":"reviewer","depends_on":["left","right"]}
    ]}).to_string();
    let created = sandbox.run(&[
        "task",
        "create",
        "--db-path",
        db_path.to_str().unwrap(),
        "--work",
        work_id,
        "--title",
        "Graph task",
        "--actor",
        "owner",
        "--idempotency-key",
        "graph-task",
        "--approver",
        "reviewer",
        "--graph-json",
        &graph,
    ]);
    assert_eq!(created.code, 0, "{}", created.json);
    let stages = created.json["result"]["stages"]
        .as_array()
        .unwrap_or_else(|| panic!("{}", created.json));
    assert_eq!(stages.len(), 4);
    let review = stages
        .iter()
        .find(|stage| stage["title"] == "Review")
        .unwrap_or_else(|| panic!("stages: {stages:?}"));
    assert_eq!(review["approver"], json!("reviewer"));
    assert_eq!(
        created.json["result"]["dependencies"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
}

#[test]
fn graph_validation_errors_do_not_create_database() {
    // Every case below is decidable from the payload alone, so the state file
    // must stay absent. `--work` is a syntactically valid id on purpose: with a
    // malformed one the work parser fails first and the assertion would pass
    // without ever exercising the graph validator.
    let cases: [(&str, &str, i32, &str, Option<&str>); 7] = [
        ("empty", r#"{"stages":[]}"#, 2, "usage", None),
        (
            "duplicate-key",
            r#"{"stages":[{"key":"x","title":"X","required":true},{"key":"x","title":"Y","required":true}]}"#,
            2,
            "usage",
            None,
        ),
        (
            "reserved",
            r#"{"stages":[{"key":"stage_bad","title":"X","required":true}]}"#,
            2,
            "usage",
            None,
        ),
        ("invalid", "not-json", 2, "usage", None),
        (
            "self-dependency",
            r#"{"stages":[{"key":"x","title":"X","required":true,"depends_on":["x"]}]}"#,
            2,
            "usage",
            Some("self_dependency"),
        ),
        (
            "cycle",
            r#"{"stages":[{"key":"a","title":"A","required":true,"depends_on":["b"]},{"key":"b","title":"B","required":true,"depends_on":["a"]}]}"#,
            5,
            "invalid_transition",
            Some("dependency_cycle"),
        ),
        (
            "duplicate-edge",
            r#"{"stages":[{"key":"a","title":"A","required":true},{"key":"b","title":"B","required":true,"depends_on":["a","a"]}]}"#,
            4,
            "conflict",
            Some("duplicate_dependency"),
        ),
    ];
    for (label, graph, exit, code, reason) in cases {
        let sandbox = Sandbox::new();
        let db = sandbox.db();
        let result = sandbox.run(&[
            "task",
            "create",
            "--db-path",
            db.to_str().unwrap(),
            "--work",
            "work_01a21e71-cae9-73b9-8a1e-f260cead56d0",
            "--title",
            "Invalid",
            "--actor",
            "owner",
            "--idempotency-key",
            label,
            "--graph-json",
            graph,
        ]);
        assert_eq!(result.code, exit, "{label}: {}", result.json);
        assert_eq!(result.json["error"]["code"], json!(code), "{label}");
        if let Some(expected) = reason {
            assert_eq!(
                result.json["error"]["details"]["reason"],
                json!(expected),
                "{label}"
            );
        }
        assert!(
            !db.exists(),
            "{label} validation must precede database creation"
        );
    }
}

#[test]
fn task_defer_resume_accepts_duration_and_deadline_and_replays_receipts() {
    let sandbox = Sandbox::new();
    let work = create_work(&sandbox, "task-deferral-work", "Task deferral");
    assert_eq!(work.code, 0, "{}", work.json);
    let work_id = work.json["result"]["work_item"]["id"].as_str().unwrap();
    let task = sandbox.run(&[
        "task",
        "create",
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--work",
        work_id,
        "--title",
        "Open task",
        "--actor",
        "owner",
        "--idempotency-key",
        "task-deferral-create",
        "--simple",
    ]);
    assert_eq!(task.code, 0, "{}", task.json);
    let task_id = task.json["result"]["task"]["id"].as_str().unwrap();

    let duration = sandbox.run(&[
        "task",
        "defer",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--reason",
        "later",
        "--snooze-ms",
        "60000",
        "--expected-version",
        "1",
        "--idempotency-key",
        "task-defer-duration",
        "--actor",
        "owner",
    ]);
    assert_eq!(duration.code, 0, "{}", duration.json);
    assert_eq!(duration.json["result"]["applied"], json!(true));
    let replay = sandbox.run(&[
        "task",
        "defer",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--reason",
        "later",
        "--snooze-ms",
        "60000",
        "--expected-version",
        "1",
        "--idempotency-key",
        "task-defer-duration",
        "--actor",
        "owner",
    ]);
    assert_eq!(replay.code, 0, "{}", replay.json);
    assert_eq!(
        replay.json, duration.json,
        "same-key retry returns stored result"
    );

    let resume = sandbox.run(&[
        "task",
        "resume",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--expected-version",
        "2",
        "--idempotency-key",
        "task-resume",
        "--actor",
        "owner",
    ]);
    assert_eq!(resume.code, 0, "{}", resume.json);
    assert_eq!(resume.json["result"]["applied"], json!(true));
    let until = "2099-01-01T00:00:00Z";
    let deadline = sandbox.run(&[
        "task",
        "defer",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--reason",
        "deadline",
        "--until",
        until,
        "--expected-version",
        "3",
        "--idempotency-key",
        "task-defer-until",
        "--actor",
        "owner",
    ]);
    assert_eq!(deadline.code, 0, "{}", deadline.json);
    let deadline_replay = sandbox.run(&[
        "task",
        "defer",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--reason",
        "deadline",
        "--until",
        until,
        "--expected-version",
        "3",
        "--idempotency-key",
        "task-defer-until",
        "--actor",
        "owner",
    ]);
    assert_eq!(deadline_replay.json, deadline.json);
    let resume = sandbox.run(&[
        "task",
        "resume",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--expected-version",
        "4",
        "--idempotency-key",
        "task-resume-until",
        "--actor",
        "owner",
    ]);
    assert_eq!(resume.code, 0, "{}", resume.json);
    let cancelled = sandbox.run(&[
        "task",
        "cancel",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--reason",
        "terminal fixture",
        "--expected-version",
        "5",
        "--idempotency-key",
        "task-cancel",
        "--actor",
        "owner",
    ]);
    assert_eq!(cancelled.code, 0, "{}", cancelled.json);
    let rejected = sandbox.run(&[
        "task",
        "defer",
        task_id,
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--reason",
        "closed task",
        "--snooze-ms",
        "600000",
        "--expected-version",
        "6",
        "--idempotency-key",
        "task-defer-closed",
        "--actor",
        "owner",
    ]);
    assert_eq!(rejected.code, 5, "{}", rejected.json);
    assert_eq!(
        rejected.json["error"]["details"]["reason"],
        json!("task_closed")
    );
}

#[test]
fn stage_defer_releases_open_claim_and_attempt_and_resume_restores_eligibility() {
    let sandbox = Sandbox::new();
    let work = create_work(&sandbox, "stage-claim-work", "Stage claim deferral");
    assert_eq!(work.code, 0, "{}", work.json);
    let work_id = work.json["result"]["work_item"]["id"].as_str().unwrap();
    let db_path = sandbox.db();
    let task = sandbox.run(&[
        "task",
        "create",
        "--db-path",
        db_path.to_str().unwrap(),
        "--work",
        work_id,
        "--title",
        "Claimed stage",
        "--actor",
        "owner",
        "--idempotency-key",
        "stage-claim-task",
        "--simple",
    ]);
    assert_eq!(task.code, 0, "{}", task.json);
    let stage_id = task.json["result"]["stages"][0]["id"].as_str().unwrap();
    let claimed = sandbox.run(&[
        "stage",
        "claim",
        stage_id,
        "--db-path",
        db_path.to_str().unwrap(),
        "--idempotency-key",
        "stage-claim",
        "--actor",
        "worker",
    ]);
    assert_eq!(claimed.code, 0, "{}", claimed.json);
    let claim_id = claimed.json["result"]["claim"]["id"].as_str().unwrap();
    let generation = claimed.json["result"]["claim"]["generation"]
        .as_i64()
        .unwrap()
        .to_string();
    assert_eq!(
        claimed.json["result"]["attempt"]["state"]["lifecycle"],
        json!("active")
    );
    let deferred = sandbox.run(&[
        "stage",
        "defer",
        stage_id,
        "--db-path",
        db_path.to_str().unwrap(),
        "--reason",
        "blocked on input",
        "--snooze-ms",
        "60000",
        "--expected-stage-version",
        "1",
        "--claim-id",
        claim_id,
        "--generation",
        &generation,
        "--idempotency-key",
        "stage-defer-release",
        "--actor",
        "owner",
    ]);
    assert_eq!(deferred.code, 0, "{}", deferred.json);
    assert_eq!(
        deferred.json["result"]["released_claim"]["claim"]["id"],
        json!(claim_id)
    );
    assert_ne!(
        deferred.json["result"]["released_claim"]["claim"]["status"]["state"],
        json!("active")
    );
    assert_ne!(
        deferred.json["result"]["released_claim"]["attempt"]["state"]["lifecycle"],
        json!("active")
    );
    let show = sandbox.run(&[
        "stage",
        "show",
        stage_id,
        "--db-path",
        db_path.to_str().unwrap(),
    ]);
    assert_eq!(show.code, 0, "{}", show.json);
    assert_eq!(show.json["result"]["state"], json!("deferred"));
    assert_eq!(show.json["result"]["eligible"], json!(false));
    let resumed = sandbox.run(&[
        "stage",
        "resume",
        stage_id,
        "--db-path",
        db_path.to_str().unwrap(),
        "--expected-stage-version",
        "2",
        "--idempotency-key",
        "stage-resume-release",
        "--actor",
        "owner",
    ]);
    assert_eq!(resumed.code, 0, "{}", resumed.json);
    let show = sandbox.run(&[
        "stage",
        "show",
        stage_id,
        "--db-path",
        db_path.to_str().unwrap(),
    ]);
    assert_eq!(show.json["result"]["eligible"], json!(true));
}

#[test]
fn stage_graph_apply_validates_atomically_and_replays_one_receipt() {
    let sandbox = Sandbox::new();
    let work = create_work(&sandbox, "apply-work", "Graph apply");
    assert_eq!(work.code, 0, "{}", work.json);
    let work_id = work.json["result"]["work_item"]["id"].as_str().unwrap();
    let task = sandbox.run(&[
        "task",
        "create",
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--work",
        work_id,
        "--title",
        "Graph task",
        "--actor",
        "owner",
        "--idempotency-key",
        "apply-task",
        "--simple",
    ]);
    assert_eq!(task.code, 0, "{}", task.json);
    let task_id = task.json["result"]["task"]["id"].as_str().unwrap();
    let spec = json!({"stages":[
        {"key":"root","title":"Root","required":true},
        {"key":"left","title":"Left","required":true,"depends_on":["root"]},
        {"key":"right","title":"Right","required":true,"depends_on":["root"]},
        {"key":"join","title":"Join","required":true,"depends_on":["left","right"]}
    ]})
    .to_string();
    let run = |spec: &str, key: &str, version: &str| {
        sandbox.run(&[
            "stage",
            "graph",
            "apply",
            "--db-path",
            sandbox.db().to_str().unwrap(),
            "--task",
            task_id,
            "--expected-task-version",
            version,
            "--json",
            spec,
            "--idempotency-key",
            key,
            "--actor",
            "owner",
        ])
    };
    let applied = run(&spec, "graph-apply-once", "1");
    assert_eq!(applied.code, 0, "{}", applied.json);
    assert_eq!(
        applied.json["result"]["stages"].as_array().unwrap().len(),
        4
    );
    assert_eq!(
        applied.json["result"]["dependencies"]
            .as_array()
            .unwrap()
            .len(),
        4
    );
    assert_eq!(run(&spec, "graph-apply-once", "1").json, applied.json);

    let foreign_task = sandbox.run(&[
        "task",
        "create",
        "--db-path",
        sandbox.db().to_str().unwrap(),
        "--work",
        work_id,
        "--title",
        "Foreign task",
        "--actor",
        "owner",
        "--idempotency-key",
        "graph-foreign-task",
        "--simple",
    ]);
    assert_eq!(foreign_task.code, 0, "{}", foreign_task.json);
    let foreign_stage_id = foreign_task.json["result"]["stages"][0]["id"]
        .as_str()
        .unwrap();
    let cross_task =
        json!({"stages":[{"key":"x","title":"X","required":true,"depends_on":[foreign_stage_id]}]});
    let stage_count_before: i64 = Connection::open(sandbox.db())
        .unwrap()
        .query_row("SELECT COUNT(*) FROM stages", [], |row| row.get(0))
        .unwrap();
    for (name, invalid) in [
        (
            "cycle",
            json!({"stages":[{"key":"a","title":"A","required":true,"depends_on":["b"]},{"key":"b","title":"B","required":true,"depends_on":["a"]}]}),
        ),
        (
            "self",
            json!({"stages":[{"key":"a","title":"A","required":true,"depends_on":["a"]}]}),
        ),
        (
            "unknown",
            json!({"stages":[{"key":"a","title":"A","required":true,"depends_on":["missing"]}]}),
        ),
        ("cross-task", cross_task),
    ] {
        let failed = run(&invalid.to_string(), &format!("graph-{name}"), "2");
        assert_ne!(
            failed.code, 0,
            "{name} unexpectedly applied: {}",
            failed.json
        );
        let stage_count_after: i64 = Connection::open(sandbox.db())
            .unwrap()
            .query_row("SELECT COUNT(*) FROM stages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(
            stage_count_after, stage_count_before,
            "{name} left no partial graph"
        );
    }
}

#[test]
fn stage_graph_apply_rejects_a_misspelt_dependency_key_instead_of_flattening_the_graph() {
    let sandbox = Sandbox::new();
    let db_path = sandbox.db();
    let work = create_work(&sandbox, "typo-work", "Graph typo");
    assert_eq!(work.code, 0, "{}", work.json);
    let work_id = work.json["result"]["work_item"]["id"].as_str().unwrap();
    let task = sandbox.run(&[
        "task",
        "create",
        "--db-path",
        db_path.to_str().unwrap(),
        "--work",
        work_id,
        "--title",
        "Typo task",
        "--actor",
        "owner",
        "--idempotency-key",
        "typo-task",
        "--simple",
    ]);
    assert_eq!(task.code, 0, "{}", task.json);
    let task_id = task.json["result"]["task"]["id"].as_str().unwrap();
    let stage_count = || -> i64 {
        Connection::open(&db_path)
            .unwrap()
            .query_row("SELECT COUNT(*) FROM stages", [], |row| row.get(0))
            .unwrap()
    };
    // `task create --simple` contributes one implicit stage of its own.
    let stages_before = stage_count();
    let apply = |spec: &str, key: &str| {
        sandbox.run(&[
            "stage",
            "graph",
            "apply",
            "--db-path",
            db_path.to_str().unwrap(),
            "--task",
            task_id,
            "--expected-task-version",
            "1",
            "--json",
            spec,
            "--idempotency-key",
            key,
            "--actor",
            "owner",
        ])
    };

    // `edges` instead of `dependencies` used to be dropped by the parser, which
    // applied a dependency-free graph that looked correct and reported success.
    let wrong_edge_key = apply(
        &json!({
            "stages": [{"key": "a", "title": "A", "required": true}],
            "edges": [{"stage": "a", "depends_on": "a"}]
        })
        .to_string(),
        "typo-edges",
    );
    assert_eq!(wrong_edge_key.code, 2, "{}", wrong_edge_key.json);
    assert_eq!(wrong_edge_key.json["error"]["code"], "usage");
    let message = wrong_edge_key.json["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("unknown field"),
        "unexpected message: {message}"
    );

    // The same applies to a misspelt node key: `depend_on` must not be ignored.
    let wrong_node_key = apply(
        &json!({
            "stages": [
                {"key": "a", "title": "A", "required": true},
                {"key": "b", "title": "B", "required": true, "depend_on": ["a"]}
            ]
        })
        .to_string(),
        "typo-node",
    );
    assert_eq!(wrong_node_key.code, 2, "{}", wrong_node_key.json);
    assert_eq!(wrong_node_key.json["error"]["code"], "usage");

    let stages: i64 = Connection::open(&db_path)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM stages", [], |row| row.get(0))
        .unwrap();
    assert_eq!(
        stages, stages_before,
        "a rejected spec must not create a partial graph"
    );
    let receipts: i64 = Connection::open(&db_path)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM idempotency_keys WHERE key IN ('typo-edges', 'typo-node')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(receipts, 0, "a rejected spec must not write a receipt");
}

#[test]
fn evidence_batch_returns_ordered_ids_and_rejects_bad_batch_atomically() {
    let sandbox = Sandbox::new();
    let db_path = sandbox.db();
    let work = create_work(&sandbox, "evidence-work", "Evidence");
    assert_eq!(work.code, 0, "{}", work.json);
    let work_id = work.json["result"]["work_item"]["id"].as_str().unwrap();
    let task = sandbox.run(&[
        "task",
        "create",
        "--db-path",
        db_path.to_str().unwrap(),
        "--work",
        work_id,
        "--title",
        "Evidence task",
        "--actor",
        "owner",
        "--idempotency-key",
        "evidence-task",
        "--simple",
        "--claim",
    ]);
    assert_eq!(task.code, 0, "{}", task.json);
    let attempt = task.json["result"]["initial_claim"]["attempt"]["id"]
        .as_str()
        .unwrap();
    let good = json!([
        {"kind":"log","inline":"first"},
        {"kind":"snippet","inline":"second"}
    ])
    .to_string();
    let added = sandbox.run(&[
        "evidence",
        "add",
        "--db-path",
        db_path.to_str().unwrap(),
        "--attempt",
        attempt,
        "--batch-json",
        &good,
        "--idempotency-key",
        "evidence-batch-good",
        "--actor",
        "owner",
    ]);
    assert_eq!(added.code, 0, "{}", added.json);
    let ids: Vec<_> = added.json["result"]["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids.len(), 2, "{}", added.json);
    assert_ne!(ids[0], ids[1], "{}", added.json);
    let bad = json!([
        {"kind":"log","inline":"would commit"},
        {"kind":"log"}
    ])
    .to_string();
    let rejected = sandbox.run(&[
        "evidence",
        "add",
        "--db-path",
        db_path.to_str().unwrap(),
        "--attempt",
        attempt,
        "--batch-json",
        &bad,
        "--idempotency-key",
        "evidence-batch-bad",
        "--actor",
        "owner",
    ]);
    assert_ne!(rejected.code, 0);
    let list = sandbox.run(&[
        "evidence",
        "list",
        "--db-path",
        db_path.to_str().unwrap(),
        "--attempt",
        attempt,
    ]);
    assert_eq!(list.code, 0, "{}", list.json);
    let listed = list.json["result"]["evidence"].as_array().unwrap();
    assert_eq!(listed.len(), 2, "invalid batch wrote no prefix");
    assert_eq!(listed[0]["inline_text"], json!("first"));
    assert_eq!(listed[1]["inline_text"], json!("second"));
    assert_eq!(listed[0]["id"], added.json["result"]["evidence"][0]["id"]);
    assert_eq!(listed[1]["id"], added.json["result"]["evidence"][1]["id"]);
}

#[test]
fn v5_table_name_collision_refuses_a_v4_migration_without_advancing_version() {
    let sandbox = Sandbox::new();
    let created = create_work(&sandbox, "collision-seed", "Seed");
    assert_eq!(created.code, 0, "{}", created.json);
    let db_path = sandbox.db();
    let conn = Connection::open(&db_path).expect("open fixture");
    conn.execute_batch(
        "DROP TABLE verification_baselines; DROP TABLE verification_waivers; DROP TABLE verification_runs; DROP TABLE task_policy_snapshots; \
         DROP TABLE task_deferrals; CREATE TABLE task_deferrals (foreign_data TEXT); \
         DROP TABLE stage_deferrals; PRAGMA user_version = 4;",
    )
    .expect("install colliding v5 object into v4 fixture");
    drop(conn);

    let attempt = create_work(&sandbox, "collision-write", "Must not write");
    assert_eq!(attempt.code, 6, "{}", attempt.json);
    assert_eq!(
        attempt.json["error"]["details"]["reason"],
        json!("schema_collision")
    );
    assert_eq!(user_version(&db_path), 4, "collision leaves v4 intact");
}
