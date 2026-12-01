# Olorin CLI examples

Copy-pasteable recipes for the implemented command surface. Every flag below
exists in `src/cli/mod.rs`; if a recipe and the binary disagree, the binary is
right and the recipe is a bug.

## Conventions

* **One JSON document per invocation, on stdout.** `stderr` is always empty, and
  the exit code carries the error class (see
  [`docs/state-machine.md`](state-machine.md#8-error-codes-exit-codes-and-detailsreason)).
* The success envelope is
  `{"schema_version":1,"ok":true,"command":"<id>","result":{…}}`.
  The payload key is **`result`**, not `data`.
* The failure envelope is
  `{"schema_version":1,"ok":false,"command":"<id>","error":{"code":…,"message":…,"details":{…},"next_actions":[…]}}`.
* Entity ids are **positional** (`olor task show <TASK>`); everything else is a
  flag. Ids are `prefix_<uuidv7>` — `repo_`, `wt_`, `work_`, `task_`, `stage_`,
  `claim_`, `att_`, `find_`, `ev_`, `ref_`.
* Every **write** verb requires `--idempotency-key <KEY>` plus nonblank
  attribution for `--actor <NAME>`, `--session <ID>`, and `--harness <ID>`,
  each falling back to `OLOR_ACTOR`, `OLOR_SESSION`, and `OLOR_HARNESS` (missing
  or blank values fail with `usage` / exit 2 before opening storage). Read verbs
  accept neither `--idempotency-key` nor write attribution (`gate --actor` is
  only a decision filter). `migrate` is an explicit infrastructure write, not a
  ledger mutation, so it also takes neither `--idempotency-key` nor attribution.
* Every optimistic write requires its expected version:
  `--expected-version` (task and finding), `--expected-task-version`,
  `--expected-stage-version` (stage).
* `--db-path <PATH>` is global: it may appear before or after the subcommand.
* **The recipes are independent.** A task that closed in one section is not
  reusable in the next, so each section creates what it needs. `REPO` is the one
  value every section reuses, from a registered repository.
* `jq` is used only to lift ids out of the JSON. Substitute literal ids if `jq`
  is unavailable.

Set up a scratch environment once:

```sh
export XDG_STATE_HOME="$PWD/.state"
export HOME="$PWD/.home"
export OLOR_ACTOR="human" OLOR_SESSION="examples-session" OLOR_HARNESS="docs-cli"
mkdir -p "$XDG_STATE_HOME" "$HOME"
olor --version
```

---

## 1. First-time setup and read-only status

`status` works before any database exists: it reports
`result.storage.state = "not_initialized"` and exit 0. Explicit write commands
(starting here with `repo register`) create and migrate the database.

```sh
# Physical Git facts only — no database is touched.
olor worktree inspect --path .

# Read-only status: Git context, registry resolution, storage state.
olor status --path .

# Create (or reuse) the database and register the repository + current worktree.
# Explicit flags override OLOR_ACTOR / OLOR_SESSION / OLOR_HARNESS.
olor repo register \
  --path . \
  --idempotency-key setup-register-001 \
  --actor human \
  --session setup-1 \
  --harness docs-cli

# Now inspect repository + registry resolution against the database.
olor repo inspect --path .

REPO=$(olor repo list | jq -r '.result.repositories[0].repository.id')
olor repo list
olor repo show "$REPO"

# A read against a missing database never creates it: exit 6, reason "missing".
olor repo list --db-path /tmp/olorin-does-not-exist.sqlite3
# {"schema_version":1,"ok":false,"command":"repo.list",
#  "error":{"code":"storage", ... ,"details":{"reason":"missing"}, ...}}
```

`status` after registration also reports the workflow summary:

```sh
olor status --path . | jq '.result.workflow.summary'
# { "repository_id": "repo_…", "bound_work_item_id": null,
#   "active_tasks": [],
#   "active_tasks_total": 0, "active_tasks_has_more": false,
#   "stage_counts": {"eligible":0,"externally_blocked":0,"deferred":0,
#                    "accepted":0,"claimed":0,"stale":0,"submitted":0,
#                    "blocked_by_dependencies":0},
#   "unresolved_findings": 0 }

# An open claim exposes its holder, age in milliseconds, and lease deadline.
olor status --path . | jq '.result.workflow.summary.active_tasks[].stages[] | select(.holder != null) | {stage_id, state, holder, claim_age_ms, claim_expires_at_ms}'
# {"stage_id":"stage_…","state":"claimed","holder":"worker-1",
#  "claim_age_ms":18432,"claim_expires_at_ms":1795815820506}
```

### Asking whether the turn may stop

`gate` reads the same snapshot as `status` and answers a decision instead of a
report: `result.gate.can_stop`, plus the stages that are runnable now and the
ones that are not. Exit **10** means runnable work remains; exit 0 means the turn
may stop. It is read-only like `status`: it never creates state.

```sh
olor gate --path .
# {"schema_version":1,"ok":true,"command":"gate","result":{"gate":{
#  "can_stop":false,
#  "runnable":[{"stage_id":"stage_…","task_id":"task_…",
#               "title":"Write the parser","required":true,"state":"eligible",
#               "assignee":null,"holder":null,"claim_age_ms":null}],
#  "blocked":[],
#  "reason":"1 runnable stage (1 required): work, defer or class it before stopping"}}}
# exit 10 with that decision; exit 0 once every open stage is deferred with an
# --until deadline, externally blocked with an --unblock-action, or accepted.

# The human summary, still JSON on stdout.
olor gate --path . --explain | jq -r '.result.gate.explanation'

# A stale claim is runnable and names who left it: recover it or release it.
olor gate --path . | jq '.result.gate.runnable[] | select(.state == "stale")'

# A live claim is different. Held by you, it refuses the stop: settling it is
# yours to do. Held by a peer, it is reported under `blocked` and the turn may
# end — a turn that cannot act on someone else's lease gains nothing by staying.
OLOR_ACTOR=worker-me olor gate --path . --actor worker-me
# {"can_stop":false,…,"reason":"you hold a live claim on 1 stage: renew, release or submit it"}
olor gate --path . --actor worker-me   # peer holds it → can_stop true, blocked[0].holder set

# Nothing tracked here: no state file, no Git, or an unregistered repository
# all answer can_stop: true, exit 0, and create nothing.
olor gate --db-path /tmp/olorin-absent.sqlite3 --path .
```

### Upgrading an older state database (`v5 → v6`)

When an older database exists (for example, a v5 store after upgrading the
binary), reads refuse with `migration_required` (exit 6) until an explicit
migration runs. A v4 file goes straight to v6 in the same call. `olor migrate` upgrades the schema in place without creating
new ledger entries:

```sh
olor migrate --db-path "$XDG_STATE_HOME/olorin/olorin.sqlite3"
# {"schema_version":1,"ok":true,"command":"migrate","result":{"applied":true,"from":5,"to":6,"reason":null}}

# Running it again (or on a fresh machine with no database yet) is an idempotent no-op:
olor migrate --db-path "$XDG_STATE_HOME/olorin/olorin.sqlite3"
# {"schema_version":1,"ok":true,"command":"migrate","result":{"applied":false,"from":6,"to":6,"reason":null}}
```

---

## 2. Single-agent two-command simple task

`--simple` creates exactly one required stage derived from the task; `--claim`
additionally acquires the first claim and its `active` attempt for the caller,
in the same transaction. `--lease-ms` requires `--claim`.

```sh
REPO=$(olor repo list | jq -r '.result.repositories[0].repository.id')

olor work create \
  --title "Fix the flaky login test" \
  --repository "$REPO" \
  --idempotency-key solo-work-001 \
  --actor solo

WORK=$(olor work list | jq -r '.result.work_items[0].work_item.id')

# ---- Command 1 of 2 ----
olor task create \
  --work "$WORK" \
  --title "Fix the flaky login test" \
  --simple \
  --claim \
  --lease-ms 60000 \
  --idempotency-key solo-task-001 \
  --actor solo > /tmp/olorin-task.json

TASK=$(jq -r '.result.task.id' /tmp/olorin-task.json)
STAGE=$(jq -r '.result.stages[0].id' /tmp/olorin-task.json)
CLAIM=$(jq -r '.result.initial_claim.claim.id' /tmp/olorin-task.json)

# ---- Command 2 of 2 ----
# --outcome succeeded requires attempt evidence (via `olor evidence add`) or
# an explicit `--no-evidence --reason` waiver.
# --self-accept requires --outcome succeeded; --complete-task requires
# --self-accept and the task owner as --actor.
olor stage submit "$STAGE" \
  --claim-id "$CLAIM" \
  --generation 1 \
  --outcome succeeded \
  --no-evidence \
  --reason "guard clause added" \
  --self-accept \
  --complete-task \
  --idempotency-key solo-submit-001 \
  --actor solo

# The task is completed, the stage accepted, and no claim is open.
olor task show "$TASK" \
  | jq '{status: .result.status.state,
         stage: .result.stage_states[0].state,
         open_claim: .result.stage_states[0].open_claim}'
# {"status":"completed","stage":"accepted","open_claim":null}
```

The claim is ended (`end_reason: "submitted"`), never left dangling, and the
task is terminal from here on.

---

## 3. Multi-stage DAG with editors, an approver and a review retry

Reviewer-gated flow. Every graph edit advances `tasks.version`, so the expected
task version is carried forward by hand.

```sh
REPO=$(olor repo list | jq -r '.result.repositories[0].repository.id')

olor work create --title "Release 1.1" --repository "$REPO" \
  --idempotency-key dag-work-001 --actor planner
WORK=$(olor work list | jq -r '.result.work_items[-1].work_item.id')

olor task create --work "$WORK" --title "Release 1.1" \
  --idempotency-key dag-task-001 --actor planner > /tmp/olorin-task.json
TASK=$(jq -r '.result.task.id' /tmp/olorin-task.json)

# Role metadata: default approver, then editors (owner only, task version).
olor task approver set "$TASK" --expected-version 1 --approver reviewer \
  --idempotency-key dag-approver-001 --actor planner
olor task editors set "$TASK" --expected-version 2 --add lead \
  --idempotency-key dag-editors-001 --actor planner

# Graph: two stages and one dependency (owner or editor, task version).
olor stage add --task "$TASK" --title design --required \
  --expected-task-version 3 --idempotency-key dag-stage-design --actor lead \
  > /tmp/olorin-design.json
DESIGN=$(jq -r '.result.stage.id' /tmp/olorin-design.json)

olor stage add --task "$TASK" --title impl --required \
  --expected-task-version 4 --idempotency-key dag-stage-impl --actor lead \
  > /tmp/olorin-impl.json
IMPL=$(jq -r '.result.stage.id' /tmp/olorin-impl.json)

olor stage depends add "$IMPL" --on "$DESIGN" \
  --expected-task-version 5 --idempotency-key dag-edge-001 --actor lead

# A stage-level approver override beats the task default. Planner is the owner,
# so this must be an owner call.
olor stage approver set "$IMPL" --expected-stage-version 1 --approver tech-lead \
  --idempotency-key dag-stage-approver --actor planner

# ---- Attempt 1: submitted, then rejected ----
olor stage claim "$DESIGN" --idempotency-key dag-claim-1 --actor worker-1 \
  > /tmp/olorin-claim1.json
C1=$(jq -r '.result.claim.id' /tmp/olorin-claim1.json)
A1=$(jq -r '.result.attempt.id' /tmp/olorin-claim1.json)

olor evidence add --attempt "$A1" --kind doc --inline "draft design" \
  --idempotency-key dag-ev-1 --actor worker-1
olor stage submit "$DESIGN" --claim-id "$C1" --generation 1 \
  --outcome succeeded --reason "draft" \
  --idempotency-key dag-submit-1 --actor worker-1

olor stage reject "$DESIGN" --attempt "$A1" --reason "needs the error table" \
  --idempotency-key dag-reject-1 --actor reviewer

# ---- Attempt 2: reclaimed, resubmitted, accepted ----
olor stage claim "$DESIGN" --idempotency-key dag-claim-2 --actor worker-1 \
  > /tmp/olorin-claim2.json
C2=$(jq -r '.result.claim.id' /tmp/olorin-claim2.json)
A2=$(jq -r '.result.attempt.id' /tmp/olorin-claim2.json)

olor evidence add --attempt "$A2" --kind doc --inline "error table added" \
  --idempotency-key dag-ev-2 --actor worker-1
olor stage submit "$DESIGN" --claim-id "$C2" --generation 2 \
  --outcome succeeded --reason "error table added" \
  --idempotency-key dag-submit-2 --actor worker-1

# `impl` is blocked until `design` is accepted; acceptance returns it in
# result.eligible_stage_ids. `design` has no override, so its effective approver
# is the task default (`reviewer`).
olor stage accept "$DESIGN" --attempt "$A2" --reason "good" \
  --idempotency-key dag-accept-1 --actor reviewer

# ---- impl, reviewed by the stage override ----
olor stage claim "$IMPL" --idempotency-key dag-claim-3 --actor worker-1 \
  > /tmp/olorin-claim3.json
C3=$(jq -r '.result.claim.id' /tmp/olorin-claim3.json)
A3=$(jq -r '.result.attempt.id' /tmp/olorin-claim3.json)

olor evidence add --attempt "$A3" --kind test --inline "cargo test -> ok" \
  --idempotency-key dag-ev-3 --actor worker-1
olor stage submit "$IMPL" --claim-id "$C3" --generation 1 \
  --outcome succeeded --idempotency-key dag-submit-3 --actor worker-1

# `reviewer` would be refused here: the stage override is `tech-lead`.
olor stage accept "$IMPL" --attempt "$A3" --idempotency-key dag-accept-2 \
  --actor tech-lead

# Every non-superseded required stage is accepted: the owner closes the task.
olor task complete "$TASK" --expected-version 6 --reason "shipped" \
  --idempotency-key dag-complete --actor planner
```

The binary also enforces the shape of a submission: `--outcome failed` and
`--outcome blocked` require `--reason` and never enter review, while
`--self-accept` is refused (`usage`, exit 2) unless `--outcome succeeded`.

A blocked submission is reserved for an external dependency, and records its
specific release action. Deprioritization uses deadline-backed `stage defer`;
a failure uses `--outcome failed` and returns the stage to `eligible`.

```sh
olor stage submit "$STAGE" --claim-id "$CLAIM" --generation 1 \
  --outcome blocked --blocker-class external \
  --reason "candidate image is not published" \
  --unblock-action "publish image registry.example/candidate:abc" \
  --idempotency-key block-image --actor worker \
  --session docs-s3 --harness docs-cli

# The stage is externally_blocked; show/status include class=external and action.
olor stage show "$STAGE"

# Temporary deprioritization must have a deadline.
OLOR_UNTIL=$(date -u -d '+2 hours' +%Y-%m-%dT%H:%M:%SZ)
olor stage defer "$OTHER_STAGE" --reason "operator priority" \
  --until "$OLOR_UNTIL" --expected-stage-version 1 \
  --idempotency-key defer-priority --actor planner \
  --session docs-s3 --harness docs-cli

# A failed execution is not parked: eligible before -> eligible after submission.
OLOR_STATE_BEFORE=$(olor stage show "$FAIL_STAGE" | jq -r '.result.state')
olor stage submit "$FAIL_STAGE" --claim-id "$FAIL_CLAIM" --generation 1 \
  --outcome failed --reason "replay failed" \
  --idempotency-key replay-failed --actor worker \
  --session docs-s3 --harness docs-cli
OLOR_STATE_AFTER=$(olor stage show "$FAIL_STAGE" | jq -r '.result.state')
printf '%s -> %s\n' "$OLOR_STATE_BEFORE" "$OLOR_STATE_AFTER"
```

---

## 4. Claim leases, stale recovery, transfer and fencing

A claim is exclusive. Expiry only changes how it is *reported*: it stays open
until an authorized verb ends it.

```sh
REPO=$(olor repo list | jq -r '.result.repositories[0].repository.id')
WORK=$(olor work list | jq -r '.result.work_items[0].work_item.id')

# The owner creates a simple task; the worker claims it with a short lease.
olor task create --work "$WORK" --title "Lease demo" --simple \
  --idempotency-key lease-task-001 --actor planner > /tmp/olorin-lease.json
TASK=$(jq -r '.result.task.id' /tmp/olorin-lease.json)
STAGE=$(jq -r '.result.stages[0].id' /tmp/olorin-lease.json)

olor stage claim "$STAGE" --lease-ms 1000 \
  --idempotency-key lease-claim-1 --actor worker-1 > /tmp/olorin-claim.json
C1=$(jq -r '.result.claim.id' /tmp/olorin-claim.json)

sleep 2

# status reports the claim as stale — it is still an open claim.
olor status --path . | jq '.result.workflow.summary.stage_counts'
# {"eligible":0,"externally_blocked":0,"deferred":0,"accepted":0,"claimed":0,"stale":1,"submitted":0,"blocked_by_dependencies":0}

# A competing claim is refused while the stale claim occupies the stage.
olor stage claim "$STAGE" --idempotency-key lease-claim-2 --actor worker-1
# exit 4, details.reason = "stage_claim_stale"

# Only an authorized verb frees it. Recover = owner or editor, stale only.
olor stage recover "$STAGE" --claim-id "$C1" --generation 1 \
  --reason "lease expired" --idempotency-key lease-recover-1 --actor planner

olor stage claim "$STAGE" --idempotency-key lease-claim-3 --actor worker-2 \
  > /tmp/olorin-claim2.json
C2=$(jq -r '.result.claim.id' /tmp/olorin-claim2.json)
# generation is 2: it always increases, it is never reused.

# Hand the work over explicitly. The receiver gets generation 3.
olor stage transfer "$STAGE" --claim-id "$C2" --generation 2 \
  --to worker-3 --reason "shift change" \
  --idempotency-key lease-transfer-1 --actor planner

# The previous holder is fenced out by (claim_id, generation).
olor stage renew "$STAGE" --claim-id "$C2" --generation 2 --lease-ms 60000 \
  --idempotency-key lease-renew-old --actor worker-2
# exit 4, error.details =
# {"reason":"claim_fenced","expected_generation":2,"current_generation":3,
#  "expected_claim_id":"claim_…","current_claim_id":"claim_…", …}

# The current holder may renew. `task show` is how the open claim is discovered.
CURRENT=$(olor task show "$TASK" | jq -r --arg s "$STAGE" \
  '.result.stage_states[] | select(.stage_id==$s) | .open_claim.id')
olor stage renew "$STAGE" --claim-id "$CURRENT" --generation 3 \
  --lease-ms 900000 --idempotency-key lease-renew-new --actor worker-3

# Ending a claim without an execution outcome: the attempt becomes
# `interrupted` / `claim_released`, never a fabricated failure.
olor stage release "$STAGE" --claim-id "$CURRENT" --generation 3 \
  --reason "paused" --idempotency-key lease-release-1 --actor worker-3
```

A `stage claim` against a live lease is `conflict` with
`details.reason = "stage_already_claimed"`; against an expired one it is
`stage_claim_stale`. Neither auto-heals.

---

## 5. Stage supersession and explicit task closure

```sh
REPO=$(olor repo list | jq -r '.result.repositories[0].repository.id')
WORK=$(olor work list | jq -r '.result.work_items[0].work_item.id')

olor task create --work "$WORK" --title "Supersede demo" \
  --idempotency-key sup-task-001 --actor planner > /tmp/olorin-sup.json
TASK=$(jq -r '.result.task.id' /tmp/olorin-sup.json)

DOCS=$(olor stage add --task "$TASK" --title docs --required \
  --expected-task-version 1 --idempotency-key sup-stage-001 --actor planner \
  | jq -r '.result.stage.id')

# Replace the definition. The superseded stage keeps every attempt and
# acceptance it ever had; the superseding stage starts with no dependency edges.
olor stage supersede "$DOCS" \
  --title docs-v2 \
  --required \
  --expected-task-version 2 \
  --expected-stage-version 1 \
  --idempotency-key sup-001 --actor planner > /tmp/olorin-docs2.json
DOCS2=$(jq -r '.result.superseding_stage.id' /tmp/olorin-docs2.json)

# `docs-v2` is required and not accepted yet, so the task cannot close.
olor task complete "$TASK" --expected-version 3 \
  --idempotency-key sup-complete-early --actor planner
# exit 5, details = {"reason":"required_stages_incomplete",
#                    "incomplete_stage_ids":["stage_…"], …}

# Finish and accept the superseding stage. With no approver override and no task
# default, the effective approver is the task owner.
olor stage claim "$DOCS2" --idempotency-key sup-claim-001 --actor worker-1 \
  > /tmp/olorin-docs2-claim.json
DCLAIM=$(jq -r '.result.claim.id' /tmp/olorin-docs2-claim.json)
DATTEMPT=$(jq -r '.result.attempt.id' /tmp/olorin-docs2-claim.json)
olor evidence add --attempt "$DATTEMPT" --kind doc --inline "docs-v2 written" \
  --idempotency-key sup-ev-001 --actor worker-1
olor stage submit "$DOCS2" --claim-id "$DCLAIM" --generation 1 \
  --outcome succeeded --idempotency-key sup-submit-001 --actor worker-1
olor stage accept "$DOCS2" --attempt "$DATTEMPT" \
  --idempotency-key sup-accept-001 --actor planner

# Now every non-superseded required stage is accepted.
olor task complete "$TASK" --expected-version 3 --reason "shipped" \
  --idempotency-key sup-complete-001 --actor planner

# The other two terminal outcomes each need their own task and a --reason.
TASK_FAIL=$(olor task create --work "$WORK" --title "Fail demo" --simple \
  --idempotency-key close-task-fail --actor planner | jq -r '.result.task.id')
olor task fail "$TASK_FAIL" --expected-version 1 --reason "scope dropped" \
  --idempotency-key close-fail-001 --actor planner

TASK_CANCEL=$(olor task create --work "$WORK" --title "Cancel demo" --simple \
  --idempotency-key close-task-cancel --actor planner | jq -r '.result.task.id')
olor task cancel "$TASK_CANCEL" --expected-version 1 --reason "duplicate" \
  --idempotency-key close-cancel-001 --actor planner

# Closure is terminal: any later write is refused with reason "task_closed".
olor task cancel "$TASK_CANCEL" --expected-version 2 --reason "again" \
  --idempotency-key close-cancel-002 --actor planner
# exit 5, details = {"reason":"task_closed","task_status":"cancelled", …}
```

Closure also ends any claim still open on the task and reports those ids in
`result.invalidated_claim_ids`. A superseded stage stops counting towards
completion the moment it is replaced.

---

## 6. Findings, evidence, external references and worktree bindings

```sh
REPO=$(olor repo list | jq -r '.result.repositories[0].repository.id')
WORK=$(olor work list | jq -r '.result.work_items[0].work_item.id')

# A durable, repository-scoped finding. Origin links are optional provenance and
# may point at a closed task: the finding outlives it.
olor finding add \
  --repository "$REPO" \
  --title "Docs drift from the API" \
  --description "api.md documents GET /v1/items" \
  --work "$WORK" \
  --idempotency-key finding-001 \
  --actor planner > /tmp/olorin-finding.json
FINDING=$(jq -r '.result.finding.id' /tmp/olorin-finding.json)

# Open and claim a small task so Section 6 has a live stage, claim and attempt.
olor task create --work "$WORK" --title "Fix API docs" \
  --simple --claim --idempotency-key docs-task-001 --actor worker > /tmp/olorin-docs-task.json
STAGE=$(jq -r '.result.stages[0].id' /tmp/olorin-docs-task.json)
CLAIM=$(jq -r '.result.initial_claim.claim.id' /tmp/olorin-docs-task.json)
ATTEMPT=$(jq -r '.result.initial_claim.attempt.id' /tmp/olorin-docs-task.json)

# Artifact evidence carries a content digest; tier kinds require the pair.
olor evidence add --attempt "$ATTEMPT" --kind frame \
  --artifact "gs://bucket/frame.jpg" --sha256 "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef" \
  --media-type image/jpeg --description "Failure frame" \
  --idempotency-key evidence-001 --actor worker \
  --session docs-s6 --harness docs-cli

# A docs-only success can explicitly record why evidence is unavailable.
olor stage submit "$STAGE" --claim-id "$CLAIM" --generation 1 \
  --outcome succeeded --no-evidence --reason "docs only" \
  --idempotency-key submit-docs --actor worker \
  --session docs-s6 --harness docs-cli

olor evidence list --attempt "$ATTEMPT"

# External references attach to exactly one entity and need --external-id or --url.
olor ref add --finding "$FINDING" --system jira --external-id DOC-7 \
  --url "https://example.invalid/browse/DOC-7" --title "Docs drift" \
  --idempotency-key ref-001 --actor planner

olor ref list --finding "$FINDING"

# Dispositions: "dismissed" and "deferred" require --reason; "open" rejects it.
olor finding update "$FINDING" --expected-version 1 \
  --disposition deferred --reason "after 1.0" \
  --idempotency-key finding-002 --actor planner

olor finding update "$FINDING" --expected-version 2 \
  --disposition resolved --reason "docs regenerated" \
  --idempotency-key finding-003 --actor planner

olor finding list --repository "$REPO" --unresolved-only
olor finding list --repository "$REPO" --disposition resolved
olor finding show "$FINDING"

# A linked worktree is a separate worktree row of the same repository. Binding
# is explicit and per worktree — registration never creates one.
git worktree add -q -b docs-work ../app-docs
olor repo register --path ../app-docs --idempotency-key wt-register-001 --actor human
WT=$(olor repo list | jq -r \
  '[.result.repositories[].worktrees[] | select(.linked)][0].id')

olor worktree bind "$WT" --work "$WORK" \
  --idempotency-key wt-bind-001 --actor planner

# The binding shows up only in the bound worktree's status.
olor status --path ../app-docs | jq '.result.workflow.summary.bound_work_item_id'
olor status --path .          | jq '.result.workflow.summary.bound_work_item_id'

olor worktree unbind "$WT" --idempotency-key wt-unbind-001 --actor planner
```

Findings never block execution and never disappear with a task: `olor status`
counts only the `open` ones belonging to the resolved repository.

---

## 7. Idempotency replay and conflict handling

The key is opaque caller text scoped to the database file, stored with the exact
request bytes.

```sh
REPO=$(olor repo list | jq -r '.result.repositories[0].repository.id')

# Same key, same request: replayed, exit 0, written once.
olor work create --title "Once" --repository "$REPO" \
  --idempotency-key idem-001 --actor planner
olor work create --title "Once" --repository "$REPO" \
  --idempotency-key idem-001 --actor planner
# identical document, no second work item

# Same key, different request bytes: conflict, exit 4.
olor work create --title "Different" --repository "$REPO" \
  --idempotency-key idem-001 --actor planner
```

```json
{
  "schema_version": 1,
  "ok": false,
  "command": "work.create",
  "error": {
    "code": "conflict",
    "message": "idempotency key was already used with a different request",
    "details": {
      "idempotency_key": "idem-001",
      "stored_operation": "work.create",
      "requested_operation": "work.create"
    },
    "next_actions": [
      {
        "code": "new-key",
        "hint": "retry the new intent with a fresh --idempotency-key"
      }
    ]
  }
}
```

Reusing a key across *different commands* is the same conflict, with
`stored_operation` naming the command that claimed it. A retry after a crash is
safe: the original outcome is replayed instead of applied twice.

---

## Quick reference

Every write verb also requires `--session ID` and `--harness ID` (or `OLOR_SESSION` and `OLOR_HARNESS`); `--actor` also reads `OLOR_ACTOR`.

```text
olor status                [--path PATH] [--work WORK_ID] [--owner ACTOR]
olor gate                  [--path PATH] [--explain] [--actor NAME]   # exit 10 while work remains
olor migrate               [--path PATH]
olor repo register         --idempotency-key KEY --actor NAME [--path PATH]
olor repo list
olor repo show             <REPOSITORY>
olor repo inspect          [--path PATH]
olor worktree inspect      [--path PATH]
olor worktree bind         <WORKTREE> --work WORK_ITEM_ID --idempotency-key KEY --actor NAME
olor worktree unbind       <WORKTREE> --idempotency-key KEY --actor NAME
olor work create           --title TITLE --idempotency-key KEY --actor NAME
                           [--description TEXT] [--repository ID]...
olor work list             [--repository ID | --all-repositories] [--path PATH] [--limit N] [--cursor CURSOR]
olor work show             <WORK_ITEM>
olor task create           --work WORK_ITEM_ID --title TITLE --idempotency-key KEY --actor NAME
                           [--description TEXT] [--simple] [--claim] [--lease-ms MS]
                           [--approver ACTOR] [--graph-file PATH | --graph-json JSON]
olor task list             [--work WORK_ID] [--repository REPO_ID | --all-repositories] [--path PATH]
                           [--owner ACTOR] [--status open|completed|failed|cancelled|all]
                           [--deferred-only] [--limit N] [--cursor CURSOR]
olor task defer            <TASK> --reason TEXT (--snooze-ms MS | --until RFC3339)
                           --expected-version N --idempotency-key KEY --actor NAME
olor task resume           <TASK> --expected-version N --idempotency-key KEY --actor NAME
olor task show             <TASK>
olor task editors set      <TASK> --expected-version N --idempotency-key KEY --actor NAME
                           [--add ACTOR]... [--remove ACTOR]...
olor task approver set     <TASK> --expected-version N --idempotency-key KEY --actor NAME
                           [--approver ACTOR | --clear-approver]
olor task complete         <TASK> --expected-version N --idempotency-key KEY --actor NAME [--reason TEXT]
olor task fail             <TASK> --expected-version N --reason TEXT --idempotency-key KEY --actor NAME
olor task cancel           <TASK> --expected-version N --reason TEXT --idempotency-key KEY --actor NAME
olor stage add             --task TASK_ID --title TITLE (--required | --optional)
                           --expected-task-version N --idempotency-key KEY --actor NAME
                           [--description TEXT]
olor stage graph apply     --task TASK_ID --expected-task-version N (--file PATH | --json JSON)
                           --idempotency-key KEY --actor NAME
olor stage defer           <STAGE> --reason TEXT (--snooze-ms MS | --until RFC3339)
                           --expected-stage-version N [--claim-id CLAIM_ID --generation G]
                           --idempotency-key KEY --actor NAME
olor stage resume          <STAGE> --expected-stage-version N --idempotency-key KEY --actor NAME
olor stage show            <STAGE>
olor stage edit            <STAGE> --expected-stage-version N --idempotency-key KEY --actor NAME
                           [--title T] [--description D | --clear-description] [--required | --optional]
olor stage approver set    <STAGE> --expected-stage-version N --idempotency-key KEY --actor NAME
                           [--approver ACTOR | --clear-approver]
olor stage depends add     <STAGE> --on PREDECESSOR --expected-task-version N
                           --idempotency-key KEY --actor NAME
olor stage depends remove  <STAGE> --on PREDECESSOR --expected-task-version N
                           --idempotency-key KEY --actor NAME
olor stage remove          <STAGE> --expected-task-version N --expected-stage-version N
                           --idempotency-key KEY --actor NAME
olor stage assign          <STAGE> --expected-stage-version N --idempotency-key KEY --actor NAME
                           [--assignee ACTOR | --clear-assignee]
olor stage supersede       <STAGE> --title TITLE (--required | --optional)
                           --expected-task-version N --expected-stage-version N
                           --idempotency-key KEY --actor NAME [--description TEXT]
olor stage claim           <STAGE> --idempotency-key KEY --actor NAME [--lease-ms MS]
                           [--resume-blocked] [--resume-deferred]
olor stage renew           <STAGE> --claim-id CLAIM_ID --generation G --idempotency-key KEY --actor NAME
                           [--lease-ms MS]
olor stage release         <STAGE> --claim-id CLAIM_ID --generation G --idempotency-key KEY --actor NAME
                           [--reason TEXT]
olor stage recover         <STAGE> --claim-id CLAIM_ID --generation G --idempotency-key KEY --actor NAME
                           [--reason TEXT]
olor stage transfer        <STAGE> --claim-id CLAIM_ID --generation G --to ACTOR
                           --idempotency-key KEY --actor NAME [--lease-ms MS] [--reason TEXT]
olor stage submit          <STAGE> --claim-id CLAIM_ID --generation G --outcome OUTCOME [--blocker-class external|deprioritized|failed] [--unblock-action TEXT]
                           --idempotency-key KEY --actor NAME
                           [--reason TEXT] [--no-evidence] [--self-accept] [--complete-task]
olor stage accept          <STAGE> --attempt ATTEMPT_ID --idempotency-key KEY --actor NAME [--reason TEXT]
olor stage reject          <STAGE> --attempt ATTEMPT_ID --reason TEXT --idempotency-key KEY --actor NAME
olor finding add           --repository REPO_ID --title TITLE --idempotency-key KEY --actor NAME
                           [--description TEXT] [--work ID] [--task ID] [--stage ID] [--attempt ID]
olor finding update        <FINDING> --expected-version N --idempotency-key KEY --actor NAME
                           [--title T] [--description D | --clear-description]
                           [--disposition open|resolved|dismissed|deferred]
                           [--reason TEXT | --clear-reason]
olor finding list          [--repository REPO_ID | --all-repositories] [--path PATH]
                           [--disposition D | --unresolved-only] [--work WORK_ID]
                           [--task TASK_ID] [--stage STAGE_ID] [--limit N] [--cursor CURSOR]
olor finding show          <FINDING>
olor evidence add          (--attempt ATTEMPT_ID | --finding FINDING_ID)
                           --idempotency-key KEY --actor NAME
                           (--kind KIND [--ref TEXT] [--inline TEXT]
                            [--artifact URI] [--sha256 HEX] [--media-type TEXT]
                            [--description TEXT] [--source TEXT]
                            | --batch-file PATH | --batch-json JSON)
olor evidence list         (--attempt ATTEMPT_ID | --finding FINDING_ID)
                           [--limit N] [--cursor CURSOR]
olor ref add               (--work ID | --task ID | --stage ID | --attempt ID | --finding ID)
                           --system SYSTEM --idempotency-key KEY --actor NAME
                           [--external-id ID] [--url URL] [--title TEXT]
olor ref list              (--work ID | --task ID | --stage ID | --attempt ID | --finding ID)
```

`--outcome` is `succeeded`, `failed` or `blocked`. `--disposition` is `open`,
`resolved`, `dismissed` or `deferred`.
