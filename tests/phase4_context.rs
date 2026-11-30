//! Phase 4 durable context storage integration tests.
use std::{fs, path::PathBuf};

use olorin::{
    error::{ErrorCode, OlorError},
    idempotency::IdempotencyKey,
    ids::{AttemptId, ClaimId, FindingId, StageId, TaskId, WorkItemId},
    models::*,
    storage::Database,
};
use rusqlite::{Connection, params};
use serde_json::Value;

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let p = std::env::temp_dir().join(format!(
            "olorin-phase4-context-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
    fn path(&self) -> PathBuf {
        self.0.join("db.sqlite")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn actor() -> ActorMetadata {
    ActorMetadata::parse("agent-1", None, None).unwrap()
}
fn key(s: &str) -> IdempotencyKey {
    IdempotencyKey::parse(s).unwrap()
}
fn raw(p: &PathBuf) -> Connection {
    Connection::open(p).unwrap()
}
fn seed_execution(p: &PathBuf, work: WorkItemId) -> (TaskId, StageId, AttemptId) {
    let task = TaskId::generate();
    let stage = StageId::generate();
    let attempt = AttemptId::generate();
    let claim = ClaimId::generate();
    let conn = raw(p);
    conn.execute("INSERT INTO tasks(id,work_item_id,title,owner_actor,version,created_at_ms,created_by_actor) VALUES(?1,?2,'task','fixture',1,1,'fixture')",params![task.to_blob().to_vec(),work.to_blob().to_vec()]).unwrap();
    conn.execute("INSERT INTO stages(id,task_id,title,required,definition_revision,version,created_at_ms,created_by_actor) VALUES(?1,?2,'stage',1,1,1,1,'fixture')",params![stage.to_blob().to_vec(),task.to_blob().to_vec()]).unwrap();
    conn.execute("INSERT INTO attempts(id,task_id,stage_id,attempt_number,claim_id,generation,executor_actor,definition_revision,definition_title,definition_required,started_at_ms,lifecycle) VALUES(?1,?2,?3,1,?4,1,'fixture',1,'stage',1,1,'active')",params![attempt.to_blob().to_vec(),task.to_blob().to_vec(),stage.to_blob().to_vec(),claim.to_blob().to_vec()]).unwrap();
    (task, stage, attempt)
}
fn finding(repository: olorin::ids::RepositoryId, p: &PathBuf) -> FindingId {
    let id = FindingId::generate();
    raw(p).execute("INSERT INTO findings(id,repository_id,work_item_id,task_id,stage_id,attempt_id,title,description,disposition,disposition_reason,version,created_at_ms,created_by_actor,created_by_session,created_by_harness,updated_at_ms,updated_by_actor,updated_by_session,updated_by_harness) VALUES(?1,?2,NULL,NULL,NULL,NULL,'finding',NULL,'open',NULL,1,1,'fixture',NULL,NULL,1,'fixture',NULL,NULL)",params![id.to_blob().to_vec(), repository.to_blob().to_vec()]).unwrap();
    id
}

#[test]
fn evidence_validation_idempotency_and_finding_target() {
    let scratch = Scratch::new();
    let path = scratch.path();
    let mut db = Database::open_read_write(&path).unwrap();
    let registered = db
        .register_repository(&RegisterRepositoryRequest {
            idempotency_key: key("reg-1"),
            actor: actor(),
            context: PhysicalGitContext {
                input_path: "/tmp/phase4-context".into(),
                location: GitLocation::Worktree {
                    root: "/tmp/phase4-context".into(),
                    git_dir: "/tmp/phase4-context/.git".into(),
                    git_common_dir: "/tmp/phase4-context/.git".into(),
                    linked: false,
                    branch: None,
                    head_commit: None,
                },
                remotes: vec![],
            },
        })
        .unwrap();
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("work-1"),
            actor: actor(),
            title: "work".into(),
            description: None,
            repository_ids: vec![registered.repository.id],
        })
        .unwrap()
        .work_item
        .id;
    let f = finding(registered.repository.id, &path);
    let (task, stage, attempt) = seed_execution(&path, work);
    let request = AddEvidenceRequest {
        idempotency_key: key("ev-1"),
        actor: actor(),
        target: EvidenceTarget::Finding { finding_id: f },
        kind: "log".into(),
        reference: None,
        inline_text: Some("inline".into()),
        description: None,
        source: None,
        artifact: None,
        sha256: None,
        media_type: None,
    };
    let added = db.add_evidence(&request).unwrap();
    assert!(!added.replayed);
    assert_eq!(
        db.add_evidence(&request).unwrap().evidence.id,
        added.evidence.id
    );
    let replay_conflict = AddEvidenceRequest {
        idempotency_key: key("ev-1"),
        kind: "other".into(),
        ..request.clone()
    };
    assert_eq!(
        db.add_evidence(&replay_conflict).unwrap_err().code(),
        ErrorCode::Conflict
    );
    assert!(
        db.add_evidence(&AddEvidenceRequest {
            idempotency_key: key("ev-2"),
            inline_text: Some("different".into()),
            ..request.clone()
        })
        .unwrap()
        .evidence
        .id != added.evidence.id
    );
    assert_eq!(
        db.list_evidence(EvidenceTarget::Finding { finding_id: f })
            .unwrap()
            .len(),
        2
    );
    let no_payload = AddEvidenceRequest {
        idempotency_key: key("ev-3"),
        reference: None,
        inline_text: None,
        ..request.clone()
    };
    let e = db.add_evidence(&no_payload).unwrap_err();
    assert_eq!(e.code(), ErrorCode::Usage);
    assert_eq!(e.details()["field"], Value::from("evidence"));
    let too_long = AddEvidenceRequest {
        idempotency_key: key("ev-4"),
        inline_text: Some("x".repeat(4097)),
        ..request.clone()
    };
    assert_eq!(
        db.add_evidence(&too_long).unwrap_err().code(),
        ErrorCode::Usage
    );
    let mut bad = request.clone();
    bad.idempotency_key = key("ev-5");
    bad.kind = "bad kind".into();
    assert_eq!(db.add_evidence(&bad).unwrap_err().code(), ErrorCode::Usage);
    let attempt_request = AddEvidenceRequest {
        idempotency_key: key("ev-attempt"),
        actor: actor(),
        target: EvidenceTarget::Attempt {
            attempt_id: attempt,
        },
        kind: "log".into(),
        reference: Some("artifact://one".into()),
        inline_text: Some("inline".into()),
        description: None,
        source: None,
        artifact: None,
        sha256: None,
        media_type: None,
    };
    db.add_evidence(&attempt_request).unwrap();
    raw(&path).execute("INSERT INTO task_closures(task_id,outcome,reason,closed_at_ms,closed_by_actor) VALUES(?1,'completed',NULL,2,'fixture')",params![task.to_blob().to_vec()]).unwrap();
    let closed_attempt = AddEvidenceRequest {
        idempotency_key: key("ev-closed-attempt"),
        ..attempt_request
    };
    let late = db.add_evidence(&closed_attempt).unwrap();
    assert!(late.evidence.late);
    assert_eq!(late.next_actions[0].code, "finding-add");
    let allowed_finding = AddEvidenceRequest {
        idempotency_key: key("ev-closed-finding"),
        ..request
    };
    assert!(db.add_evidence(&allowed_finding).is_ok());
    let _ = stage;
}

#[test]
fn external_refs_and_explicit_worktree_bindings() {
    let scratch = Scratch::new();
    let path = scratch.path();
    let mut db = Database::open_read_write(&path).unwrap();
    let registered = db
        .register_repository(&RegisterRepositoryRequest {
            idempotency_key: key("reg-1"),
            actor: actor(),
            context: PhysicalGitContext {
                input_path: "/tmp/phase4-context".into(),
                location: GitLocation::Worktree {
                    root: "/tmp/phase4-context".into(),
                    git_dir: "/tmp/phase4-context/.git".into(),
                    git_common_dir: "/tmp/phase4-context/.git".into(),
                    linked: false,
                    branch: None,
                    head_commit: None,
                },
                remotes: vec![],
            },
        })
        .unwrap();
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("work-1"),
            actor: actor(),
            title: "work".into(),
            description: None,
            repository_ids: vec![registered.repository.id],
        })
        .unwrap()
        .work_item
        .id;
    let wt = registered.worktrees[0].id;
    let (task, stage, attempt) = seed_execution(&path, work);
    let f = finding(registered.repository.id, &path);
    let request = AddExternalRefRequest {
        idempotency_key: key("ref-1"),
        actor: actor(),
        target: ExternalRefTarget::WorkItem { work_item_id: work },
        system: "github".into(),
        external_id: Some("#123".into()),
        url: None,
        title: None,
    };
    let added = db.add_external_ref(&request).unwrap();
    assert!(!added.replayed);
    assert!(db.add_external_ref(&request).unwrap().replayed);
    let ref_conflict = AddExternalRefRequest {
        idempotency_key: key("ref-1"),
        title: Some("changed".into()),
        ..request.clone()
    };
    assert_eq!(
        db.add_external_ref(&ref_conflict).unwrap_err().code(),
        ErrorCode::Conflict
    );
    assert_eq!(db.list_external_refs(request.target).unwrap().len(), 1);
    let targets = [
        ExternalRefTarget::Task { task_id: task },
        ExternalRefTarget::Stage { stage_id: stage },
        ExternalRefTarget::Attempt {
            attempt_id: attempt,
        },
        ExternalRefTarget::Finding { finding_id: f },
    ];
    for (i, target) in targets.into_iter().enumerate() {
        let key_value = format!("ref-target-{i}");
        let record = db
            .add_external_ref(&AddExternalRefRequest {
                idempotency_key: key(&key_value),
                actor: actor(),
                target,
                system: "tracker".into(),
                external_id: None,
                url: Some(format!("https://example.test/{i}")),
                title: None,
            })
            .unwrap();
        assert_eq!(record.external_ref.target, target);
        assert_eq!(db.list_external_refs(target).unwrap().len(), 1);
    }
    raw(&path).execute("INSERT INTO task_closures(task_id,outcome,reason,closed_at_ms,closed_by_actor) VALUES(?1,'completed',NULL,2,'fixture')",params![task.to_blob().to_vec()]).unwrap();
    for (i, target) in [
        ExternalRefTarget::Task { task_id: task },
        ExternalRefTarget::Stage { stage_id: stage },
        ExternalRefTarget::Attempt {
            attempt_id: attempt,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let key_value = format!("ref-closed-{i}");
        assert_eq!(
            db.add_external_ref(&AddExternalRefRequest {
                idempotency_key: key(&key_value),
                actor: actor(),
                target,
                system: "tracker".into(),
                external_id: Some("closed".into()),
                url: None,
                title: None
            })
            .unwrap_err()
            .details()["reason"],
            Value::from("task_closed")
        );
    }
    let no_payload = AddExternalRefRequest {
        idempotency_key: key("ref-2"),
        external_id: None,
        url: None,
        ..request.clone()
    };
    assert_eq!(
        db.add_external_ref(&no_payload).unwrap_err().code(),
        ErrorCode::Usage
    );
    let bad_system = AddExternalRefRequest {
        idempotency_key: key("ref-3"),
        system: "bad system".into(),
        ..request.clone()
    };
    assert_eq!(
        db.add_external_ref(&bad_system).unwrap_err().code(),
        ErrorCode::Usage
    );
    let bind = BindWorktreeRequest {
        idempotency_key: key("bind-1"),
        actor: actor(),
        worktree_id: wt,
        work_item_id: work,
    };
    assert!(db.bind_worktree(&bind).unwrap().applied);
    assert!(db.bind_worktree(&bind).unwrap().replayed);
    let noop = BindWorktreeRequest {
        idempotency_key: key("bind-2"),
        ..bind.clone()
    };
    assert!(!db.bind_worktree(&noop).unwrap().applied);
    let item = db.describe_work_item(work).unwrap();
    assert_eq!(item.bound_worktree_ids, vec![wt]);
    assert_eq!(
        db.list_work_items(None).unwrap()[0].bound_worktree_ids,
        vec![wt]
    );
    let other = WorkItemId::generate();
    raw(&path).execute("INSERT INTO work_items(id,title,description,version,created_at_ms,created_by_actor) VALUES(?1,'other',NULL,1,1,'fixture')",params![other.to_blob().to_vec()]).unwrap();
    let conflict = db
        .bind_worktree(&BindWorktreeRequest {
            idempotency_key: key("bind-3"),
            work_item_id: other,
            ..bind.clone()
        })
        .unwrap_err();
    assert_eq!(conflict.code(), ErrorCode::Conflict);
    assert_eq!(
        conflict.details()["reason"],
        Value::from("worktree_already_bound")
    );
    let unbind = db
        .unbind_worktree(&UnbindWorktreeRequest {
            idempotency_key: key("unbind-1"),
            actor: actor(),
            worktree_id: wt,
        })
        .unwrap();
    assert_eq!(unbind.previous_work_item_id, work);
    assert!(
        db.bind_worktree(&BindWorktreeRequest {
            idempotency_key: key("bind-4"),
            work_item_id: other,
            ..bind
        })
        .unwrap()
        .applied
    );
    let missing = db
        .unbind_worktree(&UnbindWorktreeRequest {
            idempotency_key: key("unbind-2"),
            actor: actor(),
            worktree_id: wt,
        })
        .unwrap();
    assert_eq!(missing.previous_work_item_id, other);
    let unbind_replay = db
        .unbind_worktree(&UnbindWorktreeRequest {
            idempotency_key: key("unbind-2"),
            actor: actor(),
            worktree_id: wt,
        })
        .unwrap();
    assert!(unbind_replay.replayed);
    let unbound = db
        .unbind_worktree(&UnbindWorktreeRequest {
            idempotency_key: key("unbind-3"),
            actor: actor(),
            worktree_id: wt,
        })
        .unwrap_err();
    assert_eq!(unbound.code(), ErrorCode::NotFound);
    assert_eq!(
        unbound.details()["reason"],
        Value::from("worktree_not_bound")
    );
}

#[allow(dead_code)]
fn _assert_error_shape(error: &OlorError, reason: &str) {
    assert_eq!(error.details()["reason"], Value::from(reason));
}
