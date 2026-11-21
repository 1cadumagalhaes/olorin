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

use std::collections::BTreeSet;
use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::execution as helpers;
use super::{Database, Mutation, codec};
use crate::error::OlorError;
use crate::execution;
use crate::idempotency::IdempotencyKey;
use crate::ids::{TaskId, WorkItemId};
use crate::models::{
    ActorMetadata, CreateTaskOutcome, CreateTaskRequest, SetTaskApproverRequest,
    SetTaskEditorsRequest, StageDependency, StageRecord, TaskDetail, TaskEditOutcome, TaskRecord,
    validate_actor, validate_description, validate_title,
};
use crate::roles;
use crate::time::Timestamp;
use crate::version::Version;

/// Frozen operation ids stored with each receipt.
pub(crate) const CREATE_TASK_OPERATION: &str = "task.create";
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
}

fn is_false(value: &bool) -> bool {
    !*value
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
        let request_bytes = canonical_create_task_bytes(
            &actor,
            request.work_item_id,
            &title,
            description.as_deref(),
            request.simple,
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
                    default_approver: None,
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

                Ok(CreateTaskOutcome {
                    task,
                    stages,
                    initial_claim: None,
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
        self.read_snapshot(|db| {
            let now = Timestamp::now()?;
            let Some(record) = load_task(&db.conn, &db.db_path, task)? else {
                return Err(task_not_found(task));
            };
            let stages = stages_of(&db.conn, &db.db_path, task)?;
            let dependencies = dependencies_of(&db.conn, &db.db_path, task)?;
            let status = helpers::load_task_closure(&db.conn, &db.db_path, task)?;
            let assignments = helpers::load_task_assignments(&db.conn, &db.db_path, task)?;
            let supersessions = helpers::load_task_supersessions(&db.conn, &db.db_path, task)?;
            let open_claims = helpers::load_open_claims_for_task(&db.conn, &db.db_path, task, now)?;
            let attempts_by_stage = helpers::load_task_attempts(&db.conn, &db.db_path, task)?;
            let (eligible_stage_ids, stage_states) = crate::execution::evaluate_task_eligibility(
                &status,
                &stages,
                &dependencies,
                &assignments,
                &supersessions,
                &open_claims,
                &attempts_by_stage,
            );
            Ok(TaskDetail {
                task: record,
                stages,
                dependencies,
                status,
                eligible_stage_ids,
                stage_states,
            })
        })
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

fn canonical_create_task_bytes(
    actor: &ActorMetadata,
    work_item_id: WorkItemId,
    title: &str,
    description: Option<&str>,
    simple: bool,
) -> Result<Vec<u8>, OlorError> {
    let work_item_text = work_item_id.to_string();
    let canonical = CanonicalCreateTaskRequest {
        operation: CREATE_TASK_OPERATION,
        actor,
        work_item_id: &work_item_text,
        title,
        description,
        simple,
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
