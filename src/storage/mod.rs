//! SQLite registry, Phase 2 work model, Phase 3 execution model and Phase 4
//! durable context — **OWNER: storage lane**.
//!
//! Schema v1 holds the repository registry (`repositories`,
//! `repository_remotes`), the worktree registry (`worktrees`) and the global
//! idempotency receipt table (`idempotency_keys`). Schema v2 is additive and
//! holds the Phase 2 core work model: `work_items`, the explicit
//! `work_item_repositories` association, `tasks`, `task_editors`, `stages` and
//! the task-local `stage_dependencies` graph. Schema v3 is additive on top of
//! both and holds the Phase 3 execution model: `task_closures`,
//! `stage_assignments`, `stage_supersessions`, `attempts` and `claims`. Schema
//! v4 is additive on top of v3 and holds the Phase 4 durable context tables:
//! `findings`, `evidence`, `external_refs` and `worktree_work_item_bindings`.
//! All four are frozen in `docs/implementation-contract.md` §10.3,
//! `docs/phase-2-contract.md` §3, `docs/phase-3-contract.md` §3 and
//! `docs/phase-4-contract.md` §2.
//!
//! Guarantees implemented here (frozen by those documents):
//!
//! * `open_read_only` never creates a file or a directory, never migrates, and
//!   opens the connection read-only with `PRAGMA query_only = ON`; foreign-key
//!   enforcement is enabled locally, outside any transaction, and the journal
//!   mode is never touched.
//! * `open_read_write` is the only creation/migration path: it creates parent
//!   directories, enables foreign keys and a bounded busy timeout, applies the
//!   schema inside one `BEGIN IMMEDIATE` transaction (`0 → 4`, or additive
//!   `1 → 4`, `2 → 4`, `3 → 4`), and only afterwards switches the database to
//!   WAL. An existing database that is not ours (partial, colliding or
//!   foreign), is incomplete, or is newer than this binary is refused without
//!   being modified, and without touching its journal mode.
//! * Every mutation runs through [`Database::mutate_idempotent`]: one
//!   `BEGIN IMMEDIATE` transaction that checks the idempotency receipt first,
//!   writes both the domain rows and the receipt, and rolls everything back on
//!   any error.
//! * Replay is decided by the explicit operation plus canonical request bytes,
//!   and returns the stored original outcome, whose wire JSON is byte-identical
//!   to the first response. `repo.register` keeps the exact v1 encoding and
//!   response schema it shipped with.
//! * Invalid persisted values are reported as
//!   [`crate::error::ErrorCode::InvalidPersistedData`], never as a panic and
//!   never as a partial success.
//! * Registration is an explicit local registry act. It never binds a worktree
//!   to a work item, never merges clones, and never rewrites a stored identity.
//!   `work create` references only repositories the caller named explicitly and
//!   that are already registered.
//!
//! Ordering guarantees: repositories by canonical common dir, worktrees by
//! canonical path, work items by creation time then id, a work item's
//! repositories by canonical common dir, a task's editors by byte order and its
//! stages by creation time then id, dependency edges by both stage ids.
//! `list_repositories` and `list_work_items` issue two statements and group in
//! memory, so listing N rows is never N+1 queries; `describe_task` issues four
//! and `describe_stage` three.

mod claim;
mod codec;
mod conn;
mod context;
mod dag;
mod defer;
mod execution;
mod finding;
mod graph;
pub(crate) use graph::validate_stage_graph_spec;
mod review;
mod schema;
mod stage;
mod status;
mod task;
mod verification;
pub use verification::ProvisionalReceipt;
pub(crate) use verification::RUN_OPERATION;
pub use verification::begin_run_request_bytes;
mod work;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use rusqlite::{Connection, TransactionBehavior, params};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::OlorError;
use crate::idempotency::IdempotencyKey;
use crate::ids::{RepositoryId, WorktreeId};
use crate::models::{
    ActorMetadata, MigrateOutcome, RegisterRepositoryRequest, RegistrationOutcome, RemoteRef,
    RepositoryDetail, RepositoryRecord, StorageSummary, WorktreeRecord,
};
use crate::time::Timestamp;

/// Schema version this binary writes and requires.
pub const SCHEMA_VERSION: i64 = 7;

pub(crate) const DEFAULT_PAGE_LIMIT: i64 = 50;
pub(crate) const MAX_PAGE_LIMIT: i64 = 200;

pub(crate) fn validate_page_limit(limit: i64) -> Result<i64, OlorError> {
    if !(1..=MAX_PAGE_LIMIT).contains(&limit) {
        return Err(OlorError::usage("limit must be between 1 and 200")
            .with_detail("field", serde_json::json!("limit")));
    }
    Ok(limit)
}

/// Encode an ordered key with its list family and resolved listing scope.
pub(crate) fn encode_scoped_page_cursor(
    kind: u8,
    scope: Option<RepositoryId>,
    key: &[u8],
) -> String {
    let mut bytes = Vec::with_capacity(key.len() + 18);
    bytes.push(kind);
    match scope {
        None => {
            bytes.push(0);
            bytes.extend_from_slice(&[0_u8; 16]);
        }
        Some(repository_id) => {
            bytes.push(1);
            bytes.extend_from_slice(&repository_id.to_blob());
        }
    }
    bytes.extend_from_slice(key);
    let encoded = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("ol2{encoded}")
}

/// Parse a scope-bound pagination cursor, checking prefix, hex format, list
/// family, and scope tag without checking whether the scope matches the caller.
pub(crate) fn parse_scoped_page_cursor(
    cursor: &str,
    kind: u8,
    key_len: usize,
) -> Result<(Option<RepositoryId>, Vec<u8>), OlorError> {
    let invalid = || {
        OlorError::usage("invalid or incompatible pagination cursor")
            .with_detail("field", serde_json::json!("cursor"))
    };
    let payload = cursor.strip_prefix("ol2").ok_or_else(invalid)?;
    if payload.len() != (key_len + 18) * 2 || !payload.is_ascii() {
        return Err(invalid());
    }
    let decoded = (0..payload.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&payload[index..index + 2], 16).map_err(|_| invalid()))
        .collect::<Result<Vec<_>, _>>()?;
    if decoded.first() != Some(&kind) {
        return Err(invalid());
    }
    let scope = match decoded.get(1) {
        Some(0) => {
            if decoded[2..18].iter().any(|byte| *byte != 0) {
                return Err(invalid());
            }
            None
        }
        Some(1) => {
            let repo = RepositoryId::from_blob(&decoded[2..18]).map_err(|_| invalid())?;
            Some(repo)
        }
        _ => return Err(invalid()),
    };
    Ok((scope, decoded[18..].to_vec()))
}

/// Decode a scope-bound pagination cursor and verify it matches `expected_scope`.
pub(crate) fn decode_scoped_page_cursor(
    cursor: &str,
    kind: u8,
    expected_scope: Option<RepositoryId>,
    key_len: usize,
) -> Result<Vec<u8>, OlorError> {
    let (scope, key) = parse_scoped_page_cursor(cursor, kind, key_len)?;
    if scope != expected_scope {
        return Err(
            OlorError::usage("pagination cursor does not match the active listing scope")
                .with_detail("field", serde_json::json!("cursor")),
        );
    }
    Ok(key)
}

/// Encode only the ordered key, tagged by list family so cursors cannot cross lists.
pub(crate) fn encode_page_cursor(kind: u8, key: &[u8]) -> String {
    let mut bytes = Vec::with_capacity(key.len() + 1);
    bytes.push(kind);
    bytes.extend_from_slice(key);
    let encoded = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    format!("ol1{encoded}")
}

/// Decode a tagged hexadecimal ordering key, rejecting malformed or foreign cursors.
pub(crate) fn decode_page_cursor(
    cursor: &str,
    kind: u8,
    key_len: usize,
) -> Result<Vec<u8>, OlorError> {
    let invalid = || {
        OlorError::usage("invalid or incompatible pagination cursor")
            .with_detail("field", serde_json::json!("cursor"))
    };
    let payload = cursor.strip_prefix("ol1").ok_or_else(invalid)?;
    if payload.len() != (key_len + 1) * 2 || !payload.is_ascii() {
        return Err(invalid());
    }
    let decoded = (0..payload.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&payload[index..index + 2], 16).map_err(|_| invalid()))
        .collect::<Result<Vec<_>, _>>()?;
    if decoded.first() != Some(&kind) {
        return Err(invalid());
    }
    Ok(decoded[1..].to_vec())
}

/// Frozen command id stored with every registration receipt. It is the
/// standalone operation discriminator compared on replay.
const REGISTER_OPERATION: &str = "repo.register";

const SQL_REPOSITORY_BY_COMMON_DIR: &str = "SELECT id, canonical_git_common_dir, created_at_ms FROM repositories \
     WHERE canonical_git_common_dir = ?1";

const SQL_REPOSITORY_BY_ID: &str =
    "SELECT id, canonical_git_common_dir, created_at_ms FROM repositories WHERE id = ?1";

const SQL_ALL_REPOSITORIES: &str = "SELECT id, canonical_git_common_dir, created_at_ms FROM repositories \
     ORDER BY canonical_git_common_dir";

const SQL_ALL_WORKTREES: &str = "SELECT id, repository_id, canonical_path, git_dir, linked, \
     branch, head_commit, registered_at_ms FROM worktrees ORDER BY canonical_path";

const SQL_WORKTREES_OF: &str = "SELECT id, repository_id, canonical_path, git_dir, linked, \
     branch, head_commit, registered_at_ms FROM worktrees \
     WHERE repository_id = ?1 ORDER BY canonical_path";

const SQL_WORKTREE_AT: &str = "SELECT id, repository_id, canonical_path, git_dir, linked, \
     branch, head_commit, registered_at_ms FROM worktrees \
     WHERE repository_id = ?1 AND canonical_path = ?2";

const SQL_WORKTREE_BY_ID: &str = "SELECT id, repository_id, canonical_path, git_dir, linked, \
     branch, head_commit, registered_at_ms FROM worktrees WHERE id = ?1";

const SQL_RECEIPT: &str =
    "SELECT operation, request_bytes, response_json FROM idempotency_keys WHERE key = ?1";

const SQL_INSERT_RECEIPT: &str = "INSERT INTO idempotency_keys \
     (key, operation, request_bytes, response_json, created_at_ms) \
     VALUES (?1, ?2, ?3, ?4, ?5)";

const SQL_UPDATE_RECEIPT: &str = "UPDATE idempotency_keys SET response_json = ?1 \
     WHERE key = ?2 AND operation = ?3 AND request_bytes = ?4";

const SQL_INSERT_REPOSITORY: &str = "INSERT INTO repositories \
     (id, canonical_git_common_dir, created_at_ms, registered_by_actor, \
      registered_by_session, registered_by_harness) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6)";

const SQL_INSERT_REMOTE: &str = "INSERT INTO repository_remotes (repository_id, name, url) \
     VALUES (?1, ?2, ?3)";

const SQL_INSERT_WORKTREE: &str = "INSERT INTO worktrees \
     (id, repository_id, canonical_path, git_dir, linked, branch, head_commit, \
      registered_at_ms) \
     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";

const SQL_REPOSITORIES_BY_REMOTE_URL: &str = "SELECT DISTINCT r.id, r.canonical_git_common_dir, \
     r.created_at_ms FROM repositories r \
     JOIN repository_remotes rm ON rm.repository_id = r.id \
     WHERE rm.url = ?1 ORDER BY r.canonical_git_common_dir";

const SQL_COUNTS: &str =
    "SELECT (SELECT COUNT(*) FROM repositories), (SELECT COUNT(*) FROM worktrees)";

/// Result of comparing the database user_version with [`SCHEMA_VERSION`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchemaState {
    /// No database file (or no schema at all).
    ///
    /// An open connection cannot reach this state: `database_presence` reports a
    /// missing file, and per the integration freeze `user_version = 0` on an
    /// existing readable file is `Older`, not uninitialised.
    NotInitialized,
    /// Exactly the supported version.
    Current,
    /// Older than supported: reads must report `migration_required`.
    Older { found: i64, required: i64 },
    /// Newer than supported: refuse with `schema_too_new`.
    Future { found: i64, supported: i64 },
}

/// Filesystem presence of the database file. Purely metadata; creates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabasePresence {
    Missing,
    Present,
}

/// Check whether the database file exists without creating anything.
pub fn database_presence(db_path: &Path) -> Result<DatabasePresence, OlorError> {
    let present = conn::present(db_path)?;
    Ok(if present {
        DatabasePresence::Present
    } else {
        DatabasePresence::Missing
    })
}

/// An open SQLite handle. Connection policy lives inside this type.
#[derive(Debug)]
pub struct Database {
    conn: Connection,
    db_path: PathBuf,
    writable: bool,
    /// Set while [`Database::read_snapshot`] owns the connection's transaction,
    /// so a nested snapshot reuses it instead of nesting `BEGIN`.
    in_snapshot: Cell<bool>,
}

/// Restores the snapshot flag even when the closure or the commit unwinds.
struct SnapshotGuard<'a>(&'a Cell<bool>);

impl Drop for SnapshotGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// A stored idempotency receipt, decoded without interpreting its payload.
struct StoredReceipt {
    operation: String,
    request_bytes: Vec<u8>,
    response_json: Vec<u8>,
}

impl Database {
    /// Open an existing database read-only. Never creates, never migrates.
    ///
    /// Missing file: `storage` error with `details.reason = "missing"`.
    /// Older schema: the caller must inspect [`Self::schema_state`] and report
    /// `migration_required` without migrating.
    pub fn open_read_only(db_path: &Path) -> Result<Self, OlorError> {
        let conn = conn::open_read_only_connection(db_path)?;
        Ok(Self {
            conn,
            db_path: db_path.to_path_buf(),
            writable: false,
            in_snapshot: Cell::new(false),
        })
    }

    /// Open for writing, creating the file/directories and migrating if needed.
    ///
    /// This is the only path allowed to create or migrate the database. An
    /// existing database is inspected read-only first, so an unsupported future
    /// schema is never opened for writing and its journal mode never changes.
    pub fn open_read_write(db_path: &Path) -> Result<Self, OlorError> {
        Self::open_read_write_with_version(db_path).map(|(db, _)| db)
    }

    fn open_read_write_with_version(db_path: &Path) -> Result<(Self, i64), OlorError> {
        conn::ensure_parent_dir(db_path)?;
        if conn::present(db_path)? {
            let existing = {
                let probe = conn::open_read_only_connection(db_path)?;
                schema::state(&probe, db_path)?
            };
            if let SchemaState::Future { found, supported } = existing {
                return Err(OlorError::schema_too_new(db_path, found, supported));
            }
        }
        let mut conn = conn::open_read_write_connection(db_path)?;
        let found = schema::ensure_schema(db_path, &mut conn)?;
        conn::enable_wal(db_path, &conn)?;
        Ok((
            Self {
                conn,
                db_path: db_path.to_path_buf(),
                writable: true,
                in_snapshot: Cell::new(false),
            },
            found,
        ))
    }

    /// Upgrade an existing database to [`SCHEMA_VERSION`] without creating a
    /// missing file or mutating ledger rows.
    ///
    /// Reuses [`Self::open_read_write_with_version`] so schema verification,
    /// collision checks, atomic rollback, and WAL activation match every write
    /// path.
    pub fn migrate_only(db_path: &Path) -> Result<MigrateOutcome, OlorError> {
        if database_presence(db_path)? == DatabasePresence::Missing {
            return Ok(MigrateOutcome {
                applied: false,
                from: None,
                to: SCHEMA_VERSION,
                reason: Some("storage_not_initialized".to_owned()),
            });
        }
        let (_db, found) = Self::open_read_write_with_version(db_path)?;
        Ok(MigrateOutcome {
            applied: found < SCHEMA_VERSION,
            from: Some(found),
            to: SCHEMA_VERSION,
            reason: None,
        })
    }

    /// Evaluate a sequence of reads in one SQLite snapshot.
    ///
    /// The transaction is deferred, so the snapshot is established by the first
    /// read and every later read inside the closure sees the same rows. Physical
    /// Git probing must already have happened outside this call. Nested calls
    /// reuse the open snapshot instead of starting a second transaction.
    pub fn read_snapshot<T>(
        &self,
        read: impl FnOnce(&Self) -> Result<T, OlorError>,
    ) -> Result<T, OlorError> {
        if self.in_snapshot.replace(true) {
            return read(self);
        }
        let _reopen = SnapshotGuard(&self.in_snapshot);
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|error| conn::sql_failure(&self.db_path, "begin a read snapshot", error))?;
        match read(self) {
            Ok(value) => {
                tx.commit().map_err(|error| {
                    conn::sql_failure(&self.db_path, "close a read snapshot", error)
                })?;
                Ok(value)
            }
            Err(error) => {
                let _ = tx.rollback();
                Err(error)
            }
        }
    }

    /// Current [`SchemaState`] of this connection, read from `PRAGMA user_version`.
    pub fn schema_state(&self) -> Result<SchemaState, OlorError> {
        schema::state(&self.conn, &self.db_path)
    }

    /// Explicit registration of a repository and its current worktree.
    ///
    /// Frozen order: idempotency lookup first (the same key with equal canonical
    /// request bytes replays the original outcome, different bytes conflict),
    /// then registry state checks, all inside one `BEGIN IMMEDIATE` transaction.
    pub fn register_repository(
        &mut self,
        request: &RegisterRepositoryRequest,
    ) -> Result<RegistrationOutcome, OlorError> {
        // 1. Revalidate the caller metadata: the DTOs are public, so their
        //    invariants are enforced again at the storage boundary.
        let actor = ActorMetadata::parse(
            request.actor.actor.clone(),
            request.actor.session.clone(),
            request.actor.harness.clone(),
        )?;
        let key = IdempotencyKey::parse(request.idempotency_key.as_str())
            .map_err(|error| OlorError::usage(error.message().to_owned()))?;
        let target = codec::Target::from_context(&request.context)?;
        // The v1 canonical bytes are part of the frozen contract and are not
        // touched by the shared mutation path.
        let request_bytes = codec::canonical_request_bytes(REGISTER_OPERATION, &actor, &target)?;
        let remotes = request.context.remotes.as_slice();

        let outcome = self.mutate_idempotent(
            REGISTER_OPERATION,
            key.as_str(),
            &request_bytes,
            |conn, db_path, now| {
                // 3-6. Identity is the canonical common dir; nothing observed is
                //      merged.
                let repository =
                    match repository_by_common_dir(conn, db_path, target.git_common_dir)? {
                        Some(record) => record,
                        None => {
                            let record = RepositoryRecord {
                                id: RepositoryId::generate(),
                                canonical_git_common_dir: target.git_common_dir.to_owned(),
                                created_at_ms: now,
                            };
                            insert_repository(conn, db_path, &record, &actor, remotes)?;
                            record
                        }
                    };

                // 7. One worktree row per (repository, canonical path); existing
                //    rows are never rewritten, and a bare repository gets no
                //    worktree row.
                if let Some(root) = target.worktree_root
                    && worktree_at(conn, db_path, repository.id, root)?.is_none()
                {
                    let record = WorktreeRecord {
                        id: WorktreeId::generate(),
                        repository_id: repository.id,
                        canonical_path: root.to_owned(),
                        git_dir: target.git_dir.to_owned(),
                        linked: target.linked,
                        branch: target.branch.map(str::to_owned),
                        head_commit: target.head_commit.map(str::to_owned),
                        registered_at_ms: now,
                    };
                    insert_worktree(conn, db_path, &record)?;
                }

                let worktrees = worktrees_of(conn, db_path, repository.id)?;
                Ok(RegistrationOutcome {
                    repository,
                    worktrees,
                    replayed: false,
                })
            },
        )?;
        let Mutation {
            mut value,
            replayed,
        } = outcome;
        value.replayed = replayed;
        Ok(value)
    }

    /// The single idempotent mutation path shared by every write verb.
    ///
    /// Order (frozen by `docs/phase-2-contract.md` §3.3): open `BEGIN IMMEDIATE`,
    /// look up the receipt **before** any ownership, state or version check,
    /// replay or conflict, capture one `now`, run the operation closure, write the
    /// response receipt, commit. Any error rolls the whole transaction back, so a
    /// failure never leaves domain rows or a success receipt behind.
    ///
    /// The closure receives the transaction's connection (never a second
    /// connection), the database path for error details, and the operation's one
    /// `now`.
    fn mutate_idempotent<T, A>(
        &mut self,
        operation: &str,
        key: &str,
        request_bytes: &[u8],
        action: A,
    ) -> Result<Mutation<T>, OlorError>
    where
        T: Serialize + DeserializeOwned,
        A: FnOnce(&Connection, &Path, Timestamp) -> Result<T, OlorError>,
    {
        if !self.writable {
            return Err(OlorError::internal(
                "mutations require a read-write database handle",
            ));
        }
        let db_path = self.db_path.clone();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| conn::sql_failure(&db_path, "begin an idempotent mutation", error))?;

        // Receipt before state: the same key with equal canonical bytes replays
        // the original outcome even when the current state would now fail.
        if let Some(stored) = receipt(&tx, &db_path, key)? {
            if stored.operation != operation || stored.request_bytes != request_bytes {
                let _ = tx.rollback();
                return Err(OlorError::idempotency_conflict(
                    key,
                    &stored.operation,
                    operation,
                ));
            }
            let value = decode_receipt(&stored)?;
            let _ = tx.rollback();
            return Ok(Mutation {
                value,
                replayed: true,
            });
        }

        let now = Timestamp::now()?;
        let value = action(&tx, &db_path, now)?;
        let response_json = serde_json::to_vec(&value).map_err(|error| {
            OlorError::internal(format!(
                "mutation response could not be serialized: {error}"
            ))
        })?;

        insert_receipt(
            &tx,
            &db_path,
            key,
            operation,
            request_bytes,
            &response_json,
            now.unix_millis(),
        )?;
        tx.commit()
            .map_err(|error| conn::sql_failure(&db_path, "commit a mutation", error))?;
        Ok(Mutation {
            value,
            replayed: false,
        })
    }

    /// Look up a repository by canonical `git-common-dir`.
    pub fn lookup_repository_by_common_dir(
        &self,
        canonical_git_common_dir: &str,
    ) -> Result<Option<RepositoryRecord>, OlorError> {
        repository_by_common_dir(&self.conn, &self.db_path, canonical_git_common_dir)
    }

    /// One repository plus its worktrees. `not_found` when the id is unknown.
    ///
    /// Both statements run inside one read snapshot, so a concurrent
    /// registration cannot make the detail describe two different instants.
    pub fn describe_repository(
        &self,
        repository: RepositoryId,
    ) -> Result<RepositoryDetail, OlorError> {
        self.read_snapshot(|db| {
            let record = repository_by_id(&db.conn, &db.db_path, repository)?
                .ok_or_else(|| OlorError::not_found(RepositoryId::ENTITY, repository))?;
            let worktrees = worktrees_of(&db.conn, &db.db_path, record.id)?;
            Ok(RepositoryDetail {
                repository: record,
                worktrees,
            })
        })
    }

    /// All repositories with their worktrees, sorted by canonical common dir.
    ///
    /// Two statements, grouped in memory and read from one snapshot: no
    /// per-repository query loop, and a concurrent registration cannot appear
    /// half-way through the listing.
    pub fn list_repositories(&self) -> Result<Vec<RepositoryDetail>, OlorError> {
        self.read_snapshot(|db| {
            let repositories = all_repositories(&db.conn, &db.db_path)?;
            let mut grouped = all_worktrees_grouped(&db.conn, &db.db_path)?;
            Ok(repositories
                .into_iter()
                .map(|repository| {
                    let worktrees = grouped.remove(&repository.id).unwrap_or_default();
                    RepositoryDetail {
                        repository,
                        worktrees,
                    }
                })
                .collect())
        })
    }

    /// Worktrees of one repository, sorted by canonical path.
    pub fn list_worktrees(
        &self,
        repository: RepositoryId,
    ) -> Result<Vec<WorktreeRecord>, OlorError> {
        worktrees_of(&self.conn, &self.db_path, repository)
    }

    /// One worktree by repository and canonical path.
    pub fn find_worktree(
        &self,
        repository: RepositoryId,
        canonical_path: &str,
    ) -> Result<Option<WorktreeRecord>, OlorError> {
        worktree_at(&self.conn, &self.db_path, repository, canonical_path)
    }

    /// Repositories whose stored remotes include `url` (candidate evidence only).
    pub fn find_repositories_by_remote_url(
        &self,
        url: &str,
    ) -> Result<Vec<RepositoryRecord>, OlorError> {
        let mut statement = self
            .conn
            .prepare(SQL_REPOSITORIES_BY_REMOTE_URL)
            .map_err(|error| {
                conn::sql_failure(&self.db_path, "prepare a remote-url lookup", error)
            })?;
        let mut rows = statement.query(params![url]).map_err(|error| {
            conn::sql_failure(&self.db_path, "read repositories by remote url", error)
        })?;
        let mut records = Vec::new();
        while let Some(row) = rows.next().map_err(|error| {
            conn::sql_failure(&self.db_path, "read repositories by remote url", error)
        })? {
            records.push(codec::repository_record(row)?);
        }
        Ok(records)
    }

    /// Real row counts plus schema version for read-only status.
    pub fn summary(&self) -> Result<StorageSummary, OlorError> {
        let schema_version = schema::user_version(&self.conn, &self.db_path)?;
        let (repositories, worktrees) = self
            .conn
            .query_row(SQL_COUNTS, [], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })
            .map_err(|error| conn::sql_failure(&self.db_path, "count registry rows", error))?;
        Ok(StorageSummary {
            db_path: crate::models::path_to_text(&self.db_path)?,
            schema_version,
            repositories,
            worktrees,
        })
    }
}

/// Result of one idempotent mutation: the response value plus its replay flag.
/// A replay wrote nothing; the original transaction already committed.
pub(crate) struct Mutation<T> {
    pub(crate) value: T,
    pub(crate) replayed: bool,
}

/// Decode a stored receipt into the original response, for a replay.
fn decode_receipt<T: DeserializeOwned>(stored: &StoredReceipt) -> Result<T, OlorError> {
    serde_json::from_slice(&stored.response_json).map_err(|error| {
        OlorError::invalid_persisted_data(format!(
            "stored idempotency receipt cannot be decoded: {error}"
        ))
        .with_detail("table", serde_json::json!("idempotency_keys"))
        .with_detail("column", serde_json::json!("response_json"))
        .with_detail("reason", serde_json::json!("undecodable_receipt"))
    })
}

fn receipt(
    conn: &Connection,
    db_path: &Path,
    key: &str,
) -> Result<Option<StoredReceipt>, OlorError> {
    let mut statement = conn
        .prepare(SQL_RECEIPT)
        .map_err(|error| conn::sql_failure(db_path, "prepare an idempotency lookup", error))?;
    let mut rows = statement
        .query(params![key])
        .map_err(|error| conn::sql_failure(db_path, "read an idempotency receipt", error))?;
    let row = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "read an idempotency receipt", error))?;
    match row {
        Some(row) => Ok(Some(StoredReceipt {
            operation: codec::text(row, "idempotency_keys", "operation")?,
            request_bytes: codec::blob(row, "idempotency_keys", "request_bytes")?,
            response_json: codec::blob(row, "idempotency_keys", "response_json")?,
        })),
        None => Ok(None),
    }
}

/// Two-phase receipt finalizer used by the explicit runner.
///
/// The provisional receipt is committed by the reservation transaction; the
/// completion transaction verifies that the same key, operation and canonical
/// request bytes still describe it and replaces only `response_json`. It must be
/// called with the *completion* transaction's connection, so the run row and
/// its receipt commit atomically. `mutate_idempotent` cannot do this: it replays
/// any existing receipt and only ever inserts.
pub(super) fn finalize_provisional_receipt(
    conn: &Connection,
    db_path: &Path,
    key: &str,
    operation: &str,
    request_bytes: &[u8],
    response_json: &[u8],
) -> Result<(), OlorError> {
    let stored = receipt(conn, db_path, key)?.ok_or_else(|| {
        OlorError::internal("the provisional receipt disappeared before finalization")
    })?;
    if stored.operation != operation || stored.request_bytes != request_bytes {
        return Err(OlorError::idempotency_conflict(
            key,
            &stored.operation,
            operation,
        ));
    }
    let changed = conn
        .execute(
            SQL_UPDATE_RECEIPT,
            params![
                response_json.to_vec(),
                key,
                operation,
                request_bytes.to_vec()
            ],
        )
        .map_err(|error| conn::sql_failure(db_path, "finalize a provisional receipt", error))?;
    if changed != 1 {
        return Err(OlorError::internal(
            "the provisional receipt could not be finalized exactly once",
        ));
    }
    Ok(())
}

fn insert_receipt(
    conn: &Connection,
    db_path: &Path,
    key: &str,
    operation: &str,
    request_bytes: &[u8],
    response_json: &[u8],
    created_at_ms: i64,
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_RECEIPT,
        params![
            key,
            operation,
            request_bytes.to_vec(),
            response_json.to_vec(),
            created_at_ms
        ],
    )
    .map(|_| ())
    .map_err(|error| conn::sql_failure(db_path, "record an idempotency receipt", error))
}

fn repository_by_common_dir(
    conn: &Connection,
    db_path: &Path,
    canonical_git_common_dir: &str,
) -> Result<Option<RepositoryRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_REPOSITORY_BY_COMMON_DIR)
        .map_err(|error| {
            conn::sql_failure(db_path, "prepare a repository lookup by common dir", error)
        })?;
    let mut rows = statement
        .query(params![canonical_git_common_dir])
        .map_err(|error| conn::sql_failure(db_path, "read a repository by common dir", error))?;
    let row = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "read a repository by common dir", error))?;
    match row {
        Some(row) => Ok(Some(codec::repository_record(row)?)),
        None => Ok(None),
    }
}

pub(super) fn repository_by_id(
    conn: &Connection,
    db_path: &Path,
    repository: RepositoryId,
) -> Result<Option<RepositoryRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_REPOSITORY_BY_ID)
        .map_err(|error| conn::sql_failure(db_path, "prepare a repository lookup", error))?;
    let mut rows = statement
        .query(params![repository.to_blob().to_vec()])
        .map_err(|error| conn::sql_failure(db_path, "read a repository by id", error))?;
    let row = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "read a repository by id", error))?;
    match row {
        Some(row) => Ok(Some(codec::repository_record(row)?)),
        None => Ok(None),
    }
}

fn all_repositories(conn: &Connection, db_path: &Path) -> Result<Vec<RepositoryRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_ALL_REPOSITORIES)
        .map_err(|error| conn::sql_failure(db_path, "prepare a repository listing", error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| conn::sql_failure(db_path, "list repositories", error))?;
    let mut records = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "list repositories", error))?
    {
        records.push(codec::repository_record(row)?);
    }
    Ok(records)
}

fn all_worktrees_grouped(
    conn: &Connection,
    db_path: &Path,
) -> Result<HashMap<RepositoryId, Vec<WorktreeRecord>>, OlorError> {
    let mut statement = conn
        .prepare(SQL_ALL_WORKTREES)
        .map_err(|error| conn::sql_failure(db_path, "prepare a worktree listing", error))?;
    let mut rows = statement
        .query([])
        .map_err(|error| conn::sql_failure(db_path, "list worktrees", error))?;
    let mut grouped: HashMap<RepositoryId, Vec<WorktreeRecord>> = HashMap::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "list worktrees", error))?
    {
        let record = codec::worktree_record(row)?;
        grouped
            .entry(record.repository_id)
            .or_default()
            .push(record);
    }
    Ok(grouped)
}

fn worktrees_of(
    conn: &Connection,
    db_path: &Path,
    repository: RepositoryId,
) -> Result<Vec<WorktreeRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_WORKTREES_OF)
        .map_err(|error| conn::sql_failure(db_path, "prepare a worktree listing", error))?;
    let mut rows = statement
        .query(params![repository.to_blob().to_vec()])
        .map_err(|error| conn::sql_failure(db_path, "list worktrees", error))?;
    let mut records = Vec::new();
    while let Some(row) = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "list worktrees", error))?
    {
        records.push(codec::worktree_record(row)?);
    }
    Ok(records)
}

fn worktree_at(
    conn: &Connection,
    db_path: &Path,
    repository: RepositoryId,
    canonical_path: &str,
) -> Result<Option<WorktreeRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_WORKTREE_AT)
        .map_err(|error| conn::sql_failure(db_path, "prepare a worktree lookup", error))?;
    let mut rows = statement
        .query(params![repository.to_blob().to_vec(), canonical_path])
        .map_err(|error| conn::sql_failure(db_path, "read a worktree by path", error))?;
    let row = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "read a worktree by path", error))?;
    match row {
        Some(row) => Ok(Some(codec::worktree_record(row)?)),
        None => Ok(None),
    }
}

pub(super) fn worktree_by_id(
    conn: &Connection,
    db_path: &Path,
    worktree: WorktreeId,
) -> Result<Option<WorktreeRecord>, OlorError> {
    let mut statement = conn
        .prepare(SQL_WORKTREE_BY_ID)
        .map_err(|error| conn::sql_failure(db_path, "prepare a worktree lookup by id", error))?;
    let mut rows = statement
        .query(params![worktree.to_blob().to_vec()])
        .map_err(|error| conn::sql_failure(db_path, "read a worktree by id", error))?;
    let row = rows
        .next()
        .map_err(|error| conn::sql_failure(db_path, "read a worktree by id", error))?;
    match row {
        Some(row) => Ok(Some(codec::worktree_record(row)?)),
        None => Ok(None),
    }
}

fn insert_repository(
    conn: &Connection,
    db_path: &Path,
    record: &RepositoryRecord,
    actor: &ActorMetadata,
    remotes: &[RemoteRef],
) -> Result<(), OlorError> {
    conn.execute(
        SQL_INSERT_REPOSITORY,
        params![
            record.id.to_blob().to_vec(),
            record.canonical_git_common_dir,
            record.created_at_ms.unix_millis(),
            actor.actor,
            actor.session,
            actor.harness
        ],
    )
    .map_err(|error| conn::sql_failure(db_path, "insert a repository", error))?;
    insert_remotes(conn, db_path, record.id, remotes)
}

/// Persist remote hints once, sorted by name and deduplicated by name.
///
/// Remotes are clues, never identity. An entry without a name or URL cannot be
/// stored truthfully, so it is skipped instead of aborting a registration the
/// caller already asked for. URLs are sanitized here as well as in discovery,
/// because the request DTO is public: credentials in the userinfo and URL
/// query/fragment never reach the database.
fn insert_remotes(
    conn: &Connection,
    db_path: &Path,
    repository: RepositoryId,
    remotes: &[RemoteRef],
) -> Result<(), OlorError> {
    let mut candidates: Vec<&RemoteRef> = remotes
        .iter()
        .filter(|remote| !remote.name.is_empty() && !remote.url.is_empty())
        .collect();
    candidates.sort_by(|left, right| {
        left.name
            .cmp(&right.name)
            .then_with(|| left.url.cmp(&right.url))
    });
    let mut seen: HashSet<&str> = HashSet::new();
    for remote in candidates {
        if !seen.insert(remote.name.as_str()) {
            continue;
        }
        conn.execute(
            SQL_INSERT_REMOTE,
            params![
                repository.to_blob().to_vec(),
                remote.name,
                crate::models::sanitize_remote_url(&remote.url)
            ],
        )
        .map_err(|error| conn::sql_failure(db_path, "insert a repository remote", error))?;
    }
    Ok(())
}

fn insert_worktree(
    conn: &Connection,
    db_path: &Path,
    record: &WorktreeRecord,
) -> Result<(), OlorError> {
    let linked = if record.linked { 1_i64 } else { 0_i64 };
    conn.execute(
        SQL_INSERT_WORKTREE,
        params![
            record.id.to_blob().to_vec(),
            record.repository_id.to_blob().to_vec(),
            record.canonical_path,
            record.git_dir,
            linked,
            record.branch,
            record.head_commit,
            record.registered_at_ms.unix_millis()
        ],
    )
    .map(|_| ())
    .map_err(|error| conn::sql_failure(db_path, "insert a worktree", error))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use super::*;

    fn scratch(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.subsec_nanos())
            .unwrap_or_default();
        let path = std::env::temp_dir().join(format!(
            "olorin-storage-unit-{label}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        path
    }

    #[test]
    fn write_connections_enforce_foreign_keys_wal_and_a_bounded_timeout() {
        let dir = scratch("write-policy");
        let db_path = dir.join("olorin.sqlite3");
        let db = Database::open_read_write(&db_path).expect("write path opens");

        let foreign_keys: i64 = db
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(foreign_keys, 1, "foreign keys must be enforced");

        let journal: String = db
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(journal.to_lowercase(), "wal");

        let busy: i64 = db
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(busy, 5_000);

        // Enforcement is real: an orphan worktree row is rejected by SQLite.
        let error = db
            .conn
            .execute(
                "INSERT INTO worktrees (id, repository_id, canonical_path, git_dir, linked, \
                 branch, head_commit, registered_at_ms) VALUES (?1, ?2, ?3, ?4, 0, NULL, NULL, 0)",
                params![
                    vec![0_u8; 16],
                    vec![1_u8; 16],
                    "/tmp/orphan",
                    "/tmp/orphan/.git"
                ],
            )
            .expect_err("a worktree without a repository must be rejected");
        assert!(
            error.to_string().to_lowercase().contains("foreign key"),
            "unexpected error: {error}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn read_connections_are_query_only_and_leave_the_journal_mode_alone() {
        let dir = scratch("read-policy");
        let db_path = dir.join("olorin.sqlite3");
        drop(Database::open_read_write(&db_path).expect("write path opens"));

        // A plain database keeps the default rollback journal.
        let plain_path = dir.join("plain.sqlite3");
        {
            let plain = Connection::open(&plain_path).expect("plain database");
            plain
                .execute_batch("CREATE TABLE legacy (value TEXT);")
                .expect("legacy schema");
        }

        let db = Database::open_read_only(&db_path).expect("read path opens");
        let query_only: i64 = db
            .conn
            .query_row("PRAGMA query_only", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(query_only, 1);
        let foreign_keys: i64 = db
            .conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(foreign_keys, 1, "read handles also enforce foreign keys");
        let busy: i64 = db
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(busy, 5_000);

        let error = db
            .conn
            .execute(
                "INSERT INTO idempotency_keys (key, operation, request_bytes, response_json, \
                 created_at_ms) VALUES ('k', 'op', x'00', x'00', 0)",
                [],
            )
            .expect_err("a query-only handle cannot write");
        assert!(
            error.to_string().to_lowercase().contains("readonly"),
            "unexpected error: {error}"
        );
        drop(db);

        let plain = Database::open_read_only(&plain_path).expect("plain read path opens");
        let journal: String = plain
            .conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("pragma");
        assert_eq!(journal.to_lowercase(), "delete", "reads must not set WAL");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_first_wal_transition_waits_out_a_concurrent_lock_holder() {
        let dir = scratch("wal-busy");
        let db_path = dir.join("olorin.sqlite3");

        // A rollback-journal database where the only remaining work is the WAL
        // switch itself: the transition this test targets.
        let holder = Connection::open(&db_path).expect("holder connection");
        holder
            .execute_batch("CREATE TABLE holder_marker (value TEXT);")
            .expect("prepare a foreign schema");
        let mode: String = holder
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");
        assert_eq!(mode.to_lowercase(), "delete");
        holder
            .execute_batch("BEGIN IMMEDIATE")
            .expect("hold a reserved lock");

        // Release the lock well inside the bounded window but after the switch
        // has been attempted at least once. SQLite does not consult the busy
        // handler for a journal-mode transition, so without an explicit wait
        // this opener fails immediately with SQLITE_BUSY.
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            holder.execute_batch("COMMIT").expect("release the lock");
        });

        let opener = Connection::open(&db_path).expect("opener connection");
        opener
            .busy_timeout(super::conn::BUSY_TIMEOUT)
            .expect("busy timeout");
        super::conn::enable_wal(&db_path, &opener)
            .expect("the bounded wait must outlast the concurrent lock holder");
        release.join().expect("releaser thread");

        let mode: String = opener
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");
        assert_eq!(mode.to_lowercase(), "wal");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn schema_state_never_reports_not_initialized_for_an_open_database() {
        let dir = scratch("state");
        let db_path = dir.join("olorin.sqlite3");
        let db = Database::open_read_write(&db_path).expect("write path opens");
        assert_eq!(db.schema_state().expect("state"), SchemaState::Current);

        let missing = Database::open_read_only(&dir.join("absent.sqlite3"));
        let error = missing.expect_err("a missing file has no handle");
        assert_eq!(error.code(), crate::error::ErrorCode::Storage);

        let _ = fs::remove_dir_all(&dir);
    }
}
