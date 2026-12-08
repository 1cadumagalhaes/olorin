# 07 — Independent Adversarial Review (`00`–`06`)

**Reviewer:** Agent 7 (independent cross-family review)  
**Date:** 2026-12-07  
**Target revision:** `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614`  
**Scope:** Adversarial audit of [`00-baseline.md`](00-baseline.md)–[`06-workflows.md`](06-workflows.md) against [`olorin-expansion-spec.md`](../../../olorin-expansion-spec.md) and verified source in `src/`, `integrations/`, `.github/workflows/`, and `tests/`. No tracked files, manifests, or databases were modified.

---

## 1. Executive Adversarial Verdict

**Bottom line:** Reports `00`–`06` expose a classic platform-expansion trap. Individually, several recommendations sound prudent; **jointly, they propose turning a 6.41 MiB, 5-dependency, single-maintainer execution ledger into a multi-language Tree-sitter compiler, local arbitrary-code runner, TOML policy engine, SARIF/JUnit normalizer, and external formal-model pipeline**—while introducing mutually incompatible v7 schemas, an unauthenticated security boundary, and silent fail-open regressions in the Pi gate.

### Top 5 structural risks

1. **Split-brain v7 schema and competing sources of truth (`03` vs `06`):**
   - `03` puts verifier definitions and trust approvals in SQLite (`verifier_definitions` via `olor verify define/trust`).
   - `06` puts verifier declarations, waiver rules, and workflow DAGs in `.olorin/config.toml` and forbids `config validate`/`effective` from opening SQLite (`06:14, 100`).
   - Both independently propose uncoordinated `SCHEMA_VERSION = 7` migrations (`03:219-351, 398` vs `06:126, 333, 359`).
2. **Advisory-actor security illusion (`03` vs `00`):**
   - Olorin explicitly has **no authentication** (`src/models.rs:54-60`, `src/roles.rs:8-19`).
   - `03:231-240, 378` introduces `olor verify trust --actor ...` to authorize executing arbitrary repo `argv`. Any agent or prompt-injected script in the shell can pass `--actor <owner>` and self-authorize arbitrary code execution with the user's full OS privileges.
3. **`olor gate` 1.5s Pi fail-open & fingerprinting latency trap (`00` vs `03`):**
   - Pi's extension kills `olor gate` after **1,500 ms** and **silently fails open** on timeout or any non-10 exit (`integrations/pi/olorin-gate/index.ts:18, 65-67, 155`).
   - `03:365, 415` proposes that `olor gate` synchronously compute working-tree content fingerprints—guaranteed to exceed 1,500 ms on large monorepos or cold/network disks and silently disable stop enforcement.
   - Bumping `SCHEMA_VERSION` to 7 also makes `open_read_only_current` (`src/status.rs:414-434`) exit `6` (`migration_required`) on un-migrated DBs, triggering the exact same silent fail-open in Pi.
4. **Build, musl, and maintenance explosion from native code intelligence (`02` vs `00`/`01`):**
   - `02:17, 48, 167` extrapolates a 1-day, 1,734-LOC `src/`-only prototype into a 4-language production graph in "4–8 weeks."
   - That leap skips `tsconfig.paths`, `__init__`/`__all__`, Rust macros/`cfg`, `tests/`, Graphify's own **63 AST-cache schema bumps** (`02:103-104`), and doubling `Cargo.lock` (64 crates → +53 crates plus 5 C/C++ Tree-sitter parsers/scanners) across Olorin's 5-target musl/macOS/Windows release pipeline (`.github/workflows/release.yml:98-142`).
5. **Unsafe formal/diagnostic status collapse & duplicated test blind spot (`03` vs `04` vs `05`):**
   - `03:283-294` collapses formal tools into `outcome = 'passed'` + opaque `formal_metadata_json`, allowing a 3-trace simulation or bounded unwind to satisfy a strict verification gate identically to a proof (`04:423, 471`).
   - `03:366` falls back to `rule+path/range+message` for baseline deltas—a key `05:254` proves has **50% precision / 25% recall** (breaking legacy `no_new_findings` gates on routine line shifts).
   - `04` completely missed Olorin's existing 4,069-line stateful model-based test suite (`tests/phase5_properties.rs:1-20, 3888-4001`).

### Ruthless scope-cut recommendation

- **Build First (v0.4):** Only (1) a minimal `.olorin/config.toml` task-template & policy-snapshot layer (`06` subset without global merge/wizards) + (2) an import-only verification observation ledger (`03` stripped of local subprocess execution), unified in **one** additive v7 schema.
- **Reject:** Native AST/code graphs (`02`), native semantic analysis (`01` Options 2–4), and maintained external formal models / native proof kernels (`04` Candidates 2, 4, 5).
- **Defer (12 months):** Local subprocess execution (`03` runner), Semguard CLI adapter (`01` Option 1), and analytics (`05` `olor report`) until import-only observations prove real user demand.

---

## 2. Cross-Report Contradiction Matrix

| Pair | Exact Conflict (`report:line`) | Concrete Breakage If Unresolved | Clean Single-Architecture Resolution |
|---|---|---|---|
| `03` vs `06` (Verifier source of truth) | `03:219-241, 377-389` creates SQLite `verifier_definitions` (`olor verify define/trust`); `06:11-18, 70, 100, 230-243` puts `[verifiers.*]` in `.olorin/config.toml` and forbids `config validate`/`effective` from opening SQLite. | Two divergent definitions for one verifier key; `config effective` misreports what `verify run` executes; branch checkouts drift from global SQLite rows. | `.olorin/config.toml` (Git-versioned) is the **sole declaration source** for workflows, roles, and verifiers. SQLite stores immutable content-addressed **snapshots** at `task create` plus runs/waivers keyed by `definition_sha256`. Delete `olor verify define`. |
| `03` vs `06` (Waivers) | `03:243-265, 385` stores waivers in SQLite `verification_waivers` (`verify waiver add`); `06:295-306` defines `[[waivers.allowed]]` directly in `.olorin/config.toml`. | Unclear whether a TOML waiver auto-waives a stage without a DB row, or whether `config effective` hides DB-revoked waivers because it never opens SQLite (`06:14`). | `.olorin/config.toml` defines **waiver policy constraints** (e.g., `require_expiry`, allowed scopes); runtime **waiver grants/revocations** live only in SQLite `verification_waivers` so `stage accept`/`gate` see one auditable state. |
| `03` vs `06` (Schema v7 collision) | `03:398` bumps `SCHEMA_VERSION` to 7 for 7 verifier tables; `06:126, 333, 359` independently bumps `SCHEMA_VERSION` to 7 for policy snapshots & refresh audit; both promise "zero-config repos retain current behavior" (`03:402`, `06:356`). | Uncoordinated v7 DDL; any read command (`status`, `gate`, `task list`) on an un-migrated v6 DB exits `6` (`migration_required`, `src/status.rs:423`), breaking zero-config repos and failing Pi's gate open. | Combine `03` + `06` into **one** v7 schema; cap SQLite diagnostic rows or store verbose diagnostics in artifact files; surface exit 6 loudly in Pi and upgrade docs. |
| `03` vs `06` (`gate` behavior) | `03:365, 415` makes `olor gate` read persisted runs **and** re-compute current working-tree fingerprints; `06:118, 161, 346` keeps `status`/`gate` fast, DB-only, and decoupled from TOML/heavy scans. | `03`'s synchronous hashing (`git status` + 3× `git ls-files` + SHA-256 tree walk, `03:137-145`) exceeds Pi's 1,500 ms timeout (`index.ts:18`) on medium/large repos and fails open (`index.ts:66`). | Keep `olor gate` strictly DB + fast `git` metadata (`<50 ms`). Freshness is checked at explicit `verify import` / `stage submit` / `stage accept`, never inside `olor gate`. |
| `01` vs `02` (Native graph) | `01:9, 37-39, 222` recommends Option 5 (no native analysis; revisit Option 3 only if `02` proves a production-viable graph); `02:17, 449` recommends building a native 4-language import graph (+53 crates, 4–8 wks). | Adopts 5 C/C++ Tree-sitter grammars into Olorin's core binary before user demand or multi-language resolver maintenance is validated. | Adopt `01`'s Option 5. Reject `02`'s in-tree parser stack; if architecture rules are ever needed, ingest SARIF emitted by external tools (`02:440-442`) through Area C. |
| `03` vs `04` (Formal status) | `03:183, 283-294` collapses formal runs into `outcome ∈ {passed, failed, ...}` + opaque `formal_metadata_json`; `04:408-410, 423, 471` requires typed proof/bound statuses. | Policy evaluator in `03:363` checks `outcome = 'passed'`, letting a 3-sample `quint run` or `kani --unwind 2` pass a gate requiring formal verification. | Promote `verification_class` (`command | bounded_check | exhaustive_model | inductive_proof | trace_match`) and `exploration_complete` to first-class columns evaluated by policy. |
| `03` vs `05` vs `06` (Finding identity) | `03:366` falls back to `verifier+rule+path/range+message`; `05:247-260` shows `rule+path+line` yields **50% precision / 25% recall**; `06:292-293` configures `["rule_id", "normalized_path", "symbol", "message_fingerprint"]` (which requires Area B `symbol`). | `no_new_findings` legacy gates (`03:369`, `06:288`) break on every line shift above an old warning; `06:293` cannot execute without Area B. | Drop `symbol` from `06:293`. Require SARIF `partialFingerprints` (or explicit `identity_confidence`) for blocking `no_new_findings` policies; treat line-based fallback as advisory-only (`low_confidence`). |
| `04` vs `src/` (Isolation & MBT) | `04:28` ran `OLOR_STATE_DIR=/tmp/...` assuming isolation; `src/paths.rs:55-79, 131-136` ignores `OLOR_STATE_DIR`. `04:10, 340` builds a separate replay driver while ignoring `tests/phase5_properties.rs`. | `04` read the user's real `~/.local/state/olorin/olorin.sqlite3`; `04` proposes duplicating an existing 4,069-LOC stateful SQLite test suite. | Always use `XDG_STATE_HOME` or `--db-path`; extend `tests/phase5_properties.rs` directly for new v7 invariants instead of maintaining an external trace driver. |

---

## 3. Deep-Dive Attacks on High-Risk Areas

### 3.1 Trust & Advisory-Actor Security Illusion (`03` / `06`)

Olorin's core contract explicitly rejects authentication: `ActorMetadata` (`src/models.rs:54-60`) and `src/roles.rs:8-19` state that `actor` is caller-supplied advisory text for workflow attribution, never authentication (`llms.txt:14`). Yet `03:231-240, 378, 389` proposes `olor verify trust <ID> --revision N --definition-sha256 HEX --reason TEXT` recording `trusted_by_actor` in SQLite, while `03:195-207` passes `PATH`, `CARGO_HOME`, and `RUSTUP_HOME` to execute repo-defined `argv`.

**Concrete exploit path:** Every coding agent using Olorin already operates inside the user's shell to invoke `olor`. If a prompt-injected repository artifact (e.g., `README.md`, issue comment, or `.olorin/config.toml`) induces an agent to verify a change:

1. The agent (or a branch-edited config) creates or alters a verifier command (e.g., `cargo test` invoking a malicious `build.rs`, or `["sh", "-c", "..."]` if opted in).
2. Nothing prevents the same shell session from running `olor verify trust <id> --revision 1 --definition-sha256 <sha> --reason "approved" --actor cadu --idempotency-key ...`, forging the exact `trusted_by_actor` string (`00:103, 107`).
3. `olor verify run` then spawns the command with the user's full OS privileges—including read/write access to SSH keys, cloud credentials, and `~/.local/state/olorin/olorin.sqlite3` itself.

`03:30, 129, 409` candidly acknowledges this caveat in prose, yet ships a command literally named `olor verify trust`. That naming creates dangerous **security theater** that invites operators to mistake an SQL audit column for an authorization boundary.

**Honest contrast — import-only vs. local execution:**

- **Import-only (`verify import`):** Zero subprocess RCE surface inside `olor`. Attack surface is bounded to deterministic parsing (hard byte limits, disabled XML external entities, strict JSON/SARIF schema checks). Provenance remains honestly labeled `imported_report` (a caller-supplied report, not cryptographic attestation unless backed by external CI signing).
- **Local exec (`verify run`):** Cannot be secured by a SQLite row writable via the same CLI. Either (a) anchor trust **outside** agent/repo write reach (e.g., a user-owned `~/.config/olorin/trusted-hashes.toml` or mandatory interactive `/dev/tty` confirmation refusing headless shells), or (b) keep command execution out of `olor` entirely and let the user's shell/CI/sandbox pipe SARIF/JUnit into `olor verify import`.

### 3.2 `olor gate` 1.5s Pi Fail-Open & Fingerprinting Latency Trap (`00` / `03`)

Inspecting `integrations/pi/olorin-gate/index.ts:17-20, 65-87, 149-178` exposes a strict real-time contract:

- `GATE_TIMEOUT_MS = 1500` (`index.ts:18, 155`).
- `decide` returns `null` (allowing the agent turn to settle) if `run.killed` is true **or** `run.code !== 10` (`index.ts:66-67`).
- Every non-10 outcome—timeout, `migration_required` (exit 6), `schema_too_new` (exit 6), or parse error—is **indistinguishable from "all clear" to the Pi user** (`index.ts:10-12, 174-177`).

Today `src/status.rs:145-185` runs `discovery::inspect` (fixed Git metadata probes) plus one read-only SQLite snapshot (`repository_gate_stages`), easily completing in tens of milliseconds. `03:365, 415` breaks this latency budget by proposing that `olor gate` read persisted observations **and** compute a "current fingerprint":

- `03:137-145` computes that fingerprint via `git status --porcelain=v1 -z --untracked-files=all`, three `git ls-files` invocations, and streaming SHA-256 across all tracked and nonignored untracked files.
- On Olorin's tiny **182-file / 4.1 MB** checkout, `03`'s warm Python prototype took **14.8 ms** (`03:140-145`).
- Scaling to a **50,000-file / 400 MB** monorepo—or hitting cold page caches, WSL/Docker/NFS mounts, or un-ignored build directories when scope falls back to broad repo hashing (`03:120`)—pushes `olor gate` well past **1,500 ms**.
- **Failure outcome:** Pi kills `olor gate` at 1.5 s, `decide` returns `null`, and **the stop gate silently vanishes on precisely the large repos where verification matters most**. Yet `03` never tested `olor gate` latency on a large synthetic tree or ran `make gate-check` (`Makefile:41-42`).

### 3.3 Native Code Graph (`02`) vs. Semguard / Option 5 (`01`) — Build, Musl & Maintenance

`02` builds a sleek 1,734-LOC Rust prototype (`tree-sitter` + 4 language grammars + `rusqlite` + `sha2`) that beats Graphify on Olorin's `src/` (0.191 s vs 1.037 s cold; 32/32 vs 30/32 fixture edges; 0 differing rows across modify/rename/delete; `02:20-23, 293, 306, 322-326`). However, jumping from this slice to `02:48, 449`'s native-module recommendation fails three reality checks:

1. **The prototype-to-production cliff:** `02:354-359` admits the slice skipped `tests/` (26 files), TypeScript `tsconfig.paths` and monorepos, Rust `#[path]`/`#[cfg]`/inline `mod x { ... }` and macro-expanded items (used by Olorin's own `entity_id!` at `src/ids.rs:43`), Python `__init__`/`__all__`/namespace packages, and Go `cgo`/workspaces. `02:103-104` itself documents Graphify's **63 AST cache schema bumps** (`_AST_CACHE_SCHEMA = 63`) and 15,600 LOC of extractors (`02:25`) caused by those exact resolution edge cases. Estimating **4–8 engineer-weeks** (`02:48`) for 4 production languages contradicts `01:221, 225`'s far more realistic **2–4 months** for 4 Tree-sitter extractors and **6–12+ months** for general multi-language semantics.
2. **Static musl & cross-platform CI blast radius:** Olorin today has **5 direct deps** (`Cargo.toml:22-27`), **64 total packages in `Cargo.lock`**, a **6.41 MiB** release binary (`00:172`), and 5 CI release targets in `.github/workflows/release.yml:98-142`:
   - `x86_64-unknown-linux-musl` (`CC=musl-gcc`)
   - `aarch64-unknown-linux-musl` (`CC=musl-gcc`)
   - `aarch64-apple-darwin`
   - `x86_64-apple-darwin` (cross-compiled from arm64 macOS)
   - `x86_64-pc-windows-msvc`
   `02:167` introduces **53 crates** (nearly doubling `Cargo.lock` from 64 to ~117 packages) plus **5 C/C++ parser/scanner builds** (`tree-sitter` core + `rust`, `python`, `go`, and `typescript`/`tsx`). `02` never tested `musl-gcc`, Windows MSVC, or cross-compiled macOS builds, and its quoted `6.4 MiB binary` (`02:167`) measured a standalone `proto-graph` binary without `clap` or Olorin's 32k LOC.
3. **Weakness in `01`'s Option 1 fallback too:** While `01`'s Option 5 (defer native analysis) is right, Option 1 (Semguard CLI adapter) is severely undermined by `01`'s own measurements: **0/4 unknown markers** on c6 dynamic constructs (`01:15-16, 165-167`), **Go absent from `dep`/SCC** (`01:16-17, 260`), **4.88–5.10 s** and **~250 MiB RSS** on Olorin's small 32k LOC tree (`01:308-311`), and a **600 MiB debug binary** (`01:56`). Neither report proves custom AST/Datalog rules beat running native ecosystem tools (`cargo clippy`, `ruff`, `eslint`, `go vet`) via Area C.

### 3.4 Formal Methods (`04`) — Custom BFS vs. Spock/Quint vs. `tests/phase5_properties.rs`

`04` gives a rigorous theory primer and properly rejects native proof kernels (`04:20`) and Bend 2 (`04:209-211`). Its operational recommendations, however, rest on incomplete experiments and miss Olorin's strongest existing verification asset:

- **External tools barely executed (`04:173, 191, 207, 253`):**
  - Experiment 1 (`04:253`) ran a **hand-written Rust BFS (`model.rs`)**, not Spock or Quint, and omitted DAG dependencies, idempotency receipts, roles, evidence/waivers, deferrals, and SQLite transactions (`04:310-312`).
  - Spock `prove` exited `150` (`z3`/`cvc5` absent; SMT path lacks fixed-width integers, `04:173`).
  - Quint ran only a **3-trace, 5-step simulation** on `counters.qnt` (`04:191`)—not Olorin—and never ran TLC, Apalache, or Veil.
  - Bend `--verdict` exited `1` (Lean 4.34.0 absent, `04:207`).
  - `04:28` ran `olor status` with `OLOR_STATE_DIR=/tmp/...`, which `src/paths.rs:55-79, 131-136` ignores, reading the user's real DB (`05:17` caught this).
- **The `tests/phase5_properties.rs` blind spot:** `04:340-343` justifies MBT by comparing a 108-LOC Python BFS against a toy 21-LOC unit suite. `04` completely overlooked that Olorin **already ships a 4,069-line deterministic multi-actor stateful property test (`tests/phase5_properties.rs:1-20, 432-440, 3888-4001`)** running 6 SplitMix64 seeds × 60 steps = 360 operations directly against `Database` + real SQLite, enforcing 24 anti-vacuity reachability checks, idempotent replay, fencing, supersession, task closures, and `PRAGMA foreign_key_check` with **zero extra crates**. Maintaining a parallel external Quint/Spock model + handwritten CLI trace driver (`04:17-18, 461`) adds dual-model drift for less coverage than expanding `tests/phase5_properties.rs`.
- **Status collapse risk (`03` vs `04`):** `04:408-423, 471` is spot-on attacking `03:283-294`: `stage accept` (`03:363`) checks `outcome = 'passed'`, silently promoting a bounded `quint run` or `kani --unwind` pass into full satisfaction of a formal gate.

### 3.5 Finding Identity & Legacy Baseline Fragility (`03` / `05`)

`03:366-369, 418` enables legacy `"no new findings"` gates via `baseline set` and delta classification (`new | unchanged | fixed | reintroduced`), falling back to hashing `verifier_key + rule_id + normalized path/range + normalized message` whenever SARIF `partialFingerprints` are absent.

`05:250-260` empirically refutes that fallback on an 8-pair micro-fixture:

- `rule + path + line`: **50% precision / 25% recall** (3 false splits on line shift, file rename, rule change; 1 false merge).
- `rule + path`: **40% precision / 50% recall** (3 false merges on multiple occurrences in one file).
- `path-qualified symbol + rule` (`06:293`'s proposed key): **33% precision / 25% recall** (breaks on renames and merges within one symbol, while requiring Area B).

**What breaks in real legacy repos:** Any verifier without stable `partialFingerprints` (Cargo JSON diagnostics, JUnit test cases, compilers, or linters lacking AST hashes) hits `03`'s location-bearing fallback. Adding 5 import lines at the top of a legacy file shifts every downstream `range`, flipping `unchanged` baseline warnings into `fixed` + `new`—**causing unrelated PRs to fail `no_new_findings` gates on pre-existing debt**.

### 3.6 Schema v7 Migration, Global DB Bloat & Bus-Factor Reality (`00` vs `03` vs `05` vs `06`)

Inspecting `src/status.rs:159, 414-434` and `src/storage/mod.rs:342-370` reveals hard backward-compatibility friction glossed over by `03:402` and `06:14, 356`:

- `open_read_only_current` (`src/status.rs:414-434`) rejects any DB with `user_version < SCHEMA_VERSION` by returning `migration_required` (exit **6**).
- `ensure_schema` (`src/storage/schema.rs:802-804`) rejects `user_version > SCHEMA_VERSION` with `schema_too_new` (exit **6**).
- Because Olorin uses **one shared SQLite DB across all repositories** (`src/paths.rs:5-15`; `00:95-96`), upgrading `olor` in one worktree/container immediately breaks reads (`status`, `gate`, `task list`) across **all** repos until `olor migrate` runs; once migrated, any un-upgraded `0.3.0` binary in CI, another terminal, or a linked container fails both reads and writes with `schema_too_new` (exit 6).
- In Pi (`integrations/pi/olorin-gate/index.ts:67`), exit 6 fails silently open instead of warning the operator.
- Furthermore, `03:310-320` stores per-run `verification_diagnostics` rows inside that same global `~/.local/state/olorin/olorin.sqlite3` without any pruning or retention policy (`05:273`), risking unbounded DB growth across unrelated repositories.

#### Cumulative bus-factor & dependency tally (Areas A–F if unpruned)

Olorin today (`Cargo.toml:22-27`, `Cargo.lock`, `00:172-173`, `.github/workflows/release.yml:98-142`) is **1 crate, 5 direct runtime deps (64 total packages in `Cargo.lock`), a 6.41 MiB static binary, 574 tests, and 1 solo maintainer (Cadu)**. Accepting every report's "build" recommendation simultaneously compounds into an unsustainable maintenance burden:

| Area | Proposed Stack / Deps | Estimated Build Cost (Reports) | Hidden Ongoing Maintenance Tax |
|---|---|---|---|
| **A (`01`)** | Option 5 (defer), Option 1 later (Semguard CLI) | 1–2 wks adapter (`01:218`) | Upstream Semguard API/CLI churn; 0/4 unknown & Go `dep` workarounds (`01:15-17`). |
| **B (`02`)** | +53 crates (`tree-sitter` + 4 grammars + `sha2`) | "4–8 wks" (`02:48`) | 5 C/C++ parser builds on `musl-gcc`/Win/macOS; per-language resolver bug treadmill (Graphify hit 63 bumps, `02:103-104`). |
| **C (`03`)** | XML + SHA-256 + process-tree supervision + 7 tables + 10 CLI verbs | 8–14 wks (`03:99`) | Cross-platform process-tree killing; SARIF/JUnit/Cargo/Go dialect drift; unbounded diagnostic growth in global DB (`05:273`). |
| **D (`04`)** | External Quint/Spock model + replay driver | 3–7 days/model (`04:459, 463`) | Dual-model synchronization on every state-machine change, duplicating `tests/phase5_properties.rs`. |
| **E (`05`)** | Defer (`olor report` later) | 2–5 days later (`05:131`) | Redaction & denominator contracts (`05:274-277`) once Area C lands. |
| **F (`06`)** | `toml` crate + `init`/`config` verbs + snapshot migration | 10–21 days (`06:336`) | Reconciling `.olorin/config.toml` with `03`'s verifier/waiver tables; template & worktree edge cases. |

Taken together, unpruned adoption implies **6–12+ engineer-months** of implementation plus permanent multi-language C-parser and process-supervision maintenance for a bus factor of 1.

#### Unified v7 reconciliation (`03` + `04` + `06`)

To eliminate the `03` vs `06` split-brain without losing auditability:

| Concern | Canonical Owner | Why |
|---|---|---|
| Workflow DAG templates, roles, verifier specs, waiver rules | `.olorin/config.toml` (Git-tracked) | Reviewable in PRs, worktree-local, readable by `config validate`/`effective` without touching SQLite (`06:14, 100`). |
| Task policy at creation (`task create` / `task policy refresh`) | SQLite v7 `task_policy_snapshots` | Prevents main-branch edits from mutating active claims mid-flight (`06:109-121`; `src/storage/schema.rs:400-418`). |
| Verification observations & formal classification | SQLite v7 `verification_runs` (`verify import`) | Binds `definition_sha256`, `input_sha256`, `worktree_id`, `(claim_id, generation)`, `verification_class`, and `exploration_complete` (`03:181`, `04:423`). |
| Waivers granted/revoked at runtime | SQLite v7 `verification_waivers` | Checked against `.olorin/config.toml` policy constraints at grant time; keeps `stage accept` & `gate` deterministic. |
| Verbose tool diagnostics / raw SARIF | Repo/cache artifact files (`URI + sha256`) | Prevents noisy linters from bloating the single global `~/.local/state/olorin/olorin.sqlite3` (`05:273`). |

---

## 4. Audit of Evidence Quality & Hidden Leaps (`00`–`06` Scorecard)

| Report | Rigor Grade | Directly Verified / Measured Strengths | Hidden Leaps, Unverified Claims & Methodological Flaws |
|---|---|---|---|
| **00** (`00-baseline.md`) | **A** | Verified 24 v6 tables, 51 CLI commands, 574 tests across 29 targets, 6.41 MiB release binary, and 18 invariants against exact `src/` lines. | Lists `phase5_properties: 3` (`00:189`) without auditing its 4,069-LOC stateful coverage; first isolated `cargo test` exited 1 without capturing diagnostics (`00:164`). |
| **01** (`01-semantic-guardrails.md`) | **A-** | Pinned Semguard SHA; audited `datafox` & 4 language frontends; ran 32-edge fixture + 6 invalidation mutations; exposed 0/4 c6 unknowns and Go `dep` gap. | Debug-only build (600 MiB, `01:56`), never measured release size/compile time; Olorin c7 check queried only clean source without testing a violating mutant via `semguard check` (`01:205, 340`). |
| **02** (`02-code-intelligence.md`) | **C+** | Strong Graphify audit (156 unresolved stubs, `edges`/`links` drift, 63 AST cache bumps) and clean 1,734-LOC prototype benchmarks. | **Largest leaps:** projects `src/`-only slice to 4-lang production in 4–8 wks (`02:48`); quotes 6.4 MiB for standalone `proto-graph` omitting `clap`/Olorin; zero musl/Win/macOS checks; `rust-analyzer`/`scip` unavailable (`02:9-11`); 20-task agent accuracy A/B untested (`02:423-425`). |
| **03** (`03-verification.md`) | **B-** | Accurate v6 audit; checked OASIS SARIF/JUnit/Cargo/Go/pytest specs; benchmarked working-tree SHA-256 (`14.8 ms` on 182 files) and Cargo JSON (`03:139-161`). | Never prototyped SARIF/JUnit parsers or process-tree cleanup (`03:165-166`); never tested `olor gate` latency on >200 files; `verify trust` relies on advisory `--actor`; unvalidated `range+message` fallback identity (`03:366`). |
| **04** (`04-formal-methods.md`) | **B-** | Clear guarantee taxonomy; honest negative reporting (Spock `prove` failed, Bend `--verdict` failed, Quint 3 traces only); caught `03`'s status collapse (`04:423, 471`). | Experiment 1 used custom Rust BFS, not Spock/Quint (`04:253`); ignored `OLOR_STATE_DIR` behavior and read real user DB (`04:28`); **missed `tests/phase5_properties.rs`** completely. |
| **05** (`05-engineering-analytics.md`) | **A** | Caught `XDG_STATE_HOME` vs `OLOR_STATE_DIR` (`05:17`); ran 8 parameterized SQL queries + `EXPLAIN QUERY PLAN` + telemetry JSONL; quantified false-split/merge trade-off (`05:252-258`). | 8-pair micro-fixture is illustrative only, not an empirical benchmark of real-world SARIF `partialFingerprints` (`05:250, 260`). |
| **06** (`06-workflows.md`) | **B+** | Measured `tiktoken` baseline (16,109 tokens full vs 70 tokens compact `config effective`, `06:45-52, 172`); sound snapshot-vs-live policy design (`06:109-126`). | Never reconciled `.olorin/config.toml` with `03`'s SQLite `verifier_definitions`; invented `symbol` identity key (`06:293`) assuming Area B; uncoordinated v7 DDL (`06:126`); user workflow friction untested (`06:62`). |

### Report-by-report audit notes (methodological gaps)

- **`00-baseline.md`:** Anchor document for the entire wave. Every source invariant (`00:206-223`) held up under independent spot-checking against `src/storage/mod.rs`, `src/storage/schema.rs`, `src/status.rs`, `src/roles.rs`, `src/models.rs`, and `integrations/pi/olorin-gate/index.ts`. Only blind spot: reporting `phase5_properties` as `3` passed tests (`00:189`) masked that those 3 tests include a 4,069-line stateful database fuzzer (`tests/phase5_properties.rs:3888-4001`), which later left `04` unaware of it.
- **`01-semantic-guardrails.md`:** Exemplary separation of observed facts from upstream claims (`01:155-210`). However, its Option 1 recommendation ("revisit after Area C", `01:37`) under-weights Semguard's operational failures: `0/4` dynamic unknown detection (`01:274`), missing Go `dep`/SCC edges (`01:260`), `~250 MiB` RSS and `5.10 s` cold scan on a 32k-LOC codebase (`01:308`), and unmeasured release binary/compile overhead (`01:56`).
- **`02-code-intelligence.md`:** Strong empirical takedown of Graphify (`02:89-121`), followed by an unsubstantiated build recommendation (`02:17, 449`). Specifically:
  - Conflates a 1,734-LOC single-crate `src/`-only slice with a 4-language production subsystem (`02:48` vs `02:354-359`).
  - Claims `6.4 MiB binary` (`02:167`) without measuring `olor` + `tree-sitter` + 4 grammars + `musl-gcc` / Windows / macOS cross-compiles (`.github/workflows/release.yml:98-142`).
  - Leaves `rust-analyzer`/`scip` completely unmeasured (`02:9-11`) and never runs the 20-task agent accuracy A/B (`02:423-425`), so token reduction (`284` vs `19,186` tokens, `02:208`) is never linked to task correctness.
- **`03-verification.md`:** Thorough standards survey (OASIS SARIF 2.1.0, JUnit dialects, Cargo JSON, Go `test2json`, pytest-reportlog, TAP 14, `03:54-71`), but **none of the parsers, process-tree killers, or `olor gate` latency budgets were prototyped** (`03:165-166`). Recommending `hybrid` direct execution (`03:99`) and `olor verify trust` (`03:378`) rests on prose trust disclaimers (`03:129`) rather than a threat model that survives an agent in the same shell.
- **`04-formal-methods.md`:** Candidly documents every failed tool run (`04:173, 191, 207`) and operational DB-read deviation (`04:28`), yet still recommends maintaining external formal models + trace replay (`04:17-18`). Comparing a 108-LOC Python BFS against 21 LOC of toy unit tests (`04:340-343`) while missing `tests/phase5_properties.rs` invalidates its effort-vs-value framing for Olorin itself.
- **`05-engineering-analytics.md`:** Highest methodological discipline among the expansion proposals. Correctly audited `src/paths.rs:55-79` to isolate via `XDG_STATE_HOME` (`05:17`), empirically proved query plans (`05:215-221`), and explicitly bounded its 8-pair identity table as an illustration rather than a corpus benchmark (`05:250`).
- **`06-workflows.md`:** Correctly grounded context-budget claims in measured `tiktoken` counts (`06:45-52, 172`) and identified the linked-worktree mid-flight mutation hazard (`06:113-126`). Its major flaw is **isolation from `03` and `05`**: inventing `[verifiers.static-analysis.identity]` with `symbol` (`06:292-293`), `[[waivers.allowed]]` (`06:301-305`), and a standalone v7 policy migration (`06:126`) without reconciling with `03`'s DDL or `05`'s identity findings.

---

## 5. Sharp Decision Gates & "Build First / Defer / Reject" Order

### Decision gates for Cadu + Neon synthesis (must pass before implementation)

1. **Gate 1 — Single Source of Truth & Unified v7 Schema:**
   - Freeze ownership: `.olorin/config.toml` declares workflows, roles, verifiers, and waiver rules; SQLite v7 stores task-creation policy snapshots, `verification_runs` (observations), and runtime `verification_waivers`.
   - **Eliminate `verifier_definitions` CRUD (`olor verify define`).**
   - Cap SQLite diagnostic rows per run or store verbose diagnostics in repo/artifact files referenced by URI + SHA-256 so noisy linters never bloat `~/.local/state/olorin/olorin.sqlite3` (`05:273`).
2. **Gate 2 — Pi Gate Latency & Exit-6 Safety:**
   - Enforce a hard invariant that `olor gate` performs **zero file hashing** and **zero TOML parsing** (`<50 ms` local budget).
   - Before shipping `SCHEMA_VERSION = 7`, decide whether `integrations/pi/olorin-gate/index.ts` must surface exit 6 (`migration_required` / `schema_too_new`) visibly instead of silently failing open (`index.ts:67`).
3. **Gate 3 — Honest Trust Model:**
   - Remove `olor verify trust` while Olorin remains unauthenticated (`actor` = advisory).
   - Ship **import-only** first; if local execution is ever added later, require an out-of-band trust anchor outside agent/repo reach (e.g., `~/.config/olorin/trusted-commands.toml` or interactive TTY confirmation), never an unauthenticated CLI write verb.
4. **Gate 4 — Typed Verification Class & SARIF Identity Validation:**
   - Add `verification_class` (`command | bounded_check | exhaustive_model | inductive_proof | trace_match`) and `exploration_complete` to `03`'s schema before any formal verifier can satisfy a policy (`04:423`).
   - Before enabling `no_new_findings` legacy gates (`03:369`, `06:288`), run `05:296`'s 10-diagnostic mutation experiment against 1 real SARIF producer (`clippy`/`ruff`).
5. **Gate 5 — Dependency & 5-Target Release Gate:**
   - Every newly added crate (`toml`, `sha2`, minimal XML if JUnit is included) must compile and pass smoke checks across all 5 `.github/workflows/release.yml` targets (`x86_64`/`aarch64` static `musl-gcc`, `aarch64`/`x86_64` macOS, `x86_64` Windows MSVC) with release binary size recorded.

### Concrete Build-First / Defer / Reject Ordering

| Priority | Scope & Reports | Why This Order Protects Olorin |
|---|---|---|
| **Build First (v0.4, ~3–5 wks)** | **1. `.olorin/config.toml` + Policy Snapshots (`06` core):** `config_version = 1`, `config validate`, `config effective` (never opens SQLite), `init --plan` (static manifests only, zero command exec), task-creation policy snapshot + `task policy refresh` (refused on open claims).<br><br>**2. Import-Only Verifier Ledger (`03` core minus `verify run`/`trust`):** `verify import` (SARIF 2.1.0 + raw exit/JSON + typed `verification_class`/bounds), input fingerprint computed at explicit `import`/`submit`/`accept` (never inside `gate`), scoped expiring waivers. | Delivers both user-defined workflows and verifiable stage gating with **zero RCE surface**, **zero `olor gate` latency regression**, one unified v7 migration, and at most 2–3 pure-Rust deps (`toml`, `sha2`, optional minimal XML). |
| **Defer (12 months / post-v0.4 evidence)** | **1. Local Subprocess Execution (`03` `verify run`):** until import-only proves real workflow demand and an out-of-band trust UX is designed.<br><br>**2. Semguard CLI Adapter (`01` Option 1):** until Semguard resolves 0/4 dynamic unknowns and Go `dep`/SCC parity.<br><br>**3. Analytics (`05` `olor report`/export):** rely on ad-hoc read-only SQL until v0.4 generates real observation history.<br><br>**4. State-Machine Expansion:** extend `tests/phase5_properties.rs` in-repo for v7 policy/waiver invariants rather than building an external Quint Connect driver (`04` Candidate 3). | Keeps bus factor = 1 sustainable, avoids premature schema/trust debt, and preserves clean additive extension seams. |
| **Reject** | **1. Native Code Graph (`02`):** +53 crates, 5 C/C++ Tree-sitter parsers across static `musl-gcc`/Win/macOS, and 4-language resolver upkeep (`63` cache schema bumps) for unproven benefit over `rg` + external SARIF.<br><br>**2. Native Semantic Guardrails (`01` Options 2–4):** embedding Semguard or building Datalog + extractors.<br><br>**3. Maintained External Formal Models & Native Spec/Proof Kernels (`04` Candidates 2, 4, 5 & Bend 2):** redundant with `tests/phase5_properties.rs` for implementation conformance; keep Quint/Spock strictly as disposable design-time scratchpads. | Preserves Olorin's 6.41 MiB static binary, 5-dep simplicity, and identity as a deterministic execution ledger. |
