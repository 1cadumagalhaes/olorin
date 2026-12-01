# Installing and operating Olorin

Olorin is a single static-ish Rust binary, `olor`, backed by one SQLite file. It
has no daemon, no network access and no service to configure: installing it means
putting the binary on `PATH` and letting it create its own state database.

---

## Prerequisites

| Requirement | Detail |
|---|---|
| Rust toolchain | `rust-version = "1.100"` in `Cargo.toml` (edition 2024). A 1.100-or-newer stable toolchain is required **only when building from source**; a prebuilt release has no toolchain requirement at all. |
| `git` on `PATH` | Discovery shells out to `git`; there is no fallback. A missing binary is a `storage` error (`details.reason = "git_unavailable"`), never "not a Git repository". Required at runtime for every install method. |
| SQLite | Vendored through `rusqlite`'s `bundled` feature. No system SQLite, no `libsqlite3`, no other runtime dependency. |
| A normal user account | Not for the tool, but for the test suite: permission-sensitive tests fail loudly rather than passing vacuously when run as root. Source builds and contributor work only. |

Nothing else is needed at runtime — no Python, no Node, no `jq` (the docs use it
only to read ids out of JSON by hand).

---

## Installing a prebuilt binary

Every release publishes prebuilt archives on GitHub Releases
(`1cadumagalhaes/olorin`), one per target, plus a `SHA256SUMS.txt`:

| Target triple | Platform |
|---|---|
| `x86_64-unknown-linux-musl` | Linux, x86_64, static musl |
| `aarch64-unknown-linux-musl` | Linux, arm64, static musl |
| `x86_64-apple-darwin` | macOS, Intel |
| `aarch64-apple-darwin` | macOS, Apple silicon |
| `x86_64-pc-windows-msvc` | Windows, x86_64 |

The installers live on the project site and need no Rust toolchain. They resolve
the latest release (or a pinned one), download the archive for the detected
target, verify it against `SHA256SUMS.txt`, unpack the binary and run
`olor migrate`.

Linux and macOS (POSIX shell):

```sh
curl -fsSL https://cadumagalhaes.dev/olorin/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://cadumagalhaes.dev/olorin/install.ps1 | iex
```

| Flag | Environment variable | Default | Meaning |
|---|---|---|---|
| `--version <V>` | `OLOR_VERSION` | `latest` | Release tag to install |
| `--dir <PATH>` | `OLOR_INSTALL_DIR` | `~/.local/bin` on Linux/macOS; `%LOCALAPPDATA%\olorin\bin` on Windows | Where the `olor` binary is written |
| `--no-migrate` | `OLOR_NO_MIGRATE=1` (`-NoMigrate` on Windows) | off | Skip the automatic `olor migrate` |

The Windows installer takes the same three switches in PowerShell form:
`-Version`, `-InstallDir` and `-NoMigrate`, each with the matching
`$env:OLOR_VERSION`, `$env:OLOR_INSTALL_DIR` and `$env:OLOR_NO_MIGRATE` fallback.

The closing `olor migrate` is the one from [Schema versions and safe
upgrades](#schema-versions-and-safe-upgrades): on a machine with no database it
exits `0` with `reason: "storage_not_initialized"` and creates nothing, so an
install never leaves state behind by accident.

Make sure the install directory is on `PATH`; both installers print the exact
line to add when it is not.

### Installing by hand

Download the archive for your target from the
[releases page](https://github.com/1cadumagalhaes/olorin/releases) —
`olor-<tag>-<target>.tar.gz` on Linux/macOS, `olor-<tag>-<target>.zip` on
Windows — unpack it, and place the `olor` binary somewhere on `PATH`:

```sh
curl -fsSLO https://github.com/1cadumagalhaes/olorin/releases/download/<tag>/olor-<tag>-x86_64-unknown-linux-musl.tar.gz
curl -fsSLO https://github.com/1cadumagalhaes/olorin/releases/download/<tag>/SHA256SUMS.txt
sha256sum -c --ignore-missing SHA256SUMS.txt
tar -xzf olor-<tag>-x86_64-unknown-linux-musl.tar.gz
install -Dm755 olor ~/.local/bin/olor
olor migrate
```

---

## Installing with Cargo

Install directly from Git without cloning manually, then run `olor migrate` once so
any existing v4 or v5 database is upgraded to v6 in place:

```sh
cargo install --git https://github.com/1cadumagalhaes/olorin.git --locked
olor migrate

which olor
olor --version
```

On a fresh machine with no database yet, `olor migrate` exits `0` with
`reason: "storage_not_initialized"` without creating a file.

---

## Building from a local checkout

```sh
git clone https://github.com/1cadumagalhaes/olorin.git
cd olorin

# Install into ~/.cargo/bin (or $CARGO_HOME/bin).
cargo install --path . --locked
olor migrate

# Debug and release workspace builds.
cargo build
./target/debug/olor --help
./target/debug/olor --version
cargo build --release

# Makefile shortcuts (make install runs cargo install --path . --locked && olor migrate).
make check
make build
make release
```

To stage the binary somewhere else without installing:

```sh
cargo build --release
install -Dm755 target/release/olor ~/.local/bin/olor
```

The package also exposes a library target (`olorin`), but only the `olor` binary
is the supported interface.

---

## The state database

### Default location

The database always lives at `<state_root>/olorin/olorin.sqlite3`, where
`<state_root>` is resolved per platform:

| Platform | First choice | Fallback |
|---|---|---|
| Linux / other Unix | `$XDG_STATE_HOME` | `$HOME/.local/state` |
| macOS | `$XDG_STATE_HOME` | `$HOME/Library/Application Support` |
| Windows | `%LOCALAPPDATA%` | `%APPDATA%` |

Examples:

```text
Linux:    /home/alice/.local/state/olorin/olorin.sqlite3
macOS:    /Users/alice/Library/Application Support/olorin/olorin.sqlite3
Windows:  C:\Users\alice\AppData\Local\olorin\olorin.sqlite3
```

Resolution rules, in order:

1. An explicit `--db-path <PATH>` always wins and is used unchanged.
2. Otherwise the first **absolute, non-empty** value from the table above is used.
3. An empty or *relative* environment value is ignored, never honoured — a
   relative `XDG_STATE_HOME=state` silently falls through to `$HOME`, exactly as
   if it were unset.
4. When no absolute root can be resolved at all, the command fails with
   `usage` / exit 2 and a `pass-db-path` next action instead of writing into the
   current directory.

The platform table above is what the resolver in `src/paths.rs` implements. The
project's stated support level for this milestone is Linux (see the README's
limitations); treat the macOS and Windows paths as implemented but not part of
the validated release surface.

Always pin the path explicitly in scripts and CI so an ambient environment can
never redirect state:

```sh
olor --db-path /srv/olorin/state.sqlite3 status
OLORIN_DB=/srv/olorin/state.sqlite3
olor repo register --db-path "$OLORIN_DB" --idempotency-key ci-1 \
  --actor ci --session ci-1 --harness ci
```

### Who creates it

Only explicit write commands (`olor repo register`, `olor work create`, and the
other write verbs) open the database read-write, creating the directory, the
file, and the schema if missing (after pre-DB input validation succeeds). Every
read command other than `olor status` refuses a missing file with `storage` /
exit 6 (`details.reason = "missing"`) instead of creating anything; `olor
status` reports `storage.state = "not_initialized"` with exit 0.

Reads may still touch `-wal` / `-shm` sidecars: those are SQLite coordination
files, not permission to change schema or domain rows. Reads never use
`immutable=1`, so a reader that cannot read its WAL reports `storage` / exit 6
rather than pretending the database is empty.

A single database file can hold any number of repositories and worktrees, and it
is safe to point several processes at it: writers run inside transactions with a
bounded 5000 ms `busy_timeout`, and SQLite runs in WAL mode. Losing that race is
still a clean domain error, never a raw lock failure.

---

## Schema versions and safe upgrades

There are two independent version numbers:

| Version | Where | Current value |
|---|---|---|
| Storage schema | `PRAGMA user_version` in the SQLite file | **6** |
| JSON envelope | `schema_version` in every response | **1** |

Schema v1 → v2 → v3 → v4 → v5 → v6 are strictly **additive**: later versions add
tables and indexes and never `ALTER` or rewrite an earlier object.

### Migration happens on `olor migrate` or the first write

Running `olor migrate` after `cargo install` (or `make install` from a checkout,
or the [install scripts](#installing-a-prebuilt-binary), which run it for you)
upgrades existing v4 and v5 state files to v6 in place once (a v4 file goes
straight to v6 in one call). Opening a database for writing
(`olor migrate`, `repo register`, or any write verb) compares the stored version
with the binary's:

* equal → the schema is verified as present and the command proceeds;
* older (v0/v1/v2/v3/v4/v5) → the missing steps are applied and `user_version` is
  set to 6 (v4 files go straight to v6 in one call), all inside **one `BEGIN IMMEDIATE` transaction**. A second process
  that queues behind it observes the finished schema and takes the no-op path,
  so concurrent first-time initialisation cannot replay DDL;
* newer than the binary → refused with `schema_too_new` / exit 6.

Unlike ledger write verbs, `olor migrate` does not create a missing database
file: when absent it exits `0` with `applied: false`, `from: null`, `to: 6`, and
`reason: "storage_not_initialized"`.

A file that declares an older schema is never migrated by a read. Every read —
including `olor status` — fails with `migration_required` / exit 6 and leaves
`PRAGMA user_version` exactly as it was; the error carries the `write-path` next
action that says which kind of command will migrate it. (`status` is only able to
report `storage.state = "not_initialized"` when the file is *absent*; a present
file with an older schema is an error, not a reported state.)

```json
{
  "code": "migration_required",
  "message": "database schema is older than this binary; only an explicit write path migrates it",
  "details": {"db_path": "…", "found_version": 5, "required_version": 6},
  "next_actions": [
    {"code": "write-path", "hint": "run an explicit write command (for example `olor repo register`) to migrate"}
  ]
}
```

### Upgrading in practice

Because the migration is in-place and atomic, the operative advice is the
ordinary one:

```sh
# Stop writers, then take a copy before changing the binary.
sqlite3 "$OLORIN_DB" ".backup '/backup/olorin-$(date +%F).sqlite3'"   # optional
olor migrate --db-path "$OLORIN_DB"
```

Notes:

* The migration is not reversible. Keep a copy if you may need to downgrade —
  `0.2.0` refuses a v6 file with `schema_too_new` (exit 6).
* A database whose objects are not Olorin's own is refused, not adopted
  (`storage` / exit 6). An incomplete or hand-edited v6 file reports
  `schema_incomplete` naming the missing table.
* A stored version this binary has no migration path for reports
  `unsupported_version`.

---

## Troubleshooting

| Symptom | Meaning | Fix |
|---|---|---|
| `{"code":"storage","details":{"reason":"missing"}}`, exit 6 | A read ran against a database file that does not exist. Reads never create it. | Run `olor repo register --db-path … --idempotency-key … --actor … --session … --harness …` first (or set `OLOR_ACTOR` / `OLOR_SESSION` / `OLOR_HARNESS`). |
| `status` shows `"storage":{"state":"not_initialized"}` | Nothing has been registered yet. Not an error: exit 0. | Same as above when you are ready to persist state. |
| `migration_required`, exit 6 | The file holds an older schema and the command was a read. | Run any write verb; it migrates atomically. |
| `schema_too_new`, exit 6 | The file was written by a newer Olorin. | Upgrade the binary, or use a different `--db-path`. |
| `schema_incomplete`, exit 6 | A v5 or v6 file is missing a table (damaged or partially restored). | Restore the file from backup, or move it aside and register again. |
| `conflict` with `details.idempotency_key`, `stored_operation`, `requested_operation` (no `details.reason`), exit 4 | The same `--idempotency-key` was reused with different request bytes or a different command. | Retry the new intent with a fresh key. Replaying the *same* request is not an error. |
| `conflict` / `stale_version`, exit 4 | `--expected-version`, `--expected-task-version` or `--expected-stage-version` is out of date. | Re-read the entity (`task show`, `stage show`, `finding show`) and retry with `details.current_version`. |
| `conflict` / `claim_fenced`, exit 4 | The `(claim_id, generation)` pair is no longer the stage's current claim — you were recovered, transferred or superseded. | Stop working: re-read the stage, and only reclaim if it is eligible again. |
| `conflict` / `stage_claim_stale`, exit 4 | You tried to claim a stage whose previous lease expired but whose claim is still open. | The owner/editor must `stage recover` (or `release`/`transfer`) first. |
| A lease looks expired but nothing happened | Correct behaviour. Expiry changes the reported state (`stale`) and nothing else. | `stage recover` (owner/editor), `stage release`, or `stage transfer`. |
| `status` reports `context.state = "unregistered"` | Git facts were found but this path is not in the registry. | `olor repo register --path <PATH> --idempotency-key … --actor … --session … --harness …` (or set `OLOR_*`). |
| `status` reports `context.state = "needs_selection"` | More than one plausible registry match; Olorin refuses to guess. | Choose the repository/worktree explicitly (`olor repo show <REPO_ID>`). |
| A linked worktree is not associated with a work item | Registration never binds; binding is always explicit. | `olor worktree bind <WORKTREE_ID> --work <WORK_ITEM_ID> --idempotency-key … --actor … --session … --harness …`. |
| `details.reason = "git_unavailable"` | `git` is not on `PATH` for the process. | Install Git or fix `PATH`. |
| `status` / `repo inspect` shows `context.reason = "not_a_git_repository"` (exit 0), or `repo register` fails with `usage` (exit 2) | The path is not inside a Git working tree (reported as `unavailable` on reads, refused as `usage` on registration). | Point `--path` at the checkout. |
| Two repositories appear as one | Repository identity is the canonical `git_common_dir`, not the path or the remote URL. | That is by design; a linked worktree is a second worktree of the same repository. |

Handy diagnostics, all read-only:

```sh
olor --version
olor status --path .
olor repo inspect --path .
olor worktree inspect --path .
olor repo list
```

---

## Packaging and license

* The crate is marked `publish = false` in `Cargo.toml`, so it is not published
  to crates.io yet. Distribution is threefold: prebuilt binaries on GitHub
  Releases (`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`,
  `x86_64-apple-darwin`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`) with
  `SHA256SUMS.txt` and the `install.sh` / `install.ps1` installers; building from
  source (`cargo build --release`, `cargo install --path .`); and installing from
  the Git remote (`cargo install --git`).
* Olorin is licensed under the **GNU Affero General Public License v3.0 or
  later** (`AGPL-3.0-or-later`), declared in `Cargo.toml` and included verbatim
  in `LICENSE`.
* The only build-time profile of note is `[profile.release]`
  (`lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`), which keeps the
  release binary small and self-contained.
