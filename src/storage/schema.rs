//! Schema v1: the only DDL this milestone may write, and the only migration.
//!
//! `PRAGMA user_version = 1` is set inside the same `BEGIN IMMEDIATE`
//! transaction that creates the tables, so a interrupted or failing migration
//! leaves neither a table nor a version behind. A database that already holds
//! tables we do not own is refused instead of being adopted.

use std::cmp::Ordering;
use std::path::Path;

use rusqlite::{Connection, TransactionBehavior};
use serde_json::json;

use super::{SCHEMA_VERSION, SchemaState, conn};
use crate::error::OlorError;

/// The four tables of v1, in creation order.
pub(crate) const V1_TABLES: [&str; 4] = [
    "repositories",
    "repository_remotes",
    "worktrees",
    "idempotency_keys",
];

/// Schema v1, verbatim from `docs/implementation-contract.md` §10.3.
pub(crate) const V1_DDL: &str = r#"
CREATE TABLE repositories (
    id                       BLOB    NOT NULL PRIMARY KEY
                                     CHECK (typeof(id) = 'blob' AND length(id) = 16),
    canonical_git_common_dir TEXT    NOT NULL UNIQUE
                                     CHECK (length(canonical_git_common_dir) > 0),
    created_at_ms            INTEGER NOT NULL,
    registered_by_actor      TEXT    NOT NULL,
    registered_by_session    TEXT,
    registered_by_harness    TEXT
) STRICT;

CREATE TABLE repository_remotes (
    repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                       CHECK (length(repository_id) = 16),
    name          TEXT NOT NULL CHECK (length(name) > 0),
    url           TEXT NOT NULL CHECK (length(url) > 0),
    PRIMARY KEY (repository_id, name)
) STRICT;

CREATE INDEX repository_remotes_url ON repository_remotes (url);

CREATE TABLE worktrees (
    id               BLOB    NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    repository_id    BLOB    NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                             CHECK (length(repository_id) = 16),
    canonical_path   TEXT    NOT NULL CHECK (length(canonical_path) > 0),
    git_dir          TEXT    NOT NULL CHECK (length(git_dir) > 0),
    linked           INTEGER NOT NULL CHECK (linked IN (0, 1)),
    branch           TEXT,
    head_commit      TEXT,
    registered_at_ms INTEGER NOT NULL,
    UNIQUE (repository_id, canonical_path)
) STRICT;

CREATE TABLE idempotency_keys (
    key           TEXT    NOT NULL PRIMARY KEY CHECK (length(key) > 0),
    operation     TEXT    NOT NULL CHECK (length(operation) > 0),
    request_bytes BLOB    NOT NULL,
    response_json BLOB    NOT NULL,
    created_at_ms INTEGER NOT NULL
) STRICT;
"#;

/// Read `PRAGMA user_version`; `0` means no schema has ever been applied.
pub(crate) fn user_version(conn: &Connection, db_path: &Path) -> Result<i64, OlorError> {
    conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
        .map_err(|error| conn::sql_failure(db_path, "read the database schema version", error))
}

/// Classify the database schema without modifying it.
pub(crate) fn state(conn: &Connection, db_path: &Path) -> Result<SchemaState, OlorError> {
    let found = user_version(conn, db_path)?;
    Ok(match found.cmp(&SCHEMA_VERSION) {
        Ordering::Equal => SchemaState::Current,
        Ordering::Greater => SchemaState::Future {
            found,
            supported: SCHEMA_VERSION,
        },
        Ordering::Less => SchemaState::Older {
            found,
            required: SCHEMA_VERSION,
        },
    })
}

/// Create schema v1 when the database is empty; refuse anything unsupported.
///
/// The version and the table-ownership checks are read inside the same
/// `BEGIN IMMEDIATE` transaction that may write the DDL and the version bump.
/// Reading them beforehand would let a second process that queues behind a
/// first, concurrent initialiser take a stale `user_version = 0` branch and
/// either replay the DDL or misclassify the now-current tables as partial. With
/// the check inside the write lock, the second initialiser always observes the
/// completed v1 and takes the no-op path.
pub(crate) fn ensure_v1(db_path: &Path, conn: &mut Connection) -> Result<(), OlorError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| conn::sql_failure(db_path, "begin the schema v1 check", error))?;
    let found = user_version(&tx, db_path)?;
    match found.cmp(&SCHEMA_VERSION) {
        Ordering::Greater => Err(OlorError::schema_too_new(db_path, found, SCHEMA_VERSION)),
        Ordering::Equal => {
            ensure_current_is_complete(&tx, db_path)?;
            tx.commit()
                .map_err(|error| conn::sql_failure(db_path, "close the schema v1 check", error))
        }
        Ordering::Less if found == 0 => {
            let existing = existing_tables(&tx, db_path)?;
            if !existing.is_empty() {
                // Dropping the transaction rolls back; the file is untouched.
                return Err(refuse_foreign_schema(db_path, &existing));
            }
            apply_v1(&tx, db_path)?;
            tx.commit().map_err(|error| {
                conn::sql_failure(db_path, "commit the schema v1 migration", error)
            })
        }
        Ordering::Less => Err(OlorError::storage(format!(
            "database schema version {found} cannot be migrated by this binary"
        ))
        .with_detail("db_path", conn::path_detail(db_path))
        .with_detail("reason", json!("unsupported_version"))
        .with_detail("found_version", json!(found))
        .with_detail("required_version", json!(SCHEMA_VERSION))),
    }
}

fn ensure_current_is_complete(conn: &Connection, db_path: &Path) -> Result<(), OlorError> {
    let existing = existing_tables(conn, db_path)?;
    let missing = V1_TABLES
        .iter()
        .find(|table| !existing.iter().any(|name| name == *table));
    match missing {
        None => Ok(()),
        Some(table) => Err(OlorError::storage(
            "the database declares schema v1 but a v1 table is missing",
        )
        .with_detail("db_path", conn::path_detail(db_path))
        .with_detail("reason", json!("schema_incomplete"))
        .with_detail("table", json!(table))
        .with_next_action(
            "recreate",
            "move the damaged database aside and register again",
        )),
    }
}

/// Tables are the unit of ownership: we refuse to add ours beside someone
/// else's. A colliding view, index or trigger is caught by SQLite inside the
/// migration transaction, which then rolls back.
fn refuse_foreign_schema(db_path: &Path, existing: &[String]) -> OlorError {
    let owned = existing
        .iter()
        .find(|name| V1_TABLES.contains(&name.as_str()));
    let reason = if owned.is_some() {
        "partial_schema"
    } else {
        "foreign_schema"
    };
    let table = owned.unwrap_or(&existing[0]);
    OlorError::storage(
        "refusing to create schema v1: the database already contains tables that this \
         binary does not own",
    )
    .with_detail("db_path", conn::path_detail(db_path))
    .with_detail("reason", json!(reason))
    .with_detail("table", json!(table))
    .with_detail("tables", json!(existing))
    .with_next_action(
        "use-another-database",
        "pass a --db-path that holds no other schema, or move that file aside",
    )
}

/// Write the v1 tables and the matching `user_version` inside the caller's
/// already-open immediate transaction, so both become visible atomically.
fn apply_v1(conn: &Connection, db_path: &Path) -> Result<(), OlorError> {
    conn.execute_batch(V1_DDL)
        .map_err(|error| conn::sql_failure(db_path, "apply schema v1", error))?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)
        .map_err(|error| conn::sql_failure(db_path, "record schema version 1", error))
}

fn existing_tables(conn: &Connection, db_path: &Path) -> Result<Vec<String>, OlorError> {
    let mut statement = conn
        .prepare(
            "SELECT name FROM sqlite_master WHERE type = 'table' \
             AND name NOT LIKE 'sqlite_%' ORDER BY name",
        )
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
    let mut names = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?
    {
        let name: String = row
            .get(0)
            .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
        names.push(name);
    }
    Ok(names)
}
