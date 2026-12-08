# Olorin — Engineering Control & Verification

**Status:** exploratory RFC / research brief · 2026-12-07  
**Decision state:** directions agreed in principle; implementation choices open.  
**Purpose:** enable independent research by multiple coding agents, followed by synthesis and architectural decisions. This is not an implementation authorization or a committed roadmap.

## 1. Context and product thesis

Olorin currently provides durable execution state for coding agents, independent of their harness. Its existing foundation includes a Rust CLI, SQLite persistence, work items, tasks, stage DAGs, attempts, claims and leases, fencing, findings, evidence, approval and completion gates, structured JSON interfaces and harness integrations.

The proposed expansion is to make Olorin a **local-first, harness-agnostic engineering control and verification tool**: not only recording the progress of work but also establishing whether declared engineering constraints and completion criteria have been satisfied.

The central question is which capabilities should live in Olorin itself, which should be implemented as reusable libraries, and which should be delegated to optional external tools. Avoid both needless dependency accumulation and rebuilding mature systems without a concrete advantage.

The baseline above comes from the prior design discussion. Researchers must verify it against the current checkout, documentation, tests and CLI contracts before proposing changes. The public Olorin website was not accessible during preparation of this RFC; no current source audit is claimed.

## 2. Product boundaries

- Preserve the durable execution-state core and its existing concurrency guarantees.
- Remain useful as a standalone CLI, without a proprietary harness, model provider or mandatory daemon.
- Prefer deterministic, inspectable results; no mandatory LLM calls.
- Do not become an agent runner, conversation manager, memory product or RAG system.
- Do not impose a universal development workflow. Users configure their own process during onboarding or afterwards.
- Support third-party verification tools without requiring them for basic operation.
- Distinguish facts, inferred relationships, recorded claims and verified evidence.
- Keep the user-facing surface proportionate; avoid duplicating configuration and context in every agent session.
- Preserve backward compatibility where practical; propose migrations explicitly.

## 3. Candidate capabilities and decision status

| Area | Direction | Status |
|---|---|---|
| A. Policies and semantic guardrails | Olorin owns acceptance policy; evaluate native semantic analysis vs Semguard reuse/integration | Research required |
| B. Code intelligence | Explore a native Rust, incremental code graph inspired by Graphify | Promising hypothesis |
| C. Verification | Extensible verifier execution, result normalization and evidence freshness | Agreed direction |
| D. Formal methods | Study external and native capabilities; prioritize real implementation linkage | Research required |
| E. Engineering analytics | Objective recurring failures and regressions, not agent memory | Discovery only |
| F. Workflow configuration | User-defined workflows and guided onboarding | Agreed principle, design open |

## 4. A — Semantic guardrails and policy engine

### Research objective

Determine how good Semguard's actual implementation is, how difficult it would be to implement and maintain comparable capabilities, and whether Olorin's proposed code graph changes the build-versus-reuse calculus.

Do not assume Semguard should be integrated or replaced. Audit the actual source at a pinned commit, not merely its marketing claims or number of bundled rules.

### Investigate

- Architecture: parsing, language-specific extractors, fact schema, rule representation, query evaluation, incremental invalidation, diagnostics and source mapping.
- What its Datalog implementation provides versus what is implemented specifically for Semguard. Identify dependencies, licensing, portability and library embedding feasibility.
- Accuracy of symbol/import resolution, aliases, re-exports, dynamic imports and cross-file/transitive relationships; distinguish syntax from genuine semantic analysis.
- How much engineering is required per language and per rule pack; what is generated versus manually maintained; how rule tests and parser upgrades work.
- Correctness of incremental results versus cold scans; deletion, rename, changed dependency, configuration and rule changes.
- Quality of tests, fixtures, negative tests, benchmarks, error handling, resource bounds and unsupported-language behavior.
- Real coverage and false positive/negative rates; rule count is not a proxy for quality.
- Compare Semgrep, ast-grep, tree-sitter queries, ArchUnit and relational engines such as Datafrog or other viable Rust options; evaluate rather than assume suitability.

### Options to compare

1. Optional Semguard CLI adapter only.
2. Embed or reuse separable Semguard components, if public APIs and license permit.
3. Native limited structural guardrails on Olorin's code graph, plus external tools for richer analysis.
4. Native general relational rule engine and language extractors.
5. No native semantic analysis; concentrate on acceptance policies and verification orchestration.

Separate **policy evaluation** (when a stage may advance) from **code fact production and rule evaluation** (whether code violates a constraint). Policy rules might depend on stage, verifier results, baseline deltas, scope, review requirements or unresolved findings. Existing hard safety invariants should not become user-disableable policies accidentally.

### Experiments and deliverables

Use fixtures in Python, Rust, Go and TypeScript first; include allowed and forbidden imports, transitive dependencies, aliases, cyclic imports, dynamic constructs and a project-specific invariant. Measure precision/recall against hand-labelled cases, cold and warm latency, peak RSS, incremental/full equivalence, rule-authoring effort and estimated maintenance cost. Include unknown/unsupported cases and distinguish them from clean results.

Deliver a source-level architectural map, measured results, reuse/implementation options, estimate ranges (prototype, production-quality, ongoing language maintenance), risks and a recommendation with explicit assumptions. Do not conflate a small AST rule engine with parity across dozens of languages.

## 5. B — Native code intelligence

### Research objective

Study whether a native Rust code graph, inspired by Graphify, can be a shared substrate for contextual queries, semantic rules, verification scoping and engineering analytics. This is not a request to port every Graphify feature.

Graphify's documented implementation uses Python, tree-sitter, NetworkX and Leiden-based clustering, with optional model-assisted extraction for non-code material. Verify the canonical repository and pinned revision; distinguish forks and versions. Olorin's proposed scope excludes model-assisted document extraction and conversational retrieval.

### Candidate design (not decided)

- Language-neutral fact/edge model, incremental extractors and provenance.
- Tree-sitter for syntax; investigate SCIP indexes, LSP or compiler-native information for precise symbol/reference resolution.
- SQLite for persistent indexes, potentially a separate rebuildable database; evaluate recursive CTEs, petgraph and alternatives based on workload rather than fashion.
- Stable symbol identities where feasible, explicit unresolved edges, source ranges and confidence/provenance for inferred relationships.
- Content-addressed invalidation; include parser version, configuration, relevant dependencies and worktree identity.
- Local queries: definitions, references, imports, dependency paths, reverse dependencies, cycles, changed symbols and potentially affected tests.
- Structured compact outputs suitable for agents; no mandatory graph visualization or MCP server.

### Questions

How much of Graphify's benefit comes from deterministic code edges versus clustering or LLM extraction? Can the graph be maintained incrementally without stale cross-file edges? Is a general graph necessary, or would relational indexes suffice? Which queries actually save tokens and improve task accuracy versus ripgrep, LSP and existing tooling? Can the same fact representation power native guardrails without coupling the execution-state core to parser internals?

### Experiment

Prototype a narrow vertical slice on Olorin itself and representative Python/TypeScript/Go projects if available: index, query reverse dependencies, modify and delete a symbol, compare incremental results with full rebuild, detect one architectural violation. Measure cold/warm time, disk/RSS, edge accuracy and token cost on fixed agent tasks. Compare with Graphify and a simple grep/LSP baseline. Track unsupported constructs rather than inventing relationships.

Deliver schema/API alternatives, storage lifecycle, language coverage strategy, performance results and a build/reuse recommendation. Do not promise precise call graphs or sound impact analysis from AST extraction alone.

## 6. C — Extensible verification engine

### Goal

Make verification a first-class concept connected to tasks, stages, attempts and acceptance. A verifier is an explicitly configured check, not necessarily a native implementation.

Support optional adapters for tests, linting, formatting checks, type checking, Semguard, Desloppify, formal tools and arbitrary project commands. Investigate existing output standards such as SARIF, JUnit XML and compiler JSON before designing custom parsers.

### Proposed contract

A verifier definition identifies its command or native handler, version/configuration, working directory, declared input scope, expected output protocol, timeout and resource/environment requirements. A run produces a stable identifier, verifier identity, input fingerprint, execution provenance, timestamps, outcome, diagnostics, artifacts and optional metrics.

Distinguish passed, failed, execution error, timeout, unsupported and skipped/waived. A missing verifier or malformed output is not success. Keep tool findings distinct from human/agent findings but permit links between them.

### Freshness and trust

- Bind results to the exact relevant inputs: source contents (including dirty/untracked files as applicable), configuration, tool version, dependency lockfiles, environment assumptions and spec files.
- Default conservatively to broad invalidation unless narrower input scopes are justified. Do not assume Git HEAD alone identifies what was tested.
- Define baseline/delta semantics, including stable finding identity, fixed/new/unchanged/reintroduced findings and baseline updates. Never silently treat an empty failed scan as a clean baseline.
- Distinguish Olorin-observed execution from externally submitted reports and agent assertions. Local execution evidence is not a cryptographic guarantee against a malicious process.
- Acceptance must use current valid results under the selected policy. Investigate atomicity, concurrent worktree modification, time-of-check/time-of-use, lease fencing and crash recovery.
- Explicit waivers should identify reason, author, scope and expiry where applicable.

### Execution boundaries

Compare direct subprocess execution with importing externally executed reports. No implicit execution of arbitrary repository commands during onboarding; define trust/approval boundaries, environment/secret handling, cancellation, timeout, output limits and process cleanup. Do not execute untrusted shell strings by default. Document portability and exit-code semantics. External verifier execution does not imply agent orchestration.

### Acceptance scenarios for the design

A stage is blocked when a required verifier fails, is absent, or its evidence is stale. A passing verifier tied to an unchanged input may be reused under configured rules. A changed file invalidates applicable evidence. A legacy repo can require no new findings without requiring zero historical findings. A configured waiver is visible and auditable. Concurrent agents cannot accept using evidence from the wrong worktree or attempt. Existing projects without verification requirements keep their current behavior.

Deliver a minimal versioned interface, data model, CLI proposal, migration plan and tests; compare alternatives before finalizing names or config syntax.

## 7. D — Formal methods

### Objective

Understand formal verification sufficiently to identify opportunities beyond running another external checker. Determine which methods are practical for existing Python, Go, Rust and TypeScript projects, and which require a separate specification or programming language.

### Theory to cover

- Transition systems, state spaces, nondeterminism, invariants, safety, liveness, fairness and refinement.
- Explicit-state and symbolic model checking; bounded versus exhaustive checking; SMT/SAT; induction and theorem proving.
- Abstraction, state explosion, soundness/completeness, assumptions and counterexamples.
- Property-based testing, model-based testing and trace conformance: useful adjacent techniques, not equivalent to proofs of implementation correctness.
- Contracts, refinement/dependent types, verification conditions and proof-carrying development.

### Tools and approaches to investigate

| Tool/family | Focus of investigation |
|---|---|
| Spock | Specification, state exploration, proof/induction and trace validation; audit actual supported guarantees |
| Quint / TLA+ / TLC / Apalache | Specification, simulation, model checking, symbolic checking and model-based testing (including Quint Connect where applicable) |
| Bend (current bendlang/bend, not legacy Bend1) | Proof-oriented programming language; investigate how its type/proof system constrains generated programs and whether those ideas transfer to existing languages |
| Kani, Verus, Prusti, Creusot | Rust implementation-level verification; confirm current support, maintenance and limitations |
| Dafny, F*, Lean | Specification/proof-oriented approaches; explore transferable ideas rather than mandate new languages |
| Hypothesis, proptest, state-machine testing | Lower-friction property/model-based testing and counterexample replay |
| Alloy / Alloy Analyzer | Relational modeling and bounded analysis; compare suitability for policies and structural invariants |

Bend is a different category from Quint or Spock: study the current language and its guarantees, not the parallel-execution claims of the original Bend1/HVM project. Do not assume proof-oriented languages automatically establish all business requirements or transfer their guarantees to existing codebases.

### Candidate integrations and native capabilities

1. External formal verifiers through the generic verification interface, with spec fingerprints, assumptions, bounds, counterexamples and proof status.
2. Formal models of Olorin's own state machine as development artifacts, plus conformance tests against real Rust/SQLite behavior.
3. Model-based test generation and replay against production code via adapters; trace instrumentation and coverage reporting.
4. Limited native finite-state exploration for workflow/policy definitions, if it solves a specific problem not better served by existing tools.
5. Native property/specification facilities only after identifying a tractable semantic scope and demonstrating value. Do not commit to a new general-purpose formal language, SMT solver or proof kernel.

### Reference experiments

Model Olorin claims, lease expiry, fencing, attempts and acceptance, including stale writers and concurrent claims. Verify exclusivity and valid transitions; model liveness only with explicit fairness assumptions. Inject a missing fencing check or prerequisite check, confirm a counterexample, fix it and replay generated traces against the real implementation. Separate the abstract model from database-level behavior and identify assumptions the model does not cover.

Second experiment: choose a representative real feature, such as Retize CRM workflow retries or message deduplication. Demonstrate how the technique applies to existing production-language code and measure the authoring/maintenance effort versus ordinary tests.

Deliver a practical learning guide with examples, tool comparison by guarantee and applicability, experiment artifacts and recommendations. Report bounded checks, timeouts, unknowns, failed proofs and unchecked assumptions honestly. A successful model check must never be presented as proof that the production code satisfies the model.

## 8. E — Engineering analytics (discovery)

Explore objective analytics derived from existing execution records, verifier runs, findings and potentially code graph facts. No memory, embeddings, semantic conversation retrieval or RAG.

Candidate questions: which checks repeatedly fail, which findings recur after resolution, which stages need repeated attempts, which components concentrate regressions, and whether workflow/policy changes improve outcomes. Study finding identity across renames, denominators, sampling/selection biases, data retention and privacy. Avoid treating agent self-reports as ground truth or using simplistic developer productivity scores.

Deliver an inventory of metrics already computable, examples of actionable queries, required new fields if any, and a recommendation on whether this deserves a dedicated module. No automatic expansion into a knowledge base.

## 9. F — User-defined workflows and onboarding

Provide reusable configuration without prescribing how people work. Investigate a guided initialization flow where users or their chosen agent identify project tooling, choose or define stage dependencies, specify verification requirements, review rules and waivers. Discovery should be inspectable and confirmed; do not silently impose a detected workflow or run repository commands.

Version project-level configuration; investigate global/user defaults, repository overrides and precedence. Allow simple ad hoc tasks and existing DAG construction. Templates may be user-authored or optional examples, not mandatory defaults. Define how configuration changes affect active attempts (snapshot vs live policy), validation of DAGs and how agents discover concise effective instructions without repeatedly loading large files.

Measure onboarding friction, configuration size, token overhead and workflow flexibility. Deliver UX alternatives, sample configurations clearly marked illustrative, compatibility and migration considerations.

## 10. Cross-cutting architecture hypotheses

Keep execution state authoritative and separate from rebuildable derived indexes. Verification produces observations; policy evaluation decides acceptance; code intelligence produces facts with provenance. Formal verification may produce evidence consumed by the same contract without conflating all result types. Analytics consumes observations and historical state rather than mutating them. These are responsibility boundaries, not a commitment to crate layout, plugins, daemons or microservices.

Study shared types (scope, artifact identity, fingerprint, finding identity, provenance and diagnostic location) before adding separate schemas per subsystem. Consider incremental computation and caching only where correctness can be demonstrated. Benchmark on ordinary developer hardware with concurrent agents, not only large machines. Maintain local-first behavior and predictable resource usage.

## 11. Parallel research assignments

Give each subagent the full RFC, the Olorin checkout and a distinct worktree/output path if writing experiments. Research agents should not change production code or shared design files. Pin all investigated revisions and record environment/tool versions.

| Agent | Assignment | Output |
|---|---|---|
| 0 | Audit current Olorin source, tests, commands, contracts, extension points and non-goals | `00-baseline.md` |
| 1 | Semguard source audit, competitors, build vs reuse and measured rule fixtures | `01-semantic-guardrails.md` |
| 2 | Graphify source audit, Rust graph architecture, extraction/SCIP/LSP and prototype | `02-code-intelligence.md` |
| 3 | Generic verifier contract, execution trust, freshness, integration with current gates | `03-verification.md` |
| 4 | Formal methods theory, Spock/Quint/Bend and implementation-level tools; reference experiments | `04-formal-methods.md` |
| 5 | Engineering analytics and recurring finding identity | `05-engineering-analytics.md` |
| 6 | User-defined workflows and onboarding UX/configuration | `06-workflows.md` |
| 7 | Independent adversarial review of resulting proposals, scope and guarantees | `07-review.md` |

Agents 1 and 2 should agree on a common fixture/fact vocabulary for comparison, but investigate independently. Agents 3 and 4 should distinguish verifier execution from proof semantics. Agent 7 runs after the first reports are available. A synthesis agent compares contradictions and proposes ADRs; no automatic merge or implementation.

### Required report format

- Executive conclusion and recommendation (build, reuse, integrate, defer or reject).
- Current facts with source URLs, commit IDs and relevant source paths/line ranges.
- Explicit separation of observed behavior, upstream claims, inferred behavior and untested hypotheses.
- Alternatives with trade-offs, licensing, dependencies, portability, security, maintenance and rough effort ranges with assumptions.
- Experiments: reproducible commands, fixtures, expected/actual results, raw measurements and known limitations. State explicitly if not run.
- Changes to Olorin, integration boundaries, backward compatibility and failure modes.
- Open questions, decision gates and a minimal next experiment.

## 12. Synthesis and decision gates

Do not decide solely from feature lists, benchmarks published by maintainers, or subjective ratings. For each capability compare user value, implementation complexity, ongoing cost, accuracy, runtime overhead, ecosystem coverage, dependency risk, composability and fit with existing Olorin constraints. Include the option to do nothing.

Resolve these questions before implementation planning:

1. Can the existing state/evidence model support generic verifiers without disruptive changes?
2. Which policy semantics belong in the core, and which can be configuration?
3. Does native code intelligence provide measurable benefits over existing tools, and can it safely share facts with semantic guardrails?
4. Is Semguard good enough to rely on, reusable as a library, or sufficiently limited that a native subset makes sense? What is the maintenance burden at the intended language coverage?
5. Which formal methods provide useful implementation-linked guarantees at acceptable adoption cost? Is any native formal feature justified?
6. Can analytics and onboarding deliver value without introducing memory, mandatory processes or disproportionate complexity?

Tentative sequencing for evaluation, not delivery: audit baseline; design minimal generic verification; parallel semantic/code-graph/formal experiments; synthesize trade-offs; then produce ADRs and an incremental roadmap with explicit acceptance criteria. Avoid implementing a broad platform before validating the shared abstractions.

## 13. Starting references

These are research starting points, not evidence that every advertised feature works. Confirm canonical repositories, current versions, licenses and source behavior.

- Olorin: https://olorin.cadumagalhaes.dev/ — also inspect local checkout and its docs/llms.txt.
- Semguard: https://semguard.leostera.dev/ · https://github.com/leostera/semguard
- Spock: https://spock.leostera.dev/ · https://github.com/leostera/spock
- Graphify: https://github.com/Graphify-Labs/graphify
- Quint: https://quint.sh/ · https://github.com/informalsystems/quint
- Bend (current): https://github.com/bendlang/bend ; legacy context: https://github.com/HigherOrderCO/Bend1
- Tree-sitter: https://tree-sitter.github.io/tree-sitter/
- SCIP: https://github.com/sourcegraph/scip
- Semgrep: https://semgrep.dev/ ; ast-grep: https://ast-grep.github.io/
- TLA+: https://lamport.azurewebsites.net/tla/tla.html ; Apalache: https://apalache-mc.org/
- Kani: https://github.com/model-checking/kani ; Verus: https://github.com/verus-lang/verus
- SARIF: https://sarifweb.azurewebsites.net/
- Additional comparisons: Desloppify, ArchUnit, OPA, Bazel, in-toto, OpenSpec. Identify canonical source and evaluate only relevant capabilities.

