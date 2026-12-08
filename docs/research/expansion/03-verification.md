# 03 — Extensible Verification Engine

**Status:** research proposal; no production code or Olorin state was changed.  
**Reviewed revision:** `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614` (2026-12-07 environment).  
**Recommendation:** build a small observation/policy core; reuse interchange formats; integrate selected adapters; defer a general plugin system and all proof semantics.

## 1. Executive conclusion and recommendation

### Verdict

- **Build** the durable observation record, freshness evaluation, explicit waiver/baseline workflow, and acceptance-policy hook. These are Olorin-specific state and cannot be delegated to a report format.
- **Reuse** SARIF 2.1.0 + Errata 01 for static-analysis diagnostics rather than inventing a universal diagnostic schema.
- **Integrate** minimal protocol adapters for Cargo messages, Go test events, common JUnit XML, and raw exit status. Preserve each unmodified report as an artifact.
- **Defer** a plugin ABI, broad built-in language tooling, remote execution, automatic onboarding, and proof logic. The adapter boundary should be versioned, but initial adapters should be compiled in.
- **Use a staged hybrid:** implement explicit report import first, then opt-in local subprocess execution behind verifier-definition trust. Import-only cannot prove its source; exec-only cannot consume normal CI reports. Neither alone serves both local and CI use.
- **Never execute** project commands from `status`, onboarding, `stage accept`, `stage submit`, or `olor gate`. Those commands only evaluate persisted observations and current fingerprints.

The core distinction is three layers: a process or external tool produces an **observation**; a protocol adapter **normalizes** that observation while retaining the raw artifact; a separate **policy evaluation** decides whether the exact observation satisfies a particular stage now. A bounded checker can be recorded as a passed verifier run, but that says only that the checker reported success for its recorded inputs and bounds. It is not a proof claim.

### Main compatibility and safety rules

- Keep schema-v6 `evidence` and `findings` semantics. Evidence continues to be caller-supplied provenance, not an executed verifier result; human findings remain non-blocking unless a separate policy explicitly uses them.
- A new required verifier is additive policy: successful `stage submit` and `stage accept` must consult it; a missing, failed, unsupported, malformed, timed-out, stale, or untrusted required observation cannot satisfy policy.
- Keep the existing JSON envelope and error/exit-code contract. A recorded `failed` verifier outcome is a successful act of recording an observation; the failure itself is `.result.outcome`, not a storage/CLI error.
- Preserve no-config behavior exactly after migration: no verifier is required and no subprocess is started. The current versioning contract still means an old database requires explicit `olor migrate` before reads after a schema-version upgrade; decide if that one-time upgrade friction is acceptable or if dual-read support is needed.

### Two highest-risk future implementation items

1. **Schema v7 migration:** current v6 is frozen and has strict migration/read rules. Add tables only; test copies from every supported version, migration collision refusal, concurrent migration, foreign keys, and unchanged legacy rows before release.
2. **Subprocess trust boundary:** repository commands are arbitrary code with the invoking user's privileges. Explicit approval is an audit interlock, not authentication or sandboxing. No read path may execute them; argv, environment, process-tree cleanup, output caps, and platform limits need security review.

## 2. Current Olorin facts and interchange standards

### Observed in this checkout

- `Cargo.toml:8-9,22-27` is a single Rust 2024 workspace with Rust 1.100 MSRV and only `clap`, `rusqlite`, `serde`, `serde_json`, and `uuid` direct dependencies. It currently has no XML parser, process-supervision library, or cryptographic hash crate for content fingerprints.
- `src/storage/mod.rs:90` declares `SCHEMA_VERSION = 6`. The schema is additive by version; the current v6 DDL is in `src/storage/schema.rs:729-765` and `docs/phase-6-contract.md:3-45`.
- v3 `attempts` snapshot the stage definition and record the attempt number, `claim_id`, `generation`, lifecycle, execution outcome, and review state (`src/storage/schema.rs:400-501`). `claims` persist a lease and monotonically distinct stage generation (`:503-555`). This is the right existing anchor for fenced run-to-attempt association.
- v4 `findings` are repository-scoped; they store title/description, disposition, optional origin IDs and author/version metadata (`src/storage/schema.rs:558-594`; `src/models.rs:1602-1618`). `evidence` targets exactly one attempt or finding and stores kind, caller-provided reference/inline text, source and actor (`src/storage/schema.rs:596-632`).
- v6 `attempt_evidence_waivers` stores a reason, time and advisory author for waiving the *evidence-presence* requirement; it has no verifier scope or expiry (`src/storage/schema.rs:742-751`; `docs/phase-6-contract.md:20-29`). `evidence_artifacts` stores a caller-provided URI and SHA-256 string, not bytes and not a digest Olorin computed (`:753-764`; `src/storage/context.rs:23-129`).
- `olor evidence add` validates metadata and stores it; it does not run a tool or verify the referenced artifact's bytes (`src/storage/context.rs:23-129`; `src/models.rs:1724-1754`). Thus evidence can remain useful as human/agent assertion, but cannot alone mean “verified.”
- A successful `stage submit` currently requires at least one attempt evidence row, or the caller may pass `--no-evidence --reason`; that waiver is persisted in the submit transaction (`src/storage/review.rs:250-398`). It checks the active `(claim_id, generation)`, holder, lease and stage/task conditions in the transaction.
- `stage accept` / `stage reject` require the stage's effective approver and the specified attempt to be pending review. The review helper does not evaluate verifier output (`src/storage/review.rs:529-626,796-850`). Submission/review outcomes remain the execution lifecycle, not a test protocol.
- `finding add` is explicit and repository-scoped; findings are independent of task closure and never block today (`src/storage/finding.rs:175-243`; `docs/state-machine.md:367-399`). Do not convert every tool diagnostic into `olor finding add`: that would mix ephemeral tool history with human triage and change existing status counts.
- `olor gate` is a read-only decision; missing/unregistered repositories do not create state (`src/cli/mod.rs:280-295`). The gate evaluates existing stage states (`src/storage/status.rs:290-388`) and emits exit 0 or 10 (`src/cli/mod.rs:4536-4548`; `docs/state-machine.md:446-490`). There is no verifier-policy check in it today.
- `llms.txt:5-12,34-56` describes version 0.3.0/schema v6, one JSON envelope, and explicitly says no subprocess execution. The CLI source likewise has no `verify` command (`src/cli/mod.rs:195-240,1022-1510`).
- The architecture explicitly forbids Git, network, or external processes while a `BEGIN IMMEDIATE` write transaction is open (`docs/architecture.md:42-52`). Run subprocesses between short transactions, never within them.
- Current DDL and models are already additive-friendly. `ensure_schema` applies DDL and updates `user_version` under one immediate transaction, refusing foreign object collisions (`src/storage/schema.rs:792-875`). Reads never migrate; the existing machine contract requires `olor migrate` for an older DB (`llms.txt:20-27,54-60`).

### Standards / upstream format facts checked

The links below are primary specifications or upstream documentation, not claims that Olorin already implements them.

- **SARIF 2.1.0 + Errata 01 (OASIS, 2023-08-28):** the standard JSON schema is published beside the specification. `runs[].tool.driver` identifies the tool and can carry its version; results carry `ruleId`, `level`, message and locations; `fingerprints` / `partialFingerprints` are tool-provided identity hints; invocation metadata includes `executionSuccessful`. These are useful interchange fields, not proof that a report is authentic or complete. Preserve unknown `properties` and retain the original report.
  - Specification: <https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/sarif-v2.1.0-errata01-os-complete.html>
  - Schema: <https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json>
  - `baselineState` in SARIF is not Olorin's requested four-state delta: SARIF includes `new`, `unchanged`, `updated`, and `absent`; Olorin should derive `fixed` and historical `reintroduced` without rewriting the raw SARIF result.
- **JUnit XML:** de facto, not one universal interchange schema. JUnit-team issue #2625 is specifically a request for an official XSD; pytest's implementation documents conformance to a Jenkins xunit XSD, illustrating a dialect choice. Common `testsuite(s)`, `testcase`, `failure`, `error`, and `skipped` are portable enough for a conservative adapter. Attribute extensions, retries, duplicate testcase names, output, xfail/xpass, suite counts, time units and attachments vary. Reject malformed core structure, preserve dialect/unknown fields and raw XML; do not treat a vendor XSD as universal.
  - JUnit team: <https://github.com/junit-team/junit5/issues/2625>
  - pytest implementation example: <https://docs.pytest.org/en/8.1.x/_modules/_pytest/junitxml.html>
- **Cargo `--message-format=json`:** Cargo documents newline-delimited JSON objects on stdout, with `reason` variants such as `compiler-message`, `compiler-artifact`, `build-script-executed`, and `build-finished`; compiler messages embed rustc diagnostics. Cargo warns that arbitrary build scripts/procedural macros may still write non-JSON output. This protocol describes build messages, not a portable Rust test-case report.
  - Cargo Book: <https://doc.rust-lang.org/cargo/reference/external-tools.html>
  - rustc JSON diagnostics: <https://doc.rust-lang.org/rustc/json.html> (one JSON object per line on stderr for rustc's own JSON mode; optional fields/enums may evolve).
- **Go `go test -json`:** a JSON-lines event stream (`Action`, `Package`, optional `Test`, `Elapsed`, `Output`, etc.); package events interleave and should be aggregated by package/test. Upstream recommends `go test -json` instead of converting a multi-package run with `test2json`.
  - Go tool docs: <https://pkg.go.dev/cmd/test2json>
- **pytest:** pytest's core documents terminal output and `--junitxml`; core does not define one universal JSON report schema. `pytest-reportlog` is an optional plugin with its own JSON-lines event contract (`$report_type`); pin the plugin/schema version if used. JUnit family and xfail behavior require dialect-aware mapping.
  - pytest output: <https://docs.pytest.org/en/stable/how-to/output.html>
  - reportlog: <https://github.com/pytest-dev/pytest-reportlog>
- **TAP:** TAP 14 has a published text protocol covering version, plan, test points, directives, nested subtests, bailout and YAML diagnostics. It is parseable but less self-describing than SARIF for static findings; defer it unless fixtures show demand.
  - Specification: <https://testanything.org/tap-version-14-specification.html>
- **Raw exit codes:** no interchange standard is needed for a generic command runner. Exit status is meaningful only under a declared verifier policy; a timeout, signal, missing executable, invalid report, truncated output, or empty required scan is not a pass.

### Recommended protocol support

- Native core: versioned run envelope, raw exit / spawn / timeout observation, SARIF 2.1.0 parser, JSON-lines framing, and normalized diagnostic primitives.
- Small adapters: Cargo build-message JSON (not Rust test cases), Go `go test -json` package/test aggregation, and a documented common JUnit subset with a recorded dialect.
- Optional adapter: pytest-reportlog only when pinned by the verifier definition; pytest JUnit uses the JUnit adapter plus explicit pytest-dialect handling.
- Raw-only initially: TAP 14, Semguard/Desloppify until their concrete report protocols are audited, proprietary formal-checker formats, arbitrary JSON, unknown JUnit dialect extensions, and any malformed/unsupported protocol. Store opaque formal metadata such as spec fingerprint, bounds, assumptions and counterexamples; Agent 4 defines their meaning.

## 3. Evidence categories: observation, standards, proposal, hypotheses

| Label | What is established here | What must not be inferred |
|---|---|---|
| **Observed behavior** | Current source/schema and the local command measurements in §5. | No future verifier feature is implemented or tested by those measurements. |
| **Standards / upstream claims** | Published field definitions and behavior linked in §2. | A schema-valid report is not authenticated, complete, or a proof. |
| **Proposed design** | The v7 schema/CLI and policy contract in §6. | Not a committed API, frozen names, or migration implementation. |
| **Untested hypotheses** | Full-content hashing is affordable for small repositories; SARIF can be the useful common diagnostic adapter. | Do not generalize the 4.1 MB Olorin measurement or assume every tool emits correct reports. |

Specifically, a verifier observation records a tool's statement and execution context. A normalized finding is a parsing result. Acceptance is a policy decision about a run, scope, current inputs, trust, attempt and waiver. A formal tool may put `spec_fingerprint`, `bounds`, `assumptions`, `counterexamples`, method and claimed status in a retained structured payload; Olorin must not rename “bounded check passed” to “proved.”

## 4. Alternatives and trade-offs

### Execution mode

| Mode | Strengths | Main gaps / risks | Rough effort* |
|---|---|---|---|
| Direct execution only | Reproducible local invocation; Olorin captures start/end, exit, logs and fingerprint. | Repo-defined code runs as the user; excludes CI-produced evidence; process-tree/resource controls are platform-specific; no attestation against malicious tool. | 6–10 engineer-weeks for a safe cross-platform first cut, including adapters/tests. |
| Import only | No subprocess attack surface; CI and specialized tools keep owning execution; easy to retain raw report. | Report can be forged, stale or detached from the actual worktree; source environment/version may be missing; parser must reject incomplete reports. | 2–4 engineer-weeks for SARIF, artifact hashing, runs and policy integration. |
| **Hybrid (recommended)** | One observation contract for local and CI; provenance remains explicit; staged trust boundary. | Highest surface area; importer and runner can disagree; external reports need a separate trust decision. | 8–14 engineer-weeks, staged; security/platform hardening may add more. |

\*Order-of-magnitude for one experienced Rust maintainer, one CLI, local SQLite, no daemon/UI, no remote execution service or cryptographic CI attestation. These estimates include tests and a migration prototype, not user research.

### Diagnostic model

- **SARIF-first** for normalized static-analysis diagnostics: standard fields and rule identity reduce custom glue; raw SARIF remains authoritative for unmapped fields.
- **JUnit subset + language adapters** for test execution: JUnit is common but dialects prevent treating it as a universal schema. Cargo build JSON and Go test JSON each need a small version-aware adapter.
- **Olorin-custom-only** would make parser semantics easy to control but force every external tool to write a bespoke format. Avoid.
- **Reusing `findings` for tool output** changes a human triage table into a run-history/baseline store. Avoid: store tool diagnostics separately and allow explicit many-to-many links to human findings.

### Fingerprinting strategies

| Strategy | Correctness and cost | Decision |
|---|---|---|
| Git HEAD only | O(1), misses staged/unstaged edits, untracked files, ignore/config changes and tool version. Unsound. | Reject. |
| Git status + mtime/size cache | Fast, but timestamp granularity, restored timestamps, symlinks and file replacement can produce false reuse. | Optimization only after content hash verification; never the trust root. |
| Declared-scope content hash | Hash bytes and path/type/mode for explicit inputs, lock/config/spec files, command/protocol/parser version, environment assumptions and tool version. Work proportional to selected input bytes. | Preferred for reusable observations. |
| Broad repository content hash | Tracked plus nonignored untracked files; conservative when scope is unknown. Ignores `.git`; ignore policy itself is an input. | Default fallback; disable cross-run reuse if the command can read undeclared ignored/external inputs. |
| Immutable run snapshot | Bind execution to a copied/snapshotted input tree; prevents other agents' live edits from mixing with the run. Copy/storage cost and platform isolation complexity. | Required for the strongest acceptance guarantee; make snapshot mode explicit and measure before broad rollout. |

Default when scope is omitted: include all tracked and nonignored untracked files, deletions, modes/symlink targets, relevant ignore rules, verifier definition/policy, parser version, lockfiles and version-probe output; mark the run non-cacheable unless scope completeness is declared. A command that reads ignored files, network state, external specs or secrets must declare them or be rerun; hashing a repository cannot discover arbitrary runtime reads.

### Trust and portability

- A definition's `command` is an argv array; `sh -c` / `cmd /C` is forbidden unless the definition explicitly opts in and is trusted. Resolve cwd under the selected worktree and record executable/version identity.
- Start from a cleared environment; pass only configured allowlist names. Never persist secret values or their raw output; default to no secrets. Secret-dependent runs are non-cacheable unless a safe external version/identity is declared.
- Drain stdout/stderr concurrently and cap retained bytes; continue draining after the cap to avoid deadlock, mark truncation and reject as clean. Record exit code/signal, duration, timeout and raw artifact digests.
- Timeout/cancel must terminate the process tree: POSIX process group/session, Windows Job Object or an equivalent audited library. `std::process::Child::kill` alone is not portable process-tree cleanup.
- Resource controls beyond wall-clock/output limits (CPU, memory, process count, filesystem/network isolation) are not uniformly available in Rust std across Linux/macOS/Windows. If a required limit cannot be enforced, report `unsupported`; do not silently claim isolation.
- Approval is advisory because Olorin's actor identity is caller-asserted (`docs/architecture.md:14-20`). It records intent and prevents surprise execution, but does not stop a malicious trusted command or authenticate an approver.

## 5. Walkthrough and reproducible checks

### Olorin working-tree fingerprint timing

Environment: Linux `7.3.7-zen1-1-zen x86_64`; Git 2.56.1; Python 3.14.10; Olorin HEAD above. The measurement was run before writing this report; existing untracked research files were included by Git's nonignored-untracked enumeration.

Prototype algorithm: call `git status --porcelain=v1 -z --untracked-files=all`, `git ls-files --stage -z`, `git ls-files -z`, and `git ls-files --others --exclude-standard -z`; union/sort paths; stream each file in 1 MiB chunks into SHA-256 together with HEAD, index listing, status bytes and path bytes. It respects `.gitignore` for untracked discovery. The prototype is a timing check, not the proposed production fingerprint: it does not yet bind verifier config/tool version/worktree ID/environment and did not separately encode untracked executable mode.

```text
head=b77f84be9d5a97b22f7e28b5fb1a627ccaefd614
status_bytes=1675; status_seconds=0.002563
tracked=147; nonignored_untracked=35; unique_paths=182
bytes_hashed=4137602; deleted=0; symlinks=0
python_sha256_seconds=0.012251; status_plus_hash_seconds=0.014815
prototype_digest=cfd4948848dc77aa9e94ff2ccc76eee8b40b40512be557965387c4811cd400a1
```

This is one warm local pass over a small, documentation-heavy repo. It excludes the new report itself and any later worktree changes; it is not a performance promise for a monorepo, network filesystem or cold cache. Production should benchmark repeat/cold runs and selected scopes, include file type/mode and scope/config identity, and report the exact hashed bytes/count.

### Cargo JSON shape on Olorin

Command run: `CARGO_TARGET_DIR=/tmp/olorin-research/agent-3/target cargo check --all-targets --locked --offline --message-format=json` (stdout parsed as JSON lines by a short Python harness; no repo target directory used).

```text
exit=0; elapsed=0.091s; stdout_lines=91; stderr_bytes=72
invalid_non_json_lines=0
reason counts: compiler-artifact=81, build-script-executed=9, build-finished=1
compiler-message=0
```

Observed JSON keys include `reason`, `package_id`, `manifest_path`, `target`, `profile`, `features`, `filenames`, and `fresh`. This run had no compiler diagnostics and exercised a prewarmed build; it does not demonstrate Rust test case reporting. A Cargo adapter must preserve message `reason`, use `build-finished.success`, treat stderr/build-script noise as separate raw output, and never call build success a test-suite result by itself.

### SARIF / other adapters

- Checked the OASIS 2.1.0+Errata 01 prose and published JSON Schema URL. No SARIF producer/report was present in the inspected Olorin tool run; no end-to-end SARIF validation or parser prototype was run. Do not claim one.
- No Go, pytest or TAP verifier was run on this Rust checkout. Their documented wire shapes above are standards inspection only.
- Next useful fixture experiment: run one SARIF-producing analyzer against a temporary Olorin snapshot, validate with the OASIS schema, mutate an identified file, and compare SARIF fingerprints/delta behavior. Then test malformed/truncated report and empty-output paths.

### Toolchain and manifest pins

- Repository package: `olorin 0.3.0`; schema v6; JSON envelope v1 (`Cargo.toml:5-10`; `llms.txt:5`).
- Installed Rust/Cargo: `rustc 1.100.0 (0ef1bc386 2026-11-09)`; `cargo 1.100.0 (3acc79c0c 2026-11-05)`.
- Pinned source revision: full Olorin HEAD in the report header. No external tool versions were run.
- Standards checked: OASIS SARIF 2.1.0 plus Errata 01 (2023-08-28); current upstream Cargo/rustc, Go `test2json`, pytest and TAP 14 docs at the URLs in §2. JUnit has no single pinned dialect; an adapter must record producer/dialect and version.

## 6. Concrete proposal: schema v7, CLI, JSON, migration and failures

### Data-model contract

1. **Definition:** stable repository-scoped verifier ID + immutable revision; command argv *or* built-in handler ID; optional version-probe argv; cwd; declared input scope; protocol/parser version; timeout; allowlisted env names; output caps; optional platform resource requirements. Canonical definition JSON and SHA-256 bind each run. Trust approval is tied to that exact definition digest; edits require a new revision and approval.
2. **Observation:** UUIDv7 run ID is generated and stored before spawn, then remains the stable ID. Record definition/revision/digest, tool version, repository/worktree identity, optional task/stage/attempt and exact claim/generation, input and post-run fingerprints, policy digest, provenance, timestamps, process state/exit, outcome, normalized diagnostics, raw artifact pointers/digests, optional metrics and opaque structured tool/formal properties.
3. **Provenance:** `observed_by_olor` means this Olorin process launched and captured the invocation; `imported_report` means the caller supplied a report; `agent_assertion` means a caller merely asserted a result. None is cryptographic attestation. Default required-verifier policy accepts only explicitly allowed provenance.
4. **Outcome vs eligibility:** preserve the requested outcome enum `passed | failed | execution_error | timeout | unsupported | skipped | waived`. A run is reusable only when separately derived eligibility is `valid`: trusted definition, complete parse/invocation, correct worktree/policy/attempt fence, matching current fingerprint and acceptable provenance. A timed-out process can still have a recorded outcome; an incomplete run never means pass.
5. **Waiver outcome:** `waived` is a policy-decision observation linked to a durable waiver, not a fabricated process run. Preserve the reason/scope/author/time/expiry; show it in stage/gate output. Existing `--no-evidence` is not a verifier waiver.
6. **Diagnostics:** tool rule/level/message/location/tool fingerprint live in verifier tables. Human `findings` remain distinct and versioned; a separate link row associates one or more diagnostics with a human finding.
7. **Formal metadata:** retain raw SARIF/tool `properties` plus typed opaque payload fields such as `spec_fingerprint`, `bounds`, `assumptions`, `counterexamples`, method and tool-claimed status. Never normalize a bounded pass to proof-valid.

Illustrative config shape (not a frozen syntax; a built-in handler is an alternative to `argv`):

```json
{
  "version": 1,
  "id": "cargo-check",
  "runner": {
    "argv": ["cargo", "check", "--all-targets", "--locked", "--message-format=json"],
    "version_argv": ["cargo", "--version"],
    "cwd": "."
  },
  "input_scope": {
    "mode": "declared",
    "include": ["Cargo.toml", "Cargo.lock", ".cargo/**", "src/**", "tests/**"],
    "untracked": true
  },
  "protocol": {"kind": "cargo-message-json", "adapter_version": 1},
  "required_for": ["stage_<uuid>"],
  "timeout_ms": 300000,
  "environment_allowlist": ["PATH", "CARGO_HOME", "RUSTUP_HOME"],
  "resource_limits": {"stdout_bytes": 8388608, "stderr_bytes": 8388608}
}
```

Hash the canonical config, but never persist environment variable values. `PATH` is itself a trust-sensitive input; resolve and record the executable. A declared scope must still include build scripts, toolchain and environment inputs it actually consumes.

### Minimal additive v7 DDL sketch

This is a contract sketch for review, not executable migration code. It reuses v6 entities and `STRICT`/BLOB-ID conventions; indexes follow the actual queries. JSON is validated and canonicalized at the Rust boundary. Add appropriate `CHECK`/FK tests before freezing the DDL.

```sql
CREATE TABLE verifier_definitions (
  id BLOB NOT NULL PRIMARY KEY CHECK(typeof(id)='blob' AND length(id)=16),
  repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT
    CHECK(typeof(repository_id)='blob' AND length(repository_id)=16),
  verifier_key TEXT NOT NULL CHECK(length(verifier_key)>0),
  revision INTEGER NOT NULL CHECK(revision>0),
  definition_json TEXT NOT NULL,
  definition_sha256 TEXT NOT NULL CHECK(length(definition_sha256)=64 AND
    definition_sha256=lower(definition_sha256) AND
    definition_sha256 NOT GLOB '*[^0-9a-f]*'),
  created_at_ms INTEGER NOT NULL,
  created_by_actor TEXT NOT NULL CHECK(length(created_by_actor)>0),
  trusted_at_ms INTEGER,
  trusted_by_actor TEXT,
  trusted_by_session TEXT,
  trusted_by_harness TEXT,
  trusted_reason TEXT,
  UNIQUE(repository_id, verifier_key, revision),
  CHECK((trusted_at_ms IS NULL AND trusted_by_actor IS NULL AND
         trusted_reason IS NULL) OR
        (trusted_at_ms IS NOT NULL AND trusted_by_actor IS NOT NULL AND
         trusted_reason IS NOT NULL AND length(trusted_reason)>0))
) STRICT;

CREATE TABLE verification_waivers (
  id BLOB NOT NULL PRIMARY KEY CHECK(typeof(id)='blob' AND length(id)=16),
  repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT,
  verifier_definition_id BLOB REFERENCES verifier_definitions(id) ON DELETE RESTRICT,
  stage_id BLOB REFERENCES stages(id) ON DELETE RESTRICT,
  diagnostic_identity TEXT,
  scope_json TEXT NOT NULL,
  reason TEXT NOT NULL CHECK(length(reason)>0),
  expires_at_ms INTEGER,
  permanent INTEGER NOT NULL CHECK(permanent IN (0,1)),
  created_at_ms INTEGER NOT NULL,
  created_by_actor TEXT NOT NULL CHECK(length(created_by_actor)>0),
  created_by_session TEXT,
  created_by_harness TEXT,
  revoked_at_ms INTEGER,
  revoked_by_actor TEXT,
  CHECK(verifier_definition_id IS NOT NULL OR stage_id IS NOT NULL OR
        diagnostic_identity IS NOT NULL),
  CHECK((permanent=1 AND expires_at_ms IS NULL) OR
        (permanent=0 AND expires_at_ms IS NOT NULL)),
  CHECK((revoked_at_ms IS NULL AND revoked_by_actor IS NULL) OR
        (revoked_at_ms IS NOT NULL AND revoked_by_actor IS NOT NULL))
) STRICT;

CREATE TABLE verification_runs (
  id BLOB NOT NULL PRIMARY KEY CHECK(typeof(id)='blob' AND length(id)=16),
  repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT,
  worktree_id BLOB REFERENCES worktrees(id) ON DELETE RESTRICT,
  definition_id BLOB NOT NULL REFERENCES verifier_definitions(id) ON DELETE RESTRICT,
  task_id BLOB, stage_id BLOB, attempt_id BLOB,
  claim_id BLOB REFERENCES claims(id) ON DELETE RESTRICT,
  generation INTEGER CHECK(generation IS NULL OR generation>0),
  policy_sha256 TEXT NOT NULL CHECK(length(policy_sha256)=64),
  input_sha256 TEXT NOT NULL CHECK(length(input_sha256)=64),
  post_input_sha256 TEXT,
  verifier_version TEXT,
  provenance TEXT NOT NULL CHECK(provenance IN
    ('observed_by_olor','imported_report','agent_assertion')),
  execution_state TEXT NOT NULL CHECK(execution_state IN
    ('running','complete','orphaned','not_run')),
  outcome TEXT CHECK(outcome IS NULL OR outcome IN
    ('passed','failed','execution_error','timeout','unsupported','skipped','waived')),
  started_at_ms INTEGER NOT NULL, finished_at_ms INTEGER,
  runner_pid INTEGER,
  runner_process_identity TEXT,
  heartbeat_at_ms INTEGER,
  process_exit_code INTEGER,
  metrics_json TEXT,
  invocation_successful INTEGER CHECK(invocation_successful IS NULL OR
    invocation_successful IN (0,1)),
  report_complete INTEGER NOT NULL CHECK(report_complete IN (0,1)),
  formal_metadata_json TEXT,
  waiver_id BLOB REFERENCES verification_waivers(id) ON DELETE RESTRICT,
  created_by_actor TEXT NOT NULL CHECK(length(created_by_actor)>0),
  CHECK((execution_state='running' AND outcome IS NULL AND finished_at_ms IS NULL) OR
        (execution_state IN ('complete','orphaned','not_run') AND
         outcome IS NOT NULL AND finished_at_ms IS NOT NULL)),
  CHECK((attempt_id IS NULL AND task_id IS NULL AND stage_id IS NULL AND
         claim_id IS NULL AND generation IS NULL) OR
        (attempt_id IS NOT NULL AND task_id IS NOT NULL AND stage_id IS NOT NULL AND
         claim_id IS NOT NULL AND generation IS NOT NULL)),
  CHECK((outcome='waived' AND waiver_id IS NOT NULL AND execution_state='not_run') OR
        (outcome IS NULL OR outcome<>'waived')),
  FOREIGN KEY(task_id,stage_id,attempt_id)
    REFERENCES attempts(task_id,stage_id,id) ON DELETE RESTRICT
) STRICT;

CREATE TABLE verification_diagnostics (
  id BLOB NOT NULL PRIMARY KEY CHECK(typeof(id)='blob' AND length(id)=16),
  run_id BLOB NOT NULL REFERENCES verification_runs(id) ON DELETE RESTRICT,
  ordinal INTEGER NOT NULL CHECK(ordinal>=0),
  identity_sha256 TEXT NOT NULL CHECK(length(identity_sha256)=64),
  rule_id TEXT, level TEXT NOT NULL, message TEXT NOT NULL,
  location_json TEXT, tool_fingerprint TEXT,
  delta_state TEXT CHECK(delta_state IS NULL OR delta_state IN
    ('new','unchanged','fixed','reintroduced')),
  UNIQUE(run_id, ordinal)
) STRICT;

CREATE TABLE verification_artifacts (
  id BLOB NOT NULL PRIMARY KEY CHECK(typeof(id)='blob' AND length(id)=16),
  run_id BLOB NOT NULL REFERENCES verification_runs(id) ON DELETE RESTRICT,
  role TEXT NOT NULL CHECK(length(role)>0), uri TEXT NOT NULL CHECK(length(uri)>0),
  sha256 TEXT NOT NULL CHECK(length(sha256)=64 AND sha256=lower(sha256) AND
    sha256 NOT GLOB '*[^0-9a-f]*'), media_type TEXT,
  byte_count INTEGER CHECK(byte_count IS NULL OR byte_count>=0),
  UNIQUE(run_id, role, uri)
) STRICT;

CREATE TABLE verification_baselines (
  id BLOB NOT NULL PRIMARY KEY CHECK(typeof(id)='blob' AND length(id)=16),
  repository_id BLOB NOT NULL REFERENCES repositories(id) ON DELETE RESTRICT,
  definition_id BLOB NOT NULL REFERENCES verifier_definitions(id) ON DELETE RESTRICT,
  run_id BLOB NOT NULL REFERENCES verification_runs(id) ON DELETE RESTRICT,
  scope_sha256 TEXT NOT NULL CHECK(length(scope_sha256)=64),
  revision INTEGER NOT NULL CHECK(revision>0),
  created_at_ms INTEGER NOT NULL,
  created_by_actor TEXT NOT NULL CHECK(length(created_by_actor)>0),
  UNIQUE(repository_id, definition_id, scope_sha256, revision)
) STRICT;

CREATE TABLE verification_finding_links (
  diagnostic_id BLOB NOT NULL REFERENCES verification_diagnostics(id) ON DELETE RESTRICT,
  finding_id BLOB NOT NULL REFERENCES findings(id) ON DELETE RESTRICT,
  created_at_ms INTEGER NOT NULL,
  created_by_actor TEXT NOT NULL CHECK(length(created_by_actor)>0),
  PRIMARY KEY(diagnostic_id, finding_id)
) STRICT;
```

Enforce in Rust transactions the cross-row invariants SQLite cannot express here: run repository equals definition/worktree repository; worktree identity is re-resolved from canonical Git common-dir and path; the attached attempt's claim ID/generation match; a baseline points only to a complete, successful, untruncated diagnostic run; a waiver is unexpired, unrevoked and covers the exact policy; imports are size-limited and digested before parsing. Add indexes for `(repository_id, stage_id, started_at_ms)`, `(attempt_id, started_at_ms)`, `(definition_id, input_sha256)`, diagnostic identity/run, and latest baseline lookup only after confirming query plans.

The SQL above is intentionally additive. Before freezing, consider an append-only trust-event table: the sketch's approval fields capture who trusted a revision, but revocation/history semantics need a decision. Do not silently update a trusted definition's bytes; create a new immutable revision and require re-approval.

### Freshness, baseline and acceptance rules

- Fingerprint a canonical manifest, not `HEAD`: sorted normalized relative paths, file type/mode, symlink target or bytes, deleted paths, stage/index state, tracked modifications, nonignored untracked files, declared ignored inputs, relevant `.gitignore`/exclude configuration, verifier and stage-policy digest, adapter version, tool version, lock/spec files, and nonsecret environment assumptions.
- Include worktree ID plus verified repository/common-dir identity in the run and acceptance binding. Hashing the content alone is not permission to reuse across a different worktree or attempt.
- Run protocol: (1) resolve worktree and snapshot/compute pre-fingerprint; (2) short immediate transaction inserts `running` run row and captures attempt/fence; (3) commit; (4) launch/collect subprocess outside SQLite; (5) post-fingerprint and parse; (6) short transaction stores final outcome, diagnostics and artifacts; (7) mark stale/noneligible if pre/post differ or claim/generation changed.
- Pre/post hashing detects persistent edits during execution. It **cannot** detect edit-and-restore (A→B→A), prove that the process read one coherent snapshot, or close the filesystem-to-SQLite race after the final hash. The strong mode is execution against an immutable input snapshot; otherwise label the guarantee best-effort and re-hash before acceptance. A compliant editor lock is advisory and not a defense against a human/editor that ignores it.
- `stage submit --outcome succeeded` and `stage accept` consult only completed, parse-complete, trusted, current observations for the exact stage policy, worktree, attempt and `(claim_id,generation)`. `submit`/`accept` never invoke tools. `accept` also re-computes current scope fingerprint outside the DB transaction, then performs only short DB validation/writes. Document the remaining race; strict policies require snapshot mode.
- If a run finishes after lease expiry, recovery, transfer or a newer generation, retain its actual tool result and artifacts, but mark it ineligible (`stale_fence`); never attach it to the newer attempt or accept it. `stage accept` must still check the requested `attempt_id` and stage.
- `olor gate` never runs a verifier. For verification-configured stages it may read persisted observations and a current fingerprint; missing/failed/stale requirements make `can_stop=false`, with an explanatory verification blocker, exit 10. With no configured policy, return the old gate result and fields unchanged.
- Stable diagnostic identity: prefer SARIF `partialFingerprints`, then `fingerprints`; otherwise hash verifier key + rule ID + normalized repository-relative path/range + normalized message. Mark composite identities as lower confidence; avoid machine-specific absolute paths. Store raw tool fingerprints too.
- Delta is against an explicit successful baseline run of the same verifier/config/scope: `new` is current-not-baseline; `unchanged` is current-and-baseline; `fixed` is baseline-not-current; `reintroduced` is present now after it was absent in a later complete successful run. Derive only from successful complete history; preserve baseline rows immutably and require an explicit actor-authored baseline update.
- A failed, timed-out, execution-error, unsupported, skipped, malformed, truncated, missing-report, or incomplete scan can **never** become a clean baseline. Empty SARIF `results: []` may be a clean observation only when the tool invocation is explicitly successful, the report parses completely and policy says this producer's empty report is complete. Missing/empty output is not equivalent to that.
- Legacy “no new findings” is `new`/`reintroduced` blocking against a deliberately approved baseline; it is not “zero findings.” Never backfill historical diagnostics into human `findings`.
- Waiver scope must name verifier/policy and optionally stage/diagnostic identity; require reason, caller-asserted author, created time and expiry. Permanent waiver requires explicit permanent mode/reason. Revoke/expiry is visible; a verifier waiver is separate from `attempt_evidence_waivers`.

### CLI and JSON surface

Proposed initial verbs (names are provisional; all writes keep Olorin's idempotency key + actor metadata contract):

```text
olor verify define <ID> --config <JSON/TOML> --expected-revision N ...
olor verify trust <ID> --revision N --definition-sha256 HEX --reason TEXT ...
olor verify list [--repository ID] [--stage ID]
olor verify run <ID> [--stage ID --claim-id ID --generation G] ...
olor verify import <ID> --report PATH [--stage ID --attempt ID] ...
olor verify assert <ID> --outcome ... --reason TEXT ...
olor verify show <RUN_ID>
olor verify baseline set <ID> --run RUN_ID --reason TEXT ...
olor verify waiver add <ID> --scope ... --reason TEXT [--expires-at TIME] ...
olor verify waiver revoke <WAIVER_ID> --reason TEXT ...
```

- `define` accepts structured configuration, not an untrusted shell string. `trust` pins the definition digest and records advisory actor/session/harness. A changed command, protocol, input scope or policy digest needs a new revision and trust action.
- `run` requires an explicit invocation, worktree and (for stage acceptance) active claim/fence. It reports `observed_by_olor`; imported artifacts report `imported_report`; `assert` records `agent_assertion` and never satisfies strict required-verifier policy by default.
- `import` validates format/version, caps size, hashes the original bytes, records the claimed tool version and report `executionSuccessful`, but does not treat either as proof of origin. Only a separately configured trust/attestation policy may allow an imported report to satisfy a required check.
- Existing `stage submit`, `stage accept`, `stage reject`, and `olor gate` remain the policy boundary. `--no-evidence` continues to waive only evidence presence. `--outcome failed` and external blockers keep current semantics.
- Keep the envelope `schema_version: 1`; add command IDs and additive `.result.verification_run`, `.result.verification_policy`, or per-stage `.result.gate.*.verification` fields. Do not put verifier data under `.data` or raw logs directly in JSON. Include run ID, verifier revision/digest/version, worktree/attempt/fence, provenance, pre/post fingerprint, outcome, eligibility, completeness, duration, diagnostic counts, artifact URIs+SHA-256, and opaque formal properties.
- Exit behavior: recorded tool `failed`/`timeout`/`unsupported` is a successful observation write (`ok:true`, exit 0, outcome in JSON); gate remains exit 10 when work/policy blocks stopping. Existing errors remain 2/3/4/5/6/7/8. Missing/failed/stale required policy makes a successful `stage submit`/`stage accept` refuse as `invalid_transition`/exit 5 with `details.reason=verification_required|verification_stale`; a new error exit code is unnecessary.

### Migration and compatibility plan

- Add `V7_OBJECT_NAMES` and `V7_DDL`; bump `SCHEMA_VERSION` to 7; add the v6→v7 path to `ensure_schema`, retaining the existing single `BEGIN IMMEDIATE`, collision refusal, DDL, `user_version` and commit pattern (`src/storage/schema.rs:792-875`).
- Only create tables/indexes; no `ALTER TABLE`, backfill, implicit verifier discovery, subprocess, or existing finding/evidence mutation. Keep all v1-v6 migration paths applying their historical DDL plus v7 in one transaction.
- Test copies of v0-v6 databases, foreign schema collisions, rollback after each DDL failure, parallel migration, strict checks/FKs, run/attempt fence mismatch, and table/object ownership. Verify counts and rows before/after for every legacy table.
- Reads against schema v6 still follow the existing `migration_required` behavior until `olor migrate`; no-config workflow behavior is unchanged *after migration*. If strict no-interruption compatibility is required, design a separately reviewed dual-read/sidecar option before implementing v7—do not mutate live reads silently.
- No verification config means no required observations, no added subprocess, no new findings, and the current evidence requirement/waiver and gate policy remain in force. A configured but untrusted verifier is not silently executable or satisfied.

### Failure and abuse cases

- Pre/post digest mismatch, changed policy/config, dirty scope mismatch, wrong repository/worktree, stale attempt/generation, expired waiver, parse error or unknown protocol: persist/report the observation where possible, but mark it noneligible; never downgrade it to pass.
- Spawn failure/missing executable is `execution_error`; timeout is `timeout`; cancellation/process-tree failure is recorded and not clean; output cap hit is incomplete/error; crash leaves `running` and later becomes `orphaned`/`execution_error` after process identity/lease recovery. No orphan can satisfy acceptance or baseline.
- For imports, a valid JSON/XML schema and SARIF `executionSuccessful=true` are caller-provided claims. Record source URI, digest, importer actor and time; preserve raw report; reject oversize/unknown/malformed inputs as unsupported/error. Do not store an imported report as `observed_by_olor`.
- For untrusted commands, approval cannot prevent filesystem/network/process side effects. No command is run during `status`, `gate`, `verify list/show`, or migration. Require explicit user-supplied trust; avoid inheriting secrets; document that local execution is not a sandbox.

### All seven RFC §6 acceptance scenarios

| # | Scenario | Proposed trace and expected result |
|---|---|---|
| 1 | Required verifier fails, is absent or stale. | `verify run` records `failed`/`unsupported`/stale; missing run is `missing`. `stage submit --outcome succeeded` and `stage accept` refuse with exit 5/reason `verification_required` or `verification_stale`; `olor gate` reports a verification blocker, `can_stop=false`, exit 10. No tool is launched by those policy commands. |
| 2 | Passing verifier on unchanged inputs may be reused. | Reuse only if verifier definition/policy/parser/tool version, scope digest, exact worktree and eligible attempt policy match and the current content fingerprint matches. Return the existing run ID with `reused=true`; otherwise execute again. A scope marked incomplete is not reusable. |
| 3 | Changed file invalidates applicable evidence. | Any changed/staged/untracked/deleted in-scope path changes the manifest digest; acceptance rejects the old run with exit 5 and gate remains exit 10. An out-of-scope change does not invalidate only when the narrower scope was explicitly declared and complete. |
| 4 | Legacy repo may require no new findings, not zero old findings. | Run a complete successful scan, explicitly `baseline set` that run, and compare by stable identity. Existing baseline diagnostics remain `unchanged`; only `new`/`reintroduced` block. Failed/empty/incomplete scans cannot update the baseline. Human findings remain untouched. |
| 5 | Configured waiver is visible and auditable. | `waiver add` records reason, author, scope, timestamp and expiry; policy emits a `waived` observation linked to that row and gate/show disclose it. Expiry/revocation removes eligibility. `--no-evidence` does not satisfy it. |
| 6 | Concurrent agents cannot accept evidence from wrong worktree/attempt. | Run binds repository + worktree + stage/attempt + claim ID/generation. A recovered/transferred claim fails fence validation; another worktree or attempt cannot satisfy acceptance. Pre/post hash detects persistent concurrent mutation; immutable snapshot is required to eliminate the A→B→A and final-hash race. |
| 7 | Projects without verification requirements retain current behavior. | With no policy, no new process or gate check runs; existing `stage submit` evidence/waiver, accept/reject, gate reasons and exit codes remain unchanged after migration. A v6 database still needs the existing explicit migration before reads under the v7 binary; that one-time upgrade is surfaced, not hidden. |

## 7. Open questions, decision gates and minimal next experiment

### Decisions before implementation

1. Should verifier definitions/policies live in a versioned repository file, SQLite rows, or a source-controlled file whose trusted digest is stored in SQLite? Prefer reviewable repo config plus DB snapshot/approval, but choose one canonical source.
2. Does required-policy acceptance require immutable snapshot mode in v1, or allow explicitly labeled best-effort pre/post checks? The A→B→A race means pre/post alone is not a complete snapshot guarantee.
3. Which import provenance is eligible: local unsigned report, CI-signed attestation, or never by default? Current actor fields are not authenticated identities.
4. What is the supported JUnit dialect and tested pytest xfail/retry behavior? Which versions are pinned for Cargo, Go, pytest plugins and adapters?
5. Is full tracked+nonignored-untracked hashing acceptable on large repos, and how should explicitly declared ignored/generated/external spec inputs be enumerated?
6. Should failure/waiver appear as a derived `verification_blocked` gate state or as an explanation on existing runnable/blocked stage states? Preserve the gate's “decision, not error” exit 10.
7. Is the one-time v6→v7 `migration_required` read interruption acceptable, or does scenario 7 require a dual-read or sidecar design?
8. Which source owns proof-specific `spec_fingerprint`, assumptions, bounds and counterexamples? Keep parser storage opaque until Agent 4 specifies semantics.

### Decision gates

- Do not implement direct execution until a threat model, explicit trust UX, output/artifact limits, and Linux/macOS/Windows process-tree test matrix are approved.
- Do not mark an observation as cacheable until a test proves dirty, staged, untracked, deleted, ignored-declared, config, lockfile, tool-version and worktree changes invalidate it.
- Do not enable baseline updates until failed, timeout, malformed, truncated, unsupported and incomplete empty-report fixtures all refuse the update.
- Do not freeze v7 DDL until the migration matrix passes against disposable DB copies and unchanged-v6 table counts are evidenced.

### Minimal next experiment

Build a disposable fixture only: define one SARIF-producing analyzer and one Cargo check adapter; run both against a copied Olorin tree; normalize two diagnostics and preserve original bytes; mutate one tracked and one untracked input; exercise unchanged reuse, stale invalidation, malformed report, empty failed scan, new/fixed/reintroduced delta, waiver expiry, and changed claim generation. Validate the SARIF fixture against the OASIS schema. Measure wall time, bytes hashed, raw artifact size, parser error behavior and DB rows. Do not touch a user's live database or add direct execution to existing read/gate paths during that experiment.
