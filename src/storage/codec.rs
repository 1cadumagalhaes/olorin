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
use crate::ids::{RepositoryId, StageId, TaskId, WorkItemId, WorktreeId};
use crate::models::{
    ActorMetadata, GitLocation, PhysicalGitContext, RepositoryRecord, StageDependency, StageRecord,
    TaskRecord, WorkItemRecord, WorktreeRecord,
};
use crate::time::Timestamp;
use crate::version::Version;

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

fn worktree_id(row: &Row<'_>, table: &str, column: &str) -> Result<WorktreeId, OlorError> {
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

fn required_text(row: &Row<'_>, table: &str, column: &str) -> Result<String, OlorError> {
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
