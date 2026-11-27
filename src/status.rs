//! Status and context resolution — **OWNER: CLI/status lane**.
//!
//! Composes [`crate::discovery`] (physical Git facts) with [`crate::storage`]
//! (registry state). This module contains no SQL and runs no Git command; both
//! belong to their own lanes.
//!
//! Frozen guarantees (`docs/implementation-contract.md`, including the
//! normative "Integration freeze" corrections that take precedence over the
//! older examples):
//!
//! * Physical Git probing happens first, before any database handle is opened.
//! * `status` succeeds for a missing database file only: it reports
//!   `storage.state = "not_initialized"`. A present but older/newer schema is
//!   the structured `migration_required` / `schema_too_new` error (exit 6),
//!   exactly like every other read. An unreadable, malformed or corrupt
//!   database is a `storage` / `invalid_persisted_data` error — never
//!   "absence", and never a migration.
//! * Nothing here creates a file or directory, migrates, registers, or binds a
//!   worktree to a work item.
//! * Multi-query reads run inside one [`Database::read_snapshot`] snapshot;
//!   remote URLs are collected in a stable, deduplicated order and remain
//!   hints, never repository identity.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde_json::json;

use crate::discovery;
use crate::error::OlorError;
use crate::ids::RepositoryId;
use crate::models::{
    ContextCandidate, ContextResolution, PhysicalGitContext, RepositoryInspection,
    RepositoryRecord, StatusReport, StatusWorkflowFilter, StorageStatus, WorkflowStatus,
    path_to_text,
};
use crate::storage::{Database, DatabasePresence, SCHEMA_VERSION, SchemaState, database_presence};
use crate::time::Timestamp;

/// `reason` code used when the inspected path is not inside any Git repository.
const REASON_NOT_A_GIT_REPOSITORY: &str = "not_a_git_repository";
/// `reason` code used when no database file exists yet.
const REASON_STORAGE_NOT_INITIALIZED: &str = "storage_not_initialized";

/// Read-only status: Git context, registry resolution and storage state.
///
/// A missing database file is a reported state, not a failure; every other
/// storage problem is a structured error.
pub fn report(db_path: &Path, path: &Path) -> Result<StatusReport, OlorError> {
    report_filtered(db_path, path, &StatusWorkflowFilter::default())
}

/// Read-only status with an optional workflow summary filter.
///
/// A missing database file is a reported state, not a failure; every other
/// storage problem is a structured error.
pub fn report_filtered(
    db_path: &Path,
    path: &Path,
    filter: &StatusWorkflowFilter,
) -> Result<StatusReport, OlorError> {
    // 1. Physical Git facts first: no database work happens before this.
    let git = discovery::inspect(path)?;
    let db_path_text = path_to_text(db_path)?;

    // 2. Presence is metadata-only: a missing file is reported, never created.
    if database_presence(db_path)? == DatabasePresence::Missing {
        return Ok(StatusReport {
            git,
            context: ContextResolution::Unavailable {
                reason: REASON_STORAGE_NOT_INITIALIZED.to_owned(),
            },
            storage: StorageStatus::NotInitialized {
                db_path: db_path_text,
            },
            workflow: WorkflowStatus {
                implemented: true,
                summary: None,
            },
        });
    }

    // 3. The file exists: the schema must be current, and one snapshot backs
    //    every count and every registry lookup in the payload.
    let database = open_read_only_current(db_path)?;
    let (summary, context, workflow_summary) = database.read_snapshot(|database| {
        let now = Timestamp::now()?;
        let summary = database.summary()?;
        let context = resolve_context(database, &git)?;
        let workflow_summary = match &context {
            ContextResolution::Registered {
                repository,
                worktree,
                ..
            } => Some(database.repository_workflow_summary_filtered(
                repository.id,
                worktree.as_ref().map(|worktree| worktree.id),
                filter,
                now,
            )?),
            ContextResolution::Unavailable { .. }
            | ContextResolution::Unregistered
            | ContextResolution::NeedsSelection { .. } => None,
        };
        Ok((summary, context, workflow_summary))
    })?;

    Ok(StatusReport {
        git,
        context,
        storage: StorageStatus::Current {
            db_path: summary.db_path,
            schema_version: summary.schema_version,
            repositories: summary.repositories,
            worktrees: summary.worktrees,
        },
        workflow: WorkflowStatus {
            implemented: true,
            summary: workflow_summary,
        },
    })
}

/// Resolve a physical context against the registry. Never writes.
pub fn resolve_context(
    db: &Database,
    git: &PhysicalGitContext,
) -> Result<ContextResolution, OlorError> {
    let Some(common_dir) = git.git_common_dir() else {
        return Ok(ContextResolution::Unavailable {
            reason: REASON_NOT_A_GIT_REPOSITORY.to_owned(),
        });
    };

    // Path / common-dir identity is the only identity. No remote is consulted
    // once it matched.
    if let Some(repository) = db.lookup_repository_by_common_dir(common_dir)? {
        let worktree = match git.worktree_root() {
            Some(root) => db.find_worktree(repository.id, root)?,
            None => None,
        };
        let worktrees = db.list_worktrees(repository.id)?;
        return Ok(ContextResolution::Registered {
            repository,
            worktree,
            worktrees,
        });
    }

    // Remote URLs are evidence for an explicit choice, never identity.
    let candidates = candidate_hints(db, git)?;
    if candidates.is_empty() {
        return Ok(ContextResolution::Unregistered);
    }
    Ok(ContextResolution::NeedsSelection { candidates })
}

/// Resolve a physical Git context to a registered repository id, if any.
///
/// Unregistered, ambiguous (`NeedsSelection`), and non-Git contexts map to
/// `None` (global scope). Never writes.
pub fn resolve_registered_repository_id(
    db: &Database,
    git: &PhysicalGitContext,
) -> Result<Option<RepositoryId>, OlorError> {
    match resolve_context(db, git)? {
        ContextResolution::Registered { repository, .. } => Ok(Some(repository.id)),
        ContextResolution::Unavailable { .. }
        | ContextResolution::Unregistered
        | ContextResolution::NeedsSelection { .. } => Ok(None),
    }
}

/// Read-only repository inspection: Git facts plus registry resolution.
///
/// Requires a current schema: a missing/older/newer database is a structured
/// error (contract §12.3). `worktree inspect` never reaches this function.
pub fn inspect_repository(db_path: &Path, path: &Path) -> Result<RepositoryInspection, OlorError> {
    let git = discovery::inspect(path)?;
    let database = open_read_only_current(db_path)?;
    let context = database.read_snapshot(|database| resolve_context(database, &git))?;
    Ok(RepositoryInspection { git, context })
}

/// Open an existing database for a read command, refusing anything that is not
/// the current schema (contract §12.3).
///
/// Creates nothing, creates no parent directory and migrates nothing. Shared by
/// `status`, `repo inspect`, `repo list` and `repo show` so the gating rule has
/// exactly one implementation.
pub fn open_read_only_current(db_path: &Path) -> Result<Database, OlorError> {
    if database_presence(db_path)? == DatabasePresence::Missing {
        return Err(missing_database_error(db_path));
    }

    let database = Database::open_read_only(db_path)?;
    match database.schema_state()? {
        SchemaState::Current => Ok(database),
        SchemaState::Older { found, required } => {
            Err(OlorError::migration_required(db_path, found, required))
        }
        SchemaState::Future { found, supported } => {
            Err(OlorError::schema_too_new(db_path, found, supported))
        }
        // An existing, readable file with `user_version = 0` is older, never
        // absent: absence is decided by the filesystem, not by the header.
        SchemaState::NotInitialized => {
            Err(OlorError::migration_required(db_path, 0, SCHEMA_VERSION))
        }
    }
}

/// Union of registry candidates that share at least one remote URL with the
/// inspected context, sorted by canonical common dir, with sorted and
/// deduplicated `matched_remote_urls`.
fn candidate_hints(
    db: &Database,
    git: &PhysicalGitContext,
) -> Result<Vec<ContextCandidate>, OlorError> {
    let remote_urls: BTreeSet<&str> = git.remote_urls().collect();
    let mut matches: BTreeMap<String, (RepositoryRecord, BTreeSet<String>)> = BTreeMap::new();

    for url in remote_urls {
        for repository in db.find_repositories_by_remote_url(url)? {
            let entry = matches
                .entry(repository.canonical_git_common_dir.clone())
                .or_insert((repository, BTreeSet::new()));
            entry.1.insert(url.to_owned());
        }
    }

    let mut candidates = Vec::with_capacity(matches.len());
    for (_, (repository, matched_remote_urls)) in matches {
        let worktrees = db.list_worktrees(repository.id)?;
        candidates.push(ContextCandidate {
            repository,
            matched_remote_urls: matched_remote_urls.into_iter().collect(),
            worktrees,
        });
    }
    Ok(candidates)
}

fn missing_database_error(db_path: &Path) -> OlorError {
    OlorError::storage("database does not exist; no read command creates it")
        .with_detail("db_path", json!(db_path.display().to_string()))
        .with_detail("reason", json!("missing"))
        .with_next_action(
            "write-path",
            "run `olor repo register --path <PATH>` to create and migrate the database",
        )
}
