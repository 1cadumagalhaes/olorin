//! Verification persistence — **OWNER: verification slice (schema v7, S2 step 1)**.
//!
//! Read/write API, row DTO decoding and the two write paths of the observation
//! contract over the frozen v7 tables `verification_runs`,
//! `verification_waivers` and `verification_baselines`
//! (`docs/phase-7-contract.md` §2.1). This module contains SQL, decoding and the
//! row-coherence checks only: adapter parsing, fingerprinting, policy
//! evaluation, baseline seeding rules and CLI shaping live in `crate::verify`
//! and `crate::cli`.
//!
//! Frozen behaviour:
//!
//! * every mutation runs through the shared single-connection
//!   [`Database::mutate_idempotent`] path: `BEGIN IMMEDIATE`, receipt first,
//!   one `now`, operation closure, response receipt, one commit. Canonical
//!   request bytes are derived deterministically from the caller's typed request
//!   (fixed field order, no database state, no generated values), so a retry
//!   with the same key replays byte-identically. No second connection is opened
//!   anywhere in this module.
//! * [`Database::record_finished_verification_run`] inserts one already
//!   observed `finished` row; a running row cannot be created here.
//!   [`Database::finish_verification_run`] is the only `running → finished`
//!   transition: it is a conditional `UPDATE ... WHERE lifecycle = 'running'`
//!   on the same connection and is therefore *not* receipt based (the later
//!   two-phase provisional receipt finalisation in `src/storage/mod.rs` owns the
//!   receipt of that path). It never retargets a row, never rewrites the start
//!   facts and never resurrects a finished one.
//! * `verification_baselines` is append-only: this module only inserts and
//!   reads. A write computes `MAX(revision) + 1` for its key inside the same
//!   transaction, so concurrent appends serialise on the `BEGIN IMMEDIATE`
//!   lock instead of colliding on the unique index.
//! * waivers keep their full grant/revoke history: revoking stamps the
//!   revocation columns and never deletes or rewrites a grant. A second revoke
//!   is refused (`invalid_transition`) rather than silently replaying.
//! * no raw report payload, no diagnostic text and no fingerprint payload is
//!   stored or emitted here: only counts, bounded formal JSON facts, a short
//!   reason and content-addressed artifact pointers.
//! * invalid persisted values are reported as
//!   [`crate::error::ErrorCode::InvalidPersistedData`] — malformed ids, unknown
//!   enum members, impossible boolean flags, unparsable JSON and contradictory
//!   `running`/`finished` rows are never a panic and never a silent repair.
//! * listing is bounded (`1..=200` rows per page) and reuses the shared
//!   `ol2` scoped cursor helpers; runs are listed newest first
//!   (`started_at_ms DESC, id DESC`), waivers oldest first
//!   (`created_at_ms, id`).
//!
//! Deliberate omissions (owned by later steps, not by this API): creating a
//! `running` row and stamping `runner_pid`/`runner_start_token` (S3 runner
//! step 2/2b), the two-phase provisional receipt helper (S3 step 3), artifact
//! byte verification and the stricter baseline seeding predicate (S2
//! `verify::baseline`/`artifact`), policy verdict computation (S2
//! `verify::policy`) and any JSON shaping for the CLI.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::Serialize;
use serde_json::json;

use super::{Database, Mutation, codec};
use crate::config::VerificationClass;
use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{
    AttemptId, ClaimId, RepositoryId, StageId, TaskId, VerificationBaselineId, VerificationRunId,
    VerificationWaiverId, WorktreeId,
};
use crate::models::{
    ActorMetadata, AppendVerificationBaselineOutcome, AppendVerificationBaselineRequest,
    BeginVerificationRunRequest, GrantVerificationWaiverOutcome, GrantVerificationWaiverRequest,
    ListVerificationRunsFilter, ListVerificationWaiversFilter, NewVerificationRun, PolicyVerdict,
    RecordVerificationRunOutcome, RecordVerificationRunRequest, RevokeVerificationWaiverOutcome,
    RevokeVerificationWaiverRequest, VerificationArtifactRef, VerificationBaselineKey,
    VerificationBaselineRecord, VerificationEligibility, VerificationFreshnessMode,
    VerificationOutcome, VerificationProvenance, VerificationRunBinding, VerificationRunFinish,
    VerificationRunLifecycle, VerificationRunList, VerificationRunQuery, VerificationRunRecord,
    VerificationRunStart, VerificationWaiverList, VerificationWaiverRecord, VerifyRunOutcome,
    validate_actor, validate_reason,
};
use crate::time::Timestamp;
use crate::version::{Generation, Version};

/// Identity of the provisional receipt finalized by a runner closure.
#[derive(Debug, Clone, Copy)]
pub struct ProvisionalReceipt<'a> {
    pub key: &'a str,
    pub operation: &'a str,
    pub request_bytes: &'a [u8],
}

/// Frozen operation ids stored with each receipt.
pub(crate) const RECORD_RUN_OPERATION: &str = "verification.run.record";
/// Provisional/final receipt operation of the explicit runner.
pub(crate) const RUN_OPERATION: &str = "verification.run";
pub(crate) const APPEND_BASELINE_OPERATION: &str = "verification.baseline.set";
pub(crate) const GRANT_WAIVER_OPERATION: &str = "verification.waiver.grant";
pub(crate) const REVOKE_WAIVER_OPERATION: &str = "verification.waiver.revoke";

const RUNS_TABLE: &str = "verification_runs";
const WAIVERS_TABLE: &str = "verification_waivers";
const BASELINES_TABLE: &str = "verification_baselines";

/// Cursor family of the run list (`verify list`).
const RUN_CURSOR_KIND: u8 = b'V';
/// Cursor family of the waiver list (`waiver list`).
const WAIVER_CURSOR_KIND: u8 = b'W';

/// Every `verification_runs` column, in the order [`run_record`] decodes them.
const RUN_COLUMNS: &str = "id, repository_id, worktree_id, verifier_key, verifier_revision, \
     definition_sha256, tool_version, adapter_version, task_id, stage_id, attempt_id, claim_id, \
     generation, policy_snapshot_revision, provenance, freshness_mode, verification_class, \
     exploration_complete, lifecycle, outcome, eligibility, complete, scope_declared, \
     scope_complete, reusable, started_at_ms, finished_at_ms, duration_ms, pre_fingerprint, \
     post_fingerprint, input_scope_digest, errors, warnings, notes, policy_verdict, reason, \
     artifact_uri, artifact_sha256, artifact_bytes, artifact_refs_json, bounds_json, \
     assumptions_json, counterexamples_json, runner_pid, runner_start_token, exit_code, signal";

/// Every `verification_waivers` column, in decode order.
const WAIVER_COLUMNS: &str = "id, repository_id, task_id, stage_id, verifier_key, scope_key, \
     diagnostic_identity, config_rule_digest, reason, granted_by_actor, granted_by_session, \
     granted_by_harness, created_at_ms, expires_at_ms, permanent, revoked_at_ms, \
     revoked_by_actor, revoked_by_session, revoked_by_harness, revoke_reason";

/// Every `verification_baselines` column, in decode order.
const BASELINE_COLUMNS: &str = "id, repository_id, verifier_key, definition_sha256, \
     input_scope_digest, revision, run_id, reason, set_at_ms, set_by_actor, set_by_session, \
     set_by_harness";

const SQL_INSERT_FINISHED_RUN: &str = "INSERT INTO verification_runs (\
     id, repository_id, worktree_id, verifier_key, verifier_revision, definition_sha256, \
     tool_version, adapter_version, task_id, stage_id, attempt_id, claim_id, generation, \
     policy_snapshot_revision, provenance, freshness_mode, verification_class, \
     exploration_complete, lifecycle, outcome, eligibility, complete, scope_declared, \
     scope_complete, reusable, started_at_ms, finished_at_ms, duration_ms, pre_fingerprint, \
     post_fingerprint, input_scope_digest, errors, warnings, notes, policy_verdict, reason, \
     artifact_uri, artifact_sha256, artifact_bytes, artifact_refs_json, bounds_json, \
     assumptions_json, counterexamples_json, exit_code, signal\
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
     ?18, 'finished', ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, \
     ?33, ?34, ?35, ?36, ?37, ?38, ?39, ?40, ?41, ?42, ?43, ?44)";

const SQL_FINISH_RUN: &str = "UPDATE verification_runs SET lifecycle = 'finished', \
     outcome = ?1, eligibility = ?2, \
     complete = ?3, scope_complete = ?4, reusable = ?5, finished_at_ms = ?6, duration_ms = ?7, \
     post_fingerprint = ?8, errors = ?9, warnings = ?10, notes = ?11, policy_verdict = ?12, \
     reason = ?13, artifact_uri = ?14, artifact_sha256 = ?15, artifact_bytes = ?16, \
     artifact_refs_json = ?17, bounds_json = ?18, assumptions_json = ?19, \
     counterexamples_json = ?20, exit_code = ?21, signal = ?22 \
     WHERE id = ?23 AND lifecycle = 'running'";

const SQL_INSERT_RUNNING_RUN: &str = "INSERT INTO verification_runs (\
     id, repository_id, worktree_id, verifier_key, verifier_revision, definition_sha256, \
     tool_version, adapter_version, task_id, stage_id, attempt_id, claim_id, generation, \
     policy_snapshot_revision, provenance, freshness_mode, verification_class, \
     exploration_complete, lifecycle, started_at_ms, pre_fingerprint, input_scope_digest, \
     scope_declared, scope_complete, complete, reusable, policy_verdict\
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, \
     'observed_by_olor', ?15, ?16, ?17, 'running', ?18, ?19, ?20, ?21, ?22, 0, 0, \
     'not_evaluated')";

const SQL_INSERT_WAIVER: &str = "INSERT INTO verification_waivers (\
     id, repository_id, task_id, stage_id, verifier_key, scope_key, diagnostic_identity, \
     config_rule_digest, reason, granted_by_actor, granted_by_session, granted_by_harness, \
     created_at_ms, expires_at_ms, permanent\
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)";

const SQL_REVOKE_WAIVER: &str = "UPDATE verification_waivers SET revoked_at_ms = ?1, \
     revoked_by_actor = ?2, revoked_by_session = ?3, revoked_by_harness = ?4, \
     revoke_reason = ?5 WHERE id = ?6 AND revoked_at_ms IS NULL";

const SQL_INSERT_BASELINE: &str = "INSERT INTO verification_baselines (\
     id, repository_id, verifier_key, definition_sha256, input_scope_digest, revision, run_id, \
     reason, set_at_ms, set_by_actor, set_by_session, set_by_harness\
     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

const SQL_NEXT_BASELINE_REVISION: &str = "SELECT COALESCE(MAX(revision), 0) + 1 \
     FROM verification_baselines WHERE repository_id = ?1 AND verifier_key = ?2 \
     AND definition_sha256 = ?3 AND input_scope_digest = ?4";

// ---------------------------------------------------------------------------
// Canonical request bytes
// ---------------------------------------------------------------------------

/// Canonical bytes of one finished-run insertion.
///
/// The nested [`NewVerificationRun`] field order *is* the canonical order; the
/// idempotency key itself is never part of the bytes, exactly like the frozen
/// registration path.
/// Canonical request bytes of `verify run`.
///
/// Deliberately excludes the pre-run fingerprint, tool version and start time:
/// the retry identity is the caller's request (definition, fence, scope), not
/// an observation that may legitimately differ between attempts.
#[derive(Serialize)]
struct CanonicalBeginRun<'a> {
    operation: &'static str,
    actor: &'a ActorMetadata,
    repository_id: RepositoryId,
    worktree_id: Option<WorktreeId>,
    verifier_key: &'a str,
    verifier_revision: Version,
    definition_sha256: &'a str,
    adapter_version: &'a str,
    binding: &'a VerificationRunBinding,
    freshness_mode: VerificationFreshnessMode,
    verification_class: VerificationClass,
    scope_declared: bool,
}

#[derive(Serialize)]
struct CanonicalRecordRun<'a> {
    operation: &'static str,
    actor: &'a ActorMetadata,
    run: &'a NewVerificationRun,
}

/// Canonical bytes of one baseline append.
#[derive(Serialize)]
struct CanonicalAppendBaseline<'a> {
    operation: &'static str,
    actor: &'a ActorMetadata,
    repository_id: RepositoryId,
    verifier_key: &'a str,
    definition_sha256: &'a str,
    input_scope_digest: &'a str,
    run_id: VerificationRunId,
    reason: &'a str,
}

/// Canonical bytes of one waiver grant.
#[derive(Serialize)]
struct CanonicalGrantWaiver<'a> {
    operation: &'static str,
    actor: &'a ActorMetadata,
    repository_id: RepositoryId,
    task_id: TaskId,
    stage_id: Option<StageId>,
    verifier_key: &'a str,
    scope_key: &'a str,
    diagnostic_identity: &'a Option<String>,
    config_rule_digest: &'a str,
    reason: &'a str,
    expires_at_ms: Option<i64>,
}

/// Canonical bytes of one waiver revocation.
#[derive(Serialize)]
struct CanonicalRevokeWaiver<'a> {
    operation: &'static str,
    actor: &'a ActorMetadata,
    waiver_id: VerificationWaiverId,
    reason: &'a str,
}

fn canonical_bytes<T: Serialize>(value: &T, what: &str) -> Result<Vec<u8>, OlorError> {
    serde_json::to_vec(value).map_err(|error| {
        OlorError::internal(format!(
            "canonical {what} request could not be serialized: {error}"
        ))
    })
}

// ---------------------------------------------------------------------------
// Shared validation
// ---------------------------------------------------------------------------

fn usage(field: &str, reason: &str, message: &str) -> OlorError {
    OlorError::usage(message.to_owned())
        .with_detail("field", json!(field))
        .with_detail("reason", json!(reason))
}

fn require_token(field: &str, value: &str) -> Result<(), OlorError> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(usage(
            field,
            "invalid_token",
            &format!("{field} must be a non-empty token without control characters"),
        ));
    }
    Ok(())
}

/// A digest column is exactly 64 lowercase hexadecimal characters.
fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn validate_digest(field: &str, value: &str) -> Result<(), OlorError> {
    if is_digest(value) {
        Ok(())
    } else {
        Err(usage(
            field,
            "invalid_digest",
            &format!("{field} must be 64 lowercase hexadecimal characters"),
        ))
    }
}

fn validate_optional_digest(field: &str, value: Option<&str>) -> Result<(), OlorError> {
    match value {
        None => Ok(()),
        Some(value) => validate_digest(field, value),
    }
}

fn validate_count(field: &str, value: i64) -> Result<(), OlorError> {
    if value < 0 {
        return Err(usage(
            field,
            "invalid_count",
            &format!("{field} must not be negative"),
        ));
    }
    Ok(())
}

fn validate_counts(errors: i64, warnings: i64, notes: i64) -> Result<(), OlorError> {
    validate_count("errors", errors)?;
    validate_count("warnings", warnings)?;
    validate_count("notes", notes)
}

fn validate_artifact(artifact: &VerificationArtifactRef) -> Result<(), OlorError> {
    require_token("artifact.uri", &artifact.uri)?;
    validate_digest("artifact.sha256", &artifact.sha256)?;
    validate_count("artifact.bytes", artifact.bytes)
}

fn validate_artifacts(
    primary: Option<&VerificationArtifactRef>,
    refs: &[VerificationArtifactRef],
) -> Result<(), OlorError> {
    if let Some(primary) = primary {
        validate_artifact(primary)?;
    }
    for artifact in refs {
        validate_artifact(artifact)?;
    }
    Ok(())
}

/// The `eligibility = valid` predicate of the schema, checked before the write
/// so a caller learns *why* instead of getting a SQLite `CHECK` failure.
fn validate_valid_eligibility(
    complete: bool,
    scope_complete: bool,
    outcome: VerificationOutcome,
    pre_fingerprint: Option<&str>,
    post_fingerprint: Option<&str>,
    input_scope_digest: Option<&str>,
) -> Result<(), OlorError> {
    if !complete || !scope_complete {
        return Err(usage(
            "eligibility",
            "invalid_run_state",
            "eligibility=valid requires complete=1 and scope_complete=1",
        ));
    }
    if !matches!(
        outcome,
        VerificationOutcome::Passed | VerificationOutcome::Failed
    ) {
        return Err(usage(
            "eligibility",
            "invalid_run_state",
            "eligibility=valid requires outcome passed or failed",
        ));
    }
    let Some(pre) = pre_fingerprint else {
        return Err(usage(
            "pre_fingerprint",
            "invalid_run_state",
            "eligibility=valid requires pre_fingerprint",
        ));
    };
    let Some(post) = post_fingerprint else {
        return Err(usage(
            "post_fingerprint",
            "invalid_run_state",
            "eligibility=valid requires post_fingerprint",
        ));
    };
    if pre != post {
        return Err(usage(
            "post_fingerprint",
            "invalid_run_state",
            "eligibility=valid requires pre_fingerprint == post_fingerprint",
        ));
    }
    if input_scope_digest.is_none() {
        return Err(usage(
            "input_scope_digest",
            "invalid_run_state",
            "eligibility=valid requires input_scope_digest",
        ));
    }
    Ok(())
}

fn validate_new_run(run: &NewVerificationRun) -> Result<(), OlorError> {
    if run
        .binding
        .policy_snapshot_revision
        .is_some_and(|revision| revision <= 0)
    {
        return Err(usage(
            "policy_snapshot_revision",
            "invalid_revision",
            "policy_snapshot_revision must be a positive integer",
        ));
    }
    require_token("verifier_key", &run.verifier_key)?;
    require_token("adapter_version", &run.adapter_version)?;
    if let Some(tool_version) = run.tool_version.as_deref() {
        require_token("tool_version", tool_version)?;
    }
    if let Some(reason) = run.reason.as_deref() {
        validate_reason(reason)?;
    }
    validate_digest("definition_sha256", &run.definition_sha256)?;
    validate_optional_digest("pre_fingerprint", run.pre_fingerprint.as_deref())?;
    validate_optional_digest("post_fingerprint", run.post_fingerprint.as_deref())?;
    validate_optional_digest("input_scope_digest", run.input_scope_digest.as_deref())?;
    validate_counts(run.errors, run.warnings, run.notes)?;
    validate_artifacts(run.artifact.as_ref(), &run.artifact_refs)?;
    if run.duration_ms < 0 {
        return Err(usage(
            "duration_ms",
            "invalid_run_state",
            "duration_ms must not be negative",
        ));
    }
    if run.finished_at_ms.unix_millis() < run.started_at_ms.unix_millis() {
        return Err(usage(
            "finished_at_ms",
            "invalid_run_state",
            "finished_at_ms must not precede started_at_ms",
        ));
    }
    if run.eligibility == VerificationEligibility::Valid {
        validate_valid_eligibility(
            run.complete,
            run.scope_complete,
            run.outcome,
            run.pre_fingerprint.as_deref(),
            run.post_fingerprint.as_deref(),
            run.input_scope_digest.as_deref(),
        )?;
    }
    if run.reusable
        && !(run.scope_declared
            && run.scope_complete
            && run.complete
            && run.eligibility == VerificationEligibility::Valid)
    {
        return Err(usage(
            "reusable",
            "invalid_run_state",
            "reusable=1 requires scope_declared, scope_complete, complete and eligibility=valid",
        ));
    }
    Ok(())
}

fn validate_finish(
    running: &VerificationRunRecord,
    finish: &VerificationRunFinish,
) -> Result<(), OlorError> {
    validate_counts(finish.errors, finish.warnings, finish.notes)?;
    validate_artifacts(finish.artifact.as_ref(), &finish.artifact_refs)?;
    validate_optional_digest("post_fingerprint", finish.post_fingerprint.as_deref())?;
    if let Some(reason) = finish.reason.as_deref() {
        validate_reason(reason)?;
    }
    if finish.duration_ms < 0 {
        return Err(usage(
            "duration_ms",
            "invalid_run_state",
            "duration_ms must not be negative",
        ));
    }
    if finish.finished_at_ms.unix_millis() < running.started_at_ms.unix_millis() {
        return Err(usage(
            "finished_at_ms",
            "invalid_run_state",
            "finished_at_ms must not precede the run's started_at_ms",
        ));
    }
    if finish.eligibility == VerificationEligibility::Valid {
        let pre = running.pre_fingerprint.as_deref().ok_or_else(|| {
            usage(
                "pre_fingerprint",
                "invalid_run_state",
                "eligibility=valid requires the running row to carry pre_fingerprint",
            )
        })?;
        validate_valid_eligibility(
            finish.complete,
            finish.scope_complete,
            finish.outcome,
            Some(pre),
            finish.post_fingerprint.as_deref(),
            running.input_scope_digest.as_deref(),
        )?;
    }
    if finish.reusable
        && !(running.scope_declared
            && finish.scope_complete
            && finish.complete
            && finish.eligibility == VerificationEligibility::Valid)
    {
        return Err(usage(
            "reusable",
            "invalid_run_state",
            "reusable=1 requires scope_declared, scope_complete, complete and eligibility=valid",
        ));
    }
    Ok(())
}

fn validate_baseline_key(key: &VerificationBaselineKey) -> Result<(), OlorError> {
    require_token("verifier_key", &key.verifier_key)?;
    validate_digest("definition_sha256", &key.definition_sha256)?;
    validate_digest("input_scope_digest", &key.input_scope_digest)
}

// ---------------------------------------------------------------------------
// Error constructors
// ---------------------------------------------------------------------------

fn unknown_repository(id: RepositoryId) -> OlorError {
    OlorError::not_found(RepositoryId::ENTITY, id)
        .with_detail("reason", json!("unknown_repository"))
}

fn unknown_run(id: VerificationRunId) -> OlorError {
    OlorError::not_found(VerificationRunId::ENTITY, id)
        .with_detail("reason", json!("verification_run_not_found"))
}

fn unknown_waiver(id: VerificationWaiverId) -> OlorError {
    OlorError::not_found(VerificationWaiverId::ENTITY, id)
        .with_detail("reason", json!("waiver_not_found"))
}

fn require_waiver_task_scope(
    conn: &Connection,
    db_path: &Path,
    repository_id: RepositoryId,
    task_id: TaskId,
    stage_id: Option<StageId>,
) -> Result<(), OlorError> {
    let task_exists: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks WHERE id = ?1)",
            params![task_id.to_blob().to_vec()],
            |row| row.get(0),
        )
        .map_err(|error| super::conn::sql_failure(db_path, "check the waiver task", error))?;
    if !task_exists {
        return Err(OlorError::not_found(TaskId::ENTITY, task_id)
            .with_detail("reason", json!("task_not_found")));
    }

    let task_in_repository: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM tasks t \
             JOIN work_item_repositories wr ON wr.work_item_id = t.work_item_id \
             WHERE t.id = ?1 AND wr.repository_id = ?2)",
            params![task_id.to_blob().to_vec(), repository_id.to_blob().to_vec()],
            |row| row.get(0),
        )
        .map_err(|error| {
            super::conn::sql_failure(db_path, "check the waiver repository scope", error)
        })?;
    if !task_in_repository {
        return Err(OlorError::invalid_transition(
            "the waiver task is not associated with the selected repository",
        )
        .with_detail("reason", json!("waiver_scope_mismatch"))
        .with_detail("scope_component", json!("repository"))
        .with_detail("task_id", json!(task_id))
        .with_detail("repository_id", json!(repository_id)));
    }

    if let Some(stage_id) = stage_id {
        let stage_in_task: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM stages WHERE task_id = ?1 AND id = ?2)",
                params![task_id.to_blob().to_vec(), stage_id.to_blob().to_vec()],
                |row| row.get(0),
            )
            .map_err(|error| {
                super::conn::sql_failure(db_path, "check the waiver stage scope", error)
            })?;
        if !stage_in_task {
            return Err(OlorError::invalid_transition(
                "the waiver stage does not belong to the selected task",
            )
            .with_detail("reason", json!("waiver_scope_mismatch"))
            .with_detail("scope_component", json!("stage"))
            .with_detail("task_id", json!(task_id))
            .with_detail("stage_id", json!(stage_id)));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

fn invalid(table: &str, column: &str, reason: &str, message: String) -> OlorError {
    OlorError::invalid_persisted_data(message)
        .with_detail("table", json!(table))
        .with_detail("column", json!(column))
        .with_detail("reason", json!(reason))
}

fn type_mismatch(table: &str, column: &str, error: &rusqlite::Error) -> OlorError {
    invalid(
        table,
        column,
        "unexpected_sqlite_type",
        format!("stored {table}.{column} has an unexpected SQLite type: {error}"),
    )
}

fn optional_text(row: &Row<'_>, table: &str, column: &str) -> Result<Option<String>, OlorError> {
    row.get::<_, Option<String>>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

fn optional_integer(row: &Row<'_>, table: &str, column: &str) -> Result<Option<i64>, OlorError> {
    row.get::<_, Option<i64>>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

fn optional_blob(row: &Row<'_>, table: &str, column: &str) -> Result<Option<Vec<u8>>, OlorError> {
    row.get::<_, Option<Vec<u8>>>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

/// Decode a `0`/`1` column; any other integer is corrupt data, not a truthy flag.
fn flag(row: &Row<'_>, table: &str, column: &str) -> Result<bool, OlorError> {
    match codec::integer(row, table, column)? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(invalid(
            table,
            column,
            "invalid_boolean",
            format!("stored {table}.{column} is not 0 or 1: {other}"),
        )),
    }
}

fn optional_flag(row: &Row<'_>, table: &str, column: &str) -> Result<Option<bool>, OlorError> {
    match optional_integer(row, table, column)? {
        None => Ok(None),
        Some(0) => Ok(Some(false)),
        Some(1) => Ok(Some(true)),
        Some(other) => Err(invalid(
            table,
            column,
            "invalid_boolean",
            format!("stored {table}.{column} is not 0 or 1: {other}"),
        )),
    }
}

fn version(row: &Row<'_>, table: &str, column: &str) -> Result<Version, OlorError> {
    let value = codec::integer(row, table, column)?;
    Version::from_db(value).map_err(|error| {
        invalid(
            table,
            column,
            "invalid_version",
            format!("stored {table}.{column} is not a positive version: {error}"),
        )
    })
}

fn positive_integer(row: &Row<'_>, table: &str, column: &str) -> Result<i64, OlorError> {
    let value = codec::integer(row, table, column)?;
    if value > 0 {
        Ok(value)
    } else {
        Err(invalid(
            table,
            column,
            "invalid_positive_integer",
            format!("stored {table}.{column} is not positive: {value}"),
        ))
    }
}

fn optional_positive_integer(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<i64>, OlorError> {
    match optional_integer(row, table, column)? {
        None => Ok(None),
        Some(value) if value > 0 => Ok(Some(value)),
        Some(value) => Err(invalid(
            table,
            column,
            "invalid_positive_integer",
            format!("stored {table}.{column} is not positive: {value}"),
        )),
    }
}

fn digest(row: &Row<'_>, table: &str, column: &str) -> Result<String, OlorError> {
    let value = codec::text(row, table, column)?;
    if !is_digest(&value) {
        return Err(invalid(
            table,
            column,
            "invalid_digest",
            format!("stored {table}.{column} is not 64 lowercase hexadecimal characters"),
        ));
    }
    Ok(value)
}

fn optional_digest(row: &Row<'_>, table: &str, column: &str) -> Result<Option<String>, OlorError> {
    match optional_text(row, table, column)? {
        None => Ok(None),
        Some(value) if is_digest(&value) => Ok(Some(value)),
        Some(_) => Err(invalid(
            table,
            column,
            "invalid_digest",
            format!("stored {table}.{column} is not 64 lowercase hexadecimal characters"),
        )),
    }
}

fn enum_value<T>(
    row: &Row<'_>,
    table: &str,
    column: &str,
    decode: impl Fn(&str) -> Option<T>,
) -> Result<T, OlorError> {
    let value = codec::text(row, table, column)?;
    decode(&value).ok_or_else(|| {
        invalid(
            table,
            column,
            "unknown_enum_member",
            format!("stored {table}.{column} is not a known member: {value}"),
        )
    })
}

fn optional_enum_value<T>(
    row: &Row<'_>,
    table: &str,
    column: &str,
    decode: impl Fn(&str) -> Option<T>,
) -> Result<Option<T>, OlorError> {
    match optional_text(row, table, column)? {
        None => Ok(None),
        Some(value) => decode(&value).map(Some).ok_or_else(|| {
            invalid(
                table,
                column,
                "unknown_enum_member",
                format!("stored {table}.{column} is not a known member: {value}"),
            )
        }),
    }
}

fn optional_json(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<serde_json::Value>, OlorError> {
    match optional_text(row, table, column)? {
        None => Ok(None),
        Some(text) => serde_json::from_str(&text).map(Some).map_err(|error| {
            invalid(
                table,
                column,
                "undecodable_json",
                format!("stored {table}.{column} is not valid JSON: {error}"),
            )
        }),
    }
}

fn id_blob<T>(
    row: &Row<'_>,
    table: &str,
    column: &str,
    entity: &str,
    decode: impl Fn(&[u8]) -> Result<T, crate::ids::IdFormatError>,
) -> Result<T, OlorError> {
    let bytes = codec::blob(row, table, column)?;
    decode(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte {entity} id: {error}"),
        )
    })
}

fn optional_id_blob<T>(
    row: &Row<'_>,
    table: &str,
    column: &str,
    entity: &str,
    decode: impl Fn(&[u8]) -> Result<T, crate::ids::IdFormatError>,
) -> Result<Option<T>, OlorError> {
    match optional_blob(row, table, column)? {
        None => Ok(None),
        Some(bytes) => decode(&bytes).map(Some).map_err(|error| {
            invalid(
                table,
                column,
                "id_blob_length",
                format!("stored {table}.{column} is not a 16-byte {entity} id: {error}"),
            )
        }),
    }
}

fn optional_timestamp(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<Timestamp>, OlorError> {
    Ok(optional_integer(row, table, column)?.map(Timestamp::from_unix_millis))
}

fn optional_generation(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<Generation>, OlorError> {
    match optional_integer(row, table, column)? {
        None => Ok(None),
        Some(value) => Generation::from_db(value).map(Some).map_err(|error| {
            invalid(
                table,
                column,
                "invalid_generation",
                format!("stored {table}.{column} is not a positive generation: {error}"),
            )
        }),
    }
}

fn actor(row: &Row<'_>, table: &str, prefix: &str) -> Result<ActorMetadata, OlorError> {
    let actor_column = format!("{prefix}_actor");
    let session_column = format!("{prefix}_session");
    let harness_column = format!("{prefix}_harness");
    let value = ActorMetadata::parse(
        codec::text(row, table, &actor_column)?,
        optional_text(row, table, &session_column)?,
        optional_text(row, table, &harness_column)?,
    )
    .map_err(|error| {
        invalid(
            table,
            &actor_column,
            "invalid_actor",
            format!("stored {table}.{prefix} actor metadata is invalid: {error}"),
        )
    })?;
    Ok(value)
}

fn optional_actor(
    row: &Row<'_>,
    table: &str,
    prefix: &str,
) -> Result<Option<ActorMetadata>, OlorError> {
    let actor_column = format!("{prefix}_actor");
    match optional_text(row, table, &actor_column)? {
        None => Ok(None),
        Some(_) => actor(row, table, prefix).map(Some),
    }
}

fn class_value(row: &Row<'_>, table: &str, column: &str) -> Result<VerificationClass, OlorError> {
    let value = codec::text(row, table, column)?;
    class_from_db(&value).ok_or_else(|| {
        invalid(
            table,
            column,
            "unknown_enum_member",
            format!("stored {table}.{column} is not a known verification class: {value}"),
        )
    })
}

fn class_from_db(value: &str) -> Option<VerificationClass> {
    match value {
        "command" => Some(VerificationClass::Command),
        "trace_match" => Some(VerificationClass::TraceMatch),
        "bounded_check" => Some(VerificationClass::BoundedCheck),
        "exhaustive_model" => Some(VerificationClass::ExhaustiveModel),
        "inductive_proof" => Some(VerificationClass::InductiveProof),
        _ => None,
    }
}

fn class_text(class: VerificationClass) -> &'static str {
    match class {
        VerificationClass::Command => "command",
        VerificationClass::TraceMatch => "trace_match",
        VerificationClass::BoundedCheck => "bounded_check",
        VerificationClass::ExhaustiveModel => "exhaustive_model",
        VerificationClass::InductiveProof => "inductive_proof",
    }
}

fn artifact_from_columns(
    uri: Option<String>,
    sha256: Option<String>,
    bytes: Option<i64>,
) -> Result<Option<VerificationArtifactRef>, OlorError> {
    match (uri, sha256, bytes) {
        (None, None, None) => Ok(None),
        (Some(uri), Some(sha256), Some(bytes)) => {
            let artifact = VerificationArtifactRef { uri, sha256, bytes };
            if artifact.uri.is_empty() {
                return Err(invalid(
                    RUNS_TABLE,
                    "artifact_uri",
                    "empty_text",
                    "stored verification_runs.artifact_uri is empty".to_owned(),
                ));
            }
            if !is_digest(&artifact.sha256) {
                return Err(invalid(
                    RUNS_TABLE,
                    "artifact_sha256",
                    "invalid_digest",
                    "stored verification_runs.artifact_sha256 is not 64 lowercase hexadecimal characters"
                        .to_owned(),
                ));
            }
            if artifact.bytes < 0 {
                return Err(invalid(
                    RUNS_TABLE,
                    "artifact_bytes",
                    "invalid_count",
                    "stored verification_runs.artifact_bytes is negative".to_owned(),
                ));
            }
            Ok(Some(artifact))
        }
        _ => Err(invalid(
            RUNS_TABLE,
            "artifact_uri",
            "partial_artifact",
            "stored verification_runs artifact columns are only partially populated".to_owned(),
        )),
    }
}

fn artifact_refs(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Vec<VerificationArtifactRef>, OlorError> {
    match optional_text(row, table, column)? {
        None => Ok(Vec::new()),
        Some(text) => {
            let refs: Vec<VerificationArtifactRef> =
                serde_json::from_str(&text).map_err(|error| {
                    invalid(
                        table,
                        column,
                        "undecodable_json",
                        format!("stored {table}.{column} is not a pointer array: {error}"),
                    )
                })?;
            for artifact in &refs {
                if !is_digest(&artifact.sha256) || artifact.bytes < 0 || artifact.uri.is_empty() {
                    return Err(invalid(
                        table,
                        column,
                        "invalid_artifact_ref",
                        format!("stored {table}.{column} holds an invalid artifact pointer"),
                    ));
                }
            }
            Ok(refs)
        }
    }
}

/// Decode one `verification_runs` row and reject state combinations the
/// lifecycle does not allow.
fn run_record(row: &Row<'_>) -> Result<VerificationRunRecord, OlorError> {
    let record = VerificationRunRecord {
        id: id_blob(
            row,
            RUNS_TABLE,
            "id",
            "verification run",
            VerificationRunId::from_blob,
        )?,
        repository_id: id_blob(
            row,
            RUNS_TABLE,
            "repository_id",
            "repository",
            RepositoryId::from_blob,
        )?,
        worktree_id: optional_id_blob(
            row,
            RUNS_TABLE,
            "worktree_id",
            "worktree",
            WorktreeId::from_blob,
        )?,
        verifier_key: codec::text(row, RUNS_TABLE, "verifier_key")?,
        verifier_revision: version(row, RUNS_TABLE, "verifier_revision")?,
        definition_sha256: digest(row, RUNS_TABLE, "definition_sha256")?,
        tool_version: optional_text(row, RUNS_TABLE, "tool_version")?,
        adapter_version: codec::text(row, RUNS_TABLE, "adapter_version")?,
        binding: VerificationRunBinding {
            task_id: optional_id_blob(row, RUNS_TABLE, "task_id", "task", TaskId::from_blob)?,
            stage_id: optional_id_blob(row, RUNS_TABLE, "stage_id", "stage", StageId::from_blob)?,
            attempt_id: optional_id_blob(
                row,
                RUNS_TABLE,
                "attempt_id",
                "attempt",
                AttemptId::from_blob,
            )?,
            claim_id: optional_id_blob(row, RUNS_TABLE, "claim_id", "claim", ClaimId::from_blob)?,
            generation: optional_generation(row, RUNS_TABLE, "generation")?,
            policy_snapshot_revision: optional_positive_integer(
                row,
                RUNS_TABLE,
                "policy_snapshot_revision",
            )?,
        },
        provenance: enum_value(
            row,
            RUNS_TABLE,
            "provenance",
            VerificationProvenance::from_db,
        )?,
        freshness_mode: enum_value(
            row,
            RUNS_TABLE,
            "freshness_mode",
            VerificationFreshnessMode::from_db,
        )?,
        verification_class: class_value(row, RUNS_TABLE, "verification_class")?,
        exploration_complete: optional_flag(row, RUNS_TABLE, "exploration_complete")?,
        lifecycle: enum_value(
            row,
            RUNS_TABLE,
            "lifecycle",
            VerificationRunLifecycle::from_db,
        )?,
        outcome: optional_enum_value(row, RUNS_TABLE, "outcome", VerificationOutcome::from_db)?,
        eligibility: optional_enum_value(
            row,
            RUNS_TABLE,
            "eligibility",
            VerificationEligibility::from_db,
        )?,
        complete: flag(row, RUNS_TABLE, "complete")?,
        scope_declared: flag(row, RUNS_TABLE, "scope_declared")?,
        scope_complete: flag(row, RUNS_TABLE, "scope_complete")?,
        reusable: flag(row, RUNS_TABLE, "reusable")?,
        started_at_ms: Timestamp::from_unix_millis(codec::integer(
            row,
            RUNS_TABLE,
            "started_at_ms",
        )?),
        finished_at_ms: optional_timestamp(row, RUNS_TABLE, "finished_at_ms")?,
        duration_ms: optional_integer(row, RUNS_TABLE, "duration_ms")?,
        pre_fingerprint: optional_digest(row, RUNS_TABLE, "pre_fingerprint")?,
        post_fingerprint: optional_digest(row, RUNS_TABLE, "post_fingerprint")?,
        input_scope_digest: optional_digest(row, RUNS_TABLE, "input_scope_digest")?,
        errors: codec::integer(row, RUNS_TABLE, "errors")?,
        warnings: codec::integer(row, RUNS_TABLE, "warnings")?,
        notes: codec::integer(row, RUNS_TABLE, "notes")?,
        policy_verdict: enum_value(row, RUNS_TABLE, "policy_verdict", PolicyVerdict::from_db)?,
        reason: optional_text(row, RUNS_TABLE, "reason")?,
        artifact: artifact_from_columns(
            optional_text(row, RUNS_TABLE, "artifact_uri")?,
            optional_text(row, RUNS_TABLE, "artifact_sha256")?,
            optional_integer(row, RUNS_TABLE, "artifact_bytes")?,
        )?,
        artifact_refs: artifact_refs(row, RUNS_TABLE, "artifact_refs_json")?,
        bounds: optional_json(row, RUNS_TABLE, "bounds_json")?,
        assumptions: optional_json(row, RUNS_TABLE, "assumptions_json")?,
        counterexamples: optional_json(row, RUNS_TABLE, "counterexamples_json")?,
        runner_pid: optional_integer(row, RUNS_TABLE, "runner_pid")?,
        runner_start_token: optional_text(row, RUNS_TABLE, "runner_start_token")?,
        exit_code: optional_integer(row, RUNS_TABLE, "exit_code")?,
        signal: optional_integer(row, RUNS_TABLE, "signal")?,
    };
    match record.lifecycle {
        VerificationRunLifecycle::Running => {
            if record.outcome.is_some()
                || record.eligibility.is_some()
                || record.finished_at_ms.is_some()
                || record.duration_ms.is_some()
            {
                return Err(invalid(
                    RUNS_TABLE,
                    "lifecycle",
                    "contradictory_row",
                    "stored verification_runs row is 'running' but carries terminal facts"
                        .to_owned(),
                ));
            }
        }
        VerificationRunLifecycle::Finished => {
            if record.outcome.is_none()
                || record.eligibility.is_none()
                || record.finished_at_ms.is_none()
                || record.duration_ms.is_none()
            {
                return Err(invalid(
                    RUNS_TABLE,
                    "lifecycle",
                    "contradictory_row",
                    "stored verification_runs row is 'finished' but lacks terminal facts"
                        .to_owned(),
                ));
            }
        }
    }
    Ok(record)
}

fn waiver_record(row: &Row<'_>) -> Result<VerificationWaiverRecord, OlorError> {
    let permanent = flag(row, WAIVERS_TABLE, "permanent")?;
    let revoked_at_ms = optional_timestamp(row, WAIVERS_TABLE, "revoked_at_ms")?;
    let revoked_by = optional_actor(row, WAIVERS_TABLE, "revoked_by")?;
    let revoke_reason = optional_text(row, WAIVERS_TABLE, "revoke_reason")?;
    let created_at_ms =
        Timestamp::from_unix_millis(codec::integer(row, WAIVERS_TABLE, "created_at_ms")?);
    let expires_at_ms = optional_timestamp(row, WAIVERS_TABLE, "expires_at_ms")?;
    if permanent != expires_at_ms.is_none() {
        return Err(invalid(
            WAIVERS_TABLE,
            "permanent",
            "contradictory_row",
            "stored verification_waivers row contradicts its permanent flag".to_owned(),
        ));
    }
    if let Some(expires) = expires_at_ms
        && expires.unix_millis() <= created_at_ms.unix_millis()
    {
        return Err(invalid(
            WAIVERS_TABLE,
            "expires_at_ms",
            "contradictory_row",
            "stored verification_waivers expiry does not follow its grant time".to_owned(),
        ));
    }
    match (revoked_at_ms, revoked_by.as_ref(), revoke_reason.as_ref()) {
        (None, None, None) => {}
        (Some(revoked_at_ms), Some(_), Some(reason)) => {
            if revoked_at_ms.unix_millis() < created_at_ms.unix_millis() {
                return Err(invalid(
                    WAIVERS_TABLE,
                    "revoked_at_ms",
                    "contradictory_row",
                    "stored verification_waivers revocation precedes its grant".to_owned(),
                ));
            }
            if reason.is_empty() {
                return Err(invalid(
                    WAIVERS_TABLE,
                    "revoke_reason",
                    "empty_text",
                    "stored verification_waivers revoke_reason is empty".to_owned(),
                ));
            }
        }
        _ => {
            return Err(invalid(
                WAIVERS_TABLE,
                "revoked_at_ms",
                "contradictory_row",
                "stored verification_waivers row has a partial revocation".to_owned(),
            ));
        }
    }
    Ok(VerificationWaiverRecord {
        id: id_blob(
            row,
            WAIVERS_TABLE,
            "id",
            "verification waiver",
            VerificationWaiverId::from_blob,
        )?,
        repository_id: id_blob(
            row,
            WAIVERS_TABLE,
            "repository_id",
            "repository",
            RepositoryId::from_blob,
        )?,
        task_id: id_blob(row, WAIVERS_TABLE, "task_id", "task", TaskId::from_blob)?,
        stage_id: optional_id_blob(row, WAIVERS_TABLE, "stage_id", "stage", StageId::from_blob)?,
        verifier_key: codec::text(row, WAIVERS_TABLE, "verifier_key")?,
        scope_key: codec::text(row, WAIVERS_TABLE, "scope_key")?,
        diagnostic_identity: optional_text(row, WAIVERS_TABLE, "diagnostic_identity")?,
        config_rule_digest: digest(row, WAIVERS_TABLE, "config_rule_digest")?,
        reason: codec::text(row, WAIVERS_TABLE, "reason")?,
        granted_by: actor(row, WAIVERS_TABLE, "granted_by")?,
        created_at_ms,
        expires_at_ms,
        permanent,
        revoked_at_ms,
        revoked_by,
        revoke_reason,
    })
}

fn baseline_record(row: &Row<'_>) -> Result<VerificationBaselineRecord, OlorError> {
    Ok(VerificationBaselineRecord {
        id: id_blob(
            row,
            BASELINES_TABLE,
            "id",
            "verification baseline",
            VerificationBaselineId::from_blob,
        )?,
        repository_id: id_blob(
            row,
            BASELINES_TABLE,
            "repository_id",
            "repository",
            RepositoryId::from_blob,
        )?,
        verifier_key: codec::text(row, BASELINES_TABLE, "verifier_key")?,
        definition_sha256: digest(row, BASELINES_TABLE, "definition_sha256")?,
        input_scope_digest: digest(row, BASELINES_TABLE, "input_scope_digest")?,
        revision: positive_integer(row, BASELINES_TABLE, "revision")?,
        run_id: id_blob(
            row,
            BASELINES_TABLE,
            "run_id",
            "verification run",
            VerificationRunId::from_blob,
        )?,
        reason: codec::text(row, BASELINES_TABLE, "reason")?,
        set_at_ms: Timestamp::from_unix_millis(codec::integer(row, BASELINES_TABLE, "set_at_ms")?),
        set_by: actor(row, BASELINES_TABLE, "set_by")?,
    })
}

// ---------------------------------------------------------------------------
// Row loads
// ---------------------------------------------------------------------------

/// Run one statement that yields at most one row and decode it.
///
/// `query_row` cannot be used directly because the decoders return
/// [`OlorError`] (corrupt rows are `invalid_persisted_data`, never a panic).
fn query_optional<T>(
    conn: &Connection,
    db_path: &Path,
    sql: &str,
    bindings: &[&dyn rusqlite::ToSql],
    decode: impl Fn(&Row<'_>) -> Result<T, OlorError>,
    context: &str,
) -> Result<Option<T>, OlorError> {
    let mut statement = conn
        .prepare(sql)
        .map_err(|error| super::conn::sql_failure(db_path, &format!("prepare {context}"), error))?;
    let mut rows = statement
        .query(rusqlite::params_from_iter(bindings.iter().copied()))
        .map_err(|error| super::conn::sql_failure(db_path, &format!("read {context}"), error))?;
    match rows
        .next()
        .map_err(|error| super::conn::sql_failure(db_path, &format!("read {context}"), error))?
    {
        Some(row) => decode(row).map(Some),
        None => Ok(None),
    }
}

fn run_by_id_conn(
    conn: &Connection,
    db_path: &Path,
    id: VerificationRunId,
) -> Result<Option<VerificationRunRecord>, OlorError> {
    let sql = format!("SELECT {RUN_COLUMNS} FROM verification_runs WHERE id = ?1");
    query_optional(
        conn,
        db_path,
        &sql,
        &[&id.to_blob().to_vec()],
        run_record,
        "a verification run lookup",
    )
}

/// Latest persisted run of one verifier for a stage, read-only and without
/// hashing or artifact reads. Used by the gate disclosure only.
pub(super) fn latest_gate_run_conn(
    conn: &Connection,
    db_path: &Path,
    repository_id: crate::ids::RepositoryId,
    task_id: TaskId,
    stage_id: StageId,
    verifier_key: &str,
) -> Result<Option<VerificationRunRecord>, OlorError> {
    let sql = format!(
        "SELECT {RUN_COLUMNS} FROM verification_runs \
         WHERE repository_id = ?1 AND task_id = ?2 AND stage_id = ?3 AND verifier_key = ?4 \
         ORDER BY started_at_ms DESC, id DESC LIMIT 1"
    );
    query_optional(
        conn,
        db_path,
        &sql,
        &[
            &repository_id.to_blob().to_vec(),
            &task_id.to_blob().to_vec(),
            &stage_id.to_blob().to_vec(),
            &verifier_key.to_owned(),
        ],
        run_record,
        "a gate verification run lookup",
    )
}

fn waiver_by_id_conn(
    conn: &Connection,
    db_path: &Path,
    id: VerificationWaiverId,
) -> Result<Option<VerificationWaiverRecord>, OlorError> {
    let sql = format!("SELECT {WAIVER_COLUMNS} FROM verification_waivers WHERE id = ?1");
    query_optional(
        conn,
        db_path,
        &sql,
        &[&id.to_blob().to_vec()],
        waiver_record,
        "a waiver lookup",
    )
}

fn baseline_by_id_conn(
    conn: &Connection,
    db_path: &Path,
    id: VerificationBaselineId,
) -> Result<Option<VerificationBaselineRecord>, OlorError> {
    let sql = format!("SELECT {BASELINE_COLUMNS} FROM verification_baselines WHERE id = ?1");
    query_optional(
        conn,
        db_path,
        &sql,
        &[&id.to_blob().to_vec()],
        baseline_record,
        "a baseline lookup",
    )
}

// ---------------------------------------------------------------------------
// Write helpers (called inside a mutation closure only)
// ---------------------------------------------------------------------------

fn flag_value(value: bool) -> i64 {
    if value { 1 } else { 0 }
}

fn optional_flag_value(value: Option<bool>) -> Option<i64> {
    value.map(flag_value)
}

fn json_text(field: &str, value: Option<&serde_json::Value>) -> Result<Option<String>, OlorError> {
    value
        .map(|value| {
            serde_json::to_string(value).map_err(|error| {
                OlorError::usage(format!("{field} could not be serialized: {error}"))
                    .with_detail("field", json!(field))
                    .with_detail("reason", json!("invalid_json"))
            })
        })
        .transpose()
}

fn artifact_refs_text(refs: &[VerificationArtifactRef]) -> Result<Option<String>, OlorError> {
    if refs.is_empty() {
        return Ok(None);
    }
    let text = serde_json::to_string(refs).map_err(|error| {
        OlorError::usage(format!("artifact_refs could not be serialized: {error}"))
            .with_detail("field", json!("artifact_refs"))
            .with_detail("reason", json!("invalid_json"))
    })?;
    Ok(Some(text))
}

/// Enforce that a stage-bound run carries a fence the ledger can still point
/// at: task/stage/attempt are all-or-none, a claim fence must name the live
/// claim of that stage and generation, and a claim-less attempt must belong to
/// the stage and be pending review already.
fn validate_run_binding(
    conn: &Connection,
    db_path: &Path,
    run: &NewVerificationRun,
) -> Result<(), OlorError> {
    let binding = &run.binding;
    let fields = [
        binding.task_id.is_some(),
        binding.stage_id.is_some(),
        binding.attempt_id.is_some(),
        binding.claim_id.is_some(),
        binding.generation.is_some(),
    ];
    if fields.iter().all(|present| !present) {
        return Ok(());
    }
    if !(binding.task_id.is_some() && binding.stage_id.is_some() && binding.attempt_id.is_some()) {
        return Err(super::conn::sql_failure(
            db_path,
            "validate a verification run binding",
            rusqlite::Error::InvalidParameterName("stage binding".to_owned()),
        ));
    }
    let task_id: Vec<u8> = conn
        .query_row(
            "SELECT task_id FROM stages WHERE id = ?1",
            params![binding.stage_id.expect("checked").to_blob().to_vec()],
            |row| row.get(0),
        )
        .map_err(|error| super::conn::sql_failure(db_path, "load the bound stage", error))?;
    if TaskId::from_blob(&task_id) != Ok(binding.task_id.expect("checked")) {
        return Err(usage(
            "binding",
            "binding_mismatch",
            "the bound stage does not belong to the bound task",
        ));
    }
    match (binding.claim_id, binding.generation) {
        (Some(claim_id), Some(generation)) => {
            let row = conn
                .query_row(
                    "SELECT task_id, stage_id, attempt_id, generation, ended_at_ms \
                     FROM claims WHERE id = ?1",
                    params![claim_id.to_blob().to_vec()],
                    |row| {
                        Ok((
                            row.get::<_, Vec<u8>>(0)?,
                            row.get::<_, Vec<u8>>(1)?,
                            row.get::<_, Vec<u8>>(2)?,
                            row.get::<_, i64>(3)?,
                            row.get::<_, Option<i64>>(4)?,
                        ))
                    },
                )
                .map_err(|error| {
                    if matches!(error, rusqlite::Error::QueryReturnedNoRows) {
                        OlorError::not_found(ClaimId::ENTITY, claim_id)
                            .with_detail("reason", json!("unknown_claim"))
                    } else {
                        super::conn::sql_failure(db_path, "load the bound claim", error)
                    }
                })?;
            if TaskId::from_blob(&row.0) != Ok(binding.task_id.expect("checked"))
                || StageId::from_blob(&row.1) != Ok(binding.stage_id.expect("checked"))
                || AttemptId::from_blob(&row.2) != Ok(binding.attempt_id.expect("checked"))
                || Generation::new(row.3) != Ok(generation)
                || row.4.is_some()
            {
                return Err(OlorError::invalid_transition(
                    "the bound claim is not the live claim of this stage",
                )
                .with_detail("reason", json!("claim_fence_mismatch"))
                .with_detail("claim_id", json!(claim_id)));
            }
        }
        (None, None) => {
            let attempt = super::execution::load_attempt_by_id(
                conn,
                db_path,
                binding.attempt_id.expect("checked"),
            )?
            .ok_or_else(|| {
                OlorError::not_found(AttemptId::ENTITY, binding.attempt_id.expect("checked"))
                    .with_detail("reason", json!("unknown_attempt"))
            })?;
            if attempt.task_id != binding.task_id.expect("checked")
                || attempt.stage_id != binding.stage_id.expect("checked")
                || !matches!(
                    attempt.state,
                    crate::models::AttemptLifecycle::Submitted { .. }
                )
            {
                return Err(OlorError::invalid_transition(
                    "the bound attempt is not a submitted attempt of this stage",
                )
                .with_detail("reason", json!("attempt_binding_mismatch"))
                .with_detail("attempt_id", json!(attempt.id)));
            }
        }
        _ => {
            return Err(usage(
                "binding",
                "binding_mismatch",
                "claim_id and generation must be provided together",
            ));
        }
    }
    Ok(())
}

fn insert_finished_run(
    conn: &Connection,
    db_path: &Path,
    id: VerificationRunId,
    run: &NewVerificationRun,
) -> Result<(), OlorError> {
    let artifact_refs_json = artifact_refs_text(&run.artifact_refs)?;
    let bounds_json = json_text("bounds", run.bounds.as_ref())?;
    let assumptions_json = json_text("assumptions", run.assumptions.as_ref())?;
    let counterexamples_json = json_text("counterexamples", run.counterexamples.as_ref())?;
    conn.execute(
        SQL_INSERT_FINISHED_RUN,
        params![
            id.to_blob().to_vec(),
            run.repository_id.to_blob().to_vec(),
            run.worktree_id.map(|value| value.to_blob().to_vec()),
            run.verifier_key,
            run.verifier_revision.to_db(),
            run.definition_sha256,
            run.tool_version,
            run.adapter_version,
            run.binding.task_id.map(|value| value.to_blob().to_vec()),
            run.binding.stage_id.map(|value| value.to_blob().to_vec()),
            run.binding.attempt_id.map(|value| value.to_blob().to_vec()),
            run.binding.claim_id.map(|value| value.to_blob().to_vec()),
            run.binding.generation.map(Generation::to_db),
            run.binding.policy_snapshot_revision,
            run.provenance.as_str(),
            run.freshness_mode.as_str(),
            class_text(run.verification_class),
            optional_flag_value(run.exploration_complete),
            run.outcome.as_str(),
            run.eligibility.as_str(),
            flag_value(run.complete),
            flag_value(run.scope_declared),
            flag_value(run.scope_complete),
            flag_value(run.reusable),
            run.started_at_ms.unix_millis(),
            run.finished_at_ms.unix_millis(),
            run.duration_ms,
            run.pre_fingerprint,
            run.post_fingerprint,
            run.input_scope_digest,
            run.errors,
            run.warnings,
            run.notes,
            run.policy_verdict.as_str(),
            run.reason,
            run.artifact.as_ref().map(|artifact| artifact.uri.as_str()),
            run.artifact
                .as_ref()
                .map(|artifact| artifact.sha256.as_str()),
            run.artifact.as_ref().map(|artifact| artifact.bytes),
            artifact_refs_json,
            bounds_json,
            assumptions_json,
            counterexamples_json,
            run.exit_code,
            run.signal,
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "insert a verification run", error))
}

/// Canonical request bytes of one `verify run` reservation.
///
/// Shared with the receipt preflight helper so the CLI never has to restate
/// the field projection.
pub fn begin_run_request_bytes(
    request: &BeginVerificationRunRequest,
) -> Result<Vec<u8>, OlorError> {
    let actor = ActorMetadata::parse(
        request.actor.actor.clone(),
        request.actor.session.clone(),
        request.actor.harness.clone(),
    )?;
    validate_actor(&actor.actor)?;
    validate_run_start(&request.start)?;
    canonical_begin_run_bytes(&actor, &request.start)
}

fn canonical_begin_run_bytes(
    actor: &ActorMetadata,
    start: &VerificationRunStart,
) -> Result<Vec<u8>, OlorError> {
    canonical_bytes(
        &CanonicalBeginRun {
            operation: RUN_OPERATION,
            actor,
            repository_id: start.repository_id,
            worktree_id: start.worktree_id,
            verifier_key: &start.verifier_key,
            verifier_revision: start.verifier_revision,
            definition_sha256: &start.definition_sha256,
            adapter_version: &start.adapter_version,
            binding: &start.binding,
            freshness_mode: start.freshness_mode,
            verification_class: start.verification_class,
            scope_declared: start.scope_declared,
        },
        "verification run start",
    )
}

/// Validate the start-time observation before any row is inserted. Runs
/// outside the transaction for cheap failures; the closure repeats the fence
/// check under the write lock.
fn validate_run_start(start: &VerificationRunStart) -> Result<(), OlorError> {
    require_token("verifier_key", &start.verifier_key)?;
    require_token("adapter_version", &start.adapter_version)?;
    if let Some(tool_version) = start.tool_version.as_deref() {
        require_token("tool_version", tool_version)?;
    }
    validate_digest("definition_sha256", &start.definition_sha256)?;
    validate_optional_digest("pre_fingerprint", start.pre_fingerprint.as_deref())?;
    validate_optional_digest("input_scope_digest", start.input_scope_digest.as_deref())?;
    if let Some(revision) = start.binding.policy_snapshot_revision {
        if revision <= 0 {
            return Err(usage(
                "policy_snapshot_revision",
                "invalid_revision",
                "policy_snapshot_revision must be a positive integer",
            ));
        }
        if start.binding.task_id.is_none() {
            return Err(usage(
                "policy_snapshot_revision",
                "invalid_run_state",
                "policy_snapshot_revision requires a task binding",
            ));
        }
    }
    validate_start_binding_shape(&start.binding)?;
    Ok(())
}

fn validate_start_binding_shape(binding: &VerificationRunBinding) -> Result<(), OlorError> {
    if binding.stage_id.is_some() && binding.task_id.is_none() {
        return Err(usage(
            "binding",
            "binding_mismatch",
            "stage binding requires a task binding",
        ));
    }
    if binding.attempt_id.is_some() && binding.stage_id.is_none() {
        return Err(usage(
            "binding",
            "binding_mismatch",
            "attempt binding requires a stage binding",
        ));
    }
    if binding.claim_id.is_some() != binding.generation.is_some() {
        return Err(usage(
            "binding",
            "binding_mismatch",
            "claim_id and generation must be provided together",
        ));
    }
    if binding.claim_id.is_some()
        && (binding.task_id.is_none() || binding.stage_id.is_none() || binding.attempt_id.is_none())
    {
        return Err(usage(
            "binding",
            "binding_mismatch",
            "a claim fence requires task, stage and attempt",
        ));
    }
    Ok(())
}

/// Whether the recorded claim fence is still the live claim: same row, not
/// ended, not expired, same generation and the same task/stage/attempt.
fn claim_fence_live(
    conn: &Connection,
    db_path: &Path,
    binding: &VerificationRunBinding,
    now_ms: i64,
) -> Result<bool, OlorError> {
    let (Some(claim_id), Some(generation)) = (binding.claim_id, binding.generation) else {
        return Ok(true);
    };
    let mut statement = conn
        .prepare(
            "SELECT task_id, stage_id, attempt_id, generation, ended_at_ms, expires_at_ms \
             FROM claims WHERE id = ?1",
        )
        .map_err(|error| {
            super::conn::sql_failure(db_path, "prepare a claim fence lookup", error)
        })?;
    let row = statement
        .query_row(params![claim_id.to_blob().to_vec()], |row| {
            Ok((
                row.get::<_, Vec<u8>>(0)?,
                row.get::<_, Vec<u8>>(1)?,
                row.get::<_, Vec<u8>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, Option<i64>>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })
        .optional()
        .map_err(|error| super::conn::sql_failure(db_path, "read a claim fence", error))?;
    let Some((task, stage, attempt, db_generation, ended, expires)) = row else {
        return Ok(false);
    };
    Ok(
        task == binding.task_id.expect("claim binding has a task").to_blob()
            && stage
                == binding
                    .stage_id
                    .expect("claim binding has a stage")
                    .to_blob()
            && attempt
                == binding
                    .attempt_id
                    .expect("claim binding has an attempt")
                    .to_blob()
            && db_generation == generation.to_db()
            && ended.is_none()
            && expires > now_ms,
    )
}

fn insert_running_run(
    conn: &Connection,
    db_path: &Path,
    id: VerificationRunId,
    start: &VerificationRunStart,
    started_at_ms: i64,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_RUNNING_RUN,
        params![
            id.to_blob().to_vec(),
            start.repository_id.to_blob().to_vec(),
            start.worktree_id.map(|value| value.to_blob().to_vec()),
            start.verifier_key,
            start.verifier_revision.to_db(),
            start.definition_sha256,
            start.tool_version,
            start.adapter_version,
            start.binding.task_id.map(|value| value.to_blob().to_vec()),
            start.binding.stage_id.map(|value| value.to_blob().to_vec()),
            start
                .binding
                .attempt_id
                .map(|value| value.to_blob().to_vec()),
            start.binding.claim_id.map(|value| value.to_blob().to_vec()),
            start.binding.generation.map(Generation::to_db),
            start.binding.policy_snapshot_revision,
            start.freshness_mode.as_str(),
            class_text(start.verification_class),
            optional_flag_value(start.exploration_complete),
            started_at_ms,
            start.pre_fingerprint,
            start.input_scope_digest,
            flag_value(start.scope_declared),
            flag_value(start.scope_complete),
        ],
    )
    .map(|_| ())
    .map_err(|error| super::conn::sql_failure(db_path, "insert a running verification run", error))
}

/// One terminal `running → finished` update shared by both finish entry points.
fn finish_run_conn(
    conn: &Connection,
    db_path: &Path,
    run_id: VerificationRunId,
    finish: &VerificationRunFinish,
    fence_now_ms: Option<i64>,
) -> Result<VerificationRunRecord, OlorError> {
    let running = run_by_id_conn(conn, db_path, run_id)?.ok_or_else(|| unknown_run(run_id))?;
    if running.lifecycle != VerificationRunLifecycle::Running {
        return Err(OlorError::invalid_transition(
            "verification run is not running and cannot be finished",
        )
        .with_detail("reason", json!("verification_run_already_finished"))
        .with_detail("verification_run_id", json!(run_id)));
    }
    // The CLI pre-checks the fence, but it can die between that check and this
    // transaction. Finish the row as `stale_fence` in the same guarded write
    // rather than leaving a running row plus a provisional receipt behind.
    let fence_adjusted;
    let finish = if let Some(now_ms) = fence_now_ms
        && !claim_fence_live(conn, db_path, &running.binding, now_ms)?
        && finish.eligibility == VerificationEligibility::Valid
    {
        fence_adjusted = VerificationRunFinish {
            eligibility: VerificationEligibility::StaleFence,
            reusable: false,
            reason: Some("claim_fence_changed".to_owned()),
            ..finish.clone()
        };
        &fence_adjusted
    } else {
        finish
    };
    validate_finish(&running, finish)?;
    let artifact_refs_json = artifact_refs_text(&finish.artifact_refs)?;
    let bounds_json = json_text("bounds", finish.bounds.as_ref())?;
    let assumptions_json = json_text("assumptions", finish.assumptions.as_ref())?;
    let counterexamples_json = json_text("counterexamples", finish.counterexamples.as_ref())?;
    let changed = conn
        .execute(
            SQL_FINISH_RUN,
            params![
                finish.outcome.as_str(),
                finish.eligibility.as_str(),
                flag_value(finish.complete),
                flag_value(finish.scope_complete),
                flag_value(finish.reusable),
                finish.finished_at_ms.unix_millis(),
                finish.duration_ms,
                finish.post_fingerprint,
                finish.errors,
                finish.warnings,
                finish.notes,
                finish.policy_verdict.as_str(),
                finish.reason,
                finish
                    .artifact
                    .as_ref()
                    .map(|artifact| artifact.uri.as_str()),
                finish
                    .artifact
                    .as_ref()
                    .map(|artifact| artifact.sha256.as_str()),
                finish.artifact.as_ref().map(|artifact| artifact.bytes),
                artifact_refs_json,
                bounds_json,
                assumptions_json,
                counterexamples_json,
                finish.exit_code,
                finish.signal,
                run_id.to_blob().to_vec(),
            ],
        )
        .map_err(|error| super::conn::sql_failure(db_path, "finish a verification run", error))?;
    if changed != 1 {
        return Err(
            OlorError::invalid_transition("verification run was closed by another writer")
                .with_detail("reason", json!("verification_run_not_running"))
                .with_detail("verification_run_id", json!(run_id)),
        );
    }
    run_by_id_conn(conn, db_path, run_id)?
        .ok_or_else(|| OlorError::internal("finished verification run disappeared"))
}

// ---------------------------------------------------------------------------
// Public storage API
// ---------------------------------------------------------------------------

impl Database {
    /// Persist one already observed `finished` run, idempotently.
    ///
    /// The caller (later `verify import` / `verify assert`) supplies the typed
    /// request; its canonical bytes are the request identity, so a retry with
    /// the same key replays the original row and never inserts a second one.
    pub fn record_finished_verification_run(
        &mut self,
        request: &RecordVerificationRunRequest,
    ) -> Result<RecordVerificationRunOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        validate_actor(&actor.actor)?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let run = &request.run;
        validate_new_run(run)?;
        let bytes = canonical_bytes(
            &CanonicalRecordRun {
                operation: RECORD_RUN_OPERATION,
                actor: &actor,
                run,
            },
            "verification run record",
        )?;
        let mutation: Mutation<RecordVerificationRunOutcome> = self.mutate_idempotent(
            RECORD_RUN_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, _now| {
                super::repository_by_id(conn, db_path, run.repository_id)?
                    .ok_or_else(|| unknown_repository(run.repository_id))?;
                validate_run_binding(conn, db_path, run)?;
                let id = VerificationRunId::generate();
                insert_finished_run(conn, db_path, id, run)?;
                let record = run_by_id_conn(conn, db_path, id)?.ok_or_else(|| {
                    OlorError::internal("inserted verification run could not be read")
                })?;
                Ok(RecordVerificationRunOutcome {
                    run: record,
                    replayed: false,
                })
            },
        )?;
        let mut outcome = mutation.value;
        outcome.replayed = mutation.replayed;
        Ok(outcome)
    }

    /// Close one `running` row with its terminal facts.
    ///
    /// Conditional on `lifecycle = 'running'`: a finished, unknown or
    /// concurrently closed row is refused instead of overwritten, so a retry can
    /// never resurrect or retarget a run. Receipt-based callers use
    /// [`Self::finish_verification_run_with_receipt`].
    pub fn finish_verification_run(
        &mut self,
        run_id: VerificationRunId,
        finish: &VerificationRunFinish,
    ) -> Result<VerificationRunRecord, OlorError> {
        if !self.writable {
            return Err(OlorError::internal(
                "mutations require a read-write database handle",
            ));
        }
        let db_path = self.db_path.clone();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                super::conn::sql_failure(&db_path, "begin a verification run finish", error)
            })?;
        let record = finish_run_conn(&tx, &db_path, run_id, finish, None)?;
        tx.commit().map_err(|error| {
            super::conn::sql_failure(&db_path, "commit a verification run finish", error)
        })?;
        Ok(record)
    }

    /// Close one `running` row and finalize its provisional receipt in the same
    /// transaction.
    ///
    /// The receipt is verified by `key` + `operation` + `request_bytes` and its
    /// `response_json` is replaced with the finished payload. A crash between
    /// the provisional receipt and this call leaves the `running` payload, which
    /// a same-key retry reports without spawning.
    pub fn finish_verification_run_with_receipt(
        &mut self,
        run_id: VerificationRunId,
        finish: &VerificationRunFinish,
        receipt: &ProvisionalReceipt<'_>,
    ) -> Result<VerificationRunRecord, OlorError> {
        if !self.writable {
            return Err(OlorError::internal(
                "mutations require a read-write database handle",
            ));
        }
        let db_path = self.db_path.clone();
        let now_ms = Timestamp::now()?.unix_millis();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                super::conn::sql_failure(&db_path, "begin a verification run finish", error)
            })?;
        let record = finish_run_conn(&tx, &db_path, run_id, finish, Some(now_ms))?;
        let response = VerifyRunOutcome {
            verification_run: record.clone(),
            replayed: false,
        };
        let response_json = serde_json::to_vec(&response).map_err(|error| {
            OlorError::internal(format!(
                "verification run response could not be serialized: {error}"
            ))
        })?;
        super::finalize_provisional_receipt(
            &tx,
            &db_path,
            receipt.key,
            receipt.operation,
            receipt.request_bytes,
            &response_json,
        )?;
        tx.commit().map_err(|error| {
            super::conn::sql_failure(&db_path, "commit a verification run finish", error)
        })?;
        Ok(record)
    }

    /// Reserve one `running` run and its provisional receipt, idempotently.
    ///
    /// A same-key retry replays the stored payload (provisional or final) and
    /// never spawns. Everything that can fail cheaply (`definition_sha256`,
    /// digests, binding shape) is validated before the transaction; the live
    /// claim fence and snapshot binding are re-checked inside it.
    pub fn begin_verification_run(
        &mut self,
        request: &BeginVerificationRunRequest,
    ) -> Result<VerifyRunOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        validate_actor(&actor.actor)?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        validate_run_start(&request.start)?;
        let bytes = canonical_begin_run_bytes(&actor, &request.start)?;
        let start = request.start.clone();
        let mutation: Mutation<VerifyRunOutcome> = self.mutate_idempotent(
            RUN_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                super::repository_by_id(conn, db_path, start.repository_id)?
                    .ok_or_else(|| unknown_repository(start.repository_id))?;
                if let (Some(task_id), Some(revision)) =
                    (start.binding.task_id, start.binding.policy_snapshot_revision)
                {
                    let exists = conn
                        .query_row(
                            "SELECT 1 FROM task_policy_snapshots WHERE task_id = ?1 AND revision = ?2",
                            params![task_id.to_blob().to_vec(), revision],
                            |_| Ok(()),
                        )
                        .optional()
                        .map_err(|error| {
                            super::conn::sql_failure(
                                db_path,
                                "read a policy snapshot binding",
                                error,
                            )
                        })?
                        .is_some();
                    if !exists {
                        return Err(usage(
                            "policy_snapshot_revision",
                            "unknown_policy_snapshot",
                            "the bound policy snapshot does not exist for this task",
                        ));
                    }
                }
                let now_ms = now.unix_millis();
                if !claim_fence_live(conn, db_path, &start.binding, now_ms)? {
                    return Err(OlorError::invalid_transition(
                        "the supplied claim fence is not the live claim of this stage",
                    )
                    .with_detail("reason", json!("claim_fence_mismatch"))
                    .with_detail(
                        "stage_id",
                        json!(start.binding.stage_id.map(|id| id.to_string())),
                    ));
                }
                let id = VerificationRunId::generate();
                insert_running_run(conn, db_path, id, &start, now_ms)?;
                let record = run_by_id_conn(conn, db_path, id)?.ok_or_else(|| {
                    OlorError::internal("inserted running verification run could not be read")
                })?;
                Ok(VerifyRunOutcome {
                    verification_run: record,
                    replayed: false,
                })
            },
        )?;
        let mut outcome = mutation.value;
        outcome.replayed = mutation.replayed;
        if outcome.replayed {
            // The receipt may predate the pid stamp or the finalizer: report the
            // current row, not the snapshot frozen when the receipt was written.
            outcome.verification_run = self.verification_run_by_id(outcome.verification_run.id)?;
        }
        Ok(outcome)
    }

    /// Read-only receipt preflight of `verify run`.
    ///
    /// Runs before any fingerprint, binary resolution or version probe so a
    /// same-key retry neither hashes nor spawns. The write path repeats the
    /// lookup inside its transaction, so a concurrent reservation still wins.
    pub fn begin_verification_run_preflight(
        &self,
        request: &BeginVerificationRunRequest,
    ) -> Result<Option<VerifyRunOutcome>, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        validate_run_start(&request.start)?;
        let bytes = canonical_begin_run_bytes(&actor, &request.start)?;
        let Some(stored) = super::receipt(&self.conn, &self.db_path, key.as_str())? else {
            return Ok(None);
        };
        if stored.operation != RUN_OPERATION || stored.request_bytes != bytes {
            return Err(OlorError::idempotency_conflict(
                key.as_str(),
                &stored.operation,
                RUN_OPERATION,
            ));
        }
        let mut outcome: VerifyRunOutcome =
            serde_json::from_slice(&stored.response_json).map_err(|error| {
                OlorError::invalid_persisted_data(format!(
                    "stored verify run receipt cannot be decoded: {error}"
                ))
                .with_detail("reason", json!("undecodable_receipt"))
            })?;
        outcome.replayed = true;
        // A provisional receipt is written before the runner pid stamp and is
        // replaced by the finalizer, so decode the key for identity but always
        // report the current row. Read-only: no liveness decision is persisted.
        outcome.verification_run = self.verification_run_by_id(outcome.verification_run.id)?;
        Ok(Some(outcome))
    }

    /// Stamp `runner_pid` and `runner_start_token` on the running row.
    ///
    /// Guarded by `WHERE lifecycle = 'running'`: a row closed by a concurrent
    /// finalizer is reported instead of overwritten. A crash before this stamp
    /// leaves a fail-closed unknown-liveness run.
    pub fn stamp_verification_run_runner(
        &mut self,
        run_id: VerificationRunId,
        pid: i64,
        start_token: &str,
    ) -> Result<VerificationRunRecord, OlorError> {
        if !self.writable {
            return Err(OlorError::internal(
                "mutations require a read-write database handle",
            ));
        }
        let changed = self
            .conn
            .execute(
                "UPDATE verification_runs SET runner_pid = ?1, runner_start_token = ?2 \
                 WHERE id = ?3 AND lifecycle = 'running'",
                params![pid, start_token, run_id.to_blob().to_vec()],
            )
            .map_err(|error| {
                super::conn::sql_failure(&self.db_path, "stamp a verification runner", error)
            })?;
        if changed != 1 {
            return Err(OlorError::invalid_transition(
                "verification run is not running and cannot record its runner",
            )
            .with_detail("reason", json!("verification_run_not_running"))
            .with_detail("verification_run_id", json!(run_id)));
        }
        run_by_id_conn(&self.conn, &self.db_path, run_id)?
            .ok_or_else(|| OlorError::internal("stamped verification run disappeared"))
    }

    /// One run by id (`verify show`, `verify assert` inspection).
    pub fn verification_run_by_id(
        &self,
        run_id: VerificationRunId,
    ) -> Result<VerificationRunRecord, OlorError> {
        run_by_id_conn(&self.conn, &self.db_path, run_id)?.ok_or_else(|| unknown_run(run_id))
    }

    /// The latest run of one exact fence binding, by `(started_at_ms, id)`.
    ///
    /// Every field of [`VerificationRunQuery`] is matched exactly (`IS NULL`
    /// when absent), so an older pass of a different attempt/claim/generation
    /// can never be returned as the latest run of this context.
    pub fn latest_verification_run(
        &self,
        query: &VerificationRunQuery,
    ) -> Result<Option<VerificationRunRecord>, OlorError> {
        require_token("verifier_key", &query.verifier_key)?;
        let sql = format!(
            "SELECT {RUN_COLUMNS} FROM verification_runs \
             WHERE repository_id = ?1 AND verifier_key = ?2 AND worktree_id IS ?3 \
             AND task_id IS ?4 AND stage_id IS ?5 AND attempt_id IS ?6 AND claim_id IS ?7 \
             AND generation IS ?8 ORDER BY started_at_ms DESC, id DESC LIMIT 1"
        );
        let repository_id = query.repository_id.to_blob().to_vec();
        let worktree_id = query.worktree_id.map(|value| value.to_blob().to_vec());
        let task_id = query.task_id.map(|value| value.to_blob().to_vec());
        let stage_id = query.stage_id.map(|value| value.to_blob().to_vec());
        let attempt_id = query.attempt_id.map(|value| value.to_blob().to_vec());
        let claim_id = query.claim_id.map(|value| value.to_blob().to_vec());
        let generation = query.generation.map(Generation::to_db);
        query_optional(
            &self.conn,
            &self.db_path,
            &sql,
            &[
                &repository_id,
                &query.verifier_key,
                &worktree_id,
                &task_id,
                &stage_id,
                &attempt_id,
                &claim_id,
                &generation,
            ],
            run_record,
            "the latest verification run",
        )
    }

    /// One bounded page of runs, newest first.
    ///
    /// A page holds at most [`super::MAX_PAGE_LIMIT`] rows; the cursor is the
    /// shared scoped `ol2` cursor keyed on `(started_at_ms, id)`, so a listing
    /// never reshuffles when new rows arrive between pages (a new row simply
    /// lands before the first page).
    pub fn list_verification_runs(
        &self,
        filter: &ListVerificationRunsFilter,
    ) -> Result<VerificationRunList, OlorError> {
        let limit = super::validate_page_limit(filter.limit)?;
        let cursor = filter
            .cursor
            .as_deref()
            .map(|value| {
                super::decode_scoped_page_cursor(value, RUN_CURSOR_KIND, filter.repository_id, 24)
            })
            .transpose()?;
        self.read_snapshot(|db| {
            let mut clauses: Vec<String> = Vec::new();
            let mut bindings: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(repository_id) = filter.repository_id {
                bindings.push(rusqlite::types::Value::Blob(
                    repository_id.to_blob().to_vec(),
                ));
                clauses.push(format!("repository_id = ?{}", bindings.len()));
            }
            if let Some(verifier_key) = filter.verifier_key.as_deref() {
                bindings.push(rusqlite::types::Value::Text(verifier_key.to_owned()));
                clauses.push(format!("verifier_key = ?{}", bindings.len()));
            }
            if let Some(task_id) = filter.task_id {
                bindings.push(rusqlite::types::Value::Blob(task_id.to_blob().to_vec()));
                clauses.push(format!("task_id = ?{}", bindings.len()));
            }
            if let Some(stage_id) = filter.stage_id {
                bindings.push(rusqlite::types::Value::Blob(stage_id.to_blob().to_vec()));
                clauses.push(format!("stage_id = ?{}", bindings.len()));
            }
            if let Some(attempt_id) = filter.attempt_id {
                bindings.push(rusqlite::types::Value::Blob(attempt_id.to_blob().to_vec()));
                clauses.push(format!("attempt_id = ?{}", bindings.len()));
            }
            if let Some(lifecycle) = filter.lifecycle {
                bindings.push(rusqlite::types::Value::Text(lifecycle.as_str().to_owned()));
                clauses.push(format!("lifecycle = ?{}", bindings.len()));
            }
            if let Some(key) = &cursor {
                let (timestamp, id) = split_cursor_key(key)?;
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let time_index = bindings.len();
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let same_time_index = bindings.len();
                bindings.push(rusqlite::types::Value::Blob(id.to_vec()));
                let id_index = bindings.len();
                clauses.push(format!(
                    "(started_at_ms < ?{time_index} OR (started_at_ms = ?{same_time_index} \
                     AND id < ?{id_index}))"
                ));
            }
            bindings.push(rusqlite::types::Value::Integer(limit + 1));
            let limit_index = bindings.len();
            let where_clause = if clauses.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", clauses.join(" AND "))
            };
            let sql = format!(
                "SELECT {RUN_COLUMNS} FROM verification_runs{where_clause} \
                 ORDER BY started_at_ms DESC, id DESC LIMIT ?{limit_index}"
            );
            let mut statement = db.conn.prepare(&sql).map_err(|error| {
                super::conn::sql_failure(&db.db_path, "prepare a verification run list", error)
            })?;
            let mut rows = statement
                .query(rusqlite::params_from_iter(bindings))
                .map_err(|error| {
                    super::conn::sql_failure(&db.db_path, "read a verification run list", error)
                })?;
            let mut runs = Vec::new();
            while let Some(row) = rows.next().map_err(|error| {
                super::conn::sql_failure(&db.db_path, "read a verification run list", error)
            })? {
                runs.push(run_record(row)?);
            }
            drop(rows);
            drop(statement);
            let has_more = runs.len() > limit as usize;
            if has_more {
                runs.pop();
            }
            let next_cursor = if has_more {
                runs.last()
                    .map(|run| encode_run_cursor(filter.repository_id, run))
            } else {
                None
            };
            Ok(VerificationRunList {
                repository_id: filter.repository_id,
                runs,
                next_cursor,
                has_more,
                limit,
            })
        })
    }

    /// Append revision `MAX(revision) + 1` to one baseline history.
    ///
    /// Append-only: this path never updates or deletes a baseline. The binding
    /// between the named run and the baseline key is checked here (repository,
    /// verifier, definition and scope digests, finished lifecycle); the stricter
    /// seeding predicate (`complete`, `eligibility = valid`, `outcome = passed`,
    /// artifact verification) stays in `verify::baseline`, which owns policy.
    pub fn append_verification_baseline(
        &mut self,
        request: &AppendVerificationBaselineRequest,
    ) -> Result<AppendVerificationBaselineOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        validate_actor(&actor.actor)?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let reason = validate_reason(&request.reason)?;
        validate_baseline_key(&request.key)?;
        let bytes = canonical_bytes(
            &CanonicalAppendBaseline {
                operation: APPEND_BASELINE_OPERATION,
                actor: &actor,
                repository_id: request.key.repository_id,
                verifier_key: &request.key.verifier_key,
                definition_sha256: &request.key.definition_sha256,
                input_scope_digest: &request.key.input_scope_digest,
                run_id: request.run_id,
                reason: &reason,
            },
            "verification baseline append",
        )?;
        let mutation: Mutation<AppendVerificationBaselineOutcome> = self.mutate_idempotent(
            APPEND_BASELINE_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let baseline_key = &request.key;
                super::repository_by_id(conn, db_path, baseline_key.repository_id)?
                    .ok_or_else(|| unknown_repository(baseline_key.repository_id))?;
                let run = run_by_id_conn(conn, db_path, request.run_id)?
                    .ok_or_else(|| unknown_run(request.run_id))?;
                if run.repository_id != baseline_key.repository_id
                    || run.verifier_key != baseline_key.verifier_key
                    || run.definition_sha256 != baseline_key.definition_sha256
                    || run.input_scope_digest.as_deref()
                        != Some(baseline_key.input_scope_digest.as_str())
                {
                    return Err(OlorError::invalid_transition(
                        "the named run does not belong to this baseline history",
                    )
                    .with_detail("reason", json!("baseline_run_mismatch"))
                    .with_detail("verification_run_id", json!(request.run_id)));
                }
                if run.lifecycle != VerificationRunLifecycle::Finished {
                    return Err(OlorError::invalid_transition(
                        "a running verification run cannot seed a baseline",
                    )
                    .with_detail("reason", json!("baseline_run_running"))
                    .with_detail("verification_run_id", json!(request.run_id)));
                }
                let revision: i64 = conn
                    .query_row(
                        SQL_NEXT_BASELINE_REVISION,
                        params![
                            baseline_key.repository_id.to_blob().to_vec(),
                            baseline_key.verifier_key,
                            baseline_key.definition_sha256,
                            baseline_key.input_scope_digest,
                        ],
                        |row| row.get(0),
                    )
                    .map_err(|error| {
                        super::conn::sql_failure(db_path, "read the next baseline revision", error)
                    })?;
                let id = VerificationBaselineId::generate();
                conn.execute(
                    SQL_INSERT_BASELINE,
                    params![
                        id.to_blob().to_vec(),
                        baseline_key.repository_id.to_blob().to_vec(),
                        baseline_key.verifier_key,
                        baseline_key.definition_sha256,
                        baseline_key.input_scope_digest,
                        revision,
                        request.run_id.to_blob().to_vec(),
                        reason,
                        now.unix_millis(),
                        actor.actor,
                        actor.session,
                        actor.harness,
                    ],
                )
                .map_err(|error| {
                    super::conn::sql_failure(db_path, "insert a verification baseline", error)
                })?;
                let baseline = baseline_by_id_conn(conn, db_path, id)?.ok_or_else(|| {
                    OlorError::internal("inserted verification baseline could not be read")
                })?;
                Ok(AppendVerificationBaselineOutcome {
                    baseline,
                    replayed: false,
                })
            },
        )?;
        let mut outcome = mutation.value;
        outcome.replayed = mutation.replayed;
        Ok(outcome)
    }

    /// Latest baseline revision of one history (`baseline show`).
    pub fn latest_verification_baseline(
        &self,
        key: &VerificationBaselineKey,
    ) -> Result<Option<VerificationBaselineRecord>, OlorError> {
        validate_baseline_key(key)?;
        let sql = format!(
            "SELECT {BASELINE_COLUMNS} FROM verification_baselines \
             WHERE repository_id = ?1 AND verifier_key = ?2 AND definition_sha256 = ?3 \
             AND input_scope_digest = ?4 ORDER BY revision DESC LIMIT 1"
        );
        let repository_id = key.repository_id.to_blob().to_vec();
        query_optional(
            &self.conn,
            &self.db_path,
            &sql,
            &[
                &repository_id,
                &key.verifier_key,
                &key.definition_sha256,
                &key.input_scope_digest,
            ],
            baseline_record,
            "the latest verification baseline",
        )
    }

    /// One pinned baseline revision, as a task policy snapshot references it.
    pub fn verification_baseline_at(
        &self,
        key: &VerificationBaselineKey,
        revision: i64,
    ) -> Result<Option<VerificationBaselineRecord>, OlorError> {
        validate_baseline_key(key)?;
        if revision <= 0 {
            return Err(usage(
                "revision",
                "invalid_revision",
                "baseline revision must be a positive integer",
            ));
        }
        let sql = format!(
            "SELECT {BASELINE_COLUMNS} FROM verification_baselines \
             WHERE repository_id = ?1 AND verifier_key = ?2 AND definition_sha256 = ?3 \
             AND input_scope_digest = ?4 AND revision = ?5"
        );
        let repository_id = key.repository_id.to_blob().to_vec();
        query_optional(
            &self.conn,
            &self.db_path,
            &sql,
            &[
                &repository_id,
                &key.verifier_key,
                &key.definition_sha256,
                &key.input_scope_digest,
                &revision,
            ],
            baseline_record,
            "a verification baseline revision",
        )
    }

    /// Grant one waiver, idempotently.
    ///
    /// `expires_at_ms = None` stores the explicit permanent grant; an expiry
    /// must still be in the future when the grant commits. Nothing is deleted:
    /// the grant row is the history entry.
    pub fn grant_verification_waiver(
        &mut self,
        request: &GrantVerificationWaiverRequest,
    ) -> Result<GrantVerificationWaiverOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        validate_actor(&actor.actor)?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let reason = validate_reason(&request.reason)?;
        require_token("verifier_key", &request.verifier_key)?;
        require_token("scope_key", &request.scope_key)?;
        if let Some(identity) = request.diagnostic_identity.as_deref() {
            require_token("diagnostic_identity", identity)?;
        }
        validate_digest("config_rule_digest", &request.config_rule_digest)?;
        let bytes = canonical_bytes(
            &CanonicalGrantWaiver {
                operation: GRANT_WAIVER_OPERATION,
                actor: &actor,
                repository_id: request.repository_id,
                task_id: request.task_id,
                stage_id: request.stage_id,
                verifier_key: &request.verifier_key,
                scope_key: &request.scope_key,
                diagnostic_identity: &request.diagnostic_identity,
                config_rule_digest: &request.config_rule_digest,
                reason: &reason,
                expires_at_ms: request.expires_at_ms.map(Timestamp::unix_millis),
            },
            "waiver grant",
        )?;
        let mutation: Mutation<GrantVerificationWaiverOutcome> = self.mutate_idempotent(
            GRANT_WAIVER_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                super::repository_by_id(conn, db_path, request.repository_id)?
                    .ok_or_else(|| unknown_repository(request.repository_id))?;
                require_waiver_task_scope(
                    conn,
                    db_path,
                    request.repository_id,
                    request.task_id,
                    request.stage_id,
                )?;
                if let Some(expires_at_ms) = request.expires_at_ms
                    && expires_at_ms.unix_millis() <= now.unix_millis()
                {
                    return Err(usage(
                        "expires_at_ms",
                        "waiver_expiry_not_future",
                        "waiver expiry must be in the future",
                    ));
                }
                let id = VerificationWaiverId::generate();
                conn.execute(
                    SQL_INSERT_WAIVER,
                    params![
                        id.to_blob().to_vec(),
                        request.repository_id.to_blob().to_vec(),
                        request.task_id.to_blob().to_vec(),
                        request.stage_id.map(|value| value.to_blob().to_vec()),
                        request.verifier_key,
                        request.scope_key,
                        request.diagnostic_identity,
                        request.config_rule_digest,
                        reason,
                        actor.actor,
                        actor.session,
                        actor.harness,
                        now.unix_millis(),
                        request.expires_at_ms.map(Timestamp::unix_millis),
                        flag_value(request.expires_at_ms.is_none()),
                    ],
                )
                .map_err(|error| {
                    super::conn::sql_failure(db_path, "insert a verification waiver", error)
                })?;
                let waiver = waiver_by_id_conn(conn, db_path, id)?.ok_or_else(|| {
                    OlorError::internal("inserted verification waiver could not be read")
                })?;
                Ok(GrantVerificationWaiverOutcome {
                    waiver,
                    replayed: false,
                })
            },
        )?;
        let mut outcome = mutation.value;
        outcome.replayed = mutation.replayed;
        Ok(outcome)
    }

    /// Revoke one waiver, idempotently, preserving its grant history.
    ///
    /// A second revoke with a different key is refused (`invalid_transition`,
    /// `reason = waiver_already_revoked`); the same key replays the stored
    /// outcome without touching the row.
    pub fn revoke_verification_waiver(
        &mut self,
        request: &RevokeVerificationWaiverRequest,
    ) -> Result<RevokeVerificationWaiverOutcome, OlorError> {
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        validate_actor(&actor.actor)?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let reason = validate_reason(&request.reason)?;
        let bytes = canonical_bytes(
            &CanonicalRevokeWaiver {
                operation: REVOKE_WAIVER_OPERATION,
                actor: &actor,
                waiver_id: request.waiver_id,
                reason: &reason,
            },
            "waiver revoke",
        )?;
        let mutation: Mutation<RevokeVerificationWaiverOutcome> = self.mutate_idempotent(
            REVOKE_WAIVER_OPERATION,
            key.as_str(),
            &bytes,
            |conn, db_path, now| {
                let existing = waiver_by_id_conn(conn, db_path, request.waiver_id)?
                    .ok_or_else(|| unknown_waiver(request.waiver_id))?;
                if existing.revoked_at_ms.is_some() {
                    return Err(OlorError::invalid_transition(
                        "verification waiver is already revoked",
                    )
                    .with_detail("reason", json!("waiver_already_revoked"))
                    .with_detail("verification_waiver_id", json!(request.waiver_id)));
                }
                let changed = conn
                    .execute(
                        SQL_REVOKE_WAIVER,
                        params![
                            now.unix_millis(),
                            actor.actor,
                            actor.session,
                            actor.harness,
                            reason,
                            request.waiver_id.to_blob().to_vec(),
                        ],
                    )
                    .map_err(|error| {
                        super::conn::sql_failure(db_path, "revoke a verification waiver", error)
                    })?;
                if changed != 1 {
                    return Err(OlorError::invalid_transition(
                        "verification waiver was revoked by another writer",
                    )
                    .with_detail("reason", json!("waiver_already_revoked"))
                    .with_detail("verification_waiver_id", json!(request.waiver_id)));
                }
                let waiver = waiver_by_id_conn(conn, db_path, request.waiver_id)?
                    .ok_or_else(|| unknown_waiver(request.waiver_id))?;
                Ok(RevokeVerificationWaiverOutcome {
                    waiver,
                    replayed: false,
                })
            },
        )?;
        let mut outcome = mutation.value;
        outcome.replayed = mutation.replayed;
        Ok(outcome)
    }

    /// One bounded page of waivers, oldest first.
    ///
    /// `active_only` hides revoked rows but never drops the history: a revoked
    /// waiver is still listed without the flag, which is what keeps waiver
    /// disclosure honest.
    pub fn list_verification_waivers(
        &self,
        filter: &ListVerificationWaiversFilter,
    ) -> Result<VerificationWaiverList, OlorError> {
        let limit = super::validate_page_limit(filter.limit)?;
        let cursor = filter
            .cursor
            .as_deref()
            .map(|value| {
                super::decode_scoped_page_cursor(
                    value,
                    WAIVER_CURSOR_KIND,
                    filter.repository_id,
                    24,
                )
            })
            .transpose()?;
        self.read_snapshot(|db| {
            let mut clauses: Vec<String> = Vec::new();
            let mut bindings: Vec<rusqlite::types::Value> = Vec::new();
            if let Some(repository_id) = filter.repository_id {
                bindings.push(rusqlite::types::Value::Blob(
                    repository_id.to_blob().to_vec(),
                ));
                clauses.push(format!("repository_id = ?{}", bindings.len()));
            }
            if let Some(task_id) = filter.task_id {
                bindings.push(rusqlite::types::Value::Blob(task_id.to_blob().to_vec()));
                clauses.push(format!("task_id = ?{}", bindings.len()));
            }
            if let Some(stage_id) = filter.stage_id {
                bindings.push(rusqlite::types::Value::Blob(stage_id.to_blob().to_vec()));
                clauses.push(format!("stage_id = ?{}", bindings.len()));
            }
            if let Some(verifier_key) = filter.verifier_key.as_deref() {
                bindings.push(rusqlite::types::Value::Text(verifier_key.to_owned()));
                clauses.push(format!("verifier_key = ?{}", bindings.len()));
            }
            if filter.active_only {
                clauses.push("revoked_at_ms IS NULL".to_owned());
            }
            if let Some(key) = &cursor {
                let (timestamp, id) = split_cursor_key(key)?;
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let time_index = bindings.len();
                bindings.push(rusqlite::types::Value::Integer(timestamp));
                let same_time_index = bindings.len();
                bindings.push(rusqlite::types::Value::Blob(id.to_vec()));
                let id_index = bindings.len();
                clauses.push(format!(
                    "(created_at_ms > ?{time_index} OR (created_at_ms = ?{same_time_index} \
                     AND id > ?{id_index}))"
                ));
            }
            bindings.push(rusqlite::types::Value::Integer(limit + 1));
            let limit_index = bindings.len();
            let where_clause = if clauses.is_empty() {
                String::new()
            } else {
                format!(" WHERE {}", clauses.join(" AND "))
            };
            let sql = format!(
                "SELECT {WAIVER_COLUMNS} FROM verification_waivers{where_clause} \
                 ORDER BY created_at_ms, id LIMIT ?{limit_index}"
            );
            let mut statement = db.conn.prepare(&sql).map_err(|error| {
                super::conn::sql_failure(&db.db_path, "prepare a waiver list", error)
            })?;
            let mut rows = statement
                .query(rusqlite::params_from_iter(bindings))
                .map_err(|error| {
                    super::conn::sql_failure(&db.db_path, "read a waiver list", error)
                })?;
            let mut waivers = Vec::new();
            while let Some(row) = rows.next().map_err(|error| {
                super::conn::sql_failure(&db.db_path, "read a waiver list", error)
            })? {
                waivers.push(waiver_record(row)?);
            }
            drop(rows);
            drop(statement);
            let has_more = waivers.len() > limit as usize;
            if has_more {
                waivers.pop();
            }
            let next_cursor = if has_more {
                waivers
                    .last()
                    .map(|waiver| encode_waiver_cursor(filter.repository_id, waiver))
            } else {
                None
            };
            Ok(VerificationWaiverList {
                repository_id: filter.repository_id,
                waivers,
                next_cursor,
                has_more,
                limit,
            })
        })
    }
}

fn split_cursor_key(key: &[u8]) -> Result<(i64, [u8; 16]), OlorError> {
    let (timestamp, id) = key.split_at(8);
    let timestamp = i64::from_be_bytes(timestamp.try_into().map_err(|_| {
        OlorError::internal("pagination cursor timestamp has an unexpected length")
    })?);
    let id = id
        .try_into()
        .map_err(|_| OlorError::internal("pagination cursor id has an unexpected length"))?;
    Ok((timestamp, id))
}

fn encode_run_cursor(scope: Option<RepositoryId>, run: &VerificationRunRecord) -> String {
    let mut key = run.started_at_ms.unix_millis().to_be_bytes().to_vec();
    key.extend_from_slice(&run.id.to_blob());
    super::encode_scoped_page_cursor(RUN_CURSOR_KIND, scope, &key)
}

fn encode_waiver_cursor(scope: Option<RepositoryId>, waiver: &VerificationWaiverRecord) -> String {
    let mut key = waiver.created_at_ms.unix_millis().to_be_bytes().to_vec();
    key.extend_from_slice(&waiver.id.to_blob());
    super::encode_scoped_page_cursor(WAIVER_CURSOR_KIND, scope, &key)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;
    use crate::error::ErrorCode;

    fn scratch(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "olorin-verification-unit-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        path
    }

    fn database(label: &str) -> (PathBuf, Database) {
        let dir = scratch(label);
        let db = Database::open_read_write(&dir.join("olorin.sqlite3")).expect("write path opens");
        (dir, db)
    }

    fn repository_row(db: &Database) -> RepositoryId {
        let id = RepositoryId::generate();
        db.conn
            .execute(
                "INSERT INTO repositories (id, canonical_git_common_dir, created_at_ms, \
                 registered_by_actor, registered_by_session, registered_by_harness) \
                 VALUES (?1, ?2, 1, 'tester', NULL, NULL)",
                params![id.to_blob().to_vec(), format!("/tmp/{id}")],
            )
            .expect("repository row");
        id
    }

    fn task_row(db: &Database, repository_id: RepositoryId) -> TaskId {
        let work_item = crate::ids::WorkItemId::generate();
        db.conn
            .execute(
                "INSERT INTO work_items (id, title, description, version, created_at_ms, \
                 created_by_actor, created_by_session, created_by_harness) \
                 VALUES (?1, 'item', NULL, 1, 1, 'tester', NULL, NULL)",
                params![work_item.to_blob().to_vec()],
            )
            .expect("work item row");
        db.conn
            .execute(
                "INSERT INTO work_item_repositories (work_item_id, repository_id) \
                 VALUES (?1, ?2)",
                params![
                    work_item.to_blob().to_vec(),
                    repository_id.to_blob().to_vec()
                ],
            )
            .expect("work item repository row");
        let task = TaskId::generate();
        db.conn
            .execute(
                "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
                 default_approver_actor, version, created_at_ms, created_by_actor, \
                 created_by_session, created_by_harness) \
                 VALUES (?1, ?2, 'task', NULL, 'tester', NULL, 1, 1, 'tester', NULL, NULL)",
                params![task.to_blob().to_vec(), work_item.to_blob().to_vec()],
            )
            .expect("task row");
        task
    }

    fn actor() -> ActorMetadata {
        ActorMetadata::parse("tester", None, None).expect("actor")
    }

    fn key(value: &str) -> IdempotencyKey {
        IdempotencyKey::parse(value).expect("idempotency key")
    }

    fn digest(byte: char) -> String {
        byte.to_string().repeat(64)
    }

    fn finished_run(
        repository_id: RepositoryId,
        verifier_key: &str,
        started_at_ms: i64,
    ) -> NewVerificationRun {
        let digest = digest('a');
        NewVerificationRun {
            repository_id,
            worktree_id: None,
            verifier_key: verifier_key.to_owned(),
            verifier_revision: Version::INITIAL,
            definition_sha256: digest.clone(),
            tool_version: None,
            adapter_version: "adapter-v1".to_owned(),
            binding: VerificationRunBinding::default(),
            provenance: VerificationProvenance::ImportedReport,
            freshness_mode: VerificationFreshnessMode::PointInTimeImport,
            verification_class: VerificationClass::Command,
            exploration_complete: None,
            outcome: VerificationOutcome::Passed,
            eligibility: VerificationEligibility::Valid,
            complete: true,
            scope_declared: true,
            scope_complete: true,
            reusable: true,
            started_at_ms: Timestamp::from_unix_millis(started_at_ms),
            finished_at_ms: Timestamp::from_unix_millis(started_at_ms + 10),
            duration_ms: 10,
            pre_fingerprint: Some(digest.clone()),
            post_fingerprint: Some(digest.clone()),
            input_scope_digest: Some(digest.clone()),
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
            exit_code: Some(0),
            signal: None,
        }
    }

    fn record_request(value: &str, run: NewVerificationRun) -> RecordVerificationRunRequest {
        RecordVerificationRunRequest {
            idempotency_key: key(value),
            actor: actor(),
            run,
        }
    }

    fn baseline_key(repository_id: RepositoryId) -> VerificationBaselineKey {
        VerificationBaselineKey {
            repository_id,
            verifier_key: "lint".to_owned(),
            definition_sha256: digest('a'),
            input_scope_digest: digest('a'),
        }
    }

    fn baseline_request(
        value: &str,
        key: VerificationBaselineKey,
        run_id: VerificationRunId,
    ) -> AppendVerificationBaselineRequest {
        AppendVerificationBaselineRequest {
            idempotency_key: key_str(value),
            actor: actor(),
            key,
            run_id,
            reason: "grandfather legacy findings".to_owned(),
        }
    }

    fn key_str(value: &str) -> IdempotencyKey {
        IdempotencyKey::parse(value).expect("idempotency key")
    }

    fn running_row(db: &Database, repository_id: RepositoryId) -> VerificationRunId {
        let id = VerificationRunId::generate();
        let digest = digest('a');
        db.conn
            .execute(
                "INSERT INTO verification_runs (id, repository_id, verifier_key, \
                 verifier_revision, definition_sha256, adapter_version, provenance, \
                 freshness_mode, verification_class, lifecycle, started_at_ms, \
                 pre_fingerprint, input_scope_digest, scope_declared, complete) \
                 VALUES (?1, ?2, 'cargo-test', 1, ?3, 'adapter-v1', 'observed_by_olor', \
                 'pre_post_hash', 'command', 'running', 1000, ?3, ?3, 1, 0)",
                params![
                    id.to_blob().to_vec(),
                    repository_id.to_blob().to_vec(),
                    digest
                ],
            )
            .expect("running row");
        id
    }

    fn finish_for(post_fingerprint: String) -> VerificationRunFinish {
        VerificationRunFinish {
            outcome: VerificationOutcome::Passed,
            eligibility: VerificationEligibility::Valid,
            complete: true,
            scope_complete: true,
            reusable: true,
            finished_at_ms: Timestamp::from_unix_millis(2_000),
            duration_ms: 1_000,
            post_fingerprint: Some(post_fingerprint),
            errors: 0,
            warnings: 0,
            notes: 0,
            policy_verdict: PolicyVerdict::NotEvaluated,
            reason: None,
            artifact: None,
            artifact_refs: Vec::new(),
            bounds: None,
            assumptions: None,
            counterexamples: None,
            exit_code: Some(0),
            signal: None,
        }
    }

    #[test]
    fn finished_run_insert_replays_and_roundtrips_every_field() {
        let (dir, mut db) = database("run-insert");
        let repository = repository_row(&db);
        let mut run = finished_run(repository, "cargo-test", 1_000);
        run.tool_version = Some("cargo 1.100.0".to_owned());
        run.artifact = Some(VerificationArtifactRef {
            uri: format!("artifact://sha256/{}", digest('c')),
            sha256: digest('c'),
            bytes: 4_096,
        });
        run.artifact_refs = vec![VerificationArtifactRef {
            uri: format!("artifact://sha256/{}", digest('d')),
            sha256: digest('d'),
            bytes: 128,
        }];
        run.bounds = Some(serde_json::json!({"max_depth": 12}));
        run.assumptions = Some(serde_json::json!(["closed world"]));
        run.counterexamples = Some(serde_json::json!([]));
        run.exit_code = Some(1);
        let request = record_request("run-1", run);
        let first = db
            .record_finished_verification_run(&request)
            .expect("record a finished run");
        assert!(!first.replayed);
        assert_eq!(first.run.lifecycle, VerificationRunLifecycle::Finished);
        assert_eq!(first.run.outcome, Some(VerificationOutcome::Passed));
        assert_eq!(first.run.eligibility, Some(VerificationEligibility::Valid));
        assert_eq!(first.run.binding, VerificationRunBinding::default());
        assert!(first.run.artifact.is_some());
        assert_eq!(first.run.artifact_refs.len(), 1);
        assert_eq!(first.run.bounds, Some(serde_json::json!({"max_depth": 12})));

        let replay = db
            .record_finished_verification_run(&request)
            .expect("replay the same request");
        assert!(replay.replayed);
        assert_eq!(replay.run.id, first.run.id);

        let mut changed = request.clone();
        changed.run.verifier_key = "other".to_owned();
        let error = db
            .record_finished_verification_run(&changed)
            .expect_err("same key with different request bytes must conflict");
        assert_eq!(error.code(), ErrorCode::Conflict);

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM verification_runs", [], |row| {
                row.get(0)
            })
            .expect("row count");
        assert_eq!(count, 1, "a replay must not insert a second row");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_refuse_an_unregistered_repository() {
        let (dir, mut db) = database("unknown-repo");
        let error = db
            .record_finished_verification_run(&record_request(
                "run-unknown",
                finished_run(RepositoryId::generate(), "lint", 1_000),
            ))
            .expect_err("an unregistered repository is refused");
        assert_eq!(error.code(), ErrorCode::NotFound);
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM verification_runs", [], |row| {
                row.get(0)
            })
            .expect("row count");
        assert_eq!(count, 0, "a refused write leaves no row behind");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn incoherent_finished_states_are_refused_before_the_write() {
        let (dir, mut db) = database("run-state");
        let repository = repository_row(&db);
        let mut run = finished_run(repository, "lint", 1_000);
        run.complete = false;
        let error = db
            .record_finished_verification_run(&record_request("run-incoherent", run))
            .expect_err("valid eligibility needs complete=1");
        assert_eq!(error.code(), ErrorCode::Usage);

        let mut run = finished_run(repository, "lint", 1_000);
        run.post_fingerprint = Some(digest('b'));
        let error = db
            .record_finished_verification_run(&record_request("run-fresh", run))
            .expect_err("valid eligibility needs pre == post");
        assert_eq!(error.code(), ErrorCode::Usage);

        let mut run = finished_run(repository, "lint", 1_000);
        run.reusable = true;
        run.scope_declared = false;
        let error = db
            .record_finished_verification_run(&record_request("run-reuse", run))
            .expect_err("reusable needs a declared scope");
        assert_eq!(error.code(), ErrorCode::Usage);

        let mut run = finished_run(repository, "lint", 1_000);
        run.definition_sha256 = "not-a-digest".to_owned();
        let error = db
            .record_finished_verification_run(&record_request("run-digest", run))
            .expect_err("a malformed digest is a usage error");
        assert_eq!(error.code(), ErrorCode::Usage);

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM verification_runs", [], |row| {
                row.get(0)
            })
            .expect("row count");
        assert_eq!(count, 0, "no refused request writes a row");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn persisted_revision_decoders_reject_zero_and_negative_values() {
        let conn = Connection::open_in_memory().expect("in-memory connection");
        let decoded = conn
            .query_row("SELECT 0 AS revision", [], |row| {
                Ok(positive_integer(row, BASELINES_TABLE, "revision"))
            })
            .expect("integer row");
        assert_eq!(
            decoded.expect_err("zero is corrupt").code(),
            ErrorCode::InvalidPersistedData
        );

        let decoded = conn
            .query_row("SELECT -1 AS revision", [], |row| {
                Ok(optional_positive_integer(row, RUNS_TABLE, "revision"))
            })
            .expect("integer row");
        assert_eq!(
            decoded
                .expect_err("negative optional revision is corrupt")
                .code(),
            ErrorCode::InvalidPersistedData
        );
    }

    #[test]
    fn malformed_persisted_values_are_invalid_persisted_data() {
        let (dir, mut db) = database("corrupt");
        let repository = repository_row(&db);
        let recorded = db
            .record_finished_verification_run(&record_request(
                "corrupt-1",
                finished_run(repository, "lint", 1_000),
            ))
            .expect("record");
        let id = recorded.run.id.to_blob().to_vec();
        // The v7 CHECK constraints make these rows unreachable through SQL; the
        // decoder must still fail closed instead of panicking or repairing.
        db.conn
            .execute_batch("PRAGMA ignore_check_constraints = ON")
            .expect("debug pragma");

        db.conn
            .execute(
                "UPDATE verification_runs SET eligibility = 'waived' WHERE id = ?1",
                params![id.clone()],
            )
            .expect("corrupt the eligibility member");
        let error = db.verification_run_by_id(recorded.run.id);
        assert_eq!(
            error.expect_err("unknown enum member").code(),
            ErrorCode::InvalidPersistedData
        );

        db.conn
            .execute(
                "UPDATE verification_runs SET eligibility = 'valid', \
                 artifact_refs_json = '{\"not\":\"an array\"}' WHERE id = ?1",
                params![id.clone()],
            )
            .expect("corrupt the artifact pointer array");
        let error = db.verification_run_by_id(recorded.run.id);
        assert_eq!(
            error.expect_err("malformed json").code(),
            ErrorCode::InvalidPersistedData
        );

        db.conn
            .execute(
                "UPDATE verification_runs SET artifact_refs_json = NULL, stage_id = x'0102' \
                 WHERE id = ?1",
                params![id.clone()],
            )
            .expect("corrupt the stage id blob");
        let error = db.verification_run_by_id(recorded.run.id);
        assert_eq!(
            error.expect_err("malformed id blob").code(),
            ErrorCode::InvalidPersistedData
        );

        db.conn
            .execute(
                "UPDATE verification_runs SET stage_id = NULL, complete = 2 WHERE id = ?1",
                params![id],
            )
            .expect("corrupt the complete flag");
        let error = db.verification_run_by_id(recorded.run.id);
        assert_eq!(
            error.expect_err("non-boolean flag").code(),
            ErrorCode::InvalidPersistedData
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn fence_death_after_the_cli_precheck_finishes_the_row_as_stale_fence() {
        use crate::ids::{AttemptId, ClaimId, StageId, TaskId};

        let (dir, mut db) = database("fence-race");
        let repository = repository_row(&db);
        let task_id = TaskId::generate();
        let stage_id = StageId::generate();
        let attempt_id = AttemptId::generate();
        let claim_id = ClaimId::generate();
        let id = VerificationRunId::generate();
        // The CLI pre-check saw a live fence; it dies before finish_run_conn's
        // transaction. Dangling binding ids deliberately make claim_fence_live
        // false; FK checks are disabled because no matching claim row is needed
        // for the finish predicate under test.
        db.conn
            .execute_batch("PRAGMA foreign_keys = OFF")
            .expect("disable fk checks for the dangling fence fixture");
        db.conn
            .execute(
                "INSERT INTO verification_runs (id, repository_id, verifier_key, \
                 verifier_revision, definition_sha256, adapter_version, provenance, \
                 freshness_mode, verification_class, lifecycle, started_at_ms, \
                 pre_fingerprint, input_scope_digest, scope_declared, complete, \
                 task_id, stage_id, attempt_id, claim_id, generation) \
                 VALUES (?1, ?2, 'cargo-test', 1, ?3, 'adapter-v1', 'observed_by_olor', \
                 'pre_post_hash', 'command', 'running', 1000, ?3, ?3, 1, 0, \
                 ?4, ?5, ?6, ?7, 2)",
                params![
                    id.to_blob().to_vec(),
                    repository.to_blob().to_vec(),
                    digest('a'),
                    task_id.to_blob().to_vec(),
                    stage_id.to_blob().to_vec(),
                    attempt_id.to_blob().to_vec(),
                    claim_id.to_blob().to_vec()
                ],
            )
            .expect("running claim-bound row");

        let tx = db
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .expect("finish tx");
        let record = finish_run_conn(&tx, &db.db_path, id, &finish_for(digest('a')), Some(2_000))
            .expect("the in-tx fence race finishes as stale_fence");
        tx.commit().expect("commit stale finish");
        assert_eq!(record.lifecycle, VerificationRunLifecycle::Finished);
        assert_eq!(
            record.eligibility,
            Some(VerificationEligibility::StaleFence)
        );
        assert_eq!(record.reason.as_deref(), Some("claim_fence_changed"));
        assert!(!record.reusable);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finishing_is_conditional_on_a_running_row() {
        let (dir, mut db) = database("finish");
        let repository = repository_row(&db);
        let id = running_row(&db, repository);

        let mut stale = finish_for(digest('b'));
        stale.duration_ms = -1;
        assert_eq!(
            db.finish_verification_run(id, &stale)
                .expect_err("a negative duration is refused")
                .code(),
            ErrorCode::Usage
        );

        let record = db
            .finish_verification_run(id, &finish_for(digest('a')))
            .expect("finish the running row");
        assert_eq!(record.lifecycle, VerificationRunLifecycle::Finished);
        assert_eq!(record.outcome, Some(VerificationOutcome::Passed));
        assert_eq!(record.eligibility, Some(VerificationEligibility::Valid));
        assert_eq!(record.started_at_ms.unix_millis(), 1_000);
        assert_eq!(record.duration_ms, Some(1_000));
        assert!(record.reusable, "the running row declared its scope");
        assert_eq!(
            record.pre_fingerprint.as_deref(),
            Some(digest('a').as_str())
        );

        let error = db
            .finish_verification_run(id, &finish_for(digest('a')))
            .expect_err("a finished row cannot be finished again");
        assert_eq!(error.code(), ErrorCode::InvalidTransition);
        assert_eq!(
            db.finish_verification_run(VerificationRunId::generate(), &finish_for(digest('a')))
                .expect_err("an unknown run is not found")
                .code(),
            ErrorCode::NotFound
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn baselines_append_never_rewrite_and_expose_latest_and_pinned_revision() {
        let (dir, mut db) = database("baseline");
        let repository = repository_row(&db);
        let first_run = db
            .record_finished_verification_run(&record_request(
                "run-a",
                finished_run(repository, "lint", 1_000),
            ))
            .expect("run a");
        let second_run = db
            .record_finished_verification_run(&record_request(
                "run-b",
                finished_run(repository, "lint", 2_000),
            ))
            .expect("run b");
        let key = baseline_key(repository);

        let first = db
            .append_verification_baseline(&baseline_request(
                "base-1",
                key.clone(),
                first_run.run.id,
            ))
            .expect("append revision 1");
        assert_eq!(first.baseline.revision, 1);
        assert!(!first.replayed);
        let second = db
            .append_verification_baseline(&baseline_request(
                "base-2",
                key.clone(),
                second_run.run.id,
            ))
            .expect("append revision 2");
        assert_eq!(second.baseline.revision, 2);

        let latest = db
            .latest_verification_baseline(&key)
            .expect("latest baseline")
            .expect("a baseline exists");
        assert_eq!(latest.revision, 2);
        assert_eq!(latest.run_id, second_run.run.id);
        let pinned = db
            .verification_baseline_at(&key, 1)
            .expect("pinned revision")
            .expect("revision 1 exists");
        assert_eq!(pinned.run_id, first_run.run.id);
        assert!(
            db.verification_baseline_at(&key, 3)
                .expect("missing")
                .is_none()
        );

        let replay = db
            .append_verification_baseline(&baseline_request(
                "base-1",
                key.clone(),
                first_run.run.id,
            ))
            .expect("replay the first append");
        assert!(replay.replayed);
        assert_eq!(replay.baseline.revision, 1);
        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM verification_baselines", [], |row| {
                row.get(0)
            })
            .expect("baseline count");
        assert_eq!(count, 2, "a replay must not append a third revision");

        let mut wrong = key.clone();
        wrong.verifier_key = "other".to_owned();
        assert_eq!(
            db.append_verification_baseline(&baseline_request("base-3", wrong, second_run.run.id,))
                .expect_err("the run does not belong to this history")
                .code(),
            ErrorCode::InvalidTransition
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn waiver_grants_require_the_task_and_stage_to_match_the_repository_scope() {
        let (dir, mut db) = database("waiver-scope");
        let repository = repository_row(&db);
        let other_repository = repository_row(&db);
        let task = task_row(&db, repository);
        let base = GrantVerificationWaiverRequest {
            idempotency_key: key("waive-scope-repo"),
            actor: actor(),
            repository_id: other_repository,
            task_id: task,
            stage_id: None,
            verifier_key: "lint".to_owned(),
            scope_key: "src/**".to_owned(),
            diagnostic_identity: None,
            config_rule_digest: digest('b'),
            reason: "approved exception".to_owned(),
            expires_at_ms: None,
        };
        assert_eq!(
            db.grant_verification_waiver(&base)
                .expect_err("a task cannot be waived under another repository")
                .code(),
            ErrorCode::InvalidTransition
        );

        let mut wrong_stage = base.clone();
        wrong_stage.idempotency_key = key("waive-scope-stage");
        wrong_stage.repository_id = repository;
        wrong_stage.stage_id = Some(StageId::generate());
        assert_eq!(
            db.grant_verification_waiver(&wrong_stage)
                .expect_err("a stage must belong to the task")
                .code(),
            ErrorCode::InvalidTransition
        );

        let mut unknown_task = base;
        unknown_task.idempotency_key = key("waive-scope-task");
        unknown_task.repository_id = repository;
        unknown_task.task_id = TaskId::generate();
        assert_eq!(
            db.grant_verification_waiver(&unknown_task)
                .expect_err("an unknown task cannot receive a waiver")
                .code(),
            ErrorCode::NotFound
        );

        let count: i64 = db
            .conn
            .query_row("SELECT COUNT(*) FROM verification_waivers", [], |row| {
                row.get(0)
            })
            .expect("waiver count");
        assert_eq!(count, 0, "refused grants write no waiver rows");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn waivers_keep_grant_revoke_history_and_refuse_revoking_twice() {
        let (dir, mut db) = database("waiver");
        let repository = repository_row(&db);
        let task = task_row(&db, repository);
        let grant = GrantVerificationWaiverRequest {
            idempotency_key: key("waive-1"),
            actor: actor(),
            repository_id: repository,
            task_id: task,
            stage_id: None,
            verifier_key: "lint".to_owned(),
            scope_key: "src/**".to_owned(),
            diagnostic_identity: Some("rule:abc".to_owned()),
            config_rule_digest: digest('b'),
            reason: "known legacy warning".to_owned(),
            expires_at_ms: Some(Timestamp::from_unix_millis(
                Timestamp::now().expect("now").unix_millis() + 60_000,
            )),
        };
        let granted = db.grant_verification_waiver(&grant).expect("grant");
        assert!(!granted.replayed);
        assert!(!granted.waiver.permanent);
        assert!(granted.waiver.revoked_at_ms.is_none());
        assert_eq!(granted.waiver.granted_by, actor());

        let replay = db.grant_verification_waiver(&grant).expect("grant replay");
        assert!(replay.replayed);
        assert_eq!(replay.waiver.id, granted.waiver.id);

        let active = ListVerificationWaiversFilter {
            repository_id: Some(repository),
            active_only: true,
            ..Default::default()
        };
        assert_eq!(
            db.list_verification_waivers(&active)
                .expect("active waivers")
                .waivers
                .len(),
            1
        );

        let revoke = RevokeVerificationWaiverRequest {
            idempotency_key: key("waive-revoke"),
            actor: actor(),
            waiver_id: granted.waiver.id,
            reason: "fixed upstream".to_owned(),
        };
        let revoked = db.revoke_verification_waiver(&revoke).expect("revoke");
        assert!(revoked.waiver.revoked_at_ms.is_some());
        assert_eq!(
            revoked.waiver.revoke_reason.as_deref(),
            Some("fixed upstream")
        );
        let replay = db
            .revoke_verification_waiver(&revoke)
            .expect("revoke replay");
        assert!(replay.replayed);
        assert_eq!(replay.waiver.revoked_at_ms, revoked.waiver.revoked_at_ms);

        assert!(
            db.list_verification_waivers(&active)
                .expect("active waivers")
                .waivers
                .is_empty(),
            "a revoked waiver is not active"
        );
        let all = ListVerificationWaiversFilter {
            repository_id: Some(repository),
            ..Default::default()
        };
        assert_eq!(
            db.list_verification_waivers(&all)
                .expect("all waivers")
                .waivers
                .len(),
            1,
            "revocation preserves the grant history"
        );

        let second = RevokeVerificationWaiverRequest {
            idempotency_key: key("waive-revoke-2"),
            actor: actor(),
            waiver_id: granted.waiver.id,
            reason: "again".to_owned(),
        };
        assert_eq!(
            db.revoke_verification_waiver(&second)
                .expect_err("a revoked waiver cannot be revoked again")
                .code(),
            ErrorCode::InvalidTransition
        );

        let expired = GrantVerificationWaiverRequest {
            idempotency_key: key("waive-past"),
            expires_at_ms: Some(Timestamp::from_unix_millis(1)),
            ..grant.clone()
        };
        assert_eq!(
            db.grant_verification_waiver(&expired)
                .expect_err("an expiry in the past is refused")
                .code(),
            ErrorCode::Usage
        );

        let permanent = GrantVerificationWaiverRequest {
            idempotency_key: key("waive-permanent"),
            expires_at_ms: None,
            ..grant
        };
        let permanent = db
            .grant_verification_waiver(&permanent)
            .expect("permanent grant");
        assert!(permanent.waiver.permanent);
        assert!(permanent.waiver.expires_at_ms.is_none());

        let all = ListVerificationWaiversFilter {
            repository_id: Some(repository),
            limit: 1,
            ..Default::default()
        };
        let first_page = db.list_verification_waivers(&all).expect("first page");
        assert_eq!(first_page.waivers.len(), 1);
        assert!(first_page.has_more);
        let cursor = first_page.next_cursor.expect("a second page exists");
        let second_page = db
            .list_verification_waivers(&ListVerificationWaiversFilter {
                repository_id: Some(repository),
                limit: 1,
                cursor: Some(cursor),
                ..Default::default()
            })
            .expect("second page");
        assert_eq!(second_page.waivers.len(), 1);
        assert_ne!(second_page.waivers[0].id, first_page.waivers[0].id);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn run_listing_is_bounded_ordered_and_cursor_scoped() {
        let (dir, mut db) = database("run-list");
        let repository = repository_row(&db);
        for (index, started_at_ms) in [1_000_i64, 2_000, 3_000].into_iter().enumerate() {
            db.record_finished_verification_run(&record_request(
                &format!("list-{index}"),
                finished_run(repository, "lint", started_at_ms),
            ))
            .expect("record a run");
        }

        let first_page = db
            .list_verification_runs(&ListVerificationRunsFilter {
                repository_id: Some(repository),
                limit: 2,
                ..Default::default()
            })
            .expect("first page");
        assert_eq!(first_page.runs.len(), 2);
        assert_eq!(first_page.runs[0].started_at_ms.unix_millis(), 3_000);
        assert_eq!(first_page.runs[1].started_at_ms.unix_millis(), 2_000);
        assert!(first_page.has_more);
        let cursor = first_page.next_cursor.expect("a second page exists");

        let second_page = db
            .list_verification_runs(&ListVerificationRunsFilter {
                repository_id: Some(repository),
                limit: 2,
                cursor: Some(cursor),
                ..Default::default()
            })
            .expect("second page");
        assert_eq!(second_page.runs.len(), 1);
        assert_eq!(second_page.runs[0].started_at_ms.unix_millis(), 1_000);
        assert!(!second_page.has_more);
        assert!(second_page.next_cursor.is_none());

        let foreign =
            crate::storage::encode_scoped_page_cursor(b'f', Some(repository), &[0_u8; 24]);
        assert_eq!(
            db.list_verification_runs(&ListVerificationRunsFilter {
                repository_id: Some(repository),
                limit: 2,
                cursor: Some(foreign),
                ..Default::default()
            })
            .expect_err("a cursor of another list family is refused")
            .code(),
            ErrorCode::Usage
        );

        let latest = db
            .latest_verification_run(&VerificationRunQuery {
                repository_id: repository,
                verifier_key: "lint".to_owned(),
                worktree_id: None,
                task_id: None,
                stage_id: None,
                attempt_id: None,
                claim_id: None,
                generation: None,
            })
            .expect("latest run")
            .expect("a run exists");
        assert_eq!(latest.started_at_ms.unix_millis(), 3_000);

        let task = task_row(&db, repository);
        assert!(
            db.latest_verification_run(&VerificationRunQuery {
                repository_id: repository,
                verifier_key: "lint".to_owned(),
                worktree_id: None,
                task_id: Some(task),
                stage_id: None,
                attempt_id: None,
                claim_id: None,
                generation: None,
            })
            .expect("bound latest run")
            .is_none(),
            "an absent binding is matched exactly (IS NULL), never as a wildcard"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
