//! Phase 4 repo-aware workflow status integration coverage.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use olorin::discovery;
use olorin::idempotency::IdempotencyKey;
use olorin::ids::{FindingId, RepositoryId, WorkItemId};
use olorin::models::{
    AcceptAttemptRequest, ActorMetadata, AddStageDependencyRequest, AddStageRequest,
    ClaimStageRequest, CloseTaskRequest, CreateTaskRequest, CreateWorkItemRequest,
    RegisterRepositoryRequest, SubmitAttemptRequest, SubmitOutcomeKind, TaskClosureOutcomeKind,
    WorkflowStageCounts,
};
use olorin::status;
use olorin::storage::Database;
use olorin::time::{LeaseDuration, Timestamp};
use olorin::version::Version;
use rusqlite::{Connection, params};
use serde_json::json;

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "olorin-phase4-status-{label}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self(path)
    }

    fn db_path(&self) -> PathBuf {
        self.0.join("state/olorin.sqlite3")
    }

    fn repo(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).expect("repo directory");
        let result = Command::new("git")
            .args(["init", "--quiet"])
            .arg(&path)
            .status()
            .expect("run git init");
        assert!(result.success());
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn actor() -> ActorMetadata {
    ActorMetadata::parse("agent-1", None, None).expect("actor")
}

fn key(value: &str) -> IdempotencyKey {
    IdempotencyKey::parse(value).expect("idempotency key")
}

fn register(
    db: &mut Database,
    path: &Path,
    key_value: &str,
) -> olorin::models::RegistrationOutcome {
    let context = discovery::inspect(path).expect("inspect Git repository");
    db.register_repository(&RegisterRepositoryRequest {
        idempotency_key: key(key_value),
        actor: actor(),
        context,
    })
    .expect("register repository")
}

fn make_work(
    db: &mut Database,
    title: &str,
    repos: Vec<RepositoryId>,
    key_value: &str,
) -> WorkItemId {
    db.create_work_item(&CreateWorkItemRequest {
        idempotency_key: key(key_value),
        actor: actor(),
        title: title.to_owned(),
        description: None,
        repository_ids: repos,
    })
    .expect("create work item")
    .work_item
    .id
}

fn make_task(
    db: &mut Database,
    work_item_id: WorkItemId,
    title: &str,
    key_value: &str,
) -> olorin::models::TaskRecord {
    db.create_task(&CreateTaskRequest {
        idempotency_key: key(key_value),
        actor: actor(),
        work_item_id,
        title: title.to_owned(),
        description: None,
        default_approver: None,
        simple: false,
        policy_snapshot: None,
    })
    .expect("create task")
    .task
}

fn add_stage(
    db: &mut Database,
    task_id: olorin::ids::TaskId,
    title: &str,
    key_value: &str,
    expected_task_version: Version,
) -> olorin::models::StageEditOutcome {
    db.add_stage(&AddStageRequest {
        idempotency_key: key(key_value),
        actor: actor(),
        task_id,
        title: title.to_owned(),
        description: None,
        required: false,
        expected_task_version,
    })
    .expect("add stage")
}

#[test]
fn missing_database_is_read_only_and_workflow_is_explicitly_unimplemented_no_more() {
    let scratch = Scratch::new("missing");
    let path = scratch.0.join("not-a-repository");
    fs::create_dir(&path).expect("path");
    let db_path = scratch.db_path();
    let report = status::report(&db_path, &path).expect("missing DB status succeeds");
    let value = serde_json::to_value(report).expect("serialize status");
    assert_eq!(value["workflow"]["implemented"], json!(true));
    assert!(value["workflow"]["summary"].is_null());
    assert!(!db_path.exists());
    assert!(!db_path.parent().expect("db parent").exists());
}

#[test]
fn registered_repository_reports_only_its_open_tasks_findings_and_bindings() {
    let scratch = Scratch::new("registered");
    let repo_a = scratch.repo("repo-a");
    let repo_b = scratch.repo("repo-b");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("open database");
    let registered_a = register(&mut db, &repo_a, "register-a");
    let registered_b = register(&mut db, &repo_b, "register-b");

    let work_a = make_work(
        &mut db,
        "repo A work",
        vec![registered_a.repository.id],
        "work-a",
    );
    let work_b = make_work(
        &mut db,
        "repo B work",
        vec![registered_b.repository.id],
        "work-b",
    );
    let bound_only_work = make_work(&mut db, "bound-only work", vec![], "work-bound");
    let active_a = make_task(&mut db, work_a, "active A", "task-a");
    let active_b = make_task(&mut db, work_b, "active B", "task-b");
    let active_bound = make_task(&mut db, bound_only_work, "bound task", "task-bound");
    let a_eligible = add_stage(
        &mut db,
        active_a.id,
        "A eligible",
        "stage-a1",
        Version::INITIAL,
    );
    let a_blocked = add_stage(
        &mut db,
        active_a.id,
        "A blocked",
        "stage-a2",
        a_eligible.task_version,
    );
    db.add_stage_dependency(&AddStageDependencyRequest {
        idempotency_key: key("dependency-a"),
        actor: actor(),
        stage_id: a_blocked.stage.as_ref().expect("stage").id,
        depends_on_stage_id: a_eligible.stage.as_ref().expect("stage").id,
        expected_task_version: a_blocked.task_version,
    })
    .expect("add dependency");
    let b_stage = add_stage(&mut db, active_b.id, "B stage", "stage-b", Version::INITIAL);
    let bound_stage = add_stage(
        &mut db,
        active_bound.id,
        "bound stage",
        "stage-bound",
        Version::INITIAL,
    );

    let claimed_task = make_task(&mut db, work_a, "claimed A", "task-claimed");
    let claimed_stage = add_stage(
        &mut db,
        claimed_task.id,
        "claimed stage",
        "stage-claimed",
        Version::INITIAL,
    )
    .stage
    .expect("stage");
    let claimed = db
        .claim_stage(&ClaimStageRequest {
            idempotency_key: key("claim-active"),
            actor: actor(),
            stage_id: claimed_stage.id,
            lease_ms: Some(LeaseDuration::from_millis(10_000).expect("lease")),
            resume_blocked: false,
            resume_deferred: false,
        })
        .expect("claim stage");

    let stale_task = make_task(&mut db, work_a, "stale A", "task-stale");
    let stale_stage = add_stage(
        &mut db,
        stale_task.id,
        "stale stage",
        "stage-stale",
        Version::INITIAL,
    )
    .stage
    .expect("stage");
    db.claim_stage(&ClaimStageRequest {
        idempotency_key: key("claim-expiring"),
        actor: actor(),
        stage_id: stale_stage.id,
        lease_ms: Some(LeaseDuration::from_millis(1).expect("lease")),
        resume_blocked: false,
        resume_deferred: false,
    })
    .expect("claim short lease");
    std::thread::sleep(std::time::Duration::from_millis(5));

    let submitted_task = make_task(&mut db, work_a, "submitted A", "task-submitted");
    let submitted_stage = add_stage(
        &mut db,
        submitted_task.id,
        "submitted stage",
        "stage-submitted",
        Version::INITIAL,
    )
    .stage
    .expect("stage");
    let submission_claim = db
        .claim_stage(&ClaimStageRequest {
            idempotency_key: key("claim-submit"),
            actor: actor(),
            stage_id: submitted_stage.id,
            lease_ms: None,
            resume_blocked: false,
            resume_deferred: false,
        })
        .expect("claim submitted stage");
    db.submit_attempt(&SubmitAttemptRequest {
        idempotency_key: key("submit-pending"),
        actor: actor(),
        stage_id: submitted_stage.id,
        claim_id: submission_claim.claim.id,
        generation: submission_claim.claim.generation,
        outcome: SubmitOutcomeKind::Succeeded,
        reason: Some("docs only".into()),
        blocker_class: None,
        unblock_action: None,
        self_accept: false,
        complete_task: false,
        no_evidence: true,
    })
    .expect("submit for review");

    let accepted_task = make_task(&mut db, work_a, "accepted A", "task-accepted");
    let accepted_stage = add_stage(
        &mut db,
        accepted_task.id,
        "accepted stage",
        "stage-accepted",
        Version::INITIAL,
    )
    .stage
    .expect("stage");
    let accepted_claim = db
        .claim_stage(&ClaimStageRequest {
            idempotency_key: key("claim-accept"),
            actor: actor(),
            stage_id: accepted_stage.id,
            lease_ms: None,
            resume_blocked: false,
            resume_deferred: false,
        })
        .expect("claim accepted stage");
    let accepted_submission = db
        .submit_attempt(&SubmitAttemptRequest {
            idempotency_key: key("submit-accept"),
            actor: actor(),
            stage_id: accepted_stage.id,
            claim_id: accepted_claim.claim.id,
            generation: accepted_claim.claim.generation,
            outcome: SubmitOutcomeKind::Succeeded,
            reason: Some("docs only".into()),
            blocker_class: None,
            unblock_action: None,
            self_accept: false,
            complete_task: false,
            no_evidence: true,
        })
        .expect("submit accepted stage");
    db.accept_attempt(&AcceptAttemptRequest {
        idempotency_key: key("accept-stage"),
        actor: actor(),
        stage_id: accepted_stage.id,
        attempt_id: accepted_submission.attempt.id,
        reason: None,
    })
    .expect("accept stage");

    let closed_completed = make_task(&mut db, work_a, "closed completed", "task-completed");
    let closed_failed = make_task(&mut db, work_a, "closed failed", "task-failed");
    let closed_cancelled = make_task(&mut db, work_a, "closed cancelled", "task-cancelled");
    for (task, stage_key) in [
        (&closed_completed, "stage-closed-completed"),
        (&closed_failed, "stage-closed-failed"),
        (&closed_cancelled, "stage-closed-cancelled"),
    ] {
        add_stage(
            &mut db,
            task.id,
            "closed stage",
            stage_key,
            Version::INITIAL,
        );
    }
    for (task, outcome, reason, close_key) in [
        (
            closed_completed,
            TaskClosureOutcomeKind::Completed,
            None,
            "close-completed",
        ),
        (
            closed_failed,
            TaskClosureOutcomeKind::Failed,
            Some("failed"),
            "close-failed",
        ),
        (
            closed_cancelled,
            TaskClosureOutcomeKind::Cancelled,
            Some("cancelled"),
            "close-cancelled",
        ),
    ] {
        db.close_task(&CloseTaskRequest {
            idempotency_key: key(close_key),
            actor: actor(),
            task_id: task.id,
            outcome,
            reason: reason.map(str::to_owned),
            expected_version: Version::new(2).expect("task version after adding stage"),
        })
        .expect("close task");
    }
    let _ = claimed;

    // Seed the binding and findings directly: those Wave 2B/2A write APIs are
    // developed concurrently, while all task and stage setup uses storage APIs.
    let raw = Connection::open(&db_path).expect("raw connection");
    raw.execute(
        "INSERT INTO worktree_work_item_bindings
         (worktree_id, work_item_id, bound_at_ms, bound_by_actor, bound_by_session, bound_by_harness)
         VALUES (?1, ?2, ?3, 'agent-1', NULL, NULL)",
        params![
            registered_a.worktrees[0].id.to_blob().to_vec(),
            bound_only_work.to_blob().to_vec(),
            Timestamp::now().expect("now").unix_millis(),
        ],
    )
    .expect("seed worktree binding");
    seed_finding(&raw, registered_a.repository.id, "open", None);
    seed_finding(&raw, registered_a.repository.id, "resolved", None);
    seed_finding(
        &raw,
        registered_a.repository.id,
        "dismissed",
        Some("not actionable"),
    );
    seed_finding(&raw, registered_a.repository.id, "deferred", Some("later"));
    seed_finding(&raw, registered_b.repository.id, "open", None);
    drop(raw);
    drop(db);

    let report = status::report(&db_path, &repo_a).expect("registered status");
    let value = serde_json::to_value(report).expect("serialize status");
    assert_eq!(value["workflow"]["implemented"], json!(true));
    let summary = &value["workflow"]["summary"];
    assert_eq!(summary["repository_id"], json!(registered_a.repository.id));
    assert_eq!(summary["bound_work_item_id"], json!(bound_only_work));
    assert_eq!(summary["unresolved_findings"], json!(1));
    assert_eq!(
        summary["active_tasks"]
            .as_array()
            .expect("active tasks")
            .len(),
        6
    );
    let summaries = summary["active_tasks"].as_array().expect("task summaries");
    assert!(summaries.iter().all(|task| task["title"] != "active B"));
    let mut expected_order = [
        &active_a,
        &active_bound,
        &claimed_task,
        &stale_task,
        &submitted_task,
        &accepted_task,
    ];
    expected_order.sort_by_key(|task| (task.created_at_ms, task.id));
    let actual_order = summaries
        .iter()
        .map(|task| task["task_id"].as_str().expect("task id").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(
        actual_order,
        expected_order
            .iter()
            .map(|task| task.id.to_string())
            .collect::<Vec<_>>()
    );
    let a = summaries
        .iter()
        .find(|task| task["title"] == "active A")
        .expect("repo A task");
    assert_eq!(
        a["eligible_stage_ids"],
        json!([a_eligible.stage.as_ref().expect("stage").id])
    );
    assert_eq!(a["claimed_stage_ids"], json!([]));
    assert_eq!(a["stale_stage_ids"], json!([]));
    assert_eq!(a["submitted_stage_ids"], json!([]));
    let claimed_summary = summaries
        .iter()
        .find(|task| task["title"] == "claimed A")
        .expect("claimed task");
    assert_eq!(
        claimed_summary["claimed_stage_ids"],
        json!([claimed_stage.id])
    );
    let stale_summary = summaries
        .iter()
        .find(|task| task["title"] == "stale A")
        .expect("stale task");
    assert_eq!(stale_summary["stale_stage_ids"], json!([stale_stage.id]));
    let submitted_summary = summaries
        .iter()
        .find(|task| task["title"] == "submitted A")
        .expect("submitted task");
    assert_eq!(
        submitted_summary["submitted_stage_ids"],
        json!([submitted_stage.id])
    );
    let accepted_summary = summaries
        .iter()
        .find(|task| task["title"] == "accepted A")
        .expect("accepted task");
    for field in [
        "eligible_stage_ids",
        "claimed_stage_ids",
        "stale_stage_ids",
        "submitted_stage_ids",
    ] {
        assert_eq!(accepted_summary[field], json!([]));
    }
    for title in ["closed completed", "closed failed", "closed cancelled"] {
        assert!(summaries.iter().all(|task| task["title"] != title));
    }
    assert!(
        summaries
            .iter()
            .any(|task| task["task_id"] == json!(active_bound.id))
    );
    assert_eq!(
        summary["stage_counts"],
        json!(WorkflowStageCounts {
            eligible: 2,
            claimed: 1,
            stale: 1,
            submitted: 1,
            blocked_by_dependencies: 1,
            externally_blocked: 0,
            externally_blocked_unclassified: 0,
            deferred: 0,
            accepted: 1,
        })
    );

    // Status is a read-only operation: it neither creates bindings nor changes
    // the repository/task/finding rows it summarizes.
    let raw = Connection::open(&db_path).expect("raw connection");
    let binding_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM worktree_work_item_bindings",
            [],
            |row| row.get(0),
        )
        .expect("binding count");
    assert_eq!(binding_count, 1);
    assert_eq!(
        raw.query_row("SELECT COUNT(*) FROM findings", [], |row| row
            .get::<_, i64>(0))
            .expect("finding count"),
        5
    );
    drop(raw);
    let report_b = status::report(&db_path, &repo_b).expect("unbound repository status");
    let value_b = serde_json::to_value(report_b).expect("serialize repo B status");
    assert!(value_b["workflow"]["summary"]["bound_work_item_id"].is_null());
    let raw = Connection::open(&db_path).expect("raw connection after status B");
    assert_eq!(
        raw.query_row(
            "SELECT COUNT(*) FROM worktree_work_item_bindings",
            [],
            |row| row.get::<_, i64>(0)
        )
        .expect("binding count after status B"),
        1
    );

    // Binding repo B's worktree to work_b (which is ALREADY associated with
    // repo B in work_item_repositories) must deduplicate the work item and
    // never double-count active_b or its stage.
    raw.execute(
        "INSERT INTO worktree_work_item_bindings \
         (worktree_id, work_item_id, bound_at_ms, bound_by_actor) \
         VALUES (?1, ?2, 1000, 'owner-1')",
        params![
            registered_b.worktrees[0].id.to_blob().to_vec(),
            work_b.to_blob().to_vec()
        ],
    )
    .expect("bind repo B worktree to work_b");
    drop(raw);
    let report_b_bound =
        status::report(&db_path, &repo_b).expect("repo B status with overlapping bound work item");
    let value_b_bound = serde_json::to_value(report_b_bound).expect("serialize");
    let summary_b = &value_b_bound["workflow"]["summary"];
    assert_eq!(summary_b["bound_work_item_id"], json!(work_b));
    let tasks_b = summary_b["active_tasks"].as_array().expect("tasks_b array");
    assert_eq!(
        tasks_b.len(),
        1,
        "overlapping bound + repo work item must not double-count tasks"
    );
    assert_eq!(summary_b["stage_counts"]["eligible"], json!(1));
    assert_eq!(b_stage.stage.as_ref().expect("stage").task_id, active_b.id);
    assert_eq!(
        bound_stage.stage.as_ref().expect("stage").task_id,
        active_bound.id
    );
    assert_eq!(
        a_blocked.stage.as_ref().expect("stage").task_id,
        active_a.id
    );
}

#[test]
fn unregistered_and_non_git_paths_have_no_workflow_summary() {
    let scratch = Scratch::new("unregistered");
    let db_path = scratch.db_path();
    let mut db = Database::open_read_write(&db_path).expect("database");
    let repo = scratch.repo("registered");
    add_remote(&repo, "https://example.test/shared/project.git");
    register(&mut db, &repo, "register");
    drop(db);

    let other_git = scratch.repo("other-git");
    let non_git = scratch.0.join("plain-directory");
    fs::create_dir(&non_git).expect("plain directory");
    for path in [&other_git, &non_git] {
        let report = status::report(&db_path, path).expect("status succeeds");
        let value = serde_json::to_value(report).expect("serialize");
        assert_eq!(value["workflow"]["implemented"], json!(true));
        assert!(value["workflow"]["summary"].is_null());
    }

    let ambiguous = scratch.repo("ambiguous-git");
    add_remote(&ambiguous, "https://example.test/shared/project.git");
    let report = status::report(&db_path, &ambiguous).expect("ambiguous status");
    let value = serde_json::to_value(report).expect("serialize");
    assert_eq!(value["context"]["state"], json!("needs_selection"));
    assert_eq!(value["workflow"]["implemented"], json!(true));
    assert!(value["workflow"]["summary"].is_null());
}

fn add_remote(path: &Path, url: &str) {
    let result = Command::new("git")
        .args(["-C"])
        .arg(path)
        .args(["remote", "add", "origin", url])
        .status()
        .expect("add Git remote");
    assert!(result.success());
}

fn seed_finding(
    conn: &Connection,
    repository_id: RepositoryId,
    disposition: &str,
    reason: Option<&str>,
) {
    let id = FindingId::generate();
    let now = Timestamp::now().expect("now").unix_millis();
    conn.execute(
        "INSERT INTO findings
         (id, repository_id, title, description, disposition, disposition_reason,
          work_item_id, task_id, stage_id, attempt_id, version, created_at_ms,
          created_by_actor, created_by_session, created_by_harness, updated_at_ms,
          updated_by_actor, updated_by_session, updated_by_harness)
         VALUES (?1, ?2, 'finding', NULL, ?3, ?4, NULL, NULL, NULL, NULL, 1, ?5,
                 'agent-1', NULL, NULL, ?5, 'agent-1', NULL, NULL)",
        params![
            id.to_blob().to_vec(),
            repository_id.to_blob().to_vec(),
            disposition,
            reason,
            now
        ],
    )
    .expect("seed finding");
}
