# Olorin — implementation contract (Foundation)

**Status:** frozen for the Foundation milestone. Every lane implements against
this document; the parent integrator is the only writer of the shared files
listed in §2. A lane that believes the contract is wrong reports a gap instead
of editing around it.

**Authority:** `docs/spec/olorin.md` (product) prevails; `docs/architecture.md`
explains the reasoning; the approved plan
`.agents/plans/2026-11-18T02-48-06-961Z-olorin-funda-o-com-implementa-o-paralela.md`
defines scope and sequencing. This document only freezes *how* the Foundation
is implemented, so three lanes can work without touching each other's code.

**Scope of the milestone:** one-package Rust workspace, synchronous `olor`
binary, shared types, SQLite registry with a v1 migration, read-only Git
discovery, explicit repository registration, read-only status/inspection. **Not**
in scope: work items, tasks, stages, DAGs, claims, attempts, reviews, findings,
evidence, execution verbs, packaging, human-readable output.

> Current schema progression is v1–v6. All three additive v6 side tables
> specified in [phase-6-contract.md](phase-6-contract.md) (`attempt_blockers`,
> `attempt_evidence_waivers`, and `evidence_artifacts`) are wired in v0.3.0 /
> schema v6: blocker rows are inserted atomically with blocked attempts,
> waivers are recorded in successful submit transactions, and artifact metadata
> is inserted beside immutable evidence rows.

---

## Integration freeze — normative corrections to scaffold

These corrections take precedence over older examples below.

- `--db-path` is an optional override for all commands that use storage, including `repo register`. Resolve the same absolute XDG state directory/HOME fallback for read and write. An empty or relative XDG state directory is ignored. `worktree inspect` does not resolve a database. Explicit registration, not an explicit override, grants write intent.
- `status` succeeds for a missing file only (uninitialized); an existing older/future version returns the structured `migration_required` / `schema_too_new` error (exit 6), like other reads. `user_version = 0` on an existing readable file is older. Permission, malformed storage and unavailable WAL coordination are not absence. Reads never migrate. Do not change journal mode on an unsupported future database.
- Storage adds `pub fn read_snapshot<T>(&self, read: impl FnOnce(&Self) -> Result<T, OlorError>) -> Result<T, OlorError>` for composing multi-query read-only commands with one stable SQLite snapshot. Physical Git probing is done before entering it. Read and write connections both enable foreign-key enforcement locally, outside any transaction; only writes set WAL.
- Replay must produce identical wire JSON. `RegistrationOutcome.replayed` is internal and skipped by serde. Fingerprint the explicit operation, validated actor/session/harness and canonical local Git target identity (kind, common Git dir, and for worktrees root and Git dir). Do not fingerprint observed HEAD, branch, or remotes: a retry after a commit/config change must replay the original snapshot. Equivalent nested paths of the same checkout are the same target. Another checkout with the same key conflicts. Compare standalone operation discriminator as well. Revalidate caller metadata at the storage boundary because its DTO is public.
- Git child processes use the requested path rather than inherited repository-local Git environment overrides, and forbid lazy object fetching (`GIT_NO_LAZY_FETCH=1`). Use fixed argv and `git -C`, no shell. Do not emit raw Git stderr that could contain untrusted config. Remote strings are hints only; strip URL authority credentials and URL query/fragment before returning or persisting, and document that URLs can contain sensitive path components.
- Registry records are insert-only in Foundation; future metadata edits will add an explicit versioned write contract. Source paths and dependency versions in `Cargo.lock` remain unchanged by module lanes.

## 1. What is frozen versus what is free

| Frozen | Free (lane-owned) |
|---|---|
| Public signatures listed in §9–§13 | Private helpers, submodules, SQL statements |
| DTO field names, types, JSON tags | Query strategy, transaction decomposition |
| Error codes, exit codes, `details` keys | Message wording (must stay truthful) |
| Schema v1 tables/columns/constraints | Indexes beyond the listed ones (must be justified) |
| Command spellings, flags, `command` ids | Help text wording |
| Ordering guarantees and validation order | Internal data structures |

Adding a *new* public function to a lane module is allowed (it is that lane's
file). Changing a frozen signature, DTO field, code, exit code or table is a
contract gap: report it to the parent.

---

## 2. Ownership map

Single writer per file. The parent applies lane work **serially**; no two lanes
edit the checkout concurrently.

| Path | Owner | Notes |
|---|---|---|
| `Cargo.toml`, `Cargo.lock` | parent | dependencies are frozen (§3) |
| `Makefile`, `README.md`, `.gitignore` | parent | |
| `docs/**`, `.agents/**` | parent | this contract included |
| `src/lib.rs`, `src/main.rs` | parent | module list, `run_cli` |
| `src/error.rs`, `src/ids.rs`, `src/version.rs`, `src/time.rs`, `src/idempotency.rs`, `src/models.rs`, `src/output.rs` | parent | shared contract types |
| `src/storage/**` | storage lane | replace stub bodies; may add submodules |
| `src/discovery/**` | discovery lane | replace stub body; may add submodules |
| `src/status.rs` | CLI/status lane | replace stub bodies |
| `src/cli/**` | CLI/status lane | replace dispatch; may add submodules |
| `tests/foundation_storage.rs` | storage lane | new files only |
| `tests/discovery_git.rs` | discovery lane | new files only |
| `tests/foundation_cli.rs` | CLI/status lane | new files only |

No lane runs `git init`, creates worktrees, commits, pushes, or adds
dependencies. New dependencies require the parent (and a documented
justification in §3).

---

## 3. Package and dependencies

```toml
[workspace]
members = ["."]
resolver = "3"

[package]
name = "olorin"
version = "0.1.0"
edition = "2024"
rust-version = "1.100"
publish = false
```

| Crate | Features | Why |
|---|---|---|
| `rusqlite` | `bundled` | the only persistent store; bundled SQLite avoids system-variant drift |
| `serde`, `serde_json` | `derive` | canonical request bytes and the JSON envelope |
| `clap` | `derive` | the frozen command surface |
| `uuid` | `v7` | UUIDv7 identifiers |
| ~~`thiserror`~~ | — | not needed: the typed error is hand-written and `Display`-implemented |

No async runtime, no `chrono`/`time`, no `anyhow`, no logging framework, no
HTTP client, no `tempfile` at runtime (`tempfile` may be a dev-dependency only if
a lane proves it cannot be avoided — prefer `std::env::temp_dir` + unique names).

`[lints.cargo] unused_dependencies = "allow"` exists because `rusqlite` is
declared now and first used by the storage lane; the manifest is frozen.

`src/lib.rs` sets `#![deny(missing_debug_implementations)]`: any new public type
needs `#[derive(Debug)]` (or a manual `Debug`).

---

## 4. Module layout

```
src/main.rs            thin: olorin::run_cli(env::args_os())
src/lib.rs             module list + run_cli
src/error.rs           ErrorCode, NextAction, OlorError
src/ids.rs             RepositoryId, WorktreeId
src/version.rs         Version, Generation
src/time.rs            Timestamp
src/idempotency.rs     IdempotencyKey
src/models.rs          shared DTOs (Git, registry, status, requests, outcomes)
src/output.rs          SuccessDocument, ErrorDocument, render
src/storage/mod.rs     storage lane
src/discovery/mod.rs   discovery lane
src/status.rs          CLI/status lane
src/cli/mod.rs         CLI/status lane
```

Dependency direction, enforced by reading imports rather than by crates:
`cli → {status, storage, discovery, models, error, output}`,
`status → {storage, discovery, models, error}`,
`storage → {models, ids, version, time, idempotency, error}`,
`discovery → {models, error}`. **`discovery` must never import `storage`.** A
reviewer can prove the "discovery never opens SQLite" rule with:

```sh
rg -n "rusqlite|crate::storage|storage::|Database|sqlite" src/discovery/   # no matches
```

`OlorError::storage(…)` *is* used by discovery: it is the shared error
constructor for filesystem/IO failures (exit 6), defined in `src/error.rs`, not
the storage module. The check above distinguishes the two.

---

## 5. Identifiers

One private-field newtype per entity, over `uuid::Uuid`, `Copy`. Foundation
defines exactly two: `RepositoryId` and `WorktreeId`. Later milestones add their
own entity ids with the same macro and their own distinct type; there is no
generic `Id<T>`, no `DagId`, no `ClaimId` yet.

| Type | Text prefix | JSON | SQLite | `ENTITY` |
|---|---|---|---|---|
| `RepositoryId` | `repo_` | `"repo_<uuid>"` | `BLOB` 16 bytes | `repository` |
| `WorktreeId` | `wt_` | `"wt_<uuid>"` | `BLOB` 16 bytes | `worktree` |

Rules:

* generation: `Uuid::now_v7()`; UUID ordering is never causal or execution order;
* text form: prefix + canonical **lowercase hyphenated** UUID (36 chars);
  parsing rejects any other prefix, any other UUID layout (simple/braced/URN),
  uppercase, trailing characters, and wrong prefixes;
* parsing accepts any 128-bit UUID (a v4 persisted by hand is not rejected);
  generation always produces v7;
* BLOB form: `[u8; 16]`; decoding rejects any other length with
  `invalid_persisted_data` at the storage boundary;
* serde: string in, validated string out; derives never bypass validation;
* SQLite cannot distinguish `repo_` from `wt_` blobs. Cross-table misuse is
  prevented by code and by the per-table constraints, not by the blob itself.

---

## 6. Counters, timestamps, caller keys

**`Version` and `Generation`** are distinct newtypes over `NonZeroI64`:
`new`/`from_db` reject `0` and every negative value, `checked_next` returns an
error on `i64::MAX` instead of wrapping, `INITIAL == 1`, JSON is a plain number,
SQLite is `INTEGER`. Foundation defines them but no foundation record carries
one yet — they exist because the contract for idempotent canonical requests and
the version matrix already names them, and lanes must not invent a second
counter type later.

**`Timestamp`** is milliseconds since the Unix epoch, UTC
(`from_unix_millis`, `unix_millis`, `now`). Every JSON field carrying one is
suffixed `_ms`. There is no calendar formatting and no `Duration` type yet.
`Timestamp::now()` is called **once per operation** by the storage write path.

**`IdempotencyKey`** is opaque caller text: 1–200 bytes, no control characters,
no leading/trailing whitespace, never derived from content, not a UUID and not an
entity id. It is part of the command surface (`--idempotency-key`), stored as
`TEXT` in the global idempotency table.

---

## 7. Error contract

`ErrorCode` (`serde(rename_all = "snake_case")`) and exit codes:

| code | exit | meaning |
|---|---|---|
| `usage` | 2 | invalid flags/values, unregistrable path, invalid id text |
| `not_found` | 3 | unknown entity id, missing path |
| `conflict` | 4 | idempotency-key reuse with different bytes; stale write (later milestones) |
| `ambiguous` | 4 | more than one registry match where one is required (no foundation command returns it yet) |
| `invalid_transition` | 5 | transition not allowed in current state (later milestones) |
| `storage` | 6 | SQLite/IO failure, unopenable database, file system error during discovery |
| `migration_required` | 6 | database schema older than this binary; only an explicit write path migrates |
| `schema_too_new` | 6 | database written by a newer binary |
| `invalid_persisted_data` | 6 | stored row violates the domain contract (corruption, not user error) |
| `not_implemented` | 7 | operation belongs to a later milestone |
| `internal` | 8 | bug or unexpected invariant violation |

Error JSON body (always these four keys, in this order):

```json
{"code":"conflict","message":"...","details":{...},"next_actions":[{"code":"new-key","hint":"..."}]}
```

`details` is an object (possibly `{}`), `next_actions` an array (possibly `[]`).
Frozen `details` keys:

| situation | keys |
|---|---|
| `not_found` entity | `entity`, `id` (or `path`) |
| idempotency conflict | `idempotency_key`, `stored_operation`, `requested_operation` |
| `migration_required` | `db_path`, `found_version`, `required_version` |
| `schema_too_new` | `db_path`, `found_version`, `supported_version` |
| `storage` | `db_path` and/or `path`, plus `reason` where known |
| `invalid_persisted_data` | `table`, `column`/`row` where known, `reason` |
| `not_implemented` | `operation` (the frozen `command` id) |

Messages are human text and may change; codes, exit codes and `details` keys may
not. No panic reaches the CLI boundary: an unwinding bug is a bug, not an error
strategy.

---

## 8. Output contract

Exactly one JSON document per invocation on **stdout**, nothing else on stdout,
stderr empty unless the process itself is broken:

```json
{"schema_version":1,"ok":true,"command":"status","result":{...}}
{"schema_version":1,"ok":false,"command":"repo.register","error":{"code":"...","message":"...","details":{},"next_actions":[]}}
```

* `schema_version` is the envelope version (`output::ENVELOPE_SCHEMA_VERSION`),
  independent of the database schema version;
* `command` is the frozen dotted id; it is `null` only when argument parsing
  failed before an operation was identified;
* `result` appears only on success, `error` only on failure;
* exit code = `ErrorCode::exit_code()` (0 on success);
* `--help`/`--version` print clap text to stdout and exit 0 (they are not data
  commands);
* `Option` fields are always present as `null`; nothing uses
  `skip_serializing_if`, so the wire shape and canonical request bytes are
  stable.

---

## 9. Shared DTOs (exact)

These are the only types crossing lane boundaries; see `src/models.rs` for the
compiled definition.

```rust
pub struct ActorMetadata { pub actor: String, pub session: Option<String>, pub harness: Option<String> }
impl ActorMetadata { pub fn parse(actor: impl Into<String>, session: Option<String>, harness: Option<String>) -> Result<Self, OlorError>; }

pub fn path_to_text(path: &Path) -> Result<String, OlorError>;

/// Shared by discovery (returning) and storage (persisting): strip URL userinfo
/// and query/fragment; keep paths and scp-style URLs untouched.
pub fn sanitize_remote_url(url: &str) -> String;

pub struct RemoteRef { pub name: String, pub url: String }

#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GitLocation {
    Worktree { root: String, git_dir: String, git_common_dir: String, linked: bool,
               branch: Option<String>, head_commit: Option<String> },
    Bare { git_dir: String, head_commit: Option<String> },
    NotGit,
}

pub struct PhysicalGitContext { pub input_path: String, pub location: GitLocation, pub remotes: Vec<RemoteRef> }
impl PhysicalGitContext {
    pub fn git_common_dir(&self) -> Option<&str>;
    pub fn git_dir(&self) -> Option<&str>;
    pub fn worktree_root(&self) -> Option<&str>;
    pub fn is_bare(&self) -> bool;
    pub fn is_linked_worktree(&self) -> bool;
    pub fn is_registrable(&self) -> bool;
    pub fn remote_urls(&self) -> impl Iterator<Item = &str>;
}

pub struct RepositoryRecord { pub id: RepositoryId, pub canonical_git_common_dir: String, pub created_at_ms: Timestamp }
pub struct WorktreeRecord {
    pub id: WorktreeId, pub repository_id: RepositoryId, pub canonical_path: String,
    pub git_dir: String, pub linked: bool, pub branch: Option<String>,
    pub head_commit: Option<String>, pub registered_at_ms: Timestamp,
}
pub struct RegisterRepositoryRequest { pub idempotency_key: IdempotencyKey, pub actor: ActorMetadata, pub context: PhysicalGitContext }
pub struct RegistrationOutcome { pub repository: RepositoryRecord, pub worktrees: Vec<WorktreeRecord>, pub replayed: bool }
pub struct RepositoryDetail { pub repository: RepositoryRecord, pub worktrees: Vec<WorktreeRecord> }
pub struct RepositoryList { pub repositories: Vec<RepositoryDetail> }
pub struct StorageSummary { pub db_path: String, pub schema_version: i64, pub repositories: i64, pub worktrees: i64 }

#[serde(tag = "state", rename_all = "snake_case")]
// `MigrationRequired`/`SchemaTooNew` are reserved: the Integration freeze makes
// `status` fail with the structured error instead, so Foundation never produces
// them. They stay frozen here for the milestone that reintroduces the payload.
pub enum StorageStatus {
    NotInitialized { db_path: String },
    Current { db_path: String, schema_version: i64, repositories: i64, worktrees: i64 },
    MigrationRequired { db_path: String, found_version: i64, required_version: i64 },
    SchemaTooNew { db_path: String, found_version: i64, supported_version: i64 },
}

#[serde(tag = "state", rename_all = "snake_case")]
pub enum ContextResolution {
    Unavailable { reason: String },
    Unregistered,
    Registered { repository: RepositoryRecord, worktree: Option<WorktreeRecord>, worktrees: Vec<WorktreeRecord> },
    NeedsSelection { candidates: Vec<ContextCandidate> },
}

pub struct ContextCandidate {
    pub repository: RepositoryRecord,
    pub matched_remote_urls: Vec<String>,   // sorted, deduplicated
    pub worktrees: Vec<WorktreeRecord>,
}

pub struct WorkflowStatus { pub implemented: bool }
pub struct StatusReport { pub git: PhysicalGitContext, pub context: ContextResolution, pub storage: StorageStatus, pub workflow: WorkflowStatus }
pub struct RepositoryInspection { pub git: PhysicalGitContext, pub context: ContextResolution }
```

All text paths in DTOs are **canonical absolute UTF-8** (`fs::canonicalize`
result). Non-UTF-8 paths are a `usage` error, never a lossy conversion.

`RegistrationOutcome.replayed` is transport metadata: it is `false` when the
outcome was produced by this call and `true` when it was replayed for an
idempotency key. It is **not** part of the stored response (see §10.5).

---

## 10. Storage lane contract

### 10.1 Public surface (frozen)

```rust
pub const SCHEMA_VERSION: i64 = 1;

pub enum SchemaState { NotInitialized, Current, Older { found: i64, required: i64 }, Future { found: i64, supported: i64 } }
pub enum DatabasePresence { Missing, Present }

pub fn database_presence(db_path: &Path) -> Result<DatabasePresence, OlorError>;

pub struct Database;                       // lane-defined internals, `Debug`
impl Database {
    pub fn open_read_only(db_path: &Path) -> Result<Self, OlorError>;
    pub fn open_read_write(db_path: &Path) -> Result<Self, OlorError>;
    pub fn schema_state(&self) -> Result<SchemaState, OlorError>;
    pub fn register_repository(&mut self, request: &RegisterRepositoryRequest) -> Result<RegistrationOutcome, OlorError>;
    pub fn lookup_repository_by_common_dir(&self, canonical_git_common_dir: &str) -> Result<Option<RepositoryRecord>, OlorError>;
    pub fn describe_repository(&self, repository: RepositoryId) -> Result<RepositoryDetail, OlorError>;
    pub fn list_repositories(&self) -> Result<Vec<RepositoryDetail>, OlorError>;
    pub fn list_worktrees(&self, repository: RepositoryId) -> Result<Vec<WorktreeRecord>, OlorError>;
    pub fn find_worktree(&self, repository: RepositoryId, canonical_path: &str) -> Result<Option<WorktreeRecord>, OlorError>;
    pub fn find_repositories_by_remote_url(&self, url: &str) -> Result<Vec<RepositoryRecord>, OlorError>;
    pub fn summary(&self) -> Result<StorageSummary, OlorError>;
}
```

Ordering guarantees: `list_repositories`/`RepositoryDetail.worktrees` are sorted
by `canonical_git_common_dir` and `canonical_path` respectively;
`list_worktrees` by `canonical_path`; `find_repositories_by_remote_url` by
`canonical_git_common_dir` (deduplicated by repository). `describe_repository`
returns `not_found` for an unknown id. `Database::summary` reports real
`COUNT(*)` values only.

### 10.2 Connection policy

* Read: `OpenFlags::SQLITE_OPEN_READ_ONLY`; `PRAGMA query_only = ON`;
  `PRAGMA busy_timeout = 5000`; **no** `journal_mode` change, **no** DDL, **no**
  migration, **never** `immutable=1`.
* Missing file in `open_read_only`: `storage` error with
  `details.reason = "missing"` and `details.db_path`; **no** file or directory is
  created. `database_presence` is metadata-only (`fs::metadata`).
* Write: `SQLITE_OPEN_READ_WRITE | SQLITE_OPEN_CREATE`; create parent
  directories; `PRAGMA foreign_keys = ON`; `PRAGMA journal_mode = WAL`;
  `PRAGMA busy_timeout = 5000`.
* No transaction is held across a Git run, a subprocess, a network call or
  user-visible output. Commit happens before JSON is printed.
* WAL/`-shm` sidecars are ordinary SQLite coordination. They are not permission
  to migrate, register or write domain rows on a read path.

### 10.3 Schema v1 — the boundary

`PRAGMA user_version = 1` is set inside the same transaction that creates the
tables. Only these four tables belong to v1; workflow DDL is **not** written
ahead of its milestone.

```sql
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
```

Deliberately absent: workflow tables, audit/event tables, retention metadata,
soft-delete columns, cross-clone repository merging, indexes nobody measured.

Migration rules: `user_version == 0` and no schema → apply v1. `user_version == 1`
→ no-op. `0 < user_version < 1` → impossible today. `user_version > 1` →
`schema_too_new`. A partially created schema (v1 table already exists while
`user_version = 0`) is a hard `storage` error; the migration transaction rolls
back and leaves the file untouched.

### 10.4 Write protocol (only `register_repository` in this milestone)

1. Validate the request: context must be `Worktree` or `Bare` (`NotGit` →
   `usage`, nothing opened); canonical paths non-empty; `ActorMetadata` and
   `IdempotencyKey` already validated by their types.
2. Build `request_bytes` (canonical, §10.5).
3. `BEGIN IMMEDIATE` with the write connection (already open — the caller opens
   the database only after physical validation, §13.2).
4. Look up `idempotency_keys` by key **before** any state check:
   * row exists, `request_bytes` equal, `operation` equal → deserialize
     `response_json` into `RegistrationOutcome`, set `replayed = true`, roll back
     the (read-only) transaction and return it;
   * row exists, bytes differ → `OlorError::idempotency_conflict(key,
     stored_operation, "repo.register")`, roll back, no mutation.
5. Resolve registry state by identity: `repositories.canonical_git_common_dir`.
6. Insert the repository if absent (new `RepositoryId`, one `Timestamp::now()`),
   and insert its remotes once. Existing repositories are **not** updated:
   remote drift and branch drift are not synchronized by registration.
7. For a `Worktree` context, insert the worktree if
   `(repository_id, canonical_path)` is absent (new `WorktreeId`); existing rows
   keep their original `branch`/`head_commit`/`registered_at_ms`. For `Bare`,
   no worktree row is written.
8. Serialize the outcome with `replayed = false`, insert the idempotency row,
   commit, return the outcome.

Any error before commit rolls back: no repository row, no worktree row, no
idempotency row. There is no "best effort" partial registration.

### 10.5 Canonical request bytes

`request_bytes = serde_json::to_vec(&canonical)` over exactly:

```rust
struct CanonicalRegisterRequest<'a> {
    operation: &'a str,        // "repo.register"
    actor: &'a ActorMetadata,
    context: CanonicalContext<'a>,
}
struct CanonicalContext<'a> {
    location: &'a GitLocation, // canonical absolute paths only
    remotes: &'a [RemoteRef],  // sorted by name
}
```

Excluded on purpose: `idempotency_key` (it is the lookup key), `input_path`
(where the caller happened to stand), timestamps, generated ids, and every
presentation flag. `serde_json`'s default object map is ordered, no field uses
`skip_serializing_if`, and remotes are sorted, so two equivalent requests
produce identical bytes; that equivalence is a required test.

`operation` is stored in its own column as well, so a stored row can always be
described without parsing its bytes.

### 10.6 Registration and linked-worktree behaviour (exact)

| Physical context | Repository row | Worktree row |
|---|---|---|
| Normal checkout, new common dir | created (`repo_…`) | created, `linked = false`, `canonical_path = toplevel` |
| Normal checkout, common dir known, same path | reused | reused, unchanged |
| Normal checkout, common dir known, different path (moved checkout) | reused | **new** worktree row; the old row stays as historical fact |
| Linked worktree (`git worktree add`): `git_dir = <main>/.git/worktrees/<name>`, `git_common_dir = <main>/.git` | main repository's row (same local storage instance) | created with `linked = true`, `canonical_path` = linked toplevel |
| Bare repository | created; no working tree | none |
| Submodule checkout: common dir is `<parent>/.git/modules/<name>` | its own repository row (a distinct local storage instance) | normal worktree row, `linked = false` |
| Not a Git repository | error `usage`, database never opened | — |

Notes that the storage lane must not "improve":

* A linked worktree is **not** linked to a work item. It gets its own
  `WorktreeId` unless already registered, and never gets a work-item association
  in this milestone.
* A linked worktree whose directory was deleted keeps its row; pruning is a
  later, explicit operation.
* Two separate clones of the same remote are two repositories with different
  canonical common dirs. Registration never merges them, never compares remotes
  for identity, and never rewrites the common dir.
* Branch and head are recorded at registration time only. Registry reads report
  current Git facts from discovery, not stale registry values.

---

## 11. Discovery lane contract

```rust
pub fn inspect(path: &Path) -> Result<PhysicalGitContext, OlorError>;
```

Order of work:

1. `fs::canonicalize(path)`; missing path → `not_found` with `details.path`,
   other IO error → `storage` with `details.path` and `details.reason`;
2. resolve the repository with Git, using `GIT_OPTIONAL_LOCKS=0`,
   `GIT_TERMINAL_PROMPT=0`, `LC_ALL=C`, no prompting, no pager;
3. allowed read-only probes only: `rev-parse --show-toplevel`,
   `--absolute-git-dir`, `--git-common-dir`, `--is-bare-repository`,
   `--is-inside-work-tree`, `symbolic-ref --short HEAD`, `rev-parse HEAD`, and
   `git remote -v` (or `config --get-regexp '^remote\.'`);
4. canonicalize every returned path (`fs::canonicalize`) so a symlinked checkout
   has exactly one identity;
5. build the DTO: `input_path` = canonicalized input, sorted remotes, `linked`
   exactly when `git_dir != git_common_dir`.

Outcomes:

* inside a work tree → `GitLocation::Worktree`; detached HEAD → `branch: None`,
  `head_commit: Some(…)`; unborn branch → `head_commit: None`;
* bare repository → `GitLocation::Bare` (`git_dir` is also the common dir);
* path inside no repository (Git reports "not a git repository") →
  `GitLocation::NotGit`, `remotes: []`, **not** an error;
* a nested repository resolves to the innermost repository (Git's own answer);
  this is documented behaviour, not ambiguity handling.

Hard rules:

* remote URLs are deduplicated by name (the first configured URL wins, which is
  Git's fetch URL) and sorted by name; the userinfo of a scheme URL and its
  query/fragment are stripped **before returning and before persisting** by the
  shared `models::sanitize_remote_url`. Path components are kept, so a URL can
  still name a sensitive location (`file:///srv/secret-project`); a remote is a
  hint, never identity, and is never presented as if it were safe;
* inherited repository-local overrides (`GIT_DIR`, `GIT_WORK_TREE`,
  `GIT_COMMON_DIR`, `GIT_INDEX_FILE`, `GIT_OBJECT_DIRECTORY`,
  `GIT_ALTERNATE_OBJECT_DIRECTORIES`, `GIT_CEILING_DIRECTORIES`,
  `GIT_NAMESPACE`, `GIT_PREFIX`, `GIT_QUARANTINE_PATH`) are removed from every
  child process, so the explicit path alone decides what is inspected;
* a path that resolves inside a Git directory rather than a working tree (for
  example `<repo>/.git`) has no representation in the frozen three-location
  model, so it is reported as `NotGit` and is not registrable; it is never
  silently treated as a checkout of its repository. This is a documented
  limitation, not a fourth location kind;
* a path that contains a `.git` marker but that Git refuses to use (broken
  repository, dangling worktree pointer, unreadable git directory) is a
  `storage` error with a small `reason`, never `NotGit` and never a copy of
  Git's stderr;
* never opens SQLite, never creates files, never registers or binds anything;
* never runs a Git command that writes (no `gc`, `worktree add/prune`,
  `remote update`, `config --set`, no hooks);
* never treats a remote URL, branch name or directory name as identity;
* ambiguity resolution is **not** discovery's job — it belongs to status (§12).

---

## 12. Status and inspection contract

```rust
pub fn report(db_path: &Path, path: &Path) -> Result<StatusReport, OlorError>;
pub fn resolve_context(db: &Database, git: &PhysicalGitContext) -> Result<ContextResolution, OlorError>;
pub fn inspect_repository(db_path: &Path, path: &Path) -> Result<RepositoryInspection, OlorError>;
```

### 12.1 `report` (read-only)

1. `discovery::inspect(path)` — no database work yet;
2. `storage::database_presence(db_path)`;
3. missing → `StorageStatus::NotInitialized`, `context =
   Unavailable { reason: "storage_not_initialized" }`, exit 0. No directory, no
   file, no SQLite handle;
4. present → `Database::open_read_only` + `schema_state` (Integration freeze
   wins over the older example that follows in this list):
   * `Current` → `StorageStatus::Current` from `summary()` (real counts) and
     `resolve_context`;
   * `Older` → structured error `migration_required` (exit 6); the file is not
     migrated and its `user_version` is unchanged after the call;
   * `Future` → structured error `schema_too_new` (exit 6), journal mode
     untouched;
   * `user_version = 0` on an existing readable file counts as `Older`;
   * unreadable/malformed/corrupt storage is `storage`/`invalid_persisted_data`,
     never "absence";
   * `StorageStatus::MigrationRequired` and `StorageStatus::SchemaTooNew` remain
     in the DTO for later milestones but are not produced in Foundation.
5. `workflow.implemented = false` always in this milestone: no task, stage,
   claim or finding counts, no zero-filled statistics, no placeholder entities.

`status` therefore never fails because of database state; it reports it.

### 12.2 `resolve_context` (never writes)

1. `git.location == NotGit` → `Unavailable { reason: "not_a_git_repository" }`.
2. `lookup_repository_by_common_dir(git.git_common_dir())`:
   * found → `Registered { repository, worktree, worktrees }` where `worktree` is
     `find_worktree(repository, worktree_root)` (`None` for bare repositories and
     for an unregistered linked worktree) and `worktrees = list_worktrees`;
   * not found → step 3.
3. Candidate evidence: for each distinct remote URL of the context,
   `find_repositories_by_remote_url(url)`; union by repository id, sorted by
   `canonical_git_common_dir`, each candidate carrying the sorted
   `matched_remote_urls`. Non-empty → `NeedsSelection { candidates }` (exactly
   one candidate still requires explicit action: remote equality is not
   identity).
4. Otherwise `Unregistered`.

Nothing in this path registers, migrates or binds a worktree to a work item.

### 12.3 Other read commands

`status` is the only command that reports database state as a *payload* and
never fails because of it. Every other database-reading command (`repo list`,
`repo show`, `repo inspect`) requires a current schema and refuses with a
structured error, creating and migrating nothing:

| database state | result |
|---|---|
| file missing | `storage`, `details.reason = "missing"`, hint to use the explicit write path (exit 6) |
| `Current` | proceeds read-only |
| `Older` | `migration_required` with schema numbers (exit 6) |
| `Future` | `schema_too_new` with schema numbers (exit 6) |

`worktree inspect` never opens storage at all, so it always returns physical Git
facts.

---

## 13. CLI lane contract

```rust
pub fn run(args: Vec<OsString>) -> std::process::ExitCode;
```

`src/main.rs` calls `olorin::run_cli(env::args_os().collect())`, which calls
`cli::run`. The lane owns dispatch; it must not contain SQL or Git probing.

### 13.1 Command surface (frozen spellings)

```
olor status            [--path PATH] [--db-path PATH]   → command "status"
olor gate              [--path PATH] [--db-path PATH] [--explain] [--actor NAME]
                                                        → command "gate"
olor repo register     --idempotency-key KEY --actor NAME
                       [--path PATH] [--db-path PATH] [--session ID] [--harness ID]
                                                          → command "repo.register"
olor repo list         [--db-path PATH]                  → command "repo.list"
olor repo show         <REPOSITORY_ID> [--db-path PATH]  → command "repo.show"
olor repo inspect      [--path PATH] [--db-path PATH]    → command "repo.inspect"
olor worktree inspect  [--path PATH]                     → command "worktree.inspect"
```

* `--db-path` is an optional global override for **every** storage command,
  including `repo register` (Integration freeze): write intent comes from the
  explicit `repo register` verb, never from naming a path;
* every storage command resolves the same default when `--db-path` is absent:
  `$XDG_STATE_HOME/olorin/olorin.sqlite3`, else
  `$HOME/.local/state/olorin/olorin.sqlite3` (an empty or relative
  `XDG_STATE_HOME` is ignored); if neither variable names an absolute path →
  `usage` with a hint to pass `--db-path`;
* `--path` defaults to the process current directory;
* positional `REPOSITORY_ID` is parsed with `RepositoryId::parse`; a bad prefix
  or non-canonical UUID is `usage` (exit 2), not `not_found`;
* no other verbs, no aliases, no human-readable mode, no `--json` flag (JSON is
  the only output), no environment overrides beyond the state-directory rule.

### 13.2 Flow per command

`repo register` — physical validation **before** the database is opened:

1. resolve `--path` (default cwd) and inspect it (`discovery::inspect`);
2. `NotGit` → `usage` (exit 2), database untouched;
3. validate `--idempotency-key` and `--actor`/`--session`/`--harness`;
4. `storage::open_read_write(--db-path)` (create/migrate allowed here);
5. build `RegisterRepositoryRequest` and call `register_repository`;
6. emit `result` = `RegistrationOutcome` (exit 0).

`status` — `status::report(--db-path or default, --path)`; `result` =
`StatusReport`.

`repo inspect` — `status::inspect_repository(...)`; `result` =
`RepositoryInspection`; a missing/old/new database is a structured error (§12.3).

`worktree inspect` — `discovery::inspect(--path)`; `result` =
`PhysicalGitContext`; no database is opened even if `--db-path` is given.

`repo list` — open read-only, `schema_state` (refuse per §12.3), then
`list_repositories`; `result` = `RepositoryList { repositories }`.

`repo show <ID>` — open read-only, `describe_repository`; `result` =
`RepositoryDetail`; unknown id → `not_found` (exit 3).

Argument-parse failures emit `{"schema_version":1,"ok":false,"command":null,
"error":{"code":"usage",…}}` and exit 2. Unknown subcommands and unknown flags
are usage errors, never panics.

### 13.3 Read-path prohibitions (testable)

* `status`, `repo list`, `repo show`, `repo inspect`, `worktree inspect` never
  create the database file, never create its parent directory, never migrate
  (`PRAGMA user_version` unchanged), never insert a registry row, never bind a
  worktree to a work item.
* No command prints anything to stdout besides its single JSON document.
* No command reports success for an operation that did not happen.

---

## 14. Tests

Scaffold (already in the repository, `cargo test --workspace`) covers shared
types only: id text/blob/serde roundtrips and rejections, UUIDv7 generation,
version/generation positivity, checks and overflow, timestamp units, idempotency
key validation, error codes/exit codes/JSON body, envelope shape, absence of
fabricated workflow fields, request roundtrip.

Each lane must add its own files under `tests/` (no shared-file edits):

**Storage** (`tests/foundation_storage.rs`): v1 migration sets `user_version = 1`
atomically and leaves working tables; `PRAGMA foreign_keys` is on for write
connections; WAL is the journal mode on the write path; migration failure rolls
back (e.g. a pre-existing conflicting `repositories` table); older schema reads
report `Older` and do not migrate; future schema reports `Future`; missing file
read reports `storage`/`missing` and creates nothing; register creates rows and
replays the same key to the same outcome with `replayed = true` and no extra
rows; same key with different actor/context conflicts and writes nothing; new
key on the same context is a no-op for identity (one repository row); linked
worktree shares the repository row and adds one `linked = 1` worktree; bare
repository has no worktree row; `NotGit` request is `usage` and touches no file;
corrupt rows (15-byte blob, empty path, `linked = 2`) decode to
`invalid_persisted_data`; a failing insert after the repository insert leaves
neither the repository row nor the idempotency row; `summary` counts equal
inserted rows; canonical request bytes are equal for equivalent requests (path
trailing slash, remote order) and differ for a different actor.

Added during integration, beyond the list above and justified by the WAL gate:
a reader that consumes **real** `-wal`/`-shm` sidecars in a directory made
non-writable with real permission bits still sees committed rows and creates
nothing; a reader that cannot read its WAL reports `storage` with
`details.reason = "cannot_open"` (or fails at the first read) and is never
reported as absence, corruption or a panic; a remote URL handed straight to the
public request DTO is stored sanitized. These tests fail rather than skip when
permission bits are not enforced (uid 0), because a vacuous pass would hide the
regression they exist to catch.

**Discovery** (`tests/discovery_git.rs`): normal repo (fields, canonical absolute
paths, sorted remotes, `linked = false`); nested directory and file inputs
resolving to the same checkout; a nested repository resolving to the innermost
one; linked worktree (`linked = true`, common dir = main `.git`, git dir under
`.git/worktrees/…`); bare repo; non-Git directory (`NotGit`, no error); a path
inside a Git directory (`NotGit`, not registrable, §11); missing path
(`not_found`); unreadable directory (real permission bits → `storage`,
`permission_denied`); broken repository (`storage`,
`unrecognized_repository`, no Git stderr in the error); detached HEAD
(`branch = None`); unborn HEAD (`head_commit = None`); no remotes; remote
sanitizing/sorting with a local path containing a space; a symlinked checkout
with one identity; an inherited repository-local Git environment (`GIT_DIR`,
`GIT_WORK_TREE`, …) that cannot redirect an explicit `--path`; no
filesystem mutation; and a missing `git` binary (`storage`, `git_unavailable`).
`src/discovery/` has no SQLite dependency (`rg` check documented in §4).

**CLI/status** (`tests/foundation_cli.rs`): one test per command
asserting `command` id, `ok`, exit code and payload keys; `status` on a missing
database returns `not_initialized` with exit 0 and creates nothing; `status` on a
current database reports real counts; old/future database yields the matching
`migration_required`/`schema_too_new` error (Integration freeze) and leaves
`user_version` unchanged; `worktree inspect` with a
non-existent `--db-path` never creates it; register happy path creates the file
and returns `replayed = false`, rerun with the same key returns `replayed = true`
and identical data; the same key replays after branch/HEAD drift and for an
equivalent nested path of the same checkout, while a new key never rewrites the
stored worktree row; same key with a different actor exits 4; register of a
non-Git path exits 2 with no database file; `repo show` with an invalid id exits
2 and with an unknown valid id exits 3; a parse failure emits `command: null`
and exits 2; read commands (`repo list`, `repo show`, `repo inspect`) on a
missing or old schema exit 6 without creating/migrating anything; every error run
leaves stderr empty and prints exactly one JSON document.

A test that cannot fail when the behaviour changes is not a test. No test may
assert `not_implemented` once its lane has landed.

---

## 15. Integration edits the parent must make

Lane work is applied serially by the parent; nothing below may be done by a
lane.

1. **Nothing is required in shared files if the contract was honoured.** The
   module declarations (`storage`, `discovery`, `status`, `cli`) already exist in
   `src/lib.rs`, and the lane stubs already compile.
2. Verify each lane diff only touches its own files (§2) and keeps the frozen
   public signatures byte-for-byte; if a lane changed a signature, that is a
   contract gap — resolve it in a serial contract edit, then re-run the lanes'
   tests.
3. Any new dependency, new lint, new Make target or README change is a parent
   edit (single owner of `Cargo.toml`/`Cargo.lock`/`Makefile`).
4. If a helper is needed by two lanes, the parent moves it into a shared module
   and updates this document; lanes must not grow private cross-imports.
5. After applying each lane: `cargo fmt --all -- --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`,
   `cargo test --workspace`, and a real CLI smoke run (`--help`, one command
   path per lane, exit codes recorded).
5a. Applied at integration: the shared helper `models::sanitize_remote_url`
    (used by discovery and by storage's persist path) lives in `src/models.rs`
    per §15.4, and `status::open_read_only_current` is an added lane-owned public
    function (§1) shared by the four gated read commands.
6. Update this document's §14 only if a lane added tests that the contract did
   not anticipate; record deviations and their justification in the plan's
   evidence section, not by rewriting history here.

---

## 16. Assumptions (explicit)

A1. **Platforms:** Linux is the supported development target for this milestone;
macOS/Windows state-directory rules and packaging are deferred. Reads without
`XDG_STATE_HOME`/`HOME` fail with `usage` rather than guessing.
A2. **SQLite availability:** `rusqlite` with `bundled` is the only SQLite in
play; no system SQLite version matrix and no `sqlite3` CLI is assumed. `STRICT`
tables (SQLite ≥ 3.37) are therefore fine.
A3. **Strict tables and CHECKs:** constraints are a second line of defence, not
the primary validation; every decoded value is validated in Rust and reported as
`invalid_persisted_data`.
A4. **UUIDv7** is used only for generation and uniqueness. Nothing derives order,
causality or time from an id, even though v7 embeds a timestamp.
A5. **Text paths:** storing and comparing canonical absolute UTF-8 paths is
sufficient for this milestone. Non-UTF-8 paths are rejected, not encoded.
A6. **`git-common-dir` as identity:** it identifies the local storage instance of
known checkouts only. Cross-clone identity, remote-based merging and repository
renaming are explicitly out of scope, so no command infers them.
A7. **Idempotency retention:** none. Records accumulate in this milestone;
cleanup arrives only when measured growth justifies it.
A8. **Canonical bytes** rely on `serde_json`'s default ordered object map, fixed
struct field order, sorted remote arrays and the absence of
`skip_serializing_if`. No cryptographic hash is used: byte equality is compared
directly in the database.
A9. **No `immutable=1`,** no in-memory database, no read-only filesystem trick
to make tests pass. SQLite may still touch `-wal`/`-shm` on a read path; the
guarantee is about schema/domain rows and file creation, and is stated that way.
A10. **Error classification:** filesystem failures during discovery (permission
denied, unreadable path) map to `storage` (exit 6); there is no separate
"environment" code in this milestone.
A11. **`ambiguous` exists but is unused:** no foundation command needs a single
repository selection, because registration is always explicit by path. It stays
in the enum for later commands; it must not be returned by the foundation.
A12. **No human-readable output, no `--json`, no environment overrides** in this
milestone: JSON on stdout plus exit codes are the contract.
A13. **License:** not selected. `publish = false`; nothing may be distributed
before the user chooses a license.
A14. **Clock:** `Timestamp::now()` assumes a UTC system clock; a clock before the
Unix epoch is an `internal` error, and DST/local time is never consulted.

---

## 17. Deferred (do not implement here)

Work items, tasks, stages, dependencies/DAG, claims/leases/generations in use,
attempts, submissions, reviews, task closure, findings, evidence, external
references, worktree-to-work-item binding, human output, retention/archival,
cross-clone repository identity, repository rename/move detection, worktree
pruning, daemon/async/MCP/UI, packaging and release, license choice.
