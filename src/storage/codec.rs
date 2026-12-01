//! Persisted-value decoding and canonical request bytes.
//!
//! Decoding is strict. The v1 tables are `STRICT` and carry `CHECK`
//! constraints, but those are a second line of defence: every value is
//! validated again in Rust and a row that violates the domain contract becomes
//! `invalid_persisted_data`, never a panic and never a silently repaired value.

use std::path::Path;

use rusqlite::Row;
use serde::Serialize;
use serde_json::json;

use crate::error::OlorError;
use crate::ids::{
    AttemptId, ClaimId, EvidenceId, ExternalRefId, FindingId, RepositoryId, StageId, TaskId,
    WorkItemId, WorktreeId,
};
use crate::models::{
    ActorMetadata, AttemptInterruptionReason, AttemptLifecycle, AttemptRecord, AttemptSubmission,
    BlockerClass, BlockerRecord, ClaimEndReason, ClaimRecord, DeferralRecord, EvidenceArtifact,
    EvidenceRecord, EvidenceTarget, ExternalRefRecord, ExternalRefTarget, FindingDisposition,
    FindingOrigin, FindingRecord, GitLocation, PhysicalGitContext, RepositoryRecord, ReviewState,
    StageDefinitionSnapshot, StageDependency, StageRecord, TaskRecord, TaskStatus, WorkItemRecord,
    WorktreeBindingRecord, WorktreeRecord,
};
use crate::time::{LeaseDuration, Timestamp};
use crate::version::{Generation, Version};

/// Canonical identity of the registration target.
///
/// Absent on purpose: `input_path` (nested paths of one checkout are the same
/// target), HEAD, branch and remotes (they change without the caller asking, so
/// a retry after a commit or a remote edit must still replay the original
/// outcome). Present: the location kind, and the local Git storage identity.
pub(crate) struct Target<'a> {
    pub(crate) kind: &'static str,
    pub(crate) worktree_root: Option<&'a str>,
    pub(crate) git_dir: &'a str,
    pub(crate) git_common_dir: &'a str,
    pub(crate) linked: bool,
    pub(crate) branch: Option<&'a str>,
    pub(crate) head_commit: Option<&'a str>,
}

impl<'a> Target<'a> {
    pub(crate) fn from_context(context: &'a PhysicalGitContext) -> Result<Self, OlorError> {
        match &context.location {
            GitLocation::Worktree {
                root,
                git_dir,
                git_common_dir,
                linked,
                branch,
                head_commit,
            } => {
                identity_path(root, "git worktree root")?;
                identity_path(git_dir, "git dir")?;
                identity_path(git_common_dir, "git common dir")?;
                Ok(Self {
                    kind: "worktree",
                    worktree_root: Some(root),
                    git_dir,
                    git_common_dir,
                    linked: *linked,
                    branch: branch.as_deref(),
                    head_commit: head_commit.as_deref(),
                })
            }
            GitLocation::Bare {
                git_dir,
                head_commit,
            } => {
                identity_path(git_dir, "git dir")?;
                Ok(Self {
                    kind: "bare",
                    worktree_root: None,
                    git_dir,
                    git_common_dir: git_dir,
                    linked: false,
                    branch: None,
                    head_commit: head_commit.as_deref(),
                })
            }
            GitLocation::NotGit => Err(OlorError::usage(
                "path is not a git repository; register an existing checkout or bare repository",
            )),
        }
    }
}

fn identity_path(value: &str, field: &str) -> Result<(), OlorError> {
    if value.is_empty() {
        return Err(OlorError::usage(format!("{field} must not be empty")));
    }
    if !Path::new(value).is_absolute() {
        return Err(OlorError::usage(format!(
            "{field} must be an absolute canonical path, found `{value}`"
        )));
    }
    Ok(())
}

/// The canonical fingerprint compared on idempotency replay.
///
/// Field order is fixed and no field is skipped, so two equivalent requests
/// serialize to identical bytes and `serde_json`'s ordered object map keeps that
/// stable. Remotes are excluded by the integration freeze, and the operation is
/// compared standalone as well.
#[derive(Serialize)]
struct CanonicalRegisterRequest<'a> {
    operation: &'a str,
    actor: &'a ActorMetadata,
    context: CanonicalContext<'a>,
}

#[derive(Serialize)]
struct CanonicalContext<'a> {
    kind: &'a str,
    worktree_root: Option<&'a str>,
    git_dir: &'a str,
    git_common_dir: &'a str,
}

pub(crate) fn canonical_request_bytes(
    operation: &str,
    actor: &ActorMetadata,
    target: &Target<'_>,
) -> Result<Vec<u8>, OlorError> {
    let canonical = CanonicalRegisterRequest {
        operation,
        actor,
        context: CanonicalContext {
            kind: target.kind,
            worktree_root: target.worktree_root,
            git_dir: target.git_dir,
            git_common_dir: target.git_common_dir,
        },
    };
    serde_json::to_vec(&canonical).map_err(|error| {
        OlorError::internal(format!(
            "canonical registration request could not be serialized: {error}"
        ))
    })
}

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

pub(crate) fn text(row: &Row<'_>, table: &str, column: &str) -> Result<String, OlorError> {
    row.get::<_, String>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

fn optional_text(row: &Row<'_>, table: &str, column: &str) -> Result<Option<String>, OlorError> {
    row.get::<_, Option<String>>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

fn optional_integer(row: &Row<'_>, table: &str, column: &str) -> Result<Option<i64>, OlorError> {
    row.get::<_, Option<i64>>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

pub(crate) fn integer(row: &Row<'_>, table: &str, column: &str) -> Result<i64, OlorError> {
    row.get::<_, i64>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

pub(crate) fn blob(row: &Row<'_>, table: &str, column: &str) -> Result<Vec<u8>, OlorError> {
    row.get::<_, Vec<u8>>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

fn repository_id(row: &Row<'_>, table: &str, column: &str) -> Result<RepositoryId, OlorError> {
    let bytes = blob(row, table, column)?;
    RepositoryId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte repository id: {error}"),
        )
    })
}

pub(crate) fn worktree_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<WorktreeId, OlorError> {
    let bytes = blob(row, table, column)?;
    WorktreeId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte worktree id: {error}"),
        )
    })
}

pub(crate) fn work_item_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<WorkItemId, OlorError> {
    let bytes = blob(row, table, column)?;
    WorkItemId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte work item id: {error}"),
        )
    })
}

pub(crate) fn task_id(row: &Row<'_>, table: &str, column: &str) -> Result<TaskId, OlorError> {
    let bytes = blob(row, table, column)?;
    TaskId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte task id: {error}"),
        )
    })
}

pub(crate) fn stage_id(row: &Row<'_>, table: &str, column: &str) -> Result<StageId, OlorError> {
    let bytes = blob(row, table, column)?;
    StageId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte stage id: {error}"),
        )
    })
}

/// Decode a stored `Version` column, rejecting `0` and negative values.
fn version(row: &Row<'_>, table: &str, column: &str) -> Result<Version, OlorError> {
    let value = integer(row, table, column)?;
    Version::from_db(value).map_err(|error| {
        invalid(
            table,
            column,
            "invalid_version",
            format!("stored {table}.{column} is not a positive version: {error}"),
        )
    })
}

pub(crate) fn required_text(row: &Row<'_>, table: &str, column: &str) -> Result<String, OlorError> {
    let value = text(row, table, column)?;
    if value.is_empty() {
        return Err(invalid(
            table,
            column,
            "empty_text",
            format!("stored {table}.{column} is empty"),
        ));
    }
    Ok(value)
}

fn boolean(row: &Row<'_>, table: &str, column: &str) -> Result<bool, OlorError> {
    match integer(row, table, column)? {
        0 => Ok(false),
        1 => Ok(true),
        other => Err(invalid(
            table,
            column,
            "not_a_boolean",
            format!("stored {table}.{column} must be 0 or 1, found {other}"),
        )),
    }
}

pub(crate) fn repository_record(row: &Row<'_>) -> Result<RepositoryRecord, OlorError> {
    Ok(RepositoryRecord {
        id: repository_id(row, "repositories", "id")?,
        canonical_git_common_dir: required_text(row, "repositories", "canonical_git_common_dir")?,
        created_at_ms: Timestamp::from_unix_millis(integer(row, "repositories", "created_at_ms")?),
    })
}

pub(crate) fn worktree_record(row: &Row<'_>) -> Result<WorktreeRecord, OlorError> {
    Ok(WorktreeRecord {
        id: worktree_id(row, "worktrees", "id")?,
        repository_id: repository_id(row, "worktrees", "repository_id")?,
        canonical_path: required_text(row, "worktrees", "canonical_path")?,
        git_dir: required_text(row, "worktrees", "git_dir")?,
        linked: boolean(row, "worktrees", "linked")?,
        branch: optional_text(row, "worktrees", "branch")?,
        head_commit: optional_text(row, "worktrees", "head_commit")?,
        registered_at_ms: Timestamp::from_unix_millis(integer(
            row,
            "worktrees",
            "registered_at_ms",
        )?),
    })
}

pub(crate) fn work_item_record(row: &Row<'_>) -> Result<WorkItemRecord, OlorError> {
    Ok(WorkItemRecord {
        id: work_item_id(row, "work_items", "id")?,
        title: required_text(row, "work_items", "title")?,
        description: optional_text(row, "work_items", "description")?,
        version: version(row, "work_items", "version")?,
        created_at_ms: Timestamp::from_unix_millis(integer(row, "work_items", "created_at_ms")?),
    })
}

/// Decode one `tasks` row. The editor list is read from `task_editors` in the
/// same snapshot and passed in, so a record never carries a half-read role set.
pub(crate) fn task_record(row: &Row<'_>, editors: Vec<String>) -> Result<TaskRecord, OlorError> {
    Ok(TaskRecord {
        id: task_id(row, "tasks", "id")?,
        work_item_id: work_item_id(row, "tasks", "work_item_id")?,
        title: required_text(row, "tasks", "title")?,
        description: optional_text(row, "tasks", "description")?,
        owner: required_text(row, "tasks", "owner_actor")?,
        default_approver: optional_text(row, "tasks", "default_approver_actor")?,
        editors,
        version: version(row, "tasks", "version")?,
        created_at_ms: Timestamp::from_unix_millis(integer(row, "tasks", "created_at_ms")?),
    })
}

/// Decode one `stages` row.
///
/// The task slice reads this table so `task show` can report the rows that
/// exist; it never writes it. The stage slice owns every stage mutation and
/// reuses this decoder.
pub(crate) fn stage_record(row: &Row<'_>) -> Result<StageRecord, OlorError> {
    Ok(StageRecord {
        id: stage_id(row, "stages", "id")?,
        task_id: task_id(row, "stages", "task_id")?,
        title: required_text(row, "stages", "title")?,
        description: optional_text(row, "stages", "description")?,
        required: boolean(row, "stages", "required")?,
        approver: optional_text(row, "stages", "approver_actor")?,
        definition_revision: version(row, "stages", "definition_revision")?,
        version: version(row, "stages", "version")?,
        created_at_ms: Timestamp::from_unix_millis(integer(row, "stages", "created_at_ms")?),
    })
}

/// Decode one `stage_dependencies` row.
pub(crate) fn stage_dependency_record(row: &Row<'_>) -> Result<StageDependency, OlorError> {
    Ok(StageDependency {
        stage_id: stage_id(row, "stage_dependencies", "stage_id")?,
        depends_on_stage_id: stage_id(row, "stage_dependencies", "depends_on_stage_id")?,
        created_at_ms: Timestamp::from_unix_millis(integer(
            row,
            "stage_dependencies",
            "created_at_ms",
        )?),
    })
}

// ---------------------------------------------------------------------------
// Phase 3 execution rows (`docs/phase-3-contract.md` §3, §4, §6)
//
// The v3 tables are `STRICT` and their `CHECK` constraints already refuse a
// self-contradictory row. Every value is nonetheless validated again here: a
// row written by an older or foreign writer must surface as
// `invalid_persisted_data`, never as a panic and never as a silently repaired
// record.
// ---------------------------------------------------------------------------

fn timestamp(row: &Row<'_>, table: &str, column: &str) -> Result<Timestamp, OlorError> {
    Ok(Timestamp::from_unix_millis(integer(row, table, column)?))
}

fn optional_timestamp(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<Timestamp>, OlorError> {
    Ok(optional_integer(row, table, column)?.map(Timestamp::from_unix_millis))
}

/// Decode a required actor identity plus its optional session/harness pair.
fn actor(
    row: &Row<'_>,
    table: &str,
    actor_column: &str,
    session_column: &str,
    harness_column: &str,
) -> Result<ActorMetadata, OlorError> {
    let actor = required_text(row, table, actor_column)?;
    let session = optional_text(row, table, session_column)?;
    let harness = optional_text(row, table, harness_column)?;
    ActorMetadata::parse(actor, session, harness).map_err(|error| {
        invalid(
            table,
            actor_column,
            "invalid_actor",
            format!("stored {table}.{actor_column} is not valid actor metadata: {error}"),
        )
    })
}

/// A reason that the domain requires to be present and non-empty.
fn required_reason(reason: Option<String>, table: &str, column: &str) -> Result<String, OlorError> {
    match reason {
        Some(text) if !text.is_empty() => Ok(text),
        Some(_) => Err(invalid(
            table,
            column,
            "empty_text",
            format!("stored {table}.{column} is empty"),
        )),
        None => Err(invalid(
            table,
            column,
            "missing_reason",
            format!("stored {table}.{column} is required for this row"),
        )),
    }
}

fn inconsistent(table: &str, column: &str, reason: &str, message: String) -> OlorError {
    invalid(table, column, reason, message)
}

pub(crate) fn attempt_id(row: &Row<'_>, table: &str, column: &str) -> Result<AttemptId, OlorError> {
    let bytes = blob(row, table, column)?;
    AttemptId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte attempt id: {error}"),
        )
    })
}

pub(crate) fn claim_id(row: &Row<'_>, table: &str, column: &str) -> Result<ClaimId, OlorError> {
    let bytes = blob(row, table, column)?;
    ClaimId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte claim id: {error}"),
        )
    })
}

/// Decode a stored `Generation` column, rejecting `0` and negative values.
pub(crate) fn generation(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Generation, OlorError> {
    let value = integer(row, table, column)?;
    Generation::from_db(value).map_err(|error| {
        invalid(
            table,
            column,
            "invalid_generation",
            format!("stored {table}.{column} is not a positive generation: {error}"),
        )
    })
}

/// Decode a stored lease duration, re-checking the contract bounds.
pub(crate) fn lease_duration(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<LeaseDuration, OlorError> {
    let value = integer(row, table, column)?;
    LeaseDuration::from_db(value).map_err(|error| {
        invalid(
            table,
            column,
            "invalid_lease_ms",
            format!("stored {table}.{column} is not a valid lease duration: {error}"),
        )
    })
}

fn interruption_reason(value: &str) -> Option<AttemptInterruptionReason> {
    match value {
        "claim_released" => Some(AttemptInterruptionReason::ClaimReleased),
        "claim_recovered" => Some(AttemptInterruptionReason::ClaimRecovered),
        "claim_transferred" => Some(AttemptInterruptionReason::ClaimTransferred),
        "task_completed" => Some(AttemptInterruptionReason::TaskCompleted),
        "task_failed" => Some(AttemptInterruptionReason::TaskFailed),
        "task_cancelled" => Some(AttemptInterruptionReason::TaskCancelled),
        _ => None,
    }
}

fn claim_end_reason(value: &str) -> Option<ClaimEndReason> {
    match value {
        "submitted" => Some(ClaimEndReason::Submitted),
        "released" => Some(ClaimEndReason::Released),
        "recovered" => Some(ClaimEndReason::Recovered),
        "transferred" => Some(ClaimEndReason::Transferred),
        "task_completed" => Some(ClaimEndReason::TaskCompleted),
        "task_failed" => Some(ClaimEndReason::TaskFailed),
        "task_cancelled" => Some(ClaimEndReason::TaskCancelled),
        _ => None,
    }
}

/// Decode one `task_closures` row into the task's terminal status.
///
/// The absence of a row is [`TaskStatus::Open`]; that decision belongs to the
/// caller, which distinguishes "no closure" from "undecodable closure".
pub(crate) fn task_closure_record(row: &Row<'_>) -> Result<TaskStatus, OlorError> {
    const TABLE: &str = "task_closures";
    let outcome = required_text(row, TABLE, "outcome")?;
    let reason = optional_text(row, TABLE, "reason")?;
    if reason.as_deref() == Some("") {
        return Err(invalid(
            TABLE,
            "reason",
            "empty_text",
            "stored task_closures.reason is empty".to_owned(),
        ));
    }
    let closed_at_ms = timestamp(row, TABLE, "closed_at_ms")?;
    let closed_by = actor(
        row,
        TABLE,
        "closed_by_actor",
        "closed_by_session",
        "closed_by_harness",
    )?;
    match outcome.as_str() {
        "completed" => Ok(TaskStatus::Completed {
            reason,
            closed_at_ms,
            closed_by,
        }),
        "failed" => Ok(TaskStatus::Failed {
            reason: required_reason(reason, TABLE, "reason")?,
            closed_at_ms,
            closed_by,
        }),
        "cancelled" => Ok(TaskStatus::Cancelled {
            reason: required_reason(reason, TABLE, "reason")?,
            closed_at_ms,
            closed_by,
        }),
        other => Err(invalid(
            TABLE,
            "outcome",
            "unknown_outcome",
            format!("stored task_closures.outcome is not a terminal outcome: `{other}`"),
        )),
    }
}

/// Optional review state of a `succeeded` submission.
fn review_record(row: &Row<'_>) -> Result<Option<ReviewState>, OlorError> {
    const TABLE: &str = "attempts";
    let state = optional_text(row, TABLE, "review_state")?;
    let reason = optional_text(row, TABLE, "review_reason")?;
    let reviewed_at_ms = optional_timestamp(row, TABLE, "reviewed_at_ms")?;
    let has_reviewer = optional_text(row, TABLE, "reviewed_by_actor")?.is_some()
        || optional_text(row, TABLE, "reviewed_by_session")?.is_some()
        || optional_text(row, TABLE, "reviewed_by_harness")?.is_some();

    let Some(state) = state else {
        if reason.is_some() || reviewed_at_ms.is_some() || has_reviewer {
            return Err(inconsistent(
                TABLE,
                "review_state",
                "review_inconsistent",
                "stored attempts row carries review fields without a review state".to_owned(),
            ));
        }
        return Ok(None);
    };

    match state.as_str() {
        "pending_review" => {
            if reason.is_some() || reviewed_at_ms.is_some() || has_reviewer {
                return Err(inconsistent(
                    TABLE,
                    "review_state",
                    "review_inconsistent",
                    "a pending review carries no reviewer and no reason".to_owned(),
                ));
            }
            Ok(Some(ReviewState::PendingReview))
        }
        "accepted" => {
            if reason.as_deref() == Some("") {
                return Err(invalid(
                    TABLE,
                    "review_reason",
                    "empty_text",
                    "stored attempts.review_reason is empty".to_owned(),
                ));
            }
            Ok(Some(ReviewState::Accepted {
                reason,
                reviewed_at_ms: required_timestamp(row, TABLE, "reviewed_at_ms")?,
                reviewed_by: actor(
                    row,
                    TABLE,
                    "reviewed_by_actor",
                    "reviewed_by_session",
                    "reviewed_by_harness",
                )?,
            }))
        }
        "rejected" => Ok(Some(ReviewState::Rejected {
            reason: required_reason(reason, TABLE, "review_reason")?,
            reviewed_at_ms: required_timestamp(row, TABLE, "reviewed_at_ms")?,
            reviewed_by: actor(
                row,
                TABLE,
                "reviewed_by_actor",
                "reviewed_by_session",
                "reviewed_by_harness",
            )?,
        })),
        other => Err(invalid(
            TABLE,
            "review_state",
            "unknown_review_state",
            format!("stored attempts.review_state is not a review state: `{other}`"),
        )),
    }
}

fn required_timestamp(row: &Row<'_>, table: &str, column: &str) -> Result<Timestamp, OlorError> {
    optional_timestamp(row, table, column)?.ok_or_else(|| {
        invalid(
            table,
            column,
            "missing_timestamp",
            format!("stored {table}.{column} is required for this row"),
        )
    })
}

/// Decode one `attempts` row, validating lifecycle/outcome/review consistency.
pub(super) fn deferral_record(row: &Row<'_>, table: &str) -> Result<DeferralRecord, OlorError> {
    let until_ms = optional_integer(row, table, "until_ms")?;
    if until_ms.is_some_and(|value| value <= 0) {
        return Err(invalid(
            table,
            "until_ms",
            "invalid_timestamp",
            format!("stored {table}.until_ms must be positive"),
        ));
    }
    Ok(DeferralRecord {
        reason: required_text(row, table, "reason")?,
        until_ms: until_ms.map(Timestamp::from_unix_millis),
        deferred_at_ms: timestamp(row, table, "deferred_at_ms")?,
        deferred_by: actor(
            row,
            table,
            "deferred_by_actor",
            "deferred_by_session",
            "deferred_by_harness",
        )?,
    })
}

pub(crate) fn attempt_record(row: &Row<'_>) -> Result<AttemptRecord, OlorError> {
    const TABLE: &str = "attempts";
    let lifecycle = required_text(row, TABLE, "lifecycle")?;
    let interruption = optional_interruption(row)?;
    let submission = optional_submission(row)?;

    let state = match lifecycle.as_str() {
        "active" => {
            if interruption.is_some() || submission.is_some() {
                return Err(inconsistent(
                    TABLE,
                    "lifecycle",
                    "lifecycle_inconsistent",
                    "an active attempt carries submission or interruption fields".to_owned(),
                ));
            }
            AttemptLifecycle::Active
        }
        "interrupted" => {
            if submission.is_some() {
                return Err(inconsistent(
                    TABLE,
                    "lifecycle",
                    "lifecycle_inconsistent",
                    "an interrupted attempt carries submission fields".to_owned(),
                ));
            }
            match interruption {
                Some((interruption_reason, reason, interrupted_at_ms, interrupted_by)) => {
                    AttemptLifecycle::Interrupted {
                        interruption_reason,
                        reason,
                        interrupted_at_ms,
                        interrupted_by,
                    }
                }
                None => {
                    return Err(inconsistent(
                        TABLE,
                        "interruption_reason",
                        "lifecycle_inconsistent",
                        "an interrupted attempt owes an interruption reason".to_owned(),
                    ));
                }
            }
        }
        "submitted" => {
            if interruption.is_some() {
                return Err(inconsistent(
                    TABLE,
                    "lifecycle",
                    "lifecycle_inconsistent",
                    "a submitted attempt carries interruption fields".to_owned(),
                ));
            }
            AttemptLifecycle::Submitted {
                submission: submission.ok_or_else(|| {
                    inconsistent(
                        TABLE,
                        "execution_outcome",
                        "lifecycle_inconsistent",
                        "a submitted attempt owes an execution outcome".to_owned(),
                    )
                })?,
            }
        }
        other => {
            return Err(invalid(
                TABLE,
                "lifecycle",
                "unknown_lifecycle",
                format!("stored attempts.lifecycle is not a lifecycle: `{other}`"),
            ));
        }
    };

    Ok(AttemptRecord {
        id: attempt_id(row, TABLE, "id")?,
        stage_id: stage_id(row, TABLE, "stage_id")?,
        task_id: task_id(row, TABLE, "task_id")?,
        attempt_number: version(row, TABLE, "attempt_number")?,
        claim_id: claim_id(row, TABLE, "claim_id")?,
        generation: generation(row, TABLE, "generation")?,
        executor: actor(
            row,
            TABLE,
            "executor_actor",
            "executor_session",
            "executor_harness",
        )?,
        definition: StageDefinitionSnapshot {
            definition_revision: version(row, TABLE, "definition_revision")?,
            title: required_text(row, TABLE, "definition_title")?,
            description: optional_text(row, TABLE, "definition_description")?,
            required: boolean(row, TABLE, "definition_required")?,
        },
        started_at_ms: timestamp(row, TABLE, "started_at_ms")?,
        state,
        evidence_count: None,
        blocker: None,
        evidence_waived: false,
    })
}

/// The interruption tuple of an attempts row, present only when the lifecycle
/// is `interrupted`; a partially written interruption is rejected.
type InterruptionFields = (
    AttemptInterruptionReason,
    Option<String>,
    Timestamp,
    ActorMetadata,
);

fn optional_interruption(row: &Row<'_>) -> Result<Option<InterruptionFields>, OlorError> {
    const TABLE: &str = "attempts";
    let interruption_reason = optional_text(row, TABLE, "interruption_reason")?;
    let note = optional_text(row, TABLE, "interruption_note")?;
    let interrupted_at_ms = optional_timestamp(row, TABLE, "interrupted_at_ms")?;
    let has_actor = optional_text(row, TABLE, "interrupted_by_actor")?.is_some()
        || optional_text(row, TABLE, "interrupted_by_session")?.is_some()
        || optional_text(row, TABLE, "interrupted_by_harness")?.is_some();

    let Some(reason) = interruption_reason else {
        if note.is_some() || interrupted_at_ms.is_some() || has_actor {
            return Err(inconsistent(
                TABLE,
                "interruption_reason",
                "lifecycle_inconsistent",
                "stored attempts row carries interruption fields without a reason".to_owned(),
            ));
        }
        return Ok(None);
    };
    let reason = interruption_reason_value(&reason, TABLE)?;
    if note.as_deref() == Some("") {
        return Err(invalid(
            TABLE,
            "interruption_note",
            "empty_text",
            "stored attempts.interruption_note is empty".to_owned(),
        ));
    }
    let interrupted_at_ms = interrupted_at_ms.ok_or_else(|| {
        inconsistent(
            TABLE,
            "interrupted_at_ms",
            "lifecycle_inconsistent",
            "an interrupted attempt owes an interruption instant".to_owned(),
        )
    })?;
    let interrupted_by = actor(
        row,
        TABLE,
        "interrupted_by_actor",
        "interrupted_by_session",
        "interrupted_by_harness",
    )?;
    Ok(Some((reason, note, interrupted_at_ms, interrupted_by)))
}

fn interruption_reason_value(
    value: &str,
    table: &str,
) -> Result<AttemptInterruptionReason, OlorError> {
    interruption_reason(value).ok_or_else(|| {
        invalid(
            table,
            "interruption_reason",
            "unknown_interruption_reason",
            format!("stored attempts.interruption_reason is not an interruption reason: `{value}`"),
        )
    })
}

/// The execution outcome of a submitted attempts row.
fn optional_submission(row: &Row<'_>) -> Result<Option<AttemptSubmission>, OlorError> {
    const TABLE: &str = "attempts";
    let outcome = optional_text(row, TABLE, "execution_outcome")?;
    let reason = optional_text(row, TABLE, "outcome_reason")?;
    let submitted_at_ms = optional_timestamp(row, TABLE, "submitted_at_ms")?;
    let review = review_record(row)?;

    let Some(outcome) = outcome else {
        if reason.is_some() || submitted_at_ms.is_some() || review.is_some() {
            return Err(inconsistent(
                TABLE,
                "execution_outcome",
                "lifecycle_inconsistent",
                "stored attempts row carries submission fields without an outcome".to_owned(),
            ));
        }
        return Ok(None);
    };

    let submitted_at_ms = submitted_at_ms.ok_or_else(|| {
        inconsistent(
            TABLE,
            "submitted_at_ms",
            "lifecycle_inconsistent",
            "a submitted attempt owes a submission instant".to_owned(),
        )
    })?;
    match outcome.as_str() {
        "succeeded" => {
            if reason.as_deref() == Some("") {
                return Err(invalid(
                    TABLE,
                    "outcome_reason",
                    "empty_text",
                    "stored attempts.outcome_reason is empty".to_owned(),
                ));
            }
            let review = review.ok_or_else(|| {
                inconsistent(
                    TABLE,
                    "review_state",
                    "review_inconsistent",
                    "a succeeded submission owes a review state".to_owned(),
                )
            })?;
            Ok(Some(AttemptSubmission::Succeeded {
                reason,
                submitted_at_ms,
                review,
            }))
        }
        "failed" => {
            if review.is_some() {
                return Err(inconsistent(
                    TABLE,
                    "review_state",
                    "review_inconsistent",
                    "only a succeeded submission can be reviewed".to_owned(),
                ));
            }
            Ok(Some(AttemptSubmission::Failed {
                reason: required_reason(reason, TABLE, "outcome_reason")?,
                submitted_at_ms,
            }))
        }
        "blocked" => {
            if review.is_some() {
                return Err(inconsistent(
                    TABLE,
                    "review_state",
                    "review_inconsistent",
                    "only a succeeded submission can be reviewed".to_owned(),
                ));
            }
            Ok(Some(AttemptSubmission::Blocked {
                reason: required_reason(reason, TABLE, "outcome_reason")?,
                submitted_at_ms,
                blocker: None,
                unblock_action: None,
            }))
        }
        other => Err(invalid(
            TABLE,
            "execution_outcome",
            "unknown_execution_outcome",
            format!("stored attempts.execution_outcome is not an outcome: `{other}`"),
        )),
    }
}

/// Decode one `claims` row, deriving `Active`/`Stale` from `now`.
pub(crate) fn claim_record(row: &Row<'_>, now: Timestamp) -> Result<ClaimRecord, OlorError> {
    const TABLE: &str = "claims";
    let ended_at_ms = optional_timestamp(row, TABLE, "ended_at_ms")?;
    let end_reason = optional_text(row, TABLE, "end_reason")?;
    let ended_by_actor = optional_text(row, TABLE, "ended_by_actor")?;
    let ended_by_session = optional_text(row, TABLE, "ended_by_session")?;
    let ended_by_harness = optional_text(row, TABLE, "ended_by_harness")?;

    let ended = match (ended_at_ms, end_reason) {
        (None, None) => {
            if ended_by_actor.is_some() || ended_by_session.is_some() || ended_by_harness.is_some()
            {
                return Err(inconsistent(
                    TABLE,
                    "ended_by_actor",
                    "claim_end_inconsistent",
                    "an open claim carries no ending actor".to_owned(),
                ));
            }
            None
        }
        (Some(ended_at_ms), Some(end_reason)) => Some((
            claim_end_reason_value(&end_reason, TABLE)?,
            ended_at_ms,
            actor(
                row,
                TABLE,
                "ended_by_actor",
                "ended_by_session",
                "ended_by_harness",
            )?,
        )),
        _ => {
            return Err(inconsistent(
                TABLE,
                "ended_at_ms",
                "claim_end_inconsistent",
                "stored claims row has a partial claim end".to_owned(),
            ));
        }
    };

    let acquired_at_ms = timestamp(row, TABLE, "acquired_at_ms")?;
    let expires_at_ms = timestamp(row, TABLE, "expires_at_ms")?;
    if expires_at_ms <= acquired_at_ms {
        return Err(invalid(
            TABLE,
            "expires_at_ms",
            "invalid_lease_window",
            format!(
                "stored claims.expires_at_ms ({}) must be later than acquired_at_ms ({})",
                expires_at_ms.unix_millis(),
                acquired_at_ms.unix_millis()
            ),
        ));
    }

    Ok(ClaimRecord {
        id: claim_id(row, TABLE, "id")?,
        stage_id: stage_id(row, TABLE, "stage_id")?,
        task_id: task_id(row, TABLE, "task_id")?,
        attempt_id: attempt_id(row, TABLE, "attempt_id")?,
        generation: generation(row, TABLE, "generation")?,
        holder: actor(
            row,
            TABLE,
            "holder_actor",
            "holder_session",
            "holder_harness",
        )?,
        lease_ms: lease_duration(row, TABLE, "lease_ms")?,
        acquired_at_ms,
        renewed_at_ms: optional_timestamp(row, TABLE, "renewed_at_ms")?,
        expires_at_ms,
        status: crate::execution::derive_claim_status(ended, expires_at_ms, now),
    })
}

fn claim_end_reason_value(value: &str, table: &str) -> Result<ClaimEndReason, OlorError> {
    claim_end_reason(value).ok_or_else(|| {
        invalid(
            table,
            "end_reason",
            "unknown_end_reason",
            format!("stored claims.end_reason is not an end reason: `{value}`"),
        )
    })
}

// ---------------------------------------------------------------------------
// Phase 4 durable context rows (`docs/phase-4-contract.md` §2.1, §3)
// ---------------------------------------------------------------------------

fn optional_blob(row: &Row<'_>, table: &str, column: &str) -> Result<Option<Vec<u8>>, OlorError> {
    row.get::<_, Option<Vec<u8>>>(column)
        .map_err(|error| type_mismatch(table, column, &error))
}

fn optional_non_empty_text(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<String>, OlorError> {
    match optional_text(row, table, column)? {
        Some(text) if text.is_empty() => Err(invalid(
            table,
            column,
            "empty_text",
            format!("stored {table}.{column} is empty"),
        )),
        other => Ok(other),
    }
}

pub(crate) fn finding_id(row: &Row<'_>, table: &str, column: &str) -> Result<FindingId, OlorError> {
    let bytes = blob(row, table, column)?;
    FindingId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte finding id: {error}"),
        )
    })
}

pub(crate) fn evidence_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<EvidenceId, OlorError> {
    let bytes = blob(row, table, column)?;
    EvidenceId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte evidence id: {error}"),
        )
    })
}

pub(crate) fn external_ref_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<ExternalRefId, OlorError> {
    let bytes = blob(row, table, column)?;
    ExternalRefId::from_blob(&bytes).map_err(|error| {
        invalid(
            table,
            column,
            "id_blob_length",
            format!("stored {table}.{column} is not a 16-byte external ref id: {error}"),
        )
    })
}

pub(crate) fn optional_work_item_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<WorkItemId>, OlorError> {
    optional_blob(row, table, column)?
        .map(|bytes| {
            WorkItemId::from_blob(&bytes).map_err(|error| {
                invalid(
                    table,
                    column,
                    "id_blob_length",
                    format!("stored {table}.{column} is not a 16-byte work item id: {error}"),
                )
            })
        })
        .transpose()
}

pub(crate) fn optional_task_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<TaskId>, OlorError> {
    optional_blob(row, table, column)?
        .map(|bytes| {
            TaskId::from_blob(&bytes).map_err(|error| {
                invalid(
                    table,
                    column,
                    "id_blob_length",
                    format!("stored {table}.{column} is not a 16-byte task id: {error}"),
                )
            })
        })
        .transpose()
}

pub(crate) fn optional_stage_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<StageId>, OlorError> {
    optional_blob(row, table, column)?
        .map(|bytes| {
            StageId::from_blob(&bytes).map_err(|error| {
                invalid(
                    table,
                    column,
                    "id_blob_length",
                    format!("stored {table}.{column} is not a 16-byte stage id: {error}"),
                )
            })
        })
        .transpose()
}

pub(crate) fn optional_attempt_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<AttemptId>, OlorError> {
    optional_blob(row, table, column)?
        .map(|bytes| {
            AttemptId::from_blob(&bytes).map_err(|error| {
                invalid(
                    table,
                    column,
                    "id_blob_length",
                    format!("stored {table}.{column} is not a 16-byte attempt id: {error}"),
                )
            })
        })
        .transpose()
}

pub(crate) fn optional_finding_id(
    row: &Row<'_>,
    table: &str,
    column: &str,
) -> Result<Option<FindingId>, OlorError> {
    optional_blob(row, table, column)?
        .map(|bytes| {
            FindingId::from_blob(&bytes).map_err(|error| {
                invalid(
                    table,
                    column,
                    "id_blob_length",
                    format!("stored {table}.{column} is not a 16-byte finding id: {error}"),
                )
            })
        })
        .transpose()
}

pub(crate) fn finding_disposition(value: &str) -> Option<FindingDisposition> {
    match value {
        "open" => Some(FindingDisposition::Open),
        "resolved" => Some(FindingDisposition::Resolved),
        "dismissed" => Some(FindingDisposition::Dismissed),
        "deferred" => Some(FindingDisposition::Deferred),
        _ => None,
    }
}

/// Decode one `findings` row, enforcing the disposition/reason pairing the DDL
/// also refuses.
pub(crate) fn finding_record(row: &Row<'_>) -> Result<FindingRecord, OlorError> {
    const TABLE: &str = "findings";

    let disposition_text = required_text(row, TABLE, "disposition")?;
    let disposition = finding_disposition(&disposition_text).ok_or_else(|| {
        invalid(
            TABLE,
            "disposition",
            "unknown_disposition",
            format!("stored {TABLE}.disposition is not a known disposition: `{disposition_text}`"),
        )
    })?;
    let disposition_reason = optional_non_empty_text(row, TABLE, "disposition_reason")?;
    match (disposition, disposition_reason.as_deref()) {
        (FindingDisposition::Open, Some(_)) => {
            return Err(invalid(
                TABLE,
                "disposition_reason",
                "unexpected_disposition_reason",
                "stored findings.disposition_reason must be NULL while the finding is open"
                    .to_owned(),
            ));
        }
        (FindingDisposition::Dismissed | FindingDisposition::Deferred, None) => {
            return Err(invalid(
                TABLE,
                "disposition_reason",
                "missing_disposition_reason",
                format!(
                    "stored {TABLE}.disposition_reason is required for a {disposition_text} finding"
                ),
            ));
        }
        _ => {}
    }

    let description = optional_non_empty_text(row, TABLE, "description")?;
    let created_at_ms = timestamp(row, TABLE, "created_at_ms")?;
    let updated_at_ms = timestamp(row, TABLE, "updated_at_ms")?;
    if updated_at_ms < created_at_ms {
        return Err(invalid(
            TABLE,
            "updated_at_ms",
            "updated_before_created",
            "stored findings.updated_at_ms precedes findings.created_at_ms".to_owned(),
        ));
    }

    Ok(FindingRecord {
        id: finding_id(row, TABLE, "id")?,
        repository_id: repository_id(row, TABLE, "repository_id")?,
        title: required_text(row, TABLE, "title")?,
        description,
        disposition,
        disposition_reason,
        origin: FindingOrigin {
            work_item_id: optional_work_item_id(row, TABLE, "work_item_id")?,
            task_id: optional_task_id(row, TABLE, "task_id")?,
            stage_id: optional_stage_id(row, TABLE, "stage_id")?,
            attempt_id: optional_attempt_id(row, TABLE, "attempt_id")?,
        },
        version: version(row, TABLE, "version")?,
        created_at_ms,
        created_by: actor(
            row,
            TABLE,
            "created_by_actor",
            "created_by_session",
            "created_by_harness",
        )?,
        updated_at_ms,
        updated_by: actor(
            row,
            TABLE,
            "updated_by_actor",
            "updated_by_session",
            "updated_by_harness",
        )?,
    })
}

/// Decode one `evidence` row, enforcing the single-target rule and the
/// at-least-one-payload rule the DDL also refuses.
pub(crate) fn evidence_record(row: &Row<'_>) -> Result<EvidenceRecord, OlorError> {
    const TABLE: &str = "evidence";

    let target_entity = required_text(row, TABLE, "target_entity")?;
    let attempt = optional_attempt_id(row, TABLE, "attempt_id")?;
    let finding = optional_finding_id(row, TABLE, "finding_id")?;
    let target = match (target_entity.as_str(), attempt, finding) {
        ("attempt", Some(attempt_id), None) => EvidenceTarget::Attempt { attempt_id },
        ("finding", None, Some(finding_id)) => EvidenceTarget::Finding { finding_id },
        ("attempt" | "finding", _, _) => {
            return Err(invalid(
                TABLE,
                "target_entity",
                "target_id_mismatch",
                format!(
                    "stored {TABLE}.target_entity = `{target_entity}` does not match exactly one \
                     non-NULL target id"
                ),
            ));
        }
        (other, _, _) => {
            return Err(invalid(
                TABLE,
                "target_entity",
                "unknown_target_entity",
                format!("stored {TABLE}.target_entity is not a known target: `{other}`"),
            ));
        }
    };

    let reference = optional_non_empty_text(row, TABLE, "reference")?;
    let inline_text = optional_non_empty_text(row, TABLE, "inline_text")?;
    if reference.is_none() && inline_text.is_none() {
        return Err(invalid(
            TABLE,
            "reference",
            "missing_payload",
            "stored evidence row has neither a reference nor inline text".to_owned(),
        ));
    }

    Ok(EvidenceRecord {
        id: evidence_id(row, TABLE, "id")?,
        target,
        kind: required_text(row, TABLE, "kind")?,
        reference,
        inline_text,
        description: optional_non_empty_text(row, TABLE, "description")?,
        source: optional_non_empty_text(row, TABLE, "source")?,
        created_at_ms: timestamp(row, TABLE, "created_at_ms")?,
        created_by: actor(
            row,
            TABLE,
            "created_by_actor",
            "created_by_session",
            "created_by_harness",
        )?,
        artifact: None,
        late: false,
    })
}

/// Decode one `external_refs` row, enforcing the single-target rule and the
/// at-least-one-payload rule the DDL also refuses.
pub(crate) fn external_ref_record(row: &Row<'_>) -> Result<ExternalRefRecord, OlorError> {
    const TABLE: &str = "external_refs";

    let target_entity = required_text(row, TABLE, "target_entity")?;
    let work_item = optional_work_item_id(row, TABLE, "work_item_id")?;
    let task = optional_task_id(row, TABLE, "task_id")?;
    let stage = optional_stage_id(row, TABLE, "stage_id")?;
    let attempt = optional_attempt_id(row, TABLE, "attempt_id")?;
    let finding = optional_finding_id(row, TABLE, "finding_id")?;
    let target = match (
        target_entity.as_str(),
        work_item,
        task,
        stage,
        attempt,
        finding,
    ) {
        ("work_item", Some(work_item_id), None, None, None, None) => {
            ExternalRefTarget::WorkItem { work_item_id }
        }
        ("task", None, Some(task_id), None, None, None) => ExternalRefTarget::Task { task_id },
        ("stage", None, None, Some(stage_id), None, None) => ExternalRefTarget::Stage { stage_id },
        ("attempt", None, None, None, Some(attempt_id), None) => {
            ExternalRefTarget::Attempt { attempt_id }
        }
        ("finding", None, None, None, None, Some(finding_id)) => {
            ExternalRefTarget::Finding { finding_id }
        }
        ("work_item" | "task" | "stage" | "attempt" | "finding", _, _, _, _, _) => {
            return Err(invalid(
                TABLE,
                "target_entity",
                "target_id_mismatch",
                format!(
                    "stored {TABLE}.target_entity = `{target_entity}` does not match exactly one \
                     non-NULL target id"
                ),
            ));
        }
        (other, _, _, _, _, _) => {
            return Err(invalid(
                TABLE,
                "target_entity",
                "unknown_target_entity",
                format!("stored {TABLE}.target_entity is not a known target: `{other}`"),
            ));
        }
    };

    let external_id = optional_non_empty_text(row, TABLE, "external_id")?;
    let url = optional_non_empty_text(row, TABLE, "url")?;
    if external_id.is_none() && url.is_none() {
        return Err(invalid(
            TABLE,
            "external_id",
            "missing_payload",
            "stored external ref has neither an external id nor a url".to_owned(),
        ));
    }

    Ok(ExternalRefRecord {
        id: external_ref_id(row, TABLE, "id")?,
        target,
        system: required_text(row, TABLE, "system")?,
        external_id,
        url,
        title: optional_non_empty_text(row, TABLE, "title")?,
        created_at_ms: timestamp(row, TABLE, "created_at_ms")?,
        created_by: actor(
            row,
            TABLE,
            "created_by_actor",
            "created_by_session",
            "created_by_harness",
        )?,
    })
}

/// Decode one `worktree_work_item_bindings` row.
pub(crate) fn worktree_binding_record(row: &Row<'_>) -> Result<WorktreeBindingRecord, OlorError> {
    const TABLE: &str = "worktree_work_item_bindings";

    Ok(WorktreeBindingRecord {
        worktree_id: worktree_id(row, TABLE, "worktree_id")?,
        work_item_id: work_item_id(row, TABLE, "work_item_id")?,
        bound_at_ms: timestamp(row, TABLE, "bound_at_ms")?,
        bound_by: actor(
            row,
            TABLE,
            "bound_by_actor",
            "bound_by_session",
            "bound_by_harness",
        )?,
    })
}

/// Decode one `attempt_blockers` row.
pub(crate) fn attempt_blocker_row(row: &Row<'_>) -> Result<(AttemptId, BlockerRecord), OlorError> {
    const TABLE: &str = "attempt_blockers";

    let id = attempt_id(row, TABLE, "attempt_id")?;
    let class_text = required_text(row, TABLE, "class")?;
    let class = match class_text.as_str() {
        "external" => BlockerClass::External,
        other => {
            return Err(invalid(
                TABLE,
                "class",
                "unknown_blocker_class",
                format!("stored {TABLE}.class is not a known blocker class: `{other}`"),
            ));
        }
    };
    let unblock_action = required_text(row, TABLE, "unblock_action")?;
    let recorded_at_ms = timestamp(row, TABLE, "recorded_at_ms")?;
    let recorded_by = actor(
        row,
        TABLE,
        "recorded_by_actor",
        "recorded_by_session",
        "recorded_by_harness",
    )?;
    Ok((
        id,
        BlockerRecord {
            class,
            unblock_action,
            recorded_at_ms,
            recorded_by,
        },
    ))
}

/// Decode one `evidence_artifacts` row.
pub(crate) fn evidence_artifact_row(
    row: &Row<'_>,
) -> Result<(EvidenceId, EvidenceArtifact), OlorError> {
    const TABLE: &str = "evidence_artifacts";

    let id = evidence_id(row, TABLE, "evidence_id")?;
    let uri = required_text(row, TABLE, "uri")?;
    let sha256 = required_text(row, TABLE, "sha256")?;
    if sha256.len() != 64
        || !sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(invalid(
            TABLE,
            "sha256",
            "invalid_sha256",
            format!("stored {TABLE}.sha256 is not a 64-character lowercase hex digest"),
        ));
    }
    let media_type = optional_non_empty_text(row, TABLE, "media_type")?;
    Ok((
        id,
        EvidenceArtifact {
            uri,
            sha256,
            media_type,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;
    use rusqlite::Connection;

    /// Run one decoder over a single-row query, surfacing the decoder's own
    /// error instead of a rusqlite one.
    fn decoded<T>(
        conn: &Connection,
        sql: &str,
        decode: impl Fn(&Row<'_>) -> Result<T, OlorError>,
    ) -> Result<T, OlorError> {
        conn.query_row(sql, [], |row| {
            decode(row).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Blob,
                    Box::new(error),
                )
            })
        })
        .map_err(|error| match error {
            rusqlite::Error::FromSqlConversionFailure(_, _, boxed) => *boxed
                .downcast::<OlorError>()
                .expect("the decoder error is an OlorError"),
            other => panic!("unexpected rusqlite error: {other}"),
        })
    }

    /// A deliberately unconstrained copy of the v3 column names, so a value the
    /// `STRICT`/`CHECK` schema would refuse can still reach the decoder. That is
    /// exactly the row a foreign or older writer leaves behind.
    fn unconstrained(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE attempts (
                id BLOB, task_id BLOB, stage_id BLOB, attempt_number INTEGER,
                claim_id BLOB, generation INTEGER, executor_actor TEXT,
                executor_session TEXT, executor_harness TEXT, definition_revision INTEGER,
                definition_title TEXT, definition_description TEXT, definition_required INTEGER,
                started_at_ms INTEGER, lifecycle TEXT, interruption_reason TEXT,
                interruption_note TEXT, interrupted_at_ms INTEGER, interrupted_by_actor TEXT,
                interrupted_by_session TEXT, interrupted_by_harness TEXT, execution_outcome TEXT,
                outcome_reason TEXT, submitted_at_ms INTEGER, review_state TEXT, review_reason TEXT,
                reviewed_at_ms INTEGER, reviewed_by_actor TEXT, reviewed_by_session TEXT,
                reviewed_by_harness TEXT
            );
            CREATE TABLE claims (
                id BLOB, task_id BLOB, stage_id BLOB, attempt_id BLOB, generation INTEGER,
                holder_actor TEXT, holder_session TEXT, holder_harness TEXT, lease_ms INTEGER,
                acquired_at_ms INTEGER, renewed_at_ms INTEGER, expires_at_ms INTEGER,
                ended_at_ms INTEGER, end_reason TEXT, ended_by_actor TEXT, ended_by_session TEXT,
                ended_by_harness TEXT
            );
            CREATE TABLE task_closures (
                task_id BLOB, outcome TEXT, reason TEXT, closed_at_ms INTEGER,
                closed_by_actor TEXT, closed_by_session TEXT, closed_by_harness TEXT
            );",
        )
        .expect("unconstrained fixture schema");
    }

    fn seed_attempt(conn: &Connection, patch: &str) {
        conn.execute_batch(&format!(
            "INSERT INTO attempts (id, task_id, stage_id, attempt_number, claim_id, generation, \
             executor_actor, definition_revision, definition_title, definition_required, \
             started_at_ms, lifecycle) VALUES (x'01010101010101010101010101010101', \
             x'02020202020202020202020202020202', x'03030303030303030303030303030303', 1, \
             x'04040404040404040404040404040404', 1, 'agent-1', 1, 'stage', 1, 5, 'active');\
             {patch}"
        ))
        .expect("seed attempt");
    }

    #[test]
    fn a_consistent_active_attempt_decodes_with_its_definition_snapshot() {
        let conn = Connection::open_in_memory().expect("database");
        unconstrained(&conn);
        seed_attempt(&conn, "");
        let record =
            decoded(&conn, "SELECT * FROM attempts", attempt_record).expect("active attempt");
        assert_eq!(record.state, AttemptLifecycle::Active);
        assert_eq!(record.definition.title, "stage");
        assert_eq!(record.definition.definition_revision, Version::INITIAL);
        assert!(record.definition.required);
    }

    #[test]
    fn inconsistent_attempt_rows_are_invalid_persisted_data() {
        let cases = [
            (
                "UPDATE attempts SET execution_outcome = 'succeeded', submitted_at_ms = 6, \
                 review_state = 'pending_review'",
                "lifecycle_inconsistent",
            ),
            (
                "UPDATE attempts SET interruption_reason = 'claim_released'",
                "lifecycle_inconsistent",
            ),
            (
                "UPDATE attempts SET lifecycle = 'submitted', submitted_at_ms = 6",
                "lifecycle_inconsistent",
            ),
            (
                "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'failed', \
                 submitted_at_ms = 6",
                "missing_reason",
            ),
            (
                "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'succeeded', \
                 submitted_at_ms = 6, review_state = 'rejected', reviewed_at_ms = 7, \
                 reviewed_by_actor = 'agent-1'",
                "missing_reason",
            ),
            (
                "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'succeeded', \
                 submitted_at_ms = 6",
                "review_inconsistent",
            ),
            (
                "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'exploded', \
                 submitted_at_ms = 6",
                "unknown_execution_outcome",
            ),
            ("UPDATE attempts SET executor_actor = ''", "empty_text"),
        ];

        for (patch, expected) in cases {
            let conn = Connection::open_in_memory().expect("database");
            unconstrained(&conn);
            seed_attempt(&conn, patch);
            let error = decoded(&conn, "SELECT * FROM attempts", attempt_record)
                .expect_err("the row must be rejected");
            assert_eq!(error.code(), ErrorCode::InvalidPersistedData, "{patch}");
            assert_eq!(error.details()["table"], json!("attempts"), "{patch}");
            assert_eq!(error.details()["reason"], json!(expected), "{patch}");
        }
    }

    #[test]
    fn an_inverted_claim_window_and_a_reasonless_closure_are_rejected() {
        let conn = Connection::open_in_memory().expect("database");
        unconstrained(&conn);
        conn.execute_batch(
            "INSERT INTO claims (id, task_id, stage_id, attempt_id, generation, holder_actor, \
             lease_ms, acquired_at_ms, expires_at_ms) VALUES \
             (x'01010101010101010101010101010101', x'02020202020202020202020202020202', \
             x'03030303030303030303030303030303', x'04040404040404040404040404040404', 1, \
             'agent-1', 1, 100, 99);",
        )
        .expect("claim");
        let now = Timestamp::from_unix_millis(0);
        let error = decoded(&conn, "SELECT * FROM claims", |row| claim_record(row, now))
            .expect_err("an inverted lease window must be rejected");
        assert_eq!(error.code(), ErrorCode::InvalidPersistedData);
        assert_eq!(error.details()["column"], json!("expires_at_ms"));
        assert_eq!(error.details()["reason"], json!("invalid_lease_window"));

        conn.execute_batch(
            "INSERT INTO task_closures (task_id, outcome, reason, closed_at_ms, closed_by_actor) \
             VALUES (x'02020202020202020202020202020202', 'cancelled', NULL, 1, 'agent-1');",
        )
        .expect("closure");
        let error = decoded(&conn, "SELECT * FROM task_closures", task_closure_record)
            .expect_err("a cancelled closure owes a reason");
        assert_eq!(error.code(), ErrorCode::InvalidPersistedData);
        assert_eq!(error.details()["table"], json!("task_closures"));
        assert_eq!(error.details()["reason"], json!("missing_reason"));
    }

    #[test]
    fn interrupted_with_submission_and_empty_optional_reasons_are_rejected() {
        let cases = [
            (
                "UPDATE attempts SET lifecycle = 'interrupted', \
                 interruption_reason = 'claim_released', interrupted_at_ms = 2, \
                 interrupted_by_actor = 'owner-1', execution_outcome = 'failed', \
                 outcome_reason = 'boom', submitted_at_ms = 2;",
                "lifecycle_inconsistent",
            ),
            (
                "UPDATE attempts SET lifecycle = 'interrupted', \
                 interruption_reason = 'claim_released', interruption_note = '', \
                 interrupted_at_ms = 2, interrupted_by_actor = 'owner-1';",
                "empty_text",
            ),
            (
                "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'succeeded', \
                 outcome_reason = '', submitted_at_ms = 2, review_state = 'pending_review';",
                "empty_text",
            ),
            (
                "UPDATE attempts SET lifecycle = 'submitted', execution_outcome = 'succeeded', \
                 submitted_at_ms = 2, review_state = 'accepted', review_reason = '', \
                 reviewed_at_ms = 3, reviewed_by_actor = 'owner-1';",
                "empty_text",
            ),
        ];
        for (patch, expected) in cases {
            let conn = Connection::open_in_memory().expect("database");
            unconstrained(&conn);
            seed_attempt(&conn, patch);
            let error = decoded(&conn, "SELECT * FROM attempts", attempt_record)
                .expect_err("the row must be rejected");
            assert_eq!(error.code(), ErrorCode::InvalidPersistedData, "{patch}");
            assert_eq!(error.details()["table"], json!("attempts"), "{patch}");
            assert_eq!(error.details()["reason"], json!(expected), "{patch}");
        }
    }

    /// A deliberately unconstrained copy of the v4 column names, so a value the
    /// `STRICT`/`CHECK` schema would refuse can still reach the decoder.
    fn unconstrained_v4(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE findings (
                id BLOB, repository_id BLOB, title TEXT, description TEXT, disposition TEXT,
                disposition_reason TEXT, work_item_id BLOB, task_id BLOB, stage_id BLOB,
                attempt_id BLOB, version INTEGER, created_at_ms INTEGER, created_by_actor TEXT,
                created_by_session TEXT, created_by_harness TEXT, updated_at_ms INTEGER,
                updated_by_actor TEXT, updated_by_session TEXT, updated_by_harness TEXT
            );
            CREATE TABLE evidence (
                id BLOB, target_entity TEXT, attempt_id BLOB, finding_id BLOB, kind TEXT,
                reference TEXT, inline_text TEXT, description TEXT, source TEXT,
                created_at_ms INTEGER, created_by_actor TEXT, created_by_session TEXT,
                created_by_harness TEXT
            );
            CREATE TABLE external_refs (
                id BLOB, target_entity TEXT, work_item_id BLOB, task_id BLOB, stage_id BLOB,
                attempt_id BLOB, finding_id BLOB, system TEXT, external_id TEXT, url TEXT,
                title TEXT, created_at_ms INTEGER, created_by_actor TEXT,
                created_by_session TEXT, created_by_harness TEXT
            );
            CREATE TABLE worktree_work_item_bindings (
                worktree_id BLOB, work_item_id BLOB, bound_at_ms INTEGER,
                bound_by_actor TEXT, bound_by_session TEXT, bound_by_harness TEXT
            );",
        )
        .expect("unconstrained v4 fixture schema");
    }

    fn seed_finding(conn: &Connection, patch: &str) {
        conn.execute_batch(&format!(
            "INSERT INTO findings (id, repository_id, title, description, disposition, \
             disposition_reason, version, created_at_ms, created_by_actor, created_by_session, \
             created_by_harness, updated_at_ms, updated_by_actor, updated_by_session, \
             updated_by_harness) VALUES (x'01010101010101010101010101010101', \
             x'02020202020202020202020202020202', 'finding', NULL, 'open', NULL, 1, 100, \
             'agent-1', 'session-1', NULL, 100, 'agent-1', 'session-1', NULL);\
             {patch}"
        ))
        .expect("seed finding");
    }

    fn seed_evidence(conn: &Connection, patch: &str) {
        conn.execute_batch(&format!(
            "INSERT INTO evidence (id, target_entity, attempt_id, finding_id, kind, reference, \
             inline_text, description, source, created_at_ms, created_by_actor, \
             created_by_session, created_by_harness) VALUES \
             (x'03030303030303030303030303030303', 'finding', NULL, \
             x'01010101010101010101010101010101', 'log', 'artifacts/log.txt', NULL, NULL, \
             NULL, 100, 'agent-1', NULL, NULL);\
             {patch}"
        ))
        .expect("seed evidence");
    }

    fn seed_external_ref(conn: &Connection, patch: &str) {
        conn.execute_batch(&format!(
            "INSERT INTO external_refs (id, target_entity, work_item_id, task_id, stage_id, \
             attempt_id, finding_id, system, external_id, url, title, created_at_ms, \
             created_by_actor, created_by_session, created_by_harness) VALUES \
             (x'04040404040404040404040404040404', 'work_item', \
             x'05050505050505050505050505050505', NULL, NULL, NULL, NULL, 'github', \
             'acme/olorin#7', NULL, NULL, 100, 'agent-1', NULL, NULL);\
             {patch}"
        ))
        .expect("seed external ref");
    }

    #[test]
    fn a_consistent_v4_context_rows_decode() {
        let conn = Connection::open_in_memory().expect("database");
        unconstrained_v4(&conn);
        seed_finding(&conn, "");
        seed_evidence(&conn, "");
        seed_external_ref(&conn, "");
        conn.execute_batch(
            "INSERT INTO worktree_work_item_bindings (worktree_id, work_item_id, bound_at_ms, \
             bound_by_actor, bound_by_session) VALUES \
             (x'06060606060606060606060606060606', x'05050505050505050505050505050505', \
             100, 'agent-1', NULL);",
        )
        .expect("seed binding");

        let finding =
            decoded(&conn, "SELECT * FROM findings", finding_record).expect("open finding");
        assert_eq!(finding.disposition, FindingDisposition::Open);
        assert_eq!(finding.disposition_reason, None);
        assert_eq!(finding.origin, FindingOrigin::default());
        assert_eq!(finding.version, Version::INITIAL);
        assert_eq!(finding.created_at_ms.unix_millis(), 100);
        assert_eq!(finding.created_by.session.as_deref(), Some("session-1"));

        let evidence =
            decoded(&conn, "SELECT * FROM evidence", evidence_record).expect("finding evidence");
        assert_eq!(
            evidence.target,
            EvidenceTarget::Finding {
                finding_id: FindingId::from_blob(&[0x01; 16]).expect("finding id")
            }
        );
        assert_eq!(evidence.reference.as_deref(), Some("artifacts/log.txt"));
        assert_eq!(evidence.inline_text, None);

        let external = decoded(&conn, "SELECT * FROM external_refs", external_ref_record)
            .expect("work item ref");
        assert_eq!(
            external.target,
            ExternalRefTarget::WorkItem {
                work_item_id: WorkItemId::from_blob(&[0x05; 16]).expect("work item id")
            }
        );
        assert_eq!(external.external_id.as_deref(), Some("acme/olorin#7"));

        let binding = decoded(
            &conn,
            "SELECT * FROM worktree_work_item_bindings",
            worktree_binding_record,
        )
        .expect("binding");
        assert_eq!(binding.bound_at_ms.unix_millis(), 100);
        assert_eq!(binding.bound_by.actor, "agent-1");
    }

    #[test]
    fn contradictory_finding_rows_are_invalid_persisted_data() {
        let cases = [
            (
                "UPDATE findings SET disposition = 'dismissed'",
                "disposition_reason",
                "missing_disposition_reason",
            ),
            (
                "UPDATE findings SET disposition = 'deferred'",
                "disposition_reason",
                "missing_disposition_reason",
            ),
            (
                "UPDATE findings SET disposition_reason = 'because'",
                "disposition_reason",
                "unexpected_disposition_reason",
            ),
            (
                "UPDATE findings SET disposition = 'resolved', disposition_reason = ''",
                "disposition_reason",
                "empty_text",
            ),
            (
                "UPDATE findings SET disposition = 'shelved'",
                "disposition",
                "unknown_disposition",
            ),
            (
                "UPDATE findings SET description = ''",
                "description",
                "empty_text",
            ),
            ("UPDATE findings SET title = ''", "title", "empty_text"),
            (
                "UPDATE findings SET created_by_actor = ''",
                "created_by_actor",
                "empty_text",
            ),
            (
                "UPDATE findings SET updated_by_actor = ''",
                "updated_by_actor",
                "empty_text",
            ),
            (
                "UPDATE findings SET version = 0",
                "version",
                "invalid_version",
            ),
            (
                "UPDATE findings SET updated_at_ms = 99",
                "updated_at_ms",
                "updated_before_created",
            ),
            ("UPDATE findings SET id = x'0101'", "id", "id_blob_length"),
            (
                "UPDATE findings SET work_item_id = x'0102'",
                "work_item_id",
                "id_blob_length",
            ),
        ];

        for (patch, column, expected) in cases {
            let conn = Connection::open_in_memory().expect("database");
            unconstrained_v4(&conn);
            seed_finding(&conn, patch);
            let error = decoded(&conn, "SELECT * FROM findings", finding_record)
                .expect_err("the row must be rejected");
            assert_eq!(error.code(), ErrorCode::InvalidPersistedData, "{patch}");
            assert_eq!(error.details()["table"], json!("findings"), "{patch}");
            assert_eq!(error.details()["column"], json!(column), "{patch}");
            assert_eq!(error.details()["reason"], json!(expected), "{patch}");
        }
    }

    #[test]
    fn evidence_rows_with_missing_or_mismatched_payloads_are_rejected() {
        let cases = [
            (
                "UPDATE evidence SET reference = NULL",
                "reference",
                "missing_payload",
            ),
            (
                "UPDATE evidence SET reference = ''",
                "reference",
                "empty_text",
            ),
            (
                "UPDATE evidence SET inline_text = ''",
                "inline_text",
                "empty_text",
            ),
            (
                "UPDATE evidence SET target_entity = 'attempt'",
                "target_entity",
                "target_id_mismatch",
            ),
            (
                "UPDATE evidence SET attempt_id = x'07070707070707070707070707070707'",
                "target_entity",
                "target_id_mismatch",
            ),
            (
                "UPDATE evidence SET finding_id = NULL",
                "target_entity",
                "target_id_mismatch",
            ),
            (
                "UPDATE evidence SET target_entity = 'bogus'",
                "target_entity",
                "unknown_target_entity",
            ),
            ("UPDATE evidence SET kind = ''", "kind", "empty_text"),
            (
                "UPDATE evidence SET description = ''",
                "description",
                "empty_text",
            ),
            ("UPDATE evidence SET source = ''", "source", "empty_text"),
            (
                "UPDATE evidence SET created_by_actor = ''",
                "created_by_actor",
                "empty_text",
            ),
        ];

        for (patch, column, expected) in cases {
            let conn = Connection::open_in_memory().expect("database");
            unconstrained_v4(&conn);
            seed_evidence(&conn, patch);
            let error = decoded(&conn, "SELECT * FROM evidence", evidence_record)
                .expect_err("the row must be rejected");
            assert_eq!(error.code(), ErrorCode::InvalidPersistedData, "{patch}");
            assert_eq!(error.details()["table"], json!("evidence"), "{patch}");
            assert_eq!(error.details()["column"], json!(column), "{patch}");
            assert_eq!(error.details()["reason"], json!(expected), "{patch}");
        }
    }

    #[test]
    fn external_ref_rows_with_missing_or_mismatched_payloads_are_rejected() {
        let cases = [
            (
                "UPDATE external_refs SET external_id = NULL",
                "external_id",
                "missing_payload",
            ),
            ("UPDATE external_refs SET url = ''", "url", "empty_text"),
            ("UPDATE external_refs SET title = ''", "title", "empty_text"),
            (
                "UPDATE external_refs SET work_item_id = NULL",
                "target_entity",
                "target_id_mismatch",
            ),
            (
                "UPDATE external_refs SET task_id = x'08080808080808080808080808080808'",
                "target_entity",
                "target_id_mismatch",
            ),
            (
                "UPDATE external_refs SET target_entity = 'finding'",
                "target_entity",
                "target_id_mismatch",
            ),
            (
                "UPDATE external_refs SET target_entity = 'bogus'",
                "target_entity",
                "unknown_target_entity",
            ),
            (
                "UPDATE external_refs SET system = ''",
                "system",
                "empty_text",
            ),
            (
                "UPDATE external_refs SET created_by_actor = ''",
                "created_by_actor",
                "empty_text",
            ),
        ];

        for (patch, column, expected) in cases {
            let conn = Connection::open_in_memory().expect("database");
            unconstrained_v4(&conn);
            seed_external_ref(&conn, patch);
            let error = decoded(&conn, "SELECT * FROM external_refs", external_ref_record)
                .expect_err("the row must be rejected");
            assert_eq!(error.code(), ErrorCode::InvalidPersistedData, "{patch}");
            assert_eq!(error.details()["table"], json!("external_refs"), "{patch}");
            assert_eq!(error.details()["column"], json!(column), "{patch}");
            assert_eq!(error.details()["reason"], json!(expected), "{patch}");
        }
    }

    #[test]
    fn a_broken_binding_row_is_invalid_persisted_data() {
        for (patch, column, expected) in [
            (
                "UPDATE worktree_work_item_bindings SET bound_by_actor = ''",
                "bound_by_actor",
                "empty_text",
            ),
            (
                "UPDATE worktree_work_item_bindings SET worktree_id = x'0101'",
                "worktree_id",
                "id_blob_length",
            ),
            (
                "UPDATE worktree_work_item_bindings SET work_item_id = 1",
                "work_item_id",
                "unexpected_sqlite_type",
            ),
        ] {
            let conn = Connection::open_in_memory().expect("database");
            unconstrained_v4(&conn);
            conn.execute_batch(&format!(
                "INSERT INTO worktree_work_item_bindings (worktree_id, work_item_id, bound_at_ms, \
                 bound_by_actor) VALUES (x'06060606060606060606060606060606', \
                 x'05050505050505050505050505050505', 100, 'agent-1');\
                 {patch}"
            ))
            .expect("seed binding");
            let error = decoded(
                &conn,
                "SELECT * FROM worktree_work_item_bindings",
                worktree_binding_record,
            )
            .expect_err("the row must be rejected");
            assert_eq!(error.code(), ErrorCode::InvalidPersistedData, "{patch}");
            assert_eq!(
                error.details()["table"],
                json!("worktree_work_item_bindings"),
                "{patch}"
            );
            assert_eq!(error.details()["column"], json!(column), "{patch}");
            assert_eq!(error.details()["reason"], json!(expected), "{patch}");
        }
    }
}
