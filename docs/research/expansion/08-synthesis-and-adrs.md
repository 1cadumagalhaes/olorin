# 08 — Synthesis and Architecture Decision Records

**Status:** synthesis of research `00`–`07`; authoritative decision input for the v0.4 implementation plan and for the future `olor-graph` companion repository.
**Date:** 2026-12-07 · **Target revision:** `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614` (`olorin 0.3.0`, storage schema v6, JSON envelope `schema_version: 1`).
**Deciders:** Cadu + Neon. **Inputs:** [`00-baseline.md`](00-baseline.md) … [`07-review.md`](07-review.md), [`olorin-expansion-spec.md`](../../../olorin-expansion-spec.md), `Cargo.toml`, `llms.txt`, `src/`, `tests/`, `.github/workflows/release.yml`, `integrations/pi/olorin-gate/index.ts`.
**Authority:** this document records decisions already taken; it does not reopen them. §2 records every resolved conflict and every point where a decision departs from `07`'s recommendation, with the reason.

Baseline that constrains every decision (source-verified in `00`): 5 direct runtime dependencies (`Cargo.toml:22-27`), 64 packages in `Cargo.lock`, one `olor` binary of **6,724,968 bytes (6.41 MiB)** (thin LTO, stripped), **24** `STRICT` tables at `SCHEMA_VERSION = 6` (`src/storage/mod.rs:90`), 51 leaf subcommands, **574 tests across 29 targets**, 68,079 Rust lines (33 `src/` files, 26 integration test files), one user-level database shared by every repository (`src/paths.rs:4-15`), bus factor 1.

---

## 1. Executive Summary and Final Disposition (Areas A–F)

v0.4 ships **one additive schema version (v7), one declaration file (`.olorin/config.toml`), one observation contract (`verification_runs`), and two verification entry points (`verify import`, `verify run`)**. It adds no parser stack, no Datalog engine, no solver, no daemon, and no analytics module. Code intelligence is not built in `olor`: it is chartered as a separate repository/binary (`olor-graph`) that talks to `olor` only by emitting SARIF 2.1.0 into `verify import`.

| Area | Reports | Final disposition | Decided scope | Decisive evidence |
|---|---|---|---|---|
| **A. Semantic guardrails / policy engine** | `01`, `07` | **Reject native analysis in core · Defer Semguard adapter** | Core owns acceptance policy only: required verifiers, class ceilings, waiver enforcement, freshness. No AST extraction, no Datalog, no embedded Semguard. | 32/32 direct `use` edges but **0/4** dynamic unknowns and Go missing from `dep`/SCC → 18/24 (75%) positive coverage (`01:15-17, 251-280`); 36,577 refs in **4.88 s / 247.3 MiB** and 600 MiB debug binary (`01:56, 308-311`); 6–12+ months for 4-language production (`01:221, 225`). |
| **B. Code intelligence** | `02`, `07` | **Reject in `olor` core · Companion repo later (`olor-graph`)** | Narrow incremental import/module graph with explicit `certainty` and `provenance`; separate rebuildable index DB; SARIF handoff. | Prototype: **0.191 s** cold / **0.059 s** per-file update / **32/32** labelled imports / **3.5 ms** invariant check / 1.85 MB index / 11.4 MB RSS (`02:285-334`). In-core cost: **+53 crates**, 5 C/C++ parser builds, 5-target musl/macOS/Windows pipeline (`02:167`; `.github/workflows/release.yml:98-142`). |
| **C. Verification engine** | `03`, `04`, `05` | **Build in v0.4 — complete hybrid** | Import (SARIF 2.1.0, Cargo build JSON, Go `test -json`, common JUnit subset, raw exit) **and** explicit local `verify run`, one contract, explicit provenance. | v6 `evidence` carries no executor, input digest, outcome or freshness (`03:34-49`); `03`'s own survey pins the formats and the pre/post-hash protocol (`03:54-71, 357-371`); hybrid sized 8–14 engineer-weeks (`03:99`). |
| **D. Formal methods** | `04`, `07` | **Build in v0.4: typed class only · Defer external models · Reject native spec/proof kernel** | `verification_class` + `exploration_complete` first-class; external tools are producers. Extend `tests/phase5_properties.rs` for v7 invariants. | Bounded abstract check: 17,370 states / 43,691 edges / 593,244 fence refusals in 0.085 s, 3 injected defects caught (`04:258-296`); existing suite is **4,069 lines**, 6 seeds × 60 steps = 360 ops, 24 anti-vacuity checks (`tests/phase5_properties.rs:432-440, 3888-3901`). |
| **E. Engineering analytics** | `05` | **Defer 12 months** | No module, no aggregate tables, no `olor report`, no event warehouse. Read-only SQL by operators. | No verifier history exists yet; telemetry is invocation-level and content-free (`00:97, 126`); identity keys without fingerprints score 50%/25%, 40%/50%, 33%/25% (`05:247-258`). |
| **F. Workflows / onboarding** | `06` | **Build in v0.4 — bounded v1** | `config_version = 1` TOML, `config validate|effective` (no SQLite), `init --plan|--apply`, templates, policy snapshot + explicit refresh. | Two DAG paths exist today (`--graph-json`/`--graph-file`, `--simple`) but no template/config layer (`06:23-40`); bounded v1 = 10–21 person-days (`06:326-336`); effective summary is **70 tokens** vs 16,109-token full inventory (`06:45-52, 172`). |

**Net delta accepted for v0.4:** 3 tables, ~10 CLI verbs, 3–4 new direct dependencies, zero new subprocesses outside the explicit `verify run` path, zero change to `olor gate`'s read-only, no-hashing character.

---

## 2. Resolution of the Six RFC §12 Gates and the Five Adversarial Findings

### 2.1 RFC §12 decision gates (olorin-expansion-spec.md:229-242)

| # | RFC question | Resolution | ADR | Evidence / reasoning |
|---|---|---|---|---|
| 1 | Can the state/evidence model support generic verifiers without disruptive change? | Yes — additive v7 only; `evidence` and `findings` semantics untouched; observations get their own tables. | 002, 003 | v6 is additive by construction (`src/storage/schema.rs:4-16, 789-877`); `03` proved v3 `attempts` + `claims` are the correct fence anchor (`03:34-40`). |
| 2 | Which policy semantics belong in core vs configuration? | **Core:** transition invariants, fence/version checks, freshness eligibility, provenance ceilings, class/exploration ceilings, waiver enforcement. **Config:** which verifiers are required, scopes, timeouts, waiver *rules*, templates, roles. | 001, 005 | Acceptance must stay deterministic and non-forgeable-by-config (`00:206-223` invariants 1–18); `06` confined itself to declarative defaults (`06:11-21`). |
| 3 | Does native code intelligence beat existing tools, and can it share facts safely? | Measurably yes **at file/module import level only**; no for symbols/calls; must not live in the ledger binary. | 007 | `02:285-334` (accuracy/perf) vs `02:349-364` (skipped `tests/`, `#[path]`, `tsconfig.paths`, macros) and `01:225` effort. |
| 4 | Is Semguard good enough to rely on, reusable, or worth a native subset? | None of the three for blocking gates today: use as an optional external producer later. | 006 | 0/4 unknown classification is a correctness ceiling, not a polish item (`01:15-17, 251-280`), plus Go `dep`/SCC gap and 247 MiB RSS. |
| 5 | Which formal methods give implementation-linked guarantees at acceptable cost? | External typed producers + the in-repo stateful SQLite suite; no native kernel, no maintained duplicate model. | 005, 008 | `04:258-296` bounded model is useful but samples; `tests/phase5_properties.rs` already exercises real SQLite with zero extra crates (`07:106-120`). |
| 6 | Can analytics and onboarding deliver value without memory or mandatory process? | F: yes, bounded. E: not yet — no observation history exists to analyze. | 001, 009 | `05:5-17`; `06:11-21`. |

`07`'s five decision gates map onto the same decisions: Gate 1 → ADR-001/002, Gate 2 → ADR-004, Gate 3 → ADR-003, Gate 4 → ADR-005, Gate 5 → §6 gate 1.

### 2.2 The five adversarial structural findings from `07`

| Finding (`07:14-33`) | Resolution | ADR |
|---|---|---|
| **F1 — Split-brain v7 schema and two sources of truth** (`03` SQLite `verifier_definitions` + `verify define/trust` vs `06` `.olorin/config.toml`) | Eliminated: config declares, SQLite snapshots and observes, one v7 migration. `verifier_definitions` and `olor verify define` are **not built**. | 001, 002 |
| **F2 — Advisory-actor security illusion** (`verify trust --actor`, unauthenticated) | Eliminated the verb and the claim. Trust Model B: the caller is the authorizer, exactly like `make`/`cargo`/`just`; the tool is documented as observer/stamper, never sandbox. | 003 |
| **F3 — `olor gate` 1.5 s Pi fail-open + fingerprinting trap** | Gate keeps zero hashing and zero TOML parsing; freshness moves to explicit `import`/`run`/`submit`/`accept`; Pi adapter learns to surface exit 6. | 004 |
| **F4 — Build/musl/maintenance explosion from native code intelligence** | Rejected for core; chartered as `olor-graph`, a separate binary/repo with no compile-time coupling. | 007 |
| **F5 — Formal/diagnostic status collapse + duplicated test blind spot** | `verification_class` + `exploration_complete` become typed columns evaluated by policy; `tests/phase5_properties.rs` is extended instead of duplicated. | 005, 008 |

### 2.3 Deliberate departures from `07`'s recommendation (recorded, not reopened)

1. **`07` recommended import-only for v0.4 and deferring `verify run`** (`07:35-42, 222`). **v0.4 ships both.** Reason: `07`'s objection was the *security theater* of `verify trust --actor`, not subprocess execution per se. With the trust verb removed and the tool documented as an observer, `verify run` is the same trust posture as `make`, and splitting it into a later release would force a second schema/contract revision. Residual risk is accepted and bounded by the four guardrails in ADR-003; this is a decision, not evidence that local execution is safe against a malicious repository.
2. **`07` proposed deferring `verification_class` until formal producers exist** (implicit in `07:35-42`). **v0.4 adds the columns immediately.** Reason: adding them later means a second migration on the highest-churn table; policy code that ignores class would have to be rewritten.
3. **`07` kept `06`'s 12-month analytics deferral** — adopted unchanged (ADR-009).
4. **`07`'s "build first" omitted `verify run`'s process supervision** — v0.4 must therefore budget POSIX `setpgid`/`kill(-pgid)` and `#[cfg(windows)]` Job Object work, which `03` never prototyped (`03:165-166`).

---

## 3. Architecture Decision Records

### ADR-001 — `.olorin/config.toml` is the single declaration source

**Status:** Accepted for v0.4 planning.
**Context:** `03` created a SQLite `verifier_definitions` table with `olor verify define` / `verify trust` (`03:219-241, 377-389`); `06` declared `[verifiers.*]`, roles, templates and `[[waivers.allowed]]` in `.olorin/config.toml` and required `config validate`/`effective` never to open SQLite (`06:11-18, 70, 100, 230-243`). Two definitions for one verifier key would make `config effective` misreport what `verify run` executes, and branch checkouts would drift from global rows (`07:16-19`). The ledger is one user-level DB shared across repositories (`src/paths.rs:4-15`), so global declaration rows are also a cross-repo contamination vector.
**Decision:**
1. `.olorin/config.toml`, `config_version = 1`, strict `deny_unknown_fields` on every object, is the **sole declaration source** for workflow DAG templates, roles, verifier definitions and waiver policy rules.
2. Parsed with the pure-Rust `toml` crate + `sha2` for the canonical config digest. No schema registry, no plugin discovery.
3. `olor config validate` and `olor config effective --format=json` are read-only, deterministic, side-effect-free and **never open SQLite**. They report file path, field path and an actionable diagnostic.
4. `olor init --plan` is strictly static manifest inspection — zero repository command execution, zero network, zero auto-registration. `olor init --apply` writes only the reviewed file after explicit confirmation.
5. `olor verify define` and `verifier_definitions` CRUD are **eliminated**; `olor verify trust` is **eliminated** (see ADR-003).
6. Zero-config repositories keep the existing ad-hoc paths unchanged: `task create --simple`, `--graph-json`, `--graph-file`, `stage graph apply`.
**Consequences:** config is reviewable in PRs and worktree-local; a digest without retained resolved bytes is insufficient for audit, so the snapshot stores resolved content, not just a hash (`06:113-126`). A broken config is a hard error, never a silent fallback to ad-hoc. **Risks:** TOML adds a parser dependency and a second file format beside JSON; templates can encode bad process defaults — hence no mandatory template.
**Verification criteria:** `cargo tree` shows `toml`/`sha2` only; `config validate` on a typo'd key exits `usage` with the field path; a test asserts no SQLite file is created or opened by `config validate|effective` (open a poisoned `--db-path`); `init --plan` on a fixture with a `build.rs` that writes a marker leaves no marker.

### ADR-002 — One unified additive v7 schema; verbose evidence lives in artifacts

**Status:** Accepted for v0.4 planning.
**Context:** `03:398` and `06:126, 333, 359` each independently proposed `SCHEMA_VERSION = 7` for different tables, with uncoordinated DDL. Any read command on an un-migrated v6 DB exits `6` (`src/status.rs:414-434`), and `ensure_schema` rejects newer files with `schema_too_new`, also exit `6` (`src/storage/schema.rs:802-804`); because the DB is global, one upgrade breaks reads for **every** repository until `olor migrate` runs (`07:23-26, 131-139`). Separately, `03:310-320` would store per-run diagnostics inside that same global DB with no retention policy (`05:273`).
**Decision:**
1. A **single additive v7 migration**: `task_policy_snapshots`, `verification_runs`, `verification_waivers`. No `ALTER TABLE` on v1–v6 tables; no backfill; no mutation of legacy `evidence` or human `findings` rows. Keep `STRICT`, 16-byte BLOB ids, `ON DELETE RESTRICT`, positive-version checks, `(claim_id, generation)` fence columns and the existing single `BEGIN IMMEDIATE` + collision-refusal migration path (`src/storage/schema.rs:789-877`).
2. `task_policy_snapshots` is immutable: captured at `task create` with the resolved graph + acceptance policy + config digest + source path/revision; changed only by explicit `task policy refresh`, which is **refused while any claim is open** and records old/new digests, actor, reason, timestamp.
3. `verification_runs` stores compact observations: run id, verifier key/revision/`definition_sha256`, tool version, repository/worktree, task/stage/attempt, `(claim_id, generation)`, `provenance`, `outcome`, `verification_class`, `exploration_complete`, bounds/assumptions JSON, pre/post input fingerprint, policy digest, counts (errors/warnings/notes), policy verdict, artifact `uri` + `sha256`, timestamps.
4. `verification_waivers` stores runtime grants/revocations (verifier/policy scope, optional diagnostic identity, reason, advisory author, created, expiry, revoked) checked against the `[[waivers.allowed]]` constraints declared in config.
5. Verbose tool diagnostics, raw SARIF/JUnit/Cargo/Go output and full stdout/stderr go to **artifact files** referenced by `URI + sha256`; SQLite stores counts, digests and pointers only.
**Consequences:** one migration, one upgrade event, one compatibility story. Cross-repo DB growth is bounded by rows-per-run, not diagnostics-per-run; artifact lifecycle (retention/GC) becomes a documented operator concern rather than an implicit DB cleanup. **Risks:** the single global DB still forces a coordinated `olor migrate`; every read tool (including Pi) must handle exit 6 honestly (ADR-004).
**Verification criteria:** migration matrix v0→v7 and v1..v6→v7 with before/after row counts per legacy table, `PRAGMA foreign_key_check` empty, collision refusal, rollback on injected DDL failure, parallel-migration test; v7 DDL contains no `ALTER TABLE`; a 10,000-diagnostic import leaves DB growth ≤ counts+digests and spills bodies to artifacts; `task policy refresh` with an open claim exits 5.

### ADR-003 — Complete hybrid verification in v0.4, Trust Model B (explicit caller)

**Status:** Accepted for v0.4 planning.
**Context:** `03` recommended a staged hybrid and introduced `olor verify trust --actor` to authorize executing repo `argv` (`03:99, 231-240, 378`). Olorin has no authentication: `actor`/`session`/`harness` are advisory caller text (`src/models.rs:54-60`, `src/roles.rs:8-19`, `llms.txt:14`), so any shell agent can forge the approval it "needs" (`07:60-76`). Import-only cannot consume normal CI reports; exec-only cannot serve local work (`03:91-101`). A TTY/`direnv allow` gate was considered and rejected: it breaks CI, headless VPS, agent worktrees and containers, and a non-interactive bypass collapses it back to Model B with extra friction.
**Decision:**
1. v0.4 includes **both** `olor verify import` (SARIF 2.1.0 + Errata 01, Cargo `--message-format=json`, Go `test -json`, a conservative common JUnit XML subset, raw exit status) **and** `olor verify run` (local subprocess), recording into the **same** `verification_runs` contract with explicit `provenance ∈ {observed_by_olor, imported_report, agent_assertion}`.
2. **Trust Model B.** No `verify trust`, no trusted-hash file, no interactive approval theater. The caller who invokes `olor verify run` is the authorizer, exactly as with `make`, `cargo` or `just`. The documentation states plainly that `verify run` is an **observer/stamper, not a sandbox**; isolating untrusted repositories is the job of an OS/container sandbox.
3. Four operational safety guardrails, enforced in code and tests:
   (a) **Zero implicit execution** — `status`, `gate`, `init --plan`, `config validate|effective`, `stage submit`, `stage accept` and `migrate` spawn nothing; only an explicit `olor verify run <id>` spawns a child.
   (b) **`argv` arrays** — no shell string; `sh -c`/`cmd /c` only via an explicit opt-in field, rejected by default.
   (c) **`env_clear()` + explicit allowlist** — only names declared in config are inherited; values are never persisted; `PATH` is recorded as resolved-executable identity.
   (d) **Bounded execution** — wall-clock timeout, cross-platform process-tree cleanup (`setpgid` + `kill(-pgid)` on POSIX; Job Object under `#[cfg(windows)]`), two `std::thread` pipe drainers with byte caps, and `execution_error`/`incomplete` on any cap hit. **No `tokio`.**
4. **Freshness `pre_post_hash`:** pre-run working-tree manifest SHA-256 → short tx inserts `running` → execute outside any transaction → post-run fingerprint → short tx finalizes. Mismatch, or a changed `(claim_id, generation)`, marks the run `stale`/`ineligible`; the label is honestly `freshness_mode = "pre_post_hash"`. A claimed immutable-snapshot mode is **not** shipped; it is deferred as an optional future mode and must never be implied by the enum.
5. A recorded tool `failed`/`timeout`/`unsupported` is a successful *write* (`ok:true`, exit 0, outcome in `.result`). Missing/failed/stale required evidence makes `stage submit`/`stage accept` refuse with `invalid_transition`/exit 5 and `details.reason = verification_required|verification_stale`.
**Consequences:** one contract for local and CI, honest provenance everywhere. **Accepted residual risk:** `verify run` executes repository-controlled code with the invoking user's privileges; no audit row can prevent build-script side effects, secret reads, or exfiltration. The mitigation is disclosure + guardrails + zero implicit execution, not an authorization claim. **Risk of confusion:** operators may still read `provenance = observed_by_olor` as authentication; docs and JSON must say "observed by this process, not attested".
**Verification criteria:** process-spy tests prove zero children for all six non-run commands; `argv: ["sh","-c",...]` without opt-in exits `usage`; a `SECRET_TOKEN` planted in the parent env is absent from the child's env dump; a 100 ms timeout kills a grandchild on POSIX and on Windows; a 1 MiB stdout cap yields `incomplete`, never `passed`; file edit between pre/post hash yields `stale`; `agent_assertion` never satisfies a required verifier by default.

### ADR-004 — `olor gate` <50 ms invariant and the Pi exit-6 fix

**Status:** Accepted for v0.4 planning.
**Context:** Pi kills `olor gate` at `GATE_TIMEOUT_MS = 1500` (`integrations/pi/olorin-gate/index.ts:18`) and `decide` returns `null` — indistinguishable from "all clear" — for any code other than 10, including timeouts and exit 6 (`index.ts:60-70`). `03:365, 415` proposed synchronous working-tree fingerprinting in the gate; the prototype took 14.8 ms on 182 paths / 4,137,602 bytes (`03:137-145`) but scales with `git status`, three `git ls-files` calls and a full SHA-256 walk, and on a 50,000-file monorepo or a cold/NFS mount it exceeds 1.5 s — silently disabling the stop gate exactly where verification matters (`07:77-91`). Bumping to v7 also makes exit 6 appear on every un-migrated DB.
**Decision:**
1. Hard invariant: `olor gate` performs **zero working-tree file hashing** and **zero heavy TOML parsing**. It reads Git metadata (fixed probes) plus a read-only SQLite snapshot, exactly as today (`src/status.rs:145-185`), and reports persisted verification state (last observation, policy verdict, staleness as last computed) without recomputing freshness.
2. Freshness hashing runs **only** on explicit `verify import`, `verify run`, `stage submit`, `stage accept` — where a human/agent is already waiting.
3. Gate may set `can_stop=false` with a verification blocker from persisted rows when a required verifier is missing/failed/stale *as recorded*; it never re-hashes to discover drift. Drift discovered later is enforced at submit/accept.
4. Update `integrations/pi/olorin-gate/index.ts` alongside v7: `exit 6` (`migration_required`/`schema_too_new`) must surface a visible message and must not be reported as "all clear". Preserve the 1,500 ms timeout, the two-continuation cap and fail-open for every other anomaly.
**Consequences:** gate stays a deterministic decision, not a scanner. **Risk:** a gate can allow a stop while the working tree has drifted since the last observation; that is intentional and is closed at the acceptance boundary, not at the stop boundary.
**Verification criteria:** `make gate-check` exits 0; architecture test asserts no `sha2`/`toml` symbol is reachable from the gate call path; p95 ≤ 50 ms on the reference tree and ≤ 250 ms on a 50,000-file synthetic tree (proving Git-metadata-only cost), both far under 1,500 ms; a Pi selftest against a v6 DB with a v7 binary asserts the exit-6 message is displayed and no continuation is granted.

### ADR-005 — Typed formal verification class and honest baseline finding identity

**Status:** Accepted for v0.4 planning.
**Context:** `03:283-294` collapsed every tool into `outcome ∈ {passed, failed, …}` plus opaque `formal_metadata_json`; the policy then checks `outcome = 'passed'` (`03:363`), so a 3-trace `quint run` or `kani --unwind 2` satisfies a gate requiring a proof (`04:423, 471`). For legacy `no_new_findings`, `03:366` fell back to `rule + path/range + message`; `05:247-260` measures that key at 50% precision / 25% recall, while `06:293`'s `symbol` key needs Area B and scores 33%/25%.
**Decision:**
1. `verification_class ∈ {command, bounded_check, exhaustive_model, inductive_proof, trace_match}` and `exploration_complete` (bool, nullable) are **first-class columns** of `verification_runs`. Policy declares a minimum class and whether completeness is required; evaluation compares columns, never a JSON blob. Bounds, assumptions, counterexamples stay in an opaque-but-typed payload.
2. External formal tools (Spock, Quint, Kani, Verus, …) are ordinary **external producers** feeding Area C's contract; a bounded pass can never be promoted to proof-valid.
3. For blocking `no_new_findings`, require SARIF `partialFingerprints` (or an explicitly declared stable identity with a named producer/version). Without it, the delta is marked `low_confidence` and is **advisory only**: the policy fails with `details.reason = identity_insufficient` rather than blocking on a guessed match.
4. Failed, timed-out, execution-error, unsupported, skipped, malformed, truncated, missing-report or incomplete scans can **never** update a clean baseline. An empty `results: []` is a clean observation only when the invocation succeeded, the report parsed completely, and policy says that producer's empty report is complete.
5. Human `findings` remain distinct and versioned; diagnostics link to them only through an explicit auditable row. Never backfill historical diagnostics into `findings`.
**Consequences:** policies become honest about guarantee strength; genuine legacy baselines need a fingerprinting producer (or accept advisory-only). **Risk:** producers that emit no fingerprints cannot gate — that is the intended precision-over-recall trade (`05:260`).
**Verification criteria:** a `bounded_check` run cannot satisfy a policy requiring `inductive_proof` (test asserts refusal + reason); a 10-diagnostic SARIF mutation fixture (5-line insert above, file rename, one deletion, one addition) with `partialFingerprints` yields 9 `unchanged`, 1 `fixed`, 1 `new`; the same fixture without fingerprints refuses blocking as `identity_insufficient`; an empty failed scan leaves the baseline byte-identical.

### ADR-006 — Area A: core owns acceptance policy, not semantic analysis

**Status:** Accepted — Rejected (native/embedded analysis) · Deferred (Semguard CLI adapter).
**Context:** Semguard's static-import result is genuinely good (**32/32** labelled direct `use` edges, 100% fixture precision/recall) and its Datalog engine executes real recursive rules (`01:15, 251-290`). But the required dynamic/unresolved cases yielded **0/4** unknown markers, Go's imports are absent from the shared `dep`/SCC relations (3/4 languages for transitive and cycle queries), total positive coverage is 18/24 (75%), and a scan of Olorin's 32k LOC took 4.88 s / 247.3 MiB for 36,577 refs (`01:251-311`). The debug binary is 600 MiB (`01:56`) and 4-language production parity is estimated at 6–12+ months (`01:221, 225`). Embedding or rebuilding this in `olor` would import `tokio`/`rmcp`/`rquickjs` and a parser treadmill for a guarantee the tool does not yet provide.
**Decision:** Olorin core owns **acceptance policy** only. It does not parse code, extract facts, or evaluate semantic rules. Embedding Semguard components (Option 2) and building a native Datalog/extractor engine (Option 4) are **rejected**. A thin `semguard` CLI adapter (Option 1) is **deferred** until (a) Area C's verifier contract has shipped and (b) upstream closes the 0/4 unknown-classification gap and Go `dep`/SCC parity. Until then, users run Semguard (or `cargo clippy`, `ruff`, `eslint`, `go vet`, Semgrep, ast-grep, ArchUnit) themselves and import the standard report.
**Consequences:** zero parser/LLM risk in the ledger; semantic findings remain first-class *input*, never an authority. **Risk:** fewer out-of-the-box checks; mitigated by the import path and the documented adapter recipe.
**Verification criteria:** `Cargo.lock` contains no tree-sitter, Datalog, OXC/Ruff or QuickJS package in v0.4; a policy test proves a semantic-rule result can only enter through `verification_runs`; the adapter checklist (pinned version, `--no-server`, timeout, output caps, unknown semantics) exists before any adapter work starts.

### ADR-007 — Area B: code intelligence is a companion repository, `olor-graph`

**Status:** Accepted — Separate Repo.
**Context:** A 1,734-LOC Rust prototype proved the narrow case decisively: 0.191 s cold / 0.060 s warm / 0.059 s per-file update on Olorin's 33-file, 32,045-LOC `src/`, **32/32** labelled import edges with zero invented edges, incremental ≡ full rebuild (0 differing rows) across modify/symbol-delete/file-rename, a 3.5 ms structural invariant check, 1.85 MB SQLite index, 11.4 MB RSS (`02:285-334`). Graphify, by contrast, needs 1.037 s cold, 0.8–1.1 s per update, leaves **156/813 (19%)** of `imports_from` edges unresolved with no `unresolved` classification, and its changelog records **63** AST-cache schema bumps (`02:15-23, 103-104`). Putting this in `olor` costs **+53 crates**, 5 C/C++ parser/scanner builds, and multiplies the 5-target `musl-gcc`/macOS/Windows release pipeline (`02:167`; `.github/workflows/release.yml:98-142`) against a 6.41 MiB binary and bus factor 1. `02`'s "4–8 weeks to 4 production languages" also skipped `tests/`, `#[path]`/`#[cfg]`, inline `mod`, `tsconfig.paths`, `__init__`/`__all__` and Go workspaces (`02:349-364`).
**Decision:** reject Tree-sitter and any parser in `olor` core. Charter **`olor-graph`** as a future **separate repository / companion CLI binary**: a narrow incremental Rust/Python/Go/TypeScript **import-and-module** graph in its own rebuildable SQLite index, carrying explicit `certainty ∈ {exact, syntactic, unresolved}` and `provenance ∈ {syntax_ast, scip, lsp, inferred}`, plus compact agent-facing queries and structural guardrails. Its only integration with `olor` is as an **optional external producer emitting SARIF 2.1.0** into `olor verify import` — zero compile-time and zero runtime coupling. See §5 for the concept brief and entry gates.
**Consequences:** `olor` keeps its dependency and release profile; graph work gets its own release cadence, index DB and failure domain. **Risks:** two binaries, duplicated CLI ergonomics, and a temptation to share a crate later — explicitly out of scope until a second consumer exists.
**Verification criteria:** v0.4 `Cargo.toml`/`Cargo.lock` unchanged in parser surface; an end-to-end test feeds an `olor-graph`-shaped SARIF file into `verify import` with no special-casing; `olor` builds and tests with `olor-graph` absent from `PATH`.

### ADR-008 — Area D: external formal producers, in-repo state-machine invariants

**Status:** Accepted for v0.4 planning (in-repo invariants) · Rejected (native spec language, proof kernel, Bend 2 rewrite).
**Context:** The bounded Rust BFS model found three injected defects and explored 17,370 reachable states / 43,691 accepted edges through depth 9 in 0.085 s, with 593,244 stale-fence refusals (`04:258-296`). It is a useful design tool, but a 6-action generated trace and 37 CLI calls (30 success, 7 expected refusals) are targeted sampling, not conformance proof (`04:298-312`). `04` also missed that `tests/phase5_properties.rs` already runs 6 fixed SplitMix64 seeds × 60 operations = 360 randomized multi-actor operations against real SQLite, re-checking invariants after **every** operation with 24 anti-vacuity assertions, zero extra crates (`07:106-120`; `tests/phase5_properties.rs:432-440, 3888-3901`). Spock `prove` exited 150 (no SMT), Quint ran a 3-trace simulation not Olorin, Bend `--verdict` exited 1 (Lean absent) (`04:173, 191, 207`).
**Decision:**
1. Formal tools integrate **strictly as optional external producers** through Area C: they must supply `verification_class`, `exploration_complete`, `bounds`, `assumptions`, artifact digests and counterexamples. No runtime solver dependency, no new authority over transitions.
2. For Olorin's own state machine, **extend `tests/phase5_properties.rs`** to cover v7 policy/verifier/waiver invariants (snapshot immutability, refresh refusal under open claims, waiver expiry/scope, class ceiling enforcement, fence binding of runs). Do not maintain a parallel external model + replay driver.
3. Reject a native specification language, SMT solver or proof kernel; keep Quint/Spock strictly as **disposable design-time scratchpads** for a tricky new protocol, or for external projects, never as a maintained mirror of Olorin.
4. Any future model must state its abstraction and bounds; a bounded pass is never presented as proof of the Rust/SQLite implementation.
**Consequences:** no dual-model drift, no solver in CI, no new crate. **Risk:** less external review of the model itself; mitigated by requiring a different author to review changed invariants (as `04:459-463` proposes).
**Verification criteria:** each new invariant has a mutation test that fails when the check is removed (e.g., drop the open-claim refusal in `task policy refresh` → test red); `cargo tree` shows no solver/kernel crate; a `bounded_check` producer's passing result cannot satisfy a `command`-or-higher policy by accident (ADR-005 test).

### ADR-009 — Area E: defer first-party analytics for 12 months

**Status:** Accepted — Deferred.
**Context:** v6 supports real *process* metrics (attempts to acceptance, rejection rates, claim/review elapsed time, stale recoveries, deferrals, blockers, current finding dispositions, waivers, closures) plus invocation-level telemetry (`05:5-17`). It records **no** verified test/lint outcome, changed LOC, source fingerprint, diagnostic location, verifier configuration or durable policy snapshot; `gate` exit 10 means "runnable work remains", not "code is bad" (`05:5-13`; `00:97, 126`). Recurrence identity without producer fingerprints is 50%/25% or worse (`05:247-258`). Building aggregates now would cement denominators and identity rules before any verifier history exists.
**Decision:** defer a dedicated analytics module, persisted aggregate tables and `olor report` for **12 months** after v0.4 ships, until `verification_runs` produces real observation history and SARIF fingerprint stability is validated on at least one real producer. Operators may run ad-hoc read-only SQL against the ledger. Preserve the hard boundary: **zero** agent memory, embeddings, semantic retrieval, RAG, cross-repository identity graphs, developer/agent productivity scores, or network upload.
**Consequences:** no schema churn now; migrations later will be additive and derived-only. **Risk:** ad-hoc SQL becomes de facto contract; mitigation is that any future export is schema-versioned, allowlisted and redaction-tested (`05:264-280`).
**Verification criteria:** v7 contains no analytics table or aggregate column; a read-only report prototype (if any) never opens a write connection; a redaction test rejects `canonical_git_common_dir`, worktree paths, actors, titles, reasons, URLs and raw diagnostics from any export.

---

## 4. Unified v0.4 Architectural Contract

### 4.1 Single responsibility table

| Concern | Authority | Read path | Write path |
|---|---|---|---|
| Workflow templates, roles, verifier definitions, waiver **rules** | `.olorin/config.toml` (Git, human-reviewed) | `config validate`, `config effective` — filesystem only, never SQLite | human/agent edits the file; `init --apply` writes it once |
| Task policy at creation | SQLite v7 `task_policy_snapshots` | `task show`, `status`, `gate` (persisted only) | `task create` captures resolved graph + policy + config digest; `task policy refresh` is explicit and refused with open claims |
| Verification observations | SQLite v7 `verification_runs` | `verify list|show`, `stage submit|accept`, `gate` (persisted) | `verify import`, `verify run` only |
| Runtime waiver grants/revocations | SQLite v7 `verification_waivers` | `verify waiver list`, `stage accept`, `gate` disclosure | `verify waiver add|revoke`, validated against config rules |
| Verbose diagnostics, raw SARIF/JUnit/Cargo/Go output, stdout/stderr | Artifact files (repo/cache) | on demand via `URI + sha256` | written by `verify import|run`; digest recorded in `verification_runs` |
| Stop decision | `olor gate` | Git metadata + one read-only DB snapshot; **no hashing, no TOML** | never writes |
| Execution and normalization | `olor verify run|import` | explicit invocation only | spawns only under `verify run`; always writes one run row |

**Invariants that v0.4 must not break:** one JSON envelope (`schema_version: 1`, `.result`/`.error`); exit codes `0,2,3,4,5,6,7,8,10` unchanged; gate never creates, migrates or writes; `evidence`/`findings` semantics unchanged; idempotency receipt written in the same transaction as the domain rows; claim fence `(claim_id, generation)` checked in-transaction; no external process while a write transaction is open.

### 4.2 Expected dependency additions

| Crate | Why | Constraint |
|---|---|---|
| `toml` | `config_version = 1` parsing | pure Rust; strict `deny_unknown_fields`; no `toml_edit` write path in v0.4 |
| `sha2` | config digest, definition digest, input manifest, artifact digest | RustCrypto; no OpenSSL |
| minimal XML parser (e.g. `quick-xml`) | JUnit subset **only if JUnit ships in v0.4** | disabled external entities, hard byte caps, unknown fields preserved; if JUnit slips out of v0.4, the dependency slips with it |
| `libc` (unix) / `windows-sys` (`#[cfg(windows)]`) | `setpgid` + `kill(-pgid)`; Job Object process-tree cleanup | no `tokio`, no async runtime, no process-supervision framework |
| **Not added** | tree-sitter, Datalog, solver, `reqwest`, `tokio`, `rmcp`, `rquickjs`, XML "framework", plugin ABI | ADR-003/006/007/008 |

Estimated lockfile growth: 64 → ~77–82 packages (measure it; the gate is the measured number, not this estimate). Any addition must pass all five release targets before merge.

### 4.3 Three delivery slices inside v0.4

| Slice | Scope | Exit criteria |
|---|---|---|
| **S1 — Declaration + policy substrate** (ADR-001, 002, 004) | `.olorin/config.toml` loader (`config_version = 1`, strict), `config validate`, `config effective`, `init --plan|--apply`, v7 migration with all three tables **and all columns** (schema frozen here), `task_policy_snapshots`, `task policy refresh`. | Migration matrix green; zero-config repos byte-identical in behavior; gate latency invariant proven; no `verify` verb yet. |
| **S2 — Observation + policy evaluation** (ADR-002, 003 import, 005) | `verify import` for SARIF 2.1.0 / Cargo JSON / Go `test -json` / JUnit subset / raw exit; `verification_runs` writes with `provenance = imported_report`; diagnostics→artifact spill; policy evaluation in `stage submit`/`stage accept`; `verification_waivers`; typed class + `exploration_complete`; baseline/`no_new_findings` with fingerprint discipline. | All 7 RFC §6 acceptance scenarios from `03:411-421` pass; a bounded or imported report cannot satisfy a stronger class; incomplete scans never baseline. |
| **S3 — Explicit runner + hardening** (ADR-003 run, 004) | `verify run`: `argv` only, `env_clear` + allowlist, timeout, POSIX/Windows process-tree kill, two threaded pipe drainers with caps, pre/post `pre_post_hash` lifecycle, `provenance = observed_by_olor`; Pi exit-6 surfacing; 5-target release smoke; final guardrail audit. | Process-spy and secret-leak tests green; `make gate-check` + new exit-6 assertion green; 5-target build with recorded sizes; `Cargo.lock` diff reviewed. |

Slices are sequential because S2 needs S1's frozen v7 schema and config; S3 needs S2's contract. Within a slice, work parallelizes across storage, CLI, and policy — not across schema.

### 4.4 Candidate v7 column inventory (frozen in S1, sketch only)

`task_policy_snapshots` — append-only; `(task_id, revision)` unique; refresh inserts a new revision and never updates an old row.

| Column group | Columns | Rule |
|---|---|---|
| identity | `id`, `task_id`, `revision` | 16-byte BLOB id; `revision > 0`; FK to `tasks` `ON DELETE RESTRICT` |
| declaration provenance | `config_digest` (64 lowercase hex), `source_path`, `source_revision`, `selected_template` | digest of the exact config bytes; a Git commit alone is insufficient for uncommitted edits (`06:113-126`) |
| resolved content | `resolved_graph_json`, `resolved_policy_json` | canonical JSON of the resolved DAG + acceptance policy, not only a digest |
| audit | `captured_at_ms`, `captured_by_actor/session/harness`, `refresh_reason` | advisory attribution only |

`verification_runs` — append-only except for the `running` → final transition of its own row.

| Column group | Columns | Rule |
|---|---|---|
| identity | `id`, `repository_id`, `worktree_id` | ad-hoc runs may have null worktree |
| definition | `verifier_key`, `verifier_revision`, `definition_sha256`, `tool_version`, `adapter_version` | definition digest binds exactly what ran/parsed |
| binding | `task_id`, `stage_id`, `attempt_id`, `claim_id`, `generation`, `policy_snapshot_revision` | all nullable for ad-hoc runs; non-null set must pass fence validation |
| truth class | `provenance`, `freshness_mode`, `verification_class`, `exploration_complete` | enums as in ADR-003/005; `freshness_mode` fixed to `pre_post_hash` in v0.4 |
| observation | `outcome`, `eligibility`, `complete`, `started_at_ms`, `finished_at_ms`, `duration_ms` | `eligibility ∈ {valid, stale, stale_fence, ineligible}`; `complete=false` can never be `valid` |
| fingerprints | `pre_fingerprint`, `post_fingerprint`, `input_scope_digest` | SHA-256 of the canonical manifest; no file contents |
| result | `errors`, `warnings`, `notes`, `policy_verdict`, `reason` | counts only; blocking diagnostics live in artifacts |
| artifacts | `artifact_uri`, `artifact_sha256`, `artifact_bytes` | raw SARIF/JUnit/Cargo/Go payload; importer never rewrites it |
| formal | `bounds_json`, `assumptions_json`, `counterexamples_json` | opaque typed payload; never substituted for `verification_class` |

`verification_waivers` — one row per grant; revocation is a timestamp on the same row, so history stays auditable.

| Column group | Columns | Rule |
|---|---|---|
| identity | `id`, `repository_id`, `verifier_key`, `stage_id` (nullable), `diagnostic_identity` (nullable) | scope must be nameable in `config effective` |
| grant | `reason`, `author_actor/session/harness`, `created_at_ms`, `expires_at_ms`, `permanent` | `permanent` requires an explicit reason; expiry required unless permanent |
| policy check | `config_rule_digest` | digest of the `[[waivers.allowed]]` rule that authorized the grant; no rule → refused |
| revocation | `revoked_at_ms`, `revoked_by_actor`, `revoke_reason` | expiry/revocation removes eligibility immediately |

All three tables: `STRICT`, 16-byte BLOB ids, explicit FKs with `ON DELETE RESTRICT`, no cascade, no backfill, no trigger that mutates legacy rows.

### 4.5 CLI surface delta

**Added:** `olor config validate`, `olor config effective --format=json`, `olor init --plan|--apply`, `olor task policy refresh`, `olor verify import|run|assert|list|show`, `olor verify baseline set|show`, `olor verify waiver add|revoke|list`.

**Not added (deliberately):** `olor verify define` and `verifier_definitions` CRUD (ADR-001); `olor verify trust` and every trust/approval verb (ADR-003); `olor report` / any analytics verb (ADR-009); `olor graph` / `olor analyze` / any parser entry point (ADR-006/007); a plugin or adapter ABI.

**Unchanged:** every one of the 51 existing leaf subcommands, the JSON envelope, exit codes `0,2,3,4,5,6,7,8,10`, and `olor migrate`'s explicit-migration contract. `olor verify assert` records `provenance = agent_assertion` and, by default, can never satisfy a required verifier policy — it exists so the lowest truth class is representable rather than silently conflated.

---

## 5. Companion Concept Brief — `olor-graph` (separate repository)

**What Agent 2 actually proved** (all on Olorin's 33-file / 32,045-LOC `src/`): cold index **0.191 s** vs Graphify 1.037 s; warm **0.060 s**; one-file update **0.059 s** vs 0.8–1.1 s; **32/32** hand-labelled import edges with zero invented edges (Graphify 30/32); incremental output identical to a cold rebuild (0 differing rows) across modify, 12-reference symbol rename, and `git mv`-style file rename; structural invariant evaluated in **3.5 ms**, firing on an injected `discovery → storage` edge and clearing with no stale row; index 1.85 MB SQLite; 11.4 MB RSS; aggregated answers at **284 tokens** vs `rg` 19,186 for "who references `OlerError`" (`02:285-334, 200-216`).

**Scope (v0.1 of that repo):** Rust/Python/Go/TypeScript **imports and module declarations**; file/module nodes; edges with `kind ∈ {import, reexport, alias, dynamic, declares}`; explicit external targets; `certainty ∈ {exact, syntactic, unresolved}` and `provenance ∈ {syntax_ast, scip, lsp, inferred}` on every fact; one rebuildable index DB per worktree; queries: dependents, dependencies, cycles, changed-symbol impact, unresolved-report; one structural guardrail (`A !-> B`), aggregated defaults (`--group file`, counts) with per-site dumps behind a flag.

**Non-goals (explicit):** no Graphify port; no Leiden/Louvain clustering, community labels or model-assisted extraction; no LLM calls; no call graph or sound impact analysis promised from AST; no LSP/SCIP daemon; no MCP server required; no compile-time dependency on `olor`; no shared crate with `olor` in v0.1; no writing to the ledger.

**Shared fact vocabulary (stable across producers):** `file`, `module`, `import_edge(from, to, kind, span, certainty, provenance)`, `external_target`, optional `symbol(id, kind, span)`, `diagnostic(rule_id, level, message, location, identity)`. Same names are used in SARIF `properties` and in any future SCIP adapter, so adding a producer is additive, never a migration.

**SARIF 2.1.0 handoff (the only integration):** every violation becomes one SARIF `result` — `ruleId = "olor-graph/<rule>"`, `level ∈ {error, warning, note}`, `message.text`, `locations[0].physicalLocation.artifactLocation.uri` (repo-relative), `region` from the span, `partialFingerprints["olorin/graphEdge/v1"] = sha256(rule|from|to|kind)`, and `properties = {certainty, provenance, index_digest}`. `olor verify import --format sarif --report <file> --stage <id>` consumes it with no special case; `certainty = unresolved` maps to a `note` and can never satisfy a blocking policy.

**Entry gates before creating the repository:** (1) ≥95% precision and recall on a hand-labelled import corpus spanning the four languages **including** `tests/`, `tsconfig.paths`, `#[path]`/`#[cfg]`, inline `mod`, `__init__`/`__all__` and Go workspaces — the exact list `02:349-364` skipped; (2) incremental ≡ full on modify/rename/delete in that corpus; (3) prebuilt binaries for the same 5 targets or an explicit reduced support matrix, with size recorded; (4) a golden SARIF file consumed unmodified by `olor` v0.4; (5) a measured agent-task A/B (token cost **and** correctness) — the experiment `02:423-425` never ran; (6) documented unresolved semantics and a stated non-goal list.

---

## 6. Pre-Implementation Verification Gates for the v0.4 Plan

| # | Gate | Exact check | Pass criterion |
|---|---|---|---|
| 1 | **Five-target release** | Build the new dependency set on all `.github/workflows/release.yml:98-142` targets: `x86_64`/`aarch64-linux-musl` (`CC=musl-gcc`), `aarch64`/`x86_64-apple-darwin` (Intel cross-compiled), `x86_64-pc-windows-msvc`; record binary size. | All 5 green; `file` shows static Linux binaries; size delta reported per target against the local Linux release baseline 6,724,968 B (`00` §5); no target loses its smoke test. |
| 2 | **Pi gate + exit 6** | `make gate-check` (Makefile:41-42) plus a new selftest: v6 DB + v7 binary must display `migration_required`/`schema_too_new` and must not report "all clear". | Existing 5 CLI cases + 6 extension assertions pass; new exit-6 assertion passes; 1,500 ms timeout and 2-continuation cap unchanged. |
| 3 | **`no_new_findings` identity** | 10-diagnostic SARIF fixture from one real producer (clippy or ruff): baseline scan, then 5-line insert above, file rename, one deletion, one addition. | With `partialFingerprints`: 9 `unchanged`, 1 `fixed`, 1 `new`, zero false splits. Without: `identity_insufficient`, advisory only, baseline untouched. |
| 4 | **v7 invariants in `tests/phase5_properties.rs`** | Extend the existing 4,069-line suite (6 seeds × 60 steps) with snapshot immutability, refresh-under-open-claim refusal, waiver expiry/scope, class ceiling, fence binding of runs. | Every new invariant has a mutation that turns the suite red; no new crate; 24 anti-vacuity assertions still fire. |
| 5 | **Migration matrix** | v0 (fresh), v1…v6 → v7 with row counts, `PRAGMA foreign_key_check`, collision refusal, injected DDL failure rollback, parallel migration. | Counts identical for every legacy table; FK check empty; refusals exact; no `ALTER TABLE`; un-migrated read exits 6. |
| 6 | **Zero-config regression** | Full `make check` on a repository with no `.olorin/config.toml` and no verifiers. | 574+ tests pass; `task create --simple|--graph-json|--graph-file` unchanged; gate reasons and exit codes unchanged; no subprocess spawned. |
| 7 | **Gate latency** | Measure `olor gate` p95 on the reference tree and on a 50,000-file synthetic tree; trace syscalls to confirm no full-file reads. | p95 ≤ 50 ms reference / ≤ 250 ms synthetic; no `sha2`/`toml` frame in the gate path. |
| 8 | **No implicit execution audit** | Process-spy test over `status`, `gate`, `config validate|effective`, `init --plan`, `stage submit`, `stage accept`. | Zero child processes in every case. |

---

## 7. Index of Research Artifacts

| Doc | Path | Lines | Bytes | Pin / scope | Git status |
|---|---|---:|---:|---|---|
| `00` | `docs/research/expansion/00-baseline.md` | 251 | 45,402 | Olorin `b77f84b` | untracked |
| `01` | `docs/research/expansion/01-semantic-guardrails.md` | 432 | 44,674 | Semguard `42a390dce0dbe679f4da6d1f84fede65b5d11258` | untracked |
| `02` | `docs/research/expansion/02-code-intelligence.md` | 452 | 33,368 | Graphify `da1245e367935c31d41d6ec99d9d9b6f6f213134` (0.9.127); tool 0.9.114 | untracked |
| `03` | `docs/research/expansion/03-verification.md` | 445 | 49,021 | Olorin `b77f84b`; SARIF 2.1.0 + Errata 01 | untracked |
| `04` | `docs/research/expansion/04-formal-methods.md` | 500 | 49,825 | Spock `7bf3ebba…`, Quint `18a70955…`, Bend `7ac3ae51…`, Quint Connect `3b9eab8d…` | untracked |
| `05` | `docs/research/expansion/05-engineering-analytics.md` | 298 | 34,491 | Olorin `b77f84b`, schema v6 | untracked |
| `06` | `docs/research/expansion/06-workflows.md` | 419 | 41,899 | Olorin `b77f84b` | untracked |
| `07` | `docs/research/expansion/07-review.md` | 223 | 35,730 | Olorin `b77f84b` | untracked |
| `08` | `docs/research/expansion/08-synthesis-and-adrs.md` | 301 | ~50.7 KB | synthesis of `00`–`07` | untracked |

All nine artifacts are **uncommitted**: `git status --short` reports `?? docs/research/expansion/`, alongside the pre-existing `?? docs/research/usage-review/` and `?? olorin-expansion-spec.md`. No tracked file was modified, no commit was created, and the user state database (`~/.local/state/olorin/olorin.sqlite3`) was not opened. Research pin for the whole wave: Olorin `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614` (2026-12-01), `olor 0.3.0`, schema v6, envelope v1.
