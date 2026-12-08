//! Stage claims, leases, assignment, supersession and simple claimed tasks —
//! **OWNER: claim slice (Phase 3 Wave 2A)**.
//!
//! Schema v3 tables `stage_assignments`, `stage_supersessions`, `attempts` and
//! `claims` (`docs/phase-3-contract.md` §3). Every row is written inside the
//! shared idempotent mutation runner; every multi-row read runs in one snapshot
//! owned by [`super::Database`]. This module contains the transaction, the
//! persistence and the frozen check order; the *decision* stays pure and lives
//! in [`crate::execution`], and the raw row access lives in
//! [`super::execution`].
//!
//! Frozen behaviour:
//!
//! * every verb follows the §8 order inside `BEGIN IMMEDIATE`: receipt →
//!   entity existence → authorization → task openness / version / fencing →
//!   domain preconditions → persist + receipt + commit. A caller without
//!   authority therefore learns nothing about versions or internal state;
//! * `stage assign` is a *local* change: it advances `Stage.version` only, never
//!   `definition_revision` and never `Task.version`, and an unchanged assignee
//!   is a successful no-op (`applied = false`) that still writes its receipt;
//! * `stage supersede` replaces a *definition*: the superseded stage keeps every
//!   attempt and acceptance it ever had, no `stage_dependencies` row is
//!   rewritten, and both `Task.version` and the old `Stage.version` advance;
//! * a claim and the `active` attempt that fences it are written by one
//!   transaction, so a stage is never observed half-claimed. A stale claim stays
//!   open and keeps occupying the stage until an authorized actor explicitly
//!   releases, recovers or transfers it (contract §1.2);
//! * `renew` and `submit` are refused once the lease expired (`claim_stale`);
//!   the holder cannot resurrect its own claim, only an explicit administrative
//!   verb can;
//! * `release` works on active **and** stale claims, `recover` only on a stale
//!   one (`claim_not_stale` otherwise), and `transfer` ends the previous claim
//!   and starts a new one for another actor in the same transaction, so its
//!   `generation` and `attempt_number` are strictly higher and the old
//!   `(claim_id, generation)` is fenced from then on;
//! * `task create --simple --claim` writes the task, its one required stage, its
//!   `active` attempt and its claim in one transaction under the plain
//!   `task.create` receipt, and its canonical request bytes include
//!   `operation: "task.create"` with `simple: true`, `claim: true` and the
//!   normalized `lease_ms`, so reusing a key with any other flavour of
//!   `task create` is an idempotency conflict rather than a silent replay.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::execution as helpers;
use super::{Database, Mutation, stage, task};
use crate::error::OlorError;
use crate::execution;
use crate::idempotency::IdempotencyKey;
use crate::ids::{StageId, TaskId, WorkItemId};
use crate::models::{
    ActorMetadata, AssignStageOutcome, AssignStageRequest, AttemptInterruptionReason,
    AttemptRecord, ClaimEndReason, ClaimExecutionOutcome, ClaimRecord, ClaimStageRequest,
    ClaimStatus, CreateSimpleClaimedTaskRequest, CreateTaskOutcome, RecoverClaimRequest,
    ReleaseClaimRequest, RenewClaimRequest, StageRecord, SupersedeStageOutcome,
    SupersedeStageRequest, TaskRecord, TransferClaimOutcome, TransferClaimRequest, validate_actor,
    validate_description, validate_optional_reason, validate_title,
};
use crate::roles;
use crate::time::{LeaseDuration, Timestamp};
use crate::version::Version;

/// Frozen operation ids stored with each receipt.
pub(crate) const ASSIGN_STAGE_OPERATION: &str = "stage.assign";
pub(crate) const SUPERSEDE_STAGE_OPERATION: &str = "stage.supersede";
pub(crate) const CLAIM_STAGE_OPERATION: &str = "stage.claim";
pub(crate) const RENEW_CLAIM_OPERATION: &str = "stage.renew";
pub(crate) const RELEASE_CLAIM_OPERATION: &str = "stage.release";
pub(crate) const RECOVER_CLAIM_OPERATION: &str = "stage.recover";
pub(crate) const TRANSFER_CLAIM_OPERATION: &str = "stage.transfer";

const SQL_UPSERT_STAGE_ASSIGNMENT: &str = "INSERT INTO stage_assignments \
     (stage_id, task_id, assignee_actor, assigned_at_ms, assigned_by_actor, \
      assigned_by_session, assigned_by_harness) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
     ON CONFLICT(stage_id) DO UPDATE SET \
      assignee_actor = excluded.assignee_actor, assigned_at_ms = excluded.assigned_at_ms, \
      assigned_by_actor = excluded.assigned_by_actor, \
      assigned_by_session = excluded.assigned_by_session, \
      assigned_by_harness = excluded.assigned_by_harness";

const SQL_DELETE_STAGE_ASSIGNMENT: &str = "DELETE FROM stage_assignments WHERE stage_id = ?1";

const SQL_INSERT_SUPERSESSION: &str = "INSERT INTO stage_supersessions \
     (superseded_stage_id, superseding_stage_id, task_id, superseded_at_ms, \
      superseded_by_actor, superseded_by_session, superseded_by_harness) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";

const SQL_RENEW_CLAIM: &str = "UPDATE claims SET lease_ms = ?1, renewed_at_ms = ?2, \
     expires_at_ms = ?3 WHERE id = ?4 AND ended_at_ms IS NULL";

/// Canonical request bytes compared on idempotency replay (§8, §10.3).
///
/// Fixed field order, no generated values. Optional fields serialize as `null`
/// so "cleared" and "absent" stay distinguishable, and the lease of every claim
/// verb is written **normalized** (the caller's value or the default), so
/// `--lease-ms 900000` and an omitted `--lease-ms` are the same request.
#[derive(Serialize)]
struct CanonicalAssignStageRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    assignee: Option<&'a str>,
    expected_stage_version: i64,
}

#[derive(Serialize)]
struct CanonicalSupersedeStageRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    title: &'a str,
    description: Option<&'a str>,
    required: bool,
    expected_task_version: i64,
    expected_stage_version: i64,
}

#[derive(Serialize)]
struct CanonicalClaimStageRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    lease_ms: i64,
    #[serde(skip_serializing_if = "is_false")]
    resume_blocked: bool,
    #[serde(skip_serializing_if = "is_false")]
    resume_deferred: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Serialize)]
struct CanonicalRenewClaimRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    claim_id: &'a str,
    generation: i64,
    lease_ms: i64,
}

#[derive(Serialize)]
struct CanonicalReleaseClaimRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    claim_id: &'a str,
    generation: i64,
    reason: Option<&'a str>,
}

#[derive(Serialize)]
struct CanonicalRecoverClaimRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    claim_id: &'a str,
    generation: i64,
    reason: Option<&'a str>,
}

#[derive(Serialize)]
struct CanonicalTransferClaimRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: &'a str,
    claim_id: &'a str,
    generation: i64,
    to_actor: &'a str,
    lease_ms: i64,
    reason: Option<&'a str>,
}

/// `task create --simple --claim` keeps the plain `task.create` operation id,
/// and states every flag explicitly, so no other flavour of `task create` can
/// collide with it on equal bytes.
#[derive(Serialize)]
struct CanonicalCreateSimpleClaimedTaskRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    work_item_id: &'a str,
    title: &'a str,
    description: Option<&'a str>,
    simple: bool,
    claim: bool,
    lease_ms: i64,
}

impl Database {
    /// Set or clear the explicit assignee of one stage. Requires owner or editor.
    ///
    /// Assignment is coordination metadata, not authority: it restricts *who may
    /// claim* and nothing else. It therefore advances `Stage.version` only — the
    /// executable definition (`definition_revision`) and the task graph
    /// (`Task.version`) are untouched.
    pub fn assign_stage(
        &mut self,
        request: &AssignStageRequest,
    ) -> Result<AssignStageOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let assignee = request
            .assignee
            .as_deref()
            .map(validate_actor)
            .transpose()?;
        let request_bytes = canonical_assign_stage_bytes(
            &actor,
            request.stage_id,
            assignee.as_deref(),
            request.expected_stage_version,
        )?;

        let outcome = self.mutate_idempotent(
            ASSIGN_STAGE_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                stage::require_editor(&actor, &owner)?;
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                execution::require_task_open(&owner, &status)?;
                task::require_expected_version(
                    StageId::ENTITY,
                    current.id,
                    request.expected_stage_version,
                    current.version,
                )?;
                if let Some(superseding) =
                    helpers::load_stage_supersession(conn, db_path, current.id)?
                {
                    return Err(stage::stage_superseded_error(current.id, superseding));
                }

                let stored = helpers::load_stage_assignment(conn, db_path, current.id)?;
                if stored == assignee {
                    // Successful no-op: no version bump, but the receipt is
                    // still written, exactly like every other Phase 2 edit.
                    return Ok(AssignStageOutcome {
                        stage: current,
                        assignee,
                        applied: false,
                        replayed: false,
                    });
                }

                match assignee.as_deref() {
                    Some(name) => {
                        upsert_stage_assignment(conn, db_path, &current, name, &actor, now)?;
                    }
                    None => delete_stage_assignment(conn, db_path, current.id)?,
                }
                let version = stage::next_version(current.version)?;
                stage::set_stage_version(conn, db_path, current.id, version)?;
                Ok(AssignStageOutcome {
                    stage: StageRecord { version, ..current },
                    assignee,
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

    /// Replace one stage definition with a fresh one superseding it.
    ///
    /// Requires owner or editor. The history of the superseded stage is
    /// preserved verbatim — its attempts, its acceptance and its edges — and a
    /// superseded stage is excluded from `task complete`'s required check
    /// (contract §1.7). Refused while the stage has an open claim (active or
    /// stale) or a `pending_review` attempt, because either would rewrite the
    /// meaning of an in-flight attempt.
    pub fn supersede_stage(
        &mut self,
        request: &SupersedeStageRequest,
    ) -> Result<SupersedeStageOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let title = validate_title(&request.title)?;
        let description = validate_description(request.description.as_deref())?;
        let request_bytes = canonical_supersede_stage_bytes(
            &actor,
            request.stage_id,
            &title,
            description.as_deref(),
            request.required,
            request.expected_task_version,
            request.expected_stage_version,
        )?;

        let outcome = self.mutate_idempotent(
            SUPERSEDE_STAGE_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                stage::require_editor(&actor, &owner)?;
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                execution::require_task_open(&owner, &status)?;
                task::require_expected_version(
                    TaskId::ENTITY,
                    owner.id,
                    request.expected_task_version,
                    owner.version,
                )?;
                task::require_expected_version(
                    StageId::ENTITY,
                    current.id,
                    request.expected_stage_version,
                    current.version,
                )?;

                if let Some(superseding) =
                    helpers::load_stage_supersession(conn, db_path, current.id)?
                {
                    return Err(stage::stage_superseded_error(current.id, superseding));
                }
                if let Some(claim) =
                    helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?
                {
                    return Err(open_claim_error(current.id, &claim));
                }
                let attempts = helpers::load_stage_attempts(conn, db_path, current.id)?;
                if let Some(pending) = attempts.iter().find(|attempt| attempt.is_pending_review()) {
                    return Err(pending_review_error(current.id, pending));
                }

                let superseding = StageRecord {
                    id: StageId::generate(),
                    task_id: current.task_id,
                    title,
                    description,
                    required: request.required,
                    approver: None,
                    definition_revision: Version::INITIAL,
                    version: Version::INITIAL,
                    created_at_ms: now,
                };
                stage::insert_stage(conn, db_path, &superseding, &actor)?;
                insert_supersession(conn, db_path, &current, &superseding, &actor, now)?;

                let superseded_version = stage::next_version(current.version)?;
                stage::set_stage_version(conn, db_path, current.id, superseded_version)?;
                let task_version = task::next_version(owner.version)?;
                task::set_task_version(conn, db_path, owner.id, task_version)?;

                Ok(SupersedeStageOutcome {
                    superseded_stage: StageRecord {
                        version: superseded_version,
                        ..current
                    },
                    superseding_stage: superseding,
                    task_version,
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

    /// Acquire the exclusive claim of one stage, with its `active` attempt.
    ///
    /// Any actor may claim an unassigned stage; an assigned stage may only be
    /// claimed by its assignee (`actor_not_assignee`). The attempt is created
    /// with an immutable snapshot of the current stage definition, so a later
    /// edit cannot rewrite what the executor was working on. Both rows commit
    /// together or not at all.
    pub fn claim_stage(
        &mut self,
        request: &ClaimStageRequest,
    ) -> Result<ClaimExecutionOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let lease = request.lease_ms.unwrap_or_default();
        let request_bytes = canonical_claim_stage_bytes(
            &actor,
            request.stage_id,
            lease,
            request.resume_blocked,
            request.resume_deferred,
        )?;

        let outcome = self.mutate_idempotent(
            CLAIM_STAGE_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                let assignee = helpers::load_stage_assignment(conn, db_path, current.id)?;
                let superseded_by = helpers::load_stage_supersession(conn, db_path, current.id)?;
                let open_claim =
                    helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?;
                let attempts = helpers::load_stage_attempts(conn, db_path, current.id)?;
                let attempts_by_stage = helpers::load_task_attempts(conn, db_path, owner.id)?;
                let unmet_predecessors =
                    unmet_predecessors(conn, db_path, current.id, &attempts_by_stage)?;

                let task_deferral = helpers::load_task_deferral(conn, db_path, owner.id)?;
                let stage_deferral = helpers::load_stage_deferral(conn, db_path, current.id)?;
                execution::require_stage_claimable(
                    &owner,
                    &status,
                    &current,
                    assignee.as_deref(),
                    &actor.actor,
                    superseded_by,
                    open_claim.as_ref(),
                    &attempts,
                    &unmet_predecessors,
                    task_deferral.as_ref(),
                    stage_deferral.as_ref(),
                    now,
                    request.resume_blocked,
                    request.resume_deferred,
                )?;

                if stage_deferral.is_some() {
                    conn.execute(
                        "DELETE FROM stage_deferrals WHERE stage_id = ?1",
                        params![current.id.to_blob().to_vec()],
                    )
                    .map_err(|error| {
                        super::conn::sql_failure(db_path, "clear a resumed stage deferral", error)
                    })?;
                }
                let (claim, attempt) = helpers::insert_attempt_and_claim(
                    conn, db_path, owner.id, &current, &actor, lease, now,
                )?;
                Ok(ClaimExecutionOutcome {
                    claim,
                    attempt,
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

    /// Extend the lease of the current claim. Holder only.
    ///
    /// An expired claim is refused with `claim_stale`: the holder cannot renew
    /// its way out of staleness (contract §1.2), an authorized actor must
    /// `recover`, `transfer` or `release` it. The lease is counted from `now`,
    /// so renewal always yields a fresh window rather than the remainder of the
    /// old one.
    pub fn renew_claim(
        &mut self,
        request: &RenewClaimRequest,
    ) -> Result<ClaimExecutionOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let lease = request.lease_ms.unwrap_or_default();
        let request_bytes = canonical_renew_claim_bytes(
            &actor,
            request.stage_id,
            request.claim_id,
            request.generation,
            lease,
        )?;

        let outcome = self.mutate_idempotent(
            RENEW_CLAIM_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                // Task openness first: a closed task has no open claims at all,
                // so reporting `claim_fenced` there would blame the caller for
                // the terminal state that really refused the renewal.
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                execution::require_task_open(&owner, &status)?;
                let open_claim =
                    helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?;
                let claim = execution::require_claim_fenced(
                    current.id,
                    open_claim.as_ref(),
                    request.claim_id,
                    request.generation,
                )?
                .clone();
                execution::require_claim_holder(&claim, &actor.actor)?;
                execution::require_claim_not_stale(&claim, now)?;

                let expires_at_ms = now.checked_add_lease(lease)?;
                renew_claim_row(conn, db_path, &claim, lease, expires_at_ms, now)?;
                let attempt = helpers::load_attempt_by_id(conn, db_path, claim.attempt_id)?
                    .ok_or_else(|| {
                        OlorError::internal(
                            "the attempt of a renewed claim disappeared inside its transaction",
                        )
                    })?;
                Ok(ClaimExecutionOutcome {
                    claim: ClaimRecord {
                        lease_ms: lease,
                        renewed_at_ms: Some(now),
                        expires_at_ms,
                        status: ClaimStatus::Active,
                        ..claim
                    },
                    attempt,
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

    /// End the open claim of a stage without submitting it.
    ///
    /// Authorized for the holder, the task owner and any editor
    /// (`actor_not_holder_or_editor` otherwise), and works on an **active or
    /// stale** claim: releasing is how an abandoned lease is cleaned up. The
    /// fenced attempt becomes `interrupted` / `claim_released` and the stage
    /// becomes claimable again with a higher generation.
    pub fn release_claim(
        &mut self,
        request: &ReleaseClaimRequest,
    ) -> Result<ClaimExecutionOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let reason = validate_optional_reason(request.reason.as_deref())?;
        let request_bytes = canonical_release_claim_bytes(
            &actor,
            request.stage_id,
            request.claim_id,
            request.generation,
            reason.as_deref(),
        )?;

        let outcome = self.mutate_idempotent(
            RELEASE_CLAIM_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                let open_claim =
                    helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?;
                // Authorization before task openness and fencing (§8): a caller
                // who is neither the current holder nor an owner/editor must not
                // learn `task_status`, `current_claim_id`, or `current_generation`.
                require_release_authority(&actor, &owner, current.id, open_claim.as_ref())?;
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                execution::require_task_open(&owner, &status)?;
                let claim = execution::require_claim_fenced(
                    current.id,
                    open_claim.as_ref(),
                    request.claim_id,
                    request.generation,
                )?
                .clone();

                let (claim, attempt) = helpers::end_claim_and_interrupt_attempt(
                    conn,
                    db_path,
                    &claim,
                    ClaimEndReason::Released,
                    AttemptInterruptionReason::ClaimReleased,
                    reason.as_deref(),
                    &actor,
                    now,
                )?;
                Ok(ClaimExecutionOutcome {
                    claim,
                    attempt,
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

    /// Recover a **stale** claim on behalf of the task. Owner or editor only.
    ///
    /// Recovering a claim whose lease is still valid would override a live
    /// executor, so it is refused with `claim_not_stale`; releasing is the
    /// holder's own way out (contract §1.2). The fenced attempt becomes
    /// `interrupted` / `claim_recovered` and the stage becomes claimable again.
    pub fn recover_claim(
        &mut self,
        request: &RecoverClaimRequest,
    ) -> Result<ClaimExecutionOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let reason = validate_optional_reason(request.reason.as_deref())?;
        let request_bytes = canonical_recover_claim_bytes(
            &actor,
            request.stage_id,
            request.claim_id,
            request.generation,
            reason.as_deref(),
        )?;

        let outcome = self.mutate_idempotent(
            RECOVER_CLAIM_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                stage::require_editor(&actor, &owner)?;
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                execution::require_task_open(&owner, &status)?;
                let open_claim =
                    helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?;
                let claim = execution::require_claim_fenced(
                    current.id,
                    open_claim.as_ref(),
                    request.claim_id,
                    request.generation,
                )?
                .clone();
                execution::require_claim_is_stale(&claim, now)?;

                let (claim, attempt) = helpers::end_claim_and_interrupt_attempt(
                    conn,
                    db_path,
                    &claim,
                    ClaimEndReason::Recovered,
                    AttemptInterruptionReason::ClaimRecovered,
                    reason.as_deref(),
                    &actor,
                    now,
                )?;
                Ok(ClaimExecutionOutcome {
                    claim,
                    attempt,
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

    /// Hand the claim of a stage to another actor. Owner or editor only.
    ///
    /// Works on an active **or** stale claim: a stale claim was abandoned by its
    /// holder and transfer is the explicit way to continue the work without
    /// losing the attempt history. The previous claim ends `transferred`, its
    /// attempt becomes `interrupted` / `claim_transferred`, and the new claim and
    /// `active` attempt are created in the same transaction with a strictly
    /// higher `generation`/`attempt_number`, so the old identity is fenced.
    pub fn transfer_claim(
        &mut self,
        request: &TransferClaimRequest,
    ) -> Result<TransferClaimOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let to_actor = validate_actor(&request.to_actor)?;
        let reason = validate_optional_reason(request.reason.as_deref())?;
        let lease = request.lease_ms.unwrap_or_default();
        let request_bytes = canonical_transfer_claim_bytes(
            &actor,
            request.stage_id,
            request.claim_id,
            request.generation,
            &to_actor,
            lease,
            reason.as_deref(),
        )?;

        let outcome = self.mutate_idempotent(
            TRANSFER_CLAIM_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (current, owner) = stage::load_stage_and_task(conn, db_path, request.stage_id)?;
                stage::require_editor(&actor, &owner)?;
                let status = helpers::load_task_closure(conn, db_path, owner.id)?;
                execution::require_task_open(&owner, &status)?;
                let open_claim =
                    helpers::load_open_claim_for_stage(conn, db_path, current.id, now)?;
                let previous_claim = execution::require_claim_fenced(
                    current.id,
                    open_claim.as_ref(),
                    request.claim_id,
                    request.generation,
                )?
                .clone();

                let (previous_claim, previous_attempt) = helpers::end_claim_and_interrupt_attempt(
                    conn,
                    db_path,
                    &previous_claim,
                    ClaimEndReason::Transferred,
                    AttemptInterruptionReason::ClaimTransferred,
                    reason.as_deref(),
                    &actor,
                    now,
                )?;
                // A transfer names a new holder only: it carries no session or
                // harness, because those describe the connection the caller is
                // not making.
                let holder = ActorMetadata {
                    actor: to_actor,
                    session: None,
                    harness: None,
                };
                let (claim, attempt) = helpers::insert_attempt_and_claim(
                    conn, db_path, owner.id, &current, &holder, lease, now,
                )?;
                Ok(TransferClaimOutcome {
                    previous_claim,
                    previous_attempt,
                    claim,
                    attempt,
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

    /// `task create --simple --claim`: one task, one required stage and its
    /// first claim, in one transaction under the plain `task.create` receipt.
    ///
    /// The caller becomes owner **and** holder. A failure anywhere — unknown work
    /// item, a rejected claim — rolls the task and the stage back with it, so no
    /// half-created simple task is ever observable, and no receipt is written.
    pub fn create_simple_claimed_task(
        &mut self,
        request: &CreateSimpleClaimedTaskRequest,
    ) -> Result<CreateTaskOutcome, OlorError> {
        let actor = actor_metadata(&request.actor)?;
        let key = idempotency_key(&request.idempotency_key)?;
        let title = validate_title(&request.title)?;
        let description = validate_description(request.description.as_deref())?;
        let lease = request.lease_ms.unwrap_or_default();
        let request_bytes = canonical_create_simple_claimed_task_bytes(
            &actor,
            request.work_item_id,
            &title,
            description.as_deref(),
            lease,
        )?;

        let outcome = self.mutate_idempotent(
            task::CREATE_TASK_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                // A task never invents or creates its work item.
                let known = super::work::work_item_by_id(conn, db_path, request.work_item_id)?;
                if known.is_none() {
                    return Err(
                        OlorError::not_found(WorkItemId::ENTITY, request.work_item_id)
                            .with_detail("reason", json!("unknown_work_item")),
                    );
                }

                let task = TaskRecord {
                    id: TaskId::generate(),
                    work_item_id: request.work_item_id,
                    title,
                    description,
                    owner: actor.actor.clone(),
                    default_approver: None,
                    editors: Vec::new(),
                    version: Version::INITIAL,
                    created_at_ms: now,
                };
                task::insert_task(conn, db_path, &task, &actor)?;
                let stage = stage::insert_implicit_stage(conn, db_path, &task, &actor)?;
                let (claim, attempt) = helpers::insert_attempt_and_claim(
                    conn, db_path, task.id, &stage, &actor, lease, now,
                )?;

                Ok(CreateTaskOutcome {
                    task,
                    stages: vec![stage],
                    initial_claim: Some(ClaimExecutionOutcome {
                        claim,
                        attempt,
                        replayed: false,
                    }),
                    dependencies: Vec::new(),
                    key_to_stage_id: std::collections::BTreeMap::new(),
                    policy_snapshot: None,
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

// ---------------------------------------------------------------------------
// Canonical request bytes
// ---------------------------------------------------------------------------

fn canonical_assign_stage_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    assignee: Option<&str>,
    expected_stage_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let canonical = CanonicalAssignStageRequest {
        operation: ASSIGN_STAGE_OPERATION,
        actor,
        stage_id: &stage_text,
        assignee,
        expected_stage_version: expected_stage_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-assign request could not be serialized: {error}"
        ))
    })
}

fn canonical_supersede_stage_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    title: &str,
    description: Option<&str>,
    required: bool,
    expected_task_version: Version,
    expected_stage_version: Version,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let canonical = CanonicalSupersedeStageRequest {
        operation: SUPERSEDE_STAGE_OPERATION,
        actor,
        stage_id: &stage_text,
        title,
        description,
        required,
        expected_task_version: expected_task_version.get(),
        expected_stage_version: expected_stage_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-supersede request could not be serialized: {error}"
        ))
    })
}

fn canonical_claim_stage_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    lease: LeaseDuration,
    resume_blocked: bool,
    resume_deferred: bool,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let canonical = CanonicalClaimStageRequest {
        operation: CLAIM_STAGE_OPERATION,
        actor,
        stage_id: &stage_text,
        lease_ms: lease.as_millis(),
        resume_blocked,
        resume_deferred,
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-claim request could not be serialized: {error}"
        ))
    })
}

fn canonical_renew_claim_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    claim_id: crate::ids::ClaimId,
    generation: crate::version::Generation,
    lease: LeaseDuration,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let claim_text = claim_id.to_string();
    let canonical = CanonicalRenewClaimRequest {
        operation: RENEW_CLAIM_OPERATION,
        actor,
        stage_id: &stage_text,
        claim_id: &claim_text,
        generation: generation.get(),
        lease_ms: lease.as_millis(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical claim-renew request could not be serialized: {error}"
        ))
    })
}

fn canonical_release_claim_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    claim_id: crate::ids::ClaimId,
    generation: crate::version::Generation,
    reason: Option<&str>,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let claim_text = claim_id.to_string();
    let canonical = CanonicalReleaseClaimRequest {
        operation: RELEASE_CLAIM_OPERATION,
        actor,
        stage_id: &stage_text,
        claim_id: &claim_text,
        generation: generation.get(),
        reason,
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical claim-release request could not be serialized: {error}"
        ))
    })
}

fn canonical_recover_claim_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    claim_id: crate::ids::ClaimId,
    generation: crate::version::Generation,
    reason: Option<&str>,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let claim_text = claim_id.to_string();
    let canonical = CanonicalRecoverClaimRequest {
        operation: RECOVER_CLAIM_OPERATION,
        actor,
        stage_id: &stage_text,
        claim_id: &claim_text,
        generation: generation.get(),
        reason,
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical claim-recover request could not be serialized: {error}"
        ))
    })
}

fn canonical_transfer_claim_bytes(
    actor: &ActorMetadata,
    stage_id: StageId,
    claim_id: crate::ids::ClaimId,
    generation: crate::version::Generation,
    to_actor: &str,
    lease: LeaseDuration,
    reason: Option<&str>,
) -> Result<Vec<u8>, OlorError> {
    let stage_text = stage_id.to_string();
    let claim_text = claim_id.to_string();
    let canonical = CanonicalTransferClaimRequest {
        operation: TRANSFER_CLAIM_OPERATION,
        actor,
        stage_id: &stage_text,
        claim_id: &claim_text,
        generation: generation.get(),
        to_actor,
        lease_ms: lease.as_millis(),
        reason,
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical claim-transfer request could not be serialized: {error}"
        ))
    })
}

fn canonical_create_simple_claimed_task_bytes(
    actor: &ActorMetadata,
    work_item_id: WorkItemId,
    title: &str,
    description: Option<&str>,
    lease: LeaseDuration,
) -> Result<Vec<u8>, OlorError> {
    let work_item_text = work_item_id.to_string();
    let canonical = CanonicalCreateSimpleClaimedTaskRequest {
        operation: task::CREATE_TASK_OPERATION,
        actor,
        work_item_id: &work_item_text,
        title,
        description,
        simple: true,
        claim: true,
        lease_ms: lease.as_millis(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical simple claimed task request could not be serialized: {error}"
        ))
    })
}

// ---------------------------------------------------------------------------
// Row access owned by this slice
// ---------------------------------------------------------------------------

fn upsert_stage_assignment(
    conn: &Connection,
    db_path: &Path,
    stage: &StageRecord,
    assignee: &str,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_UPSERT_STAGE_ASSIGNMENT,
        params![
            stage.id.to_blob().to_vec(),
            stage.task_id.to_blob().to_vec(),
            assignee,
            now.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "assign a stage", error))
}

fn delete_stage_assignment(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_DELETE_STAGE_ASSIGNMENT,
        params![stage.to_blob().to_vec()],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "clear a stage assignment", error))
}

fn insert_supersession(
    conn: &Connection,
    db_path: &Path,
    superseded: &StageRecord,
    superseding: &StageRecord,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_SUPERSESSION,
        params![
            superseded.id.to_blob().to_vec(),
            superseding.id.to_blob().to_vec(),
            superseded.task_id.to_blob().to_vec(),
            now.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "record a stage supersession", error))
}

fn renew_claim_row(
    conn: &Connection,
    db_path: &Path,
    claim: &ClaimRecord,
    lease: LeaseDuration,
    expires_at_ms: Timestamp,
    now: Timestamp,
) -> Result<(), OlorError> {
    let renewed = conn
        .execute(
            SQL_RENEW_CLAIM,
            params![
                lease.as_millis(),
                now.unix_millis(),
                expires_at_ms.unix_millis(),
                claim.id.to_blob().to_vec()
            ],
        )
        .map_err(|error| super::conn::sql_failure(db_path, "renew a claim", error))?;
    if renewed != 1 {
        return Err(OlorError::conflict(
            "the claim was ended by another writer before it could be renewed",
        )
        .with_detail("reason", json!(execution::REASON_CLAIM_FENCED))
        .with_detail("entity", json!(crate::ids::ClaimId::ENTITY))
        .with_detail("id", json!(claim.id.to_string())));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Small shared helpers
// ---------------------------------------------------------------------------

fn actor_metadata(request: &ActorMetadata) -> Result<ActorMetadata, OlorError> {
    ActorMetadata::parse(
        request.actor.clone(),
        request.session.clone(),
        request.harness.clone(),
    )
}

fn idempotency_key(key: &IdempotencyKey) -> Result<IdempotencyKey, OlorError> {
    IdempotencyKey::parse(key.as_str())
        .map_err(|error| OlorError::usage(error.message().to_owned()))
}

/// Predecessors of `stage_id` that have no accepted attempt yet.
///
/// An explicit edge blocks regardless of the predecessor's `required` flag
/// (contract §1.6), so the decision is purely "was one attempt accepted", never
/// "did the caller mark it optional".
fn unmet_predecessors(
    conn: &Connection,
    db_path: &Path,
    stage: StageId,
    attempts_by_stage: &HashMap<StageId, Vec<AttemptRecord>>,
) -> Result<Vec<StageId>, OlorError> {
    let predecessors = stage::predecessor_stage_ids(conn, db_path, stage)?;
    Ok(predecessors
        .into_iter()
        .filter(|predecessor| {
            attempts_by_stage
                .get(predecessor)
                .is_none_or(|attempts| !attempts.iter().any(AttemptRecord::is_accepted))
        })
        .collect())
}

/// Release authority: the current open claim holder, or anyone who may edit the task.
///
/// Checked before task openness and claim fencing so an unauthorized actor
/// never learns `task_status`, `current_claim_id`, `current_generation`, or
/// who holds the claim.
fn require_release_authority(
    actor: &ActorMetadata,
    task: &TaskRecord,
    stage_id: StageId,
    open_claim: Option<&ClaimRecord>,
) -> Result<(), OlorError> {
    let role = roles::task_role(&actor.actor, &task.owner, &task.editors);
    if roles::may_edit(role) {
        return Ok(());
    }
    if open_claim.is_some_and(|claim| claim.holder.actor == actor.actor) {
        return Ok(());
    }
    Err(OlorError::invalid_transition(
        "only the current claim holder, the task owner, or an editor may release a claim",
    )
    .with_detail("reason", json!(roles::REASON_ACTOR_NOT_HOLDER_OR_EDITOR))
    .with_detail("stage_id", json!(stage_id.to_string())))
}

fn open_claim_error(stage_id: StageId, claim: &ClaimRecord) -> OlorError {
    OlorError::invalid_transition(format!(
        "stage {stage_id} has an open claim ({}); release, recover or transfer it first",
        claim.id
    ))
    .with_detail("reason", json!(execution::REASON_STAGE_HAS_ACTIVE_ATTEMPT))
    .with_detail("stage_id", json!(stage_id.to_string()))
    .with_detail("claim_id", json!(claim.id.to_string()))
    .with_detail("generation", json!(claim.generation.get()))
}

fn pending_review_error(stage_id: StageId, attempt: &AttemptRecord) -> OlorError {
    OlorError::conflict(format!("stage {stage_id} has an attempt awaiting review"))
        .with_detail("reason", json!(execution::REASON_STAGE_PENDING_REVIEW))
        .with_detail("stage_id", json!(stage_id.to_string()))
        .with_detail("attempt_id", json!(attempt.id.to_string()))
}
