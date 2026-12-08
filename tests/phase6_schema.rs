//! Schema-v6 migration regression coverage.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::{
    error::ErrorCode,
    idempotency::IdempotencyKey,
    models::{
        ActorMetadata, AddEvidenceBatchRequest, AddEvidenceRequest, BlockerClass,
        CreateSimpleClaimedTaskRequest, CreateWorkItemRequest, EvidenceItemSpec, EvidenceTarget,
        GitLocation, PhysicalGitContext, RegisterRepositoryRequest, SubmitAttemptRequest,
        SubmitOutcomeKind,
    },
    storage::{Database, SCHEMA_VERSION},
};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::Value;

static NEXT: AtomicU64 = AtomicU64::new(0);

fn database_path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "olorin-phase6-schema-{}-{}.sqlite3",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

fn actor() -> ActorMetadata {
    ActorMetadata::parse("tester", Some("sess".into()), Some("codex".into())).expect("actor")
}

fn key(label: &str) -> IdempotencyKey {
    IdempotencyKey::parse(&format!(
        "p6-schema-{label}-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
    .expect("key")
}

fn worktree_context(label: &str) -> PhysicalGitContext {
    let root = std::env::temp_dir().join(format!(
        "olorin-phase6-repo-{label}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let root_text = root.display().to_string();
    let git_dir = format!("{root_text}/.git");
    PhysicalGitContext {
        input_path: root_text.clone(),
        location: GitLocation::Worktree {
            root: root_text,
            git_dir: git_dir.clone(),
            git_common_dir: git_dir,
            linked: false,
            branch: Some("main".into()),
            head_commit: None,
        },
        remotes: Vec::new(),
    }
}

struct SeededWorkflow {
    stage_id: olorin::ids::StageId,
    claim: olorin::models::ClaimRecord,
    attempt_id: olorin::ids::AttemptId,
}

fn seed_workflow(db: &mut Database, label: &str) -> SeededWorkflow {
    let repo = db
        .register_repository(&RegisterRepositoryRequest {
            idempotency_key: key(&format!("{label}-repo")),
            actor: actor(),
            context: worktree_context(label),
        })
        .expect("register repo")
        .repository;
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key(&format!("{label}-work")),
            actor: actor(),
            title: "Phase 6 fixture work".into(),
            description: Some("Seeded work item".into()),
            repository_ids: vec![repo.id],
        })
        .expect("create work")
        .work_item;
    let task_out = db
        .create_simple_claimed_task(&CreateSimpleClaimedTaskRequest {
            idempotency_key: key(&format!("{label}-task")),
            actor: actor(),
            work_item_id: work.id,
            title: "Phase 6 fixture task".into(),
            description: None,
            lease_ms: None,
        })
        .expect("create simple claimed task");
    let claim_out = task_out.initial_claim.expect("initial claim");
    SeededWorkflow {
        stage_id: task_out.stages[0].id,
        attempt_id: claim_out.attempt.id,
        claim: claim_out.claim,
    }
}

fn strip_v6_keys(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in [
                "next_actions",
                "artifact",
                "late",
                "blocker",
                "evidence_waived",
            ] {
                map.remove(key);
            }
            for child in map.values_mut() {
                strip_v6_keys(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                strip_v6_keys(child);
            }
        }
        _ => {}
    }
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
fn migration_from_v5_fixture_preserves_every_row_and_reaches_v7() {
    let path = database_path();
    {
        let mut db = Database::open_read_write(&path).expect("create current-schema fixture");
        let seeded = seed_workflow(&mut db, "preserve");
        db.add_evidence(&AddEvidenceRequest {
            idempotency_key: key("preserve-ev"),
            actor: actor(),
            target: EvidenceTarget::Attempt {
                attempt_id: seeded.attempt_id,
            },
            kind: "note".into(),
            reference: None,
            inline_text: Some("v5 plain evidence".into()),
            description: Some("preserved".into()),
            source: Some("unit".into()),
            artifact: None,
            sha256: None,
            media_type: None,
        })
        .expect("seed v5 evidence");
    }
    let conn = Connection::open(&path).expect("open fixture");
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DROP TABLE verification_baselines;
         DROP TABLE verification_waivers;
         DROP TABLE verification_runs;
         DROP TABLE task_policy_snapshots;
         DROP TABLE attempt_blockers;
         DROP TABLE attempt_evidence_waivers;
         DROP TABLE evidence_artifacts;
         PRAGMA user_version = 5;",
    )
    .expect("downgrade fixture to v5");
    drop(conn);
    let before = row_counts(&path);
    for required in [
        "repositories",
        "worktrees",
        "work_items",
        "work_item_repositories",
        "tasks",
        "stages",
        "claims",
        "attempts",
        "evidence",
        "idempotency_keys",
    ] {
        let count = before
            .iter()
            .find(|(table, _)| table == required)
            .map(|(_, count)| *count)
            .expect("table in V5_TABLES");
        assert!(count > 0, "fixture must seed non-empty {required}");
    }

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
    assert_eq!(version, 7);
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
    let index_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='evidence_artifacts_sha256'",
            [],
            |row| row.get(0),
        )
        .expect("index existence");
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

#[test]
fn schema_v6_enforces_foreign_keys_and_check_constraints() {
    let path = database_path();
    let (attempt_id, evidence_id) = {
        let mut db = Database::open_read_write(&path).expect("create schema");
        let seeded = seed_workflow(&mut db, "fk-check");
        let ev = db
            .add_evidence(&AddEvidenceRequest {
                idempotency_key: key("fk-ev"),
                actor: actor(),
                target: EvidenceTarget::Attempt {
                    attempt_id: seeded.attempt_id,
                },
                kind: "note".into(),
                reference: None,
                inline_text: Some("for artifact check".into()),
                description: None,
                source: None,
                artifact: None,
                sha256: None,
                media_type: None,
            })
            .expect("seed evidence");
        (seeded.attempt_id, ev.evidence.id)
    };

    let conn = Connection::open(&path).expect("open raw connection");
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .expect("enable foreign keys");

    let missing_id = vec![0x99_u8; 16];
    let valid_digest = "a".repeat(64);
    assert!(
        conn.execute(
            "INSERT INTO attempt_blockers (attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor) VALUES (?1, 'external', 'wait', 1, 'tester')",
            [&missing_id],
        )
        .is_err(),
        "orphan attempt_blockers row must violate FK"
    );
    assert!(
        conn.execute(
            "INSERT INTO attempt_evidence_waivers (attempt_id, reason, waived_at_ms, waived_by_actor) VALUES (?1, 'docs', 1, 'tester')",
            [&missing_id],
        )
        .is_err(),
        "orphan attempt_evidence_waivers row must violate FK"
    );
    assert!(
        conn.execute(
            "INSERT INTO evidence_artifacts (evidence_id, uri, sha256, media_type, recorded_at_ms) VALUES (?1, 'gs://b/o', ?2, NULL, 1)",
            params![&missing_id, &valid_digest],
        )
        .is_err(),
        "orphan evidence_artifacts row must violate FK"
    );

    let attempt_blob = attempt_id.to_blob().to_vec();
    let evidence_blob = evidence_id.to_blob().to_vec();

    // `attempt_evidence_waivers` CHECK constraints
    assert!(
        conn.execute(
            "INSERT INTO attempt_evidence_waivers (attempt_id, reason, waived_at_ms, waived_by_actor) VALUES (?1, '', 1, 'tester')",
            [&attempt_blob],
        )
        .is_err(),
        "empty waiver reason must fail CHECK"
    );
    assert!(
        conn.execute(
            "INSERT INTO attempt_evidence_waivers (attempt_id, reason, waived_at_ms, waived_by_actor) VALUES (?1, 'ok', 1, '')",
            [&attempt_blob],
        )
        .is_err(),
        "empty waived_by_actor must fail CHECK"
    );

    // `evidence_artifacts` CHECK constraints
    let uppercase = "A".repeat(64);
    let short = "a".repeat(63);
    let non_hex = format!("{}g", "a".repeat(63));
    for (uri, digest, media_type, label) in [
        ("gs://b/o", uppercase.as_str(), None, "uppercase sha256"),
        ("gs://b/o", short.as_str(), None, "short sha256"),
        ("gs://b/o", non_hex.as_str(), None, "non-hex sha256"),
        ("", valid_digest.as_str(), None, "empty uri"),
        (
            "gs://b/o",
            valid_digest.as_str(),
            Some(""),
            "empty media_type",
        ),
    ] {
        assert!(
            conn.execute(
                "INSERT INTO evidence_artifacts (evidence_id, uri, sha256, media_type, recorded_at_ms) VALUES (?1, ?2, ?3, ?4, 1)",
                params![&evidence_blob, uri, digest, media_type],
            )
            .is_err(),
            "{label} must fail CHECK"
        );
    }

    conn.execute(
        "INSERT INTO evidence_artifacts (evidence_id, uri, sha256, media_type, recorded_at_ms) VALUES (?1, 'gs://b/ok', ?2, NULL, 1)",
        params![&evidence_blob, &valid_digest],
    )
    .expect("valid artifact row satisfies FK and CHECK");

    drop(conn);
    let _ = std::fs::remove_file(path);
}

#[test]
fn v5_to_v6_schema_collision_rolls_back_and_leaves_table_untouched() {
    let path = database_path();
    {
        let mut db = Database::open_read_write(&path).expect("create db");
        let _ = seed_workflow(&mut db, "collision");
    }
    let conn = Connection::open(&path).expect("open raw");
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         DROP TABLE verification_baselines;
         DROP TABLE verification_waivers;
         DROP TABLE verification_runs;
         DROP TABLE task_policy_snapshots;
         DROP TABLE attempt_blockers;
         DROP TABLE attempt_evidence_waivers;
         DROP TABLE evidence_artifacts;
         PRAGMA user_version = 5;
         CREATE TABLE attempt_blockers (marker TEXT NOT NULL);
         INSERT INTO attempt_blockers (marker) VALUES ('keep-me');",
    )
    .expect("downgrade and plant colliding table");
    drop(conn);

    let err = Database::migrate_only(&path).expect_err("collision must refuse migration");
    assert_eq!(err.code(), ErrorCode::Storage);
    assert_eq!(err.details()["reason"], "schema_collision");
    assert_eq!(err.details()["name"], "attempt_blockers");

    let conn = Connection::open(&path).expect("inspect rolled back db");
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("user_version");
    assert_eq!(version, 5);
    let marker: String = conn
        .query_row("SELECT marker FROM attempt_blockers", [], |row| row.get(0))
        .expect("colliding table preserved");
    assert_eq!(marker, "keep-me");
    let created_others: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('attempt_evidence_waivers', 'evidence_artifacts')",
            [],
            |row| row.get(0),
        )
        .expect("check other tables");
    assert_eq!(created_others, 0);
    drop(conn);
    let _ = std::fs::remove_file(path);
}

#[test]
fn corrupt_v6_side_table_rows_decode_as_invalid_persisted_data() {
    // 1. Blocker attached to a non-Blocked (active) attempt
    let path_non_blocked = database_path();
    let (stage_id, attempt_id) = {
        let mut db = Database::open_read_write(&path_non_blocked).expect("open db");
        let seeded = seed_workflow(&mut db, "non-blocked");
        (seeded.stage_id, seeded.attempt_id)
    };
    {
        let conn = Connection::open(&path_non_blocked).expect("open raw");
        conn.execute(
            "INSERT INTO attempt_blockers (attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor) VALUES (?1, 'external', 'wait', 10, 'tester')",
            [attempt_id.to_blob().to_vec()],
        )
        .expect("insert blocker on active attempt");
    }
    let reader = Database::open_read_only(&path_non_blocked).expect("open ro");
    let err = reader
        .describe_stage(stage_id)
        .expect_err("blocker on active attempt is invalid persisted data");
    assert_eq!(err.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(err.details()["table"], "attempt_blockers");
    assert_eq!(err.details()["column"], "attempt_id");
    assert_eq!(err.details()["reason"], "blocker_on_non_blocked_attempt");
    drop(reader);
    let _ = std::fs::remove_file(path_non_blocked);

    // 2. Corrupt attempt_blockers row (blank actor)
    let path_blank_actor = database_path();
    let (stage_id, attempt_id) = {
        let mut db = Database::open_read_write(&path_blank_actor).expect("open db");
        let seeded = seed_workflow(&mut db, "blank-actor");
        db.submit_attempt(&SubmitAttemptRequest {
            idempotency_key: key("blank-actor-block"),
            actor: actor(),
            stage_id: seeded.stage_id,
            claim_id: seeded.claim.id,
            generation: seeded.claim.generation,
            outcome: SubmitOutcomeKind::Blocked,
            reason: Some("blocked".into()),
            blocker_class: Some(BlockerClass::External),
            unblock_action: Some("unblock me".into()),
            self_accept: false,
            complete_task: false,
            no_evidence: false,
        })
        .expect("submit blocked");
        (seeded.stage_id, seeded.attempt_id)
    };
    {
        let conn = Connection::open(&path_blank_actor).expect("open raw");
        conn.execute_batch(
            "DROP TABLE attempt_blockers;
             CREATE TABLE attempt_blockers (
                 attempt_id BLOB NOT NULL PRIMARY KEY,
                 class TEXT NOT NULL,
                 unblock_action TEXT NOT NULL,
                 recorded_at_ms INTEGER NOT NULL,
                 recorded_by_actor TEXT NOT NULL,
                 recorded_by_session TEXT,
                 recorded_by_harness TEXT
             ) STRICT;",
        )
        .expect("replace attempt_blockers without CHECK");
        conn.execute(
            "INSERT INTO attempt_blockers (attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor) VALUES (?1, 'external', 'unblock me', 10, '')",
            [attempt_id.to_blob().to_vec()],
        )
        .expect("insert blank actor");
    }
    let reader = Database::open_read_only(&path_blank_actor).expect("open ro");
    let err = reader
        .describe_stage(stage_id)
        .expect_err("blank actor must decode as invalid persisted data");
    assert_eq!(err.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(err.details()["table"], "attempt_blockers");
    assert_eq!(err.details()["column"], "recorded_by_actor");
    assert_eq!(err.details()["reason"], "empty_text");
    drop(reader);
    let _ = std::fs::remove_file(path_blank_actor);

    // 3. Corrupt evidence_artifacts row (bad sha256)
    let path_bad_sha = database_path();
    let (attempt_id, evidence_id) = {
        let mut db = Database::open_read_write(&path_bad_sha).expect("open db");
        let seeded = seed_workflow(&mut db, "bad-sha");
        let ev = db
            .add_evidence(&AddEvidenceRequest {
                idempotency_key: key("bad-sha-ev"),
                actor: actor(),
                target: EvidenceTarget::Attempt {
                    attempt_id: seeded.attempt_id,
                },
                kind: "note".into(),
                reference: None,
                inline_text: Some("corruptible".into()),
                description: None,
                source: None,
                artifact: None,
                sha256: None,
                media_type: None,
            })
            .expect("add evidence");
        (seeded.attempt_id, ev.evidence.id)
    };
    {
        let conn = Connection::open(&path_bad_sha).expect("open raw");
        conn.execute_batch(
            "DROP TABLE evidence_artifacts;
             CREATE TABLE evidence_artifacts (
                 evidence_id BLOB NOT NULL PRIMARY KEY,
                 uri TEXT NOT NULL,
                 sha256 TEXT NOT NULL,
                 media_type TEXT,
                 recorded_at_ms INTEGER NOT NULL
             ) STRICT;",
        )
        .expect("replace evidence_artifacts without CHECK");
        conn.execute(
            "INSERT INTO evidence_artifacts (evidence_id, uri, sha256, media_type, recorded_at_ms) VALUES (?1, 'gs://b/x', 'NOTHEX', NULL, 10)",
            [evidence_id.to_blob().to_vec()],
        )
        .expect("insert corrupt sha256");
    }
    let reader = Database::open_read_only(&path_bad_sha).expect("open ro");
    let err = reader
        .list_evidence(EvidenceTarget::Attempt { attempt_id })
        .expect_err("corrupt sha256 must decode as invalid persisted data");
    assert_eq!(err.code(), ErrorCode::InvalidPersistedData);
    assert_eq!(err.details()["table"], "evidence_artifacts");
    assert_eq!(err.details()["column"], "sha256");
    assert_eq!(err.details()["reason"], "invalid_sha256");
    drop(reader);
    let _ = std::fs::remove_file(path_bad_sha);
}

#[test]
fn pre_v6_receipts_replay_after_v5_to_v6_migration() {
    #[derive(Serialize)]
    struct CanonicalSubmitAttemptRequestV5<'a> {
        operation: &'a str,
        actor: &'a ActorMetadata,
        stage_id: String,
        claim_id: String,
        generation: i64,
        outcome: &'a str,
        reason: Option<&'a str>,
        self_accept: bool,
        complete_task: bool,
    }

    #[derive(Serialize)]
    struct V5EvidenceItemSpec<'a> {
        kind: &'a str,
        reference: Option<&'a str>,
        inline_text: Option<&'a str>,
        description: Option<&'a str>,
        source: Option<&'a str>,
    }

    let path = database_path();
    let actor = actor();
    let ev_key = key("v5-ev-add");
    let batch_key = key("v5-ev-batch");
    let submit_key = key("v5-stage-submit");

    let (ev_req, batch_req, submit_req, ev_resp, batch_resp, submit_resp) = {
        let mut db = Database::open_read_write(&path).expect("create db");
        let seeded = seed_workflow(&mut db, "v5-replay");

        let ev_req = AddEvidenceRequest {
            idempotency_key: ev_key.clone(),
            actor: actor.clone(),
            target: EvidenceTarget::Attempt {
                attempt_id: seeded.attempt_id,
            },
            kind: "note".into(),
            reference: None,
            inline_text: Some("v5 single evidence".into()),
            description: Some("desc".into()),
            source: Some("cli".into()),
            artifact: None,
            sha256: None,
            media_type: None,
        };
        let ev_out = db.add_evidence(&ev_req).expect("add_evidence");

        let batch_req = AddEvidenceBatchRequest {
            idempotency_key: batch_key.clone(),
            actor: actor.clone(),
            target: EvidenceTarget::Attempt {
                attempt_id: seeded.attempt_id,
            },
            items: vec![EvidenceItemSpec {
                kind: "note".into(),
                reference: Some("logs/test.log".into()),
                inline_text: None,
                description: None,
                source: Some("ci".into()),
                artifact: None,
                sha256: None,
                media_type: None,
            }],
        };
        let batch_out = db
            .add_evidence_batch(&batch_req)
            .expect("add_evidence_batch");

        let submit_req = SubmitAttemptRequest {
            idempotency_key: submit_key.clone(),
            actor: actor.clone(),
            stage_id: seeded.stage_id,
            claim_id: seeded.claim.id,
            generation: seeded.claim.generation,
            outcome: SubmitOutcomeKind::Succeeded,
            reason: Some("v5 done".into()),
            blocker_class: None,
            unblock_action: None,
            self_accept: false,
            complete_task: false,
            no_evidence: false,
        };
        let submit_out = db.submit_attempt(&submit_req).expect("submit_attempt");

        let mut ev_val = serde_json::to_value(&ev_out).expect("ev json");
        strip_v6_keys(&mut ev_val);
        let mut batch_val = serde_json::to_value(&batch_out).expect("batch json");
        strip_v6_keys(&mut batch_val);
        let mut submit_val = serde_json::to_value(&submit_out).expect("submit json");
        strip_v6_keys(&mut submit_val);

        (
            ev_req,
            batch_req,
            submit_req,
            serde_json::to_vec(&ev_val).expect("ev bytes"),
            serde_json::to_vec(&batch_val).expect("batch bytes"),
            serde_json::to_vec(&submit_val).expect("submit bytes"),
        )
    };

    let v5_ev_request_bytes = serde_json::to_vec(&(
        "evidence.add",
        &actor,
        ev_req.target,
        &ev_req.kind,
        &ev_req.reference,
        &ev_req.inline_text,
        &ev_req.description,
        &ev_req.source,
    ))
    .expect("v5 evidence.add bytes");

    let v5_batch_request_bytes = serde_json::to_vec(&(
        "evidence.add_batch",
        &actor,
        batch_req.target,
        &[V5EvidenceItemSpec {
            kind: "note",
            reference: Some("logs/test.log"),
            inline_text: None,
            description: None,
            source: Some("ci"),
        }],
    ))
    .expect("v5 evidence.add_batch bytes");

    let v5_submit_request_bytes = serde_json::to_vec(&CanonicalSubmitAttemptRequestV5 {
        operation: "stage.submit",
        actor: &actor,
        stage_id: submit_req.stage_id.to_string(),
        claim_id: submit_req.claim_id.to_string(),
        generation: submit_req.generation.get(),
        outcome: "succeeded",
        reason: submit_req.reason.as_deref(),
        self_accept: false,
        complete_task: false,
    })
    .expect("v5 stage.submit bytes");

    {
        let conn = Connection::open(&path).expect("open raw");
        conn.execute_batch(
            "PRAGMA foreign_keys = OFF;
             DROP TABLE verification_baselines;
             DROP TABLE verification_waivers;
             DROP TABLE verification_runs;
             DROP TABLE task_policy_snapshots;
             DROP TABLE attempt_blockers;
             DROP TABLE attempt_evidence_waivers;
             DROP TABLE evidence_artifacts;
             PRAGMA user_version = 5;",
        )
        .expect("downgrade to v5");
        for (k, op, req_bytes, resp_bytes) in [
            (
                ev_key.as_str(),
                "evidence.add",
                v5_ev_request_bytes,
                ev_resp,
            ),
            (
                batch_key.as_str(),
                "evidence.add_batch",
                v5_batch_request_bytes,
                batch_resp,
            ),
            (
                submit_key.as_str(),
                "stage.submit",
                v5_submit_request_bytes,
                submit_resp,
            ),
        ] {
            conn.execute(
                "INSERT OR REPLACE INTO idempotency_keys (key, operation, request_bytes, response_json, created_at_ms) VALUES (?1, ?2, ?3, ?4, 1)",
                params![k, op, req_bytes, resp_bytes],
            )
            .expect("insert v5 receipt");
        }
    }

    let mut db = Database::open_read_write(&path).expect("migrate v5->v6");
    let ev_replay = db.add_evidence(&ev_req).expect("replay evidence.add");
    assert!(ev_replay.replayed);
    let batch_replay = db
        .add_evidence_batch(&batch_req)
        .expect("replay evidence.add_batch");
    assert!(batch_replay.replayed);
    let submit_replay = db.submit_attempt(&submit_req).expect("replay stage.submit");
    assert!(submit_replay.replayed);

    drop(db);
    let _ = std::fs::remove_file(path);
}
