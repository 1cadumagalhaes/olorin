//! Attempt submission, review (accept/reject), and terminal task closure —
//! **OWNER: review slice (Phase 3, Wave 2B)**.
//!
//! `docs/phase-3-contract.md` §1, §5-§10. Everything here runs inside the shared
//! idempotent mutation runner owned by [`super::Database`]; this module contains
//! SQL, authorization order and decoding only — no CLI text and no output.
//!
//! Frozen behaviour:
//!
//! * `stage submit` is fenced (`claim_id`, `generation`), holder-only and refuses
//!   a stale lease: an expired claim must be `recover`ed, `transfer`red or
//!   `release`d before its work can be submitted (contract §1.2);
//! * only `succeeded` submissions carry a review state; `failed` and `blocked`
//!   are terminal facts of the attempt itself and stay reviewless;
//! * `--self-accept` and `--complete-task` are atomic shortcuts of one
//!   transaction: authorization and completability are checked **before** the
//!   first write, so a refused shortcut leaves the claim open, the attempt
//!   `active`, the task open and **no** receipt behind;
//! * terminal closure (`task complete`/`fail`/`cancel`) is irreversible: it ends
//!   every open claim of the task (active or stale), interrupts their attempts,
//!   preserves `pending_review` attempts verbatim as historical facts, and makes
//!   every later `submit`/`accept`/`reject`/close answer `task_closed`;
//! * `task complete` is gated on every non-superseded `required` stage being
//!   accepted; optional stages and superseded definitions never block it
//!   (contract §1.6, §1.7).
//!
//! Review decisions are not confirmed by the receipt alone: `accept`/`reject`
//! re-read the attempt they wrote, and `submit` recomputes the task status and
//! the eligible stage set inside the same transaction, so a response never
//! describes a state the transaction did not reach.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::json;

use super::{Database, Mutation, execution, stage as stages, task as tasks};
use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{AttemptId, StageId, TaskId};
use crate::models::{
    AcceptAttemptRequest, ActorMetadata, AttemptInterruptionReason, AttemptRecord, ClaimEndReason,
    ClaimRecord, CloseTaskOutcome, CloseTaskRequest, RejectAttemptRequest, ReviewAttemptOutcome,
    SubmitAttemptOutcome, SubmitAttemptRequest, SubmitOutcomeKind, TaskClosureOutcomeKind,
    TaskRecord, TaskStatus, validate_optional_reason, validate_reason,
};
use crate::time::Timestamp;
use crate::verify::policy::PreparedPolicy;

/// Frozen operation id stored with every `stage submit` receipt.
pub(crate) const SUBMIT_ATTEMPT_OPERATION: &str = "stage.submit";

/// Frozen operation id stored with every `stage accept` receipt.
pub(crate) const ACCEPT_ATTEMPT_OPERATION: &str = "stage.accept";

/// Frozen operation id stored with every `stage reject` receipt.
pub(crate) const REJECT_ATTEMPT_OPERATION: &str = "stage.reject";

/// Frozen operation id stored with every `task complete` receipt.
pub(crate) const COMPLETE_TASK_OPERATION: &str = "task.complete";

/// Frozen operation id stored with every `task fail` receipt.
pub(crate) const FAIL_TASK_OPERATION: &str = "task.fail";

/// Frozen operation id stored with every `task cancel` receipt.
pub(crate) const CANCEL_TASK_OPERATION: &str = "task.cancel";

// ---------------------------------------------------------------------------
// SQL
// ---------------------------------------------------------------------------

// `claims_one_open_per_stage` serves the seek; `ended_at_ms IS NULL` keeps the
// guard, so a claim ended concurrently is never overwritten.
const SQL_END_SUBMITTED_CLAIM: &str = "UPDATE claims SET ended_at_ms = ?1, \
     end_reason = 'submitted', ended_by_actor = ?2, ended_by_session = ?3, \
     ended_by_harness = ?4 WHERE id = ?5 AND ended_at_ms IS NULL";

// A `failed`/`blocked` submission is reviewless: the `CHECK` constraint in the
// v3 DDL refuses any review column on it, which is why they are written as NULL
// rather than left to the previous (also NULL) values.
const SQL_SUBMIT_FAILED_ATTEMPT: &str = "UPDATE attempts SET lifecycle = 'submitted', \
     execution_outcome = ?1, outcome_reason = ?2, submitted_at_ms = ?3, \
     review_state = NULL, review_reason = NULL, reviewed_at_ms = NULL, \
     reviewed_by_actor = NULL, reviewed_by_session = NULL, reviewed_by_harness = NULL \
     WHERE id = ?4 AND lifecycle = 'active'";

// A plain `succeeded` submission waits for an approver.
const SQL_SUBMIT_PENDING_REVIEW_ATTEMPT: &str = "UPDATE attempts SET lifecycle = 'submitted', \
     execution_outcome = 'succeeded', outcome_reason = ?1, submitted_at_ms = ?2, \
     review_state = 'pending_review', review_reason = NULL, reviewed_at_ms = NULL, \
     reviewed_by_actor = NULL, reviewed_by_session = NULL, reviewed_by_harness = NULL \
     WHERE id = ?3 AND lifecycle = 'active'";

// `--self-accept`: submit and accept are one row write, so the attempt can never
// be observed as `pending_review` and then accepted by a second transaction.
const SQL_SUBMIT_SELF_ACCEPTED_ATTEMPT: &str = "UPDATE attempts SET lifecycle = 'submitted', \
     execution_outcome = 'succeeded', outcome_reason = ?1, submitted_at_ms = ?2, \
     review_state = 'accepted', review_reason = NULL, reviewed_at_ms = ?2, \
     reviewed_by_actor = ?3, reviewed_by_session = ?4, reviewed_by_harness = ?5 \
     WHERE id = ?6 AND lifecycle = 'active'";

// The partial unique index `attempts_one_pending_review_per_stage` is what makes
// the `review_state = 'pending_review'` guard sufficient here.
const SQL_ACCEPT_ATTEMPT: &str = "UPDATE attempts SET review_state = 'accepted', \
     review_reason = ?1, reviewed_at_ms = ?2, reviewed_by_actor = ?3, \
     reviewed_by_session = ?4, reviewed_by_harness = ?5 \
     WHERE id = ?6 AND review_state = 'pending_review'";

const SQL_REJECT_ATTEMPT: &str = "UPDATE attempts SET review_state = 'rejected', \
     review_reason = ?1, reviewed_at_ms = ?2, reviewed_by_actor = ?3, \
     reviewed_by_session = ?4, reviewed_by_harness = ?5 \
     WHERE id = ?6 AND review_state = 'pending_review'";

const SQL_INSERT_TASK_CLOSURE: &str = "INSERT INTO task_closures \
     (task_id, outcome, reason, closed_at_ms, closed_by_actor, closed_by_session, \
      closed_by_harness) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)";

// ---------------------------------------------------------------------------
// Canonical request bytes (§6.3 replay comparison)
// ---------------------------------------------------------------------------

fn is_false(value: &bool) -> bool {
    !*value
}

/// Canonical `stage submit` bytes: fixed field order, pre-v6 fields first and
/// v6 optional/default-false fields skipped when absent so pre-v6 receipts replay.
#[derive(Serialize)]
struct CanonicalSubmitAttemptRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: String,
    claim_id: String,
    generation: i64,
    outcome: &'a str,
    reason: Option<&'a str>,
    self_accept: bool,
    complete_task: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    blocker_class: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unblock_action: Option<&'a str>,
    #[serde(skip_serializing_if = "is_false")]
    no_evidence: bool,
}

fn canonical_submit_bytes(
    actor: &ActorMetadata,
    request: &SubmitAttemptRequest,
    reason: Option<&str>,
) -> Result<Vec<u8>, OlorError> {
    let canonical = CanonicalSubmitAttemptRequest {
        operation: SUBMIT_ATTEMPT_OPERATION,
        actor,
        stage_id: request.stage_id.to_string(),
        claim_id: request.claim_id.to_string(),
        generation: request.generation.get(),
        outcome: request.outcome.as_str(),
        reason,
        self_accept: request.self_accept,
        complete_task: request.complete_task,
        blocker_class: request
            .blocker_class
            .map(crate::models::BlockerClass::as_str),
        unblock_action: request.unblock_action.as_deref(),
        no_evidence: request.no_evidence,
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-submit request could not be serialized: {error}"
        ))
    })
}

/// Canonical `stage accept` bytes.
#[derive(Serialize)]
struct CanonicalReviewAttemptRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    stage_id: String,
    attempt_id: String,
    reason: Option<&'a str>,
}

fn canonical_review_bytes(
    operation: &str,
    actor: &ActorMetadata,
    stage_id: StageId,
    attempt_id: AttemptId,
    reason: Option<&str>,
) -> Result<Vec<u8>, OlorError> {
    let canonical = CanonicalReviewAttemptRequest {
        operation,
        actor,
        stage_id: stage_id.to_string(),
        attempt_id: attempt_id.to_string(),
        reason,
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical stage-{operation} request could not be serialized: {error}"
        ))
    })
}

/// Canonical `task complete`/`fail`/`cancel` bytes. The operation discriminator
/// is part of the bytes, so the same key reused for a different closure outcome
/// is a conflict even when the request body is otherwise identical.
#[derive(Serialize)]
struct CanonicalCloseTaskRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    task_id: String,
    outcome: &'a str,
    reason: Option<&'a str>,
    expected_version: i64,
}

fn canonical_close_bytes(
    operation: &str,
    actor: &ActorMetadata,
    request: &CloseTaskRequest,
    reason: Option<&str>,
) -> Result<Vec<u8>, OlorError> {
    let canonical = CanonicalCloseTaskRequest {
        operation,
        actor,
        task_id: request.task_id.to_string(),
        outcome: request.outcome.as_str(),
        reason,
        expected_version: request.expected_version.get(),
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical task-closure request could not be serialized: {error}"
        ))
    })
}

// ---------------------------------------------------------------------------
// Verbs
// ---------------------------------------------------------------------------

/// Validated `stage submit` fields shared by replay preflight and the mutation.
struct PreparedSubmitRequest {
    actor: ActorMetadata,
    key: IdempotencyKey,
    request_bytes: Vec<u8>,
    reason: Option<String>,
    waiver_reason: Option<String>,
}

/// Read-only receipt lookup used before any fingerprint work.
fn replay_receipt<T: serde::de::DeserializeOwned>(
    conn: &Connection,
    db_path: &Path,
    operation: &str,
    key: &str,
    request_bytes: &[u8],
) -> Result<Option<T>, OlorError> {
    let Some(stored) = super::receipt(conn, db_path, key)? else {
        return Ok(None);
    };
    if stored.operation != operation || stored.request_bytes != request_bytes {
        return Err(OlorError::idempotency_conflict(
            key,
            &stored.operation,
            operation,
        ));
    }
    super::decode_receipt(&stored).map(Some)
}

fn prepare_submit_request(
    request: &SubmitAttemptRequest,
) -> Result<PreparedSubmitRequest, OlorError> {
    let actor = ActorMetadata::parse(
        request.actor.actor.clone(),
        request.actor.session.clone(),
        request.actor.harness.clone(),
    )?;
    let key = IdempotencyKey::parse(request.idempotency_key.as_str())
        .map_err(|error| OlorError::usage(error.message().to_owned()))?;
    if request.no_evidence && request.outcome != SubmitOutcomeKind::Succeeded {
        return Err(
            OlorError::usage("--no-evidence is only valid with succeeded")
                .with_detail("field", json!("no_evidence")),
        );
    }
    let waiver_reason = if request.no_evidence {
        Some(validate_reason(request.reason.as_deref().ok_or_else(
            || {
                OlorError::usage("--no-evidence requires --reason")
                    .with_detail("field", json!("reason"))
            },
        )?)?)
    } else {
        None
    };
    let reason = match request.outcome {
        SubmitOutcomeKind::Failed | SubmitOutcomeKind::Blocked => Some(validate_reason(
            request.reason.as_deref().ok_or_else(|| {
                OlorError::usage("reason is required for failed or blocked submissions")
                    .with_detail("field", json!("reason"))
            })?,
        )?),
        SubmitOutcomeKind::Succeeded => validate_optional_reason(request.reason.as_deref())?,
    };
    match request.outcome {
        SubmitOutcomeKind::Blocked => {
            if request.blocker_class != Some(crate::models::BlockerClass::External) {
                return Err(OlorError::usage(
                    "blocked submissions require an external blocker class",
                )
                .with_detail("field", json!("blocker_class")));
            }
            let action = crate::models::validate_unblock_action(
                request.unblock_action.as_deref().ok_or_else(|| {
                    OlorError::usage("unblock action is required for blocked submissions")
                        .with_detail("field", json!("unblock_action"))
                })?,
            )?;
            if Some(action.as_str()) == reason.as_deref() {
                return Err(OlorError::usage("unblock action must differ from reason")
                    .with_detail("field", json!("unblock_action")));
            }
        }
        SubmitOutcomeKind::Succeeded | SubmitOutcomeKind::Failed => {
            if request.unblock_action.is_some() {
                return Err(OlorError::usage(
                    "--unblock-action is only valid for blocked submissions",
                )
                .with_detail("field", json!("unblock_action")));
            }
            if request.blocker_class.is_some() {
                return Err(OlorError::usage(
                    "--blocker-class is only valid for blocked submissions",
                )
                .with_detail("field", json!("blocker_class")));
            }
        }
    }
    if request.complete_task && !request.self_accept {
        return Err(OlorError::usage("--complete-task requires --self-accept")
            .with_detail("field", json!("complete_task")));
    }
    if request.self_accept && request.outcome != SubmitOutcomeKind::Succeeded {
        return Err(
            OlorError::usage("--self-accept requires --outcome succeeded")
                .with_detail("field", json!("self_accept")),
        );
    }
    let request_bytes = canonical_submit_bytes(&actor, request, reason.as_deref())?;
    Ok(PreparedSubmitRequest {
        actor,
        key,
        request_bytes,
        reason,
        waiver_reason,
    })
}

impl Database {
    /// Submit the caller's fenced claim with an execution outcome.
    ///
    /// `--self-accept` and `--complete-task` are checked before the first write,
    /// so a refused shortcut changes nothing at all.
    pub fn submit_attempt(
        &mut self,
        request: &SubmitAttemptRequest,
    ) -> Result<SubmitAttemptOutcome, OlorError> {
        self.submit_attempt_inner(request, None)
    }

    /// Submit with the stage-verification preflight already evaluated outside
    /// the transaction. The closure only reads precomputed inputs.
    pub fn submit_attempt_with_verification(
        &mut self,
        request: &SubmitAttemptRequest,
        verification: PreparedPolicy,
    ) -> Result<SubmitAttemptOutcome, OlorError> {
        self.submit_attempt_inner(request, Some(&verification))
    }

    /// Read-only replay check that performs no fingerprint, parser or artifact
    /// work on a hit. The mutation repeats the check inside its transaction.
    pub fn submit_attempt_replay(
        &self,
        request: &SubmitAttemptRequest,
    ) -> Result<Option<SubmitAttemptOutcome>, OlorError> {
        let prepared = prepare_submit_request(request)?;
        replay_receipt(
            &self.conn,
            &self.db_path,
            SUBMIT_ATTEMPT_OPERATION,
            prepared.key.as_str(),
            &prepared.request_bytes,
        )
    }

    fn submit_attempt_inner(
        &mut self,
        request: &SubmitAttemptRequest,
        verification: Option<&PreparedPolicy>,
    ) -> Result<SubmitAttemptOutcome, OlorError> {
        let PreparedSubmitRequest {
            actor,
            key,
            request_bytes,
            reason,
            waiver_reason,
        } = prepare_submit_request(request)?;
        let outcome = self.mutate_idempotent(
            SUBMIT_ATTEMPT_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let stage = stages::load_stage(conn, db_path, request.stage_id)?
                    .ok_or_else(|| stages::stage_not_found(request.stage_id))?;
                let task = tasks::load_task(conn, db_path, stage.task_id)?
                    .ok_or_else(|| stages::task_not_found(stage.task_id))?;
                let task_status = execution::load_task_closure(conn, db_path, task.id)?;
                crate::execution::require_task_open(&task, &task_status)?;

                // Fencing, holder and lease, in contract order: identity first
                // (a recovered or transferred stage rejects the previous holder
                // even while their own lease still looks valid), then the holder,
                // then staleness — an expired claim cannot be resurrected by
                // submitting it (contract §1.1, §1.2).
                let open_claim =
                    execution::load_open_claim_for_stage(conn, db_path, stage.id, now)?;
                let claim = crate::execution::require_claim_fenced(
                    stage.id,
                    open_claim.as_ref(),
                    request.claim_id,
                    request.generation,
                )?
                .clone();
                crate::execution::require_claim_holder(&claim, &actor.actor)?;
                crate::execution::require_claim_not_stale(&claim, now)?;
                // Authorization of the shortcuts happens before any write, so a
                // non-approver or non-owner never sees a half-applied submission.
                if request.self_accept {
                    crate::execution::require_approver(&actor.actor, &stage, &task)?;
                }
                if request.complete_task {
                    require_task_owner(&actor, &task)?;
                }
                if request.outcome == SubmitOutcomeKind::Succeeded && !request.no_evidence {
                    let count: i64 = conn.query_row("SELECT COUNT(*) FROM evidence WHERE attempt_id=?1", [claim.attempt_id.to_blob().to_vec()], |row| row.get(0))
                        .map_err(|e| super::conn::sql_failure(db_path, "count attempt evidence", e))?;
                    if count == 0 {
                        return Err(OlorError::invalid_transition("succeeded submissions require evidence")
                            .with_detail("reason", json!("evidence_required"))
                            .with_detail("attempt_id", json!(claim.attempt_id.to_string()))
                            .with_detail("stage_id", json!(stage.id.to_string()))
                            .with_detail("evidence_count", json!(0))
                            .with_next_action("evidence-add", "olor evidence add --attempt <ATTEMPT> --kind <KIND> --ref <TEXT>")
                            .with_next_action("no-evidence", "olor stage submit <STAGE> --outcome succeeded --no-evidence --reason <TEXT>"));
                    }
                }

                if let Some(verification) = verification
                    && let Err(refusal) =
                        crate::verify::policy::evaluate_prepared(verification, now)
                {
                    return Err(crate::verify::policy::refusal_error(
                        verification,
                        refusal.reason,
                    ));
                }

                if let Some(reason) = waiver_reason.as_deref() {
                    conn.execute("INSERT INTO attempt_evidence_waivers(attempt_id,reason,waived_at_ms,waived_by_actor,waived_by_session,waived_by_harness) VALUES(?1,?2,?3,?4,?5,?6)", params![claim.attempt_id.to_blob().to_vec(), reason, now.unix_millis(), actor.actor, actor.session, actor.harness])
                        .map_err(|e| super::conn::sql_failure(db_path, "record evidence waiver", e))?;
                }
                end_submitted_claim(conn, db_path, &claim, &actor, now)?;
                match (request.outcome, request.self_accept) {
                    (SubmitOutcomeKind::Failed | SubmitOutcomeKind::Blocked, _) => {
                        let submitted = conn
                            .execute(
                                SQL_SUBMIT_FAILED_ATTEMPT,
                                params![
                                    request.outcome.as_str(),
                                    reason,
                                    now.unix_millis(),
                                    claim.attempt_id.to_blob().to_vec()
                                ],
                            )
                            .map_err(|error| {
                                super::conn::sql_failure(db_path, "submit an attempt", error)
                            })?;
                        require_one_row(submitted, claim.attempt_id, "attempt_not_active")?;
                        if request.outcome == SubmitOutcomeKind::Blocked {
                            conn.execute(
                                "INSERT INTO attempt_blockers (attempt_id, class, unblock_action, recorded_at_ms, recorded_by_actor, recorded_by_session, recorded_by_harness) VALUES (?1, 'external', ?2, ?3, ?4, ?5, ?6)",
                                params![claim.attempt_id.to_blob().to_vec(), request.unblock_action.as_deref(), now.unix_millis(), actor.actor, actor.session, actor.harness],
                            ).map_err(|error| super::conn::sql_failure(db_path, "record attempt blocker", error))?;
                        }
                    }
                    (SubmitOutcomeKind::Succeeded, false) => {
                        let submitted = conn
                            .execute(
                                SQL_SUBMIT_PENDING_REVIEW_ATTEMPT,
                                params![
                                    reason,
                                    now.unix_millis(),
                                    claim.attempt_id.to_blob().to_vec()
                                ],
                            )
                            .map_err(|error| {
                                super::conn::sql_failure(db_path, "submit an attempt", error)
                            })?;
                        require_one_row(submitted, claim.attempt_id, "attempt_not_active")?;
                    }
                    (SubmitOutcomeKind::Succeeded, true) => {
                        let submitted = conn
                            .execute(
                                SQL_SUBMIT_SELF_ACCEPTED_ATTEMPT,
                                params![
                                    reason,
                                    now.unix_millis(),
                                    actor.actor,
                                    actor.session,
                                    actor.harness,
                                    claim.attempt_id.to_blob().to_vec()
                                ],
                            )
                            .map_err(|error| {
                                super::conn::sql_failure(
                                    db_path,
                                    "submit and accept an attempt",
                                    error,
                                )
                            })?;
                        require_one_row(submitted, claim.attempt_id, "attempt_not_active")?;
                    }
                }

                // `--complete-task`: the attempt written above is already part of
                // the task's attempt history, so the accepted set includes this
                // stage. A refusal here rolls the whole transaction back — no
                // claim end, no submission, no acceptance, no receipt.
                if request.complete_task {
                    require_task_completable(conn, db_path, &task)?;
                    execution::invalidate_open_claims_for_task(
                        conn,
                        db_path,
                        task.id,
                        ClaimEndReason::TaskCompleted,
                        AttemptInterruptionReason::TaskCompleted,
                        &actor,
                        now,
                    )?;
                    insert_task_closure(
                        conn,
                        db_path,
                        task.id,
                        TaskClosureOutcomeKind::Completed.as_str(),
                        None,
                        &actor,
                        now,
                    )?;
                    clear_task_deferrals(conn, db_path, task.id)?;
                    let version = tasks::next_version(task.version)?;
                    tasks::set_task_version(conn, db_path, task.id, version)?;
                }

                // Same transaction, so the response's status and eligibility are
                // exactly the ones this write produced.
                let task_status = execution::load_task_closure(conn, db_path, task.id)?;
                let eligible_stage_ids =
                    eligible_stage_ids(conn, db_path, task.id, &task_status, now)?;
                let attempt_id = claim.attempt_id;
                let attempt = execution::load_attempt_by_id(conn, db_path, attempt_id)?
                    .ok_or_else(|| {
                        OlorError::internal(
                            "the submitted attempt disappeared inside its transaction",
                        )
                    })?;
                // The claim the caller fenced is reported as it now stands: ended
                // by this submission, at this transaction's instant.
                let ended_claim = ClaimRecord {
                    status: crate::models::ClaimStatus::Ended {
                        end_reason: ClaimEndReason::Submitted,
                        ended_at_ms: now,
                        ended_by: actor.clone(),
                    },
                    ..claim
                };
                Ok(SubmitAttemptOutcome {
                    claim: ended_claim,
                    attempt,
                    task_status,
                    eligible_stage_ids,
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

    /// Accept a `pending_review` attempt.
    ///
    /// The approver check comes **first**: a non-approver learns nothing about
    /// whether the task is open, the attempt exists or it is still pending.
    pub fn accept_attempt(
        &mut self,
        request: &AcceptAttemptRequest,
    ) -> Result<ReviewAttemptOutcome, OlorError> {
        self.accept_attempt_inner(request, Ok(None))
    }

    /// Accept with a precomputed stage-verification preflight. Any preflight
    /// error (fingerprint/path/artifact) is withheld until the approver check
    /// and attempt validation have passed inside the transaction.
    pub fn accept_attempt_with_verification(
        &mut self,
        request: &AcceptAttemptRequest,
        verification: Result<Option<PreparedPolicy>, OlorError>,
    ) -> Result<ReviewAttemptOutcome, OlorError> {
        self.accept_attempt_inner(request, verification)
    }

    /// Read-only receipt replay check for `stage accept` (no fingerprint work).
    pub fn accept_attempt_replay(
        &self,
        request: &AcceptAttemptRequest,
    ) -> Result<Option<ReviewAttemptOutcome>, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let reason = validate_optional_reason(request.reason.as_deref())?;
        let request_bytes = canonical_review_bytes(
            ACCEPT_ATTEMPT_OPERATION,
            &actor,
            request.stage_id,
            request.attempt_id,
            reason.as_deref(),
        )?;
        replay_receipt(
            &self.conn,
            &self.db_path,
            ACCEPT_ATTEMPT_OPERATION,
            key.as_str(),
            &request_bytes,
        )
    }

    fn accept_attempt_inner(
        &mut self,
        request: &AcceptAttemptRequest,
        verification: Result<Option<PreparedPolicy>, OlorError>,
    ) -> Result<ReviewAttemptOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let reason = validate_optional_reason(request.reason.as_deref())?;
        let request_bytes = canonical_review_bytes(
            ACCEPT_ATTEMPT_OPERATION,
            &actor,
            request.stage_id,
            request.attempt_id,
            reason.as_deref(),
        )?;

        let outcome = self.mutate_idempotent(
            ACCEPT_ATTEMPT_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let (verification, preflight_error) = match verification {
                    Ok(verification) => (verification, None),
                    Err(error) => (None, Some(error)),
                };
                review_attempt(
                    conn,
                    db_path,
                    &actor,
                    request.stage_id,
                    request.attempt_id,
                    ReviewDecision::Accept(reason.as_deref()),
                    verification.as_ref(),
                    preflight_error,
                    now,
                )
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = outcome;
        value.replayed = replayed;
        Ok(value)
    }

    /// Reject a `pending_review` attempt; a reason is required.
    ///
    /// The attempt row is rewritten in place with `review_state = 'rejected'`,
    /// and every other field it carries stays exactly as submitted: a rejection
    /// is a review fact, not a rewrite of execution history.
    pub fn reject_attempt(
        &mut self,
        request: &RejectAttemptRequest,
    ) -> Result<ReviewAttemptOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let reason = validate_reason(&request.reason)?;
        let request_bytes = canonical_review_bytes(
            REJECT_ATTEMPT_OPERATION,
            &actor,
            request.stage_id,
            request.attempt_id,
            Some(&reason),
        )?;

        let outcome = self.mutate_idempotent(
            REJECT_ATTEMPT_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                review_attempt(
                    conn,
                    db_path,
                    &actor,
                    request.stage_id,
                    request.attempt_id,
                    ReviewDecision::Reject(&reason),
                    None,
                    None,
                    now,
                )
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = outcome;
        value.replayed = replayed;
        Ok(value)
    }

    /// Irreversibly close a task as `completed`, `failed` or `cancelled`.
    ///
    /// Closure ends every open claim of the task (active or stale) and
    /// interrupts their attempts; already-submitted `pending_review` attempts are
    /// left untouched as historical facts (contract §1.3).
    pub fn close_task(
        &mut self,
        request: &CloseTaskRequest,
    ) -> Result<CloseTaskOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let outcome = request.outcome;
        let reason = match outcome {
            TaskClosureOutcomeKind::Completed => {
                validate_optional_reason(request.reason.as_deref())?
            }
            TaskClosureOutcomeKind::Failed | TaskClosureOutcomeKind::Cancelled => Some(
                validate_reason(request.reason.as_deref().ok_or_else(|| {
                    OlorError::usage("reason is required for failed or cancelled tasks")
                        .with_detail("field", json!("reason"))
                })?)?,
            ),
        };
        let operation = match outcome {
            TaskClosureOutcomeKind::Completed => COMPLETE_TASK_OPERATION,
            TaskClosureOutcomeKind::Failed => FAIL_TASK_OPERATION,
            TaskClosureOutcomeKind::Cancelled => CANCEL_TASK_OPERATION,
        };
        let request_bytes = canonical_close_bytes(operation, &actor, request, reason.as_deref())?;

        let outcome = self.mutate_idempotent(
            operation,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                let mut task = tasks::load_task(conn, db_path, request.task_id)?
                    .ok_or_else(|| stages::task_not_found(request.task_id))?;
                // Owner first: a non-owner learns nothing about the task's
                // status, version or outstanding stages.
                require_task_owner(&actor, &task)?;
                let task_status = execution::load_task_closure(conn, db_path, task.id)?;
                crate::execution::require_task_open(&task, &task_status)?;
                tasks::require_expected_version(
                    TaskId::ENTITY,
                    request.task_id,
                    request.expected_version,
                    task.version,
                )?;
                if matches!(outcome, TaskClosureOutcomeKind::Completed) {
                    require_task_completable(conn, db_path, &task)?;
                }

                let (end_reason, interruption_reason) = match outcome {
                    TaskClosureOutcomeKind::Completed => (
                        ClaimEndReason::TaskCompleted,
                        AttemptInterruptionReason::TaskCompleted,
                    ),
                    TaskClosureOutcomeKind::Failed => (
                        ClaimEndReason::TaskFailed,
                        AttemptInterruptionReason::TaskFailed,
                    ),
                    TaskClosureOutcomeKind::Cancelled => (
                        ClaimEndReason::TaskCancelled,
                        AttemptInterruptionReason::TaskCancelled,
                    ),
                };
                let invalidated_claim_ids = execution::invalidate_open_claims_for_task(
                    conn,
                    db_path,
                    task.id,
                    end_reason,
                    interruption_reason,
                    &actor,
                    now,
                )?;
                insert_task_closure(
                    conn,
                    db_path,
                    task.id,
                    outcome.as_str(),
                    reason.as_deref(),
                    &actor,
                    now,
                )?;
                clear_task_deferrals(conn, db_path, task.id)?;
                let version = tasks::next_version(task.version)?;
                tasks::set_task_version(conn, db_path, task.id, version)?;
                task.version = version;

                let status = execution::load_task_closure(conn, db_path, task.id)?;
                Ok(CloseTaskOutcome {
                    task,
                    status,
                    invalidated_claim_ids,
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

fn clear_task_deferrals(
    conn: &Connection,
    db_path: &Path,
    task_id: TaskId,
) -> Result<(), OlorError> {
    conn.execute(
        "DELETE FROM task_deferrals WHERE task_id = ?1",
        params![task_id.to_blob().to_vec()],
    )
    .map_err(|error| super::conn::sql_failure(db_path, "clear task deferrals", error))?;
    conn.execute(
        "DELETE FROM stage_deferrals WHERE task_id = ?1",
        params![task_id.to_blob().to_vec()],
    )
    .map_err(|error| super::conn::sql_failure(db_path, "clear stage deferrals", error))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared steps
// ---------------------------------------------------------------------------

/// The two review directions, with the reason each of them carries.
///
/// Keeping them in one type is what lets `accept` and `reject` share a single
/// check sequence: the statement and the reason are decided together, so the two
/// verbs can never drift into different check orders.
enum ReviewDecision<'a> {
    /// `stage accept`: an optional reason.
    Accept(Option<&'a str>),
    /// `stage reject`: a mandatory, already-validated reason.
    Reject(&'a str),
}

impl<'a> ReviewDecision<'a> {
    const fn statement(&self) -> &'static str {
        match self {
            Self::Accept(_) => SQL_ACCEPT_ATTEMPT,
            Self::Reject(_) => SQL_REJECT_ATTEMPT,
        }
    }

    const fn reason(&self) -> Option<&'a str> {
        match self {
            Self::Accept(reason) => *reason,
            Self::Reject(reason) => Some(*reason),
        }
    }
}

/// The shared accept/reject body: identical check order in both directions, so
/// the two verbs can never disagree about *why* a review is refused.
///
/// 1. load the stage and its task (`unknown_stage` when the stage is unknown);
/// 2. [`crate::execution::require_approver`] — before anything else is revealed;
/// 3. task open (`task_closed`);
/// 4. the attempt exists (`unknown_attempt`);
/// 5. it belongs to the named stage (`attempt_not_in_stage`);
/// 6. it is still `pending_review` (`attempt_not_pending_review`).
///
/// Rejections are additionally guaranteed a non-empty reason by the caller, and
/// the v3 `CHECK` constraint refuses a rejected attempt without one.
#[allow(clippy::too_many_arguments)]
fn review_attempt(
    conn: &Connection,
    db_path: &Path,
    actor: &ActorMetadata,
    stage_id: StageId,
    attempt_id: AttemptId,
    decision: ReviewDecision<'_>,
    verification: Option<&PreparedPolicy>,
    preflight_error: Option<OlorError>,
    now: Timestamp,
) -> Result<ReviewAttemptOutcome, OlorError> {
    let stage = stages::load_stage(conn, db_path, stage_id)?
        .ok_or_else(|| stages::stage_not_found(stage_id))?;
    let task = tasks::load_task(conn, db_path, stage.task_id)?
        .ok_or_else(|| stages::task_not_found(stage.task_id))?;
    crate::execution::require_approver(&actor.actor, &stage, &task)?;

    let task_status = execution::load_task_closure(conn, db_path, task.id)?;
    crate::execution::require_task_open(&task, &task_status)?;

    let attempt = execution::load_attempt_by_id(conn, db_path, attempt_id)?.ok_or_else(|| {
        OlorError::not_found(AttemptId::ENTITY, attempt_id)
            .with_detail("reason", json!("unknown_attempt"))
    })?;
    if attempt.stage_id != stage_id {
        return Err(OlorError::not_found(AttemptId::ENTITY, attempt_id)
            .with_detail("reason", json!("attempt_not_in_stage"))
            .with_detail("stage_id", json!(stage_id.to_string()))
            .with_detail("attempt_stage_id", json!(attempt.stage_id.to_string())));
    }
    if !attempt.is_pending_review() {
        return Err(
            OlorError::invalid_transition("attempt is not pending review")
                .with_detail("reason", json!("attempt_not_pending_review"))
                .with_detail("attempt_id", json!(attempt.id.to_string())),
        );
    }
    // Only after approver authorization and attempt validation does an accept
    // expose a preflight path/fingerprint/artifact failure.
    if let Some(error) = preflight_error {
        return Err(error);
    }
    if let Some(verification) = verification
        && let Err(refusal) = crate::verify::policy::evaluate_prepared(verification, now)
    {
        return Err(crate::verify::policy::refusal_error(
            verification,
            refusal.reason,
        ));
    }

    let reviewed = conn
        .execute(
            decision.statement(),
            params![
                decision.reason(),
                now.unix_millis(),
                actor.actor,
                actor.session,
                actor.harness,
                attempt_id.to_blob().to_vec()
            ],
        )
        .map_err(|error| super::conn::sql_failure(db_path, "review an attempt", error))?;
    require_one_row(reviewed, attempt_id, "attempt_not_pending_review")?;

    let attempt = execution::load_attempt_by_id(conn, db_path, attempt_id)?.ok_or_else(|| {
        OlorError::internal("the reviewed attempt disappeared inside its transaction")
    })?;
    let eligible_stage_ids = eligible_stage_ids(conn, db_path, task.id, &task_status, now)?;
    Ok(ReviewAttemptOutcome {
        attempt,
        eligible_stage_ids,
        replayed: false,
    })
}

/// End the claim that fenced this submission.
fn end_submitted_claim(
    conn: &Connection,
    db_path: &Path,
    claim: &ClaimRecord,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<(), OlorError> {
    let ended = conn
        .execute(
            SQL_END_SUBMITTED_CLAIM,
            params![
                now.unix_millis(),
                actor.actor,
                actor.session,
                actor.harness,
                claim.id.to_blob().to_vec()
            ],
        )
        .map_err(|error| super::conn::sql_failure(db_path, "end a submitted claim", error))?;
    if ended == 1 {
        return Ok(());
    }
    Err(no_matching_row(claim.id, "claim_not_open"))
}

/// A guarded `UPDATE` that matched no row contradicts the checks that ran just
/// before it inside the same transaction, so it is reported as a conflict rather
/// than as a silent success.
fn require_one_row(affected: usize, attempt_id: AttemptId, reason: &str) -> Result<(), OlorError> {
    if affected == 1 {
        return Ok(());
    }
    Err(no_matching_row(attempt_id, reason))
}

fn no_matching_row(id: impl std::fmt::Display, reason: &str) -> OlorError {
    OlorError::conflict("the row was changed by another writer; reload and retry")
        .with_detail("reason", json!(reason))
        .with_detail("id", json!(id.to_string()))
}

/// Insert the terminal closure row of a task.
fn insert_task_closure(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    outcome: &str,
    reason: Option<&str>,
    actor: &ActorMetadata,
    now: Timestamp,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_TASK_CLOSURE,
        params![
            task.to_blob().to_vec(),
            outcome,
            reason,
            now.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "record a task closure", error))
}

/// Authorization step of terminal closure and `--complete-task`: owner only.
///
/// Editors edit the graph; only the owner decides that a task is over.
fn require_task_owner(actor: &ActorMetadata, task: &TaskRecord) -> Result<(), OlorError> {
    let role = crate::roles::task_role(&actor.actor, &task.owner, &task.editors);
    if crate::roles::may_manage_roles(role) {
        return Ok(());
    }
    Err(
        OlorError::invalid_transition("only the task owner may complete or close a task")
            .with_detail("reason", json!(crate::roles::REASON_ACTOR_NOT_OWNER))
            .with_detail("task_id", json!(task.id.to_string())),
    )
}

/// The stages of `task` that hold at least one accepted attempt.
fn accepted_stages(attempts: &HashMap<StageId, Vec<AttemptRecord>>) -> HashSet<StageId> {
    attempts
        .iter()
        .filter(|(_, attempts)| attempts.iter().any(AttemptRecord::is_accepted))
        .map(|(stage_id, _)| *stage_id)
        .collect()
}

/// Require every non-superseded `required` stage of the task to be accepted.
///
/// Read inside the caller's transaction, so a shortcut that submits and completes
/// in one step judges the history that step just wrote.
fn require_task_completable(
    conn: &Connection,
    db_path: &Path,
    task: &TaskRecord,
) -> Result<(), OlorError> {
    let stages = tasks::stages_of(conn, db_path, task.id)?;
    let supersessions = execution::load_task_supersessions(conn, db_path, task.id)?;
    let attempts = execution::load_task_attempts(conn, db_path, task.id)?;
    let accepted = accepted_stages(&attempts);
    crate::execution::check_task_completable(task, &stages, &supersessions, &accepted)
}

/// Recompute the eligible stage set of a task inside the caller's transaction.
///
/// Every read the evaluator needs is one indexed task-scoped statement, so this
/// is six queries regardless of how many stages the task has.
fn eligible_stage_ids(
    conn: &Connection,
    db_path: &Path,
    task: TaskId,
    task_status: &TaskStatus,
    now: Timestamp,
) -> Result<Vec<StageId>, OlorError> {
    let stages = tasks::stages_of(conn, db_path, task)?;
    let dependencies = tasks::dependencies_of(conn, db_path, task)?;
    let assignments = execution::load_task_assignments(conn, db_path, task)?;
    let supersessions = execution::load_task_supersessions(conn, db_path, task)?;
    let open_claims = execution::load_open_claims_for_task(conn, db_path, task, now)?;
    let attempts = execution::load_task_attempts(conn, db_path, task)?;
    let task_deferral = execution::load_task_deferral(conn, db_path, task)?;
    let stage_deferrals = execution::load_stage_deferrals_for_task(conn, db_path, task)?;
    let (eligible, _summaries) = crate::execution::evaluate_task_eligibility(
        task_status,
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
    Ok(eligible)
}

/// Load one stage definition — used by tests only.
#[cfg(test)]
fn stage_record(conn: &Connection, db_path: &Path, stage: StageId) -> crate::models::StageRecord {
    stages::load_stage(conn, db_path, stage)
        .expect("load a stage")
        .expect("the stage exists")
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::{fs, process};

    use serde_json::Value;

    use crate::error::ErrorCode;
    use crate::ids::ClaimId;
    use crate::models::{
        AttemptLifecycle, AttemptSubmission, ClaimStatus, ReviewState, StageDefinitionSnapshot,
        StageRecord,
    };
    use crate::time::LeaseDuration;
    use crate::version::Version;

    const WORK_ITEM: [u8; 16] = [1_u8; 16];
    const TASK: [u8; 16] = [2_u8; 16];
    const STAGE_A: [u8; 16] = [3_u8; 16];
    const STAGE_B: [u8; 16] = [4_u8; 16];
    const STAGE_C: [u8; 16] = [5_u8; 16];

    const OWNER: &str = "agent-1";
    const APPROVER: &str = "reviewer";
    const STRANGER: &str = "agent-2";

    /// A unique temporary directory; nothing is written outside it.
    struct Scratch {
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.subsec_nanos())
                .unwrap_or_default();
            let path = std::env::temp_dir().join(format!(
                "olorin-phase3-review-{}-{unique}-{nanos}",
                process::id()
            ));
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

    fn task_id() -> TaskId {
        TaskId::from_blob(&TASK).expect("task id")
    }

    fn stage_a() -> StageId {
        StageId::from_blob(&STAGE_A).expect("stage id")
    }

    fn stage_b() -> StageId {
        StageId::from_blob(&STAGE_B).expect("stage id")
    }

    fn stage_c() -> StageId {
        StageId::from_blob(&STAGE_C).expect("stage id")
    }

    fn actor(name: &str) -> ActorMetadata {
        ActorMetadata::parse(name, None, None).expect("valid actor name")
    }

    fn key() -> IdempotencyKey {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        IdempotencyKey::parse(&format!("phase3-review-{}-{unique}", process::id()))
            .expect("valid idempotency key")
    }

    fn version(value: i64) -> Version {
        Version::new(value).expect("positive version")
    }

    /// The default fixture: a task owned by `agent-1` with `reviewer` as its
    /// default approver, one **required** stage `A`, and one **optional** stage
    /// `B` that depends on `A`.
    struct Fixture {
        /// Held only so the temporary directory outlives the database file.
        _scratch: Scratch,
        db: Database,
    }

    impl Fixture {
        fn new() -> Self {
            let scratch = Scratch::new();
            let db = Database::open_read_write(&scratch.db_path()).expect("open the database");
            let conn = &db.conn;
            conn.execute(
                "INSERT INTO work_items (id, title, description, version, created_at_ms, \
                 created_by_actor) VALUES (?1, 'work', NULL, 1, 1, ?2)",
                params![WORK_ITEM.to_vec(), OWNER],
            )
            .expect("work item");
            conn.execute(
                "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
                 default_approver_actor, version, created_at_ms, created_by_actor) \
                 VALUES (?1, ?2, 'task', NULL, ?3, ?4, 1, 1, ?3)",
                params![TASK.to_vec(), WORK_ITEM.to_vec(), OWNER, APPROVER],
            )
            .expect("task");
            Self::insert_stage(&db, stage_a(), true, 1, None);
            Self::insert_stage(&db, stage_b(), false, 2, None);
            Self::insert_dependency(&db, stage_b(), stage_a());
            Self {
                _scratch: scratch,
                db,
            }
        }

        fn path(&self) -> &Path {
            &self.db.db_path
        }

        fn conn(&self) -> &Connection {
            &self.db.conn
        }

        fn insert_stage(
            db: &Database,
            stage: StageId,
            required: bool,
            created_at_ms: i64,
            approver: Option<&str>,
        ) {
            db.conn
                .execute(
                    "INSERT INTO stages (id, task_id, title, description, required, \
                     approver_actor, definition_revision, version, created_at_ms, \
                     created_by_actor) VALUES (?1, ?2, 'stage', 'body', ?3, ?4, 3, 1, ?5, ?6)",
                    params![
                        stage.to_blob().to_vec(),
                        TASK.to_vec(),
                        i64::from(required),
                        approver,
                        created_at_ms,
                        OWNER
                    ],
                )
                .expect("stage");
        }

        fn add_stage(&self, stage: StageId, required: bool) {
            let created_at_ms = match stage {
                stage if stage == stage_c() => 3,
                _ => 4,
            };
            Self::insert_stage(&self.db, stage, required, created_at_ms, None);
        }

        fn insert_dependency(db: &Database, stage: StageId, depends_on: StageId) {
            db.conn
                .execute(
                    "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, \
                     created_at_ms) VALUES (?1, ?2, ?3, 1)",
                    params![
                        TASK.to_vec(),
                        stage.to_blob().to_vec(),
                        depends_on.to_blob().to_vec()
                    ],
                )
                .expect("dependency");
        }

        fn set_stage_approver(&self, stage: StageId, approver: Option<&str>) {
            self.db
                .conn
                .execute(
                    "UPDATE stages SET approver_actor = ?1 WHERE id = ?2",
                    params![approver, stage.to_blob().to_vec()],
                )
                .expect("stage approver");
        }

        fn set_task_approver(&self, approver: Option<&str>) {
            self.db
                .conn
                .execute(
                    "UPDATE tasks SET default_approver_actor = ?1 WHERE id = ?2",
                    params![approver, TASK.to_vec()],
                )
                .expect("task approver");
        }

        fn stage(&self, stage: StageId) -> StageRecord {
            stage_record(self.conn(), self.path(), stage)
        }

        /// Open a fresh claim on a stage through the shared v3 write helper, so
        /// the tests never depend on the claim slice's verbs.
        fn claim(&self, stage: StageId, holder: &str) -> (ClaimRecord, AttemptRecord) {
            self.claim_with(
                stage,
                holder,
                Timestamp::now().expect("clock"),
                LeaseDuration::DEFAULT,
            )
        }

        fn claim_with(
            &self,
            stage: StageId,
            holder: &str,
            now: Timestamp,
            lease: LeaseDuration,
        ) -> (ClaimRecord, AttemptRecord) {
            execution::insert_attempt_and_claim(
                self.conn(),
                self.path(),
                task_id(),
                &self.stage(stage),
                &actor(holder),
                lease,
                now,
            )
            .expect("claim a stage")
        }

        /// A claim whose lease has already expired.
        fn stale_claim(&self, stage: StageId, holder: &str) -> (ClaimRecord, AttemptRecord) {
            let now = Timestamp::now().expect("clock");
            let past = Timestamp::from_unix_millis(now.unix_millis() - 60_000);
            let lease = LeaseDuration::from_millis(1).expect("1ms lease");
            self.claim_with(stage, holder, past, lease)
        }

        fn attempts(&self, stage: StageId) -> Vec<AttemptRecord> {
            execution::load_stage_attempts(self.conn(), self.path(), stage).expect("attempts")
        }

        fn attempt(&self, attempt_id: AttemptId) -> AttemptRecord {
            execution::load_attempt_by_id(self.conn(), self.path(), attempt_id)
                .expect("load an attempt")
                .expect("the attempt exists")
        }

        fn open_claim(&self, stage: StageId) -> Option<ClaimRecord> {
            execution::load_open_claim_for_stage(
                self.conn(),
                self.path(),
                stage,
                Timestamp::now().expect("clock"),
            )
            .expect("open claim")
        }

        fn task_status(&self) -> TaskStatus {
            execution::load_task_closure(self.conn(), self.path(), task_id()).expect("status")
        }

        fn task_version(&self) -> Version {
            tasks::load_task(self.conn(), self.path(), task_id())
                .expect("load the task")
                .expect("the task exists")
                .version
        }

        fn receipts(&self) -> i64 {
            self.conn()
                .query_row("SELECT COUNT(*) FROM idempotency_keys", [], |row| {
                    row.get(0)
                })
                .expect("receipt count")
        }

        fn closures(&self) -> i64 {
            self.conn()
                .query_row("SELECT COUNT(*) FROM task_closures", [], |row| row.get(0))
                .expect("closure count")
        }
    }

    fn submit_request(
        stage: StageId,
        claim: &ClaimRecord,
        outcome: SubmitOutcomeKind,
    ) -> SubmitAttemptRequest {
        SubmitAttemptRequest {
            idempotency_key: key(),
            actor: actor(&claim.holder.actor),
            stage_id: stage,
            claim_id: claim.id,
            generation: claim.generation,
            outcome,
            reason: match outcome {
                SubmitOutcomeKind::Succeeded => Some("wrote the parser".to_owned()),
                SubmitOutcomeKind::Failed | SubmitOutcomeKind::Blocked => {
                    Some("the parser panicked".to_owned())
                }
            },
            blocker_class: (outcome == SubmitOutcomeKind::Blocked)
                .then_some(crate::models::BlockerClass::External),
            unblock_action: (outcome == SubmitOutcomeKind::Blocked)
                .then(|| "publish the dependency".to_owned()),
            self_accept: false,
            complete_task: false,
            no_evidence: outcome == SubmitOutcomeKind::Succeeded,
        }
    }

    fn accept_request(stage: StageId, attempt: &AttemptRecord) -> AcceptAttemptRequest {
        AcceptAttemptRequest {
            idempotency_key: key(),
            actor: actor(APPROVER),
            stage_id: stage,
            attempt_id: attempt.id,
            reason: Some("looks right".to_owned()),
        }
    }

    fn reject_request(stage: StageId, attempt: &AttemptRecord) -> RejectAttemptRequest {
        RejectAttemptRequest {
            idempotency_key: key(),
            actor: actor(APPROVER),
            stage_id: stage,
            attempt_id: attempt.id,
            reason: "missing tests".to_owned(),
        }
    }

    fn close_request(
        outcome: TaskClosureOutcomeKind,
        expected_version: Version,
    ) -> CloseTaskRequest {
        CloseTaskRequest {
            idempotency_key: key(),
            actor: actor(OWNER),
            task_id: task_id(),
            outcome,
            reason: match outcome {
                TaskClosureOutcomeKind::Completed => None,
                TaskClosureOutcomeKind::Failed | TaskClosureOutcomeKind::Cancelled => {
                    Some("abandoned".to_owned())
                }
            },
            expected_version,
        }
    }

    /// Claim a stage as `agent-1`, submit `succeeded` and return the attempt.
    fn submit_succeeded(fx: &Fixture, stage: StageId) -> AttemptRecord {
        let (claim, _) = fx.claim(stage, OWNER);
        let mut db = reopen(fx);
        db.submit_attempt(&submit_request(stage, &claim, SubmitOutcomeKind::Succeeded))
            .expect("submit succeeded")
            .attempt
    }

    /// The fixture's database handle, re-opened for one mutating call.
    ///
    /// Every verb needs `&mut Database`, while the fixture keeps its reads on the
    /// same handle; re-opening is the cheapest way to keep both in one test and
    /// it exercises the real SQLite file rather than a shared in-memory image.
    fn reopen(fx: &Fixture) -> Database {
        Database::open_read_write(fx.path()).expect("re-open the database")
    }

    fn error_reason(error: &OlorError) -> String {
        error
            .details()
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    fn error_field(error: &OlorError) -> String {
        error
            .details()
            .get("field")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    }

    fn review_state(attempt: &AttemptRecord) -> String {
        match &attempt.state {
            AttemptLifecycle::Active => "active".to_owned(),
            AttemptLifecycle::Interrupted { .. } => "interrupted".to_owned(),
            AttemptLifecycle::Submitted { submission } => match submission {
                AttemptSubmission::Failed { .. } => "failed".to_owned(),
                AttemptSubmission::Blocked { .. } => "blocked".to_owned(),
                AttemptSubmission::Succeeded { review, .. } => match review {
                    ReviewState::PendingReview => "pending_review".to_owned(),
                    ReviewState::Accepted { .. } => "accepted".to_owned(),
                    ReviewState::Rejected { .. } => "rejected".to_owned(),
                },
            },
        }
    }

    /// When a `succeeded` attempt was submitted.
    fn submission_instant(attempt: &AttemptRecord) -> Timestamp {
        match &attempt.state {
            AttemptLifecycle::Submitted {
                submission:
                    AttemptSubmission::Succeeded {
                        submitted_at_ms, ..
                    },
            } => *submitted_at_ms,
            other => panic!("expected a succeeded attempt, found {other:?}"),
        }
    }

    // -- submit: plain outcomes -------------------------------------------

    #[test]
    fn a_succeeded_submission_waits_for_review_and_keeps_the_downstream_stage_blocked() {
        let fx = Fixture::new();
        let (claim, _attempt) = fx.claim(stage_a(), OWNER);
        let mut db = reopen(&fx);
        let outcome = db
            .submit_attempt(&submit_request(
                stage_a(),
                &claim,
                SubmitOutcomeKind::Succeeded,
            ))
            .expect("submit succeeded");

        assert_eq!(review_state(&outcome.attempt), "pending_review");
        assert_eq!(outcome.attempt.executor.actor, OWNER);
        assert_eq!(outcome.task_status, TaskStatus::Open);
        // A plain submission never accepts and never completes.
        assert!(outcome.eligible_stage_ids.is_empty());
        assert_eq!(fx.closures(), 0);
        assert!(!outcome.replayed);
        // The attempt is still the only one, still counted as submitted.
        assert_eq!(fx.attempts(stage_a()).len(), 1);
        assert!(fx.attempts(stage_a())[0].is_pending_review());
    }

    #[test]
    fn a_succeeded_submission_ends_its_claim_with_the_submitted_reason() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut db = reopen(&fx);
        let outcome = db
            .submit_attempt(&submit_request(
                stage_a(),
                &claim,
                SubmitOutcomeKind::Succeeded,
            ))
            .expect("submit succeeded");

        match &outcome.claim.status {
            ClaimStatus::Ended {
                end_reason,
                ended_by,
                ..
            } => {
                assert_eq!(*end_reason, ClaimEndReason::Submitted);
                assert_eq!(ended_by.actor, OWNER);
            }
            other => panic!("the returned claim must be ended, found {other:?}"),
        }
        // No claim is open any more, but the stage is not eligible: it waits for
        // review, and only then does the dependent stage unlock.
        assert!(fx.open_claim(stage_a()).is_none());
    }

    #[test]
    fn succeeded_submission_without_evidence_is_refused_with_both_routes() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.no_evidence = false;
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("evidence required");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(error_reason(&error), "evidence_required");
        assert_eq!(error.details()["evidence_count"], 0);
        assert_eq!(
            error
                .next_actions()
                .iter()
                .map(|action| action.code.as_str())
                .collect::<Vec<_>>(),
            vec!["evidence-add", "no-evidence"]
        );
    }

    #[test]
    fn no_evidence_waiver_is_recorded_and_visible_on_the_attempt() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        let mut db = reopen(&fx);
        let outcome = db.submit_attempt(&request).expect("waiver submission");
        assert!(outcome.attempt.evidence_waived);
        assert!(fx.attempts(stage_a())[0].evidence_waived);
        assert_eq!(
            fx.conn()
                .query_row("SELECT COUNT(*) FROM attempt_evidence_waivers", [], |row| {
                    row.get::<_, i64>(0)
                })
                .unwrap(),
            1
        );
    }

    #[test]
    fn a_no_evidence_waiver_requires_a_reason() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.reason = None;
        let mut db = reopen(&fx);
        let error = db
            .submit_attempt(&request)
            .expect_err("waiver reason required");
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error_field(&error), "reason");
    }

    #[test]
    fn a_failed_submission_needs_a_reason_and_never_carries_a_review_state() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Failed);
        request.reason = None;
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("reason is required");
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error_field(&error), "reason");
        // Nothing was written: the claim is still open and the attempt active.
        assert!(fx.open_claim(stage_a()).is_some());
        assert_eq!(review_state(&fx.attempts(stage_a())[0]), "active");
        assert_eq!(fx.receipts(), 0);
    }

    #[test]
    fn an_empty_reason_is_a_usage_error() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Blocked);
        request.reason = Some("  ".to_owned());
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("blank reason");
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error_field(&error), "reason");
    }

    #[test]
    fn a_failed_submission_makes_the_stage_eligible_for_a_retry() {
        let fx = Fixture::new();
        let (claim, attempt) = fx.claim(stage_a(), OWNER);
        let mut db = reopen(&fx);
        let outcome = db
            .submit_attempt(&submit_request(
                stage_a(),
                &claim,
                SubmitOutcomeKind::Failed,
            ))
            .expect("submit failed");

        assert_eq!(review_state(&outcome.attempt), "failed");
        assert!(outcome.eligible_stage_ids.contains(&stage_a()));
        // A failed attempt is preserved as history, never deleted.
        let stored = fx.attempts(stage_a());
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].id, attempt.id);
        match &stored[0].state {
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Failed { reason, .. },
            } => assert_eq!(reason, "the parser panicked"),
            other => panic!("expected a failed submission, found {other:?}"),
        }
    }

    #[test]
    fn a_blocked_submission_is_reviewless_and_reopens_the_stage() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut db = reopen(&fx);
        let outcome = db
            .submit_attempt(&submit_request(
                stage_a(),
                &claim,
                SubmitOutcomeKind::Blocked,
            ))
            .expect("submit blocked");
        assert_eq!(review_state(&outcome.attempt), "blocked");
        assert!(!outcome.eligible_stage_ids.contains(&stage_a()));
        assert_eq!(
            db.describe_stage(stage_a())
                .expect("describe blocked stage")
                .state,
            crate::models::StageExecutionState::ExternallyBlocked
        );
        // A reviewless attempt cannot be accepted or rejected afterwards.
        let error = db
            .accept_attempt(&accept_request(stage_a(), &outcome.attempt))
            .expect_err("a blocked attempt is not reviewable");
        assert_eq!(error_reason(&error), "attempt_not_pending_review");
    }

    // -- submit: fencing, holder and staleness -----------------------------

    #[test]
    fn a_submission_from_the_wrong_claim_id_is_fenced_without_writing_anything() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.claim_id = ClaimId::generate();
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("wrong claim id");
        assert_eq!(error.code(), ErrorCode::Conflict);
        assert_eq!(error_reason(&error), "claim_fenced");
        assert!(fx.open_claim(stage_a()).is_some());
        assert_eq!(review_state(&fx.attempts(stage_a())[0]), "active");
        assert_eq!(fx.receipts(), 0);
    }

    #[test]
    fn a_submission_from_the_wrong_generation_is_fenced() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.generation = crate::version::Generation::new(claim.generation.get() + 1)
            .expect("positive generation");
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("wrong generation");
        assert_eq!(error_reason(&error), "claim_fenced");
        assert!(fx.open_claim(stage_a()).is_some());
    }

    #[test]
    fn a_submission_by_a_non_holder_is_refused_and_leaves_the_claim_open() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.actor = actor(STRANGER);
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("not the holder");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(
            error_reason(&error),
            crate::roles::REASON_ACTOR_NOT_CLAIM_HOLDER
        );
        assert!(fx.open_claim(stage_a()).is_some());
        assert_eq!(fx.receipts(), 0);
    }

    #[test]
    fn a_second_submission_of_the_same_claim_is_fenced() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut db = reopen(&fx);
        db.submit_attempt(&submit_request(
            stage_a(),
            &claim,
            SubmitOutcomeKind::Succeeded,
        ))
        .expect("first submission");

        // Same claim identity, but it is no longer the open claim.
        let error = db
            .submit_attempt(&submit_request(
                stage_a(),
                &claim,
                SubmitOutcomeKind::Succeeded,
            ))
            .expect_err("the claim already ended");
        assert_eq!(error_reason(&error), "claim_fenced");
        assert_eq!(fx.attempts(stage_a()).len(), 1);
    }

    #[test]
    fn a_stale_claim_cannot_be_submitted() {
        let fx = Fixture::new();
        let (claim, _) = fx.stale_claim(stage_a(), OWNER);
        assert!(matches!(
            fx.open_claim(stage_a()).map(|open| open.status),
            Some(ClaimStatus::Stale)
        ));
        let mut db = reopen(&fx);
        let error = db
            .submit_attempt(&submit_request(
                stage_a(),
                &claim,
                SubmitOutcomeKind::Succeeded,
            ))
            .expect_err("an expired lease cannot be submitted");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(error_reason(&error), crate::execution::REASON_CLAIM_STALE);
        // The stale claim stays open and occupies the stage (contract §1.2).
        assert!(fx.open_claim(stage_a()).is_some());
        assert_eq!(review_state(&fx.attempts(stage_a())[0]), "active");
        assert_eq!(fx.receipts(), 0);
    }

    #[test]
    fn a_submission_on_an_unknown_stage_is_not_found() {
        let fx = Fixture::new();
        let request = SubmitAttemptRequest {
            idempotency_key: key(),
            actor: actor(OWNER),
            stage_id: StageId::generate(),
            claim_id: ClaimId::generate(),
            generation: crate::version::Generation::new(1).expect("generation"),
            outcome: SubmitOutcomeKind::Succeeded,
            reason: None,
            blocker_class: None,
            unblock_action: None,
            self_accept: false,
            complete_task: false,
            no_evidence: false,
        };
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("unknown stage");
        assert_eq!(error.code(), ErrorCode::NotFound);
        assert_eq!(error_reason(&error), "unknown_stage");
    }

    // -- submit: shortcut flag validation ----------------------------------

    #[test]
    fn complete_task_without_self_accept_is_a_usage_error() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.complete_task = true;
        let mut db = reopen(&fx);
        let error = db.submit_attempt(&request).expect_err("incoherent flags");
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error_field(&error), "complete_task");
        assert!(fx.open_claim(stage_a()).is_some());
    }

    #[test]
    fn self_accept_requires_a_succeeded_outcome() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Failed);
        request.self_accept = true;
        let mut db = reopen(&fx);
        let error = db
            .submit_attempt(&request)
            .expect_err("cannot accept a failure");
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error_field(&error), "self_accept");
        assert!(fx.open_claim(stage_a()).is_some());
        assert_eq!(fx.receipts(), 0);
    }

    // -- accept ------------------------------------------------------------

    #[test]
    fn accepting_unlocks_the_downstream_stage_even_when_the_predecessor_is_optional() {
        let fx = Fixture::new();
        // `B` is optional and depends on `A`: accepting `A` unlocks it, because
        // an edge is honoured regardless of the predecessor's `required` flag.
        let (claim_b, _) = fx.claim(stage_b(), OWNER);
        let mut db = reopen(&fx);
        db.submit_attempt(&submit_request(
            stage_b(),
            &claim_b,
            SubmitOutcomeKind::Succeeded,
        ))
        .expect("submit B");
        let attempt_b = fx.attempts(stage_b())[0].clone();
        let accepted_b = db
            .accept_attempt(&accept_request(stage_b(), &attempt_b))
            .expect("accept B");
        assert_eq!(review_state(&accepted_b.attempt), "accepted");
        // `A` (required) becomes eligible; `B` itself is accepted, not eligible.
        assert!(accepted_b.eligible_stage_ids.contains(&stage_a()));
        assert!(!accepted_b.eligible_stage_ids.contains(&stage_b()));
        assert_eq!(
            accepted_b.attempt,
            fx.attempt(attempt_b.id),
            "the response must be the stored attempt"
        );
    }

    #[test]
    fn accepting_a_succeeded_attempt_unlocks_the_dependent_stage() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        let outcome = db
            .accept_attempt(&accept_request(stage_a(), &attempt_a))
            .expect("accept A");
        assert_eq!(review_state(&outcome.attempt), "accepted");
        assert_eq!(outcome.eligible_stage_ids, vec![stage_b()]);
        // Acceptance is stored with its reviewer and reason.
        match &outcome.attempt.state {
            AttemptLifecycle::Submitted {
                submission:
                    AttemptSubmission::Succeeded {
                        review:
                            ReviewState::Accepted {
                                reason,
                                reviewed_by,
                                ..
                            },
                        ..
                    },
            } => {
                assert_eq!(reason.as_deref(), Some("looks right"));
                assert_eq!(reviewed_by.actor, APPROVER);
            }
            other => panic!("expected an accepted attempt, found {other:?}"),
        }
        // One receipt for the submission and one for the acceptance.
        assert_eq!(fx.receipts(), 2);
    }

    #[test]
    fn a_non_approver_learns_nothing_before_the_authorization_failure() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let mut request = accept_request(stage_a(), &attempt_a);
        request.actor = actor(STRANGER);
        // A stranger that also names the wrong stage and an unknown attempt must
        // still be told only that it may not review this stage.
        request.stage_id = stage_b();
        request.attempt_id = AttemptId::generate();
        let mut db = reopen(&fx);
        let error = db.accept_attempt(&request).expect_err("not the approver");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(
            error_reason(&error),
            crate::roles::REASON_ACTOR_NOT_APPROVER
        );
        assert!(fx.attempts(stage_a())[0].is_pending_review());
    }

    #[test]
    fn approver_precedence_is_stage_override_then_task_default_then_owner() {
        // Stage override wins over the task default.
        let fx = Fixture::new();
        fx.set_stage_approver(stage_a(), Some("lead"));
        let attempt = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        let mut request = accept_request(stage_a(), &attempt);
        request.actor = actor(APPROVER);
        let error = db
            .accept_attempt(&request)
            .expect_err("the task default no longer applies");
        assert_eq!(
            error_reason(&error),
            crate::roles::REASON_ACTOR_NOT_APPROVER
        );
        request.actor = actor("lead");
        assert!(db.accept_attempt(&request).is_ok());

        // Without a stage override the task default applies.
        let fx = Fixture::new();
        let attempt = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        let mut request = accept_request(stage_a(), &attempt);
        request.actor = actor(OWNER);
        let error = db
            .accept_attempt(&request)
            .expect_err("the task default overrides the owner");
        assert_eq!(
            error_reason(&error),
            crate::roles::REASON_ACTOR_NOT_APPROVER
        );

        // Without either, the owner is the approver.
        let fx = Fixture::new();
        fx.set_task_approver(None);
        let attempt = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        let mut request = accept_request(stage_a(), &attempt);
        request.actor = actor(OWNER);
        assert!(db.accept_attempt(&request).is_ok());
    }

    #[test]
    fn accepting_an_attempt_from_another_stage_is_not_found() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        let error = db
            .accept_attempt(&accept_request(stage_b(), &attempt_a))
            .expect_err("wrong stage");
        assert_eq!(error.code(), ErrorCode::NotFound);
        assert_eq!(error_reason(&error), "attempt_not_in_stage");
    }

    #[test]
    fn accepting_an_unknown_attempt_is_not_found() {
        let fx = Fixture::new();
        let mut request = accept_request(stage_a(), &fixture_attempt(stage_a()));
        request.attempt_id = AttemptId::generate();
        let mut db = reopen(&fx);
        let error = db.accept_attempt(&request).expect_err("unknown attempt");
        assert_eq!(error.code(), ErrorCode::NotFound);
        assert_eq!(error_reason(&error), "unknown_attempt");
    }

    #[test]
    fn accepting_a_non_pending_attempt_is_an_invalid_transition() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        db.accept_attempt(&accept_request(stage_a(), &attempt_a))
            .expect("first acceptance");
        let error = db
            .accept_attempt(&accept_request(stage_a(), &attempt_a))
            .expect_err("already accepted");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(error_reason(&error), "attempt_not_pending_review");
    }

    // -- reject ------------------------------------------------------------

    #[test]
    fn rejecting_requires_a_reason_and_preserves_the_attempt_immutably() {
        let fx = Fixture::new();
        let submitted_at = submit_succeeded(&fx, stage_a());

        let mut request = reject_request(stage_a(), &submitted_at);
        request.reason = String::new();
        let mut db = reopen(&fx);
        let error = db.reject_attempt(&request).expect_err("blank reason");
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error_field(&error), "reason");
        // A refused rejection changes nothing.
        assert_eq!(fx.attempts(stage_a())[0], submitted_at);
    }

    #[test]
    fn a_rejection_reopens_the_stage_and_keeps_the_rejected_attempt_in_history() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let submitted_at = submission_instant(&attempt_a);
        let mut db = reopen(&fx);
        let outcome = db
            .reject_attempt(&reject_request(stage_a(), &attempt_a))
            .expect("reject A");

        assert_eq!(review_state(&outcome.attempt), "rejected");
        assert_eq!(outcome.eligible_stage_ids, vec![stage_a()]);
        // Everything except the review columns is exactly the submitted attempt.
        let rejected = outcome.attempt.clone();
        assert_eq!(rejected.executor, attempt_a.executor);
        assert_eq!(rejected.definition, attempt_a.definition);
        assert_eq!(rejected.started_at_ms, attempt_a.started_at_ms);
        match &rejected.state {
            AttemptLifecycle::Submitted {
                submission:
                    AttemptSubmission::Succeeded {
                        reason,
                        submitted_at_ms,
                        review: ReviewState::Rejected { reason: why, .. },
                    },
            } => {
                assert_eq!(reason.as_deref(), Some("wrote the parser"));
                assert_eq!(*submitted_at_ms, submitted_at);
                assert_eq!(why, "missing tests");
            }
            other => panic!("expected a rejected attempt, found {other:?}"),
        }

        // A second attempt succeeds and can be accepted while the rejection stays.
        let (claim, second) = fx.claim(stage_a(), OWNER);
        let accepted = db
            .submit_attempt(&{
                let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
                request.self_accept = false;
                request
            })
            .expect("second submission");
        db.accept_attempt(&accept_request(stage_a(), &accepted.attempt))
            .expect("accept the second attempt");

        let history = fx.attempts(stage_a());
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].id, attempt_a.id);
        assert_eq!(review_state(&history[0]), "rejected");
        assert_eq!(history[1].id, second.id);
        assert_eq!(review_state(&history[1]), "accepted");
    }

    #[test]
    fn rejecting_is_approver_only_and_checks_authorization_first() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let mut request = reject_request(stage_a(), &attempt_a);
        request.actor = actor(OWNER);
        let mut db = reopen(&fx);
        let error = db.reject_attempt(&request).expect_err("not the approver");
        assert_eq!(
            error_reason(&error),
            crate::roles::REASON_ACTOR_NOT_APPROVER
        );
        assert!(fx.attempts(stage_a())[0].is_pending_review());
    }

    // -- atomic self-accept / complete-task --------------------------------

    #[test]
    fn self_accept_submits_and_accepts_in_one_transaction() {
        let fx = Fixture::new();
        // `--self-accept` is submitted by the holder, who must also be the
        // approver: here the approver claims the stage itself.
        let (claim, _) = fx.claim(stage_a(), APPROVER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.actor = actor(APPROVER);
        request.self_accept = true;
        let mut db = reopen(&fx);
        let outcome = db.submit_attempt(&request).expect("self-accept");

        assert_eq!(review_state(&outcome.attempt), "accepted");
        match &outcome.attempt.state {
            AttemptLifecycle::Submitted {
                submission:
                    AttemptSubmission::Succeeded {
                        review:
                            ReviewState::Accepted {
                                reviewed_by,
                                reason,
                                ..
                            },
                        ..
                    },
            } => {
                assert_eq!(reviewed_by.actor, APPROVER);
                assert_eq!(reason, &None, "self-accept records no review reason");
            }
            other => panic!("expected an accepted attempt, found {other:?}"),
        }
        assert_eq!(outcome.eligible_stage_ids, vec![stage_b()]);
        // Exactly one receipt for one atomic step.
        assert_eq!(fx.receipts(), 1);
    }

    #[test]
    fn self_accept_by_a_non_approver_writes_nothing() {
        let fx = Fixture::new();
        let (claim, attempt) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.self_accept = true;
        let mut db = reopen(&fx);
        let error = db
            .submit_attempt(&request)
            .expect_err("only the approver may accept");
        assert_eq!(
            error_reason(&error),
            crate::roles::REASON_ACTOR_NOT_APPROVER
        );
        // The whole transaction rolled back: claim open, attempt active, no receipt.
        assert!(fx.open_claim(stage_a()).is_some());
        assert_eq!(review_state(&fx.attempts(stage_a())[0]), "active");
        assert_eq!(fx.attempts(stage_a())[0].id, attempt.id);
        assert_eq!(fx.receipts(), 0);
        assert_eq!(fx.closures(), 0);
    }

    #[test]
    fn complete_task_rolls_back_the_submission_and_acceptance_when_a_stage_is_missing() {
        let fx = Fixture::new();
        // The owner is also the approver, so the only obstacle left is `A`
        // (required, unaccepted) while the shortcut completes from `B`.
        fx.set_task_approver(None);
        let (claim, _) = fx.claim(stage_b(), OWNER);
        let mut request = submit_request(stage_b(), &claim, SubmitOutcomeKind::Succeeded);
        request.self_accept = true;
        request.complete_task = true;
        let mut db = reopen(&fx);
        let error = db
            .submit_attempt(&request)
            .expect_err("a required stage is outstanding");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(
            error_reason(&error),
            crate::execution::REASON_REQUIRED_STAGES_INCOMPLETE
        );
        // Nothing survived: no claim end, no submission, no acceptance, no closure.
        assert!(fx.open_claim(stage_b()).is_some());
        assert_eq!(review_state(&fx.attempts(stage_b())[0]), "active");
        assert_eq!(fx.task_version(), version(1));
        assert_eq!(fx.closures(), 0);
        assert_eq!(fx.receipts(), 0);
        assert_eq!(fx.task_status(), TaskStatus::Open);
    }

    #[test]
    fn complete_task_is_owner_only_and_writes_nothing_for_a_non_owner() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), APPROVER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.actor = actor(APPROVER);
        request.self_accept = true;
        request.complete_task = true;
        let mut db = reopen(&fx);
        let error = db
            .submit_attempt(&request)
            .expect_err("only the owner may complete a task");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(error_reason(&error), crate::roles::REASON_ACTOR_NOT_OWNER);
        assert!(fx.open_claim(stage_a()).is_some());
        assert_eq!(review_state(&fx.attempts(stage_a())[0]), "active");
        assert_eq!(fx.receipts(), 0);
    }

    #[test]
    fn complete_task_completes_when_only_an_optional_stage_is_outstanding() {
        let fx = Fixture::new();
        // The owner reviews its own work here, so the shortcut is authorized.
        fx.set_task_approver(None);
        // A lingering claim on the optional stage `B` must be invalidated.
        let (claim_b, attempt_b) = fx.claim(stage_b(), STRANGER);
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.self_accept = true;
        request.complete_task = true;
        let mut db = reopen(&fx);
        let outcome = db.submit_attempt(&request).expect("complete the task");

        assert_eq!(review_state(&outcome.attempt), "accepted");
        match &outcome.task_status {
            TaskStatus::Completed { reason, .. } => assert_eq!(reason, &None),
            other => panic!("expected a completed task, found {other:?}"),
        }
        assert!(outcome.eligible_stage_ids.is_empty());
        assert_eq!(fx.closures(), 1);
        assert_eq!(fx.task_version(), version(2));
        // The optional stage's open claim was ended and its attempt interrupted.
        assert!(fx.open_claim(stage_b()).is_none());
        match &fx.attempt(attempt_b.id).state {
            AttemptLifecycle::Interrupted {
                interruption_reason,
                ..
            } => assert_eq!(
                *interruption_reason,
                AttemptInterruptionReason::TaskCompleted
            ),
            other => panic!("expected an interrupted attempt, found {other:?}"),
        }
        assert_eq!(claim_b.stage_id, stage_b());
        // Exactly one receipt covers submit + accept + completion.
        assert_eq!(fx.receipts(), 1);
    }

    // -- close_task --------------------------------------------------------

    #[test]
    fn complete_refuses_an_unaccepted_required_stage() {
        let fx = Fixture::new();
        let mut db = reopen(&fx);
        let error = db
            .close_task(&close_request(
                TaskClosureOutcomeKind::Completed,
                version(1),
            ))
            .expect_err("A is required and not accepted");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(
            error_reason(&error),
            crate::execution::REASON_REQUIRED_STAGES_INCOMPLETE
        );
        assert_eq!(fx.closures(), 0);
        assert_eq!(fx.receipts(), 0);
    }

    #[test]
    fn complete_ignores_an_unaccepted_optional_stage_and_superseded_required_stage() {
        let fx = Fixture::new();
        // A third, required stage `C` that has been superseded by `B`.
        fx.add_stage(stage_c(), true);
        fx.conn()
            .execute(
                "INSERT INTO stage_supersessions (superseded_stage_id, superseding_stage_id, \
                 task_id, superseded_at_ms, superseded_by_actor) VALUES (?1, ?2, ?3, 1, ?4)",
                params![
                    stage_c().to_blob().to_vec(),
                    stage_b().to_blob().to_vec(),
                    TASK.to_vec(),
                    OWNER
                ],
            )
            .expect("supersession");
        let attempt_a = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        db.accept_attempt(&accept_request(stage_a(), &attempt_a))
            .expect("accept A");

        let outcome = db
            .close_task(&close_request(
                TaskClosureOutcomeKind::Completed,
                version(1),
            ))
            .expect("optional `B` and superseded `C` do not block completion");
        assert!(matches!(outcome.status, TaskStatus::Completed { .. }));
        assert_eq!(outcome.task.version, version(2));
        assert!(outcome.invalidated_claim_ids.is_empty());
        assert_eq!(fx.task_status(), outcome.status);
    }

    #[test]
    fn complete_invalidates_open_claims_on_optional_stages() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let (claim_b, _) = fx.claim(stage_b(), STRANGER);
        let mut db = reopen(&fx);
        db.accept_attempt(&accept_request(stage_a(), &attempt_a))
            .expect("accept A");
        let outcome = db
            .close_task(&close_request(
                TaskClosureOutcomeKind::Completed,
                version(1),
            ))
            .expect("complete");
        assert_eq!(outcome.invalidated_claim_ids, vec![claim_b.id]);
        assert!(fx.open_claim(stage_b()).is_none());
    }

    #[test]
    fn fail_and_cancel_require_a_reason_owner_and_the_expected_version() {
        let fx = Fixture::new();
        let mut db = reopen(&fx);

        // Missing reason.
        let mut request = close_request(TaskClosureOutcomeKind::Failed, version(1));
        request.reason = None;
        let error = db.close_task(&request).expect_err("reason is required");
        assert_eq!(error.code(), ErrorCode::Usage);
        assert_eq!(error_field(&error), "reason");

        // Non-owner, checked before the status and version.
        let mut request = close_request(TaskClosureOutcomeKind::Cancelled, version(9));
        request.actor = actor(STRANGER);
        let error = db.close_task(&request).expect_err("owner only");
        assert_eq!(error_reason(&error), crate::roles::REASON_ACTOR_NOT_OWNER);

        // Stale version.
        let error = db
            .close_task(&close_request(TaskClosureOutcomeKind::Failed, version(7)))
            .expect_err("stale version");
        assert_eq!(error.code(), ErrorCode::Conflict);
        assert_eq!(error_reason(&error), "stale_version");

        assert_eq!(fx.closures(), 0);
        assert_eq!(fx.receipts(), 0);
        assert_eq!(fx.task_version(), version(1));
    }

    #[test]
    fn fail_invalidates_every_open_claim_and_preserves_pending_review_attempts() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a()); // pending_review
        fx.add_stage(stage_c(), false);
        let (active_b, attempt_b) = fx.claim(stage_b(), STRANGER);
        let (stale_c, attempt_c) = fx.stale_claim(stage_c(), STRANGER);
        let mut db = reopen(&fx);
        let outcome = db
            .close_task(&close_request(TaskClosureOutcomeKind::Failed, version(1)))
            .expect("fail the task");

        let mut expected = vec![active_b.id, stale_c.id];
        expected.sort();
        assert_eq!(outcome.invalidated_claim_ids, expected);
        match &outcome.status {
            TaskStatus::Failed {
                reason, closed_by, ..
            } => {
                assert_eq!(reason, "abandoned");
                assert_eq!(closed_by.actor, OWNER);
            }
            other => panic!("expected a failed task, found {other:?}"),
        }
        // Active attempts are interrupted with the closure reason.
        for (id, expected_reason) in [
            (attempt_b.id, AttemptInterruptionReason::TaskFailed),
            (attempt_c.id, AttemptInterruptionReason::TaskFailed),
        ] {
            match &fx.attempt(id).state {
                AttemptLifecycle::Interrupted {
                    interruption_reason,
                    ..
                } => assert_eq!(*interruption_reason, expected_reason),
                other => panic!("expected an interrupted attempt, found {other:?}"),
            }
        }
        // A pending-review attempt survives verbatim (contract §1.3).
        assert_eq!(fx.attempt(attempt_a.id), attempt_a);
        assert!(fx.attempt(attempt_a.id).is_pending_review());
        assert_eq!(fx.task_version(), version(2));
    }

    #[test]
    fn cancel_is_terminal_for_every_later_verb() {
        let fx = Fixture::new();
        let (claim, attempt) = fx.claim(stage_a(), OWNER);
        let mut db = reopen(&fx);
        let outcome = db
            .close_task(&close_request(
                TaskClosureOutcomeKind::Cancelled,
                version(1),
            ))
            .expect("cancel the task");
        assert!(matches!(outcome.status, TaskStatus::Cancelled { .. }));
        assert_eq!(outcome.invalidated_claim_ids, vec![claim.id]);
        assert_eq!(fx.task_status(), outcome.status);

        // submit on the now-interrupted attempt's claim.
        let error = db
            .submit_attempt(&submit_request(
                stage_a(),
                &claim,
                SubmitOutcomeKind::Succeeded,
            ))
            .expect_err("the task is closed");
        assert_eq!(error_reason(&error), crate::execution::REASON_TASK_CLOSED);

        // A fresh claim cannot even be created on a closed task's stage; the
        // frozen guard is the task-status check in every verb, so attempt it by
        // hand and confirm the verbs refuse the stage.
        let error = db
            .accept_attempt(&accept_request(stage_a(), &attempt))
            .expect_err("the task is closed");
        assert_eq!(error_reason(&error), crate::execution::REASON_TASK_CLOSED);

        let error = db
            .reject_attempt(&reject_request(stage_a(), &attempt))
            .expect_err("the task is closed");
        assert_eq!(error_reason(&error), crate::execution::REASON_TASK_CLOSED);

        // Closing again is refused too: closure is irreversible.
        let error = db
            .close_task(&close_request(
                TaskClosureOutcomeKind::Cancelled,
                version(2),
            ))
            .expect_err("the task is already closed");
        assert_eq!(error_reason(&error), crate::execution::REASON_TASK_CLOSED);
        assert_eq!(fx.closures(), 1);
    }

    #[test]
    fn cancel_refuses_a_pending_review_attempt_only_through_the_task_status() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let mut db = reopen(&fx);
        db.close_task(&close_request(
            TaskClosureOutcomeKind::Cancelled,
            version(1),
        ))
        .expect("cancel");
        let error = db
            .accept_attempt(&accept_request(stage_a(), &attempt_a))
            .expect_err("a closed task refuses review");
        assert_eq!(error_reason(&error), crate::execution::REASON_TASK_CLOSED);
        // The attempt is untouched by closure.
        assert_eq!(fx.attempt(attempt_a.id), attempt_a);
    }

    #[test]
    fn closing_an_unknown_task_is_not_found() {
        let fx = Fixture::new();
        let mut request = close_request(TaskClosureOutcomeKind::Completed, version(1));
        request.task_id = TaskId::generate();
        let mut db = reopen(&fx);
        let error = db.close_task(&request).expect_err("unknown task");
        assert_eq!(error.code(), ErrorCode::NotFound);
    }

    // -- idempotency -------------------------------------------------------

    #[test]
    fn an_identical_submission_replays_byte_identically() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        request.reason = Some("first".to_owned());
        let mut db = reopen(&fx);
        let first = db.submit_attempt(&request).expect("first submission");
        assert!(!first.replayed);
        let second = db.submit_attempt(&request).expect("replay");
        assert!(second.replayed);
        assert_eq!(first.claim, second.claim);
        assert_eq!(first.attempt, second.attempt);
        assert_eq!(first.task_status, second.task_status);
        assert_eq!(first.eligible_stage_ids, second.eligible_stage_ids);
        // Replay writes nothing: one attempt, one receipt.
        assert_eq!(fx.attempts(stage_a()).len(), 1);
        assert_eq!(fx.receipts(), 1);
    }

    #[test]
    fn a_reused_key_with_a_different_payload_conflicts() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let mut request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Succeeded);
        let mut db = reopen(&fx);
        db.submit_attempt(&request).expect("first submission");
        request.reason = Some("different".to_owned());
        let error = db.submit_attempt(&request).expect_err("payload mismatch");
        assert_eq!(error.code(), ErrorCode::Conflict);
    }

    #[test]
    fn an_identical_accept_replays_and_a_different_reason_conflicts() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let request = accept_request(stage_a(), &attempt_a);
        let mut db = reopen(&fx);
        let first = db.accept_attempt(&request).expect("accept");
        let second = db.accept_attempt(&request).expect("replay");
        assert!(second.replayed);
        assert_eq!(first.attempt, second.attempt);
        assert_eq!(first.eligible_stage_ids, second.eligible_stage_ids);

        let mut changed = request.clone();
        changed.reason = Some("another reason".to_owned());
        let error = db.accept_attempt(&changed).expect_err("payload mismatch");
        assert_eq!(error.code(), ErrorCode::Conflict);
    }

    #[test]
    fn an_identical_rejection_replays_and_a_different_reason_conflicts() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());
        let request = reject_request(stage_a(), &attempt_a);
        let mut db = reopen(&fx);
        let first = db.reject_attempt(&request).expect("reject");
        let second = db.reject_attempt(&request).expect("replay");
        assert!(second.replayed);
        assert_eq!(first.attempt, second.attempt);
        assert_eq!(first.eligible_stage_ids, second.eligible_stage_ids);

        let mut changed = request.clone();
        changed.reason = "another reason".to_owned();
        let error = db.reject_attempt(&changed).expect_err("payload mismatch");
        assert_eq!(error.code(), ErrorCode::Conflict);
    }

    #[test]
    fn an_identical_closure_replays_and_switching_the_outcome_conflicts() {
        let fx = Fixture::new();
        let mut db = reopen(&fx);
        let request = close_request(TaskClosureOutcomeKind::Failed, version(1));
        let first = db.close_task(&request).expect("fail");
        let second = db.close_task(&request).expect("replay");
        assert!(second.replayed);
        assert_eq!(first.task, second.task);
        assert_eq!(first.status, second.status);
        assert_eq!(first.invalidated_claim_ids, second.invalidated_claim_ids);

        // Same key, different operation: `task fail` and `task cancel` are
        // distinct receipts even with the same body.
        let mut changed = request.clone();
        changed.outcome = TaskClosureOutcomeKind::Cancelled;
        let error = db.close_task(&changed).expect_err("payload mismatch");
        assert_eq!(error.code(), ErrorCode::Conflict);
        assert_eq!(fx.closures(), 1);
    }

    #[test]
    fn a_failed_submission_replays_even_after_the_claim_ended() {
        let fx = Fixture::new();
        let (claim, _) = fx.claim(stage_a(), OWNER);
        let request = submit_request(stage_a(), &claim, SubmitOutcomeKind::Failed);
        let mut db = reopen(&fx);
        let first = db.submit_attempt(&request).expect("submit failed");
        // The receipt is consulted before state: the same request replays even
        // though its claim is no longer open.
        let second = db.submit_attempt(&request).expect("replay");
        assert!(second.replayed);
        assert_eq!(first.attempt, second.attempt);
        assert_eq!(first.claim, second.claim);
    }

    /// A synthetic attempt used only where the test needs an id but no claim.
    fn fixture_attempt(stage: StageId) -> AttemptRecord {
        AttemptRecord {
            id: AttemptId::generate(),
            stage_id: stage,
            task_id: task_id(),
            attempt_number: version(1),
            claim_id: ClaimId::generate(),
            generation: crate::version::Generation::new(1).expect("generation"),
            executor: actor(OWNER),
            definition: StageDefinitionSnapshot {
                definition_revision: version(1),
                title: "stage".to_owned(),
                description: None,
                required: true,
            },
            started_at_ms: Timestamp::from_unix_millis(0),
            state: AttemptLifecycle::Active,
            evidence_count: None,
            blocker: None,
            evidence_waived: false,
        }
    }

    /// The v3 `CHECK` constraints are what this module leans on when it writes
    /// review columns, so pin them: a reasonless rejection and an unreviewed
    /// acceptance must be unrepresentable even for a writer that bypasses these
    /// verbs.
    #[test]
    fn the_schema_refuses_a_review_row_that_contradicts_the_contract() {
        let fx = Fixture::new();
        let attempt_a = submit_succeeded(&fx, stage_a());

        // Sanity: the fixture is the v3 schema this module was written against.
        let user_version: i64 = fx
            .conn()
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("user_version");
        assert_eq!(user_version, crate::storage::SCHEMA_VERSION);

        fx.conn()
            .execute(
                "UPDATE attempts SET review_state = 'rejected', review_reason = NULL \
                 WHERE id = ?1",
                params![attempt_a.id.to_blob().to_vec()],
            )
            .expect_err("a rejected attempt must carry a reason");
        fx.conn()
            .execute(
                "UPDATE attempts SET review_state = 'accepted', reviewed_at_ms = NULL \
                 WHERE id = ?1",
                params![attempt_a.id.to_blob().to_vec()],
            )
            .expect_err("an accepted attempt must carry its reviewer and instant");
        // Neither failed write left a mark.
        assert!(fx.attempt(attempt_a.id).is_pending_review());
    }
}
