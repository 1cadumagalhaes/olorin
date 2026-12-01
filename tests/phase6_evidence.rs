//! Phase 6 evidence proof and tier validation.
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use olorin::{
    error::ErrorCode,
    idempotency::IdempotencyKey,
    ids::{AttemptId, FindingId, RepositoryId, TaskId},
    models::*,
    storage::Database,
    time::Timestamp,
};
use rusqlite::{Connection, params};

static NEXT: AtomicU64 = AtomicU64::new(0);
fn path() -> PathBuf {
    std::env::temp_dir().join(format!(
        "olorin-p6-evidence-{}-{}.sqlite",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}
fn actor() -> ActorMetadata {
    ActorMetadata::parse("tester", None, None).unwrap()
}
fn key(s: &str) -> IdempotencyKey {
    IdempotencyKey::parse(&format!("{s}-{}", NEXT.fetch_add(1, Ordering::Relaxed))).unwrap()
}
fn evidence_db() -> (PathBuf, Database, FindingId) {
    let path = path();
    let db = Database::open_read_write(&path).unwrap();
    let repo = RepositoryId::generate();
    let finding = FindingId::generate();
    let now = Timestamp::now().unwrap().unix_millis();
    let conn = Connection::open(&path).unwrap();
    conn.execute("INSERT INTO repositories(id,canonical_git_common_dir,created_at_ms,registered_by_actor) VALUES(?1,'/p6',?2,'tester')", params![repo.to_blob().to_vec(), now]).unwrap();
    conn.execute("INSERT INTO findings(id,repository_id,title,disposition,version,created_at_ms,created_by_actor,updated_at_ms,updated_by_actor) VALUES(?1,?2,'finding','open',1,?3,'tester',?3,'tester')", params![finding.to_blob().to_vec(), repo.to_blob().to_vec(), now]).unwrap();
    drop(conn);
    (path, db, finding)
}

fn closed_attempt_db() -> (PathBuf, Database, TaskId, AttemptId) {
    let path = path();
    let mut db = Database::open_read_write(&path).unwrap();
    let root = std::env::temp_dir().join(format!(
        "olorin-p6-ev-repo-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let git_dir = format!("{}.git", root.display());
    let repo = db
        .register_repository(&RegisterRepositoryRequest {
            idempotency_key: key("p6-repo"),
            actor: actor(),
            context: PhysicalGitContext {
                input_path: root.display().to_string(),
                location: GitLocation::Bare {
                    git_dir,
                    head_commit: None,
                },
                remotes: Vec::new(),
            },
        })
        .unwrap()
        .repository;
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("p6-work"),
            actor: actor(),
            title: "Closed task work".into(),
            description: None,
            repository_ids: vec![repo.id],
        })
        .unwrap()
        .work_item;
    let task_out = db
        .create_simple_claimed_task(&CreateSimpleClaimedTaskRequest {
            idempotency_key: key("p6-task"),
            actor: actor(),
            work_item_id: work.id,
            title: "Closed task".into(),
            description: None,
            lease_ms: None,
        })
        .unwrap();
    let claim = task_out.initial_claim.unwrap().claim;
    let submitted = db
        .submit_attempt(&SubmitAttemptRequest {
            idempotency_key: key("p6-submit-close"),
            actor: actor(),
            stage_id: claim.stage_id,
            claim_id: claim.id,
            generation: claim.generation,
            outcome: SubmitOutcomeKind::Succeeded,
            reason: Some("completed".into()),
            blocker_class: None,
            unblock_action: None,
            self_accept: true,
            complete_task: true,
            no_evidence: true,
        })
        .unwrap();
    (path, db, task_out.task.id, submitted.attempt.id)
}

#[test]
fn artifact_kind_requires_uri_and_digest() {
    let error = validate_evidence_artifact("frame", None, None, None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["field"], "artifact");
}

#[test]
fn digest_without_a_tier_kind_is_refused() {
    let error = validate_evidence_artifact(
        "log",
        Some("gs://bucket/frame.jpg"),
        Some(&"a".repeat(64)),
        None,
    )
    .unwrap_err();
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["field"], "kind");
}

#[test]
fn media_type_without_artifact_is_rejected() {
    for kind in ["log", "frame"] {
        let error = validate_evidence_artifact(kind, None, None, Some("image/png")).unwrap_err();
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error.details()["field"], "media_type");
    }

    let (path, mut db, finding) = evidence_db();
    let error = db
        .add_evidence(&AddEvidenceRequest {
            idempotency_key: key("p6-media-only"),
            actor: actor(),
            target: EvidenceTarget::Finding {
                finding_id: finding,
            },
            kind: "log".into(),
            reference: None,
            inline_text: Some("inline".into()),
            description: None,
            source: None,
            artifact: None,
            sha256: None,
            media_type: Some("text/plain".into()),
        })
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["field"], "media_type");
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn malformed_sha256_is_rejected() {
    let short = "a".repeat(63);
    let long = "a".repeat(65);
    let non_hex = format!("{}z", "a".repeat(63));
    for bad in [&short, &long, &non_hex] {
        let error =
            validate_evidence_artifact("artifact", Some("gs://bucket/obj"), Some(bad), None)
                .unwrap_err();
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error.details()["field"], "sha256");
    }

    let (path, mut db, finding) = evidence_db();
    let error = db
        .add_evidence(&AddEvidenceRequest {
            idempotency_key: key("p6-bad-sha"),
            actor: actor(),
            target: EvidenceTarget::Finding {
                finding_id: finding,
            },
            kind: "measurement".into(),
            reference: None,
            inline_text: None,
            description: None,
            source: None,
            artifact: Some("gs://bucket/metrics.json".into()),
            sha256: Some(non_hex),
            media_type: None,
        })
        .unwrap_err();
    assert_eq!(error.code(), ErrorCode::Usage);
    assert_eq!(error.details()["field"], "sha256");
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn artifact_evidence_round_trips_with_its_digest_and_derives_reference() {
    let (path, mut db, finding) = evidence_db();
    let digest = "A".repeat(64);
    let added = db
        .add_evidence(&AddEvidenceRequest {
            idempotency_key: key("p6-artifact"),
            actor: actor(),
            target: EvidenceTarget::Finding {
                finding_id: finding,
            },
            kind: "frame".into(),
            reference: None,
            inline_text: None,
            description: None,
            source: None,
            artifact: Some("gs://bucket/frame.jpg".into()),
            sha256: Some(digest),
            media_type: Some("image/jpeg".into()),
        })
        .unwrap();
    assert_eq!(
        added.evidence.reference.as_deref(),
        Some("gs://bucket/frame.jpg")
    );
    let listed = db
        .list_evidence(EvidenceTarget::Finding {
            finding_id: finding,
        })
        .unwrap();
    assert_eq!(listed[0].artifact.as_ref().unwrap().sha256, "a".repeat(64));
    let conn = Connection::open(&path).unwrap();
    let counts: (i64, i64) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM evidence),(SELECT COUNT(*) FROM evidence_artifacts)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (1, 1));
    drop(conn);
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn measurement_and_artifact_kinds_round_trip() {
    let (path, mut db, finding) = evidence_db();
    let measurement_sha = "B".repeat(64);
    let artifact_sha = "C".repeat(64);
    db.add_evidence(&AddEvidenceRequest {
        idempotency_key: key("p6-measurement"),
        actor: actor(),
        target: EvidenceTarget::Finding {
            finding_id: finding,
        },
        kind: "measurement".into(),
        reference: None,
        inline_text: None,
        description: Some("latency".into()),
        source: None,
        artifact: Some("s3://bucket/metrics.json".into()),
        sha256: Some(measurement_sha),
        media_type: Some("application/json".into()),
    })
    .unwrap();
    db.add_evidence(&AddEvidenceRequest {
        idempotency_key: key("p6-artifact-kind"),
        actor: actor(),
        target: EvidenceTarget::Finding {
            finding_id: finding,
        },
        kind: "artifact".into(),
        reference: Some("https://artifacts.example/bundle".into()),
        inline_text: None,
        description: None,
        source: None,
        artifact: Some("gs://bucket/bundle.tar.gz".into()),
        sha256: Some(artifact_sha),
        media_type: None,
    })
    .unwrap();

    let listed = db
        .list_evidence(EvidenceTarget::Finding {
            finding_id: finding,
        })
        .unwrap();
    assert_eq!(listed.len(), 2);
    let measurement = listed
        .iter()
        .find(|item| item.kind == "measurement")
        .unwrap();
    assert_eq!(
        measurement.reference.as_deref(),
        Some("s3://bucket/metrics.json")
    );
    assert_eq!(
        measurement.artifact,
        Some(EvidenceArtifact {
            uri: "s3://bucket/metrics.json".into(),
            sha256: "b".repeat(64),
            media_type: Some("application/json".into()),
        })
    );

    let artifact = listed.iter().find(|item| item.kind == "artifact").unwrap();
    assert_eq!(
        artifact.reference.as_deref(),
        Some("https://artifacts.example/bundle")
    );
    assert_eq!(
        artifact.artifact,
        Some(EvidenceArtifact {
            uri: "gs://bucket/bundle.tar.gz".into(),
            sha256: "c".repeat(64),
            media_type: None,
        })
    );
    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn add_evidence_batch_with_artifact_on_closed_task_marks_late_and_suggests_finding_add() {
    let (path, mut db, _task_id, attempt_id) = closed_attempt_db();
    let outcome = db
        .add_evidence_batch(&AddEvidenceBatchRequest {
            idempotency_key: key("p6-late-batch"),
            actor: actor(),
            target: EvidenceTarget::Attempt { attempt_id },
            items: vec![
                EvidenceItemSpec {
                    kind: "artifact".into(),
                    reference: None,
                    inline_text: None,
                    description: Some("post-closure bundle".into()),
                    source: None,
                    artifact: Some("gs://bucket/post-close.bin".into()),
                    sha256: Some("D".repeat(64)),
                    media_type: Some("application/octet-stream".into()),
                },
                EvidenceItemSpec {
                    kind: "note".into(),
                    reference: None,
                    inline_text: Some("discovered regression".into()),
                    description: None,
                    source: None,
                    artifact: None,
                    sha256: None,
                    media_type: None,
                },
            ],
        })
        .unwrap();

    assert_eq!(outcome.evidence.len(), 2);
    assert!(outcome.evidence.iter().all(|item| item.late));
    assert_eq!(
        outcome.evidence[0].artifact,
        Some(EvidenceArtifact {
            uri: "gs://bucket/post-close.bin".into(),
            sha256: "d".repeat(64),
            media_type: Some("application/octet-stream".into()),
        })
    );
    assert!(
        outcome
            .next_actions
            .iter()
            .any(|action| action.code == "finding-add")
    );

    let listed = db
        .list_evidence(EvidenceTarget::Attempt { attempt_id })
        .unwrap();
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().all(|item| item.late));
    assert_eq!(listed[0].artifact, outcome.evidence[0].artifact);

    drop(db);
    let _ = std::fs::remove_file(path);
}

#[test]
fn same_ms_post_closure_add_evidence_returns_late_and_next_actions() {
    let (path, mut db, task_id, attempt_id) = closed_attempt_db();
    // Force `closed_at_ms >= now` so `add_evidence` hits the same-ms / <= closed_at guard.
    let future_closed_at = Timestamp::now().unwrap().unix_millis() + 60_000;
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "UPDATE task_closures SET closed_at_ms = ?1 WHERE task_id = ?2",
            params![future_closed_at, task_id.to_blob().to_vec()],
        )
        .unwrap();
    }

    let outcome = db
        .add_evidence(&AddEvidenceRequest {
            idempotency_key: key("p6-same-ms-late"),
            actor: actor(),
            target: EvidenceTarget::Attempt { attempt_id },
            kind: "frame".into(),
            reference: None,
            inline_text: None,
            description: None,
            source: None,
            artifact: Some("gs://bucket/same-ms.png".into()),
            sha256: Some("e".repeat(64)),
            media_type: Some("image/png".into()),
        })
        .unwrap();

    assert!(outcome.evidence.late);
    assert_eq!(
        outcome.evidence.created_at_ms.unix_millis(),
        future_closed_at + 1
    );
    assert!(
        outcome
            .next_actions
            .iter()
            .any(|action| action.code == "finding-add")
    );

    let listed = db
        .list_evidence(EvidenceTarget::Attempt { attempt_id })
        .unwrap();
    assert_eq!(listed.len(), 1);
    assert!(listed[0].late);
    assert_eq!(listed[0].created_at_ms, outcome.evidence.created_at_ms);

    drop(db);
    let _ = std::fs::remove_file(path);
}
