# `olor` CLI reference — all 43 leaf subcommands

Verified against `olor 0.1.0`. If this file and `olor <cmd> --help` disagree,
the binary is right and this file is a bug.

## Reading this file

- Bare flag = **required**. `[flag]` = optional. `<X>` = value placeholder.
- Positional ids (the one after the verb) are mandatory and come last:
  `olor task show <TASK>`.
- `W` marks a **write** verb. Every write also requires, exactly once:
  `--idempotency-key <KEY> --actor <NAME>`. Those two are not repeated below.
- The advisory `--session <ID>` / `--harness <ID>` pair is accepted only where
  the command's help lists it: `repo register`, `worktree bind|unbind`,
  `work create`, `task create|complete|fail|cancel`, `stage
  assign|supersede|claim|renew|release|recover|transfer|submit|accept|reject`,
  `finding add|update`, `evidence add`, `ref add`. The graph and role edits
  `task editors set`, `task approver set`, `stage add|edit|remove`,
  `stage approver set`, `stage depends add|remove` reject them.
- `--db-path <PATH>` is global: it may appear before or after the subcommand.
- Read verbs (`status`, `inspect`, `list`, `show`) take no key, no actor, and
  never write.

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
- `error.next_actions` is an array of imperative strings — read it before retrying.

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

`status` and `repo inspect` report `context.state = "unavailable"` with reason
`storage_not_initialized` or `not_a_git_repository` as a **success** (exit 0),
not an error.

## Version flags

Each optimistic write needs the version of the entity it edits.

| flag | verbs |
|---|---|
| `--expected-version` | `task editors set`, `task approver set`, `task complete`, `task fail`, `task cancel`, `finding update` |
| `--expected-task-version` | `stage add`, `stage depends add`, `stage depends remove`, `stage remove`, `stage supersede` |
| `--expected-stage-version` | `stage edit`, `stage approver set`, `stage assign`, `stage remove`, `stage supersede` |

`stage remove` and `stage supersede` take **both** task and stage versions.
Adding/removing a dependency or a stage bumps the **task** version; `stage edit`
and role changes bump the **stage** version. A stale value is `conflict`/4 with
`details.reason = "stale_version"` and `details.current_version`.

Enumerated values: `--outcome succeeded|failed|blocked`;
`--disposition open|resolved|dismissed|deferred`.

---

## status (1)

```text
olor status [--path <PATH>]                       # read-only, never creates storage
```

`result`: `git` (physical context), `context` (`state`: `unavailable` |
`unregistered` | `registered` | `needs_selection`), `storage` (`state`:
`not_initialized` | … , `db_path`), `workflow` (`implemented`, `summary`).
`summary` is `null` unless storage is current and the path resolved to a
registered repository; otherwise it carries `repository_id`,
`bound_work_item_id`, `active_tasks`, `stage_counts` (`eligible`, `claimed`,
`stale`, `submitted`, `blocked_by_dependencies`) and `unresolved_findings`.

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
olor work create --title <TITLE> [--description <TEXT>] [--repository <REPO_ID>]…  W
olor work list [--repository <REPO_ID>]                                            # read
olor work show <WORK_ITEM>                                                         # read
```

`--repository` is repeatable and order-irrelevant; it associates already
registered repositories with the work item.

## task (7)

```text
olor task create --work <WORK_ITEM_ID> --title <TITLE> [--description <TEXT>]
                 [--simple] [--claim] [--lease-ms <MS>]                        W
olor task show <TASK>                                                          # read
olor task editors set <TASK> --expected-version <N> [--add <ACTOR>]… [--remove <ACTOR>]…   W
olor task approver set <TASK> --expected-version <N> (--approver <ACTOR> | --clear-approver)  W
olor task complete <TASK> --expected-version <N> [--reason <TEXT>]             W
olor task fail <TASK> --expected-version <N> --reason <TEXT>                   W
olor task cancel <TASK> --expected-version <N> --reason <TEXT>                 W
```

- There is **no** `task list` and no `task update`. Enumerate tasks through
  `olor status` (`workflow.summary.active_tasks`) or `olor work show`.
- `--actor` of `task create` becomes the owner, and with `--claim` the first
  claim holder. `--claim` requires `--simple`; `--lease-ms` requires `--claim`
  and defaults to a 900000 ms (15 min) lease.
- `result` of `create`: `task`, `stages` (one when `--simple`),
  `initial_claim` = `{claim, attempt}` when `--claim`. Keep
  `initial_claim.claim.id` and `.generation`.
- `show` returns `task`, `stages`, `dependencies`, `status`,
  `eligible_stage_ids`, `stage_states`. **Only ids in `eligible_stage_ids` may
  be claimed.**
- `editors set` and `approver set` are owner-only; `complete`/`fail`/`cancel`
  are owner-only. `fail`/`cancel` require `--reason`; `complete` may omit it.
  `--approver` and `--clear-approver` are mutually exclusive, and one of them is
  required. An unchanged editor set or approver returns `applied: false`.

## stage (17)

Definition and graph — owner or editor:

```text
olor stage add --task <TASK_ID> --title <TITLE> (--required | --optional)
               --expected-task-version <N> [--description <TEXT>]                W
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
olor stage claim <STAGE> [--lease-ms <MS>]                                       W
olor stage renew <STAGE> --claim-id <CLAIM_ID> --generation <G> [--lease-ms <MS>]  W
olor stage release <STAGE> --claim-id <CLAIM_ID> --generation <G> [--reason <TEXT>]  W
olor stage recover <STAGE> --claim-id <CLAIM_ID> --generation <G> [--reason <TEXT>]  W
olor stage transfer <STAGE> --claim-id <CLAIM_ID> --generation <G> --to <ACTOR>
                    [--lease-ms <MS>] [--reason <TEXT>]                          W
olor stage submit <STAGE> --claim-id <CLAIM_ID> --generation <G>
                  --outcome <succeeded|failed|blocked> [--reason <TEXT>]
                  [--self-accept] [--complete-task]                              W
```

Review — effective approver:

```text
olor stage accept <STAGE> --attempt <ATTEMPT_ID> [--reason <TEXT>]               W
olor stage reject <STAGE> --attempt <ATTEMPT_ID> --reason <TEXT>                 W
```

- `--required` / `--optional` are mutually exclusive and one is always mandatory
  on `add` and `supersede`; on `edit` either may be omitted (unchanged).
- `--lease-ms` defaults to 900000 (15 min) on `claim`, `renew` and `transfer`;
  `--lease-ms` on `task create` only applies to `--claim`.
- `renew`/`submit` are holder-only (`actor_not_claim_holder`, 5);
  `release` is holder, owner or editor (`actor_not_holder_or_editor`, 5);
  `recover`/`transfer` are owner or editor; `claim` is the assignee when one is
  set, anyone when unassigned (`actor_not_assignee`, 5; `actor_not_owner_or_editor`, 5).
- `--reason` is mandatory for `--outcome failed|blocked` and for `stage reject`.
- Fencing: every post-claim verb takes the `(claim_id, generation)` pair from
  the claim response. A superseded pair → `conflict`/4 `claim_fenced`.
- `stage show` returns `stage`, `dependencies`, `effective_approver`,
  `task_status`, `state`, `eligible`, `assignee`, `superseded_by`,
  `open_claim`, `attempts`.

## finding (4)

```text
olor finding add --repository <REPO_ID> --title <TITLE> [--description <TEXT>]
                 [--work <WORK_ID>] [--task <TASK_ID>] [--stage <STAGE_ID>]
                 [--attempt <ATTEMPT_ID>]                                        W
olor finding update <FINDING> --expected-version <N> [--title <TITLE>]
                    [--description <TEXT> | --clear-description]
                    [--disposition <DISPOSITION>] [--reason <TEXT> | --clear-reason]  W
olor finding list [--repository <REPO_ID>] [--disposition <DISPOSITION>] [--unresolved-only]  # read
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
olor evidence add (--attempt <ATTEMPT_ID> | --finding <FINDING_ID>) --kind <KIND>
                  [--ref <TEXT>] [--inline <TEXT>] [--description <TEXT>]
                  [--source <TEXT>]                                              W
olor evidence list (--attempt <ATTEMPT_ID> | --finding <FINDING_ID>)              # read
```

Exactly one target. `--kind` is a free token (`log`, `snippet`, `screenshot`, …).
At least one of `--ref` / `--inline` is required. Append-only: no update, no
delete, no version.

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

## Idempotency in one paragraph

Every write stores the key with the exact request bytes and the command name.
Same key + same request replays the stored result (exit 0, nothing applied
twice); same key + different bytes or a different command is `conflict`/4 with
`details.idempotency_key`, `details.stored_operation`,
`details.requested_operation` and a `new-key` next action. Keys are opaque
caller text, never entity ids.
