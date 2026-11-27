# Plan — Olorin README rewrite

Status: draft for review. **Documentation design only.** No edit to `README.md`,
`src/`, or any other file until this plan is approved.

## Problem

`README.md` is 34.6 KB / 536 lines and carries four different jobs at once:
product introduction, the full 50-command flag reference, a schema/migration
manual, and a per-phase engineering narrative. The command surface already
exists twice elsewhere:

- `docs/cli-examples.md` (26.9 KB) — workflow-ordered recipes, plus a complete
  `## Quick reference` command dump at lines 512+, i.e. the same text the
  README's `## Commands` block duplicates.
- `integrations/skills/olorin/references/commands.md` (20 KB) — family-ordered
  flag reference with one `## <family> (n)` heading per family.

Because the surface lives in three places, the README drifted: it is missing
`olor migrate`, the six v0.2 subcommands, `--limit`/`--cursor` on two list verbs,
and the in-flight repository-scoped list verbs.

Target: **9–11 KB**, one canonical place per fact.

## 1. The opening

Three candidates. Each is one paragraph in the voice of the references: concrete
nouns, no adjectives that cannot be checked.

**Candidate A — kuno sentence shape (enumerate the job in plain nouns, negate last)**

> Olorin is a local execution ledger for coding agents. It records what was
> decided and what actually happened — repositories, work items, tasks, stages,
> claims, attempts, reviews, findings — in one SQLite file, and answers questions
> about it as a single JSON document per command, with an exit code that carries
> the error class. It does not run agents, choose the next step, or accept a write
> that skips a state transition.

**Candidate B — airsql sentence shape ("is a X that provides Y")**

> Olorin is a repository-aware execution state store for coding agents. Agents
> write facts into it through subcommands that validate every transition, version
> and idempotency key; they read state back as JSON. Everything Olorin knows lives
> in one SQLite file on the machine, and nothing in it is inferred: a repository is
> registered explicitly, a worktree is bound to a work item explicitly, and a read
> never changes a row.

**Candidate C — negation-first, shortest**

> Olorin is a durable ledger for coding agent runs. It stores facts and refuses
> invalid ones: every write names an actor, an idempotency key and the version it
> expects, and every command prints one JSON document with an exit code that says
> what went wrong. It never runs an agent, never picks the next step, and never
> writes from a read path.

**Chosen: A.** It mirrors kuno's opening cadence (the job, enumerated, then what
it is *not*), and its last sentence carries the three contract facts a reader
must know before using anything else. B is rejected because "50 subcommands" is a
number that drifts; C front-loads mechanism before the nouns exist.

Then, still in `## What is Olorin?`, a four-bullet **"What it is not"** list —
each bullet a refusal someone might otherwise assume:

- not an agent runner, scheduler or orchestrator — it never starts work;
- not a task tracker with a UI — JSON on stdout, exit codes, nothing else;
- not access control — owner/editor/approver are recorded names, not identity;
- not a Git wrapper — it reads Git and never writes in a repository.

## 2. Section order

Rationale column cites the specific reference pattern being followed.

| # | Section | Contents | Pattern |
|---|---|---|---|
| 0 | Lockup block | centered `<img>` + `<strong>` tagline + `---` (no H1, no badges) | airsql upper block, lines 1–26 |
| 1 | `## What is Olorin?` | chosen paragraph + "What it is not" bullets | airsql `## What is AirSQL?`; kuno's lead paragraph tone |
| 2 | `## Requirements` | Rust stable 1.100+ (edition 2024); `git` on PATH; SQLite vendored via `rusqlite` `bundled`; non-root user for permission tests | kuno `## Requirements`, 4 bullets, no prose |
| 3 | `## Install` | `make install` (= `cargo install --path . --locked` then `olor migrate`); verify with `olor --version` / `olor status`; one line saying install migrates existing state; not on crates.io (`publish = false`) | kuno `## Install` with runnable block + "Then run:" + upgrade line |
| 4 | `## Usage` | the only inline flag surface: a global-flags table (`--path`, `--db-path`, `--limit`, `--cursor`, `--all-repositories`, `--idempotency-key`/`--actor`, `--session`/`--harness`, the three `--expected-*-version` flags) + one line on state file location | kuno `## Usage`: `kuno [flags]` fence + one flag table |
| 5 | `## Quick start` | 4 commands, 5 abbreviated JSON documents (see §5) | airsql `## Quick Start`: runnable, one subsection per outcome |
| 6 | `## Command surface` | 10-row family table (family, one-line purpose, verb count, anchor into `references/commands.md`) + pointer to `docs/cli-examples.md` for workflows | airsql `## Documentation` + kuno's tables that link out instead of dumping |
| 7 | `## JSON contract` | success/failure envelopes as one line each; `result` not `data`; `command` is the dotted id; exit-code table (0–8); `next_actions[].hint` is read before retrying | airsql's terse reference blocks; kuno's small tables |
| 8 | `## Reading state: scope and pagination` | list verbs default to the current repository; `--all-repositories` opts out; payload carries `scope` + `repository_id`; cursors are bound to the scope; `--limit` default 50 / cap 200, `next_cursor`, `has_more` | new section, kuno's "one table per concern" density |
| 9 | `## State and schema` | two version numbers (storage schema 5, envelope `schema_version` 1); releases: 0.2.0 → v5, 0.1.0 → v4; additive-only; who migrates; reads never migrate | airsql `## Requirements` "built for Airflow 3, not 2.x" — a hard compatibility statement, not a history |
| 10 | `## Upgrading from 0.1.0` | `olor migrate` (or `make install`), what v4 → v5 does, idempotent no-op, not reversible → copy first, behaviour between releases | airsql `## Migration from retize.sql` |
| 11 | `## Design principles` | 6 one-line, falsifiable principles (see §8) | airsql `## Features`, but stated as invariants |
| 12 | `## Documentation` | 6-row table: user docs, spec/architecture, frozen contracts (4 files, one row), skills, research | airsql `## Documentation` |
| 13 | `## Limitations` | ~8 tightened bullets; keeps "roles are advisory", "single local store", "no human-readable output", "cross-platform implemented, verified on Linux" | kuno has no analog; this is the honest-failure section and stays |
| 14 | `## Development` | `make check` / `make release` / `make install`, `./target/release/olor --help`, how to run the suite | kuno `## Development` (last section, commands only) |
| 15 | `## License` | AGPL-3.0-or-later + link; `publish = false` stated once, here | airsql `## License`, one paragraph |

Note the two renames: `## Build and check` → `## Development` (kuno's name), and
`## Commands` disappears entirely.

## 3. Cut list

| Leaves the README | Where it goes | Why nothing is lost |
|---|---|---|
| `## Status: Phases 1–5 implemented` (lines 7–23) | deleted | Phase history is already in `docs/phase-{2,3,4}-contract.md`, `docs/implementation-contract.md` and `docs/architecture.md`. The only durable facts (schema v5, one JSON document, exit code carries the class) move to §7 and §9. |
| `### v0.2 additions (schema v5)` (lines 62–88) | deleted, redistributed | Every bullet documents surface that `docs/cli-examples.md` (§3 graph authoring, §7 replay) or `references/commands.md` (deferrals, batch evidence, `--session`/`--harness`) already covers. Pagination and scope resurface as the new §8. |
| `## Commands` — the 180-line flag dump (lines 108–284) | deleted | Verbatim duplicate of `docs/cli-examples.md` `## Quick reference` (line 512+) and of `references/commands.md` per family. Replaced by §6's 10-row table. |
| Envelope/exit-code paragraph + the 6-line state-root path rules (lines 285–300) | envelope → §7; path rules → one line in §4, detail to `docs/installation.md#default-location` | `installation.md` already documents the `$XDG_STATE_HOME` / `%LOCALAPPDATA%` rules and the "no absolute root ⇒ `usage`" failure. |
| `## Guarantees of the read paths`, both paragraphs (lines ~455–470) | one 2-line guarantee in §7; `immutable=1`/WAL-sidecar sentence deleted | `docs/installation.md` "Who creates it" already carries the sidecar text word for word. |
| Trailing ordering paragraphs — nested `tasks` cap, editors sorting, canonical cycle witness, worktree identity, remote-URL stripping (lines ~445–455) | ordering guarantees → `docs/state-machine.md` §1 (add a "deterministic ordering" subsection); remote-URL stripping → `docs/architecture.md` | These are design guarantees, not usage; the state machine is where versions/identity are already defined. |
| "Existing v1–v4 database is migrated to v5 by the first write" paragraph | deleted | `docs/installation.md#migration-happens-on-olor-migrate-or-the-first-write` is the canonical version and is more complete. |
| Test-count claim ("456 tests, 0 failed, 0 ignored") | deleted from README | A hard number in a README rots silently. `make check` exiting 0 is the claim; the number belongs in the release note. |
| `docs/research/` and `.agents/plans/` rows in the documentation table | `.agents/plans/` row dropped; `docs/research/` folded into one row | A public README does not need to advertise internal plan files. |
| `publish = false` in the v0.2 block and again in License | stated once, in §3 Install | Duplication of the same fact in two sections is exactly how drift starts. |

Nothing else leaves. The `## Limitations` bullets all survive, tightened.

## 4. Command surface and JSON envelope

**Command surface = a 10-row table, no flags.** Columns: family, what it is for
(one line), verbs (count), link.

| family | purpose | verbs | reference |
|---|---|---|---|
| `status` | read-only view of Git context, registry, storage and workflow | 1 | `references/commands.md#status-1` |
| `migrate` | upgrade an existing database to the current schema | 1 | `#migrate-1` |
| `repo` | register a repository, inspect resolution | 4 | `#repo-4` |
| `worktree` | inspect a worktree, bind/unbind it to a work item | 3 | `#worktree-3` |
| `work` | work items: create, list, show | 3 | `#work-3` |
| `task` | tasks, roles, deferrals, closure | 10 | `#task-10` |
| `stage` | stage definitions, the dependency DAG, claims, review | 20 | `#stage-20` |
| `finding` | repository-scoped findings and dispositions | 4 | `#finding-4` |
| `evidence` | evidence attached to an attempt or a finding | 2 | `#evidence-2` |
| `ref` | external references on any entity | 2 | `#ref-2` |

Two lines under the table: "50 leaf subcommands; flags and enumerations are in
`integrations/skills/olorin/references/commands.md`, ordered by family"; and
"workflows with real output are in `docs/cli-examples.md`, ordered by task".
Only the counts are drift-prone, and they move only when a verb is added — the
exact event this rewrite is meant to make visible.

**JSON envelope = 2 one-line examples + the exit table**, not the current
paragraph pair:

```json
{"schema_version":1,"ok":true,"command":"task.show","result":{…}}
{"schema_version":1,"ok":false,"command":"task.show","error":{"code":"not_found","message":"…","details":{…},"next_actions":[…]}}
```

with: payload key is `result`, never `data`; `command` is the dotted id and is
`null` when argument parsing failed; `stderr` is empty and stdout holds exactly
one document; `details.reason` names domain refusals; `next_actions[].hint` is
read before retrying. Exit table: `0` success, `2` usage, `3` not found, `4`
conflict/ambiguous, `5` invalid transition, `6` storage/schema, `7` not
implemented, `8` internal. One line: `status` and `repo inspect` report an
unavailable context as a *success* (exit 0).

## 5. Which JSON examples survive inline

Rule for every inline document: **(a)** abbreviated with `…`, **(b)** at most 6
lines, **(c)** teaches exactly one invariant that appears nowhere else inline.

**Keep — five documents in `## Quick start`:**

1. `olor status` with no database → `storage.state = "not_initialized"`, exit 0.
   Teaches: a missing database is a reported state, and status is safe before
   setup. This is the first thing a new user runs.
2. `olor repo register` → envelope + `repository.id` + one `worktrees` entry.
   Teaches: ids are `prefix_<uuidv7>` and registration binds a worktree.
3. `olor work create` → `work_item` + `version: 1` + `repositories`.
   Teaches: a work item names already-registered repositories and carries a
   version from birth.
4. `olor repo list` against a missing database → the `storage` error with
   `details.reason = "missing"` and a `write-path` next action, exit 6.
   The **only** failure envelope inline; it teaches the error shape, `reason`,
   `next_actions` and the read-never-creates rule in one shot.
5. `olor task create --simple --claim` followed by `stage submit --self-accept
   --complete-task` → two documents, the second abbreviated to
   `{"status":"completed","stage":"accepted","open_claim":null}`.
   Teaches: the whole two-command happy path, which is the product in one screen.

**Cut — everything else currently inline:**

| Cut | Lives in |
|---|---|
| `stage add` / `stage edit` `definition_revision` walkthrough | `cli-examples.md` §3 |
| `stage approver set`, `task editors set`, `task approver set`, the `actor_not_owner` error | `cli-examples.md` §3, §6 |
| `stage show` full payload, `stage remove`, `task show`, `work show`, `work list` payloads | `cli-examples.md` §2, §3 |
| `stage depends add` cycle error (`dependency_cycle` witness) | `cli-examples.md` §3 |
| `task create --graph-json` object and `key_to_stage_id` | `cli-examples.md` §3 |
| `repo register` replay ("same JSON as above, exit 0") | `cli-examples.md` §7 |
| the v0.2 `migrate` output pair | `cli-examples.md` §1 (already there, lines 99–103) |

The idempotency story is reduced to two sentences in §7 rather than a replay
transcript: every write takes `--idempotency-key` + `--actor`; the same key with
the same request replays byte for byte, and the same key with a different request
is `conflict`/4. The full matrix is `state-machine.md#9-idempotency`.

## 6. Version and schema story

The "Phases 1–5" + "v0.2 additions" pair is a changelog inside a README, and it
is why the README reads as an engineering log rather than a product page. Delete
both, then tell the version as a **compatibility statement** (airsql's
"built for Airflow 3 and not compatible with Airflow 2.x" pattern: a hard fact
the reader can act on, no roadmap) in `## State and schema`:

- **two version numbers, one table**: storage schema in `PRAGMA user_version`
  (current **5**) and the JSON envelope `schema_version` (current **1**, never
  changed);
- releases named by what they require: **0.2.0 → schema v5**, **0.1.0 → schema
  v4**; a 0.2.0 binary refuses a v6+ file with `schema_too_new` (exit 6);
- migrations are additive only — a later version adds tables and indexes and
  never `ALTER`s or rewrites an earlier object;
- opening for write (`olor migrate`, `repo register`, any write verb) migrates;
  `olor migrate` never creates a missing file (`applied: false`, `from: null`,
  `to: 5`, reason `storage_not_initialized`);
- reads never migrate: a v0–v4 file makes every read, including `status`, fail
  `migration_required` / exit 6 and carry a `write-path` next action;
- detail: `docs/installation.md#schema-versions-and-safe-upgrades`.

Where the *capabilities* that the v0.2 bullet list used to carry go: deferrals and
resume → one clause in the `task`/`stage` rows of §6 plus `state-machine.md` §2–3;
graph authoring and batch evidence → the `task`/`evidence` rows plus
`cli-examples.md` §3; pagination and repository scope → the new §8. Nothing is
described as "new" anywhere in the README.

## 7. Brand lockup

Placement: the very top, above everything, with no `# H1` after it — the lockup
*is* the title, exactly as airsql does it. Olorin has no GitHub Pages site, so the
`<a>` wrapper airsql uses is dropped.

```html
<p align="center">
  <img src="docs/assets/brand/olorin-lockup-stacked.svg" alt="Olorin" height="120" />
</p>

<p align="center">
  <strong>Durable, repository-aware execution state for coding agents</strong>
</p>

---
```

- `alt="Olorin"` is required; the tagline `<strong>` is the only branding line in
  the file.
- **No badge row.** airsql's badge `<p>` is the closest pattern and it is
  deliberately declined: the package is not published (`publish = false`), so
  PyPI/crates badges have nothing to point at, and kuno — the dominant taste
  reference for plainness — carries no badges at all. A CI badge is the only
  candidate and one badge floating alone reads as decoration.
- **Asset gate:** `docs/assets/brand/` does not exist yet in this repo. The
  README change must land *with* `olorin-lockup-stacked.svg`, or not at all — a
  broken `<img>` at the top of a README is worse than the current plain `# Olorin`.
  If the asset is not ready at review time, fall back to `# Olorin` + the same
  tagline as plain text and add the block in a follow-up commit.
- If a "stacked" lockup later needs a dark-mode variant, follow airsql's
  `-inverse` naming (`olorin-lockup-stacked-inverse.svg`) and use a `<picture>`
  element; out of scope here.

## 8. Design principles — it earns its place

It is the section that replaces the deleted phase narrative as the *only*
explanation of why the system refuses things. Without it, a reader hits exit 5 on
an ownership check or exit 4 on a replayed key and has no model for it. Six
bullets, one line each, each falsifiable against the binary:

1. **Facts, not scheduling.** Olorin records what was decided and what happened;
   it never picks the next step or starts an agent.
2. **One JSON document is the contract.** No human output, no `--json` flag, no
   progress on stderr; the exit code carries the error class.
3. **Reads never write.** No read creates the file, its directory, a schema, or a
   registry row.
4. **Writes are explicit and version-guarded.** Every write names an actor, an
   idempotency key, and the version it expects; a stale version is a conflict,
   never a merge.
5. **Identity is explicit.** Repositories are registered, worktrees are bound to
   work items by a separate verb, and remote URLs are hints — never identity.
6. **Transitions are validated, not assumed.** A write that would skip a state
   transition is refused with a `details.reason`, and the state is left untouched.

Justification: each bullet is a claim the README's own examples demonstrate, so it
is not marketing — and it is the cheapest place to hold the invariants that would
otherwise need 120 lines of phase prose. If review finds any bullet that cannot be
demonstrated by a command in `cli-examples.md`, cut that bullet rather than soften
it.

## 9. Migration note for 0.1.0 readers

A short `## Upgrading from 0.1.0` section, immediately after `## State and schema`:

```sh
# Stop writers, keep a copy, then upgrade in place.
cp "$(olor status --help >/dev/null 2>&1; echo "${XDG_STATE_HOME:-$HOME/.local/state}/olorin/olorin.sqlite3")" olorin-v4.sqlite3
olor migrate
olor status
```

Four bullets:

- 0.1.0 wrote **schema v4**; 0.2.0 reads and writes **v5**. `olor migrate`, or
  `make install` (which runs it), applies the v4 → v5 step.
- The step is additive and runs inside one `BEGIN IMMEDIATE` transaction: every
  prior row and idempotency receipt survives, and a retry of an old key still
  replays byte for byte. A second process queueing behind it takes the no-op path.
- Running it again, or on a machine with no database, is a clean no-op:
  `{"applied":false,"from":5,"to":5,"reason":null}` (or `from: null`, reason
  `storage_not_initialized`), exit 0.
- **Not reversible.** Copy the file before upgrading if you may need to downgrade;
  an older binary meeting a v5 file fails with `schema_too_new` / exit 6.
- Until you migrate, reads fail `migration_required` / exit 6 — including
  `olor status` — and carry the next action naming a write path.

The `cp` line above is illustrative and ugly; the plan's preference is to name the
path in prose (`<state_root>/olorin/olorin.sqlite3`, `--db-path` to override) and
show only `olor migrate` + `olor status` as the block. Decide at write time; the
section must not grow past ~10 lines.

## 10. In-flight capabilities the rewrite must include

These are absent from the README today and must be written from the *landed*
binary, not from this plan:

| Capability | Where it goes | Contract to verify before publishing |
|---|---|---|
| `olor migrate` | §3 Install, §9 State and schema, §10 Upgrading | `make install` target runs it; no `--idempotency-key`/`--actor`; `--path`/`--db-path` global; never creates a missing DB |
| `--limit` / `--cursor` on list verbs | §4 Usage flag table, §8 Reading state | default 50, cap 200, opaque cursor, `next_cursor` + `has_more` in the payload; `status` pages `active_tasks` with `active_tasks_total`/`active_tasks_has_more`; `work list` reports `tasks_total`/`tasks_has_more` |
| repository-scoped lists | §8 Reading state | list verbs default to the current repository; `--all-repositories` opts out; payload carries `scope` and `repository_id`; a cursor is bound to the scope it was issued under and is rejected or refused across scopes |
| `task defer`/`resume`, `stage defer`/`resume`, `stage claim --resume-deferred` | one clause in §6 `task`/`stage` rows | deferral is clock-derived on read, never a background mutation |
| `task create --graph-file/--graph-json`, `stage graph apply` | one clause in §6 `task`/`stage` rows | atomic: one transaction, one receipt |
| `evidence add --batch-file/--batch-json` | §6 `evidence` row | one receipt per batch |

Scope/pagination are the only ones whose exact field names are not yet in the tree
(this plan was written while they were being implemented). At write time, run
`olor work list --help`, `olor task list --help`, `olor finding list --help`,
`olor evidence list --help` and take the flag names and payload keys from there.

## 11. Size budget and gates

Budget by section (target ~10 KB total):

| Section | Budget |
|---|---|
| lockup | 0.3 KB |
| What is Olorin? | 0.8 KB |
| Requirements | 0.4 KB |
| Install | 0.6 KB |
| Usage | 1.2 KB |
| Quick start | 2.2 KB |
| Command surface | 1.2 KB |
| JSON contract | 1.0 KB |
| Reading state | 0.7 KB |
| State and schema | 0.8 KB |
| Upgrading from 0.1.0 | 0.5 KB |
| Design principles | 0.6 KB |
| Documentation | 0.7 KB |
| Limitations | 1.0 KB |
| Development + License | 0.5 KB |

Gates before the rewrite is called done:

1. `wc -c README.md` ≤ 12000.
2. Every command name and flag mentioned in the README appears in
   `olor <verb> --help`, verified by hand for the ~12 flags in §4 — plus
   `grep -c '^olor ' docs/cli-examples.md` = 118 stays true (the README must not
   become a fourth copy of that dump).
3. Every relative link resolves: `docs/installation.md`, `docs/cli-examples.md`,
   `docs/state-machine.md`, `docs/spec/olorin.md`, `docs/architecture.md`, the four
   contract files, `integrations/skills/olorin/references/commands.md`,
   `integrations/skills/olorin/SKILL.md`, `LICENSE`.
4. Anchor check for the three `references/commands.md#<family>-<n>` links and the
   two `docs/installation.md#…` links — GitHub slug rules, lowercase, punctuation
   dropped.
5. `docs/assets/brand/olorin-lockup-stacked.svg` exists, or the lockup block was
   not added.
6. Nothing in the README duplicates a fenced block that exists verbatim in
   `docs/cli-examples.md` (spot-check the five kept documents — all are
   abbreviated with `…`, which the canonical file never is).

## 12. Open questions for the coordinator

1. **`olor migrate` in Install vs Development.** Planned in both: `make install`
   (development path) and a bare `olor migrate` after a manual `cargo install`.
   Confirm binary distribution is source-only, so Install is the source path.
2. **Family counts in §6.** Keep the ten counts (drift-prone, but the drift is the
   signal) or drop them for a bare link. Plan keeps them.
3. **Test count.** Plan removes the "456 tests" claim from the README entirely.
   Say if the release note will carry it instead.
4. **Optional drift guard.** A `make check-docs` target that compares the family
   names in §6 against `olor --help` would catch the failure mode that caused this
   rewrite. Out of scope for the README change; note as a follow-up if wanted.
