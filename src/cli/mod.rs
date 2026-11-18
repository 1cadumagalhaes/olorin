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
//! `task edit` is deliberately absent: the approved plan never asked for a task
//! title/description edit verb (`docs/phase-2-contract.md` §1, §7). `stage
//! depends add/remove` edits the task-local DAG and compares the task version;
//! `stage remove` refuses while any edge is incident and lists the ids to
//! detach.
//!
//! `--db-path` is an optional override for every command that uses storage. It
//! defaults to `$XDG_STATE_HOME/olorin/olorin.sqlite3`, else
//! `$HOME/.local/state/olorin/olorin.sqlite3`; an empty or relative
//! `XDG_STATE_HOME` is ignored. Write intent comes from an explicit write verb
//! (`repo register`, `work create`, `task create`, `task editors set`,
//! `task approver set`, `stage add`, `stage edit`, `stage approver set`,
//! `stage remove`, `stage depends add`, `stage depends remove`), never from
//! naming a database path.
//!
//! Exactly one JSON document is written to stdout per invocation; the process
//! exit code carries the error class.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::discovery;
use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{RepositoryId, StageId, TaskId, WorkItemId};
use crate::models::{
    ActorMetadata, AddStageDependencyRequest, AddStageRequest, CreateTaskRequest,
    CreateWorkItemRequest, EditStageRequest, RegisterRepositoryRequest,
    RemoveStageDependencyRequest, RemoveStageRequest, RepositoryList, SetTaskApproverRequest,
    SetTaskEditorsRequest, StageApproverRequest, WorkItemList, validate_actor,
    validate_description, validate_title,
};
use crate::output::{ErrorDocument, SuccessDocument, render};
use crate::status;
use crate::storage::Database;
use crate::version::Version;

/// Frozen `command` ids used in the JSON envelope.
pub const COMMAND_STATUS: &str = "status";
pub const COMMAND_REPO_REGISTER: &str = "repo.register";
pub const COMMAND_REPO_LIST: &str = "repo.list";
pub const COMMAND_REPO_SHOW: &str = "repo.show";
pub const COMMAND_REPO_INSPECT: &str = "repo.inspect";
pub const COMMAND_WORKTREE_INSPECT: &str = "worktree.inspect";
pub const COMMAND_WORK_CREATE: &str = "work.create";
pub const COMMAND_WORK_LIST: &str = "work.list";
pub const COMMAND_WORK_SHOW: &str = "work.show";
pub const COMMAND_TASK_CREATE: &str = "task.create";
pub const COMMAND_TASK_SHOW: &str = "task.show";
pub const COMMAND_TASK_EDITORS_SET: &str = "task.editors.set";
pub const COMMAND_TASK_APPROVER_SET: &str = "task.approver.set";
pub const COMMAND_STAGE_ADD: &str = "stage.add";
pub const COMMAND_STAGE_SHOW: &str = "stage.show";
pub const COMMAND_STAGE_EDIT: &str = "stage.edit";
pub const COMMAND_STAGE_APPROVER_SET: &str = "stage.approver.set";
pub const COMMAND_STAGE_REMOVE: &str = "stage.remove";
pub const COMMAND_STAGE_DEPENDS_ADD: &str = "stage.depends.add";
pub const COMMAND_STAGE_DEPENDS_REMOVE: &str = "stage.depends.remove";

/// Directory created under the state root for Olorin's own storage.
const STATE_DIR_NAME: &str = "olorin";
/// Default database file name inside [`STATE_DIR_NAME`].
const DATABASE_FILE_NAME: &str = "olorin.sqlite3";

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
    /// Stages: local definitions, approver overrides and the task DAG.
    Stage {
        #[command(subcommand)]
        command: StageCommand,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
        /// Advisory session recorded with the registration.
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the registration.
        #[arg(long, value_name = "ID")]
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
        #[arg(long, value_name = "NAME")]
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
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the work item.
        #[arg(long, value_name = "ID")]
        harness: Option<String>,
    },
    /// List work items, optionally only those of one repository (read-only).
    List {
        /// Restrict to work items associated with this registered repository.
        #[arg(long = "repository", value_name = "REPOSITORY_ID")]
        repository: Option<String>,
    },
    /// Show one work item (read-only).
    Show {
        /// Work item id in canonical text form.
        work_item: String,
    },
}

#[derive(Debug, Subcommand)]
pub enum TaskCommand {
    /// Create one task under an existing work item (the write verb).
    ///
    /// The acting caller becomes the owner. `--simple` also creates exactly one
    /// required stage derived from the task, in the same transaction; nothing
    /// is ever marked accepted and no claim is created.
    Create {
        /// Caller-supplied idempotency key for this exact request.
        #[arg(long, value_name = "KEY")]
        idempotency_key: String,
        /// Advisory actor; becomes the task owner.
        #[arg(long, value_name = "NAME")]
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
        #[arg(long, value_name = "ID")]
        session: Option<String>,
        /// Advisory harness recorded with the task.
        #[arg(long, value_name = "ID")]
        harness: Option<String>,
        /// Also create one required stage from this task, atomically.
        #[arg(long)]
        simple: bool,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
        #[arg(long, value_name = "NAME")]
        actor: String,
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
}

/// Parse arguments, dispatch, emit exactly one JSON document, return the exit code.
pub fn run(args: Vec<OsString>) -> ExitCode {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => return emit_parse_failure(&error),
    };

    let command_id = command_id(&cli.command);
    match dispatch(cli) {
        Ok(exit_code) => exit_code,
        Err(error) => emit_error(Some(command_id), &error),
    }
}

fn command_id(command: &Command) -> &'static str {
    match command {
        Command::Status { .. } => COMMAND_STATUS,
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
            TaskCommand::Show { .. } => COMMAND_TASK_SHOW,
            TaskCommand::Editors {
                command: TaskEditorsCommand::Set { .. },
            } => COMMAND_TASK_EDITORS_SET,
            TaskCommand::Approver {
                command: TaskApproverCommand::Set { .. },
            } => COMMAND_TASK_APPROVER_SET,
        },
        Command::Stage { command } => match command {
            StageCommand::Add { .. } => COMMAND_STAGE_ADD,
            StageCommand::Show { .. } => COMMAND_STAGE_SHOW,
            StageCommand::Edit { .. } => COMMAND_STAGE_EDIT,
            StageCommand::Approver {
                command: StageApproverCommand::Set { .. },
            } => COMMAND_STAGE_APPROVER_SET,
            StageCommand::Depends { command } => match command {
                StageDependsCommand::Add { .. } => COMMAND_STAGE_DEPENDS_ADD,
                StageDependsCommand::Remove { .. } => COMMAND_STAGE_DEPENDS_REMOVE,
            },
            StageCommand::Remove { .. } => COMMAND_STAGE_REMOVE,
        },
        Command::Worktree { command } => match command {
            WorktreeCommand::Inspect { .. } => COMMAND_WORKTREE_INSPECT,
        },
    }
}

/// Run one command. `Ok` carries the exit code of an already-emitted success.
fn dispatch(cli: Cli) -> Result<ExitCode, OlorError> {
    let Cli { db_path, command } = cli;

    match command {
        Command::Status { path } => {
            let db_path = resolve_db_path(db_path.as_deref())?;
            let target = resolve_path(path)?;
            let report = status::report(&db_path, &target)?;
            Ok(emit_success(COMMAND_STATUS, &report))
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
            WorkCommand::List { repository } => {
                let repository = repository
                    .as_deref()
                    .map(|text| {
                        RepositoryId::parse(text).map_err(|error| {
                            OlorError::usage(format!("invalid --repository id: {error}"))
                                .with_detail("id", json!(text))
                        })
                    })
                    .transpose()?;
                let db_path = resolve_db_path(db_path.as_deref())?;
                let database = status::open_read_only_current(&db_path)?;
                let work_items = database.list_work_items(repository)?;
                Ok(emit_success(
                    COMMAND_WORK_LIST,
                    &WorkItemList { work_items },
                ))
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
            } => {
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, session, harness)?;
                let work_item_id = WorkItemId::parse(&work).map_err(|error| {
                    OlorError::usage(format!("invalid --work work item id: {error}"))
                        .with_detail("id", json!(work))
                })?;
                let title = validate_title(&title)?;
                let description = validate_description(description.as_deref())?;

                let db_path = resolve_db_path(db_path.as_deref())?;
                let mut database = Database::open_read_write(&db_path)?;
                let request = CreateTaskRequest {
                    idempotency_key,
                    actor,
                    work_item_id,
                    title,
                    description,
                    simple,
                };
                let outcome = database.create_task(&request)?;
                Ok(emit_success(COMMAND_TASK_CREATE, &outcome))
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
                let actor = ActorMetadata::parse(actor, None, None)?;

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
                let actor = ActorMetadata::parse(actor, None, None)?;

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
        },
        Command::Stage { command } => match command {
            StageCommand::Add {
                task,
                title,
                description,
                required,
                optional,
                expected_task_version,
                idempotency_key,
                actor,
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
                let actor = ActorMetadata::parse(actor, None, None)?;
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
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let required = resolve_required_flag(required, optional)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, None, None)?;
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
                    },
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, None, None)?;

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
            } => {
                let stage_id = parse_stage_id(&stage)?;
                let expected_task_version = parse_expected_version(expected_task_version)?;
                let expected_stage_version = parse_expected_version(expected_stage_version)?;
                let idempotency_key = IdempotencyKey::parse(&idempotency_key).map_err(|error| {
                    OlorError::usage(format!("invalid --idempotency-key: {error}"))
                })?;
                let actor = ActorMetadata::parse(actor, None, None)?;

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
        },
        Command::Worktree { command } => match command {
            WorktreeCommand::Inspect { path } => {
                // No storage is resolved and no database is opened here, even
                // when `--db-path` was supplied.
                let target = resolve_path(path)?;
                let context = discovery::inspect(&target)?;
                Ok(emit_success(COMMAND_WORKTREE_INSPECT, &context))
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
) -> Result<(StageId, StageId, Version, IdempotencyKey, ActorMetadata), OlorError> {
    let stage_id = parse_stage_id(stage)?;
    let depends_on_stage_id = StageId::parse(on).map_err(|error| {
        OlorError::usage(format!("invalid --on predecessor stage id: {error}"))
            .with_detail("id", json!(on))
    })?;
    let expected_task_version = parse_expected_version(expected_task_version)?;
    let idempotency_key = IdempotencyKey::parse(&idempotency_key)
        .map_err(|error| OlorError::usage(format!("invalid --idempotency-key: {error}")))?;
    let actor = ActorMetadata::parse(actor, None, None)?;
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

/// `--db-path`, else the absolute XDG state directory, else the absolute HOME
/// fallback. An empty or relative `XDG_STATE_HOME` is ignored, not honoured.
fn resolve_db_path(explicit: Option<&Path>) -> Result<PathBuf, OlorError> {
    if let Some(path) = explicit {
        return Ok(path.to_path_buf());
    }

    let state_root = absolute_env_path("XDG_STATE_HOME")
        .or_else(|| absolute_env_path("HOME").map(|home| home.join(".local").join("state")));

    match state_root {
        Some(root) => Ok(root.join(STATE_DIR_NAME).join(DATABASE_FILE_NAME)),
        None => Err(OlorError::usage(
            "cannot resolve the default state database path: neither XDG_STATE_HOME nor HOME \
             is set to an absolute path",
        )
        .with_next_action(
            "pass-db-path",
            "pass --db-path <PATH> to choose the database location explicitly",
        )),
    }
}

/// `--expected-version`, validated as a positive counter.
fn parse_expected_version(value: i64) -> Result<Version, OlorError> {
    Version::new(value).map_err(|error| {
        OlorError::usage(format!("invalid --expected-version: {}", error.message()))
    })
}

fn absolute_env_path(name: &str) -> Option<PathBuf> {
    let value = std::env::var_os(name)?;
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(value);
    if !path.is_absolute() {
        return None;
    }
    Some(path)
}

fn emit_parse_failure(error: &clap::Error) -> ExitCode {
    use clap::error::ErrorKind;

    match error.kind() {
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
            let _ = error.print();
            ExitCode::SUCCESS
        }
        _ => {
            let usage = OlorError::usage(error.to_string().trim_end().to_owned());
            emit_error(None, &usage)
        }
    }
}

fn emit_success<T: Serialize>(command: &str, result: &T) -> ExitCode {
    let document = SuccessDocument::new(command, result);
    match render(&document) {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => emit_error(Some(command), &error),
    }
}

fn emit_error(command: Option<&str>, error: &OlorError) -> ExitCode {
    let exit_code = error.exit_code();
    let document = ErrorDocument::new(command, error.clone());
    match render(&document) {
        Ok(text) => {
            println!("{text}");
            ExitCode::from(exit_code)
        }
        // The only way to reach stderr: the process itself could not render
        // its own envelope.
        Err(render_error) => {
            eprintln!("{render_error}");
            ExitCode::from(render_error.exit_code())
        }
    }
}
