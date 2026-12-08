//! Concise repo-aware workflow summary queries for `olor status`.

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, params};

use super::{Database, codec};
use crate::error::OlorError;
use crate::execution::evaluate_task_eligibility;
use crate::ids::{RepositoryId, WorkItemId, WorktreeId};
use crate::models::{
    ActiveTaskSummary, GateStage, GateStageRecord, GateVerification, GateVerificationStatus,
    RepositoryWorkflowSummary, StageExecutionState, StatusStageItem, StatusWorkflowFilter,
    TaskRecord, TaskStatus, WorkflowStageCounts,
};
use crate::time::Timestamp;

const SQL_BOUND_WORK_ITEM: &str =
    "SELECT work_item_id FROM worktree_work_item_bindings WHERE worktree_id = ?1";
const SQL_REPOSITORY_WORK_ITEMS: &str =
    "SELECT work_item_id FROM work_item_repositories WHERE repository_id = ?1";
const SQL_OPEN_FINDINGS_COUNT: &str =
    "SELECT COUNT(*) FROM findings WHERE repository_id = ?1 AND disposition = 'open'";
const SQL_OPEN_TASKS_FOR_WORK_ITEMS: &str = "SELECT t.id, t.work_item_id, t.title, t.description, \
     t.owner_actor, t.default_approver_actor, t.version, t.created_at_ms \
     FROM tasks t LEFT JOIN task_closures tc ON tc.task_id = t.id \
     WHERE t.work_item_id IN ({marks}) AND tc.task_id IS NULL ORDER BY t.created_at_ms, t.id";

impl Database {
    /// Summarize open workflow tasks associated with a repository without
    /// changing storage. The caller's read snapshot is reused when present.
    pub fn repository_workflow_summary(
        &self,
        repository_id: RepositoryId,
        worktree_id: Option<WorktreeId>,
        now: Timestamp,
    ) -> Result<RepositoryWorkflowSummary, OlorError> {
        self.repository_workflow_summary_filtered(
            repository_id,
            worktree_id,
            &StatusWorkflowFilter::default(),
            now,
        )
    }

    /// Summarize open workflow tasks associated with a repository matching
    /// `filter`, without changing storage. The caller's read snapshot is reused
    /// when present.
    pub fn repository_workflow_summary_filtered(
        &self,
        repository_id: RepositoryId,
        worktree_id: Option<WorktreeId>,
        filter: &StatusWorkflowFilter,
        now: Timestamp,
    ) -> Result<RepositoryWorkflowSummary, OlorError> {
        self.read_snapshot(|database| {
            let (bound_work_item_id, relevant_work_items) = relevant_work_items(
                &database.conn,
                &database.db_path,
                repository_id,
                worktree_id,
                filter,
            )?;

            let unresolved_findings: i64 = database
                .conn
                .query_row(
                    SQL_OPEN_FINDINGS_COUNT,
                    params![repository_id.to_blob().to_vec()],
                    |row| row.get(0),
                )
                .map_err(|error| {
                    super::conn::sql_failure(
                        &database.db_path,
                        "count unresolved repository findings",
                        error,
                    )
                })?;

            let active_tasks_total = count_open_tasks(
                &database.conn,
                &database.db_path,
                &relevant_work_items,
                filter.owner.as_deref(),
            )?;
            let mut tasks =
                load_open_tasks(&database.conn, &database.db_path, &relevant_work_items)?;
            tasks.sort_by_key(|task| (task.created_at_ms, task.id));
            if let Some(owner) = filter.owner.as_deref() {
                tasks.retain(|task| task.owner == owner);
            }
            let mut active_tasks =
                Vec::with_capacity(tasks.len().min(super::MAX_PAGE_LIMIT as usize));
            let mut stage_counts = WorkflowStageCounts::default();
            // Fan-out loaders use batches no larger than the 200-row page cap,
            // keeping every task-id IN list below SQLite's variable limit.
            for task_batch in tasks.chunks(super::MAX_PAGE_LIMIT as usize) {
                let batch = super::task::load_task_summary_data(
                    &database.conn,
                    &database.db_path,
                    task_batch,
                    now,
                )?;
                for task in task_batch.iter().cloned() {
                    let stages = batch.stages.get(&task.id).cloned().unwrap_or_default();
                    let dependencies = batch
                        .dependencies
                        .get(&task.id)
                        .cloned()
                        .unwrap_or_default();
                    let assignments = batch.assignments.get(&task.id).cloned().unwrap_or_default();
                    let supersessions = batch
                        .supersessions
                        .get(&task.id)
                        .cloned()
                        .unwrap_or_default();
                    let open_claims = batch.open_claims.get(&task.id).cloned().unwrap_or_default();
                    let attempts = batch.attempts.get(&task.id).cloned().unwrap_or_default();
                    let task_deferral = batch.task_deferrals.get(&task.id).cloned();
                    let stage_deferrals = batch
                        .stage_deferrals
                        .get(&task.id)
                        .cloned()
                        .unwrap_or_default();
                    let (_, stage_states) = evaluate_task_eligibility(
                        &TaskStatus::Open,
                        &stages,
                        &dependencies,
                        &assignments,
                        &supersessions,
                        &open_claims,
                        &attempts,
                        task_deferral.as_ref(),
                        &stage_deferrals,
                        now,
                    );

                    let mut summary = ActiveTaskSummary {
                        task_id: task.id,
                        owner: task.owner,
                        default_approver: task.default_approver,
                        deferred: task_deferral.filter(|d| d.is_active_at(now)),
                        required_accepted: 0,
                        required_total: 0,
                        externally_blocked_stage_ids: Vec::new(),
                        deferred_stage_ids: Vec::new(),
                        stages: Vec::new(),
                        work_item_id: task.work_item_id,
                        title: task.title,
                        eligible_stage_ids: Vec::new(),
                        claimed_stage_ids: Vec::new(),
                        stale_stage_ids: Vec::new(),
                        submitted_stage_ids: Vec::new(),
                    };
                    for (stage, state) in stages.iter().zip(stage_states) {
                        if stage.required && state.state != StageExecutionState::Superseded {
                            summary.required_total += 1;
                            if state.state == StageExecutionState::Accepted {
                                summary.required_accepted += 1;
                            }
                        }
                        match state.state {
                            StageExecutionState::Eligible => {
                                summary.eligible_stage_ids.push(state.stage_id);
                                stage_counts.eligible += 1;
                            }
                            StageExecutionState::Claimed => {
                                summary.claimed_stage_ids.push(state.stage_id);
                                stage_counts.claimed += 1;
                            }
                            StageExecutionState::Stale => {
                                summary.stale_stage_ids.push(state.stage_id);
                                stage_counts.stale += 1;
                            }
                            StageExecutionState::Submitted => {
                                summary.submitted_stage_ids.push(state.stage_id);
                                stage_counts.submitted += 1;
                            }
                            StageExecutionState::ExternallyBlocked => {
                                summary.externally_blocked_stage_ids.push(state.stage_id);
                                stage_counts.externally_blocked += 1;
                                if state
                                    .latest_attempt
                                    .as_ref()
                                    .is_none_or(|attempt| attempt.blocker.is_none())
                                {
                                    stage_counts.externally_blocked_unclassified += 1;
                                }
                            }
                            StageExecutionState::Deferred => {
                                summary.deferred_stage_ids.push(state.stage_id);
                                stage_counts.deferred += 1;
                            }
                            StageExecutionState::BlockedByDependencies => {
                                stage_counts.blocked_by_dependencies += 1;
                            }
                            StageExecutionState::Accepted => {
                                stage_counts.accepted += 1;
                            }
                            StageExecutionState::Superseded | StageExecutionState::TaskClosed => {}
                        }
                        if !matches!(
                            state.state,
                            StageExecutionState::Accepted
                                | StageExecutionState::Superseded
                                | StageExecutionState::TaskClosed
                        ) {
                            summary.stages.push(StatusStageItem {
                                stage_id: stage.id,
                                title: stage.title.clone(),
                                required: stage.required,
                                state: state.state,
                                assignee: state.assignee,
                                effective_approver: crate::roles::effective_approver(
                                    stage.approver.as_deref(),
                                    summary.default_approver.as_deref(),
                                    &summary.owner,
                                )
                                .to_owned(),
                                blocker_class: (state.state
                                    == StageExecutionState::ExternallyBlocked)
                                    .then(|| {
                                        state
                                            .latest_attempt
                                            .as_ref()
                                            .and_then(|attempt| attempt.blocker.as_ref())
                                            .map(|blocker| blocker.class.as_str().to_owned())
                                    })
                                    .flatten(),
                                unblock_action: (state.state
                                    == StageExecutionState::ExternallyBlocked)
                                    .then(|| {
                                        state
                                            .latest_attempt
                                            .as_ref()
                                            .and_then(|attempt| attempt.blocker.as_ref())
                                            .map(|blocker| blocker.unblock_action.clone())
                                    })
                                    .flatten(),
                                blocker_reason: state.blocker_reason,
                                deferral: state.deferral,
                                holder: open_claims
                                    .get(&stage.id)
                                    .map(|claim| claim.holder.actor.clone()),
                                claim_age_ms: open_claims.get(&stage.id).map(|claim| {
                                    now.unix_millis()
                                        .saturating_sub(claim.acquired_at_ms.unix_millis())
                                        .max(0)
                                }),
                                claim_expires_at_ms: open_claims
                                    .get(&stage.id)
                                    .map(|claim| claim.expires_at_ms),
                            });
                        }
                    }
                    summary.eligible_stage_ids.sort();
                    summary.claimed_stage_ids.sort();
                    summary.stale_stage_ids.sort();
                    summary.submitted_stage_ids.sort();
                    summary.externally_blocked_stage_ids.sort();
                    summary.deferred_stage_ids.sort();
                    if active_tasks.len() < super::DEFAULT_PAGE_LIMIT as usize {
                        active_tasks.push(summary);
                    }
                }
            }

            let active_tasks_has_more = active_tasks_total > super::DEFAULT_PAGE_LIMIT;
            active_tasks.truncate(super::DEFAULT_PAGE_LIMIT as usize);
            Ok(RepositoryWorkflowSummary {
                repository_id,
                bound_work_item_id,
                active_tasks,
                active_tasks_total,
                active_tasks_has_more,
                stage_counts,
                unresolved_findings,
            })
        })
    }

    /// Every open stage of the tasks relevant to `repository_id`, without
    /// paging.
    ///
    /// `status` truncates `active_tasks` to one page because it is a report; the
    /// gate cannot, because a decision taken on a partial page would let a turn
    /// stop while runnable work waits just past the page boundary. The stages
    /// are returned in task creation order, then definition order, so the
    /// decision is deterministic.
    pub fn repository_gate_stages(
        &self,
        repository_id: RepositoryId,
        worktree_id: Option<WorktreeId>,
        now: Timestamp,
    ) -> Result<Vec<GateStageRecord>, OlorError> {
        self.read_snapshot(|database| {
            let (_, relevant_work_items) = relevant_work_items(
                &database.conn,
                &database.db_path,
                repository_id,
                worktree_id,
                &StatusWorkflowFilter::default(),
            )?;
            let mut tasks =
                load_open_tasks(&database.conn, &database.db_path, &relevant_work_items)?;
            tasks.sort_by_key(|task| (task.created_at_ms, task.id));

            let mut records = Vec::new();
            for task_batch in tasks.chunks(super::MAX_PAGE_LIMIT as usize) {
                let batch = super::task::load_task_summary_data(
                    &database.conn,
                    &database.db_path,
                    task_batch,
                    now,
                )?;
                for task in task_batch.iter().cloned() {
                    let stages = batch.stages.get(&task.id).cloned().unwrap_or_default();
                    let dependencies = batch
                        .dependencies
                        .get(&task.id)
                        .cloned()
                        .unwrap_or_default();
                    let assignments = batch.assignments.get(&task.id).cloned().unwrap_or_default();
                    let supersessions = batch
                        .supersessions
                        .get(&task.id)
                        .cloned()
                        .unwrap_or_default();
                    let open_claims = batch.open_claims.get(&task.id).cloned().unwrap_or_default();
                    let attempts = batch.attempts.get(&task.id).cloned().unwrap_or_default();
                    let task_deferral = batch.task_deferrals.get(&task.id).cloned();
                    let stage_deferrals = batch
                        .stage_deferrals
                        .get(&task.id)
                        .cloned()
                        .unwrap_or_default();
                    let (_, stage_states) = evaluate_task_eligibility(
                        &TaskStatus::Open,
                        &stages,
                        &dependencies,
                        &assignments,
                        &supersessions,
                        &open_claims,
                        &attempts,
                        task_deferral.as_ref(),
                        &stage_deferrals,
                        now,
                    );

                    for (stage, state) in stages.iter().zip(stage_states) {
                        if matches!(
                            state.state,
                            StageExecutionState::Accepted
                                | StageExecutionState::Superseded
                                | StageExecutionState::TaskClosed
                        ) {
                            continue;
                        }
                        let open_claim = open_claims.get(&stage.id);
                        let deferred_until_ms = if state.state == StageExecutionState::Deferred {
                            let active_task =
                                task_deferral.as_ref().filter(|d| d.is_active_at(now));
                            let active_stage = stage_deferrals
                                .get(&stage.id)
                                .filter(|d| d.is_active_at(now));
                            match (active_task, active_stage) {
                                (Some(task_def), Some(stage_def)) => {
                                    match (task_def.until_ms, stage_def.until_ms) {
                                        (Some(a), Some(b)) => {
                                            if a.unix_millis() >= b.unix_millis() {
                                                Some(a)
                                            } else {
                                                Some(b)
                                            }
                                        }
                                        _ => None,
                                    }
                                }
                                (Some(deferral), None) | (None, Some(deferral)) => {
                                    deferral.until_ms
                                }
                                (None, None) => None,
                            }
                        } else {
                            None
                        };
                        let verification = stage_verification_disclosure(
                            &database.conn,
                            &database.db_path,
                            repository_id,
                            task.id,
                            stage.id,
                            now,
                        )?;
                        records.push(GateStageRecord {
                            stage: GateStage {
                                stage_id: stage.id,
                                task_id: task.id,
                                title: stage.title.clone(),
                                required: stage.required,
                                state: state.state,
                                assignee: state.assignee,
                                holder: open_claim.map(|claim| claim.holder.actor.clone()),
                                claim_age_ms: open_claim.map(|claim| {
                                    now.unix_millis()
                                        .saturating_sub(claim.acquired_at_ms.unix_millis())
                                        .max(0)
                                }),
                                verification,
                            },
                            deferred_until_ms,
                            unblock_action: state
                                .latest_attempt
                                .as_ref()
                                .and_then(|attempt| attempt.blocker.as_ref())
                                .map(|blocker| blocker.unblock_action.clone()),
                        });
                    }
                }
            }
            Ok(records)
        })
    }
}

/// Per-verifier gate disclosure from persisted rows only: no TOML, no hashing,
/// no artifact reads, no fingerprint and no verifier spawn.
fn stage_verification_disclosure(
    conn: &Connection,
    db_path: &Path,
    repository_id: RepositoryId,
    task_id: crate::ids::TaskId,
    stage_id: crate::ids::StageId,
    now: Timestamp,
) -> Result<Option<Vec<GateVerification>>, OlorError> {
    let Some(snapshot) = super::task::load_policy_snapshot_conn(conn, db_path, task_id, None)?
    else {
        return Ok(None);
    };
    let rules = crate::verify::policy::required_rules(&snapshot, stage_id)?;
    if rules.is_empty() {
        return Ok(None);
    }
    let mut items = Vec::with_capacity(rules.len());
    for rule in rules {
        let active_waivers: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM verification_waivers WHERE repository_id = ?1 \
                 AND task_id = ?2 AND verifier_key = ?3 AND revoked_at_ms IS NULL \
                 AND (permanent = 1 OR expires_at_ms > ?4) \
                 AND (stage_id IS NULL OR stage_id = ?5)",
                params![
                    repository_id.to_blob().to_vec(),
                    task_id.to_blob().to_vec(),
                    rule.verifier_key,
                    now.unix_millis(),
                    stage_id.to_blob().to_vec()
                ],
                |row| row.get(0),
            )
            .map_err(|error| {
                super::conn::sql_failure(db_path, "count active gate waivers", error)
            })?;
        let run = super::verification::latest_gate_run_conn(
            conn,
            db_path,
            repository_id,
            task_id,
            stage_id,
            &rule.verifier_key,
        )?;
        let status = if active_waivers > 0 {
            GateVerificationStatus::Waived
        } else {
            match run.as_ref() {
                None => GateVerificationStatus::Missing,
                Some(run)
                    if run.lifecycle != crate::models::VerificationRunLifecycle::Finished
                        || !run.complete
                        || !run.scope_complete
                        || run.eligibility
                            != Some(crate::models::VerificationEligibility::Valid)
                        || run.binding.policy_snapshot_revision != Some(snapshot.revision) =>
                {
                    GateVerificationStatus::Stale
                }
                Some(run)
                    if run.outcome != Some(crate::models::VerificationOutcome::Passed)
                        || run.policy_verdict != crate::models::PolicyVerdict::Pass =>
                {
                    GateVerificationStatus::Failed
                }
                Some(_) => GateVerificationStatus::Satisfied,
            }
        };
        items.push(GateVerification {
            verifier_key: rule.verifier_key,
            status,
            run_id: run.map(|run| run.id.to_string()),
            policy_snapshot_revision: Some(snapshot.revision),
        });
    }
    Ok(Some(items))
}

/// Resolve which work items the repository summary and the gate both speak for.
fn relevant_work_items(
    conn: &Connection,
    db_path: &Path,
    repository_id: RepositoryId,
    worktree_id: Option<WorktreeId>,
    filter: &StatusWorkflowFilter,
) -> Result<(Option<WorkItemId>, BTreeSet<WorkItemId>), OlorError> {
    let bound_work_item_id = match worktree_id {
        Some(worktree_id) => query_optional_id(
            conn,
            db_path,
            SQL_BOUND_WORK_ITEM,
            worktree_id.to_blob().to_vec(),
            "worktree_work_item_bindings",
            "work_item_id",
            codec::work_item_id,
        )?,
        None => None,
    };

    let mut relevant = query_ids(
        conn,
        db_path,
        SQL_REPOSITORY_WORK_ITEMS,
        repository_id.to_blob().to_vec(),
        "work_item_repositories",
        "work_item_id",
        codec::work_item_id,
    )?;
    if let Some(work_item_id) = bound_work_item_id {
        relevant.insert(work_item_id);
    }
    if let Some(work_id) = filter.work_item_id {
        relevant.retain(|id| *id == work_id);
    }
    Ok((bound_work_item_id, relevant))
}

fn count_open_tasks(
    conn: &Connection,
    db_path: &Path,
    work_item_ids: &BTreeSet<WorkItemId>,
    owner: Option<&str>,
) -> Result<i64, OlorError> {
    let mut count = 0;
    for chunk in work_item_ids
        .iter()
        .copied()
        .collect::<Vec<_>>()
        .chunks(super::MAX_PAGE_LIMIT as usize)
    {
        let marks = std::iter::repeat_n("?", chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let mut sql = format!(
            "SELECT COUNT(*) FROM tasks t LEFT JOIN task_closures tc ON tc.task_id=t.id WHERE t.work_item_id IN ({marks}) AND tc.task_id IS NULL"
        );
        let mut values = chunk
            .iter()
            .map(|id| rusqlite::types::Value::Blob(id.to_blob().to_vec()))
            .collect::<Vec<_>>();
        if let Some(owner) = owner {
            values.push(rusqlite::types::Value::Text(owner.to_owned()));
            sql.push_str(&format!(" AND t.owner_actor = ?{}", values.len()));
        }
        count += conn
            .query_row(&sql, rusqlite::params_from_iter(values.iter()), |row| {
                row.get::<_, i64>(0)
            })
            .map_err(|error| {
                super::conn::sql_failure(db_path, "count active workflow tasks", error)
            })?;
    }
    Ok(count)
}

fn load_open_tasks(
    conn: &Connection,
    db_path: &Path,
    work_item_ids: &BTreeSet<WorkItemId>,
) -> Result<Vec<TaskRecord>, OlorError> {
    if work_item_ids.is_empty() {
        return Ok(Vec::new());
    }
    // Keep the work-item filter's variable list bounded independently of task pages.
    if work_item_ids.len() > super::MAX_PAGE_LIMIT as usize {
        let mut tasks = Vec::new();
        for chunk in work_item_ids
            .iter()
            .copied()
            .collect::<Vec<_>>()
            .chunks(super::MAX_PAGE_LIMIT as usize)
        {
            let bounded = chunk.iter().copied().collect::<BTreeSet<_>>();
            tasks.extend(load_open_tasks(conn, db_path, &bounded)?);
        }
        return Ok(tasks);
    }
    let marks = std::iter::repeat_n("?", work_item_ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let sql = SQL_OPEN_TASKS_FOR_WORK_ITEMS.replace("{marks}", &marks);
    let values = work_item_ids
        .iter()
        .map(|id| rusqlite::types::Value::Blob(id.to_blob().to_vec()))
        .collect::<Vec<_>>();
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare open task listing", error))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(values.iter()))
        .map_err(|error| super::conn::sql_failure(db_path, "read open tasks", error))?;
    let mut tasks = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read open tasks", error))?
    {
        tasks.push(codec::task_record(row, Vec::new())?);
    }
    Ok(tasks)
}

fn query_ids<T: Ord>(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    parameter: Vec<u8>,
    table: &'static str,
    column: &'static str,
    decode: fn(&rusqlite::Row<'_>, &str, &str) -> Result<T, OlorError>,
) -> Result<BTreeSet<T>, OlorError> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare workflow id query", error))?;
    let mut rows = statement
        .query(params![parameter])
        .map_err(|error| super::conn::sql_failure(db_path, "read workflow ids", error))?;
    let mut ids = BTreeSet::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read workflow ids", error))?
    {
        ids.insert(decode(row, table, column)?);
    }
    Ok(ids)
}

fn query_optional_id<T>(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    parameter: Vec<u8>,
    table: &'static str,
    column: &'static str,
    decode: fn(&rusqlite::Row<'_>, &str, &str) -> Result<T, OlorError>,
) -> Result<Option<T>, OlorError> {
    let mut statement = conn.prepare(sql).map_err(|error| {
        super::conn::sql_failure(db_path, "prepare workflow binding query", error)
    })?;
    let mut rows = statement
        .query(params![parameter])
        .map_err(|error| super::conn::sql_failure(db_path, "read workflow binding", error))?;
    let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read workflow binding", error))?
    else {
        return Ok(None);
    };
    Ok(Some(decode(row, table, column)?))
}

#[cfg(test)]
mod tests {
    /// Absolute bare-repository paths that satisfy the host's own rules: a
    /// literal "/tmp/..." is not absolute on Windows.
    fn bare_root(label: &str) -> (String, String) {
        let base = std::env::temp_dir().join(label);
        let root = base.to_string_lossy().into_owned();
        let git = format!("{root}.git");
        (root, git)
    }

    use std::fs;
    use std::path::PathBuf;
    use std::process;
    use std::sync::atomic::{AtomicU64, Ordering};

    use rusqlite::{Connection, params};

    use crate::idempotency::IdempotencyKey;
    use crate::ids::WorkItemId;
    use crate::models::{
        AcceptAttemptRequest, ActorMetadata, AddStageRequest, AssignStageRequest,
        ClaimStageRequest, CreateTaskRequest, CreateWorkItemRequest, DeferStageRequest,
        DeferTaskRequest, GitLocation, PhysicalGitContext, RegisterRepositoryRequest,
        StageApproverRequest, StageExecutionState, StatusWorkflowFilter, SubmitAttemptRequest,
        SubmitOutcomeKind,
    };
    use crate::storage::Database;
    use crate::time::Timestamp;
    use crate::version::Version;

    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path =
                std::env::temp_dir().join(format!("olorin-status-unit-{}-{unique}", process::id()));
            fs::create_dir_all(&path).expect("scratch directory");
            Self { path }
        }

        fn db_path(&self) -> PathBuf {
            self.path.join("olorin.sqlite3")
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn actor(name: &str) -> ActorMetadata {
        ActorMetadata::parse(name, None, None).expect("actor")
    }

    fn key(name: &str) -> IdempotencyKey {
        IdempotencyKey::parse(name).expect("idempotency key")
    }

    #[test]
    fn repository_workflow_summary_filtered_enriches_stages_deferrals_and_filters() {
        let scratch = Scratch::new();
        let mut db = Database::open_read_write(&scratch.db_path()).expect("open db");

        let repo = db
            .register_repository(&RegisterRepositoryRequest {
                idempotency_key: key("status-reg"),
                actor: actor("alice"),
                context: PhysicalGitContext {
                    input_path: bare_root("olorin-status-repo").0.to_owned(),
                    location: GitLocation::Bare {
                        git_dir: bare_root("olorin-status-repo").1.to_owned(),
                        head_commit: None,
                    },
                    remotes: Vec::new(),
                },
            })
            .expect("register repo")
            .repository;

        let work_1 = db
            .create_work_item(&CreateWorkItemRequest {
                idempotency_key: key("status-w1"),
                actor: actor("alice"),
                title: "Work 1".to_owned(),
                description: None,
                repository_ids: vec![repo.id],
            })
            .expect("work 1")
            .work_item;
        let work_2 = db
            .create_work_item(&CreateWorkItemRequest {
                idempotency_key: key("status-w2"),
                actor: actor("bob"),
                title: "Work 2".to_owned(),
                description: None,
                repository_ids: vec![repo.id],
            })
            .expect("work 2")
            .work_item;

        let task_1 = db
            .create_task(&CreateTaskRequest {
                idempotency_key: key("status-t1"),
                actor: actor("alice"),
                work_item_id: work_1.id,
                title: "Task 1".to_owned(),
                description: None,
                simple: false,
                default_approver: Some("reviewer".to_owned()),
                policy_snapshot: None,
            })
            .expect("task 1")
            .task;
        let s1 = db
            .add_stage(&AddStageRequest {
                idempotency_key: key("status-s1"),
                actor: actor("alice"),
                task_id: task_1.id,
                title: "S1 accepted".to_owned(),
                description: None,
                required: true,
                expected_task_version: Version::new(1).expect("v1"),
            })
            .expect("s1")
            .stage
            .expect("stage");
        let s2 = db
            .add_stage(&AddStageRequest {
                idempotency_key: key("status-s2"),
                actor: actor("alice"),
                task_id: task_1.id,
                title: "S2 blocked".to_owned(),
                description: None,
                required: true,
                expected_task_version: Version::new(2).expect("v2"),
            })
            .expect("s2")
            .stage
            .expect("stage");
        let s3 = db
            .add_stage(&AddStageRequest {
                idempotency_key: key("status-s3"),
                actor: actor("alice"),
                task_id: task_1.id,
                title: "S3 deferred".to_owned(),
                description: None,
                required: false,
                expected_task_version: Version::new(3).expect("v3"),
            })
            .expect("s3")
            .stage
            .expect("stage");
        let s4 = db
            .add_stage(&AddStageRequest {
                idempotency_key: key("status-s4"),
                actor: actor("alice"),
                task_id: task_1.id,
                title: "S4 eligible".to_owned(),
                description: None,
                required: true,
                expected_task_version: Version::new(4).expect("v4"),
            })
            .expect("s4")
            .stage
            .expect("stage");

        // Accept s1
        let c1 = db
            .claim_stage(&ClaimStageRequest {
                idempotency_key: key("status-c1"),
                actor: actor("worker"),
                stage_id: s1.id,
                lease_ms: None,
                resume_blocked: false,
                resume_deferred: false,
            })
            .expect("claim s1");
        let sub1 = db
            .submit_attempt(&SubmitAttemptRequest {
                idempotency_key: key("status-sub1"),
                actor: actor("worker"),
                stage_id: s1.id,
                claim_id: c1.claim.id,
                generation: c1.claim.generation,
                outcome: SubmitOutcomeKind::Succeeded,
                reason: Some("docs only".to_owned()),
                blocker_class: None,
                unblock_action: None,
                self_accept: false,
                complete_task: false,
                no_evidence: true,
            })
            .expect("submit s1");
        db.accept_attempt(&AcceptAttemptRequest {
            idempotency_key: key("status-acc1"),
            actor: actor("reviewer"),
            stage_id: s1.id,
            attempt_id: sub1.attempt.id,
            reason: None,
        })
        .expect("accept s1");

        // Block s2 and set stage approver override
        let s2 = db
            .set_stage_approver(&StageApproverRequest {
                idempotency_key: key("status-app2"),
                actor: actor("alice"),
                stage_id: s2.id,
                approver: Some("stage-approver".to_owned()),
                expected_stage_version: s2.version,
            })
            .expect("approver s2")
            .stage
            .expect("stage");
        db.assign_stage(&AssignStageRequest {
            idempotency_key: key("status-asn2"),
            actor: actor("alice"),
            stage_id: s2.id,
            assignee: Some("worker-2".to_owned()),
            expected_stage_version: s2.version,
        })
        .expect("assign s2");
        let c2 = db
            .claim_stage(&ClaimStageRequest {
                idempotency_key: key("status-c2"),
                actor: actor("worker-2"),
                stage_id: s2.id,
                lease_ms: None,
                resume_blocked: false,
                resume_deferred: false,
            })
            .expect("claim s2");
        db.submit_attempt(&SubmitAttemptRequest {
            idempotency_key: key("status-sub2"),
            actor: actor("worker-2"),
            stage_id: s2.id,
            claim_id: c2.claim.id,
            generation: c2.claim.generation,
            outcome: SubmitOutcomeKind::Blocked,
            reason: Some("waiting on CI".to_owned()),
            blocker_class: Some(crate::models::BlockerClass::External),
            unblock_action: Some("fix CI and rerun".to_owned()),
            self_accept: false,
            complete_task: false,
            no_evidence: false,
        })
        .expect("block s2");

        // Defer s3
        db.defer_stage(&DeferStageRequest {
            idempotency_key: key("status-def3"),
            actor: actor("alice"),
            stage_id: s3.id,
            reason: "later".to_owned(),
            until_ms: Some(crate::time::Timestamp::from_unix_millis(9_999_999_999_999)),
            snooze_ms: None,
            expected_stage_version: s3.version,
            claim_id: None,
            generation: None,
        })
        .expect("defer s3");

        // Task 2 under work_2 owned by bob, deferred at task level
        let task_2_out = db
            .create_task(&CreateTaskRequest {
                idempotency_key: key("status-t2"),
                actor: actor("bob"),
                work_item_id: work_2.id,
                title: "Task 2".to_owned(),
                description: None,
                simple: true,
                default_approver: None,
                policy_snapshot: None,
            })
            .expect("task 2");
        let now = Timestamp::now().expect("now");
        db.defer_task(&DeferTaskRequest {
            idempotency_key: key("status-deft2"),
            actor: actor("bob"),
            task_id: task_2_out.task.id,
            reason: "paused".to_owned(),
            until_ms: Some(Timestamp::from_unix_millis(now.unix_millis() + 60_000)),
            snooze_ms: None,
            expected_version: task_2_out.task.version,
        })
        .expect("defer task 2");

        let full = db
            .repository_workflow_summary(repo.id, None, now)
            .expect("full summary");
        assert_eq!(full.active_tasks.len(), 2);
        assert_eq!(full.stage_counts.accepted, 1);
        assert_eq!(full.stage_counts.externally_blocked, 1);
        assert_eq!(full.stage_counts.deferred, 2);
        assert_eq!(full.stage_counts.eligible, 1);

        let t1 = &full.active_tasks[0];
        assert_eq!(t1.owner, "alice");
        assert_eq!(t1.default_approver.as_deref(), Some("reviewer"));
        assert!(t1.deferred.is_none());
        assert_eq!(t1.required_total, 3);
        assert_eq!(t1.required_accepted, 1);
        assert_eq!(t1.eligible_stage_ids, vec![s4.id]);
        assert_eq!(t1.externally_blocked_stage_ids, vec![s2.id]);
        assert_eq!(t1.deferred_stage_ids, vec![s3.id]);
        // Accepted s1 is omitted from stages
        assert_eq!(t1.stages.len(), 3);
        assert_eq!(t1.stages[0].stage_id, s2.id);
        assert_eq!(t1.stages[0].state, StageExecutionState::ExternallyBlocked);
        assert_eq!(t1.stages[0].assignee.as_deref(), Some("worker-2"));
        assert_eq!(t1.stages[0].effective_approver, "stage-approver");
        assert_eq!(
            t1.stages[0].blocker_reason.as_deref(),
            Some("waiting on CI")
        );
        assert_eq!(t1.stages[0].blocker_class.as_deref(), Some("external"));
        assert_eq!(
            t1.stages[0].unblock_action.as_deref(),
            Some("fix CI and rerun")
        );
        assert_eq!(t1.stages[1].stage_id, s3.id);
        assert_eq!(t1.stages[1].state, StageExecutionState::Deferred);
        assert_eq!(t1.stages[1].effective_approver, "reviewer");
        assert!(t1.stages[1].deferral.is_some());
        assert_eq!(t1.stages[2].stage_id, s4.id);
        assert_eq!(t1.stages[2].state, StageExecutionState::Eligible);

        let t2 = &full.active_tasks[1];
        assert_eq!(t2.owner, "bob");
        assert!(t2.default_approver.is_none());
        assert!(t2.deferred.is_some());
        assert_eq!(t2.stages[0].effective_approver, "bob");

        // Filter by work_item_id
        let by_work = db
            .repository_workflow_summary_filtered(
                repo.id,
                None,
                &StatusWorkflowFilter {
                    work_item_id: Some(work_1.id),
                    owner: None,
                },
                now,
            )
            .expect("filter by work");
        assert_eq!(by_work.active_tasks.len(), 1);
        assert_eq!(by_work.active_tasks[0].task_id, task_1.id);
        assert_eq!(by_work.stage_counts.deferred, 1);

        // Filter by owner
        let by_owner = db
            .repository_workflow_summary_filtered(
                repo.id,
                None,
                &StatusWorkflowFilter {
                    work_item_id: None,
                    owner: Some("bob".to_owned()),
                },
                now,
            )
            .expect("filter by owner");
        assert_eq!(by_owner.active_tasks.len(), 1);
        assert_eq!(by_owner.active_tasks[0].task_id, task_2_out.task.id);
        assert_eq!(by_owner.stage_counts.accepted, 0);
        assert_eq!(by_owner.stage_counts.deferred, 1);

        // Filter by non-matching work_item_id yields empty
        let empty = db
            .repository_workflow_summary_filtered(
                repo.id,
                None,
                &StatusWorkflowFilter {
                    work_item_id: Some(WorkItemId::generate()),
                    owner: None,
                },
                now,
            )
            .expect("filter empty");
        assert!(empty.active_tasks.is_empty());
        assert_eq!(empty.stage_counts.deferred, 0);
    }

    fn status_fixture(
        label: &str,
    ) -> (
        Scratch,
        Database,
        crate::ids::RepositoryId,
        crate::ids::StageId,
    ) {
        let scratch = Scratch::new();
        let mut db = Database::open_read_write(&scratch.db_path()).expect("open db");
        let (root, git_dir) = bare_root(label);
        let repo = db
            .register_repository(&RegisterRepositoryRequest {
                idempotency_key: key(&format!("{label}-repo")),
                actor: actor("owner"),
                context: PhysicalGitContext {
                    input_path: root,
                    location: GitLocation::Bare {
                        git_dir,
                        head_commit: None,
                    },
                    remotes: Vec::new(),
                },
            })
            .expect("register repo")
            .repository;
        let work = db
            .create_work_item(&CreateWorkItemRequest {
                idempotency_key: key(&format!("{label}-work")),
                actor: actor("owner"),
                title: "Work".to_owned(),
                description: None,
                repository_ids: vec![repo.id],
            })
            .expect("create work")
            .work_item;
        let task = db
            .create_task(&CreateTaskRequest {
                idempotency_key: key(&format!("{label}-task")),
                actor: actor("owner"),
                work_item_id: work.id,
                title: "Task".to_owned(),
                description: None,
                simple: false,
                default_approver: None,
                policy_snapshot: None,
            })
            .expect("create task")
            .task;
        let stage = db
            .add_stage(&AddStageRequest {
                idempotency_key: key(&format!("{label}-stage")),
                actor: actor("owner"),
                task_id: task.id,
                title: "Stage".to_owned(),
                description: None,
                required: true,
                expected_task_version: task.version,
            })
            .expect("add stage")
            .stage
            .expect("stage record");
        (scratch, db, repo.id, stage.id)
    }

    fn status_stage(
        db: &Database,
        repository_id: crate::ids::RepositoryId,
        stage_id: crate::ids::StageId,
        now: Timestamp,
    ) -> crate::models::StatusStageItem {
        db.repository_workflow_summary(repository_id, None, now)
            .expect("status summary")
            .active_tasks[0]
            .stages
            .iter()
            .find(|stage| stage.stage_id == stage_id)
            .expect("stage in status")
            .clone()
    }

    #[test]
    fn a_claimed_stage_reports_holder_age_and_expiry() {
        let (_scratch, mut db, repo_id, stage_id) = status_fixture("status-claim-fields");
        let claim = db
            .claim_stage(&ClaimStageRequest {
                idempotency_key: key("status-claim-fields-claim"),
                actor: actor("worker"),
                stage_id,
                lease_ms: None,
                resume_blocked: false,
                resume_deferred: false,
            })
            .expect("claim stage")
            .claim;
        let now = Timestamp::from_unix_millis(claim.acquired_at_ms.unix_millis() + 25);
        let item = status_stage(&db, repo_id, stage_id, now);
        assert_eq!(item.holder.as_deref(), Some("worker"));
        assert_eq!(item.claim_age_ms, Some(25));
        assert_eq!(item.claim_expires_at_ms, Some(claim.expires_at_ms));
    }

    #[test]
    fn a_stage_without_a_claim_reports_no_holder() {
        let (_scratch, db, repo_id, stage_id) = status_fixture("status-no-claim");
        let item = status_stage(&db, repo_id, stage_id, Timestamp::now().expect("now"));
        assert_eq!(item.holder, None);
        assert_eq!(item.claim_age_ms, None);
        assert_eq!(item.claim_expires_at_ms, None);
    }

    #[test]
    fn an_expired_claim_still_reports_its_holder_and_age() {
        let (_scratch, mut db, repo_id, stage_id) = status_fixture("status-expired-claim");
        let claim = db
            .claim_stage(&ClaimStageRequest {
                idempotency_key: key("status-expired-claim-claim"),
                actor: actor("abandoned-worker"),
                stage_id,
                lease_ms: Some(crate::time::LeaseDuration::from_millis(1).expect("lease")),
                resume_blocked: false,
                resume_deferred: false,
            })
            .expect("claim stage")
            .claim;
        let now = Timestamp::from_unix_millis(claim.expires_at_ms.unix_millis() + 10);
        let item = status_stage(&db, repo_id, stage_id, now);
        assert_eq!(item.state, StageExecutionState::Stale);
        assert_eq!(item.holder.as_deref(), Some("abandoned-worker"));
        assert!(item.claim_age_ms.unwrap() >= 10);
        assert_eq!(item.claim_expires_at_ms, Some(claim.expires_at_ms));
    }

    #[test]
    fn indexed_summary_lookups_avoid_full_table_scans() {
        let conn = Connection::open_in_memory().expect("in-memory sqlite");
        conn.execute_batch(
            "CREATE TABLE findings (repository_id BLOB, disposition TEXT);
             CREATE INDEX findings_repository_disposition
                 ON findings(repository_id, disposition);
             CREATE TABLE worktree_work_item_bindings (
                 worktree_id BLOB PRIMARY KEY, work_item_id BLOB
             );",
        )
        .expect("fixture schema");

        let findings_plan = query_plan(
            &conn,
            "SELECT COUNT(*) FROM findings WHERE repository_id = ?1 AND disposition = 'open'",
        );
        assert!(
            findings_plan.contains("findings_repository_disposition"),
            "findings count must use its repository/disposition index: {findings_plan}"
        );
        assert!(!findings_plan.contains("SCAN findings"), "{findings_plan}");

        let binding_plan = query_plan(
            &conn,
            "SELECT work_item_id FROM worktree_work_item_bindings WHERE worktree_id = ?1",
        );
        assert!(
            binding_plan.contains("sqlite_autoindex_worktree_work_item_bindings_1"),
            "binding lookup must use the primary-key index: {binding_plan}"
        );
        assert!(
            !binding_plan.contains("SCAN worktree_work_item_bindings"),
            "{binding_plan}"
        );
    }

    #[test]
    fn gate_stages_combine_task_and_stage_deferrals_without_masking() {
        let (_scratch, mut db, repo_id, stage_id) = status_fixture("status-deferral-masking");
        let stage = db.describe_stage(stage_id).expect("describe stage").stage;
        let task = db.describe_task(stage.task_id).expect("describe task").task;
        let base = Timestamp::now().expect("now").unix_millis();
        let stage_until = Timestamp::from_unix_millis(base + 60_000);
        let later_task_until = Timestamp::from_unix_millis(base + 120_000);

        db.defer_stage(&DeferStageRequest {
            idempotency_key: key("gate-defer-stage"),
            actor: actor("owner"),
            stage_id,
            reason: "stage pause".to_owned(),
            until_ms: Some(stage_until),
            snooze_ms: None,
            expected_stage_version: stage.version,
            claim_id: None,
            generation: None,
        })
        .expect("defer stage");
        db.defer_task(&DeferTaskRequest {
            idempotency_key: key("gate-defer-task"),
            actor: actor("owner"),
            task_id: task.id,
            reason: "longer task pause".to_owned(),
            until_ms: Some(later_task_until),
            snooze_ms: None,
            expected_version: task.version,
        })
        .expect("defer task");

        let check_now = Timestamp::from_unix_millis(base + 1_000);
        let gate_records = db
            .repository_gate_stages(repo_id, None, check_now)
            .expect("gate stages");
        assert_eq!(gate_records.len(), 1);
        assert_eq!(gate_records[0].deferred_until_ms, Some(later_task_until));

        // Legacy undated task deferral (`until_ms IS NULL`) must not be masked by a dated stage deferral.
        db.conn
            .execute(
                "UPDATE task_deferrals SET until_ms = NULL WHERE task_id = ?1",
                params![task.id.to_blob().to_vec()],
            )
            .expect("clear task deferral deadline");
        let undated = db
            .repository_gate_stages(repo_id, None, check_now)
            .expect("gate stages undated");
        assert_eq!(undated[0].deferred_until_ms, None);
    }

    #[test]
    fn claim_age_clamps_to_zero_when_now_precedes_acquired_at() {
        let (_scratch, mut db, repo_id, stage_id) = status_fixture("status-claim-age-clamp");
        let claim = db
            .claim_stage(&ClaimStageRequest {
                idempotency_key: key("claim-age-clamp"),
                actor: actor("worker"),
                stage_id,
                lease_ms: None,
                resume_blocked: false,
                resume_deferred: false,
            })
            .expect("claim")
            .claim;
        let earlier = Timestamp::from_unix_millis(claim.acquired_at_ms.unix_millis() - 500);
        let item = status_stage(&db, repo_id, stage_id, earlier);
        assert_eq!(item.claim_age_ms, Some(0));
        let gate_records = db
            .repository_gate_stages(repo_id, None, earlier)
            .expect("gate stages");
        assert_eq!(gate_records[0].stage.claim_age_ms, Some(0));
    }

    fn query_plan(conn: &Connection, sql: &str) -> String {
        let mut statement = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("explain query");
        let rows = statement
            .query_map([vec![0_u8; 16]], |row| row.get::<_, String>(3))
            .expect("plan rows");
        rows.map(|row| row.expect("plan row"))
            .collect::<Vec<_>>()
            .join("; ")
    }
}
