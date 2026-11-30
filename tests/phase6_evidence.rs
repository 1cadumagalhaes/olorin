//! Phase 6 evidence proof and tier validation.
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

use olorin::{
    error::ErrorCode,
    idempotency::IdempotencyKey,
    ids::{FindingId, RepositoryId},
    models::*,
    storage::Database,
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
    IdempotencyKey::parse(s).unwrap()
}
fn evidence_db() -> (PathBuf, Database, FindingId) {
    let path = path();
    let db = Database::open_read_write(&path).unwrap();
    let repo = RepositoryId::generate();
    let finding = FindingId::generate();
    let now = olorin::time::Timestamp::now().unwrap().unix_millis();
    let conn = Connection::open(&path).unwrap();
    conn.execute("INSERT INTO repositories(id,canonical_git_common_dir,created_at_ms,registered_by_actor) VALUES(?1,'/p6',?2,'tester')", params![repo.to_blob().to_vec(), now]).unwrap();
    conn.execute("INSERT INTO findings(id,repository_id,title,disposition,version,created_at_ms,created_by_actor,updated_at_ms,updated_by_actor) VALUES(?1,?2,'finding','open',1,?3,'tester',?3,'tester')", params![finding.to_blob().to_vec(), repo.to_blob().to_vec(), now]).unwrap();
    drop(conn);
    (path, db, finding)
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
    let _ = std::fs::remove_file(path);
}
