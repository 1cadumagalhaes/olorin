---
name: olorin
description: Use `olor` to keep multi-step, multi-agent or crash-sensitive work in durable execution state — work items, task/stage DAGs, claims with fencing, attempts, review, findings, evidence and external refs. Use when a task needs handoffs, leases, approvers, dependency ordering, resumable stages, or durable findings that must outlive a session, and when deciding what to do next from `olor status` output.
---

# Olorin (`olor`)

`olor` records facts and validates transitions. It never runs agents, never
chooses the next step, never mutates state from a read. Your job is to read
state, pick an allowed transition, and write it with a unique key.

Read only the role section that matches what you are doing. Exact flags for all
43 leaf subcommands live in `references/commands.md` (same directory).

## Envelope and exit codes (always the same)

- Success: `{"schema_version":1,"ok":true,"command":"<id>","result":{…}}` —
  payload is **`.result`**, never `.data`.
- Failure: `{"schema_version":1,"ok":false,"command":"<id>"|null,"error":{"code","message","details","next_actions"}}`.
- Exit codes: `0` ok · `2` usage · `3` not_found · `4` conflict/ambiguous ·
  `5` invalid_transition · `6` storage/migration/schema/invalid_persisted_data ·
  `7` not_implemented · `8` internal.
- Ids are `prefix_<uuidv7>`: `repo_ wt_ work_ task_ stage_ claim_ att_ find_ ev_ ref_`.

## 1. Orientation (do this first)

```sh
olor status --path .        # read-only; never creates the database
olor worktree inspect --path .   # physical Git facts only, no database
```

`result.context.state`:

| state | meaning | next move |
|---|---|---|
| `unavailable` + `reason: storage_not_initialized` | no database yet; nothing is recorded | `repo register` then `work create` before any task work |
| `unavailable` + `reason: not_a_git_repository` | not inside a Git worktree | `cd` into the repo |
| `unregistered` | Git repo the registry has never seen | `olor repo register --path . --idempotency-key … --actor …` |
| `needs_selection` | remote URLs match several registered repos; remote equality is **not** identity | choose explicitly with the ids in `result.context.candidates` |
| `registered` | identity match on `git-common-dir` | use `result.context.repository.id`, and `result.workflow.summary` for counts |

`result.storage.state` is `not_initialized` before the first write (reads stay
read-only and still exit 0); `result.workflow.summary` is `null` unless storage
is current **and** the path resolved to a registered repository.

Cold start, once per repository:

```sh
olor repo register --path . --idempotency-key setup-register-1 --actor <ME>
olor work create --title "<objective>" --repository <REPO> \
  --idempotency-key setup-work-1 --actor <ME>
```

Then if `result.workflow.summary.stage_counts.eligible > 0`, you have work
waiting — go to the Worker section instead of creating anything.

## 2. Role playbooks

### Solo agent — 2 commands

Use when you are the only actor and the work is one unit.

```sh
# 1. create task + one required stage + claim it, atomically
olor task create --work <WORK> --title "<what>" --simple --claim \
  --idempotency-key <KEY> --actor <ME>
#    -> result.task.id, result.stages[0].id, result.initial_claim.claim.id (+ .generation)

# 2. submit the outcome, self-accept, close the task
olor stage submit <STAGE> --claim-id <CLAIM> --generation 1 --outcome succeeded \
  --self-accept --complete-task --idempotency-key <KEY> --actor <ME>
```

`--claim` requires `--simple`; `--lease-ms` requires `--claim` (default lease
15 min). Use `--outcome failed|blocked` **with `--reason`** when it did not work.
`--self-accept` needs you to be the effective approver (task owner by default);
`--complete-task` needs you to be the owner. If either is refused, the attempt is
still submitted — see Reviewer.

### Worker — executes one stage

```sh
olor task show <TASK>                 # -> result.eligible_stage_ids, result.stage_states
olor stage claim <STAGE> --lease-ms 1800000 --idempotency-key <KEY> --actor <ME>
#   -> result.claim.id, result.claim.generation   (keep both; they are your fence)
olor stage renew <STAGE> --claim-id <CLAIM> --generation <G> --lease-ms 1800000 \
  --idempotency-key <KEY> --actor <ME>          # only if the work outlives the lease
olor evidence add --attempt <ATTEMPT> --kind log --ref <PATH-OR-URL> \
  --idempotency-key <KEY> --actor <ME>          # optional proof; also --inline <TEXT>
olor stage submit <STAGE> --claim-id <CLAIM> --generation <G> --outcome succeeded \
  --idempotency-key <KEY> --actor <ME>
```

- Claim only a stage id that appeared in `result.eligible_stage_ids`; anything
  else is `dependencies_unmet` (5) or `stage_pending_review` / already claimed (4).
- Need to reopen work you submitted? A submitted attempt is not yours to edit —
  a rejected review or a `stage transfer` brings it back.
- **Out-of-scope problem found?** Do not fix it inside this stage and do not
  silently drop it: `olor finding add --repository <REPO> --title "…" --task <TASK>
  --stage <STAGE> --idempotency-key <KEY> --actor <ME>`. Findings are durable,
  repository-scoped, block nothing, and survive task closure.

### Planner / Coordinator — shapes the graph, does not execute

```sh
olor work create --title "<objective>" --repository <REPO> --idempotency-key … --actor …
olor task create --work <WORK> --title "<task>" --idempotency-key … --actor …   # owner = --actor
olor task editors set <TASK> --add <ACTOR> --add <ACTOR2> --expected-version <N> --idempotency-key … --actor <OWNER>
olor task approver set <TASK> --approver <ACTOR> --expected-version <N> --idempotency-key … --actor <OWNER>
olor stage add --task <TASK> --title "<stage>" --required --expected-task-version <N> --idempotency-key … --actor …
olor stage add --task <TASK> --title "<optional gate>" --optional --expected-task-version <N> …
olor stage depends add <STAGE> --on <PREDECESSOR> --expected-task-version <N> …
olor stage depends remove <STAGE> --on <PREDECESSOR> --expected-task-version <N> …
olor stage approver set <STAGE> --approver <ACTOR> --expected-stage-version <N> …
olor stage assign <STAGE> --assignee <ACTOR> --expected-stage-version <N> …
olor stage supersede <STAGE> --title "<new>" --required --expected-task-version <N> --expected-stage-version <M> …
olor worktree bind <WORKTREE> --work <WORK> …      # the only way a worktree joins a work item
olor worktree unbind <WORKTREE> …
olor task complete <TASK> --expected-version <N> [--reason <TEXT>] …
olor task fail <TASK> --expected-version <N> --reason <TEXT> …
olor task cancel <TASK> --expected-version <N> --reason <TEXT> …
```

- `--required` and `--optional` are mutually exclusive and one is mandatory on
  `stage add` / `stage supersede`.
- `stage depends add` closes a cycle → `dependency_cycle` (5). Dependency edges
  and task metadata bump the **task** version, so re-read it between edits.
- `task complete` (and `--complete-task`) refuses while required stages are
  outstanding: `required_stages_incomplete` (5).
- Ownership/authority is advisory metadata, not auth: owner, editors, assignee,
  claim holder and effective approver each gate different verbs.

### Reviewer / Approver

```sh
olor stage show <STAGE>            # result.attempts, result.effective_approver, result.open_claim
olor evidence list --attempt <ATTEMPT>
olor stage accept <STAGE> --attempt <ATTEMPT> --reason "ok" --idempotency-key … --actor …
olor stage reject <STAGE> --attempt <ATTEMPT> --reason "<what is missing>" --idempotency-key … --actor …
```

Effective approver precedence: **stage override → task default approver → task
owner** (`result.effective_approver` already resolved it). Approval authority
never grants edit authority. Accept/reject only works on an attempt in
`pending_review` — otherwise `attempt_not_pending_review` (5).

### Recovery & handoff

```sh
olor stage release  <STAGE> --claim-id <CLAIM> --generation <G> --reason "…"   # holder/owner/editor; no outcome
olor stage recover  <STAGE> --claim-id <CLAIM> --generation <G> --reason "…"   # owner/editor, STALE leases only
olor stage transfer <STAGE> --claim-id <CLAIM> --generation <G> --to <ACTOR> --lease-ms … # explicit handoff, new fence
```

`recover` on a live lease → `claim_not_stale` (5): wait for expiry or use
`release`. After `transfer`, the old `(claim_id, generation)` is fenced out —
the receiving actor must use the claim id and generation in the response.

## 3. Error recovery

| exit | code / reason | what to do |
|---|---|---|
| 2 | `usage` | a flag, value, id form or path is wrong, or a mutual-exclusion was violated. Read `error.message`, fix the command, **never** retry blindly. `--outcome failed\|blocked` needs `--reason`. |
| 3 | `not_found` (`unknown_task`, `unknown_stage`, `unknown_repository`, …) | the id does not exist. Re-read `status` / the parent record; do not invent an id. |
| 4 | `stale_version` | someone wrote first. Re-read the entity (`task show` / `stage show`), then retry with the new version. |
| 4 | `claim_fenced` | your `(claim_id, generation)` was superseded (transfer, recover, expired lease). **Stop the work immediately**; re-read the stage and claim fresh if allowed. |
| 4 | `stage_already_claimed` / `stage_claim_stale` | a live or expired claim occupies the stage. Do not fight it: an expired one is `recover`ed by an owner/editor, otherwise pick another eligible stage. |
| 4 | `stage_pending_review` | the stage awaits approval; nothing more to do from the worker side, escalate to the approver. |
| 4 | idempotency conflict (`stored_operation` in `details`) | same key, different command or bytes. Use a fresh key for new intent. |
| 5 | `task_closed` | the task is completed/failed/cancelled; open a new task. |
| 5 | `dependencies_unmet` / `required_stages_incomplete` | a predecessor is not accepted, or required stages are outstanding. Wait or fix the graph as owner/editor. |
| 5 | `claim_stale` | your lease expired before `renew`/`submit`; the attempt cannot be submitted — re-claim (or `recover` as owner/editor). |
| 5 | `actor_not_owner` / `actor_not_owner_or_editor` / `actor_not_approver` / `actor_not_assignee` / `actor_not_claim_holder` / `actor_not_holder_or_editor` | you are not the recorded actor for this verb. Do not spoof `--actor`; hand off (`stage transfer`) or ask the right actor. |
| 6 | `missing` | a read against a database that does not exist yet. Register first, or accept that nothing is recorded. |
| 6 | `migration_required` / `schema_too_new` | the state file belongs to another binary version. Do not delete it; use the matching `olor` build. |
| 8 | `internal` | a bug. Report the command, the JSON and the exit code; do not loop. |

## 4. Idempotency and attribution

- **Every write** takes `--idempotency-key <KEY>` and `--actor <NAME>`; pass
  `--harness <NAME>` and `--session <ID>` when you know them — but only on verbs
  whose `--help` lists them (execution and record writes do; graph and role
  edits such as `stage add`, `stage edit`, `stage depends *`, `task editors set`
  do not, and reject them as `usage`).
- The key is bound to the exact command **and request bytes**. Retrying a
  crashed call with the same key replays the stored result instead of applying
  twice; changing any flag under the same key is a `conflict` (4), not a fix.
- Format that survives crashes and still collides on new intent:

  `<work-or-task>/<stage>/<verb>/<attempt-or-generation>` — e.g.
  `work-7f3a/task-2c1/stage-build/submit/attempt-1`, then
  `stage-build/renew/2` after a renewal. Deterministic per intended action for
  crash retries; **fresh key for a genuinely new action**.
- `--actor` is the authority key: it decides owner, editor, assignee, claim
  holder and approver checks. Never pass an actor you are not.
- Read verbs (`status`, `* show`, `* list`, `inspect`) take neither key nor
  actor and never write.

## 5. Exact flags

`references/commands.md` — envelope, exit codes, all 43 leaf subcommands with
required/optional flags, and which expected-version flag each write wants.
