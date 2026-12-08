//! Tasks — **OWNER: task slice (Phase 2 microcommit 2)**.
//!
//! Schema v2 tables `tasks`, `task_editors`, and — read-only here — `stages` and
//! `stage_dependencies` (`docs/phase-2-contract.md` §3, §7, §10, §11, §12).
//! Every row is written inside the shared idempotent mutation runner; every
//! multi-row read runs in one snapshot owned by [`super::Database`]. This module
//! contains SQL and decoding only: no CLI text, no authorization policy of its
//! own (that is [`crate::roles`]) and no output.
//!
//! Frozen behaviour:
//!
//! * `task create` requires an existing work item (`not_found`,
//!   `reason = "unknown_work_item"`), starts at version 1, and makes the acting
//!   caller the owner. It creates no stage, claim or acceptance, and marks
//!   nothing accepted;
//! * only the owner manages editors and the default approver: a non-owner is
//!   refused **before** the expected version is compared, so a caller without
//!   authority learns nothing about versions;
//! * an identical role edit is a successful no-op (`applied = false`, no version
//!   bump) that still writes its receipt; adding an absent actor or removing an
//!   absent one changes nothing by itself;
//! * an actor may not appear in `--add` and `--remove` of the same request:
//!   that is ambiguous intent, rejected as `usage` instead of guessed;
//! * the owner is never stored as an editor. `--add owner` therefore changes
//!   nothing (ownership already carries edit rights) and `--remove owner` cannot
//!   take them away;
//! * `task show` reports the stages and dependency edges that really exist, read
//!   from one snapshot, ordered by `created_at_ms`/id and by the two stage ids.
//!   It never fabricates an empty graph for rows that were never created: a task
//!   with no stages prints empty lists because its rows are absent, which the
//!   same snapshot proves;
//! * `task show` also reports the derived execution summary of the same snapshot
//!   — terminal status, eligible stage ids and one state per stage — computed by
//!   [`crate::execution::evaluate_task_eligibility`] from the rows just read;
//! * a closed task (`completed`/`failed`/`cancelled`) is immutable: `task editors
//!   set` and `task approver set` refuse with `task_closed` after the
//!   authorization check and before the version comparison;
//! * ids are 16-byte BLOBs, so `ORDER BY stage_id, depends_on_stage_id` is
//!   exactly canonical stage-id text order (UUID bytes are big-endian hex).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use super::execution as helpers;
use super::{Database, Mutation, codec};
use crate::error::OlorError;
use crate::execution;
use crate::idempotency::IdempotencyKey;
use crate::ids::{PolicySnapshotId, StageId, TaskId, WorkItemId};
use crate::models::{
    ActorMetadata, CreateGraphTaskRequest, CreateTaskOutcome, CreateTaskRequest, ListScope,
    ListTasksFilter, SetTaskApproverRequest, SetTaskEditorsRequest, StageDependency,
    StageExecutionState, StageRecord, TaskDetail, TaskEditOutcome, TaskList,
    TaskPolicyRefreshOutcome, TaskPolicyRefreshRequest, TaskPolicySnapshotCapture,
    TaskPolicySnapshotRecord, TaskPolicySnapshotSummary, TaskRecord, TaskStatus, TaskStatusFilter,
    TaskSummary, WorkflowStageCounts, validate_actor, validate_description, validate_reason,
    validate_title,
};
use crate::roles;
use crate::time::Timestamp;
use crate::version::Version;

/// Frozen operation ids stored with each receipt.
pub(crate) const CREATE_TASK_OPERATION: &str = "task.create";
pub(crate) const REFRESH_TASK_POLICY_OPERATION: &str = "task.policy.refresh";
pub(crate) const SET_TASK_EDITORS_OPERATION: &str = "task.editors.set";
pub(crate) const SET_TASK_APPROVER_OPERATION: &str = "task.approver.set";

const SQL_INSERT_TASK: &str = "INSERT INTO tasks \
     (id, work_item_id, title, description, owner_actor, default_approver_actor, version, \
      created_at_ms, created_by_actor, created_by_session, created_by_harness) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)";

const SQL_TASK_BY_ID: &str = "SELECT id, work_item_id, title, description, owner_actor, \
     default_approver_actor, version, created_at_ms FROM tasks WHERE id = ?1";

const SQL_EDITORS_OF: &str = "SELECT actor FROM task_editors WHERE task_id = ?1 ORDER BY actor";

const SQL_INSERT_EDITOR: &str = "INSERT INTO task_editors (task_id, actor) VALUES (?1, ?2)";

const SQL_DELETE_EDITOR: &str = "DELETE FROM task_editors WHERE task_id = ?1 AND actor = ?2";

const SQL_UPDATE_TASK_VERSION: &str = "UPDATE tasks SET version = ?1 WHERE id = ?2";

const SQL_UPDATE_TASK_APPROVER: &str =
    "UPDATE tasks SET default_approver_actor = ?1, version = ?2 WHERE id = ?3";

const SQL_STAGES_OF: &str = "SELECT id, task_id, title, description, required, approver_actor, \
     definition_revision, version, created_at_ms FROM stages \
     WHERE task_id = ?1 ORDER BY created_at_ms, id";

const SQL_DEPENDENCIES_OF: &str = "SELECT stage_id, depends_on_stage_id, created_at_ms \
     FROM stage_dependencies WHERE task_id = ?1 ORDER BY stage_id, depends_on_stage_id";

/// Canonical request bytes compared on idempotency replay (§10.3).
///
/// Fixed field order, no generated values. `expected_version` is caller intent
/// and therefore part of the identity of the request.
#[derive(Serialize)]
struct CanonicalCreateTaskRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    work_item_id: &'a str,
    title: &'a str,
    description: Option<&'a str>,
    // Appended only for `--simple`, so a normal request keeps the exact bytes
    // (and therefore the receipts) it shipped with before this slice.
    #[serde(skip_serializing_if = "is_false")]
    simple: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_approver: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_snapshot: Option<&'a TaskPolicySnapshotCapture>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Serialize)]
struct CanonicalCreateGraphTaskRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    work_item_id: String,
    title: &'a str,
    description: Option<&'a str>,
    default_approver: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy_snapshot: Option<&'a TaskPolicySnapshotCapture>,
    graph: &'a crate::models::StageGraphSpec,
}

#[derive(Serialize)]
struct CanonicalRefreshTaskPolicyRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: String,
    expected_version: i64,
    reason: &'a str,
    policy_snapshot: &'a TaskPolicySnapshotCapture,
}

#[derive(Serialize)]
struct CanonicalSetEditorsRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: &'a str,
    add: Vec<&'a str>,
    remove: Vec<&'a str>,
    expected_version: i64,
}

#[derive(Serialize)]
struct CanonicalSetApproverRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: &'a str,
    approver: Option<&'a str>,
    expected_version: i64,
}

impl Database {
    /// Create one task under an existing work item.
    ///
    /// No authorization rule applies: creation is what makes the caller the
    /// owner. Nothing is accepted, claimed or executed.
    pub fn create_task(
        &mut self,
        request: &CreateTaskRequest,
    ) -> Result<CreateTaskOutcome, OlorError> {
        // Public DTOs are revalidated at the storage boundary.
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let title = validate_title(&request.title)?;
        let description = validate_description(request.description.as_deref())?;
        let default_approver = request
            .default_approver
            .as_deref()
            .map(validate_actor)
            .transpose()?;
        let request_bytes = canonical_create_task_bytes(
            &actor,
            request.work_item_id,
            &title,
            description.as_deref(),
            request.simple,
            default_approver.as_deref(),
            request.policy_snapshot.as_ref(),
        )?;

        let outcome = self.mutate_idempotent(
            CREATE_TASK_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                // A task never invents or creates its work item.
                super::work::work_item_by_id(conn, db_path, request.work_item_id)?.ok_or_else(
                    || {
                        OlorError::not_found(WorkItemId::ENTITY, request.work_item_id)
                            .with_detail("reason", json!("unknown_work_item"))
                    },
                )?;

                let task = TaskRecord {
                    id: TaskId::generate(),
                    work_item_id: request.work_item_id,
                    title: title.clone(),
                    description: description.clone(),
                    owner: actor.actor.clone(),
                    default_approver: default_approver.clone(),
                    editors: Vec::new(),
                    version: Version::INITIAL,
                    created_at_ms: now,
                };
                insert_task(conn, db_path, &task, &actor)?;

                // `--simple` adds exactly one required stage, derived from the
                // task, in this same transaction and under this same receipt.
                // A failure here rolls the task row back with it.
                let stages = if request.simple {
                    vec![super::stage::insert_implicit_stage(
                        conn, db_path, &task, &actor,
                    )?]
                } else {
                    Vec::new()
                };

                let policy_snapshot = request.policy_snapshot.as_ref().map(|capture| {
                    insert_policy_snapshot(
                        conn,
                        db_path,
                        task.id,
                        capture,
                        serde_json::json!({"stages": [], "dependencies": [], "stage_id_by_key": {}}),
                        PolicySnapshotInsertContext {
                            revision: 1,
                            previous_config_digest: None,
                            refresh_reason: None,
                            now,
                            actor: &actor,
                        },
                    )
                }).transpose()?;
                Ok(CreateTaskOutcome {
                    task,
                    stages,
                    initial_claim: None,
                    dependencies: Vec::new(),
                    key_to_stage_id: std::collections::BTreeMap::new(),
                    policy_snapshot,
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

    /// One task with its editor list, stages, dependency edges and execution
    /// summary.
    ///
    /// Every statement runs in the same read snapshot and every derived state is
    /// computed from rows that snapshot returned, against the snapshot's one
    /// `now`, so a concurrent claim or acceptance cannot make `task show`
    /// describe an instant that never existed.
    pub fn describe_task(&self, task: TaskId) -> Result<TaskDetail, OlorError> {
        self.describe_task_at(task, Timestamp::now()?)
    }

    /// [`Self::describe_task`] against one caller-chosen instant.
    ///
    /// Mirrors [`Self::repository_workflow_summary`]: a caller that compares a
    /// task description with a repository summary must hand both reads the same
    /// `now`, otherwise a claim whose lease expires between the two reads is
    /// legitimately `Claimed` in one answer and `Stale` in the other.
    pub fn describe_task_at(&self, task: TaskId, now: Timestamp) -> Result<TaskDetail, OlorError> {
        self.read_snapshot(|db| {
            let Some(record) = load_task(&db.conn, &db.db_path, task)? else {
                return Err(task_not_found(task));
            };
            let stages = stages_of(&db.conn, &db.db_path, task)?;
            let dependencies = dependencies_of(&db.conn, &db.db_path, task)?;
            let status = helpers::load_task_closure(&db.conn, &db.db_path, task)?;
            let assignments = helpers::load_task_assignments(&db.conn, &db.db_path, task)?;
            let supersessions = helpers::load_task_supersessions(&db.conn, &db.db_path, task)?;
            let open_claims = helpers::load_open_claims_for_task(&db.conn, &db.db_path, task, now)?;
            let mut attempts_by_stage = helpers::load_task_attempts(&db.conn, &db.db_path, task)?;
            let task_deferral = helpers::load_task_deferral(&db.conn, &db.db_path, task)?;
            let stage_deferrals =
                helpers::load_stage_deferrals_for_task(&db.conn, &db.db_path, task)?;
            let evidence_counts =
                helpers::load_attempt_evidence_counts_for_task(&db.conn, &db.db_path, task)?;
            for attempts in attempts_by_stage.values_mut() {
                for attempt in attempts {
                    attempt.evidence_count = Some(*evidence_counts.get(&attempt.id).unwrap_or(&0));
                }
            }
            let (eligible_stage_ids, stage_states) = crate::execution::evaluate_task_eligibility(
                &status,
                &stages,
                &dependencies,
                &assignments,
                &supersessions,
                &open_claims,
                &attempts_by_stage,
                task_deferral.as_ref(),
                &stage_deferrals,
                now,
            );
            Ok(TaskDetail {
                task: record,
                deferral: if status.is_open() {
                    task_deferral.filter(|deferral| deferral.is_active_at(now))
                } else {
                    None
                },
                stages,
                dependencies,
                status,
                eligible_stage_ids,
                stage_states,
            })
        })
    }

    /// Create a task and its initial dependency graph atomically.
    pub fn create_graph_task(
        &mut self,
        request: &CreateGraphTaskRequest,
    ) -> Result<CreateTaskOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|e| OlorError::usage(e.message().to_owned()))?;
        let title = validate_title(&request.title)?;
        let description = validate_description(request.description.as_deref())?;
        let default_approver = request
            .default_approver
            .as_deref()
            .map(validate_actor)
            .transpose()?;
        super::graph::validate_stage_graph_spec(&request.graph)?;
        let bytes = serde_json::to_vec(&CanonicalCreateGraphTaskRequest {
            operation: CREATE_TASK_OPERATION,
            actor: &actor,
            work_item_id: request.work_item_id.to_string(),
            title: &title,
            description: description.as_deref(),
            default_approver: default_approver.as_deref(),
            policy_snapshot: request.policy_snapshot.as_ref(),
            graph: &request.graph,
        })
        .map_err(|e| OlorError::internal(e.to_string()))?;
        let result = self.mutate_idempotent(
            CREATE_TASK_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                super::work::work_item_by_id(conn, db_path, request.work_item_id)?.ok_or_else(
                    || {
                        OlorError::not_found(WorkItemId::ENTITY, request.work_item_id)
                            .with_detail("reason", json!("unknown_work_item"))
                    },
                )?;
                let task = TaskRecord {
                    id: TaskId::generate(),
                    work_item_id: request.work_item_id,
                    title: title.clone(),
                    description: description.clone(),
                    owner: actor.actor.clone(),
                    default_approver: default_approver.clone(),
                    editors: Vec::new(),
                    version: Version::INITIAL,
                    created_at_ms: now,
                };
                insert_task(conn, db_path, &task, &actor)?;
                let inserted = super::graph::insert_stage_graph_in_tx(
                    conn,
                    db_path,
                    &task,
                    &request.graph,
                    &actor,
                    now,
                    &[],
                    &[],
                )?;
                let policy_snapshot = request
                    .policy_snapshot
                    .as_ref()
                    .map(|capture| {
                        let resolved_graph = serde_json::json!({
                            "graph": request.graph,
                            "stage_id_by_key": inserted.key_to_stage_id,
                        });
                        insert_policy_snapshot(
                            conn,
                            db_path,
                            task.id,
                            capture,
                            resolved_graph,
                            PolicySnapshotInsertContext {
                                revision: 1,
                                previous_config_digest: None,
                                refresh_reason: None,
                                now,
                                actor: &actor,
                            },
                        )
                    })
                    .transpose()?;
                Ok(CreateTaskOutcome {
                    task,
                    stages: inserted.stages,
                    dependencies: inserted.dependencies,
                    key_to_stage_id: inserted.key_to_stage_id,
                    initial_claim: None,
                    policy_snapshot,
                    replayed: false,
                })
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = result;
        value.replayed = replayed;
        Ok(value)
    }

    /// The latest immutable policy snapshot of one task.
    pub fn latest_task_policy_snapshot(
        &self,
        task_id: TaskId,
    ) -> Result<Option<TaskPolicySnapshotRecord>, OlorError> {
        load_policy_snapshot_conn(&self.conn, &self.db_path, task_id, None)
    }

    /// One pinned immutable policy snapshot revision of one task.
    pub fn task_policy_snapshot(
        &self,
        task_id: TaskId,
        revision: i64,
    ) -> Result<Option<TaskPolicySnapshotRecord>, OlorError> {
        if revision <= 0 {
            return Err(
                OlorError::usage("snapshot revision must be a positive integer")
                    .with_detail("field", json!("revision")),
            );
        }
        load_policy_snapshot_conn(&self.conn, &self.db_path, task_id, Some(revision))
    }

    /// Capture a new immutable task policy revision and advance the task version.
    pub fn refresh_task_policy(
        &mut self,
        request: &TaskPolicyRefreshRequest,
    ) -> Result<TaskPolicyRefreshOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let reason = validate_reason(&request.reason)?;
        validate_policy_capture(&request.policy_snapshot)?;
        let bytes = serde_json::to_vec(&CanonicalRefreshTaskPolicyRequest {
            operation: REFRESH_TASK_POLICY_OPERATION,
            actor: &actor,
            task_id: request.task_id.to_string(),
            expected_version: request.expected_version.get(),
            reason: &reason,
            policy_snapshot: &request.policy_snapshot,
        })
        .map_err(|error| OlorError::internal(error.to_string()))?;
        let mutation = self.mutate_idempotent(
            REFRESH_TASK_POLICY_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let task = load_task(conn, db_path, request.task_id)?.ok_or_else(|| task_not_found(request.task_id))?;
                super::stage::require_editor(&actor, &task)?;
                require_expected_version(TaskId::ENTITY, task.id, request.expected_version, task.version)?;
                let status = helpers::load_task_closure(conn, db_path, task.id)?;
                execution::require_task_open(&task, &status)?;
                let open_claim: bool = conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM claims WHERE task_id=?1 AND ended_at_ms IS NULL)",
                    params![task.id.to_blob().to_vec()],
                    |row| row.get(0),
                ).map_err(|error| super::conn::sql_failure(db_path, "check task policy refresh claims", error))?;
                if open_claim {
                    return Err(OlorError::invalid_transition("task policy cannot be refreshed while a claim is open")
                        .with_detail("reason", json!("task_has_open_claims"))
                        .with_detail("task_id", json!(task.id.to_string())));
                }
                let previous: Option<(i64, String, String)> = conn.query_row(
                    "SELECT revision, config_digest, resolved_graph_json FROM task_policy_snapshots WHERE task_id=?1 ORDER BY revision DESC LIMIT 1",
                    params![task.id.to_blob().to_vec()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                ).optional().map_err(|error| super::conn::sql_failure(db_path, "read the previous policy snapshot", error))?;
                let (previous_revision, previous_digest, previous_graph) = match previous {
                    Some((revision, digest, graph)) => (Some(revision), Some(digest), Some(graph)),
                    None => (None, None, None),
                };
                let revision = previous_revision.unwrap_or(0).checked_add(1).ok_or_else(|| OlorError::storage("policy snapshot revision overflow"))?;
                let resolved_graph = refresh_resolved_graph(
                    conn, db_path, task.id, &request.policy_snapshot, previous_graph.as_deref(),
                )?;
                let snapshot = insert_policy_snapshot(
                    conn,
                    db_path,
                    task.id,
                    &request.policy_snapshot,
                    resolved_graph,
                    PolicySnapshotInsertContext {
                        revision,
                        previous_config_digest: previous_digest.as_deref(),
                        refresh_reason: Some(&reason),
                        now,
                        actor: &actor,
                    },
                )?;
                let task_version = next_version(task.version)?;
                set_task_version(conn, db_path, task.id, task_version)?;
                Ok(TaskPolicyRefreshOutcome {
                    task_id: task.id,
                    task_version,
                    previous_revision,
                    policy_snapshot: snapshot,
                    previous_config_digest: previous_digest,
                    captured_at_ms: now,
                    replayed: false,
                })
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = mutation;
        value.replayed = replayed;
        Ok(value)
    }

    /// Replace/update the editor set of one task (owner only).
    pub fn set_task_editors(
        &mut self,
        request: &SetTaskEditorsRequest,
    ) -> Result<TaskEditOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let add = validate_actors(&request.add)?;
        let remove = validate_actors(&request.remove)?;
        reject_ambiguous_role_change(&add, &remove)?;
        let request_bytes = canonical_set_editors_bytes(
            &actor,
            request.task_id,
            &add,
            &remove,
            request.expected_version,
        )?;

        let outcome = self.mutate_idempotent(
            SET_TASK_EDITORS_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, _now| {
                let current = load_task(conn, db_path, request.task_id)?
                    .ok_or_else(|| task_not_found(request.task_id))?;
                // Authorization before version: a non-owner learns nothing
                // about the current version.
                require_owner(&actor, &current)?;
                let status = helpers::load_task_closure(conn, db_path, current.id)?;
                execution::require_task_open(&current, &status)?;
                require_expected_version(
                    TaskId::ENTITY,
                    request.task_id,
                    request.expected_version,
                    current.version,
                )?;

                let stored: BTreeSet<String> = current.editors.iter().cloned().collect();
                let mut desired = stored.clone();
                for editor in &add {
                    // The owner is never stored as an editor: ownership already
                    // carries the right, and a stored entry could only drift.
                    if editor != &current.owner {
                        desired.insert(editor.clone());
                    }
                }
                for editor in &remove {
                    desired.remove(editor);
                }

                let updated: Vec<String> = desired.iter().cloned().collect();
                if updated == current.editors {
                    // Successful no-op: no version bump, no definition revision,
                    // but the receipt is still written.
                    return Ok(TaskEditOutcome {
                        task: current,
                        applied: false,
                        replayed: false,
                    });
                }

                let before: BTreeSet<&String> = stored.iter().collect();
                let after: BTreeSet<&String> = desired.iter().collect();
                for editor in after.difference(&before) {
                    insert_editor(conn, db_path, request.task_id, editor.as_str())?;
                }
                for editor in before.difference(&after) {
                    delete_editor(conn, db_path, request.task_id, editor.as_str())?;
                }

                let version = next_version(current.version)?;
                set_task_version(conn, db_path, request.task_id, version)?;
                Ok(TaskEditOutcome {
                    task: TaskRecord {
                        editors: updated,
                        version,
                        ..current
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

    /// Set or clear the explicit default approver of one task (owner only).
    ///
    /// Clearing is not "no approver": resolution falls back to the owner
    /// ([`roles::effective_approver`]), and nothing about acceptance exists yet.
    pub fn list_tasks(
        &self,
        filter: &ListTasksFilter,
        now: Timestamp,
    ) -> Result<TaskList, OlorError> {
        let limit = super::validate_page_limit(filter.limit)?;
        let cursor = filter
            .cursor
            .as_deref()
            .map(|value| super::decode_scoped_page_cursor(value, b't', filter.repository_id, 24))
            .transpose()?;
        self.read_snapshot(|db| {
            if filter.deferred_only {
                return list_deferred_task_page(
                    &db.conn,
                    &db.db_path,
                    filter,
                    cursor.as_deref(),
                    limit,
                    now,
                );
            }
            let mut conditions = Vec::new();
            let mut values = Vec::new();
            if let Some(work_item_id) = filter.work_item_id {
                conditions.push("t.work_item_id = ?");
                values.push(rusqlite::types::Value::Blob(work_item_id.to_blob().to_vec()));
            }
            if let Some(repository_id) = filter.repository_id {
                conditions.push("EXISTS (SELECT 1 FROM work_item_repositories r WHERE r.work_item_id = t.work_item_id AND r.repository_id = ?)");
                values.push(rusqlite::types::Value::Blob(repository_id.to_blob().to_vec()));
            }
            if let Some(owner) = &filter.owner {
                conditions.push("t.owner_actor = ?");
                values.push(rusqlite::types::Value::Text(owner.clone()));
            }
            match filter.status {
                TaskStatusFilter::All => {}
                TaskStatusFilter::Open => conditions.push("tc.task_id IS NULL"),
                TaskStatusFilter::Completed | TaskStatusFilter::Failed | TaskStatusFilter::Cancelled => {
                    conditions.push("tc.outcome = ?");
                    values.push(rusqlite::types::Value::Text(match filter.status {
                        TaskStatusFilter::Completed => "completed",
                        TaskStatusFilter::Failed => "failed",
                        TaskStatusFilter::Cancelled => "cancelled",
                        _ => unreachable!(),
                    }.to_owned()));
                }
            }
            if let Some(key) = &cursor {
                conditions.push("(t.created_at_ms, t.id) > (?, ?)");
                values.push(rusqlite::types::Value::Integer(i64::from_be_bytes(key[..8].try_into().expect("cursor timestamp"))));
                values.push(rusqlite::types::Value::Blob(key[8..].to_vec()));
            }
            values.push(rusqlite::types::Value::Integer(limit + 1));
            let where_clause = if conditions.is_empty() { String::new() } else { format!("WHERE {}", conditions.join(" AND ")) };
            let sql = format!("SELECT t.id, t.work_item_id, t.title, t.description, t.owner_actor, t.default_approver_actor, t.version, t.created_at_ms FROM tasks t LEFT JOIN task_closures tc ON tc.task_id = t.id {where_clause} ORDER BY t.created_at_ms, t.id LIMIT ?");
            let mut statement = db.conn.prepare(&sql)
                .map_err(|e| super::conn::sql_failure(&db.db_path, "prepare task page", e))?;
            let mut rows = statement.query(rusqlite::params_from_iter(values.iter()))
                .map_err(|e| super::conn::sql_failure(&db.db_path, "read task page", e))?;
            let mut tasks = Vec::new();
            while let Some(row) = rows.next().map_err(|e| super::conn::sql_failure(&db.db_path, "read task page", e))? {
                tasks.push(codec::task_record(row, Vec::new())?);
            }
            let has_more = tasks.len() > limit as usize;
            if has_more { tasks.pop(); }
            let next_cursor = if has_more {
                tasks.last().map(|task| {
                    let mut key = task.created_at_ms.unix_millis().to_be_bytes().to_vec();
                    key.extend_from_slice(&task.id.to_blob());
                    super::encode_scoped_page_cursor(b't', filter.repository_id, &key)
                })
            } else { None };
            let summaries = load_task_summaries_for_records(&db.conn, &db.db_path, tasks, now)?;
            Ok(TaskList {
                scope: ListScope::from_repository(filter.repository_id),
                repository_id: filter.repository_id,
                tasks: summaries,
                next_cursor,
                has_more,
                limit,
            })
        })
    }

    pub fn set_task_approver(
        &mut self,
        request: &SetTaskApproverRequest,
    ) -> Result<TaskEditOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let approver = request
            .approver
            .as_deref()
            .map(validate_actor)
            .transpose()?;
        let request_bytes = canonical_set_approver_bytes(
            &actor,
            request.task_id,
            approver.as_deref(),
            request.expected_version,
        )?;

        let outcome = self.mutate_idempotent(
            SET_TASK_APPROVER_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, _now| {
                let current = load_task(conn, db_path, request.task_id)?
                    .ok_or_else(|| task_not_found(request.task_id))?;
                require_owner(&actor, &current)?;
                let status = helpers::load_task_closure(conn, db_path, current.id)?;
                execution::require_task_open(&current, &status)?;
                require_expected_version(
                    TaskId::ENTITY,
                    request.task_id,
                    request.expected_version,
                    current.version,
                )?;

                if current.default_approver == approver {
                    return Ok(TaskEditOutcome {
                        task: current,
                        applied: false,
                        replayed: false,
                    });
                }

                let version = next_version(current.version)?;
                update_task_approver(conn, db_path, request.task_id, approver.as_deref(), version)?;
                Ok(TaskEditOutcome {
                    task: TaskRecord {
                        default_approver: approver,
                        version,
                        ..current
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

fn validate_policy_capture(capture: &TaskPolicySnapshotCapture) -> Result<(), OlorError> {
    let digest_valid = |value: &str| {
        value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    };
    if !digest_valid(&capture.config_digest) {
        return Err(
            OlorError::usage("policy snapshot config_digest must be lowercase SHA-256")
                .with_detail("field", json!("config_digest")),
        );
    }
    if capture.source_path.trim().is_empty() || capture.selected_template.trim().is_empty() {
        return Err(OlorError::usage(
            "policy snapshot source_path and selected_template must not be empty",
        )
        .with_detail("field", json!("policy_snapshot")));
    }
    if !capture.resolved_policy.is_object() {
        return Err(
            OlorError::usage("resolved policy snapshot must be a JSON object")
                .with_detail("field", json!("resolved_policy")),
        );
    }
    Ok(())
}

/// Decode the latest (`revision = None`) or one pinned policy snapshot.
pub(crate) fn load_policy_snapshot_conn(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
    revision: Option<i64>,
) -> Result<Option<TaskPolicySnapshotRecord>, OlorError> {
    let mut statement = conn
        .prepare(
            "SELECT id, task_id, revision, config_digest, previous_config_digest, source_path, \
             source_revision, selected_template, resolved_graph_json, resolved_policy_json, \
             captured_at_ms, captured_by_actor, captured_by_session, captured_by_harness, \
             refresh_reason FROM task_policy_snapshots WHERE task_id = ?1 \
             AND (?2 IS NULL OR revision = ?2) ORDER BY revision DESC LIMIT 1",
        )
        .map_err(|error| {
            super::conn::sql_failure(db_path, "prepare a policy snapshot read", error)
        })?;
    statement
        .query_row(
            params![task_id.to_blob().to_vec(), revision],
            policy_snapshot_row,
        )
        .optional()
        .map_err(|error| super::conn::sql_failure(db_path, "read a policy snapshot", error))
}

fn policy_snapshot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<TaskPolicySnapshotRecord> {
    let invalid = |message: &str| {
        rusqlite::Error::FromSqlConversionFailure(
            0,
            rusqlite::types::Type::Blob,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                message.to_owned(),
            )),
        )
    };
    let id: Vec<u8> = row.get(0)?;
    let task_id: Vec<u8> = row.get(1)?;
    let id = PolicySnapshotId::from_blob(&id).map_err(|_| invalid("invalid policy snapshot id"))?;
    let task_id = TaskId::from_blob(&task_id).map_err(|_| invalid("invalid task id"))?;
    let graph_text: String = row.get(8)?;
    let policy_text: String = row.get(9)?;
    let resolved_graph: serde_json::Value =
        serde_json::from_str(&graph_text).map_err(|_| invalid("invalid resolved graph JSON"))?;
    let resolved_policy: serde_json::Value =
        serde_json::from_str(&policy_text).map_err(|_| invalid("invalid resolved policy JSON"))?;
    let actor: String = row.get(11)?;
    let session: Option<String> = row.get(12)?;
    let harness: Option<String> = row.get(13)?;
    let captured_by = ActorMetadata::parse(actor, session, harness)
        .map_err(|_| invalid("invalid policy snapshot actor"))?;
    Ok(TaskPolicySnapshotRecord {
        id,
        task_id,
        revision: row.get(2)?,
        config_digest: row.get(3)?,
        previous_config_digest: row.get(4)?,
        source_path: row.get(5)?,
        source_revision: row.get(6)?,
        selected_template: row.get(7)?,
        resolved_graph,
        resolved_policy,
        captured_at_ms: Timestamp::from_unix_millis(row.get(10)?),
        captured_by,
        refresh_reason: row.get(14)?,
    })
}

struct PolicySnapshotInsertContext<'a> {
    revision: i64,
    previous_config_digest: Option<&'a str>,
    refresh_reason: Option<&'a str>,
    now: Timestamp,
    actor: &'a ActorMetadata,
}

fn insert_policy_snapshot(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
    capture: &TaskPolicySnapshotCapture,
    resolved_graph: serde_json::Value,
    context: PolicySnapshotInsertContext<'_>,
) -> Result<TaskPolicySnapshotSummary, OlorError> {
    validate_policy_capture(capture)?;
    if !resolved_graph.is_object() {
        return Err(
            OlorError::usage("resolved graph snapshot must be a JSON object")
                .with_detail("field", json!("resolved_graph")),
        );
    }
    let id = PolicySnapshotId::generate();
    let graph_json = serde_json::to_string(&resolved_graph)
        .map_err(|error| OlorError::internal(error.to_string()))?;
    let policy_json = serde_json::to_string(&capture.resolved_policy)
        .map_err(|error| OlorError::internal(error.to_string()))?;
    conn.execute(
        "INSERT INTO task_policy_snapshots (id, task_id, revision, config_digest, previous_config_digest, source_path, source_revision, selected_template, resolved_graph_json, resolved_policy_json, captured_at_ms, captured_by_actor, captured_by_session, captured_by_harness, refresh_reason) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            id.to_blob().to_vec(), task_id.to_blob().to_vec(), context.revision,
            capture.config_digest, context.previous_config_digest, capture.source_path,
            capture.source_revision, capture.selected_template, graph_json, policy_json,
            context.now.unix_millis(), context.actor.actor, context.actor.session,
            context.actor.harness, context.refresh_reason,
        ],
    ).map_err(|error| super::conn::sql_failure(db_path, "insert task policy snapshot", error))?;
    Ok(TaskPolicySnapshotSummary {
        id,
        revision: context.revision,
        config_digest: capture.config_digest.clone(),
        selected_template: capture.selected_template.clone(),
    })
}

fn refresh_resolved_graph(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
    capture: &TaskPolicySnapshotCapture,
    previous_graph_json: Option<&str>,
) -> Result<serde_json::Value, OlorError> {
    let graph: crate::models::StageGraphSpec =
        serde_json::from_value(capture.resolved_graph.clone()).map_err(|error| {
            OlorError::usage(format!("invalid policy snapshot graph: {error}"))
                .with_detail("field", json!("resolved_graph"))
        })?;
    super::graph::validate_stage_graph_spec(&graph)?;
    let existing = stages_of(conn, db_path, task_id)?;
    let old_mapping = previous_graph_json
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|value| value.get("stage_id_by_key").cloned())
        .and_then(|value| serde_json::from_value::<BTreeMap<String, StageId>>(value).ok())
        .unwrap_or_default();
    let existing_ids: BTreeSet<StageId> = existing.iter().map(|stage| stage.id).collect();
    let mut used = BTreeSet::new();
    let mut stage_id_by_key = std::collections::BTreeMap::new();
    for node in &graph.stages {
        let known = old_mapping
            .get(&node.key)
            .copied()
            .filter(|id| existing_ids.contains(id) && !used.contains(id));
        let matched = if let Some(id) = known {
            Some(id)
        } else {
            let mut matches = existing
                .iter()
                .filter(|stage| stage.title == node.title && !used.contains(&stage.id));
            let first = matches.next().map(|stage| stage.id);
            if matches.next().is_some() {
                None
            } else {
                first
            }
        };
        let Some(stage_id) = matched else {
            return Err(OlorError::conflict(
                "the selected workflow stages cannot be mapped unambiguously to this task",
            )
            .with_detail("reason", json!("template_graph_mismatch"))
            .with_detail("stage_key", json!(node.key)));
        };
        used.insert(stage_id);
        stage_id_by_key.insert(node.key.clone(), stage_id);
    }
    Ok(serde_json::json!({ "graph": graph, "stage_id_by_key": stage_id_by_key }))
}

fn canonical_create_task_bytes(
    actor: &ActorMetadata,
    work_item_id: WorkItemId,
    title: &str,
    description: Option<&str>,
    simple: bool,
    default_approver: Option<&str>,
    policy_snapshot: Option<&TaskPolicySnapshotCapture>,
) -> Result<Vec<u8>, OlorError> {
    let work_item_text = work_item_id.to_string();
    let canonical = CanonicalCreateTaskRequest {
        operation: CREATE_TASK_OPERATION,
        actor,
        work_item_id: &work_item_text,
        title,
        description,
        simple,
        default_approver,
        policy_snapshot,
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical task creation request could not be serialized: {error}"
        ))
    })
}

fn canonical_set_editors_bytes(
    actor: &ActorMetadata,
    task_id: TaskId,
    add: &[String],
    remove: &[String],
    expected_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let task_text = task_id.to_string();
    let canonical = CanonicalSetEditorsRequest {
        operation: SET_TASK_EDITORS_OPERATION,
        actor,
        task_id: &task_text,
        add: add.iter().map(String::as_str).collect(),
        remove: remove.iter().map(String::as_str).collect(),
        expected_version: expected_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical editor-set request could not be serialized: {error}"
        ))
    })
}

fn canonical_set_approver_bytes(
    actor: &ActorMetadata,
    task_id: TaskId,
    approver: Option<&str>,
    expected_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let task_text = task_id.to_string();
    let canonical = CanonicalSetApproverRequest {
        operation: SET_TASK_APPROVER_OPERATION,
        actor,
        task_id: &task_text,
        approver,
        expected_version: expected_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical approver-set request could not be serialized: {error}"
        ))
    })
}

/// Validate, sort and deduplicate an actor list; order and duplicates carry no
/// meaning, exactly like the repository ids of `work create`.
fn validate_actors(values: &[String]) -> Result<Vec<String>, OlorError> {
    let mut validated = Vec::with_capacity(values.len());
    for value in values {
        validated.push(validate_actor(value)?);
    }
    validated.sort();
    validated.dedup();
    Ok(validated)
}

/// One request may not both add and remove the same actor.
///
/// The frozen text did not settle which side would win, and either guess would
/// silently suppress an explicit intent. The parent approved rejecting it
/// instead; unaffected additions and removals in the same request still apply.
fn reject_ambiguous_role_change(add: &[String], remove: &[String]) -> Result<(), OlorError> {
    if let Some(actor) = add
        .iter()
        .find(|candidate| remove.binary_search(candidate).is_ok())
    {
        return Err(OlorError::usage(format!(
            "actor `{actor}` cannot be added and removed by one request"
        ))
        .with_detail("reason", json!("conflicting_role_change"))
        .with_detail("actor", json!(actor)));
    }
    Ok(())
}

fn list_deferred_task_page(
    conn: &Connection,
    db_path: &Path,
    filter: &ListTasksFilter,
    cursor: Option<&[u8]>,
    limit: i64,
    now: Timestamp,
) -> Result<TaskList, OlorError> {
    // A deferral row is only a *candidate*: expiry and the derived-stage
    // precedence decide whether the task is deferred now, and only the canonical
    // evaluator may answer that. So the SQL keeps a superset filter and the scan
    // continues until the page fills or the rows run out -- a short page is a
    // symptom of over-filtering, and an empty page with `has_more` would make a
    // caller stop early and lose work.
    let mut conditions = vec!["(EXISTS (SELECT 1 FROM task_deferrals d WHERE d.task_id = t.id) OR EXISTS (SELECT 1 FROM stage_deferrals sd JOIN stages s ON s.id = sd.stage_id WHERE s.task_id = t.id))".to_owned()];
    let mut values = Vec::new();
    if let Some(work_item_id) = filter.work_item_id {
        conditions.push("t.work_item_id = ?".to_owned());
        values.push(rusqlite::types::Value::Blob(
            work_item_id.to_blob().to_vec(),
        ));
    }
    if let Some(repository_id) = filter.repository_id {
        conditions.push("EXISTS (SELECT 1 FROM work_item_repositories r WHERE r.work_item_id = t.work_item_id AND r.repository_id = ?)".to_owned());
        values.push(rusqlite::types::Value::Blob(
            repository_id.to_blob().to_vec(),
        ));
    }
    if let Some(owner) = &filter.owner {
        conditions.push("t.owner_actor = ?".to_owned());
        values.push(rusqlite::types::Value::Text(owner.clone()));
    }
    match filter.status {
        TaskStatusFilter::All => {}
        TaskStatusFilter::Open => conditions.push("tc.task_id IS NULL".to_owned()),
        TaskStatusFilter::Completed | TaskStatusFilter::Failed | TaskStatusFilter::Cancelled => {
            conditions.push("tc.outcome = ?".to_owned());
            values.push(rusqlite::types::Value::Text(
                match filter.status {
                    TaskStatusFilter::Completed => "completed",
                    TaskStatusFilter::Failed => "failed",
                    TaskStatusFilter::Cancelled => "cancelled",
                    _ => unreachable!(),
                }
                .to_owned(),
            ));
        }
    }
    let mut selected = Vec::new();
    let mut cursor_key = cursor.map(ToOwned::to_owned);
    let mut more;
    loop {
        let wanted = limit as usize - selected.len();
        let mut batch_conditions = conditions.clone();
        let mut batch_values = values.clone();
        if let Some(key) = &cursor_key {
            batch_conditions.push("(t.created_at_ms, t.id) > (?, ?)".to_owned());
            batch_values.push(rusqlite::types::Value::Integer(i64::from_be_bytes(
                key[..8].try_into().expect("cursor timestamp"),
            )));
            batch_values.push(rusqlite::types::Value::Blob(key[8..].to_vec()));
        }
        batch_values.push(rusqlite::types::Value::Integer((wanted + 1) as i64));
        let where_clause = format!("WHERE {}", batch_conditions.join(" AND "));
        let sql = format!(
            "SELECT t.id, t.work_item_id, t.title, t.description, t.owner_actor, t.default_approver_actor, t.version, t.created_at_ms FROM tasks t LEFT JOIN task_closures tc ON tc.task_id = t.id {where_clause} ORDER BY t.created_at_ms, t.id LIMIT ?"
        );
        let mut statement = conn
            .prepare(&sql)
            .map_err(|e| super::conn::sql_failure(db_path, "prepare deferred task page", e))?;
        let mut rows = statement
            .query(rusqlite::params_from_iter(batch_values.iter()))
            .map_err(|e| super::conn::sql_failure(db_path, "read deferred task page", e))?;
        let mut candidates = Vec::new();
        while let Some(row) = rows
            .next()
            .map_err(|e| super::conn::sql_failure(db_path, "read deferred task page", e))?
        {
            candidates.push(codec::task_record(row, Vec::new())?);
        }
        let batch_has_more = candidates.len() > wanted;
        if batch_has_more {
            candidates.pop();
        }
        if candidates.is_empty() {
            more = false;
            break;
        }
        let batch_len = candidates.len();
        // Hydrate the whole candidate batch in one call: one statement per
        // relation for up to MAX_PAGE_LIMIT rows, instead of one full hydration
        // per candidate. Rows past a full page are simply re-read next time.
        let summaries = load_task_summaries_for_records(conn, db_path, candidates, now)?;
        if summaries.len() != batch_len {
            return Err(OlorError::internal(
                "deferred task batch was not hydrated completely",
            ));
        }
        let mut consumed = 0usize;
        for summary in summaries {
            let mut key = summary
                .task
                .created_at_ms
                .unix_millis()
                .to_be_bytes()
                .to_vec();
            key.extend_from_slice(&summary.task.id.to_blob());
            cursor_key = Some(key);
            consumed += 1;
            if summary.deferral.is_some() || summary.stage_counts.deferred > 0 {
                selected.push(summary);
                if selected.len() == limit as usize {
                    break;
                }
            }
        }
        // Rows remain whenever this batch was only partly consumed or SQL had
        // more candidates behind it; the next page resumes after the last row
        // actually evaluated, so nothing is skipped.
        more = consumed < batch_len || batch_has_more;
        if selected.len() == limit as usize || !more {
            break;
        }
    }
    let has_more = more;
    let next_cursor = if has_more {
        cursor_key.map(|key| super::encode_scoped_page_cursor(b't', filter.repository_id, &key))
    } else {
        None
    };
    Ok(TaskList {
        scope: ListScope::from_repository(filter.repository_id),
        repository_id: filter.repository_id,
        tasks: selected,
        next_cursor,
        has_more,
        limit,
    })
}

fn load_task_summaries_for_records(
    conn: &Connection,
    db_path: &Path,
    mut tasks: Vec<TaskRecord>,
    now: Timestamp,
) -> Result<Vec<TaskSummary>, OlorError> {
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    let marks = std::iter::repeat_n("?", tasks.len())
        .collect::<Vec<_>>()
        .join(",");
    let values = tasks
        .iter()
        .map(|task| rusqlite::types::Value::Blob(task.id.to_blob().to_vec()))
        .collect::<Vec<_>>();
    let mut statement = conn.prepare(&format!(
        "SELECT task_id, actor FROM task_editors WHERE task_id IN ({marks}) ORDER BY task_id, actor"
    )).map_err(|e| super::conn::sql_failure(db_path, "prepare task editors", e))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(values.iter()))
        .map_err(|e| super::conn::sql_failure(db_path, "read task editors", e))?;
    let mut editors: HashMap<TaskId, Vec<String>> = HashMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| super::conn::sql_failure(db_path, "read task editors", e))?
    {
        editors
            .entry(codec::task_id(row, "task_editors", "task_id")?)
            .or_default()
            .push(codec::text(row, "task_editors", "actor")?);
    }
    for task in &mut tasks {
        task.editors = editors.remove(&task.id).unwrap_or_default();
    }
    let batch = load_task_summary_data(conn, db_path, &tasks, now)?;
    let mut summaries = Vec::with_capacity(tasks.len());
    for task in tasks {
        let stages = batch.stages.get(&task.id).cloned().unwrap_or_default();
        let dependencies = batch
            .dependencies
            .get(&task.id)
            .cloned()
            .unwrap_or_default();
        let status = batch
            .statuses
            .get(&task.id)
            .cloned()
            .unwrap_or(TaskStatus::Open);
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
        let (_, states) = crate::execution::evaluate_task_eligibility(
            &status,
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
        let mut counts = WorkflowStageCounts::default();
        let mut required_total = 0;
        let mut required_accepted = 0;
        for (stage, state) in stages.iter().zip(&states) {
            if supersessions.contains_key(&stage.id) {
                continue;
            }
            if stage.required {
                required_total += 1;
                if state.state == StageExecutionState::Accepted {
                    required_accepted += 1;
                }
            }
            match state.state {
                StageExecutionState::Eligible => counts.eligible += 1,
                StageExecutionState::Claimed => counts.claimed += 1,
                StageExecutionState::Stale => counts.stale += 1,
                StageExecutionState::Submitted => counts.submitted += 1,
                StageExecutionState::ExternallyBlocked => counts.externally_blocked += 1,
                StageExecutionState::Deferred => counts.deferred += 1,
                StageExecutionState::BlockedByDependencies => counts.blocked_by_dependencies += 1,
                StageExecutionState::Accepted => counts.accepted += 1,
                _ => {}
            }
        }
        let deferral = if status.is_open() {
            task_deferral.filter(|d| d.is_active_at(now))
        } else {
            None
        };
        counts.externally_blocked_unclassified = stages
            .iter()
            .zip(&states)
            .filter(|(stage, state)| {
                state.state == StageExecutionState::ExternallyBlocked
                    && attempts
                        .get(&stage.id)
                        .and_then(|items| items.iter().max_by_key(|attempt| attempt.attempt_number))
                        .is_none_or(|attempt| attempt.blocker.is_none())
            })
            .count() as i64;
        summaries.push(TaskSummary {
            task,
            status,
            deferral,
            required_accepted,
            required_total,
            stage_counts: counts,
        });
    }
    Ok(summaries)
}

pub(super) fn load_task_summaries_by_work_items(
    conn: &Connection,
    db_path: &Path,
    work_item_ids: Option<&[WorkItemId]>,
    now: Timestamp,
) -> Result<HashMap<WorkItemId, (Vec<TaskSummary>, i64)>, OlorError> {
    let mut grouped: HashMap<WorkItemId, (Vec<TaskSummary>, i64)> = HashMap::new();
    if work_item_ids.is_some_and(|ids| ids.is_empty()) {
        return Ok(grouped);
    }
    let (filter, values) = if let Some(ids) = work_item_ids {
        let marks = std::iter::repeat_n("?", ids.len())
            .collect::<Vec<_>>()
            .join(",");
        (
            format!("work_item_id IN ({marks})"),
            ids.iter()
                .map(|id| rusqlite::types::Value::Blob(id.to_blob().to_vec()))
                .collect::<Vec<_>>(),
        )
    } else {
        ("1".to_owned(), Vec::new())
    };
    let mut count_statement = conn
        .prepare(&format!(
            "SELECT work_item_id, COUNT(*) FROM tasks WHERE {filter} GROUP BY work_item_id"
        ))
        .map_err(|e| super::conn::sql_failure(db_path, "prepare task summary counts", e))?;
    let mut count_rows = count_statement
        .query(rusqlite::params_from_iter(values.iter()))
        .map_err(|e| super::conn::sql_failure(db_path, "read task summary counts", e))?;
    while let Some(row) = count_rows
        .next()
        .map_err(|e| super::conn::sql_failure(db_path, "read task summary counts", e))?
    {
        grouped.insert(
            codec::work_item_id(row, "tasks", "work_item_id")?,
            (
                Vec::new(),
                row.get(1).map_err(|e| {
                    super::conn::sql_failure(db_path, "read task summary counts", e)
                })?,
            ),
        );
    }

    let mut page_values = values.clone();
    page_values.push(rusqlite::types::Value::Integer(super::MAX_PAGE_LIMIT));
    let sql = format!(
        "WITH ranked AS (SELECT id, work_item_id, title, description, owner_actor, default_approver_actor, version, created_at_ms, ROW_NUMBER() OVER (PARTITION BY work_item_id ORDER BY created_at_ms, id) AS page_row FROM tasks WHERE {filter}) SELECT id, work_item_id, title, description, owner_actor, default_approver_actor, version, created_at_ms FROM ranked WHERE page_row <= ? ORDER BY work_item_id, created_at_ms, id"
    );
    let mut statement = conn
        .prepare(&sql)
        .map_err(|e| super::conn::sql_failure(db_path, "prepare task summaries", e))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(page_values.iter()))
        .map_err(|e| super::conn::sql_failure(db_path, "read task summaries", e))?;
    let mut tasks = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| super::conn::sql_failure(db_path, "read task summaries", e))?
    {
        tasks.push(codec::task_record(row, Vec::new())?);
    }
    if !tasks.is_empty() {
        let mut editors: HashMap<TaskId, Vec<String>> = HashMap::new();
        for chunk in tasks.chunks(super::MAX_PAGE_LIMIT as usize) {
            let marks = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(",");
            let sql = format!(
                "SELECT task_id, actor FROM task_editors WHERE task_id IN ({marks}) ORDER BY task_id, actor"
            );
            let ids = chunk
                .iter()
                .map(|task| rusqlite::types::Value::Blob(task.id.to_blob().to_vec()))
                .collect::<Vec<_>>();
            let mut statement = conn
                .prepare(&sql)
                .map_err(|e| super::conn::sql_failure(db_path, "prepare task editors", e))?;
            let mut rows = statement
                .query(rusqlite::params_from_iter(ids.iter()))
                .map_err(|e| super::conn::sql_failure(db_path, "read task editors", e))?;
            while let Some(row) = rows
                .next()
                .map_err(|e| super::conn::sql_failure(db_path, "read task editors", e))?
            {
                editors
                    .entry(codec::task_id(row, "task_editors", "task_id")?)
                    .or_default()
                    .push(codec::text(row, "task_editors", "actor")?);
            }
        }
        for task in &mut tasks {
            task.editors = editors.remove(&task.id).unwrap_or_default();
        }
    }
    if tasks.is_empty() {
        return Ok(grouped);
    }
    let batch = load_task_summary_data(conn, db_path, &tasks, now)?;
    for task in tasks {
        let stages = batch.stages.get(&task.id).cloned().unwrap_or_default();
        let dependencies = batch
            .dependencies
            .get(&task.id)
            .cloned()
            .unwrap_or_default();
        let status = batch
            .statuses
            .get(&task.id)
            .cloned()
            .unwrap_or(TaskStatus::Open);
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
        let (_, states) = crate::execution::evaluate_task_eligibility(
            &status,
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
        let mut counts = WorkflowStageCounts::default();
        let mut required_total = 0;
        let mut required_accepted = 0;
        for (stage, state) in stages.iter().zip(&states) {
            if supersessions.contains_key(&stage.id) {
                continue;
            }
            if stage.required {
                required_total += 1;
                if state.state == StageExecutionState::Accepted {
                    required_accepted += 1;
                }
            }
            match state.state {
                StageExecutionState::Eligible => counts.eligible += 1,
                StageExecutionState::Claimed => counts.claimed += 1,
                StageExecutionState::Stale => counts.stale += 1,
                StageExecutionState::Submitted => counts.submitted += 1,
                StageExecutionState::ExternallyBlocked => counts.externally_blocked += 1,
                StageExecutionState::Deferred => counts.deferred += 1,
                StageExecutionState::BlockedByDependencies => counts.blocked_by_dependencies += 1,
                StageExecutionState::Accepted => counts.accepted += 1,
                _ => {}
            }
        }
        let deferral = if status.is_open() {
            task_deferral.filter(|d| d.is_active_at(now))
        } else {
            None
        };
        counts.externally_blocked_unclassified = stages
            .iter()
            .zip(&states)
            .filter(|(stage, state)| {
                state.state == StageExecutionState::ExternallyBlocked
                    && attempts
                        .get(&stage.id)
                        .and_then(|items| items.iter().max_by_key(|attempt| attempt.attempt_number))
                        .is_none_or(|attempt| attempt.blocker.is_none())
            })
            .count() as i64;
        grouped
            .entry(task.work_item_id)
            .or_insert_with(|| (Vec::new(), 0))
            .0
            .push(TaskSummary {
                task,
                status,
                deferral,
                required_accepted,
                required_total,
                stage_counts: counts,
            });
    }
    for (summaries, _) in grouped.values_mut() {
        summaries.sort_by_key(|summary| (summary.task.created_at_ms, summary.task.id));
    }
    Ok(grouped)
}

pub(super) struct TaskSummaryData {
    pub(super) stages: HashMap<TaskId, Vec<StageRecord>>,
    pub(super) dependencies: HashMap<TaskId, Vec<StageDependency>>,
    pub(super) statuses: HashMap<TaskId, TaskStatus>,
    pub(super) assignments: HashMap<TaskId, HashMap<StageId, String>>,
    pub(super) supersessions: HashMap<TaskId, HashMap<StageId, StageId>>,
    pub(super) open_claims: HashMap<TaskId, HashMap<StageId, crate::models::ClaimRecord>>,
    pub(super) attempts: HashMap<TaskId, HashMap<StageId, Vec<crate::models::AttemptRecord>>>,
    pub(super) task_deferrals: HashMap<TaskId, crate::models::DeferralRecord>,
    pub(super) stage_deferrals: HashMap<TaskId, HashMap<StageId, crate::models::DeferralRecord>>,
}

fn batch_rows<T>(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    task_ids: &[TaskId],
    context: &str,
    decode: impl Fn(&rusqlite::Row<'_>) -> Result<T, OlorError>,
) -> Result<Vec<T>, OlorError> {
    let values = task_ids
        .iter()
        .map(|id| rusqlite::types::Value::Blob(id.to_blob().to_vec()))
        .collect::<Vec<_>>();
    let mut statement = conn
        .prepare(sql)
        .map_err(|e| super::conn::sql_failure(db_path, context, e))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(values.iter()))
        .map_err(|e| super::conn::sql_failure(db_path, context, e))?;
    let mut result = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|e| super::conn::sql_failure(db_path, context, e))?
    {
        result.push(decode(row)?);
    }
    Ok(result)
}

pub(super) fn load_task_summary_data(
    conn: &Connection,
    db_path: &Path,
    tasks: &[TaskRecord],
    now: Timestamp,
) -> Result<TaskSummaryData, OlorError> {
    let mut data = TaskSummaryData {
        stages: HashMap::new(),
        dependencies: HashMap::new(),
        statuses: HashMap::new(),
        assignments: HashMap::new(),
        supersessions: HashMap::new(),
        open_claims: HashMap::new(),
        attempts: HashMap::new(),
        task_deferrals: HashMap::new(),
        stage_deferrals: HashMap::new(),
    };
    for chunk in tasks.chunks(super::MAX_PAGE_LIMIT as usize) {
        let chunk_data = load_task_summary_data_chunk(conn, db_path, chunk, now)?;
        data.stages.extend(chunk_data.stages);
        data.dependencies.extend(chunk_data.dependencies);
        data.statuses.extend(chunk_data.statuses);
        data.assignments.extend(chunk_data.assignments);
        data.supersessions.extend(chunk_data.supersessions);
        data.open_claims.extend(chunk_data.open_claims);
        data.attempts.extend(chunk_data.attempts);
        data.task_deferrals.extend(chunk_data.task_deferrals);
        data.stage_deferrals.extend(chunk_data.stage_deferrals);
    }
    Ok(data)
}

fn load_task_summary_data_chunk(
    conn: &Connection,
    db_path: &Path,
    tasks: &[TaskRecord],
    now: Timestamp,
) -> Result<TaskSummaryData, OlorError> {
    if tasks.is_empty() {
        return Ok(TaskSummaryData {
            stages: HashMap::new(),
            dependencies: HashMap::new(),
            statuses: HashMap::new(),
            assignments: HashMap::new(),
            supersessions: HashMap::new(),
            open_claims: HashMap::new(),
            attempts: HashMap::new(),
            task_deferrals: HashMap::new(),
            stage_deferrals: HashMap::new(),
        });
    }
    let ids = tasks.iter().map(|task| task.id).collect::<Vec<_>>();
    let marks = std::iter::repeat_n("?", ids.len())
        .collect::<Vec<_>>()
        .join(",");
    let mut data = TaskSummaryData {
        stages: HashMap::new(),
        dependencies: HashMap::new(),
        statuses: HashMap::new(),
        assignments: HashMap::new(),
        supersessions: HashMap::new(),
        open_claims: HashMap::new(),
        attempts: HashMap::new(),
        task_deferrals: HashMap::new(),
        stage_deferrals: HashMap::new(),
    };
    let stages = batch_rows(
        conn,
        db_path,
        &format!(
            "SELECT id, task_id, title, description, required, approver_actor, definition_revision, version, created_at_ms FROM stages WHERE task_id IN ({marks}) ORDER BY task_id, created_at_ms, id"
        ),
        &ids,
        "read task summary stages",
        codec::stage_record,
    )?;
    let task_of_stage = stages
        .iter()
        .map(|stage| (stage.id, stage.task_id))
        .collect::<HashMap<_, _>>();
    for stage in stages {
        data.stages.entry(stage.task_id).or_default().push(stage);
    }
    for edge in batch_rows(
        conn,
        db_path,
        &format!(
            "SELECT stage_id, depends_on_stage_id, created_at_ms FROM stage_dependencies WHERE task_id IN ({marks}) ORDER BY stage_id, depends_on_stage_id"
        ),
        &ids,
        "read task summary dependencies",
        codec::stage_dependency_record,
    )? {
        if let Some(task_id) = task_of_stage.get(&edge.stage_id) {
            data.dependencies.entry(*task_id).or_default().push(edge);
        }
    }
    for (task_id, status) in batch_rows(
        conn,
        db_path,
        &format!(
            "SELECT outcome, reason, closed_at_ms, closed_by_actor, closed_by_session, closed_by_harness, task_id FROM task_closures WHERE task_id IN ({marks})"
        ),
        &ids,
        "read task summary closures",
        |row| {
            Ok((
                codec::task_id(row, "task_closures", "task_id")?,
                codec::task_closure_record(row)?,
            ))
        },
    )? {
        data.statuses.insert(task_id, status);
    }
    for (task_id, stage_id, actor) in batch_rows(
        conn,
        db_path,
        &format!(
            "SELECT task_id, stage_id, assignee_actor FROM stage_assignments WHERE task_id IN ({marks}) ORDER BY task_id, stage_id"
        ),
        &ids,
        "read task summary assignments",
        |row| {
            Ok((
                codec::task_id(row, "stage_assignments", "task_id")?,
                codec::stage_id(row, "stage_assignments", "stage_id")?,
                codec::required_text(row, "stage_assignments", "assignee_actor")?,
            ))
        },
    )? {
        data.assignments
            .entry(task_id)
            .or_default()
            .insert(stage_id, actor);
    }
    for (task_id, stage_id, superseding) in batch_rows(
        conn,
        db_path,
        &format!(
            "SELECT task_id, superseded_stage_id, superseding_stage_id FROM stage_supersessions WHERE task_id IN ({marks}) ORDER BY task_id, superseded_stage_id"
        ),
        &ids,
        "read task summary supersessions",
        |row| {
            Ok((
                codec::task_id(row, "stage_supersessions", "task_id")?,
                codec::stage_id(row, "stage_supersessions", "superseded_stage_id")?,
                codec::stage_id(row, "stage_supersessions", "superseding_stage_id")?,
            ))
        },
    )? {
        data.supersessions
            .entry(task_id)
            .or_default()
            .insert(stage_id, superseding);
    }
    let claim_sql = format!(
        "SELECT id, task_id, stage_id, attempt_id, generation, holder_actor, holder_session, holder_harness, lease_ms, acquired_at_ms, renewed_at_ms, expires_at_ms, ended_at_ms, end_reason, ended_by_actor, ended_by_session, ended_by_harness FROM claims WHERE task_id IN ({marks}) AND ended_at_ms IS NULL ORDER BY task_id, stage_id"
    );
    for claim in batch_rows(
        conn,
        db_path,
        &claim_sql,
        &ids,
        "read task summary claims",
        |row| codec::claim_record(row, now),
    )? {
        data.open_claims
            .entry(claim.task_id)
            .or_default()
            .insert(claim.stage_id, claim);
    }
    let attempts_sql = format!(
        "SELECT id, task_id, stage_id, attempt_number, claim_id, generation, executor_actor, executor_session, executor_harness, definition_revision, definition_title, definition_description, definition_required, started_at_ms, lifecycle, interruption_reason, interruption_note, interrupted_at_ms, interrupted_by_actor, interrupted_by_session, interrupted_by_harness, execution_outcome, outcome_reason, submitted_at_ms, review_state, review_reason, reviewed_at_ms, reviewed_by_actor, reviewed_by_session, reviewed_by_harness FROM attempts WHERE task_id IN ({marks}) ORDER BY task_id, stage_id, attempt_number"
    );
    let mut attempts = Vec::new();
    for attempt in batch_rows(
        conn,
        db_path,
        &attempts_sql,
        &ids,
        "read task summary attempts",
        codec::attempt_record,
    )? {
        attempts.push(attempt);
    }
    super::execution::enrich_attempts(conn, db_path, &mut attempts)?;
    for attempt in attempts {
        data.attempts
            .entry(attempt.task_id)
            .or_default()
            .entry(attempt.stage_id)
            .or_default()
            .push(attempt);
    }
    for (task_id, deferral) in batch_rows(
        conn,
        db_path,
        &format!(
            "SELECT reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness, task_id FROM task_deferrals WHERE task_id IN ({marks})"
        ),
        &ids,
        "read task summary deferrals",
        |row| {
            Ok((
                codec::task_id(row, "task_deferrals", "task_id")?,
                codec::deferral_record(row, "task_deferrals")?,
            ))
        },
    )? {
        data.task_deferrals.insert(task_id, deferral);
    }
    for (stage_id, deferral) in batch_rows(
        conn,
        db_path,
        &format!(
            "SELECT reason, until_ms, deferred_at_ms, deferred_by_actor, deferred_by_session, deferred_by_harness, stage_id FROM stage_deferrals WHERE task_id IN ({marks}) ORDER BY stage_id"
        ),
        &ids,
        "read task summary stage deferrals",
        |row| {
            Ok((
                codec::stage_id(row, "stage_deferrals", "stage_id")?,
                codec::deferral_record(row, "stage_deferrals")?,
            ))
        },
    )? {
        if let Some(task_id) = task_of_stage.get(&stage_id) {
            data.stage_deferrals
                .entry(*task_id)
                .or_default()
                .insert(stage_id, deferral);
        }
    }
    Ok(data)
}

fn task_not_found(task: TaskId) -> OlorError {
    OlorError::not_found(TaskId::ENTITY, task)
}

/// Authorization step of every role mutation: owner only.
fn require_owner(actor: &ActorMetadata, task: &TaskRecord) -> Result<(), OlorError> {
    let role = roles::task_role(&actor.actor, &task.owner, &task.editors);
    if roles::may_manage_roles(role) {
        return Ok(());
    }
    Err(
        OlorError::invalid_transition("only the task owner may change editors or the approver")
            .with_detail("reason", json!(roles::REASON_ACTOR_NOT_OWNER))
            .with_detail("task_id", json!(task.id.to_string())),
    )
}

/// Optimistic-concurrency check shared by the Phase 2 mutation slices.
///
/// The current version is re-read inside the write transaction; the caller's
/// `expected_*` value is intent, never authority.
pub(super) fn require_expected_version(
    entity: &str,
    id: impl std::fmt::Display,
    expected: Version,
    current: Version,
) -> Result<(), OlorError> {
    if expected == current {
        return Ok(());
    }
    Err(
        OlorError::conflict("the expected version is not the current one; reload and retry")
            .with_detail("reason", json!("stale_version"))
            .with_detail("entity", json!(entity))
            .with_detail("id", json!(id.to_string()))
            .with_detail("expected_version", json!(expected.get()))
            .with_detail("current_version", json!(current.get())),
    )
}

pub(super) fn next_version(version: Version) -> Result<Version, OlorError> {
    version
        .checked_next()
        .map_err(|error| OlorError::internal(format!("task version cannot advance: {error}")))
}

/// Load a task with its editor list; `None` when the id is unknown.
pub(super) fn load_task(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
) -> Result<Option<TaskRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_TASK_BY_ID)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare a task lookup", error))?;
    let mut rows = statement
        .query(params![task.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read a task by id", error))?;
    let row = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read a task by id", error))?;
    let Some(row) = row else {
        return Ok(None);
    };
    let editors = editors_of(conn, db_path, task)?;
    Ok(Some(codec::task_record(row, editors)?))
}

/// Stored editor list, ascending byte order.
pub(super) fn editors_of(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
) -> Result<Vec<String>, OlorError> {
    let mut statement = conn
        .prepare(SQL_EDITORS_OF)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare an editor listing", error))?;
    let mut rows = statement
        .query(params![task.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read the editors of a task", error))?;
    let mut editors = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read the editors of a task", error))?
    {
        editors.push(codec::text(row, "task_editors", "actor")?);
    }
    Ok(editors)
}

/// Stages of one task, ordered by creation time then id.
pub(super) fn stages_of(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
) -> Result<Vec<StageRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_STAGES_OF)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare a stage listing", error))?;
    let mut rows = statement
        .query(params![task.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read the stages of a task", error))?;
    let mut stages = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read the stages of a task", error))?
    {
        stages.push(codec::stage_record(row)?);
    }
    Ok(stages)
}

/// Edges of one task, ordered by both canonical stage ids.
pub(super) fn dependencies_of(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
) -> Result<Vec<StageDependency>, OlorError> {
    let mut statement = conn.prepare(SQL_DEPENDENCIES_OF).map_err(|error| {
        super::conn::sql_failure(db_path, "prepare a dependency listing", error)
    })?;
    let mut rows = statement
        .query(params![task.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read the edges of a task", error))?;
    let mut dependencies = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read the edges of a task", error))?
    {
        dependencies.push(codec::stage_dependency_record(row)?);
    }
    Ok(dependencies)
}

pub(super) fn insert_task(
    conn: &Connection,
    db_path: &Path,
    record: &TaskRecord,
    actor: &ActorMetadata,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_TASK,
        params![
            record.id.to_blob().to_vec(),
            record.work_item_id.to_blob().to_vec(),
            record.title,
            record.description,
            record.owner,
            record.default_approver,
            record.version.to_db(),
            record.created_at_ms.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "insert a task", error))
}

fn insert_editor(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    editor: &str,
) -> Result<(), OlorError> {
    conn.execute(SQL_INSERT_EDITOR, params![task.to_blob().to_vec(), editor])
        .map(|_| ())
        .map_err(|error| super::conn::sql_failure(db_path, "insert a task editor", error))
}

fn delete_editor(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    editor: &str,
) -> Result<(), OlorError> {
    conn.execute(SQL_DELETE_EDITOR, params![task.to_blob().to_vec(), editor])
        .map(|_| ())
        .map_err(|error| super::conn::sql_failure(db_path, "delete a task editor", error))
}

pub(super) fn set_task_version(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    version: Version,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_UPDATE_TASK_VERSION,
        params![version.to_db(), task.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "advance a task version", error))
}

fn update_task_approver(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    approver: Option<&str>,
    version: Version,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_UPDATE_TASK_APPROVER,
        params![approver, version.to_db(), task.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "set a task approver", error))
}

#[cfg(test)]
mod summary_chunk_tests {
    use super::*;
    use crate::time::Timestamp;

    #[test]
    fn task_summary_data_accepts_more_than_one_chunk_of_task_ids() {
        let root = std::env::temp_dir().join(format!(
            "olorin-task-summary-chunks-{}-{}",
            std::process::id(),
            Timestamp::now().expect("clock").unix_millis()
        ));
        std::fs::create_dir_all(&root).expect("test directory");
        let path = root.join("db.sqlite3");
        let db = Database::open_read_write(&path).expect("database opens");
        let now = Timestamp::now().expect("clock");
        let work_item_id = WorkItemId::generate();
        let tasks = (0..33_000)
            .map(|index| TaskRecord {
                id: TaskId::generate(),
                work_item_id,
                title: format!("Task {index}"),
                description: None,
                owner: "test".to_owned(),
                default_approver: None,
                editors: Vec::new(),
                version: Version::INITIAL,
                created_at_ms: now,
            })
            .collect::<Vec<_>>();
        let data = load_task_summary_data(&db.conn, &db.db_path, &tasks, now)
            .expect("summary query handles ids across chunk boundary");
        assert!(data.stages.is_empty());
        drop(db);
        std::fs::remove_dir_all(root).expect("remove test directory");
    }
}
