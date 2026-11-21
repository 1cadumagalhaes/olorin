//! Concise repo-aware workflow summary queries for `olor status`.

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, params};

use super::{Database, codec};
use crate::error::OlorError;
use crate::execution::evaluate_task_eligibility;
use crate::ids::{RepositoryId, TaskId, WorkItemId, WorktreeId};
use crate::models::{
    ActiveTaskSummary, RepositoryWorkflowSummary, StageExecutionState, TaskStatus,
    WorkflowStageCounts,
};
use crate::time::Timestamp;

const SQL_BOUND_WORK_ITEM: &str =
    "SELECT work_item_id FROM worktree_work_item_bindings WHERE worktree_id = ?1";
const SQL_REPOSITORY_WORK_ITEMS: &str =
    "SELECT work_item_id FROM work_item_repositories WHERE repository_id = ?1";
const SQL_OPEN_FINDINGS_COUNT: &str =
    "SELECT COUNT(*) FROM findings WHERE repository_id = ?1 AND disposition = 'open'";
const SQL_OPEN_TASKS_FOR_WORK_ITEM: &str = "SELECT t.id, t.work_item_id, t.title, t.created_at_ms \
     FROM tasks t LEFT JOIN task_closures tc ON tc.task_id = t.id \
     WHERE t.work_item_id = ?1 AND tc.task_id IS NULL ORDER BY t.created_at_ms, t.id";

impl Database {
    /// Summarize open workflow tasks associated with a repository without
    /// changing storage. The caller's read snapshot is reused when present.
    pub fn repository_workflow_summary(
        &self,
        repository_id: RepositoryId,
        worktree_id: Option<WorktreeId>,
        now: Timestamp,
    ) -> Result<RepositoryWorkflowSummary, OlorError> {
        self.read_snapshot(|database| {
            let bound_work_item_id = match worktree_id {
                Some(worktree_id) => query_optional_id(
                    &database.conn,
                    &database.db_path,
                    SQL_BOUND_WORK_ITEM,
                    worktree_id.to_blob().to_vec(),
                    "worktree_work_item_bindings",
                    "work_item_id",
                    codec::work_item_id,
                )?,
                None => None,
            };

            let mut relevant_work_items = query_ids(
                &database.conn,
                &database.db_path,
                SQL_REPOSITORY_WORK_ITEMS,
                repository_id.to_blob().to_vec(),
                "work_item_repositories",
                "work_item_id",
                codec::work_item_id,
            )?;
            if let Some(work_item_id) = bound_work_item_id {
                relevant_work_items.insert(work_item_id);
            }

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

            let mut tasks = Vec::new();
            for work_item_id in relevant_work_items {
                tasks.extend(load_open_tasks(
                    &database.conn,
                    &database.db_path,
                    work_item_id,
                )?);
            }
            tasks.sort_by_key(|task| (task.created_at_ms, task.id));

            let mut active_tasks = Vec::with_capacity(tasks.len());
            let mut stage_counts = WorkflowStageCounts::default();
            for task in tasks {
                let stages = super::task::stages_of(&database.conn, &database.db_path, task.id)?;
                let dependencies =
                    super::task::dependencies_of(&database.conn, &database.db_path, task.id)?;
                let assignments = super::execution::load_task_assignments(
                    &database.conn,
                    &database.db_path,
                    task.id,
                )?;
                let supersessions = super::execution::load_task_supersessions(
                    &database.conn,
                    &database.db_path,
                    task.id,
                )?;
                let open_claims = super::execution::load_open_claims_for_task(
                    &database.conn,
                    &database.db_path,
                    task.id,
                    now,
                )?;
                let attempts = super::execution::load_task_attempts(
                    &database.conn,
                    &database.db_path,
                    task.id,
                )?;
                let (_, stage_states) = evaluate_task_eligibility(
                    &TaskStatus::Open,
                    &stages,
                    &dependencies,
                    &assignments,
                    &supersessions,
                    &open_claims,
                    &attempts,
                );

                let mut summary = ActiveTaskSummary {
                    task_id: task.id,
                    work_item_id: task.work_item_id,
                    title: task.title,
                    eligible_stage_ids: Vec::new(),
                    claimed_stage_ids: Vec::new(),
                    stale_stage_ids: Vec::new(),
                    submitted_stage_ids: Vec::new(),
                };
                for state in stage_states {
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
                        StageExecutionState::BlockedByDependencies => {
                            stage_counts.blocked_by_dependencies += 1;
                        }
                        StageExecutionState::Accepted
                        | StageExecutionState::Superseded
                        | StageExecutionState::TaskClosed => {}
                    }
                }
                summary.eligible_stage_ids.sort();
                summary.claimed_stage_ids.sort();
                summary.stale_stage_ids.sort();
                summary.submitted_stage_ids.sort();
                active_tasks.push(summary);
            }

            Ok(RepositoryWorkflowSummary {
                repository_id,
                bound_work_item_id,
                active_tasks,
                stage_counts,
                unresolved_findings,
            })
        })
    }
}

#[derive(Debug)]
struct OpenTask {
    id: TaskId,
    work_item_id: WorkItemId,
    title: String,
    created_at_ms: Timestamp,
}

fn load_open_tasks(
    conn: &Connection,
    db_path: &Path,
    work_item_id: WorkItemId,
) -> Result<Vec<OpenTask>, OlorError> {
    let mut statement = conn
        .prepare(SQL_OPEN_TASKS_FOR_WORK_ITEM)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare open task listing", error))?;
    let mut rows = statement
        .query(params![work_item_id.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read open tasks", error))?;
    let mut tasks = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read open tasks", error))?
    {
        tasks.push(OpenTask {
            id: codec::task_id(row, "tasks", "id")?,
            work_item_id: codec::work_item_id(row, "tasks", "work_item_id")?,
            title: codec::text(row, "tasks", "title")?,
            created_at_ms: Timestamp::from_unix_millis(row.get(3).map_err(|error| {
                super::conn::sql_failure(db_path, "decode task creation time", error)
            })?),
        });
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
    use rusqlite::Connection;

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
