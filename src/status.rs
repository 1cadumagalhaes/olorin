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
    ContextCandidate, ContextResolution, GateDecision, GateStage, GateStageRecord,
    PhysicalGitContext, RepositoryInspection, RepositoryRecord, StageExecutionState, StatusReport,
    StatusWorkflowFilter, StorageStatus, WorkflowStatus, path_to_text,
};
use crate::storage::{Database, DatabasePresence, SCHEMA_VERSION, SchemaState, database_presence};
use crate::time::Timestamp;

/// `reason` code used when the inspected path is not inside any Git repository.
const REASON_NOT_A_GIT_REPOSITORY: &str = "not_a_git_repository";
/// `reason` code used when no database file exists yet.
const REASON_STORAGE_NOT_INITIALIZED: &str = "storage_not_initialized";
/// `reason` code used when the inspected path is not inside any Git repository.
const GATE_REASON_NOT_A_GIT_REPOSITORY: &str =
    "not a git repository: the gate speaks only for registered work";
/// `reason` code used when no database file exists yet.
const GATE_REASON_NO_STATE: &str = "no state file: nothing is tracked here";
/// `reason` code used when the repository is not registered.
const GATE_REASON_UNREGISTERED: &str = "repository is not registered";
/// `reason` code used when remote hints match more than one repository.
const GATE_REASON_AMBIGUOUS: &str =
    "repository is not uniquely registered; choose one with `repo show`";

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

/// Read-only pre-stop decision: may the calling turn stop?
///
/// It answers with a decision, not a report: [`GateDecision::can_stop`] is
/// true exactly when every open stage of this repository's tasks is deferred
/// with a deadline, externally blocked with an unblock action, blocked by
/// dependencies of such a stage, or already accepted. Runnable means a stage is
/// `eligible`, `submitted` awaiting review, or `stale`.
///
/// The gate never creates, migrates or writes storage. A missing database, a
/// path outside Git, or an unregistered repository all answer `can_stop: true`:
/// the gate speaks only for registered work.
pub fn gate(
    db_path: &Path,
    path: &Path,
    explain: bool,
    actor: Option<&str>,
) -> Result<GateDecision, OlorError> {
    let git = discovery::inspect(path)?;
    if git.git_common_dir().is_none() {
        return Ok(allowed(GATE_REASON_NOT_A_GIT_REPOSITORY, explain));
    }
    if database_presence(db_path)? == DatabasePresence::Missing {
        return Ok(allowed(GATE_REASON_NO_STATE, explain));
    }

    let database = open_read_only_current(db_path)?;
    let (context, records) = database.read_snapshot(|database| {
        let context = resolve_context(database, &git)?;
        let records = match &context {
            ContextResolution::Registered {
                repository,
                worktree,
                ..
            } => database.repository_gate_stages(
                repository.id,
                worktree.as_ref().map(|worktree| worktree.id),
                Timestamp::now()?,
            )?,
            ContextResolution::Unavailable { .. }
            | ContextResolution::Unregistered
            | ContextResolution::NeedsSelection { .. } => Vec::new(),
        };
        Ok((context, records))
    })?;

    Ok(match context {
        ContextResolution::Registered { .. } => decide(records, explain, actor),
        ContextResolution::Unregistered => allowed(GATE_REASON_UNREGISTERED, explain),
        ContextResolution::NeedsSelection { .. } => allowed(GATE_REASON_AMBIGUOUS, explain),
        ContextResolution::Unavailable { .. } => allowed(GATE_REASON_NOT_A_GIT_REPOSITORY, explain),
    })
}

/// Allow a stop with no stage list and a stated reason.
fn allowed(reason: &str, explain: bool) -> GateDecision {
    GateDecision {
        can_stop: true,
        runnable: Vec::new(),
        blocked: Vec::new(),
        reason: reason.to_owned(),
        explanation: explain.then(|| format!("olor gate: you may stop ({reason}).")),
    }
}

/// Classify every open stage and build the decision and its reasons.
fn decide(records: Vec<GateStageRecord>, explain: bool, actor: Option<&str>) -> GateDecision {
    let mut runnable: Vec<GateStage> = Vec::new();
    let mut blocked: Vec<GateStage> = Vec::new();
    let mut open_stages = 0usize;
    // `unsettled`: nothing here can run and nothing names how it comes back.
    // `held`: the caller's own live lease; settling is the caller's to do.
    // `elsewhere`: a live lease held by someone else. Reported, never enforced:
    // waiting on a peer is done by ending the turn, not by spinning on it.
    let mut unsettled = 0usize;
    let mut held = 0usize;
    let mut elsewhere = 0usize;
    let mut verification_blockers = 0usize;

    for record in records {
        if let Some(verification) = record.stage.verification.as_ref() {
            verification_blockers += verification
                .iter()
                .filter(|item| {
                    matches!(
                        item.status,
                        crate::models::GateVerificationStatus::Missing
                            | crate::models::GateVerificationStatus::Failed
                            | crate::models::GateVerificationStatus::Stale
                    )
                })
                .count();
        }
        open_stages += 1;
        match record.stage.state {
            StageExecutionState::Eligible
            | StageExecutionState::Submitted
            | StageExecutionState::Stale => runnable.push(record.stage),
            StageExecutionState::Deferred => {
                if record.deferred_until_ms.is_none() {
                    unsettled += 1;
                }
                blocked.push(record.stage);
            }
            StageExecutionState::ExternallyBlocked => {
                if record.unblock_action.is_none() {
                    unsettled += 1;
                }
                blocked.push(record.stage);
            }
            StageExecutionState::Claimed => {
                // Without an actor the gate cannot tell its own claim from a
                // peer's, so it reports instead of refusing: a turn that cannot
                // act on a stage has no reason to be held open by it.
                let mine = actor.is_some_and(|who| record.stage.holder.as_deref() == Some(who));
                if mine {
                    held += 1;
                } else {
                    elsewhere += 1;
                }
                blocked.push(record.stage);
            }
            // A dependency chain ends in an open stage, and every open stage
            // that is not classed already refuses on its own; a chain that ends
            // in a superseded predecessor can never become runnable, so it does
            // not hold the gate forever.
            StageExecutionState::BlockedByDependencies => blocked.push(record.stage),
            StageExecutionState::Accepted
            | StageExecutionState::Superseded
            | StageExecutionState::TaskClosed => {}
        }
    }

    let can_stop = runnable.is_empty() && unsettled == 0 && held == 0 && verification_blockers == 0;
    let reason = if open_stages == 0 {
        "no open stages for this repository: nothing holds the turn".to_owned()
    } else {
        gate_reason(&runnable, unsettled, held, elsewhere, verification_blockers)
    };
    let explanation = explain.then(|| gate_explanation(can_stop, &runnable, &blocked, &reason));
    GateDecision {
        can_stop,
        runnable,
        blocked,
        reason,
        explanation,
    }
}

fn gate_reason(
    runnable: &[GateStage],
    unsettled: usize,
    held: usize,
    elsewhere: usize,
    verification_blockers: usize,
) -> String {
    if runnable.is_empty()
        && unsettled == 0
        && held == 0
        && elsewhere == 0
        && verification_blockers == 0
    {
        return "no runnable work: every open stage is deferred with a deadline, \
                blocked with an unblock action, or already accepted"
            .to_owned();
    }
    let mut clauses = Vec::new();
    if !runnable.is_empty() {
        let required = runnable.iter().filter(|stage| stage.required).count();
        clauses.push(format!(
            "{} runnable stage{} ({required} required): work, defer or class {} before stopping",
            runnable.len(),
            if runnable.len() == 1 { "" } else { "s" },
            if runnable.len() == 1 { "it" } else { "them" },
        ));
    }
    if unsettled != 0 {
        clauses.push(format!(
            "{unsettled} open stage{} with no deadline or unblock action; \
             defer with --until or submit --outcome blocked --blocker-class external",
            if unsettled == 1 { "" } else { "s" },
        ));
    }
    if held != 0 {
        clauses.push(format!(
            "you hold a live claim on {held} stage{}: renew, release or submit {}",
            if held == 1 { "" } else { "s" },
            if held == 1 { "it" } else { "them" },
        ));
    }
    if elsewhere != 0 {
        clauses.push(format!(
            "{elsewhere} stage{} held by another actor; recover or transfer {} once the lease expires",
            if elsewhere == 1 { "" } else { "s" },
            if elsewhere == 1 { "it" } else { "them" },
        ));
    }
    if verification_blockers != 0 {
        clauses.push(format!(
            "{verification_blockers} required verifier{} not satisfied: import a passing observation, record a waiver, or reject the stage",
            if verification_blockers == 1 { "" } else { "s" },
        ));
    }
    clauses.join("; ")
}

fn gate_explanation(
    can_stop: bool,
    runnable: &[GateStage],
    blocked: &[GateStage],
    reason: &str,
) -> String {
    let mut out = String::new();
    if can_stop {
        out.push_str("olor gate: you may stop.");
    } else {
        out.push_str("olor gate: this turn may not stop yet.");
    }
    out.push('\n');
    out.push_str("reason: ");
    out.push_str(reason);
    for (label, stages) in [("runnable", runnable), ("blocked", blocked)] {
        for stage in stages {
            out.push_str(&format!(
                "\n- {label}: {} [{}] {} ({})",
                stage.stage_id,
                stage.state.as_str(),
                stage.title,
                if stage.required {
                    "required"
                } else {
                    "optional"
                },
            ));
            if let Some(holder) = stage.holder.as_deref() {
                out.push_str(&format!(
                    ", held by {holder} for {} ms",
                    stage.claim_age_ms.unwrap_or(0)
                ));
            }
        }
    }
    out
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
