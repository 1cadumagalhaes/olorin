//! Integration coverage for Phase 4 durable repository findings.
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::error::OlorError;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{
    AttemptId, EvidenceId, ExternalRefId, FindingId, RepositoryId, StageId, TaskId, WorkItemId,
};
use olorin::models::{
    ActorMetadata, AddFindingRequest, ClaimStageRequest, CloseTaskRequest, CreateTaskRequest,
    CreateWorkItemRequest, FindingDisposition, FindingOrigin, GitLocation, ListFindingsFilter,
    PhysicalGitContext, RegisterRepositoryRequest, TaskClosureOutcomeKind, UpdateFindingRequest,
};
use olorin::storage::Database;
use olorin::version::Version;
use serde_json::Value;

static NEXT: AtomicU64 = AtomicU64::new(0);

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "olorin-phase4-findings-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("scratch dir");
        Self(path)
    }
    fn db_path(&self) -> PathBuf {
        self.0.join("state.sqlite")
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn key(s: &str) -> IdempotencyKey {
    IdempotencyKey::parse(s).expect("valid key")
}
fn actor() -> ActorMetadata {
    ActorMetadata::parse("agent-1", None, None).expect("actor")
}
fn context(root: &Path) -> PhysicalGitContext {
    let root = root.to_str().expect("utf8 path").to_owned();
    let git = format!("{root}/.git");
    PhysicalGitContext {
        input_path: root.clone(),
        location: GitLocation::Worktree {
            root,
            git_dir: git.clone(),
            git_common_dir: git,
            linked: false,
            branch: Some("main".into()),
            head_commit: None,
        },
        remotes: Vec::new(),
    }
}
fn register(db: &mut Database, root: &Path, key_name: &str) -> RepositoryId {
    db.register_repository(&RegisterRepositoryRequest {
        idempotency_key: key(key_name),
        actor: actor(),
        context: context(root),
    })
    .expect("register")
    .repository
    .id
}
fn add(
    db: &mut Database,
    repo: RepositoryId,
    idempotency: &str,
    title: &str,
    origin: FindingOrigin,
) -> olorin::models::AddFindingOutcome {
    db.add_finding(&AddFindingRequest {
        idempotency_key: key(idempotency),
        actor: actor(),
        repository_id: repo,
        title: title.into(),
        description: Some("Details".into()),
        origin,
    })
    .expect("add finding")
}
fn error_reason<T: std::fmt::Debug>(result: Result<T, OlorError>, reason: &str) -> OlorError {
    let error = result.expect_err("operation should fail");
    assert_eq!(
        error.details().get("reason").and_then(Value::as_str),
        Some(reason),
        "{}",
        error.message()
    );
    error
}

#[test]
fn add_list_update_replay_and_describe_finding() {
    let scratch = Scratch::new();
    let mut db = Database::open_read_write(&scratch.db_path()).expect("db");
    let repo = register(&mut db, &scratch.0.join("repo-a"), "register-a");
    let first = add(
        &mut db,
        repo,
        "finding-a",
        "First",
        FindingOrigin::default(),
    );
    assert_eq!(first.finding.disposition, FindingDisposition::Open);
    assert_eq!(first.finding.version, Version::new(1).expect("version"));
    let replay = add(
        &mut db,
        repo,
        "finding-a",
        "First",
        FindingOrigin::default(),
    );
    assert!(replay.replayed);
    assert_eq!(first.finding.id, replay.finding.id);
    let conflict = db
        .add_finding(&AddFindingRequest {
            idempotency_key: key("finding-a"),
            actor: actor(),
            repository_id: repo,
            title: "Different".into(),
            description: Some("Details".into()),
            origin: FindingOrigin::default(),
        })
        .expect_err("different payload conflicts");
    assert_eq!(conflict.code(), olorin::error::ErrorCode::Conflict);
    assert_eq!(
        conflict
            .details()
            .get("requested_operation")
            .and_then(Value::as_str),
        Some("finding.add")
    );

    let second = add(
        &mut db,
        repo,
        "finding-b",
        "Second",
        FindingOrigin::default(),
    );
    let other_repo = register(&mut db, &scratch.0.join("repo-b"), "register-b");
    add(
        &mut db,
        other_repo,
        "finding-other-repo",
        "Other repository",
        FindingOrigin::default(),
    );
    let listed = db
        .list_findings(&ListFindingsFilter {
            repository_id: Some(repo),
            ..Default::default()
        })
        .expect("list");
    assert_eq!(listed.len(), 2);
    let mut expected_ids = vec![first.finding.id, second.finding.id];
    expected_ids.sort();
    let mut listed_ids = listed.iter().map(|f| f.id).collect::<Vec<_>>();
    listed_ids.sort();
    assert_eq!(listed_ids, expected_ids);
    assert!(
        listed
            .windows(2)
            .all(|pair| (pair[0].created_at_ms, pair[0].id) <= (pair[1].created_at_ms, pair[1].id))
    );
    assert_eq!(
        db.list_findings(&ListFindingsFilter::default())
            .expect("all repositories")
            .len(),
        3
    );
    assert_eq!(
        db.list_findings(&ListFindingsFilter {
            disposition: Some(FindingDisposition::Open),
            ..Default::default()
        })
        .expect("open list")
        .len(),
        3
    );
    assert_eq!(
        db.list_findings(&ListFindingsFilter {
            unresolved_only: true,
            ..Default::default()
        })
        .expect("unresolved list")
        .len(),
        3
    );
    let conflict = db
        .list_findings(&ListFindingsFilter {
            disposition: Some(FindingDisposition::Open),
            unresolved_only: true,
            ..Default::default()
        })
        .expect_err("conflicting filters");
    assert_eq!(
        conflict.details().get("field").and_then(Value::as_str),
        Some("disposition")
    );

    let update = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("update-a"),
            actor: actor(),
            finding_id: first.finding.id,
            expected_version: Version::new(1).unwrap(),
            title: Some("Renamed".into()),
            description: None,
            clear_description: true,
            disposition: Some(FindingDisposition::Resolved),
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect("update");
    assert!(update.applied);
    assert_eq!(update.finding.title, "Renamed");
    assert_eq!(update.finding.description, None);
    assert_eq!(update.finding.disposition, FindingDisposition::Resolved);
    assert_eq!(update.finding.version.get(), 2);
    let replay_update = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("update-a"),
            actor: actor(),
            finding_id: first.finding.id,
            expected_version: Version::new(1).unwrap(),
            title: Some("Renamed".into()),
            description: None,
            clear_description: true,
            disposition: Some(FindingDisposition::Resolved),
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect("update replay");
    assert!(replay_update.replayed);
    let replay_conflict = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("update-a"),
            actor: actor(),
            finding_id: first.finding.id,
            expected_version: Version::new(1).unwrap(),
            title: Some("different payload".into()),
            description: None,
            clear_description: true,
            disposition: Some(FindingDisposition::Resolved),
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect_err("update payload mismatch conflicts");
    assert_eq!(replay_conflict.code(), olorin::error::ErrorCode::Conflict);
    let deferred = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("defer-second"),
            actor: actor(),
            finding_id: second.finding.id,
            expected_version: Version::new(1).unwrap(),
            title: None,
            description: None,
            clear_description: false,
            disposition: Some(FindingDisposition::Deferred),
            disposition_reason: Some("waiting on upstream".into()),
            clear_disposition_reason: false,
        })
        .expect("defer with reason");
    assert_eq!(deferred.finding.disposition, FindingDisposition::Deferred);
    assert_eq!(
        db.list_findings(&ListFindingsFilter {
            repository_id: Some(repo),
            disposition: Some(FindingDisposition::Deferred),
            ..Default::default()
        })
        .expect("repository disposition filter")
        .len(),
        1
    );
    assert_eq!(
        db.list_findings(&ListFindingsFilter {
            repository_id: Some(repo),
            unresolved_only: true,
            ..Default::default()
        })
        .expect("repository unresolved filter")
        .len(),
        0
    );
    let no_op = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("update-noop"),
            actor: actor(),
            finding_id: first.finding.id,
            expected_version: Version::new(2).unwrap(),
            title: None,
            description: None,
            clear_description: false,
            disposition: None,
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect("noop");
    assert!(!no_op.applied);
    assert_eq!(no_op.finding.version.get(), 2);
    // Seed related rows out of order; describe must return both collections in
    // the contract's stable creation-time/id order from its read snapshot.
    let evidence_early = EvidenceId::generate();
    let evidence_late = EvidenceId::generate();
    let ref_early = ExternalRefId::generate();
    let ref_late = ExternalRefId::generate();
    let seed = rusqlite::Connection::open(scratch.db_path()).expect("seed connection");
    for (id, created) in [(evidence_late, 20_i64), (evidence_early, 10_i64)] {
        seed.execute("INSERT INTO evidence (id, target_entity, attempt_id, finding_id, kind, reference, inline_text, description, source, created_at_ms, created_by_actor, created_by_session, created_by_harness) VALUES (?1, 'finding', NULL, ?2, 'log', ?3, NULL, NULL, NULL, ?4, 'seed', NULL, NULL)", rusqlite::params![id.to_blob().to_vec(), first.finding.id.to_blob().to_vec(), format!("evidence-{created}"), created]).expect("seed evidence");
    }
    for (id, created) in [(ref_late, 40_i64), (ref_early, 30_i64)] {
        seed.execute("INSERT INTO external_refs (id, target_entity, work_item_id, task_id, stage_id, attempt_id, finding_id, system, external_id, url, title, created_at_ms, created_by_actor, created_by_session, created_by_harness) VALUES (?1, 'finding', NULL, NULL, NULL, NULL, ?2, 'tracker', ?3, NULL, NULL, ?4, 'seed', NULL, NULL)", rusqlite::params![id.to_blob().to_vec(), first.finding.id.to_blob().to_vec(), format!("ref-{created}"), created]).expect("seed external ref");
    }
    drop(seed);
    let detail = db.describe_finding(first.finding.id).expect("detail");
    assert_eq!(detail.finding.id, first.finding.id);
    assert_eq!(
        detail
            .evidence
            .iter()
            .map(|record| record.created_at_ms.unix_millis())
            .collect::<Vec<_>>(),
        vec![10, 20]
    );
    assert_eq!(
        detail
            .external_refs
            .iter()
            .map(|record| record.created_at_ms.unix_millis())
            .collect::<Vec<_>>(),
        vec![30, 40]
    );
}

#[test]
fn findings_outlive_closed_tasks_and_remain_independently_editable() {
    let scratch = Scratch::new();
    let mut db = Database::open_read_write(&scratch.db_path()).expect("db");
    let repo = register(&mut db, &scratch.0.join("repo"), "register");
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("work"),
            actor: actor(),
            title: "Work item".into(),
            description: None,
            repository_ids: vec![repo],
        })
        .expect("work item")
        .work_item;
    let task = db
        .create_task(&CreateTaskRequest {
            idempotency_key: key("task"),
            actor: actor(),
            work_item_id: work.id,
            title: "Task".into(),
            description: None,
            default_approver: None,
            simple: false,
            policy_snapshot: None,
        })
        .expect("task")
        .task;
    let origin = FindingOrigin {
        work_item_id: Some(work.id),
        task_id: Some(task.id),
        ..Default::default()
    };
    let created = add(
        &mut db,
        repo,
        "finding-before-close",
        "Durable",
        origin.clone(),
    );
    // An open finding is context, not a completion gate.
    db.close_task(&CloseTaskRequest {
        idempotency_key: key("close-task"),
        actor: actor(),
        task_id: task.id,
        outcome: TaskClosureOutcomeKind::Completed,
        reason: None,
        expected_version: task.version,
    })
    .expect("task completes despite open finding");
    assert_eq!(
        db.list_findings(&ListFindingsFilter {
            repository_id: Some(repo),
            ..Default::default()
        })
        .expect("list")
        .len(),
        1
    );
    assert_eq!(
        db.describe_finding(created.finding.id)
            .expect("show")
            .finding
            .id,
        created.finding.id
    );
    let edited = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("edit-after-close"),
            actor: actor(),
            finding_id: created.finding.id,
            expected_version: Version::new(1).unwrap(),
            title: Some("Edited after closure".into()),
            description: Some("Updated details".into()),
            clear_description: false,
            disposition: None,
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect("finding editable after task closure");
    assert_eq!(edited.finding.title, "Edited after closure");
    assert_eq!(
        edited.finding.description.as_deref(),
        Some("Updated details")
    );
    let after_close = add(&mut db, repo, "finding-after-close", "After close", origin);
    assert_eq!(after_close.finding.origin.task_id, Some(task.id));
}

#[test]
fn finding_with_open_attempt_survives_task_cancellation() {
    let scratch = Scratch::new();
    let mut db = Database::open_read_write(&scratch.db_path()).expect("db");
    let repo = register(&mut db, &scratch.0.join("repo"), "register");
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("work"),
            actor: actor(),
            title: "Work".into(),
            description: None,
            repository_ids: vec![repo],
        })
        .expect("work")
        .work_item;
    let task = db
        .create_task(&CreateTaskRequest {
            idempotency_key: key("task"),
            actor: actor(),
            work_item_id: work.id,
            title: "Task with an attempt".into(),
            description: None,
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .expect("task");
    let stage = task.stages[0].id;
    let claim = db
        .claim_stage(&ClaimStageRequest {
            idempotency_key: key("claim"),
            actor: actor(),
            stage_id: stage,
            lease_ms: None,
            resume_blocked: false,
            resume_deferred: false,
        })
        .expect("claim");
    let origin = FindingOrigin {
        work_item_id: Some(work.id),
        task_id: Some(task.task.id),
        stage_id: Some(stage),
        attempt_id: Some(claim.attempt.id),
    };
    let finding = add(
        &mut db,
        repo,
        "finding-open-attempt",
        "Durable attempt context",
        origin.clone(),
    );
    db.close_task(&CloseTaskRequest {
        idempotency_key: key("cancel-task"),
        actor: actor(),
        task_id: task.task.id,
        outcome: TaskClosureOutcomeKind::Cancelled,
        reason: Some("work cancelled".into()),
        expected_version: task.task.version,
    })
    .expect("cancel task with active attempt");
    let detail = db
        .describe_finding(finding.finding.id)
        .expect("finding survives closure");
    assert_eq!(detail.finding.origin, origin);
    let updated = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("edit-closed-attempt-finding"),
            actor: actor(),
            finding_id: finding.finding.id,
            expected_version: Version::new(1).unwrap(),
            title: Some("Still editable".into()),
            description: None,
            clear_description: false,
            disposition: None,
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect("closed task does not freeze finding");
    assert_eq!(updated.finding.title, "Still editable");
    assert_eq!(
        add(
            &mut db,
            repo,
            "finding-closed-attempt",
            "Late context",
            origin
        )
        .finding
        .origin
        .attempt_id,
        Some(claim.attempt.id)
    );
}

#[test]
fn findings_remain_available_after_task_failure() {
    let scratch = Scratch::new();
    let mut db = Database::open_read_write(&scratch.db_path()).expect("db");
    let repo = register(&mut db, &scratch.0.join("repo"), "register");
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("work"),
            actor: actor(),
            title: "Work".into(),
            description: None,
            repository_ids: vec![repo],
        })
        .expect("work")
        .work_item;
    let task = db
        .create_task(&CreateTaskRequest {
            idempotency_key: key("task"),
            actor: actor(),
            work_item_id: work.id,
            title: "Failed task".into(),
            description: None,
            default_approver: None,
            simple: false,
            policy_snapshot: None,
        })
        .expect("task")
        .task;
    let origin = FindingOrigin {
        work_item_id: Some(work.id),
        task_id: Some(task.id),
        ..Default::default()
    };
    let finding = add(
        &mut db,
        repo,
        "finding-before-failure",
        "Survives failure",
        origin.clone(),
    );
    db.close_task(&CloseTaskRequest {
        idempotency_key: key("fail-task"),
        actor: actor(),
        task_id: task.id,
        outcome: TaskClosureOutcomeKind::Failed,
        reason: Some("failed".into()),
        expected_version: task.version,
    })
    .expect("fail task despite finding");
    assert_eq!(
        db.describe_finding(finding.finding.id)
            .expect("still queryable")
            .finding
            .origin,
        origin
    );
    assert_eq!(
        add(
            &mut db,
            repo,
            "finding-after-failure",
            "Added after failure",
            origin
        )
        .finding
        .origin
        .task_id,
        Some(task.id)
    );
}

#[test]
fn validates_full_origin_hierarchy_and_open_findings_do_not_block_claims() {
    let scratch = Scratch::new();
    let mut db = Database::open_read_write(&scratch.db_path()).expect("db");
    let repo = register(&mut db, &scratch.0.join("repo"), "register");
    let work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("work"),
            actor: actor(),
            title: "Work".into(),
            description: None,
            repository_ids: vec![repo],
        })
        .expect("work")
        .work_item;
    let task = db
        .create_task(&CreateTaskRequest {
            idempotency_key: key("task"),
            actor: actor(),
            work_item_id: work.id,
            title: "Task".into(),
            description: None,
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .expect("simple task");
    let stage = task.stages.first().expect("one stage");
    let partial = FindingOrigin {
        work_item_id: Some(work.id),
        task_id: Some(task.task.id),
        stage_id: Some(stage.id),
        attempt_id: None,
    };
    add(
        &mut db,
        repo,
        "finding-before-claim",
        "Open while claiming",
        partial.clone(),
    );
    let claim = db
        .claim_stage(&ClaimStageRequest {
            idempotency_key: key("claim"),
            actor: actor(),
            stage_id: stage.id,
            lease_ms: None,
            resume_blocked: false,
            resume_deferred: false,
        })
        .expect("open finding does not block stage claim");
    let full = FindingOrigin {
        attempt_id: Some(claim.attempt.id),
        ..partial
    };
    let created = add(
        &mut db,
        repo,
        "finding-full-origin",
        "All origin links",
        full.clone(),
    );
    assert_eq!(created.finding.origin, full);

    let task_two = db
        .create_task(&CreateTaskRequest {
            idempotency_key: key("task-two"),
            actor: actor(),
            work_item_id: work.id,
            title: "Second task".into(),
            description: None,
            default_approver: None,
            simple: true,
            policy_snapshot: None,
        })
        .expect("second simple task");
    for (idempotency, invalid_origin) in [
        (
            "stage-task-mismatch",
            FindingOrigin {
                work_item_id: Some(work.id),
                task_id: Some(task.task.id),
                stage_id: Some(task_two.stages[0].id),
                attempt_id: None,
            },
        ),
        (
            "attempt-task-mismatch",
            FindingOrigin {
                work_item_id: Some(work.id),
                task_id: Some(task_two.task.id),
                stage_id: None,
                attempt_id: Some(claim.attempt.id),
            },
        ),
        (
            "attempt-stage-mismatch",
            FindingOrigin {
                work_item_id: Some(work.id),
                task_id: Some(task_two.task.id),
                stage_id: Some(task_two.stages[0].id),
                attempt_id: Some(claim.attempt.id),
            },
        ),
    ] {
        let error = db
            .add_finding(&AddFindingRequest {
                idempotency_key: key(idempotency),
                actor: actor(),
                repository_id: repo,
                title: "Mismatch".into(),
                description: None,
                origin: invalid_origin,
            })
            .expect_err("inconsistent origin hierarchy");
        assert_eq!(
            error.details().get("reason").and_then(Value::as_str),
            Some("origin_mismatch")
        );
    }

    let other_work = db
        .create_work_item(&CreateWorkItemRequest {
            idempotency_key: key("other-work"),
            actor: actor(),
            title: "Other work".into(),
            description: None,
            repository_ids: vec![repo],
        })
        .expect("other work")
        .work_item;
    let stage_work_mismatch = db
        .add_finding(&AddFindingRequest {
            idempotency_key: key("stage-work-mismatch"),
            actor: actor(),
            repository_id: repo,
            title: "Mismatch".into(),
            description: None,
            origin: FindingOrigin {
                work_item_id: Some(other_work.id),
                task_id: None,
                stage_id: Some(stage.id),
                attempt_id: None,
            },
        })
        .expect_err("stage must belong to supplied work item");
    assert_eq!(
        stage_work_mismatch
            .details()
            .get("reason")
            .and_then(Value::as_str),
        Some("origin_mismatch")
    );
    let mismatch = FindingOrigin {
        work_item_id: Some(other_work.id),
        task_id: Some(task.task.id),
        stage_id: Some(stage.id),
        attempt_id: Some(claim.attempt.id),
    };
    let error = db
        .add_finding(&AddFindingRequest {
            idempotency_key: key("origin-mismatch"),
            actor: actor(),
            repository_id: repo,
            title: "Mismatch".into(),
            description: None,
            origin: mismatch,
        })
        .expect_err("origin hierarchy mismatch");
    assert_eq!(
        error.details().get("reason").and_then(Value::as_str),
        Some("origin_mismatch")
    );
}

#[test]
fn validates_repository_and_finding_not_found_and_disposition_rules() {
    let scratch = Scratch::new();
    let mut db = Database::open_read_write(&scratch.db_path()).expect("db");
    let missing = RepositoryId::generate();
    error_reason(
        db.add_finding(&AddFindingRequest {
            idempotency_key: key("missing-repo"),
            actor: actor(),
            repository_id: missing,
            title: "x".into(),
            description: None,
            origin: FindingOrigin::default(),
        }),
        "unknown_repository",
    );
    let repo = register(&mut db, &scratch.0.join("repo"), "register");
    let missing_origin = FindingOrigin {
        work_item_id: Some(WorkItemId::generate()),
        ..Default::default()
    };
    error_reason(
        db.add_finding(&AddFindingRequest {
            idempotency_key: key("missing-work"),
            actor: actor(),
            repository_id: repo,
            title: "x".into(),
            description: None,
            origin: missing_origin,
        }),
        "unknown_work_item",
    );
    let missing_task = FindingOrigin {
        task_id: Some(TaskId::generate()),
        ..Default::default()
    };
    error_reason(
        db.add_finding(&AddFindingRequest {
            idempotency_key: key("missing-task"),
            actor: actor(),
            repository_id: repo,
            title: "x".into(),
            description: None,
            origin: missing_task,
        }),
        "unknown_task",
    );
    let missing_stage = FindingOrigin {
        stage_id: Some(StageId::generate()),
        ..Default::default()
    };
    error_reason(
        db.add_finding(&AddFindingRequest {
            idempotency_key: key("missing-stage"),
            actor: actor(),
            repository_id: repo,
            title: "x".into(),
            description: None,
            origin: missing_stage,
        }),
        "unknown_stage",
    );
    let missing_attempt = FindingOrigin {
        attempt_id: Some(AttemptId::generate()),
        ..Default::default()
    };
    error_reason(
        db.add_finding(&AddFindingRequest {
            idempotency_key: key("missing-attempt"),
            actor: actor(),
            repository_id: repo,
            title: "x".into(),
            description: None,
            origin: missing_attempt,
        }),
        "unknown_attempt",
    );
    let finding = add(&mut db, repo, "finding", "Title", FindingOrigin::default()).finding;
    let dismissed_without_reason = db.update_finding(&UpdateFindingRequest {
        idempotency_key: key("dismiss-no-reason"),
        actor: actor(),
        finding_id: finding.id,
        expected_version: Version::new(1).unwrap(),
        title: None,
        description: None,
        clear_description: false,
        disposition: Some(FindingDisposition::Dismissed),
        disposition_reason: None,
        clear_disposition_reason: false,
    });
    assert_eq!(
        dismissed_without_reason
            .expect_err("reason required")
            .details()
            .get("field")
            .and_then(Value::as_str),
        Some("reason")
    );
    let dismissed = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("dismiss"),
            actor: actor(),
            finding_id: finding.id,
            expected_version: Version::new(1).unwrap(),
            title: None,
            description: None,
            clear_description: false,
            disposition: Some(FindingDisposition::Dismissed),
            disposition_reason: Some("not actionable".into()),
            clear_disposition_reason: false,
        })
        .expect("dismiss");
    assert_eq!(dismissed.finding.disposition, FindingDisposition::Dismissed);
    assert_eq!(
        dismissed.finding.disposition_reason.as_deref(),
        Some("not actionable")
    );
    let reopen = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("reopen"),
            actor: actor(),
            finding_id: finding.id,
            expected_version: Version::new(2).unwrap(),
            title: None,
            description: None,
            clear_description: false,
            disposition: Some(FindingDisposition::Open),
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect("reopen");
    assert_eq!(reopen.finding.disposition_reason, None);
    let stale = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("stale-update"),
            actor: actor(),
            finding_id: finding.id,
            expected_version: Version::new(2).unwrap(),
            title: Some("stale".into()),
            description: None,
            clear_description: false,
            disposition: None,
            disposition_reason: None,
            clear_disposition_reason: false,
        })
        .expect_err("stale version");
    assert_eq!(
        stale.details().get("reason").and_then(Value::as_str),
        Some("stale_version")
    );
    let open_reason = db
        .update_finding(&UpdateFindingRequest {
            idempotency_key: key("open-reason"),
            actor: actor(),
            finding_id: finding.id,
            expected_version: Version::new(3).unwrap(),
            title: None,
            description: None,
            clear_description: false,
            disposition: None,
            disposition_reason: Some("invalid open reason".into()),
            clear_disposition_reason: false,
        })
        .expect_err("open finding cannot carry reason");
    assert_eq!(
        open_reason.details().get("field").and_then(Value::as_str),
        Some("reason")
    );
    let absent = FindingId::generate();
    error_reason(db.describe_finding(absent), "unknown_finding");
}
