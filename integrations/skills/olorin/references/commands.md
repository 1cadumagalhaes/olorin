# `olor` CLI reference — all 65 leaf subcommands

Verified against `olor 0.4.0`. If this file and `olor <cmd> --help` disagree,
the binary is right and this file is a bug.

## Reading this file

- Bare flag = **required**. `[flag]` = optional. `<X>` = value placeholder.
- Positional ids (the one after the verb) are mandatory and come last:
  `olor task show <TASK>`.
- `W` marks a **write** verb. Every write also requires, exactly once:
  `--idempotency-key <KEY>` plus the attribution trio `--actor <NAME>`,
  `--session <ID>`, and `--harness <ID>`. Those four are not repeated below.
- `--actor`, `--session`, and `--harness` fall back to `OLOR_ACTOR`,
  `OLOR_SESSION`, and `OLOR_HARNESS`; explicit flags take precedence, and any
  missing or blank value is refused with `usage` (exit 2) before opening storage.
- `--db-path <PATH>` is global: it may appear before or after the subcommand.
- Read verbs (`status`, `gate`, `inspect`, `list`, `show`) take no key and never
  write. `gate --actor` is the one exception: there the actor is a filter for the
  decision, not an attributed write.

## Envelope

Success:

```json
{"schema_version":1,"ok":true,"command":"stage.submit","result":{…}}
```

Failure:

```json
{"schema_version":1,"ok":false,"command":"stage.submit",
 "error":{"code":"conflict","message":"…","details":{…},"next_actions":[…]}}
```

- The payload key is **`result`**, never `data`. One JSON document per
  invocation on stdout; `stderr` is always empty.
- `command` is the dotted id (`task.create`, `repo.register`, `stage.depends.add`)
  and is `null` when the request failed argument parsing.
- `error.details` carries `reason` for domain refusals, `idempotency_key` +
  `stored_operation` + `requested_operation` for key conflicts, and
  `field` / `found_version` / `required_version` where applicable.
- `error.next_actions` is an array of objects, each `{"code": …, "hint": …}` — read `hint` before retrying.

## Exit codes

| code | exit |
|---|---|
| success (`ok: true`) | 0 |
| `usage` | 2 |
| `not_found` | 3 |
| `conflict`, `ambiguous` | 4 |
| `invalid_transition` | 5 |
| `storage`, `migration_required`, `schema_too_new`, `invalid_persisted_data` | 6 |
| `not_implemented` | 7 |
| `internal` | 8 |
| success with `can_stop: false` (`olor gate` only) | 10 |

`status` and `repo inspect` report `context.state = "unavailable"` with reason
`storage_not_initialized` or `not_a_git_repository` as a **success** (exit 0),
not an error.

## Version flags

Each optimistic write needs the version of the entity it edits.

| flag | verbs |
|---|---|
| `--expected-version` | `task editors set`, `task approver set`, `task defer`, `task resume`, `task complete`, `task fail`, `task cancel`, `finding update` |
| `--expected-task-version` | `stage add`, `stage graph apply`, `stage depends add`, `stage depends remove`, `stage remove`, `stage supersede` |
| `--expected-stage-version` | `stage edit`, `stage approver set`, `stage assign`, `stage defer`, `stage resume`, `stage remove`, `stage supersede` |

`stage remove` and `stage supersede` take **both** task and stage versions.
Adding/removing a dependency or a stage bumps the **task** version; `stage edit`
and role changes bump the **stage** version. A stale value is `conflict`/4 with
`details.reason = "stale_version"` and `details.current_version`.

Enumerated values: `--outcome succeeded|failed|blocked`;
`--disposition open|resolved|dismissed|deferred`.

---

## status (1)

```text
olor status [--path <PATH>] [--work <WORK_ID>] [--owner <ACTOR>]  # read-only, never creates storage
```

`result`: `git` (physical context), `context` (`state`: `unavailable` |
`unregistered` | `registered` | `needs_selection`), `storage` (`state`:
`not_initialized` | … , `db_path`), `workflow` (`implemented`, `summary`).
`summary` is `null` unless storage is current and the path resolved to a
registered repository; otherwise it carries `repository_id`,
`bound_work_item_id`, `active_tasks`, `active_tasks_total`,
`active_tasks_has_more`, `stage_counts` (`eligible`,
`externally_blocked`, `deferred`, `accepted`, `claimed`, `stale`, `submitted`,
`blocked_by_dependencies`, `externally_blocked_unclassified`) and `unresolved_findings`. Each `active_tasks` entry
carries `task_id`, `work_item_id`, `title`, `owner`, `default_approver`,
`deferred`, `required_accepted`, `required_total`, `eligible_stage_ids`,
`claimed_stage_ids`, `stale_stage_ids`, `submitted_stage_ids`,
`externally_blocked_stage_ids`, `deferred_stage_ids`, and `stages` (active
stages with `stage_id`, `title`, `required`, `state`, `assignee`,
`effective_approver`, `blocker_reason`, `blocker_class`, `unblock_action`,
`deferral`, `holder`, `claim_age_ms`, `claim_expires_at_ms`). Blocker fields are
null outside `externally_blocked` and for legacy v5 attempts; claim fields are
populated when an open claim exists (`active` or `stale`) and null otherwise.
`--work` restricts to one
work item; `--owner` restricts `active_tasks` (and `stage_counts`) to tasks
owned by that actor.

## gate (1)

```text
olor gate [--path <PATH>] [--explain] [--actor <NAME>]                          # read-only decision, exit 10 while work remains
```

`result.gate`: `can_stop`, `runnable`, `blocked`, `reason`, and (non-null only
with `--explain`) `explanation`. Every open stage on an open task (both `required` and
`optional`) is evaluated until `accepted`, `superseded`, or `task_closed`. Both
stage lists carry `stage_id`, `task_id`, `title`, `required`, `state`,
`assignee`, `holder`, `claim_age_ms`. `runnable` is `eligible`, `submitted`
awaiting review, or `stale`; `blocked` is every other open stage (`deferred`,
`externally_blocked`, `blocked_by_dependencies`, a live `claimed`). `--actor`
also reads `OLOR_ACTOR`: a live `claimed` stage held by that actor holds the
gate (`can_stop: false`, exit 10), while a live claim held by a peer is
reported under `blocked` and allows stop (`can_stop: true`, exit 0); when
`--actor` / `OLOR_ACTOR` is unset, every live claim is reported under `blocked`
and none holds the gate. `can_stop` is true when there are no `runnable`
stages, no unclassed `deferred`/`externally_blocked` stages (lacking
`until_ms` or `unblock_action`), and no live claim held by `--actor` (`OLOR_ACTOR`).
Exit **10** when `can_stop` is false, exit 0 when it is true: 10 is a decision
inside the success envelope, never an `error.code`. A missing state file, a
non-Git path, and an unregistered repository all answer `can_stop: true`, exit
0; the gate never creates or migrates storage.

## migrate (1)

```text
olor migrate [--path <PATH>]                                                   # infrastructure write (no key/actor)
```

Upgrades an existing state database to the current schema (`to: 6`) inside one
atomic transaction without modifying ledger rows. Because schema migration is an
explicit infrastructure write rather than a ledger mutation, it takes neither
`--idempotency-key` nor attribution (`--actor`, `--session`, `--harness`). When
the database does not exist yet, it exits `0` with
`{"applied":false,"from":null,"to":6,"reason":"storage_not_initialized"}`
without creating a file; when already current, it returns `applied: false`,
`from: 6`, `to: 6`, `reason: null`.

## repo (4)

```text
olor repo register [--path <PATH>]                                             W
olor repo list                                                                 # read
olor repo show <REPOSITORY>                                                    # read
olor repo inspect [--path <PATH>]                                              # read
```

- `register` creates and migrates the database, registers the repository of the
  path and the current worktree. It is the first write in any repository.
  Non-Git path → `usage`/2 with `details.path`.
- `list` returns registered repositories with their worktrees.
- `show` returns one repository; `inspect` returns Git facts + registry
  resolution without writing.

## worktree (3)

```text
olor worktree inspect [--path <PATH>]                                          # read, never opens the DB
olor worktree bind <WORKTREE> --work <WORK_ITEM_ID>                            W
olor worktree unbind <WORKTREE>                                                W
```

Binding is the only way a worktree joins a work item; it is per worktree, so a
linked worktree and its main checkout can report different
`bound_work_item_id` values sharing one `repository_id`. Rebinding a worktree
that already serves another item → `conflict`/4 `worktree_already_bound`.
Unbinding an unbound worktree → `not_found`/3 `worktree_not_bound`.

## work (3)

```text
olor work create --title <TITLE> [--description <TEXT>] [--repository <REPOSITORY_ID>]…  W
olor work list [--repository <REPOSITORY_ID> | --all-repositories] [--path <PATH>] [--limit <N>] [--cursor <CURSOR>]  # read
olor work show <WORK_ITEM>                                                         # read
```

List pagination and scoping: `--limit` defaults to 50 and must be in `1..=200`.
Paginated `work list`, `task list`, `finding list`, and `evidence list` return
`next_cursor`, `has_more`, and `limit`. `work list`, `task list`, and
`finding list` also return `scope` (`"repository"` | `"global"`) and
`repository_id` (`null` when global): `--repository` wins, else
`--all-repositories` forces global, else `--path` (default `.`) resolves read-only
to a registered repository or falls back to `global` (`--all-repositories` with
`--repository` is `usage`/2). Cursors are opaque and bound to both list family
and resolved scope; pass them only to the list family and scope that returned them.

`--repository` is repeatable and order-irrelevant; it associates already
registered repositories with the work item. Both `work list` (per entry) and
`work show` return `work_item`, `repositories`, `bound_worktree_ids`, and
`tasks` (`TaskSummary` entries: `task`, `status`, `deferral`, `required_accepted`,
`required_total`, `stage_counts`). The nested `tasks` array contains only the
first `MAX_PAGE_LIMIT` (200) tasks for each work item, ordered by
`(created_at_ms, id)`; `tasks_total` is the exact SQL-counted total and
`tasks_has_more` is true iff more tasks exist than were returned. This nested
page has no cursor, so callers always receive its first page. These total fields
are present on both `work list` entries and `work show`.

## task (10)

```text
olor task create --work <WORK_ITEM_ID> --title <TITLE> [--description <TEXT>]
                 [--simple] [--claim] [--lease-ms <MS>] [--approver <ACTOR>]
                 [--graph-file <PATH> | --graph-json <JSON>]                   W
olor task list [--work <WORK_ID>] [--repository <REPO_ID> | --all-repositories]
               [--path <PATH>] [--status <all|open|completed|failed|cancelled>]
               [--owner <ACTOR>] [--deferred-only] [--limit <N>] [--cursor <CURSOR>] # read
olor task defer <TASK> --reason <TEXT> (--snooze-ms <MS> | --until <RFC3339>)
                --expected-version <N>                                         W
olor task resume <TASK> --expected-version <N>                                 W
olor task show <TASK>                                                          # read
olor task editors set <TASK> --expected-version <N> [--add <ACTOR>]… [--remove <ACTOR>]…   W
olor task approver set <TASK> --expected-version <N> (--approver <ACTOR> | --clear-approver)  W
olor task complete <TASK> --expected-version <N> [--reason <TEXT>]             W
olor task fail <TASK> --expected-version <N> --reason <TEXT>                   W
olor task cancel <TASK> --expected-version <N> --reason <TEXT>                 W
```

- `--actor` of `task create` becomes the owner, and with `--claim` the first
  claim holder. `--claim` requires `--simple` (and cannot be combined with
  `--approver`); `--lease-ms` requires `--claim` and defaults to a 900000 ms
  (15 min) lease. `--approver` sets `default_approver`.
- `--graph-file <PATH>` (`-` for stdin) or `--graph-json <JSON>` atomically
  creates the task and its initial stage graph (same JSON schema as `stage graph
  apply`); mutually exclusive with each other and with `--simple`, `--claim`,
  and `--lease-ms`.
- `result` of `create`: `task`, `stages` (one when `--simple`, or created nodes
  when `--graph-*`), `dependencies`, `key_to_stage_id`, `initial_claim` =
  `{claim, attempt}` when `--claim`. Keep `initial_claim.claim.id` and
  `.generation`.
- `task list` defaults to `--status all` and returns `tasks` (`TaskSummary`
  entries ordered by `created_at_ms` then id); `--deferred-only` keeps tasks
  that have an active task deferral or at least one deferred stage.
- `task defer` / `task resume` require owner or editor authority. `task defer`
  requires exactly one of `--until` (RFC3339 timestamp, `> now`, else
  `defer_until_in_past`, 5) or `--snooze-ms` (positive milliseconds, capped at
  365 days), and refuses while any stage on the task has an open claim
  (`task_has_open_claims`, 5). Repeating an identical active deferral or resuming
  without an active deferral returns `applied: false`.
- `show` returns `task`, `deferral`, `stages`, `dependencies`, `status`,
  `eligible_stage_ids`, `stage_states` (`latest_attempt` includes
  `evidence_count`, `evidence_waived`, and `blocker` with `class`,
  `unblock_action`, `recorded_at_ms`, `recorded_by`; stages also surface
  `deferral` and `blocker_reason`).
  **Only ids in `eligible_stage_ids` may be claimed** (unless resuming a blocked
  or stage-deferred stage via `stage claim --resume-blocked|--resume-deferred`).
- `editors set` and `approver set` are owner-only; `complete`/`fail`/`cancel`
  are owner-only. `fail`/`cancel` require `--reason`; `complete` may omit it.
  `--approver` and `--clear-approver` are mutually exclusive, and one of them is
  required. An unchanged editor set or approver returns `applied: false`.

## stage (20)

Definition and graph — owner or editor (except `stage defer --claim-id --generation`, also claim holder):

```text
olor stage add --task <TASK_ID> --title <TITLE> (--required | --optional)
               --expected-task-version <N> [--description <TEXT>]                W
olor stage graph apply --task <TASK> --expected-task-version <EXPECTED_TASK_VERSION>
                       (--file <FILE> | --json <JSON>)                           W
olor stage defer <STAGE> --reason <REASON> (--snooze-ms <SNOOZE_MS> | --until <UNTIL>)
                 --expected-stage-version <EXPECTED_STAGE_VERSION>
                 [--claim-id <CLAIM_ID> --generation <GENERATION>]               W
olor stage resume <STAGE> --expected-stage-version <EXPECTED_STAGE_VERSION>      W
olor stage show <STAGE>                                                          # read
olor stage edit <STAGE> --expected-stage-version <N> [--title <TITLE>]
                [--description <TEXT> | --clear-description] [--required | --optional]   W
olor stage approver set <STAGE> --expected-stage-version <N>
                        (--approver <ACTOR> | --clear-approver)                  W
olor stage depends add <STAGE> --on <PREDECESSOR_STAGE_ID> --expected-task-version <N>    W
olor stage depends remove <STAGE> --on <PREDECESSOR_STAGE_ID> --expected-task-version <N> W
olor stage remove <STAGE> --expected-task-version <N> --expected-stage-version <N>        W
olor stage assign <STAGE> --expected-stage-version <N>
                  (--assignee <ACTOR> | --clear-assignee)                        W
olor stage supersede <STAGE> --title <TITLE> (--required | --optional)
                     --expected-task-version <N> --expected-stage-version <N>
                     [--description <TEXT>]                                      W
```

Execution — claim holder:

```text
olor stage claim <STAGE> [--lease-ms <MS>] [--resume-blocked] [--resume-deferred]  W
olor stage renew <STAGE> --claim-id <CLAIM_ID> --generation <G> [--lease-ms <MS>]  W
olor stage release <STAGE> --claim-id <CLAIM_ID> --generation <G> [--reason <TEXT>]  W
olor stage recover <STAGE> --claim-id <CLAIM_ID> --generation <G> [--reason <TEXT>]  W
olor stage transfer <STAGE> --claim-id <CLAIM_ID> --generation <G> --to <ACTOR>
                    [--lease-ms <MS>] [--reason <TEXT>]                          W
olor stage submit <STAGE> --claim-id <CLAIM_ID> --generation <G>
                  --outcome <succeeded|failed|blocked> [--reason <TEXT>]
                  [--no-evidence] [--blocker-class <external|deprioritized|failed>]
                  [--unblock-action <TEXT>] [--self-accept] [--complete-task]  W
```

Review — effective approver:

```text
olor stage accept <STAGE> --attempt <ATTEMPT_ID> [--reason <TEXT>]               W
olor stage reject <STAGE> --attempt <ATTEMPT_ID> --reason <TEXT>                 W
```

- `--required` / `--optional` are mutually exclusive and one is always mandatory
  on `add` and `supersede`; on `edit` either may be omitted (unchanged).
- `stage graph apply` (and `task create --graph-file|--graph-json`) accepts JSON
  matching:
  ```json
  {
    "stages": [
      {
        "key": "build",
        "title": "Build",
        "description": "optional",
        "required": true,
        "assignee": "optional",
        "approver": "optional",
        "depends_on": ["<key-or-stage-id>"]
      }
    ],
    "dependencies": [
      {"stage": "<key-or-stage-id>", "depends_on": "<key-or-stage-id>"}
    ]
  }
  ```
  Pass `--file -` (or `--graph-file -`) to read from stdin. `dependencies` and
  `depends_on` are optional; `key` must be unique, non-empty, ≤100 bytes,
  trimmed, without control characters, and must not start with `stage_`. Unknown
  fields anywhere in the spec are refused with `usage` (exit 2) — a misspelt
  `edges`/`depend_on` never yields a silently edge-free graph. Returns
  `task_version`, `key_to_stage_id`, `stages`, `dependencies`, `applied`.
- `stage defer`: exactly one of `--until` (RFC3339 timestamp, must be `> now`, else
  `defer_until_in_past`/5) or `--snooze-ms` (positive milliseconds) is required. `--claim-id` and
  `--generation` must be provided together to atomically release the open claim
  (holder, owner, or editor) and defer the stage; without them, an open claim
  fails with `stage_has_active_attempt`/5. `--until` accepts at most nine
  fractional digits, and `--snooze-ms` is capped at 365 days.
- `stage claim --resume-blocked` allows claiming an `externally_blocked` stage;
  `--resume-deferred` allows claiming a stage with an active stage deferral
  (clearing its `stage_deferrals` row atomically, though it never overrides a
  task deferral).
- `--lease-ms` defaults to 900000 (15 min) on `claim`, `renew` and `transfer`;
  `--lease-ms` on `task create` only applies to `--claim`.
- `renew`/`submit` are holder-only (`actor_not_claim_holder`, 5);
  `release` is holder, owner or editor (`actor_not_holder_or_editor`, 5);
  `recover`/`transfer` are owner or editor; `claim` is the assignee when one is
  set, anyone when unassigned (`actor_not_assignee`, 5; `actor_not_owner_or_editor`, 5).
- `--reason` is mandatory for `--outcome failed|blocked`, `--outcome succeeded --no-evidence`, `stage defer`, `task defer`, and `stage reject`. `--outcome succeeded` requires at least one evidence row on the attempt (`evidence_required`, 5) unless `--no-evidence --reason <TEXT>` records a waiver in `attempt_evidence_waivers` (`--no-evidence` is invalid outside `succeeded`). `blocked` also requires `--blocker-class external` and a distinct `--unblock-action` (recorded in `attempt_blockers` with `recorded_at_ms`); `deprioritized` must use `stage defer`, while `failed` must use `--outcome failed`.
- Fencing: every post-claim verb takes the `(claim_id, generation)` pair from
  the claim response. A superseded pair → `conflict`/4 `claim_fenced`.
- `stage show` returns `stage`, `dependencies`, `effective_approver`,
  `task_status`, `state`, `eligible`, `assignee`, `superseded_by`,
  `open_claim`, `attempts` (each with `evidence_count`, `evidence_waived`, and
  `blocker` carrying `class`, `unblock_action`, `recorded_at_ms`,
  `recorded_by`), `deferral`, `blocker_reason`.

## finding (4)

```text
olor finding add --repository <REPO_ID> --title <TITLE> [--description <TEXT>]
                 [--work <WORK_ID>] [--task <TASK_ID>] [--stage <STAGE_ID>]
                 [--attempt <ATTEMPT_ID>]                                        W
olor finding update <FINDING> --expected-version <N> [--title <TITLE>]
                    [--description <TEXT> | --clear-description]
                    [--disposition <DISPOSITION>] [--reason <TEXT> | --clear-reason]  W
olor finding list [--repository <REPO_ID> | --all-repositories] [--path <PATH>]
                  [--disposition <DISPOSITION> | --unresolved-only]
                  [--work <WORK>] [--task <TASK>] [--stage <STAGE>]
                  [--limit <N>] [--cursor <CURSOR>]                               # read
olor finding show <FINDING>                                                      # read
```

Findings are repository-scoped, durable and block nothing; they are never
inferred. Only `open` counts as unresolved (`status.unresolved_findings`).

- `--disposition dismissed|deferred` requires `--reason` (otherwise `usage`/2,
  `details.field = "reason"`); `--disposition open` forbids `--reason`.
- Omitting `--disposition` keeps the stored disposition and reason.
- Origin flags (`--work`/`--task`/`--stage`/`--attempt`) must form a valid
  hierarchy, or `usage`/2 `origin_mismatch`.

## evidence (2)

```text
olor evidence add (--attempt <ATTEMPT_ID> | --finding <FINDING_ID>)
                  (--kind <KIND> [--ref <TEXT>] [--inline <TEXT>]
                   [--artifact <URI>] [--sha256 <HEX>] [--media-type <TEXT>]
                   [--description <TEXT>] [--source <TEXT>]
                   | --batch-file <PATH> | --batch-json <JSON>)                  W
olor evidence list (--attempt <ATTEMPT_ID> | --finding <FINDING_ID>)
                   [--limit <N>] [--cursor <CURSOR>]                              # read
```

Exactly one target (`--attempt` or `--finding`). In single-item mode, `--kind`
is a free token (`log`, `snippet`, `screenshot`, …). Tier kinds (`frame`,
`measurement`, `artifact`) require both `--artifact <URI>` and `--sha256 <HEX>`
(64 hex chars, stored lowercase; `--media-type <TEXT>` is optional), and
`--artifact` derives `reference` when `--ref` is omitted; other kinds reject
`--artifact`/`--sha256`/`--media-type` (`usage`, 2) and require at least one of
`--ref` / `--inline`. In batch mode, pass `--batch-file <PATH>` (`-` for stdin)
or `--batch-json <JSON>` with a non-empty JSON array of objects
`{"kind": "...", "ref"?: "...", "inline"?: "...", "artifact"?: "...", "sha256"?: "...", "media_type"?: "...", "description"?: "...", "source"?: "..."}`
(each item follows the same tier-kind pairing and requires `kind` plus at least
one of `ref`, `inline`, or `artifact`); returns `{"evidence": [...], "next_actions"?: [...]}`.
Single-item mode returns `{"evidence": {...}, "next_actions"?: [...]}`.
Append-only: no update, no delete, no version. Attempt evidence added after task
closure is accepted and marked `late: true` (reported on both `add` and `list`),
and both single-item and batch `evidence add` emit a `next_actions` entry
(`code: "finding-add"`) when any record is `late` to record post-closure defects
with `olor finding add`. `task show` and `stage show` also report
`evidence_count` and `evidence_waived` on each returned attempt.

## ref (2)

```text
olor ref add (--work <WORK_ID> | --task <TASK_ID> | --stage <STAGE_ID>
              | --attempt <ATTEMPT_ID> | --finding <FINDING_ID>)
             --system <SYSTEM> [--external-id <ID>] [--url <URL>] [--title <TITLE>]   W
olor ref list (--work <WORK_ID> | --task <TASK_ID> | --stage <STAGE_ID>
               | --attempt <ATTEMPT_ID> | --finding <FINDING_ID>)                 # read
```

Exactly one target. `--system` is a free token (`github`, `jira`, …). At least
one of `--external-id` / `--url`. Append-only: no update, no delete, no version.

---

## verify (10)

Declared verifiers live under `[verifiers.<key>]` in `.olorin/config.toml`.
`verify run` is the **only** verb that executes a verifier; it does so with the
caller's privileges and is an observer/stamper, not a sandbox.

```text
olor verify run <VERIFIER> [--path <DIR>] [--repository <REPO_ID>]
               [--stage <STAGE_ID> --claim-id <CLAIM_ID> --generation <N>]
               [--no-reuse]                                                     W
olor verify import <VERIFIER> --format sarif|cargo-json|go-test-json|junit|exit|custom-json
               [--report <PATH>] [--exit-code <N>] [--formal-meta <PATH>]
               [--path <DIR>] [--repository <REPO_ID>]
               [--stage <STAGE_ID> --claim-id <CLAIM_ID> --generation <N>
                --attempt <ATTEMPT_ID>]                                         W
olor verify assert <VERIFIER> --outcome passed|failed|execution-error|timeout|unsupported|skipped
               --reason <TEXT> [--class command|trace-match|bounded-check|exhaustive-model|inductive-proof]
               [--exploration-complete] [--formal-json <JSON> | --formal-file <PATH>]
               [--path <DIR>] [--repository <REPO_ID>]
               [--stage <STAGE_ID> --claim-id <CLAIM_ID> --generation <N>
                --attempt <ATTEMPT_ID>]                                         W
olor verify list [--path <DIR>] [--repository <REPO_ID>] [--verifier <KEY>]
               [--stage <STAGE_ID>] [--attempt <ATTEMPT_ID>]
               [--limit <N>] [--cursor <CURSOR>]                                # read
olor verify show <VRUN_ID> [--path <DIR>] [--repository <REPO_ID>]              # read
olor verify baseline set <VERIFIER> --run <VRUN_ID> --reason <TEXT>
               [--path <DIR>] [--repository <REPO_ID>]                          W
olor verify baseline show <VERIFIER> [--revision <N>]
               [--path <DIR>] [--repository <REPO_ID>]                          # read
olor verify waiver add <VERIFIER> --task <TASK_ID> --scope <KEY> --reason <TEXT>
               [--stage <STAGE_ID>] [--identity <IDENTITY>]
               [--expires-at <RFC3339> | --permanent]
               [--path <DIR>] [--repository <REPO_ID>]                          W
olor verify waiver revoke <WAIVER_ID> --reason <TEXT>
               [--path <DIR>] [--repository <REPO_ID>]                          W
olor verify waiver list [--verifier <KEY>] [--stage <STAGE_ID>] [--include-revoked]
               [--limit <N>] [--cursor <CURSOR>]
               [--path <DIR>] [--repository <REPO_ID>]                          # read
```

- `verify run` returns `.result.verification_run` with derived `replayed`,
  `reused` and `orphaned`, plus `outcome`, `eligibility`, fingerprints, counts,
  artifact pointers and the fence binding. Recorded `failed`, `timeout` and
  `unsupported` runs are successful decisions (`ok:true`, exit 0); a
  pre-spawn config/fence failure is `usage`/2 or `invalid_transition`/5.
  `--no-reuse` disables the `unchanged_inputs` reuse lookup.
- Freshness: `pre_post_hash` runs are `valid` only with equal pre/post
  fingerprints, a complete report and a live fence; a changed tree is `stale`,
  a changed/expired/transferred claim is `stale_fence`. Imports are
  `point_in_time_import`. A `running` row with a provably absent recorded pid is
  reported `orphaned`, never mutated or cleaned up. A same-key retry reports the
  existing run and never spawns a second one; after `stale`/`stale_fence`/
  `orphaned`, use a new key for a new observation.
- Runner guardrails: argv-only (shell forms need `allow_shell = true`),
  `env_clear()` plus `env_allowlist`, canonicalized executable, `--path` must be
  a worktree, wall clock capped at 1 h, and stdout/stderr capped by
  `max_output_bytes` (a cap hit is `execution_error`, never `passed`).
  Artifacts are content-addressed under the resolved artifact root and returned
  as `{uri,sha256,bytes}` pointers; no raw payload is emitted.
- `verify import` / `verify assert` are writes even when the recorded outcome is
  malformed, failed or timeout: they persist the observation and exit 0.
  `baseline set` accepts only a finished, complete, `passed`, `valid` run with
  verified artifacts; `waiver add` requires an `[[waivers.allowed]]` rule, and
  `--permanent` requires `allow_permanent = true`.

## Idempotency in one paragraph

Every write stores the key with the exact request bytes and the command name.
Same key + same request replays the stored result (exit 0, nothing applied
twice); same key + different bytes or a different command is `conflict`/4 with
`details.idempotency_key`, `details.stored_operation`,
`details.requested_operation` and a `new-key` next action. Keys are opaque
caller text, never entity ids.
