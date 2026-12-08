//! CLI contract — **OWNER: CLI/status lane**.
//!
//! Dispatch only: every command validates its own arguments, delegates to
//! [`crate::status`], [`crate::storage`] or [`crate::discovery`], and emits
//! exactly one JSON document. No SQL and no Git invocation lives here.
//!
//! Frozen surface (see `docs/implementation-contract.md` and
//! `docs/phase-2-contract.md`, including the normative "Integration freeze"
//! corrections):
//!
//! ```text
//! olor status            [--path PATH] [--db-path PATH]
//! olor repo register     --idempotency-key KEY --actor NAME [--db-path PATH]
//!                        [--path PATH] [--session ID] [--harness ID]
//! olor repo list         [--db-path PATH]
//! olor repo show         <REPOSITORY_ID> [--db-path PATH]
//! olor repo inspect      [--path PATH] [--db-path PATH]
//! olor worktree inspect  [--path PATH]
//! olor work create       --idempotency-key KEY --actor NAME --title TITLE
//!                        [--description TEXT] [--repository REPOSITORY_ID]...
//!                        [--session ID] [--harness ID] [--db-path PATH]
//! olor work list         [--repository REPOSITORY_ID] [--db-path PATH]
//! olor work show         <WORK_ITEM_ID> [--db-path PATH]
//! olor task create       --idempotency-key KEY --actor NAME --work WORK_ITEM_ID
//!                        --title TITLE [--description TEXT] [--simple]
//!                        [--session ID] [--harness ID] [--db-path PATH]
//! olor task show         <TASK_ID> [--db-path PATH]
//! olor task editors set  <TASK_ID> --expected-version N
//!                        [--add ACTOR]... [--remove ACTOR]...
//!                        --idempotency-key KEY --actor NAME [--db-path PATH]
//! olor task approver set <TASK_ID> --expected-version N
//!                        [--approver ACTOR | --clear-approver]
//!                        --idempotency-key KEY --actor NAME [--db-path PATH]
//! olor stage add   --task TASK_ID --title TITLE [--description TEXT]
//!                  [--required | --optional] --expected-task-version N
//!                  --idempotency-key KEY --actor NAME [--db-path PATH]
//! olor stage show  <STAGE_ID> [--db-path PATH]
//! olor stage edit  <STAGE_ID> --expected-stage-version N
//!                  [--title TITLE] [--description TEXT | --clear-description]
//!                  [--required | --optional]
//!                  --idempotency-key KEY --actor NAME [--db-path PATH]
//! olor stage approver set <STAGE_ID> --expected-stage-version N
//!                  [--approver ACTOR | --clear-approver]
//!                  --idempotency-key KEY --actor NAME [--db-path PATH]
//! olor stage remove <STAGE_ID> --expected-task-version N
//!                  --expected-stage-version M
//!                  --idempotency-key KEY --actor NAME [--db-path PATH]
//! olor stage depends add    <STAGE_ID> --on PREDECESSOR_STAGE_ID
//!                  --expected-task-version N
//!                  --idempotency-key KEY --actor NAME [--db-path PATH]
//! olor stage depends remove <STAGE_ID> --on PREDECESSOR_STAGE_ID
//!                  --expected-task-version N
//!                  --idempotency-key KEY --actor NAME [--db-path PATH]
//! ```
//!
//! Phase 3 extends that surface with execution, review and task closure
//! (`docs/phase-3-contract.md` §7):
//!
//! ```text
//! olor task create   ... [--simple] [--claim] [--lease-ms MS]
//! olor task complete <TASK_ID> --expected-version N [--reason TEXT]
//!                    --idempotency-key KEY --actor NAME [--session ID]
//!                    [--harness ID]
//! olor task fail     <TASK_ID> --expected-version N --reason TEXT ...
//! olor task cancel   <TASK_ID> --expected-version N --reason TEXT ...
//! olor stage assign   <STAGE_ID> --expected-stage-version N
//!                     (--assignee ACTOR | --clear-assignee) ...
//! olor stage supersede <STAGE_ID> --title TITLE [--description TEXT]
//!                     (--required | --optional) --expected-task-version N
//!                     --expected-stage-version M ...
//! olor stage claim    <STAGE_ID> [--lease-ms MS] ...
//! olor stage renew    <STAGE_ID> --claim-id CLAIM_ID --generation G
//!                     [--lease-ms MS] ...
//! olor stage release  <STAGE_ID> --claim-id CLAIM_ID --generation G
//!                     [--reason TEXT] ...
//! olor stage recover  <STAGE_ID> --claim-id CLAIM_ID --generation G
//!                     [--reason TEXT] ...
//! olor stage transfer <STAGE_ID> --claim-id CLAIM_ID --generation G --to ACTOR
//!                     [--lease-ms MS] [--reason TEXT] ...
//! olor stage submit   <STAGE_ID> --claim-id CLAIM_ID --generation G
//!                     --outcome <succeeded|failed|blocked> [--reason TEXT]
//!                     [--self-accept] [--complete-task] ...
//! olor stage accept   <STAGE_ID> --attempt ATTEMPT_ID [--reason TEXT] ...
//! olor stage reject   <STAGE_ID> --attempt ATTEMPT_ID --reason TEXT ...
//! ```
//!
//! Phase 4 adds durable context (`docs/phase-4-contract.md` §6):
//!
//! ```text
//! olor finding add    --repository REPO_ID --title TITLE [--description TEXT]
//!                     [--work WORK_ID] [--task TASK_ID] [--stage STAGE_ID]
//!                     [--attempt ATTEMPT_ID] --idempotency-key KEY --actor NAME
//!                     [--session ID] [--harness ID]
//! olor finding update <FINDING_ID> --expected-version N [--title TITLE]
//!                     [--description TEXT | --clear-description]
//!                     [--disposition <open|resolved|dismissed|deferred>]
//!                     [--reason TEXT | --clear-reason]
//!                     --idempotency-key KEY --actor NAME [--session ID]
//!                     [--harness ID]
//! olor finding list   [--repository REPO_ID]
//!                     [--disposition <open|resolved|dismissed|deferred>]
//!                     [--unresolved-only]
//! olor finding show   <FINDING_ID>
//! olor evidence add   (--attempt ATTEMPT_ID | --finding FINDING_ID) --kind KIND
//!                     [--ref TEXT] [--inline TEXT] [--description TEXT]
//!                     [--source TEXT] --idempotency-key KEY --actor NAME
//!                     [--session ID] [--harness ID]
//! olor evidence list  (--attempt ATTEMPT_ID | --finding FINDING_ID)
//! olor ref add        (--work WORK_ID | --task TASK_ID | --stage STAGE_ID
//!                     | --attempt ATTEMPT_ID | --finding FINDING_ID)
//!                     --system SYSTEM [--external-id ID] [--url URL]
//!                     [--title TITLE] --idempotency-key KEY --actor NAME
//!                     [--session ID] [--harness ID]
//! olor ref list       (--work WORK_ID | --task TASK_ID | --stage STAGE_ID
//!                     | --attempt ATTEMPT_ID | --finding FINDING_ID)
//! olor worktree bind  <WORKTREE_ID> --work WORK_ITEM_ID --idempotency-key KEY
//!                     --actor NAME [--session ID] [--harness ID]
//! olor worktree unbind <WORKTREE_ID> --idempotency-key KEY --actor NAME
//!                     [--session ID] [--harness ID]
//! ```
//!
//! Findings, evidence, external references and worktree bindings are never
//! inferred: only the write verbs above create them, and every read verb opens
//! storage read-only. Each Phase 4 write verb validates its ids, versions and
//! flag combinations *before* any database is opened, so a bad invocation is a
//! `usage` failure that never creates or migrates storage.
//!
//! The `...` tail of every Phase 3 verb is
//! `--idempotency-key KEY --actor NAME [--session ID] [--harness ID]`.
//! Every Phase 3 write verb validates its typed ids, positive counters, lease
//! bounds and flag combinations *before* any database is opened, so a bad
//! invocation is a `usage` failure that never creates or migrates storage.
//!
//! `task edit` is deliberately absent: the approved plan never asked for a task
//! title/description edit verb (`docs/phase-2-contract.md` §1, §7). `stage
//! depends add/remove` edits the task-local DAG and compares the task version;
//! `stage remove` refuses while any edge is incident and lists the ids to
//! detach.
//!
//! `--db-path` is an optional override for every command that uses storage.
//! Default resolution is delegated to [`crate::paths::resolve_db_path`]
//! (`$XDG_STATE_HOME/olorin/olorin.sqlite3` or
//! `$HOME/.local/state/olorin/olorin.sqlite3` on Linux/Unix,
//! `$HOME/Library/Application Support/olorin/olorin.sqlite3` on macOS,
//! `%LOCALAPPDATA%\olorin\olorin.sqlite3` on Windows). Write intent comes from
//! an explicit write verb, never from naming a database path.
//!
//! Exactly one JSON document is written to stdout per invocation; the process
//! exit code carries the error class. `olor gate` adds one deliberate exception:
//! it keeps the success envelope and exits 10 while runnable work remains.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use clap::{Args, Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::config::{self, LoadedConfig};
use crate::discovery;
use crate::error::{ErrorCode, OlorError};
use crate::idempotency::IdempotencyKey;
use crate::ids::{
    AttemptId, ClaimId, FindingId, RepositoryId, StageId, TaskId, VerificationRunId,
    VerificationWaiverId, WorkItemId, WorktreeId,
};
use crate::models::{
    AcceptAttemptRequest, ActorMetadata, AddEvidenceBatchRequest, AddEvidenceRequest,
    AddExternalRefRequest, AddFindingRequest, AddStageDependencyRequest, AddStageRequest,
    ApplyStageGraphRequest, AssignStageRequest, BindWorktreeRequest, ClaimStageRequest,
    CloseTaskRequest, CreateGraphTaskRequest, CreateSimpleClaimedTaskRequest, CreateTaskRequest,
    CreateWorkItemRequest, DeferStageRequest, DeferTaskRequest, EditStageRequest, EvidenceItemSpec,
    EvidenceList, EvidenceTarget, ExternalRefList, ExternalRefTarget, FindingDisposition,
    FindingList, FindingOrigin, ListFindingsFilter, ListScope, ListTasksFilter,
    RecoverClaimRequest, RegisterRepositoryRequest, RejectAttemptRequest, ReleaseClaimRequest,
    RemoveStageDependencyRequest, RemoveStageRequest, RenewClaimRequest, RepositoryList,
    ResumeStageRequest, ResumeTaskRequest, SetTaskApproverRequest, SetTaskEditorsRequest,
    StageApproverRequest, StageGraphSpec, SubmitAttemptRequest, SubmitOutcomeKind,
    SupersedeStageRequest, TaskClosureOutcomeKind, TaskPolicyRefreshRequest, TaskStatusFilter,
    TransferClaimRequest, UnbindWorktreeRequest, UpdateFindingRequest, WorkItemList,
    validate_actor, validate_description, validate_evidence_artifact, validate_evidence_kind,
    validate_external_id, validate_external_system, validate_inline_evidence,
    validate_optional_reason, validate_reason, validate_reference, validate_source, validate_title,
    validate_unblock_action,
};
use crate::output::{ErrorDocument, SuccessDocument, render};
use crate::status;
use crate::storage::Database;
use crate::telemetry::{self, TelemetryEvent, TelemetryKind};
use crate::time::{LeaseDuration, SnoozeDuration, Timestamp};
use crate::version::{Generation, Version};

/// Frozen `command` ids used in the JSON envelope.
pub const COMMAND_STATUS: &str = "status";
pub const COMMAND_GATE: &str = "gate";
pub const COMMAND_MIGRATE: &str = "migrate";
pub const COMMAND_REPO_REGISTER: &str = "repo.register";
pub const COMMAND_REPO_LIST: &str = "repo.list";
pub const COMMAND_REPO_SHOW: &str = "repo.show";
pub const COMMAND_REPO_INSPECT: &str = "repo.inspect";
pub const COMMAND_WORKTREE_INSPECT: &str = "worktree.inspect";
pub const COMMAND_WORK_CREATE: &str = "work.create";
pub const COMMAND_WORK_LIST: &str = "work.list";
pub const COMMAND_WORK_SHOW: &str = "work.show";
pub const COMMAND_TASK_CREATE: &str = "task.create";
pub const COMMAND_TASK_POLICY_REFRESH: &str = "task.policy.refresh";
pub const COMMAND_TASK_SHOW: &str = "task.show";
pub const COMMAND_TASK_LIST: &str = "task.list";
pub const COMMAND_TASK_DEFER: &str = "task.defer";
pub const COMMAND_TASK_RESUME: &str = "task.resume";
pub const COMMAND_TASK_EDITORS_SET: &str = "task.editors.set";
pub const COMMAND_TASK_APPROVER_SET: &str = "task.approver.set";
pub const COMMAND_STAGE_ADD: &str = "stage.add";
pub const COMMAND_STAGE_SHOW: &str = "stage.show";
pub const COMMAND_STAGE_GRAPH_APPLY: &str = "stage.graph.apply";
pub const COMMAND_STAGE_DEFER: &str = "stage.defer";
pub const COMMAND_STAGE_RESUME: &str = "stage.resume";
pub const COMMAND_STAGE_EDIT: &str = "stage.edit";
pub const COMMAND_STAGE_APPROVER_SET: &str = "stage.approver.set";
pub const COMMAND_STAGE_REMOVE: &str = "stage.remove";
pub const COMMAND_STAGE_DEPENDS_ADD: &str = "stage.depends.add";
pub const COMMAND_STAGE_DEPENDS_REMOVE: &str = "stage.depends.remove";
pub const COMMAND_TASK_COMPLETE: &str = "task.complete";
pub const COMMAND_TASK_FAIL: &str = "task.fail";
pub const COMMAND_TASK_CANCEL: &str = "task.cancel";
pub const COMMAND_STAGE_ASSIGN: &str = "stage.assign";
pub const COMMAND_STAGE_SUPERSEDE: &str = "stage.supersede";
pub const COMMAND_STAGE_CLAIM: &str = "stage.claim";
pub const COMMAND_STAGE_RENEW: &str = "stage.renew";
pub const COMMAND_STAGE_RELEASE: &str = "stage.release";
pub const COMMAND_STAGE_RECOVER: &str = "stage.recover";
pub const COMMAND_STAGE_TRANSFER: &str = "stage.transfer";
pub const COMMAND_STAGE_SUBMIT: &str = "stage.submit";
pub const COMMAND_STAGE_ACCEPT: &str = "stage.accept";
pub const COMMAND_STAGE_REJECT: &str = "stage.reject";
pub const COMMAND_FINDING_ADD: &str = "finding.add";
pub const COMMAND_FINDING_UPDATE: &str = "finding.update";
pub const COMMAND_FINDING_LIST: &str = "finding.list";
pub const COMMAND_FINDING_SHOW: &str = "finding.show";
pub const COMMAND_EVIDENCE_ADD: &str = "evidence.add";
pub const COMMAND_EVIDENCE_LIST: &str = "evidence.list";
pub const COMMAND_REF_ADD: &str = "ref.add";
pub const COMMAND_REF_LIST: &str = "ref.list";
pub const COMMAND_WORKTREE_BIND: &str = "worktree.bind";
pub const COMMAND_WORKTREE_UNBIND: &str = "worktree.unbind";
pub const COMMAND_VERIFY_IMPORT: &str = "verify.import";
pub const COMMAND_VERIFY_ASSERT: &str = "verify.assert";
pub const COMMAND_VERIFY_LIST: &str = "verify.list";
pub const COMMAND_VERIFY_SHOW: &str = "verify.show";
pub const COMMAND_VERIFY_RUN: &str = "verify.run";
pub const COMMAND_VERIFY_BASELINE_SET: &str = "verify.baseline.set";
pub const COMMAND_VERIFY_BASELINE_SHOW: &str = "verify.baseline.show";
pub const COMMAND_VERIFY_WAIVER_ADD: &str = "verify.waiver.add";
pub const COMMAND_VERIFY_WAIVER_REVOKE: &str = "verify.waiver.revoke";
pub const COMMAND_VERIFY_WAIVER_LIST: &str = "verify.waiver.list";
pub const COMMAND_CONFIG_VALIDATE: &str = "config.validate";
pub const COMMAND_CONFIG_EFFECTIVE: &str = "config.effective";
pub const COMMAND_INIT_PLAN: &str = "init.plan";
pub const COMMAND_INIT_APPLY: &str = "init.apply";

/// `olor` command line.
#[derive(Debug, Parser)]
#[command(
    name = "olor",
    version,
    about = "Durable, repository-aware execution state for coding agents",
    long_about = "Olorin stores facts, validates operations and reports state. It never runs \
                  agents, never chooses the next step and never mutates state from a read.",
    disable_help_subcommand = true,
    arg_required_else_help = false
)]
pub struct Cli {
    /// Override the default SQLite state database path.
    #[arg(long, global = true, value_name = "PATH")]
    pub db_path: Option<PathBuf>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Read-only status: Git context, registry resolution, storage state.
    Status {
        /// Path to inspect; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Restrict workflow status to a work item.
        #[arg(long, value_name = "WORK_ID")]
        work: Option<String>,
        /// Restrict workflow status to tasks owned by this actor.
        #[arg(long, value_name = "ACTOR")]
        owner: Option<String>,
    },
    /// Read-only pre-stop decision: may this turn stop?
    ///
    /// Exits 0 when nothing is runnable, and 10 when runnable work remains — a
    /// decision, not an error. A missing state file, a path outside Git, or an
    /// unregistered repository exits 0: the gate never creates state.
    Gate {
        /// Path to inspect; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Include the human summary under `result.gate.explanation`.
        #[arg(long)]
        explain: bool,
        /// Acting identity: a live claim held by this actor holds the turn.
        #[arg(long, value_name = "NAME", env = "OLOR_ACTOR")]
        actor: Option<String>,
    },
    /// Upgrade an existing state database to the current schema.
    ///
    /// Migrate is an explicit infrastructure write, not a ledger mutation, so it
    /// takes neither `--idempotency-key` nor `--actor`. When no database file
    /// exists yet, it reports `storage_not_initialized` without creating one.
    Migrate {
        /// Optional path accepted for CLI parity; not required because migrate operates on the database, not a worktree.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
    },
    /// Explicit repository registry operations.
    Repo {
        #[command(subcommand)]
        command: RepoCommand,
    },
    /// Physical Git inspection.
    Worktree {
        #[command(subcommand)]
        command: WorktreeCommand,
    },
    /// Work items: create and query objectives over registered repositories.
    Work {
        #[command(subcommand)]
        command: WorkCommand,
    },
    /// Tasks: create and query a task and manage its role metadata.
    Task {
        #[command(subcommand)]
        command: TaskCommand,
    },
    /// Validate and inspect repository policy declarations (no database access).
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Import, assert, inspect and govern verification observations (schema v7).
    Verify {
        #[command(subcommand)]
        command: VerifyCommand,
    },
    /// Propose or write the starter repository configuration (no database access).
    Init {
        /// Plan changes without writing.
        #[arg(long, conflicts_with = "apply")]
        plan: bool,
        /// Apply the candidate; requires --confirm.
        #[arg(long, conflicts_with = "plan")]
        apply: bool,
        /// Confirm the explicit configuration write.
        #[arg(long, requires = "apply")]
        confirm: bool,
        /// Replace an existing configuration file.
        #[arg(long, requires_all = ["apply", "confirm"])]
        force: bool,
        /// Repository root; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
    },
    /// Stages: local definitions, approver overrides and the task DAG.
    Stage {
        #[command(subcommand)]
        command: StageCommand,
    },
    /// Repository-scoped durable findings (Phase 4).
    Finding {
        #[command(subcommand)]
        command: FindingCommand,
    },
    /// Lightweight evidence attached to an attempt or a finding (Phase 4).
    Evidence {
        #[command(subcommand)]
        command: EvidenceCommand,
    },
    /// External reference links attached to any entity (Phase 4).
    Ref {
        #[command(subcommand)]
        command: RefCommand,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskPolicyCommand {
    /// Capture the current configured policy as a new immutable revision.
    Refresh {
        task: String,
        #[arg(long, value_name = "N")]
        expected_version: i64,
        #[arg(long, value_name = "TEXT")]
        reason: String,
        #[arg(long, value_name = "NAME")]
        template: Option<String>,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum FindingCommand {
    /// Record one durable finding; never inferred, never blocks work.
    Add {
        /// Registered repository the finding belongs to.
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: String,
        /// Finding title.
        #[arg(long, value_name = "TITLE")]
        title: String,
        /// Optional finding description.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// Optional origin work item.
        #[arg(long, value_name = "WORK_ID")]
        work: Option<String>,
        /// Optional origin task.
        #[arg(long, value_name = "TASK_ID")]
        task: Option<String>,
        /// Optional origin stage.
        #[arg(long, value_name = "STAGE_ID")]
        stage: Option<String>,
        /// Optional origin attempt.
        #[arg(long, value_name = "ATTEMPT_ID")]
        attempt: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor recorded with the finding.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the finding.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the finding.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Edit one finding independently of its originating task (write verb).
    ///
    /// Optimistic concurrency on `--expected-version`: a stale version is a
    /// `conflict` and never a silent overwrite. Passing `--disposition dismissed`
    /// or `--disposition deferred` requires `--reason`; omit `--disposition` to
    /// edit other fields while keeping an existing disposition and reason.
    /// Passing `--disposition open` together with `--reason` is rejected.
    Update {
        /// Finding id in canonical text form.
        finding: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// New title; omitted leaves the stored title unchanged.
        #[arg(long, value_name = "TITLE")]
        title: Option<String>,
        /// New description.
        #[arg(long, value_name = "TEXT", conflicts_with = "clear_description")]
        description: Option<String>,
        /// Remove the stored description.
        #[arg(long = "clear-description")]
        clear_description: bool,
        /// New disposition; omitted leaves the stored one unchanged.
        #[arg(long, value_name = "DISPOSITION")]
        disposition: Option<FindingDispositionArg>,
        /// Disposition note.
        #[arg(long, value_name = "TEXT", conflicts_with = "clear_reason")]
        reason: Option<String>,
        /// Remove the stored disposition note.
        #[arg(long = "clear-reason")]
        clear_reason: bool,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor recorded with the edit.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the edit.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the edit.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// List findings, scoped to the current registered repository by default (read-only).
    List {
        /// Restrict to findings of this registered repository.
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
        /// List findings across all repositories instead of scoping to `--path`.
        #[arg(long = "all-repositories")]
        all_repositories: bool,
        /// Path used to resolve the current repository context; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Restrict to one disposition.
        #[arg(long, value_name = "DISPOSITION", conflicts_with = "unresolved_only")]
        disposition: Option<FindingDispositionArg>,
        /// Only findings still `open`.
        #[arg(long = "unresolved-only")]
        unresolved_only: bool,
        /// Restrict findings to this work item.
        #[arg(long)]
        work: Option<String>,
        /// Restrict findings to this task.
        #[arg(long)]
        task: Option<String>,
        /// Restrict findings to this stage.
        #[arg(long)]
        stage: Option<String>,
        /// Maximum rows to return (1–200).
        #[arg(long, default_value_t = 50, allow_hyphen_values = true)]
        limit: i64,
        /// Continue after this opaque pagination cursor.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Show one finding with its evidence and external references (read-only).
    Show {
        /// Finding id in canonical text form.
        finding: String,
    },
}

/// `--disposition` of the finding verbs, spelled exactly as it is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum FindingDispositionArg {
    Open,
    Resolved,
    Dismissed,
    Deferred,
}

impl FindingDispositionArg {
    const fn disposition(self) -> FindingDisposition {
        match self {
            Self::Open => FindingDisposition::Open,
            Self::Resolved => FindingDisposition::Resolved,
            Self::Dismissed => FindingDisposition::Dismissed,
            Self::Deferred => FindingDisposition::Deferred,
        }
    }
}

/// The two evidence verbs: `add` carries every evidence field, `list` only the
/// target. The size gap is inherent to a CLI argument enum (parsed once per
/// process, never stored), so the lint is allowed rather than papered over with
/// boxed arguments.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
pub enum EvidenceCommand {
    /// Attach one evidence record to an attempt or a finding (write verb).
    Add {
        /// Execution attempt the evidence describes; excludes `--finding`.
        #[arg(long, value_name = "ATTEMPT_ID", conflicts_with = "finding")]
        attempt: Option<String>,
        /// Finding the evidence supports; excludes `--attempt`.
        #[arg(long, value_name = "FINDING_ID")]
        finding: Option<String>,
        /// Evidence kind token, e.g. `log`, `snippet`, `screenshot`.
        #[arg(long, value_name = "KIND", conflicts_with_all = ["batch_file", "batch_json"])]
        kind: Option<String>,
        /// Read multiple evidence records from a JSON file.
        #[arg(long, value_name = "PATH", conflicts_with = "batch_json", conflicts_with_all = ["kind", "reference", "inline", "description", "source"])]
        batch_file: Option<PathBuf>,
        /// Provide multiple evidence records as JSON text.
        #[arg(long, value_name = "JSON", conflicts_with = "batch_file", conflicts_with_all = ["kind", "reference", "inline", "description", "source"])]
        batch_json: Option<String>,
        /// Outside reference (path, URL, id); at least one of `--ref`/`--inline`.
        #[arg(long = "ref", value_name = "TEXT")]
        reference: Option<String>,
        /// Short inline evidence text; at least one of `--ref`/`--inline`.
        #[arg(long = "inline", value_name = "TEXT")]
        inline: Option<String>,
        /// Optional description.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// Optional provenance of the evidence.
        #[arg(long, value_name = "TEXT")]
        source: Option<String>,
        /// Artifact URI (required with --sha256 for frame/measurement/artifact).
        #[arg(long, value_name = "URI", conflicts_with_all = ["batch_file", "batch_json"])]
        artifact: Option<String>,
        /// SHA-256 digest paired with --artifact.
        #[arg(long, value_name = "HEX", conflicts_with_all = ["batch_file", "batch_json"])]
        sha256: Option<String>,
        /// Optional artifact media type.
        #[arg(long, value_name = "TEXT", conflicts_with_all = ["batch_file", "batch_json"])]
        media_type: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor recorded with the evidence.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the evidence.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the evidence.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// List the evidence of one attempt or finding (read-only).
    List {
        /// Execution attempt whose evidence is listed.
        #[arg(long, value_name = "ATTEMPT_ID", conflicts_with = "finding")]
        attempt: Option<String>,
        /// Finding whose evidence is listed.
        #[arg(long, value_name = "FINDING_ID")]
        finding: Option<String>,
        /// Maximum rows to return (1–200).
        #[arg(long, default_value_t = 50, allow_hyphen_values = true)]
        limit: i64,
        /// Continue after this opaque pagination cursor.
        #[arg(long)]
        cursor: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RefCommand {
    /// Attach one external reference to any entity (write verb).
    Add {
        /// Target work item.
        #[arg(long, value_name = "WORK_ID")]
        work: Option<String>,
        /// Target task.
        #[arg(long, value_name = "TASK_ID")]
        task: Option<String>,
        /// Target stage.
        #[arg(long, value_name = "STAGE_ID")]
        stage: Option<String>,
        /// Target attempt.
        #[arg(long, value_name = "ATTEMPT_ID")]
        attempt: Option<String>,
        /// Target finding.
        #[arg(long, value_name = "FINDING_ID")]
        finding: Option<String>,
        /// External system token, e.g. `github`, `jira`.
        #[arg(long, value_name = "SYSTEM")]
        system: String,
        /// Identifier inside that system; at least one of `--external-id`/`--url`.
        #[arg(long = "external-id", value_name = "ID")]
        external_id: Option<String>,
        /// URL of the reference; at least one of `--external-id`/`--url`.
        #[arg(long, value_name = "URL")]
        url: Option<String>,
        /// Optional title.
        #[arg(long, value_name = "TITLE")]
        title: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor recorded with the reference.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the reference.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the reference.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// List the external references of one entity (read-only).
    List {
        /// Target work item.
        #[arg(long, value_name = "WORK_ID")]
        work: Option<String>,
        /// Target task.
        #[arg(long, value_name = "TASK_ID")]
        task: Option<String>,
        /// Target stage.
        #[arg(long, value_name = "STAGE_ID")]
        stage: Option<String>,
        /// Target attempt.
        #[arg(long, value_name = "ATTEMPT_ID")]
        attempt: Option<String>,
        /// Target finding.
        #[arg(long, value_name = "FINDING_ID")]
        finding: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum RepoCommand {
    /// Explicitly register the repository (and current worktree) of a path.
    ///
    /// This is the only command that may create or migrate the database, and it
    /// never binds a worktree to a work item.
    Register {
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Path to register; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Advisory actor recorded with the registration.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the registration.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the registration.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// List registered repositories and their worktrees (read-only).
    List,
    /// Show one registered repository (read-only).
    Show {
        /// Repository id in canonical text form.
        repository: String,
    },
    /// Inspect Git facts and registry resolution for a path (read-only).
    Inspect {
        /// Path to inspect; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum WorkCommand {
    /// Create one work item (the write verb of the work model).
    Create {
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor recorded with the work item.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Work item title.
        #[arg(long, value_name = "TITLE")]
        title: String,
        /// Optional work item description.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// Already registered repository id; repeatable, order irrelevant.
        #[arg(long = "repository", value_name = "REPOSITORY_ID")]
        repository: Vec<String>,
        /// Advisory session recorded with the work item.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the work item.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// List work items, scoped to the current registered repository by default (read-only).
    List {
        /// Restrict to work items associated with this registered repository.
        #[arg(long = "repository", value_name = "REPOSITORY_ID")]
        repository: Option<String>,
        /// List work items across all repositories instead of scoping to `--path`.
        #[arg(long = "all-repositories")]
        all_repositories: bool,
        /// Path used to resolve the current repository context; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Maximum rows to return (1–200).
        #[arg(long, default_value_t = 50, allow_hyphen_values = true)]
        limit: i64,
        /// Continue after this opaque pagination cursor.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Show one work item (read-only).
    Show {
        /// Work item id in canonical text form.
        work_item: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Validate `.olorin/config.toml` without opening the database.
    Validate {
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
    },
    /// Resolve the selected workflow and policy without opening the database.
    Effective {
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long, value_name = "NAME")]
        template: Option<String>,
    },
}

/// `--format` of `verify import`; every member names an adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum VerifyFormatArg {
    Sarif,
    CargoJson,
    GoTestJson,
    Junit,
    Exit,
    CustomJson,
}

impl VerifyFormatArg {
    fn protocol(self) -> crate::config::VerifierProtocol {
        use crate::config::VerifierProtocol;
        match self {
            Self::Sarif => VerifierProtocol::Sarif21,
            Self::CargoJson => VerifierProtocol::CargoJson,
            Self::GoTestJson => VerifierProtocol::GoTestJson,
            Self::Junit => VerifierProtocol::JunitXml,
            Self::Exit => VerifierProtocol::RawExit,
            Self::CustomJson => VerifierProtocol::CustomJson,
        }
    }
}

/// Declared `--outcome` of `verify assert`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum VerifyAssertOutcomeArg {
    Passed,
    Failed,
    ExecutionError,
    Timeout,
    Unsupported,
    Skipped,
}

impl VerifyAssertOutcomeArg {
    fn outcome(self) -> crate::models::VerificationOutcome {
        use crate::models::VerificationOutcome;
        match self {
            Self::Passed => VerificationOutcome::Passed,
            Self::Failed => VerificationOutcome::Failed,
            Self::ExecutionError => VerificationOutcome::ExecutionError,
            Self::Timeout => VerificationOutcome::Timeout,
            Self::Unsupported => VerificationOutcome::Unsupported,
            Self::Skipped => VerificationOutcome::Skipped,
        }
    }
}

/// Declared `--class` of `verify assert`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum VerificationClassArg {
    Command,
    TraceMatch,
    BoundedCheck,
    ExhaustiveModel,
    InductiveProof,
}

impl VerificationClassArg {
    fn class(self) -> crate::config::VerificationClass {
        use crate::config::VerificationClass;
        match self {
            Self::Command => VerificationClass::Command,
            Self::TraceMatch => VerificationClass::TraceMatch,
            Self::BoundedCheck => VerificationClass::BoundedCheck,
            Self::ExhaustiveModel => VerificationClass::ExhaustiveModel,
            Self::InductiveProof => VerificationClass::InductiveProof,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum VerifyCommand {
    /// Import one CI report as a point-in-time observation (write verb).
    Import(Box<VerifyImportArgs>),
    /// Execute one declared verifier explicitly and record the observation.
    Run(Box<VerifyRunArgs>),
    /// Record an explicit agent assertion without executing anything (write).
    Assert(Box<VerifyAssertArgs>),
    /// List persisted verification runs, newest first (read-only).
    List {
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
        #[arg(long, value_name = "KEY")]
        verifier: Option<String>,
        #[arg(long, value_name = "STAGE_ID")]
        stage: Option<String>,
        #[arg(long, value_name = "ATTEMPT_ID")]
        attempt: Option<String>,
        #[arg(long, default_value_t = 50, allow_hyphen_values = true)]
        limit: i64,
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Show one persisted run with its bounded formal facts (read-only).
    Show {
        run: String,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
    },
    /// Govern append-only verification baselines.
    Baseline {
        #[command(subcommand)]
        command: VerifyBaselineCommand,
    },
    /// Govern verification waivers.
    Waiver {
        #[command(subcommand)]
        command: VerifyWaiverCommand,
    },
}

#[derive(Debug, Args)]
pub struct VerifyImportArgs {
    verifier: String,
    #[arg(long, value_name = "PATH")]
    path: Option<PathBuf>,
    #[arg(long = "repository", value_name = "REPO_ID")]
    repository: Option<String>,
    #[arg(long, value_enum)]
    format: VerifyFormatArg,
    #[arg(long, value_name = "PATH", conflicts_with = "exit_code")]
    report: Option<PathBuf>,
    #[arg(long = "exit-code", value_name = "N", allow_hyphen_values = true)]
    exit_code: Option<i32>,
    #[arg(long, value_name = "STAGE_ID")]
    stage: Option<String>,
    #[arg(long = "claim-id", value_name = "CLAIM_ID")]
    claim_id: Option<String>,
    #[arg(long, value_name = "N", allow_hyphen_values = true)]
    generation: Option<i64>,
    #[arg(long, value_name = "ATTEMPT_ID")]
    attempt: Option<String>,
    #[arg(long = "formal-meta", value_name = "PATH")]
    formal_meta: Option<PathBuf>,
    #[arg(long, value_name = "KEY")]
    idempotency_key: String,
    #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
    actor: String,
    #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
    session: Option<String>,
    #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
    harness: Option<String>,
}

#[derive(Debug, Args)]
pub struct VerifyRunArgs {
    verifier: String,
    #[arg(long, value_name = "PATH")]
    path: Option<PathBuf>,
    #[arg(long = "repository", value_name = "REPO_ID")]
    repository: Option<String>,
    #[arg(long, value_name = "STAGE_ID")]
    stage: Option<String>,
    #[arg(long = "claim-id", value_name = "CLAIM_ID")]
    claim_id: Option<String>,
    #[arg(long, value_name = "N", allow_hyphen_values = true)]
    generation: Option<i64>,
    #[arg(long)]
    no_reuse: bool,
    #[arg(long, value_name = "KEY")]
    idempotency_key: String,
    #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
    actor: String,
    #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
    session: Option<String>,
    #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
    harness: Option<String>,
}

#[derive(Debug, Args)]
pub struct VerifyAssertArgs {
    verifier: String,
    #[arg(long, value_name = "PATH")]
    path: Option<PathBuf>,
    #[arg(long = "repository", value_name = "REPO_ID")]
    repository: Option<String>,
    #[arg(long, value_enum)]
    outcome: VerifyAssertOutcomeArg,
    #[arg(long, value_name = "TEXT")]
    reason: String,
    #[arg(long, value_enum, value_name = "CLASS")]
    class: Option<VerificationClassArg>,
    #[arg(long = "exploration-complete")]
    exploration_complete: bool,
    #[arg(
        long = "formal-json",
        value_name = "JSON",
        conflicts_with = "formal_file"
    )]
    formal_json: Option<String>,
    #[arg(long = "formal-file", value_name = "PATH")]
    formal_file: Option<PathBuf>,
    #[arg(long, value_name = "STAGE_ID")]
    stage: Option<String>,
    #[arg(long = "claim-id", value_name = "CLAIM_ID")]
    claim_id: Option<String>,
    #[arg(long, value_name = "N", allow_hyphen_values = true)]
    generation: Option<i64>,
    #[arg(long, value_name = "ATTEMPT_ID")]
    attempt: Option<String>,
    #[arg(long, value_name = "KEY")]
    idempotency_key: String,
    #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
    actor: String,
    #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
    session: Option<String>,
    #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
    harness: Option<String>,
}

#[derive(Debug, Subcommand)]
pub enum VerifyBaselineCommand {
    /// Seed a new append-only baseline revision from one eligible run.
    Set {
        verifier: String,
        #[arg(long, value_name = "VRUN_ID")]
        run: String,
        #[arg(long, value_name = "TEXT")]
        reason: String,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Show the latest revision, or one pinned revision, of a baseline history.
    Show {
        verifier: String,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
        #[arg(long, value_name = "N", allow_hyphen_values = true)]
        revision: Option<i64>,
    },
}

#[derive(Debug, Subcommand)]
pub enum VerifyWaiverCommand {
    /// Grant one waiver from an allowed declaration rule (write verb).
    Add {
        verifier: String,
        #[arg(long, value_name = "TASK_ID")]
        task: String,
        #[arg(long, value_name = "STAGE_ID")]
        stage: Option<String>,
        #[arg(long, value_name = "IDENTITY")]
        identity: Option<String>,
        #[arg(long, value_name = "KEY")]
        scope: String,
        #[arg(long, value_name = "TEXT")]
        reason: String,
        #[arg(
            long = "expires-at",
            value_name = "RFC3339",
            conflicts_with = "permanent"
        )]
        expires_at: Option<String>,
        #[arg(long)]
        permanent: bool,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Revoke one waiver while preserving its grant history (write verb).
    Revoke {
        waiver: String,
        #[arg(long, value_name = "TEXT")]
        reason: String,
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// List waivers oldest first, including revoked ones unless filtered (read).
    List {
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        #[arg(long = "repository", value_name = "REPO_ID")]
        repository: Option<String>,
        #[arg(long, value_name = "KEY")]
        verifier: Option<String>,
        #[arg(long, value_name = "STAGE_ID")]
        stage: Option<String>,
        #[arg(long = "include-revoked")]
        include_revoked: bool,
        #[arg(long, default_value_t = 50, allow_hyphen_values = true)]
        limit: i64,
        #[arg(long)]
        cursor: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// Create one task under an existing work item (the write verb).
    ///
    /// The acting caller becomes the owner. `--simple` also creates exactly one
    /// required stage derived from the task, in the same transaction; nothing
    /// is ever marked accepted and no claim is created. `--claim` is the
    /// simple-task shortcut: it additionally acquires the first claim and its
    /// `active` attempt for the caller, in that same transaction.
    Create {
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; becomes the task owner (and first holder with `--claim`).
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Existing work item id in canonical text form.
        #[arg(long, value_name = "WORK_ITEM_ID")]
        work: String,
        /// Task title.
        #[arg(long, value_name = "TITLE")]
        title: String,
        /// Optional task description.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// Advisory session recorded with the task.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the task.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
        /// Also create one required stage from this task, atomically.
        #[arg(long)]
        simple: bool,
        /// Also claim the simple stage: requires `--simple`.
        #[arg(long)]
        claim: bool,
        /// Lease for the `--claim` claim, in milliseconds; requires `--claim`.
        #[arg(long, value_name = "MS")]
        lease_ms: Option<i64>,
        /// Default actor allowed to approve stages.
        #[arg(long, value_name = "ACTOR")]
        approver: Option<String>,
        /// Select a named workflow; conflicts with task-shape shortcuts.
        #[arg(long, value_name = "NAME", conflicts_with_all = ["simple", "claim", "lease_ms", "graph_file", "graph_json"])]
        template: Option<String>,
        /// Path used to load repository configuration; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Read the stage graph specification from a JSON file.
        #[arg(long, value_name = "PATH", conflicts_with = "graph_json", conflicts_with_all = ["simple", "claim", "lease_ms"])]
        graph_file: Option<PathBuf>,
        /// Provide the stage graph specification as JSON text.
        #[arg(long, value_name = "JSON", conflicts_with = "graph_file", conflicts_with_all = ["simple", "claim", "lease_ms"])]
        graph_json: Option<String>,
    },
    /// Manage the task's immutable policy snapshot.
    Policy {
        #[command(subcommand)]
        command: TaskPolicyCommand,
    },
    /// List tasks with optional status and ownership filters.
    List {
        /// Restrict to a work item.
        #[arg(long, value_name = "WORK_ID")]
        work: Option<String>,
        /// Restrict to a repository.
        #[arg(long, value_name = "REPO_ID")]
        repository: Option<String>,
        /// List tasks across all repositories instead of scoping to `--path`.
        #[arg(long = "all-repositories")]
        all_repositories: bool,
        /// Path used to resolve the current repository context; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Select tasks with this closure status.
        #[arg(long, value_enum, default_value = "all")]
        status: TaskStatusFilterArg,
        /// Restrict to tasks owned by this actor.
        #[arg(long, value_name = "ACTOR")]
        owner: Option<String>,
        /// Return only tasks with an active task or stage deferral.
        #[arg(long)]
        deferred_only: bool,
        /// Maximum rows to return (1–200).
        #[arg(long, default_value_t = 50, allow_hyphen_values = true)]
        limit: i64,
        /// Continue after this opaque pagination cursor.
        #[arg(long)]
        cursor: Option<String>,
    },
    /// Defer an open task until resumed or its deadline passes.
    Defer {
        /// Task id in canonical text form.
        task: String,
        /// Why the task is deferred.
        #[arg(long, value_name = "TEXT")]
        reason: String,
        /// Defer for this many milliseconds; excludes `--until`.
        #[arg(long, value_name = "MS", conflicts_with = "until")]
        snooze_ms: Option<i64>,
        /// Defer until this RFC3339 timestamp.
        #[arg(long, value_name = "RFC3339")]
        until: Option<String>,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must own or edit the task.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the deferral.
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        /// Advisory harness recorded with the deferral.
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    /// Resume an open task by clearing its deferral.
    Resume {
        /// Task id in canonical text form.
        task: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must own or edit the task.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the resume.
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        /// Advisory harness recorded with the resume.
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    /// Show one task with its stages and dependency edges (read-only).
    Show {
        /// Task id in canonical text form.
        task: String,
    },
    /// Role metadata: who besides the owner may edit the task.
    Editors {
        #[command(subcommand)]
        command: TaskEditorsCommand,
    },
    /// The explicit default approver of a task.
    Approver {
        #[command(subcommand)]
        command: TaskApproverCommand,
    },
    /// Close the task as completed (owner only).
    ///
    /// Requires every non-superseded required stage to have an accepted attempt,
    /// and atomically invalidates any open claim still held on an optional
    /// stage. Terminal: no later verb reopens it.
    Complete {
        /// Task id in canonical text form.
        task: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// Optional closing reason.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the recorded owner.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the closure.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the closure.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Close the task as failed (owner only); requires `--reason`.
    Fail {
        /// Task id in canonical text form.
        task: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// Why the task failed.
        #[arg(long, value_name = "TEXT")]
        reason: String,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the recorded owner.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the closure.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the closure.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Close the task as cancelled (owner only); requires `--reason`.
    Cancel {
        /// Task id in canonical text form.
        task: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// Why the task was cancelled.
        #[arg(long, value_name = "TEXT")]
        reason: String,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the recorded owner.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the closure.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the closure.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum TaskStatusFilterArg {
    All,
    Open,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatusFilterArg {
    const fn filter(self) -> TaskStatusFilter {
        match self {
            Self::All => TaskStatusFilter::All,
            Self::Open => TaskStatusFilter::Open,
            Self::Completed => TaskStatusFilter::Completed,
            Self::Failed => TaskStatusFilter::Failed,
            Self::Cancelled => TaskStatusFilter::Cancelled,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum TaskEditorsCommand {
    /// Add or remove editors (owner only).
    ///
    /// Adding an actor that is already an editor, or removing one that is not,
    /// changes nothing; an actor in both lists is rejected as ambiguous. An
    /// identical editor set is a successful no-op with `applied = false`.
    Set {
        /// Task id in canonical text form.
        task: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// Actor to add as an editor; repeatable, order irrelevant.
        #[arg(long = "add", value_name = "ACTOR")]
        add: Vec<String>,
        /// Actor to remove from the editors; repeatable, order irrelevant.
        #[arg(long = "remove", value_name = "ACTOR")]
        remove: Vec<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the recorded owner.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskApproverCommand {
    /// Set or clear the explicit default approver (owner only).
    ///
    /// Clearing does not leave a task unapprovable: resolution falls back to the
    /// owner. No acceptance mechanism exists in Phase 2.
    Set {
        /// Task id in canonical text form.
        task: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_version: i64,
        /// Actor who may accept; omitting the pair is `usage`.
        #[arg(long, value_name = "ACTOR", conflicts_with = "clear_approver")]
        approver: Option<String>,
        /// Clear the stored default approver so the owner is the fallback.
        #[arg(long = "clear-approver")]
        clear_approver: bool,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the recorded owner.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum StageCommand {
    /// Add one stage to a task's graph (owner or editor).
    ///
    /// This is a task-graph edit: it advances the task version. The stage itself
    /// starts at version 1 and definition revision 1.
    Add {
        /// Task id in canonical text form.
        #[arg(long, value_name = "TASK_ID")]
        task: String,
        /// Stage title.
        #[arg(long, value_name = "TITLE")]
        title: String,
        /// Optional stage description.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// The stage must complete before the task closes.
        #[arg(long, conflicts_with = "optional")]
        required: bool,
        /// The stage is informational and does not block task closure.
        #[arg(long)]
        optional: bool,
        /// Task version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_task_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    Graph {
        #[command(subcommand)]
        command: StageGraphCommand,
    },
    /// Defer a stage, optionally releasing the caller's claim.
    Defer {
        /// Stage id in canonical text form.
        stage: String,
        /// Why the stage is deferred.
        #[arg(long)]
        reason: String,
        /// Defer for this many milliseconds; excludes `--until`.
        #[arg(long, conflicts_with = "until")]
        snooze_ms: Option<i64>,
        /// Defer until this RFC3339 timestamp.
        #[arg(long)]
        until: Option<String>,
        /// Version the caller believes is current.
        #[arg(long)]
        expected_stage_version: i64,
        /// Release this claim as part of deferring.
        #[arg(long)]
        claim_id: Option<String>,
        /// Fencing generation paired with `--claim-id`.
        #[arg(long)]
        generation: Option<i64>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long)]
        idempotency_key: String,
        /// Advisory actor; must own or edit the task.
        #[arg(long, env = "OLOR_ACTOR")]
        actor: String,
        /// Advisory session recorded with the deferral.
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        /// Advisory harness recorded with the deferral.
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    /// Resume a stage by clearing its deferral.
    Resume {
        /// Stage id in canonical text form.
        stage: String,
        /// Version the caller believes is current.
        #[arg(long)]
        expected_stage_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long)]
        idempotency_key: String,
        /// Advisory actor; must own or edit the task.
        #[arg(long, env = "OLOR_ACTOR")]
        actor: String,
        /// Advisory session recorded with the resume.
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        /// Advisory harness recorded with the resume.
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    /// Show one stage with its incident dependency edges (read-only).
    Show {
        /// Stage id in canonical text form.
        stage: String,
    },
    /// Change a stage's local definition (owner or editor).
    ///
    /// Compares and advances the **stage** version only; other stages and the
    /// task version are untouched. Omitting a field means "unchanged".
    Edit {
        /// Stage id in canonical text form.
        stage: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_stage_version: i64,
        /// New title; omitted means unchanged.
        #[arg(long, value_name = "TITLE")]
        title: Option<String>,
        /// New description; omitted means unchanged.
        #[arg(long, value_name = "TEXT", conflicts_with = "clear_description")]
        description: Option<String>,
        /// Remove the stored description.
        #[arg(long = "clear-description")]
        clear_description: bool,
        /// The stage must complete before the task closes.
        #[arg(long, conflicts_with = "optional")]
        required: bool,
        /// The stage is informational and does not block task closure.
        #[arg(long)]
        optional: bool,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    /// The explicit approver override of a stage.
    Approver {
        #[command(subcommand)]
        command: StageApproverCommand,
    },
    /// Explicit dependency edges of one stage (owner or editor).
    Depends {
        #[command(subcommand)]
        command: StageDependsCommand,
    },
    /// Remove one stage (owner or editor), refusing while edges are incident.
    Remove {
        /// Stage id in canonical text form.
        stage: String,
        /// Task version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_task_version: i64,
        /// Stage version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_stage_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    /// Set or clear the explicit assignee of one stage (owner or editor).
    ///
    /// Assignment is coordination metadata: it restricts *who may claim* and
    /// grants nothing else. Advances the stage version only, never the
    /// definition revision; an unchanged assignee is a no-op (`applied = false`).
    Assign {
        /// Stage id in canonical text form.
        stage: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_stage_version: i64,
        /// Actor who alone may claim; omitting the pair is `usage`.
        #[arg(long, value_name = "ACTOR", conflicts_with = "clear_assignee")]
        assignee: Option<String>,
        /// Remove the stored assignee so any actor may claim.
        #[arg(long = "clear-assignee")]
        clear_assignee: bool,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the change.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the change.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Replace a stage definition with a superseding stage (owner or editor).
    ///
    /// The superseded stage keeps every attempt and acceptance it ever had, no
    /// dependency edge is rewritten, and both the task version and the old
    /// stage version advance.
    Supersede {
        /// Stage id in canonical text form.
        stage: String,
        /// Title of the superseding stage.
        #[arg(long, value_name = "TITLE")]
        title: String,
        /// Optional description of the superseding stage.
        #[arg(long, value_name = "TEXT")]
        description: Option<String>,
        /// The superseding stage must complete before the task closes.
        #[arg(long, conflicts_with = "optional")]
        required: bool,
        /// The superseding stage is informational.
        #[arg(long)]
        optional: bool,
        /// Task version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_task_version: i64,
        /// Stage version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_stage_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the supersession.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the supersession.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Acquire the exclusive claim of one eligible stage.
    ///
    /// The claim and its `active` attempt (with the stage-definition snapshot)
    /// are written by one transaction. Claiming is refused while another claim
    /// is open, active or stale, and while the stage is assigned to another
    /// actor.
    Claim {
        /// Stage id in canonical text form.
        stage: String,
        /// Lease in milliseconds; defaults to 15 minutes.
        #[arg(long, value_name = "MS")]
        lease_ms: Option<i64>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; becomes the claim holder.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the claim.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the claim.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
        /// Allow a new attempt after the latest blocked attempt.
        #[arg(long)]
        resume_blocked: bool,
        /// Clear an active stage deferral while claiming.
        #[arg(long)]
        resume_deferred: bool,
    },
    /// Extend the lease of the caller's own claim.
    ///
    /// An expired claim is refused (`claim_stale`): only an authorized actor can
    /// `recover`, `transfer` or `release` it.
    Renew {
        /// Stage id in canonical text form.
        stage: String,
        /// Claim the caller holds, in canonical text form.
        #[arg(long, value_name = "CLAIM_ID")]
        claim_id: String,
        /// Fencing generation of that claim.
        #[arg(long, value_name = "G")]
        generation: i64,
        /// New lease in milliseconds; defaults to 15 minutes.
        #[arg(long, value_name = "MS")]
        lease_ms: Option<i64>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the current claim holder.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the renewal.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the renewal.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// End an open claim administratively without an execution outcome.
    ///
    /// Works on active **and** stale claims; the attempt becomes `interrupted`
    /// with `claim_released`, never a fabricated execution outcome.
    Release {
        /// Stage id in canonical text form.
        stage: String,
        /// Claim to end, in canonical text form.
        #[arg(long, value_name = "CLAIM_ID")]
        claim_id: String,
        /// Fencing generation of that claim.
        #[arg(long, value_name = "G")]
        generation: i64,
        /// Optional note stored with the interruption.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the holder, the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the release.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the release.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Recover a **stale** claim (owner or editor).
    ///
    /// Refused with `claim_not_stale` while the lease is still valid, so a live
    /// holder is never overridden by an administrative verb.
    Recover {
        /// Stage id in canonical text form.
        stage: String,
        /// Stale claim to recover, in canonical text form.
        #[arg(long, value_name = "CLAIM_ID")]
        claim_id: String,
        /// Fencing generation of that claim.
        #[arg(long, value_name = "G")]
        generation: i64,
        /// Optional note stored with the interruption.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the recovery.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the recovery.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Hand a claim to another actor (owner or editor).
    ///
    /// Ends the previous claim and interrupts its attempt, then atomically
    /// creates the next claim (`generation + 1`) and attempt for `--to`.
    Transfer {
        /// Stage id in canonical text form.
        stage: String,
        /// Claim being transferred, in canonical text form.
        #[arg(long, value_name = "CLAIM_ID")]
        claim_id: String,
        /// Fencing generation of that claim.
        #[arg(long, value_name = "G")]
        generation: i64,
        /// Actor who receives the new claim.
        #[arg(long, value_name = "ACTOR")]
        to: String,
        /// New lease in milliseconds; defaults to 15 minutes.
        #[arg(long, value_name = "MS")]
        lease_ms: Option<i64>,
        /// Optional note stored with the interruption.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the transfer.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the transfer.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Submit the caller's fenced claim with an execution outcome.
    ///
    /// `failed`/`blocked` require `--reason`; `--self-accept` requires
    /// `--outcome succeeded`; `--complete-task` requires `--self-accept`.
    Submit {
        /// Stage id in canonical text form.
        stage: String,
        /// Directory used to resolve the physical Git context and fingerprint.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Claim the caller holds, in canonical text form.
        #[arg(long, value_name = "CLAIM_ID")]
        claim_id: String,
        /// Fencing generation of that claim.
        #[arg(long, value_name = "G")]
        generation: i64,
        /// Execution outcome to record.
        #[arg(long, value_name = "OUTCOME")]
        outcome: SubmitOutcomeArg,
        /// Note; mandatory for `failed` and `blocked` and for --no-evidence.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Record an explicit waiver when successful work has no evidence.
        #[arg(long)]
        no_evidence: bool,
        /// Typed classification for a blocked submission (only external is storable).
        #[arg(long, value_enum, value_name = "CLASS")]
        blocker_class: Option<BlockerClassArg>,
        /// Concrete action required to clear an external blocker.
        #[arg(long, value_name = "TEXT")]
        unblock_action: Option<String>,
        /// Accept the attempt in the same transaction (approver only).
        #[arg(long = "self-accept")]
        self_accept: bool,
        /// Complete the task in the same transaction (owner only).
        #[arg(long = "complete-task")]
        complete_task: bool,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the claim holder.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the submission.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the submission.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Accept one `succeeded` attempt awaiting review (approver only).
    Accept {
        /// Stage id in canonical text form.
        stage: String,
        /// Directory used to resolve the physical Git context and fingerprint.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
        /// Attempt awaiting review, in canonical text form.
        #[arg(long, value_name = "ATTEMPT_ID")]
        attempt: String,
        /// Optional review note.
        #[arg(long, value_name = "TEXT")]
        reason: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the stage's effective approver.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the review.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the review.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Reject one `succeeded` attempt awaiting review (approver only).
    ///
    /// The rejected attempt is preserved as a historical fact and the stage
    /// becomes eligible again.
    Reject {
        /// Stage id in canonical text form.
        stage: String,
        /// Attempt awaiting review, in canonical text form.
        #[arg(long, value_name = "ATTEMPT_ID")]
        attempt: String,
        /// Why the attempt is rejected; required.
        #[arg(long, value_name = "TEXT")]
        reason: String,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the stage's effective approver.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the review.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the review.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
}

/// `--outcome` of `stage submit`, spelled exactly as it is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum SubmitOutcomeArg {
    Succeeded,
    Failed,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum BlockerClassArg {
    External,
    Deprioritized,
    Failed,
}

impl BlockerClassArg {
    const fn kind(self) -> crate::models::BlockerClass {
        match self {
            Self::External => crate::models::BlockerClass::External,
            Self::Deprioritized => crate::models::BlockerClass::Deprioritized,
            Self::Failed => crate::models::BlockerClass::Failed,
        }
    }
}

impl SubmitOutcomeArg {
    const fn kind(self) -> SubmitOutcomeKind {
        match self {
            Self::Succeeded => SubmitOutcomeKind::Succeeded,
            Self::Failed => SubmitOutcomeKind::Failed,
            Self::Blocked => SubmitOutcomeKind::Blocked,
        }
    }
}

#[derive(Debug, Subcommand)]
pub enum StageGraphCommand {
    /// Apply a batch of stage definitions and dependency edges.
    Apply {
        /// Task id in canonical text form.
        #[arg(long)]
        task: String,
        /// Task version the caller believes is current.
        #[arg(long)]
        expected_task_version: i64,
        /// Read the graph specification from a JSON file.
        #[arg(long, conflicts_with = "json", required_unless_present = "json")]
        file: Option<PathBuf>,
        /// Provide the graph specification as JSON text.
        #[arg(long, conflicts_with = "file", required_unless_present = "file")]
        json: Option<String>,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long)]
        idempotency_key: String,
        /// Advisory actor; must own or edit the task.
        #[arg(long, env = "OLOR_ACTOR")]
        actor: String,
        /// Advisory session recorded with the graph edit.
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        /// Advisory harness recorded with the graph edit.
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum StageApproverCommand {
    /// Set or clear a stage's approver override (owner only).
    ///
    /// The override is role metadata, so an editor may not appoint one. Bumps
    /// the stage version only; the definition revision is untouched.
    Set {
        /// Stage id in canonical text form.
        stage: String,
        /// Version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_stage_version: i64,
        /// Actor who may accept; omitting the pair is `usage`.
        #[arg(long, value_name = "ACTOR", conflicts_with = "clear_approver")]
        approver: Option<String>,
        /// Clear the override so task default, then owner, applies.
        #[arg(long = "clear-approver")]
        clear_approver: bool,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the recorded owner.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum StageDependsCommand {
    /// Record `STAGE depends on PREDECESSOR` in the task's graph.
    ///
    /// A task-graph edit: advances the task version. Both stages must belong to
    /// the same task, duplicates and cycles are refused, and the edge blocks
    /// later execution regardless of the predecessor's optional flag.
    Add {
        /// Stage that waits (the dependent side of the edge).
        stage: String,
        /// Predecessor stage it waits for.
        #[arg(long = "on", value_name = "PREDECESSOR_STAGE_ID")]
        on: String,
        /// Task version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_task_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
    /// Remove `STAGE depends on PREDECESSOR` from the task's graph.
    ///
    /// A task-graph edit: advances the task version. Removing an edge that is
    /// not stored is `not_found`; it is never a no-op.
    Remove {
        /// Stage that waits (the dependent side of the edge).
        stage: String,
        /// Predecessor stage of the edge to remove.
        #[arg(long = "on", value_name = "PREDECESSOR_STAGE_ID")]
        on: String,
        /// Task version the caller believes is current.
        #[arg(long, value_name = "N")]
        expected_task_version: i64,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; must be the owner or an editor.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        #[arg(long, env = "OLOR_SESSION")]
        session: Option<String>,
        #[arg(long, env = "OLOR_HARNESS")]
        harness: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub enum WorktreeCommand {
    /// Inspect physical Git facts only; never opens the database (read-only).
    Inspect {
        /// Path to inspect; defaults to the current directory.
        #[arg(long, value_name = "PATH")]
        path: Option<PathBuf>,
    },
    /// Explicitly bind a registered worktree to a work item (write verb).
    ///
    /// The only way a binding is ever created: no read verb and no other write
    /// verb infers one. Re-binding to the same work item is a no-op.
    Bind {
        /// Registered worktree id in canonical text form.
        worktree: String,
        /// Work item this worktree now serves.
        #[arg(long, value_name = "WORK_ITEM_ID")]
        work: String,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor recorded with the binding.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the binding.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the binding.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
    /// Remove a worktree's explicit binding (write verb).
    Unbind {
        /// Registered worktree id in canonical text form.
        worktree: String,
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor recorded with the unbinding.
        #[arg(long, env = "OLOR_ACTOR", value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the unbinding.
        #[arg(long, env = "OLOR_SESSION", value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the unbinding.
        #[arg(long, env = "OLOR_HARNESS", value_name = "ID")]
        harness: Option<String>,
    },
}

/// Parse arguments, dispatch, emit exactly one JSON document, return the exit code.
///
/// Every outcome — success, domain error, help, version and parse error — also
/// appends one best-effort telemetry event. Telemetry never changes the
/// document, the streams or the exit code; a log it cannot write is skipped.
pub fn run(args: Vec<OsString>) -> ExitCode {
    let started = Instant::now();
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            let hint = telemetry::argv_hint(args.iter().skip(1).map(|arg| arg.to_string_lossy()));
            return emit_parse_failure(&error, started, hint);
        }
    };

    let command_id = command_id(&cli.command);
    let attribution = owned_attribution(&cli.command);
    if let Some(error) = missing_attribution(&attribution) {
        let (exit_code, render_failed) = emit_error(Some(command_id), &error);
        let mut event = TelemetryEvent::new(TelemetryKind::Command, telemetry::elapsed_ms(started));
        event.command = Some(command_id);
        event.ok = false;
        event.exit_code = if render_failed {
            ErrorCode::Internal.exit_code()
        } else {
            error.exit_code()
        };
        event.error_code = Some(if render_failed {
            ErrorCode::Internal.as_str()
        } else {
            error.code().as_str()
        });
        event.actor = attribution.actor.as_deref();
        event.session = attribution.session.as_deref();
        event.harness = attribution.harness.as_deref();
        telemetry::record(&event);
        return exit_code;
    }
    match dispatch(cli) {
        Ok(success) => {
            let recorded_exit = success.0;
            let mut event =
                TelemetryEvent::new(TelemetryKind::Command, telemetry::elapsed_ms(started));
            event.command = Some(command_id);
            event.ok = recorded_exit == 0 || recorded_exit == GATE_EXIT_WORK_REMAINS;
            event.exit_code = recorded_exit;
            if recorded_exit != 0 && recorded_exit != GATE_EXIT_WORK_REMAINS {
                // A non-zero `Ok` that is not the gate refusing a stop is the
                // envelope-render fallback inside `emit_success`, and that
                // failure is always `internal`.
                event.error_code = Some(ErrorCode::Internal.as_str());
            }
            event.actor = attribution.actor.as_deref();
            event.session = attribution.session.as_deref();
            event.harness = attribution.harness.as_deref();
            telemetry::record(&event);
            ExitCode::from(recorded_exit)
        }
        Err(error) => {
            let (exit_code, render_failed) = emit_error(Some(command_id), &error);
            let mut event =
                TelemetryEvent::new(TelemetryKind::Command, telemetry::elapsed_ms(started));
            event.command = Some(command_id);
            event.ok = false;
            if render_failed {
                event.exit_code = ErrorCode::Internal.exit_code();
                event.error_code = Some(ErrorCode::Internal.as_str());
            } else {
                event.exit_code = error.exit_code();
                event.error_code = Some(error.code().as_str());
                event.error_reason = error_reason(&error);
            }
            event.actor = attribution.actor.as_deref();
            event.session = attribution.session.as_deref();
            event.harness = attribution.harness.as_deref();
            telemetry::record(&event);
            exit_code
        }
    }
}

/// Resolve every required verifier of a stage review before the transaction.
///
/// This is the only fingerprint call site for `stage submit` / `stage accept`;
/// it runs after the read-only receipt preflight and never inside a write
/// transaction. Artifact bytes are SHA-verified here as well.
fn stage_verification_preflight(
    database: &Database,
    stage_id: StageId,
    attempt_id: Option<AttemptId>,
    claim_id: Option<ClaimId>,
    generation: Option<Generation>,
    verification_path: Option<PathBuf>,
    db_path_override: Option<&Path>,
) -> Result<Option<crate::verify::policy::PreparedPolicy>, OlorError> {
    let detail = database.describe_stage(stage_id)?;
    let snapshot = match database.latest_task_policy_snapshot(detail.stage.task_id)? {
        Some(snapshot) => snapshot,
        None => return Ok(None),
    };
    let rules = crate::verify::policy::required_rules(&snapshot, stage_id)?;
    if rules.is_empty() {
        return Ok(None);
    }
    let (attempt_id, claim_id, generation) = match attempt_id {
        Some(attempt_id) => {
            let attempt = detail
                .attempts
                .iter()
                .find(|attempt| attempt.id == attempt_id)
                .ok_or_else(|| {
                    OlorError::not_found(AttemptId::ENTITY, attempt_id)
                        .with_detail("reason", json!("unknown_attempt"))
                })?;
            (attempt.id, Some(attempt.claim_id), Some(attempt.generation))
        }
        None => {
            let claim = detail.open_claim.ok_or_else(|| {
                OlorError::invalid_transition("the stage has no open claim")
                    .with_detail("reason", json!("claim_not_open"))
            })?;
            if claim_id.is_some_and(|claim_id| claim.id != claim_id)
                || generation.is_some_and(|generation| claim.generation != generation)
            {
                return Err(OlorError::invalid_transition(
                    "the claim fence does not match the live claim",
                )
                .with_detail("reason", json!("claim_fence_mismatch")));
            }
            (claim.attempt_id, Some(claim.id), Some(claim.generation))
        }
    };
    let target = resolve_path(verification_path)?;
    validate_optional_path(&target)?;
    let git = discovery::inspect(&target)?;
    let context = database.read_snapshot(|database| status::resolve_context(database, &git))?;
    let crate::models::ContextResolution::Registered {
        repository,
        worktree,
        ..
    } = context
    else {
        return Err(
            OlorError::not_found("repository", target.display().to_string())
                .with_detail("reason", json!("repository_not_registered")),
        );
    };
    let artifact_root = crate::paths::resolve_artifact_dir(db_path_override)?;
    let binding = crate::verify::policy::PolicyBinding {
        repository_id: repository.id,
        worktree_id: worktree.map(|worktree| worktree.id),
        task_id: detail.stage.task_id,
        stage_id,
        attempt_id: Some(attempt_id),
        claim_id,
        generation,
    };
    let mut verifiers = Vec::with_capacity(rules.len());
    for rule in rules {
        let runs = database.list_verification_runs(&crate::models::ListVerificationRunsFilter {
            repository_id: Some(repository.id),
            verifier_key: Some(rule.verifier_key.clone()),
            task_id: Some(detail.stage.task_id),
            stage_id: Some(stage_id),
            limit: 200,
            ..crate::models::ListVerificationRunsFilter::default()
        })?;
        let run = runs
            .runs
            .into_iter()
            .find(|run| run.binding.attempt_id == Some(attempt_id));
        // The comparison fingerprint must use the run's own freshness mode:
        // `point_in_time_import` for imports/assertions, `pre_post_hash` for
        // observed runs.
        let freshness_mode = run
            .as_ref()
            .map_or("point_in_time_import", |run| run.freshness_mode.as_str());
        let fingerprint =
            crate::verify::fingerprint::compute(&crate::verify::fingerprint::FingerprintRequest {
                path: &target,
                repository_id: repository.id,
                worktree_id: binding.worktree_id,
                scope: &rule.input_scope,
                scope_declared: true,
                definition_sha256: &rule.definition_sha256,
                adapter_version: &rule.adapter_version,
                tool_version: None,
                resolved_executable: None,
                freshness_mode,
                artifact_root: Some(&artifact_root),
            })?;
        if let Some(run) = run.as_ref() {
            if let Some(artifact) = run.artifact.as_ref() {
                crate::verify::artifact::read_verified(
                    &artifact_root,
                    &fingerprint.worktree_root,
                    artifact,
                )?;
            }
            for artifact in &run.artifact_refs {
                crate::verify::artifact::read_verified(
                    &artifact_root,
                    &fingerprint.worktree_root,
                    artifact,
                )?;
            }
        }
        let needs_baseline = rule.baseline_policy == config::BaselinePolicy::NoNewFindings;
        let (baseline_delta, evaluated_baseline_revision) = if needs_baseline {
            match run.as_ref() {
                Some(run) => {
                    let run_artifact = run.artifact.as_ref().ok_or_else(|| {
                        OlorError::invalid_transition(
                            "the selected verification run has no report artifact",
                        )
                        .with_detail("reason", json!("baseline_run_ineligible"))
                    })?;
                    let report = parse_artifact_report(
                        &artifact_root,
                        &fingerprint.worktree_root,
                        run_artifact,
                        rule.protocol,
                        rule.verifier_class,
                    )?;
                    baseline_delta_for(
                        database,
                        &artifact_root,
                        &fingerprint.worktree_root,
                        repository.id,
                        &rule.verifier_key,
                        rule.protocol,
                        rule.verifier_class,
                        &rule.definition_sha256,
                        &rule.input_scope_digest,
                        rule.stable_identity,
                        rule.pinned_baseline_revision,
                        &report,
                    )?
                }
                None => (None, None),
            }
        } else {
            (None, None)
        };
        let waivers =
            database.list_verification_waivers(&crate::models::ListVerificationWaiversFilter {
                repository_id: Some(repository.id),
                task_id: Some(detail.stage.task_id),
                verifier_key: Some(rule.verifier_key.clone()),
                active_only: false,
                limit: 200,
                ..crate::models::ListVerificationWaiversFilter::default()
            })?;
        verifiers.push(crate::verify::policy::PreparedVerifierPolicy {
            rule,
            run,
            current_input_fingerprint: fingerprint.sha256,
            baseline_delta: baseline_delta.map(crate::verify::baseline::BaselineDiff::policy_delta),
            evaluated_baseline_revision,
            waivers: waivers.waivers,
        });
    }
    Ok(Some(crate::verify::policy::PreparedPolicy {
        policy_snapshot_revision: snapshot.revision,
        binding,
        verifiers,
    }))
}

// ---------------------------------------------------------------------------
// Verification verbs (schema v7, slice 2)
// ---------------------------------------------------------------------------

/// Why a verification write cannot resolve its repository context.
fn verify_repository_context(
    database: &Database,
    target: &Path,
    asserted: Option<RepositoryId>,
) -> Result<
    (
        RepositoryId,
        Option<WorktreeId>,
        crate::models::PhysicalGitContext,
    ),
    OlorError,
> {
    let git = discovery::inspect(target)?;
    let context = database.read_snapshot(|database| status::resolve_context(database, &git))?;
    let crate::models::ContextResolution::Registered {
        repository,
        worktree,
        ..
    } = context
    else {
        return Err(
            OlorError::not_found("repository", json!(target.display().to_string()))
                .with_detail("reason", json!("repository_not_registered"))
                .with_next_action(
                    "register-repository",
                    format!("olor repo register --path {}", target.display()),
                ),
        );
    };
    if let Some(asserted) = asserted
        && asserted != repository.id
    {
        return Err(
            OlorError::usage("--repository does not match the physical Git context")
                .with_detail("field", json!("repository"))
                .with_detail("reason", json!("repository_mismatch"))
                .with_detail("repository_id", json!(asserted.to_string()))
                .with_detail("git_repository_id", json!(repository.id.to_string())),
        );
    }
    Ok((repository.id, worktree.map(|worktree| worktree.id), git))
}

/// The declared verifier of one command, resolved from the current config file.
fn configured_verifier<'a>(
    loaded: &'a LoadedConfig,
    key: &str,
) -> Result<&'a config::VerifierConfig, OlorError> {
    require_token(key, "verifier")?;
    loaded.config.verifiers.get(key).ok_or_else(|| {
        OlorError::usage(format!("unknown verifier: {key}"))
            .with_detail("field", json!("verifier"))
            .with_detail("reason", json!("unknown_verifier"))
            .with_detail("verifier_key", json!(key))
    })
}

fn require_token(value: &str, field: &str) -> Result<(), OlorError> {
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(OlorError::usage(format!("{field} must be nonempty text"))
            .with_detail("field", json!(field)));
    }
    Ok(())
}

/// Whether the declaration permits an empty scan for this verifier.
fn allow_empty_scan(loaded: &LoadedConfig, key: &str) -> bool {
    loaded.config.workflows.values().all(|workflow| {
        !workflow
            .policy
            .required_verifiers
            .values()
            .any(|keys| keys.iter().any(|value| value == key))
            || workflow.policy.allow_empty_scan.contains(key)
    }) || loaded
        .config
        .workflows
        .values()
        .any(|workflow| workflow.policy.allow_empty_scan.contains(key))
}

/// Read one report or sidecar with the shared 50 MiB ceiling.
fn read_bounded(path: &Path, field: &str) -> Result<Vec<u8>, OlorError> {
    let metadata = std::fs::metadata(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            OlorError::not_found(field, path.display())
                .with_detail("reason", json!("report_path_not_found"))
        } else {
            OlorError::storage(format!("cannot read {field}: {error}"))
                .with_detail("field", json!(field))
        }
    })?;
    if metadata.len() > crate::verify::MAX_REPORT_BYTES {
        return Err(
            OlorError::usage(format!("{field} exceeds the 50 MiB report cap"))
                .with_detail("field", json!(field))
                .with_detail("reason", json!("report_too_large")),
        );
    }
    let file = std::fs::File::open(path).map_err(|error| {
        OlorError::storage(format!("cannot open {field}: {error}"))
            .with_detail("field", json!(field))
    })?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(crate::verify::MAX_REPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            OlorError::storage(format!("cannot read {field}: {error}"))
                .with_detail("field", json!(field))
        })?;
    if bytes.len() as u64 > crate::verify::MAX_REPORT_BYTES {
        return Err(
            OlorError::usage(format!("{field} exceeds the 50 MiB report cap"))
                .with_detail("field", json!(field))
                .with_detail("reason", json!("report_too_large")),
        );
    }
    Ok(bytes)
}

fn run_timestamp_pair(now: Timestamp) -> (Timestamp, Timestamp) {
    (now, now)
}

fn count_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn formal_columns(
    formal: Option<&crate::verify::normalize::FormalMetadata>,
) -> (
    Option<serde_json::Value>,
    Option<serde_json::Value>,
    Option<serde_json::Value>,
) {
    match formal {
        Some(formal) => (
            formal.bounds.clone(),
            Some(json!(formal.assumptions)),
            Some(json!(formal.counterexamples)),
        ),
        None => (None, None, None),
    }
}

/// Resolve the optional stage binding of `verify import` / `verify assert`.
fn resolve_stage_binding(
    database: &Database,
    stage: Option<&str>,
    claim_id: Option<&str>,
    generation: Option<i64>,
    attempt: Option<&str>,
) -> Result<(crate::models::VerificationRunBinding, i64), OlorError> {
    if stage.is_none() && (claim_id.is_some() || generation.is_some() || attempt.is_some()) {
        return Err(
            OlorError::usage("--claim-id, --generation and --attempt require --stage")
                .with_detail("field", json!("stage")),
        );
    }
    let Some(stage) = stage else {
        return Ok((crate::models::VerificationRunBinding::default(), 0));
    };
    let stage_id = parse_stage_id(stage)?;
    if claim_id.is_some() != generation.is_some() {
        return Err(
            OlorError::usage("--claim-id and --generation must be provided together")
                .with_detail("field", json!("claim_id, generation")),
        );
    }
    let claim_id = claim_id.map(parse_claim_id).transpose()?;
    let generation = generation.map(parse_generation).transpose()?;
    let attempt_id = attempt.map(parse_attempt_id).transpose()?;
    if claim_id.is_some() && attempt_id.is_some() {
        return Err(
            OlorError::usage("--attempt cannot be combined with --claim-id/--generation")
                .with_detail("field", json!("attempt")),
        );
    }
    if claim_id.is_none() && attempt_id.is_none() {
        return Err(
            OlorError::usage("a stage binding needs --claim-id/--generation or --attempt")
                .with_detail("field", json!("stage")),
        );
    }
    let detail = database.describe_stage(stage_id)?;
    let mut binding = crate::models::VerificationRunBinding {
        task_id: Some(detail.stage.task_id),
        stage_id: Some(stage_id),
        ..crate::models::VerificationRunBinding::default()
    };
    if let (Some(claim_id), Some(generation)) = (claim_id, generation) {
        let claim = detail.open_claim.ok_or_else(|| {
            OlorError::invalid_transition("the stage has no open claim")
                .with_detail("reason", json!("claim_not_open"))
                .with_detail("stage_id", json!(stage_id.to_string()))
        })?;
        if claim.id != claim_id || claim.generation != generation {
            return Err(OlorError::invalid_transition(
                "the supplied claim fence is not the live claim of this stage",
            )
            .with_detail("reason", json!("claim_fence_mismatch"))
            .with_detail("stage_id", json!(stage_id.to_string())));
        }
        binding.attempt_id = Some(claim.attempt_id);
        binding.claim_id = Some(claim_id);
        binding.generation = Some(generation);
    } else if let Some(attempt_id) = attempt_id {
        if !detail.attempts.iter().any(|item| item.id == attempt_id) {
            return Err(OlorError::not_found(AttemptId::ENTITY, attempt_id)
                .with_detail("reason", json!("unknown_attempt"))
                .with_detail("stage_id", json!(stage_id.to_string())));
        }
        binding.attempt_id = Some(attempt_id);
    }
    let snapshot_revision = database
        .latest_task_policy_snapshot(detail.stage.task_id)?
        .map(|snapshot| snapshot.revision)
        .unwrap_or(0);
    binding.policy_snapshot_revision = (snapshot_revision > 0).then_some(snapshot_revision);
    Ok((binding, snapshot_revision))
}

/// Parse a report artifact of a persisted run with the run's declared dialect.
fn parse_artifact_report(
    artifact_root: &Path,
    worktree_root: &Path,
    artifact: &crate::models::VerificationArtifactRef,
    protocol: config::VerifierProtocol,
    class: config::VerificationClass,
) -> Result<crate::verify::normalize::NormalizedReport, OlorError> {
    let bytes = crate::verify::artifact::read_verified(artifact_root, worktree_root, artifact)?;
    Ok(crate::verify::adapters::parse(
        protocol,
        crate::verify::adapters::ReportInput::new(&bytes, class),
        None,
        &[],
    ))
}

/// Compute the four-state delta of one report against the latest/pinned baseline.
#[allow(clippy::too_many_arguments)]
fn baseline_delta_for(
    database: &Database,
    artifact_root: &Path,
    worktree_root: &Path,
    repository_id: RepositoryId,
    verifier_key: &str,
    protocol: config::VerifierProtocol,
    class: config::VerificationClass,
    definition_sha256: &str,
    input_scope_digest: &str,
    stable_identity_declared: bool,
    pinned_revision: Option<i64>,
    current: &crate::verify::normalize::NormalizedReport,
) -> Result<(Option<crate::verify::baseline::BaselineDiff>, Option<i64>), OlorError> {
    let key = crate::models::VerificationBaselineKey {
        repository_id,
        verifier_key: verifier_key.to_owned(),
        definition_sha256: definition_sha256.to_owned(),
        input_scope_digest: input_scope_digest.to_owned(),
    };
    let baseline = match pinned_revision {
        Some(revision) => database.verification_baseline_at(&key, revision)?,
        None => database.latest_verification_baseline(&key)?,
    };
    let Some(baseline) = baseline else {
        return Ok((None, None));
    };
    let baseline_revision = Some(baseline.revision);
    let baseline_run = database.verification_run_by_id(baseline.run_id)?;
    let Some(baseline_artifact) = baseline_run.artifact.as_ref() else {
        return Ok((None, baseline_revision));
    };
    let baseline_report = match parse_artifact_report(
        artifact_root,
        worktree_root,
        baseline_artifact,
        protocol,
        class,
    ) {
        Ok(report) => report,
        Err(_) => return Ok((None, baseline_revision)),
    };
    let history = database.list_verification_runs(&crate::models::ListVerificationRunsFilter {
        repository_id: Some(repository_id),
        verifier_key: Some(verifier_key.to_owned()),
        limit: 200,
        ..crate::models::ListVerificationRunsFilter::default()
    })?;
    let mut intervening = Vec::new();
    let mut history_known = true;
    for run in history.runs {
        if run.id == baseline.run_id || run.started_at_ms < baseline.set_at_ms {
            continue;
        }
        if run.eligibility != Some(crate::models::VerificationEligibility::Valid)
            || run.outcome != Some(crate::models::VerificationOutcome::Passed)
        {
            continue;
        }
        let Some(artifact) = run.artifact.as_ref() else {
            history_known = false;
            continue;
        };
        match parse_artifact_report(artifact_root, worktree_root, artifact, protocol, class) {
            Ok(report) if report.complete => intervening.push(report),
            _ => history_known = false,
        }
    }
    Ok((
        crate::verify::baseline::delta(
            current,
            &baseline_report,
            &intervening,
            stable_identity_declared,
            history_known,
        ),
        baseline_revision,
    ))
}

fn emit_verification_run_with(
    command: &str,
    record: &crate::models::VerificationRunRecord,
    replayed: bool,
    delta: Option<crate::verify::baseline::BaselineDiff>,
) -> SuccessExit {
    let mut value = serde_json::to_value(record).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(object) = &mut value {
        object.insert("replayed".to_owned(), json!(replayed));
        object.insert(
            "baseline_delta".to_owned(),
            delta.map_or(serde_json::Value::Null, |delta| {
                json!({
                    "new": delta.new,
                    "reintroduced": delta.reintroduced,
                    "unchanged": delta.unchanged,
                    "fixed": delta.fixed,
                    "stable_identity": delta.stable_identity,
                })
            }),
        );
    }
    emit_success(command, &json!({ "verification_run": value }))
}

/// Derived orphan view: a `running` row whose recorded PID is provably absent.
///
/// Unknown liveness fails closed (`false`): no read-side mutation, no cleanup.
fn verification_run_orphaned(record: &crate::models::VerificationRunRecord) -> bool {
    if record.lifecycle != crate::models::VerificationRunLifecycle::Running {
        return false;
    }
    let Some(pid) = record.runner_pid else {
        return false;
    };
    runner_replaced(pid, record.runner_start_token.as_deref())
}

/// Whether the recorded runner is provably absent or its PID now belongs to a
/// different process. On Linux the kernel start-time token disambiguates PID
/// reuse; elsewhere absence alone is the safe signal.
#[cfg(target_os = "linux")]
fn runner_replaced(pid: i64, token: Option<&str>) -> bool {
    if process_absent(pid) {
        return true;
    }
    let Some(token) = token else {
        return false;
    };
    if token.is_empty() || token.starts_with("posix:") || token.starts_with("windows:") {
        return false;
    }
    linux_process_start_token(pid).is_some_and(|current| current != token)
}

#[cfg(not(target_os = "linux"))]
fn runner_replaced(pid: i64, _token: Option<&str>) -> bool {
    process_absent(pid)
}

#[cfg(target_os = "linux")]
fn linux_process_start_token(pid: i64) -> Option<String> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    rest.split_whitespace().nth(19).map(str::to_owned)
}

#[cfg(unix)]
fn process_absent(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    let result = unsafe { libc::kill(pid as libc::pid_t, 0) };
    result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn process_absent(_pid: i64) -> bool {
    false
}

fn emit_verify_run(
    record: &crate::models::VerificationRunRecord,
    replayed: bool,
    reused: bool,
) -> SuccessExit {
    let mut value = serde_json::to_value(record).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(object) = &mut value {
        object.insert("replayed".to_owned(), json!(replayed));
        object.insert("reused".to_owned(), json!(reused));
        object.insert(
            "orphaned".to_owned(),
            json!(verification_run_orphaned(record)),
        );
    }
    emit_success(COMMAND_VERIFY_RUN, &json!({ "verification_run": value }))
}

/// Whether the applicable workflow asks for `reuse=unchanged_inputs` on a key.
fn verifier_reuses_unchanged_inputs(loaded: &LoadedConfig, key: &str) -> bool {
    loaded.config.workflows.values().any(|workflow| {
        matches!(
            workflow.policy.reuse.get(key),
            Some(config::ReusePolicy::UnchangedInputs)
        )
    })
}

/// Latest finished, complete, artifact-verified pass of exactly this input.
#[allow(clippy::too_many_arguments)]
fn reusable_verification_run(
    database: &Database,
    artifact_root: &Path,
    worktree_root: &Path,
    repository_id: RepositoryId,
    verifier_key: &str,
    definition_sha256: &str,
    input_scope_digest: &str,
    fingerprint: &str,
) -> Result<Option<crate::models::VerificationRunRecord>, OlorError> {
    let list = database.list_verification_runs(&crate::models::ListVerificationRunsFilter {
        repository_id: Some(repository_id),
        verifier_key: Some(verifier_key.to_owned()),
        lifecycle: Some(crate::models::VerificationRunLifecycle::Finished),
        limit: 20,
        ..crate::models::ListVerificationRunsFilter::default()
    })?;
    for run in list.runs {
        if run.definition_sha256 != definition_sha256
            || run.input_scope_digest.as_deref() != Some(input_scope_digest)
            || run.eligibility != Some(crate::models::VerificationEligibility::Valid)
            || run.outcome != Some(crate::models::VerificationOutcome::Passed)
            || !run.complete
            || run.post_fingerprint.as_deref() != Some(fingerprint)
        {
            continue;
        }
        let mut verified = true;
        if let Some(artifact) = run.artifact.as_ref()
            && crate::verify::artifact::verify(artifact_root, worktree_root, artifact).is_err()
        {
            verified = false;
        }
        for artifact in &run.artifact_refs {
            if crate::verify::artifact::verify(artifact_root, worktree_root, artifact).is_err() {
                verified = false;
            }
        }
        if verified {
            return Ok(Some(run));
        }
    }
    Ok(None)
}

#[allow(clippy::too_many_lines)]
fn verify_run(
    args: Box<VerifyRunArgs>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    let idempotency_key = parse_idempotency_key(&args.idempotency_key)?;
    let actor = ActorMetadata::parse(args.actor, args.session, args.harness)?;
    let target = resolve_path(args.path)?;
    validate_optional_path(&target)?;
    let repository_assertion = args
        .repository
        .as_deref()
        .map(parse_repository_id)
        .transpose()?;
    let loaded = LoadedConfig::load(&target)?.ok_or_else(|| {
        OlorError::usage("verify run requires .olorin/config.toml")
            .with_detail("field", json!("path"))
            .with_detail("reason", json!("config_required"))
    })?;
    let verifier = configured_verifier(&loaded, &args.verifier)?.clone();
    let definition_sha256 = config::verifier_definition_sha256(&args.verifier, &verifier);
    let adapter_version = crate::verify::adapters::adapter_version(verifier.protocol);
    let scope_digest = config::verifier_input_scope_digest(&verifier);

    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let artifact_root = crate::paths::resolve_artifact_dir(db_path_override.as_deref())?;
    let mut database = Database::open_read_write(&db_path)?;
    let (repository_id, worktree_id, git) =
        verify_repository_context(&database, &target, repository_assertion)?;
    let worktree_root = match &git.location {
        crate::models::GitLocation::Worktree { root, .. } => PathBuf::from(root),
        _ => {
            return Err(
                OlorError::usage("verify run requires a worktree, not a bare repository")
                    .with_detail("field", json!("path"))
                    .with_detail("reason", json!("worktree_required")),
            );
        }
    };
    let (binding, snapshot_revision) = resolve_stage_binding(
        &database,
        args.stage.as_deref(),
        args.claim_id.as_deref(),
        args.generation,
        None,
    )?;
    let verifier_revision = Version::new(i64::from(verifier.revision))
        .map_err(|error| OlorError::internal(error.message().to_owned()))?;
    let freshness_mode = crate::models::VerificationFreshnessMode::PrePostHash;

    let start = |pre_fingerprint: Option<String>,
                 tool_version: Option<String>|
     -> Result<crate::models::VerificationRunStart, OlorError> {
        Ok(crate::models::VerificationRunStart {
            repository_id,
            worktree_id,
            verifier_key: args.verifier.clone(),
            verifier_revision,
            definition_sha256: definition_sha256.clone(),
            tool_version,
            adapter_version: adapter_version.to_owned(),
            binding: binding.clone(),
            freshness_mode,
            verification_class: verifier.verification_class,
            exploration_complete: None,
            scope_declared: true,
            scope_complete: true,
            pre_fingerprint,
            input_scope_digest: Some(scope_digest.clone()),
            started_at_ms: Timestamp::now()?,
        })
    };
    let request =
        |start: crate::models::VerificationRunStart| crate::models::BeginVerificationRunRequest {
            idempotency_key: idempotency_key.clone(),
            actor: actor.clone(),
            start,
        };

    // Read-only receipt preflight before any hashing, resolution or probe: a
    // same-key retry reports the existing run and never respawns.
    if let Some(outcome) =
        database.begin_verification_run_preflight(&request(start(None, None)?))?
    {
        let record = outcome.verification_run;
        return Ok(emit_verify_run(&record, true, false));
    }

    let prepared = crate::verify::runner::prepare(&verifier, &worktree_root)?;
    let resolved_program = prepared.program().to_path_buf();
    let tool_version = crate::verify::runner::probe_version(&verifier, &worktree_root);
    let fingerprint =
        crate::verify::fingerprint::compute(&crate::verify::fingerprint::FingerprintRequest {
            path: &target,
            repository_id,
            worktree_id,
            scope: &verifier.input_scope,
            scope_declared: true,
            definition_sha256: &definition_sha256,
            adapter_version,
            tool_version: tool_version.as_deref(),
            resolved_executable: Some(prepared.program()),
            freshness_mode: "pre_post_hash",
            artifact_root: Some(&artifact_root),
        })?;
    if fingerprint.input_scope_digest != scope_digest {
        return Err(OlorError::internal(
            "fingerprint input scope digest disagrees with the verifier definition",
        )
        .with_detail("field", json!("input_scope")));
    }

    if !args.no_reuse
        && verifier_reuses_unchanged_inputs(&loaded, &args.verifier)
        && let Some(run) = reusable_verification_run(
            &database,
            &artifact_root,
            &fingerprint.worktree_root,
            repository_id,
            &args.verifier,
            &definition_sha256,
            &fingerprint.input_scope_digest,
            &fingerprint.sha256,
        )?
    {
        return Ok(emit_verify_run(&run, false, true));
    }

    let start_request = request(crate::models::VerificationRunStart {
        repository_id,
        worktree_id,
        verifier_key: args.verifier.clone(),
        verifier_revision,
        definition_sha256: definition_sha256.clone(),
        tool_version: tool_version.clone(),
        adapter_version: adapter_version.to_owned(),
        binding: binding.clone(),
        freshness_mode,
        verification_class: verifier.verification_class,
        exploration_complete: None,
        scope_declared: fingerprint.scope_declared,
        scope_complete: fingerprint.scope_complete,
        pre_fingerprint: Some(fingerprint.sha256.clone()),
        input_scope_digest: Some(fingerprint.input_scope_digest.clone()),
        started_at_ms: Timestamp::now()?,
    });
    let begun = database.begin_verification_run(&start_request)?;
    if begun.replayed {
        let record = begun.verification_run;
        return Ok(emit_verify_run(&record, true, false));
    }

    let running = match crate::verify::runner::spawn(prepared) {
        Ok(running) => running,
        Err(error) => {
            let reason = error
                .details()
                .get("reason")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("spawn_failed")
                .to_owned();
            let finish = crate::models::VerificationRunFinish {
                outcome: crate::models::VerificationOutcome::ExecutionError,
                eligibility: crate::models::VerificationEligibility::Ineligible,
                complete: false,
                scope_complete: false,
                reusable: false,
                finished_at_ms: Timestamp::now()?,
                duration_ms: 0,
                post_fingerprint: None,
                errors: 0,
                warnings: 0,
                notes: 0,
                policy_verdict: crate::models::PolicyVerdict::NotEvaluated,
                reason: Some(reason),
                artifact: None,
                artifact_refs: Vec::new(),
                bounds: None,
                assumptions: None,
                counterexamples: None,
                exit_code: None,
                signal: None,
            };
            let receipt = crate::storage::ProvisionalReceipt {
                key: idempotency_key.as_str(),
                operation: crate::storage::RUN_OPERATION,
                request_bytes: &crate::storage::begin_run_request_bytes(&start_request)?,
            };
            let record = database.finish_verification_run_with_receipt(
                begun.verification_run.id,
                &finish,
                &receipt,
            )?;
            return Ok(emit_verify_run(&record, false, false));
        }
    };
    let pid = i64::from(running.pid());
    let token = running.start_token();
    let _stamped =
        database.stamp_verification_run_runner(begun.verification_run.id, pid, &token)?;

    let output = running.collect();
    let timed_out = output.timed_out;
    let output_truncated = output.stdout.truncated || output.stderr.truncated;
    let spawn_error = output.spawn_error.is_some();
    if spawn_error {
        // Defensive: the platform layer returns spawn errors before a Running
        // exists, so this branch is only reachable if a future backend reports
        // a late failure. Record it as an execution error, never as passed.
    }

    let post_fingerprint =
        crate::verify::fingerprint::compute(&crate::verify::fingerprint::FingerprintRequest {
            path: &target,
            repository_id,
            worktree_id,
            scope: &verifier.input_scope,
            scope_declared: true,
            definition_sha256: &definition_sha256,
            adapter_version,
            tool_version: tool_version.as_deref(),
            resolved_executable: Some(resolved_program.as_path()),
            freshness_mode: "pre_post_hash",
            artifact_root: Some(&artifact_root),
        })
        .ok()
        .map(|fingerprint| fingerprint.sha256);

    let exit_code_for_adapter = output.exit_code.and_then(|code| i32::try_from(code).ok());
    let report = crate::verify::adapters::parse(
        verifier.protocol,
        crate::verify::adapters::ReportInput::new(
            &output.stdout.bytes,
            verifier.verification_class,
        ),
        exit_code_for_adapter,
        &verifier.success_exit_codes,
    );

    let (outcome, mut reason) = if timed_out {
        (
            crate::models::VerificationOutcome::Timeout,
            Some("timed_out".to_owned()),
        )
    } else if output_truncated {
        (
            crate::models::VerificationOutcome::ExecutionError,
            Some("output_cap_exceeded".to_owned()),
        )
    } else if spawn_error {
        (
            crate::models::VerificationOutcome::ExecutionError,
            Some("spawn_failed".to_owned()),
        )
    } else {
        let outcome = match report.effective_outcome() {
            crate::verify::normalize::NormalizedOutcome::Passed => {
                crate::models::VerificationOutcome::Passed
            }
            crate::verify::normalize::NormalizedOutcome::Failed => {
                crate::models::VerificationOutcome::Failed
            }
            crate::verify::normalize::NormalizedOutcome::ExecutionError => {
                crate::models::VerificationOutcome::ExecutionError
            }
            crate::verify::normalize::NormalizedOutcome::Timeout => {
                crate::models::VerificationOutcome::Timeout
            }
            crate::verify::normalize::NormalizedOutcome::Unsupported => {
                crate::models::VerificationOutcome::Unsupported
            }
            crate::verify::normalize::NormalizedOutcome::Skipped => {
                crate::models::VerificationOutcome::Skipped
            }
        };
        (outcome, None)
    };
    if verifier.require_complete && !report.complete && reason.is_none() {
        reason = Some("report_incomplete".to_owned());
    }
    if let Some(errno) = output.cleanup_errno {
        let suffix = format!("process_group_signal_errno={errno}");
        reason = Some(match reason {
            Some(reason) => format!("{reason}; {suffix}"),
            None => suffix,
        });
    }
    let complete = report.complete
        && !timed_out
        && !output_truncated
        && !spawn_error
        && fingerprint.scope_complete;
    let mut eligibility = if !complete
        || !fingerprint.scope_complete
        || !matches!(
            outcome,
            crate::models::VerificationOutcome::Passed | crate::models::VerificationOutcome::Failed
        ) {
        crate::models::VerificationEligibility::Ineligible
    } else if post_fingerprint.as_deref() != Some(fingerprint.sha256.as_str()) {
        crate::models::VerificationEligibility::Stale
    } else {
        crate::models::VerificationEligibility::Valid
    };
    if eligibility == crate::models::VerificationEligibility::Valid
        && !bound_claim_live(&database, &binding)?
    {
        eligibility = crate::models::VerificationEligibility::StaleFence;
        reason = Some("claim_fence_changed".to_owned());
    }
    if eligibility == crate::models::VerificationEligibility::Valid {
        // A complete fresh failing run is a valid observation; only the policy
        // verdict below distinguishes it.
        let _ = outcome;
    }

    let snapshot = match (binding.task_id, snapshot_revision > 0) {
        (Some(task_id), true) => database.task_policy_snapshot(task_id, snapshot_revision)?,
        _ => None,
    };
    let pinned_revision = snapshot.as_ref().and_then(|snapshot| {
        crate::verify::policy::pinned_baseline_revision(snapshot, &args.verifier)
            .ok()
            .flatten()
    });
    let (delta, _evaluated) = if verifier.baseline_policy == config::BaselinePolicy::NoNewFindings {
        baseline_delta_for(
            &database,
            &artifact_root,
            &fingerprint.worktree_root,
            repository_id,
            &args.verifier,
            verifier.protocol,
            verifier.verification_class,
            &definition_sha256,
            &fingerprint.input_scope_digest,
            verifier.stable_identity,
            pinned_revision,
            &report,
        )?
    } else {
        (None, None)
    };
    let blocking_delta = delta
        .as_ref()
        .is_some_and(|delta| !delta.stable_identity || delta.new > 0 || delta.reintroduced > 0);
    let policy_verdict = if eligibility == crate::models::VerificationEligibility::Valid
        && outcome == crate::models::VerificationOutcome::Passed
        && !blocking_delta
    {
        crate::models::PolicyVerdict::Pass
    } else {
        crate::models::PolicyVerdict::Fail
    };
    let primary = crate::verify::artifact::put(
        &artifact_root,
        &fingerprint.worktree_root,
        &output.stdout.bytes,
    )?;
    let mut artifact_refs = vec![primary.clone()];
    if !output.stderr.bytes.is_empty() {
        artifact_refs.push(crate::verify::artifact::put(
            &artifact_root,
            &fingerprint.worktree_root,
            &output.stderr.bytes,
        )?);
    }
    let (bounds, assumptions, counterexamples) = formal_columns(report.formal.as_ref());
    let count_errors = count_i64(report.counts.errors);
    let count_warnings = count_i64(report.counts.warnings);
    let count_notes = count_i64(report.counts.notes);
    let reusable = fingerprint.reusable
        && eligibility == crate::models::VerificationEligibility::Valid
        && complete;
    let finish = crate::models::VerificationRunFinish {
        outcome,
        eligibility,
        complete,
        scope_complete: fingerprint.scope_complete,
        reusable,
        finished_at_ms: Timestamp::now()?,
        duration_ms: output.duration_ms,
        post_fingerprint: post_fingerprint.clone(),
        errors: count_errors,
        warnings: count_warnings,
        notes: count_notes,
        policy_verdict,
        reason,
        artifact: Some(primary),
        artifact_refs,
        bounds,
        assumptions,
        counterexamples,
        exit_code: output.exit_code,
        signal: output.signal,
    };
    let receipt = crate::storage::ProvisionalReceipt {
        key: idempotency_key.as_str(),
        operation: crate::storage::RUN_OPERATION,
        request_bytes: &crate::storage::begin_run_request_bytes(&start_request)?,
    };
    let record = database.finish_verification_run_with_receipt(
        begun.verification_run.id,
        &finish,
        &receipt,
    )?;
    Ok(emit_verify_run(&record, false, false))
}

fn bound_claim_live(
    database: &Database,
    binding: &crate::models::VerificationRunBinding,
) -> Result<bool, OlorError> {
    let (Some(stage_id), Some(claim_id), Some(generation)) =
        (binding.stage_id, binding.claim_id, binding.generation)
    else {
        return Ok(true);
    };
    let detail = database.describe_stage(stage_id)?;
    let now = Timestamp::now()?.unix_millis();
    Ok(detail.open_claim.as_ref().is_some_and(|claim| {
        claim.id == claim_id
            && claim.generation == generation
            && claim.expires_at_ms.unix_millis() > now
    }))
}

fn verify_import(
    args: Box<VerifyImportArgs>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    let protocol = args.format.protocol();
    if protocol == config::VerifierProtocol::RawExit {
        if args.exit_code.is_none() {
            return Err(OlorError::usage("--format exit requires --exit-code")
                .with_detail("field", json!("exit_code")));
        }
        if args.report.is_some() {
            return Err(OlorError::usage("--format exit does not accept --report")
                .with_detail("field", json!("report")));
        }
    } else if args.report.is_none() {
        return Err(OlorError::usage("this --format requires --report")
            .with_detail("field", json!("report")));
    }
    let idempotency_key = parse_idempotency_key(&args.idempotency_key)?;
    let actor = ActorMetadata::parse(args.actor, args.session, args.harness)?;
    let target = resolve_path(args.path)?;
    validate_optional_path(&target)?;
    let repository_assertion = args
        .repository
        .as_deref()
        .map(parse_repository_id)
        .transpose()?;
    let loaded = LoadedConfig::load(&target)?.ok_or_else(|| {
        OlorError::usage("verify import requires .olorin/config.toml")
            .with_detail("field", json!("path"))
            .with_detail("reason", json!("config_required"))
    })?;
    let verifier = configured_verifier(&loaded, &args.verifier)?.clone();
    if verifier.protocol != protocol {
        return Err(
            OlorError::usage("--format does not match the verifier's declared protocol")
                .with_detail("field", json!("format"))
                .with_detail("reason", json!("protocol_mismatch"))
                .with_detail("declared_protocol", json!(verifier.protocol)),
        );
    }
    let adapter_version = crate::verify::adapters::adapter_version(protocol);
    let definition_sha256 = config::verifier_definition_sha256(&args.verifier, &verifier);
    let empty_scan_allowed = allow_empty_scan(&loaded, &args.verifier);

    let report_bytes = args
        .report
        .as_deref()
        .map(|path| read_bounded(path, "report"))
        .transpose()?;
    let formal_bytes = args
        .formal_meta
        .as_deref()
        .map(|path| read_bounded(path, "formal_meta"))
        .transpose()?;
    let formal = formal_bytes
        .as_deref()
        .map(crate::verify::adapters::parse_formal_meta)
        .transpose()
        .map_err(crate::verify::adapters::raw::formal_meta_error)?;

    let mut report = crate::verify::adapters::parse(
        protocol,
        crate::verify::adapters::ReportInput::new(
            report_bytes.as_deref().unwrap_or(&[]),
            verifier.verification_class,
        ),
        args.exit_code,
        &verifier.success_exit_codes,
    );
    if let Some(formal) = formal.clone() {
        report.formal = Some(formal);
    }

    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let artifact_root = crate::paths::resolve_artifact_dir(db_path_override.as_deref())?;
    let mut database = Database::open_read_write(&db_path)?;
    let (repository_id, worktree_id, git) =
        verify_repository_context(&database, &target, repository_assertion)?;
    let (binding, snapshot_revision) = resolve_stage_binding(
        &database,
        args.stage.as_deref(),
        args.claim_id.as_deref(),
        args.generation,
        args.attempt.as_deref(),
    )?;

    let fingerprint =
        crate::verify::fingerprint::compute(&crate::verify::fingerprint::FingerprintRequest {
            path: &target,
            repository_id,
            worktree_id,
            scope: &verifier.input_scope,
            scope_declared: true,
            definition_sha256: &definition_sha256,
            adapter_version,
            tool_version: None,
            resolved_executable: None,
            freshness_mode: "point_in_time_import",
            artifact_root: Some(&artifact_root),
        })?;
    if fingerprint.input_scope_digest != config::verifier_input_scope_digest(&verifier) {
        return Err(OlorError::internal(
            "fingerprint input scope digest disagrees with the verifier definition",
        )
        .with_detail("field", json!("input_scope")));
    }

    let artifact = report_bytes
        .as_deref()
        .map(|bytes| {
            crate::verify::artifact::put(&artifact_root, &fingerprint.worktree_root, bytes)
        })
        .transpose()?;
    let mut artifact_refs = Vec::new();
    if let Some(artifact) = artifact.clone() {
        artifact_refs.push(artifact);
    }
    if let Some(bytes) = formal_bytes.as_deref() {
        artifact_refs.push(crate::verify::artifact::put(
            &artifact_root,
            &fingerprint.worktree_root,
            bytes,
        )?);
    }

    let empty_disallowed = report.empty_report && !empty_scan_allowed;
    let mut outcome = match report.effective_outcome() {
        crate::verify::normalize::NormalizedOutcome::Passed => {
            crate::models::VerificationOutcome::Passed
        }
        crate::verify::normalize::NormalizedOutcome::Failed => {
            crate::models::VerificationOutcome::Failed
        }
        crate::verify::normalize::NormalizedOutcome::ExecutionError => {
            crate::models::VerificationOutcome::ExecutionError
        }
        crate::verify::normalize::NormalizedOutcome::Timeout => {
            crate::models::VerificationOutcome::Timeout
        }
        crate::verify::normalize::NormalizedOutcome::Unsupported => {
            crate::models::VerificationOutcome::Unsupported
        }
        crate::verify::normalize::NormalizedOutcome::Skipped => {
            crate::models::VerificationOutcome::Skipped
        }
    };
    let mut reason = None;
    if empty_disallowed {
        outcome = crate::models::VerificationOutcome::Failed;
        reason = Some("empty_scan_not_permitted".to_owned());
    }
    let complete = report.complete && fingerprint.scope_complete && !empty_disallowed;
    let eligibility = if complete
        && fingerprint.scope_complete
        && matches!(
            outcome,
            crate::models::VerificationOutcome::Passed | crate::models::VerificationOutcome::Failed
        ) {
        crate::models::VerificationEligibility::Valid
    } else {
        crate::models::VerificationEligibility::Ineligible
    };
    let reusable =
        fingerprint.reusable && eligibility == crate::models::VerificationEligibility::Valid;
    let (delta, _evaluated_baseline_revision) =
        if verifier.baseline_policy == config::BaselinePolicy::NoNewFindings {
            let pinned_revision = if snapshot_revision > 0 {
                database
                    .task_policy_snapshot(
                        binding.task_id.expect("stage binding has task"),
                        snapshot_revision,
                    )?
                    .and_then(|snapshot| {
                        crate::verify::policy::pinned_baseline_revision(&snapshot, &args.verifier)
                            .ok()
                            .flatten()
                    })
            } else {
                None
            };
            baseline_delta_for(
                &database,
                &artifact_root,
                &fingerprint.worktree_root,
                repository_id,
                &args.verifier,
                protocol,
                verifier.verification_class,
                &definition_sha256,
                &fingerprint.input_scope_digest,
                verifier.stable_identity,
                pinned_revision,
                &report,
            )?
        } else {
            (None, None)
        };
    // A complete successful scan can seed a baseline even with legacy
    // findings, but blocking new/reintroduced deltas and missing baselines are
    // never `policy_verdict=pass` (otherwise gate would disclose satisfied).
    let blocking_delta = delta
        .as_ref()
        .is_some_and(|delta| !delta.stable_identity || delta.new > 0 || delta.reintroduced > 0);
    let policy_verdict = if eligibility == crate::models::VerificationEligibility::Valid
        && outcome == crate::models::VerificationOutcome::Passed
        && !blocking_delta
    {
        crate::models::PolicyVerdict::Pass
    } else {
        crate::models::PolicyVerdict::Fail
    };

    let now = Timestamp::now()?;
    let (started_at_ms, finished_at_ms) = run_timestamp_pair(now);
    let verifier_revision = Version::new(i64::from(verifier.revision))
        .map_err(|error| OlorError::internal(error.message().to_owned()))?;
    let (bounds, assumptions, counterexamples) = formal_columns(report.formal.as_ref());
    let new_run = crate::models::NewVerificationRun {
        repository_id,
        worktree_id,
        verifier_key: args.verifier.clone(),
        verifier_revision,
        definition_sha256,
        tool_version: None,
        adapter_version: adapter_version.to_owned(),
        binding,
        provenance: crate::models::VerificationProvenance::ImportedReport,
        freshness_mode: crate::models::VerificationFreshnessMode::PointInTimeImport,
        verification_class: verifier.verification_class,
        exploration_complete: report.exploration_complete,
        outcome,
        eligibility,
        complete,
        scope_declared: fingerprint.scope_declared,
        scope_complete: fingerprint.scope_complete,
        reusable,
        started_at_ms,
        finished_at_ms,
        duration_ms: 0,
        pre_fingerprint: Some(fingerprint.sha256.clone()),
        post_fingerprint: Some(fingerprint.sha256.clone()),
        input_scope_digest: Some(fingerprint.input_scope_digest.clone()),
        errors: count_i64(report.counts.errors),
        warnings: count_i64(report.counts.warnings),
        notes: count_i64(report.counts.notes),
        policy_verdict,
        reason,
        artifact,
        artifact_refs,
        bounds,
        assumptions,
        counterexamples,
        exit_code: args.exit_code.map(i64::from),
        signal: None,
    };
    let outcome = database.record_finished_verification_run(
        &crate::models::RecordVerificationRunRequest {
            idempotency_key,
            actor,
            run: new_run,
        },
    )?;
    let _ = git;
    Ok(emit_verification_run_with(
        COMMAND_VERIFY_IMPORT,
        &outcome.run,
        outcome.replayed,
        delta,
    ))
}

fn verify_assert(
    args: Box<VerifyAssertArgs>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    let idempotency_key = parse_idempotency_key(&args.idempotency_key)?;
    let actor = ActorMetadata::parse(args.actor, args.session, args.harness)?;
    let reason = validate_reason(&args.reason)?;
    let target = resolve_path(args.path)?;
    validate_optional_path(&target)?;
    let repository_assertion = args
        .repository
        .as_deref()
        .map(parse_repository_id)
        .transpose()?;
    let loaded = LoadedConfig::load(&target)?.ok_or_else(|| {
        OlorError::usage("verify assert requires .olorin/config.toml")
            .with_detail("field", json!("path"))
            .with_detail("reason", json!("config_required"))
    })?;
    let verifier = configured_verifier(&loaded, &args.verifier)?.clone();
    let class = args
        .class
        .map(VerificationClassArg::class)
        .unwrap_or(verifier.verification_class);
    if class.rank() > verifier.verification_class.rank() {
        return Err(
            OlorError::usage("asserted class exceeds the verifier's declared ceiling")
                .with_detail("field", json!("class"))
                .with_detail("reason", json!("verification_class_insufficient"))
                .with_detail("verifier_class", json!(verifier.verification_class)),
        );
    }
    let definition_sha256 = config::verifier_definition_sha256(&args.verifier, &verifier);
    let adapter_version = crate::verify::adapters::adapter_version(verifier.protocol);
    let formal = match (args.formal_json.as_deref(), args.formal_file.as_deref()) {
        (Some(text), None) => Some(
            crate::verify::adapters::parse_formal_meta(text.as_bytes())
                .map_err(crate::verify::adapters::raw::formal_meta_error)?,
        ),
        (None, Some(path)) => {
            let bytes = read_bounded(path, "formal_meta")?;
            Some(
                crate::verify::adapters::parse_formal_meta(&bytes)
                    .map_err(crate::verify::adapters::raw::formal_meta_error)?,
            )
        }
        (None, None) => None,
        (Some(_), Some(_)) => unreachable!("clap enforces formal source exclusivity"),
    };

    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let artifact_root = crate::paths::resolve_artifact_dir(db_path_override.as_deref())?;
    let mut database = Database::open_read_write(&db_path)?;
    let (repository_id, worktree_id, _git) =
        verify_repository_context(&database, &target, repository_assertion)?;
    let (binding, _snapshot_revision) = resolve_stage_binding(
        &database,
        args.stage.as_deref(),
        args.claim_id.as_deref(),
        args.generation,
        args.attempt.as_deref(),
    )?;
    let fingerprint =
        crate::verify::fingerprint::compute(&crate::verify::fingerprint::FingerprintRequest {
            path: &target,
            repository_id,
            worktree_id,
            scope: &verifier.input_scope,
            scope_declared: true,
            definition_sha256: &definition_sha256,
            adapter_version,
            tool_version: None,
            resolved_executable: None,
            freshness_mode: "point_in_time_import",
            artifact_root: Some(&artifact_root),
        })?;
    let outcome = args.outcome.outcome();
    let eligibility = if fingerprint.scope_complete {
        crate::models::VerificationEligibility::Valid
    } else {
        crate::models::VerificationEligibility::Ineligible
    };
    let policy_verdict = if eligibility == crate::models::VerificationEligibility::Valid
        && outcome == crate::models::VerificationOutcome::Passed
    {
        crate::models::PolicyVerdict::Pass
    } else {
        crate::models::PolicyVerdict::Fail
    };
    let now = Timestamp::now()?;
    let (bounds, assumptions, counterexamples) = formal_columns(formal.as_ref());
    let new_run = crate::models::NewVerificationRun {
        repository_id,
        worktree_id,
        verifier_key: args.verifier.clone(),
        verifier_revision: Version::new(i64::from(verifier.revision))
            .map_err(|error| OlorError::internal(error.message().to_owned()))?,
        definition_sha256,
        tool_version: None,
        adapter_version: adapter_version.to_owned(),
        binding,
        provenance: crate::models::VerificationProvenance::AgentAssertion,
        freshness_mode: crate::models::VerificationFreshnessMode::PointInTimeImport,
        verification_class: class,
        exploration_complete: args.exploration_complete.then_some(true),
        outcome,
        eligibility,
        complete: true,
        scope_declared: fingerprint.scope_declared,
        scope_complete: fingerprint.scope_complete,
        reusable: fingerprint.reusable
            && eligibility == crate::models::VerificationEligibility::Valid,
        started_at_ms: now,
        finished_at_ms: now,
        duration_ms: 0,
        pre_fingerprint: Some(fingerprint.sha256.clone()),
        post_fingerprint: Some(fingerprint.sha256),
        input_scope_digest: Some(fingerprint.input_scope_digest),
        errors: 0,
        warnings: 0,
        notes: 0,
        policy_verdict,
        reason: Some(reason),
        artifact: None,
        artifact_refs: Vec::new(),
        bounds,
        assumptions,
        counterexamples,
        exit_code: None,
        signal: None,
    };
    let result = database.record_finished_verification_run(
        &crate::models::RecordVerificationRunRequest {
            idempotency_key,
            actor,
            run: new_run,
        },
    )?;
    Ok(emit_verification_run_with(
        COMMAND_VERIFY_ASSERT,
        &result.run,
        result.replayed,
        None,
    ))
}

#[allow(clippy::too_many_arguments)]
fn verify_list(
    path: Option<PathBuf>,
    repository: Option<String>,
    verifier: Option<String>,
    stage: Option<String>,
    attempt: Option<String>,
    limit: i64,
    cursor: Option<String>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    let repository_scope = repository.as_deref().map(parse_repository_id).transpose()?;
    let stage_id = stage.as_deref().map(parse_stage_id).transpose()?;
    let attempt_id = attempt.as_deref().map(parse_attempt_id).transpose()?;
    if let Some(verifier) = &verifier {
        require_token(verifier, "verifier")?;
    }
    crate::storage::validate_page_limit(limit)?;
    if let Some(value) = &cursor {
        crate::storage::decode_scoped_page_cursor(value, b'V', repository_scope, 24)?;
    }
    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let database = status::open_read_only_current(&db_path)?;
    let target = resolve_path(path)?;
    let git = discovery::inspect(&target)?;
    let filter = database.read_snapshot(|database| {
        let repository_id = match repository_scope {
            Some(id) => Some(id),
            None => status::resolve_registered_repository_id(database, &git)?,
        };
        database.list_verification_runs(&crate::models::ListVerificationRunsFilter {
            repository_id,
            verifier_key: verifier,
            stage_id,
            attempt_id,
            limit,
            cursor,
            ..crate::models::ListVerificationRunsFilter::default()
        })
    })?;
    Ok(emit_success(COMMAND_VERIFY_LIST, &filter))
}

fn verify_show(
    run: &str,
    path: Option<PathBuf>,
    repository: Option<String>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    let run_id = parse_verification_run_id(run)?;
    let asserted = repository.as_deref().map(parse_repository_id).transpose()?;
    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let database = status::open_read_only_current(&db_path)?;
    let record = database.verification_run_by_id(run_id)?;
    if let Some(asserted) = asserted
        && record.repository_id != asserted
    {
        return Err(OlorError::not_found("verification run", run_id)
            .with_detail("reason", json!("verification_run_not_found")));
    }
    let target = resolve_path(path)?;
    let git = discovery::inspect(&target)?;
    let resolved = database
        .read_snapshot(|database| status::resolve_registered_repository_id(database, &git))?;
    if let Some(resolved) = resolved
        && resolved != record.repository_id
    {
        return Err(OlorError::not_found("verification run", run_id)
            .with_detail("reason", json!("verification_run_not_found")));
    }
    Ok(emit_success(
        COMMAND_VERIFY_SHOW,
        &json!({ "verification_run": record }),
    ))
}

#[allow(clippy::too_many_arguments)]
fn verify_baseline_set(
    verifier: &str,
    run: &str,
    reason: &str,
    path: Option<PathBuf>,
    repository: Option<String>,
    idempotency_key: &str,
    actor: String,
    session: Option<String>,
    harness: Option<String>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    require_token(verifier, "verifier")?;
    let run_id = parse_verification_run_id(run)?;
    let reason = validate_reason(reason)?;
    let idempotency_key = parse_idempotency_key(idempotency_key)?;
    let actor = ActorMetadata::parse(actor, session, harness)?;
    let asserted = repository.as_deref().map(parse_repository_id).transpose()?;
    let target = resolve_path(path)?;
    validate_optional_path(&target)?;
    let loaded = LoadedConfig::load(&target)?.ok_or_else(|| {
        OlorError::usage("verify baseline set requires .olorin/config.toml")
            .with_detail("field", json!("path"))
            .with_detail("reason", json!("config_required"))
    })?;
    let verifier_config = configured_verifier(&loaded, verifier)?.clone();
    let definition_sha256 = config::verifier_definition_sha256(verifier, &verifier_config);
    let scope_digest = config::verifier_input_scope_digest(&verifier_config);
    let empty_scan_allowed = allow_empty_scan(&loaded, verifier);

    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let artifact_root = crate::paths::resolve_artifact_dir(db_path_override.as_deref())?;
    let mut database = Database::open_read_write(&db_path)?;
    let (repository_id, _worktree_id, git) =
        verify_repository_context(&database, &target, asserted)?;
    let record = database.verification_run_by_id(run_id)?;
    if record.repository_id != repository_id
        || record.verifier_key != verifier
        || record.definition_sha256 != definition_sha256
        || record.input_scope_digest.as_deref() != Some(scope_digest.as_str())
    {
        return Err(OlorError::invalid_transition(
            "the named run does not belong to this baseline history",
        )
        .with_detail("reason", json!("baseline_run_mismatch"))
        .with_detail("verification_run_id", json!(run_id.to_string())));
    }
    let worktree_root = git.worktree_root().ok_or_else(|| {
        OlorError::usage("verification baselines require a worktree, not a bare repository")
            .with_detail("field", json!("path"))
    })?;
    let artifact = record.artifact.as_ref().ok_or_else(|| {
        OlorError::invalid_transition("the named run has no report artifact")
            .with_detail("reason", json!("baseline_artifact_unavailable"))
            .with_detail("verification_run_id", json!(run_id.to_string()))
    })?;
    let report = parse_artifact_report(
        &artifact_root,
        Path::new(worktree_root),
        artifact,
        verifier_config.protocol,
        verifier_config.verification_class,
    )?;
    crate::verify::baseline::seeding_refusal(&record, Some(&report), empty_scan_allowed).map_err(
        |refusal| {
            OlorError::invalid_transition("the named run cannot seed a baseline")
                .with_detail("reason", json!(refusal.reason()))
                .with_detail("verification_run_id", json!(run_id.to_string()))
        },
    )?;
    let result = database.append_verification_baseline(
        &crate::models::AppendVerificationBaselineRequest {
            idempotency_key,
            actor,
            key: crate::models::VerificationBaselineKey {
                repository_id,
                verifier_key: verifier.to_owned(),
                definition_sha256,
                input_scope_digest: scope_digest,
            },
            run_id,
            reason,
        },
    )?;
    let mut value = serde_json::to_value(&result.baseline).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(object) = &mut value {
        object.insert("replayed".to_owned(), json!(result.replayed));
    }
    Ok(emit_success(
        COMMAND_VERIFY_BASELINE_SET,
        &json!({ "verification_baseline": value }),
    ))
}

fn verify_baseline_show(
    verifier: &str,
    path: Option<PathBuf>,
    repository: Option<String>,
    revision: Option<i64>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    require_token(verifier, "verifier")?;
    if revision.is_some_and(|value| value <= 0) {
        return Err(
            OlorError::usage("baseline revision must be a positive integer")
                .with_detail("field", json!("revision")),
        );
    }
    let asserted = repository.as_deref().map(parse_repository_id).transpose()?;
    let target = resolve_path(path)?;
    validate_optional_path(&target)?;
    let loaded = LoadedConfig::load(&target)?.ok_or_else(|| {
        OlorError::usage("verify baseline show requires .olorin/config.toml")
            .with_detail("field", json!("path"))
            .with_detail("reason", json!("config_required"))
    })?;
    let verifier_config = configured_verifier(&loaded, verifier)?.clone();
    let definition_sha256 = config::verifier_definition_sha256(verifier, &verifier_config);
    let input_scope_digest = config::verifier_input_scope_digest(&verifier_config);
    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let database = status::open_read_only_current(&db_path)?;
    let (repository_id, _worktree_id, _git) =
        verify_repository_context(&database, &target, asserted)?;
    let key = crate::models::VerificationBaselineKey {
        repository_id,
        verifier_key: verifier.to_owned(),
        definition_sha256,
        input_scope_digest,
    };
    let record = match revision {
        Some(revision) => database.verification_baseline_at(&key, revision)?,
        None => database.latest_verification_baseline(&key)?,
    }
    .ok_or_else(|| {
        OlorError::not_found("verification baseline", verifier)
            .with_detail("reason", json!("baseline_not_found"))
            .with_detail("verifier_key", json!(verifier))
    })?;
    Ok(emit_success(
        COMMAND_VERIFY_BASELINE_SHOW,
        &json!({ "verification_baseline": record }),
    ))
}

#[allow(clippy::too_many_arguments)]
fn verify_waiver_add(
    verifier: &str,
    task: &str,
    stage: Option<&str>,
    identity: Option<&str>,
    scope: &str,
    reason: &str,
    expires_at: Option<&str>,
    permanent: bool,
    path: Option<PathBuf>,
    repository: Option<String>,
    idempotency_key: &str,
    actor: String,
    session: Option<String>,
    harness: Option<String>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    require_token(verifier, "verifier")?;
    require_token(scope, "scope")?;
    if let Some(identity) = identity {
        require_token(identity, "identity")?;
    }
    let task_id = parse_task_id(task)?;
    let stage_id = stage.map(parse_stage_id).transpose()?;
    let reason = validate_reason(reason)?;
    let idempotency_key = parse_idempotency_key(idempotency_key)?;
    let actor = ActorMetadata::parse(actor, session, harness)?;
    let asserted = repository.as_deref().map(parse_repository_id).transpose()?;
    let target = resolve_path(path)?;
    validate_optional_path(&target)?;
    let loaded = LoadedConfig::load(&target)?.ok_or_else(|| {
        OlorError::usage("verify waiver add requires .olorin/config.toml")
            .with_detail("field", json!("path"))
            .with_detail("reason", json!("config_required"))
    })?;
    configured_verifier(&loaded, verifier)?;
    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let mut database = Database::open_read_write(&db_path)?;
    let (repository_id, _worktree_id, _git) =
        verify_repository_context(&database, &target, asserted)?;
    let snapshot = database.latest_task_policy_snapshot(task_id)?;
    let stage_key = match stage_id {
        Some(stage_id) => {
            let snapshot = snapshot.as_ref().ok_or_else(|| {
                OlorError::invalid_transition("the task has no policy snapshot")
                    .with_detail("reason", json!("policy_snapshot_missing"))
            })?;
            let mapping = snapshot
                .resolved_graph
                .get("stage_id_by_key")
                .and_then(serde_json::Value::as_object)
                .ok_or_else(|| OlorError::internal("policy snapshot has no stage_id_by_key map"))?;
            mapping
                .iter()
                .find_map(|(key, value)| {
                    (value.as_str() == Some(stage_id.to_string().as_str())).then(|| key.clone())
                })
                .ok_or_else(|| {
                    OlorError::not_found(StageId::ENTITY, stage_id)
                        .with_detail("reason", json!("unknown_stage"))
                        .with_detail("task_id", json!(task_id.to_string()))
                })?
                .into()
        }
        None => None,
    };
    let rule = loaded
        .config
        .waivers
        .allowed
        .iter()
        .find(|rule| {
            if rule.verifier != verifier {
                return false;
            }
            let stage_matches = match (&rule.stage, &stage_key) {
                (None, _) => true,
                (Some(expected), Some(actual)) => expected == actual,
                (Some(_), None) => false,
            };
            let scope_matches = rule.scope.as_deref().is_none_or(|value| value == scope);
            let diagnostic_matches = rule
                .diagnostic
                .as_deref()
                .is_none_or(|value| identity == Some(value));
            stage_matches && scope_matches && diagnostic_matches
        })
        .cloned()
        .ok_or_else(|| {
            OlorError::invalid_transition("no declaration rule allows this waiver")
                .with_detail("reason", json!("waiver_not_allowed"))
                .with_detail("verifier_key", json!(verifier))
                .with_detail("scope_key", json!(scope))
        })?;
    let now = Timestamp::now()?;
    let expires_at_ms = match (permanent, expires_at) {
        (true, Some(_)) => {
            return Err(
                OlorError::usage("--permanent and --expires-at are exclusive")
                    .with_detail("field", json!("expires_at")),
            );
        }
        (true, None) => {
            if rule.require_expiry || !rule.allow_permanent {
                return Err(OlorError::invalid_transition(
                    "the declaration rule does not allow a permanent waiver",
                )
                .with_detail("reason", json!("waiver_not_allowed"))
                .with_detail("verifier_key", json!(verifier)));
            }
            None
        }
        (false, Some(text)) => {
            let expiry = Timestamp::parse_rfc3339(text).map_err(|_| {
                OlorError::usage("--expires-at must be an RFC3339 timestamp")
                    .with_detail("field", json!("expires_at"))
            })?;
            if expiry <= now {
                return Err(OlorError::usage("--expires-at must be in the future")
                    .with_detail("field", json!("expires_at")));
            }
            if let Some(max_duration_ms) = rule.max_duration_ms {
                let duration = expiry.unix_millis().saturating_sub(now.unix_millis());
                if duration > i64::try_from(max_duration_ms).unwrap_or(i64::MAX) {
                    return Err(OlorError::invalid_transition(
                        "the waiver expiry exceeds the declared maximum duration",
                    )
                    .with_detail("reason", json!("waiver_not_allowed"))
                    .with_detail("max_duration_ms", json!(max_duration_ms)));
                }
            }
            Some(expiry)
        }
        (false, None) => {
            return Err(
                OlorError::usage("a waiver requires --expires-at or --permanent")
                    .with_detail("field", json!("expires_at")),
            );
        }
    };
    let result =
        database.grant_verification_waiver(&crate::models::GrantVerificationWaiverRequest {
            idempotency_key,
            actor,
            repository_id,
            task_id,
            stage_id,
            verifier_key: verifier.to_owned(),
            scope_key: scope.to_owned(),
            diagnostic_identity: identity.map(str::to_owned),
            config_rule_digest: config::waiver_rule_digest(&rule),
            reason,
            expires_at_ms,
        })?;
    let mut value = serde_json::to_value(&result.waiver).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(object) = &mut value {
        object.insert("replayed".to_owned(), json!(result.replayed));
    }
    Ok(emit_success(
        COMMAND_VERIFY_WAIVER_ADD,
        &json!({ "verification_waiver": value }),
    ))
}

#[allow(clippy::too_many_arguments)]
fn verify_waiver_revoke(
    waiver: &str,
    reason: &str,
    repository: Option<String>,
    idempotency_key: &str,
    actor: String,
    session: Option<String>,
    harness: Option<String>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    let waiver_id = parse_verification_waiver_id(waiver)?;
    let reason = validate_reason(reason)?;
    let idempotency_key = parse_idempotency_key(idempotency_key)?;
    let actor = ActorMetadata::parse(actor, session, harness)?;
    let asserted = repository.as_deref().map(parse_repository_id).transpose()?;
    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let mut database = Database::open_read_write(&db_path)?;
    if let Some(asserted) = asserted {
        let existing = database.read_snapshot(|database| {
            database.list_verification_waivers(&crate::models::ListVerificationWaiversFilter {
                limit: 200,
                ..crate::models::ListVerificationWaiversFilter::default()
            })
        })?;
        if existing
            .waivers
            .iter()
            .any(|item| item.id == waiver_id && item.repository_id != asserted)
        {
            return Err(OlorError::not_found("verification waiver", waiver_id)
                .with_detail("reason", json!("waiver_not_found")));
        }
    }
    let result =
        database.revoke_verification_waiver(&crate::models::RevokeVerificationWaiverRequest {
            idempotency_key,
            actor,
            waiver_id,
            reason,
        })?;
    let mut value = serde_json::to_value(&result.waiver).unwrap_or(serde_json::Value::Null);
    if let serde_json::Value::Object(object) = &mut value {
        object.insert("replayed".to_owned(), json!(result.replayed));
    }
    Ok(emit_success(
        COMMAND_VERIFY_WAIVER_REVOKE,
        &json!({ "verification_waiver": value }),
    ))
}

#[allow(clippy::too_many_arguments)]
fn verify_waiver_list(
    path: Option<PathBuf>,
    repository: Option<String>,
    verifier: Option<String>,
    stage: Option<String>,
    include_revoked: bool,
    limit: i64,
    cursor: Option<String>,
    db_path_override: Option<PathBuf>,
) -> Result<SuccessExit, OlorError> {
    let repository_scope = repository.as_deref().map(parse_repository_id).transpose()?;
    let stage_id = stage.as_deref().map(parse_stage_id).transpose()?;
    if let Some(verifier) = &verifier {
        require_token(verifier, "verifier")?;
    }
    crate::storage::validate_page_limit(limit)?;
    if let Some(value) = &cursor {
        crate::storage::decode_scoped_page_cursor(value, b'W', repository_scope, 24)?;
    }
    let db_path = resolve_db_path(db_path_override.as_deref())?;
    let database = status::open_read_only_current(&db_path)?;
    let target = resolve_path(path)?;
    let git = discovery::inspect(&target)?;
    let list = database.read_snapshot(|database| {
        let repository_id = match repository_scope {
            Some(id) => Some(id),
            None => status::resolve_registered_repository_id(database, &git)?,
        };
        database.list_verification_waivers(&crate::models::ListVerificationWaiversFilter {
            repository_id,
            stage_id,
            verifier_key: verifier,
            active_only: !include_revoked,
            limit,
            cursor,
            ..crate::models::ListVerificationWaiversFilter::default()
        })
    })?;
    Ok(emit_success(COMMAND_VERIFY_WAIVER_LIST, &list))
}

struct CommandAttribution {
    actor: Option<String>,
    session: Option<String>,
    harness: Option<String>,
    require_write_attribution: bool,
}

/// Refuse writes without complete, nonblank attribution before opening storage.
fn missing_attribution(attribution: &CommandAttribution) -> Option<OlorError> {
    if !attribution.require_write_attribution {
        return None;
    }
    [
        ("actor", "--actor", "OLOR_ACTOR", &attribution.actor),
        ("session", "--session", "OLOR_SESSION", &attribution.session),
        ("harness", "--harness", "OLOR_HARNESS", &attribution.harness),
    ]
    .into_iter()
    .find_map(|(field, flag, variable, value)| {
        value
            .as_deref()
            .filter(|value| !value.trim().is_empty())
            .is_none()
            .then(|| {
                OlorError::usage(format!("missing {field}: provide {flag} or {variable}"))
                    .with_next_action(
                        "provide-attribution",
                        format!("pass {flag} or set {variable} to a nonblank value"),
                    )
            })
    })
}

/// Owned copy of [`command_attribution`], so the parsed command can be moved
/// into [`dispatch`] while telemetry still records who acted.
fn owned_attribution(command: &Command) -> CommandAttribution {
    let (actor, session, harness, require_write_attribution) = command_attribution(command);
    let actor = if require_write_attribution {
        actor.map(str::to_owned)
    } else {
        actor.and_then(|value| validate_actor(value).ok())
    };
    CommandAttribution {
        actor,
        session: session.map(str::to_owned),
        harness: harness.map(str::to_owned),
        require_write_attribution,
    }
}

/// Exit status of a command that already emitted its success document.
///
/// The number is kept instead of an [`ExitCode`] because `ExitCode` cannot be
/// read back, and `olor gate` exits non-zero while still succeeding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SuccessExit(u8);

/// Stable `error.details.reason` token of a failure, never the message.
fn error_reason(error: &OlorError) -> Option<&str> {
    error
        .details()
        .get("reason")
        .and_then(serde_json::Value::as_str)
}

/// Advisory `(actor, session, harness)` and whether write attribution is required.
///
/// Read verbs carry none; `gate` carries optional `--actor` without requiring
/// `--session`/`--harness`; every write verb carries the required attribution
/// trio, resolved by clap from explicit flags or the corresponding environment.
fn command_attribution(command: &Command) -> (Option<&str>, Option<&str>, Option<&str>, bool) {
    match command {
        Command::Status { .. }
        | Command::Migrate { .. }
        | Command::Config { .. }
        | Command::Init { .. } => (None, None, None, false),
        Command::Gate { actor, .. } => (actor.as_deref(), None, None, false),
        Command::Repo { command } => match command {
            RepoCommand::Register {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            RepoCommand::List | RepoCommand::Show { .. } | RepoCommand::Inspect { .. } => {
                (None, None, None, false)
            }
        },
        Command::Verify { command } => match command {
            VerifyCommand::Import(args) => (
                Some(args.actor.as_str()),
                args.session.as_deref(),
                args.harness.as_deref(),
                true,
            ),
            VerifyCommand::Run(args) => (
                Some(args.actor.as_str()),
                args.session.as_deref(),
                args.harness.as_deref(),
                true,
            ),
            VerifyCommand::Assert(args) => (
                Some(args.actor.as_str()),
                args.session.as_deref(),
                args.harness.as_deref(),
                true,
            ),
            VerifyCommand::Baseline {
                command:
                    VerifyBaselineCommand::Set {
                        actor,
                        session,
                        harness,
                        ..
                    },
            }
            | VerifyCommand::Waiver {
                command:
                    VerifyWaiverCommand::Add {
                        actor,
                        session,
                        harness,
                        ..
                    }
                    | VerifyWaiverCommand::Revoke {
                        actor,
                        session,
                        harness,
                        ..
                    },
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            VerifyCommand::List { .. }
            | VerifyCommand::Show { .. }
            | VerifyCommand::Baseline {
                command: VerifyBaselineCommand::Show { .. },
            }
            | VerifyCommand::Waiver {
                command: VerifyWaiverCommand::List { .. },
            } => (None, None, None, false),
        },
        Command::Worktree { command } => match command {
            WorktreeCommand::Inspect { .. } => (None, None, None, false),
            WorktreeCommand::Bind {
                actor,
                session,
                harness,
                ..
            }
            | WorktreeCommand::Unbind {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
        },
        Command::Work { command } => match command {
            WorkCommand::Create {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            WorkCommand::List { .. } | WorkCommand::Show { .. } => (None, None, None, false),
        },
        Command::Task { command } => match command {
            TaskCommand::Create {
                actor,
                session,
                harness,
                ..
            }
            | TaskCommand::Defer {
                actor,
                session,
                harness,
                ..
            }
            | TaskCommand::Resume {
                actor,
                session,
                harness,
                ..
            }
            | TaskCommand::Complete {
                actor,
                session,
                harness,
                ..
            }
            | TaskCommand::Fail {
                actor,
                session,
                harness,
                ..
            }
            | TaskCommand::Cancel {
                actor,
                session,
                harness,
                ..
            }
            | TaskCommand::Policy {
                command:
                    TaskPolicyCommand::Refresh {
                        actor,
                        session,
                        harness,
                        ..
                    },
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            TaskCommand::Editors {
                command:
                    TaskEditorsCommand::Set {
                        actor,
                        session,
                        harness,
                        ..
                    },
            }
            | TaskCommand::Approver {
                command:
                    TaskApproverCommand::Set {
                        actor,
                        session,
                        harness,
                        ..
                    },
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            TaskCommand::Show { .. } | TaskCommand::List { .. } => (None, None, None, false),
        },
        Command::Stage { command } => match command {
            StageCommand::Show { .. } => (None, None, None, false),
            StageCommand::Add {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Edit {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Remove {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Approver {
                command:
                    StageApproverCommand::Set {
                        actor,
                        session,
                        harness,
                        ..
                    },
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            StageCommand::Depends {
                command:
                    StageDependsCommand::Add {
                        actor,
                        session,
                        harness,
                        ..
                    }
                    | StageDependsCommand::Remove {
                        actor,
                        session,
                        harness,
                        ..
                    },
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            StageCommand::Graph {
                command:
                    StageGraphCommand::Apply {
                        actor,
                        session,
                        harness,
                        ..
                    },
            }
            | StageCommand::Defer {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Resume {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            StageCommand::Assign {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Supersede {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Claim {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Renew {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Release {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Recover {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Transfer {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Submit {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Accept {
                actor,
                session,
                harness,
                ..
            }
            | StageCommand::Reject {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
        },
        Command::Finding { command } => match command {
            FindingCommand::Add {
                actor,
                session,
                harness,
                ..
            }
            | FindingCommand::Update {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            FindingCommand::List { .. } | FindingCommand::Show { .. } => (None, None, None, false),
        },
        Command::Evidence { command } => match command {
            EvidenceCommand::Add {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            EvidenceCommand::List { .. } => (None, None, None, false),
        },
        Command::Ref { command } => match command {
            RefCommand::Add {
                actor,
                session,
                harness,
                ..
            } => (
                Some(actor.as_str()),
                session.as_deref(),
                harness.as_deref(),
                true,
            ),
            RefCommand::List { .. } => (None, None, None, false),
        },
    }
}

fn command_id(command: &Command) -> &'static str {
    match command {
        Command::Status { .. } => COMMAND_STATUS,
        Command::Gate { .. } => COMMAND_GATE,
        Command::Config { command } => match command {
            ConfigCommand::Validate { .. } => COMMAND_CONFIG_VALIDATE,
            ConfigCommand::Effective { .. } => COMMAND_CONFIG_EFFECTIVE,
        },
        Command::Verify { command } => match command {
            VerifyCommand::Import(_) => COMMAND_VERIFY_IMPORT,
            VerifyCommand::Run(_) => COMMAND_VERIFY_RUN,
            VerifyCommand::Assert(_) => COMMAND_VERIFY_ASSERT,
            VerifyCommand::List { .. } => COMMAND_VERIFY_LIST,
            VerifyCommand::Show { .. } => COMMAND_VERIFY_SHOW,
            VerifyCommand::Baseline { command } => match command {
                VerifyBaselineCommand::Set { .. } => COMMAND_VERIFY_BASELINE_SET,
                VerifyBaselineCommand::Show { .. } => COMMAND_VERIFY_BASELINE_SHOW,
            },
            VerifyCommand::Waiver { command } => match command {
                VerifyWaiverCommand::Add { .. } => COMMAND_VERIFY_WAIVER_ADD,
                VerifyWaiverCommand::Revoke { .. } => COMMAND_VERIFY_WAIVER_REVOKE,
                VerifyWaiverCommand::List { .. } => COMMAND_VERIFY_WAIVER_LIST,
            },
        },
        Command::Init { plan, .. } => {
            if *plan {
                COMMAND_INIT_PLAN
            } else {
                COMMAND_INIT_APPLY
            }
        }
        Command::Migrate { .. } => COMMAND_MIGRATE,
        Command::Repo { command } => match command {
            RepoCommand::Register { .. } => COMMAND_REPO_REGISTER,
            RepoCommand::List => COMMAND_REPO_LIST,
            RepoCommand::Show { .. } => COMMAND_REPO_SHOW,
            RepoCommand::Inspect { .. } => COMMAND_REPO_INSPECT,
        },
        Command::Work { command } => match command {
            WorkCommand::Create { .. } => COMMAND_WORK_CREATE,
            WorkCommand::List { .. } => COMMAND_WORK_LIST,
            WorkCommand::Show { .. } => COMMAND_WORK_SHOW,
        },
        Command::Task { command } => match command {
            TaskCommand::Create { .. } => COMMAND_TASK_CREATE,
            TaskCommand::Policy {
                command: TaskPolicyCommand::Refresh { .. },
            } => COMMAND_TASK_POLICY_REFRESH,
            TaskCommand::Show { .. } => COMMAND_TASK_SHOW,
            TaskCommand::List { .. } => COMMAND_TASK_LIST,
            TaskCommand::Defer { .. } => COMMAND_TASK_DEFER,
            TaskCommand::Resume { .. } => COMMAND_TASK_RESUME,
            TaskCommand::Editors {
                command: TaskEditorsCommand::Set { .. },
            } => COMMAND_TASK_EDITORS_SET,
            TaskCommand::Approver {
                command: TaskApproverCommand::Set { .. },
            } => COMMAND_TASK_APPROVER_SET,
            TaskCommand::Complete { .. } => COMMAND_TASK_COMPLETE,
            TaskCommand::Fail { .. } => COMMAND_TASK_FAIL,
            TaskCommand::Cancel { .. } => COMMAND_TASK_CANCEL,
        },
        Command::Stage { command } => match command {
            StageCommand::Add { .. } => COMMAND_STAGE_ADD,
            StageCommand::Show { .. } => COMMAND_STAGE_SHOW,
            StageCommand::Graph { .. } => COMMAND_STAGE_GRAPH_APPLY,
            StageCommand::Defer { .. } => COMMAND_STAGE_DEFER,
            StageCommand::Resume { .. } => COMMAND_STAGE_RESUME,
            StageCommand::Edit { .. } => COMMAND_STAGE_EDIT,
            StageCommand::Approver {
                command: StageApproverCommand::Set { .. },
            } => COMMAND_STAGE_APPROVER_SET,
            StageCommand::Depends { command } => match command {
                StageDependsCommand::Add { .. } => COMMAND_STAGE_DEPENDS_ADD,
                StageDependsCommand::Remove { .. } => COMMAND_STAGE_DEPENDS_REMOVE,
            },
            StageCommand::Remove { .. } => COMMAND_STAGE_REMOVE,
            StageCommand::Assign { .. } => COMMAND_STAGE_ASSIGN,
            StageCommand::Supersede { .. } => COMMAND_STAGE_SUPERSEDE,
            StageCommand::Claim { .. } => COMMAND_STAGE_CLAIM,
            StageCommand::Renew { .. } => COMMAND_STAGE_RENEW,
            StageCommand::Release { .. } => COMMAND_STAGE_RELEASE,
            StageCommand::Recover { .. } => COMMAND_STAGE_RECOVER,
            StageCommand::Transfer { .. } => COMMAND_STAGE_TRANSFER,
            StageCommand::Submit { .. } => COMMAND_STAGE_SUBMIT,
            StageCommand::Accept { .. } => COMMAND_STAGE_ACCEPT,
            StageCommand::Reject { .. } => COMMAND_STAGE_REJECT,
        },
        Command::Worktree { command } => match command {
            WorktreeCommand::Inspect { .. } => COMMAND_WORKTREE_INSPECT,
            WorktreeCommand::Bind { .. } => COMMAND_WORKTREE_BIND,
            WorktreeCommand::Unbind { .. } => COMMAND_WORKTREE_UNBIND,
        },
        Command::Finding { command } => match command {
            FindingCommand::Add { .. } => COMMAND_FINDING_ADD,
            FindingCommand::Update { .. } => COMMAND_FINDING_UPDATE,
            FindingCommand::List { .. } => COMMAND_FINDING_LIST,
            FindingCommand::Show { .. } => COMMAND_FINDING_SHOW,
        },
        Command::Evidence { command } => match command {
            EvidenceCommand::Add { .. } => COMMAND_EVIDENCE_ADD,
            EvidenceCommand::List { .. } => COMMAND_EVIDENCE_LIST,
        },
        Command::Ref { command } => match command {
            RefCommand::Add { .. } => COMMAND_REF_ADD,
            RefCommand::List { .. } => COMMAND_REF_LIST,
        },
    }
}

#[derive(Debug, Serialize)]
struct InitPlanResult {
    observed: Vec<serde_json::Value>,
    proposals: Vec<serde_json::Value>,
    warnings: Vec<String>,
    source_files: Vec<String>,
    candidate_config: String,
    diff: String,
}

#[derive(Debug, Serialize)]
struct InitApplyResult {
    applied: bool,
    path: PathBuf,
    config_digest: String,
}

fn starter_config() -> String {
    "config_version = 1\n".to_owned()
}

fn plan_init(root: &Path) -> Result<InitPlanResult, OlorError> {
    let mut source_files = Vec::new();
    let mut observed = Vec::new();
    for (filename, kind) in [
        ("Cargo.toml", "cargo"),
        ("pyproject.toml", "python"),
        ("package.json", "node"),
        ("go.mod", "go"),
        ("Makefile", "make"),
    ] {
        let path = root.join(filename);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(OlorError::usage(format!("cannot read {filename}: {error}"))
                    .with_detail("path", json!(path)));
            }
        };
        let text = std::str::from_utf8(&bytes).map_err(|error| {
            OlorError::usage(format!("{filename} must be UTF-8: {error}"))
                .with_detail("path", json!(path))
        })?;
        let discoveries = match filename {
            "Cargo.toml" | "pyproject.toml" => {
                let value: toml::Value = toml::from_str(text).map_err(|error| {
                    OlorError::usage(format!("invalid {filename}: {error}"))
                        .with_detail("path", json!(path))
                })?;
                let mut found = Vec::new();
                if filename == "Cargo.toml" {
                    if let Some(name) = value
                        .get("package")
                        .and_then(|v| v.get("name"))
                        .and_then(toml::Value::as_str)
                    {
                        found.push(format!("package:{name}"));
                    }
                } else {
                    if let Some(name) = value
                        .get("project")
                        .and_then(|v| v.get("name"))
                        .and_then(toml::Value::as_str)
                        .or_else(|| {
                            value
                                .get("tool")
                                .and_then(|v| v.get("poetry"))
                                .and_then(|v| v.get("name"))
                                .and_then(toml::Value::as_str)
                        })
                    {
                        found.push(format!("project:{name}"));
                    }
                }
                found
            }
            "package.json" => {
                let value: serde_json::Value = serde_json::from_str(text).map_err(|error| {
                    OlorError::usage(format!("invalid package.json: {error}"))
                        .with_detail("path", json!(path))
                })?;
                let mut found = Vec::new();
                if let Some(name) = value.get("name").and_then(serde_json::Value::as_str) {
                    found.push(format!("package:{name}"));
                }
                if let Some(scripts) = value.get("scripts").and_then(serde_json::Value::as_object) {
                    found.extend(scripts.keys().map(|key| format!("script:{key}")));
                }
                found
            }
            "go.mod" => text
                .lines()
                .filter_map(|line| {
                    line.strip_prefix("module ")
                        .map(|value| format!("module:{}", value.trim()))
                })
                .take(1)
                .collect(),
            "Makefile" => text
                .lines()
                .filter_map(|line| {
                    let line = line.trim();
                    if line.starts_with('.') || line.starts_with('#') {
                        return None;
                    }
                    line.split_once(':')
                        .map(|(target, _)| target.trim().to_owned())
                        .filter(|target| !target.is_empty() && !target.contains(' '))
                })
                .collect(),
            _ => unreachable!("only the approved static project files are inspected"),
        };
        source_files.push(filename.to_owned());
        observed.push(json!({"source_file": filename, "kind": kind, "discoveries": discoveries}));
    }
    let candidate_config = starter_config();
    let candidate: config::ConfigFile = toml::from_str(&candidate_config).map_err(|error| {
        OlorError::internal(format!("invalid built-in configuration candidate: {error}"))
    })?;
    candidate.validate().map_err(|error| {
        OlorError::internal(format!("invalid built-in configuration candidate: {error}"))
    })?;
    let config_path = root.join(config::CONFIG_FILE_RELATIVE);
    let exists = config_path.exists();
    let mut warnings = vec![
        "No verifier command is inferred or executed; review before adding verifier policy."
            .to_owned(),
    ];
    let proposals = if exists {
        warnings.push(
            "An existing configuration was found; the plan proposes no replacement.".to_owned(),
        );
        Vec::new()
    } else {
        vec![
            json!({"path": config::CONFIG_FILE_RELATIVE, "action": "create", "rationale": "Add the minimal versioned Olorin declaration file."}),
        ]
    };
    let diff = if exists {
        "Existing configuration is preserved; no write is proposed.".to_owned()
    } else {
        format!(
            "--- /dev/null\n+++ b/{}\n@@ -0,0 +1,1 @@\n+{}",
            config::CONFIG_FILE_RELATIVE,
            candidate_config.trim_end()
        )
    };
    Ok(InitPlanResult {
        observed,
        proposals,
        warnings,
        source_files,
        candidate_config,
        diff,
    })
}

/// Run one command. `Ok` carries the exit status of an already-emitted success.
fn dispatch(cli: Cli) -> Result<SuccessExit, OlorError> {
    let Cli { db_path, command } = cli;

    match command {
        Command::Status { path, work, owner } => {
            let work_item_id = work.as_deref().map(parse_work_item_id).transpose()?;
            let owner = owner.map(|value| validate_actor(&value)).transpose()?;
            let db_path = resolve_db_path(db_path.as_deref())?;
            let target = resolve_path(path)?;
            let report = status::report_filtered(
                &db_path,
                &target,
                &crate::models::StatusWorkflowFilter {
                    work_item_id,
                    owner,
                },
            )?;
            Ok(emit_success(COMMAND_STATUS, &report))
        }
        Command::Gate {
            path,
            explain,
            actor,
        } => {
            let actor = actor.map(|value| validate_actor(&value)).transpose()?;
            let db_path = resolve_db_path(db_path.as_deref())?;
            let target = resolve_path(path)?;
            let decision = status::gate(&db_path, &target, explain, actor.as_deref())?;
            Ok(emit_gate(&decision))
        }
        Command::Verify { command } => match command {
            VerifyCommand::Import(args) => verify_import(args, db_path),
            VerifyCommand::Run(args) => verify_run(args, db_path),
            VerifyCommand::Assert(args) => verify_assert(args, db_path),
            VerifyCommand::List {
                path,
                repository,
                verifier,
                stage,
                attempt,
                limit,
                cursor,
            } => verify_list(
                path, repository, verifier, stage, attempt, limit, cursor, db_path,
            ),
            VerifyCommand::Show {
                run,
                path,
                repository,
            } => verify_show(&run, path, repository, db_path),
            VerifyCommand::Baseline { command } => match command {
                VerifyBaselineCommand::Set {
                    verifier,
                    run,
                    reason,
                    path,
                    repository,
                    idempotency_key,
                    actor,
                    session,
                    harness,
                } => verify_baseline_set(
                    &verifier,
                    &run,
                    &reason,
                    path,
                    repository,
                    &idempotency_key,
                    actor,
                    session,
                    harness,
                    db_path,
                ),
                VerifyBaselineCommand::Show {
                    verifier,
                    path,
                    repository,
                    revision,
                } => verify_baseline_show(&verifier, path, repository, revision, db_path),
            },
            VerifyCommand::Waiver { command } => match command {
                VerifyWaiverCommand::Add {
                    verifier,
                    task,
                    stage,
                    identity,
                    scope,
                    reason,
                    expires_at,
                    permanent,
                    path,
                    repository,
                    idempotency_key,
                    actor,
                    session,
                    harness,
                } => verify_waiver_add(
                    &verifier,
                    &task,
                    stage.as_deref(),
                    identity.as_deref(),
                    &scope,
                    &reason,
                    expires_at.as_deref(),
                    permanent,
                    path,
                    repository,
                    &idempotency_key,
                    actor,
                    session,
                    harness,
                    db_path,
                ),
                VerifyWaiverCommand::Revoke {
                    waiver,
                    reason,
                    path,
                    repository,
                    idempotency_key,
                    actor,
                    session,
                    harness,
                } => {
                    let _ = path;
                    verify_waiver_revoke(
                        &waiver,
                        &reason,
                        repository,
                        &idempotency_key,
                        actor,
                        session,
                        harness,
                        db_path,
                    )
                }
                VerifyWaiverCommand::List {
                    path,
                    repository,
                    verifier,
                    stage,
                    include_revoked,
                    limit,
                    cursor,
                } => verify_waiver_list(
                    path,
                    repository,
                    verifier,
                    stage,
                    include_revoked,
                    limit,
                    cursor,
                    db_path,
                ),
            },
        },
        Command::Migrate { path } => {
            if let Some(path) = path {
                validate_optional_path(&path)?;
            }
            let db_path = resolve_db_path(db_path.as_deref())?;
            let outcome = Database::migrate_only(&db_path)?;
            Ok(emit_success(COMMAND_MIGRATE, &outcome))
        }
        Command::Config { command } => match command {
            ConfigCommand::Validate { path } => {
                let target = resolve_path(path)?;
                validate_optional_path(&target)?;
                let result = LoadedConfig::load(&target)?
                    .map(|loaded| loaded.validate_result())
                    .unwrap_or_else(|| config::absent_validate_result(&target));
                Ok(emit_success(COMMAND_CONFIG_VALIDATE, &result))
            }
            ConfigCommand::Effective { path, template } => {
                let target = resolve_path(path)?;
                validate_optional_path(&target)?;
                let loaded = LoadedConfig::load(&target)?;
                if template.is_some() && loaded.is_none() {
                    return Err(OlorError::usage("--template requires .olorin/config.toml")
                        .with_detail("field", json!("template")));
                }
                let result = loaded
                    .map(|loaded| loaded.effective(template.as_deref()))
                    .transpose()?
                    .unwrap_or_else(config::absent_effective_result);
                Ok(emit_success(COMMAND_CONFIG_EFFECTIVE, &result))
            }
        },
        Command::Init {
            plan,
            apply,
            confirm,
            force,
            path,
        } => {
            if plan == apply {
                return Err(
                    OlorError::usage("exactly one of --plan or --apply is required")
                        .with_detail("field", json!("mode")),
                );
            }
            if apply && !confirm {
                return Err(OlorError::usage("--apply requires --confirm")
                    .with_detail("field", json!("confirm")));
            }
            let target = resolve_path(path)?;
            validate_optional_path(&target)?;
            if plan {
                let result = plan_init(&target)?;
                Ok(emit_success(COMMAND_INIT_PLAN, &result))
            } else {
                if !force && target.join(config::CONFIG_FILE_RELATIVE).exists() {
                    return Err(OlorError::conflict(
                        "configuration already exists; pass --force to replace it",
                    )
                    .with_detail("reason", json!("config_already_exists"))
                    .with_detail("path", json!(target.join(config::CONFIG_FILE_RELATIVE))));
                }
                let candidate = starter_config();
                let parsed: config::ConfigFile = toml::from_str(&candidate).map_err(|error| {
                    OlorError::internal(format!(
                        "invalid built-in configuration candidate: {error}"
                    ))
                })?;
                parsed.validate().map_err(|error| {
                    OlorError::internal(format!(
                        "invalid built-in configuration candidate: {error}"
                    ))
                })?;
                let config_path = target.join(config::CONFIG_FILE_RELATIVE);
                config::atomic_write_config(&config_path, candidate.as_bytes())?;
                let result = InitApplyResult {
                    applied: true,
                    path: config_path,
                    config_digest: config::sha256_hex(candidate.as_bytes()),
                };
                Ok(emit_success(COMMAND_INIT_APPLY, &result))
            }
        }
        Command::Repo { command } => match command {
            RepoCommand::Register {
                idempotency_key,
                path,
                actor,
                session,
                harness,
            } => {
                let target = resolve_path(path)?;

                // Physical validation before the database is opened: a path
                // that cannot be registered never creates storage.
                let context = discovery::inspect(&target)?;
                if !context.is_registrable() {
                    return Err(OlorError::usage(
                        "path is not inside a Git repository; only a worktree or a bare \
                         repository can be registered",
                    )
                    .with_detail("path", json!(context.input_path)));
                }

                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = RegisterRepositoryRequest {
                    idempotency_key,
                    actor,
                    context,
                };
                let outcome = database.register_repository(&request)?;
                Ok(emit_success(COMMAND_REPO_REGISTER, &outcome))
            }
            RepoCommand::List => {
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let repositories = database.list_repositories()?;
                Ok(emit_success(
                    COMMAND_REPO_LIST,
                    &RepositoryList { repositories },
                ))
            }
            RepoCommand::Show { repository } => {
                let repository = RepositoryId::parse(&repository).map_err(|error| {
                    OlorError::usage(format!("invalid repository id: {error}"))
                        .with_detail("id", json!(repository.as_str()))
                })?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let detail = database.describe_repository(repository)?;
                Ok(emit_success(COMMAND_REPO_SHOW, &detail))
            }
            RepoCommand::Inspect { path } => {
                let db_path = resolve_db_path(db_path.as_deref())?;
                let target = resolve_path(path)?;
                let inspection = status::inspect_repository(&db_path, &target)?;
                Ok(emit_success(COMMAND_REPO_INSPECT, &inspection))
            }
        },
        Command::Work { command } => match command {
            WorkCommand::Create {
                idempotency_key,
                actor,
                title,
                description,
                repository,
                session,
                harness,
            } => {
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let title = validate_title(&title)?;
                let description = validate_description(description.as_deref())?;
                let repository_ids = repository
                    .iter()
                    .map(|text| {
                        RepositoryId::parse(text).map_err(|error| {
                            OlorError::usage(format!("invalid --repository id: {error}"))
                                .with_detail("id", json!(text))
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = CreateWorkItemRequest {
                    idempotency_key,
                    actor,
                    title,
                    description,
                    repository_ids,
                };
                let outcome = database.create_work_item(&request)?;
                Ok(emit_success(COMMAND_WORK_CREATE, &outcome))
            }
            WorkCommand::List {
                repository,
                all_repositories,
                path,
                limit,
                cursor,
            } => {
                let prepared = prepare_scoped_list(
                    repository.as_deref(),
                    all_repositories,
                    path,
                    limit,
                    cursor.as_deref(),
                    b'w',
                    false,
                )?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let outcome = database.read_snapshot(|database| {
                    let repository_id = prepared.resolve_repository(database)?;
                    let (work_items, next_cursor, has_more) =
                        database.list_work_items_page(repository_id, limit, cursor.as_deref())?;
                    Ok(WorkItemList {
                        scope: ListScope::from_repository(repository_id),
                        repository_id,
                        work_items,
                        next_cursor,
                        has_more,
                        limit,
                    })
                })?;
                Ok(emit_success(COMMAND_WORK_LIST, &outcome))
            }
            WorkCommand::Show { work_item } => {
                let work_item = WorkItemId::parse(&work_item).map_err(|error| {
                    OlorError::usage(format!("invalid work item id: {error}"))
                        .with_detail("id", json!(work_item.as_str()))
                })?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let detail = database.describe_work_item(work_item)?;
                Ok(emit_success(COMMAND_WORK_SHOW, &detail))
            }
        },
        Command::Task { command } => match command {
            TaskCommand::Create {
                idempotency_key,
                actor,
                work,
                title,
                description,
                session,
                harness,
                simple,
                claim,
                lease_ms,
                approver,
                template,
                path,
                graph_file,
                graph_json,
            } => {
                // `--claim` needs the one stage `--simple` creates, and a lease
                // only exists once there is a claim to bound. Both are refused
                // before the database is opened.
                if claim && !simple {
                    return Err(OlorError::usage("--claim requires --simple")
                        .with_detail("field", json!("claim")));
                }
                if lease_ms.is_some() && !claim {
                    return Err(OlorError::usage("--lease-ms requires --claim")
                        .with_detail("field", json!("lease_ms")));
                }
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let work_item_id = WorkItemId::parse(&work).map_err(|error| {
                    OlorError::usage(format!("invalid --work work item id: {error}"))
                        .with_detail("id", json!(work))
                })?;
                let title = validate_title(&title)?;
                let description = validate_description(description.as_deref())?;
                let lease_ms = parse_lease_ms(lease_ms)?;
                let approver = approver.map(|value| validate_actor(&value)).transpose()?;
                if claim && approver.is_some() {
                    return Err(
                        OlorError::usage("--approver cannot be combined with --claim")
                            .with_detail("field", json!("approver")),
                    );
                }
                let graph = match (graph_file, graph_json) {
                    (Some(path), None) => Some(parse_json_payload(&path, "graph")?),
                    (None, Some(text)) => Some(parse_json_text(&text, "graph")?),
                    (None, None) => None,
                    (Some(_), Some(_)) => unreachable!("clap enforces graph source exclusivity"),
                };

                if let Some(graph) = &graph {
                    crate::storage::validate_stage_graph_spec(graph)?;
                }
                let target = resolve_path(path)?;
                validate_optional_path(&target)?;
                let loaded = LoadedConfig::load(&target)?;
                if template.is_some() && loaded.is_none() {
                    return Err(OlorError::usage("--template requires .olorin/config.toml")
                        .with_detail("field", json!("template")));
                }
                let selected_template = template.as_deref().or_else(|| {
                    loaded
                        .as_ref()
                        .and_then(|loaded| loaded.config.workflow.default.as_deref())
                });
                let policy_graph = loaded
                    .as_ref()
                    .map(|loaded| {
                        loaded.task_policy_capture(
                            selected_template,
                            std::collections::BTreeMap::new(),
                        )
                    })
                    .transpose()?
                    .flatten();
                if policy_graph.is_some() && (simple || claim || graph.is_some()) {
                    return Err(OlorError::usage("a selected workflow cannot be combined with --simple, --claim, --lease-ms, or a supplied graph")
                        .with_detail("field", json!("template")));
                }
                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                // Pins are resolved only after storage is open, but the
                // config/template validation above still happens first.
                let policy_graph = match (loaded.as_ref(), policy_graph) {
                    (Some(loaded), Some((workflow_graph, _))) => {
                        let pins = resolve_pinned_baselines(
                            &database,
                            &target,
                            loaded,
                            selected_template,
                        )?;
                        let (_, capture) = loaded
                            .task_policy_capture(selected_template, pins)?
                            .expect("template is still selected");
                        Some((workflow_graph, capture))
                    }
                    (_, other) => other,
                };
                // Both shortcuts keep the plain `task.create` receipt and
                // return the same outcome type, so the envelope is identical.
                let outcome = if let Some((workflow_graph, capture)) = policy_graph {
                    database.create_graph_task(&CreateGraphTaskRequest {
                        idempotency_key,
                        actor,
                        work_item_id,
                        title,
                        description,
                        default_approver: approver,
                        policy_snapshot: Some(capture),
                        graph: workflow_graph,
                    })?
                } else if let Some(graph) = graph {
                    database.create_graph_task(&CreateGraphTaskRequest {
                        idempotency_key,
                        actor,
                        work_item_id,
                        title,
                        description,
                        default_approver: approver,
                        policy_snapshot: None,
                        graph,
                    })?
                } else if claim {
                    database.create_simple_claimed_task(&CreateSimpleClaimedTaskRequest {
                        idempotency_key,
                        actor,
                        work_item_id,
                        title,
                        description,
                        lease_ms,
                    })?
                } else {
                    database.create_task(&CreateTaskRequest {
                        idempotency_key,
                        actor,
                        work_item_id,
                        title,
                        description,
                        simple,
                        default_approver: approver,
                        policy_snapshot: None,
                    })?
                };
                Ok(emit_success(COMMAND_TASK_CREATE, &outcome))
            }
            TaskCommand::Policy {
                command:
                    TaskPolicyCommand::Refresh {
                        task,
                        expected_version,
                        reason,
                        template,
                        path,
                        idempotency_key,
                        actor,
                        session,
                        harness,
                    },
            } => {
                let task_id = parse_task_id(&task)?;
                let expected_version = parse_expected_version(expected_version)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let reason = validate_reason(&reason)?;
                let target = resolve_path(path)?;
                validate_optional_path(&target)?;
                let loaded = LoadedConfig::load(&target)?.ok_or_else(|| {
                    OlorError::usage("task policy refresh requires .olorin/config.toml")
                        .with_detail("field", json!("path"))
                })?;
                let _capture = loaded
                    .task_policy_capture(template.as_deref(), std::collections::BTreeMap::new())?
                    .ok_or_else(|| {
                        OlorError::usage(
                            "task policy refresh requires --template or workflow.default",
                        )
                        .with_detail("field", json!("template"))
                    })?
                    .1;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let pins =
                    resolve_pinned_baselines(&database, &target, &loaded, template.as_deref())?;
                let capture = loaded
                    .task_policy_capture(template.as_deref(), pins)?
                    .expect("template was validated above")
                    .1;
                let request = TaskPolicyRefreshRequest {
                    idempotency_key,
                    actor,
                    task_id,
                    expected_version,
                    reason,
                    policy_snapshot: capture,
                };
                let outcome = database.refresh_task_policy(&request)?;
                Ok(emit_success(COMMAND_TASK_POLICY_REFRESH, &outcome))
            }
            TaskCommand::List {
                work,
                repository,
                all_repositories,
                path,
                status: status_filter,
                owner,
                deferred_only,
                limit,
                cursor,
            } => {
                let work_item_id = work.as_deref().map(parse_work_item_id).transpose()?;
                let owner = owner.map(|value| validate_actor(&value)).transpose()?;
                let prepared = prepare_scoped_list(
                    repository.as_deref(),
                    all_repositories,
                    path,
                    limit,
                    cursor.as_deref(),
                    b't',
                    work_item_id.is_some(),
                )?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let now = Timestamp::now()?;
                let outcome = database.read_snapshot(|database| {
                    let repository_id = prepared.resolve_repository(database)?;
                    let filter = ListTasksFilter {
                        work_item_id,
                        repository_id,
                        status: status_filter.filter(),
                        owner,
                        deferred_only,
                        limit,
                        cursor,
                    };
                    database.list_tasks(&filter, now)
                })?;
                Ok(emit_success(COMMAND_TASK_LIST, &outcome))
            }
            TaskCommand::Show { task } => {
                let task = TaskId::parse(&task).map_err(|error| {
                    OlorError::usage(format!("invalid task id: {error}"))
                        .with_detail("id", json!(task))
                })?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let detail = database.describe_task(task)?;
                Ok(emit_success(COMMAND_TASK_SHOW, &detail))
            }
            TaskCommand::Editors {
                command:
                    TaskEditorsCommand::Set {
                        task,
                        expected_version,
                        add,
                        remove,
                        idempotency_key,
                        actor,
                        session,
                        harness,
                    },
            } => {
                let task_id = TaskId::parse(&task).map_err(|error| {
                    OlorError::usage(format!("invalid task id: {error}"))
                        .with_detail("id", json!(task))
                })?;
                let expected_version = parse_expected_version(expected_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                for candidate in &add {
                    validate_actor(candidate)?;
                }
                for candidate in &remove {
                    validate_actor(candidate)?;
                }

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = SetTaskEditorsRequest {
                    idempotency_key,
                    actor,
                    task_id,
                    add,
                    remove,
                    expected_version,
                };
                let outcome = database.set_task_editors(&request)?;
                Ok(emit_success(COMMAND_TASK_EDITORS_SET, &outcome))
            }
            TaskCommand::Approver {
                command:
                    TaskApproverCommand::Set {
                        task,
                        expected_version,
                        approver,
                        clear_approver,
                        idempotency_key,
                        actor,
                        session,
                        harness,
                    },
            } => {
                let task_id = TaskId::parse(&task).map_err(|error| {
                    OlorError::usage(format!("invalid task id: {error}"))
                        .with_detail("id", json!(task))
                })?;
                let expected_version = parse_expected_version(expected_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                // The verb sets an approver; silence is not a request.
                let approver = match (approver, clear_approver) {
                    (Some(value), false) => Some(validate_actor(&value)?),
                    (None, true) => None,
                    (None, false) => {
                        return Err(OlorError::usage(
                            "one of --approver ACTOR or --clear-approver is required",
                        ));
                    }
                    (Some(_), true) => {
                        return Err(OlorError::usage(
                            "--approver and --clear-approver are mutually exclusive",
                        ));
                    }
                };

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = SetTaskApproverRequest {
                    idempotency_key,
                    actor,
                    task_id,
                    approver,
                    expected_version,
                };
                let outcome = database.set_task_approver(&request)?;
                Ok(emit_success(COMMAND_TASK_APPROVER_SET, &outcome))
            }
            TaskCommand::Defer {
                task,
                reason,
                snooze_ms,
                until,
                expected_version,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let task_id = parse_task_id(&task)?;
                let expected_version = parse_expected_version(expected_version)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let reason = validate_reason(&reason)?;
                let snooze_ms = snooze_ms.map(SnoozeDuration::from_millis).transpose()?;
                let until_ms = until.as_deref().map(Timestamp::parse_rfc3339).transpose()?;
                if snooze_ms.is_some() && until_ms.is_some() {
                    return Err(OlorError::usage(
                        "--snooze-ms and --until are mutually exclusive",
                    ));
                }
                if snooze_ms.is_none() && until_ms.is_none() {
                    return Err(
                        OlorError::usage("task defer requires --until or --snooze-ms")
                            .with_detail("field", json!("until")),
                    );
                }
                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let outcome = database.defer_task(&DeferTaskRequest {
                    idempotency_key,
                    actor,
                    task_id,
                    reason,
                    until_ms,
                    snooze_ms,
                    expected_version,
                })?;
                Ok(emit_success(COMMAND_TASK_DEFER, &outcome))
            }
            TaskCommand::Resume {
                task,
                expected_version,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let task_id = parse_task_id(&task)?;
                let expected_version = parse_expected_version(expected_version)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let outcome = database.resume_task(&ResumeTaskRequest {
                    idempotency_key,
                    actor,
                    task_id,
                    expected_version,
                })?;
                Ok(emit_success(COMMAND_TASK_RESUME, &outcome))
            }
            TaskCommand::Complete {
                task,
                expected_version,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => close_task(
                TaskClosureOutcomeKind::Completed,
                CloseTaskArgs {
                    task,
                    expected_version,
                    reason,
                    idempotency_key,
                    actor,
                    session,
                    harness,
                    db_path,
                },
            ),
            TaskCommand::Fail {
                task,
                expected_version,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => close_task(
                TaskClosureOutcomeKind::Failed,
                CloseTaskArgs {
                    task,
                    expected_version,
                    reason: Some(reason),
                    idempotency_key,
                    actor,
                    session,
                    harness,
                    db_path,
                },
            ),
            TaskCommand::Cancel {
                task,
                expected_version,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => close_task(
                TaskClosureOutcomeKind::Cancelled,
                CloseTaskArgs {
                    task,
                    expected_version,
                    reason: Some(reason),
                    idempotency_key,
                    actor,
                    session,
                    harness,
                    db_path,
                },
            ),
        },
        Command::Stage { command } => match command {
            StageCommand::Graph {
                command:
                    StageGraphCommand::Apply {
                        task,
                        expected_task_version,
                        file,
                        json: graph_json,
                        idempotency_key,
                        actor,
                        session,
                        harness,
                    },
            } => {
                let task_id = parse_task_id(&task)?;
                let expected_task_version = parse_expected_version(expected_task_version)?;
                let graph: StageGraphSpec = match (file, graph_json) {
                    (Some(path), None) => parse_json_payload(&path, "graph")?,
                    (None, Some(text)) => parse_json_text(&text, "graph")?,
                    _ => {
                        return Err(OlorError::usage(
                            "exactly one of --file or --json is required",
                        )
                        .with_detail("field", json!("graph")));
                    }
                };
                crate::storage::validate_stage_graph_spec(&graph)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let outcome = database.apply_stage_graph(&ApplyStageGraphRequest {
                    idempotency_key,
                    actor,
                    task_id,
                    expected_task_version,
                    graph,
                })?;
                Ok(emit_success(COMMAND_STAGE_GRAPH_APPLY, &outcome))
            }
            StageCommand::Defer {
                stage,
                reason,
                snooze_ms,
                until,
                expected_stage_version,
                claim_id,
                generation,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                if claim_id.is_some() != generation.is_some() {
                    return Err(OlorError::usage(
                        "--claim-id and --generation must be provided together",
                    ));
                }
                let claim_id = claim_id.as_deref().map(parse_claim_id).transpose()?;
                let generation = generation.map(parse_generation).transpose()?;
                let reason = validate_reason(&reason)?;
                let snooze_ms = snooze_ms.map(SnoozeDuration::from_millis).transpose()?;
                let until_ms = until.as_deref().map(Timestamp::parse_rfc3339).transpose()?;
                if snooze_ms.is_some() && until_ms.is_some() {
                    return Err(OlorError::usage(
                        "--snooze-ms and --until are mutually exclusive",
                    ));
                }
                if snooze_ms.is_none() && until_ms.is_none() {
                    return Err(
                        OlorError::usage("stage defer requires --until or --snooze-ms")
                            .with_detail("field", json!("until")),
                    );
                }
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let outcome = database.defer_stage(&DeferStageRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    reason,
                    until_ms,
                    snooze_ms,
                    expected_stage_version,
                    claim_id,
                    generation,
                })?;
                Ok(emit_success(COMMAND_STAGE_DEFER, &outcome))
            }
            StageCommand::Resume {
                stage,
                expected_stage_version,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let outcome = database.resume_stage(&ResumeStageRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    expected_stage_version,
                })?;
                Ok(emit_success(COMMAND_STAGE_RESUME, &outcome))
            }
            StageCommand::Add {
                task,
                title,
                description,
                required,
                optional,
                expected_task_version,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let task_id = parse_task_id(&task)?;
                let required = match resolve_required_flag(required, optional)? {
                    Some(value) => value,
                    None => {
                        return Err(OlorError::usage(
                            "one of --required or --optional is required on `stage add`",
                        ));
                    }
                };
                let expected_task_version = parse_expected_version(expected_task_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let title = validate_title(&title)?;
                let description = validate_description(description.as_deref())?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = AddStageRequest {
                    idempotency_key,
                    actor,
                    task_id,
                    title,
                    description,
                    required,
                    expected_task_version,
                };
                let outcome = database.add_stage(&request)?;
                Ok(emit_success(COMMAND_STAGE_ADD, &outcome))
            }
            StageCommand::Show { stage } => {
                let stage = StageId::parse(&stage).map_err(|error| {
                    OlorError::usage(format!("invalid stage id: {error}"))
                        .with_detail("id", json!(stage))
                })?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let detail = database.describe_stage(stage)?;
                Ok(emit_success(COMMAND_STAGE_SHOW, &detail))
            }
            StageCommand::Edit {
                stage,
                expected_stage_version,
                title,
                description,
                clear_description,
                required,
                optional,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let required = resolve_required_flag(required, optional)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                if description.is_some() && clear_description {
                    return Err(OlorError::usage(
                        "--description and --clear-description are mutually exclusive",
                    )
                    .with_detail("field", json!("description")));
                }
                let title = title.as_deref().map(validate_title).transpose()?;
                let description = description
                    .as_deref()
                    .map(|text| validate_description(Some(text)))
                    .transpose()?
                    .flatten();

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = EditStageRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    title,
                    description,
                    clear_description,
                    required,
                    expected_stage_version,
                };
                let outcome = database.edit_stage(&request)?;
                Ok(emit_success(COMMAND_STAGE_EDIT, &outcome))
            }
            StageCommand::Approver {
                command:
                    StageApproverCommand::Set {
                        stage,
                        expected_stage_version,
                        approver,
                        clear_approver,
                        idempotency_key,
                        actor,
                        session,
                        harness,
                    },
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                // The verb sets an approver; silence is not a request.
                let approver = match (approver, clear_approver) {
                    (Some(value), false) => Some(validate_actor(&value)?),
                    (None, true) => None,
                    (None, false) => {
                        return Err(OlorError::usage(
                            "one of --approver ACTOR or --clear-approver is required",
                        ));
                    }
                    (Some(_), true) => {
                        return Err(OlorError::usage(
                            "--approver and --clear-approver are mutually exclusive",
                        ));
                    }
                };

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = StageApproverRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    approver,
                    expected_stage_version,
                };
                let outcome = database.set_stage_approver(&request)?;
                Ok(emit_success(COMMAND_STAGE_APPROVER_SET, &outcome))
            }
            StageCommand::Depends { command } => match command {
                StageDependsCommand::Add {
                    stage,
                    on,
                    expected_task_version,
                    idempotency_key,
                    actor,
                    session,
                    harness,
                } => {
                    let (
                        stage_id,
                        depends_on_stage_id,
                        expected_task_version,
                        idempotency_key,
                        actor,
                    ) = parse_edge_mutation(
                        &stage,
                        &on,
                        expected_task_version,
                        idempotency_key,
                        actor,
                        session,
                        harness,
                    )?;
                    let db_path = resolve_db_path(db_path.as_deref())?;
                    let mut database = Database::open_read_write(&db_path)?;
                    let request = AddStageDependencyRequest {
                        idempotency_key,
                        actor,
                        stage_id,
                        depends_on_stage_id,
                        expected_task_version,
                    };
                    let outcome = database.add_stage_dependency(&request)?;
                    Ok(emit_success(COMMAND_STAGE_DEPENDS_ADD, &outcome))
                }
                StageDependsCommand::Remove {
                    stage,
                    on,
                    expected_task_version,
                    idempotency_key,
                    actor,
                    session,
                    harness,
                } => {
                    let (
                        stage_id,
                        depends_on_stage_id,
                        expected_task_version,
                        idempotency_key,
                        actor,
                    ) = parse_edge_mutation(
                        &stage,
                        &on,
                        expected_task_version,
                        idempotency_key,
                        actor,
                        session,
                        harness,
                    )?;
                    let db_path = resolve_db_path(db_path.as_deref())?;
                    let mut database = Database::open_read_write(&db_path)?;
                    let request = RemoveStageDependencyRequest {
                        idempotency_key,
                        actor,
                        stage_id,
                        depends_on_stage_id,
                        expected_task_version,
                    };
                    let outcome = database.remove_stage_dependency(&request)?;
                    Ok(emit_success(COMMAND_STAGE_DEPENDS_REMOVE, &outcome))
                }
            },
            StageCommand::Remove {
                stage,
                expected_task_version,
                expected_stage_version,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let expected_task_version = parse_expected_version(expected_task_version)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = RemoveStageRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    expected_task_version,
                    expected_stage_version,
                };
                let outcome = database.remove_stage(&request)?;
                Ok(emit_success(COMMAND_STAGE_REMOVE, &outcome))
            }
            StageCommand::Assign {
                stage,
                expected_stage_version,
                assignee,
                clear_assignee,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let expected_stage_version = parse_stage_version(expected_stage_version)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                // The verb assigns or clears; silence is not a request.
                let assignee = match (assignee, clear_assignee) {
                    (Some(value), false) => Some(validate_actor(&value)?),
                    (None, true) => None,
                    (None, false) => {
                        return Err(OlorError::usage(
                            "one of --assignee ACTOR or --clear-assignee is required",
                        ));
                    }
                    (Some(_), true) => {
                        return Err(OlorError::usage(
                            "--assignee and --clear-assignee are mutually exclusive",
                        ));
                    }
                };

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = AssignStageRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    assignee,
                    expected_stage_version,
                };
                let outcome = database.assign_stage(&request)?;
                Ok(emit_success(COMMAND_STAGE_ASSIGN, &outcome))
            }
            StageCommand::Supersede {
                stage,
                title,
                description,
                required,
                optional,
                expected_task_version,
                expected_stage_version,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let required = match resolve_required_flag(required, optional)? {
                    Some(value) => value,
                    None => {
                        return Err(OlorError::usage(
                            "one of --required or --optional is required on `stage supersede`",
                        ));
                    }
                };
                let expected_task_version = parse_expected_version(expected_task_version)?;
                let expected_stage_version = parse_stage_version(expected_stage_version)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let title = validate_title(&title)?;
                let description = validate_description(description.as_deref())?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = SupersedeStageRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    title,
                    description,
                    required,
                    expected_task_version,
                    expected_stage_version,
                };
                let outcome = database.supersede_stage(&request)?;
                Ok(emit_success(COMMAND_STAGE_SUPERSEDE, &outcome))
            }
            StageCommand::Claim {
                stage,
                lease_ms,
                idempotency_key,
                actor,
                session,
                harness,
                resume_blocked,
                resume_deferred,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let lease_ms = parse_lease_ms(lease_ms)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = ClaimStageRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    lease_ms,
                    resume_blocked,
                    resume_deferred,
                };
                let outcome = database.claim_stage(&request)?;
                Ok(emit_success(COMMAND_STAGE_CLAIM, &outcome))
            }
            StageCommand::Renew {
                stage,
                claim_id,
                generation,
                lease_ms,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let (stage_id, claim_id, generation) =
                    parse_claim_fence(&stage, &claim_id, generation)?;
                let lease_ms = parse_lease_ms(lease_ms)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = RenewClaimRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    claim_id,
                    generation,
                    lease_ms,
                };
                let outcome = database.renew_claim(&request)?;
                Ok(emit_success(COMMAND_STAGE_RENEW, &outcome))
            }
            StageCommand::Release {
                stage,
                claim_id,
                generation,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let (stage_id, claim_id, generation) =
                    parse_claim_fence(&stage, &claim_id, generation)?;
                let reason = validate_optional_reason(reason.as_deref())?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = ReleaseClaimRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    claim_id,
                    generation,
                    reason,
                };
                let outcome = database.release_claim(&request)?;
                Ok(emit_success(COMMAND_STAGE_RELEASE, &outcome))
            }
            StageCommand::Recover {
                stage,
                claim_id,
                generation,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let (stage_id, claim_id, generation) =
                    parse_claim_fence(&stage, &claim_id, generation)?;
                let reason = validate_optional_reason(reason.as_deref())?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = RecoverClaimRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    claim_id,
                    generation,
                    reason,
                };
                let outcome = database.recover_claim(&request)?;
                Ok(emit_success(COMMAND_STAGE_RECOVER, &outcome))
            }
            StageCommand::Transfer {
                stage,
                claim_id,
                generation,
                to,
                lease_ms,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let (stage_id, claim_id, generation) =
                    parse_claim_fence(&stage, &claim_id, generation)?;
                let to_actor = validate_actor(&to)?;
                let lease_ms = parse_lease_ms(lease_ms)?;
                let reason = validate_optional_reason(reason.as_deref())?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = TransferClaimRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    claim_id,
                    generation,
                    to_actor,
                    lease_ms,
                    reason,
                };
                let outcome = database.transfer_claim(&request)?;
                Ok(emit_success(COMMAND_STAGE_TRANSFER, &outcome))
            }
            StageCommand::Submit {
                stage,
                path,
                claim_id,
                generation,
                outcome,
                reason,
                no_evidence,
                blocker_class,
                unblock_action,
                self_accept,
                complete_task,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let (stage_id, claim_id, generation) =
                    parse_claim_fence(&stage, &claim_id, generation)?;
                let outcome = outcome.kind();
                if outcome != SubmitOutcomeKind::Blocked && blocker_class.is_some() {
                    return Err(OlorError::usage(
                        "--blocker-class is only valid for blocked submissions",
                    )
                    .with_detail("field", json!("blocker_class")));
                }
                if outcome != SubmitOutcomeKind::Blocked && unblock_action.is_some() {
                    return Err(OlorError::usage(
                        "--unblock-action is only valid for blocked submissions",
                    )
                    .with_detail("field", json!("unblock_action")));
                }
                let unblock_action = if outcome == SubmitOutcomeKind::Blocked {
                    match blocker_class {
                        Some(BlockerClassArg::Deprioritized) => {
                            return Err(OlorError::usage("deprioritization must use stage defer")
                                .with_detail("reason", json!("blocker_class_deprioritized"))
                                .with_next_action(
                                    "stage-defer",
                                    "olor stage defer <STAGE> --until <RFC3339> --expected-stage-version <N> --reason ...",
                                ));
                        }
                        Some(BlockerClassArg::Failed) => {
                            return Err(OlorError::usage("failure must use --outcome failed")
                                .with_detail("reason", json!("blocker_class_failed"))
                                .with_next_action(
                                    "stage-submit",
                                    "olor stage submit <STAGE> --outcome failed --reason ...",
                                ));
                        }
                        None => {
                            return Err(OlorError::usage(
                                "blocked submissions require --blocker-class",
                            )
                            .with_detail("field", json!("blocker_class")));
                        }
                        Some(BlockerClassArg::External) => {}
                    }
                    let action = unblock_action.as_deref().ok_or_else(|| {
                        OlorError::usage("blocked submissions require --unblock-action")
                            .with_detail("field", json!("unblock_action"))
                    })?;
                    let action = validate_unblock_action(action)?;
                    if reason.as_deref() == Some(action.as_str()) {
                        return Err(
                            OlorError::usage("--unblock-action must differ from --reason")
                                .with_detail("field", json!("unblock_action")),
                        );
                    }
                    Some(action)
                } else {
                    None
                };
                if no_evidence && outcome != SubmitOutcomeKind::Succeeded {
                    return Err(OlorError::usage(
                        "--no-evidence is only valid with --outcome succeeded",
                    )
                    .with_detail("field", json!("no_evidence")));
                }
                if no_evidence && reason.is_none() {
                    return Err(OlorError::usage("--no-evidence requires --reason")
                        .with_detail("field", json!("reason")));
                }
                // `failed`/`blocked` explain themselves; `succeeded` may speak.
                let reason = match outcome {
                    SubmitOutcomeKind::Failed | SubmitOutcomeKind::Blocked => {
                        Some(validate_reason(reason.as_deref().ok_or_else(|| {
                            OlorError::usage("reason is required for failed or blocked submissions")
                                .with_detail("field", json!("reason"))
                        })?)?)
                    }
                    SubmitOutcomeKind::Succeeded => validate_optional_reason(reason.as_deref())?,
                };
                // A task is completed by accepting the stage that finished it.
                if complete_task && !self_accept {
                    return Err(OlorError::usage("--complete-task requires --self-accept")
                        .with_detail("field", json!("complete_task")));
                }
                // Only an accepted attempt can complete a task, and only
                // `succeeded` carries a review state at all.
                if self_accept && outcome != SubmitOutcomeKind::Succeeded {
                    return Err(
                        OlorError::usage("--self-accept requires --outcome succeeded")
                            .with_detail("field", json!("self_accept")),
                    );
                }
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = SubmitAttemptRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    claim_id,
                    generation,
                    outcome,
                    reason,
                    blocker_class: blocker_class.map(BlockerClassArg::kind),
                    unblock_action,
                    self_accept,
                    complete_task,
                    no_evidence,
                };
                // A replay returns before any fingerprint work. `--no-evidence`
                // and non-successful submissions never enter the verifier branch.
                let gated = request.outcome == SubmitOutcomeKind::Succeeded && !request.no_evidence;
                if gated {
                    if let Some(replayed) = database.submit_attempt_replay(&request)? {
                        return Ok(emit_success(COMMAND_STAGE_SUBMIT, &replayed));
                    }
                    let verification = stage_verification_preflight(
                        &database,
                        stage_id,
                        None,
                        Some(claim_id),
                        Some(generation),
                        path,
                        Some(db_path.as_path()),
                    )?;
                    let outcome = match verification {
                        Some(verification) => {
                            database.submit_attempt_with_verification(&request, verification)?
                        }
                        None => database.submit_attempt(&request)?,
                    };
                    return Ok(emit_success(COMMAND_STAGE_SUBMIT, &outcome));
                }
                let outcome = database.submit_attempt(&request)?;
                Ok(emit_success(COMMAND_STAGE_SUBMIT, &outcome))
            }
            StageCommand::Accept {
                stage,
                path,
                attempt,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let attempt_id = parse_attempt_id(&attempt)?;
                let reason = validate_optional_reason(reason.as_deref())?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = AcceptAttemptRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    attempt_id,
                    reason,
                };
                if let Some(replayed) = database.accept_attempt_replay(&request)? {
                    return Ok(emit_success(COMMAND_STAGE_ACCEPT, &replayed));
                }
                // Preflight failures are passed through, not returned: accept
                // withholds them until approver authorization has passed.
                let verification = stage_verification_preflight(
                    &database,
                    stage_id,
                    Some(attempt_id),
                    None,
                    None,
                    path,
                    Some(db_path.as_path()),
                );
                let outcome = database.accept_attempt_with_verification(&request, verification)?;
                Ok(emit_success(COMMAND_STAGE_ACCEPT, &outcome))
            }
            StageCommand::Reject {
                stage,
                attempt,
                reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let attempt_id = parse_attempt_id(&attempt)?;
                let reason = validate_reason(&reason)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = RejectAttemptRequest {
                    idempotency_key,
                    actor,
                    stage_id,
                    attempt_id,
                    reason,
                };
                let outcome = database.reject_attempt(&request)?;
                Ok(emit_success(COMMAND_STAGE_REJECT, &outcome))
            }
        },
        Command::Worktree { command } => match command {
            WorktreeCommand::Inspect { path } => {
                // No storage is resolved and no database is opened here, even
                // when `--db-path` was supplied.
                let target = resolve_path(path)?;
                let context = discovery::inspect(&target)?;
                Ok(emit_success(COMMAND_WORKTREE_INSPECT, &context))
            }
            WorktreeCommand::Bind {
                worktree,
                work,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let worktree_id = parse_worktree_id(&worktree)?;
                let work_item_id = parse_work_item_id(&work)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = BindWorktreeRequest {
                    idempotency_key,
                    actor,
                    worktree_id,
                    work_item_id,
                };
                let outcome = database.bind_worktree(&request)?;
                Ok(emit_success(COMMAND_WORKTREE_BIND, &outcome))
            }
            WorktreeCommand::Unbind {
                worktree,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let worktree_id = parse_worktree_id(&worktree)?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = UnbindWorktreeRequest {
                    idempotency_key,
                    actor,
                    worktree_id,
                };
                let outcome = database.unbind_worktree(&request)?;
                Ok(emit_success(COMMAND_WORKTREE_UNBIND, &outcome))
            }
        },
        Command::Finding { command } => match command {
            FindingCommand::Add {
                repository,
                title,
                description,
                work,
                task,
                stage,
                attempt,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let repository_id = parse_repository_id(&repository)?;
                let title = validate_title(&title)?;
                let description = validate_description(description.as_deref())?;
                let origin = FindingOrigin {
                    work_item_id: work.as_deref().map(parse_work_item_id).transpose()?,
                    task_id: task.as_deref().map(parse_task_id).transpose()?,
                    stage_id: stage.as_deref().map(parse_stage_id).transpose()?,
                    attempt_id: attempt.as_deref().map(parse_attempt_id).transpose()?,
                };
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = AddFindingRequest {
                    idempotency_key,
                    actor,
                    repository_id,
                    title,
                    description,
                    origin,
                };
                let outcome = database.add_finding(&request)?;
                Ok(emit_success(COMMAND_FINDING_ADD, &outcome))
            }
            FindingCommand::Update {
                finding,
                expected_version,
                title,
                description,
                clear_description,
                disposition,
                reason,
                clear_reason,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let finding_id = parse_finding_id(&finding)?;
                let expected_version = parse_expected_version(expected_version)?;
                let title = title.as_deref().map(validate_title).transpose()?;
                let description = validate_description(description.as_deref())?;
                let disposition = disposition.map(FindingDispositionArg::disposition);
                let disposition_reason = validate_optional_reason(reason.as_deref())?;

                // Contradictory disposition/reason combinations fail pre-DB so
                // malformed updates never create or open storage.
                if matches!(
                    disposition,
                    Some(FindingDisposition::Dismissed | FindingDisposition::Deferred)
                ) && disposition_reason.is_none()
                {
                    return Err(OlorError::usage(
                        "the dismissed and deferred dispositions require --reason TEXT",
                    )
                    .with_detail("field", json!("reason")));
                }
                if disposition == Some(FindingDisposition::Open) && disposition_reason.is_some() {
                    return Err(OlorError::usage(
                        "an open finding cannot carry a disposition reason",
                    )
                    .with_detail("field", json!("reason")));
                }

                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = UpdateFindingRequest {
                    idempotency_key,
                    actor,
                    finding_id,
                    expected_version,
                    title,
                    description,
                    clear_description,
                    disposition,
                    disposition_reason,
                    clear_disposition_reason: clear_reason,
                };
                let outcome = database.update_finding(&request)?;
                Ok(emit_success(COMMAND_FINDING_UPDATE, &outcome))
            }
            FindingCommand::List {
                repository,
                all_repositories,
                path,
                disposition,
                unresolved_only,
                work,
                task,
                stage,
                limit,
                cursor,
            } => {
                let disposition = disposition.map(FindingDispositionArg::disposition);
                let work_item_id = work.as_deref().map(parse_work_item_id).transpose()?;
                let task_id = task.as_deref().map(parse_task_id).transpose()?;
                let stage_id = stage.as_deref().map(parse_stage_id).transpose()?;
                let prepared = prepare_scoped_list(
                    repository.as_deref(),
                    all_repositories,
                    path,
                    limit,
                    cursor.as_deref(),
                    b'f',
                    work_item_id.is_some() || task_id.is_some() || stage_id.is_some(),
                )?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let outcome = database.read_snapshot(|database| {
                    let repository_id = prepared.resolve_repository(database)?;
                    let filter = ListFindingsFilter {
                        repository_id,
                        disposition,
                        unresolved_only,
                        work_item_id,
                        task_id,
                        stage_id,
                        limit,
                        cursor,
                    };
                    let (findings, next_cursor, has_more) = database.list_findings_page(&filter)?;
                    Ok(FindingList {
                        scope: ListScope::from_repository(repository_id),
                        repository_id,
                        findings,
                        next_cursor,
                        has_more,
                        limit,
                    })
                })?;
                Ok(emit_success(COMMAND_FINDING_LIST, &outcome))
            }
            FindingCommand::Show { finding } => {
                let finding_id = parse_finding_id(&finding)?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let detail = database.describe_finding(finding_id)?;
                Ok(emit_success(COMMAND_FINDING_SHOW, &detail))
            }
        },
        Command::Evidence { command } => match command {
            EvidenceCommand::Add {
                attempt,
                finding,
                kind,
                batch_file,
                batch_json,
                reference,
                inline,
                description,
                source,
                artifact,
                sha256,
                media_type,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let target = resolve_evidence_target(attempt, finding)?;
                if let Some(payload) = batch_file
                    .as_ref()
                    .map(|path| parse_json_payload(path, "evidence"))
                    .transpose()?
                    .or(batch_json
                        .as_ref()
                        .map(|text| parse_json_text(text, "evidence"))
                        .transpose()?)
                {
                    let items: Vec<EvidenceItemSpec> = payload;
                    if items.is_empty() {
                        return Err(OlorError::usage("evidence batch must not be empty")
                            .with_detail("field", json!("evidence")));
                    }
                    validate_evidence_items(&items)?;
                    let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                    let actor = ActorMetadata::parse(actor, session, harness)?;
                    let db_path = resolve_db_path(db_path.as_deref())?;
                    let mut database = Database::open_read_write(&db_path)?;
                    let outcome = database.add_evidence_batch(&AddEvidenceBatchRequest {
                        idempotency_key,
                        actor,
                        target,
                        items,
                    })?;
                    return Ok(emit_success(COMMAND_EVIDENCE_ADD, &outcome));
                }
                let kind = validate_evidence_kind(kind.as_deref().ok_or_else(|| {
                    OlorError::usage(
                        "--kind is required unless --batch-file or --batch-json is provided",
                    )
                    .with_detail("field", json!("kind"))
                })?)?;
                let reference = reference
                    .as_deref()
                    .map(|text| validate_reference("reference", text))
                    .transpose()?;
                let inline_text = inline
                    .as_deref()
                    .map(validate_inline_evidence)
                    .transpose()?;
                let (artifact, sha256, media_type) = validate_evidence_artifact(
                    &kind,
                    artifact.as_deref(),
                    sha256.as_deref(),
                    media_type.as_deref(),
                )?;
                if reference.is_none() && inline_text.is_none() && artifact.is_none() {
                    return Err(OlorError::usage(
                        "at least one of --ref TEXT, --inline TEXT, or --artifact URI is required",
                    )
                    .with_detail("field", json!("evidence")));
                }
                let description = validate_description(description.as_deref())?;
                let source = source.as_deref().map(validate_source).transpose()?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = AddEvidenceRequest {
                    idempotency_key,
                    actor,
                    target,
                    kind,
                    reference,
                    inline_text,
                    description,
                    source,
                    artifact,
                    sha256,
                    media_type,
                };
                let outcome = database.add_evidence(&request)?;
                Ok(emit_success(COMMAND_EVIDENCE_ADD, &outcome))
            }
            EvidenceCommand::List {
                attempt,
                finding,
                limit,
                cursor,
            } => {
                let target = resolve_evidence_target(attempt, finding)?;
                validate_page_args(limit, cursor.as_deref(), b'e')?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let (evidence, next_cursor, has_more) =
                    database.list_evidence_page(target, limit, cursor.as_deref())?;
                Ok(emit_success(
                    COMMAND_EVIDENCE_LIST,
                    &EvidenceList {
                        target,
                        evidence,
                        next_cursor,
                        has_more,
                        limit,
                    },
                ))
            }
        },
        Command::Ref { command } => match command {
            RefCommand::Add {
                work,
                task,
                stage,
                attempt,
                finding,
                system,
                external_id,
                url,
                title,
                idempotency_key,
                actor,
                session,
                harness,
            } => {
                let target = resolve_external_ref_target(work, task, stage, attempt, finding)?;
                let system = validate_external_system(&system)?;
                let external_id = external_id
                    .as_deref()
                    .map(validate_external_id)
                    .transpose()?;
                let url = url
                    .as_deref()
                    .map(|text| validate_reference("url", text))
                    .transpose()?;
                if external_id.is_none() && url.is_none() {
                    return Err(OlorError::usage(
                        "at least one of --external-id ID or --url URL is required",
                    )
                    .with_detail("field", json!("reference")));
                }
                let title = title.as_deref().map(validate_title).transpose()?;
                let idempotency_key = parse_idempotency_key(&idempotency_key)?;
                let actor = ActorMetadata::parse(actor, session, harness)?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = AddExternalRefRequest {
                    idempotency_key,
                    actor,
                    target,
                    system,
                    external_id,
                    url,
                    title,
                };
                let outcome = database.add_external_ref(&request)?;
                Ok(emit_success(COMMAND_REF_ADD, &outcome))
            }
            RefCommand::List {
                work,
                task,
                stage,
                attempt,
                finding,
            } => {
                let target = resolve_external_ref_target(work, task, stage, attempt, finding)?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let external_refs = database.list_external_refs(target)?;
                Ok(emit_success(
                    COMMAND_REF_LIST,
                    &ExternalRefList {
                        target,
                        external_refs,
                    },
                ))
            }
        },
    }
}

fn parse_task_id(text: &str) -> Result<TaskId, OlorError> {
    TaskId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid task id: {error}")).with_detail("id", json!(text))
    })
}

fn parse_stage_id(text: &str) -> Result<StageId, OlorError> {
    StageId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid stage id: {error}")).with_detail("id", json!(text))
    })
}

fn parse_attempt_id(text: &str) -> Result<AttemptId, OlorError> {
    AttemptId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid --attempt id: {error}")).with_detail("id", json!(text))
    })
}

fn parse_repository_id(text: &str) -> Result<RepositoryId, OlorError> {
    RepositoryId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid --repository id: {error}")).with_detail("id", json!(text))
    })
}

fn parse_verification_run_id(text: &str) -> Result<VerificationRunId, OlorError> {
    VerificationRunId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid verification run id: {error}"))
            .with_detail("id", json!(text))
    })
}

fn parse_verification_waiver_id(text: &str) -> Result<VerificationWaiverId, OlorError> {
    VerificationWaiverId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid verification waiver id: {error}"))
            .with_detail("id", json!(text))
    })
}

fn parse_work_item_id(text: &str) -> Result<WorkItemId, OlorError> {
    WorkItemId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid work item id: {error}")).with_detail("id", json!(text))
    })
}

fn parse_worktree_id(text: &str) -> Result<WorktreeId, OlorError> {
    WorktreeId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid worktree id: {error}")).with_detail("id", json!(text))
    })
}

fn parse_finding_id(text: &str) -> Result<FindingId, OlorError> {
    FindingId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid finding id: {error}")).with_detail("id", json!(text))
    })
}

/// The `--attempt` / `--finding` target of the evidence verbs.
///
/// clap already rejects the pair together; a silent invocation is refused here
/// so `evidence` never guesses a target.
fn resolve_evidence_target(
    attempt: Option<String>,
    finding: Option<String>,
) -> Result<EvidenceTarget, OlorError> {
    match (attempt, finding) {
        (Some(attempt), None) => Ok(EvidenceTarget::Attempt {
            attempt_id: parse_attempt_id(&attempt)?,
        }),
        (None, Some(finding)) => Ok(EvidenceTarget::Finding {
            finding_id: parse_finding_id(&finding)?,
        }),
        (Some(_), Some(_)) => Err(OlorError::usage(
            "--attempt and --finding are mutually exclusive",
        )
        .with_detail("field", json!("target"))),
        (None, None) => Err(OlorError::usage(
            "one of --attempt ATTEMPT_ID or --finding FINDING_ID is required",
        )
        .with_detail("field", json!("target"))),
    }
}

/// The single target flag of the reference verbs.
///
/// Exactly one of `--work`, `--task`, `--stage`, `--attempt`, `--finding` must be
/// supplied: a reference attached to "something" is never a request.
fn resolve_external_ref_target(
    work: Option<String>,
    task: Option<String>,
    stage: Option<String>,
    attempt: Option<String>,
    finding: Option<String>,
) -> Result<ExternalRefTarget, OlorError> {
    let supplied = [
        work.is_some(),
        task.is_some(),
        stage.is_some(),
        attempt.is_some(),
        finding.is_some(),
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if supplied != 1 {
        return Err(OlorError::usage(
            "exactly one of --work, --task, --stage, --attempt or --finding is required",
        )
        .with_detail("field", json!("target")));
    }

    if let Some(work) = work {
        return Ok(ExternalRefTarget::WorkItem {
            work_item_id: parse_work_item_id(&work)?,
        });
    }
    if let Some(task) = task {
        return Ok(ExternalRefTarget::Task {
            task_id: parse_task_id(&task)?,
        });
    }
    if let Some(stage) = stage {
        return Ok(ExternalRefTarget::Stage {
            stage_id: parse_stage_id(&stage)?,
        });
    }
    if let Some(attempt) = attempt {
        return Ok(ExternalRefTarget::Attempt {
            attempt_id: parse_attempt_id(&attempt)?,
        });
    }
    match finding {
        Some(finding) => Ok(ExternalRefTarget::Finding {
            finding_id: parse_finding_id(&finding)?,
        }),
        None => Err(OlorError::usage(
            "exactly one of --work, --task, --stage, --attempt or --finding is required",
        )
        .with_detail("field", json!("target"))),
    }
}

/// A caller-supplied receipt key; the same text used by every write verb.
/// Validated listing-scope inputs ready for read-only database resolution.
enum PreparedListScope {
    Explicit(Option<RepositoryId>),
    FromGit(crate::models::PhysicalGitContext),
}

impl PreparedListScope {
    fn resolve_repository(&self, database: &Database) -> Result<Option<RepositoryId>, OlorError> {
        match self {
            Self::Explicit(repository_id) => Ok(*repository_id),
            Self::FromGit(git) => status::resolve_registered_repository_id(database, git),
        }
    }
}

/// Validate `--repository` / `--all-repositories` / `--limit` / `--cursor` and
/// perform physical Git discovery (only when needed) before opening storage.
/// Resolution order: `--repository`, then an explicit entity filter, then
/// `--all-repositories`, then the Git context of `--path`.
///
/// An entity filter (`--work`, `--task`, `--stage`) names exactly what the
/// caller wants, so the implicit repository scope must not narrow it: asking for
/// a work item of another repository from inside this one would otherwise answer
/// "no tasks", which is indistinguishable from "that work item is empty".
fn prepare_scoped_list(
    repository: Option<&str>,
    all_repositories: bool,
    path: Option<PathBuf>,
    limit: i64,
    cursor: Option<&str>,
    kind: u8,
    entity_filter: bool,
) -> Result<PreparedListScope, OlorError> {
    if all_repositories && repository.is_some() {
        return Err(
            OlorError::usage("--all-repositories cannot be combined with --repository")
                .with_detail("field", json!("all_repositories, repository")),
        );
    }
    let repository_id = repository.map(parse_repository_id).transpose()?;
    crate::storage::validate_page_limit(limit)?;
    if let Some(value) = cursor {
        if all_repositories || repository_id.is_some() {
            crate::storage::decode_scoped_page_cursor(value, kind, repository_id, 24)?;
        } else {
            crate::storage::parse_scoped_page_cursor(value, kind, 24)?;
        }
    }
    if all_repositories || repository_id.is_some() || entity_filter {
        Ok(PreparedListScope::Explicit(repository_id))
    } else {
        let target = resolve_path(path)?;
        Ok(PreparedListScope::FromGit(discovery::inspect(&target)?))
    }
}

/// Validate `--limit`/`--cursor` before any storage is opened.
///
/// A bad page argument is a caller mistake, so it must never be reported as a
/// missing or unreadable database: storage errors belong to a valid request.
fn validate_page_args(limit: i64, cursor: Option<&str>, kind: u8) -> Result<(), OlorError> {
    crate::storage::validate_page_limit(limit)?;
    if let Some(value) = cursor {
        crate::storage::decode_page_cursor(value, kind, 24)?;
    }
    Ok(())
}

/// Resolve the latest baseline revision per snapshot verifier for the
/// creating repository's Git context. Unregistered/non-Git targets pin none.
fn resolve_pinned_baselines(
    database: &Database,
    target: &Path,
    loaded: &LoadedConfig,
    template: Option<&str>,
) -> Result<std::collections::BTreeMap<String, i64>, OlorError> {
    let mut pins = std::collections::BTreeMap::new();
    let Ok(git) = crate::discovery::inspect(target) else {
        return Ok(pins);
    };
    let Some(repository_id) = crate::status::resolve_registered_repository_id(database, &git)?
    else {
        return Ok(pins);
    };
    for (verifier_key, definition_sha256, input_scope_digest) in
        loaded.verifier_pin_keys(template)?
    {
        let key = crate::models::VerificationBaselineKey {
            repository_id,
            verifier_key: verifier_key.clone(),
            definition_sha256,
            input_scope_digest,
        };
        if let Some(baseline) = database.latest_verification_baseline(&key)? {
            pins.insert(verifier_key, baseline.revision);
        }
    }
    Ok(pins)
}

fn parse_idempotency_key(key: &str) -> Result<IdempotencyKey, OlorError> {
    IdempotencyKey::parse(key)
        .map_err(|error| OlorError::usage(format!("invalid --idempotency-key: {error}")))
}

/// `--lease-ms`, validated against the frozen lease bounds (§1.4).
fn parse_lease_ms(lease_ms: Option<i64>) -> Result<Option<LeaseDuration>, OlorError> {
    lease_ms.map(LeaseDuration::from_millis).transpose()
}

/// `--generation`, validated as a positive fencing counter.
fn parse_generation(value: i64) -> Result<Generation, OlorError> {
    Generation::new(value).map_err(|error| {
        OlorError::usage(format!("invalid --generation: {error}"))
            .with_detail("field", json!("generation"))
    })
}

/// `--expected-stage-version`, validated as a positive counter.
fn parse_stage_version(value: i64) -> Result<Version, OlorError> {
    Version::new(value).map_err(|error| {
        OlorError::usage(format!(
            "invalid --expected-stage-version: {}",
            error.message()
        ))
        .with_detail("field", json!("expected_stage_version"))
    })
}

/// The `(stage, claim, generation)` identity every claim verb fences with.
fn parse_claim_fence(
    stage: &str,
    claim_id: &str,
    generation: i64,
) -> Result<(StageId, ClaimId, Generation), OlorError> {
    let stage_id = parse_stage_id(stage)?;
    let claim_id = ClaimId::parse(claim_id).map_err(|error| {
        OlorError::usage(format!("invalid --claim-id: {error}")).with_detail("id", json!(claim_id))
    })?;
    Ok((stage_id, claim_id, parse_generation(generation)?))
}

/// Arguments shared by `task complete`, `task fail` and `task cancel`.
struct CloseTaskArgs {
    task: String,
    expected_version: i64,
    reason: Option<String>,
    idempotency_key: String,
    actor: String,
    session: Option<String>,
    harness: Option<String>,
    db_path: Option<PathBuf>,
}

/// Shared body of the three terminal task verbs.
///
/// Only the outcome and the frozen envelope id differ. The reason rules are
/// validated before the database is opened, so a bad invocation never mutates
/// storage.
fn close_task(kind: TaskClosureOutcomeKind, args: CloseTaskArgs) -> Result<SuccessExit, OlorError> {
    let task_id = parse_task_id(&args.task)?;
    let expected_version = parse_expected_version(args.expected_version)?;
    let idempotency_key = parse_idempotency_key(&args.idempotency_key)?;
    let actor = ActorMetadata::parse(args.actor, args.session, args.harness)?;
    let reason = match kind {
        TaskClosureOutcomeKind::Completed => validate_optional_reason(args.reason.as_deref())?,
        TaskClosureOutcomeKind::Failed | TaskClosureOutcomeKind::Cancelled => Some(
            validate_reason(args.reason.as_deref().ok_or_else(|| {
                OlorError::usage("reason is required for failed or cancelled tasks")
                    .with_detail("field", json!("reason"))
            })?)?,
        ),
    };

    let db_path = resolve_db_path(args.db_path.as_deref())?;
    let mut database = Database::open_read_write(&db_path)?;
    let request = CloseTaskRequest {
        idempotency_key,
        actor,
        task_id,
        outcome: kind,
        reason,
        expected_version,
    };
    let outcome = database.close_task(&request)?;
    Ok(emit_success(close_task_command(kind), &outcome))
}

const fn close_task_command(kind: TaskClosureOutcomeKind) -> &'static str {
    match kind {
        TaskClosureOutcomeKind::Completed => COMMAND_TASK_COMPLETE,
        TaskClosureOutcomeKind::Failed => COMMAND_TASK_FAIL,
        TaskClosureOutcomeKind::Cancelled => COMMAND_TASK_CANCEL,
    }
}

/// Shared parsing of the two `stage depends` verbs.
///
/// Both take the same positional stage, `--on` predecessor and expected task
/// version; only the operation differs, so the validation lives once.
fn parse_edge_mutation(
    stage: &str,
    on: &str,
    expected_task_version: i64,
    idempotency_key: String,
    actor: String,
    session: Option<String>,
    harness: Option<String>,
) -> Result<(StageId, StageId, Version, IdempotencyKey, ActorMetadata), OlorError> {
    let stage_id = parse_stage_id(stage)?;
    let depends_on_stage_id = StageId::parse(on).map_err(|error| {
        OlorError::usage(format!("invalid --on predecessor stage id: {error}"))
            .with_detail("id", json!(on))
    })?;
    let expected_task_version = parse_expected_version(expected_task_version)?;
    let idempotency_key = IdempotencyKey::parse(&idempotency_key)
        .map_err(|error| OlorError::usage(format!("invalid --idempotency-key: {error}")))?;
    let actor = ActorMetadata::parse(actor, session, harness)?;
    Ok((
        stage_id,
        depends_on_stage_id,
        expected_task_version,
        idempotency_key,
        actor,
    ))
}

/// `--required`/`--optional` as a tri-state.
///
/// Never both: clap rejects the pair before dispatch. Neither means "unchanged"
/// for `stage edit` and is `usage` for `stage add`, whose caller must choose.
fn resolve_required_flag(required: bool, optional: bool) -> Result<Option<bool>, OlorError> {
    match (required, optional) {
        (true, false) => Ok(Some(true)),
        (false, true) => Ok(Some(false)),
        (false, false) => Ok(None),
        (true, true) => Err(OlorError::usage(
            "--required and --optional are mutually exclusive",
        )),
    }
}

/// `--path`, defaulting to the process current directory.
fn resolve_path(path: Option<PathBuf>) -> Result<PathBuf, OlorError> {
    match path {
        Some(path) => Ok(path),
        None => std::env::current_dir().map_err(|error| {
            OlorError::storage(format!(
                "could not determine the current directory: {error}"
            ))
            .with_detail("reason", json!("cwd_unavailable"))
            .with_next_action("pass-path", "pass --path <PATH> explicitly")
        }),
    }
}

/// Validate an explicit `--path` on commands that accept it for parity without
/// inspecting Git.
fn validate_optional_path(path: &Path) -> Result<(), OlorError> {
    let canonical = std::fs::canonicalize(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            OlorError::new(
                ErrorCode::NotFound,
                format!("path does not exist: {}", path.display()),
            )
            .with_detail("path", json!(path.display().to_string()))
            .with_detail("reason", json!("missing"))
            .with_next_action(
                "pass-existing-path",
                "pass a --path that exists on this machine",
            )
        } else {
            let reason = if error.kind() == std::io::ErrorKind::PermissionDenied {
                "permission_denied"
            } else {
                "io"
            };
            OlorError::storage(format!("could not access {}: {error}", path.display()))
                .with_detail("path", json!(path.display().to_string()))
                .with_detail("reason", json!(reason))
        }
    })?;
    if canonical.is_dir() {
        std::fs::read_dir(&canonical).map_err(|error| {
            let reason = if error.kind() == std::io::ErrorKind::PermissionDenied {
                "permission_denied"
            } else {
                "io"
            };
            OlorError::storage(format!("could not read {}: {error}", path.display()))
                .with_detail("path", json!(path.display().to_string()))
                .with_detail("reason", json!(reason))
        })?;
    }
    Ok(())
}

/// `--db-path`, else the platform-default Olorin SQLite database path.
fn parse_json_text<T: serde::de::DeserializeOwned>(
    text: &str,
    field: &str,
) -> Result<T, OlorError> {
    serde_json::from_str(text).map_err(|error| {
        OlorError::usage(format!("invalid {field} JSON: {error}"))
            .with_detail("field", json!(field))
    })
}

fn parse_json_payload<T: serde::de::DeserializeOwned>(
    path: &Path,
    field: &str,
) -> Result<T, OlorError> {
    let text = if path == Path::new("-") {
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .map_err(|error| {
                OlorError::usage(format!("cannot read {field} from stdin: {error}"))
                    .with_detail("field", json!(field))
            })?;
        input
    } else {
        std::fs::read_to_string(path).map_err(|error| {
            OlorError::usage(format!("cannot read {field} file: {error}"))
                .with_detail("field", json!(field))
        })?
    };
    parse_json_text(&text, field)
}

fn validate_evidence_items(items: &[EvidenceItemSpec]) -> Result<(), OlorError> {
    for item in items {
        let kind = validate_evidence_kind(&item.kind)?;
        let (artifact, _, _) = validate_evidence_artifact(
            &kind,
            item.artifact.as_deref(),
            item.sha256.as_deref(),
            item.media_type.as_deref(),
        )?;
        item.reference
            .as_deref()
            .map(|value| validate_reference("reference", value))
            .transpose()?;
        item.inline_text
            .as_deref()
            .map(validate_inline_evidence)
            .transpose()?;
        item.description
            .as_deref()
            .map(|value| validate_description(Some(value)))
            .transpose()?;
        item.source.as_deref().map(validate_source).transpose()?;
        if item.reference.is_none() && item.inline_text.is_none() && artifact.is_none() {
            return Err(
                OlorError::usage("each evidence item requires ref, inline, or artifact")
                    .with_detail("field", json!("evidence")),
            );
        }
    }
    Ok(())
}

fn parse_claim_id(text: &str) -> Result<ClaimId, OlorError> {
    ClaimId::parse(text).map_err(|error| {
        OlorError::usage(format!("invalid claim id: {error}")).with_detail("id", json!(text))
    })
}

fn resolve_db_path(explicit: Option<&Path>) -> Result<PathBuf, OlorError> {
    crate::paths::resolve_db_path(explicit)
}

/// `--expected-version`, validated as a positive counter.
fn parse_expected_version(value: i64) -> Result<Version, OlorError> {
    Version::new(value).map_err(|error| {
        OlorError::usage(format!("invalid --expected-version: {}", error.message()))
    })
}

/// Whether the only argument clap reports as missing is `--actor`.
///
/// Answered from clap's own context (`InvalidArg`, which
/// `MissingRequiredArgument` fills with the missing argument list) rather than
/// from the rendered message: that message also contains the usage line, whose
/// `--actor <NAME>` fragment made every missing-flag error read as a missing
/// actor.
fn actor_is_the_only_missing(error: &clap::Error) -> bool {
    use clap::error::{ContextKind, ContextValue};

    match error.get(ContextKind::InvalidArg) {
        Some(ContextValue::Strings(items)) => {
            items.len() == 1 && items[0].trim_start_matches('-').starts_with("actor")
        }
        _ => false,
    }
}

fn emit_parse_failure(
    error: &clap::Error,
    started: Instant,
    argv_hint: Option<Vec<String>>,
) -> ExitCode {
    use clap::error::ErrorKind;

    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            let _ = error.print();
            let kind = if error.kind() == ErrorKind::DisplayHelp {
                TelemetryKind::Help
            } else {
                TelemetryKind::Version
            };
            telemetry::record(&TelemetryEvent::new(kind, telemetry::elapsed_ms(started)));
            ExitCode::SUCCESS
        }
        _ => {
            let missing_actor = error.kind() == ErrorKind::MissingRequiredArgument
                && actor_is_the_only_missing(error);
            let usage = if missing_actor {
                OlorError::usage("missing actor: provide --actor or OLOR_ACTOR").with_next_action(
                    "provide-attribution",
                    "pass --actor or set OLOR_ACTOR to a nonblank value",
                )
            } else {
                OlorError::usage(error.to_string().trim_end().to_owned())
            };
            let (exit_code, render_failed) = emit_error(None, &usage);
            let mut event =
                TelemetryEvent::new(TelemetryKind::ParseError, telemetry::elapsed_ms(started));
            event.argv_hint = argv_hint;
            event.ok = false;
            if render_failed {
                event.exit_code = ErrorCode::Internal.exit_code();
                event.error_code = Some(ErrorCode::Internal.as_str());
            } else {
                event.exit_code = usage.exit_code();
                event.error_code = Some(usage.code().as_str());
                event.error_reason = error_reason(&usage);
            }
            telemetry::record(&event);
            exit_code
        }
    }
}

fn emit_success<T: Serialize>(command: &str, result: &T) -> SuccessExit {
    emit_success_with_exit(command, result, 0)
}

/// Exit code of `olor gate` when runnable work remains: a decision, not an
/// error. Additive to the frozen table in [`ErrorCode::exit_code`].
const GATE_EXIT_WORK_REMAINS: u8 = 10;

/// Emit the gate decision and carry its exit status: 0 may stop, 10 may not.
fn emit_gate(decision: &crate::models::GateDecision) -> SuccessExit {
    let code = if decision.can_stop {
        0
    } else {
        GATE_EXIT_WORK_REMAINS
    };
    emit_success_with_exit(COMMAND_GATE, &json!({ "gate": decision }), code)
}

fn emit_success_with_exit<T: Serialize>(command: &str, result: &T, exit: u8) -> SuccessExit {
    let document = SuccessDocument::new(command, result);
    match render(&document) {
        Ok(text) => {
            println!("{text}");
            SuccessExit(exit)
        }
        // A render failure has already been reported as an `internal` error.
        Err(error) => {
            let _ = emit_error(Some(command), &error);
            SuccessExit(ErrorCode::Internal.exit_code())
        }
    }
}

/// Emit an error envelope and report `(exit_code, render_failed)`.
fn emit_error(command: Option<&str>, error: &OlorError) -> (ExitCode, bool) {
    let exit_code = error.exit_code();
    let document = ErrorDocument::new(command, error.clone());
    match render(&document) {
        Ok(text) => {
            println!("{text}");
            (ExitCode::from(exit_code), false)
        }
        // The only way to reach stderr: the process itself could not render
        // its own envelope.
        Err(render_error) => {
            eprintln!("{render_error}");
            (ExitCode::from(render_error.exit_code()), true)
        }
    }
}
