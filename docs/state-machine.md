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
explicit, idempotency-keyed write by an actor.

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
| Stage dependency | — | row exists or does not | none |
| Finding | `find_` | title, description, disposition | `version` |
| Evidence | `ev_` | append-only | none |
| External reference | `ref_` | append-only | none |

### Version boundaries

Two independent counters exist on a stage and they mean different things:

* `stages.version` advances on **every** surviving stage-local write:
  `stage edit`, `stage assign`, `stage approver set`, and `stage supersede`
  (the superseded side). `stage remove` validates `--expected-stage-version`
  and deletes the row. It is the optimistic-concurrency token for
  `--expected-stage-version`.
* `stages.definition_revision` advances only on `stage edit` when the
  *definition* changes (`title`, `description`, or `required`). `stage
  supersede` creates the replacement stage at `definition_revision = 1` and
  advances `version` on the superseded stage. A claim snapshots the stage's
  `definition_revision` into the attempt, so the attempt records the definition
  it was executed against.

`tasks.version` advances on every task-level and task-graph write — `task
editors set`, `task approver set`, `stage add`, `stage depends add`,
`stage depends remove`, `stage remove`, `stage supersede`, `stage submit
--complete-task`, and the three closure verbs (`task complete`, `task fail`,
`task cancel`). `task editors set`, `task approver set`, and the three closure
verbs take `--expected-version`; `stage add` and `stage depends add|remove`
take `--expected-task-version`; `stage remove` and `stage supersede` take both
`--expected-task-version` and `--expected-stage-version`; `stage edit`,
`stage assign` and `stage approver set` take `--expected-stage-version` only and
never touch the task version.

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
`task complete` all require `--expected-version`, `--idempotency-key` and
`--actor`.

---

## 3. Stage derived states and precedence

A stage has no mutable `state` column. Its state is **derived** at read time
from its own rows plus the task status. `src/execution.rs::evaluate_stage_state`
applies these rules in order, and the first match wins:

| # | Condition | State (JSON) | `eligible` |
|---|---|---|---|
| 1 | the stage was superseded | `superseded` | `false` |
| 2 | any attempt of the stage is `accepted` | `accepted` | `false` |
| 3 | the task is not `open` | `task_closed` | `false` |
| 4a | an open claim is `active` | `claimed` | `false` |
| 4b | an open claim is `stale` | `stale` | `false` |
| 5 | an attempt waits for review | `submitted` | `false` |
| 6 | every explicit predecessor is accepted | `eligible` | `true` |
| 7 | otherwise | `blocked_by_dependencies` | `false` |

The order carries meaning:

* **Supersession outranks acceptance.** A replaced stage that had won its review
  still reports `superseded`, because history is preserved, not rewritten.
* **Acceptance outranks closure.** A stage accepted before the task closed still
  reports `accepted`; the closure does not retcon it.
* **An open claim outranks pending review.** A stale claim keeps the stage
  occupied until an authorized actor releases, recovers or transfers it — a
  pending-review attempt behind it is invisible in the derived state.
* **Eligibility is about explicit edges only.** Any stored edge whose
  predecessor is not accepted blocks, regardless of the predecessor's
  `required` flag. `required` governs `task complete`, never eligibility. A stage
  with no incoming edge is eligible as soon as the task is open, however many
  other stages are unfinished.

`task show` returns, per stage: `state`, `eligible`, `assignee`,
`superseded_by`, `open_claim` and `latest_attempt` (highest `attempt_number`).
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
| `stage claim` | any actor, or only the assignee when one is set | stage is `eligible`; no open claim | writes `claim` + `active` attempt |
| `stage renew` | the current claim holder | claim is the current `(id, generation)`, still open, and **not** stale | extends the lease from now |
| `stage release` | holder, task owner or editor | claim is current and open (active **or** stale) | claim `ended`/`released`; attempt `interrupted`/`claim_released` |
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
| `blocked` | yes | none — the stage becomes eligible again |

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
| `stage add` / `edit` / `remove` | ✔ | ✔ | | | | |
| `stage assign` / `supersede` | ✔ | ✔ | | | | |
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
needs `--kind` plus at least one of `--ref` / `--inline`. **External references**
attach to exactly one of `--work` / `--task` / `--stage` / `--attempt` /
`--finding` and need `--system` plus at least one of `--external-id` / `--url`.
Both are append-only: there is no update or delete verb, and neither carries a
version.

**Worktree binding** is the only way a worktree becomes associated with a work
item. `repo register` and every read verb never create one. A binding is per
worktree, so a linked worktree and its main checkout of the same repository can
report different `bound_work_item_id` values, while sharing one
`repository_id`.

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
produces no other exit codes.

### `details.reason` reference

| `reason` | Exit | Typically raised by |
|---|---|---|
| `self_dependency`, `conflicting_role_change`, `origin_mismatch` | 2 | invalid self-edge, contradictory editor add/remove, or mismatched finding origin hierarchy |
| `unknown_repository`, `unknown_work_item`, `unknown_task`, `unknown_stage`, `unknown_attempt`, `unknown_finding`, `unknown_worktree` | 3 | referencing an entity id that does not exist |
| `worktree_not_bound`, `dependency_not_found`, `stage_not_in_task`, `attempt_not_in_stage` | 3 | unbinding an unbound worktree, removing a missing edge, or cross-entity id mismatch |
| `stale_version` | 4 | any `--expected-version` / `--expected-task-version` / `--expected-stage-version` write |
| `claim_fenced` | 4 | `stage renew` / `submit` / `release` / `recover` / `transfer` with a superseded `(claim_id, generation)` |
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
| `dependency_cycle` | 5 | `stage depends add` that would close a cycle (includes `details.cycle`) |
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
write. They are not credentials, and `--session` / `--harness` are always
optional.
