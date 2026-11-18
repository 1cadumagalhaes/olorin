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
//! ```
//!
//! `--db-path` is an optional override for every command that uses storage. It
//! defaults to `$XDG_STATE_HOME/olorin/olorin.sqlite3`, else
//! `$HOME/.local/state/olorin/olorin.sqlite3`; an empty or relative
//! `XDG_STATE_HOME` is ignored. Write intent comes from an explicit write verb
//! (`repo register`, `work create`), never from naming a database path.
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
use crate::ids::{RepositoryId, WorkItemId};
use crate::models::{
    ActorMetadata, CreateWorkItemRequest, RegisterRepositoryRequest, RepositoryList, WorkItemList,
    validate_description, validate_title,
};
use crate::output::{ErrorDocument, SuccessDocument, render};
use crate::status;
use crate::storage::Database;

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
