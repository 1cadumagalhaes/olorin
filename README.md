<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/olorin-mark-inverse.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/olorin-mark.svg" />
    <img src="docs/assets/brand/olorin-mark.svg" alt="Olorin mark" height="72" />
  </picture>
</p>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/olorin-wordmark-inverse.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/brand/olorin-wordmark.svg" />
    <img src="docs/assets/brand/olorin-wordmark.svg" alt="Olorin — Olórin" height="52" />
  </picture>
</p>

<p align="center"><strong>Durable, repository-aware execution state for coding agents.</strong></p>

---

## What is Olorin?

Olorin is a local execution ledger for coding agents. It records what was decided and what actually happened — repositories, work items, tasks, stages, claims, attempts, reviews, findings — in one SQLite file, and answers questions about it as a single JSON document per command, with an exit code that carries the error class. It does not run agents, choose the next step, or accept a write that skips a state transition.

**What it is not:**

- not an agent runner, scheduler or orchestrator — it never starts work;
- not a task tracker with a UI — JSON on stdout, exit codes, nothing else;
- not access control — owner, editor and approver are recorded names, not identity;
- not a Git wrapper — it reads Git and never writes in a repository.

## Requirements

- `git` on `PATH` — required at runtime: discovery shells out to it, with no fallback.
- No system SQLite: it is vendored through `rusqlite`'s `bundled` feature.
- Rust stable **1.100+** (`rust-version = "1.100"`, edition 2024) — required only when building from source; the prebuilt binaries need no toolchain.
- A normal (non-root) user for the permission-sensitive tests, which fail loudly instead of passing vacuously (source builds only).

## Install

Prebuilt binaries for Linux (`x86_64`, `aarch64`), macOS (`x86_64`, `aarch64`) and Windows (`x86_64`):

```sh
# Linux / macOS
curl -fsSL https://cadumagalhaes.dev/olorin/install.sh | sh
```

```powershell
# Windows (PowerShell)
irm https://cadumagalhaes.dev/olorin/install.ps1 | iex
```

The installers fetch the matching archive from GitHub Releases, verify it against
`SHA256SUMS.txt`, install into `~/.local/bin` (override with `--dir` or
`OLOR_INSTALL_DIR`; on Windows `%LOCALAPPDATA%\olorin\bin`, `-InstallDir` or
`$env:OLOR_INSTALL_DIR`), and run `olor migrate` for you. Pin a release with
`--version` / `OLOR_VERSION`; skip the migration with `--no-migrate` /
`OLOR_NO_MIGRATE=1` (`-NoMigrate` on Windows).

From source:

```sh
cargo install --git https://github.com/1cadumagalhaes/olorin.git --locked
olor migrate          # upgrades an existing state file; no-op when absent
olor --version        # olor 0.3.0
olor status --path .  # read-only; prints state, never creates it
```

From a local checkout, run `cargo install --path . --locked` followed by `olor migrate`. On a machine with no database, `olor migrate` answers `storage_not_initialized` and creates nothing.

Olorin is not yet published to crates.io (`publish = false`); install from a prebuilt release with the installer above, with `cargo install --git`, or from a local checkout. See [installation](docs/installation.md) for the per-platform details.

## Usage

```sh
olor <COMMAND> [flags]
```

| flag | meaning |
|---|---|
| `--path <PATH>` | Git context to inspect; defaults to the current directory |
| `--db-path <PATH>` | override the state database; defaults to `<state_root>/olorin/olorin.sqlite3` |
| `--limit <N>` / `--cursor <CURSOR>` | page a list verb: `--limit` defaults to 50, caps at 200 |
| `--repository <ID>` / `--all-repositories` | choose the scope of a list verb |
| `--idempotency-key <KEY>` | required on every write |
| `--actor <NAME>` / `--session <ID>` / `--harness <ID>` | required attribution on every write (fall back to `OLOR_ACTOR`, `OLOR_SESSION`, `OLOR_HARNESS`) |
| `--expected-version`, `--expected-task-version`, `--expected-stage-version` | optimistic concurrency, per entity |

`<state_root>` is `$XDG_STATE_HOME` else `~/.local/state` on Linux, `$XDG_STATE_HOME` else `~/Library/Application Support` on macOS, `%LOCALAPPDATA%` else `%APPDATA%` on Windows. See [installation](docs/installation.md#default-location) for the full rules.

## Quick start

```sh
$ export OLOR_SESSION=quick-1 OLOR_HARNESS=cli
$ olor repo register --path . --idempotency-key reg-1 --actor me
{"schema_version":1,"ok":true,"command":"repo.register","result":{"repository":{"id":"repo_01a1eca4-…","canonical_git_common_dir":"/home/me/app/.git","created_at_ms":1794971561367},"worktrees":[{"id":"wt_01a1eca4-…","linked":false}]}}

$ olor work create --title "Ship the work model" --repository repo_01a1eca4-… \
    --idempotency-key work-1 --actor me
{"schema_version":1,"ok":true,"command":"work.create","result":{"work_item":{"id":"work_01a1ecb2-…","title":"Ship the work model","version":1,"created_at_ms":1794971600000},"repositories":[…]}}

$ olor task create --work work_01a1ecb2-… --title "Write the task vertical" \
    --simple --claim --idempotency-key task-1 --actor me
{"schema_version":1,"ok":true,"command":"task.create","result":{"task":{"id":"task_01a1ecd4-…","version":1,…},"stages":[{"id":"stage_01a1ed10-…","required":true}],"initial_claim":{"claim":{"id":"claim_01a1ed13-…","generation":1}}}}

$ olor stage submit stage_01a1ed10-… --claim-id claim_01a1ed13-… --generation 1 \
    --outcome succeeded --no-evidence --reason "docs updated" \
    --self-accept --complete-task --idempotency-key submit-1 --actor me
{"schema_version":1,"ok":true,"command":"stage.submit","result":{"attempt":{"id":"att_01a1ed14-…","state":{"lifecycle":"submitted","submission":{"outcome":"succeeded","review":{"state":"accepted",…}}}},"task":{"id":"task_01a1ecd4-…","status":{"state":"completed"}},…}}
```

A failure is the same envelope with `ok: false`, and the exit code names the class:

```sh
$ olor work list --db-path /nonexistent/state.sqlite3
{"schema_version":1,"ok":false,"command":null,"error":{"code":"storage","message":"database does not exist; no read command creates it","details":{"reason":"missing","db_path":"/nonexistent/state.sqlite3"},"next_actions":[{"code":"write-path","hint":"run `olor repo register --path <PATH>` to create and migrate the database"}]}}
# exit 6
```

## Command surface

Eleven families, 51 leaf subcommands. Exact flags for each live in
[`integrations/skills/olorin/references/commands.md`](integrations/skills/olorin/references/commands.md);
worked examples in [`docs/cli-examples.md`](docs/cli-examples.md).

| family | what it does | verbs |
|---|---|---|
| `status`, `gate`, `migrate` | orient in a repository; decide whether a turn may stop; upgrade a state file | 3 |
| `repo`, `worktree` | register repositories, bind worktrees explicitly | 7 |
| `work` | objectives spanning tasks | 3 |
| `task` | task lifecycle, deferral, roles, graph authoring | 10 |
| `stage` | stage definitions, DAG edges, claims, submission, review | 20 |
| `finding` | durable repository-scoped issues | 4 |
| `evidence`, `ref` | proof attached to attempts; external references | 4 |

## JSON contract

- One JSON document on stdout, `stderr` always empty. The payload is `.result`, never `.data`.
- `command` is the dotted id of what ran (`stage.submit`); it is `null` when parsing failed.
- Every error is `.error.{code,message,details,next_actions}`; `next_actions` entries are `{code,hint}` objects — read `hint` before retrying.
- Reads take no `--idempotency-key` and never write (only `olor gate` accepts optional `--actor` / `OLOR_ACTOR` to flag live claims you hold).

| exit | class |
|---:|---|
| 0 | success |
| 2 | `usage` — bad flag, value, or id form |
| 3 | `not_found` |
| 4 | `conflict`, `ambiguous` — stale version, fenced claim, key reuse with different bytes |
| 5 | `invalid_transition` — a valid command refused by the current state |
| 6 | `storage` — missing, older, newer, or corrupt state |
| 7 | `not_implemented` |
| 8 | `internal` — a bug |
| 10 | runnable work remains (`olor gate` only) — a decision inside a success envelope, not an error |

## Reading state: scope and pagination

List verbs resolve the same repository `status` does, from `--path`:

```sh
olor task list                      # scope: "repository", this project only
olor task list --all-repositories   # scope: "global", every project in the store
olor task list --repository repo_…  # scope: that repository
```

Every payload carries `scope` and `repository_id`, so the answer never depends on
where the caller happened to be standing. An explicit entity filter (`--work`,
`--task`, `--stage`) is not narrowed by the implicit scope.

Reads page: `--limit` defaults to 50 and accepts 1–200, `next_cursor` continues
the listing, `has_more` says whether one exists. Cursors are opaque and bound to
the scope they were minted in — replaying one under another repository is a
`usage` error rather than a jump into a different result set.

`status` keeps aggregate counters complete (`stage_counts`, `unresolved_findings`)
while `active_tasks` is one page; `active_tasks_total` and
`active_tasks_has_more` tell you whether it was cut.

## State and schema

Two version numbers, both additive-only:

| | value | meaning |
|---|---|---|
| storage schema | **6** | SQLite `user_version`; 0.3.0 writes v6, 0.2.0 wrote v5, 0.1.0 wrote v4 |
| envelope | **1** | `schema_version` on every JSON document |

A v1–v5 database is upgraded to v6 additively, inside one transaction, preserving
every row and idempotency receipt. Reads never migrate: an older file is
`migration_required` (exit 6) until `olor migrate` runs.

## Upgrading from an older release

```sh
olor migrate    # {applied: true, from: 5, to: 6} after the upgrade
```

Either path upgrades an existing state file in place: the install script runs
`olor migrate` at the end, and a `cargo install` (or `cargo install --path .`)
needs only an explicit `olor migrate` afterwards. A v4 file from 0.1.0 goes
straight to v6 in one call. The migration is atomic and keeps every row and
idempotency receipt.

`migrate` is idempotent: on a current file it answers `{applied: false, from: 6, to: 6}`.
The upgrade is one-way — an older binary cannot read a newer schema — so copy
the state file first if you may need to go back. `olor status` on an older file
still refuses with `migration_required`, by design.

## Design principles

1. **Records facts, never advances work.** No timers, no daemon, no automatic retry; lease expiry changes only how a claim is *reported*.
2. **One JSON document per invocation.** The exit code is the error class; nothing is printed on stderr.
3. **Every write is idempotent and attributed.** A key binds the exact request bytes; a changed request needs a new key.
4. **Optimistic concurrency, no silent merge.** A stale `--expected-*` is a `conflict`, never an overwrite.
5. **Claims are exclusive and fenced.** A stale or transferred claim cannot submit into a newer attempt.
6. **Terminal means terminal.** Completed, failed and cancelled tasks cannot be reopened; new work becomes a new task.

## Documentation

| | |
|---|---|
| [CLI reference](integrations/skills/olorin/references/commands.md) | all 51 subcommands with exact flags |
| [CLI examples](docs/cli-examples.md) | worked flows, including graph authoring and replay |
| [State machine](docs/state-machine.md) | derived states, precedence, claim and review lifecycle |
| [Specification](docs/spec/olorin.md) | product scope and the 15 release invariants |
| [Architecture](docs/architecture.md) | modules, storage, transactions, identity |
| [Agent integration](integrations/README.md) | the always-on snippet and the `olorin` skill |
| [Installation](docs/installation.md) | state location, migration, permissions |

## Limitations

- Roles are advisory metadata: Olorin cannot authenticate an actor or guarantee an independent reviewer.
- One local SQLite file, single machine; concurrent writers are serialized by SQLite, not coordinated across hosts.
- No human-readable output, no TUI, no MCP server — callers parse JSON.
- Evidence is stored, not verified: a `--ref` or `--inline` proves what the caller claimed, nothing more.
- Nested task summaries are capped at 200 per work item (`tasks_total` / `tasks_has_more`); there is no nested cursor.
- Cross-platform paths are implemented for Linux, macOS and Windows; the test suite is verified on Linux, while the macOS and Windows prebuilt binaries are compiled and smoke-checked in CI.

## Telemetry

Every invocation appends one JSON line to a **local** log. Nothing leaves the
machine: the binary contains no network code.

- **Path:** `<state_root>/olorin-telemetry/events.jsonl`, beside the database
  directory. `OLOR_TELEMETRY_LOG=<path>` moves it.
- **Off:** `OLOR_TELEMETRY=0` (also `false`, `off`, `no`, case-insensitive).
  Unset or empty leaves it **on**; telemetry is opt-out.
- **What a line holds:** frozen command id (`stage.claim`), exit code, error
  code and `details.reason`, duration, and the `--actor`/`--session`/`--harness`
  values when the command carried them.
- **What it never holds:** titles, descriptions, reasons, paths, URLs,
  idempotency keys, or any argument value.

The event schema is frozen at `schema_version: 1` and is documented in
[`integrations/README.md`](integrations/README.md#5-local-telemetry-inspection),
which also has `jq` recipes for reading it.

## Development

```sh
make check      # fmt-check, clippy -D warnings, cargo test, llms-check, install-check, gate-check
make release    # cargo build --workspace --release
cargo install --path . --locked && olor migrate
./target/release/olor --help
```

The suite covers the 15 MVP invariants with property tests, fault injection,
multi-process contention and real-binary scenarios. `make check` exiting 0 is the
claim; the count belongs in a release note, not here.

## License

AGPL-3.0-or-later. See [LICENSE](LICENSE).
