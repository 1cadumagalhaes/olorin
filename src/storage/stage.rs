//! Stages — **OWNER: stage slice (Phase 2 microcommit 3)**.
//!
//! Schema v2 tables `stages` and — read-only here — `stage_dependencies`
//! (`docs/phase-2-contract.md` §3, §8, §10, §11, §12). Every row is written
//! inside the shared idempotent mutation runner; every multi-row read runs in
//! one snapshot owned by [`super::Database`]. This module contains SQL and
//! decoding only: no CLI text, no authorization policy of its own (that is
//! [`crate::roles`]) and no output.
//!
//! Frozen behaviour:
//!
//! * `stage add` is a **task**-graph edit: it compares and advances
//!   `Task.version`; the new stage starts at `version = 1`,
//!   `definition_revision = 1`;
//! * `stage edit` and `stage approver set` are local changes: they compare and
//!   advance **stage** version only. `definition_revision` advances only when
//!   the title, description or required flag changes; an approver-only change
//!   leaves it untouched;
//! * `stage remove` compares **both** versions and refuses while any edge is
//!   incident to the stage, listing the ids the caller must detach first. It
//!   never edits another stage's dependencies;
//! * owner and editors may change the graph and stage definitions; only the
//!   owner sets the approver override, because it is role metadata; the
//!   effective approver alone may not edit anything (it is not an input to the
//!   role decision);
//! * an edit whose effective state is unchanged is a successful no-op:
//!   `applied = false`, no counter bump, and a normal idempotency receipt;
//! * every mutation re-reads the current rows inside `BEGIN IMMEDIATE` and
//!   checks receipt → authorization → version → domain, so a caller without
//!   authority learns nothing about versions;
//! * Phase 3 freezes the definition verbs on a task that is no longer open
//!   (`task_closed`) and on a stage that is running, awaiting review, accepted or
//!   superseded (`docs/phase-3-contract.md` §5, §6): `stage add` only needs an
//!   open task, `stage edit` additionally needs an editable stage, `stage
//!   approver set` refuses a superseded stage, and `stage remove` needs a stage
//!   with no attempt at all. The decision itself lives in [`crate::execution`];
//!   this module only loads the rows it decides over, in the write transaction;
//! * `stage show` reports the derived execution state of the stage — task status,
//!   state, eligibility, assignee, supersession, open claim and attempts — read
//!   from one snapshot against one `now`;
//! * the implicit stage of `task create --simple` is written here, with the
//!   task's own title, description and timestamp, in the task's transaction.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::execution as helpers;
use super::{Database, Mutation, codec, task};
use crate::error::OlorError;
use crate::execution;
use crate::idempotency::IdempotencyKey;
use crate::ids::{StageId, TaskId};
use crate::models::{
    ActorMetadata, AddStageRequest, AttemptRecord, EditStageRequest, RemoveStageRequest,
    StageApproverRequest, StageDependency, StageDetail, StageEditOutcome, StageRecord, TaskRecord,
    validate_actor, validate_description, validate_title,
};
use crate::roles;
use crate::time::Timestamp;
use crate::version::Version;

/// Frozen operation ids stored with each receipt.
pub(crate) const ADD_STAGE_OPERATION: &str = "stage.add";
pub(crate) const EDIT_STAGE_OPERATION: &str = "stage.edit";
pub(crate) const SET_STAGE_APPROVER_OPERATION: &str = "stage.approver.set";
pub(crate) const REMOVE_STAGE_OPERATION: &str = "stage.remove";

const SQL_INSERT_STAGE: &str = "INSERT INTO stages \
     (id, task_id, title, description, required, approver_actor, definition_revision, version, \
      created_at_ms, created_by_actor, created_by_session, created_by_harness) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

const SQL_STAGE_BY_ID: &str = "SELECT id, task_id, title, description, required, approver_actor, \
     definition_revision, version, created_at_ms FROM stages WHERE id = ?1";

const SQL_UPDATE_STAGE_DEFINITION: &str = "UPDATE stages SET title = ?1, description = ?2, \
     required = ?3, definition_revision = ?4, version = ?5 WHERE id = ?6";

const SQL_UPDATE_STAGE_APPROVER: &str =
    "UPDATE stages SET approver_actor = ?1, version = ?2 WHERE id = ?3";

const SQL_UPDATE_STAGE_VERSION: &str = "UPDATE stages SET version = ?1 WHERE id = ?2";

const SQL_DELETE_STAGE: &str = "DELETE FROM stages WHERE id = ?1";

const SQL_DEPENDENT_STAGE_IDS: &str = "SELECT stage_id FROM stage_dependencies \
     WHERE task_id = ?1 AND depends_on_stage_id = ?2 ORDER BY stage_id";

// Stage IDs are globally unique, and the composite FK ties each edge to its
// stage's task. Seeking just the dependent ID uses the leading PK column.
const SQL_PREDECESSOR_STAGE_IDS: &str = "SELECT depends_on_stage_id FROM stage_dependencies \
     WHERE stage_id = ?1 ORDER BY depends_on_stage_id";

const SQL_OUTGOING_EDGES: &str = "SELECT stage_id, depends_on_stage_id, created_at_ms \
     FROM stage_dependencies WHERE stage_id = ?1";

const SQL_INCOMING_EDGES: &str = "SELECT stage_id, depends_on_stage_id, created_at_ms \
     FROM stage_dependencies WHERE task_id = ?1 AND depends_on_stage_id = ?2 \
     ORDER BY stage_id, depends_on_stage_id";

/// Canonical request bytes compared on idempotency replay (§10.3).
#[derive(Serialize)]
struct CanonicalAddStageRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: &'a str,
    title: &'a str,
    description: Option<&'a str>,
    required: bool,
    expected_task_version: i64,
}

#[derive(Serialize)]
struct CanonicalEditStageRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    title: Option<&'a str>,
    description: Option<&'a str>,
    clear_description: bool,
    required: Option<bool>,
    expected_stage_version: i64,
}

#[derive(Serialize)]
struct CanonicalSetStageApproverRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    approver: Option<&'a str>,
    expected_stage_version: i64,
}

#[derive(Serialize)]
struct CanonicalRemoveStageRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    expected_task_version: i64,
    expected_stage_version: i64,
}

impl Database {
    /// Add one stage to a task's graph. Requires owner or editor.
    pub fn add_stage(&mut self, request: &AddStageRequest) -> Result<StageEditOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let title = validate_title(&request.title)?;
        let description = validate_description(request.description.as_deref())?;
        let request_bytes = canonical_add_stage_bytes(
            &actor,
            request.task_id,
            &title,
            description.as_deref(),
            request.required,
            request.expected_task_version,
        )?;

        let outcome = self.mutate_idempotent(
            ADD_STAGE_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let current = task::load_task(conn, db_path, request.task_id)?
                    .ok_or_else(|| task_not_found(request.task_id))?;
                require_editor(&actor, &current)?;
                let status = helpers::load_task_closure(conn, db_path, current.id)?;
                execution::require_task_open(&current, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    request.task_id,
                    request.expected_task_version,
                    current.version,
                )?;

                let record = StageRecord {
                    id: StageId::generate(),
                    task_id: request.task_id,
                    title,
                    description,
                    required: request.required,
                    approver: None,
                    definition_revision: Version::INITIAL,
                    version: Version::INITIAL,
                    created_at_ms: now,
                };
                insert_stage(conn, db_path, &record, &actor)?;

                let task_version = task::next_version(current.version)?;
                task::set_task_version(conn, db_path, request.task_id, task_version)?;
                Ok(StageEditOutcome {
                    stage: Some(record),
                    task_version,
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

    /// One stage plus the edges incident to it, in one read snapshot.
    ///
    /// `effective_approver` resolves stage override → task default → owner
    /// (§11). It is reported, never stored, and grants no edit authority.
    ///
    /// The execution fields are derived in the same snapshot as the row they
    /// describe: one `now` decides `active` vs `stale` for the open claim and for
    /// nothing else, and [`crate::execution::evaluate_stage_state`] applies the
    /// frozen precedence over the rows just read, so `stage show` never mixes
    /// two instants.
    pub fn describe_stage(&self, stage: StageId) -> Result<StageDetail, OlorError> {
        self.read_snapshot(|db| {
            let now = Timestamp::now()?;
            let record =
                load_stage(&db.conn, &db.db_path, stage)?.ok_or_else(|| stage_not_found(stage))?;
            let task = task::load_task(&db.conn, &db.db_path, record.task_id)?
                .ok_or_else(|| task_not_found(record.task_id))?;
            let effective_approver = roles::effective_approver(
                record.approver.as_deref(),
                task.default_approver.as_deref(),
                &task.owner,
            )
            .to_owned();
            let dependencies = incident_edges(&db.conn, &db.db_path, &record)?;

            let task_status = helpers::load_task_closure(&db.conn, &db.db_path, record.task_id)?;
            let assignee = helpers::load_stage_assignment(&db.conn, &db.db_path, record.id)?;
            let superseded_by = helpers::load_stage_supersession(&db.conn, &db.db_path, record.id)?;
            let open_claim =
                helpers::load_open_claim_for_stage(&db.conn, &db.db_path, record.id, now)?;
            let mut attempts = helpers::load_stage_attempts(&db.conn, &db.db_path, record.id)?;
            let stage_deferral = helpers::load_stage_deferral(&db.conn, &db.db_path, record.id)?;
            let evidence_counts =
                helpers::load_attempt_evidence_counts_for_stage(&db.conn, &db.db_path, record.id)?;
            for attempt in &mut attempts {
                attempt.evidence_count = Some(*evidence_counts.get(&attempt.id).unwrap_or(&0));
            }
            let task_deferral = helpers::load_task_deferral(&db.conn, &db.db_path, record.task_id)?;
            let attempts_by_stage =
                helpers::load_task_attempts(&db.conn, &db.db_path, record.task_id)?;
            let accepted_stages = accepted_stage_ids(&attempts_by_stage);
            let predecessor_ids = predecessor_stage_ids(&db.conn, &db.db_path, record.id)?;
            let (state, eligible) = execution::evaluate_stage_state(
                &task_status,
                record.id,
                superseded_by,
                open_claim.as_ref(),
                &attempts,
                &predecessor_ids,
                &accepted_stages,
                task_deferral.as_ref(),
                stage_deferral.as_ref(),
                now,
            );

            let visible_deferral = if state == crate::models::StageExecutionState::Deferred {
                stage_deferral
                    .as_ref()
                    .filter(|d| d.is_active_at(now))
                    .cloned()
                    .or_else(|| {
                        task_deferral
                            .as_ref()
                            .filter(|d| d.is_active_at(now))
                            .cloned()
                    })
            } else {
                None
            };
            let blocker_reason = if state == crate::models::StageExecutionState::ExternallyBlocked {
                attempts
                    .iter()
                    .max_by_key(|a| a.attempt_number)
                    .and_then(|a| match &a.state {
                        crate::models::AttemptLifecycle::Submitted {
                            submission: crate::models::AttemptSubmission::Blocked { reason, .. },
                        } => Some(reason.clone()),
                        _ => None,
                    })
            } else {
                None
            };
            Ok(StageDetail {
                stage: record,
                dependencies,
                effective_approver,
                task_status,
                state,
                eligible,
                assignee,
                superseded_by,
                open_claim,
                deferral: visible_deferral,
                blocker_reason,
                attempts,
            })
        })
    }

    /// Change a stage's local definition. Requires owner or editor.
    pub fn edit_stage(
        &mut self,
        request: &EditStageRequest,
    ) -> Result<StageEditOutcome, OlorError> {
        if request.description.is_some() && request.clear_description {
            return Err(OlorError::usage(
                "--description and --clear-description are mutually exclusive",
            )
            .with_detail("field", json!("description")));
        }
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let title = request.title.as_deref().map(validate_title).transpose()?;
        let description = request
            .description
            .as_deref()
            .map(|text| validate_description(Some(text)))
            .transpose()?
            .flatten();
        let request_bytes = canonical_edit_stage_bytes(
            &actor,
            request.stage_id,
            title.as_deref(),
            description.as_deref(),
            request.clear_description,
            request.required,
            request.expected_stage_version,
        )?;

        let outcome = self.mutate_idempotent(
            EDIT_STAGE_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, task) = load_stage_and_task(conn, db_path, request.stage_id)?;
                require_editor(&actor, &task)?;
                let status = helpers::load_task_closure(conn, db_path, task.id)?;
                execution::require_task_open(&task, &status)?;
                task::require_expected_version(
                    StageId::ENTITY,
                    request.stage_id,
                    request.expected_stage_version,
                    current.version,
                )?;
                let superseded_by = helpers::load_stage_supersession(conn, db_path, current.id)?;
                let open_claim =
                    helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?;
                let attempts = helpers::load_stage_attempts(conn, db_path, current.id)?;
                execution::require_stage_editable(
                    current.id,
                    superseded_by,
                    open_claim.as_ref(),
                    &attempts,
                )?;

                let updated_title = title.clone().unwrap_or_else(|| current.title.clone());
                let updated_description = if request.clear_description {
                    None
                } else {
                    description.clone().or_else(|| current.description.clone())
                };
                let updated_required = request.required.unwrap_or(current.required);

                let unchanged = updated_title == current.title
                    && updated_description == current.description
                    && updated_required == current.required;
                if unchanged {
                    return Ok(StageEditOutcome {
                        stage: Some(current),
                        task_version: task.version,
                        applied: false,
                        replayed: false,
                    });
                }

                let version = next_version(current.version)?;
                let definition_revision = next_version(current.definition_revision)?;
                let updated = StageRecord {
                    title: updated_title,
                    description: updated_description,
                    required: updated_required,
                    definition_revision,
                    version,
                    ..current
                };
                update_stage_definition(conn, db_path, &updated)?;
                Ok(StageEditOutcome {
                    stage: Some(updated),
                    task_version: task.version,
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

    /// Set or clear the stage's approver override. Owner only: the approver is
    /// role metadata, and an editor may not appoint its own reviewer.
    ///
    /// Only the stage version advances: `definition_revision` is untouched,
    /// because the executable definition did not change.
    pub fn set_stage_approver(
        &mut self,
        request: &StageApproverRequest,
    ) -> Result<StageEditOutcome, OlorError> {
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
        let request_bytes = canonical_set_stage_approver_bytes(
            &actor,
            request.stage_id,
            approver.as_deref(),
            request.expected_stage_version,
        )?;

        let outcome = self.mutate_idempotent(
            SET_STAGE_APPROVER_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, _now| {
                let (current, task) = load_stage_and_task(conn, db_path, request.stage_id)?;
                require_owner(&actor, &task)?;
                let status = helpers::load_task_closure(conn, db_path, task.id)?;
                execution::require_task_open(&task, &status)?;
                task::require_expected_version(
                    StageId::ENTITY,
                    request.stage_id,
                    request.expected_stage_version,
                    current.version,
                )?;
                if let Some(superseding) =
                    helpers::load_stage_supersession(conn, db_path, current.id)?
                {
                    return Err(stage_superseded_error(current.id, superseding));
                }

                if current.approver == approver {
                    return Ok(StageEditOutcome {
                        stage: Some(current),
                        task_version: task.version,
                        applied: false,
                        replayed: false,
                    });
                }

                let version = next_version(current.version)?;
                update_stage_approver(
                    conn,
                    db_path,
                    request.stage_id,
                    approver.as_deref(),
                    version,
                )?;
                Ok(StageEditOutcome {
                    stage: Some(StageRecord {
                        approver,
                        version,
                        ..current
                    }),
                    task_version: task.version,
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

    /// Remove one stage after checking both versions and zero incident edges.
    ///
    /// Edges are never deleted automatically: the caller removes them first, so
    /// no other stage's dependencies change behind its back.
    pub fn remove_stage(
        &mut self,
        request: &RemoveStageRequest,
    ) -> Result<StageEditOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let request_bytes = canonical_remove_stage_bytes(
            &actor,
            request.stage_id,
            request.expected_task_version,
            request.expected_stage_version,
        )?;

        let outcome = self.mutate_idempotent(
            REMOVE_STAGE_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, _now| {
                let (current, task) = load_stage_and_task(conn, db_path, request.stage_id)?;
                require_editor(&actor, &task)?;
                let status = helpers::load_task_closure(conn, db_path, task.id)?;
                execution::require_task_open(&task, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    task.id,
                    request.expected_task_version,
                    task.version,
                )?;
                task::require_expected_version(
                    StageId::ENTITY,
                    request.stage_id,
                    request.expected_stage_version,
                    current.version,
                )?;
                let superseded_by = helpers::load_stage_supersession(conn, db_path, current.id)?;
                let attempts = helpers::load_stage_attempts(conn, db_path, current.id)?;
                execution::require_stage_removable(current.id, superseded_by, &attempts)?;

                let dependent_ids = dependent_stage_ids(conn, db_path, task.id, request.stage_id)?;
                let predecessor_ids = predecessor_stage_ids(conn, db_path, request.stage_id)?;
                if !dependent_ids.is_empty() || !predecessor_ids.is_empty() {
                    return Err(OlorError::conflict(
                        "stage has dependency edges; remove them before removing the stage",
                    )
                    .with_detail("reason", json!("stage_has_dependencies"))
                    .with_detail("stage_id", json!(request.stage_id.to_string()))
                    .with_detail(
                        "dependent_stage_ids",
                        json!(
                            dependent_ids
                                .iter()
                                .map(|id| id.to_string())
                                .collect::<Vec<_>>()
                        ),
                    )
                    .with_detail(
                        "predecessor_stage_ids",
                        json!(
                            predecessor_ids
                                .iter()
                                .map(|id| id.to_string())
                                .collect::<Vec<_>>()
                        ),
                    ));
                }

                delete_stage(conn, db_path, request.stage_id)?;
                let task_version = task::next_version(task.version)?;
                task::set_task_version(conn, db_path, task.id, task_version)?;
                Ok(StageEditOutcome {
                    stage: None,
                    task_version,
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

/// The one required stage of `task create --simple`.
///
/// Called from the task-creation transaction after the task row exists, so the
/// stage shares the task's title, description and timestamp, and both rows
/// commit or roll back together.
pub(super) fn insert_implicit_stage(
    conn: &Connection,
    db_path: &Path,
    task: &TaskRecord,
    actor: &ActorMetadata,
) -> Result<StageRecord, OlorError> {
    let record = StageRecord {
        id: StageId::generate(),
        task_id: task.id,
        title: task.title.clone(),
        description: task.description.clone(),
        required: true,
        approver: None,
        definition_revision: Version::INITIAL,
        version: Version::INITIAL,
        created_at_ms: task.created_at_ms,
    };
    insert_stage(conn, db_path, &record, actor)?;
    Ok(record)
}

fn canonical_add_stage_bytes(
    actor: &ActorMetadata,
    task_id: TaskId,
    title: &str,
    description: Option<&str>,
    required: bool,
    expected_task_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let task_text = task_id.to_string();
    let canonical = CanonicalAddStageRequest {
        operation: ADD_STAGE_OPERATION,
        actor,
        task_id: &task_text,
        title,
        description,
        required,
        expected_task_version: expected_task_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-add request could not be serialized: {error}"
        ))
    })
}

fn canonical_edit_stage_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    title: Option<&str>,
    description: Option<&str>,
    clear_description: bool,
    required: Option<bool>,
    expected_stage_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let canonical = CanonicalEditStageRequest {
        operation: EDIT_STAGE_OPERATION,
        actor,
        stage_id: &stage_text,
        title,
        description,
        clear_description,
        required,
        expected_stage_version: expected_stage_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-edit request could not be serialized: {error}"
        ))
    })
}

fn canonical_set_stage_approver_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    approver: Option<&str>,
    expected_stage_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let canonical = CanonicalSetStageApproverRequest {
        operation: SET_STAGE_APPROVER_OPERATION,
        actor,
        stage_id: &stage_text,
        approver,
        expected_stage_version: expected_stage_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-approver request could not be serialized: {error}"
        ))
    })
}

fn canonical_remove_stage_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    expected_task_version: Version,
    expected_stage_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let canonical = CanonicalRemoveStageRequest {
        operation: REMOVE_STAGE_OPERATION,
        actor,
        stage_id: &stage_text,
        expected_task_version: expected_task_version.get(),
        expected_stage_version: expected_stage_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-remove request could not be serialized: {error}"
        ))
    })
}

/// Load one stage row; `None` when the id is unknown.
pub(super) fn load_stage(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
) -> Result<Option<StageRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_STAGE_BY_ID)
        .map_err(|error| super::conn::sql_failure(db_path, "prepare a stage lookup", error))?;
    let mut rows = statement
        .query(params![stage.to_blob().to_vec()])
        .map_err(|error| super::conn::sql_failure(db_path, "read a stage by id", error))?;
    let row = rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, "read a stage by id", error))?;
    match row {
        Some(row) => Ok(Some(codec::stage_record(row)?)),
        None => Ok(None),
    }
}

/// Load the stage and its task in one place, so authorization and version
/// checks always read the current rows of the same transaction.
pub(super) fn load_stage_and_task(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
) -> Result<(StageRecord, TaskRecord), OlorError> {
    let current = load_stage(conn, db_path, stage)?.ok_or_else(|| stage_not_found(stage))?;
    let owner = task::load_task(conn, db_path, current.task_id)?
        .ok_or_else(|| task_not_found(current.task_id))?;
    Ok((current, owner))
}

pub(super) fn task_not_found(task: TaskId) -> OlorError {
    OlorError::not_found(TaskId::ENTITY, task)
}

pub(super) fn stage_not_found(stage: StageId) -> OlorError {
    OlorError::not_found(StageId::ENTITY, stage).with_detail("reason", json!("unknown_stage"))
}

/// `invalid_transition` for a stage that was already superseded.
///
/// Superseded stages are history: they cannot be edited, removed, assigned,
/// claimed or superseded again (contract §1.7), and this is the one error every
/// one of those verbs reports.
pub(super) fn stage_superseded_error(stage_id: StageId, superseded_by: StageId) -> OlorError {
    OlorError::invalid_transition(format!(
        "stage {stage_id} was superseded by {superseded_by}"
    ))
    .with_detail("reason", json!(execution::REASON_STAGE_SUPERSEDED))
    .with_detail("stage_id", json!(stage_id.to_string()))
    .with_detail("superseded_by", json!(superseded_by.to_string()))
}

/// Stages of one task that already hold an accepted attempt.
///
/// Eligibility asks "is every predecessor in this set", so the set is derived
/// once from the task's whole attempt history and then answered per stage.
fn accepted_stage_ids(
    attempts_by_stage: &HashMap<StageId, Vec<AttemptRecord>>,
) -> HashSet<StageId> {
    attempts_by_stage
        .iter()
        .filter(|(_, attempts)| attempts.iter().any(AttemptRecord::is_accepted))
        .map(|(stage_id, _)| *stage_id)
        .collect()
}

/// Authorization step of a stage definition/topology mutation: owner or editor.
///
/// The effective approver is deliberately not consulted: holding the approver
/// responsibility grants no edit right (`docs/phase-2-contract.md` §11).
pub(super) fn require_editor(actor: &ActorMetadata, task: &TaskRecord) -> Result<(), OlorError> {
    let role = roles::task_role(&actor.actor, &task.owner, &task.editors);
    if roles::may_edit(role) {
        return Ok(());
    }
    Err(
        OlorError::invalid_transition("only the task owner or an editor may change the graph")
            .with_detail("reason", json!(roles::REASON_ACTOR_NOT_OWNER_OR_EDITOR))
            .with_detail("task_id", json!(task.id.to_string())),
    )
}

/// Authorization step of the approver override: owner only.
fn require_owner(actor: &ActorMetadata, task: &TaskRecord) -> Result<(), OlorError> {
    let role = roles::task_role(&actor.actor, &task.owner, &task.editors);
    if roles::may_manage_roles(role) {
        return Ok(());
    }
    Err(
        OlorError::invalid_transition("only the task owner may set a stage approver")
            .with_detail("reason", json!(roles::REASON_ACTOR_NOT_OWNER))
            .with_detail("task_id", json!(task.id.to_string())),
    )
}

/// Advance the *stage* version alone.
///
/// Used by the coordination verbs (assignment, supersession) that change how a
/// stage is scheduled without touching its executable definition.
pub(super) fn set_stage_version(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
    version: Version,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_UPDATE_STAGE_VERSION,
        params![version.to_db(), stage.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "advance a stage version", error))
}

pub(super) fn next_version(version: Version) -> Result<Version, OlorError> {
    version
        .checked_next()
        .map_err(|error| OlorError::internal(format!("stage version cannot advance: {error}")))
}

pub(super) fn insert_stage(
    conn: &Connection,
    db_path: &Path,
    record: &StageRecord,
    actor: &ActorMetadata,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_STAGE,
        params![
            record.id.to_blob().to_vec(),
            record.task_id.to_blob().to_vec(),
            record.title,
            record.description,
            i64::from(record.required),
            record.approver,
            record.definition_revision.to_db(),
            record.version.to_db(),
            record.created_at_ms.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "insert a stage", error))
}

fn update_stage_definition(
    conn: &Connection,
    db_path: &Path,
    record: &StageRecord,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_UPDATE_STAGE_DEFINITION,
        params![
            record.title,
            record.description,
            i64::from(record.required),
            record.definition_revision.to_db(),
            record.version.to_db(),
            record.id.to_blob().to_vec()
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "update a stage definition", error))
}

fn update_stage_approver(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
    approver: Option<&str>,
    version: Version,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_UPDATE_STAGE_APPROVER,
        params![approver, version.to_db(), stage.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "set a stage approver", error))
}

fn delete_stage(conn: &Connection, db_path: &Path, stage: StageId) -> Result<(), OlorError> {
    for (table, action) in [
        ("stage_deferrals", "delete stage deferrals"),
        ("stage_assignments", "delete stage assignments"),
    ] {
        let sql = format!("DELETE FROM {table} WHERE stage_id = ?1");
        conn.execute(&sql, params![stage.to_blob().to_vec()])
            .map_err(|error| super::conn::sql_failure(db_path, action, error))?;
    }
    conn.execute(SQL_DELETE_STAGE, params![stage.to_blob().to_vec()])
        .map(|_| ())
        .map_err(|error| super::conn::sql_failure(db_path, "delete a stage", error))
}

fn dependent_stage_ids(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    stage: StageId,
) -> Result<Vec<StageId>, OlorError> {
    let mut statement = conn.prepare(SQL_DEPENDENT_STAGE_IDS).map_err(|error| {
        super::conn::sql_failure(db_path, "prepare a dependent-stage lookup", error)
    })?;
    let mut rows = statement
        .query(params![task.to_blob().to_vec(), stage.to_blob().to_vec()])
        .map_err(|error| {
            super::conn::sql_failure(db_path, "read the stages that depend on one stage", error)
        })?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().map_err(|error| {
        super::conn::sql_failure(db_path, "read the stages that depend on one stage", error)
    })? {
        ids.push(decode_stage_id(row, "stage_id")?);
    }
    Ok(ids)
}

pub(super) fn predecessor_stage_ids(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
) -> Result<Vec<StageId>, OlorError> {
    let mut statement = conn.prepare(SQL_PREDECESSOR_STAGE_IDS).map_err(|error| {
        super::conn::sql_failure(db_path, "prepare a predecessor-stage lookup", error)
    })?;
    let mut rows = statement
        .query(params![stage.to_blob().to_vec()])
        .map_err(|error| {
            super::conn::sql_failure(db_path, "read the predecessors of one stage", error)
        })?;
    let mut ids = Vec::new();
    while let Some(row) = rows.next().map_err(|error| {
        super::conn::sql_failure(db_path, "read the predecessors of one stage", error)
    })? {
        ids.push(decode_stage_id(row, "depends_on_stage_id")?);
    }
    Ok(ids)
}

fn decode_stage_id(row: &rusqlite::Row<'_>, column: &str) -> Result<StageId, OlorError> {
    let bytes = codec::blob(row, "stage_dependencies", column)?;
    StageId::from_blob(&bytes).map_err(|error| {
        OlorError::invalid_persisted_data(format!(
            "stored stage_dependencies.{column} is not a 16-byte stage id: {error}"
        ))
        .with_detail("table", json!("stage_dependencies"))
        .with_detail("column", json!(column))
        .with_detail("reason", json!("id_blob_length"))
    })
}

/// Every edge with `stage` on either endpoint, ordered by both canonical ids.
///
/// Two indexed statements — the primary key for outgoing edges, the
/// predecessor index for incoming ones — merged in memory, so a stage read is
/// never one query per incident stage.
fn incident_edges(
    conn: &Connection,
    db_path: &Path,
    stage: &StageRecord,
) -> Result<Vec<StageDependency>, OlorError> {
    let stage_id = stage.id.to_blob().to_vec();
    let mut incident = edges(conn, db_path, SQL_OUTGOING_EDGES, params![stage_id])?;
    incident.extend(edges(
        conn,
        db_path,
        SQL_INCOMING_EDGES,
        params![stage.task_id.to_blob().to_vec(), stage_id],
    )?);
    incident.sort_by_key(|edge| (edge.stage_id.to_blob(), edge.depends_on_stage_id.to_blob()));
    Ok(incident)
}

fn edges(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    values: impl rusqlite::Params,
) -> Result<Vec<StageDependency>, OlorError> {
    let mut statement = conn.prepare(sql).map_err(|error| {
        super::conn::sql_failure(db_path, "prepare an incident-edge listing", error)
    })?;
    let mut rows = statement.query(values).map_err(|error| {
        super::conn::sql_failure(db_path, "read the edges incident to a stage", error)
    })?;
    let mut edges = Vec::new();
    while let Some(row) = rows.next().map_err(|error| {
        super::conn::sql_failure(db_path, "read the edges incident to a stage", error)
    })? {
        edges.push(codec::stage_dependency_record(row)?);
    }
    Ok(edges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outgoing_edge_reads_seek_by_stage_id() {
        let mut conn = Connection::open_in_memory().expect("test database");
        crate::storage::schema::ensure_schema(Path::new(":memory:"), &mut conn)
            .expect("initialize schema");
        let stage_id = StageId::generate().to_blob().to_vec();
        for sql in [SQL_OUTGOING_EDGES, SQL_PREDECESSOR_STAGE_IDS] {
            let plan: String = conn
                .query_row(
                    &format!("EXPLAIN QUERY PLAN {sql}"),
                    params![stage_id],
                    |r| r.get(3),
                )
                .expect("read the query plan");
            assert!(
                plan.contains("SEARCH stage_dependencies") && plan.contains("(stage_id=?)"),
                "expected a seek by stage id, got {plan}"
            );
        }
    }
}
