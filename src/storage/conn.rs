//! Connection policy, filesystem presence and SQLite error mapping.
//!
//! Both connection kinds enable foreign-key enforcement locally, outside any
//! transaction. Only the write path creates directories, changes the journal
//! mode and holds `SQLITE_OPEN_CREATE`; the read path is read-only,
//! `query_only`, and never migrates.

use std::fs;
use std::path::Path;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};

use crate::error::OlorError;

/// Bounded wait for a SQLite lock. Never an unbounded block.
pub(crate) const BUSY_TIMEOUT: Duration = Duration::from_millis(5_000);

/// Pause between attempts to win the first-time WAL transition. SQLite does not
/// invoke the busy handler for that transition, so the wait is explicit.
const WAL_RETRY_INTERVAL: Duration = Duration::from_millis(20);

/// Whether the database file exists. Metadata only; creates nothing.
pub(crate) fn present(db_path: &Path) -> Result<bool, OlorError> {
    match fs::metadata(db_path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_failure(db_path, "stat the database file", &error)),
    }
}

/// Create the database parent directory. Write path only.
pub(crate) fn ensure_parent_dir(db_path: &Path) -> Result<(), OlorError> {
    let Some(parent) = db_path.parent() else {
        return Ok(());
    };
    if parent.as_os_str().is_empty() {
        return Ok(());
    }
    fs::create_dir_all(parent)
        .map_err(|error| io_failure(parent, "create the database directory", &error))
}

/// Open an existing database read-only. Creates no file and no directory.
pub(crate) fn open_read_only_connection(db_path: &Path) -> Result<Connection, OlorError> {
    if !present(db_path)? {
        return Err(missing(db_path));
    }
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| sql_failure(db_path, "open the database read-only", error))?;
    apply_local_pragmas(db_path, &conn)?;
    conn.execute_batch("PRAGMA query_only = ON;")
        .map_err(|error| sql_failure(db_path, "make the connection query-only", error))?;
    Ok(conn)
}

/// Open (and create if needed) the database for writing. No schema work here.
pub(crate) fn open_read_write_connection(db_path: &Path) -> Result<Connection, OlorError> {
    ensure_parent_dir(db_path)?;
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|error| sql_failure(db_path, "open the database read-write", error))?;
    apply_local_pragmas(db_path, &conn)?;
    Ok(conn)
}

fn apply_local_pragmas(db_path: &Path, conn: &Connection) -> Result<(), OlorError> {
    conn.busy_timeout(BUSY_TIMEOUT)
        .map_err(|error| sql_failure(db_path, "set the database busy timeout", error))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|error| sql_failure(db_path, "enable foreign-key enforcement", error))?;
    let enforced: i64 = conn
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .map_err(|error| sql_failure(db_path, "check foreign-key enforcement", error))?;
    if enforced != 1 {
        return Err(
            OlorError::storage("SQLite did not enable foreign-key enforcement")
                .with_detail("db_path", path_detail(db_path))
                .with_detail("reason", json!("foreign_keys_unavailable")),
        );
    }
    Ok(())
}

/// Switch a supported database to WAL. Called only after the schema is known to
/// be ours, so an unsupported database never changes journal mode.
///
/// A first-time transition needs an exclusive lock and SQLite answers
/// `SQLITE_BUSY` immediately without consulting the busy handler when another
/// connection holds a lock. Two writers opening a fresh database can overlap
/// there (the migration transaction of one, the journal-mode switch of the
/// other), so the switch is retried inside the same bounded window as every
/// other lock wait. An already-WAL database returns `wal` at once, so the retry
/// costs nothing on the ordinary path.
pub(crate) fn enable_wal(db_path: &Path, conn: &Connection) -> Result<(), OlorError> {
    let started = std::time::Instant::now();
    loop {
        match conn.query_row("PRAGMA journal_mode = WAL", [], |row| {
            row.get::<_, String>(0)
        }) {
            Ok(mode) if mode.eq_ignore_ascii_case("wal") => return Ok(()),
            Ok(mode) => {
                return Err(
                    OlorError::storage("the database could not use WAL journal mode")
                        .with_detail("db_path", path_detail(db_path))
                        .with_detail("reason", json!("wal_unavailable"))
                        .with_detail("journal_mode", json!(mode)),
                );
            }
            Err(error) if is_busy(&error) && started.elapsed() < BUSY_TIMEOUT => {
                std::thread::sleep(WAL_RETRY_INTERVAL);
            }
            Err(error) => {
                return Err(sql_failure(db_path, "enable WAL journal mode", error));
            }
        }
    }
}

/// Map any SQLite failure to the structured storage error.
pub(crate) fn sql_failure(db_path: &Path, context: &str, error: rusqlite::Error) -> OlorError {
    OlorError::storage(format!("{context}: {error}"))
        .with_detail("db_path", path_detail(db_path))
        .with_detail("reason", json!(sql_reason(&error)))
}

fn sql_reason(error: &rusqlite::Error) -> &'static str {
    if is_busy(error) {
        return "busy";
    }
    match error.sqlite_error_code() {
        Some(rusqlite::ErrorCode::ReadOnly) => "read_only",
        Some(rusqlite::ErrorCode::CannotOpen) => "cannot_open",
        Some(rusqlite::ErrorCode::NotADatabase) => "not_a_database",
        _ => "sqlite",
    }
}

fn is_busy(error: &rusqlite::Error) -> bool {
    matches!(
        error.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
    )
}

pub(crate) fn io_failure(path: &Path, context: &str, error: &std::io::Error) -> OlorError {
    OlorError::storage(format!("{context}: {error}"))
        .with_detail("db_path", path_detail(path))
        .with_detail("reason", json!(io_reason(error)))
}

fn io_reason(error: &std::io::Error) -> &'static str {
    match error.kind() {
        std::io::ErrorKind::NotFound => "missing",
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "io",
    }
}

/// A missing database file is absence, not corruption: never created on read.
pub(crate) fn missing(db_path: &Path) -> OlorError {
    OlorError::storage("database file does not exist")
        .with_detail("db_path", path_detail(db_path))
        .with_detail("reason", json!("missing"))
        .with_next_action(
            "write-path",
            "run an explicit write command such as `olor repo register --db-path` to \
             create and initialise the database",
        )
}

pub(crate) fn path_detail(path: &Path) -> Value {
    json!(path.display().to_string())
}
