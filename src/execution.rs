//! Pure execution state machine and eligibility evaluator (`docs/phase-3-contract.md` §5).
//!
//! No SQL, no I/O, no clock reads. Every function here is a decision over values
//! the caller already loaded in one snapshot: the storage lane owns the
//! transaction, the version checks and the persistence, this module owns *which*
//! transition is legal. The §2 purity gate is the proof: this file imports only
//! the pure domain modules, never the SQLite driver, the storage layer or its
//! connection handle.
//!
//! # Precedence is the contract
//!
//! [`evaluate_stage_state`] answers "what is this stage *now*" with a frozen
//! nine-rule precedence ([`docs/phase-3-contract.md`] §5): superseded, accepted,
//! task closed, open claim (active/stale), pending review, deferral, unmet
//! predecessors, externally blocked, eligible. The
//! order matters and is the whole point: a stage whose task is closed still
//! reports `accepted` if it was accepted before closure, and a superseded stage
//! reports `superseded` even when it holds an accepted attempt — history is
//! preserved, not rewritten.
//!
//! # An open claim is exclusive, stale or not
//!
//! `Active` and `Stale` are the same claim in two time-derived presentations
//! (contract §1.2). Both keep the stage occupied: a stale claim is still an open
//! claim, so editing, removing, superseding or reclaiming the stage is refused
//! until an authorized actor explicitly releases, recovers or transfers it. The
//! only difference is the reason code the caller receives.
//!
//! [`docs/phase-3-contract.md`]: ../../docs/phase-3-contract.md

use std::collections::{HashMap, HashSet};

use serde_json::json;

use crate::error::OlorError;
use crate::ids::{ClaimId, StageId};
use crate::models::{
    ActorMetadata, AttemptRecord, AttemptSubmission, ClaimEndReason, ClaimRecord, ClaimStatus,
    DeferralRecord, StageDependency, StageExecutionState, StageExecutionSummary, StageRecord,
    TaskRecord, TaskStatus,
};
use crate::roles;
use crate::time::Timestamp;
use crate::version::Generation;

/// `details.reason` code for an edit refused because the stage is past its time.
pub const REASON_TASK_CLOSED: &str = "task_closed";
/// `details.reason` code for a stage that was superseded.
pub const REASON_STAGE_SUPERSEDED: &str = "stage_superseded";
/// `details.reason` code for a stage that already holds an accepted attempt.
pub const REASON_STAGE_ALREADY_ACCEPTED: &str = "stage_already_accepted";
/// `details.reason` code for an edit refused because the stage has an open claim.
pub const REASON_STAGE_HAS_ACTIVE_ATTEMPT: &str = "stage_has_active_attempt";
/// `details.reason` code for a stage awaiting review.
pub const REASON_STAGE_PENDING_REVIEW: &str = "stage_pending_review";
/// `details.reason` code for a stage with historical attempts.
pub const REASON_STAGE_HAS_ATTEMPTS: &str = "stage_has_attempts";
/// `details.reason` code for a stage with an active open claim.
pub const REASON_STAGE_ALREADY_CLAIMED: &str = "stage_already_claimed";
/// `details.reason` code for a stage whose open claim has expired.
pub const REASON_STAGE_CLAIM_STALE: &str = "stage_claim_stale";
/// `details.reason` code for a stage with an unmet predecessor.
pub const REASON_DEPENDENCIES_UNMET: &str = "dependencies_unmet";
/// `details.reason` code for a claim whose lease expired.
pub const REASON_CLAIM_STALE: &str = "claim_stale";
/// `details.reason` code for a claim that has not expired yet.
pub const REASON_CLAIM_NOT_STALE: &str = "claim_not_stale";
/// `details.reason` code for a claim id/generation that is no longer current.
pub const REASON_CLAIM_FENCED: &str = "claim_fenced";
/// `details.reason` code for `task complete` with required stages outstanding.
pub const REASON_REQUIRED_STAGES_INCOMPLETE: &str = "required_stages_incomplete";
pub const REASON_STAGE_EXTERNALLY_BLOCKED: &str = "stage_externally_blocked";
pub const REASON_STAGE_DEFERRED: &str = "stage_deferred";
pub const REASON_TASK_DEFERRED: &str = "task_deferred";
pub const REASON_TASK_HAS_OPEN_CLAIMS: &str = "task_has_open_claims";
pub const REASON_DEFER_UNTIL_IN_PAST: &str = "defer_until_in_past";

/// Whether an open claim's lease has expired at `now`.
///
/// The boundary is inclusive: `now == expires_at_ms` is already stale
/// (contract §1.2, §5). A claim lives for `lease_ms` counted from
/// `acquired_at_ms`/`renewed_at_ms`, and its last representable instant is
/// `expires_at_ms - 1`.
pub fn is_claim_stale(expires_at_ms: Timestamp, now: Timestamp) -> bool {
    now >= expires_at_ms
}

/// Derive the observable [`ClaimStatus`] of a claim row.
///
/// `ended` is the stored termination `(end_reason, ended_at_ms, ended_by)`; when
/// present it wins over any lease math, because a closed claim can never become
/// open again. An open claim is `Stale` once `now >= expires_at_ms` and stays
/// open (`ended_at_ms IS NULL`) — the unique index keeps it occupying the stage
/// (contract §1.2).
pub fn derive_claim_status(
    ended: Option<(ClaimEndReason, Timestamp, ActorMetadata)>,
    expires_at_ms: Timestamp,
    now: Timestamp,
) -> ClaimStatus {
    match ended {
        Some((end_reason, ended_at_ms, ended_by)) => ClaimStatus::Ended {
            end_reason,
            ended_at_ms,
            ended_by,
        },
        None if is_claim_stale(expires_at_ms, now) => ClaimStatus::Stale,
        None => ClaimStatus::Active,
    }
}

/// Derive one stage's current execution state and eligibility.
///
/// The nine rules are applied in contract order and the first match wins:
///
/// 1. superseded → [`StageExecutionState::Superseded`];
/// 2. an accepted attempt → [`StageExecutionState::Accepted`];
/// 3. task not open → [`StageExecutionState::TaskClosed`];
/// 4. open claim → [`StageExecutionState::Claimed`] (`Active`) or
///    [`StageExecutionState::Stale`] (`Stale`);
/// 5. a pending-review attempt → [`StageExecutionState::Submitted`];
/// 6. active task or stage deferral → [`StageExecutionState::Deferred`];
/// 7. unmet predecessors → [`StageExecutionState::BlockedByDependencies`];
/// 8. latest attempt externally blocked → [`StageExecutionState::ExternallyBlocked`];
/// 9. otherwise → [`StageExecutionState::Eligible`], `true`.
///
/// Rule 7 is about *explicit edges* only: any submitted edge blocks, regardless
/// of the predecessor's `required` flag (contract §1.6) — `required` governs
/// `task complete`, never eligibility.
///
/// A `Some(claim)` carrying [`ClaimStatus::Ended`] is not representable in the
/// schema (an ended claim is not open) and cannot come from
/// [`derive_claim_status`]; should one reach this function it is ignored, so the
/// evaluation continues with the remaining rules rather than inventing a state.
///
/// `stage_id` is accepted for the frozen signature's shape (callers highlight
/// the stage they are asking about); the state itself is derived from the
/// stage's own records.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_stage_state(
    task_status: &TaskStatus,
    _stage_id: StageId,
    superseded_by: Option<StageId>,
    open_claim: Option<&ClaimRecord>,
    attempts: &[AttemptRecord],
    predecessor_ids: &[StageId],
    accepted_stages: &HashSet<StageId>,
    task_deferral: Option<&DeferralRecord>,
    stage_deferral: Option<&DeferralRecord>,
    now: Timestamp,
) -> (StageExecutionState, bool) {
    if superseded_by.is_some() {
        return (StageExecutionState::Superseded, false);
    }
    if attempts.iter().any(AttemptRecord::is_accepted) {
        return (StageExecutionState::Accepted, false);
    }
    if !task_status.is_open() {
        return (StageExecutionState::TaskClosed, false);
    }
    if let Some(claim) = open_claim {
        match &claim.status {
            ClaimStatus::Active => return (StageExecutionState::Claimed, false),
            ClaimStatus::Stale => return (StageExecutionState::Stale, false),
            // Unrepresentable; documented fallback above.
            ClaimStatus::Ended { .. } => {}
        }
    }
    if attempts.iter().any(AttemptRecord::is_pending_review) {
        return (StageExecutionState::Submitted, false);
    }
    if task_deferral.is_some_and(|d| d.is_active_at(now))
        || stage_deferral.is_some_and(|d| d.is_active_at(now))
    {
        return (StageExecutionState::Deferred, false);
    }
    if !predecessor_ids
        .iter()
        .all(|predecessor| accepted_stages.contains(predecessor))
    {
        return (StageExecutionState::BlockedByDependencies, false);
    }
    let latest = attempts.iter().max_by_key(|attempt| attempt.attempt_number);
    if latest.is_some_and(|attempt| {
        matches!(
            &attempt.state,
            crate::models::AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Blocked { .. }
            }
        )
    }) {
        return (StageExecutionState::ExternallyBlocked, false);
    }
    (StageExecutionState::Eligible, true)
}

/// Evaluate every stage of one task in a single pass.
///
/// Returns `(eligible_stage_ids, summaries)`:
///
/// * `eligible_stage_ids` holds the stages whose derived state is `Eligible`,
///   sorted ascending by canonical [`StageId`] (contract §10). It is *not* in
///   `stages` order: the caller may render it in any order it likes.
/// * `summaries` has exactly one entry per input stage, in `stages` order, so
///   `TaskDetail.stages` and `TaskDetail.stage_states` stay index-aligned.
///
/// `accepted_stages` is derived here from `attempts_by_stage`: a stage is
/// accepted iff one of its attempts is accepted (the schema allows at most one).
/// Predecessors come from `dependencies` as `stage_id → [depends_on_stage_id]`;
/// an edge whose endpoints are outside `stages` is still honoured if the
/// predecessor happens to be in `accepted_stages`, because eligibility is decided
/// by the edge set, not by which rows were loaded.
///
/// `latest_attempt` is the attempt with the highest `attempt_number`, not the
/// last one in the input slice: attempt order on the wire is ascending, but this
/// function must not depend on that.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_task_eligibility(
    task_status: &TaskStatus,
    stages: &[StageRecord],
    dependencies: &[StageDependency],
    assignments: &HashMap<StageId, String>,
    supersessions: &HashMap<StageId, StageId>,
    open_claims: &HashMap<StageId, ClaimRecord>,
    attempts_by_stage: &HashMap<StageId, Vec<AttemptRecord>>,
    task_deferral: Option<&DeferralRecord>,
    stage_deferrals: &HashMap<StageId, DeferralRecord>,
    now: Timestamp,
) -> (Vec<StageId>, Vec<StageExecutionSummary>) {
    let mut accepted_stages: HashSet<StageId> = HashSet::new();
    for (stage_id, attempts) in attempts_by_stage {
        if attempts.iter().any(AttemptRecord::is_accepted) {
            accepted_stages.insert(*stage_id);
        }
    }

    let mut predecessors: HashMap<StageId, Vec<StageId>> = HashMap::new();
    for dependency in dependencies {
        predecessors
            .entry(dependency.stage_id)
            .or_default()
            .push(dependency.depends_on_stage_id);
    }

    let mut eligible_stage_ids: Vec<StageId> = Vec::new();
    let mut summaries: Vec<StageExecutionSummary> = Vec::with_capacity(stages.len());

    for stage in stages {
        let attempts = attempts_by_stage
            .get(&stage.id)
            .map_or(&[][..], |attempts| attempts.as_slice());
        let predecessor_ids = predecessors
            .get(&stage.id)
            .map_or(&[][..], |ids| ids.as_slice());
        let superseded_by = supersessions.get(&stage.id).copied();
        let open_claim = open_claims.get(&stage.id);
        let (state, eligible) = evaluate_stage_state(
            task_status,
            stage.id,
            superseded_by,
            open_claim,
            attempts,
            predecessor_ids,
            &accepted_stages,
            task_deferral,
            stage_deferrals.get(&stage.id),
            now,
        );
        if eligible {
            eligible_stage_ids.push(stage.id);
        }
        summaries.push(StageExecutionSummary {
            stage_id: stage.id,
            state,
            eligible,
            assignee: assignments.get(&stage.id).cloned(),
            superseded_by,
            open_claim: open_claim.cloned(),
            latest_attempt: attempts
                .iter()
                .max_by_key(|attempt| attempt.attempt_number)
                .cloned(),
            deferral: if state == StageExecutionState::Deferred {
                stage_deferrals
                    .get(&stage.id)
                    .filter(|d| d.is_active_at(now))
                    .cloned()
                    .or_else(|| task_deferral.filter(|d| d.is_active_at(now)).cloned())
            } else {
                None
            },
            blocker_reason: if state == StageExecutionState::ExternallyBlocked {
                attempts
                    .iter()
                    .max_by_key(|attempt| attempt.attempt_number)
                    .and_then(|attempt| match &attempt.state {
                        crate::models::AttemptLifecycle::Submitted {
                            submission: AttemptSubmission::Blocked { reason, .. },
                        } => Some(reason.clone()),
                        _ => None,
                    })
            } else {
                None
            },
        });
    }

    eligible_stage_ids.sort();
    (eligible_stage_ids, summaries)
}

/// Require the task to be open before any mutating verb touches it.
///
/// Terminal closure is irreversible (contract §1.3): `completed`, `failed` and
/// `cancelled` all refuse here, and so does any future terminal state, because
/// the check is `!status.is_open()` and not an enumeration of the closed ones.
pub fn require_task_open(task: &TaskRecord, status: &TaskStatus) -> Result<(), OlorError> {
    if status.is_open() {
        return Ok(());
    }
    Err(OlorError::invalid_transition(format!(
        "task {} is {} and no longer accepts edits",
        task.id,
        status.state_name()
    ))
    .with_detail("reason", json!(REASON_TASK_CLOSED))
    .with_detail("task_id", json!(task.id.to_string()))
    .with_detail("task_status", json!(status.state_name())))
}

/// Require a stage definition to be editable, in contract order.
///
/// 1. superseded (`stage_superseded`);
/// 2. an accepted attempt (`stage_already_accepted`) — history is immutable;
/// 3. an open claim, active or stale (`stage_has_active_attempt`);
/// 4. a pending-review attempt (`stage_pending_review`, `conflict`).
///
/// Checks 1 and 2 come before the claim check because a superseded or accepted
/// stage can never be edited, so the reason must not depend on whether a stray
/// claim happens to be open.
pub fn require_stage_editable(
    stage_id: StageId,
    superseded_by: Option<StageId>,
    open_claim: Option<&ClaimRecord>,
    attempts: &[AttemptRecord],
) -> Result<(), OlorError> {
    if let Some(superseding) = superseded_by {
        return Err(superseded_error(stage_id, superseding));
    }
    if attempts.iter().any(AttemptRecord::is_accepted) {
        return Err(already_accepted_error(stage_id));
    }
    if let Some(claim) = open_claim {
        return Err(open_claim_edit_error(stage_id, claim));
    }
    if let Some(pending) = attempts.iter().find(|attempt| attempt.is_pending_review()) {
        return Err(OlorError::conflict(format!(
            "stage {stage_id} has an attempt awaiting review"
        ))
        .with_detail("reason", json!(REASON_STAGE_PENDING_REVIEW))
        .with_detail("stage_id", json!(stage_id.to_string()))
        .with_detail("attempt_id", json!(pending.id.to_string())));
    }
    Ok(())
}

/// Require a stage to be removable.
///
/// 1. superseded (`stage_superseded`) — it is history, not a live definition;
/// 2. any attempt, whatever its lifecycle (`stage_has_attempts`) — an attempt is
///    an immutable fact and its stage cannot disappear from under it.
pub fn require_stage_removable(
    stage_id: StageId,
    superseded_by: Option<StageId>,
    attempts: &[AttemptRecord],
) -> Result<(), OlorError> {
    if let Some(superseding) = superseded_by {
        return Err(superseded_error(stage_id, superseding));
    }
    if !attempts.is_empty() {
        return Err(OlorError::invalid_transition(format!(
            "stage {stage_id} has {} attempt(s) and cannot be removed",
            attempts.len()
        ))
        .with_detail("reason", json!(REASON_STAGE_HAS_ATTEMPTS))
        .with_detail("stage_id", json!(stage_id.to_string()))
        .with_detail("attempt_count", json!(attempts.len())));
    }
    Ok(())
}

/// Require a stage to be claimable by `actor` right now.
///
/// Check order (contract §5, §8):
///
/// 1. task open (`task_closed`);
/// 2. superseded (`stage_superseded`);
/// 3. accepted (`stage_already_accepted`);
/// 4. open claim → `conflict` `stage_claim_stale` when the lease expired, else
///    `conflict` `stage_already_claimed`; both carry the claim identity so the
///    caller can recover/release/transfer the exact claim it collided with;
/// 5. pending review (`stage_pending_review`, `conflict`);
/// 6. an active task or stage deferral (`task_deferred`/`stage_deferred`); the
///    stage deferral check is bypassed only when `resume_deferred` is set;
/// 7. any unmet predecessor (`dependencies_unmet`) — a superseded predecessor
///    that was never accepted still blocks, because an edge is honoured as
///    written (contract §1.6);
/// 8. the latest attempt is externally blocked (`stage_externally_blocked`),
///    unless `resume_blocked` is set;
/// 9. another actor is assigned (`actor_not_assignee`).
///
/// Assignee is last on purpose: the actor learns the real obstacle rather than
/// a role message about a stage it could never have claimed.
#[allow(clippy::too_many_arguments)]
pub fn require_stage_claimable(
    task: &TaskRecord,
    task_status: &TaskStatus,
    stage: &StageRecord,
    assignee: Option<&str>,
    actor: &str,
    superseded_by: Option<StageId>,
    open_claim: Option<&ClaimRecord>,
    attempts: &[AttemptRecord],
    unmet_predecessors: &[StageId],
    task_deferral: Option<&DeferralRecord>,
    stage_deferral: Option<&DeferralRecord>,
    now: Timestamp,
    resume_blocked: bool,
    resume_deferred: bool,
) -> Result<(), OlorError> {
    require_task_open(task, task_status)?;
    if let Some(superseding) = superseded_by {
        return Err(superseded_error(stage.id, superseding));
    }
    if attempts.iter().any(AttemptRecord::is_accepted) {
        return Err(already_accepted_error(stage.id));
    }
    if let Some(claim) = open_claim {
        let reason = match &claim.status {
            ClaimStatus::Stale => REASON_STAGE_CLAIM_STALE,
            ClaimStatus::Active | ClaimStatus::Ended { .. } => REASON_STAGE_ALREADY_CLAIMED,
        };
        return Err(claimed_error(stage.id, claim, reason));
    }
    if let Some(pending) = attempts.iter().find(|attempt| attempt.is_pending_review()) {
        return Err(OlorError::conflict(format!(
            "stage {} has an attempt awaiting review",
            stage.id
        ))
        .with_detail("reason", json!(REASON_STAGE_PENDING_REVIEW))
        .with_detail("stage_id", json!(stage.id.to_string()))
        .with_detail("attempt_id", json!(pending.id.to_string())));
    }
    if task_deferral.is_some_and(|d| d.is_active_at(now)) {
        return Err(
            OlorError::invalid_transition(format!("task {} is deferred", task.id))
                .with_detail("reason", json!(REASON_TASK_DEFERRED))
                .with_detail("task_id", json!(task.id.to_string())),
        );
    }
    if stage_deferral.is_some_and(|d| d.is_active_at(now)) && !resume_deferred {
        return Err(
            OlorError::invalid_transition(format!("stage {} is deferred", stage.id))
                .with_detail("reason", json!(REASON_STAGE_DEFERRED))
                .with_detail("stage_id", json!(stage.id.to_string()))
                .with_next_action(
                    "stage-resume",
                    "run `olor stage resume` or `olor stage claim --resume-deferred`",
                ),
        );
    }
    if !unmet_predecessors.is_empty() {
        return Err(dependencies_unmet_error(stage.id, unmet_predecessors));
    }
    if let Some(blocked) = attempts
        .iter()
        .max_by_key(|attempt| attempt.attempt_number)
        .filter(|attempt| {
            matches!(
                &attempt.state,
                crate::models::AttemptLifecycle::Submitted {
                    submission: AttemptSubmission::Blocked { .. }
                }
            )
        })
        && !resume_blocked
    {
        let blocker_reason = match &blocked.state {
            crate::models::AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Blocked { reason, .. },
            } => reason.as_str(),
            _ => unreachable!(),
        };
        return Err(OlorError::invalid_transition(format!(
            "stage {} is externally blocked",
            stage.id
        ))
        .with_detail("reason", json!(REASON_STAGE_EXTERNALLY_BLOCKED))
        .with_detail("stage_id", json!(stage.id.to_string()))
        .with_detail("attempt_id", json!(blocked.id.to_string()))
        .with_detail("blocker_reason", json!(blocker_reason))
        .with_detail(
            "blocker_class",
            json!(blocked.blocker.as_ref().map(|record| record.class.as_str())),
        )
        .with_detail(
            "unblock_action",
            json!(
                blocked
                    .blocker
                    .as_ref()
                    .map(|record| record.unblock_action.as_str())
            ),
        )
        .with_next_action("stage-claim", "run `olor stage claim --resume-blocked`"));
    }
    if let Some(expected) = assignee
        && expected != actor
    {
        return Err(OlorError::invalid_transition(format!(
            "stage {} is assigned to {expected}",
            stage.id
        ))
        .with_detail("reason", json!(roles::REASON_ACTOR_NOT_ASSIGNEE))
        .with_detail("stage_id", json!(stage.id.to_string()))
        .with_detail("assignee", json!(expected)));
    }
    Ok(())
}

/// Require the caller's claim identity to be the current open claim.
///
/// This is the fencing check: `(claim_id, generation)` from the caller must match
/// the stage's open claim exactly, so a recovered or transferred stage cannot be
/// mutated by its previous holder (the lease may still look valid on their side).
///
/// A stale claim is *not* fenced by time: it is still the open claim and the
/// caller's identity matches, so the answer is `Ok`. Staleness is a separate
/// decision ([`require_claim_not_stale`], [`require_claim_is_stale`]).
///
/// On mismatch the error is `conflict` with `claim_fenced`, and the current open
/// claim identity is reported (`null` when there is no open claim), so the caller
/// can tell "somebody else owns this" from "nobody owns this".
pub fn require_claim_fenced(
    stage_id: StageId,
    open_claim: Option<&ClaimRecord>,
    expected_claim_id: ClaimId,
    expected_generation: Generation,
) -> Result<&ClaimRecord, OlorError> {
    let matched = open_claim
        .filter(|claim| claim.id == expected_claim_id && claim.generation == expected_generation);
    if let Some(claim) = matched {
        return Ok(claim);
    }
    Err(OlorError::conflict(format!(
        "claim {} generation {} is not the current claim of stage {stage_id}",
        expected_claim_id, expected_generation
    ))
    .with_detail("reason", json!(REASON_CLAIM_FENCED))
    .with_detail("stage_id", json!(stage_id.to_string()))
    .with_detail("expected_claim_id", json!(expected_claim_id.to_string()))
    .with_detail("expected_generation", json!(expected_generation.get()))
    .with_detail(
        "current_claim_id",
        json!(open_claim.map(|claim| claim.id.to_string())),
    )
    .with_detail(
        "current_generation",
        json!(open_claim.map(|claim| claim.generation.get())),
    ))
}

/// Require `actor` to hold the claim.
///
/// Only the holder may renew or submit; ownership of the task grants no
/// execution right (that is what `transfer` is for).
pub fn require_claim_holder(claim: &ClaimRecord, actor: &str) -> Result<(), OlorError> {
    if claim.holder.actor == actor {
        return Ok(());
    }
    Err(OlorError::invalid_transition(format!(
        "claim {} is held by {}",
        claim.id, claim.holder.actor
    ))
    .with_detail("reason", json!(roles::REASON_ACTOR_NOT_CLAIM_HOLDER))
    .with_detail("claim_id", json!(claim.id.to_string()))
    .with_detail("holder", json!(claim.holder.actor)))
}

/// Require the claim's lease to still be valid at `now`.
///
/// Used by `renew` and `submit`. An expired claim cannot be resurrected by its
/// holder (contract §1.2); an authorized actor must `recover`, `transfer` or
/// `release` it first.
pub fn require_claim_not_stale(claim: &ClaimRecord, now: Timestamp) -> Result<(), OlorError> {
    if !is_claim_stale(claim.expires_at_ms, now) {
        return Ok(());
    }
    Err(OlorError::invalid_transition(format!(
        "claim {} expired at {}",
        claim.id, claim.expires_at_ms
    ))
    .with_detail("reason", json!(REASON_CLAIM_STALE))
    .with_detail("claim_id", json!(claim.id.to_string()))
    .with_detail("generation", json!(claim.generation.get()))
    .with_detail("expires_at_ms", json!(claim.expires_at_ms.unix_millis())))
}

/// Require the claim's lease to have expired at `now`.
///
/// `recover` is the inverse of `renew`: recovering a claim that is still valid
/// would be an override of a live lease, so it is refused with
/// `claim_not_stale`. The boundary is the same inclusive one as
/// [`is_claim_stale`].
pub fn require_claim_is_stale(claim: &ClaimRecord, now: Timestamp) -> Result<(), OlorError> {
    if is_claim_stale(claim.expires_at_ms, now) {
        return Ok(());
    }
    Err(OlorError::invalid_transition(format!(
        "claim {} has not expired yet (expires at {})",
        claim.id, claim.expires_at_ms
    ))
    .with_detail("reason", json!(REASON_CLAIM_NOT_STALE))
    .with_detail("claim_id", json!(claim.id.to_string()))
    .with_detail("generation", json!(claim.generation.get()))
    .with_detail("expires_at_ms", json!(claim.expires_at_ms.unix_millis())))
}

/// Require `actor` to be the stage's effective approver.
///
/// Resolution is stage override → task default → owner (`crate::roles`). Being
/// the approver grants review authority only, never edit authority.
pub fn require_approver(
    actor: &str,
    stage: &StageRecord,
    task: &TaskRecord,
) -> Result<(), OlorError> {
    let stage_approver = stage.approver.as_deref();
    let task_approver = task.default_approver.as_deref();
    let effective = roles::effective_approver(stage_approver, task_approver, &task.owner);
    if roles::may_approve(actor, stage_approver, task_approver, &task.owner) {
        return Ok(());
    }
    Err(OlorError::invalid_transition(format!(
        "stage {} may only be reviewed by {effective}",
        stage.id
    ))
    .with_detail("reason", json!(roles::REASON_ACTOR_NOT_APPROVER))
    .with_detail("stage_id", json!(stage.id.to_string()))
    .with_detail("effective_approver", json!(effective)))
}

/// Require every non-superseded required stage to be accepted.
///
/// `task complete` is irreversible, so it is gated on the *required* stages
/// only: optional stages may stay unfinished, and a superseded stage is exempt
/// because supersession replaces a definition rather than accepting it
/// (contract §1.6, §1.7). Every blocking stage id is reported, sorted ascending
/// by canonical id, so one call tells the caller everything that is missing.
pub fn check_task_completable(
    task: &TaskRecord,
    stages: &[StageRecord],
    supersessions: &HashMap<StageId, StageId>,
    accepted_stages: &HashSet<StageId>,
) -> Result<(), OlorError> {
    let mut incomplete: Vec<StageId> = stages
        .iter()
        .filter(|stage| stage.required)
        .filter(|stage| !supersessions.contains_key(&stage.id))
        .filter(|stage| !accepted_stages.contains(&stage.id))
        .map(|stage| stage.id)
        .collect();
    if incomplete.is_empty() {
        return Ok(());
    }
    incomplete.sort();
    let incomplete_stage_ids: Vec<String> = incomplete.iter().map(StageId::to_string).collect();
    Err(OlorError::invalid_transition(format!(
        "task {} still has {} required stage(s) that are not accepted",
        task.id,
        incomplete_stage_ids.len()
    ))
    .with_detail("reason", json!(REASON_REQUIRED_STAGES_INCOMPLETE))
    .with_detail("task_id", json!(task.id.to_string()))
    .with_detail("incomplete_stage_ids", json!(incomplete_stage_ids)))
}

// ---------------------------------------------------------------------------
// Shared error builders
// ---------------------------------------------------------------------------

fn superseded_error(stage_id: StageId, superseded_by: StageId) -> OlorError {
    OlorError::invalid_transition(format!(
        "stage {stage_id} was superseded by {superseded_by}"
    ))
    .with_detail("reason", json!(REASON_STAGE_SUPERSEDED))
    .with_detail("stage_id", json!(stage_id.to_string()))
    .with_detail("superseded_by", json!(superseded_by.to_string()))
}

fn already_accepted_error(stage_id: StageId) -> OlorError {
    OlorError::invalid_transition(format!("stage {stage_id} already has an accepted attempt"))
        .with_detail("reason", json!(REASON_STAGE_ALREADY_ACCEPTED))
        .with_detail("stage_id", json!(stage_id.to_string()))
}

fn open_claim_edit_error(stage_id: StageId, claim: &ClaimRecord) -> OlorError {
    OlorError::invalid_transition(format!(
        "stage {stage_id} has an open claim ({}); release, recover or transfer it first",
        claim.id
    ))
    .with_detail("reason", json!(REASON_STAGE_HAS_ACTIVE_ATTEMPT))
    .with_detail("stage_id", json!(stage_id.to_string()))
    .with_detail("claim_id", json!(claim.id.to_string()))
    .with_detail("generation", json!(claim.generation.get()))
}

fn claimed_error(stage_id: StageId, claim: &ClaimRecord, reason: &str) -> OlorError {
    let message = if reason == REASON_STAGE_CLAIM_STALE {
        format!(
            "stage {stage_id} has an expired claim ({}); recover, release or transfer it first",
            claim.id
        )
    } else {
        format!(
            "stage {stage_id} is already claimed by {}",
            claim.holder.actor
        )
    };
    OlorError::conflict(message)
        .with_detail("reason", json!(reason))
        .with_detail("stage_id", json!(stage_id.to_string()))
        .with_detail("claim_id", json!(claim.id.to_string()))
        .with_detail("generation", json!(claim.generation.get()))
        .with_detail("holder", json!(claim.holder.actor))
        .with_detail("expires_at_ms", json!(claim.expires_at_ms.unix_millis()))
}

fn dependencies_unmet_error(stage_id: StageId, unmet_predecessors: &[StageId]) -> OlorError {
    let mut unmet_predecessor_ids: Vec<String> =
        unmet_predecessors.iter().map(StageId::to_string).collect();
    unmet_predecessor_ids.sort();
    unmet_predecessor_ids.dedup();
    OlorError::invalid_transition(format!(
        "stage {stage_id} still waits for {} predecessor(s)",
        unmet_predecessor_ids.len()
    ))
    .with_detail("reason", json!(REASON_DEPENDENCIES_UNMET))
    .with_detail("stage_id", json!(stage_id.to_string()))
    .with_detail("unmet_predecessor_ids", json!(unmet_predecessor_ids))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use crate::ids::{AttemptId, TaskId, WorkItemId};
    use crate::models::{
        AttemptInterruptionReason, AttemptLifecycle, AttemptSubmission, ReviewState,
        StageDefinitionSnapshot,
    };
    use crate::time::LeaseDuration;
    use crate::version::Version;
    use serde_json::Value;
    use uuid::Uuid;

    // -- builders ----------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn evaluate_stage_state(
        task_status: &TaskStatus,
        stage_id: StageId,
        superseded_by: Option<StageId>,
        open_claim: Option<&ClaimRecord>,
        attempts: &[AttemptRecord],
        predecessors: &[StageId],
        accepted: &HashSet<StageId>,
    ) -> (StageExecutionState, bool) {
        super::evaluate_stage_state(
            task_status,
            stage_id,
            superseded_by,
            open_claim,
            attempts,
            predecessors,
            accepted,
            None,
            None,
            ts(0),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn evaluate_task_eligibility(
        task_status: &TaskStatus,
        stages: &[StageRecord],
        deps: &[StageDependency],
        assignments: &HashMap<StageId, String>,
        supersessions: &HashMap<StageId, StageId>,
        claims: &HashMap<StageId, ClaimRecord>,
        attempts: &HashMap<StageId, Vec<AttemptRecord>>,
    ) -> (Vec<StageId>, Vec<StageExecutionSummary>) {
        super::evaluate_task_eligibility(
            task_status,
            stages,
            deps,
            assignments,
            supersessions,
            claims,
            attempts,
            None,
            &HashMap::new(),
            ts(0),
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn require_stage_claimable(
        task: &TaskRecord,
        status: &TaskStatus,
        stage: &StageRecord,
        assignee: Option<&str>,
        actor: &str,
        superseded: Option<StageId>,
        claim: Option<&ClaimRecord>,
        attempts: &[AttemptRecord],
        unmet: &[StageId],
    ) -> Result<(), OlorError> {
        super::require_stage_claimable(
            task,
            status,
            stage,
            assignee,
            actor,
            superseded,
            claim,
            attempts,
            unmet,
            None,
            None,
            ts(0),
            false,
            false,
        )
    }

    fn ts(millis: i64) -> Timestamp {
        Timestamp::from_unix_millis(millis)
    }

    fn actor(name: &str) -> ActorMetadata {
        ActorMetadata::parse(name, None, None).expect("valid actor name")
    }

    fn stage_id(n: u8) -> StageId {
        let mut bytes = [0_u8; 16];
        bytes[15] = n;
        StageId::from_uuid(Uuid::from_bytes(bytes))
    }

    fn attempt_id(n: u8) -> AttemptId {
        let mut bytes = [0_u8; 16];
        bytes[15] = n;
        AttemptId::from_uuid(Uuid::from_bytes(bytes))
    }

    fn claim_id(n: u8) -> ClaimId {
        let mut bytes = [0_u8; 16];
        bytes[15] = n;
        ClaimId::from_uuid(Uuid::from_bytes(bytes))
    }

    fn task(owner: &str) -> TaskRecord {
        TaskRecord {
            id: TaskId::generate(),
            work_item_id: WorkItemId::generate(),
            title: "task".to_owned(),
            description: None,
            owner: owner.to_owned(),
            default_approver: None,
            editors: Vec::new(),
            version: Version::INITIAL,
            created_at_ms: ts(0),
        }
    }

    fn stage(task_id: TaskId, n: u8, required: bool) -> StageRecord {
        StageRecord {
            id: stage_id(n),
            task_id,
            title: format!("stage {n}"),
            description: None,
            required,
            approver: None,
            definition_revision: Version::INITIAL,
            version: Version::INITIAL,
            created_at_ms: ts(i64::from(n)),
        }
    }

    fn definition(required: bool) -> StageDefinitionSnapshot {
        StageDefinitionSnapshot {
            definition_revision: Version::INITIAL,
            title: "stage".to_owned(),
            description: None,
            required,
        }
    }

    fn attempt_at(stage: u8, number: i64, state: AttemptLifecycle) -> AttemptRecord {
        AttemptRecord {
            id: attempt_id(u8::try_from(number).expect("small attempt number")),
            stage_id: stage_id(stage),
            task_id: TaskId::generate(),
            attempt_number: Version::new(number).expect("positive attempt number"),
            claim_id: claim_id(u8::try_from(number).expect("small attempt number")),
            generation: Generation::new(number).expect("positive generation"),
            executor: actor("holder"),
            definition: definition(true),
            started_at_ms: ts(number),
            state,
            evidence_count: None,
            blocker: None,
            evidence_waived: false,
        }
    }

    fn active_attempt(stage: u8, number: i64) -> AttemptRecord {
        attempt_at(stage, number, AttemptLifecycle::Active)
    }

    fn interrupted_attempt(stage: u8, number: i64) -> AttemptRecord {
        attempt_at(
            stage,
            number,
            AttemptLifecycle::Interrupted {
                interruption_reason: AttemptInterruptionReason::ClaimReleased,
                reason: None,
                interrupted_at_ms: ts(10),
                interrupted_by: actor("releaser"),
            },
        )
    }

    fn pending_attempt(stage: u8, number: i64) -> AttemptRecord {
        attempt_at(
            stage,
            number,
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Succeeded {
                    reason: None,
                    submitted_at_ms: ts(10),
                    review: ReviewState::PendingReview,
                },
            },
        )
    }

    fn accepted_attempt(stage: u8, number: i64) -> AttemptRecord {
        attempt_at(
            stage,
            number,
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Succeeded {
                    reason: None,
                    submitted_at_ms: ts(10),
                    review: ReviewState::Accepted {
                        reason: None,
                        reviewed_at_ms: ts(11),
                        reviewed_by: actor("approver"),
                    },
                },
            },
        )
    }

    fn rejected_attempt(stage: u8, number: i64) -> AttemptRecord {
        attempt_at(
            stage,
            number,
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Succeeded {
                    reason: None,
                    submitted_at_ms: ts(10),
                    review: ReviewState::Rejected {
                        reason: "not done".to_owned(),
                        reviewed_at_ms: ts(11),
                        reviewed_by: actor("approver"),
                    },
                },
            },
        )
    }

    fn failed_attempt(stage: u8, number: i64) -> AttemptRecord {
        attempt_at(
            stage,
            number,
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Failed {
                    reason: "broke".to_owned(),
                    submitted_at_ms: ts(10),
                },
            },
        )
    }

    fn blocked_attempt(stage: u8, number: i64) -> AttemptRecord {
        attempt_at(
            stage,
            number,
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Blocked {
                    reason: "waiting".to_owned(),
                    submitted_at_ms: ts(10),
                    blocker: None,
                    unblock_action: None,
                },
            },
        )
    }

    fn claim_at(
        stage: u8,
        generation: i64,
        expires_at_ms: i64,
        status: ClaimStatus,
    ) -> ClaimRecord {
        ClaimRecord {
            id: claim_id(u8::try_from(generation).expect("small generation")),
            stage_id: stage_id(stage),
            task_id: TaskId::generate(),
            attempt_id: attempt_id(u8::try_from(generation).expect("small generation")),
            generation: Generation::new(generation).expect("positive generation"),
            holder: actor("holder"),
            lease_ms: LeaseDuration::DEFAULT,
            acquired_at_ms: ts(0),
            renewed_at_ms: None,
            expires_at_ms: ts(expires_at_ms),
            status,
        }
    }

    fn active_claim(stage: u8, generation: i64) -> ClaimRecord {
        claim_at(stage, generation, 1_000_000, ClaimStatus::Active)
    }

    fn stale_claim(stage: u8, generation: i64) -> ClaimRecord {
        claim_at(stage, generation, 1_000_000, ClaimStatus::Stale)
    }

    fn closed_task_status() -> TaskStatus {
        TaskStatus::Completed {
            reason: None,
            closed_at_ms: ts(5_000),
            closed_by: actor("owner-1"),
        }
    }

    /// Assert the error class and exit code, then return the frozen stable
    /// spelling (`docs/phase-3-contract.md` §9) so the call site states it once.
    fn invalid_transition(error: &OlorError) -> &'static str {
        assert_eq!(error.code(), ErrorCode::InvalidTransition, "{error:?}");
        assert_eq!(error.exit_code(), 5);
        error.code().as_str()
    }

    /// Same contract as [`invalid_transition`], for `conflict` (exit 4).
    fn conflict(error: &OlorError) -> &'static str {
        assert_eq!(error.code(), ErrorCode::Conflict, "{error:?}");
        assert_eq!(error.exit_code(), 4);
        error.code().as_str()
    }

    fn reason(error: &OlorError) -> &str {
        error
            .details()
            .get("reason")
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("missing reason detail: {error:?}"))
    }

    fn detail_str<'a>(error: &'a OlorError, key: &str) -> &'a str {
        error
            .details()
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("missing {key} detail: {error:?}"))
    }

    fn detail_i64(error: &OlorError, key: &str) -> i64 {
        error
            .details()
            .get(key)
            .and_then(Value::as_i64)
            .unwrap_or_else(|| panic!("missing {key} detail: {error:?}"))
    }

    fn detail_strings(error: &OlorError, key: &str) -> Vec<String> {
        error
            .details()
            .get(key)
            .and_then(Value::as_array)
            .unwrap_or_else(|| panic!("missing {key} detail: {error:?}"))
            .iter()
            .map(|value| value.as_str().expect("string id").to_owned())
            .collect()
    }

    // -- is_claim_stale ----------------------------------------------------

    #[test]
    fn claim_is_active_strictly_before_expiration() {
        assert!(!is_claim_stale(ts(1_000), ts(999)));
        assert!(!is_claim_stale(ts(1_000), ts(0)));
        assert!(!is_claim_stale(ts(1_000), ts(-5)));
    }

    #[test]
    fn claim_is_stale_at_the_expiration_instant() {
        // Boundary: the lease's last live instant is `expires_at_ms - 1`.
        assert!(is_claim_stale(ts(1_000), ts(1_000)));
        assert!(!is_claim_stale(ts(1_000), ts(999)));
    }

    #[test]
    fn claim_is_stale_after_expiration() {
        assert!(is_claim_stale(ts(1_000), ts(1_001)));
        assert!(is_claim_stale(ts(0), ts(i64::MAX)));
    }

    // -- derive_claim_status -----------------------------------------------

    #[test]
    fn ended_claim_reports_its_termination_and_ignores_lease_math() {
        let status = derive_claim_status(
            Some((ClaimEndReason::Recovered, ts(500), actor("owner-1"))),
            ts(1_000),
            ts(999_999),
        );
        let ClaimStatus::Ended {
            end_reason,
            ended_at_ms,
            ended_by,
        } = status
        else {
            panic!("expected an ended claim");
        };
        assert_eq!(end_reason, ClaimEndReason::Recovered);
        assert_eq!(ended_at_ms, ts(500));
        assert_eq!(ended_by.actor, "owner-1");
    }

    #[test]
    fn open_claim_is_active_before_expiration_and_stale_at_or_after_it() {
        assert_eq!(
            derive_claim_status(None, ts(1_000), ts(999)),
            ClaimStatus::Active
        );
        assert_eq!(
            derive_claim_status(None, ts(1_000), ts(1_000)),
            ClaimStatus::Stale
        );
        assert_eq!(
            derive_claim_status(None, ts(1_000), ts(1_001)),
            ClaimStatus::Stale
        );
    }

    // -- evaluate_stage_state ---------------------------------------------

    #[test]
    fn superseded_stage_wins_over_accepted_claim_and_closure() {
        let accepted = [accepted_attempt(1, 1)];
        let claim = active_claim(1, 2);
        let (state, eligible) = evaluate_stage_state(
            &closed_task_status(),
            stage_id(1),
            Some(stage_id(9)),
            Some(&claim),
            &accepted,
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Superseded);
        assert!(!eligible);
    }

    #[test]
    fn accepted_attempt_wins_over_closed_task_and_open_claim() {
        let attempts = [accepted_attempt(1, 1)];
        let claim = active_claim(1, 2);
        let (state, eligible) = evaluate_stage_state(
            &closed_task_status(),
            stage_id(1),
            None,
            Some(&claim),
            &attempts,
            &[stage_id(2)],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Accepted);
        assert!(!eligible);
    }

    #[test]
    fn closed_task_wins_over_open_claim_and_pending_review() {
        let attempts = [pending_attempt(1, 1)];
        let claim = active_claim(1, 2);
        let (state, eligible) = evaluate_stage_state(
            &closed_task_status(),
            stage_id(1),
            None,
            Some(&claim),
            &attempts,
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::TaskClosed);
        assert!(!eligible);
    }

    #[test]
    fn active_open_claim_reports_claimed() {
        let claim = active_claim(1, 3);
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            Some(&claim),
            &[active_attempt(1, 1)],
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Claimed);
        assert!(!eligible);
    }

    #[test]
    fn stale_open_claim_reports_stale_and_stays_exclusive() {
        let claim = stale_claim(1, 3);
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            Some(&claim),
            &[interrupted_attempt(1, 1)],
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Stale);
        assert!(!eligible);
    }

    #[test]
    fn open_claim_with_ended_status_falls_through_to_eligibility() {
        // Unrepresentable in the schema; the documented fallback must not
        // invent a state, so the remaining rules decide.
        let claim = claim_at(
            1,
            2,
            1_000_000,
            ClaimStatus::Ended {
                end_reason: ClaimEndReason::Released,
                ended_at_ms: ts(10),
                ended_by: actor("holder"),
            },
        );
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            Some(&claim),
            &[],
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Eligible);
        assert!(eligible);
    }

    #[test]
    fn pending_review_attempt_reports_submitted() {
        let attempts = [pending_attempt(1, 1)];
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &attempts,
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Submitted);
        assert!(!eligible);
    }

    #[test]
    fn stage_without_predecessors_is_eligible() {
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &[],
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Eligible);
        assert!(eligible);
    }

    #[test]
    fn stage_is_eligible_once_every_predecessor_is_accepted() {
        let accepted: HashSet<StageId> = [stage_id(2), stage_id(3)].into_iter().collect();
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &[],
            &[stage_id(2), stage_id(3)],
            &accepted,
        );
        assert_eq!(state, StageExecutionState::Eligible);
        assert!(eligible);
    }

    #[test]
    fn one_unaccepted_predecessor_blocks_the_stage() {
        let accepted: HashSet<StageId> = [stage_id(2)].into_iter().collect();
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &[],
            &[stage_id(2), stage_id(3)],
            &accepted,
        );
        assert_eq!(state, StageExecutionState::BlockedByDependencies);
        assert!(!eligible);
    }

    #[test]
    fn failed_rejected_and_interrupted_attempts_leave_stage_retryable() {
        let history = [
            failed_attempt(1, 1),
            rejected_attempt(1, 2),
            interrupted_attempt(1, 3),
        ];
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &history,
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Eligible);
        assert!(eligible);
        let blocked = [blocked_attempt(1, 1)];
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &blocked,
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::ExternallyBlocked);
        assert!(!eligible);
    }

    #[test]
    fn active_deferrals_defer_stages_and_expire_at_their_deadline() {
        let deferral = DeferralRecord {
            reason: "wait".into(),
            until_ms: Some(ts(50)),
            deferred_at_ms: ts(10),
            deferred_by: actor("owner"),
        };
        let accepted = HashSet::new();
        let (state, eligible) = super::evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &[],
            &[],
            &accepted,
            None,
            Some(&deferral),
            ts(49),
        );
        assert_eq!(state, StageExecutionState::Deferred);
        assert!(!eligible);
        let (state, eligible) = super::evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &[],
            &[],
            &accepted,
            None,
            Some(&deferral),
            ts(50),
        );
        assert_eq!(state, StageExecutionState::Eligible);
        assert!(eligible);
        let (state, _) = super::evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &[],
            &[],
            &accepted,
            Some(&deferral),
            None,
            ts(49),
        );
        assert_eq!(state, StageExecutionState::Deferred);
    }

    #[test]
    fn an_active_attempt_without_an_open_claim_does_not_block_eligibility() {
        // A claim and its attempt are written together; if the caller loaded a
        // claim-less snapshot, the attempt alone must not report `Claimed`.
        let attempts = [active_attempt(1, 1)];
        let (state, eligible) = evaluate_stage_state(
            &TaskStatus::Open,
            stage_id(1),
            None,
            None,
            &attempts,
            &[],
            &HashSet::new(),
        );
        assert_eq!(state, StageExecutionState::Eligible);
        assert!(eligible);
    }

    // -- evaluate_task_eligibility ----------------------------------------

    #[test]
    fn summaries_follow_stage_order_and_report_the_highest_attempt_number() {
        let owner = task("owner-1");
        let stages = vec![
            stage(owner.id, 3, true),
            stage(owner.id, 1, true),
            stage(owner.id, 2, false),
        ];
        let mut attempts_by_stage: HashMap<StageId, Vec<AttemptRecord>> = HashMap::new();
        attempts_by_stage.insert(
            stage_id(1),
            vec![
                failed_attempt(1, 1),
                failed_attempt(1, 3),
                interrupted_attempt(1, 2),
            ],
        );

        let (_, summaries) = evaluate_task_eligibility(
            &TaskStatus::Open,
            &stages,
            &[],
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &attempts_by_stage,
        );

        let ids: Vec<StageId> = summaries.iter().map(|entry| entry.stage_id).collect();
        assert_eq!(ids, vec![stage_id(3), stage_id(1), stage_id(2)]);
        let latest = summaries[1]
            .latest_attempt
            .as_ref()
            .expect("stage 1 has attempts");
        assert_eq!(latest.attempt_number.get(), 3);
        assert!(summaries[0].latest_attempt.is_none());
    }

    #[test]
    fn eligible_stage_ids_are_sorted_independently_of_stage_order() {
        let owner = task("owner-1");
        let stages = vec![
            stage(owner.id, 5, true),
            stage(owner.id, 2, true),
            stage(owner.id, 9, true),
        ];
        let (eligible, summaries) = evaluate_task_eligibility(
            &TaskStatus::Open,
            &stages,
            &[],
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(eligible, vec![stage_id(2), stage_id(5), stage_id(9)]);
        assert!(summaries.iter().all(|entry| entry.eligible));
        assert!(
            summaries
                .iter()
                .all(|entry| entry.state == StageExecutionState::Eligible)
        );
    }

    #[test]
    fn dependents_are_blocked_until_the_predecessor_attempt_is_accepted() {
        let owner = task("owner-1");
        let stages = vec![stage(owner.id, 1, true), stage(owner.id, 2, true)];
        let dependencies = vec![StageDependency {
            stage_id: stage_id(2),
            depends_on_stage_id: stage_id(1),
            created_at_ms: ts(1),
        }];

        // Nothing accepted yet: stage 1 eligible, stage 2 blocked.
        let (eligible, summaries) = evaluate_task_eligibility(
            &TaskStatus::Open,
            &stages,
            &dependencies,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(eligible, vec![stage_id(1)]);
        assert_eq!(
            summaries[1].state,
            StageExecutionState::BlockedByDependencies
        );
        assert!(!summaries[1].eligible);

        // Stage 1 accepted: dependent becomes eligible.
        let mut attempts_by_stage: HashMap<StageId, Vec<AttemptRecord>> = HashMap::new();
        attempts_by_stage.insert(stage_id(1), vec![accepted_attempt(1, 1)]);
        let (eligible, summaries) = evaluate_task_eligibility(
            &TaskStatus::Open,
            &stages,
            &dependencies,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &attempts_by_stage,
        );
        assert_eq!(eligible, vec![stage_id(2)]);
        assert_eq!(summaries[0].state, StageExecutionState::Accepted);
        assert_eq!(summaries[1].state, StageExecutionState::Eligible);
    }

    #[test]
    fn an_optional_predecessor_still_blocks_its_dependents() {
        // Contract §1.6: an explicit edge blocks regardless of `required`.
        let owner = task("owner-1");
        let stages = vec![stage(owner.id, 1, false), stage(owner.id, 2, true)];
        let dependencies = vec![StageDependency {
            stage_id: stage_id(2),
            depends_on_stage_id: stage_id(1),
            created_at_ms: ts(1),
        }];
        let (eligible, summaries) = evaluate_task_eligibility(
            &TaskStatus::Open,
            &stages,
            &dependencies,
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(eligible, vec![stage_id(1)]);
        assert_eq!(
            summaries[1].state,
            StageExecutionState::BlockedByDependencies
        );
    }

    #[test]
    fn superseded_and_assigned_stages_are_reported_but_not_eligible() {
        let owner = task("owner-1");
        let stages = vec![stage(owner.id, 1, true), stage(owner.id, 2, true)];
        let assignments: HashMap<StageId, String> =
            [(stage_id(1), "alice".to_owned())].into_iter().collect();
        let supersessions: HashMap<StageId, StageId> =
            [(stage_id(1), stage_id(9))].into_iter().collect();
        let (eligible, summaries) = evaluate_task_eligibility(
            &TaskStatus::Open,
            &stages,
            &[],
            &assignments,
            &supersessions,
            &HashMap::new(),
            &HashMap::new(),
        );
        assert_eq!(eligible, vec![stage_id(2)]);
        assert_eq!(summaries[0].state, StageExecutionState::Superseded);
        assert_eq!(summaries[0].superseded_by, Some(stage_id(9)));
        assert_eq!(summaries[0].assignee.as_deref(), Some("alice"));
        assert!(summaries[1].assignee.is_none());
    }

    #[test]
    fn open_claims_are_copied_into_the_summary() {
        let owner = task("owner-1");
        let stages = vec![stage(owner.id, 1, true)];
        let claim = active_claim(1, 4);
        let open_claims: HashMap<StageId, ClaimRecord> =
            [(stage_id(1), claim.clone())].into_iter().collect();
        let (eligible, summaries) = evaluate_task_eligibility(
            &TaskStatus::Open,
            &stages,
            &[],
            &HashMap::new(),
            &HashMap::new(),
            &open_claims,
            &HashMap::new(),
        );
        assert!(eligible.is_empty());
        assert_eq!(summaries[0].state, StageExecutionState::Claimed);
        assert_eq!(summaries[0].open_claim, Some(claim));
    }

    #[test]
    fn a_closed_task_closes_every_stage_even_with_pending_review() {
        let owner = task("owner-1");
        let stages = vec![stage(owner.id, 1, true), stage(owner.id, 2, true)];
        let mut attempts_by_stage: HashMap<StageId, Vec<AttemptRecord>> = HashMap::new();
        attempts_by_stage.insert(stage_id(1), vec![pending_attempt(1, 1)]);
        let (eligible, summaries) = evaluate_task_eligibility(
            &closed_task_status(),
            &stages,
            &[],
            &HashMap::new(),
            &HashMap::new(),
            &HashMap::new(),
            &attempts_by_stage,
        );
        assert!(eligible.is_empty());
        assert!(
            summaries
                .iter()
                .all(|entry| entry.state == StageExecutionState::TaskClosed)
        );
    }

    #[test]
    fn dependency_input_order_does_not_change_the_result() {
        let owner = task("owner-1");
        let stages = vec![stage(owner.id, 1, true), stage(owner.id, 2, true)];
        let forward = vec![
            StageDependency {
                stage_id: stage_id(2),
                depends_on_stage_id: stage_id(1),
                created_at_ms: ts(1),
            },
            StageDependency {
                stage_id: stage_id(2),
                depends_on_stage_id: stage_id(3),
                created_at_ms: ts(2),
            },
        ];
        let mut reversed = forward.clone();
        reversed.reverse();

        let evaluate = |dependencies: &[StageDependency]| {
            evaluate_task_eligibility(
                &TaskStatus::Open,
                &stages,
                dependencies,
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
                &HashMap::new(),
            )
        };
        let (forward_eligible, forward_summaries) = evaluate(&forward);
        let (reversed_eligible, reversed_summaries) = evaluate(&reversed);
        assert_eq!(forward_eligible, reversed_eligible);
        assert_eq!(forward_eligible, vec![stage_id(1)]);
        assert_eq!(forward_summaries, reversed_summaries);
    }

    // -- require_task_open -------------------------------------------------

    #[test]
    fn open_task_passes_the_openness_gate() {
        let record = task("owner-1");
        assert!(require_task_open(&record, &TaskStatus::Open).is_ok());
    }

    #[test]
    fn every_terminal_task_status_is_refused() {
        let record = task("owner-1");
        let closed = [
            closed_task_status(),
            TaskStatus::Failed {
                reason: "broke".to_owned(),
                closed_at_ms: ts(5_000),
                closed_by: actor("owner-1"),
            },
            TaskStatus::Cancelled {
                reason: "dropped".to_owned(),
                closed_at_ms: ts(5_000),
                closed_by: actor("owner-1"),
            },
        ];
        for status in &closed {
            let error = require_task_open(&record, status).expect_err("closed task is refused");
            assert_eq!(invalid_transition(&error), "invalid_transition");
            assert_eq!(reason(&error), REASON_TASK_CLOSED);
            assert_eq!(detail_str(&error, "task_id"), record.id.to_string());
            assert_eq!(detail_str(&error, "task_status"), status.state_name());
        }
    }

    // -- require_stage_editable -------------------------------------------

    #[test]
    fn a_clean_stage_is_editable() {
        let ok = require_stage_editable(stage_id(1), None, None, &[]);
        assert!(ok.is_ok());
    }

    #[test]
    fn supersession_beats_every_other_edit_blocker() {
        let attempts = [accepted_attempt(1, 1), pending_attempt(1, 2)];
        let claim = active_claim(1, 3);
        let error = require_stage_editable(stage_id(1), Some(stage_id(2)), Some(&claim), &attempts)
            .expect_err("superseded stage is not editable");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_STAGE_SUPERSEDED);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
        assert_eq!(detail_str(&error, "superseded_by"), stage_id(2).to_string());
    }

    #[test]
    fn an_accepted_stage_is_not_editable() {
        let attempts = [accepted_attempt(1, 1)];
        let claim = active_claim(1, 2);
        let error = require_stage_editable(stage_id(1), None, Some(&claim), &attempts)
            .expect_err("accepted stage is frozen");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_STAGE_ALREADY_ACCEPTED);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
    }

    #[test]
    fn an_open_claim_blocks_edits_and_a_stale_one_blocks_them_too() {
        for claim in [active_claim(1, 2), stale_claim(1, 2)] {
            let error = require_stage_editable(stage_id(1), None, Some(&claim), &[])
                .expect_err("open claim freezes the definition");
            assert_eq!(invalid_transition(&error), "invalid_transition");
            assert_eq!(reason(&error), REASON_STAGE_HAS_ACTIVE_ATTEMPT);
            assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
            assert_eq!(detail_str(&error, "claim_id"), claim.id.to_string());
            assert_eq!(detail_i64(&error, "generation"), claim.generation.get());
        }
    }

    #[test]
    fn a_pending_review_blocks_edits_with_a_conflict() {
        let attempts = [pending_attempt(1, 1)];
        let error = require_stage_editable(stage_id(1), None, None, &attempts)
            .expect_err("pending review freezes the definition");
        assert_eq!(conflict(&error), "conflict");
        assert_eq!(reason(&error), REASON_STAGE_PENDING_REVIEW);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
        assert_eq!(detail_str(&error, "attempt_id"), attempts[0].id.to_string());
    }

    #[test]
    fn failed_or_interrupted_history_does_not_block_edits() {
        let attempts = [failed_attempt(1, 1), interrupted_attempt(1, 2)];
        assert!(require_stage_editable(stage_id(1), None, None, &attempts).is_ok());
    }

    // -- require_stage_removable ------------------------------------------

    #[test]
    fn a_stage_without_history_is_removable() {
        assert!(require_stage_removable(stage_id(1), None, &[]).is_ok());
    }

    #[test]
    fn a_superseded_stage_cannot_be_removed() {
        let error = require_stage_removable(stage_id(1), Some(stage_id(2)), &[])
            .expect_err("superseded stage is history");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_STAGE_SUPERSEDED);
        assert_eq!(detail_str(&error, "superseded_by"), stage_id(2).to_string());
    }

    #[test]
    fn any_attempt_prevents_removal() {
        let attempts = [interrupted_attempt(1, 1), failed_attempt(1, 2)];
        let error = require_stage_removable(stage_id(1), None, &attempts)
            .expect_err("attempt history pins the stage");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_STAGE_HAS_ATTEMPTS);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
        assert_eq!(detail_i64(&error, "attempt_count"), 2);
    }

    // -- require_stage_claimable ------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn claimable<'a>(
        record: &'a TaskRecord,
        status: &'a TaskStatus,
        stage_record: &'a StageRecord,
        assignee: Option<&'a str>,
        superseded_by: Option<StageId>,
        open_claim: Option<&'a ClaimRecord>,
        attempts: &'a [AttemptRecord],
        unmet: &'a [StageId],
    ) -> Result<(), OlorError> {
        require_stage_claimable(
            record,
            status,
            stage_record,
            assignee,
            "holder",
            superseded_by,
            open_claim,
            attempts,
            unmet,
        )
    }

    #[test]
    fn claimability_requires_explicit_resume_for_deferrals_and_blocks() {
        let record = task("owner-1");
        let stage_record = stage(record.id, 1, true);
        let deferral = DeferralRecord {
            reason: "paused".into(),
            until_ms: None,
            deferred_at_ms: ts(1),
            deferred_by: actor("owner-1"),
        };
        let error = super::require_stage_claimable(
            &record,
            &TaskStatus::Open,
            &stage_record,
            None,
            "holder",
            None,
            None,
            &[],
            &[],
            None,
            Some(&deferral),
            ts(2),
            false,
            false,
        )
        .expect_err("deferred stage blocked");
        assert_eq!(reason(&error), REASON_STAGE_DEFERRED);
        assert!(
            super::require_stage_claimable(
                &record,
                &TaskStatus::Open,
                &stage_record,
                None,
                "holder",
                None,
                None,
                &[],
                &[],
                None,
                Some(&deferral),
                ts(2),
                false,
                true
            )
            .is_ok()
        );
        let blocked = [blocked_attempt(1, 1)];
        let error = super::require_stage_claimable(
            &record,
            &TaskStatus::Open,
            &stage_record,
            None,
            "holder",
            None,
            None,
            &blocked,
            &[],
            None,
            None,
            ts(2),
            false,
            false,
        )
        .expect_err("external block requires resume");
        assert_eq!(reason(&error), REASON_STAGE_EXTERNALLY_BLOCKED);
        assert!(
            super::require_stage_claimable(
                &record,
                &TaskStatus::Open,
                &stage_record,
                None,
                "holder",
                None,
                None,
                &blocked,
                &[],
                None,
                None,
                ts(2),
                true,
                false
            )
            .is_ok()
        );
    }

    #[test]
    fn a_free_stage_on_an_open_task_is_claimable() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        assert!(
            claimable(
                &record,
                &TaskStatus::Open,
                &definition,
                None,
                None,
                None,
                &[],
                &[]
            )
            .is_ok()
        );
        assert!(
            claimable(
                &record,
                &TaskStatus::Open,
                &definition,
                Some("holder"),
                None,
                None,
                &[],
                &[]
            )
            .is_ok()
        );
    }

    #[test]
    fn a_closed_task_beats_every_claim_precondition() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let claim = active_claim(1, 2);
        let attempts = [accepted_attempt(1, 1)];
        let error = claimable(
            &record,
            &closed_task_status(),
            &definition,
            Some("someone-else"),
            Some(stage_id(2)),
            Some(&claim),
            &attempts,
            &[stage_id(9)],
        )
        .expect_err("closed task refuses claims");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_TASK_CLOSED);
    }

    #[test]
    fn supersession_beats_acceptance_on_claim() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let attempts = [accepted_attempt(1, 1)];
        let error = claimable(
            &record,
            &TaskStatus::Open,
            &definition,
            None,
            Some(stage_id(7)),
            None,
            &attempts,
            &[],
        )
        .expect_err("superseded stage is not claimable");
        assert_eq!(reason(&error), REASON_STAGE_SUPERSEDED);
        assert_eq!(detail_str(&error, "superseded_by"), stage_id(7).to_string());
    }

    #[test]
    fn an_accepted_stage_is_not_claimable() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let attempts = [accepted_attempt(1, 1)];
        let error = claimable(
            &record,
            &TaskStatus::Open,
            &definition,
            None,
            None,
            None,
            &attempts,
            &[],
        )
        .expect_err("accepted stage is not claimable");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_STAGE_ALREADY_ACCEPTED);
    }

    #[test]
    fn an_active_claim_yields_stage_already_claimed_with_the_claim_identity() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let claim = active_claim(1, 3);
        let error = claimable(
            &record,
            &TaskStatus::Open,
            &definition,
            None,
            None,
            Some(&claim),
            &[],
            &[],
        )
        .expect_err("active claim wins");
        assert_eq!(conflict(&error), "conflict");
        assert_eq!(reason(&error), REASON_STAGE_ALREADY_CLAIMED);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
        assert_eq!(detail_str(&error, "claim_id"), claim.id.to_string());
        assert_eq!(detail_i64(&error, "generation"), 3);
        assert_eq!(detail_str(&error, "holder"), "holder");
        assert_eq!(
            detail_i64(&error, "expires_at_ms"),
            claim.expires_at_ms.unix_millis()
        );
    }

    #[test]
    fn a_stale_claim_yields_stage_claim_stale_with_the_claim_identity() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let claim = stale_claim(1, 5);
        let error = claimable(
            &record,
            &TaskStatus::Open,
            &definition,
            None,
            None,
            Some(&claim),
            &[],
            &[],
        )
        .expect_err("stale claim still occupies the stage");
        assert_eq!(conflict(&error), "conflict");
        assert_eq!(reason(&error), REASON_STAGE_CLAIM_STALE);
        assert_eq!(detail_str(&error, "claim_id"), claim.id.to_string());
        assert_eq!(detail_i64(&error, "generation"), 5);
        assert_eq!(detail_str(&error, "holder"), "holder");
        assert_eq!(
            detail_i64(&error, "expires_at_ms"),
            claim.expires_at_ms.unix_millis()
        );
    }

    #[test]
    fn pending_review_beats_unmet_predecessors_and_assignment() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let attempts = [pending_attempt(1, 1)];
        let error = claimable(
            &record,
            &TaskStatus::Open,
            &definition,
            Some("someone-else"),
            None,
            None,
            &attempts,
            &[stage_id(2)],
        )
        .expect_err("pending review wins");
        assert_eq!(conflict(&error), "conflict");
        assert_eq!(reason(&error), REASON_STAGE_PENDING_REVIEW);
        assert_eq!(detail_str(&error, "attempt_id"), attempts[0].id.to_string());
    }

    #[test]
    fn unmet_predecessors_beat_assignment_and_are_sorted_and_deduplicated() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let unmet = [stage_id(9), stage_id(3), stage_id(9), stage_id(4)];
        let error = claimable(
            &record,
            &TaskStatus::Open,
            &definition,
            Some("someone-else"),
            None,
            None,
            &[],
            &unmet,
        )
        .expect_err("unmet predecessors win");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_DEPENDENCIES_UNMET);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
        assert_eq!(
            detail_strings(&error, "unmet_predecessor_ids"),
            vec![
                stage_id(3).to_string(),
                stage_id(4).to_string(),
                stage_id(9).to_string()
            ]
        );
    }

    #[test]
    fn an_explicit_assignment_to_another_actor_is_refused() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        let error = claimable(
            &record,
            &TaskStatus::Open,
            &definition,
            Some("alice"),
            None,
            None,
            &[],
            &[],
        )
        .expect_err("assignment wins");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), roles::REASON_ACTOR_NOT_ASSIGNEE);
        assert_eq!(detail_str(&error, "assignee"), "alice");
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
    }

    // -- require_claim_fenced --------------------------------------------

    #[test]
    fn a_matching_claim_and_generation_pass_the_fence() {
        let claim = claim_at(1, 2, 1_000_000, ClaimStatus::Active);
        let fenced = require_claim_fenced(stage_id(1), Some(&claim), claim.id, claim.generation)
            .expect("identity matches");
        assert_eq!(fenced.id, claim.id);
        assert_eq!(fenced.generation, claim.generation);
    }

    #[test]
    fn a_stale_claim_still_passes_the_fence() {
        // Fencing is identity, not time; staleness is a separate decision.
        let claim = stale_claim(1, 2);
        assert!(
            require_claim_fenced(stage_id(1), Some(&claim), claim.id, claim.generation).is_ok()
        );
    }

    #[test]
    fn a_superseding_claim_fails_the_fence_and_reports_the_current_owner() {
        let current = claim_at(1, 3, 1_000_000, ClaimStatus::Active);
        let error = require_claim_fenced(
            stage_id(1),
            Some(&current),
            claim_id(2),
            Generation::new(2).expect("positive generation"),
        )
        .expect_err("old generation is fenced out");
        assert_eq!(conflict(&error), "conflict");
        assert_eq!(reason(&error), REASON_CLAIM_FENCED);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
        assert_eq!(
            detail_str(&error, "expected_claim_id"),
            claim_id(2).to_string()
        );
        assert_eq!(detail_i64(&error, "expected_generation"), 2);
        assert_eq!(
            detail_str(&error, "current_claim_id"),
            current.id.to_string()
        );
        assert_eq!(detail_i64(&error, "current_generation"), 3);
    }

    #[test]
    fn a_matching_id_with_the_wrong_generation_is_fenced() {
        let current = claim_at(1, 2, 1_000_000, ClaimStatus::Active);
        let error = require_claim_fenced(
            stage_id(1),
            Some(&current),
            current.id,
            Generation::new(7).expect("positive generation"),
        )
        .expect_err("generation must match too");
        assert_eq!(reason(&error), REASON_CLAIM_FENCED);
        assert_eq!(detail_i64(&error, "expected_generation"), 7);
        assert_eq!(detail_i64(&error, "current_generation"), 2);
    }

    #[test]
    fn a_matching_generation_with_the_wrong_id_is_fenced() {
        let current = claim_at(1, 2, 1_000_000, ClaimStatus::Active);
        let error =
            require_claim_fenced(stage_id(1), Some(&current), claim_id(9), current.generation)
                .expect_err("claim id must match too");
        assert_eq!(reason(&error), REASON_CLAIM_FENCED);
        assert_eq!(
            detail_str(&error, "expected_claim_id"),
            claim_id(9).to_string()
        );
        assert_eq!(
            detail_str(&error, "current_claim_id"),
            current.id.to_string()
        );
    }

    #[test]
    fn no_open_claim_is_fenced_and_reports_nulls() {
        let error = require_claim_fenced(stage_id(1), None, claim_id(1), Generation::INITIAL)
            .expect_err("nothing to fence against");
        assert_eq!(conflict(&error), "conflict");
        assert_eq!(reason(&error), REASON_CLAIM_FENCED);
        assert_eq!(
            error.details().get("current_claim_id"),
            Some(&Value::Null),
            "absent claim must serialize as null"
        );
        assert_eq!(
            error.details().get("current_generation"),
            Some(&Value::Null)
        );
    }

    // -- require_claim_holder --------------------------------------------

    #[test]
    fn the_holder_passes_the_holder_gate() {
        let claim = active_claim(1, 1);
        assert!(require_claim_holder(&claim, "holder").is_ok());
    }

    #[test]
    fn another_actor_fails_the_holder_gate() {
        let claim = active_claim(1, 1);
        let error = require_claim_holder(&claim, "intruder").expect_err("not the holder");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), roles::REASON_ACTOR_NOT_CLAIM_HOLDER);
        assert_eq!(detail_str(&error, "claim_id"), claim.id.to_string());
        assert_eq!(detail_str(&error, "holder"), "holder");
    }

    // -- require_claim_not_stale / require_claim_is_stale -----------------

    #[test]
    fn a_live_claim_may_renew_and_submit() {
        let claim = claim_at(1, 1, 1_000, ClaimStatus::Active);
        assert!(require_claim_not_stale(&claim, ts(999)).is_ok());
        assert!(require_claim_not_stale(&claim, ts(0)).is_ok());
    }

    #[test]
    fn an_expired_claim_may_not_renew_or_submit() {
        let claim = claim_at(1, 4, 1_000, ClaimStatus::Stale);
        for now in [ts(1_000), ts(5_000)] {
            let error = require_claim_not_stale(&claim, now).expect_err("expired claim is refused");
            assert_eq!(invalid_transition(&error), "invalid_transition");
            assert_eq!(reason(&error), REASON_CLAIM_STALE);
            assert_eq!(detail_str(&error, "claim_id"), claim.id.to_string());
            assert_eq!(detail_i64(&error, "generation"), 4);
            assert_eq!(detail_i64(&error, "expires_at_ms"), 1_000);
        }
    }

    #[test]
    fn an_expired_claim_may_be_recovered_at_the_boundary() {
        let claim = claim_at(1, 2, 1_000, ClaimStatus::Stale);
        assert!(require_claim_is_stale(&claim, ts(1_000)).is_ok());
        assert!(require_claim_is_stale(&claim, ts(1_001)).is_ok());
    }

    #[test]
    fn a_live_claim_may_not_be_recovered() {
        let claim = claim_at(1, 2, 1_000, ClaimStatus::Active);
        let error = require_claim_is_stale(&claim, ts(999)).expect_err("live claim is not stale");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_CLAIM_NOT_STALE);
        assert_eq!(detail_str(&error, "claim_id"), claim.id.to_string());
        assert_eq!(detail_i64(&error, "generation"), 2);
        assert_eq!(detail_i64(&error, "expires_at_ms"), 1_000);
    }

    // -- require_approver -------------------------------------------------

    #[test]
    fn the_owner_is_the_fallback_approver() {
        let record = task("owner-1");
        let definition = stage(record.id, 1, true);
        assert!(require_approver("owner-1", &definition, &record).is_ok());
        let error =
            require_approver("carol", &definition, &record).expect_err("carol may not review");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), roles::REASON_ACTOR_NOT_APPROVER);
        assert_eq!(detail_str(&error, "stage_id"), stage_id(1).to_string());
        assert_eq!(detail_str(&error, "effective_approver"), "owner-1");
    }

    #[test]
    fn the_stage_override_beats_the_task_default() {
        let mut record = task("owner-1");
        record.default_approver = Some("task-reviewer".to_owned());
        let mut definition = stage(record.id, 1, true);
        definition.approver = Some("stage-reviewer".to_owned());
        assert!(require_approver("stage-reviewer", &definition, &record).is_ok());
        for other in ["task-reviewer", "owner-1"] {
            let error = require_approver(other, &definition, &record)
                .expect_err("only the stage override may review");
            assert_eq!(reason(&error), roles::REASON_ACTOR_NOT_APPROVER);
            assert_eq!(detail_str(&error, "effective_approver"), "stage-reviewer");
        }
    }

    #[test]
    fn the_task_default_beats_the_owner_when_no_override_exists() {
        let mut record = task("owner-1");
        record.default_approver = Some("task-reviewer".to_owned());
        let definition = stage(record.id, 1, true);
        assert!(require_approver("task-reviewer", &definition, &record).is_ok());
        let error = require_approver("owner-1", &definition, &record)
            .expect_err("the owner is not the effective approver here");
        assert_eq!(detail_str(&error, "effective_approver"), "task-reviewer");
    }

    #[test]
    fn an_approver_gains_no_other_authority() {
        // Review authority is not edit authority: the approver still classifies
        // as a reader for graph edits (roles owns that answer).
        let mut record = task("owner-1");
        record.default_approver = Some("reviewer".to_owned());
        let definition = stage(record.id, 1, true);
        assert!(require_approver("reviewer", &definition, &record).is_ok());
        assert!(!roles::may_edit(roles::task_role(
            "reviewer",
            &record.owner,
            &record.editors
        )));
    }

    // -- check_task_completable -------------------------------------------

    #[test]
    fn a_task_whose_required_stages_are_accepted_is_completable() {
        let record = task("owner-1");
        let stages = vec![stage(record.id, 1, true), stage(record.id, 2, false)];
        let accepted: HashSet<StageId> = [stage_id(1)].into_iter().collect();
        assert!(check_task_completable(&record, &stages, &HashMap::new(), &accepted).is_ok());
    }

    #[test]
    fn unaccepted_required_stages_are_reported_sorted() {
        let record = task("owner-1");
        let stages = vec![
            stage(record.id, 7, true),
            stage(record.id, 2, true),
            stage(record.id, 5, true),
        ];
        let accepted: HashSet<StageId> = [stage_id(5)].into_iter().collect();
        let error = check_task_completable(&record, &stages, &HashMap::new(), &accepted)
            .expect_err("two required stages remain");
        assert_eq!(invalid_transition(&error), "invalid_transition");
        assert_eq!(reason(&error), REASON_REQUIRED_STAGES_INCOMPLETE);
        assert_eq!(detail_str(&error, "task_id"), record.id.to_string());
        assert_eq!(
            detail_strings(&error, "incomplete_stage_ids"),
            vec![stage_id(2).to_string(), stage_id(7).to_string()]
        );
    }

    #[test]
    fn a_superseded_required_stage_does_not_block_completion() {
        let record = task("owner-1");
        let stages = vec![stage(record.id, 1, true), stage(record.id, 2, true)];
        let supersessions: HashMap<StageId, StageId> =
            [(stage_id(1), stage_id(3))].into_iter().collect();
        let accepted: HashSet<StageId> = [stage_id(2)].into_iter().collect();
        assert!(check_task_completable(&record, &stages, &supersessions, &accepted).is_ok());
    }

    #[test]
    fn optional_stages_never_block_completion() {
        let record = task("owner-1");
        let stages = vec![stage(record.id, 1, false), stage(record.id, 2, false)];
        assert!(check_task_completable(&record, &stages, &HashMap::new(), &HashSet::new()).is_ok());
    }

    #[test]
    fn a_task_without_stages_is_completable() {
        let record = task("owner-1");
        assert!(check_task_completable(&record, &[], &HashMap::new(), &HashSet::new()).is_ok());
    }
}
