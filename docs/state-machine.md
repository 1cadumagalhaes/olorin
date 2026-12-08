# Olorin execution state machine

Developer-facing reference for the state Olorin persists and the transitions it
allows. Everything below is a description of the implemented behaviour, not a
proposal; the authoritative sources are:

| Concern | Source |
|---|---|
| Domain types and their JSON spelling | `src/models.rs` |
| Pure state decisions, precedence, `details.reason` codes | `src/execution.rs` |
| Authorization and effective approver resolution | `src/roles.rs` |
| Persistence, transactions, version checks, error mapping | `src/storage/*.rs` |
| Error codes and exit codes | `src/error.rs` |
| CLI verbs and flags | `src/cli/mod.rs` |

The one rule that explains most of the design: **Olorin records facts and
rejects illegal transitions. It never advances work on its own.** No timer, no
read command and no background process changes execution state. Lease expiry
changes only how an open claim is *reported*; every actual transition is an
explicit, idempotency-keyed write by an actor. (`olor migrate` is the one
explicit infrastructure write: it upgrades SQLite schema DDL without writing
ledger rows, so it takes neither `--idempotency-key` nor `--actor`.)

---

## 1. Entities and version boundaries

| Entity | ID prefix | Mutability | Version column |
|---|---|---|---|
| Repository | `repo_` | identity is the canonical `git_common_dir`; never re-identified | none |
| Worktree | `wt_` | registration-time snapshot (`canonical_path`, `git_dir`, `linked`, `branch`, `head_commit`) | none |
| Work item | `work_` | created once; no edit verb in this milestone | `version` (starts at 1) |
| Task | `task_` | role metadata, graph and closure | `version` |
| Stage | `stage_` | definition, assignment, approver override, supersession | `version` **and** `definition_revision` |
| Task closure | — | one immutable row per closed task | none |
| Attempt | `att_` | one-way lifecycle: `active` → `submitted` or `interrupted`; a `succeeded` submission may then be reviewed once | `attempt_number` |
| Claim | `claim_` | written once when acquired, terminated once; never reopened | `generation` |
| Stage assignment | — | replaced or deleted, never versioned on its own (it advances `stages.version`) | none |
| Stage deferral | — | replaced or deleted on `stage defer` / `stage resume` / `stage claim --resume-deferred` (`defer` / `resume` advance `stages.version`) | none |
| Task deferral | — | replaced or deleted on `task defer` / `task resume` (advances `tasks.version`) | none |
| Stage dependency | — | row exists or does not | none |
| Finding | `find_` | title, description, disposition | `version` |
| Evidence | `ev_` | append-only | none |
| External reference | `ref_` | append-only | none |

### Version boundaries

Two independent counters exist on a stage and they mean different things:

* `stages.version` advances on **every** surviving stage-local write:
  `stage edit`, `stage assign`, `stage approver set`, `stage defer`,
  `stage resume`, and `stage supersede` (the superseded side). `stage remove`
  validates `--expected-stage-version` and deletes the row. It is the
  optimistic-concurrency token for `--expected-stage-version`. (`stage claim
  --resume-deferred` deletes any `stage_deferrals` row when acquiring a claim,
  without advancing `stages.version`.)
* `stages.definition_revision` advances only on `stage edit` when the
  *definition* changes (`title`, `description`, or `required`). `stage
  supersede` creates the replacement stage at `definition_revision = 1` and
  advances `version` on the superseded stage. A claim snapshots the stage's
  `definition_revision` into the attempt, so the attempt records the definition
  it was executed against.

`tasks.version` advances on every task-level and task-graph write — `task
editors set`, `task approver set`, `task defer`, `task resume`, `stage add`,
`stage graph apply`, `stage depends add`, `stage depends remove`,
`stage remove`, `stage supersede`, `stage submit --complete-task`, and the three
closure verbs (`task complete`, `task fail`, `task cancel`). `task editors set`,
`task approver set`, `task defer`, `task resume`, and the three closure verbs
take `--expected-version`; `stage add`, `stage graph apply`, and `stage depends
add|remove` take `--expected-task-version`; `stage remove` and `stage supersede`
take both `--expected-task-version` and `--expected-stage-version`; `stage edit`,
`stage assign`, `stage approver set`, `stage defer`, and `stage resume` take
`--expected-stage-version` only and never touch the task version. `task create`
(including `--graph-file` / `--graph-json`) initializes `tasks.version = 1` and
all created `stages.version = 1`.

A stale expected version is always `conflict` / exit 4 with
`details.reason = "stale_version"`, reporting `current_version`,
`expected_version`, `entity` and `id`. There is no silent overwrite and no
merge.

Claims and attempts are not versioned by a mutable counter. Their identity is
`(claim_id, generation)`: a new claim on the same stage always has a strictly
greater generation, and a stale holder is fenced by that pair (see §4).

---

## 2. Task lifecycle

```
open ──task complete──▶ completed
  │
  ├──task fail──────▶ failed
  └──task cancel────▶ cancelled
```

| State | Produced by | Reason | Terminal |
|---|---|---|---|
| `open` | `task create` | — | no |
| `completed` | `task complete` | optional `--reason` | yes |
| `failed` | `task fail` | required `--reason` | yes |
| `cancelled` | `task cancel` | required `--reason` | yes |

Closure facts live in `task_closures` (one row per task) and in the task's
`status`. The row is written once; no command reopens a task.

**Completion rule.** `task complete` is refused with
`invalid_transition` / exit 5, `details.reason = "required_stages_incomplete"`,
while any stage is both `required = true` and not superseded and has no accepted
attempt. `details.incomplete_stage_ids` lists them. Superseded stages stop
counting even if they were never executed.

**Closure side-effects** — all in the same transaction as the status change:

* every still-open claim on the task is ended with `end_reason` equal to the
  closure outcome (`task_completed`, `task_failed`, `task_cancelled`), and each
  of its `active` attempts becomes `interrupted` with the matching
  `interruption_reason`;
* those claim ids are returned in `invalidated_claim_ids`;
* the task version advances by one.

After closure, every stage reports `accepted` (if it had an accepted attempt),
`superseded` (if it was replaced) or `task_closed` (everything else). Any later
write attempt is `invalid_transition` / exit 5 with
`details.reason = "task_closed"`, `details.task_status`, and `details.task_id`.

`task complete` is owner-only. `task fail`, `task cancel` and
`task complete` all require `--expected-version`, `--idempotency-key`, and
complete write attribution (`--actor`, `--session`, `--harness`, or
`OLOR_ACTOR`, `OLOR_SESSION`, `OLOR_HARNESS`).

---

## 3. Stage derived states and precedence

A stage has no mutable `state` column. Its state is **derived** at read time
from its own rows plus the task status. `src/execution.rs::evaluate_stage_state`
applies these rules in order, and the first match wins. `status` also exposes
the holder and age of an open claim, including claims whose lease has expired:

| # | Condition | State (JSON) | `eligible` |
|---|---|---|---|
| 1 | the stage was superseded | `superseded` | `false` |
| 2 | any attempt of the stage is `accepted` | `accepted` | `false` |
| 3 | the task is not `open` | `task_closed` | `false` |
| 4a | an open claim is `active` | `claimed` | `false` |
| 4b | an open claim is `stale` | `stale` | `false` |
| 5 | an attempt waits for review | `submitted` | `false` |
| 6 | an active task deferral or active stage deferral applies (`until_ms IS NULL OR now < until_ms`) | `deferred` | `false` |
| 7 | any explicit predecessor is not accepted | `blocked_by_dependencies` | `false` |
| 8 | the latest attempt (`max(attempt_number)`) was submitted with `outcome = blocked` | `externally_blocked` | `false` |
| 9 | otherwise (all predecessors accepted, no active deferral, latest attempt not `blocked`) | `eligible` | `true` |

The order carries meaning:

* **Supersession outranks acceptance.** A replaced stage that had won its review
  still reports `superseded`, because history is preserved, not rewritten.
* **Acceptance outranks closure and deferral.** A stage accepted before the task
  closed or deferred still reports `accepted`; neither closure nor deferral
  retcons completed work.
* **An open claim outranks pending review and deferral.** A stale claim keeps
  the stage occupied until an authorized actor releases, recovers or transfers
  it — a pending-review attempt behind it is invisible in the derived state.
* **Three distinct waiting states (`deferred`, `blocked_by_dependencies`,
  `externally_blocked`).**
  * `deferred` (rule 6): an active `task_deferrals` or `stage_deferrals` row
    (`until_ms IS NULL` or `now < until_ms`). Expiry at `now >= until_ms` is
    **clock-derived on read** without mutating storage — expired deferral rows
    simply stop matching at read time and are cleaned up on the next explicit
    `task resume`, `stage resume`, or `stage claim --resume-deferred` (an
    expired `resume` returns `applied = false`).
  * `blocked_by_dependencies` (rule 7): any stored edge whose predecessor is not
    accepted blocks, regardless of the predecessor's `required` flag. `required`
    governs `task complete`, never eligibility.
  * `externally_blocked` (rule 8): a claim holder submitted the latest attempt
    with `--outcome blocked --blocker-class external --unblock-action TEXT`.
    `deprioritized` must use `stage defer` with a deadline; `failed` must use
    `--outcome failed`. External blocker action/class are reported by stage
    reads and claim refusal. Legacy v5 blocked attempts remain unclassified and
    have no action. `blocked` remains non-eligible until explicitly claimed with
    `--resume-blocked` after the named action clears.
* **Why `deferred` still blocks `task complete` if `required`.** `task complete`
  (and `--complete-task`) checks every non-superseded stage with
  `required = true` and requires each one to hold an `accepted` attempt
  (`required_stages_incomplete`). Because a `deferred` stage has no accepted
  attempt (acceptance outranks deferral at rule 2), deferring a required stage
  never bypasses completion — to finish without it, mark it `--optional` or
  `stage supersede` it.
* **Resuming on claim (`--resume-blocked`, `--resume-deferred`).**
  `stage claim --resume-blocked` bypasses rule 8 (`externally_blocked`), and
  `stage claim --resume-deferred` bypasses a stage-level deferral at rule 6 and
  atomically deletes the `stage_deferrals` row in the same transaction as
  acquiring the claim and attempt. Neither flag overrides a task-level deferral
  (`task_deferred`), unmet dependencies (`dependencies_unmet`), an open claim,
  or a pending-review attempt.

`task show` returns `deferral` (when the task itself has an active deferral) and,
per stage: `state`, `eligible`, `assignee`, `superseded_by`, `open_claim`,
`latest_attempt` (with `evidence_count`), `deferral`, and `blocker_reason`.
`eligible_stage_ids` is sorted by canonical stage id.

---

## 4. Claim and lease lifecycle

A claim is the exclusive right to execute one stage. Claiming writes, in one
transaction, the claim and its attempt (including a snapshot of the stage
definition).

### Active versus stale

`expires_at_ms = (renewed_at_ms ?? acquired_at_ms) + lease_ms`. The boundary is
inclusive: `now >= expires_at_ms` is already stale.

| Stored termination | Reported `status.state` |
|---|---|
| none, `now < expires_at_ms` | `active` |
| none, `now >= expires_at_ms` | `stale` |
| ended | `ended` with `end_reason`, `ended_at_ms`, `ended_by` |

A terminated claim wins over lease arithmetic: a closed claim can never become
open again.

### Why expiry never auto-releases

A stale claim is still an **open** claim and still occupies the stage (the schema
enforces at most one open claim per stage). Automatic release would fabricate a
transition nobody authorized and would silently discard the fact that a worker
may still be running. Instead, an authorized actor must choose one of the
administrative verbs. In the meantime `stage claim` is refused with
`details.reason = "stage_already_claimed"` if the lease is live, or
`"stage_claim_stale"` if it has expired — in both cases the recovery path is
`stage recover`, `stage release` or `stage transfer`.

### Verbs

| Verb | Who | Preconditions | Effect |
|---|---|---|---|
| `stage claim` | any actor, or only the assignee when one is set | stage is `eligible` (or `externally_blocked` with `--resume-blocked`, or stage-`deferred` with `--resume-deferred`); no open claim | clears any `stage_deferrals` row; writes `claim` + `active` attempt |
| `stage renew` | the current claim holder | claim is the current `(id, generation)`, still open, and **not** stale | extends the lease from now |
| `stage release` | holder, task owner or editor | claim is current and open (active **or** stale) | claim `ended`/`released`; attempt `interrupted`/`claim_released` |
| `stage defer --claim-id --generation` | holder, task owner or editor | claim is current and open (active **or** stale); stage not superseded/accepted/pending review | atomically ends claim (`released`), interrupts attempt (`claim_released` with deferral reason), upserts `stage_deferrals`, and bumps `stages.version` |
| `stage recover` | task owner or editor | claim is current and **stale** | claim `ended`/`recovered`; attempt `interrupted`/`claim_recovered` |
| `stage transfer` | task owner or editor | claim is current and open | old claim `ended`/`transferred`, old attempt `interrupted`/`claim_transferred`, then a **new** claim at `generation + 1` and its `active` attempt for `--to` |
| `stage submit` | the current claim holder | claim is the current `(id, generation)`, still open, and **not** stale | records the outcome, ends the claim with `submitted` |

`stage recover` on a live lease is refused with
`details.reason = "claim_not_stale"`, and `stage renew` / `stage submit` on an
expired lease with `details.reason = "claim_stale"`: an expired claim cannot be
resurrected by its holder. Recovering or releasing does **not** invent an
execution outcome: the attempt is `interrupted`, never `failed`/`blocked`.

### Fencing

Every post-claim verb identifies its claim by `--claim-id` **and**
`--generation`. If that pair is not the stage's current claim, the answer is
`conflict` / exit 4 with `details.reason = "claim_fenced"` and
`current_claim_id`, `current_generation`, `expected_claim_id`,
`expected_generation`, `stage_id`. This is what stops a transferred or recovered
holder from renewing, submitting or resurrecting work. Identifying the right
claim with the wrong actor is a different failure: `invalid_transition` / exit 5
with `details.reason = "actor_not_claim_holder"` and `details.holder`.

Default lease is **900000 ms (15 minutes)**; `--lease-ms` overrides it on
`claim`, `renew` and `transfer`.

---

## 5. Attempt lifecycle versus review state

An attempt is created by `stage claim` (or `task create --claim`) and its
lifecycle is one-way:

| `state.lifecycle` | Written by | Payload |
|---|---|---|
| `active` | claim, transfer | executor, definition snapshot, `started_at_ms` |
| `interrupted` | release, recover, transfer (old attempt), task closure | `interruption_reason`, optional `reason`, `interrupted_at_ms`, `interrupted_by` |
| `submitted` | `stage submit` | `submission` |

`interruption_reason` is one of `claim_released`, `claim_recovered`,
`claim_transferred`, `task_completed`, `task_failed`, `task_cancelled`. An
interrupted attempt is preserved as history and is never resumed; the next claim
creates a new attempt with the next `attempt_number`.

A `submitted` attempt carries an execution outcome:

| `submission.outcome` | Requires `--reason` | Resulting review |
|---|---|---|
| `succeeded` | no | `review.state = "pending_review"` |
| `failed` | yes | none — the stage becomes eligible again |
| `blocked` | yes, plus `--blocker-class external` and distinct `--unblock-action TEXT` | none — stores the action in `attempt_blockers`; the stage becomes `externally_blocked` until claimed with `--resume-blocked` after it clears |

Only `succeeded` is reviewable, so `failed + accepted` is unrepresentable. The
review is a nested one-way state:

* `pending_review` → `accepted { reason, reviewed_at_ms, reviewed_by }` via
  `stage accept`;
* `pending_review` → `rejected { reason, reviewed_at_ms, reviewed_by }` via
  `stage reject` (a rejection always carries a reason).

A rejected attempt is preserved, and the stage becomes `eligible` again, so the
work can be claimed and submitted once more.

### `--self-accept` and `--complete-task`

* `--self-accept` requires `--outcome succeeded` (otherwise `usage` / exit 2,
  `details.field = "self_accept"`). It writes `accepted` in the same transaction
  as the submission, and the caller must be the stage's effective approver —
  otherwise `invalid_transition` / exit 5, `details.reason = "actor_not_approver"`
  and `details.effective_approver`.
* `--complete-task` requires `--self-accept` (`usage` / exit 2,
  `details.field = "complete_task"`). It additionally requires the caller to be
  the task owner and the completion rule of §2 to hold.

Both together are the single-agent shortcut: one `task create --simple --claim`
plus one `stage submit --self-accept --complete-task` closes a task without a
second actor.

---

## 6. Roles and authorization

An actor is advisory metadata, never authentication. The recorded
responsibilities are the task owner, the stored editor list, the stage assignee,
the claim holder, and the effective approver.

**Effective approver precedence: stage override → task default approver → task
owner.** Being the approver grants acceptance authority only — never edit
authority.

| Verb | Owner | Editor | Assignee | Claim holder | Effective approver | Any actor |
|---|:--:|:--:|:--:|:--:|:--:|:--:|
| `task editors set` | ✔ | | | | | |
| `task approver set` | ✔ | | | | | |
| `stage approver set` | ✔ | | | | | |
| `task complete` / `fail` / `cancel` | ✔ | | | | | |
| `task defer` / `task resume` | ✔ | ✔ | | | | |
| `stage add` / `edit` / `remove` | ✔ | ✔ | | | | |
| `stage graph apply` | ✔ | ✔ (owner only when any node sets `approver`) | | | | |
| `stage assign` / `supersede` / `resume` | ✔ | ✔ | | | | |
| `stage defer` (without `--claim-id`) | ✔ | ✔ | | | | |
| `stage defer --claim-id --generation` | ✔ | ✔ | | ✔ | | |
| `stage depends add` / `remove` | ✔ | ✔ | | | | |
| `stage claim` | | | ✔ (when an assignee is set) | | | ✔ (when unassigned) |
| `stage renew` / `stage submit` | | | | ✔ | | |
| `stage release` | ✔ | ✔ | | ✔ | | |
| `stage recover` / `stage transfer` | ✔ | ✔ | | | | |
| `stage accept` / `stage reject` | | | | | ✔ | |
| `repo register`, `work create`, `task create` | | | | | | ✔ |
| `worktree bind` / `unbind` | | | | | | ✔ |
| `finding add` / `update`, `evidence add`, `ref add` | | | | | | ✔ |

Refusal shape: `invalid_transition` / exit 5 with one of
`actor_not_owner`, `actor_not_owner_or_editor`, `actor_not_approver`,
`actor_not_assignee`, `actor_not_claim_holder`, `actor_not_holder_or_editor` in
`details.reason`.

Ownership outranks a stale editor entry: if the owner also appears in the editor
list, it still classifies as owner. Adding an existing editor or removing an
absent one is a no-op; an unchanged editor set returns `applied = false`.

---

## 7. Findings, evidence and external references

Findings are **repository-scoped and independent of task closure**: they are
created explicitly, never inferred, and they block nothing.

| Disposition | Reason required | Notes |
|---|---|---|
| `open` | must be absent | the only disposition counted as unresolved |
| `resolved` | optional | |
| `dismissed` | **required** | |
| `deferred` | **required** | |

Rules enforced by `finding update`:

* `--disposition dismissed|deferred` without `--reason` → `usage` / exit 2,
  `details.field = "reason"`;
* `--disposition open --reason …` → `usage` / exit 2 (an open finding cannot
  carry a disposition note);
* `--disposition` omitted keeps the stored disposition and reason, so unrelated
  fields can be edited;
* `--expected-version` is mandatory and a stale value is `conflict` / exit 4
  with `details.reason = "stale_version"`;
* an identical request returns `applied = false`.

**Origin** is optional provenance: `--work`, `--task`, `--stage`, `--attempt`
may point at the records that produced the finding. `olor status` counts only
`open` findings of the resolved repository, regardless of any task's state.

**Evidence** attaches to exactly one target (`--attempt` or `--finding`) and
needs `--kind` plus one of `--ref`, `--inline`, or `--artifact`. The kinds
`frame`, `measurement`, and `artifact` require `--artifact URI --sha256 HEX`;
other kinds reject that pair. A successful stage submission requires evidence,
unless `--no-evidence --reason` records a waiver. Attempt evidence can be added
after task closure and is marked `late`; defects discovered after closure
belong on a finding. Artifact metadata is stored separately with its digest.
**External references**
attach to exactly one of `--work` / `--task` / `--stage` / `--attempt` /
`--finding` and need `--system` plus at least one of `--external-id` / `--url`.
Both are append-only: there is no update or delete verb, and neither carries a
version.

**Worktree binding** is the only way a worktree becomes associated with a work
item. `repo register` and every read verb never create one. A binding is per
worktree, so a linked worktree and its main checkout of the same repository can
report different `bound_work_item_id` values, while sharing one
`repository_id`.

**List scoping** (`work list`, `task list`, `finding list`): each list command
resolves its scope in order — `--repository <ID>` (repository-scoped),
`--all-repositories` (global), otherwise read-only Git discovery on `--path`
(default `.`), scoping to that registered repository when resolved or `global`
when outside Git, unregistered, or ambiguous (`--all-repositories` +
`--repository` is `usage` / exit 2). Every payload reports `scope`
(`"repository"` or `"global"`) and `repository_id`, and pagination cursors are
bound to their resolved scope (`usage` / exit 2 on mismatch).

---

## 8. Error codes, exit codes and `details.reason`

### Error codes → exit codes

| `error.code` | Exit | Meaning |
|---|---|---|
| — (success) | 0 | one JSON document with `ok: true` |
| `usage` | 2 | invalid flags, paths, ids or unregistrable context |
| `not_found` | 3 | a requested entity, file or edge does not exist |
| `conflict` | 4 | idempotency-key reuse with different bytes, stale version, fenced claim, already claimed |
| `ambiguous` | 4 | more than one plausible registry match; the caller must choose |
| `invalid_transition` | 5 | the transition is not allowed in the current state |
| `storage` | 6 | SQLite/IO failure, missing database on a read, unreadable path |
| `migration_required` | 6 | the file holds an older schema; reads do not migrate it |
| `schema_too_new` | 6 | the file was written by a newer schema |
| `invalid_persisted_data` | 6 | stored rows violate the domain contract |
| `not_implemented` | 7 | the operation belongs to a later milestone |
| `internal` | 8 | a bug or an unexpected invariant violation |

`src/error.rs::ErrorCode::exit_code` defines exactly these mappings; the binary
produces no other exit codes except exit **10** from `olor gate`, described
below.

### The pre-stop gate and exit 10

`olor gate --path PATH [--explain] [--actor NAME]` is a read verb (where `--actor`
also reads `OLOR_ACTOR`) that answers a decision instead of a report:
`result.gate` carries `can_stop`, `runnable`, `blocked`, `reason`, and (non-null
only with `--explain`) `explanation`. Every open stage on an open task (both
`required`
and `optional`) is evaluated until it is `accepted`, `superseded`, or its parent
task is closed (`task_closed`).

* `runnable` holds every open stage whose derived state is `eligible`,
  `submitted` (awaiting review), or `stale` (an expired claim to recover).
* `blocked` holds every other open stage: `deferred`, `externally_blocked`,
  `blocked_by_dependencies`, and `claimed` (a live lease). Both lists use the
  same shape: `stage_id`, `task_id`, `title`, `required`, `state`, `assignee`,
  `holder`, `claim_age_ms`.
* `can_stop` is true when there are no `runnable` stages, no unclassed
  `deferred` or `externally_blocked` stages, and no live `claimed` stage held
  by the resolved `--actor` (`OLOR_ACTOR`). In other words, every open stage is
  `deferred` with an `until_ms`, `externally_blocked` with a recorded
  `unblock_action`, `blocked_by_dependencies` of such a stage, `accepted`, or a
  live `claimed` stage held by a peer (or any live claim when `--actor` /
  `OLOR_ACTOR` is unset). A deferred stage and an externally blocked stage are
  therefore classed only when they say how they come back: a deferral without a
  deadline and an external block without an unblock action (including every
  pre-v6 blocked attempt) are not classed and hold the gate until the stage is
  resumed or re-submitted.
* A **live claim** is the one case the gate answers differently depending on who
  is asking. With `--actor` (or `OLOR_ACTOR`), a claim held by that actor holds
  the gate: settling it is the caller's own work, and ending the turn while
  holding it is how claims are abandoned. A claim held by anyone else is
  reported under `blocked` with its holder and age but does not hold the gate —
  the only action available to the caller is to wait, which ending the turn
  already does. Without `--actor` (and with `OLOR_ACTOR` unset) the gate cannot
  tell the two apart, so it reports every live claim and refuses on none of
  them.
* `blocked_by_dependencies` never holds the gate by itself: a dependency chain
  ends in an open stage, and any open stage that is not classed already refuses
  on its own. A chain ending in a superseded predecessor can never become
  runnable, so it does not hold the gate forever.
* Exit 0 when `can_stop`, exit **10** when it is false. Exit 10 is additive to
  the table above, is not an `error.code`, and keeps the success envelope
  (`ok: true`).
* A missing database file, a path outside Git, and an unregistered or ambiguous
  repository all answer `can_stop: true`, exit 0: the gate speaks only for
  registered work. It never creates, migrates or writes storage.

### `details.reason` reference

| `reason` | Exit | Typically raised by |
|---|---|---|
| `self_dependency`, `conflicting_role_change`, `origin_mismatch` | 2 | invalid self-edge, contradictory editor add/remove, or mismatched finding origin hierarchy |
| `unknown_repository`, `unknown_work_item`, `unknown_task`, `unknown_stage`, `unknown_attempt`, `unknown_finding`, `unknown_worktree` | 3 | referencing an entity id that does not exist |
| `worktree_not_bound`, `dependency_not_found`, `stage_not_in_task`, `attempt_not_in_stage` | 3 | unbinding an unbound worktree, removing a missing edge, or cross-entity id mismatch |
| `stale_version` | 4 | any `--expected-version` / `--expected-task-version` / `--expected-stage-version` write |
| `claim_fenced` | 4 | `stage renew` / `submit` / `release` / `recover` / `transfer` with a superseded `(claim_id, generation)` |
| `claim_not_open`, `attempt_not_active` | 4 | `conflict` in `src/storage/execution.rs` (and `src/storage/review.rs`) when a guarded write finds the claim already ended or the attempt no longer `active` |
| `stage_already_claimed` | 4 | `stage claim` while a live open claim exists |
| `stage_claim_stale` | 4 | `stage claim` while an expired claim still occupies the stage |
| `stage_pending_review` | 4 | `stage edit`, `stage supersede`, `stage claim`, `stage depends add\|remove` while a stage awaits review |
| `duplicate_dependency`, `stage_has_dependencies`, `worktree_already_bound` | 4 | adding an existing edge, removing a stage with incident edges, or binding a worktree already bound to another work item |
| `task_closed` | 5 | any write against a closed task |
| `stage_superseded` | 5 | `stage edit` / `assign` / `approver set` / `supersede` / `remove` / `claim` / `depends add\|remove` on a replaced stage |
| `stage_already_accepted` | 5 | editing, superseding, or claiming an accepted stage |
| `stage_has_active_attempt` | 5 | editing or superseding a stage with an open claim |
| `stage_has_attempts` | 5 | `stage remove` on a stage that already has attempt history |
| `dependencies_unmet` | 5 | claiming a stage whose predecessors are not accepted |
| `evidence_required` | 5 | `stage submit --outcome succeeded` without evidence; add evidence or record a waiver |
| `stage_externally_blocked` | 5 | `stage claim` without `--resume-blocked` when the latest attempt has `outcome = blocked` |
| `stage_deferred` | 5 | `stage claim` without `--resume-deferred` while the stage has an active deferral |
| `task_deferred` | 5 | `stage claim` while the parent task has an active deferral |
| `task_has_open_claims` | 5 | `task defer` while any stage of the task has an open claim |
| `defer_until_in_past` | 5 | `task defer` or `stage defer` with `--until` at or before `now` |
| `blocker_class_deprioritized`, `blocker_class_failed` | 2 | `stage submit` class should instead use `stage defer` or `--outcome failed` |
| missing `blocker_class`, `unblock_action` | 2 | `stage submit --outcome blocked` requires explicit classification and action |
| missing `until` | 2 | `stage defer` and `task defer` require `--until` or `--snooze-ms` |
| `dependency_cycle` | 5 | `stage depends add` or `stage graph apply` that would close a cycle (includes `details.cycle`) |
| `claim_stale` | 5 | `stage renew` or `stage submit` on an expired lease |
| `claim_not_stale` | 5 | `stage recover` on a live lease |
| `actor_not_owner` | 5 | owner-only verbs |
| `actor_not_owner_or_editor` | 5 | graph and definition edits |
| `actor_not_approver` | 5 | `stage accept` / `reject` / `--self-accept` |
| `actor_not_assignee` | 5 | `stage claim` when assigned to someone else |
| `actor_not_claim_holder` | 5 | `stage renew` / `submit` by a non-holder |
| `actor_not_holder_or_editor` | 5 | `stage release` by an outsider |
| `required_stages_incomplete` | 5 | `task complete` or `--complete-task` with required stages outstanding |
| `attempt_not_pending_review` | 5 | `stage accept` / `reject` on an attempt that is not awaiting review |
| `missing` | 6 | a read command against a database file that does not exist |
| `busy` | 6 | SQLite lock did not clear within `busy_timeout` |
| `read_only`, `cannot_open`, `not_a_database`, `sqlite`, `undecodable_receipt` | 6 | remaining SQLite / persistence failures |
| `unsupported_version`, `schema_incomplete`, `partial_schema`, `foreign_schema`, `schema_collision`, `foreign_keys_unavailable`, `wal_unavailable` | 6 | schema or pragma incompatibility this binary cannot adopt |
| `permission_denied`, `io`, `cwd_unavailable` | 6 | filesystem or working-directory errors |
| `git_unavailable`, `unrecognized_repository`, `git_failed`, `missing_head`, `inconsistent_git_dirs`, `non_utf8_git_output`, `empty_git_path`, `unexpected_git_output`, `git_terminated`, `git_spawn_failed` | 6 | Git binary / broken-repository discovery failures |
| `id_blob_length`, `unexpected_sqlite_type`, `empty_text`, `not_a_boolean`, `invalid_actor`, `invalid_version`, `invalid_generation`, `invalid_lease_ms`, `invalid_lease_window`, `invalid_timestamp`, `missing_timestamp`, `missing_reason`, `missing_payload`, `missing_disposition_reason`, `unexpected_disposition_reason`, `updated_before_created`, `target_id_mismatch`, `unknown_outcome`, `unknown_review_state`, `unknown_lifecycle`, `unknown_interruption_reason`, `unknown_execution_outcome`, `unknown_end_reason`, `unknown_disposition`, `unknown_target_entity` | 6 | `invalid_persisted_data` row-decoding failures in `src/storage/codec.rs` (`details.table`, `details.column`, `details.reason`) |
| `storage_not_initialized`, `not_a_git_repository` | 0 | reported `context.state = "unavailable"` reasons in `status` / `repo inspect`, **not** errors (`repo register` on a non-Git path returns `usage` / exit 2 with `details.path`) |

Idempotency-key conflicts emit `error.code = "conflict"` (exit 4) with
`details.idempotency_key`, `stored_operation` and `requested_operation` (and no
`details.reason` field); migration errors report `found_version` and
`required_version` / `supported_version`.

---

## 9. Idempotency

Every write verb requires `--idempotency-key`. The key is opaque caller text, not
an entity id, and it is stored with the exact request bytes.

* Same key, same request → the stored result is replayed, exit 0, nothing is
  written twice.
* Same key, different request or a different command → `conflict` / exit 4 with
  `details.idempotency_key`, `stored_operation`, `requested_operation`, and a
  `new-key` next action.
* The key is scoped to the database file, so tests and parallel databases do not
  collide.

`--actor`, `--session` and `--harness` are advisory metadata recorded with the
write, not credentials. Every write resolves `--actor`, `--session` and
`--harness` from flags or `OLOR_ACTOR`, `OLOR_SESSION`, `OLOR_HARNESS` and
refuses missing or blank values with `usage` (exit 2) before opening storage.

`olor migrate` is deliberately exempt from `--idempotency-key` and `--actor`:
schema migration is an explicit infrastructure write (additive DDL +
`PRAGMA user_version`), not a domain ledger mutation, and must work even when no
database or `idempotency_keys` table exists yet (or when no database exists at
all, reporting `storage_not_initialized` without creating one).

---

## 10. Verification lifecycles (schema v7)

Verification does not change task, stage, claim or attempt transitions: a run is
evidence that `stage submit`, `stage accept` and `gate` consult, never a state
the execution graph enters.

### 10.1 Policy snapshots

* `task create --template` captures immutable revision 1. `task policy refresh`
  appends revision `N+1` with `previous_config_digest`; it never rewrites old
  rows and is refused while any stage of the task has an open claim
  (`task_has_open_claims`). Graph edits advance the task version; definition
  edits advance the stage version. A run binds `policy_snapshot_revision`, so it
  is evaluated under the policy that existed when it started.

### 10.2 Runs

* `running` → `finished` is the only lifecycle transition. A `running` row has
  complete=0, no outcome/eligibility, a pre-fingerprint and a provisional
  receipt; the runner pid/token are stamped immediately after spawn.
* A finished run is `valid`, `stale`, `stale_fence` or `ineligible`. `valid`
  requires complete=1, scope_complete=1, outcome in (`passed`, `failed`), a
  non-null scope digest and **equal** pre/post fingerprints. A complete fresh
  failing run is `failed` + `valid`; policy decides whether it blocks.
  A changed tree is `stale`; a changed, expired or transferred claim fence is
  `stale_fence`; a cap, unparseable report, missing artifact or incomplete scope
  is `ineligible`.
* Imports are `point_in_time_import` and equalise pre/post at import time; they
  claim no snapshot isolation. `pre_post_hash` is the only local-run mode.
* `orphaned` is a derived read-side view for `running` rows whose recorded pid
  is provably absent (`ESRCH`). Unknown liveness fails closed. No read mutates,
  reaps or cleans the row.
* A same-key retry reports the current row (`replayed=true`) and never spawns or
  inserts a second run. After `stale`/`stale_fence`/`orphaned`, a new
  observation requires a new idempotency key.

### 10.3 Waivers and baselines

* Baselines are append-only dense revisions `1..=N` per
  `(repository, verifier, definition_sha256, input_scope_digest)`. A new
  revision requires a finished, complete, `valid`, `passed` run with verified
  artifacts. Snapshots pin the latest revision at capture time; a legacy
  unpinned snapshot falls back to the latest revision at preflight.
* Waivers are grants, not state transitions: `active` → `revoked`, with
  `permanent` or a future `expires_at_ms`; the grant row is preserved. A waiver
  matches exactly repository + task + verifier + config rule digest + scope
  (plus optional stage/diagnostic) and can only narrow a refusal, never turn a
  missing or invalid run into evidence.

### 10.4 Gate and Pi

* `gate` reads persisted snapshots, latest runs and active waivers only. It does
  no hashing, TOML load, artifact read, spawn or migration, and zero-policy gate
  JSON is byte-identical to the pre-v0.4 output.
* The Pi attachment treats exit 10 as runnable work and keeps the two-continuation
  cap. Exit 6 is visible **only** for `migration_required` (run `olor migrate`)
  and `schema_too_new` (upgrade the binary); those messages do not consume a
  continuation counter, and every other exit-6 payload, timeout or missing
  binary stays silent fail-open.
