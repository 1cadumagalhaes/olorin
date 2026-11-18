# Olorin — Phase 2 contract (core work model)

**Status:** frozen for Phase 2. Every Phase 2 slice implements against this
document. Changing a name, signature, DTO field, JSON tag, table, column,
constraint, error code, `details` key, reason code, ordering rule or version
boundary is a contract gap: report it to the parent integrator, do not edit
around it.

**Authority:** `docs/spec/olorin.md` (product) prevails;
`docs/architecture.md` explains the reasoning;
`docs/implementation-contract.md` stays frozen for the Foundation surface and is
extended, never rewritten, by this document. The approved plan
`.agents/plans/2026-11-18T03-51-43-967Z-olorin-phase-2-core-work-model.md`
defines scope and sequencing.

**Scope of Phase 2:** create and query work items, tasks and stages; edit a
task-local dependency DAG; register owner/editor/approver metadata; create a
simple task with one implicit stage. **Not** in scope: claims/leases, attempts,
submit/review/closure, supersession with execution history, active stage
assignment, findings/evidence/refs, worktree binding, workflow status board,
automation engine. No table, column, command or DTO exists for those areas.

**What is frozen here:** module boundaries and file ownership (§2), the v2
schema (§3), the identifier prefixes (§4), every Phase 2 command and its JSON
envelope (§5), the work DTOs and signatures that this slice implements (§6), the
task/stage/DAG DTOs and signatures that later slices implement (§7–§9), version
boundaries and no-op semantics (§10), authorization and approver resolution
(§11), ordering and defaults (§12), and the stable diagnostic reason codes
(§13).

**Sequencing revision (slice 2, task).** The draft of this document listed
`task edit` and `task create --simple` under microcommit 2. The approved plan
does not include a task title/description edit verb (it names creation, query
and role metadata), and it puts the implicit-stage shortcut in the stage
composite. This revision therefore removes `task edit` from Phase 2 and moves
`--simple` to microcommit 3; §1, §5, §7, §10 and §13 below are the corrected
text. Nothing else changed: DDL, ids, exit codes and every other command are
untouched. The task slice also declares the `StageRecord`/`StageDependency`
record types and read-only decoders so `task show` can print the rows that
really exist; stage and DAG **mutations** stay in their own slices.

**Decisions confirmed by the user before this slice** (restated so no slice
reinterprets them):

* When B depends explicitly on A, B waits for A's acceptance even if A is
  optional. `required` controls task closure, not edge force. Phase 2 only
  records and validates the graph; there is no acceptance, claim or execution
  mechanism, and `status` prints no simulated counts.
* `stage remove` requires **both** `--expected-task-version` and
  `--expected-stage-version`, because deleting a stage can destroy a local
  definition edit the caller has not seen. Every other approved version boundary
  is independent.
* Identical role/metadata edits, after authorization and version checks, are
  **no-ops**: no version bump, no definition revision bump, and a normal
  idempotent success receipt. Duplicate or unavailable dependency changes are
  rejected explicitly instead, never treated as no-ops.
* Only the owner manages role metadata (editors, approvers). Owner and editors
  edit the graph and stage definitions.
* DAG diagnostics carry specific, stable `reason` codes (§13). Both endpoints of
  an edge carry a composite foreign key to the same task with `ON DELETE
  RESTRICT`. An explicit edge always blocks in future phases regardless of the
  predecessor's `required` flag.
* A future `task create --simple` is atomic with exactly one required stage and
  the owner as fallback approver; it creates no claim and marks nothing
  accepted.

---

## 1. Milestone boundaries

| Landed by | Slice | Content |
|---|---|---|
| Microcommit 1 (landed) | work | v2 schema (all Phase 2 tables), shared idempotent mutation runner, `work create`, `work list`, `work show`, migration guarantees, v1 preservation |
| Microcommit 2 | task | `task create` (normal form), `task show`, `task editors set`, `task approver set`, `src/roles.rs`, `src/storage/task.rs` |
| Microcommit 3 (landed) | stage | `stage add/show/edit/remove`, `stage approver set`, `task create --simple` and its atomic simple-task composition |
| Microcommit 4 (landed) | dag | `stage depends add/remove`, `src/dag.rs`, `src/storage/dag.rs`, cycle/duplicate/cross-task diagnostics |

The v2 DDL in §3 is the **final** DDL of Phase 2 and is written by microcommit 1
only. A later slice that wants a different shape adds migration v3; it never
edits v2. Reading the v2 tables is allowed to every Phase 2 slice; only microcommit
1 writes DDL.

## 2. Module boundaries and file ownership

Single writer per file, one slice at a time; slices never edit each other's
files. Shared contract files (`src/models.rs`, `src/ids.rs`, `src/version.rs`,
`src/error.rs`, `docs/**`) are written by the integrator only, once per slice
boundary.

| Path | Slice | Content |
|---|---|---|
| `src/storage/schema.rs` | work (1) | v1 DDL (unchanged), v2 DDL, migration |
| `src/storage/mod.rs` | work (1) | `Database`, connection policy, **shared idempotent mutation runner**, registry reads |
| `src/storage/work.rs` | work (1) | work item SQL, decoding, request canonicalisation |
| `src/storage/task.rs` | task (2) | task SQL, editors, approver default; read-only helpers `load_task`, `editors_of`, `stages_of`, `dependencies_of`, `require_expected_version` (`pub(super)`, reusable by slices 3–4) |
| `src/storage/codec.rs` | work (1) + additive decoders | row decoding for every v2 table: `task_record`, `stage_record`, `stage_dependency_record` |
| `src/storage/stage.rs` | stage (3) | stage SQL, definition revision, approver override |
| `src/storage/dag.rs` | dag (4) | persisting edges, transactional graph validation |
| `src/roles.rs` | task (2) | pure role/authorization/approver functions, no SQL |
| `src/dag.rs` | dag (4) | pure graph validation, no SQL, no I/O |
| `src/cli/mod.rs` | one slice at a time | dispatch for the verbs that slice lands |
| `tests/phase2_work.rs` | work (1) | this slice's integration tests |
| `tests/phase2_task.rs`, `tests/phase2_stage.rs`, `tests/phase2_dag.rs` | 2/3/4 | later slices |

Rules carried over from the Foundation contract:

* `src/dag.rs` and `src/roles.rs` import only `models`, `ids`, `version` and
  `error`; they never import `storage` or `rusqlite`. A reviewer proves the pure
  graph module with
  `rg -n "rusqlite|crate::storage|Database" src/dag.rs src/roles.rs` → no matches.
* `src/cli/**` contains no SQL and no Git invocation.
* No new dependency, no async runtime, no second counter or id type.

## 3. Schema v2

`PRAGMA user_version = 2`. Migration reads the version and writes the DDL under
one `BEGIN IMMEDIATE` transaction (§3.3). All tables are `STRICT`; every id is a
16-byte `BLOB`; every counter is a positive `INTEGER`.

### 3.1 Exact DDL (additive on top of the frozen v1 DDL)

```sql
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
```

Deliberate absences, so no later slice invents them:

* no `status` column on `tasks` or `stages`: existence means open. Terminal
  outcomes, claims and acceptance arrive with execution and their own migration;
* no `tasks.repo_id`/`stages.repo_id`: repository scope lives on the work item,
  many-to-many (§3.1);
* no `claims`, `attempts`, `findings`, `evidence`, `external_refs`,
  `worktree`-to-work-item binding, audit/event log, soft delete or retention
  column;
* no speculative index beyond the three justified by Phase 2 queries.

Why the constraints:

* `stages (task_id, id)` is `UNIQUE` because SQLite requires a unique parent key
  over exactly those columns for the composite foreign keys in
  `stage_dependencies`. Both endpoints therefore provably belong to the same
  task, and a cross-task edge is rejected by SQLite even if application
  validation is bypassed. `ON DELETE RESTRICT` keeps a stage from disappearing
  under an edge; `stage remove` refuses while incident edges exist (§8).
* `PRIMARY KEY (stage_id, depends_on_stage_id)` rejects a duplicate edge;
  `CHECK (stage_id <> depends_on_stage_id)` rejects a self-edge.
* `work_item_repositories_repository` serves the filtered work list;
  `work_items_created` serves its ordering; `stage_dependencies_predecessor`
  serves "which stages depend on this one" when removing a stage.

### 3.2 Migration rules

| `user_version` | Tables | Action |
|---|---|---|
| none (file absent) | — | write path creates the file, then `0 → 2` |
| `0` | none | apply v1 + v2 + `user_version = 2` in one transaction |
| `0` | any table whose name this binary owns | refuse: `storage`, `details.reason = "partial_schema"`, nothing written |
| `0` | only tables this binary does not own | refuse: `storage`, `details.reason = "foreign_schema"`, nothing written |
| `1` | v1 complete, no v2 table or view present | apply v2 only, `user_version = 2`, v1 rows and receipts untouched |
| `1` | a v1 table missing | refuse: `storage`, `details.reason = "schema_incomplete"`, nothing written |
| `1` | a v2 **table** already present | refuse: `storage`, `details.reason = "schema_collision"`, nothing written |
| `2` | all ten tables present | no-op |
| `2` | a v2 table missing | refuse: `storage`, `details.reason = "schema_incomplete"`, nothing written |
| `> 2` | any | `schema_too_new` (exit 6); the file and its journal mode are untouched |

A read handle never creates, migrates or changes `journal_mode` (unchanged
Foundation rule). With this binary, a v0 or v1 database is **older**, so every
read command reports `migration_required` with `required_version = 2`; a v3+
database reports `schema_too_new` with `supported_version = 2`. An old binary
(schema 1) refuses a v2 database the same way it refused any future schema.

The migration transaction includes the version write. A failing DDL statement
(pre-existing colliding view, injected fault) rolls the whole transaction back:
`user_version` keeps its previous value, no v2 table survives, and v1 rows are
unchanged. Initialization and the first WAL transition keep the Foundation
bounded retry behaviour.

### 3.3 Write protocol (shared)

Every Phase 2 mutation runs through one private storage helper
(`storage::mutate_idempotent`) that owns the transaction, in this order:

1. validate the request DTO and build canonical `request_bytes` (§6.2, §10.3);
2. `BEGIN IMMEDIATE` (bounded busy timeout already set);
3. look up `idempotency_keys` by key **before** any ownership, state or version
   check:
   * same `operation` and identical `request_bytes` → decode the stored
     `response_json`, mark the outcome as a replay, roll back, return it;
   * any difference → `OlorError::idempotency_conflict(key, stored, requested)`
     (exit 4), roll back, no mutation;
4. capture one `Timestamp::now()`;
5. run the operation closure: reload current state, revalidate authorization and
   expected version, apply or decide the no-op, return the response DTO;
6. serialize the response, insert the receipt, commit, return.

The runner introduced by microcommit 1 is extracted from `repo.register` without
changing the `repo.register` canonical request bytes or the
`RegistrationOutcome` response schema. `repo.register` keeps its frozen error
classification (`idempotency_key`, `stored_operation`, `requested_operation`
details; `storage` for SQLite failures).

## 4. Identifiers

| Type | Text prefix | JSON | SQLite | `ENTITY` | First slice |
|---|---|---|---|---|---|
| `RepositoryId` | `repo_` | `"repo_<uuid>"` | `BLOB` 16 | `repository` | Foundation |
| `WorktreeId` | `wt_` | `"wt_<uuid>"` | `BLOB` 16 | `worktree` | Foundation |
| `WorkItemId` | `work_` | `"work_<uuid>"` | `BLOB` 16 | `work item` | work (1) |
| `TaskId` | `task_` | `"task_<uuid>"` | `BLOB` 16 | `task` | task (2) |
| `StageId` | `stage_` | `"stage_<uuid>"` | `BLOB` 16 | `stage` | stage (3) |

Same macro, same validation, same UUIDv7 generation, same "UUID order is never
causality" rule as the Foundation ids. `TaskId`/`StageId` are added by
microcommit 1 because the v2 schema and this contract name them; no command
accepts them before its slice lands. Stage ids are globally unique, so
`(task_id, stage_id)` is unique as well — that is what the composite foreign
key relies on.

## 5. Command surface

Every command emits exactly one JSON document, `schema_version = 1`,
`ok`, `command`, and `result` or `error`, with exit codes from
`docs/implementation-contract.md` §7. `--db-path` is the global optional
override for every storage command. Reads never create or migrate.

```text
olor work create --idempotency-key KEY --actor NAME --title TITLE
                 [--description TEXT] [--repository REPOSITORY_ID]...
                 [--session ID] [--harness ID] [--db-path PATH]
                                              → "work.create"
olor work list   [--repository REPOSITORY_ID] [--db-path PATH]
                                              → "work.list"
olor work show   <WORK_ITEM_ID> [--db-path PATH]
                                              → "work.show"

olor task create --idempotency-key KEY --actor NAME --work WORK_ITEM_ID
                 --title TITLE [--description TEXT]
                 [--session ID] [--harness ID] [--db-path PATH]
                                              → "task.create"        (slice 2)
olor task show   <TASK_ID> [--db-path PATH]   → "task.show"         (slice 2)
olor task editors set <TASK_ID> --expected-version N
                 [--add ACTOR]... [--remove ACTOR]...
                 --idempotency-key KEY --actor NAME
                                              → "task.editors.set"   (slice 2)
olor task approver set <TASK_ID> --expected-version N
                 [--approver ACTOR | --clear-approver]
                 --idempotency-key KEY --actor NAME
                                              → "task.approver.set"  (slice 2)

olor stage add   --task TASK_ID --title TITLE [--description TEXT]
                 [--required | --optional] --expected-task-version N
                 --idempotency-key KEY --actor NAME
                                              → "stage.add"          (slice 3)
olor stage show  <STAGE_ID> [--db-path PATH]  → "stage.show"        (slice 3)
olor stage edit  <STAGE_ID> --expected-stage-version N
                 [--title TITLE] [--description TEXT | --clear-description]
                 [--required | --optional] --idempotency-key KEY --actor NAME
                                              → "stage.edit"         (slice 3)
olor stage approver set <STAGE_ID> --expected-stage-version N
                 [--approver ACTOR | --clear-approver]
                 --idempotency-key KEY --actor NAME
                                              → "stage.approver.set" (slice 3)
olor stage remove <STAGE_ID> --expected-task-version N
                 --expected-stage-version M
                 --idempotency-key KEY --actor NAME
                                              → "stage.remove"       (slice 3)

olor stage depends add    <STAGE_ID> --on PREDECESSOR_STAGE_ID
                 --expected-task-version N --idempotency-key KEY --actor NAME
                                              → "stage.depends.add"    (slice 4)
olor stage depends remove <STAGE_ID> --on PREDECESSOR_STAGE_ID
                 --expected-task-version N --idempotency-key KEY --actor NAME
                                              → "stage.depends.remove" (slice 4)
```

`task create --simple` landed with the stage slice (microcommit 3). There is no
`task edit` verb in Phase 2 (see the sequencing revision above).

`--required`/`--optional` are a mutually exclusive pair; omitting either on
`stage add` is `usage` (no implicit default). On `stage edit` omitting both means
"unchanged". `--description` and `--clear-description` together are `usage`.

On `task approver set` exactly one of `--approver ACTOR` and `--clear-approver`
is required: the verb sets an approver, so silence is `usage`, not "unchanged".
An actor listed in both `--add` and `--remove` of one `task editors set` is
`usage` with `details.reason = "conflicting_role_change"` (see §7 and §13).
Positional ids are parsed with their typed `parse`; a bad prefix or
non-canonical UUID is `usage` (exit 2), never `not_found`.

## 6. Work items (implemented by microcommit 1)

### 6.1 DTOs (exact, in `src/models.rs`)

```rust
pub const MAX_TITLE_BYTES: usize = 200;
pub const MAX_DESCRIPTION_BYTES: usize = 8192;

pub struct WorkItemRecord {
    pub id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
    pub version: Version,
    pub created_at_ms: Timestamp,
}

pub struct CreateWorkItemRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub title: String,
    pub description: Option<String>,
    /// Zero or more **already registered** repository ids. Order and duplicates
    /// are irrelevant: the request is canonicalised by sorting and deduplicating.
    pub repository_ids: Vec<RepositoryId>,
}

pub struct CreateWorkItemOutcome {
    pub work_item: WorkItemRecord,
    /// Sorted by `canonical_git_common_dir`.
    pub repositories: Vec<RepositoryRecord>,
    /// Internal marker, excluded from JSON so replay returns identical bytes.
    #[serde(skip)]
    pub replayed: bool,
}

pub struct WorkItemDetail { pub work_item: WorkItemRecord, pub repositories: Vec<RepositoryRecord> }
pub struct WorkItemList { pub work_items: Vec<WorkItemDetail> }
```

Validation (plain functions, so no new type crosses lanes; they validate work
item titles and, later, task and stage titles):

```rust
pub fn validate_title(title: &str) -> Result<String, OlorError>;
pub fn validate_description(description: Option<&str>) -> Result<Option<String>, OlorError>;
```

* title: 1–200 bytes, no control characters, no leading/trailing whitespace;
* description: `None` stays `None`; otherwise 1–8192 bytes, no control
  characters except `\n` and `\t`, no leading/trailing whitespace;
* both are rejected with `usage` (exit 2) and `details.field` set to `title` or
  `description`.

### 6.2 Storage API (exact, `src/storage/work.rs` + `Database` impls)

```rust
pub(crate) const CREATE_WORK_OPERATION: &str = "work.create";

impl Database {
    pub fn create_work_item(&mut self, request: &CreateWorkItemRequest)
        -> Result<CreateWorkItemOutcome, OlorError>;
    pub fn list_work_items(&self, repository: Option<RepositoryId>)
        -> Result<Vec<WorkItemDetail>, OlorError>;
    pub fn describe_work_item(&self, work_item: WorkItemId)
        -> Result<WorkItemDetail, OlorError>;
}
```

`create_work_item` requires a read-write handle (`internal` otherwise, like
`register_repository`), validates the DTO again at the storage boundary,
rejects a non-existent repository id with `not_found` +
`details.reason = "unknown_repository"`, and writes the work item
(`version = 1`), its associations and the receipt in one transaction. It never
creates, binds or guesses a repository. Duplicate ids in the request are
deduplicated; the stored association set is the set.

`list_work_items` and `describe_work_item` run inside one `read_snapshot` each.
`describe_work_item` returns `not_found` (`entity = "work item"`) for an unknown
id. Neither command writes.

`work create` opens the write path (it is the explicit write verb of this
slice); `work list`/`work show` use `status::open_read_only_current`.

### 6.3 Canonical request bytes

```rust
#[derive(Serialize)]
struct CanonicalCreateWorkRequest<'a> {
    operation: &'a str,                 // "work.create"
    actor: &'a ActorMetadata,
    title: &'a str,                     // validated, unchanged
    description: Option<&'a str>,       // validated, unchanged
    repository_ids: Vec<&'a str>,       // sorted, deduplicated canonical text
}
```

Excluded: the idempotency key (lookup key), generated ids, timestamps and
presentation flags. `serde_json`'s ordered map plus fixed field order makes two
equivalent requests byte-identical; `repository_ids` is sorted by canonical text
and deduplicated before serializing, so `[b, a, a]` and `[a, b]` are the same
request. `operation` is also stored in its own receipt column.

## 7. Tasks (implemented by microcommit 2)

```rust
pub struct TaskRecord {
    pub id: TaskId,
    pub work_item_id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
    pub owner: String,
    pub default_approver: Option<String>,
    /// Additional editors, sorted; never contains the owner.
    pub editors: Vec<String>,
    pub version: Version,
    pub created_at_ms: Timestamp,
}

pub struct CreateTaskRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub work_item_id: WorkItemId,
    pub title: String,
    pub description: Option<String>,
}

pub struct CreateTaskOutcome {
    pub task: TaskRecord,
    #[serde(skip)]
    pub replayed: bool,
}

pub struct TaskEditOutcome { pub task: TaskRecord, pub applied: bool, #[serde(skip)] pub replayed: bool }

pub struct SetTaskEditorsRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub add: Vec<String>,      // validated actor text
    pub remove: Vec<String>,
    pub expected_version: Version,
}

pub struct SetTaskApproverRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub approver: Option<String>,   // None = fall back to the owner
    pub expected_version: Version,
}

impl Database {
    pub fn create_task(&mut self, request: &CreateTaskRequest) -> Result<CreateTaskOutcome, OlorError>;
    pub fn describe_task(&self, task: TaskId) -> Result<TaskDetail, OlorError>;
    pub fn set_task_editors(&mut self, request: &SetTaskEditorsRequest) -> Result<TaskEditOutcome, OlorError>;
    pub fn set_task_approver(&mut self, request: &SetTaskApproverRequest) -> Result<TaskEditOutcome, OlorError>;
}
```

`TaskDetail { task: TaskRecord, stages: Vec<StageRecord>, dependencies: Vec<StageDependency> }`,
ordered by §12. Creation makes the acting caller the initial owner; an editor
list is empty and there is no default approver until one is set. No stage,
claim, acceptance or execution state is created and nothing is marked accepted.

`task show` is a real graph read: four statements inside one read snapshot (task
row, editor list, stages, dependency edges), never one query per stage. The
task slice only **reads** `stages` and `stage_dependencies` — the v2 DDL is
published and frozen, so reporting the rows that exist is not a stub; no code
path here writes either table. Its decoders (`codec::stage_record`,
`codec::stage_dependency_record`) and the read helpers in `src/storage/task.rs`
are reused by the stage and DAG slices.

`--simple` (microcommit 3) creates exactly one required stage whose title is the
task title, description the task description, `definition_revision = version
= 1`, approver unset, in the **same** SQLite transaction and with the same
receipt as the task; the owner is the effective approver by fallback, no claim is
created and nothing is marked accepted. When it lands, `CreateTaskRequest` gains
`simple: bool` and `CreateTaskOutcome` gains `stages: Vec<StageRecord>` — an
additive DTO change, recorded here before it is written.

**Implemented encoding (microcommit 3).** The additive fields are
wire-compatible in both directions:

* canonical bytes append `"simple":true` **only** when the flag is set; a
  `simple = false` request serializes to exactly the bytes the task slice
  shipped, so a receipt stored at `4f9f7bf` still replays with the same key;
* `CreateTaskOutcome.stages` is omitted from JSON when empty and defaults to
  `[]` when decoding, so an old stored response decodes and re-serializes to its
  original bytes (no `stages` key);
* storing `simple = false` and replaying with `simple = true` (or the reverse)
  is an idempotency conflict in both directions, because the request bytes
  differ.

Editor changes are set semantics: the resulting editor set is
`((stored ∪ add) \ remove)`, minus the owner, which is never stored as an
editor. Adding an actor already present, removing an absent one, or naming the
owner changes nothing by itself, and the request is a successful no-op
(`applied = false`, no version bump) once the resulting set equals the stored
set — a productive addition or removal in the same request is always applied.
The owner is never removable through `--remove`: ownership already carries the
edit right, so a stored entry could only drift. An actor named in **both**
`--add` and `--remove` of one request is ambiguous: neither "add wins" nor
"remove wins" was approved, so it is rejected as `usage` with
`details.reason = "conflicting_role_change"` and `details.actor`, and nothing is
applied.

## 8. Stages (implemented by microcommit 3)

```rust
pub struct StageRecord {
    pub id: StageId,
    pub task_id: TaskId,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub approver: Option<String>,
    pub definition_revision: Version,
    pub version: Version,
    pub created_at_ms: Timestamp,
}

pub struct AddStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub task_id: TaskId,
    pub title: String,
    pub description: Option<String>,
    pub required: bool,
    pub expected_task_version: Version,
}

pub struct EditStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub title: Option<String>,          // None = unchanged
    pub description: Option<String>,    // None = unchanged
    pub clear_description: bool,
    pub required: Option<bool>,         // None = unchanged
    pub expected_stage_version: Version,
}

pub struct StageApproverRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub approver: Option<String>,       // None = inherit task default, then owner
    pub expected_stage_version: Version,
}

pub struct RemoveStageRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub expected_task_version: Version,
    pub expected_stage_version: Version,
}

impl Database {
    pub fn add_stage(&mut self, request: &AddStageRequest) -> Result<StageEditOutcome, OlorError>;
    pub fn describe_stage(&self, stage: StageId) -> Result<StageDetail, OlorError>;
    pub fn edit_stage(&mut self, request: &EditStageRequest) -> Result<StageEditOutcome, OlorError>;
    pub fn set_stage_approver(&mut self, request: &StageApproverRequest) -> Result<StageEditOutcome, OlorError>;
    pub fn remove_stage(&mut self, request: &RemoveStageRequest) -> Result<StageEditOutcome, OlorError>;
}
```

`StageEditOutcome { stage: Option<StageRecord>, task_version: Version, applied: bool, #[serde(skip)] replayed: bool }`
(`stage = None` after removal). `StageDetail { stage: StageRecord, dependencies: Vec<StageDependency> }`.

**Implemented wire output (microcommit 3).**

* every stage mutation returns `stage`, `task_version` and `applied`;
  `stage add` and `stage remove` advance `task_version`, local edits report the
  unchanged task version;
* `stage add`, `stage edit` and `stage remove` require the owner or an editor
  (`actor_not_owner_or_editor`); `stage approver set` requires the owner
  (`actor_not_owner`), because the approver override is role metadata and an
  editor must not appoint its own reviewer;
* `stage show` returns `stage`, `dependencies` and `effective_approver`:
  `dependencies` holds **every** stored edge with the stage on either endpoint
  (`stage_id` or `depends_on_stage_id`), ordered by `stage_id` then
  `depends_on_stage_id`, read in one snapshot with two indexed statements
  (primary key for outgoing edges, the predecessor index for incoming ones). A
  stage with no incident edge prints `[]`. `effective_approver` is resolved at
  read time as stage override → task default → owner (§11); it is additive to
  the frozen `StageDetail` shape, is never stored, and grants no edit right;
* `stage remove` refuses with `conflict`, `details.reason =
  "stage_has_dependencies"`, `details.stage_id`, and sorted
  `details.dependent_stage_ids` (stages whose `depends_on_stage_id` is this
  stage) and `details.predecessor_stage_ids` (stages this stage depends on).
  Nothing is deleted and no edge is edited;
* version conflicts carry `details.reason = "stale_version"`, `details.entity`
  (`"task"` or `"stage"`), `details.id`, `details.expected_version` and
  `details.current_version`;
* an unknown stage is `not_found`, `details.reason = "unknown_stage"`.
* `stage edit` rejects `description` together with `clear_description` as
  `usage` (`details.field = "description"`); at the CLI, `--description` and
  `--clear-description`, and `--required`/`--optional`, are clap conflicts, and
  `stage add` with neither required flag is `usage`.

Semantics:

* `stage add` is a task-graph edit: it compares and advances **task** version;
  the new stage starts at `version = 1`, `definition_revision = 1`.
* `stage edit` and `stage approver set` are local definition/approver changes:
  they compare and advance **stage** version and leave other stages and the task
  version untouched. `definition_revision` advances only when `title`,
  `description` or `required` changes; an approver-only change bumps `version`
  and not `definition_revision`.
* `stage remove` compares **both** versions (a contract choice, not a user
  decision: a task-version bump alone can destroy a stage definition edit the
  caller has not seen), then requires zero
  incident edges: otherwise `conflict`, `details.reason =
  "stage_has_dependencies"`, with sorted `dependent_stage_ids` and
  `predecessor_stage_ids` so the caller knows exactly what to remove first.
  Removing a stage advances the task version. Phase 2 has no attempts, so no
  execution guard beyond this exists.
* Multiple roots, disconnected components and optional stages are valid.

## 9. Dependency graph (implemented by microcommit 4)

```rust
pub struct StageDependency { pub stage_id: StageId, pub depends_on_stage_id: StageId, pub created_at_ms: Timestamp }

pub struct AddStageDependencyRequest {
    pub idempotency_key: IdempotencyKey,
    pub actor: ActorMetadata,
    pub stage_id: StageId,
    pub depends_on_stage_id: StageId,
    pub expected_task_version: Version,
}

pub struct RemoveStageDependencyRequest { /* same fields */ }

impl Database {
    pub fn add_stage_dependency(&mut self, request: &AddStageDependencyRequest) -> Result<TaskEditOutcome, OlorError>;
    pub fn remove_stage_dependency(&mut self, request: &RemoveStageDependencyRequest) -> Result<TaskEditOutcome, OlorError>;
}

// src/dag.rs — pure, no SQL, no I/O
pub enum DagError {
    SelfDependency { stage: StageId },
    DuplicateDependency { stage: StageId, depends_on: StageId },
    UnknownStage { stage: StageId },
    Cycle { path: Vec<StageId> },
}

/// Validates the whole task graph and returns one deterministic topological
/// order. Ties are resolved by ascending canonical stage id text.
pub fn validate(stage_ids: &[StageId], edges: &[(StageId, StageId)]) -> Result<Vec<StageId>, DagError>;
```

Both endpoints of an edge carry a composite foreign key to the same task (§3.1),
so a cross-task edge is a `not_found` (`details.reason = "stage_not_in_task"`,
`details.stage_id`, `details.task_id`) before it can be persisted. The graph is
validated as a whole under the write lock, in the same transaction as the version
advance. Evaluation of eligibility waits for execution in Phase 3; an explicit
edge blocks **regardless** of the predecessor's `required` flag, and nothing in
Phase 2 claims otherwise.

**Implemented wire output (microcommit 4).**

* both verbs return the frozen `TaskEditOutcome` (`task`, `applied`; the
  response carries no separate `task_version`, so the advanced `task.version`
  is the reported version) and both advance **only** the task version; stage
  versions and `definition_revision` are never touched by an edge. `applied` is
  always `true` on success, because **no edge mutation is a no-op** (§10.4):
  a stored edge is `conflict`/`duplicate_dependency`, an absent one is
  `not_found`/`dependency_not_found`;
* canonical request bytes are `operation` (`stage.depends.add` /
  `stage.depends.remove`), the validated actor, both endpoint ids in canonical
  text form, and `expected_task_version` — fixed order, no generated values
  (§10.3). The order of the checks inside the transaction is receipt →
  authorization → version → domain, so a caller without authority learns no
  version and a refused edit writes no receipt;
* `stage depends add` loads the dependent stage, then its task, then the
  predecessor. An id nothing knows is `not_found`/`unknown_stage` (with
  `details.stage_id`); an existing stage of another task is
  `not_found`/`stage_not_in_task` with `details.stage_id` (the foreign
  endpoint) and `details.task_id` (the task whose graph was being edited). The
  composite foreign key in §3.1 rejects the same row independently;
* the task's stage ids and stored edge pairs are read in two `task_id`-scoped
  statements and never one per row; the proposed edge is appended in memory and
  the **whole** graph is validated before any write. `EXPLAIN QUERY PLAN`
  evidence: the stage-id read searches the `UNIQUE (task_id, id)` key and the
  edge read searches `stage_dependencies_predecessor` with `task_id = ?`, both
  without a table scan; no `ORDER BY` is requested for the edge read because
  validation is order-independent and the sort would only cost a temporary
  b-tree;
* `DagError` mapping: `SelfDependency` → `usage`, `details.reason =
  "self_dependency"`, `details.stage_id`; `DuplicateDependency` → `conflict`,
  `details.reason = "duplicate_dependency"`, `details.stage_id`,
  `details.depends_on_stage_id`; `UnknownStage` → `not_found`/`unknown_stage`
  (unreachable after the endpoint loads; kept as the safety net); `Cycle` →
  `invalid_transition`, `details.reason = "dependency_cycle"`, `details.cycle`
  listing the closed path in real edge direction, first element repeated last.
  The witness is deterministic: it starts at the smallest stuck stage and takes
  the smallest stuck predecessor, so it is independent of input edge order;
* `stage depends remove` refuses a self pair with the same `usage`,
  `self_dependency` answer instead of trying to delete a row the DDL forbids
  (`CHECK (stage_id <> depends_on_stage_id)`), then deletes exactly
  `(task_id, stage_id, depends_on_stage_id)`. Zero affected rows — an absent
  edge, an unknown predecessor or a predecessor of another task — is
  `not_found`/`dependency_not_found` with `details.stage_id` and
  `details.depends_on_stage_id`. This asymmetry with `add` is deliberate: no
  such edge can be stored, so "the edge is not there" is the truthful answer,
  while `add` can and does distinguish the foreign endpoint;
* after the delete the stored graph is revalidated in the same transaction
  (§10.1). Removing an edge cannot create a loop, so a failure there means the
  stored graph was already corrupt and is reported as
  `invalid_persisted_data` (`details.task_id`, `details.dag_error`), never as
  the caller's mistake;
* a failed version advance (counter exhaustion) is `internal`; the whole edge
  mutation, including the row it already wrote or deleted, rolls back with it,
  and no receipt is stored;
* owner and editors edit the graph (`actor_not_owner_or_editor`, exit 5); the
  effective approver alone never may, and being an editor does not imply role
  management. Every check re-reads the rows inside `BEGIN IMMEDIATE`, so a
  caller removed from the editor list between requests is refused before any
  version is disclosed.

**Contract note recorded by this slice.** §9 freezes exactly four `DagError`
variants and none of them names a duplicate *vertex*, while a topological order
is a permutation of the distinct stages. `validate` therefore **collapses**
repeated ids in `stage_ids` instead of inventing a fifth public error; no
storage path can produce a repeated stage, so this is only reachable from direct
callers of the pure function.

## 10. Versions, concurrency and no-ops

### 10.1 Version boundaries

| Mutation | Protected version | Also revalidated in the transaction |
|---|---|---|
| work item metadata/associations | `WorkItem.version` (initial 1) | referenced repositories exist |
| task editors, default approver | `Task.version` | actor role, target actors |
| stage add / stage remove / edge add / edge remove | `Task.version` | graph validity, both stage versions when removing |
| stage definition (`title`, `description`, `required`) | `Stage.version` | actor role, task ownership unchanged |
| stage approver override | `Stage.version` | actor role |

`expected_*_version` is caller intent, not authority: the current row is
reloaded inside `BEGIN IMMEDIATE` and authorization is re-evaluated there.
A mismatch is `conflict` with `details.reason = "stale_version"`,
`details.entity`, `details.id`, `details.expected_version` and
`details.current_version` (the current version is returned so the caller can
retry). Check order is always: idempotency receipt → authorization → version →
domain validation (a caller without authority learns nothing about versions).

Phase 2 has no verb that changes a work item after creation, so
`WorkItem.version` stays `1`; the column and the `Version` type are already in
the DDL so the first edit verb adds behaviour, not DDL.

### 10.2 Concurrency

Two processes racing on the same expected version: `BEGIN IMMEDIATE`
serialises them, the loser reloads the row and fails `stale_version`; only one
mutation and one receipt commit. Repeating the losing request with a **new**
key and the current version is a new request and is evaluated on its merits.

### 10.3 Canonical request bytes per operation

Each mutation freezes its own operation string and field order in
`src/storage/<slice>.rs`, following §6.3: operation, validated actor, semantic
parameters with explicit defaults normalised, sorted/deduplicated collections,
`expected_*_version`, and generated-value-free content. Flags that only change
presentation never enter the bytes.

### 10.4 No-op semantics

After the idempotency replay check and the authorization/version revalidation,
an edit whose effective state would not change is a **successful no-op**: no
version bump, no `definition_revision` bump, a normal receipt, and
`applied = false` in the response. It is still a distinct request for
idempotency purposes (different bytes than the mutating one). Concretely:

| Verb | No-op case |
|---|---|
| `task editors set` | the resulting editor set (§7) equals the stored set |
| `task approver set` | the stored default approver already equals the request |
| `stage edit` | supplied definition fields equal the stored values |
| `stage approver set` | the stored override already equals the request |
| `work create` (only mutation here) | **not** a no-op: identical bytes replay the original receipt; different bytes create a new work item |

Dependency changes are **never** no-ops: adding an existing edge is
`conflict`/`duplicate_dependency`, adding one that would close a cycle is
`invalid_transition`/`dependency_cycle`, and removing an absent edge is
`not_found`/`dependency_not_found`.

## 11. Authorization and approver resolution

Actor identity is advisory metadata, not authentication: Olorin checks the
recorded responsibility, never a real identity.

```rust
// src/roles.rs — frozen signatures, slice 2
pub enum TaskRole { Owner, Editor, Reader }

/// The effective approver never implies edit authority.
pub fn effective_approver<'a>(stage: Option<&'a str>, task: Option<&'a str>, owner: &'a str) -> &'a str;

/// Owner and editors may edit the graph and stage definitions.
//
// The effective approver is deliberately not an input: it cannot change the
// authorization answer, and taking it would invite the opposite assumption.
pub fn task_role(actor: &str, owner: &str, editors: &[String]) -> TaskRole;

pub fn may_edit(role: TaskRole) -> bool;          // Owner | Editor
pub fn may_manage_roles(role: TaskRole) -> bool;  // Owner only
```

Resolution order for "who may accept" is: stage override, then the task's
explicit default, then the owner. The role function only distinguishes
owner/editor/reader for mutation authorization; being the effective approver
alone grants **no** edit right, which is why it is not a parameter. The two
reason codes are exported as `roles::REASON_ACTOR_NOT_OWNER` and
`roles::REASON_ACTOR_NOT_OWNER_OR_EDITOR` so only the pure module names them. Ownership transfer, account/group management and
an independent-review policy are out of scope.

There is no task title/description edit verb in Phase 2 (sequencing revision
above); if one is added later it is metadata, edited by owner or editor.

Authorization failures are `invalid_transition` (exit 5), because the command is
structurally valid but not allowed in the current ownership state, with
`details.reason`:

| situation | reason |
|---|---|
| role metadata changed by a non-owner | `actor_not_owner` |
| graph or stage definition changed by a reader | `actor_not_owner_or_editor` |

## 12. Ordering and defaults

* `work list`: `created_at_ms`, then `id` (UUID order is a tie-break only, never
  causality). Stable across runs and unaffected by concurrent inserts.
* work item `repositories`: `canonical_git_common_dir`.
* `task show` stages: `created_at_ms`, then `id`; dependencies: `stage_id`, then
  `depends_on_stage_id` (both canonical text order).
* `stage depends` topological order (pure module): ascending canonical stage id
  among ready nodes.
* `task editors` and any actor list: ascending byte order.
* No default repository: a work item with none is valid and prints `[]`.
* No implicit repository registration or worktree/work-item binding, ever.
* Default approver: none stored; the owner is the fallback at resolution time.
* `stage add` requires an explicit `--required` or `--optional`.

## 13. Stable diagnostic reason codes

`details.reason` is a stable snake_case code; messages may change. Codes already
frozen by the Foundation (`missing`, `partial_schema`, `foreign_schema`,
`schema_incomplete`, `schema_too_new`, `busy`, `read_only`, `cannot_open`,
`not_a_database`, `sqlite`, `permission_denied`, `io`,
`undecodable_receipt`, `unexpected_sqlite_type`, `id_blob_length`,
`empty_text`, `not_a_boolean`) keep their meaning. Phase 2 adds the codes below;
only `unknown_repository` and `schema_collision` are produced by microcommit 1,
the rest belong to the slices named in §1.

| reason | code | exit | meaning |
|---|---|---|---|
| `unknown_repository` | `not_found` | 3 | `work create` referenced an unregistered repository id |
| `unknown_work_item` | `not_found` | 3 | `task create` referenced an unknown work item |
| `unknown_stage` | `not_found` | 3 | stage id unknown |
| `stage_not_in_task` | `not_found` | 3 | the other endpoint of an edge belongs to a different task |
| `dependency_not_found` | `not_found` | 3 | `stage depends remove` for an edge that is not stored |
| `stale_version` | `conflict` | 4 | expected version is not the current one |
| `duplicate_dependency` | `conflict` | 4 | the edge is already stored |
| `stage_has_dependencies` | `conflict` | 4 | `stage remove` refused; incident edges listed |
| `self_dependency` | `usage` | 2 | a stage cannot depend on itself |
| `dependency_cycle` | `invalid_transition` | 5 | the edge would close a cycle; `details.cycle` lists the path |
| `actor_not_owner` | `invalid_transition` | 5 | role metadata changed by a non-owner |
| `actor_not_owner_or_editor` | `invalid_transition` | 5 | graph/definition changed by a reader |
| `conflicting_role_change` | `usage` | 2 | one request adds and removes the same actor; nothing is applied |

`schema_collision` (`storage`, exit 6) is the v2 counterpart of
`partial_schema`: a v1 database already contains a **table** whose name v2
needs. A view or index holding a v2 name is not pre-checked; its `CREATE` fails
inside the migration transaction and the whole migration rolls back with the
version unchanged, which is proven by the rollback test.

## 14. Not promised by Phase 2

No claims, leases, attempts, submit/accept/reject, task closure, stage status,
eligibility answers, findings, evidence, external refs, worktree binding,
workflow dashboard counts, automation, human-readable output, retention or
packaging. `status` keeps `workflow.implemented = false`; the flag describes the
execution workflow (task/stage lifecycle), not the existence of work items, and
no count is fabricated for any area that has no rows or no implementation.
