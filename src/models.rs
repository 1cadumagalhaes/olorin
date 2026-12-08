//! Shared domain DTOs that cross lane boundaries.
//!
//! Everything here is frozen by `docs/implementation-contract.md`: storage
//! persists these records, discovery produces [`PhysicalGitContext`], and the
//! CLI/status lane composes them into [`StatusReport`],
//! [`RepositoryInspection`] and [`RegistrationOutcome`]. Fields are never
//! omitted from JSON (`Option` serializes as `null`) except internal-only
//! metadata explicitly marked with `serde(skip)`.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::VerificationClass;
use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{
    AttemptId, ClaimId, EvidenceId, ExternalRefId, FindingId, PolicySnapshotId, RepositoryId,
    StageId, TaskId, VerificationBaselineId, VerificationRunId, VerificationWaiverId, WorkItemId,
    WorktreeId,
};
use crate::time::{LeaseDuration, SnoozeDuration, Timestamp};
use crate::version::{Generation, Version};

/// Maximum accepted length for advisory identity fields (actor/session/harness).
pub const MAX_IDENTITY_FIELD_BYTES: usize = 200;

/// Maximum accepted length of a work item title or task title, in bytes.
pub const MAX_TITLE_BYTES: usize = 200;

/// Maximum accepted length of a work item description, in bytes.
pub const MAX_DESCRIPTION_BYTES: usize = 8192;

/// Maximum accepted length of an operational reason (failure, block, rejection, closure, release).
pub const MAX_REASON_BYTES: usize = 4096;

/// Maximum accepted length of an evidence kind token, in bytes.
pub const MAX_EVIDENCE_KIND_BYTES: usize = 64;

/// Maximum accepted length of an evidence reference or external URL, in bytes.
pub const MAX_REFERENCE_BYTES: usize = 2048;

/// Maximum accepted length of short inline evidence text, in bytes.
pub const MAX_INLINE_EVIDENCE_BYTES: usize = 4096;

/// Maximum accepted length of an evidence provenance source label, in bytes.
pub const MAX_SOURCE_BYTES: usize = 200;

/// Maximum accepted length of an external reference system token, in bytes.
pub const MAX_EXTERNAL_SYSTEM_BYTES: usize = 64;

/// Maximum accepted length of an external reference identifier, in bytes.
pub const MAX_EXTERNAL_ID_BYTES: usize = 200;

/// Advisory caller identity. Olorin records it; it never authenticates anyone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorMetadata {
    pub actor: String,
    pub session: Option<String>,
    pub harness: Option<String>,
}

/// Persisted reason and actor metadata for an active or expired deferral.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferralRecord {
    pub reason: String,
    pub until_ms: Option<Timestamp>,
    pub deferred_at_ms: Timestamp,
    pub deferred_by: ActorMetadata,
}

impl DeferralRecord {
    pub fn is_active_at(&self, now: Timestamp) -> bool {
        self.until_ms.is_none_or(|until| now < until)
    }
}

impl ActorMetadata {
    pub fn parse(
        actor: impl Into<String>,
        session: Option<String>,
        harness: Option<String>,
    ) -> Result<Self, OlorError> {
        Ok(Self {
            actor: validate_identity_field("actor", &actor.into())?,
            session: session
                .map(|value| validate_identity_field("session", &value))
                .transpose()?,
            harness: harness
                .map(|value| validate_identity_field("harness", &value))
                .transpose()?,
        })
    }
}

fn validate_identity_field(field: &str, value: &str) -> Result<String, OlorError> {
    if value.is_empty() {
        return Err(OlorError::usage(format!("{field} must not be empty")));
    }
    if value.len() > MAX_IDENTITY_FIELD_BYTES {
        return Err(OlorError::usage(format!(
            "{field} must be at most {MAX_IDENTITY_FIELD_BYTES} bytes, found {}",
            value.len()
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(OlorError::usage(format!(
            "{field} must not contain control characters"
        )));
    }
    if value.trim() != value {
        return Err(OlorError::usage(format!(
            "{field} must not start or end with whitespace"
        )));
    }
    Ok(value.to_owned())
}

/// Convert a filesystem path into canonical text.
///
/// Paths are stored and compared as UTF-8 text. A non-UTF-8 path is reported as
/// a structured usage error instead of being lossily converted.
pub fn path_to_text(path: &Path) -> Result<String, OlorError> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        OlorError::usage(format!(
            "path is not valid UTF-8 and cannot be stored: {}",
            path.display()
        ))
    })
}

/// Strip the parts of a remote URL that routinely carry secrets.
///
/// The userinfo of a scheme URL (`https://user:token@host/…`) and any
/// `?query`/`#fragment` are removed before a remote is returned or persisted.
/// Path components are kept, so a URL can still point at a sensitive location
/// (`file:///srv/secret-project`) — a remote is a hint, never identity, and it is
/// never printed as if it were safe. Local paths (including paths with spaces)
/// and scp-style URLs pass through unchanged.
pub fn sanitize_remote_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let tail = &rest[authority_end..];
    let host = authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(authority);
    let tail = tail
        .find(['?', '#'])
        .map(|index| &tail[..index])
        .unwrap_or(tail);
    format!("{scheme}://{host}{tail}")
}

/// A configured Git remote. Not identity; a clue only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteRef {
    pub name: String,
    pub url: String,
}

/// Physical Git facts discovered read-only from the filesystem.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitLocation {
    /// A normal checkout or a linked worktree. `linked` is true when
    /// `git_dir != git_common_dir`.
    Worktree {
        root: String,
        git_dir: String,
        git_common_dir: String,
        linked: bool,
        branch: Option<String>,
        head_commit: Option<String>,
    },
    /// A bare repository: no working tree, no worktree record.
    Bare {
        git_dir: String,
        head_commit: Option<String>,
    },
    /// The inspected path is not inside any Git repository.
    NotGit,
}

/// Result of read-only physical inspection. Never produced by opening SQLite.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhysicalGitContext {
    /// Canonical absolute path that was inspected (file or directory).
    pub input_path: String,
    pub location: GitLocation,
    /// Configured remotes, sorted by name. Empty when there are none.
    pub remotes: Vec<RemoteRef>,
}

impl PhysicalGitContext {
    /// Canonical `git-common-dir`: the registry identity key of the local Git
    /// storage instance. `None` when the path is not a Git repository.
    pub fn git_common_dir(&self) -> Option<&str> {
        match &self.location {
            GitLocation::Worktree { git_common_dir, .. } => Some(git_common_dir),
            GitLocation::Bare { git_dir, .. } => Some(git_dir),
            GitLocation::NotGit => None,
        }
    }

    /// Canonical per-checkout Git directory (`--absolute-git-dir`).
    pub fn git_dir(&self) -> Option<&str> {
        match &self.location {
            GitLocation::Worktree { git_dir, .. } | GitLocation::Bare { git_dir, .. } => {
                Some(git_dir)
            }
            GitLocation::NotGit => None,
        }
    }

    /// Canonical working-tree root. `None` for bare repositories and non-Git paths.
    pub fn worktree_root(&self) -> Option<&str> {
        match &self.location {
            GitLocation::Worktree { root, .. } => Some(root),
            GitLocation::Bare { .. } | GitLocation::NotGit => None,
        }
    }

    pub fn is_bare(&self) -> bool {
        matches!(&self.location, GitLocation::Bare { .. })
    }

    pub fn is_linked_worktree(&self) -> bool {
        matches!(&self.location, GitLocation::Worktree { linked: true, .. })
    }

    /// Only a worktree or a bare repository can be registered.
    pub fn is_registrable(&self) -> bool {
        !matches!(&self.location, GitLocation::NotGit)
    }

    pub fn remote_urls(&self) -> impl Iterator<Item = &str> {
        self.remotes.iter().map(|remote| remote.url.as_str())
    }
}

/// One work item: an objective that spans zero or more registered repositories.
///
/// `version` is the optimistic-concurrency version of the work item row. Phase 2
/// records no verb that edits a work item, so it is always `Version::INITIAL`
/// when read; the column exists so the first edit verb does not need new DDL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemRecord {
    pub id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
    pub version: Version,
    pub created_at_ms: Timestamp,
}

/// Request for one explicit `olor work create` call.
///
/// `repository_ids` are ids of repositories that are **already registered**.
/// Order and duplicates carry no meaning: the canonical request sorts and
/// deduplicates them. An unknown id is rejected; nothing is created or bound.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateWorkItemRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub title: String,
    pub description: Option<String>,
    pub repository_ids: Vec<RepositoryId>,
}

/// Result of an explicit work item creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateWorkItemOutcome {
    pub work_item: WorkItemRecord,
    /// Associated repositories, sorted by `canonical_git_common_dir`.
    pub repositories: Vec<RepositoryRecord>,
    /// Internal marker, excluded from JSON so replay returns the same result.
    #[serde(skip)]
    pub replayed: bool,
}

/// One work item together with its associated repositories and explicitly bound worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemDetail {
    pub work_item: WorkItemRecord,
    /// Associated repositories, sorted by `canonical_git_common_dir`.
    pub repositories: Vec<RepositoryRecord>,
    /// Explicitly bound worktree ids, sorted by canonical id.
    #[serde(default)]
    pub bound_worktree_ids: Vec<WorktreeId>,
    /// First page of tasks ordered by `(created_at_ms, id)`; no nested cursor
    /// is exposed, so this is always the first page.
    #[serde(default)]
    pub tasks: Vec<TaskSummary>,
    /// Exact number of tasks in this work item, computed with SQL aggregation.
    #[serde(default)]
    pub tasks_total: i64,
    /// Whether more tasks exist beyond the returned first page.
    #[serde(default)]
    pub tasks_has_more: bool,
}

/// Scope of a repository-aware listing (`work list`, `task list`, `finding list`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListScope {
    Repository,
    #[default]
    Global,
}

impl ListScope {
    /// Derive the explicit scope tag from the resolved repository filter.
    pub const fn from_repository(repository_id: Option<RepositoryId>) -> Self {
        match repository_id {
            Some(_) => Self::Repository,
            None => Self::Global,
        }
    }
}

/// Payload of `olor work list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkItemList {
    pub scope: ListScope,
    pub repository_id: Option<RepositoryId>,
    /// Ordered by id.
    pub work_items: Vec<WorkItemDetail>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub limit: i64,
}

/// Validate a work item or task title.
///
/// Non-empty, at most [`MAX_TITLE_BYTES`] bytes, no control characters, and no
/// leading or trailing whitespace. Returns the value unchanged so callers can
/// store exactly what was validated.
pub fn validate_title(title: &str) -> Result<String, OlorError> {
    validate_text("title", title, MAX_TITLE_BYTES, false)?;
    Ok(title.to_owned())
}

/// Validate an optional description.
///
/// `None` stays `None`. Otherwise non-empty, at most
/// [`MAX_DESCRIPTION_BYTES`] bytes, newlines and tabs allowed, no other control
/// characters, and no leading or trailing whitespace.
pub fn validate_description(description: Option<&str>) -> Result<Option<String>, OlorError> {
    match description {
        None => Ok(None),
        Some(text) => {
            validate_text("description", text, MAX_DESCRIPTION_BYTES, true)?;
            Ok(Some(text.to_owned()))
        }
    }
}

/// Validate a required operational reason (failed, blocked, rejected, failed/cancelled task).
///
/// Non-empty, at most [`MAX_REASON_BYTES`] bytes, newlines and tabs allowed, no
/// other control characters, and no leading or trailing whitespace.
pub fn validate_reason(reason: &str) -> Result<String, OlorError> {
    validate_text("reason", reason, MAX_REASON_BYTES, true)?;
    Ok(reason.to_owned())
}

/// Validate an optional operational reason.
pub fn validate_optional_reason(reason: Option<&str>) -> Result<Option<String>, OlorError> {
    match reason {
        None => Ok(None),
        Some(text) => Ok(Some(validate_reason(text)?)),
    }
}

/// Validate a required operational unblock action for a blocked submission.
///
/// Non-empty, at most [`MAX_REASON_BYTES`] bytes, newlines and tabs allowed, no
/// other control characters, and no leading or trailing whitespace.
pub fn validate_unblock_action(action: &str) -> Result<String, OlorError> {
    validate_text("unblock_action", action, MAX_REASON_BYTES, true)?;
    Ok(action.to_owned())
}

/// Validate an evidence kind token (1–64 bytes, ASCII alphanumeric + `-`, `_`, `.`, `:`).
pub fn validate_evidence_kind(kind: &str) -> Result<String, OlorError> {
    validate_token("kind", kind, MAX_EVIDENCE_KIND_BYTES, true)?;
    Ok(kind.to_owned())
}

/// Validated artifact URI, digest, and media type.
pub type ValidatedEvidenceArtifact = (Option<String>, Option<String>, Option<String>);

/// Validate artifact evidence and its tier-kind pairing.
pub fn validate_evidence_artifact(
    kind: &str,
    uri: Option<&str>,
    sha256: Option<&str>,
    media_type: Option<&str>,
) -> Result<ValidatedEvidenceArtifact, OlorError> {
    if uri.is_some() != sha256.is_some() {
        return Err(
            OlorError::usage("--artifact and --sha256 must be provided together").with_detail(
                "field",
                serde_json::json!(if uri.is_none() { "artifact" } else { "sha256" }),
            ),
        );
    }
    if media_type.is_some() && uri.is_none() {
        return Err(
            OlorError::usage("--media-type requires --artifact and --sha256")
                .with_detail("field", serde_json::json!("media_type")),
        );
    }
    let tier = matches!(kind, "frame" | "measurement" | "artifact");
    if tier && uri.is_none() {
        return Err(
            OlorError::usage("this evidence kind requires --artifact and --sha256")
                .with_detail("field", serde_json::json!("artifact")),
        );
    }
    if !tier && uri.is_some() {
        return Err(OlorError::usage(
            "--artifact is only valid for frame, measurement, or artifact evidence",
        )
        .with_detail("field", serde_json::json!("kind")));
    }
    let uri = uri
        .map(|value| validate_reference("artifact", value))
        .transpose()?;
    let digest = sha256
        .map(|value| {
            if value.len() != 64 || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(OlorError::usage(
                    "sha256 must contain exactly 64 hexadecimal characters",
                )
                .with_detail("field", serde_json::json!("sha256")));
            }
            Ok(value.to_ascii_lowercase())
        })
        .transpose()?;
    let media = media_type
        .map(|v| validate_reference("media_type", v))
        .transpose()?;
    Ok((uri, digest, media))
}

/// Validate an external reference system token (1–64 bytes, ASCII alphanumeric + `-`, `_`, `.`).
pub fn validate_external_system(system: &str) -> Result<String, OlorError> {
    validate_token("system", system, MAX_EXTERNAL_SYSTEM_BYTES, false)?;
    Ok(system.to_owned())
}

/// Validate a single-line external reference or URL (1–2048 bytes, no control chars or edge whitespace).
pub fn validate_reference(field: &str, value: &str) -> Result<String, OlorError> {
    validate_text(field, value, MAX_REFERENCE_BYTES, false)?;
    Ok(value.to_owned())
}

/// Validate short inline evidence text (1–4096 bytes, newlines and tabs allowed).
pub fn validate_inline_evidence(value: &str) -> Result<String, OlorError> {
    validate_text("inline_text", value, MAX_INLINE_EVIDENCE_BYTES, true)?;
    Ok(value.to_owned())
}

/// Validate an evidence provenance source string (1–200 bytes, single-line).
pub fn validate_source(value: &str) -> Result<String, OlorError> {
    validate_text("source", value, MAX_SOURCE_BYTES, false)?;
    Ok(value.to_owned())
}

/// Validate an external reference identifier (1–200 bytes, single-line).
pub fn validate_external_id(value: &str) -> Result<String, OlorError> {
    validate_text("external_id", value, MAX_EXTERNAL_ID_BYTES, false)?;
    Ok(value.to_owned())
}

fn validate_token(
    field: &str,
    value: &str,
    max_bytes: usize,
    allow_colon: bool,
) -> Result<(), OlorError> {
    if value.is_empty() {
        return Err(usage_field(field, format!("{field} must not be empty")));
    }
    if value.len() > max_bytes {
        return Err(usage_field(
            field,
            format!(
                "{field} must be at most {max_bytes} bytes, found {}",
                value.len()
            ),
        ));
    }
    let valid = value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_' | b'.')
            || (allow_colon && byte == b':')
    });
    if !valid {
        let allowed = if allow_colon {
            "ASCII letters, digits, `-`, `_`, `.`, or `:`"
        } else {
            "ASCII letters, digits, `-`, `_`, or `.`"
        };
        return Err(usage_field(
            field,
            format!("{field} must contain only {allowed}"),
        ));
    }
    Ok(())
}

fn validate_text(
    field: &str,
    value: &str,
    max_bytes: usize,
    allow_line_breaks: bool,
) -> Result<(), OlorError> {
    if value.is_empty() {
        return Err(usage_field(field, format!("{field} must not be empty")));
    }
    if value.len() > max_bytes {
        return Err(usage_field(
            field,
            format!(
                "{field} must be at most {max_bytes} bytes, found {}",
                value.len()
            ),
        ));
    }
    let has_forbidden_control = value.chars().any(|character| {
        let allowed = allow_line_breaks && matches!(character, '\n' | '\t');
        character.is_control() && !allowed
    });
    if has_forbidden_control {
        return Err(usage_field(
            field,
            format!("{field} must not contain control characters"),
        ));
    }
    if value.trim() != value {
        return Err(usage_field(
            field,
            format!("{field} must not start or end with whitespace"),
        ));
    }
    Ok(())
}

fn usage_field(field: &str, message: String) -> OlorError {
    OlorError::usage(message).with_detail("field", serde_json::json!(field))
}

/// One task: a unit of work inside a work item, with a task-local stage graph.
///
/// The acting caller of `task create` is the initial owner. `editors` never
/// contains the owner: ownership already carries edit rights, so a stored editor
/// entry would be redundant state that could drift.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: TaskId,
    pub work_item_id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
    pub owner: String,
    /// Explicit default approver; `None` means "fall back to the owner".
    pub default_approver: Option<String>,
    /// Additional editors, sorted by byte order; never contains the owner.
    pub editors: Vec<String>,
    pub version: Version,
    pub created_at_ms: Timestamp,
}

/// One stage definition of a task-local graph.
///
/// The task slice only reads and decodes this type, so `task show` reports the
/// rows that really exist. Every mutation of a stage belongs to the stage slice
/// (`docs/phase-2-contract.md` §8); no stub for it lives here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageRecord {
    pub id: StageId,
    pub task_id: TaskId,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    /// Explicit approver override; `None` inherits task default, then owner.
    pub approver: Option<String>,
    pub definition_revision: Version,
    pub version: Version,
    pub created_at_ms: Timestamp,
}

/// One stored edge of a task-local dependency graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageDependency {
    pub stage_id: StageId,
    pub depends_on_stage_id: StageId,
    pub created_at_ms: Timestamp,
}

/// Request for one explicit `olor task create` call.
///
/// The caller of creation becomes the owner; nothing about acceptance, claims or
/// execution is created. `simple` is the stage-slice shortcut: exactly one
/// required stage, derived from the task's title and description, in the same
/// SQLite transaction and under the same receipt. The flag is additive and
/// defaults to `false`, so a normal request keeps the canonical bytes and wire
/// JSON it shipped with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTaskRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub work_item_id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
    #[serde(default)]
    pub simple: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_approver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_snapshot: Option<TaskPolicySnapshotCapture>,
}

/// Frozen configuration material to capture atomically with a task's initial graph.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPolicySnapshotCapture {
    pub config_digest: String,
    pub source_path: String,
    #[serde(default)]
    pub source_revision: Option<String>,
    pub selected_template: String,
    pub resolved_graph: serde_json::Value,
    pub resolved_policy: serde_json::Value,
}

/// Request to refresh a task's immutable policy snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPolicyRefreshRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub expected_version: Version,
    pub reason: String,
    pub policy_snapshot: TaskPolicySnapshotCapture,
}

/// Result of refreshing a task policy snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPolicyRefreshOutcome {
    pub task_id: TaskId,
    pub task_version: Version,
    pub previous_revision: Option<i64>,
    pub policy_snapshot: TaskPolicySnapshotSummary,
    pub previous_config_digest: Option<String>,
    pub captured_at_ms: Timestamp,
    #[serde(skip)]
    pub replayed: bool,
}

/// One decoded immutable `task_policy_snapshots` row.
///
/// `resolved_graph` carries the complete stage graph plus the
/// `stage_id_by_key` map frozen at capture time; `resolved_policy` carries the
/// acceptance policy, resolved verifier definitions, pinned baselines and
/// applicable waiver rules. Both are read back only inside a verification
/// preflight or the read-only gate; no module re-derives them from live config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPolicySnapshotRecord {
    pub id: PolicySnapshotId,
    pub task_id: TaskId,
    pub revision: i64,
    pub config_digest: String,
    pub previous_config_digest: Option<String>,
    pub source_path: String,
    pub source_revision: Option<String>,
    pub selected_template: String,
    pub resolved_graph: serde_json::Value,
    pub resolved_policy: serde_json::Value,
    pub captured_at_ms: Timestamp,
    pub captured_by: ActorMetadata,
    pub refresh_reason: Option<String>,
}

/// Public reference to an immutable task policy revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskPolicySnapshotSummary {
    pub id: PolicySnapshotId,
    pub revision: i64,
    pub config_digest: String,
    pub selected_template: String,
}

/// Result of an explicit task creation.
///
/// `stages` is empty for the normal form and omitted from JSON then, so an old
/// receipt decodes into this type and re-serializes to the same bytes it stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateTaskOutcome {
    pub task: TaskRecord,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<StageRecord>,
    /// Populated only by `--simple --claim`; omitted otherwise so v2 receipts
    /// keep their exact wire bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub initial_claim: Option<ClaimExecutionOutcome>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<StageDependency>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub key_to_stage_id: BTreeMap<String, StageId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_snapshot: Option<TaskPolicySnapshotSummary>,
    /// Internal marker, excluded from JSON so replay returns the same result.
    #[serde(skip)]
    pub replayed: bool,
}

/// Result of a task role-metadata mutation.
///
/// `applied = false` is the successful no-op of `docs/phase-2-contract.md`
/// §10.4: the effective state did not change, so no version advanced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskEditOutcome {
    pub task: TaskRecord,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor task editors set`.
///
/// `add` and `remove` are validated actor names. Adding an actor that is already
/// an editor, or removing one that is not, changes nothing by itself; an actor in
/// both lists is ambiguous intent and is rejected rather than guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTaskEditorsRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub add: Vec<String>,
    pub remove: Vec<String>,
    pub expected_version: Version,
}

/// Request for `olor task approver set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTaskApproverRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    /// `None` clears the default approver, so resolution falls back to the owner.
    pub approver: Option<String>,
    pub expected_version: Version,
}

/// Request for one explicit `olor stage add` call.
///
/// `stage add` is a task-graph edit: `expected_task_version` protects the task
/// version, and the new stage starts at `version = 1`, `definition_revision = 1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub expected_task_version: Version,
}

/// Request for one explicit `olor stage edit` call.
///
/// Local definition changes compare and advance **stage** version only; other
/// stages and the task version are untouched. `None` fields mean "unchanged",
/// except `description`, where `None` plus `clear_description = false` also
/// means unchanged and `clear_description = true` removes the description.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub title: Option<String>,
    pub description: Option<String>,
    pub clear_description: bool,
    pub required: Option<bool>,
    pub expected_stage_version: Version,
}

/// Request for one explicit `olor stage approver set` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageApproverRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    /// `None` clears the override, so resolution falls back to the task default
    /// and then to the owner.
    pub approver: Option<String>,
    pub expected_stage_version: Version,
}

/// Request for one explicit `olor stage remove` call.
///
/// Removal compares **both** versions: a task-version bump alone can destroy a
/// stage definition edit the caller has not seen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub expected_task_version: Version,
    pub expected_stage_version: Version,
}

/// Request for one explicit `olor stage depends add` call.
///
/// An edge is `(stage_id, depends_on_stage_id)`: the stage waits for the
/// predecessor. Both endpoints must belong to the same task, and the edge
/// constrains the order regardless of the predecessor's `required` flag. Edge
/// changes are task-graph edits: they compare and advance **task** version.
///
/// Adding an edge that is already stored is `conflict`/`duplicate_dependency`,
/// never a no-op (`docs/phase-2-contract.md` §10.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddStageDependencyRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub depends_on_stage_id: StageId,
    pub expected_task_version: Version,
}

/// Request for one explicit `olor stage depends remove` call.
///
/// Same fields and version boundary as [`AddStageDependencyRequest`]. Removing
/// an edge that is not stored is `not_found`/`dependency_not_found`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveStageDependencyRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub depends_on_stage_id: StageId,
    pub expected_task_version: Version,
}

/// Result of a stage mutation.
///
/// `stage = None` after removal. `task_version` is the task version after the
/// operation: advanced by `add`/`remove`, unchanged by local edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageEditOutcome {
    pub stage: Option<StageRecord>,
    pub task_version: Version,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}

/// One stage with its incident dependency edges, read from one snapshot.
///
/// `dependencies` holds every stored edge with this stage on either endpoint,
/// ordered by `stage_id` then `depends_on_stage_id`, so `stage show` answers
/// "what would block removal" without a second query per edge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageDetail {
    pub stage: StageRecord,
    pub dependencies: Vec<StageDependency>,
    /// Who may accept this stage right now: stage override, then the task's
    /// explicit default, then the owner (§11). Read-only convenience: it grants
    /// no edit right.
    pub effective_approver: String,
    pub task_status: TaskStatus,
    pub state: StageExecutionState,
    pub eligible: bool,
    pub assignee: Option<String>,
    pub superseded_by: Option<StageId>,
    pub open_claim: Option<ClaimRecord>,
    /// Ordered by `attempt_number` ascending.
    pub attempts: Vec<AttemptRecord>,
    pub deferral: Option<DeferralRecord>,
    pub blocker_reason: Option<String>,
}

/// One task with its graph and execution summary, read from one SQLite snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskDetail {
    pub task: TaskRecord,
    pub deferral: Option<DeferralRecord>,
    /// Ordered by `created_at_ms`, then id.
    pub stages: Vec<StageRecord>,
    /// Ordered by `stage_id`, then `depends_on_stage_id`.
    pub dependencies: Vec<StageDependency>,
    pub status: TaskStatus,
    /// Canonical ascending list of currently eligible stage ids.
    pub eligible_stage_ids: Vec<StageId>,
    /// Execution summary for every stage, in the same order as `stages`.
    pub stage_states: Vec<StageExecutionSummary>,
}

/// Validate an advisory actor name (task owner, editor, approver).
///
/// Same rules as every advisory identity field: non-empty, at most
/// [`MAX_IDENTITY_FIELD_BYTES`] bytes, no control characters, no leading or
/// trailing whitespace. Olorin records responsibility; it never authenticates.
pub fn validate_actor(actor: &str) -> Result<String, OlorError> {
    validate_identity_field("actor", actor)
}

/// One registered logical repository: a local Git storage instance.
///
/// `canonical_git_common_dir` identifies the storage instance of *known local
/// checkouts*. It cannot and does not infer that two clones of the same remote
/// are the same logical repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryRecord {
    pub id: RepositoryId,
    pub canonical_git_common_dir: String,
    pub created_at_ms: Timestamp,
}

/// One registered physical checkout belonging to a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeRecord {
    pub id: WorktreeId,
    pub repository_id: RepositoryId,
    pub canonical_path: String,
    pub git_dir: String,
    pub linked: bool,
    pub branch: Option<String>,
    pub head_commit: Option<String>,
    pub registered_at_ms: Timestamp,
}

/// Registry request for one explicit `olor repo register` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterRepositoryRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub context: PhysicalGitContext,
}

/// Result of an explicit registration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistrationOutcome {
    pub repository: RepositoryRecord,
    /// Every registered worktree of this repository, sorted by `canonical_path`.
    pub worktrees: Vec<WorktreeRecord>,
    /// Internal marker, excluded from JSON so replay returns the same result.
    #[serde(skip)]
    pub replayed: bool,
}

/// One repository together with its registered worktrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryDetail {
    pub repository: RepositoryRecord,
    pub worktrees: Vec<WorktreeRecord>,
}

/// Payload of `olor repo list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryList {
    /// Sorted by `canonical_git_common_dir`.
    pub repositories: Vec<RepositoryDetail>,
}

/// Real row counts and schema state of an opened database.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageSummary {
    pub db_path: String,
    pub schema_version: i64,
    pub repositories: i64,
    pub worktrees: i64,
}

/// Storage state as reported by read-only inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum StorageStatus {
    /// No database file exists. Nothing was created.
    NotInitialized { db_path: String },
    /// Current schema; counts are real row counts.
    Current {
        db_path: String,
        schema_version: i64,
        repositories: i64,
        worktrees: i64,
    },
    /// Older schema. Reads never migrate; an explicit write path must.
    MigrationRequired {
        db_path: String,
        found_version: i64,
        required_version: i64,
    },
    /// Newer schema written by another Olorin version.
    SchemaTooNew {
        db_path: String,
        found_version: i64,
        supported_version: i64,
    },
}

/// Outcome of `olor migrate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MigrateOutcome {
    pub applied: bool,
    pub from: Option<i64>,
    pub to: i64,
    pub reason: Option<String>,
}

/// How a physical context relates to the registry. Never writes anything.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ContextResolution {
    /// Resolution could not be attempted; `reason` is a stable snake_case code
    /// such as `not_a_git_repository`, `storage_not_initialized`,
    /// `migration_required` or `schema_too_new`.
    Unavailable { reason: String },
    /// Registrable Git context with no registry match.
    Unregistered,
    /// Exact identity match on canonical `git-common-dir`.
    ///
    /// `worktree` is `None` when this checkout has not been registered yet
    /// (for example a newly created linked worktree). Reads never register it.
    Registered {
        repository: RepositoryRecord,
        worktree: Option<WorktreeRecord>,
        worktrees: Vec<WorktreeRecord>,
    },
    /// Registry matches exist but none is an identity match, so the caller must
    /// choose explicitly. Remote URL equality is never treated as identity.
    NeedsSelection { candidates: Vec<ContextCandidate> },
}

/// A registered repository offered for explicit selection. Candidates exist
/// only because a remote URL matched; remote equality is never identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextCandidate {
    pub repository: RepositoryRecord,
    /// Remote URLs of the inspected context that this repository also has
    /// configured, sorted and deduplicated.
    pub matched_remote_urls: Vec<String>,
    pub worktrees: Vec<WorktreeRecord>,
}

/// Concise repo-aware workflow status embedded in `olor status`.
///
/// `summary` is `Some` only when storage is current and the inspected path
/// resolved to a registered repository; otherwise `None` (no counts are ever
/// fabricated for missing, unregistered, or ambiguous contexts).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStatus {
    pub implemented: bool,
    pub summary: Option<RepositoryWorkflowSummary>,
}

/// Payload of `olor status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusReport {
    pub git: PhysicalGitContext,
    pub context: ContextResolution,
    pub storage: StorageStatus,
    pub workflow: WorkflowStatus,
}

/// Payload of `olor repo inspect`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryInspection {
    pub git: PhysicalGitContext,
    pub context: ContextResolution,
}

// ---------------------------------------------------------------------------
// Phase 3 — Execution correctness DTOs (`docs/phase-3-contract.md`)
// ---------------------------------------------------------------------------

/// Terminal or open lifecycle status of a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum TaskStatus {
    Open,
    Completed {
        reason: Option<String>,
        closed_at_ms: Timestamp,
        closed_by: ActorMetadata,
    },
    Failed {
        reason: String,
        closed_at_ms: Timestamp,
        closed_by: ActorMetadata,
    },
    Cancelled {
        reason: String,
        closed_at_ms: Timestamp,
        closed_by: ActorMetadata,
    },
}

impl TaskStatus {
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }

    pub const fn state_name(&self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Completed { .. } => "completed",
            Self::Failed { .. } => "failed",
            Self::Cancelled { .. } => "cancelled",
        }
    }
}

/// Terminal outcome requested by `task complete` / `task fail` / `task cancel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskClosureOutcomeKind {
    Completed,
    Failed,
    Cancelled,
}

impl TaskClosureOutcomeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// Review state of a `succeeded` attempt submission.
///
/// Only exists inside [`AttemptSubmission::Succeeded`], so `Failed + Accepted`
/// is unrepresentable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ReviewState {
    PendingReview,
    Accepted {
        reason: Option<String>,
        reviewed_at_ms: Timestamp,
        reviewed_by: ActorMetadata,
    },
    Rejected {
        reason: String,
        reviewed_at_ms: Timestamp,
        reviewed_by: ActorMetadata,
    },
}

/// Execution outcome of a submitted attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum AttemptSubmission {
    Succeeded {
        reason: Option<String>,
        submitted_at_ms: Timestamp,
        review: ReviewState,
    },
    Failed {
        reason: String,
        submitted_at_ms: Timestamp,
    },
    Blocked {
        reason: String,
        submitted_at_ms: Timestamp,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blocker: Option<BlockerClass>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        unblock_action: Option<String>,
    },
}

/// Why an unsubmitted active attempt was administratively closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptInterruptionReason {
    ClaimReleased,
    ClaimRecovered,
    ClaimTransferred,
    TaskCompleted,
    TaskFailed,
    TaskCancelled,
}

impl AttemptInterruptionReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaimReleased => "claim_released",
            Self::ClaimRecovered => "claim_recovered",
            Self::ClaimTransferred => "claim_transferred",
            Self::TaskCompleted => "task_completed",
            Self::TaskFailed => "task_failed",
            Self::TaskCancelled => "task_cancelled",
        }
    }
}

/// Administrative lifecycle of an attempt, distinct from execution outcomes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "lifecycle", rename_all = "snake_case")]
pub enum AttemptLifecycle {
    Active,
    Interrupted {
        interruption_reason: AttemptInterruptionReason,
        reason: Option<String>,
        interrupted_at_ms: Timestamp,
        interrupted_by: ActorMetadata,
    },
    Submitted {
        submission: AttemptSubmission,
    },
}

/// Immutable snapshot of the stage definition captured when an attempt starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageDefinitionSnapshot {
    pub definition_revision: Version,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
}

/// Classification used when parking a submitted attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockerClass {
    External,
    Deprioritized,
    Failed,
}

impl BlockerClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::Deprioritized => "deprioritized",
            Self::Failed => "failed",
        }
    }
}

/// Persisted external blocker metadata, injected by the batch attempt loader.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockerRecord {
    pub class: BlockerClass,
    pub unblock_action: String,
    pub recorded_at_ms: Timestamp,
    pub recorded_by: ActorMetadata,
}

/// One immutable execution attempt of a stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRecord {
    pub id: AttemptId,
    pub stage_id: StageId,
    pub task_id: TaskId,
    pub attempt_number: Version,
    pub claim_id: ClaimId,
    pub generation: Generation,
    pub executor: ActorMetadata,
    pub definition: StageDefinitionSnapshot,
    pub started_at_ms: Timestamp,
    pub state: AttemptLifecycle,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocker: Option<BlockerRecord>,
    #[serde(default)]
    pub evidence_waived: bool,
}

impl AttemptRecord {
    pub fn is_accepted(&self) -> bool {
        matches!(
            &self.state,
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Succeeded {
                    review: ReviewState::Accepted { .. },
                    ..
                }
            }
        )
    }

    pub fn is_pending_review(&self) -> bool {
        matches!(
            &self.state,
            AttemptLifecycle::Submitted {
                submission: AttemptSubmission::Succeeded {
                    review: ReviewState::PendingReview,
                    ..
                }
            }
        )
    }
}

/// Why an exclusive claim ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimEndReason {
    Submitted,
    Released,
    Recovered,
    Transferred,
    TaskCompleted,
    TaskFailed,
    TaskCancelled,
}

impl ClaimEndReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Released => "released",
            Self::Recovered => "recovered",
            Self::Transferred => "transferred",
            Self::TaskCompleted => "task_completed",
            Self::TaskFailed => "task_failed",
            Self::TaskCancelled => "task_cancelled",
        }
    }
}

/// Current derived state of a claim. `Active` vs `Stale` is derived from `now`
/// and `expires_at_ms` whenever the claim has not ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ClaimStatus {
    Active,
    Stale,
    Ended {
        end_reason: ClaimEndReason,
        ended_at_ms: Timestamp,
        ended_by: ActorMetadata,
    },
}

/// One exclusive execution claim on a stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimRecord {
    pub id: ClaimId,
    pub stage_id: StageId,
    pub task_id: TaskId,
    pub attempt_id: AttemptId,
    pub generation: Generation,
    pub holder: ActorMetadata,
    pub lease_ms: LeaseDuration,
    pub acquired_at_ms: Timestamp,
    pub renewed_at_ms: Option<Timestamp>,
    pub expires_at_ms: Timestamp,
    pub status: ClaimStatus,
}

/// Derived execution state of one stage inside its task.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageExecutionState {
    BlockedByDependencies,
    Eligible,
    Claimed,
    Stale,
    Submitted,
    Accepted,
    Superseded,
    TaskClosed,
    Deferred,
    ExternallyBlocked,
}

impl StageExecutionState {
    /// Stable wire spelling of the state, identical to its JSON form.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BlockedByDependencies => "blocked_by_dependencies",
            Self::Eligible => "eligible",
            Self::Claimed => "claimed",
            Self::Stale => "stale",
            Self::Submitted => "submitted",
            Self::Accepted => "accepted",
            Self::Superseded => "superseded",
            Self::TaskClosed => "task_closed",
            Self::Deferred => "deferred",
            Self::ExternallyBlocked => "externally_blocked",
        }
    }
}

/// Per-stage execution summary embedded in `TaskDetail`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageExecutionSummary {
    pub stage_id: StageId,
    pub state: StageExecutionState,
    pub eligible: bool,
    pub assignee: Option<String>,
    pub superseded_by: Option<StageId>,
    pub open_claim: Option<ClaimRecord>,
    pub latest_attempt: Option<AttemptRecord>,
    pub deferral: Option<DeferralRecord>,
    pub blocker_reason: Option<String>,
}

/// Execution outcome chosen when calling `stage submit`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubmitOutcomeKind {
    Succeeded,
    Failed,
    Blocked,
}

impl SubmitOutcomeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Blocked => "blocked",
        }
    }
}

/// Request for `olor task create --simple --claim [--lease-ms MS]`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateSimpleClaimedTaskRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub work_item_id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
    pub lease_ms: Option<LeaseDuration>,
}

/// Request for `olor stage assign`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub assignee: Option<String>,
    pub expected_stage_version: Version,
}

/// Outcome of `olor stage assign`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssignStageOutcome {
    pub stage: StageRecord,
    pub assignee: Option<String>,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor stage supersede`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersedeStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub expected_task_version: Version,
    pub expected_stage_version: Version,
}

/// Outcome of `olor stage supersede`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SupersedeStageOutcome {
    pub superseded_stage: StageRecord,
    pub superseding_stage: StageRecord,
    pub task_version: Version,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor stage claim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub lease_ms: Option<LeaseDuration>,
    #[serde(default)]
    pub resume_blocked: bool,
    #[serde(default)]
    pub resume_deferred: bool,
}

/// Request for `olor stage renew`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenewClaimRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub claim_id: ClaimId,
    pub generation: Generation,
    pub lease_ms: Option<LeaseDuration>,
}

/// Request for `olor stage release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseClaimRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub claim_id: ClaimId,
    pub generation: Generation,
    pub reason: Option<String>,
}

/// Request for `olor stage recover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecoverClaimRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub claim_id: ClaimId,
    pub generation: Generation,
    pub reason: Option<String>,
}

/// Request for `olor stage transfer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferClaimRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub claim_id: ClaimId,
    pub generation: Generation,
    pub to_actor: String,
    pub lease_ms: Option<LeaseDuration>,
    pub reason: Option<String>,
}

/// Outcome of `stage claim`, `stage renew`, `stage release`, `stage recover`,
/// and the initial claim inside `task create --simple --claim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimExecutionOutcome {
    pub claim: ClaimRecord,
    pub attempt: AttemptRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// Outcome of `olor stage transfer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferClaimOutcome {
    pub previous_claim: ClaimRecord,
    pub previous_attempt: AttemptRecord,
    pub claim: ClaimRecord,
    pub attempt: AttemptRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor stage submit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitAttemptRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub claim_id: ClaimId,
    pub generation: Generation,
    pub outcome: SubmitOutcomeKind,
    pub reason: Option<String>,
    pub blocker_class: Option<BlockerClass>,
    pub unblock_action: Option<String>,
    pub self_accept: bool,
    pub complete_task: bool,
    pub no_evidence: bool,
}

/// Outcome of `olor stage submit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubmitAttemptOutcome {
    pub claim: ClaimRecord,
    pub attempt: AttemptRecord,
    pub task_status: TaskStatus,
    pub eligible_stage_ids: Vec<StageId>,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor stage accept`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptAttemptRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub attempt_id: AttemptId,
    pub reason: Option<String>,
}

/// Request for `olor stage reject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectAttemptRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub attempt_id: AttemptId,
    pub reason: String,
}

/// Outcome of `olor stage accept` and `olor stage reject`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewAttemptOutcome {
    pub attempt: AttemptRecord,
    pub eligible_stage_ids: Vec<StageId>,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor task complete` / `olor task fail` / `olor task cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseTaskRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub outcome: TaskClosureOutcomeKind,
    pub reason: Option<String>,
    pub expected_version: Version,
}

/// Outcome of `olor task complete` / `olor task fail` / `olor task cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseTaskOutcome {
    pub task: TaskRecord,
    pub status: TaskStatus,
    pub invalidated_claim_ids: Vec<ClaimId>,
    #[serde(skip)]
    pub replayed: bool,
}

// ---------------------------------------------------------------------------
// Phase 4 — Durable context DTOs (`docs/phase-4-contract.md`)
// ---------------------------------------------------------------------------

/// Explicit disposition of a repository-scoped finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FindingDisposition {
    Open,
    Resolved,
    Dismissed,
    Deferred,
}

impl FindingDisposition {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Dismissed => "dismissed",
            Self::Deferred => "deferred",
        }
    }
}

/// Optional provenance links recording where a finding was discovered.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingOrigin {
    pub work_item_id: Option<WorkItemId>,
    pub task_id: Option<TaskId>,
    pub stage_id: Option<StageId>,
    pub attempt_id: Option<AttemptId>,
}

/// One durable repository-scoped finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingRecord {
    pub id: FindingId,
    pub repository_id: RepositoryId,
    pub title: String,
    pub description: Option<String>,
    pub disposition: FindingDisposition,
    pub disposition_reason: Option<String>,
    pub origin: FindingOrigin,
    pub version: Version,
    pub created_at_ms: Timestamp,
    pub created_by: ActorMetadata,
    pub updated_at_ms: Timestamp,
    pub updated_by: ActorMetadata,
}

/// Request for `olor finding add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddFindingRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub repository_id: RepositoryId,
    pub title: String,
    pub description: Option<String>,
    pub origin: FindingOrigin,
}

/// Outcome of `olor finding add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddFindingOutcome {
    pub finding: FindingRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor finding update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFindingRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub finding_id: FindingId,
    pub expected_version: Version,
    pub title: Option<String>,
    pub description: Option<String>,
    pub clear_description: bool,
    pub disposition: Option<FindingDisposition>,
    pub disposition_reason: Option<String>,
    pub clear_disposition_reason: bool,
}

/// Outcome of `olor finding update`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateFindingOutcome {
    pub finding: FindingRecord,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}

/// Read-only filter for `olor finding list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListFindingsFilter {
    pub repository_id: Option<RepositoryId>,
    pub work_item_id: Option<WorkItemId>,
    pub task_id: Option<TaskId>,
    pub stage_id: Option<StageId>,
    pub disposition: Option<FindingDisposition>,
    pub unresolved_only: bool,
    pub limit: i64,
    pub cursor: Option<String>,
}

impl Default for ListFindingsFilter {
    fn default() -> Self {
        Self {
            repository_id: None,
            work_item_id: None,
            task_id: None,
            stage_id: None,
            disposition: None,
            unresolved_only: false,
            limit: 50,
            cursor: None,
        }
    }
}

/// Payload of `olor finding list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingList {
    pub scope: ListScope,
    pub repository_id: Option<RepositoryId>,
    pub findings: Vec<FindingRecord>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub limit: i64,
}

/// Payload of `olor finding show`, read in one snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FindingDetail {
    pub finding: FindingRecord,
    pub evidence: Vec<EvidenceRecord>,
    pub external_refs: Vec<ExternalRefRecord>,
}

/// Entity an evidence record is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entity", rename_all = "snake_case")]
pub enum EvidenceTarget {
    Attempt { attempt_id: AttemptId },
    Finding { finding_id: FindingId },
}

/// One lightweight evidence record attached to an attempt or finding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceArtifact {
    pub uri: String,
    pub sha256: String,
    pub media_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceRecord {
    pub id: EvidenceId,
    pub target: EvidenceTarget,
    pub kind: String,
    pub reference: Option<String>,
    pub inline_text: Option<String>,
    pub description: Option<String>,
    pub source: Option<String>,
    pub created_at_ms: Timestamp,
    pub created_by: ActorMetadata,
    #[serde(default)]
    pub artifact: Option<EvidenceArtifact>,
    #[serde(default)]
    pub late: bool,
}

/// Request for `olor evidence add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddEvidenceRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub target: EvidenceTarget,
    pub kind: String,
    pub reference: Option<String>,
    pub inline_text: Option<String>,
    pub description: Option<String>,
    pub source: Option<String>,
    pub artifact: Option<String>,
    pub sha256: Option<String>,
    pub media_type: Option<String>,
}

/// Outcome of `olor evidence add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddEvidenceOutcome {
    pub evidence: EvidenceRecord,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_actions: Vec<crate::error::NextAction>,
    #[serde(skip)]
    pub replayed: bool,
}

/// Payload of `olor evidence list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceList {
    pub target: EvidenceTarget,
    pub evidence: Vec<EvidenceRecord>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub limit: i64,
}

/// Entity an external reference is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "entity", rename_all = "snake_case")]
pub enum ExternalRefTarget {
    WorkItem { work_item_id: WorkItemId },
    Task { task_id: TaskId },
    Stage { stage_id: StageId },
    Attempt { attempt_id: AttemptId },
    Finding { finding_id: FindingId },
}

/// One external reference link (no remote sync or content verification).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalRefRecord {
    pub id: ExternalRefId,
    pub target: ExternalRefTarget,
    pub system: String,
    pub external_id: Option<String>,
    pub url: Option<String>,
    pub title: Option<String>,
    pub created_at_ms: Timestamp,
    pub created_by: ActorMetadata,
}

/// Request for `olor ref add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddExternalRefRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub target: ExternalRefTarget,
    pub system: String,
    pub external_id: Option<String>,
    pub url: Option<String>,
    pub title: Option<String>,
}

/// Outcome of `olor ref add`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddExternalRefOutcome {
    pub external_ref: ExternalRefRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// Payload of `olor ref list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalRefList {
    pub target: ExternalRefTarget,
    pub external_refs: Vec<ExternalRefRecord>,
}

/// One explicit worktree-to-work-item binding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeBindingRecord {
    pub worktree_id: WorktreeId,
    pub work_item_id: WorkItemId,
    pub bound_at_ms: Timestamp,
    pub bound_by: ActorMetadata,
}

/// Request for `olor worktree bind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindWorktreeRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub worktree_id: WorktreeId,
    pub work_item_id: WorkItemId,
}

/// Outcome of `olor worktree bind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindWorktreeOutcome {
    pub binding: WorktreeBindingRecord,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request for `olor worktree unbind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnbindWorktreeRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub worktree_id: WorktreeId,
}

/// Outcome of `olor worktree unbind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnbindWorktreeOutcome {
    pub worktree_id: WorktreeId,
    pub previous_work_item_id: WorkItemId,
    #[serde(skip)]
    pub replayed: bool,
}

/// Stage execution counts across open tasks of a registered repository.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowStageCounts {
    pub eligible: i64,
    pub externally_blocked: i64,
    pub externally_blocked_unclassified: i64,
    pub deferred: i64,
    pub accepted: i64,
    pub claimed: i64,
    pub stale: i64,
    pub submitted: i64,
    pub blocked_by_dependencies: i64,
}

/// Concise summary of one active (open) task for repo-aware `olor status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveTaskSummary {
    pub task_id: TaskId,
    pub owner: String,
    pub default_approver: Option<String>,
    pub deferred: Option<DeferralRecord>,
    pub required_accepted: i64,
    pub required_total: i64,
    pub externally_blocked_stage_ids: Vec<StageId>,
    pub deferred_stage_ids: Vec<StageId>,
    pub stages: Vec<StatusStageItem>,
    pub work_item_id: WorkItemId,
    pub title: String,
    pub eligible_stage_ids: Vec<StageId>,
    pub claimed_stage_ids: Vec<StageId>,
    pub stale_stage_ids: Vec<StageId>,
    pub submitted_stage_ids: Vec<StageId>,
}

/// Concise repo-aware workflow summary embedded in `olor status` when registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepositoryWorkflowSummary {
    pub repository_id: RepositoryId,
    pub bound_work_item_id: Option<WorkItemId>,
    pub active_tasks: Vec<ActiveTaskSummary>,
    pub active_tasks_total: i64,
    pub active_tasks_has_more: bool,
    pub stage_counts: WorkflowStageCounts,
    pub unresolved_findings: i64,
}

/// Request to defer one stage, optionally releasing its current claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub reason: String,
    pub until_ms: Option<Timestamp>,
    pub snooze_ms: Option<SnoozeDuration>,
    pub expected_stage_version: Version,
    pub claim_id: Option<ClaimId>,
    pub generation: Option<Generation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub expected_stage_version: Version,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StageDeferOutcome {
    pub stage: StageRecord,
    pub deferral: Option<DeferralRecord>,
    pub released_claim: Option<ClaimExecutionOutcome>,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferTaskRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub reason: String,
    pub until_ms: Option<Timestamp>,
    pub snooze_ms: Option<SnoozeDuration>,
    pub expected_version: Version,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResumeTaskRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub expected_version: Version,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskDeferOutcome {
    pub task: TaskRecord,
    pub deferral: Option<DeferralRecord>,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}

/// Rejects unknown fields: a misspelt dependency key must fail loudly instead
/// of silently producing a graph with no edges.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageGraphNodeSpec {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    pub required: bool,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub approver: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageGraphEdgeSpec {
    pub stage: String,
    pub depends_on: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageGraphSpec {
    pub stages: Vec<StageGraphNodeSpec>,
    #[serde(default)]
    pub dependencies: Vec<StageGraphEdgeSpec>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyStageGraphRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub expected_task_version: Version,
    pub graph: StageGraphSpec,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyStageGraphOutcome {
    pub task_version: Version,
    pub key_to_stage_id: BTreeMap<String, StageId>,
    pub stages: Vec<StageRecord>,
    pub dependencies: Vec<StageDependency>,
    pub applied: bool,
    #[serde(skip)]
    pub replayed: bool,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateGraphTaskRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub work_item_id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
    pub default_approver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_snapshot: Option<TaskPolicySnapshotCapture>,
    pub graph: StageGraphSpec,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvidenceItemSpec {
    pub kind: String,
    #[serde(default, alias = "ref")]
    pub reference: Option<String>,
    #[serde(default, alias = "inline")]
    pub inline_text: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddEvidenceBatchRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub target: EvidenceTarget,
    pub items: Vec<EvidenceItemSpec>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddEvidenceBatchOutcome {
    pub evidence: Vec<EvidenceRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub next_actions: Vec<crate::error::NextAction>,
    #[serde(skip)]
    pub replayed: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatusFilter {
    #[default]
    All,
    Open,
    Completed,
    Failed,
    Cancelled,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTasksFilter {
    pub work_item_id: Option<WorkItemId>,
    pub repository_id: Option<RepositoryId>,
    pub status: TaskStatusFilter,
    pub owner: Option<String>,
    pub deferred_only: bool,
    pub limit: i64,
    pub cursor: Option<String>,
}

impl Default for ListTasksFilter {
    fn default() -> Self {
        Self {
            work_item_id: None,
            repository_id: None,
            status: TaskStatusFilter::All,
            owner: None,
            deferred_only: false,
            limit: 50,
            cursor: None,
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskSummary {
    pub task: TaskRecord,
    pub status: TaskStatus,
    pub deferral: Option<DeferralRecord>,
    pub required_accepted: i64,
    pub required_total: i64,
    pub stage_counts: WorkflowStageCounts,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskList {
    pub scope: ListScope,
    pub repository_id: Option<RepositoryId>,
    pub tasks: Vec<TaskSummary>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub limit: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusStageItem {
    pub stage_id: StageId,
    pub title: String,
    pub required: bool,
    pub state: StageExecutionState,
    pub assignee: Option<String>,
    pub effective_approver: String,
    pub blocker_reason: Option<String>,
    pub blocker_class: Option<String>,
    pub unblock_action: Option<String>,
    pub deferral: Option<DeferralRecord>,
    #[serde(default)]
    pub holder: Option<String>,
    #[serde(default)]
    pub claim_age_ms: Option<i64>,
    #[serde(default)]
    pub claim_expires_at_ms: Option<Timestamp>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusWorkflowFilter {
    pub work_item_id: Option<WorkItemId>,
    pub owner: Option<String>,
}

/// One open stage as the `gate` decision reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateStage {
    pub stage_id: StageId,
    pub task_id: TaskId,
    pub title: String,
    pub required: bool,
    pub state: StageExecutionState,
    pub assignee: Option<String>,
    pub holder: Option<String>,
    pub claim_age_ms: Option<i64>,
    /// Per-verifier disclosure when the stage's latest policy snapshot requires
    /// verifiers. Absent for zero-policy repositories, so the old JSON is
    /// byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verification: Option<Vec<GateVerification>>,
}

/// One required verifier as the read-only gate sees it. The gate never hashes,
/// parses artifacts or reads TOML: `stale` means the persisted run cannot be
/// bound to the latest snapshot or is not a complete, valid observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateVerification {
    pub verifier_key: String,
    pub status: GateVerificationStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_snapshot_revision: Option<i64>,
}

/// Per-verifier gate disclosure (`missing|failed|stale|waived|satisfied`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateVerificationStatus {
    Missing,
    Failed,
    Stale,
    Waived,
    Satisfied,
}

/// One open stage plus the two facts the decision needs but the wire shape
/// does not carry: how long a deferral lasts and what would unblock it.
///
/// Absent values are meaningful: a deferral without `until_ms` never comes back
/// on its own, and a blocked attempt without an `unblock_action` names no way
/// out, so neither satisfies the gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateStageRecord {
    pub stage: GateStage,
    pub deferred_until_ms: Option<Timestamp>,
    pub unblock_action: Option<String>,
}

/// The answer `olor gate` gives: may this turn stop, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GateDecision {
    pub can_stop: bool,
    /// Stages this turn may work now: `eligible`, `submitted` awaiting review,
    /// or `stale` (a claim whose lease expired).
    pub runnable: Vec<GateStage>,
    /// Every other open stage, including one that is not runnable itself but
    /// still holds the gate: a live claim, a deferral without a deadline, or an
    /// external block without an unblock action.
    pub blocked: Vec<GateStage>,
    pub reason: String,
    /// Human summary, present only with `--explain`.
    pub explanation: Option<String>,
}

// ---------------------------------------------------------------------------
// Verification observation contract (schema v7)
//
// These DTOs are the typed boundary of the `verification_runs`,
// `verification_waivers` and `verification_baselines` tables. Raw diagnostic
// text and report payloads never appear here: only counts, bounded formal
// metadata and content-addressed artifact pointers cross into SQLite.
// ---------------------------------------------------------------------------

/// Lifecycle of one persisted verification run (`verification_runs.lifecycle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationRunLifecycle {
    Running,
    Finished,
}

impl VerificationRunLifecycle {
    /// Exact `verification_runs.lifecycle` member.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Finished => "finished",
        }
    }

    /// Decode the persisted member; `None` means the stored row is corrupt.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "running" => Some(Self::Running),
            "finished" => Some(Self::Finished),
            _ => None,
        }
    }
}

/// Observed outcome of a verification run (`verification_runs.outcome`).
///
/// There is deliberately no `waived` member: a waiver is a policy-evaluation
/// result, never a fabricated run row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationOutcome {
    Passed,
    Failed,
    ExecutionError,
    Timeout,
    Unsupported,
    Skipped,
}

impl VerificationOutcome {
    /// Exact `verification_runs.outcome` member.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::ExecutionError => "execution_error",
            Self::Timeout => "timeout",
            Self::Unsupported => "unsupported",
            Self::Skipped => "skipped",
        }
    }

    /// Decode the persisted member; `None` means the stored row is corrupt.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "passed" => Some(Self::Passed),
            "failed" => Some(Self::Failed),
            "execution_error" => Some(Self::ExecutionError),
            "timeout" => Some(Self::Timeout),
            "unsupported" => Some(Self::Unsupported),
            "skipped" => Some(Self::Skipped),
            _ => None,
        }
    }
}

/// Whether a finished run may be used as evidence (`verification_runs.eligibility`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationEligibility {
    Valid,
    Stale,
    StaleFence,
    Ineligible,
}

impl VerificationEligibility {
    /// Exact `verification_runs.eligibility` member.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Stale => "stale",
            Self::StaleFence => "stale_fence",
            Self::Ineligible => "ineligible",
        }
    }

    /// Decode the persisted member; `None` means the stored row is corrupt.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "valid" => Some(Self::Valid),
            "stale" => Some(Self::Stale),
            "stale_fence" => Some(Self::StaleFence),
            "ineligible" => Some(Self::Ineligible),
            _ => None,
        }
    }
}

/// Who produced the observation (`verification_runs.provenance`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationProvenance {
    ObservedByOlor,
    ImportedReport,
    AgentAssertion,
}

impl VerificationProvenance {
    /// Exact `verification_runs.provenance` member.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ObservedByOlor => "observed_by_olor",
            Self::ImportedReport => "imported_report",
            Self::AgentAssertion => "agent_assertion",
        }
    }

    /// Decode the persisted member; `None` means the stored row is corrupt.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "observed_by_olor" => Some(Self::ObservedByOlor),
            "imported_report" => Some(Self::ImportedReport),
            "agent_assertion" => Some(Self::AgentAssertion),
            _ => None,
        }
    }
}

/// How the run's fingerprints were established (`verification_runs.freshness_mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationFreshnessMode {
    PrePostHash,
    PointInTimeImport,
}

impl VerificationFreshnessMode {
    /// Exact `verification_runs.freshness_mode` member.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PrePostHash => "pre_post_hash",
            Self::PointInTimeImport => "point_in_time_import",
        }
    }

    /// Decode the persisted member; `None` means the stored row is corrupt.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "pre_post_hash" => Some(Self::PrePostHash),
            "point_in_time_import" => Some(Self::PointInTimeImport),
            _ => None,
        }
    }
}

/// Stored policy-evaluation verdict of one run (`verification_runs.policy_verdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyVerdict {
    NotEvaluated,
    Pass,
    Fail,
    Advisory,
}

impl PolicyVerdict {
    /// Exact `verification_runs.policy_verdict` member.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotEvaluated => "not_evaluated",
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Advisory => "advisory",
        }
    }

    /// Decode the persisted member; `None` means the stored row is corrupt.
    pub fn from_db(value: &str) -> Option<Self> {
        match value {
            "not_evaluated" => Some(Self::NotEvaluated),
            "pass" => Some(Self::Pass),
            "fail" => Some(Self::Fail),
            "advisory" => Some(Self::Advisory),
            _ => None,
        }
    }
}

/// One content-addressed artifact pointer (`artifact://sha256/<digest>`).
///
/// The same triple is used for the primary report and for every entry of
/// `artifact_refs_json`. It carries no payload, no diagnostics and no report
/// text, and unknown fields are rejected on decode so a payload can never be
/// smuggled through a stored pointer array.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationArtifactRef {
    pub uri: String,
    pub sha256: String,
    pub bytes: i64,
}

/// Fence and policy binding of one run.
///
/// Every field is optional because a repository-level run binds to nothing. The
/// database additionally enforces the co-occurrence rules (`stage` needs
/// `task`, `attempt` needs `stage`, `claim` needs `generation`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunBinding {
    pub task_id: Option<TaskId>,
    pub stage_id: Option<StageId>,
    pub attempt_id: Option<AttemptId>,
    pub claim_id: Option<ClaimId>,
    pub generation: Option<Generation>,
    pub policy_snapshot_revision: Option<i64>,
}

/// One already-observed (finished) verification run, as the importer supplies it.
///
/// Field order is the canonical JSON field order of the idempotency request;
/// do not reorder these fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewVerificationRun {
    pub repository_id: RepositoryId,
    pub worktree_id: Option<WorktreeId>,
    pub verifier_key: String,
    pub verifier_revision: Version,
    pub definition_sha256: String,
    pub tool_version: Option<String>,
    pub adapter_version: String,
    #[serde(default)]
    pub binding: VerificationRunBinding,
    pub provenance: VerificationProvenance,
    pub freshness_mode: VerificationFreshnessMode,
    pub verification_class: VerificationClass,
    pub exploration_complete: Option<bool>,
    pub outcome: VerificationOutcome,
    pub eligibility: VerificationEligibility,
    pub complete: bool,
    pub scope_declared: bool,
    pub scope_complete: bool,
    pub reusable: bool,
    pub started_at_ms: Timestamp,
    pub finished_at_ms: Timestamp,
    pub duration_ms: i64,
    pub pre_fingerprint: Option<String>,
    pub post_fingerprint: Option<String>,
    pub input_scope_digest: Option<String>,
    pub errors: i64,
    pub warnings: i64,
    pub notes: i64,
    pub policy_verdict: PolicyVerdict,
    pub reason: Option<String>,
    pub artifact: Option<VerificationArtifactRef>,
    #[serde(default)]
    pub artifact_refs: Vec<VerificationArtifactRef>,
    pub bounds: Option<serde_json::Value>,
    pub assumptions: Option<serde_json::Value>,
    pub counterexamples: Option<serde_json::Value>,
    pub exit_code: Option<i64>,
    pub signal: Option<i64>,
}

/// Start-time facts of one explicit `verify run`.
///
/// The canonical request identity deliberately omits the pre-run fingerprint,
/// tool version and start time: those are observations of the moment, while the
/// definition, fence and scope declaration are the caller's request. A retry of
/// the same key therefore replays without hashing or spawning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunStart {
    pub repository_id: RepositoryId,
    pub worktree_id: Option<WorktreeId>,
    pub verifier_key: String,
    pub verifier_revision: Version,
    pub definition_sha256: String,
    pub tool_version: Option<String>,
    pub adapter_version: String,
    #[serde(default)]
    pub binding: VerificationRunBinding,
    pub freshness_mode: VerificationFreshnessMode,
    pub verification_class: VerificationClass,
    pub exploration_complete: Option<bool>,
    pub scope_declared: bool,
    pub scope_complete: bool,
    pub pre_fingerprint: Option<String>,
    pub input_scope_digest: Option<String>,
    pub started_at_ms: Timestamp,
}

/// Request to reserve one `running` run and its provisional receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeginVerificationRunRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub start: VerificationRunStart,
}

/// Receipt payload of `verify run`, in both its provisional (`running`) and
/// final (`finished`) shape. A same-key retry decodes whichever one was last
/// committed and reports it without spawning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerifyRunOutcome {
    pub verification_run: VerificationRunRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request to persist one finished observation (`verify import` / `verify assert`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordVerificationRunRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub run: NewVerificationRun,
}

/// Result of persisting one finished observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordVerificationRunOutcome {
    pub run: VerificationRunRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// Terminal facts the runner writes when it closes a `running` row.
///
/// Deliberately distinct from [`NewVerificationRun`]: the start-time facts
/// (repository, binding, fingerprints, input scope digest, `scope_declared`)
/// already exist on the running row and are never rewritten by the finish step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunFinish {
    pub outcome: VerificationOutcome,
    pub eligibility: VerificationEligibility,
    pub complete: bool,
    pub scope_complete: bool,
    pub reusable: bool,
    pub finished_at_ms: Timestamp,
    pub duration_ms: i64,
    pub post_fingerprint: Option<String>,
    pub errors: i64,
    pub warnings: i64,
    pub notes: i64,
    pub policy_verdict: PolicyVerdict,
    pub reason: Option<String>,
    pub artifact: Option<VerificationArtifactRef>,
    #[serde(default)]
    pub artifact_refs: Vec<VerificationArtifactRef>,
    pub bounds: Option<serde_json::Value>,
    pub assumptions: Option<serde_json::Value>,
    pub counterexamples: Option<serde_json::Value>,
    pub exit_code: Option<i64>,
    pub signal: Option<i64>,
}

/// One decoded `verification_runs` row.
///
/// `lifecycle = running` rows carry `finished_at_ms`, `duration_ms`, `outcome`
/// and `eligibility` as `None`; they are never policy-eligible.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunRecord {
    pub id: VerificationRunId,
    pub repository_id: RepositoryId,
    pub worktree_id: Option<WorktreeId>,
    pub verifier_key: String,
    pub verifier_revision: Version,
    pub definition_sha256: String,
    pub tool_version: Option<String>,
    pub adapter_version: String,
    pub binding: VerificationRunBinding,
    pub provenance: VerificationProvenance,
    pub freshness_mode: VerificationFreshnessMode,
    pub verification_class: VerificationClass,
    pub exploration_complete: Option<bool>,
    pub lifecycle: VerificationRunLifecycle,
    pub outcome: Option<VerificationOutcome>,
    pub eligibility: Option<VerificationEligibility>,
    pub complete: bool,
    pub scope_declared: bool,
    pub scope_complete: bool,
    pub reusable: bool,
    pub started_at_ms: Timestamp,
    pub finished_at_ms: Option<Timestamp>,
    pub duration_ms: Option<i64>,
    pub pre_fingerprint: Option<String>,
    pub post_fingerprint: Option<String>,
    pub input_scope_digest: Option<String>,
    pub errors: i64,
    pub warnings: i64,
    pub notes: i64,
    pub policy_verdict: PolicyVerdict,
    pub reason: Option<String>,
    pub artifact: Option<VerificationArtifactRef>,
    pub artifact_refs: Vec<VerificationArtifactRef>,
    pub bounds: Option<serde_json::Value>,
    pub assumptions: Option<serde_json::Value>,
    pub counterexamples: Option<serde_json::Value>,
    pub runner_pid: Option<i64>,
    pub runner_start_token: Option<String>,
    pub exit_code: Option<i64>,
    pub signal: Option<i64>,
}

/// Bounded, filterable `verify list` selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListVerificationRunsFilter {
    pub repository_id: Option<RepositoryId>,
    pub verifier_key: Option<String>,
    pub task_id: Option<TaskId>,
    pub stage_id: Option<StageId>,
    pub attempt_id: Option<AttemptId>,
    pub lifecycle: Option<VerificationRunLifecycle>,
    pub limit: i64,
    pub cursor: Option<String>,
}

impl Default for ListVerificationRunsFilter {
    fn default() -> Self {
        Self {
            repository_id: None,
            verifier_key: None,
            task_id: None,
            stage_id: None,
            attempt_id: None,
            lifecycle: None,
            limit: 50,
            cursor: None,
        }
    }
}

/// One page of decoded runs, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunList {
    pub repository_id: Option<RepositoryId>,
    pub runs: Vec<VerificationRunRecord>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub limit: i64,
}

/// Exact fence binding used to select the latest run of one verification context.
///
/// Unlike [`ListVerificationRunsFilter`], an absent field means `IS NULL`: the
/// query never falls back to "any stage" or "any claim", so an older pass of a
/// different fence can never be returned as the latest run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationRunQuery {
    pub repository_id: RepositoryId,
    pub verifier_key: String,
    pub worktree_id: Option<WorktreeId>,
    pub task_id: Option<TaskId>,
    pub stage_id: Option<StageId>,
    pub attempt_id: Option<AttemptId>,
    pub claim_id: Option<ClaimId>,
    pub generation: Option<Generation>,
}

/// Identity of one append-only baseline history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationBaselineKey {
    pub repository_id: RepositoryId,
    pub verifier_key: String,
    pub definition_sha256: String,
    pub input_scope_digest: String,
}
/// Request to append revision `N+1` of one baseline history (`baseline set`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendVerificationBaselineRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub key: VerificationBaselineKey,
    pub run_id: VerificationRunId,
    pub reason: String,
}

/// Result of appending one baseline revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendVerificationBaselineOutcome {
    pub baseline: VerificationBaselineRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// One decoded `verification_baselines` row (append-only, never updated).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationBaselineRecord {
    pub id: VerificationBaselineId,
    pub repository_id: RepositoryId,
    pub verifier_key: String,
    pub definition_sha256: String,
    pub input_scope_digest: String,
    pub revision: i64,
    pub run_id: VerificationRunId,
    pub reason: String,
    pub set_at_ms: Timestamp,
    pub set_by: ActorMetadata,
}

/// Request to grant one waiver (`waiver add`).
///
/// `expires_at_ms = None` is the explicit permanent grant; an expiry must be in
/// the future when the grant commits. The database stores the derived
/// `permanent` flag, never a caller-supplied contradiction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantVerificationWaiverRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub repository_id: RepositoryId,
    pub task_id: TaskId,
    pub stage_id: Option<StageId>,
    pub verifier_key: String,
    pub scope_key: String,
    pub diagnostic_identity: Option<String>,
    pub config_rule_digest: String,
    pub reason: String,
    pub expires_at_ms: Option<Timestamp>,
}

/// Result of granting one waiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantVerificationWaiverOutcome {
    pub waiver: VerificationWaiverRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// Request to revoke one waiver (`waiver revoke`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeVerificationWaiverRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub waiver_id: VerificationWaiverId,
    pub reason: String,
}

/// Result of revoking one waiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokeVerificationWaiverOutcome {
    pub waiver: VerificationWaiverRecord,
    #[serde(skip)]
    pub replayed: bool,
}

/// One decoded `verification_waivers` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationWaiverRecord {
    pub id: VerificationWaiverId,
    pub repository_id: RepositoryId,
    pub task_id: TaskId,
    pub stage_id: Option<StageId>,
    pub verifier_key: String,
    pub scope_key: String,
    pub diagnostic_identity: Option<String>,
    pub config_rule_digest: String,
    pub reason: String,
    pub granted_by: ActorMetadata,
    pub created_at_ms: Timestamp,
    pub expires_at_ms: Option<Timestamp>,
    pub permanent: bool,
    pub revoked_at_ms: Option<Timestamp>,
    pub revoked_by: Option<ActorMetadata>,
    pub revoke_reason: Option<String>,
}

/// Bounded, filterable `waiver list` selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListVerificationWaiversFilter {
    pub repository_id: Option<RepositoryId>,
    pub task_id: Option<TaskId>,
    pub stage_id: Option<StageId>,
    pub verifier_key: Option<String>,
    pub active_only: bool,
    pub limit: i64,
    pub cursor: Option<String>,
}

impl Default for ListVerificationWaiversFilter {
    fn default() -> Self {
        Self {
            repository_id: None,
            task_id: None,
            stage_id: None,
            verifier_key: None,
            active_only: false,
            limit: 50,
            cursor: None,
        }
    }
}

/// One page of decoded waivers, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerificationWaiverList {
    pub repository_id: Option<RepositoryId>,
    pub waivers: Vec<VerificationWaiverRecord>,
    pub next_cursor: Option<String>,
    pub has_more: bool,
    pub limit: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worktree_context() -> PhysicalGitContext {
        PhysicalGitContext {
            input_path: "/src/olorin".to_owned(),
            location: GitLocation::Worktree {
                root: "/src/olorin".to_owned(),
                git_dir: "/src/olorin/.git".to_owned(),
                git_common_dir: "/src/olorin/.git".to_owned(),
                linked: false,
                branch: Some("main".to_owned()),
                head_commit: Some("0f1d2c".to_owned()),
            },
            remotes: vec![RemoteRef {
                name: "origin".to_owned(),
                url: "git@example.com:acme/olorin.git".to_owned(),
            }],
        }
    }

    #[test]
    fn identity_fields_are_validated() {
        assert!(ActorMetadata::parse("agent-1", None, None).is_ok());
        assert!(
            ActorMetadata::parse(
                "agent-1",
                Some("session-1".to_owned()),
                Some("harness-x".to_owned())
            )
            .is_ok()
        );
        assert!(ActorMetadata::parse("", None, None).is_err());
        assert!(ActorMetadata::parse(" padded", None, None).is_err());
        assert!(ActorMetadata::parse("agent\n1", None, None).is_err());
        let long = "a".repeat(MAX_IDENTITY_FIELD_BYTES + 1);
        assert!(ActorMetadata::parse(long, None, None).is_err());
    }

    #[test]
    fn physical_context_exposes_registry_keys_by_location() {
        let worktree = worktree_context();
        assert_eq!(worktree.git_common_dir(), Some("/src/olorin/.git"));
        assert_eq!(worktree.worktree_root(), Some("/src/olorin"));
        assert!(worktree.is_registrable());
        assert!(!worktree.is_bare());
        assert!(!worktree.is_linked_worktree());
        assert_eq!(
            worktree.remote_urls().collect::<Vec<_>>(),
            vec!["git@example.com:acme/olorin.git"]
        );

        let bare = PhysicalGitContext {
            input_path: "/srv/olorin.git".to_owned(),
            location: GitLocation::Bare {
                git_dir: "/srv/olorin.git".to_owned(),
                head_commit: None,
            },
            remotes: Vec::new(),
        };
        assert_eq!(bare.git_common_dir(), Some("/srv/olorin.git"));
        assert_eq!(bare.worktree_root(), None);
        assert!(bare.is_bare());
        assert!(bare.is_registrable());

        let not_git = PhysicalGitContext {
            input_path: "/tmp".to_owned(),
            location: GitLocation::NotGit,
            remotes: Vec::new(),
        };
        assert_eq!(not_git.git_common_dir(), None);
        assert_eq!(not_git.git_dir(), None);
        assert!(!not_git.is_registrable());
    }

    #[test]
    fn status_report_serializes_without_fabricated_workflow_counts() {
        let report = StatusReport {
            git: worktree_context(),
            context: ContextResolution::Unregistered,
            storage: StorageStatus::NotInitialized {
                db_path: "/state/olorin.sqlite3".to_owned(),
            },
            workflow: WorkflowStatus {
                implemented: true,
                summary: None,
            },
        };

        let value = serde_json::to_value(&report).expect("serializes");
        assert_eq!(value["context"]["state"], "unregistered");
        assert_eq!(value["storage"]["state"], "not_initialized");
        assert_eq!(value["workflow"]["implemented"], true);
        assert!(value["workflow"]["summary"].is_null());
        // No invented task/stage/finding statistics anywhere in the payload.
        let text = serde_json::to_string(&report).expect("serializes");
        for forbidden in ["task_count", "stage_count", "finding_count", "active_tasks"] {
            assert!(
                !text.contains(forbidden),
                "found fabricated field {forbidden}"
            );
        }
    }

    #[test]
    fn remote_urls_lose_userinfo_query_and_fragment() {
        assert_eq!(
            sanitize_remote_url("https://user:token@example.com/acme/olorin.git?ref=main#readme"),
            "https://example.com/acme/olorin.git"
        );
        assert_eq!(
            sanitize_remote_url("ssh://git@example.com:2222/acme/olorin.git"),
            "ssh://example.com:2222/acme/olorin.git"
        );
        assert_eq!(
            sanitize_remote_url("file:///srv/secret-project"),
            "file:///srv/secret-project"
        );
        for url in [
            "git@example.com:acme/olorin.git",
            "/srv/checkouts/with space/olorin",
            "../relative/checkout",
        ] {
            assert_eq!(sanitize_remote_url(url), url);
        }
    }

    #[test]
    fn register_request_roundtrips_through_json() {
        let request = RegisterRepositoryRequest {
            idempotency_key: IdempotencyKey::parse("register-1").expect("valid"),
            actor: ActorMetadata::parse("agent-1", None, None).expect("valid"),
            context: worktree_context(),
        };
        let json = serde_json::to_string(&request).expect("serializes");
        let decoded: RegisterRepositoryRequest = serde_json::from_str(&json).expect("deserializes");
        assert_eq!(decoded, request);
    }

    #[test]
    fn registered_context_is_serialized_as_tagged_state() {
        let detail = RepositoryDetail {
            repository: RepositoryRecord {
                id: RepositoryId::generate(),
                canonical_git_common_dir: "/src/olorin/.git".to_owned(),
                created_at_ms: Timestamp::from_unix_millis(1_763_500_000_000),
            },
            worktrees: Vec::new(),
        };
        let value = serde_json::to_value(&detail).expect("serializes");
        assert!(
            value["repository"]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("repo_"))
        );
        assert_eq!(value["worktrees"], serde_json::json!([]));
    }
}
