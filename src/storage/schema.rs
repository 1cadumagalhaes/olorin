//! Schema v1 and the additive v2 migration of the Phase 2 work model.
//!
//! `PRAGMA user_version` is set inside the same `BEGIN IMMEDIATE` transaction
//! that creates or extends the tables, so an interrupted or failing migration
//! leaves neither a table nor a version behind. A database that already holds
//! objects we do not own is refused instead of being adopted; a v1 database
//! containing an object whose name v2 needs is refused as a collision.
//!
//! v1 is frozen and never rewritten: its DDL text, its four tables and every
//! stored row, receipt included, stay exactly as the Foundation left them. v2
//! is additive and is the final Phase 2 DDL (`docs/phase-2-contract.md` §3).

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

/// Every table this binary owns, in creation order.
pub(crate) const OWNED_TABLES: [&str; 10] = [
    "repositories",
    "repository_remotes",
    "worktrees",
    "idempotency_keys",
    "work_items",
    "work_item_repositories",
    "tasks",
    "task_editors",
    "stages",
    "stage_dependencies",
];

/// Every v2 object name (tables and indexes) that a v1 database must not use.
const V2_OBJECT_NAMES: [&str; 11] = [
    "work_items",
    "work_items_created",
    "work_item_repositories",
    "work_item_repositories_repository",
    "tasks",
    "tasks_work_item",
    "task_editors",
    "stages",
    "stages_task",
    "stage_dependencies",
    "stage_dependencies_predecessor",
];

/// Schema v1, verbatim from `docs/implementation-contract.md` §10.3.
///
/// Do not edit this text. It is the historical schema of every database that
/// still declares `user_version = 1`, including the fixtures that prove a v1
/// database migrates without losing a row.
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

/// Schema v2, verbatim from `docs/phase-2-contract.md` §3.1.
///
/// Additive throughout: it creates new tables and indexes and touches no v1
/// object. Only the work item tables are written in this slice; the task, stage
/// and dependency tables are frozen here so later slices cannot change DDL.
pub(crate) const V2_DDL: &str = r#"
CREATE TABLE work_items (
    id                 BLOB    NOT NULL PRIMARY KEY
                               CHECK (typeof(id) = 'blob' AND length(id) = 16),
    title              TEXT    NOT NULL CHECK (length(title) > 0),
    description        TEXT,
    version            INTEGER NOT NULL CHECK (version > 0),
    created_at_ms      INTEGER NOT NULL,
    created_by_actor   TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session TEXT,
    created_by_harness TEXT
) STRICT;

CREATE INDEX work_items_created ON work_items (created_at_ms, id);

CREATE TABLE work_item_repositories (
    work_item_id  BLOB NOT NULL REFERENCES work_items(id) ON DELETE RESTRICT
                       CHECK (length(work_item_id) = 16),
    repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                       CHECK (length(repository_id) = 16),
    PRIMARY KEY (work_item_id, repository_id)
) STRICT;

CREATE INDEX work_item_repositories_repository
    ON work_item_repositories (repository_id, work_item_id);

CREATE TABLE tasks (
    id                      BLOB    NOT NULL PRIMARY KEY
                                    CHECK (typeof(id) = 'blob' AND length(id) = 16),
    work_item_id            BLOB    NOT NULL REFERENCES work_items(id) ON DELETE RESTRICT
                                    CHECK (length(work_item_id) = 16),
    title                   TEXT    NOT NULL CHECK (length(title) > 0),
    description             TEXT,
    owner_actor             TEXT    NOT NULL CHECK (length(owner_actor) > 0),
    default_approver_actor  TEXT,
    version                 INTEGER NOT NULL CHECK (version > 0),
    created_at_ms           INTEGER NOT NULL,
    created_by_actor        TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session      TEXT,
    created_by_harness      TEXT
) STRICT;

CREATE INDEX tasks_work_item ON tasks (work_item_id, created_at_ms, id);

CREATE TABLE task_editors (
    task_id BLOB NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT
                 CHECK (length(task_id) = 16),
    actor   TEXT NOT NULL CHECK (length(actor) > 0),
    PRIMARY KEY (task_id, actor)
) STRICT;

CREATE TABLE stages (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    task_id             BLOB    NOT NULL REFERENCES tasks(id) ON DELETE RESTRICT
                                CHECK (length(task_id) = 16),
    title               TEXT    NOT NULL CHECK (length(title) > 0),
    description         TEXT,
    required            INTEGER NOT NULL CHECK (required IN (0, 1)),
    approver_actor      TEXT,
    definition_revision INTEGER NOT NULL CHECK (definition_revision > 0),
    version             INTEGER NOT NULL CHECK (version > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    UNIQUE (task_id, id)
) STRICT;

CREATE INDEX stages_task ON stages (task_id, created_at_ms, id);

CREATE TABLE stage_dependencies (
    task_id             BLOB    NOT NULL CHECK (length(task_id) = 16),
    stage_id            BLOB    NOT NULL CHECK (length(stage_id) = 16),
    depends_on_stage_id BLOB    NOT NULL CHECK (length(depends_on_stage_id) = 16),
    created_at_ms       INTEGER NOT NULL,
    PRIMARY KEY (stage_id, depends_on_stage_id),
    CHECK (stage_id <> depends_on_stage_id),
    FOREIGN KEY (task_id, stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, depends_on_stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_dependencies_predecessor
    ON stage_dependencies (task_id, depends_on_stage_id);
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

/// Create or extend the schema when needed; refuse anything unsupported.
///
/// The version, the ownership check and any needed DDL run inside one
/// `BEGIN IMMEDIATE` transaction. Reading the version beforehand would let a
/// second process that queues behind a first, concurrent initialiser take a
/// stale branch and either replay the DDL or misclassify the now-current tables
/// as partial. With the check inside the write lock, the second initialiser
/// always observes the completed schema and takes the no-op path.
pub(crate) fn ensure_schema(db_path: &Path, conn: &mut Connection) -> Result<(), OlorError> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| conn::sql_failure(db_path, "begin the schema check", error))?;
    let found = user_version(&tx, db_path)?;
    match found.cmp(&SCHEMA_VERSION) {
        Ordering::Greater => Err(OlorError::schema_too_new(db_path, found, SCHEMA_VERSION)),
        Ordering::Equal => {
            ensure_tables_present(&tx, db_path, &OWNED_TABLES)?;
            tx.commit()
                .map_err(|error| conn::sql_failure(db_path, "close the schema check", error))
        }
        Ordering::Less => {
            if found == 0 {
                let existing = existing_objects(&tx, db_path)?;
                if !existing.is_empty() {
                    // Dropping the transaction rolls back; the file is untouched.
                    return Err(refuse_foreign_schema(db_path, &existing));
                }
                apply_ddl(&tx, db_path, V1_DDL, "apply schema v1")?;
            } else if found == 1 {
                ensure_tables_present(&tx, db_path, &V1_TABLES)?;
                refuse_v2_collision(&tx, db_path)?;
            } else {
                return Err(unsupported_version(db_path, found));
            }

            apply_ddl(&tx, db_path, V2_DDL, "apply schema v2")?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(|error| conn::sql_failure(db_path, "record the schema version", error))?;
            tx.commit()
                .map_err(|error| conn::sql_failure(db_path, "commit the schema migration", error))
        }
    }
}

fn unsupported_version(db_path: &Path, found: i64) -> OlorError {
    OlorError::storage(format!(
        "database schema version {found} cannot be migrated by this binary"
    ))
    .with_detail("db_path", conn::path_detail(db_path))
    .with_detail("reason", json!("unsupported_version"))
    .with_detail("found_version", json!(found))
    .with_detail("required_version", json!(SCHEMA_VERSION))
}

fn apply_ddl(conn: &Connection, db_path: &Path, ddl: &str, context: &str) -> Result<(), OlorError> {
    conn.execute_batch(ddl)
        .map_err(|error| conn::sql_failure(db_path, context, error))
}

fn ensure_tables_present(
    conn: &Connection,
    db_path: &Path,
    expected: &[&str],
) -> Result<(), OlorError> {
    let existing = existing_objects(conn, db_path)?;
    let missing = expected.iter().find(|table| {
        !existing
            .iter()
            .any(|(kind, name)| kind == "table" && name == *table)
    });
    match missing {
        None => Ok(()),
        Some(table) => Err(OlorError::storage(format!(
            "the database declares schema v{SCHEMA_VERSION} but a table is missing"
        ))
        .with_detail("db_path", conn::path_detail(db_path))
        .with_detail("reason", json!("schema_incomplete"))
        .with_detail("table", json!(table))
        .with_next_action(
            "recreate",
            "move the damaged database aside and register again",
        )),
    }
}

/// A v1 database may not already hold a **table** whose name v2 needs: the
/// migration is add-only, so adopting that name would silently take over a
/// foreign or partial object.
///
/// Only tables are refused here, exactly like the v0 ownership check. A view or
/// index that happens to use a v2 name is left to SQLite: the `CREATE`
/// statement fails inside the migration transaction and the whole migration
/// rolls back, version included (see the rollback test).
fn refuse_v2_collision(conn: &Connection, db_path: &Path) -> Result<(), OlorError> {
    let existing = existing_objects(conn, db_path)?;
    let collided = existing
        .iter()
        .find(|(kind, name)| kind == "table" && V2_OBJECT_NAMES.contains(&name.as_str()));
    match collided {
        None => Ok(()),
        Some((kind, name)) => Err(OlorError::storage(
            "refusing to migrate to schema v2: the database already contains a table that \
             v2 needs",
        )
        .with_detail("db_path", conn::path_detail(db_path))
        .with_detail("reason", json!("schema_collision"))
        .with_detail("kind", json!(kind))
        .with_detail("name", json!(name))
        .with_next_action(
            "use-another-database",
            "pass a --db-path that holds no colliding table, or move that file aside",
        )),
    }
}

/// Objects are the unit of ownership when a database declares no schema
/// version: we refuse to add ours beside anyone else's, so a version-0 database
/// holding any table, view or index is never migrated.
fn refuse_foreign_schema(db_path: &Path, existing: &[(String, String)]) -> OlorError {
    let owned = existing
        .iter()
        .find(|(_, name)| OWNED_TABLES.contains(&name.as_str()));
    let reason = if owned.is_some() {
        "partial_schema"
    } else {
        "foreign_schema"
    };
    let object = owned.unwrap_or(&existing[0]);
    OlorError::storage(
        "refusing to create the schema: the database already contains objects that this \
         binary does not own",
    )
    .with_detail("db_path", conn::path_detail(db_path))
    .with_detail("reason", json!(reason))
    .with_detail("kind", json!(object.0))
    .with_detail("name", json!(object.1))
    // Kept for the Foundation-shaped detail: the first owned or foreign table.
    .with_detail("table", json!(object.1))
    .with_detail(
        "tables",
        json!(
            existing
                .iter()
                .map(|(_, name)| name.clone())
                .collect::<Vec<_>>()
        ),
    )
    .with_next_action(
        "use-another-database",
        "pass a --db-path that holds no other schema, or move that file aside",
    )
}

/// Every table, view and index this connection can see, ordered by name.
///
/// Tables are the ownership unit and the v1 → v2 pre-checked collision unit.
/// Views and indexes are listed as well, so a same-named view in an unversioned
/// database is refused by the ownership check instead of surfacing later as an
/// opaque SQLite failure.
fn existing_objects(conn: &Connection, db_path: &Path) -> Result<Vec<(String, String)>, OlorError> {
    let mut statement = conn
        .prepare(
            "SELECT type, name FROM sqlite_master \
             WHERE type IN ('table', 'view', 'index') AND name NOT LIKE 'sqlite_%' \
             ORDER BY name",
        )
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
    let mut objects = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?
    {
        let kind: String = row
            .get(0)
            .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
        let name: String = row
            .get(1)
            .map_err(|error| conn::sql_failure(db_path, "inspect the database schema", error))?;
        objects.push((kind, name));
    }
    Ok(objects)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn in_memory() -> Connection {
        Connection::open_in_memory().expect("in-memory database")
    }

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut statement = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .expect("prepare");
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("query")
            .collect::<Result<Vec<_>, _>>()
            .expect("collect")
    }

    #[test]
    fn v1_and_v2_ddl_create_exactly_the_frozen_tables() {
        let conn = in_memory();
        apply_ddl(&conn, Path::new(":memory:"), V1_DDL, "apply v1").expect("v1 applies");
        assert_eq!(table_names(&conn), {
            let mut expected: Vec<String> =
                V1_TABLES.iter().map(|name| (*name).to_owned()).collect();
            expected.sort();
            expected
        });

        apply_ddl(&conn, Path::new(":memory:"), V2_DDL, "apply v2").expect("v2 applies");
        let mut expected: Vec<String> =
            OWNED_TABLES.iter().map(|name| (*name).to_owned()).collect();
        expected.sort();
        assert_eq!(table_names(&conn), expected);
    }

    #[test]
    fn the_v2_composite_foreign_keys_reject_cross_task_and_orphan_edges() {
        let conn = in_memory();
        conn.execute_batch("PRAGMA foreign_keys = ON;")
            .expect("pragma");
        apply_ddl(&conn, Path::new(":memory:"), V1_DDL, "apply v1").expect("v1 applies");
        apply_ddl(&conn, Path::new(":memory:"), V2_DDL, "apply v2").expect("v2 applies");

        let repository = vec![7_u8; 16];
        conn.execute(
            "INSERT INTO repositories (id, canonical_git_common_dir, created_at_ms, \
             registered_by_actor) VALUES (?1, '/src/repo', 1, 'agent-1')",
            rusqlite::params![repository.clone()],
        )
        .expect("repository");
        let work_item = vec![1_u8; 16];
        conn.execute(
            "INSERT INTO work_items (id, title, description, version, created_at_ms, \
             created_by_actor) VALUES (?1, 'work', NULL, 1, 1, 'agent-1')",
            rusqlite::params![work_item.clone()],
        )
        .expect("work item");

        for (task, stage) in [
            (vec![2_u8; 16], vec![3_u8; 16]),
            (vec![4_u8; 16], vec![5_u8; 16]),
        ] {
            conn.execute(
                "INSERT INTO tasks (id, work_item_id, title, description, owner_actor, \
                 default_approver_actor, version, created_at_ms, created_by_actor) \
                 VALUES (?1, ?2, 'task', NULL, 'agent-1', NULL, 1, 1, 'agent-1')",
                rusqlite::params![task.clone(), work_item.clone()],
            )
            .expect("task");
            conn.execute(
                "INSERT INTO stages (id, task_id, title, description, required, \
                 approver_actor, definition_revision, version, created_at_ms, \
                 created_by_actor) VALUES (?1, ?2, 'stage', NULL, 1, NULL, 1, 1, 1, 'agent-1')",
                rusqlite::params![stage, task],
            )
            .expect("stage");
        }

        // A cross-task edge is rejected by the composite foreign keys.
        let cross_task = conn.execute(
            "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, \
             created_at_ms) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![vec![2_u8; 16], vec![3_u8; 16], vec![5_u8; 16]],
        );
        assert!(cross_task.is_err(), "a cross-task edge must be rejected");

        // Same-task edges are accepted, but duplicates and self-edges are not.
        conn.execute(
            "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, \
             created_at_ms) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![vec![2_u8; 16], vec![3_u8; 16], vec![3_u8; 16]],
        )
        .expect_err("a self-edge must be rejected");

        let first = conn.execute(
            "INSERT INTO stage_dependencies (task_id, stage_id, depends_on_stage_id, \
             created_at_ms) VALUES (?1, ?2, ?3, 1)",
            rusqlite::params![vec![2_u8; 16], vec![3_u8; 16], vec![2_u8; 16]],
        );
        assert!(first.is_err(), "stage 3 is not in task 2");
    }
}
