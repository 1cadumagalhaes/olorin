//! Olorin: durable, repository-aware execution state for coding agents.
//!
//! One package, one synchronous binary (`olor`). No daemon, no async runtime,
//! no network server.
//!
//! # Module ownership (see `docs/implementation-contract.md`)
//!
//! Shared, integrator-owned: `error`, `ids`, `version`, `time`, `idempotency`,
//! `models`, `output`, this file and `main.rs`.
//!
//! Lane-owned, replaced by one parallel lane each: `storage` (storage lane),
//! `discovery` (discovery lane), `status` + `cli` (CLI/status lane). Lanes never
//! edit shared files; they report contract gaps to the integrator instead.
//!
//! `telemetry` is a small integrator-owned shared module: local-only invocation
//! logging, never a source of truth and never able to fail a command.

#![deny(missing_debug_implementations)]

pub mod cli;
pub mod config;
pub mod dag;
pub mod discovery;
pub mod error;
pub mod execution;
pub mod idempotency;
pub mod ids;
pub mod models;
pub mod output;
pub mod paths;
pub mod roles;
pub mod status;
pub mod storage;
pub mod telemetry;
pub mod time;
pub mod verify;
pub mod version;

use std::ffi::OsString;
use std::process::ExitCode;

/// Package version, also printed by `olor --version`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Process entry point used by `src/main.rs`, kept in the library so the whole
/// CLI surface stays testable without spawning a process.
pub fn run_cli(args: Vec<OsString>) -> ExitCode {
    cli::run(args)
}
