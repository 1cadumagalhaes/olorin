# 06 — User-defined workflows and guided onboarding

**Status:** research/design proposal; not implemented.  
**Revision inspected:** `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614` (2026-12-07).  
**Scope:** RFC §9; source and onboarding audit. No production files or database were changed.

## 1. Executive conclusion

**Recommendation: build a small, optional, versioned repository config and a review-first onboarding path; defer automatic verification execution and a general workflow DSL.**

- Use one hidden, repo-owned `.olorin/config.toml`, with `config_version = 1`; TOML is easier for people to author and diff than JSON, and its one additional parser dependency is proportionate to an opt-in feature.
- V1 should define named task templates (DAG stages and role references), verifier declarations, review requirements, and explicit waiver policy. Treat all examples in this report as illustrative syntax, not an existing Olorin contract.
- Keep no-config behavior exactly as today: arbitrary `task create --graph-json` / `--graph-file`, `--simple`, and the current stage APIs remain available; no project is made to adopt a template or verifier.
- Ship `olor config validate` and `olor config effective --format=json` before, or alongside, config-driven task creation. They are read-only and do not open or migrate the ledger database.
- Make `olor init --plan` a static, inspectable proposal only. It may report observed files and candidate tools; it must not run build, test, lint, package-manager, git-hook, or other repository-defined commands. `olor init --apply` should require an explicit user confirmation and write only the reviewed file.
- Preserve the invariant that inspection, validation, and effective-policy discovery never execute arbitrary project commands. A later explicit verifier-run command may execute a declared argv, but only after a human or agent deliberately asks for that verifier; config presence alone is not authorization to run it.
- Snapshot the resolved task graph and acceptance policy at task creation, and bind each run's evidence to that snapshot, attempt, and input identity. Do not reinterpret active claims using live repository config.
- Add an explicit, version-checked `task policy refresh` operation for changing an existing task's policy; refuse refresh while it has open claims. Existing `stage supersede` remains the explicit mechanism for replacing stages, not an implicit config reload.
- Never allow config, flags, or a template to weaken built-in attribution, version/fencing, audit, stale-evidence, or no-silent-execution invariants. A waiver is a visible, scoped, reasoned policy event, not a configuration switch that erases a gate.

**Decision:** The user-value case is credible because repo conventions and stage DAGs are currently hand-wired, but the feature should be bounded: declarative defaults and readable policy first; no plugins, arbitrary shell hooks, or large workflow language in v1.

## 2. Current Olorin facts and integration baseline

### 2.1 Observed behavior at the inspected revision

- `integrations/README.md:1-41` describes the existing integration as one paste-ready always-on Markdown snippet, one self-contained skill, one exact command reference, and optional harness adapters. The stated shape is index first, details on demand.
- `integrations/AGENTS.md` has 9 LF lines and 2,728 bytes. It directs the agent to read-only `olor status`, use the skill for multi-stage work, and close work with existing commands; it is not a repo-specific workflow resolver.
- `integrations/skills/olorin/SKILL.md` has 204 LF lines and 19,331 bytes. It contains role playbooks, operational rules, and error handling; it does not resolve a versioned project workflow file. `integrations/skills/olorin/references/commands.md` has 445 LF lines and 24,538 bytes; it documents 51 leaf subcommands and exact flags as an on-demand CLI reference, not declarative policy.
- `llms.txt` has 87 LF lines and 13,738 bytes. It is a broad project index, not a machine-readable effective workflow for a repo.
- `src/cli/mod.rs:267-360` defines the top-level CLI surface (`status`, `gate`, repo/work/task/stage/finding/evidence/ref, etc.); no `init` or `config` top-level command is present.
- `src/cli/mod.rs:752-768` exposes task creation modes including `--simple`, `--graph-file`, and `--graph-json`; existing ad-hoc DAG construction is already an explicit supported path.
- `src/storage/graph.rs:35-174` validates nonempty graphs, keys, titles, actors, references, self-dependencies, duplicate edges, and cycles. The current graph validator is reusable for template validation after config data is converted into `StageGraphSpec`.
- `src/status.rs:59-129` builds status and adds the current database-backed repository workflow summary. This is not a parse of a repo config file.
- The measured `olor status --path .` result includes current ledger/workflow status, not the serialized verifier/template policy proposed here. It is read-only; the probe used `OLOR_TELEMETRY=0`.
- `docs/installation.md:1-25` describes `olor` as a local Rust binary with SQLite and Git at runtime; installing it does not add a repo workflow. Its install/migrate behavior is separate from repo onboarding.
- `integrations/pi/olorin-gate/index.ts:1-12,130-179` runs only the fixed `olor gate` at Pi's `agent_before_settle` boundary, with a 1.5 s timeout, two continuations, and fail-open handling. That is a fixed Olorin-owned gate, not execution of a command discovered from project files. New discovery must not turn it into a generic command runner.
- `Cargo.toml` declares `serde` and `serde_json` but no TOML parser; the inspected `Cargo.lock` has no `toml*` package entry. JSON serialization is already present. A TOML config therefore adds a direct parser dependency; JSON config does not.
- `src/discovery/mod.rs` is Git/worktree discovery, not build-tool detection. `docs/installation.md` documents Git as a runtime prerequisite. Do not conflate repository identity detection with a safe-to-run build command.

### 2.2 Measured current token and byte baseline

Measurements were taken from actual checkout bytes and the actual command output. Token counts use `tiktoken 0.14.0`, encoding `cl100k_base`; these are estimates, not tokens from a specific agent tokenizer. LF count is the result of counting `b'\n'` (equivalent to `wc -l` here).

| Input | Bytes | LF lines | Estimated tokens |
|---|---:|---:|---:|
| `integrations/AGENTS.md` | 2,728 | 9 | 661 |
| `integrations/skills/olorin/SKILL.md` | 19,331 | 204 | 4,936 |
| `integrations/skills/olorin/references/commands.md` | 24,538 | 445 | 6,444 |
| `llms.txt` | 13,738 | 87 | 3,453 |
| `OLOR_TELEMETRY=0 olor status --path .` JSON stdout | 1,837 | 1 | 615 |
| **All four files plus status** | **62,172** | **746** | **16,109** |

- A plausible always-on snippet plus status baseline is 4,565 bytes, 10 LF lines, and 1,276 estimated tokens (`AGENTS.md` + status output).
- The skill, command reference, `llms.txt`, and status together are 59,444 bytes, 737 LF lines, and 15,448 estimated tokens; in current practice, the skill and reference are generally on demand, and `llms.txt` is not necessarily in every prompt.
- The total is a ceiling-like inventory, **not** a claim that every agent reads all five inputs each session. Harness injection, skill activation, and whether an agent asks for status vary.
- Status content can change with path, repo registration, active tasks, and database state; 1,837 bytes / 615 tokens is the captured output for this checkout and moment, not a stable protocol budget.
- The current baseline already has a deliberate token-economy design: a short always-on index, detailed playbooks in a skill, and a reference only when needed. V1 should preserve that shape instead of appending another large manual to `AGENTS.md`.

### 2.3 Observed friction versus inference

**Observed from the repo:** integrations are installed/copied by users; the fixed snippet is generic; task graphs can be supplied by hand; status does not expose repo-configured workflow policy; there is no `olor init`/`olor config` command; skill prose is not a machine-readable source of truth. **Reasonable inference, not measured user research:** each repo repeats conventions in `AGENTS.md`, skills, or human instructions; agents reconstruct a graph on repeated `task create` calls; review/verifier expectations cannot be consistently validated from declarative project config; and a single concise effective-policy call could reduce rereads. **Not established by this source audit:** frequency or cost of graph reconstruction, how often teams disagree about policy, which detection heuristics users want, adoption of global defaults, or whether TOML is preferred by actual Olorin users. Measure these before making templates mandatory or adding more discovery.

## 3. Configuration model, precedence, and validation

### 3.1 Location and format alternatives

| Option | Ergonomics and scope | Dependency/engineering cost | Recommendation |
|---|---|---|---|
| `.olorin/config.toml` | Hidden Olorin namespace; one reviewable, version-controlled file for roles, workflows, verifiers, and policy. | Adds a TOML parser and tests; moderate schema work. | **Preferred.** Keep one canonical file in v1. |
| Root `olorin.toml` | Familiar TOML; easy to find; adds a product-specific root file beside project manifests. | Same parser cost; less namespaced and more likely to be mistaken for a build tool's config. | Viable fallback if hidden files prove hard to discover. |
| `.olorin/workflows/*.toml` | Many independent templates can be maintained separately. | File discovery, duplicate names, partial edits, per-file versions, and merge rules multiply validation complexity. | Defer; avoid config fragmentation before a second real use case. |
| JSON (`.olorin/config.json`) | Native `serde_json`, predictable machine generation, strict parse behavior. | No new parser dependency; comments and hand edits are poor; verbose for nested DAGs. | Good generated/interchange format, weaker human-first default. |
| TOML plus JSON alternatives | Lets each repo choose. | Doubles parsing, precedence, documentation, fixtures, and error cases with no proven need. | Reject for v1. |

The repo's current `serde`/`serde_json` setup makes JSON cheapest in dependency count, not necessarily cheapest overall: users editing nested stages benefit from TOML comments and concise tables. TOML parsing is a small direct dependency but should be justified by a measured, tested human-maintenance advantage. Pin the parser through `Cargo.lock`; reject duplicate/unknown fields and invalid UTF-8 rather than guessing.

### 3.2 Precedence and scope

Use the requested order, but distinguish **template selection** from **non-overridable safety**:

1. **Built-in invariants (absolute):** no repo command execution during init-plan, config validation/effective, or status; no implicit command from config; preserve actor/session/harness attribution, idempotency, optimistic versions, claim fencing, auditability, and current valid-evidence requirements. Configuration cannot switch these off.
2. **Explicit task/stage inputs:** an explicit `--graph-json` or `--graph-file` defines that task's DAG instead of the configured template. Explicit options can select among allowed policies and add checks. They cannot remove a repo-mandated acceptance requirement without an allowed, audited waiver.
3. **Repository config:** `.olorin/config.toml` supplies project-owned default template, roles, required verifier policy, review expectation, and waiver rules. Repo policy wins over any less restrictive global default.
4. **Optional user/global defaults:** `~/.config/olorin/config.toml` can provide preferred template aliases or opt-in suggestions when a repository has no selection. It must not silently impose a verifier, reviewer, or blocked state on unrelated repos. Do not commit or copy global defaults into a repo without explicit review.

The repo config is a project policy, not a shell startup file. A global preference may choose a named local template only when that template exists and the user explicitly opts in (for example, by passing a template flag); otherwise `olor config effective` reports it as a suggestion.

A conflict is an error with the source and field named. Never silently pick whichever file happened to parse last. Return the selected source and config digest in effective output.

### 3.3 Versioned schema and strict validation

- Require `config_version = 1`; reject missing, unsupported, or newer versions with a stable `config_version` error and a migration hint. Do not auto-upgrade config while reading it.
- Use strict deserialization (`deny_unknown_fields` on every v1 object); typoing `required` as `requried` must fail, not weaken policy.
- Validate all declared role names and role assignments; all approver/reviewer references must resolve to a named role or an explicitly permitted actor literal.
- Validate each graph for unique nonempty keys, valid display text, no dangling dependencies, duplicate edges, self edges, or cycles; reuse `validate_stage_graph_spec` rather than maintaining a second DAG definition.
- Validate every verifier reference, verifier policy, review stage, baseline reference, waiver target, expiry format, and input scope. Reject empty or contradictory policies.
- Keep named roles distinct from actors: `reviewer` is a policy role, while an actual actor identity is bound at claim/approval time. Do not resolve a role to an invented username.
- Validate referenced paths as repository-relative and reject absolute paths and `..` traversal. Resolve symbolic links conservatively before any later verifier execution.
- `config validate` and `config effective` must be read-only, deterministic, side-effect-free, and must not open the SQLite state database. They should report the file path, field path, and actionable diagnostic.
- Unknown keys, malformed config, or unresolved mandatory references are errors. Do not silently fall back to an ad-hoc policy after detecting a broken configured policy.

## 4. Mid-flight config mutation: snapshot versus live policy

### 4.1 Alternatives

| Semantics | Main benefit | Failure mode under active worktree claims | Verdict |
|---|---|---|---|
| Snapshot only at task creation | Existing task is stable and auditable; config edits do not rewrite history. | If only a version label/digest is stored, not resolved policy contents, later config deletion makes the snapshot uninterpretable. | Close, but snapshot the resolved policy and graph, not only the digest. |
| Live repository config | New policy takes effect immediately for every task. | Main branch edits can change acceptance under an agent's live claim; different linked worktrees can read different commits; pass/fail and waivers become timing-dependent. | Reject for active tasks and attempts. |
| Hybrid: immutable task snapshot, explicit refresh | Stable claims and evidence; new tasks can use the worktree's current config; deliberate policy update is visible. | Requires persisted policy revision/snapshot and a careful refresh transition. | **Recommend.** |

### 4.2 Main branch edit while two agents hold claims in linked worktrees

Assume task T was created in worktree W1 under config digest D1, then agent A claims stage `verify` in W1 and agent B holds another stage in W2. A teammate edits `.olorin/config.toml` on `main`, producing D2.

- A's stage, B's stage, and all open attempts retain D1 and their captured graph/policy. The shared SQLite ledger does not make the repository file live policy.
- Neither `olor gate`, `stage submit`, nor acceptance may reload D2 and reinterpret the claims. They use the task/attempt snapshot and the existing fencing/version checks.
- New tasks created from a worktree that has checked out D2 may select D2. A stale linked worktree still at D1 may create a D1 task; report its config digest/commit in `config effective` so this is visible. Do not fetch or switch branches implicitly.
- If the edit is security-critical, the team may explicitly refresh T. `task policy refresh <task> --expected-version ...` should refuse while any claim is open; agents first finish/release claims. Refresh records old/new digests, actor, reason, and timestamp, and applies only to future attempts.
- A refresh that adds a required verifier or changes baseline invalidates acceptance that depended on the old policy; it must not rewrite a submitted attempt as though it ran under D2. Require new evidence under a new attempt, or an explicit reviewer-approved migration/waiver.
- Existing `stage supersede` can replace a stage explicitly, but does not by itself define verifier-policy refresh semantics. Do not overload its current graph-edit purpose silently.

Persist canonical resolved graph and acceptance policy (or an immutable policy revision with durable content), config digest, selected template, and origin path/revision. Record per-attempt input identity and verifier/evidence policy. A digest without retained policy bytes is insufficient for later audit. A Git commit alone is insufficient when the config was edited but uncommitted; include normalized content hash and source revision when available.

Suggested additive storage shape, subject to storage review: nullable task policy snapshot/digest/revision fields for configured tasks; an attempt-level policy digest and input/baseline identity; audit event for explicit refresh. Null means legacy/ad-hoc task, not “read live config.” This implies an additive SQLite migration and must use the normal explicit migration path; it must not make `status` create or migrate a database.

## 5. Guided onboarding and static discovery

### 5.1 UX flow alternatives

| Flow | Friction | Safety and inspectability | Trade-off |
|---|---|---|---|
| (a) Interactive wizard | Low for first run; awkward in CI, automation, and agent-driven work; terminal prompts are hard to review in a PR. | Can show each choice, but risks hidden heuristics and non-repeatable sessions. | Offer later as a thin UI over plan/validate/apply, not as the source of truth. |
| (b) Inspectable `init --plan` then explicit apply | One extra review step; easy to use interactively or in automation; output can be saved and diffed. | Strongest default: exact detected inputs, proposed config diff, no command execution, explicit confirmation. | **Recommend as primary v1 onboarding.** |
| (c) Agent-guided skill plus `config validate` | Minimal CLI implementation; familiar and low-friction for an agent; users can inspect a small skill. | Prose can drift; validation catches syntax but not whether the agent chose the right policy; no standardized detector proposal. | Keep as complementary path; ensure agent is directed to present a diff and ask approval before writing. |

### 5.2 Recommended plan/apply contract

- `olor init --plan --path <repo>` reads only known files and directory names: `Cargo.toml`, `pyproject.toml`, `package.json`, `go.mod`, `Makefile`, `.github/workflows/`, and optionally lockfiles/config files by name.
- It performs no subprocess, no package-manager invocation, no script evaluation, no network access, no Git hook, and no build/test/lint execution. Static parsing can identify declaration names such as package scripts but must label them as untrusted declarations, not validated commands.
- Output is a JSON envelope with `observed` facts, `proposals`, `warnings`, `source_files`, and a unified diff or complete candidate config. Each proposal says why it was inferred and what remains unknown.
- Detection is advisory: Cargo presence can suggest Rust tooling, but must not assume a workspace's test command, feature flags, clippy lint policy, or whether a reviewer is mandatory. Never treat a name like `test` as proof that a test suite exists.
- `olor init --apply <plan-file>` must show or consume the exact reviewed proposal and require a separate explicit confirmation (`--yes` only for noninteractive use where the operator intentionally requested apply). It writes `.olorin/config.toml` atomically, refuses to overwrite without a diff/backup, and validates before replacing.
- Preferred agent path: `olor init --plan --format=json` → agent summarizes observed facts and uncertainty → user approves one proposal or edits the file → `olor config validate` → `olor config effective --format=json`. No application of config is triggered by merely viewing a plan.
- Keep wizard prompts optional and do not invoke them in a non-TTY by default. No telemetry is necessary for plan generation.
- GitHub workflow names and Make targets may be surfaced, but do not run them or copy their command bodies into a trusted policy without review.

### 5.3 Safety note on command execution

“Zero silent command execution” here means that static onboarding and policy discovery never execute arbitrary repo-defined commands, and config presence never auto-runs them. The current Pi gate's fixed `olor gate` invocation is a separate, narrow existing integration. If a future verification engine executes a configured command, the user must explicitly request that verifier run; execution should use argv rather than a shell string, have bounded timeout/output and cleanup, and distinguish Olorin-executed results from external reports and agent assertions. Do not claim execution is cryptographic proof of a trustworthy process.

## 6. Agent discovery, compactness, and token budget

### 6.1 Proposed CLI surface

Prefer a dedicated `olor config effective --format=json` or `olor context --format=json`, not an unconditional expansion of `status`.

- `config effective` is explicit and narrowly scoped: resolved template, required checks/review, role names, source file, config version/digest, and warnings.
- `context` may later aggregate repo identity, effective config, and short status, but risks overlapping `status` and a future context protocol. Defer until there are multiple consumers.
- Keep `status` fast, database-oriented, read-only, and stable. Do not couple a malformed repo config to every existing status/gate call.
- A config-dependent `task create` must parse and validate the configured policy at the point it uses it. Explicit ad-hoc graph mode remains supported; a configured mandatory policy still cannot be skipped by choosing a custom graph.
- The output should be bounded and expose IDs/digests plus one short summary, not embed the full TOML or every command body. Provide `--verbose` only if actual users need expanded details.

### 6.2 Measured compact-output comparison

The following one-line JSON payloads were tokenized with the same `cl100k_base` method as the baseline table. They are **illustrative response shapes**, not implemented CLI output.

| Illustrative effective result | Bytes | LF lines | Estimated tokens |
|---|---:|---:|---:|
| No config / ad hoc: `{"schema_version":1,"ok":true,"command":"config.effective","result":{"config_version":1,"source":"none","mode":"ad_hoc","configured":false}}` | 140 | 0 | 37 |
| Rust template summary with verifier names and optional review: `{"schema_version":1,"ok":true,"command":"config.effective","result":{"config_version":1,"source":"repo","digest":"sha256:9a1e…","workflow":"rust-change","stages":[["implement"],["verify","fmt,clippy,test"]],"review":"opt_in:reviewer","execution":"explicit"}}` | 260 | 0 | 70 |

- The 70-token summary is 1.1% of the 6,444-token full command reference and 1.4% of the 4,936-token skill; it is not a replacement for either document's exact flags or operational rules.
- Compared with the measured always-on `AGENTS.md` + status payload (1,276 tokens), the optional Rust effective result adds 70 tokens (5.5%) when requested; the no-config result adds 37 tokens (2.9%). Keep it on demand rather than adding it to every prompt.
- For the illustrative Rust TOML below, raw config costs 247 estimated tokens; the 70-token effective summary is 72% smaller. For the multi-agent TOML below, raw config is 280 tokens; a 70-token summary is 75% smaller. The summary omits detail, so those percentages measure prompt size, not semantic equivalence.
- Current full inventory is 16,109 tokens, but not every session pays it. The right comparison is an on-demand summary versus repeatedly loading the relevant raw config, not “70 tokens replaces 16k.”
- Keep one compact always-on instruction in the integration snippet: “Use `olor config effective` when workflow policy matters; config reads are advisory, never run project commands during discovery.” Add this only after command semantics exist, and do not increase the base snippet with long config rules.

## 7. Illustrative sample configurations (not implemented)

The following schemas and keys are **illustrative proposals only**. They are not accepted by the current binary, and the command execution semantics described in them require a separate verifier-engine decision.

### 7.1 Zero-config / ad-hoc repository

**Illustrative state:** `.olorin/config.toml` is intentionally absent (0 bytes, 0 LF lines, 0 config tokens). There is no default template or policy implied by detection.

```sh
# Existing supported ad-hoc flow; exact requirements still come from the task owner.
OLOR_TELEMETRY=0 olor task create --help
# Create a task with --simple or supply a reviewed graph using --graph-json / --graph-file.
```

Absence is a valid effective result (`source = "none"`, `configured = false`). The tool does not create a starter config just because it was installed, registered, or asked for `status`. Existing tasks and stage APIs continue to work.

### 7.2 Solo / small Rust repository

**Illustrative TOML:** 892 bytes, 42 LF lines, 247 estimated `cl100k_base` tokens in the measured sample.

```toml
config_version = 1

[workflow]
default = "rust-change"

[roles.reviewer]
kind = "human"

[workflows.rust-change]
summary = "Implement, run the selected Rust checks, then optionally request review."

[[workflows.rust-change.stages]]
key = "implement"
title = "Implement the change"
required = true

[[workflows.rust-change.stages]]
key = "verify"
title = "Run Rust checks"
required = true
depends_on = ["implement"]
verifiers = ["fmt", "clippy", "test"]

[workflows.rust-change.review]
mode = "opt_in"
key = "review"
title = "Independent review"
role = "reviewer"

[verifiers.fmt]
kind = "argv"
argv = ["cargo", "fmt", "--check"]
invocation = "explicit"

[verifiers.clippy]
kind = "argv"
argv = ["cargo", "clippy", "--all-targets", "--all-features", "--", "-D", "warnings"]
invocation = "explicit"

[verifiers.test]
kind = "argv"
argv = ["cargo", "test", "--workspace"]
invocation = "explicit"
```

- `invocation = "explicit"` is a design reminder, not a current feature. Merely creating a task, reading status, or discovering Cargo must not run these argv entries.
- A real repo may not support `--all-features` or workspace-wide tests; `init --plan` should propose names only, and a human must inspect/edit the exact argv.
- A missing check or nonzero result blocks only a task that selected this policy; zero-config/ad-hoc tasks do not inherit it.

### 7.3 Multi-agent legacy repository

**Illustrative TOML:** 1,119 bytes, 50 LF lines, 280 estimated `cl100k_base` tokens in the measured sample.

```toml
config_version = 1

[workflow]
default = "legacy-change"

[roles.reviewer]
kind = "human"

[workflows.legacy-change]
summary = "Review, implement, then prove no new findings against the pinned baseline."

[[workflows.legacy-change.stages]]
key = "implement"
title = "Implement the change"
required = true

[[workflows.legacy-change.stages]]
key = "verify"
title = "Run baseline-delta verifier"
required = true
depends_on = ["implement"]
verifiers = ["static-analysis"]

[[workflows.legacy-change.stages]]
key = "review"
title = "Independent approval"
required = true
depends_on = ["verify"]
approver_role = "reviewer"

[verifiers.static-analysis]
kind = "external-report"
format = "sarif"
policy = "no_new_findings"
baseline = "main"
invocation = "external"

[verifiers.static-analysis.identity]
keys = ["rule_id", "normalized_path", "symbol", "message_fingerprint"]

[waivers]
require_reason = true
require_author = true
require_expiry = true
require_scope = true

[[waivers.allowed]]
verifier = "static-analysis"
reason = "Known legacy warning with an owner and expiry."
expires = "2027-03-01"
scope = "src/legacy/**"
```

- `baseline = "main"` must resolve to a concrete commit before comparison; persist that commit and input fingerprint with the attempt. A moving branch name cannot identify evidence.
- `no_new_findings` means stable findings newly introduced relative to the pinned baseline, not “the repository must be globally clean.” New/fixed/unchanged/reintroduced semantics and identity stability require separate verifier-policy design.
- A waiver is visible, bounded to a verifier/scope, attributable, reasoned, and expiring. The sample's static-analysis schema is illustrative; do not ship it without defining report provenance and empty/failed-scan behavior.
- Reviewer identity is bound at approval time. A configured role is not permission to self-approve; role resolution and separation-of-duties rules need an explicit core policy.

## 8. Prior art, alternatives, and rough effort

### 8.1 Scope comparison (high-level, not an upstream feature audit)

| Prior art | What it does well | Why it is not Olorin's workflow config |
|---|---|---|
| `.github/workflows` | Familiar declarative CI jobs, triggers, runners, and repository automation. | Optimized for GitHub event execution; it is not a local task DAG plus durable attempt/acceptance policy. Parse names as hints only; do not run YAML commands during onboarding. |
| `Makefile` / `justfile` | Convenient named developer recipes and local documentation of commands. | Recipes can execute arbitrary code and have no built-in immutable policy snapshot, roles, review gate, evidence freshness, or ledger. Do not source or invoke them during plan generation. |
| `pre-commit` | Opt-in local hooks and reusable checks at commit boundaries. | Hook installation and auto-run change command-execution behavior; they do not model task attempts, multi-agent claims, or acceptance policy. Never install hooks implicitly. |
| OpenSpec | Provides a structured, artifact/template-oriented workflow for specification-driven changes. | Broader change process and artifacts than a minimal optional stage template; adopting it should remain a user choice, not a dependency or Olorin's default lifecycle. |

This is a conceptual comparison for scope discipline; no versioned upstream compatibility test was performed. Olorin should link to or import existing tools rather than trying to replace CI, recipe runners, hooks, or a full specification workflow.

### 8.2 Effort ranges (engineering person-days, not estimates from implementation)

| Slice | Rough effort | Assumptions |
|---|---:|---|
| TOML parser, versioned structs, strict parser tests | 1–2 days | One file, no global config merge, no verifier execution. |
| `config validate` and `config effective` read-only commands | 1–2 days | Reuse current CLI JSON envelope and static filesystem reads. |
| Template-to-`StageGraphSpec` resolution and task-create integration | 2–4 days | One named default, explicit graph overrides template only, current graph validation reused. |
| Persist immutable policy snapshot/digest and policy-refresh audit path | 3–6 days | Additive SQLite migration, attempt binding and migration/rollback tests; needs storage design review. |
| `init --plan` static detectors + deterministic diff | 2–4 days | Known manifest names only; no project command execution or network. |
| `init --apply`, agent guidance, docs and failure-mode tests | 1–3 days | Explicit confirmation and atomic write; wizard UI deferred. |
| **Total bounded v1** | **10–21 days** | Excludes a generic verifier runner, UI wizard, multi-file workflow packs, and broad migration tooling. |

The range is intentionally wide: persistence semantics and migration tests dominate uncertainty. First prove users want reusable templates and effective-policy output before funding apply UX or runner execution.

## 9. Integration boundaries, backward compatibility, and failure modes

### 9.1 Boundaries and storage

- Keep configuration in the repository (for review and branch/worktree semantics); keep execution/acceptance history in Olorin's local SQLite ledger. Do not copy policy files into SQLite on every status read.
- Config parsing is pure input resolution. It must not call `Database::open`, migrate, register a repo, mutate task state, or run a repo command.
- `status` remains status. It can keep its current workflow summary, but must not parse TOML; use an explicit config command to avoid widening every hot/read-only path and coupling it to syntax errors.
- Config-aware task creation validates config before making a ledger write, then atomically stores the resolved graph and immutable policy snapshot with the task. A parse error must not leave a half-created task or initialize/migrate storage as a side effect.
- Existing `StageGraphSpec` is graph structure, not acceptance policy. Do not overload `description` or title fields to smuggle verifier semantics.
- Keep verifier results/evidence and policy evaluation as separate contracts. A passing observation is not itself an approval, and an external report must be distinguished from a locally executed verifier.
- Review/approver requirements belong to explicit role and acceptance policy; an optional template stage is not automatically an enforced reviewer gate.
- Repo-relative configuration must be resolved against the selected Git root / worktree path supplied to the command, not process CWD by accident. Report exactly which path and config file were selected.
- Worktree-local edits are legitimate inputs. Do not silently read config from the main checkout, a parent repo, or another linked worktree. An explicit global default is a distinct source and lower precedence.

### 9.2 Backward compatibility

- No `.olorin/config.toml` means no workflow, verifier, or review policy is added. Existing repos retain current status/gate/task/stage behavior.
- Existing `--simple`, `--graph-json`, `--graph-file`, `stage graph apply`, and ad-hoc DAGs continue to work. A config default is opt-in by file presence; it does not erase explicit task inputs.
- Existing tasks with null/missing policy snapshot are legacy tasks. They must not acquire current config retroactively.
- New nullable storage fields or an immutable policy table need an additive migration; old rows remain readable and are not interpreted as policy snapshots.
- New config commands should preserve the existing JSON envelope, exit-code discipline, empty stderr, and read-only behavior for inspection commands.
- Installing Olorin does not create config; registering a repo does not create config; `status` and the Pi gate do not auto-enroll a repo into a template.

### 9.3 Failure modes and fail-safe behavior

| Condition | Required behavior |
|---|---|
| Missing config | Return `configured=false`; keep ad-hoc behavior. |
| Invalid TOML, unknown key, unsupported version | Name file/field and fail config-dependent use; never quietly choose a weaker policy. Existing config-independent status remains usable. |
| Missing verifier/role/approver reference | Fail validation before any task write; offer a precise field diagnostic. |
| Cyclic or dangling DAG dependency | Reject before DB access; report cycle or missing key. |
| Worktree has a different config digest | Show the digest/source and resolve from that worktree; do not merge/fetch/reload other branch policy. |
| Main config changes while claims are active | Existing task/attempt snapshots remain authoritative; no live policy reload. |
| Attempt evidence references old baseline or changed inputs | Mark stale under the selected policy; do not reuse as passing evidence unless configured identity/fingerprint proves inputs unchanged. |
| Failed or empty verifier report | Distinguish failure, missing result, valid empty result, and parse error; never install an empty failed scan as a clean baseline. |
| Waiver missing reason/scope/expiry/author | Reject waiver; record accepted waiver as visible policy evidence. |
| User attempts to disable safety policy in TOML/CLI | Reject the setting; config cannot lower built-in invariants. |
| Config path escapes repo through `..` or symlink | Reject or require explicit trusted path handling; never read arbitrary parent/user files as repo config. |
| `init --apply` target exists or changes after preview | Show fresh diff and require reconfirmation; do not overwrite unseen user content. |

### 9.4 Highest risks

1. **Policy bypass:** the most serious risk is treating a custom graph or malformed config as permission to omit mandatory checks. Keep task-shape override separate from acceptance policy and require explicit audited waivers.
2. **Wrong active policy:** reading live TOML at submit/accept time makes claims and evidence nondeterministic across worktrees. Snapshot full resolved policy; bind runs to attempts and input identity.
3. **Command execution surprise:** manifest detection and verifier declarations are untrusted input. Plan/validate/effective must never execute them; a later runner must require a direct explicit invocation and bounded process controls.
4. **Read-path coupling:** making `status` parse project config causes syntax/config regressions in a foundational read path. Keep config inspection separate.
5. **Scope creep:** global defaults, many workflow files, arbitrary expression language, auto-generated CI jobs, hooks, and a verifier runtime together turn a small feature into a platform. Exclude them from v1.
6. **Snapshot audit gaps:** storing only config hash or Git HEAD is insufficient for dirty worktrees, removed files, changed branch pointers, and reproducibility. Persist normalized resolved policy and concrete baseline/input references.

## 10. Open questions, decision gates, and minimal next experiment

### Open questions

- Do users need one default task template per repo, multiple named templates, or just reusable stage snippets? V1 should allow named templates but only one optional default until examples show a need for inheritance.
- Should global defaults be part of the first release? Recommendation: support only user preferences/suggestions in effective output; defer automatic merge semantics.
- Does verifier execution belong in Olorin or remain external? Agent 3's verifier contract/security review is a dependency. This report defines no generic command runner contract beyond explicit invocation boundaries.
- What exactly constitutes a stable finding identity and baseline delta? Require agreement with the verifier/finding design before shipping the multi-agent example as an enforceable policy.
- Should refresh be task-wide or per-stage? Start task-wide, expected-versioned, only with no active claim; a more granular mechanism can be added only for a concrete migration use case.
- Which files should static discovery inspect beyond the explicitly requested manifests? Start with filenames and shallow static parsing; no recursive scan beyond known directories.
- Is a `reviewer` role human-only in v1, or may a distinct agent identity satisfy it? Define separation of duties, self-approval, and audit requirements before implementation.

### Decision gates

1. Confirm config is optional and no-config tasks remain byte-for-byte behavior-compatible at the CLI/storage contract level.
2. Approve TOML parser dependency only after a fixture proves strict unknown-key/version validation and useful line/field diagnostics.
3. Decide policy snapshot persistence and refresh semantics before task-create integration; do not implement a live-config prototype first.
4. Align verifier declarations and baseline/waiver semantics with Agent 3 and the broader policy/evidence work.
5. Demonstrate that static plan output is understandable and never executes project commands; prove with a fixture whose `Makefile`/package scripts would write a marker if run.
6. Measure actual first-use friction with a few Rust and legacy repos before adding global merge, interactive wizard, or broad detectors.

### Minimal next experiment

Build a test-only parser/resolver prototype (no CLI writes, no DB calls) against three fixtures: no config, the Rust example, and the multi-agent example. Measure parse/validate latency and the exact `config effective` JSON tokens; test unknown keys, missing refs, cyclic DAGs, changed config digest, and a linked-worktree fixture. Add malicious marker commands to manifest/Makefile fixtures and assert `init --plan`-equivalent scanning never creates the marker. Only after this passes, design the additive storage migration for immutable snapshots and refresh. Do not run `cargo`, `make`, package scripts, or any discovered command from the candidate repo during the discovery test.

### Reproducibility and evidence limits

- Revision: `b77f84be9d5a97b22f7e28b5fb1a627ccaefd614`.
- Measured commands: `wc -c -l` on the four named files; Python byte/LF counting and `tiktoken 0.14.0` `cl100k_base` encoding; `OLOR_TELEMETRY=0 olor status --path .` captured as JSON stdout; same tokenizer applied to two illustrative effective-result strings and two illustrative TOML sample strings.
- The measured status command is read-only and was run with telemetry disabled. No database writes, migrations, config writes, verifier executions, commits, or pushes were performed.
- No user study, parser prototype, TOML dependency build, performance test, source schema migration, or real verifier run was performed. Effort and UX impact are hypotheses to validate, not benchmark results.
