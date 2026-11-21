# Olorin — Phase 4 contract (durable context)

**Status:** frozen for Phase 4. Every Phase 4 slice implements against this
document. Changing a name, signature, DTO field, JSON tag, table, column,
constraint, error code, `details` key, reason code, or ordering rule is a
contract gap: report it to the parent integrator, do not edit around it.

**Authority:** `docs/spec/olorin.md` (product) prevails;
`docs/architecture.md` explains the reasoning;
`docs/implementation-contract.md` (v1), `docs/phase-2-contract.md` (v2), and
`docs/phase-3-contract.md` (v3) stay frozen and are extended additively, never
rewritten, by this document.

**Scope of Phase 4:**
1. **Schema v4 (`PRAGMA user_version = 4`):** 100% additive on v1+v2+v3 (four
   new `STRICT` tables, zero `ALTER TABLE`), preserving every v1/v2/v3 row and
   `idempotency_keys` receipt byte-for-byte.
2. **Repository-scoped findings:** `finding add`, `finding update`,
   `finding list`, `finding show` — durable beyond the lifetime of their
   originating task (Invariant #12), independently editable with optimistic
   concurrency (`Finding.version`), explicit disposition (`open`, `resolved`,
   `dismissed`, `deferred`), optional origin links (`work_item_id`, `task_id`,
   `stage_id`, `attempt_id`), never blocking work or auto-creating tasks.
3. **Lightweight evidence:** `evidence add`, `evidence list` attached to an
   attempt or a finding — explicit `kind`, external `reference` and/or short
   `inline_text` (max `MAX_INLINE_EVIDENCE_BYTES = 4096` bytes), optional
   `description` and `source` provenance. No authenticity attestation.
4. **External references:** `ref add`, `ref list` attached to a work item,
   task, stage, attempt, or finding — generic `system`, `external_id` and/or
   `url`, optional `title`. No remote synchronization or content fetching.
5. **Explicit worktree-to-work-item binding:** `worktree bind`,
   `worktree unbind` — explicit 1-to-0..1 binding per registered worktree,
   never inferred from `repo register`, `stage claim`, or read commands
   (Invariant #13).
6. **Concise repo-aware `olor status`:** strictly read-only summary of the
   registered repository's active (open) tasks, stage counts
   (`eligible`/`claimed`/`stale`/`submitted`/`blocked_by_dependencies`), bound
   work item (if the current worktree is bound), and count of unresolved
   (`open`) findings — zero fabricated counts when storage is uninitialized or
   the repository is unregistered/ambiguous.

**Out of scope for Phase 4:** cross-platform packaging, human-readable output,
license selection, background daemons, remote issue-tracker API sync, evidence
verification/attestation, and retention/archival engines.

---

## 1. Module boundaries and slice ownership

| Slice / Wave | Files | Content |
|---|---|---|
| Shared (Orchestrator) | `docs/phase-4-contract.md`, `.agents/plans/*`, `src/ids.rs`, `src/models.rs` | Frozen contract, `FindingId`/`EvidenceId`/`ExternalRefId`, Phase 4 DTOs & validators |
| Wave 1 (DeepSeek) | `src/storage/schema.rs`, `src/storage/codec.rs`, `src/storage/mod.rs`, `tests/phase4_schema.rs`, schema assertions in `tests/foundation_storage.rs`, `tests/phase2_work.rs`, `tests/phase3_schema.rs` | Schema v4 DDL, additive `0/1/2/3→4` migrations & collisions, v4 row decoders, constraint & migration tests |
| Wave 2A (DeepSeek) | `src/storage/finding.rs`, `tests/phase4_findings.rs` | `add_finding`, `update_finding`, `list_findings`, `describe_finding` |
| Wave 2B (DeepSeek) | `src/storage/context.rs`, `src/storage/work.rs`, `tests/phase4_context.rs` | `add_evidence`, `list_evidence`, `add_external_ref`, `list_external_refs`, `bind_worktree`, `unbind_worktree`, `WorkItemDetail.bound_worktree_ids` |
| Wave 2C (DeepSeek) | `src/storage/status.rs`, `src/status.rs`, `tests/phase4_status.rs`, workflow status updates in `tests/foundation_cli.rs` & `tests/phase3_cli.rs` | Indexed read-only `Database::repository_workflow_summary` & repo-aware `status::report` |
| Wave 3 (DeepSeek) | `src/cli/mod.rs`, `tests/phase4_cli.rs` | All Phase 4 CLI commands + real-binary E2E tests (Invariants #12, #13, full context flows) |
| Wave 4 (Hydrogen ×2) | Read-only verification & review | Independent storage/schema/indexes audit + CLI/status/invariants audit |

Purity rules preserved:
- `rg -n "rusqlite|crate::storage|Database" src/dag.rs src/roles.rs src/execution.rs` → zero matches.
- `src/cli/**` contains no SQL and no Git/process invocation.
- `src/status.rs` contains no SQL and no Git invocation.

---

## 2. Schema v4 (`PRAGMA user_version = 4`)

100% additive on top of frozen `V1_DDL`, `V2_DDL`, and `V3_DDL`.

### 2.1 Exact V4 DDL

```sql
CREATE TABLE findings (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    repository_id       BLOB    NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
                                CHECK (typeof(repository_id) = 'blob' AND length(repository_id) = 16),
    title               TEXT    NOT NULL CHECK (length(title) > 0),
    description         TEXT    CHECK (description IS NULL OR length(description) > 0),
    disposition         TEXT    NOT NULL
                                CHECK (disposition IN ('open', 'resolved', 'dismissed', 'deferred')),
    disposition_reason  TEXT    CHECK (disposition_reason IS NULL OR length(disposition_reason) > 0),
    work_item_id        BLOB    REFERENCES work_items(id) ON DELETE RESTRICT
                                CHECK (work_item_id IS NULL OR (typeof(work_item_id) = 'blob' AND length(work_item_id) = 16)),
    task_id             BLOB    REFERENCES tasks(id) ON DELETE RESTRICT
                                CHECK (task_id IS NULL OR (typeof(task_id) = 'blob' AND length(task_id) = 16)),
    stage_id            BLOB    REFERENCES stages(id) ON DELETE RESTRICT
                                CHECK (stage_id IS NULL OR (typeof(stage_id) = 'blob' AND length(stage_id) = 16)),
    attempt_id          BLOB    REFERENCES attempts(id) ON DELETE RESTRICT
                                CHECK (attempt_id IS NULL OR (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16)),
    version             INTEGER NOT NULL CHECK (version > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    updated_at_ms       INTEGER NOT NULL,
    updated_by_actor    TEXT    NOT NULL CHECK (length(updated_by_actor) > 0),
    updated_by_session  TEXT,
    updated_by_harness  TEXT,
    CHECK (
        (disposition = 'open' AND disposition_reason IS NULL)
        OR (disposition = 'resolved')
        OR (disposition IN ('dismissed', 'deferred') AND disposition_reason IS NOT NULL)
    )
) STRICT;

CREATE INDEX findings_created ON findings (created_at_ms, id);
CREATE INDEX findings_repository_disposition
    ON findings (repository_id, disposition, created_at_ms, id);

CREATE TABLE evidence (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    target_entity       TEXT    NOT NULL CHECK (target_entity IN ('attempt', 'finding')),
    attempt_id          BLOB    REFERENCES attempts(id) ON DELETE RESTRICT
                                CHECK (attempt_id IS NULL OR (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16)),
    finding_id          BLOB    REFERENCES findings(id) ON DELETE RESTRICT
                                CHECK (finding_id IS NULL OR (typeof(finding_id) = 'blob' AND length(finding_id) = 16)),
    kind                TEXT    NOT NULL CHECK (length(kind) > 0),
    reference           TEXT    CHECK (reference IS NULL OR length(reference) > 0),
    inline_text         TEXT    CHECK (inline_text IS NULL OR length(inline_text) > 0),
    description         TEXT    CHECK (description IS NULL OR length(description) > 0),
    source              TEXT    CHECK (source IS NULL OR length(source) > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    CHECK (
        (target_entity = 'attempt' AND attempt_id IS NOT NULL AND finding_id IS NULL)
        OR (target_entity = 'finding' AND finding_id IS NOT NULL AND attempt_id IS NULL)
    ),
    CHECK (reference IS NOT NULL OR inline_text IS NOT NULL)
) STRICT;

CREATE INDEX evidence_attempt
    ON evidence (attempt_id, created_at_ms, id)
    WHERE attempt_id IS NOT NULL;

CREATE INDEX evidence_finding
    ON evidence (finding_id, created_at_ms, id)
    WHERE finding_id IS NOT NULL;

CREATE TABLE external_refs (
    id                  BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(id) = 'blob' AND length(id) = 16),
    target_entity       TEXT    NOT NULL
                                CHECK (target_entity IN ('work_item', 'task', 'stage', 'attempt', 'finding')),
    work_item_id        BLOB    REFERENCES work_items(id) ON DELETE RESTRICT
                                CHECK (work_item_id IS NULL OR (typeof(work_item_id) = 'blob' AND length(work_item_id) = 16)),
    task_id             BLOB    REFERENCES tasks(id) ON DELETE RESTRICT
                                CHECK (task_id IS NULL OR (typeof(task_id) = 'blob' AND length(task_id) = 16)),
    stage_id            BLOB    REFERENCES stages(id) ON DELETE RESTRICT
                                CHECK (stage_id IS NULL OR (typeof(stage_id) = 'blob' AND length(stage_id) = 16)),
    attempt_id          BLOB    REFERENCES attempts(id) ON DELETE RESTRICT
                                CHECK (attempt_id IS NULL OR (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16)),
    finding_id          BLOB    REFERENCES findings(id) ON DELETE RESTRICT
                                CHECK (finding_id IS NULL OR (typeof(finding_id) = 'blob' AND length(finding_id) = 16)),
    system              TEXT    NOT NULL CHECK (length(system) > 0),
    external_id         TEXT    CHECK (external_id IS NULL OR length(external_id) > 0),
    url                 TEXT    CHECK (url IS NULL OR length(url) > 0),
    title               TEXT    CHECK (title IS NULL OR length(title) > 0),
    created_at_ms       INTEGER NOT NULL,
    created_by_actor    TEXT    NOT NULL CHECK (length(created_by_actor) > 0),
    created_by_session  TEXT,
    created_by_harness  TEXT,
    CHECK (
        (target_entity = 'work_item' AND work_item_id IS NOT NULL AND task_id IS NULL AND stage_id IS NULL AND attempt_id IS NULL AND finding_id IS NULL)
        OR (target_entity = 'task' AND work_item_id IS NULL AND task_id IS NOT NULL AND stage_id IS NULL AND attempt_id IS NULL AND finding_id IS NULL)
        OR (target_entity = 'stage' AND work_item_id IS NULL AND task_id IS NULL AND stage_id IS NOT NULL AND attempt_id IS NULL AND finding_id IS NULL)
        OR (target_entity = 'attempt' AND work_item_id IS NULL AND task_id IS NULL AND stage_id IS NULL AND attempt_id IS NOT NULL AND finding_id IS NULL)
        OR (target_entity = 'finding' AND work_item_id IS NULL AND task_id IS NULL AND stage_id IS NULL AND attempt_id IS NULL AND finding_id IS NOT NULL)
    ),
    CHECK (external_id IS NOT NULL OR url IS NOT NULL)
) STRICT;

CREATE INDEX external_refs_work_item
    ON external_refs (work_item_id, created_at_ms, id)
    WHERE work_item_id IS NOT NULL;
CREATE INDEX external_refs_task
    ON external_refs (task_id, created_at_ms, id)
    WHERE task_id IS NOT NULL;
CREATE INDEX external_refs_stage
    ON external_refs (stage_id, created_at_ms, id)
    WHERE stage_id IS NOT NULL;
CREATE INDEX external_refs_attempt
    ON external_refs (attempt_id, created_at_ms, id)
    WHERE attempt_id IS NOT NULL;
CREATE INDEX external_refs_finding
    ON external_refs (finding_id, created_at_ms, id)
    WHERE finding_id IS NOT NULL;

CREATE TABLE worktree_work_item_bindings (
    worktree_id      BLOB    NOT NULL PRIMARY KEY
                             REFERENCES worktrees(id) ON DELETE RESTRICT
                             CHECK (typeof(worktree_id) = 'blob' AND length(worktree_id) = 16),
    work_item_id     BLOB    NOT NULL
                             REFERENCES work_items(id) ON DELETE RESTRICT
                             CHECK (typeof(work_item_id) = 'blob' AND length(work_item_id) = 16),
    bound_at_ms      INTEGER NOT NULL,
    bound_by_actor   TEXT    NOT NULL CHECK (length(bound_by_actor) > 0),
    bound_by_session TEXT,
    bound_by_harness TEXT
) STRICT;

CREATE INDEX worktree_bindings_work_item
    ON worktree_work_item_bindings (work_item_id, worktree_id);
```

### 2.2 Migration rules (`ensure_schema`)

| `user_version` | Action |
|---|---|
| `0` | ownership check → apply V1+V2+V3+V4, `user_version = 4` |
| `1` | V1 present, refuse v2/v3/v4 table collision → apply V2+V3+V4, `user_version = 4` |
| `2` | V2 present, refuse v3/v4 table collision → apply V3+V4, `user_version = 4` |
| `3` | V3 present (15 tables), refuse v4 table collision → apply V4, `user_version = 4` |
| `4` | all 19 owned tables present → no-op |
| `> 4` | `schema_too_new` (`supported_version = 4`) |

Reads on v0/v1/v2/v3 return `migration_required` (`required_version = 4`) without modifying the file.

---

## 3. Identifiers

| Type | Prefix | JSON | SQLite | `ENTITY` |
|---|---|---|---|---|
| `FindingId` | `find_` | `"find_<uuid>"` | `BLOB` 16 | `"finding"` |
| `EvidenceId` | `ev_` | `"ev_<uuid>"` | `BLOB` 16 | `"evidence"` |
| `ExternalRefId` | `ref_` | `"ref_<uuid>"` | `BLOB` 16 | `"external ref"` |

---

## 4. Field validation limits (`src/models.rs`)

- `MAX_EVIDENCE_KIND_BYTES = 64`: ASCII alphanumeric plus `-`, `_`, `.`, `:`, non-empty.
- `MAX_REFERENCE_BYTES = 2048`: non-empty, no control characters, no leading/trailing whitespace.
- `MAX_INLINE_EVIDENCE_BYTES = 4096`: non-empty, newlines and tabs allowed, no other control characters, no leading/trailing whitespace.
- `MAX_SOURCE_BYTES = 200`: non-empty, no control characters, no leading/trailing whitespace.
- `MAX_EXTERNAL_SYSTEM_BYTES = 64`: ASCII alphanumeric plus `-`, `_`, `.`, non-empty.
- `MAX_EXTERNAL_ID_BYTES = 200`: non-empty, no control characters, no leading/trailing whitespace.

---

## 5. Storage API (`Database` methods)

### Wave 2A (`src/storage/finding.rs`)
```rust
impl Database {
    pub fn add_finding(&mut self, request: &AddFindingRequest) -> Result<AddFindingOutcome, OlorError>;
    pub fn update_finding(&mut self, request: &UpdateFindingRequest) -> Result<UpdateFindingOutcome, OlorError>;
    pub fn list_findings(&self, filter: &ListFindingsFilter) -> Result<Vec<FindingRecord>, OlorError>;
    pub fn describe_finding(&self, finding: FindingId) -> Result<FindingDetail, OlorError>;
}
```
Semantics:
- `add_finding`: requires registered `repository_id` (`not_found`/`unknown_repository`). Optional origin ids (`work_item_id`, `task_id`, `stage_id`, `attempt_id`) are validated to exist (`unknown_work_item`/`not_found task`/`unknown_stage`/`unknown_attempt`) AND be hierarchically consistent if multiple are provided (`origin_mismatch`, `usage` exit 2 — e.g. `stage.task_id != task_id`, `attempt.stage_id != stage_id`, `task.work_item_id != work_item_id`). A finding MAY reference an already-closed task/stage/attempt (findings outlive tasks!). Starts at `version = 1`, `disposition = Open`, `disposition_reason = None`.
- `update_finding`: optimistic concurrency on `expected_version` (`stale_version`, exit 4). Independently editable even if originating task is closed!
  - `disposition` transitions:
    - Target `Open`: reason MUST end up `None` (if caller passes `--reason` without changing from `Open`, or transitions to `Open` with `--reason`, reject with `usage` + `details.field = "reason"`; transitioning from `Resolved`/`Dismissed`/`Deferred` to `Open` clears stored `disposition_reason` automatically unless caller explicitly passed a conflicting `--reason`).
    - Target `Resolved`: `disposition_reason` optional (cleared if `--clear-reason`, kept if unchanged when already `Resolved`, replaced if `--reason` supplied).
    - Target `Dismissed` or `Deferred`: effective `disposition_reason` MUST be `Some(...)` (if resulting reason would be `None`, reject with `usage` + `details.field = "reason"`).
  - If effective `(title, description, disposition, disposition_reason)` equals stored values: successful no-op (`applied = false`, no version bump, receipt written).
- `list_findings`: read-only snapshot; filters by optional `repository_id`, optional `disposition`, optional `unresolved_only` (`disposition == Open`); ordered by `created_at_ms, id`.
- `describe_finding`: read-only snapshot loading `finding`, its `evidence` (ordered by `created_at_ms, id`), and its `external_refs` (ordered by `created_at_ms, id`).

### Wave 2B (`src/storage/context.rs` + `src/storage/work.rs`)
```rust
impl Database {
    pub fn add_evidence(&mut self, request: &AddEvidenceRequest) -> Result<AddEvidenceOutcome, OlorError>;
    pub fn list_evidence(&self, target: EvidenceTarget) -> Result<Vec<EvidenceRecord>, OlorError>;
    pub fn add_external_ref(&mut self, request: &AddExternalRefRequest) -> Result<AddExternalRefOutcome, OlorError>;
    pub fn list_external_refs(&self, target: ExternalRefTarget) -> Result<Vec<ExternalRefRecord>, OlorError>;
    pub fn bind_worktree(&mut self, request: &BindWorktreeRequest) -> Result<BindWorktreeOutcome, OlorError>;
    pub fn unbind_worktree(&mut self, request: &UnbindWorktreeRequest) -> Result<UnbindWorktreeOutcome, OlorError>;
}
```
Semantics:
- `add_evidence`: requires at least one of `reference` or `inline_text` (`usage`, `details.field = "evidence"`). Target existence checked (`unknown_attempt` or `unknown_finding`). If target is `Attempt`, parent task MUST be open (`task_closed`, exit 5). If target is `Finding`, allowed even after originating task closes!
- `list_evidence`: read-only snapshot, verifies target exists (`unknown_attempt` / `unknown_finding`), returns ordered by `created_at_ms, id`.
- `add_external_ref`: requires at least one of `external_id` or `url` (`usage`, `details.field = "reference"`). Target existence checked. If target is `Task`, `Stage`, or `Attempt`, parent task MUST be open (`task_closed`, exit 5). If target is `WorkItem` or `Finding`, allowed regardless of task closures!
- `list_external_refs`: read-only snapshot, verifies target exists, returns ordered by `created_at_ms, id`.
- `bind_worktree`: verifies `worktree_id` exists (`not_found`/`unknown_worktree`) and `work_item_id` exists (`not_found`/`unknown_work_item`). If already bound to same `work_item_id`: successful no-op (`applied = false`, receipt written). If already bound to different `work_item_id`: `conflict` (`reason = "worktree_already_bound"`, `details.worktree_id`, `details.current_work_item_id`). Never auto-registers or links repositories.
- `unbind_worktree`: verifies `worktree_id` exists (`not_found`/`unknown_worktree`). If not bound: `not_found` (`reason = "worktree_not_bound"`, `details.worktree_id`). Deletes binding and returns `previous_work_item_id`.
- `src/storage/work.rs`: `list_work_items` and `describe_work_item` populate `WorkItemDetail.bound_worktree_ids` (ascending canonical `WorktreeId` order) in the same read snapshot, zero N+1.

### Wave 2C (`src/storage/status.rs` + `src/status.rs`)
```rust
impl Database {
    pub fn repository_workflow_summary(
        &self,
        repository_id: RepositoryId,
        worktree_id: Option<WorktreeId>,
        now: Timestamp,
    ) -> Result<RepositoryWorkflowSummary, OlorError>;
}
```
Semantics:
- Strictly read-only, runs inside `status::report`'s single `read_snapshot` with one `now = Timestamp::now()?`.
- Resolves `bound_work_item_id` if `worktree_id` is `Some(wt_id)` and bound in `worktree_work_item_bindings`.
- Finds all work items associated with `repository_id` (plus `bound_work_item_id` if bound and not already in the repository set).
- Finds all **open** tasks (tasks with NO row in `task_closures`) under those work items, ordered by `created_at_ms, id`.
- Evaluates each open task's stages using `crate::execution::evaluate_task_eligibility` (in bulk/indexed queries, zero N+1 per stage) to produce:
  - `active_tasks: Vec<ActiveTaskSummary>` (`task_id`, `work_item_id`, `title`, `eligible_stage_ids`, `claimed_stage_ids`, `stale_stage_ids`, `submitted_stage_ids` — each stage id list ascending canonical `StageId`).
  - `stage_counts: WorkflowStageCounts` (`eligible`, `claimed`, `stale`, `submitted`, `blocked_by_dependencies`).
- Counts `unresolved_findings: i64` (`SELECT COUNT(*) FROM findings WHERE repository_id = ?1 AND disposition = 'open'`, served by `findings_repository_disposition`).
- `WorkflowStatus` reports `implemented: true` and `summary: Some(...)` ONLY when `storage` is `Current` AND `context` is `Registered { .. }`; otherwise `implemented: true, summary: None` (never inventing counts for missing/unregistered/ambiguous repositories).

---

## 6. CLI Command Surface (Wave 3)

| Command | Envelope `command` | Notes |
|---|---|---|
| `olor finding add --repository REPO_ID --title TITLE [--description TEXT] [--work WORK_ID] [--task TASK_ID] [--stage STAGE_ID] [--attempt ATTEMPT_ID] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `finding.add` | Write verb |
| `olor finding update <FINDING_ID> --expected-version N [--title TITLE] [--description TEXT \| --clear-description] [--disposition <open\|resolved\|dismissed\|deferred>] [--reason TEXT \| --clear-reason] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `finding.update` | Write verb |
| `olor finding list [--repository REPO_ID] [--disposition <open\|resolved\|dismissed\|deferred>] [--unresolved-only]` | `finding.list` | Read-only (`--disposition` conflicts with `--unresolved-only`) |
| `olor finding show <FINDING_ID>` | `finding.show` | Read-only |
| `olor evidence add (--attempt ATTEMPT_ID \| --finding FINDING_ID) --kind KIND [--ref TEXT] [--inline TEXT] [--description TEXT] [--source TEXT] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `evidence.add` | Write verb; `--attempt` xor `--finding`; at least one of `--ref` / `--inline` |
| `olor evidence list (--attempt ATTEMPT_ID \| --finding FINDING_ID)` | `evidence.list` | Read-only |
| `olor ref add (--work WORK_ID \| --task TASK_ID \| --stage STAGE_ID \| --attempt ATTEMPT_ID \| --finding FINDING_ID) --system SYSTEM [--external-id ID] [--url URL] [--title TITLE] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `ref.add` | Write verb; exactly one target; at least one of `--external-id` / `--url` |
| `olor ref list (--work WORK_ID \| --task TASK_ID \| --stage STAGE_ID \| --attempt ATTEMPT_ID \| --finding FINDING_ID)` | `ref.list` | Read-only |
| `olor worktree bind <WORKTREE_ID> --work WORK_ITEM_ID --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `worktree.bind` | Write verb |
| `olor worktree unbind <WORKTREE_ID> --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `worktree.unbind` | Write verb |

---

## 7. Stable diagnostic `details.reason` codes (Phase 4 additions)

| reason | code | exit | meaning |
|---|---|---|---|
| `unknown_finding` | `not_found` | 3 | finding id does not exist |
| `unknown_worktree` | `not_found` | 3 | worktree id does not exist |
| `worktree_not_bound` | `not_found` | 3 | `worktree unbind` for an unbound worktree |
| `worktree_already_bound` | `conflict` | 4 | worktree is already explicitly bound to a different work item |
| `origin_mismatch` | `usage` | 2 | supplied origin ids (`work`/`task`/`stage`/`attempt`) do not match each other |
