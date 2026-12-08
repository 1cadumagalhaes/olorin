//! Pure acceptance-policy predicate for one required verifier.
//!
//! The caller resolves immutable snapshot data, selects the exact latest run,
//! computes the input fingerprint and baseline delta, and supplies the current
//! time. This module performs no IO, parsing, storage access, or hashing.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::config::{
    AllowedWaiverRule, BaselinePolicy, ReusePolicy, VerificationClass, VerifierConfig,
    waiver_rule_digest,
};
use crate::ids::{RepositoryId, StageId, TaskId, WorktreeId};
use crate::models::{
    TaskPolicySnapshotRecord, VerificationEligibility, VerificationOutcome, VerificationProvenance,
    VerificationRunRecord, VerificationWaiverRecord,
};
use crate::time::Timestamp;

/// The resolved immutable policy for one verifier required at one workflow stage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredVerifierRule {
    pub required: bool,
    pub snapshot_revision: i64,
    pub stage_key: String,
    pub stage_id: StageId,
    pub verifier_key: String,
    pub definition_sha256: String,
    pub adapter_version: String,
    pub input_scope_digest: String,
    pub pinned_baseline_revision: Option<i64>,
    pub minimum_class: VerificationClass,
    /// Maximum class declared by this verifier definition.
    pub verifier_class: VerificationClass,
    pub protocol: crate::config::VerifierProtocol,
    pub input_scope: Vec<String>,
    pub stable_identity: bool,
    pub require_exploration_complete: bool,
    pub allow_import: bool,
    pub allow_agent_assertion: bool,
    pub reuse: ReusePolicy,
    pub baseline_policy: BaselinePolicy,
    pub waiver_rules: Vec<AllowedWaiverRule>,
}

/// The stage/task/repository/fence expected by the caller at evaluation time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyBinding {
    pub repository_id: RepositoryId,
    pub worktree_id: Option<WorktreeId>,
    pub task_id: TaskId,
    pub stage_id: StageId,
    pub attempt_id: Option<crate::ids::AttemptId>,
    pub claim_id: Option<crate::ids::ClaimId>,
    pub generation: Option<crate::version::Generation>,
}

/// Precomputed baseline comparison. `stable_identity` means all identities
/// needed by this blocking comparison are trustworthy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BaselineDelta {
    pub new: u64,
    pub reintroduced: u64,
    pub stable_identity: bool,
}

/// The pure predicate's complete input. The run may be absent; a waiver can
/// still satisfy the required rule without inventing a run.
#[derive(Debug, Clone, Copy)]
pub struct PolicyInput<'a> {
    pub rule: &'a RequiredVerifierRule,
    pub policy_snapshot_revision: i64,
    pub binding: &'a PolicyBinding,
    pub run: Option<&'a VerificationRunRecord>,
    pub current_input_fingerprint: &'a str,
    pub baseline_delta: Option<BaselineDelta>,
    /// Baseline revision against which the supplied delta was computed.
    pub evaluated_baseline_revision: Option<i64>,
    pub waivers: &'a [VerificationWaiverRecord],
    pub now: Timestamp,
}

/// One verifier's fully precomputed inputs for the in-transaction predicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedVerifierPolicy {
    pub rule: RequiredVerifierRule,
    pub run: Option<VerificationRunRecord>,
    pub current_input_fingerprint: String,
    pub baseline_delta: Option<BaselineDelta>,
    pub evaluated_baseline_revision: Option<i64>,
    pub waivers: Vec<VerificationWaiverRecord>,
}

/// All required verifier inputs for one stage review, resolved before the
/// transaction so the transaction performs no IO, hashing, parsing or TOML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedPolicy {
    pub policy_snapshot_revision: i64,
    pub binding: PolicyBinding,
    pub verifiers: Vec<PreparedVerifierPolicy>,
}

/// Acceptance outcome. A waived result identifies the existing grant; it has
/// no verification run and never fabricates one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyDecision {
    Satisfied {
        run_id: crate::ids::VerificationRunId,
    },
    Waived {
        waiver_id: crate::ids::VerificationWaiverId,
    },
    NotRequired,
}

/// Closed set of policy refusal reason tokens defined by the v0.4 contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PolicyFailure {
    VerificationRequired,
    VerificationStale,
    VerificationClassInsufficient,
    ExplorationIncomplete,
    ProvenanceNotAllowed,
    IdentityInsufficient,
    BaselineMissing,
    BaselineRunIneligible,
    WaiverNotAllowed,
    WaiverScopeMismatch,
    WaiverExpired,
    WaiverRevoked,
}

impl PolicyFailure {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VerificationRequired => "verification_required",
            Self::VerificationStale => "verification_stale",
            Self::VerificationClassInsufficient => "verification_class_insufficient",
            Self::ExplorationIncomplete => "exploration_incomplete",
            Self::ProvenanceNotAllowed => "provenance_not_allowed",
            Self::IdentityInsufficient => "identity_insufficient",
            Self::BaselineMissing => "baseline_missing",
            Self::BaselineRunIneligible => "baseline_run_ineligible",
            Self::WaiverNotAllowed => "waiver_not_allowed",
            Self::WaiverScopeMismatch => "waiver_scope_mismatch",
            Self::WaiverExpired => "waiver_expired",
            Self::WaiverRevoked => "waiver_revoked",
        }
    }
}

/// Failed acceptance, with the first refusal reason in normative predicate order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PolicyRefusal {
    pub reason: PolicyFailure,
}

/// The frozen shape of `task_policy_snapshots.resolved_policy_json`.
///
/// Every field written by `LoadedConfig::task_policy_capture` is decoded here;
/// a snapshot that cannot be decoded is corrupt persisted data, never a reason
/// to fall back to live configuration.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Every field participates in decode validation.
struct ResolvedPolicyFile {
    workflow: String,
    policy: crate::config::WorkflowPolicy,
    roles: BTreeMap<String, crate::config::RoleConfig>,
    verifiers: BTreeMap<String, ResolvedVerifier>,
    waiver_rules: Vec<ResolvedWaiverRule>,
    pinned_baselines: BTreeMap<String, i64>,
    stage_keys: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Every field participates in decode validation.
struct ResolvedVerifier {
    key: String,
    revision: u32,
    definition_sha256: String,
    input_scope_digest: String,
    config: VerifierConfig,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(dead_code)] // Every field participates in decode validation.
struct ResolvedWaiverRule {
    verifier: String,
    config_rule_digest: String,
    rule: AllowedWaiverRule,
}

impl ResolvedPolicyFile {
    fn decode(snapshot: &TaskPolicySnapshotRecord) -> Result<Self, crate::error::OlorError> {
        let decoded: Self =
            serde_json::from_value(snapshot.resolved_policy.clone()).map_err(|error| {
                crate::error::OlorError::invalid_persisted_data(format!(
                    "task policy snapshot {} cannot be decoded: {error}",
                    snapshot.id
                ))
                .with_detail("reason", serde_json::json!("invalid_policy_snapshot"))
                .with_detail(
                    "policy_snapshot_id",
                    serde_json::json!(snapshot.id.to_string()),
                )
            })?;
        if decoded.workflow.is_empty() || decoded.policy.required_verifiers.is_empty() {
            // An empty policy is legal; only a missing decoded object is not.
        }
        for key in decoded.policy.required_verifiers.keys() {
            if !decoded.stage_keys.contains(key) {
                return Err(crate::error::OlorError::invalid_persisted_data(
                    "task policy snapshot references a stage key outside its graph",
                )
                .with_detail("reason", serde_json::json!("invalid_policy_snapshot"))
                .with_detail("stage_key", serde_json::json!(key)));
            }
        }
        Ok(decoded)
    }
}

/// Resolve the snapshot stage key of one task stage.
///
/// The persisted `stage_id_by_key` map is authoritative; a stage the snapshot
/// does not name has no acceptance rule, which is different from a missing run.
pub(crate) fn stage_key_for(
    snapshot: &TaskPolicySnapshotRecord,
    stage_id: StageId,
) -> Result<Option<String>, crate::error::OlorError> {
    let Some(mapping) = snapshot.resolved_graph.get("stage_id_by_key").cloned() else {
        return Ok(None);
    };
    let mapping: BTreeMap<String, StageId> = serde_json::from_value(mapping).map_err(|error| {
        crate::error::OlorError::invalid_persisted_data(format!(
            "task policy snapshot stage mapping cannot be decoded: {error}"
        ))
        .with_detail("reason", serde_json::json!("invalid_policy_snapshot"))
    })?;
    Ok(mapping
        .into_iter()
        .find_map(|(key, id)| (id == stage_id).then_some(key)))
}

/// The immutable verifier rules required for one resolved stage.
///
/// A stage the snapshot does not name, or a stage whose required verifier list
/// is absent, yields an empty list: no requirement is invented.
pub(crate) fn required_rules(
    snapshot: &TaskPolicySnapshotRecord,
    stage_id: StageId,
) -> Result<Vec<RequiredVerifierRule>, crate::error::OlorError> {
    let Some(stage_key) = stage_key_for(snapshot, stage_id)? else {
        return Ok(Vec::new());
    };
    let decoded = ResolvedPolicyFile::decode(snapshot)?;
    let Some(required) = decoded.policy.required_verifiers.get(&stage_key) else {
        return Ok(Vec::new());
    };
    let mut rules = Vec::with_capacity(required.len());
    for verifier_key in required {
        let verifier = decoded.verifiers.get(verifier_key).ok_or_else(|| {
            crate::error::OlorError::invalid_persisted_data(
                "task policy snapshot references a verifier it did not resolve",
            )
            .with_detail("reason", serde_json::json!("invalid_policy_snapshot"))
            .with_detail("verifier_key", serde_json::json!(verifier_key))
        })?;
        if verifier.key != *verifier_key {
            return Err(crate::error::OlorError::invalid_persisted_data(
                "task policy snapshot verifier key does not match its map key",
            )
            .with_detail("reason", serde_json::json!("invalid_policy_snapshot"))
            .with_detail("verifier_key", serde_json::json!(verifier_key)));
        }
        let waiver_rules = decoded
            .waiver_rules
            .iter()
            .filter(|rule| rule.verifier == *verifier_key)
            .map(|rule| rule.rule.clone())
            .collect();
        rules.push(RequiredVerifierRule {
            required: true,
            snapshot_revision: snapshot.revision,
            stage_key: stage_key.clone(),
            stage_id,
            verifier_key: verifier_key.clone(),
            definition_sha256: verifier.definition_sha256.clone(),
            adapter_version: crate::verify::adapters::adapter_version(verifier.config.protocol)
                .to_owned(),
            input_scope_digest: verifier.input_scope_digest.clone(),
            pinned_baseline_revision: decoded.pinned_baselines.get(verifier_key).copied(),
            minimum_class: decoded
                .policy
                .minimum_class
                .get(verifier_key)
                .copied()
                .unwrap_or(VerificationClass::Command),
            verifier_class: verifier.config.verification_class,
            protocol: verifier.config.protocol,
            input_scope: verifier.config.input_scope.clone(),
            stable_identity: verifier.config.stable_identity,
            require_exploration_complete: decoded
                .policy
                .require_exploration_complete
                .contains(verifier_key),
            allow_import: decoded.policy.allow_import.contains(verifier_key),
            allow_agent_assertion: decoded.policy.allow_agent_assertion.contains(verifier_key),
            reuse: decoded
                .policy
                .reuse
                .get(verifier_key)
                .copied()
                .unwrap_or(ReusePolicy::None),
            baseline_policy: verifier.config.baseline_policy,
            waiver_rules,
        });
    }
    Ok(rules)
}

/// The pinned baseline revision of one verifier in a snapshot.
pub(crate) fn pinned_baseline_revision(
    snapshot: &TaskPolicySnapshotRecord,
    verifier_key: &str,
) -> Result<Option<i64>, crate::error::OlorError> {
    Ok(ResolvedPolicyFile::decode(snapshot)?
        .pinned_baselines
        .get(verifier_key)
        .copied())
}

/// Evaluate the policy in the contract's exact ordered precedence.
pub fn evaluate(input: PolicyInput<'_>) -> Result<PolicyDecision, PolicyRefusal> {
    let rule = input.rule;
    if !rule.required {
        return Ok(PolicyDecision::NotRequired);
    }

    // (1) Required rule and pinned snapshot revision.
    let mut first_failure = None;
    if input.policy_snapshot_revision != rule.snapshot_revision
        || input.policy_snapshot_revision <= 0
    {
        first_failure = Some(PolicyFailure::VerificationRequired);
    }

    // (2) Repository/worktree/verifier/definition/adapter/scope/baseline identity.
    let run = input.run;
    if first_failure.is_none()
        && let Some(run) = run
        && (run.repository_id != input.binding.repository_id
            || run.worktree_id != input.binding.worktree_id
            || run.verifier_key != rule.verifier_key
            || run.definition_sha256 != rule.definition_sha256
            || run.adapter_version != rule.adapter_version
            || run.input_scope_digest.as_deref() != Some(rule.input_scope_digest.as_str())
            || run.binding.task_id != Some(input.binding.task_id)
            || run.binding.stage_id != Some(input.binding.stage_id)
            || run.binding.policy_snapshot_revision != Some(rule.snapshot_revision))
    {
        first_failure = Some(PolicyFailure::VerificationStale);
    }
    if first_failure.is_none() && rule.baseline_policy == BaselinePolicy::NoNewFindings {
        match (
            rule.pinned_baseline_revision,
            input.evaluated_baseline_revision,
        ) {
            (None, None) => first_failure = Some(PolicyFailure::BaselineMissing),
            // A snapshot captured before its first baseline exists has no pin;
            // evaluate against the latest baseline resolved at preflight.
            (None, Some(_)) => {}
            (Some(pinned), Some(evaluated)) if pinned == evaluated => {}
            (Some(_), _) => first_failure = Some(PolicyFailure::VerificationStale),
        }
    }

    // (3) Only provenance explicitly allowed by this snapshotted rule.
    if let Some(run) = run {
        let provenance_allowed = match run.provenance {
            VerificationProvenance::ObservedByOlor => true,
            VerificationProvenance::ImportedReport => rule.allow_import,
            VerificationProvenance::AgentAssertion => rule.allow_agent_assertion,
        };
        if !provenance_allowed {
            first_failure = Some(PolicyFailure::ProvenanceNotAllowed);
        }
    }

    // (4) The observation must be finished, complete, valid, successful and pass policy.
    if first_failure.is_none()
        && !run.is_some_and(|run| {
            run.lifecycle == crate::models::VerificationRunLifecycle::Finished
                && run.complete
                && run.scope_complete
                && run.eligibility == Some(VerificationEligibility::Valid)
                && run.outcome == Some(VerificationOutcome::Passed)
                && run.policy_verdict == crate::models::PolicyVerdict::Pass
        })
    {
        first_failure = Some(PolicyFailure::VerificationRequired);
    }

    // (5) Rank floor, verifier ceiling and required exploration completeness.
    if first_failure.is_none()
        && !run.is_some_and(|run| {
            run.verification_class.satisfies(rule.minimum_class)
                && run.verification_class.rank() <= rule.verifier_class.rank()
        })
    {
        first_failure = Some(PolicyFailure::VerificationClassInsufficient);
    }
    if first_failure.is_none()
        && rule.require_exploration_complete
        && !run.is_some_and(|run| run.exploration_complete == Some(true))
    {
        first_failure = Some(PolicyFailure::ExplorationIncomplete);
    }

    // (6) Fingerprint and exact fence. Reuse never relaxes repository, worktree,
    // task, stage, or snapshot identity; it only permits a different attempt/fence
    // when the run is explicitly reusable and unchanged inputs are configured.
    if first_failure.is_none() {
        let fresh_and_bound = run.is_some_and(|run| {
            let exact_fence = run.binding.attempt_id == input.binding.attempt_id
                && run.binding.claim_id == input.binding.claim_id
                && run.binding.generation == input.binding.generation;
            let permitted_reuse = rule.reuse == ReusePolicy::UnchangedInputs && run.reusable;
            run.post_fingerprint.as_deref() == Some(input.current_input_fingerprint)
                && (exact_fence || permitted_reuse)
                && run.eligibility == Some(VerificationEligibility::Valid)
        });
        if !fresh_and_bound {
            first_failure = Some(PolicyFailure::VerificationStale);
        }
    }

    // (7) Blocking deltas require a pinned baseline and honest stable identity.
    if first_failure.is_none() && rule.baseline_policy == BaselinePolicy::NoNewFindings {
        match input.baseline_delta {
            None => first_failure = Some(PolicyFailure::BaselineRunIneligible),
            Some(delta) if !delta.stable_identity => {
                first_failure = Some(PolicyFailure::IdentityInsufficient)
            }
            Some(delta) if delta.new > 0 || delta.reintroduced > 0 => {
                first_failure = Some(PolicyFailure::VerificationRequired)
            }
            Some(_) => {}
        }
    }

    let Some(reason) = first_failure else {
        return Ok(PolicyDecision::Satisfied {
            run_id: run.expect("successful predicate has a run").id,
        });
    };

    // (8) A grant is usable only when an exact snapshot-authorized rule and
    // matching active row both exist. Preserve revoked/expired/scope distinctions.
    match matching_waiver(input) {
        Ok(Some(waiver)) => Ok(PolicyDecision::Waived {
            waiver_id: waiver.id,
        }),
        Ok(None) => Err(refusal(reason)),
        Err(waiver_reason) => Err(refusal(waiver_reason)),
    }
}

fn refusal(reason: PolicyFailure) -> PolicyRefusal {
    PolicyRefusal { reason }
}

/// Evaluate every required verifier of one prepared stage review, in rule
/// order, returning the first refusal. All rules must be satisfied or waived.
pub fn evaluate_prepared(
    prepared: &PreparedPolicy,
    now: Timestamp,
) -> Result<Vec<PolicyDecision>, PolicyRefusal> {
    let mut decisions = Vec::with_capacity(prepared.verifiers.len());
    for verifier in &prepared.verifiers {
        decisions.push(evaluate(PolicyInput {
            rule: &verifier.rule,
            policy_snapshot_revision: prepared.policy_snapshot_revision,
            binding: &prepared.binding,
            run: verifier.run.as_ref(),
            current_input_fingerprint: &verifier.current_input_fingerprint,
            baseline_delta: verifier.baseline_delta,
            evaluated_baseline_revision: verifier.evaluated_baseline_revision,
            waivers: &verifier.waivers,
            now,
        })?);
    }
    Ok(decisions)
}

/// Build the frozen refusal error shape for one policy failure.
pub fn refusal_error(prepared: &PreparedPolicy, failure: PolicyFailure) -> crate::error::OlorError {
    let mut error = crate::error::OlorError::invalid_transition(
        "verification policy refuses this stage transition",
    )
    .with_detail("reason", serde_json::json!(failure.as_str()))
    .with_detail(
        "policy_snapshot_revision",
        serde_json::json!(prepared.policy_snapshot_revision),
    )
    .with_detail(
        "repository_id",
        serde_json::json!(prepared.binding.repository_id.to_string()),
    )
    .with_detail(
        "task_id",
        serde_json::json!(prepared.binding.task_id.to_string()),
    )
    .with_detail(
        "stage_id",
        serde_json::json!(prepared.binding.stage_id.to_string()),
    );
    let verification: Vec<serde_json::Value> = prepared
        .verifiers
        .iter()
        .map(|verifier| {
            serde_json::json!({
                "verifier_key": verifier.rule.verifier_key,
                "definition_sha256": verifier.rule.definition_sha256,
                "adapter_version": verifier.rule.adapter_version,
                "input_scope_digest": verifier.rule.input_scope_digest,
                "minimum_class": verifier.rule.minimum_class,
                "run_id": verifier.run.as_ref().map(|run| run.id.to_string()),
                "run_outcome": verifier.run.as_ref().and_then(|run| run.outcome),
                "run_eligibility": verifier.run.as_ref().and_then(|run| run.eligibility),
                "run_policy_verdict": verifier.run.as_ref().map(|run| run.policy_verdict),
                "run_class": verifier.run.as_ref().map(|run| run.verification_class),
                "run_post_fingerprint": verifier.run.as_ref().and_then(|run| run.post_fingerprint.clone()),
                "current_input_fingerprint": verifier.current_input_fingerprint,
                "baseline_delta": verifier.baseline_delta.map(|delta| serde_json::json!({
                    "new": delta.new,
                    "reintroduced": delta.reintroduced,
                    "stable_identity": delta.stable_identity,
                })),
            })
        })
        .collect();
    error = error.with_detail("verification", serde_json::json!(verification));
    error.with_next_action(
        "verify-import",
        "olor verify import <VERIFIER> --report <PATH> --format <FORMAT> --idempotency-key <KEY> --actor <NAME>",
    )
    .with_next_action(
        "waiver-add",
        "olor verify waiver add <VERIFIER> --task <TASK> --scope <KEY> --reason <TEXT> --expires-at <RFC3339> --idempotency-key <KEY> --actor <NAME>",
    )
}

fn matching_waiver(
    input: PolicyInput<'_>,
) -> Result<Option<&'_ VerificationWaiverRecord>, PolicyFailure> {
    let rule = input.rule;
    let candidate_rules: Vec<(&AllowedWaiverRule, String)> = rule
        .waiver_rules
        .iter()
        .filter(|allowed| allowed.verifier == rule.verifier_key)
        .map(|allowed| (allowed, waiver_rule_digest(allowed)))
        .collect();
    let mut scope_mismatch = false;
    let mut expired = false;
    let mut revoked = false;
    let mut saw_candidate = false;
    for waiver in input.waivers {
        if waiver.repository_id != input.binding.repository_id
            || waiver.task_id != input.binding.task_id
            || waiver.verifier_key != rule.verifier_key
        {
            continue;
        }
        saw_candidate = true;
        let allowed = candidate_rules.iter().find(|(allowed, digest)| {
            *digest == waiver.config_rule_digest
                && allowed
                    .stage
                    .as_deref()
                    .is_none_or(|stage| stage == rule.stage_key)
                && (allowed.allow_permanent || !waiver.permanent)
                && (!allowed.require_expiry || waiver.expires_at_ms.is_some())
                && allowed.max_duration_ms.is_none_or(|max| {
                    waiver.expires_at_ms.is_some_and(|expiry| {
                        expiry
                            .unix_millis()
                            .saturating_sub(waiver.created_at_ms.unix_millis())
                            <= i64::try_from(max).unwrap_or(i64::MAX)
                    })
                })
        });
        let Some((allowed_rule, _)) = allowed else {
            continue;
        };
        if waiver
            .stage_id
            .is_some_and(|stage_id| stage_id != input.binding.stage_id)
            || allowed_rule
                .scope
                .as_deref()
                .is_some_and(|scope| scope != waiver.scope_key)
            || allowed_rule
                .diagnostic
                .as_deref()
                .is_some_and(|identity| waiver.diagnostic_identity.as_deref() != Some(identity))
        {
            scope_mismatch = true;
            continue;
        }
        if waiver.revoked_at_ms.is_some() {
            revoked = true;
            continue;
        }
        if waiver
            .expires_at_ms
            .is_some_and(|expiry| expiry <= input.now)
        {
            expired = true;
            continue;
        }
        return Ok(Some(waiver));
    }
    if revoked {
        Err(PolicyFailure::WaiverRevoked)
    } else if expired {
        Err(PolicyFailure::WaiverExpired)
    } else if scope_mismatch {
        Err(PolicyFailure::WaiverScopeMismatch)
    } else if saw_candidate && !candidate_rules.is_empty() {
        Err(PolicyFailure::WaiverNotAllowed)
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::{AttemptId, ClaimId, VerificationRunId, VerificationWaiverId};
    use crate::models::{
        PolicyVerdict, VerificationFreshnessMode, VerificationRunBinding, VerificationRunLifecycle,
        VerificationRunRecord, VerificationWaiverRecord,
    };
    use crate::version::Version;

    fn setup() -> (RequiredVerifierRule, PolicyBinding, VerificationRunRecord) {
        let repository_id = RepositoryId::generate();
        let task_id = TaskId::generate();
        let stage_id = StageId::generate();
        let attempt_id = AttemptId::generate();
        let claim_id = ClaimId::generate();
        let binding = PolicyBinding {
            repository_id,
            worktree_id: Some(WorktreeId::generate()),
            task_id,
            stage_id,
            attempt_id: Some(attempt_id),
            claim_id: Some(claim_id),
            generation: Some(crate::version::Generation::INITIAL),
        };
        let rule = RequiredVerifierRule {
            required: true,
            snapshot_revision: 2,
            stage_key: "verify".into(),
            stage_id,
            verifier_key: "check".into(),
            definition_sha256: "a".repeat(64),
            adapter_version: "adapter-v1".into(),
            input_scope_digest: "b".repeat(64),
            pinned_baseline_revision: None,
            minimum_class: VerificationClass::Command,
            verifier_class: VerificationClass::InductiveProof,
            protocol: crate::config::VerifierProtocol::RawExit,
            input_scope: vec![".".into()],
            stable_identity: false,
            require_exploration_complete: false,
            allow_import: false,
            allow_agent_assertion: false,
            reuse: ReusePolicy::None,
            baseline_policy: BaselinePolicy::None,
            waiver_rules: Vec::new(),
        };
        let run = VerificationRunRecord {
            id: VerificationRunId::generate(),
            repository_id,
            worktree_id: binding.worktree_id,
            verifier_key: rule.verifier_key.clone(),
            verifier_revision: Version::INITIAL,
            definition_sha256: rule.definition_sha256.clone(),
            tool_version: None,
            adapter_version: rule.adapter_version.clone(),
            binding: VerificationRunBinding {
                task_id: Some(task_id),
                stage_id: Some(stage_id),
                attempt_id: binding.attempt_id,
                claim_id: binding.claim_id,
                generation: binding.generation,
                policy_snapshot_revision: Some(rule.snapshot_revision),
            },
            provenance: VerificationProvenance::ObservedByOlor,
            freshness_mode: VerificationFreshnessMode::PrePostHash,
            verification_class: VerificationClass::Command,
            exploration_complete: None,
            lifecycle: VerificationRunLifecycle::Finished,
            outcome: Some(VerificationOutcome::Passed),
            eligibility: Some(VerificationEligibility::Valid),
            complete: true,
            scope_declared: true,
            scope_complete: true,
            reusable: false,
            started_at_ms: Timestamp::from_unix_millis(1),
            finished_at_ms: Some(Timestamp::from_unix_millis(2)),
            duration_ms: Some(1),
            pre_fingerprint: Some("c".repeat(64)),
            post_fingerprint: Some("c".repeat(64)),
            input_scope_digest: Some(rule.input_scope_digest.clone()),
            errors: 0,
            warnings: 0,
            notes: 0,
            policy_verdict: PolicyVerdict::Pass,
            reason: None,
            artifact: None,
            artifact_refs: Vec::new(),
            bounds: None,
            assumptions: None,
            counterexamples: None,
            runner_pid: None,
            runner_start_token: None,
            exit_code: Some(0),
            signal: None,
        };
        (rule, binding, run)
    }

    #[allow(clippy::too_many_arguments)]
    fn eval<'a>(
        rule: &'a RequiredVerifierRule,
        binding: &'a PolicyBinding,
        run: Option<&'a VerificationRunRecord>,
        fingerprint: &'a str,
        delta: Option<BaselineDelta>,
        evaluated_revision: Option<i64>,
        waivers: &'a [VerificationWaiverRecord],
        now: Timestamp,
    ) -> Result<PolicyDecision, PolicyRefusal> {
        evaluate(PolicyInput {
            rule,
            policy_snapshot_revision: rule.snapshot_revision,
            binding,
            run,
            current_input_fingerprint: fingerprint,
            baseline_delta: delta,
            evaluated_baseline_revision: evaluated_revision,
            waivers,
            now,
        })
    }

    fn reason(result: Result<PolicyDecision, PolicyRefusal>) -> &'static str {
        result.unwrap_err().reason.as_str()
    }

    #[test]
    fn first_failure_obeys_policy_order() {
        let (mut rule, binding, mut run) = setup();
        rule.minimum_class = VerificationClass::InductiveProof;
        run.provenance = VerificationProvenance::ImportedReport;
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "wrong",
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "provenance_not_allowed"
        );
        rule.allow_import = true;
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "wrong",
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_class_insufficient"
        );
        assert_eq!(
            evaluate(PolicyInput {
                policy_snapshot_revision: 1,
                rule: &rule,
                binding: &binding,
                run: Some(&run),
                current_input_fingerprint: "wrong",
                baseline_delta: None,
                evaluated_baseline_revision: None,
                waivers: &[],
                now: Timestamp::from_unix_millis(10)
            })
            .unwrap_err()
            .reason
            .as_str(),
            "verification_required"
        );
    }

    #[test]
    fn class_floor_and_verifier_ceiling_are_both_enforced() {
        let (mut rule, binding, mut run) = setup();
        rule.minimum_class = VerificationClass::BoundedCheck;
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "c".repeat(64).leak(),
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_class_insufficient"
        );
        run.verification_class = VerificationClass::InductiveProof;
        rule.minimum_class = VerificationClass::Command;
        rule.verifier_class = VerificationClass::BoundedCheck;
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "c".repeat(64).leak(),
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_class_insufficient"
        );
    }

    #[test]
    fn provenance_health_and_exploration_are_independent_gates() {
        let (mut rule, binding, mut run) = setup();
        rule.allow_agent_assertion = true;
        run.provenance = VerificationProvenance::AgentAssertion;
        rule.require_exploration_complete = true;
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "c".repeat(64).leak(),
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "exploration_incomplete"
        );
        run.exploration_complete = Some(true);
        run.complete = false;
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "c".repeat(64).leak(),
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_required"
        );
    }

    #[test]
    fn freshness_and_fence_binding_are_fail_closed_except_explicit_reuse() {
        let (mut rule, binding, mut run) = setup();
        let fingerprint = "c".repeat(64);
        run.binding.attempt_id = Some(AttemptId::generate());
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_stale"
        );
        rule.reuse = ReusePolicy::UnchangedInputs;
        run.reusable = true;
        assert!(matches!(
            eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            ),
            Ok(PolicyDecision::Satisfied { .. })
        ));
        run.post_fingerprint = Some("d".repeat(64));
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_stale"
        );
    }

    #[test]
    fn baseline_blocks_new_reintroduced_and_unstable_identity() {
        let (mut rule, binding, run) = setup();
        rule.baseline_policy = BaselinePolicy::NoNewFindings;
        rule.pinned_baseline_revision = Some(4);
        let fingerprint = "c".repeat(64);
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                None,
                Some(4),
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "baseline_run_ineligible"
        );
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                Some(BaselineDelta {
                    new: 0,
                    reintroduced: 0,
                    stable_identity: true
                }),
                Some(3),
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_stale"
        );
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                Some(BaselineDelta {
                    new: 0,
                    reintroduced: 0,
                    stable_identity: false
                }),
                Some(4),
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "identity_insufficient"
        );
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                Some(BaselineDelta {
                    new: 0,
                    reintroduced: 1,
                    stable_identity: true
                }),
                Some(4),
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "verification_required"
        );
        rule.pinned_baseline_revision = None;
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                &fingerprint,
                None,
                None,
                &[],
                Timestamp::from_unix_millis(10)
            )),
            "baseline_missing"
        );
    }

    fn allowed_rule() -> AllowedWaiverRule {
        AllowedWaiverRule {
            verifier: "check".into(),
            stage: Some("verify".into()),
            scope: Some("src".into()),
            diagnostic: None,
            require_expiry: true,
            max_duration_ms: None,
            allow_permanent: false,
        }
    }

    fn waiver(
        rule: &RequiredVerifierRule,
        binding: &PolicyBinding,
        expiry: i64,
    ) -> VerificationWaiverRecord {
        VerificationWaiverRecord {
            id: VerificationWaiverId::generate(),
            repository_id: binding.repository_id,
            task_id: binding.task_id,
            stage_id: Some(binding.stage_id),
            verifier_key: rule.verifier_key.clone(),
            scope_key: "src".into(),
            diagnostic_identity: None,
            config_rule_digest: waiver_rule_digest(&rule.waiver_rules[0]),
            reason: "accepted risk".into(),
            granted_by: crate::models::ActorMetadata::parse("test", None, None).unwrap(),
            created_at_ms: Timestamp::from_unix_millis(1),
            expires_at_ms: Some(Timestamp::from_unix_millis(expiry)),
            permanent: false,
            revoked_at_ms: None,
            revoked_by: None,
            revoke_reason: None,
        }
    }

    #[test]
    fn waiver_requires_exact_scope_and_is_active_unrevoked_and_unexpired() {
        let (mut rule, binding, mut run) = setup();
        rule.waiver_rules = vec![allowed_rule()];
        run.outcome = Some(VerificationOutcome::Failed);
        let active = waiver(&rule, &binding, 20);
        let now = Timestamp::from_unix_millis(10);
        assert!(
            matches!(eval(&rule, &binding, Some(&run), "c".repeat(64).leak(), None, None, std::slice::from_ref(&active), now), Ok(PolicyDecision::Waived { waiver_id }) if waiver_id == active.id)
        );
        let expired = waiver(&rule, &binding, 10);
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "c".repeat(64).leak(),
                None,
                None,
                &[expired],
                now
            )),
            "waiver_expired"
        );
        let mut revoked = waiver(&rule, &binding, 20);
        revoked.revoked_at_ms = Some(Timestamp::from_unix_millis(5));
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "c".repeat(64).leak(),
                None,
                None,
                &[revoked],
                now
            )),
            "waiver_revoked"
        );
        let mut wrong_scope = waiver(&rule, &binding, 20);
        wrong_scope.scope_key = "tests".into();
        assert_eq!(
            reason(eval(
                &rule,
                &binding,
                Some(&run),
                "c".repeat(64).leak(),
                None,
                None,
                &[wrong_scope],
                now
            )),
            "waiver_scope_mismatch"
        );
    }
}
