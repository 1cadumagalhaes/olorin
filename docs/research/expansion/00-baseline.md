# Olorin baseline audit — Assignment 0

Audit run: 2026-12-07. Repository HEAD: `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614`.

Source permalink: <https://github.com/1cadumagalhaes/olorin/tree/b77f84be9d5a97b22f7e28b5fb1a627ccaefd614>.

Line references below are checkout-relative at that commit. `Observed` means inspected or executed here; `Documented` means stated by the current contract/docs; `Inferred` is architectural analysis; `Hypothesis` is unverified. For compact citations, `commands.md` = `integrations/skills/olorin/references/commands.md`, `schema.rs` = `src/storage/schema.rs`, `storage/mod.rs` = `src/storage/mod.rs`, `discovery/mod.rs` = `src/discovery/mod.rs`, `telemetry.rs` = `src/telemetry.rs`, `README.md` = `integrations/pi/README.md`, and `index.ts` = `integrations/pi/olorin-gate/index.ts`.

## 1. Executive conclusion and baseline verdict

**Recommendation: integrate incrementally at the evidence/CLI boundary; keep Olorin's durable execution ledger small, local, synchronous and deterministic.**

Olorin already offers a mature substrate for attaching work to repositories, constructing per-task DAGs, claiming stages with fencing, submitting attempts, recording reviews, and appending evidence/findings. That is strongest leverage for C (external verifier result ingestion) and F (user-supplied workflow definitions), with a carefully read-only first analytics slice for E. Source: `src/storage/mod.rs:1-53`, `src/storage/schema.rs:400-543,596-764`, `integrations/skills/olorin/references/commands.md:316-341,392-421`.

A and B are not existing features hidden behind a CLI flag: the only current discovery subsystem probes Git metadata; findings are manually created and explicitly do not block; there is no semantic policy engine or source-code index. Source: `src/discovery/mod.rs:1-15,55-68`; documented findings contract: `integrations/skills/olorin/references/commands.md:367-390`.

D fits as external analysis of the deterministic state machine and evidence, not as a new authority that silently changes transitions. Existing SQL constraints, transaction boundaries, fencing, and tests are valuable formalization targets; there is no solver/model-checker runtime dependency in the manifest. Source: `src/storage/schema.rs:400-543,728-764`; `Cargo.toml:22-27`.

**Top architectural cautions:** (1) preserve transaction-level revalidation, idempotency and claim-generation fencing; an analyzer or policy cannot become a second state authority. (2) Existing evidence proves only that a caller appended a row (or waived it), not that a tool ran, the artifact is authentic/current, or its inputs match the submitted attempt. (3) A built-in runner, daemon, online service, or arbitrary subprocess workflow would cross frozen product boundaries; the existing fixed Git probes and harness-side Pi adapter are narrow exceptions, not a general execution engine.

## 2. Current facts: source-verified baseline

### 2.1 Architecture, dependencies and product boundaries

- **Observed:** one Cargo package, one `olor` binary and testable library entry point; `lib.rs` exposes `cli`, `dag`, `discovery`, `execution`, `models`, `roles`, `status`, `storage`, `telemetry`, and shared contract modules. Source: `src/lib.rs:1-46`; `Cargo.toml:1-20`.
- **Observed:** runtime direct dependencies are exactly five: `clap` (derive/env), `rusqlite` (bundled SQLite), `serde`, `serde_json`, and `uuid` (v7). Package is `0.3.0`, edition 2024, minimum Rust 1.100, `AGPL-3.0-or-later`; release uses thin LTO and strips symbols. Source: `Cargo.toml:5-27,30-37`. These are direct dependencies, not a count of transitive crates.
- **Observed:** the Rust library documents a synchronous CLI, no async runtime, daemon, or network server. Source: `src/lib.rs:1-4`. Git inspection does spawn fixed-argv `git` child processes; there is no shell command construction. Source: `src/discovery/mod.rs:10-26,224-262`.
- Source scan `rg -n -i 'openai|ollama|anthropic|llm|reqwest|ureq|tokio|async fn|Command::new|std::process' src Cargo.toml` found no model/HTTP client or async runtime references; the only production `Command::new` is the fixed Git probe (`src/discovery/mod.rs:224-242`). This is a bounded source search, not a formal proof about generated code or dependencies' internals.
- **Documented:** Olorin is a local execution-state ledger, not an agent runner, general workflow engine, server, or secure/authenticated access-control service. Local owner/editor/approver checks compare caller-supplied actor strings; they are workflow permissions, not authentication. The machine contract is JSON and exit statuses. Source: `llms.txt:1-15`; `src/models.rs:54-60`; `src/roles.rs:8-19`; `docs/architecture.md:1-7` is explicitly an earlier architecture proposal, not the current schema contract.
- **Observed:** storage modules are private behind `storage` (`claim`, `codec`, `conn`, `context`, `dag`, `defer`, `execution`, `finding`, `graph`, `review`, `schema`, `stage`, `status`, `task`, `work`). Public API and common pagination constants live in `src/storage/mod.rs:55-100`.
- **Module map:** `cli` owns parsing/dispatch only; `status` composes physical Git facts with registry snapshots; `discovery` owns fixed read-only Git probes; `execution` is the pure state/eligibility evaluator; `dag` is pure task-DAG validation; `storage` owns SQL, migrations, persistence and concurrency; `telemetry` is separate local JSONL. Sources: `src/cli/mod.rs:1-9`; `src/status.rs:1-22`; `src/discovery/mod.rs:1-15`; `src/execution.rs:1-8`; `src/dag.rs:1-6`; `src/storage/mod.rs:55-90`; `src/telemetry.rs:1-22`.
- `ids`, `version`, `time`, `models`, `roles`, `output`, `paths` and `idempotency` carry boundary/domain contracts; `main.rs` is the binary wrapper while `lib.rs::run_cli` makes the same command path testable. Source: `src/lib.rs:6-46`; `src/cli/mod.rs:1-9`.
- **Observed:** storage list APIs preserve deterministic ordering and avoid N+1 queries for repository/work-item listing; multi-query status reads use one read snapshot. Sources: `src/storage/mod.rs:47-53`; `src/status.rs:18-22`.
- **Observed:** DAG operations are task-local, with dependency checks and graph validation rather than an organizational code graph. `stage_dependencies` has composite same-task foreign keys and disallows self-edges; cycle validation is in the storage graph path. Source: `src/storage/schema.rs:321-335`; `src/storage/graph.rs` (module registered at `src/storage/mod.rs:63-65`).
- **Observed:** the pure `execution` module owns the precedence order for stage states and treats an expired-but-open claim as exclusive/stale until explicitly released, recovered or transferred. It has no SQL, I/O or clock reads. Source: `src/execution.rs:1-27`.
- **Observed:** `status` runs physical Git inspection before opening storage, uses a read snapshot for multi-query reports, and never registers or binds automatically. Source: `src/status.rs:1-22,55-78`.
- **Observed:** there is no declared dynamic plugin/verifier registry or generic runner in the exported module map or the 51-command reference; extending behavior currently means an explicit Rust module/CLI contract or an external harness integration. Source: `src/lib.rs:20-35`; `integrations/skills/olorin/references/commands.md:1-4`.
- **Observed:** CLI dispatch validates/dispatches and emits JSON; SQL and Git invocation are explicitly elsewhere. Source: `src/cli/mod.rs:1-9`.
- **Observed:** optional process-level telemetry is an independent file append, so the ledger's read-only guarantee is narrower than a claim of zero filesystem writes; telemetry is configured opt-out and errors are ignored. Source: `src/telemetry.rs:1-22,107-120,246-275`.
- **Observed:** repository/worktree identity is explicit. Work items associate with repositories many-to-many; a worktree-to-work-item binding is a separate explicit write. Source: `src/storage/schema.rs:223-234,265-274,677-691`; `src/storage/mod.rs:42-45`.
- **Documented/current code:** Git discovery reads only the requested path; it scrubs repository-related environment variables, disables optional locks and prompts, and sets `GIT_NO_LAZY_FETCH=1`. It does not write to Olorin storage, scan source files or traverse other repositories. Source: `src/discovery/mod.rs:1-26,55-68,224-262`.
- **Limit:** the fixed Git child probes have no timeout (`src/discovery/mod.rs:65-66`). Do not extrapolate from these narrow probes to safety of arbitrary verifier processes.
- **Documentation drift:** `docs/architecture.md:3-7` says license unselected and predates implementation; actual manifest sets AGPL and storage schema is v6 (`Cargo.toml:11`; `src/storage/mod.rs:89-90`). The module overview in `src/storage/mod.rs:4-16` still describes schema through v4 despite the v5/v6 DDL below. Consult actual DDL/current CLI contracts, not these stale summaries, for current baseline.

### 2.2 SQLite schema v6 and domain invariants

The current writer targets `SCHEMA_VERSION = 6` (`src/storage/mod.rs:89-100`). The owned-schema list contains 24 tables (`src/storage/schema.rs:116-142`). DDL is split into additive v1–v6 constants; counts by version are 4 (v1), 6 (v2), 5 (v3), 4 (v4), 2 (v5), 3 (v6). The precise table/column inventory follows.

| Version | Table | Columns / purpose (all DDL fields summarized from source) |
|---|---|---|
| v1 | `repositories` | `id`, `canonical_git_common_dir`, `created_at_ms`, `registered_by_actor`, `registered_by_session`, `registered_by_harness`; common-dir unique. |
| v1 | `repository_remotes` | `repository_id`, `name`, `url`; composite PK; FK to repository. |
| v1 | `worktrees` | `id`, `repository_id`, `canonical_path`, `git_dir`, `linked`, `branch`, `head_commit`, `registered_at_ms`; unique repository/path. |
| v1 | `idempotency_keys` | `key`, `operation`, `request_bytes`, `response_json`, `created_at_ms`; key PK. |
| v2 | `work_items` | `id`, `title`, `description`, `version`, `created_at_ms`, `created_by_actor/session/harness`. |
| v2 | `work_item_repositories` | `work_item_id`, `repository_id`; composite PK for explicit many-to-many. |
| v2 | `tasks` | `id`, `work_item_id`, `title`, `description`, `owner_actor`, `default_approver_actor`, `version`, creation time/actor/session/harness. |
| v2 | `task_editors` | `task_id`, `actor`; composite PK. |
| v2 | `stages` | `id`, `task_id`, `title`, `description`, `required`, `approver_actor`, `definition_revision`, `version`, creation time/actor/session/harness; `(task_id,id)` unique. |
| v2 | `stage_dependencies` | `task_id`, `stage_id`, `depends_on_stage_id`, `created_at_ms`; composite PK/FKs enforce same task, no self-edge. |
| v3 | `task_closures` | `task_id`, `outcome`, `reason`, close time/actor/session/harness; outcome/reason shape constrained. |
| v3 | `stage_assignments` | `stage_id`, `task_id`, `assignee_actor`, assignment time/actor/session/harness. |
| v3 | `stage_supersessions` | superseded/superseding stage IDs, task ID, time/actor/session/harness; IDs distinct; each side unique. |
| v3 | `attempts` | `id`, task/stage, `attempt_number`, unique `claim_id`, `generation`, executor actor/session/harness, definition revision/title/description/required snapshot, start time, lifecycle/interruption fields, execution outcome/reason, submit time, review state/reason/time/reviewer metadata. |
| v3 | `claims` | claim/task/stage/attempt IDs, generation, holder actor/session/harness, lease/acquisition/renewal/expiry, end time/reason/actor/session/harness; unique open claim per stage. |
| v4 | `findings` | `id`, repository, title/description, disposition/reason, optional work/task/stage/attempt origins, version, creation/update times and actor/session/harness. |
| v4 | `evidence` | `id`, target entity, optional attempt/finding target, `kind`, `reference`, `inline_text`, description/source, creation time/actor/session/harness; exactly one target and reference or inline content. |
| v4 | `external_refs` | `id`, target entity, one matching work/task/stage/attempt/finding ID, system, external ID/URL/title, creation time/actor/session/harness. |
| v4 | `worktree_work_item_bindings` | `worktree_id`, `work_item_id`, bound time/actor/session/harness; one binding per worktree. |
| v5 | `stage_deferrals` | stage/task IDs, reason, optional `until_ms`, deferred time/actor/session/harness. |
| v5 | `task_deferrals` | task ID, reason, optional `until_ms`, deferred time/actor/session/harness. |
| v6 | `attempt_blockers` | attempt ID, fixed `class='external'`, nonempty `unblock_action`, recorded time/actor/session/harness. |
| v6 | `attempt_evidence_waivers` | attempt ID, reason, waived time/actor/session/harness. |
| v6 | `evidence_artifacts` | evidence ID, URI, normalized lowercase 64-char SHA-256, optional media type, recorded time. |

**DDL citations:** v1 `src/storage/schema.rs:202-243`; v2 `:251-335`; v3 `:345-548`; v4 `:558-692`; v5 `:694-719`; v6 `:721-765`. This table inventory is a source summary, not an independent schema dump.

- Every table is declared `STRICT`; IDs are fixed-width 16-byte BLOBs with checks, versions/generations are positive, and foreign keys use restrictive deletes. Source: DDL ranges above; examples `schema.rs:202-234,276-332,400-548`.
- Rust entity IDs are distinct private-field newtypes, rendered with entity prefixes and generated as UUIDv7, stored as 16-byte SQLite BLOBs; UUID order is explicitly not causal order. Source: `src/ids.rs:1-10,43-85`.
- `Version` and `Generation` are distinct positive checked counters with overflow errors rather than wraparound. Source: `src/version.rs:1-7,40-68`.
- `ActorMetadata` explicitly calls identity advisory and never authenticates anyone; role checks resolve recorded responsibilities by string equality. Source: `src/models.rs:54-60`; `src/roles.rs:8-19,50-64`.
- Attempt lifecycle uses SQL checks to prevent impossible combinations: active has no result/review; interrupted has an interruption record but no submitted outcome; submitted must have a valid outcome; failed/blocked need a reason; successful submissions carry review state. Source: `src/storage/schema.rs:419-490`.
- Partial unique indexes allow at most one accepted and one pending-review attempt per stage; claims allow at most one open record per stage. Source: `src/storage/schema.rs:492-547`.
- `attempts` snapshot stage definition revision/title/description/required at claim, so workflow-definition edits must specify whether new policy/verifier semantics apply to existing attempts. Source: `src/storage/schema.rs:400-418`.
- Evidence is append-only; it can target attempts or findings and carry an artifact URI/hash/media type, but no verifier identity, input fingerprint, freshness or authenticity proof is encoded. Source: `src/storage/schema.rs:596-618,728-764`; documented no edit/delete contract at `commands.md:392-421`.
- `STRICT` tables and explicit FKs guard persisted shapes, but many semantic invariants still require the transactional Rust state machine; not every policy can be expressed as a local CHECK. Source: `src/storage/schema.rs:321-335,419-490,503-547` and `src/execution.rs:1-19`.
- Schema DDL documents freeze prior versions and avoid rewriting prior rows; migration order is serialized under the write lock, including first-time concurrent initialization. Source: `src/storage/schema.rs:4-16,789-823`.
- Schema v6 is additive on top of v5; it adds typed external blockers, evidence waivers and artifact metadata rather than changing the legacy attempts/evidence tables. Source: `src/storage/schema.rs:721-765`.
- Findings are repository-scoped; documentation explicitly says they are not inferred and block nothing. Source: `commands.md:367-390`. Current gate does not treat an open finding as runnable work.
- Successful stage submit requires at least one evidence row unless a reasoned waiver is recorded; this is existence/attachment validation, not semantic verifier validation. Blocked submit requires external classification plus an unblock action. Source: `commands.md:354-365`; v6 DDL `schema.rs:730-751`.
- Migrations apply `PRAGMA user_version` inside `BEGIN IMMEDIATE`; schema evolution is additive, with collision/foreign-schema checks and rejection of future schemas. Fresh DB (`user_version=0`) applies v1 through v6; v1–v5 upgrade additively; other unsupported versions fail. Source: `src/storage/schema.rs:4-16,789-877`; writer version constant: `src/storage/mod.rs:89-90`.
- Reads of an old DB return `migration_required`; they do not auto-upgrade. Future DBs return `schema_too_new`; explicit `migrate` is separate from ordinary reads. Source: `src/error.rs:31-36`; `src/status.rs:11-19`; `commands.md:137-150`.
- Read connections are SQLite read-only plus `query_only`; they do not create/migrate the DB. The write path creates the directory, enables FKs, applies schema transactionally, then switches to WAL. Source: `src/storage/mod.rs:18-34`; `src/storage/conn.rs:17-18,33-58`.
- Mutations centralize under `Database::mutate_idempotent`, begin immediate, check receipts first, write domain rows and receipt atomically, and return stored original responses on exact replay. Source: `src/storage/mod.rs:527-603,730-775`; module contract `:31-38`.
- Default DB is `<state-root>/olorin/olorin.sqlite3`; explicit `--db-path` wins. Source: `src/paths.rs:1-15,22-31,54-91`.
- This is one user-level state DB by default, not one DB per repository; `--db-path` can override it. Repository scope is implemented through joins and explicit repository identity. Source: `src/paths.rs:4-15,54-91`; `src/storage/mod.rs:47-53`.
- Git remotes are sanitized for userinfo, query and fragment, but URL path components and local paths may remain sensitive and visible. Indexing or analytics must not assume remote URLs are harmless identifiers. Source: `src/discovery/mod.rs:45-53`.

### 2.3 CLI and machine contract

- The documented reference inventories 51 leaf subcommands (`integrations/skills/olorin/references/commands.md:1-4`). Root command families: `status`, `gate`, `migrate`, `repo`, `worktree`, `work`, `task`, `stage`, `finding`, `evidence`, `ref`; telemetry's frozen vocabulary corroborates these names (`src/telemetry.rs:161-175`).
- Optimistic writes carry expected entity versions; stage topology edits use task versions, while stage definition edits use stage versions. Stale writes are structured conflicts rather than silent overwrites. Source: `commands.md:64-77`; task/stage versions are SQL-checked positive at `schema.rs:255-317`.
- Role-like permissions are enforced against task owner/editor/approver and claim-holder actor strings; they do not authenticate those strings. The CLI should continue reporting safe structured refusals rather than inventing a principal identity. Source: `commands.md:354-360`; `src/telemetry.rs:74-79`.
- **Envelope version 1 is distinct from DB schema version 6.** Every invocation returns one compact JSON document with `schema_version:1`, `ok`, dotted command ID (or null on parse failure), and exactly one of `.result` / `.error`; output rendering and constants are in `src/output.rs:1-19,21-67`. Human-readable reference: `integrations/skills/olorin/references/commands.md:22-44`.
- Exit codes: `0` success; `2` usage; `3` not found; `4` conflict/ambiguous; `5` invalid transition; `6` storage/migration-required/schema-too-new/invalid-persisted-data; `7` not implemented; `8` internal; `10` gate refusal while work remains. Exit 10 is a successful decision envelope, not an error code. Source: `src/error.rs:63-91`; `commands.md:46-62`.
- Ledger writes require opaque caller `--idempotency-key` plus actor/session/harness attribution (flags or environment); missing/blank attribution is rejected before storage. `migrate` is an explicit infrastructure-write exception; reads including gate never take a key. Source: `commands.md:11-20,137-150`; idempotency key validation is 1–200 UTF-8 bytes, no control chars or surrounding whitespace (`src/idempotency.rs:1-47`).
- Actor/session/harness are **advisory caller metadata, not authenticated identity**; gates and permissions compare supplied names. Do not treat the `actor` string as an access-control principal. Source: telemetry calls these fields advisory (`src/telemetry.rs:74-79`); integration contract discusses same-name requirement (`integrations/pi/README.md:92-111`).
- Same key + same command/request bytes replays original result; different bytes or operation is conflict. This is global within the database key table. Source: `commands.md:438-445`; `schema.rs:236-242`; `storage/mod.rs:527-603,730-775`.
- Pagination defaults to 50, max 200; list cursors are opaque, bound to list family and resolved scope. Work/task/finding reads default to repository scope where resolvable, with explicit global opt-in; status exposes full counts while active task rows are paged. Source: `src/storage/mod.rs:92-100`; `commands.md:90-110,190-198`.
- `olor gate` considers every open stage on an open task, required **and optional**. `eligible`, `submitted` awaiting review, and `stale` are runnable. It allows stop only when none runnable, no unclassified deferral/external block, and no live claim held by the requested actor. Peer claims do not hold that caller's gate; absent actor, no claim is treated as the caller's. Source: `commands.md:112-135`.
- Gate on no DB, non-Git path or unregistered repository allows stop (`can_stop:true`, exit 0); gate never creates or migrates the DB. Source: `commands.md:129-135`; tested at `tests/gate_cli.rs:498-552`.
- Gate is broader than task completion: optional open stages can hold the stop gate, while the acceptance predicate for task completion follows required-stage semantics. Do not substitute gate results for completion rules. Sources: gate `commands.md:118-135`; completion rule `docs/phase-3-contract.md:71-79,380,438`.
- Gate scans beyond the status report's 50-task page to find runnable work; a test places a required stage on task 56 and expects exit 10. Source: `tests/gate_cli.rs:594-640`.

### 2.4 Harness integrations and operational boundaries

- Pi gate is an external extension, not an Olorin core hook. It invokes `olor gate` at `agent_before_settle`, 1500 ms timeout; it forces at most two continuations per user instruction and resets at next non-extension input. Source: `integrations/pi/README.md:3-9,35-54`; `integrations/pi/olorin-gate/index.ts:17-20,145-178`.
- Pi fails open on missing binary, timeout, other exit codes, invalid JSON or handler exception. It only reacts to gate exit 10 and successful parsing. Source: `integrations/pi/README.md:56-66`; `index.ts:149-178`.
- The adapter passes `--actor pi-adapter` unless `OLOR_ACTOR` overrides; writes in that session must use the matching actor to distinguish its own claim from a peer's. Source: `README.md:92-111`.
- `integrations/AGENTS.md` (agent-facing integration snippet) tells agents to run read-only orientation, create a work plan/DAG for multistep work, attribute writes, and observe gate semantics; these are user workflow conventions, not authentication or core enforcement. Source: `integrations/AGENTS.md:1-9`.
- `integrations/skills/olorin/references/commands.md` provides CLI contracts and one schema; the Pi README and extension provide an additional adapter. This is the existing extension shape: external integration consumes stable JSON/exit codes, preserving a harness-agnostic binary.
- Telemetry is an important qualification to “read-only”: enabled by default, opt-out via `OLOR_TELEMETRY`, content-free and local JSONL outside the DB directory; failures are swallowed and do not affect stdout/stderr or exit status. Source: `src/telemetry.rs:1-22,30-35,107-120,246-275`; path `src/paths.rs:12-15,95-100`.
- Telemetry records invocation command/result/error class and advisory actor/session/harness, not domain stage/finding/evidence events. Source: `src/telemetry.rs:51-80`; this constrains what E can derive without querying the ledger.

## 3. Evidence classes and limits of this audit

- **Observed in code:** one package, five direct runtime dependencies, v6 / 24 owned tables, local SQLite mutation protocol, fixed Git probes, versioned JSON envelope and the Pi adapter behavior described above.
- **Executed here:** tests/build/check commands and measured counts in §5. The report cites source for behavior and logs results as measurements; no proposed Area A–F implementation or accuracy claim was tested.
- **Documented contract:** CLI reference and integration docs are not independent experiments. Contracts cited above are cross-checked against source where feasible; docs themselves may drift. `docs/architecture.md` is explicitly marked a proposal and is stale for current license/version.
- **Inferred boundary:** existing append-only evidence is a natural intake format for third-party results; an external executable/daemon is not required for ingestion. A separate derived index could avoid polluting the ledger, but would add lifecycle/portability burdens. Neither approach has been prototyped.
- **Inferred boundary:** gate is a deterministic work-stop decision, not a general policy DSL. Treating findings or static analyzer results as hard blocks requires a new explicit policy contract, not a silent change to current `gate` semantics.
- **Untested hypotheses:** whether a native semantic guardrail yields acceptable precision; source graph storage/indexing cost; common verifier protocol and trust model; useful formal model coverage; stable recurring-finding identity; desirable workflow template UX. No external upstream claims, licenses, benchmarks, or performance were evaluated in Assignment 0.
- **Estimate caveat:** effort bands in §4 are rough implementation-planning ranges for one senior Rust engineer, assuming existing test infrastructure, CLI-only UX, no service/GUI, no backfill and no external security/legal audit. They are not estimates from an implementation prototype.

## 4. Architecture map and extension-point matrix (Areas A–F)

Cross-cutting rule: keep the canonical ledger in SQLite; make derived analysis reproducible/optional; keep gate transitions deterministic; use additive migrations and explicitly versioned CLI fields. `SCHEMA_VERSION` is 6 today (`src/storage/mod.rs:89-90`). Estimates refer to a minimally useful Olorin integration only, not the upstream product implementation.

| Area | Existing attachment point and fit | Main impacts / boundary | Baseline recommendation and rough effort |
|---|---|---|---|
| **A — guardrails / policy** | Findings + attempt evidence can hold analyzer output; stage requirements and gate already express work-stop state. Findings currently block nothing and are never inferred (`commands.md:367-390`). | Real policy needs defined rule inputs, severity/scope/version semantics, explicit advisory-vs-blocking behavior and perhaps new structured results/config tables. Do not make model text an access-control or transition authority. No parser/policy dependency exists now (`Cargo.toml:22-27`). | **Integrate first as advisory external output; defer hard policy gate.** A narrowly scoped typed policy config/evaluator: ~1–3 weeks. Native semantic rules and precision validation: several additional weeks; not sized from evidence. |
| **B — code intelligence** | `discovery` only resolves Git physical context (`discovery/mod.rs:1-15,55-68`); references/evidence can link an external graph/index result. | Native indexing requires parsing, language support, cache invalidation, source identity and likely significant new dependencies/storage. Must remain derived from repo content, not an authoritative work-state table. Source scanning and graph freshness are untested. | **Reuse an external index first; integrate selected facts as evidence/refs. Defer native graph.** Minimal artifact bridge ~2–5 days; a robust native index is likely multi-week and ongoing maintenance. |
| **C — verifier engine** | `attempts`, `evidence`, `evidence_artifacts`, `attempt_evidence_waivers` and `stage submit` are the clearest direct fit (`schema.rs:400-490,596-618,728-764`; `commands.md:354-365`). | Current evidence records no executor, verifier version, command, input digest, start/end, outcome, diagnostic set or freshness. Adding these safely likely means additive schema/CLI changes and an explicit contract; running arbitrary tools inside a claim would violate the current no-runner boundary. | **Build a structured result-ingestion contract; integrate runners out-of-process.** Typed result persistence + CLI: ~1–3 weeks; runner sandbox/security is a separate, unestimated project. |
| **D — formal methods** | The pure DAG/state evaluator and SQL checks provide a finite contract to model; test suites already exercise transitions (`src/storage/schema.rs:321-335,419-543`; `tests/phase3_claims.rs`; `tests/gate_cli.rs`). | Model-checker output is not automatically proof of a production attempt. Avoid runtime solver dependency or silently allowing a tool's “proved” label to authorize transition. Need a maintained correspondence between model and Rust/SQL semantics. | **Integrate formal analysis in development/CI first; defer runtime feature.** A bounded model of gate/claim transitions ~3–7 days; broader proof pipeline likely weeks. |
| **E — analytics** | Attempts/claims, outcomes, findings, evidence and local command telemetry supply useful read-only inputs (`schema.rs:400-543,558-618`; `telemetry.rs:51-80`). | Telemetry is invocation-level and content-free; findings only retain latest disposition, not an event history; no recurrence identity or metrics API exists. A dashboard/service would violate current surface; local aggregate queries can remain read-only. | **Prototype read-only SQL/JSON summaries before new storage.** Minimal aggregate command/report ~2–5 days; durable history and identity model ~1–3 weeks with compatibility implications. |
| **F — user workflows / onboarding** | `task create --graph-json|--graph-file` and `stage graph apply` already accept validated DAG descriptions; unknown fields are rejected (`commands.md:316-341`). | No template/config discovery, inferred plans, wizard, or project command runner exists. Config updates must define application to existing tasks/attempt snapshots; onboarding cannot auto-register/bind or run project tools without consent. | **Build config-to-existing-graph import, not a workflow engine.** Simple validated workflow file ~3–7 days; onboarding UX and migration semantics ~1–2 weeks. |

**Alternatives/trade-offs (baseline-only):**

- For A/B/C, embed analyzers or verifiers in `olor` vs. accept reports from external tools. Embedded execution improves convenience but adds platform, dependency, subprocess trust and failure-isolation risk; external ingestion aligns with existing `evidence` and CLI boundaries but requires provenance/freshness fields if results will influence decisions.
- For D, runtime solver vs. CI/model tests. CI avoids runtime/availability cost and keeps final state transitions in Rust/SQLite; its guarantee depends on model correspondence and test maintenance.
- For E, derive aggregates from current rows vs. add immutable domain-event history. Current rows are simple and low-maintenance but cannot reliably reconstruct past finding/ownership transitions; event history is more complete but schema/storage/retention cost is real.
- For F, config mapping into existing DAG vs. new workflow engine. The former preserves current state model and validation; the latter duplicates transitions, authorization metadata, error semantics and migration responsibilities.
- **Licensing:** Olorin's current license is AGPL-3.0-or-later (`Cargo.toml:11`). No third-party library/tool was evaluated or recommended as license-compatible in this baseline; any chosen dependency/tool requires license and distribution review before adoption.
- **Portability / maintenance:** core currently uses `rusqlite` bundled SQLite and common Rust crates; Git is an external executable requirement for discovery. Parser databases, solver runtimes, or verifier executors would add operating-system support, binary size, language/tool version and cache maintenance obligations. No support-matrix experiment was run.

## 5. Measured baseline checks

### Environment and exact commands

- HEAD: `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614`; origin: `git@github.com:1cadumagalhaes/olorin.git` (permalink above).
- Toolchain commands: `rustc --version` → `rustc 1.100.0 (0ef1bc386 2026-11-09)`; `cargo --version` → `cargo 1.100.0 (3acc79c0c 2026-11-05)`. `git rev-parse HEAD` → `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614`.
- Test isolation: `HOME` and `XDG_STATE_HOME` pointed to a fresh `/tmp/olorin-baseline-home.*`; `CARGO_HOME=/home/cadu/.cargo`, `RUSTUP_HOME=/home/cadu/.rustup`, and `OLOR_TELEMETRY=0`. Test-created databases use fixtures/temp directories; no tests were aimed at the user's default DB.
- Successful command: `cargo test --workspace --quiet` (stdout filtered to suite summaries), exit **0**; **574 passed, 0 failed, 0 ignored, 0 filtered, across 29 test targets/suites** (26 integration binaries, library, binary, doctests). A first isolated attempt with temporary HOME exited 1 before reporting any test targets; its diagnostic was not retained. The rerun with explicit Cargo/Rustup homes passed. Treat the first failure as an unresolved harness/environment attempt, not a source test result.
- Successful project gate: `make check`, exit **0**. Its exact Makefile targets are (`Makefile:8-42`):
  - `fmt-check`: `cargo fmt --all -- --check`.
  - `clippy`: `cargo clippy --workspace --all-targets -- -D warnings`.
  - `test`: `cargo test --workspace` (574 passed).
  - `llms-check`: build, then `sh scripts/check-llms.sh` (51 leaf commands and 24 links checked).
  - `install-check`: shell syntax checks plus `sh scripts/test-install.sh` (11 scenarios).
  - `gate-check`: build, shell syntax check and `sh integrations/pi/selftest.sh` (5 CLI cases plus 6 extension assertions, including the 2-continuation cap; see `integrations/pi/README.md:68-82`).
- Successful command: `cargo build --release`, exit **0**. Measured `target/release/olor`: **6,724,968 bytes** (6.72 MB decimal / 6.41 MiB); includes thin LTO and stripped symbols. This is one local Linux build, not a reproducible cross-platform size benchmark.
- Measured LOC command: `wc -l src/*.rs src/{cli,discovery,storage}/*.rs tests/*.rs` plus `find` counts: **68,079 Rust lines total**, **33** source `.rs` files, **26** top-level integration test files. This is raw line count, not logical LOC or a complexity measure.
- No benchmark, memory profile, source-index experiment, verifier execution, model-checker experiment, license audit, or cross-platform build was run.

### Per-target `cargo test --workspace --quiet` counts

| Target | Passed | Target | Passed |
|---|---:|---|---:|
| library unit tests | 239 | binary unit tests | 0 |
| `discovery_git` | 20 | `foundation_cli` | 16 |
| `foundation_storage` | 36 | `gate_cli` | 16 |
| `phase2_dag` | 17 | `phase2_stage` | 21 |
| `phase2_task` | 17 | `phase2_work` | 12 |
| `phase3_claims` | 42 | `phase3_cli` | 15 |
| `phase3_schema` | 14 | `phase4_cli` | 5 |
| `phase4_context` | 2 | `phase4_findings` | 6 |
| `phase4_schema` | 10 | `phase4_status` | 3 |
| `phase5_hardening` | 13 | `phase5_properties` | 3 |
| `phase5_scenarios` | 3 | `phase6_evidence` | 8 |
| `phase6_schema` | 6 | `telemetry_cli` | 16 |
| `v02_features` | 11 | `v02_migrate` | 7 |
| `v02_pagination` | 9 | `v02_scope` | 7 |
| doctests | 0 | **Total** | **574** |

### Negative evidence and workspace status

- Before/after test runs used isolated state roots and disabled telemetry. The user's default database was not used as a fixture and no Olorin write command was issued against it. The audit run also compared the recorded DB checksum before/after; no change was detected.
- `git status --short` at start: `?? docs/research/usage-review/` and `?? olorin-expansion-spec.md`; both were pre-existing untracked entries. They were not edited or removed. `docs/research/expansion/` was created for this report.
- Builds wrote only ignored build outputs under existing `target/`; no tracked source/docs/manifests changed.

## 6. Backward-compatibility invariants and hard failure modes

Any expansion must preserve or deliberately version all of the following before merging implementation:

1. **One stable JSON envelope:** `schema_version:1`, `ok`, dotted `command`, `.result` or `.error`; one JSON document on stdout, no user-facing stderr noise. Source: `src/output.rs:1-19,21-67`; `commands.md:22-44`.
2. **Exit-code semantics:** retain `0,2,3,4,5,6,7,8`; `10` means only gate says do not stop and stays a successful envelope. Source: `src/error.rs:63-91`.
3. **No silent semantic change to `gate`:** required and optional open stages, stale claims, caller-held claims, unclassified deferrals and external blockers have defined effects. Missing/unregistered state currently fails open with exit 0. Source: `commands.md:112-135`; `tests/gate_cli.rs:319-392,498-552,594-640`.
4. **Read-only stays read-only for domain state:** gate/status/list never initialize or migrate the DB. SQLite may still create WAL coordination sidecars when reading a WAL database (test documents this), and separate local telemetry can append outside the DB. Source: `src/storage/conn.rs:45-58`; `tests/gate_cli.rs:498-530`; `src/telemetry.rs:20-22,246-275`.
5. **Atomic additive schema evolution:** new fields/tables require migration/version bump; preserve old rows and frozen DDL; reject unknown/future/colliding schemas without partial mutation. Source: `src/storage/schema.rs:4-16,767-877`; `src/storage/mod.rs:24-34`.
6. **Global idempotency must be first-class:** same key + same canonical request returns the original result exactly once; conflict on changed bytes/command. New mutations need stable request encoding and write receipt in the same transaction. Source: `src/storage/mod.rs:31-38,527-603,730-775`; `commands.md:438-445`.
7. **Concurrency correctness is transaction-level:** `BEGIN IMMEDIATE`, bounded SQLite busy wait, FK enforcement, in-transaction revalidation, and no external process/network call while holding write lock. Source: `src/storage/conn.rs:17-18,45-58`; `src/storage/mod.rs:31-34,527-603`.
8. **Claim tokens are fencing tokens:** post-claim writes use `(claim_id,generation)`; a superseded claim must fail with `claim_fenced`, never be accepted based only on actor/lease/time. Source: `schema.rs:400-418,503-547`; `commands.md:352-360`.
9. **Don't turn advisory attribution into authentication:** actor/session/harness strings are caller inputs. New policy code cannot claim identity verification without a separately designed trust/auth mechanism.
10. **Preserve explicit repository identity and binding:** canonical Git common directory identifies repository; worktree is distinct; remotes are hints; no auto-registration/merge/binding. Source: `schema.rs:202-234,677-691`; `src/storage/mod.rs:42-45`; `discovery/mod.rs:45-53`.
11. **Keep workflow definition and executed snapshot distinct:** definition revisions/attempt snapshots are historical facts; config updates must not rewrite prior attempts or silently change their policy meaning. Source: `schema.rs:301-317,400-418`.
12. **Evidence is append-only, not self-authenticating:** do not assert verifier success, artifact freshness, or review approval from mere row presence. Keep waivers explicit, reasoned and attributed. Source: `schema.rs:596-618,728-764`; `commands.md:354-365,392-421`.
13. **DAG input is fail-closed:** reject duplicate keys/invalid same-task edges/cycles and unknown JSON fields; never silently execute an incomplete graph. Source: `commands.md:316-341`; `schema.rs:321-335`.
14. **Scope/cursor isolation:** preserve repository/global scoping, 1–200 limit bounds, and cursor binding to list family plus resolved scope. Source: `src/storage/mod.rs:92-100`; `commands.md:190-198`.
15. **No side effects from Git discovery:** fixed Git probes only, no lazy fetch, no repository writes; classify broken Git state as error instead of pretending “not Git”. Source: `src/discovery/mod.rs:1-43,224-262`.
16. **Pi remains fail-open:** new gate data/schema must not make a missing/slow/incompatible binary hang or break a Pi session; preserve its timeout/cap and exit-10-only trigger unless adapter contract is intentionally revised. Source: `integrations/pi/README.md:35-66`; `index.ts:17-20,149-178`.
17. **Local telemetry remains opt-out/content-free/best-effort:** no secrets, titles, paths, URLs or evidence content; logging errors must not alter command result. Source: `src/telemetry.rs:1-22,51-80,246-275`.
18. **License and packaging are product constraints:** direct dependency additions and linked tools need AGPL/distribution review; do not describe a selected upstream tool as compatible until reviewed. Source: `Cargo.toml:11,22-27`.

High-risk failure modes for proposed work: stale policy against mutable definitions; false positive hard blocks that strand `gate`; verifier output from an old code revision; claim release without fencing; broad subprocess execution under a caller-controlled repository; expensive extraction inside an SQLite write transaction; schema migration that rewrites old attempts/evidence; or any adapter treating gate exit 10 as an ordinary failure instead of a control decision.

## 7. Open questions, decision gates and minimal next experiments

1. **Policy semantics (A):** Which facts are advisory vs. blocking? Are findings ever intended to affect gate, and if so with what explicit user opt-in, severity, scope and expiry? Gate currently blocks on workflow state, not analyzer findings.
2. **Code graph (B):** Which measurable user question justifies an index? What is the source identity (commit/worktree), refresh/invalidation rule, supported-language bar and persistence owner? Start by comparing external graph artifacts against a hand-picked fixture; no implementation based only on feature lists.
3. **Verifier contract (C):** Define verifier ID/version, runner identity, input/code digest, scope, start/end, outcome, diagnostics, evidence links, freshness and revocation. Decide if Olorin stores only imported attestations or launches any runner. Keep claim/accept authority independent pending trust design.
4. **Formal methods (D):** Which bounded subsystem produces a useful guarantee? Start with a state model of claim generation, submit/review and gate; cross-check modeled transitions against existing Rust tests. State explicitly that model output does not authenticate a real verifier run.
5. **Analytics (E):** What decisions need historical trend data that current attempt/finding rows cannot answer? Specify recurrence identity across title changes, repo clones and reopened findings before adding event history.
6. **Workflows (F):** Should workflow files be immutable inputs, versioned templates or just task-creation conveniences? Define template updates vs. existing attempt snapshots, opt-in discovery and no-auto-bind rule.
7. **Compatibility:** Do Areas A–F remain one package and one SQLite DB, or is a separately rebuildable derived store justified? Identify schema ownership, backup/delete semantics, portability and cache corruption behavior before adding storage.
8. **Distribution:** Check every proposed dependency/tool's license, support status, Rust/toolchain/platform requirements and AGPL interaction independently; this audit makes no such upstream claims.
9. **Minimal next experiment:** For C, create one fixture-driven external verification report and ingest it only as append-only evidence against a synthetic attempt; measure schema/CLI changes and demonstrate stale-input rejection before any gate integration. For A/B, use that same tiny repository fixture and compare advisory output without mutating state. These are proposals for synthesis, not experiments performed here.
10. **Decision gate:** The synthesis phase should explicitly choose build/reuse/integrate/defer/reject for each area, state no-op alternative, users/value, maintenance/security cost, compatibility plan and testable acceptance criteria. No broad platform implementation should begin until these contracts and trust boundaries are reviewed.

## Source index

- Repo at audited commit: <https://github.com/1cadumagalhaes/olorin/tree/b77f84be9d5a97b22f7e28b5fb1a627ccaefd614>
- Manifest/build: `Cargo.toml:5-37`, `Makefile:8-42`.
- Current module/export map: `src/lib.rs:1-46`, `src/storage/mod.rs:55-100`.
- Storage DDL/version/migrations: `src/storage/schema.rs:4-16,116-142,202-243,251-335,345-548,558-765,767-877`.
- Connection/mutation/idempotency: `src/storage/conn.rs:17-58`, `src/storage/mod.rs:31-38,527-603,730-775`, `src/idempotency.rs:1-47`.
- CLI JSON/errors: `src/output.rs:1-67`, `src/error.rs:16-91`, `integrations/skills/olorin/references/commands.md:1-80,112-150`.
- Gate/tests: `commands.md:112-135`, `tests/gate_cli.rs:319-392,498-552,594-640`.
- Git and telemetry: `src/discovery/mod.rs:1-68,224-262`, `src/telemetry.rs:1-22,51-80,107-120,246-275`, `src/paths.rs:1-15,54-100`.
- Pi integration: `integrations/pi/README.md:3-111`, `integrations/pi/olorin-gate/index.ts:17-30,145-178`.
- Docs caveat: `docs/architecture.md:1-7` labels itself a proposal; current contract is source + `llms.txt` + command reference.
