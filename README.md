# Olorin

Durable, repository-aware execution state for coding agents. Olorin stores facts,
validates operations and reports state; it never runs agents, never chooses the
next step, and never mutates state from a read.

## Status: Phases 1–5 implemented (MVP complete)

The Foundation milestone is implemented on top of the frozen contract in
[`docs/implementation-contract.md`](docs/implementation-contract.md): shared
types, the SQLite registry with schema v1, read-only Git discovery, explicit
repository registration, and read-only status/inspection. Every command emits
one JSON document, and the exit code carries the error class.

Phase 2 adds schema v2 (additive on v1), `work create/list/show`,
`task create [--simple]` / `task show`, owner-only role metadata
(`task editors set`, `task approver set`, `stage approver set`), stage
definitions (`stage add/show/edit/remove`) and the task-local dependency DAG
(`stage depends add/remove`) backed by pure `roles` and `dag` modules.

Phase 3 adds execution correctness on top of the frozen contract in
[`docs/phase-3-contract.md`](docs/phase-3-contract.md): schema v3 (100%
additive on v1/v2, preserving every v1/v2 row and receipt), pure
`src/execution.rs` state machine and eligibility evaluator (no SQL/I/O),
explicit stage assignment (`stage assign`), explicit stage supersession
(`stage supersede`), atomic exclusive claims with explicit leases and
claim/generation fencing (`stage claim/renew/release/recover/transfer`),
immutable attempts with execution-definition snapshots and active-stage edit
freeze, attempt submission (`stage submit`, including atomic `--self-accept`
and `--complete-task`), explicit review (`stage accept/reject`), atomic
simple-task creation-and-claim (`task create --simple --claim`), and
irreversible terminal task closure (`task complete/fail/cancel`) with atomic
invalidation of open claims.

Phase 4 adds durable repository context on top of the frozen contract in
[`docs/phase-4-contract.md`](docs/phase-4-contract.md): schema v4 (100%
additive on v1/v2/v3, preserving every prior row and receipt), repository-scoped
findings (`finding add/update/list/show`) that persist and remain editable
after originating tasks close, lightweight evidence (`evidence add/list`) on
attempts and findings, external references (`ref add/list`) across work items,
tasks, stages, attempts and findings, explicit worktree-to-work-item binding
(`worktree bind/unbind`), and concise read-only repo-aware workflow reporting
in `olor status` (`workflow.implemented = true`, real `summary` when registered
and `summary = null` when storage is uninitialized or the repository is
unregistered/ambiguous).

Phase 5 completes MVP hardening and release readiness: exhaustive idempotency
replay/conflict matrix across all 29 write operations, SQLite trigger-based
transactional fault-injection and `v3 → v4` rollback verification, deterministic
seeded DAG and multi-actor state-machine property tests, real-binary multi-repo
and 8-process contention scenarios, cross-platform default state-path resolution
(`src/paths.rs`), `[profile.release]` + `make release`/`make install` +
multi-OS CI workflow (`.github/workflows/ci.yml`), and developer/operator
documentation ([`docs/state-machine.md`](docs/state-machine.md),
[`docs/cli-examples.md`](docs/cli-examples.md),
[`docs/installation.md`](docs/installation.md)).

All gates (`fmt`, `clippy` with warnings as errors, release build, and the full
test suite covering all 15/15 MVP spec invariants) pass on the Phases 1–5 MVP
baseline (**456 tests, 0 failed, 0 ignored**).

### v0.2 additions (schema v5)

v0.2 extends the store with schema v5 (100% additive on v1–v4, preserving every
prior row and idempotency receipt) and expands the CLI to 50 leaf subcommands:

* **Deferrals and resume:** `task defer` / `task resume` and `stage defer` /
  `stage resume` (with `--snooze-ms` or RFC3339 `--until`, clock-derived expiry
  on read without mutating storage, and atomic claim release via `stage defer
  --claim-id --generation`), plus `stage claim --resume-deferred`.
* **Explicit blocked state:** `stage submit --outcome blocked` transitions the
  stage to `externally_blocked` until resumed with `stage claim
  --resume-blocked`.
* **Atomic stage-graph authoring:** `task create --graph-file | --graph-json`
  (and `--approver`) and `stage graph apply` (supporting `-` for stdin).
* **Bounded, repo-scoped reads:** every list verb (`work`, `task`, `finding`,
  `evidence`) takes `--limit` (default 50, cap 200) and an opaque `--cursor`,
  and returns `next_cursor` / `has_more`. `work list`, `task list`, and
  `finding list` default to the registered repository at `--path` (default `.`),
  falling back to `global` outside a registered repository, and accept
  `--all-repositories` or `--repository <ID>`. Every list response carries
  explicit `scope` (`"repository"` or `"global"`) and `repository_id`, and
  cursors are bound to their scope. `status` keeps complete aggregate counters
  while paging `active_tasks` (`active_tasks_total`, `active_tasks_has_more`),
  and `work list` reports `tasks_total` / `tasks_has_more` instead of silently
  truncating nested tasks.
* **Richer querying and batching:** `task list`, `status --work` / `--owner`
  with enriched `stage_counts` and `active_tasks`, `tasks` summaries in `work
  list` / `work show`, `finding list --work | --task | --stage`, batch `evidence
  add --batch-file | --batch-json`, `evidence_count` on `task show` / `stage
  show`, and uniform `--session` / `--harness` across every write verb.

Licensed under `AGPL-3.0-or-later` (`Cargo.toml` keeps `publish = false`).

## Requirements

* Rust stable 1.100+ (`rust-version = "1.100"` in `Cargo.toml`, edition 2024).
* `git` on `PATH`. SQLite is vendored through `rusqlite`'s `bundled` feature, so
  no system SQLite and no other runtime dependency is required.
* A normal (non-root) user for the permission-sensitive tests: they fail loudly
  instead of passing vacuously when permission bits are not enforced.

## Build and check

```sh
make check      # cargo fmt --check, clippy -D warnings, cargo test
make release    # cargo build --workspace --release
make install    # cargo install --path . --locked, then olor migrate
./target/release/olor --help
./target/release/olor --version
```

## Commands

```text
olor status            [--path PATH] [--work WORK_ID] [--owner ACTOR] [--db-path PATH]
olor migrate           [--path PATH] [--db-path PATH]
                       # upgrade existing DB to current schema (infrastructure write; no key/actor)
olor repo register     --idempotency-key KEY --actor NAME
                       [--path PATH] [--db-path PATH] [--session ID] [--harness ID]
olor repo list         [--db-path PATH]
olor repo show         <REPOSITORY_ID> [--db-path PATH]
olor repo inspect      [--path PATH] [--db-path PATH]
olor worktree inspect  [--path PATH]
olor worktree bind     <WORKTREE_ID> --work WORK_ITEM_ID
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor worktree unbind   <WORKTREE_ID>
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor work create       --idempotency-key KEY --actor NAME --title TITLE
                       [--description TEXT] [--repository REPOSITORY_ID]...
                       [--session ID] [--harness ID] [--db-path PATH]
olor work list         [--repository REPOSITORY_ID | --all-repositories] [--path PATH]
                       [--limit N] [--cursor CURSOR] [--db-path PATH]
olor work show         <WORK_ITEM_ID> [--db-path PATH]
olor task create       --idempotency-key KEY --actor NAME --work WORK_ITEM_ID
                       --title TITLE [--description TEXT]
                       [--simple [--claim [--lease-ms MS]]] [--approver ACTOR]
                       [--graph-file PATH | --graph-json JSON]
                       [--session ID] [--harness ID] [--db-path PATH]
olor task list         [--work WORK_ID] [--repository REPO_ID | --all-repositories] [--path PATH]
                       [--status <all|open|completed|failed|cancelled>]
                       [--owner ACTOR] [--deferred-only]
                       [--limit N] [--cursor CURSOR] [--db-path PATH]
olor task defer        <TASK_ID> --reason TEXT [--snooze-ms MS | --until RFC3339]
                       --expected-version N
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor task resume       <TASK_ID> --expected-version N
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor task show         <TASK_ID> [--db-path PATH]
olor task editors set  <TASK_ID> --expected-version N
                       [--add ACTOR]... [--remove ACTOR]...
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor task approver set <TASK_ID> --expected-version N
                       [--approver ACTOR | --clear-approver]
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor task complete     <TASK_ID> --expected-version N [--reason TEXT]
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor task fail         <TASK_ID> --expected-version N --reason TEXT
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor task cancel       <TASK_ID> --expected-version N --reason TEXT
                       --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                       [--db-path PATH]
olor stage add   --task TASK_ID --title TITLE [--description TEXT]
                 [--required | --optional] --expected-task-version N
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage graph apply --task TASK_ID --expected-task-version N
                 (--file PATH | --json JSON)
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage defer <STAGE_ID> --reason TEXT [--snooze-ms MS | --until RFC3339]
                 --expected-stage-version N [--claim-id CLAIM_ID --generation G]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage resume <STAGE_ID> --expected-stage-version N
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage show  <STAGE_ID> [--db-path PATH]
olor stage edit  <STAGE_ID> --expected-stage-version N
                 [--title TITLE] [--description TEXT | --clear-description]
                 [--required | --optional]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage approver set <STAGE_ID> --expected-stage-version N
                 [--approver ACTOR | --clear-approver]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage assign <STAGE_ID> --expected-stage-version N
                 [--assignee ACTOR | --clear-assignee]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage supersede <STAGE_ID> --title TITLE [--description TEXT]
                 [--required | --optional]
                 --expected-task-version N --expected-stage-version M
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage remove <STAGE_ID> --expected-task-version N
                 --expected-stage-version M
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage depends add    <STAGE_ID> --on PREDECESSOR_STAGE_ID
                 --expected-task-version N
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage depends remove <STAGE_ID> --on PREDECESSOR_STAGE_ID
                 --expected-task-version N
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage claim    <STAGE_ID> [--lease-ms MS] [--resume-blocked] [--resume-deferred]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage renew    <STAGE_ID> --claim-id CLAIM_ID --generation G [--lease-ms MS]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage release  <STAGE_ID> --claim-id CLAIM_ID --generation G [--reason TEXT]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage recover  <STAGE_ID> --claim-id CLAIM_ID --generation G [--reason TEXT]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage transfer <STAGE_ID> --claim-id CLAIM_ID --generation G --to ACTOR
                 [--lease-ms MS] [--reason TEXT]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage submit   <STAGE_ID> --claim-id CLAIM_ID --generation G
                 --outcome <succeeded|failed|blocked> [--reason TEXT]
                 [--self-accept] [--complete-task]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage accept   <STAGE_ID> --attempt ATTEMPT_ID [--reason TEXT]
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor stage reject   <STAGE_ID> --attempt ATTEMPT_ID --reason TEXT
                 --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                 [--db-path PATH]
olor finding add    --repository REPOSITORY_ID --title TITLE [--description TEXT]
                    [--work WORK_ITEM_ID] [--task TASK_ID] [--stage STAGE_ID]
                    [--attempt ATTEMPT_ID]
                    --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                    [--db-path PATH]
olor finding update <FINDING_ID> --expected-version N
                    [--title TITLE] [--description TEXT | --clear-description]
                    [--disposition <open|resolved|dismissed|deferred>]
                    [--reason TEXT | --clear-reason]
                    --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                    [--db-path PATH]
olor finding list   [--repository REPOSITORY_ID | --all-repositories] [--path PATH]
                    [--disposition <open|resolved|dismissed|deferred> | --unresolved-only]
                    [--work WORK_ID] [--task TASK_ID] [--stage STAGE_ID]
                    [--limit N] [--cursor CURSOR] [--db-path PATH]
olor finding show   <FINDING_ID> [--db-path PATH]
olor evidence add   (--attempt ATTEMPT_ID | --finding FINDING_ID)
                    (--kind KIND [--ref TEXT] [--inline TEXT] [--description TEXT] [--source TEXT]
                    | --batch-file PATH | --batch-json JSON)
                    --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                    [--db-path PATH]
olor evidence list  (--attempt ATTEMPT_ID | --finding FINDING_ID)
                    [--limit N] [--cursor CURSOR] [--db-path PATH]
olor ref add        (--work WORK_ITEM_ID | --task TASK_ID | --stage STAGE_ID
                    | --attempt ATTEMPT_ID | --finding FINDING_ID)
                    --system SYSTEM [--external-id ID] [--url URL] [--title TITLE]
                    --idempotency-key KEY --actor NAME [--session ID] [--harness ID]
                    [--db-path PATH]
olor ref list       (--work WORK_ITEM_ID | --task TASK_ID | --stage STAGE_ID
                    | --attempt ATTEMPT_ID | --finding FINDING_ID) [--db-path PATH]
```

Output is exactly one JSON document on stdout, with nothing else on stdout and
an empty stderr. Exit codes: `0` success, `2` usage, `3` not found, `4`
conflict/ambiguous, `5` invalid transition (a valid command refused by ownership
state), `6` storage or schema problem, `7` not implemented, `8` internal.

`--path` defaults to the current directory. `--db-path` is an optional override
for every storage command; without it the state database defaults to
`<state_root>/olorin/olorin.sqlite3` via `src/paths.rs` (`$XDG_STATE_HOME` else
`$HOME/.local/state` on Linux/Unix, `$XDG_STATE_HOME` else
`$HOME/Library/Application Support` on macOS, `%LOCALAPPDATA%` else `%APPDATA%`
on Windows). Empty or relative environment variables are ignored, and if no
absolute root is set the command fails with `usage` instead of guessing. Only
explicit write verbs open storage read-write; registration never binds a
worktree to a work item, and a work item never registers or infers a
repository. `stage add` and `stage supersede` require an explicit `--required`
or `--optional`; omitting both is `usage`, never an implicit default.

## Using it

```sh
# What does Olorin see here, with no state database yet?
$ olor worktree inspect --path ~/src/project
{"schema_version":1,"ok":true,"command":"worktree.inspect","result":{"input_path":"/home/me/src/project","location":{"kind":"worktree","root":"/home/me/src/project","git_dir":"/home/me/src/project/.git","git_common_dir":"/home/me/src/project/.git","linked":false,"branch":"main","head_commit":"0632736911c36b9b273800c0f29690e90b096169"},"remotes":[]}}

# Status is read-only: a missing database is a reported state, not an error.
$ olor status --path ~/src/project --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"status","result":{"git":{…},"context":{"state":"unavailable","reason":"storage_not_initialized"},"storage":{"state":"not_initialized","db_path":"/tmp/state/olorin.sqlite3"},"workflow":{"implemented":true,"summary":null}}}
# exit 0, and /tmp/state/olorin.sqlite3 was not created

# Other read commands refuse a missing database instead of creating it.
$ olor repo list --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":false,"command":"repo.list","error":{"code":"storage","message":"database does not exist; no read command creates it","details":{"db_path":"/tmp/state/olorin.sqlite3","reason":"missing"},"next_actions":[{"code":"write-path","hint":"run `olor repo register --path <PATH>` to create and migrate the database"}]}}
# exit 6

# Explicit write commands create and migrate storage (starting here with `repo register`).
$ olor repo register --idempotency-key setup-1 --actor me --path ~/src/project \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"repo.register","result":{"repository":{"id":"repo_01a1eca4-6d97-723b-9de1-32280a55933d","canonical_git_common_dir":"/home/me/src/project/.git","created_at_ms":1794971561367},"worktrees":[{"id":"wt_01a1eca4-6d97-723b-9de1-3229f7a1720d","repository_id":"repo_01a1eca4-6d97-723b-9de1-32280a55933d","canonical_path":"/home/me/src/project","git_dir":"/home/me/src/project/.git","linked":false,"branch":"main","head_commit":"0632736911c36b9b273800c0f29690e90b096169","registered_at_ms":1794971561367}]}}

# Retrying the same key replays the original result byte for byte, even after
# commits, branch changes or remote edits. Reusing it with a different request
# is a conflict (exit 4).
$ olor repo register --idempotency-key setup-1 --actor me --path ~/src/project \
    --db-path /tmp/state/olorin.sqlite3
# same JSON as above, exit 0

$ olor status --path ~/src/project --db-path /tmp/state/olorin.sqlite3
# context.state = "registered", storage.state = "current" with real counts

# A work item names only repositories that are already registered. Zero is
# valid; order and duplicates carry no meaning.
$ olor work create --idempotency-key w-1 --actor me --title "Ship the work model" \
    --description "phase 2, slice 1" \
    --repository repo_01a1eca4-6d97-723b-9de1-32280a55933d \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"work.create","result":{"work_item":{"id":"work_01a1ecb2-4a55-7c3e-9a10-6b3f8c2d1e47","title":"Ship the work model","description":"phase 2, slice 1","version":1,"created_at_ms":1794971600000},"repositories":[{"id":"repo_01a1eca4-6d97-723b-9de1-32280a55933d","canonical_git_common_dir":"/home/me/src/project/.git","created_at_ms":1794971561367}]}}

# An unregistered repository id fails the whole creation (exit 3); nothing is
# created or bound. The same key with the same request replays byte for byte.
$ olor work list --repository repo_01a1eca4-6d97-723b-9de1-32280a55933d \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"work.list","result":{"scope":"repository","repository_id":"repo_01a1eca4-6d97-723b-9de1-32280a55933d","work_items":[{"work_item":{…},"repositories":[{…}],"bound_worktree_ids":[],"tasks":[],"tasks_total":0,"tasks_has_more":false}],"next_cursor":null,"has_more":false,"limit":50}}

$ olor work show work_01a1ecb2-4a55-7c3e-9a10-6b3f8c2d1e47 \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"work.show","result":{…}}

# A task belongs to one existing work item. The caller becomes the owner; no
# stage, claim or acceptance is created.
$ olor task create --idempotency-key t-1 --actor me \
    --work work_01a1ecb2-4a55-7c3e-9a10-6b3f8c2d1e47 \
    --title "Write the task vertical" --description "phase 2, slice 2" \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"task.create","result":{"task":{"id":"task_01a1ecd4-ebbf-724a-bb0a-589be7584c77","work_item_id":"work_01a1ecb2-4a55-7c3e-9a10-6b3f8c2d1e47","title":"Write the task vertical","description":"phase 2, slice 2","owner":"me","default_approver":null,"editors":[],"version":1,"created_at_ms":1794974739391}}}

# `task show` prints the rows that exist: stages and dependency edges are real
# rows, empty lists mean there are none. One snapshot backs the whole answer.
$ olor task show task_01a1ecd4-ebbf-724a-bb0a-589be7584c77 \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"task.show","result":{"task":{…},"deferral":null,"stages":[],"dependencies":[],"status":{"state":"open"},"eligible_stage_ids":[],"stage_states":[]}}

# `--simple` creates the task and exactly one required stage, derived from the
# task title and description, in one transaction and under one receipt.
$ olor task create --idempotency-key t-2 --actor me \
    --work work_01a1ecb2-4a55-7c3e-9a10-6b3f8c2d1e47 \
    --title "Simple task" --simple --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"task.create","result":{"task":{…,"version":1},"stages":[{"id":"stage_01a1ed10-3f6e-7b1c-9a20-7c4d9e1f0a11","task_id":"task_01a1ed10-1c2f-7d3a-8b90-5e6f7a8b9c01","title":"Simple task","description":null,"required":true,"approver":null,"definition_revision":1,"version":1,"created_at_ms":1794975000000}]}}
# Repeating the command returns the same document; repeating it without
# `--simple` is a conflict (exit 4), because the request bytes differ.

# `--graph-json` (or `--graph-file`) creates stages and dependency edges in one
# atomic transaction and returns `dependencies` plus `key_to_stage_id`.
$ olor task create --idempotency-key t-3 --actor me \
    --work work_01a1ecb2-4a55-7c3e-9a10-6b3f8c2d1e47 \
    --title "Graph task" \
    --graph-json '{"stages":[{"key":"plan","title":"Plan","required":true},{"key":"impl","title":"Impl","required":true,"depends_on":["plan"]}]}' \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"task.create","result":{"task":{…,"version":1},"stages":[{…},{…}],"dependencies":[{"stage_id":"stage_…","depends_on_stage_id":"stage_…","created_at_ms":1794975050000}],"key_to_stage_id":{"impl":"stage_…","plan":"stage_…"}}}

# A stage is a local definition with its own version and definition revision.
# `stage add` is a graph edit: it advances the task version (1 -> 2).
$ olor stage add --task task_01a1ecd4-ebbf-724a-bb0a-589be7584c77 \
    --title "Implement" --required --expected-task-version 1 \
    --idempotency-key s-1 --actor me --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"stage.add","result":{"stage":{"id":"stage_01a1ed20-5a7c-7c2b-9d10-8f2a3b4c5d01","task_id":"task_01a1ecd4-ebbf-724a-bb0a-589be7584c77","title":"Implement","description":null,"required":true,"approver":null,"definition_revision":1,"version":1,"created_at_ms":1794975100000},"task_version":2,"applied":true}}

# `stage edit` and `stage approver set` advance only the stage version; other
# stages and the task version are untouched.
$ olor stage edit stage_01a1ed20-5a7c-7c2b-9d10-8f2a3b4c5d01 \
    --expected-stage-version 1 --title "Implement, renamed" --optional \
    --idempotency-key s-edit-1 --actor me --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"stage.edit","result":{"stage":{…,"required":false,"version":2,"definition_revision":2},"task_version":2,"applied":true}}

$ olor stage approver set stage_01a1ed20-5a7c-7c2b-9d10-8f2a3b4c5d01 \
    --expected-stage-version 2 --approver reviewer \
    --idempotency-key s-approver-1 --actor me --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"stage.approver.set","result":{"stage":{…,"approver":"reviewer","version":3,"definition_revision":2},"task_version":2,"applied":true}}

# `stage show` prints the stage, every edge incident to it (id order) and who is
# the effective approver right now (stage override, then task default, owner).
$ olor stage show stage_01a1ed20-5a7c-7c2b-9d10-8f2a3b4c5d01 \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"stage.show","result":{"stage":{…,"approver":"reviewer"},"dependencies":[],"effective_approver":"reviewer","task_status":{"state":"open"},"state":"eligible","eligible":true,"assignee":null,"superseded_by":null,"open_claim":null,"attempts":[],"deferral":null,"blocker_reason":null}}

# Removing a stage needs both versions and zero incident edges; it never edits
# another stage's dependencies for you.
$ olor stage remove stage_01a1ed20-5a7c-7c2b-9d10-8f2a3b4c5d01 \
    --expected-task-version 2 --expected-stage-version 3 \
    --idempotency-key s-remove-1 --actor me --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"stage.remove","result":{"stage":null,"task_version":3,"applied":true}}

# `stage depends add` records "S2 waits for S1". It is a graph edit: the task
# version advances and both stages must belong to that task.
$ olor stage depends add stage_01a1ecde-edc7-740a-8e39-e16edf539c12 \
    --on stage_01a1ecde-83bd-7782-89fb-09e16945b374 \
    --expected-task-version 3 --idempotency-key d-1 --actor me \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"stage.depends.add","result":{"task":{"id":"task_01a1ecde-83ac-72e6-8e32-453fb6a1137e",…,"version":4},"applied":true}}

# A duplicate is a conflict (exit 4), never a no-op; the reverse edge would
# close a cycle (exit 5) and returns the loop it found. Neither touches the
# graph, the version or the receipt table.
$ olor stage depends add stage_01a1ecde-83bd-7782-89fb-09e16945b374 \
    --on stage_01a1ecde-edc7-740a-8e39-e16edf539c12 \
    --expected-task-version 4 --idempotency-key d-2 --actor me \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":false,"command":"stage.depends.add","error":{"code":"invalid_transition","message":"this dependency edge would close a cycle","details":{"cycle":["stage_01a1ecde-83bd-7782-89fb-09e16945b374","stage_01a1ecde-edc7-740a-8e39-e16edf539c12","stage_01a1ecde-83bd-7782-89fb-09e16945b374"],"reason":"dependency_cycle"},"next_actions":[]}}
# exit 5

# `stage depends remove` deletes one stored edge; an absent edge is not_found.
$ olor stage depends remove stage_01a1ecde-edc7-740a-8e39-e16edf539c12 \
    --on stage_01a1ecde-83bd-7782-89fb-09e16945b374 \
    --expected-task-version 4 --idempotency-key d-3 --actor me \
    --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"stage.depends.remove","result":{"task":{"id":"task_01a1ecde-83ac-72e6-8e32-453fb6a1137e",…,"version":5},"applied":true}}

# Only the owner manages role metadata; `applied: false` is a successful no-op.
$ olor task editors set task_01a1ecd4-ebbf-724a-bb0a-589be7584c77 \
    --expected-version 1 --add reviewer \
    --idempotency-key e-1 --actor me --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"task.editors.set","result":{"task":{…,"editors":["reviewer"],"version":2},"applied":true}}

$ olor task approver set task_01a1ecd4-ebbf-724a-bb0a-589be7584c77 \
    --expected-version 2 --approver reviewer \
    --idempotency-key a-1 --actor me --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"task.approver.set","result":{"task":{…,"default_approver":"reviewer","version":3},"applied":true}}

# An editor may edit the graph later, never the roles: exit 5, and the error
# carries no version.
$ olor task editors set task_01a1ecd4-ebbf-724a-bb0a-589be7584c77 \
    --expected-version 3 --add carol \
    --idempotency-key e-2 --actor reviewer --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":false,"command":"task.editors.set","error":{"code":"invalid_transition","message":"only the task owner may change editors or the approver","details":{"reason":"actor_not_owner","task_id":"task_01a1ecd4-ebbf-724a-bb0a-589be7584c77"},"next_actions":[]}}
# exit 5
```

`work list` orders by `created_at_ms` then id; each work item's nested `tasks`
contains at most 200 entries ordered by `(created_at_ms, id)`, with exact
`tasks_total` and `tasks_has_more` fields (there is no nested cursor). Totals
are SQL-aggregated rather than counted by loading every task. A work item's
repositories are ordered by `canonical_git_common_dir`. A task's editors are
sorted, its stages
are ordered by `created_at_ms` then id, and its dependency edges by both stage
ids (`stage show` lists every edge incident to the stage in that same order).
The pure graph validator orders ready stages by canonical stage id, so a
`dependency_cycle` witness is the same loop for the same stored graph. An
existing v1, v2, v3 or v4 database is migrated to v5 by the first write command,
additively and inside one `BEGIN IMMEDIATE` transaction: every prior row and
idempotency receipt stays intact and replays byte for byte. Reads never migrate:
a v0–v4 database is `migration_required` and a v6+ database is `schema_too_new`
(both exit 6).

A linked worktree (`git worktree add`) is a separate worktree row with
`linked: true` and the same `git_common_dir` identity as its main checkout. A
bare repository registers with no worktree row. Remote URLs are hints only and
are never identity; they are sorted, and credentials in a scheme URL's userinfo
plus any `?query`/`#fragment` are stripped before the URL is returned or stored.

## Guarantees of the read paths

`status`, `repo list`, `repo show`, `repo inspect` and `worktree inspect` never
create the database file, never create its parent directory, never migrate
(`PRAGMA user_version` stays as it was), never insert a registry row and never
bind a worktree to a work item. Git inspection never writes in a repository: it
runs fixed read-only `git` argv with `GIT_OPTIONAL_LOCKS=0`, and it ignores
inherited repository-local overrides such as `GIT_DIR`/`GIT_WORK_TREE`, so the
explicit path decides what is inspected.

Reads never use `immutable=1`. SQLite may still touch `-wal`/`-shm` sidecars on a
read path; sidecars are coordination, not permission to change schema or domain
rows. A reader that cannot read its WAL reports `storage` (exit 6) instead of
pretending the database is absent or empty.

## Documentation

| Document | Purpose |
|---|---|
| [`docs/installation.md`](docs/installation.md) | installation, cross-platform state paths, schema upgrades, troubleshooting |
| [`docs/cli-examples.md`](docs/cli-examples.md) | copy-pasteable CLI workflows verified against the binary |
| [`docs/state-machine.md`](docs/state-machine.md) | execution state machine, versions, leases/fencing, roles, error codes |
| [`docs/spec/olorin.md`](docs/spec/olorin.md) | product specification (authoritative) |
| [`docs/architecture.md`](docs/architecture.md) | architecture decisions and rationale |
| [`docs/implementation-contract.md`](docs/implementation-contract.md) | frozen Foundation contract: types, schema v1, signatures, errors, CLI |
| [`docs/phase-2-contract.md`](docs/phase-2-contract.md) | frozen Phase 2 contract: schema v2, work/task/stage/DAG names, versions, reasons |
| [`docs/phase-3-contract.md`](docs/phase-3-contract.md) | frozen Phase 3 contract: schema v3, claims/leases/fencing, attempts, review, closure |
| [`docs/phase-4-contract.md`](docs/phase-4-contract.md) | frozen Phase 4 contract: schema v4, findings, evidence, external refs, worktree bindings, repo-aware status |
| `docs/research/` | reference review and architecture discussion behind the design |
| `.agents/plans/` | approved plans and execution notes |

## Limitations

* **Cross-platform paths implemented; local verification is Linux.** Default
  state directories for Linux, macOS and Windows are implemented and unit-tested
  in [`src/paths.rs`](src/paths.rs) and wired into `.github/workflows/ci.yml`,
  while local end-to-end verification in this environment runs on Linux.
* **`git` must be installed.** Discovery has no fallback: a missing binary is a
  `storage` error (`reason: git_unavailable`), never "not a Git repository".
  Git subprocesses have no timeout.
* **Not a Git repository is not an error**, but a path that *looks* like one and
  that Git refuses to use (broken repository, dangling worktree pointer) is a
  `storage` error. Git's own stderr is never copied into the response.
* **A path inside a Git directory** (for example `<repo>/.git`) belongs to no
  working tree. The location model has only worktree, bare and not-Git, so it is
  reported as `not_git` and cannot be registered.
* **Paths must be UTF-8.** Non-UTF-8 paths are rejected instead of being stored
  lossily. Text paths are canonical absolute paths.
* **Remote URLs can contain sensitive path components.** Userinfo and URL
  query/fragment are stripped, but a URL such as `file:///srv/secret-project`
  keeps its path, so treat registry output as potentially sensitive.
* **Single local store.** SQLite `BEGIN IMMEDIATE` transactions, WAL mode, and
  partial unique indexes enforce multi-process exclusive claim, fencing, review,
  closure, findings, evidence, external references, explicit worktree binding,
  and read-only repo-aware status on a single local database file. Registry
  records remain insert-only, and work items remain create-only.
* **Role metadata is advisory, not access control.** The owner, editor and
  approver names are recorded responsibilities supplied by the caller. There is
  no authentication, no account management, no ownership transfer and no
  independent-review policy, and being the effective approver grants no edit
  right.
* **No human-readable output**, no `--json` flag, no environment overrides beyond
  the state-directory rule. JSON plus exit codes are the contract.

## License

Licensed under the **GNU Affero General Public License v3.0 or later**
([`AGPL-3.0-or-later`](LICENSE)). See [`LICENSE`](LICENSE) for the full text.
`Cargo.toml` keeps `publish = false` for now.
