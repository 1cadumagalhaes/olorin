# Olorin — Phase 3 contract (execution correctness)

**Status:** frozen for Phase 3. Every Phase 3 slice implements against this
document. Changing a name, signature, DTO field, JSON tag, table, column,
constraint, error code, `details` key, reason code, ordering rule or version
boundary is a contract gap: report it to the parent integrator, do not edit
around it.

**Authority:** `docs/spec/olorin.md` (product) prevails;
`docs/architecture.md` explains the reasoning;
`docs/implementation-contract.md` (v1) and `docs/phase-2-contract.md` (v2)
stay frozen and are extended additively, never rewritten, by this document.

**Scope of Phase 3:** stage eligibility over the task DAG, explicit stage
assignment, explicit stage supersession, atomic exclusive claims with explicit
leases, lease renewal, stale derivation and explicit recovery/release/transfer,
claim/generation fencing, immutable attempts with execution-definition
snapshots, active-stage edit freeze, submission (`succeeded`/`failed`/
`blocked`), explicit review (`accept`/`reject`), atomic simple-task shortcuts
(`--simple --claim` and `--self-accept --complete-task`), and irreversible
terminal task closure (`complete`/`fail`/`cancel`) with atomic claim
invalidation.

**Out of scope for Phase 3:** repository findings, evidence, external
references, worktree-to-work-item binding, repo-aware workflow board in
`olor status` (`status` keeps `workflow.implemented = false` until Phase 4),
human-readable output, packaging, background daemons, automatic retries, and
license selection.

---

## 1. Confirmed design decisions (closing Phase 2 open questions)

1. **Attempt administrative lifecycle vs execution outcome:**
   An attempt starts at claim acquisition (`lifecycle = active`) with an
   immutable snapshot of the stage definition (`definition_revision`, `title`,
   `description`, `required`). Ending an unsubmitted claim via `release`,
   `recover`, `transfer`, or task closure (`complete`/`fail`/`cancel`) closes
   that attempt administratively as `lifecycle = interrupted` with a typed
   `interruption_reason` (`claim_released`, `claim_recovered`,
   `claim_transferred`, `task_completed`, `task_failed`, `task_cancelled`). It
   never fabricates a `failed` execution outcome. Only `stage submit` produces
   `lifecycle = submitted` with an execution outcome (`succeeded`, `failed`,
   `blocked`), and only `succeeded` carries a `review` state (`pending_review`,
   `accepted`, `rejected`).
2. **Stale means stale — `renew` after expiration:**
   Claim expiration is derived at transaction/read time from `now >= expires_at_ms`.
   An expired claim stays **open** (`ended_at_ms IS NULL`) and exclusively
   occupies the stage (`claims_one_open_per_stage`). Once `now >= expires_at_ms`,
   `stage renew` and `stage submit` MUST refuse with `invalid_transition`
   (`reason = "claim_stale"`). The holder cannot silently self-resurrect a stale
   claim; an authorized actor must explicitly `recover`, `transfer`, or `release`
   it.
3. **Pending reviews on task termination:**
   Closing a task via `task fail`, `task cancel`, or `task complete` atomically
   ends every **open** claim (active or stale) on that task's stages and marks
   their active attempts `interrupted`. Any already-submitted `pending_review`
   attempts are preserved verbatim as historical facts (never silently accepted
   or rejected), and subsequent `stage accept`/`stage reject` calls on a closed
   task are refused with `invalid_transition` (`reason = "task_closed"`).
4. **Lease duration bounds and defaults:**
   `LeaseDuration` is a positive integer in milliseconds:
   `MIN_LEASE_MS = 1`, `DEFAULT_LEASE_MS = 900_000` (15 minutes),
   `MAX_LEASE_MS = 604_800_000` (7 days). Invalid values fail with `usage`
   (`details.field = "lease_ms"`). No production clock backdoors exist.
5. **No exceptional override verb in Phase 3:**
   Hard invariants remain non-overridable; all state transitions are explicit.
6. **Edge force on eligibility:**
   Every explicit dependency `(stage_id, depends_on_stage_id)` requires the
   predecessor stage to have an `accepted` attempt before `stage_id` is
   eligible, regardless of the predecessor's `required` flag. `required`
   governs task completion (`task complete` requires every non-superseded
   `required` stage to be `accepted`).
7. **Stage supersession:**
   `stage supersede` creates a new stage in the same task, links
   `(superseded_stage_id, superseding_stage_id)` in `stage_supersessions`,
   preserves all historical attempts/acceptance of the superseded stage, and
   never silently rewrites `stage_dependencies` of other stages. A superseded
   stage is excluded from `task complete`'s required-stage check and cannot be
   edited, removed, assigned, claimed, or superseded again.

---

## 2. Module boundaries and slice ownership

| Slice / Wave | Files | Content |
|---|---|---|
| Shared (Orchestrator) | `docs/phase-3-contract.md`, `.agents/plans/*`, `src/ids.rs`, `src/time.rs`, `src/roles.rs`, `src/models.rs`, `src/lib.rs` | Frozen contract, `AttemptId`/`ClaimId`, `LeaseDuration`, role helpers, Phase 3 DTOs |
| Wave 1A (DeepSeek) | `src/execution.rs` | Pure execution state machine, eligibility evaluator, transition checks (zero SQL/I/O) |
| Wave 1B (DeepSeek) | `src/storage/schema.rs`, `src/storage/codec.rs`, `src/storage/execution.rs`, `src/storage/mod.rs`, `tests/phase3_schema.rs`, `tests/phase2_work.rs` | Schema v3 DDL, additive migrations `0→3`/`1→3`/`2→3`, v3 decoders, shared v3 read/write helpers |
| Wave 2A (DeepSeek) | `src/storage/claim.rs`, `src/storage/task.rs`, `src/storage/stage.rs`, `src/storage/dag.rs`, `tests/phase3_claims.rs` | Assign, supersede, claim, renew, release, recover, transfer, `--simple --claim`, enriched `TaskDetail`/`StageDetail`, execution/terminal guards on Phase 2 verbs |
| Wave 2B (DeepSeek) | `src/storage/review.rs`, `tests/phase3_review_closure.rs` | Submit (including atomic `--self-accept` and `--complete-task`), accept, reject, `task complete`/`fail`/`cancel` |
| Wave 3 (DeepSeek) | `src/cli/mod.rs`, `tests/phase3_cli.rs` | Phase 3 CLI subcommands, multi-process concurrency races, wall-clock stale recovery, simple-task E2E |
| Wave 4 (Hydrogen ×2) | Read-only verification & review | Independent storage/migration/concurrency audit + CLI/contract/invariants audit |

Purity rule (verified by ripgrep):
`rg -n "rusqlite|crate::storage|Database" src/dag.rs src/roles.rs src/execution.rs` → zero matches.
`src/cli/**` contains no SQL and no Git invocation.

---

## 3. Schema v3 (`PRAGMA user_version = 3`)

100% additive on top of frozen `V1_DDL` and `V2_DDL`. Zero `ALTER TABLE`
statements; v1 and v2 tables, rows, and `idempotency_keys` receipts stay
completely untouched.

### 3.1 Exact V3 DDL

```sql
CREATE TABLE task_closures (
    task_id           BLOB    NOT NULL PRIMARY KEY
                              REFERENCES tasks(id) ON DELETE RESTRICT
                              CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    outcome           TEXT    NOT NULL
                              CHECK (outcome IN ('completed', 'failed', 'cancelled')),
    reason            TEXT,
    closed_at_ms      INTEGER NOT NULL,
    closed_by_actor   TEXT    NOT NULL CHECK (length(closed_by_actor) > 0),
    closed_by_session TEXT,
    closed_by_harness TEXT,
    CHECK (
        (outcome = 'completed' AND (reason IS NULL OR length(reason) > 0))
        OR (outcome IN ('failed', 'cancelled') AND reason IS NOT NULL AND length(reason) > 0)
    )
) STRICT;

CREATE TABLE stage_assignments (
    stage_id            BLOB    NOT NULL PRIMARY KEY
                                CHECK (typeof(stage_id) = 'blob' AND length(stage_id) = 16),
    task_id             BLOB    NOT NULL
                                CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    assignee_actor      TEXT    NOT NULL CHECK (length(assignee_actor) > 0),
    assigned_at_ms      INTEGER NOT NULL,
    assigned_by_actor   TEXT    NOT NULL CHECK (length(assigned_by_actor) > 0),
    assigned_by_session TEXT,
    assigned_by_harness TEXT,
    FOREIGN KEY (task_id, stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_assignments_task
    ON stage_assignments (task_id, stage_id);

CREATE TABLE stage_supersessions (
    superseded_stage_id   BLOB    NOT NULL PRIMARY KEY
                                  CHECK (typeof(superseded_stage_id) = 'blob' AND length(superseded_stage_id) = 16),
    superseding_stage_id  BLOB    NOT NULL UNIQUE
                                  CHECK (typeof(superseding_stage_id) = 'blob' AND length(superseding_stage_id) = 16),
    task_id               BLOB    NOT NULL
                                  CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    superseded_at_ms      INTEGER NOT NULL,
    superseded_by_actor   TEXT    NOT NULL CHECK (length(superseded_by_actor) > 0),
    superseded_by_session TEXT,
    superseded_by_harness TEXT,
    CHECK (superseded_stage_id <> superseding_stage_id),
    FOREIGN KEY (task_id, superseded_stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (task_id, superseding_stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT
) STRICT;

CREATE INDEX stage_supersessions_task
    ON stage_supersessions (task_id, superseded_stage_id);

CREATE TABLE attempts (
    id                      BLOB    NOT NULL PRIMARY KEY
                                    CHECK (typeof(id) = 'blob' AND length(id) = 16),
    task_id                 BLOB    NOT NULL
                                    CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    stage_id                BLOB    NOT NULL
                                    CHECK (typeof(stage_id) = 'blob' AND length(stage_id) = 16),
    attempt_number          INTEGER NOT NULL CHECK (attempt_number > 0),
    claim_id                BLOB    NOT NULL UNIQUE
                                    CHECK (typeof(claim_id) = 'blob' AND length(claim_id) = 16),
    generation              INTEGER NOT NULL CHECK (generation > 0),
    executor_actor          TEXT    NOT NULL CHECK (length(executor_actor) > 0),
    executor_session        TEXT,
    executor_harness        TEXT,
    definition_revision     INTEGER NOT NULL CHECK (definition_revision > 0),
    definition_title        TEXT    NOT NULL CHECK (length(definition_title) > 0),
    definition_description  TEXT,
    definition_required     INTEGER NOT NULL CHECK (definition_required IN (0, 1)),
    started_at_ms           INTEGER NOT NULL,
    lifecycle               TEXT    NOT NULL
                                    CHECK (lifecycle IN ('active', 'interrupted', 'submitted')),
    interruption_reason     TEXT
                                    CHECK (interruption_reason IS NULL OR interruption_reason IN (
                                        'claim_released', 'claim_recovered', 'claim_transferred',
                                        'task_completed', 'task_failed', 'task_cancelled'
                                    )),
    interruption_note       TEXT    CHECK (interruption_note IS NULL OR length(interruption_note) > 0),
    interrupted_at_ms       INTEGER,
    interrupted_by_actor    TEXT    CHECK (interrupted_by_actor IS NULL OR length(interrupted_by_actor) > 0),
    interrupted_by_session  TEXT,
    interrupted_by_harness  TEXT,
    execution_outcome       TEXT
                                    CHECK (execution_outcome IS NULL OR execution_outcome IN ('succeeded', 'failed', 'blocked')),
    outcome_reason          TEXT    CHECK (outcome_reason IS NULL OR length(outcome_reason) > 0),
    submitted_at_ms         INTEGER,
    review_state            TEXT
                                    CHECK (review_state IS NULL OR review_state IN ('pending_review', 'accepted', 'rejected')),
    review_reason           TEXT    CHECK (review_reason IS NULL OR length(review_reason) > 0),
    reviewed_at_ms          INTEGER,
    reviewed_by_actor       TEXT    CHECK (reviewed_by_actor IS NULL OR length(reviewed_by_actor) > 0),
    reviewed_by_session     TEXT,
    reviewed_by_harness     TEXT,
    UNIQUE (stage_id, attempt_number),
    UNIQUE (stage_id, generation),
    UNIQUE (task_id, stage_id, id),
    FOREIGN KEY (task_id, stage_id)
        REFERENCES stages (task_id, id) ON DELETE RESTRICT,
    CHECK (
        (lifecycle = 'active'
            AND interruption_reason IS NULL AND interruption_note IS NULL
            AND interrupted_at_ms IS NULL AND interrupted_by_actor IS NULL
            AND interrupted_by_session IS NULL AND interrupted_by_harness IS NULL
            AND execution_outcome IS NULL AND outcome_reason IS NULL AND submitted_at_ms IS NULL
            AND review_state IS NULL AND review_reason IS NULL AND reviewed_at_ms IS NULL
            AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
        OR
        (lifecycle = 'interrupted'
            AND interruption_reason IS NOT NULL AND interrupted_at_ms IS NOT NULL
            AND interrupted_by_actor IS NOT NULL
            AND execution_outcome IS NULL AND outcome_reason IS NULL AND submitted_at_ms IS NULL
            AND review_state IS NULL AND review_reason IS NULL AND reviewed_at_ms IS NULL
            AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
        OR
        (lifecycle = 'submitted'
            AND interruption_reason IS NULL AND interruption_note IS NULL
            AND interrupted_at_ms IS NULL AND interrupted_by_actor IS NULL
            AND interrupted_by_session IS NULL AND interrupted_by_harness IS NULL
            AND execution_outcome IS NOT NULL AND submitted_at_ms IS NOT NULL
            AND (
                (execution_outcome IN ('failed', 'blocked')
                    AND outcome_reason IS NOT NULL
                    AND review_state IS NULL AND review_reason IS NULL AND reviewed_at_ms IS NULL
                    AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
                OR
                (execution_outcome = 'succeeded'
                    AND review_state IS NOT NULL
                    AND (
                        (review_state = 'pending_review'
                            AND review_reason IS NULL AND reviewed_at_ms IS NULL
                            AND reviewed_by_actor IS NULL AND reviewed_by_session IS NULL AND reviewed_by_harness IS NULL)
                        OR
                        (review_state = 'accepted'
                            AND reviewed_at_ms IS NOT NULL AND reviewed_by_actor IS NOT NULL)
                        OR
                        (review_state = 'rejected'
                            AND review_reason IS NOT NULL
                            AND reviewed_at_ms IS NOT NULL AND reviewed_by_actor IS NOT NULL)
                    ))
            ))
    )
) STRICT;

CREATE INDEX attempts_task_stage
    ON attempts (task_id, stage_id, attempt_number);

CREATE UNIQUE INDEX attempts_one_accepted_per_stage
    ON attempts (stage_id)
    WHERE review_state = 'accepted';

CREATE UNIQUE INDEX attempts_one_pending_review_per_stage
    ON attempts (stage_id)
    WHERE review_state = 'pending_review';

CREATE TABLE claims (
    id               BLOB    NOT NULL PRIMARY KEY
                             CHECK (typeof(id) = 'blob' AND length(id) = 16),
    task_id          BLOB    NOT NULL
                             CHECK (typeof(task_id) = 'blob' AND length(task_id) = 16),
    stage_id         BLOB    NOT NULL
                             CHECK (typeof(stage_id) = 'blob' AND length(stage_id) = 16),
    attempt_id       BLOB    NOT NULL UNIQUE
                             CHECK (typeof(attempt_id) = 'blob' AND length(attempt_id) = 16),
    generation       INTEGER NOT NULL CHECK (generation > 0),
    holder_actor     TEXT    NOT NULL CHECK (length(holder_actor) > 0),
    holder_session   TEXT,
    holder_harness   TEXT,
    lease_ms         INTEGER NOT NULL CHECK (lease_ms > 0),
    acquired_at_ms   INTEGER NOT NULL,
    renewed_at_ms    INTEGER,
    expires_at_ms    INTEGER NOT NULL CHECK (expires_at_ms > acquired_at_ms),
    ended_at_ms      INTEGER,
    end_reason       TEXT    CHECK (end_reason IS NULL OR end_reason IN (
                                'submitted', 'released', 'recovered', 'transferred',
                                'task_completed', 'task_failed', 'task_cancelled'
                            )),
    ended_by_actor   TEXT    CHECK (ended_by_actor IS NULL OR length(ended_by_actor) > 0),
    ended_by_session TEXT,
    ended_by_harness TEXT,
    UNIQUE (stage_id, generation),
    FOREIGN KEY (task_id, stage_id, attempt_id)
        REFERENCES attempts (task_id, stage_id, id) ON DELETE RESTRICT,
    FOREIGN KEY (id)
        REFERENCES attempts (claim_id) ON DELETE RESTRICT,
    CHECK (
        (ended_at_ms IS NULL AND end_reason IS NULL AND ended_by_actor IS NULL
            AND ended_by_session IS NULL AND ended_by_harness IS NULL)
        OR
        (ended_at_ms IS NOT NULL AND end_reason IS NOT NULL AND ended_by_actor IS NOT NULL)
    )
) STRICT;

CREATE UNIQUE INDEX claims_one_open_per_stage
    ON claims (stage_id)
    WHERE ended_at_ms IS NULL;

CREATE INDEX claims_open_by_task
    ON claims (task_id, stage_id)
    WHERE ended_at_ms IS NULL;
```

### 3.2 Migration rules (`ensure_schema`)

| `user_version` | Tables | Action |
|---|---|---|
| none (absent) | — | write path creates file, `0 → 3` (`V1_DDL`, `V2_DDL`, `V3_DDL`, `user_version = 3`) in one `BEGIN IMMEDIATE` transaction |
| `0` | none | apply `V1_DDL` + `V2_DDL` + `V3_DDL`, set `user_version = 3` |
| `0` | any owned / foreign object | `partial_schema` or `foreign_schema` (unchanged) |
| `1` | v1 complete, no v2/v3 table collision | apply `V2_DDL` + `V3_DDL`, set `user_version = 3` |
| `2` | v1+v2 complete, no v3 table collision | apply `V3_DDL`, set `user_version = 3` |
| `3` | all 15 owned tables present | no-op |
| `3` | any owned table missing | `schema_incomplete` |
| `> 3` | any | `schema_too_new` (`supported_version = 3`) |

Reads on v0/v1/v2 return `migration_required` (`required_version = 3`) without modifying the file.

---

## 4. Identifiers

| Type | Prefix | JSON | SQLite | `ENTITY` |
|---|---|---|---|---|
| `AttemptId` | `att_` | `"att_<uuid>"` | `BLOB` 16 | `"attempt"` |
| `ClaimId` | `claim_` | `"claim_<uuid>"` | `BLOB` 16 | `"claim"` |

---

## 5. Pure execution module (`src/execution.rs`)

Imports ONLY `crate::error`, `crate::ids`, `crate::models`, `crate::roles`,
`crate::time`, `crate::version` (never `rusqlite` or `crate::storage`).

Frozen public functions:
- `derive_claim_status(ended: Option<(ClaimEndReason, Timestamp, ActorMetadata)>, expires_at_ms: Timestamp, now: Timestamp) -> ClaimStatus`
- `is_claim_stale(expires_at_ms: Timestamp, now: Timestamp) -> bool` (`now >= expires_at_ms`)
- `evaluate_stage_state(task_status: &TaskStatus, stage_id: StageId, superseded_by: Option<StageId>, open_claim: Option<&ClaimRecord>, attempts: &[AttemptRecord], predecessor_ids: &[StageId], accepted_stages: &HashSet<StageId>) -> (StageExecutionState, bool)`
  - Precedence:
    1. If `superseded_by.is_some()` → `(Superseded, false)`
    2. If `attempts` has an `Accepted` attempt → `(Accepted, false)`
    3. If `!task_status.is_open()` → `(TaskClosed, false)`
    4. If `open_claim` is `Some(c)` → `match c.status { Active => (Claimed, false), Stale => (Stale, false), Ended { .. } => unreachable/fallback }`
    5. If `attempts` has a `PendingReview` attempt → `(Submitted, false)`
    6. If all `predecessor_ids` are in `accepted_stages` → `(Eligible, true)`
    7. Otherwise → `(BlockedByDependencies, false)`
- `evaluate_task_eligibility(task_status: &TaskStatus, stages: &[StageRecord], dependencies: &[StageDependency], assignments: &HashMap<StageId, String>, supersessions: &HashMap<StageId, StageId>, open_claims: &HashMap<StageId, ClaimRecord>, attempts_by_stage: &HashMap<StageId, Vec<AttemptRecord>>) -> (Vec<StageId>, Vec<StageExecutionSummary>)`
  - Returns `(eligible_stage_ids_sorted_by_canonical_id, summaries_in_stages_order)`.
- `require_task_open(task: &TaskRecord, status: &TaskStatus) -> Result<(), OlorError>`
  - Fails with `invalid_transition`, `details.reason = "task_closed"`, `details.task_id`, `details.task_status`.
- `require_stage_editable(stage_id: StageId, superseded_by: Option<StageId>, open_claim: Option<&ClaimRecord>, attempts: &[AttemptRecord]) -> Result<(), OlorError>`
  - Checks: superseded (`stage_superseded`), accepted (`stage_already_accepted`), open claim (`stage_has_active_attempt`), pending review (`stage_pending_review`).
- `require_stage_removable(stage_id: StageId, superseded_by: Option<StageId>, attempts: &[AttemptRecord]) -> Result<(), OlorError>`
  - Checks: superseded (`stage_superseded`), any attempts (`stage_has_attempts`).
- `require_stage_claimable(task: &TaskRecord, task_status: &TaskStatus, stage: &StageRecord, assignee: Option<&str>, actor: &str, superseded_by: Option<StageId>, open_claim: Option<&ClaimRecord>, attempts: &[AttemptRecord], unmet_predecessors: &[StageId]) -> Result<(), OlorError>`
  - Check order: task open → superseded → accepted → open claim (`stage_already_claimed` or `stage_claim_stale` with `claim_id`, `generation`, `holder`) → pending review (`stage_pending_review`) → unmet predecessors (`dependencies_unmet` with sorted `unmet_predecessor_ids`) → assignee match (`actor_not_assignee` with `assignee`).
- `require_claim_fenced(stage_id: StageId, open_claim: Option<&ClaimRecord>, expected_claim_id: ClaimId, expected_generation: Generation) -> Result<&ClaimRecord, OlorError>`
  - If no open claim or `claim.id != expected_claim_id` or `claim.generation != expected_generation`, returns `conflict` with `details.reason = "claim_fenced"`, `details.stage_id`, `details.expected_claim_id`, `details.expected_generation`, and current open `claim_id`/`generation` if any (or `null`).
- `require_claim_holder(claim: &ClaimRecord, actor: &str) -> Result<(), OlorError>`
  - `invalid_transition`, `details.reason = "actor_not_claim_holder"`.
- `require_claim_not_stale(claim: &ClaimRecord, now: Timestamp) -> Result<(), OlorError>`
  - `invalid_transition`, `details.reason = "claim_stale"`, `details.claim_id`, `details.generation`, `details.expires_at_ms`.
- `require_claim_is_stale(claim: &ClaimRecord, now: Timestamp) -> Result<(), OlorError>`
  - `invalid_transition`, `details.reason = "claim_not_stale"`, `details.claim_id`, `details.generation`, `details.expires_at_ms`.
- `require_approver(actor: &str, stage: &StageRecord, task: &TaskRecord) -> Result<(), OlorError>`
  - `invalid_transition`, `details.reason = "actor_not_approver"`, `details.stage_id`, `details.effective_approver`.
- `check_task_completable(task: &TaskRecord, stages: &[StageRecord], supersessions: &HashMap<StageId, StageId>, accepted_stages: &HashSet<StageId>) -> Result<(), OlorError>`
  - Collects every stage where `stage.required && !supersessions.contains_key(&stage.id) && !accepted_stages.contains(&stage.id)` sorted by canonical `StageId`; if non-empty, returns `invalid_transition`, `details.reason = "required_stages_incomplete"`, `details.task_id`, `details.incomplete_stage_ids`.

---

## 6. Storage API (`Database` methods)

### Wave 1B (`src/storage/execution.rs`)
Shared `pub(super)` SQL helpers (indexed, zero N+1):
- `load_task_closure(conn, db_path, task_id) -> Result<TaskStatus, OlorError>`
- `load_stage_assignment(conn, db_path, stage_id) -> Result<Option<String>, OlorError>`
- `load_task_assignments(conn, db_path, task_id) -> Result<HashMap<StageId, String>, OlorError>`
- `load_stage_supersession(conn, db_path, stage_id) -> Result<Option<StageId>, OlorError>`
- `load_task_supersessions(conn, db_path, task_id) -> Result<HashMap<StageId, StageId>, OlorError>`
- `load_open_claim_for_stage(conn, db_path, stage_id, now) -> Result<Option<ClaimRecord>, OlorError>`
- `load_open_claims_for_task(conn, db_path, task_id, now) -> Result<HashMap<StageId, ClaimRecord>, OlorError>`
- `load_stage_attempts(conn, db_path, stage_id) -> Result<Vec<AttemptRecord>, OlorError>`
- `load_task_attempts(conn, db_path, task_id) -> Result<HashMap<StageId, Vec<AttemptRecord>>, OlorError>`
- `load_attempt_by_id(conn, db_path, attempt_id) -> Result<Option<AttemptRecord>, OlorError>`
- `next_attempt_and_generation(conn, db_path, stage_id) -> Result<(Version, Generation), OlorError>`
- `insert_attempt_and_claim(conn, db_path, task_id, stage: &StageRecord, holder: &ActorMetadata, lease: LeaseDuration, now: Timestamp) -> Result<(ClaimRecord, AttemptRecord), OlorError>`
- `end_claim_and_interrupt_attempt(conn, db_path, claim: &ClaimRecord, end_reason: ClaimEndReason, interruption_reason: AttemptInterruptionReason, note: Option<&str>, actor: &ActorMetadata, now: Timestamp) -> Result<(ClaimRecord, AttemptRecord), OlorError>`
- `invalidate_open_claims_for_task(conn, db_path, task_id, end_reason: ClaimEndReason, interruption_reason: AttemptInterruptionReason, actor: &ActorMetadata, now: Timestamp) -> Result<Vec<ClaimId>, OlorError>`

### Wave 2A (`src/storage/claim.rs`)
```rust
impl Database {
    pub fn assign_stage(&mut self, request: &AssignStageRequest) -> Result<AssignStageOutcome, OlorError>;
    pub fn supersede_stage(&mut self, request: &SupersedeStageRequest) -> Result<SupersedeStageOutcome, OlorError>;
    pub fn claim_stage(&mut self, request: &ClaimStageRequest) -> Result<ClaimExecutionOutcome, OlorError>;
    pub fn renew_claim(&mut self, request: &RenewClaimRequest) -> Result<ClaimExecutionOutcome, OlorError>;
    pub fn release_claim(&mut self, request: &ReleaseClaimRequest) -> Result<ClaimExecutionOutcome, OlorError>;
    pub fn recover_claim(&mut self, request: &RecoverClaimRequest) -> Result<ClaimExecutionOutcome, OlorError>;
    pub fn transfer_claim(&mut self, request: &TransferClaimRequest) -> Result<TransferClaimOutcome, OlorError>;
    pub fn create_simple_claimed_task(&mut self, request: &CreateSimpleClaimedTaskRequest) -> Result<CreateTaskOutcome, OlorError>;
}
```
Also Wave 2A updates:
- `src/storage/task.rs`: `describe_task` populates `status`, `eligible_stage_ids`, `stage_states` in one snapshot; `set_task_editors` & `set_task_approver` enforce `require_task_open`.
- `src/storage/stage.rs`: `describe_stage` populates `task_status`, `state`, `eligible`, `assignee`, `superseded_by`, `open_claim`, `attempts` in one snapshot; `add_stage` enforces `require_task_open`; `edit_stage` enforces `require_task_open` + `require_stage_editable`; `set_stage_approver` enforces `require_task_open` + not superseded; `remove_stage` enforces `require_task_open` + `require_stage_removable`.
- `src/storage/dag.rs`: `add_stage_dependency` & `remove_stage_dependency` enforce `require_task_open` + `require_stage_editable` on the dependent stage (`stage_id`).

### Wave 2B (`src/storage/review.rs`)
```rust
impl Database {
    pub fn submit_attempt(&mut self, request: &SubmitAttemptRequest) -> Result<SubmitAttemptOutcome, OlorError>;
    pub fn accept_attempt(&mut self, request: &AcceptAttemptRequest) -> Result<ReviewAttemptOutcome, OlorError>;
    pub fn reject_attempt(&mut self, request: &RejectAttemptRequest) -> Result<ReviewAttemptOutcome, OlorError>;
    pub fn close_task(&mut self, request: &CloseTaskRequest) -> Result<CloseTaskOutcome, OlorError>;
}
```

---

## 7. CLI Command Surface (Wave 3)

| Command | Envelope `command` | Auth | Notes |
|---|---|---|---|
| `olor task create ... --simple --claim [--lease-ms MS]` | `task.create` | caller becomes owner & holder | `--claim` requires `--simple`; `--lease-ms` requires `--claim` |
| `olor task complete <TASK_ID> --expected-version N [--reason TEXT] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `task.complete` | owner | Requires all required non-superseded stages accepted; invalidates any open claims on optional stages |
| `olor task fail <TASK_ID> --expected-version N --reason TEXT --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `task.fail` | owner | Required `--reason`; invalidates all open claims; preserves `pending_review` attempts |
| `olor task cancel <TASK_ID> --expected-version N --reason TEXT --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `task.cancel` | owner | Required `--reason`; invalidates all open claims; preserves `pending_review` attempts |
| `olor stage assign <STAGE_ID> --expected-stage-version N (--assignee ACTOR \| --clear-assignee) --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.assign` | owner or editor | Bumps `Stage.version` only (not `definition_revision`); no-op if unchanged (`applied = false`) |
| `olor stage supersede <STAGE_ID> --title TITLE [--description TEXT] (--required \| --optional) --expected-task-version N --expected-stage-version M --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.supersede` | owner or editor | Refuses if open claim or `pending_review` or already superseded; advances both `Task.version` and old `Stage.version` |
| `olor stage claim <STAGE_ID> [--lease-ms MS] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.claim` | assignee if assigned, else any actor | Atomic exclusive claim + attempt with definition snapshot |
| `olor stage renew <STAGE_ID> --claim-id CLAIM_ID --generation G [--lease-ms MS] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.renew` | current claim holder | Refuses if stale (`claim_stale`) or fenced (`claim_fenced`) |
| `olor stage release <STAGE_ID> --claim-id CLAIM_ID --generation G [--reason TEXT] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.release` | holder, owner, or editor | Ends open claim (active or stale) & marks attempt `interrupted` |
| `olor stage recover <STAGE_ID> --claim-id CLAIM_ID --generation G [--reason TEXT] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.recover` | owner or editor | Requires claim to be `stale` (`claim_not_stale` otherwise) |
| `olor stage transfer <STAGE_ID> --claim-id CLAIM_ID --generation G --to ACTOR [--lease-ms MS] [--reason TEXT] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.transfer` | owner or editor | Ends prior claim & interrupts prior attempt; atomically creates new claim (`generation + 1`) + new attempt for `--to` |
| `olor stage submit <STAGE_ID> --claim-id CLAIM_ID --generation G --outcome <succeeded\|failed\|blocked> [--reason TEXT] [--self-accept] [--complete-task] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.submit` | claim holder (+ approver for `--self-accept`, + owner for `--complete-task`) | `--reason` required for `failed`/`blocked`; `--self-accept` requires `succeeded`; `--complete-task` requires `--self-accept`; returns `eligible_stage_ids` |
| `olor stage accept <STAGE_ID> --attempt ATTEMPT_ID [--reason TEXT] --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.accept` | effective approver | Requires attempt belongs to stage and is `succeeded` + `pending_review`; returns updated `eligible_stage_ids` |
| `olor stage reject <STAGE_ID> --attempt ATTEMPT_ID --reason TEXT --idempotency-key KEY --actor NAME [--session ID] [--harness ID]` | `stage.reject` | effective approver | Required `--reason`; preserves attempt; stage becomes eligible again |

---

## 8. Authorization & Check Order

Every write verb follows the frozen check order inside `BEGIN IMMEDIATE`:
1. **Idempotency receipt** (replay identical bytes or conflict on mismatch).
2. **Entity existence** (`not_found`).
3. **Authorization** (`invalid_transition` — non-authorized callers learn nothing about versions or internal state).
4. **Task openness / version / fencing** (`task_closed`, `stale_version`, `claim_fenced`).
5. **Domain preconditions** (eligibility, stale check, review state, required stages).
6. **Persist + receipt + commit**.

---

## 9. Stable diagnostic `details.reason` codes (Phase 3 additions)

| reason | code | exit | meaning |
|---|---|---|---|
| `unknown_attempt` | `not_found` | 3 | attempt id does not exist |
| `attempt_not_in_stage` | `not_found` | 3 | attempt belongs to a different stage |
| `claim_fenced` | `conflict` | 4 | supplied `claim_id`/`generation` does not match the current open claim |
| `stage_already_claimed` | `conflict` | 4 | stage already has an active open claim |
| `stage_claim_stale` | `conflict` | 4 | stage has an expired (`stale`) open claim that must be recovered/released/transferred first |
| `stage_pending_review` | `conflict` | 4 | stage has a submitted attempt awaiting accept/reject |
| `task_closed` | `invalid_transition` | 5 | task has a terminal outcome (`completed`/`failed`/`cancelled`) and is immutable |
| `stage_superseded` | `invalid_transition` | 5 | stage has been superseded |
| `stage_already_accepted` | `invalid_transition` | 5 | stage already has an accepted attempt |
| `stage_has_active_attempt` | `invalid_transition` | 5 | stage has an open claim (active or stale); end it before editing/superseding |
| `stage_has_attempts` | `invalid_transition` | 5 | stage has historical attempts and cannot be removed |
| `dependencies_unmet` | `invalid_transition` | 5 | one or more predecessor stages are not yet accepted |
| `claim_stale` | `invalid_transition` | 5 | open claim lease has expired; `renew` and `submit` are refused |
| `claim_not_stale` | `invalid_transition` | 5 | `recover` refused because the open claim has not yet expired |
| `attempt_not_pending_review` | `invalid_transition` | 5 | `accept`/`reject` refused because the attempt is not awaiting review |
| `required_stages_incomplete` | `invalid_transition` | 5 | `task complete` refused while non-superseded required stages are not accepted |
| `actor_not_approver` | `invalid_transition` | 5 | only the stage's effective approver may accept or reject |
| `actor_not_assignee` | `invalid_transition` | 5 | stage is explicitly assigned to another actor |
| `actor_not_claim_holder` | `invalid_transition` | 5 | only the current claim holder may renew or submit |
| `actor_not_holder_or_editor` | `invalid_transition` | 5 | only the claim holder, task owner, or an editor may release |

---

## 10. Ordering guarantees

- `eligible_stage_ids`: ascending canonical `StageId`.
- `stage_states`: same order as `TaskDetail.stages` (`created_at_ms`, then `id`).
- `StageDetail.attempts`: ascending `attempt_number`.
- `CloseTaskOutcome.invalidated_claim_ids`: ascending canonical `ClaimId`.
- `details.unmet_predecessor_ids` / `details.incomplete_stage_ids`: ascending canonical `StageId`.
