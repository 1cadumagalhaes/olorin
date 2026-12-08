//! Dependency edges — **OWNER: DAG slice (Phase 2 microcommit 4)**.
//!
//! Schema v2 table `stage_dependencies` and, for validation, the `stages` ids
//! of one task (`docs/phase-2-contract.md` §3, §9, §10, §11). This module holds
//! the SQL, the transaction and the [`crate::dag`] → [`OlorError`] mapping; the
//! graph decision itself stays pure and lives in [`crate::dag`].
//!
//! Frozen behaviour:
//!
//! * `stage depends add/remove` are **task**-graph edits: they compare and
//!   advance `Task.version`; stage versions and definition revisions are never
//!   touched by an edge;
//! * both endpoints must already belong to the task. A stage id that does not
//!   exist is `not_found`/`unknown_stage`; a real stage of another task is
//!   `not_found`/`stage_not_in_task`, and the composite foreign key in the DDL
//!   would refuse the row even if this check were bypassed;
//! * adding a stored edge is `conflict`/`duplicate_dependency`, adding one that
//!   would close a loop is `invalid_transition`/`dependency_cycle` with the
//!   deterministic witness in `details.cycle`, and removing an absent edge is
//!   `not_found`/`dependency_not_found`; no edge mutation is a no-op;
//! * the whole task graph is reloaded and revalidated inside the same
//!   `BEGIN IMMEDIATE` transaction as the version advance, so the persisted
//!   graph is always one valid DAG and a rejected edit changes nothing;
//! * owner and editors may edit the graph; the effective approver may not
//!   (holding an approval responsibility never grants edit authority);
//! * Phase 3 freezes the edges of a task that is no longer open (`task_closed`)
//!   and of a **dependent** stage that is running, awaiting review, accepted or
//!   superseded: an edge is a property of the stage that waits, so a claimed
//!   dependent stage may not gain or lose one, while its predecessor may be in
//!   any state — a new stage waiting for an accepted one stays legal;
//! * checks run receipt → authorization → version → domain, so a caller
//!   without authority learns nothing about the current version, and no
//!   failure writes a receipt.

use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::execution as helpers;
use super::{Database, Mutation, codec, stage, task};
use crate::dag::{self, DagError};
use crate::error::OlorError;
use crate::execution;
use crate::idempotency::IdempotencyKey;
use crate::ids::{StageId, TaskId};
use crate::models::{
    ActorMetadata, AddStageDependencyRequest, RemoveStageDependencyRequest, StageRecord,
    TaskEditOutcome, TaskRecord,
};
use crate::time::Timestamp;
use crate::version::Version;

/// Frozen operation ids stored with each receipt.
pub(crate) const ADD_STAGE_DEPENDENCY_OPERATION: &str = "stage.depends.add";
pub(crate) const REMOVE_STAGE_DEPENDENCY_OPERATION: &str = "stage.depends.remove";

const SQL_INSERT_EDGE: &str = "INSERT INTO stage_dependencies \
     (task_id, stage_id, depends_on_stage_id, created_at_ms) VALUES (?1, ?2, ?3, ?4)";

const SQL_DELETE_EDGE: &str = "DELETE FROM stage_dependencies \
     WHERE task_id = ?1 AND stage_id = ?2 AND depends_on_stage_id = ?3";

/// Stage ids of one task, served by `stages_task`.
const SQL_STAGE_IDS_OF_TASK: &str = "SELECT id FROM stages WHERE task_id = ?1 ORDER BY id";

/// Edges of one task, served by `stage_dependencies_predecessor` with `task_id`
/// as the leading column. No `ORDER BY` is asked for: validation is
/// order-independent (it sorts stages and takes the smallest ready/witness
/// step), so asking for one would only add a temporary b-tree.
const SQL_DEPENDENCY_PAIRS_OF_TASK: &str = "SELECT stage_id, depends_on_stage_id \
     FROM stage_dependencies WHERE task_id = ?1";

/// Canonical request bytes compared on idempotency replay (§10.3).
#[derive(Serialize)]
struct CanonicalEdgeRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    depends_on_stage_id: &'a str,
    expected_task_version: i64,
}

impl Database {
    /// Add one explicit edge to a task's graph. Requires owner or editor.
    pub fn add_stage_dependency(
        &mut self,
        request: &AddStageDependencyRequest,
    ) -> Result<TaskEditOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let request_bytes = canonical_edge_bytes(
            ADD_STAGE_DEPENDENCY_OPERATION,
            &actor,
            request.stage_id,
            request.depends_on_stage_id,
            request.expected_task_version,
        )?;

        let outcome = self.mutate_idempotent(
            ADD_STAGE_DEPENDENCY_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (dependent, task) = load_stage_and_task(conn, db_path, request.stage_id)?;
                stage::require_editor(&actor, &task)?;
                let status = helpers::load_task_closure(conn, db_path, task.id)?;
                execution::require_task_open(&task, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    task.id,
                    request.expected_task_version,
                    task.version,
                )?;
                // The dependent stage is the one being edited, so the execution
                // guards apply to it alone: a *new* stage depending on an
                // already accepted one stays legal, because the new stage is
                // the editable side of the edge.
                require_editable_dependent(conn, db_path, &dependent, now)?;

                // Both endpoints must live in the task whose graph is edited.
                // A global stage id that exists elsewhere is a different
                // diagnosis than an id nobody knows.
                let predecessor = stage::load_stage(conn, db_path, request.depends_on_stage_id)?
                    .ok_or_else(|| stage::stage_not_found(request.depends_on_stage_id))?;
                if predecessor.task_id != dependent.task_id {
                    return Err(OlorError::not_found(StageId::ENTITY, predecessor.id)
                        .with_detail("reason", json!("stage_not_in_task"))
                        .with_detail("stage_id", json!(predecessor.id.to_string()))
                        .with_detail("task_id", json!(dependent.task_id.to_string())));
                }

                // The proposed graph is validated as a whole before any row is
                // written: duplicate detection and the cycle witness both come
                // from the same pure decision.
                let mut graph = load_graph(conn, db_path, dependent.task_id)?;
                graph.edges.push((dependent.id, predecessor.id));
                dag::validate(&graph.stages, &graph.edges).map_err(|error| dag_error(&error))?;

                insert_edge(
                    conn,
                    db_path,
                    dependent.task_id,
                    dependent.id,
                    predecessor.id,
                    now,
                )?;

                let task_version = task::next_version(task.version)?;
                task::set_task_version(conn, db_path, task.id, task_version)?;
                Ok(TaskEditOutcome {
                    task: TaskRecord {
                        version: task_version,
                        ..task
                    },
                    applied: true,
                    replayed: false,
                })
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = outcome;
        value.replayed = replayed;
        Ok(value)
    }

    /// Remove one explicit edge from a task's graph. Requires owner or editor.
    ///
    /// The stored graph is revalidated after the delete, so the same
    /// transaction that reports the new task version also proves the remaining
    /// edges still form one DAG.
    pub fn remove_stage_dependency(
        &mut self,
        request: &RemoveStageDependencyRequest,
    ) -> Result<TaskEditOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let request_bytes = canonical_edge_bytes(
            REMOVE_STAGE_DEPENDENCY_OPERATION,
            &actor,
            request.stage_id,
            request.depends_on_stage_id,
            request.expected_task_version,
        )?;

        let outcome = self.mutate_idempotent(
            REMOVE_STAGE_DEPENDENCY_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (dependent, task) = load_stage_and_task(conn, db_path, request.stage_id)?;
                stage::require_editor(&actor, &task)?;
                let status = helpers::load_task_closure(conn, db_path, task.id)?;
                execution::require_task_open(&task, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    task.id,
                    request.expected_task_version,
                    task.version,
                )?;
                require_editable_dependent(conn, db_path, &dependent, now)?;

                // The DDL forbids a self-edge, so this exact request can never
                // match a stored row: name the model rule instead of reporting
                // an absent edge the caller could never have created.
                if request.stage_id == request.depends_on_stage_id {
                    return Err(self_dependency(request.stage_id));
                }

                let removed = delete_edge(
                    conn,
                    db_path,
                    dependent.task_id,
                    dependent.id,
                    request.depends_on_stage_id,
                )?;
                if !removed {
                    return Err(OlorError::not_found(
                        "dependency edge",
                        format!("{} -> {}", request.stage_id, request.depends_on_stage_id),
                    )
                    .with_detail("reason", json!("dependency_not_found"))
                    .with_detail("stage_id", json!(request.stage_id.to_string()))
                    .with_detail(
                        "depends_on_stage_id",
                        json!(request.depends_on_stage_id.to_string()),
                    ));
                }

                // Removing an edge cannot introduce a cycle, so a failure here
                // means the stored graph was already corrupt: report it as
                // persisted data, never as the caller's mistake.
                let graph = load_graph(conn, db_path, dependent.task_id)?;
                if let Err(error) = dag::validate(&graph.stages, &graph.edges) {
                    return Err(OlorError::invalid_persisted_data(format!(
                        "the stored dependency graph of task {} is not a valid DAG after \
                         removing one edge: {error:?}",
                        dependent.task_id
                    ))
                    .with_detail("task_id", json!(dependent.task_id.to_string()))
                    .with_detail("dag_error", json!(dag_error_name(&error))));
                }

                let task_version = task::next_version(task.version)?;
                task::set_task_version(conn, db_path, task.id, task_version)?;
                Ok(TaskEditOutcome {
                    task: TaskRecord {
                        version: task_version,
                        ..task
                    },
                    applied: true,
                    replayed: false,
                })
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = outcome;
        value.replayed = replayed;
        Ok(value)
    }
}

/// Require the stage an edge is being attached to to be editable.
///
/// An edge is a property of the dependent stage, so the Phase 3 freeze applies
/// to that side only: a claimed, superseded or accepted dependent stage may not
/// gain or lose an edge, while its predecessor may be in any state.
fn require_editable_dependent(
    conn: &Connection,
    db_path: &Path,
    dependent: &StageRecord,
    now: Timestamp,
) -> Result<(), OlorError> {
    let superseded_by = helpers::load_stage_supersession(conn, db_path, dependent.id)?;
    let open_claim = helpers::load_open_claim_for_stage(conn, db_path, dependent.id, now)?;
    let attempts = helpers::load_stage_attempts(conn, db_path, dependent.id)?;
    execution::require_stage_editable(dependent.id, superseded_by, open_claim.as_ref(), &attempts)
}

fn canonical_edge_bytes(
    operation: &str,
    actor: &ActorMetadata,
    stage_id: StageId,
    depends_on_stage_id: StageId,
    expected_task_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let predecessor_text = depends_on_stage_id.to_string();
    let canonical = CanonicalEdgeRequest {
        operation,
        actor,
        stage_id: &stage_text,
        depends_on_stage_id: &predecessor_text,
        expected_task_version: expected_task_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical dependency request could not be serialized: {error}"
        ))
    })
}

/// The stage being edited together with its task, read inside the write
/// transaction so authorization and the version check see current rows.
fn load_stage_and_task(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
) -> Result<(StageRecord, TaskRecord), OlorError> {
    let dependent =
        stage::load_stage(conn, db_path, stage)?.ok_or_else(|| stage::stage_not_found(stage))?;
    let task = task::load_task(conn, db_path, dependent.task_id)?
        .ok_or_else(|| stage::task_not_found(dependent.task_id))?;
    Ok((dependent, task))
}

/// One task's graph exactly as [`crate::dag::validate`] consumes it.
///
/// Only identities are decoded: validation needs no titles, descriptions or
/// timestamps, so the graph read allocates one id per row and nothing else.
struct TaskGraph {
    stages: Vec<StageId>,
    edges: Vec<(StageId, StageId)>,
}

/// Load [`TaskGraph`] in two indexed statements, never one query per row.
fn load_graph(conn: &Connection, db_path: &Path, task: TaskId) -> Result<TaskGraph, OlorError> {
    let mut statement = conn.prepare(SQL_STAGE_IDS_OF_TASK).map_err(|error| {
        super::conn::sql_failure(db_path, "prepare a task stage-id listing", error)
    })?;
    let mut rows = statement
        .query(params![task.to_blob().to_vec()])
        .map_err(|error| {
            super::conn::sql_failure(db_path, "read the stage ids of a task", error)
        })?;
    let mut stage_ids = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read the stage ids of a task", error))?
    {
        stage_ids.push(codec::stage_id(row, "stages", "id")?);
    }

    let mut statement = conn
        .prepare(SQL_DEPENDENCY_PAIRS_OF_TASK)
        .map_err(|error| {
            super::conn::sql_failure(db_path, "prepare a task dependency listing", error)
        })?;
    let mut rows = statement
        .query(params![task.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read the edges of a task", error))?;
    let mut edges = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read the edges of a task", error))?
    {
        edges.push((
            codec::stage_id(row, "stage_dependencies", "stage_id")?,
            codec::stage_id(row, "stage_dependencies", "depends_on_stage_id")?,
        ));
    }
    Ok(TaskGraph {
        stages: stage_ids,
        edges,
    })
}

fn insert_edge(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    stage: StageId,
    depends_on: StageId,
    now: Timestamp,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_EDGE,
        params![
            task.to_blob().to_vec(),
            stage.to_blob().to_vec(),
            depends_on.to_blob().to_vec(),
            now.unix_millis()
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "insert a dependency edge", error))
}

/// Returns whether the edge existed, so an absent edge is not a success.
fn delete_edge(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    stage: StageId,
    depends_on: StageId,
) -> Result<bool, OlorError> {
    let affected = conn
        .execute(
            SQL_DELETE_EDGE,
            params![
                task.to_blob().to_vec(),
                stage.to_blob().to_vec(),
                depends_on.to_blob().to_vec()
            ],
        )
        .map_err(|error| super::conn::sql_failure(db_path, "delete a dependency edge", error))?;
    Ok(affected > 0)
}

fn self_dependency(stage: StageId) -> OlorError {
    OlorError::usage("a stage cannot depend on itself")
        .with_detail("reason", json!("self_dependency"))
        .with_detail("stage_id", json!(stage.to_string()))
}

fn dag_error_name(error: &DagError) -> &'static str {
    match error {
        DagError::SelfDependency { .. } => "self_dependency",
        DagError::DuplicateDependency { .. } => "duplicate_dependency",
        DagError::UnknownStage { .. } => "unknown_stage",
        DagError::Cycle { .. } => "dependency_cycle",
    }
}

/// Map the pure decision to the frozen error classes (§13).
fn dag_error(error: &DagError) -> OlorError {
    match error {
        DagError::SelfDependency { stage } => self_dependency(*stage),
        DagError::DuplicateDependency { stage, depends_on } => {
            OlorError::conflict("this dependency edge is already stored")
                .with_detail("reason", json!("duplicate_dependency"))
                .with_detail("stage_id", json!(stage.to_string()))
                .with_detail("depends_on_stage_id", json!(depends_on.to_string()))
        }
        DagError::UnknownStage { stage } => stage::stage_not_found(*stage),
        DagError::Cycle { path } => {
            let text: Vec<String> = path.iter().map(ToString::to_string).collect();
            OlorError::invalid_transition("this dependency edge would close a cycle")
                .with_detail("reason", json!("dependency_cycle"))
                .with_detail("cycle", json!(text))
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::models::{AddStageRequest, CreateTaskRequest, CreateWorkItemRequest};

    fn actor(name: &str) -> ActorMetadata {
        ActorMetadata::parse(name, None, None).expect("valid actor")
    }

    #[test]
    fn invalid_graph_ids_identify_their_source_table() {
        let conn = Connection::open_in_memory().expect("test database");
        conn.execute_batch(
            "CREATE TABLE stages(task_id, id);
             CREATE TABLE stage_dependencies(task_id, stage_id, depends_on_stage_id);",
        )
        .expect("fixture schema for decoding invalid rows");
        let task = TaskId::generate();
        let task_blob = task.to_blob().to_vec();
        for (sql, table, column) in [
            ("INSERT INTO stages VALUES (?1, 'bad')", "stages", "id"),
            (
                "INSERT INTO stage_dependencies VALUES (?1, zeroblob(1), zeroblob(16))",
                "stage_dependencies",
                "stage_id",
            ),
        ] {
            conn.execute(sql, params![task_blob]).expect("fixture row");
            let error = load_graph(&conn, Path::new(":memory:"), task)
                .err()
                .expect("reject invalid stage id");
            assert_eq!(error.details()["table"], json!(table));
            assert_eq!(error.details()["column"], json!(column));
            conn.execute_batch("DELETE FROM stages; DELETE FROM stage_dependencies;")
                .expect("reset fixture");
        }
    }

    #[test]
    fn the_task_scoped_graph_reads_use_their_indexes() {
        let dir = std::env::temp_dir().join(format!(
            "olorin-dag-plan-{}-{}",
            std::process::id(),
            Timestamp::now().expect("timestamp").unix_millis()
        ));
        fs::create_dir_all(&dir).expect("scratch directory");
        let db_path = dir.join("olorin.sqlite3");
        let mut db = Database::open_read_write(&db_path).expect("write path opens");

        let work_item = db
            .create_work_item(&CreateWorkItemRequest {
                idempotency_key: IdempotencyKey::parse("plan-w").expect("key"),
                actor: actor("owner-1"),
                title: "Plan".to_owned(),
                description: None,
                repository_ids: Vec::new(),
            })
            .expect("work item")
            .work_item
            .id;
        let task = db
            .create_task(&CreateTaskRequest {
                idempotency_key: IdempotencyKey::parse("plan-t").expect("key"),
                actor: actor("owner-1"),
                work_item_id: work_item,
                title: "Plan".to_owned(),
                description: None,
                simple: false,
                default_approver: None,
                policy_snapshot: None,
            })
            .expect("task")
            .task;
        for index in 1..=6 {
            let expected = db.describe_task(task.id).expect("describe").task.version;
            db.add_stage(&AddStageRequest {
                idempotency_key: IdempotencyKey::parse(&format!("plan-s-{index}")).expect("key"),
                actor: actor("owner-1"),
                task_id: task.id,
                title: format!("stage {index}"),
                description: None,
                required: true,
                expected_task_version: expected,
            })
            .expect("stage");
        }

        let plan = |sql: &str| -> String {
            let mut statement = db
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("prepare plan");
            let mut rows = statement
                .query(params![task.id.to_blob().to_vec()])
                .expect("query plan");
            let mut details = Vec::new();
            while let Some(row) = rows.next().expect("plan row") {
                details.push(row.get::<_, String>(3).expect("detail"));
            }
            details.join("\n")
        };

        // The stage-id read searches the `UNIQUE (task_id, id)` key, and the
        // edge read searches the predecessor index, both filtered by `task_id`:
        // neither walks the whole table, and neither needs a temporary b-tree.
        let stages = plan(SQL_STAGE_IDS_OF_TASK);
        assert!(
            stages.contains("SEARCH stages") && stages.contains("task_id=?"),
            "the stage-id read must search stages by task: {stages}"
        );
        assert!(
            !stages.contains("SCAN"),
            "the stage-id read must not scan stages: {stages}"
        );

        let edges = plan(SQL_DEPENDENCY_PAIRS_OF_TASK);
        assert!(
            edges.contains("SEARCH stage_dependencies")
                && edges.contains("stage_dependencies_predecessor")
                && edges.contains("task_id=?"),
            "the edge read must search the task-local predecessor index: {edges}"
        );
        assert!(
            !edges.contains("SCAN") && !edges.contains("TEMP B-TREE"),
            "the edge read must neither scan the table nor sort: {edges}"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
