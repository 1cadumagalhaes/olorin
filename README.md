# Olorin

Durable, repository-aware execution state for coding agents. Olorin stores facts,
validates operations and reports state; it never runs agents, never chooses the
next step, and never mutates state from a read.

## Status: Foundation implemented

The Foundation milestone is implemented on top of the frozen contract in
[`docs/implementation-contract.md`](docs/implementation-contract.md): shared
types, the SQLite registry with schema v1, read-only Git discovery, explicit
repository registration, and read-only status/inspection. Every command emits
one JSON document, and the exit code carries the error class.

Not implemented, and deliberately not faked: work items, tasks, stages, DAGs,
claims, attempts, reviews, findings, evidence, execution verbs, human-readable
output and packaging. `status` reports `workflow.implemented = false` and no
invented counts.

The Foundation gates (`fmt`, `clippy`, `test`, real CLI smoke) passed. Independent
validation confirmed 104 tests passing with none ignored, including the targeted
regressions from review. The 15 release invariants are outside this milestone.

## Requirements

* Linux (see [Limitations](#limitations)); Rust stable 1.100 (`rust-version` in
  `Cargo.toml`).
* `git` on `PATH`. SQLite is vendored through `rusqlite`'s `bundled` feature, so
  no system SQLite and no other runtime dependency is required.
* A normal (non-root) user for the permission-sensitive tests: they fail loudly
  instead of passing vacuously when permission bits are not enforced.

## Build and check

```sh
make check      # cargo fmt --check, clippy -D warnings, cargo test
cargo build
./target/debug/olor --help
./target/debug/olor --version
```

## Commands

```text
olor status            [--path PATH] [--db-path PATH]
olor repo register     --idempotency-key KEY --actor NAME
                       [--path PATH] [--db-path PATH] [--session ID] [--harness ID]
olor repo list         [--db-path PATH]
olor repo show         <REPOSITORY_ID> [--db-path PATH]
olor repo inspect      [--path PATH] [--db-path PATH]
olor worktree inspect  [--path PATH]
```

Output is exactly one JSON document on stdout, with nothing else on stdout and
an empty stderr. Exit codes: `0` success, `2` usage, `3` not found, `4`
conflict/ambiguous, `5` invalid transition (later milestones), `6` storage or
schema problem, `7` not implemented, `8` internal.

`--path` defaults to the current directory. `--db-path` is an optional override
for every storage command; without it the state database is
`$XDG_STATE_HOME/olorin/olorin.sqlite3`, else
`$HOME/.local/state/olorin/olorin.sqlite3`. An empty or relative
`XDG_STATE_HOME` is ignored, and if neither variable names an absolute path the
command fails with `usage` instead of guessing. `repo register` is the only write
command, and it never binds a worktree to a work item.

## Using it

```sh
# What does Olorin see here, with no state database yet?
$ olor worktree inspect --path ~/src/project
{"schema_version":1,"ok":true,"command":"worktree.inspect","result":{"input_path":"/home/me/src/project","location":{"kind":"worktree","root":"/home/me/src/project","git_dir":"/home/me/src/project/.git","git_common_dir":"/home/me/src/project/.git","linked":false,"branch":"main","head_commit":"0632736911c36b9b273800c0f29690e90b096169"},"remotes":[]}}

# Status is read-only: a missing database is a reported state, not an error.
$ olor status --path ~/src/project --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":true,"command":"status","result":{"git":{…},"context":{"state":"unavailable","reason":"storage_not_initialized"},"storage":{"state":"not_initialized","db_path":"/tmp/state/olorin.sqlite3"},"workflow":{"implemented":false}}}
# exit 0, and /tmp/state/olorin.sqlite3 was not created

# Other read commands refuse a missing database instead of creating it.
$ olor repo list --db-path /tmp/state/olorin.sqlite3
{"schema_version":1,"ok":false,"command":"repo.list","error":{"code":"storage","message":"database does not exist; no read command creates it","details":{"db_path":"/tmp/state/olorin.sqlite3","reason":"missing"},"next_actions":[{"code":"write-path","hint":"run `olor repo register --path <PATH>` to create and migrate the database"}]}}
# exit 6

# The only command that creates/migrates storage, with an explicit key.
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
```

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
| [`docs/spec/olorin.md`](docs/spec/olorin.md) | product specification (authoritative) |
| [`docs/architecture.md`](docs/architecture.md) | architecture decisions and rationale |
| [`docs/implementation-contract.md`](docs/implementation-contract.md) | frozen Foundation contract: types, schema v1, signatures, errors, CLI |
| `docs/research/` | reference review and architecture discussion behind the design |
| `.agents/plans/` | approved plans and execution notes |

## Limitations

* **Linux only** for this milestone. macOS and Windows state-directory rules and
  packaging are deferred; only `XDG_STATE_HOME`/`HOME` are honoured.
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
* **Single local store, no coordination guarantees yet.** SQLite locking covers a
  single database file; multi-process claim/lease semantics arrive with the
  execution milestone. Records are insert-only in Foundation: registration does
  not synchronize branch, HEAD or remote drift for existing rows.
* **No human-readable output**, no `--json` flag, no environment overrides beyond
  the state-directory rule. JSON plus exit codes are the contract.

## License

Not selected yet. Nothing in this repository is distributed under a license
until one is chosen; `Cargo.toml` keeps `publish = false`.
