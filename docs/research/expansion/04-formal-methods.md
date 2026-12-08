# Formal methods, tool audit, and reference experiments

**Research date:** 2026-12-07 **Scope:** Olorin RFC §7 / assignment Agent 4; no production-code changes. **Decision posture:** research findings, not implementation authorization. **Primary recommendation:** model Olorin's own critical transitions as maintained development artifacts; pilot optional model-based trace replay; keep Olorin's runtime and generic verifier boundary small.

## 1. Executive conclusion and recommendation
Olorin has a finite, understandable safety-critical core: claims, leases, fencing, attempt outcomes, review, and acceptance. A small explicit model is practical and produced useful counterexamples with only three actors and shallow bounds.

The executable experiment found three deliberately injected model defects, including acceptance of a stale generation and acceptance of a failed attempt. The fixed abstract model had no safety violation in 17,370 reachable abstract states through depth 9. This is a bounded result about the model, not a proof about Olorin's Rust implementation.

A six-transition BFS-generated trace was replayed against the compiled Olorin binary and isolated SQLite DB. A second CLI path exercised expiry/recovery, release, rejection, blocked submission, explicit resume, and acceptance. Thirty-seven CLI calls included seven expected refusals; six post-transition snapshots matched selected model observables. This is targeted conformance sampling, not exhaustive replay of 43,691 abstract accepted edges.

The retry/dedup experiment found a duplicate-side-effect defect at depth 5 when the receiver's unique idempotency constraint was removed. Three ordinary unit tests all passed against that mutant. The comparison is a deliberately tiny fixture, not evidence that MBT is generally five times more efficient.

| RFC candidate | Recommendation | Reason |
|---|---|---|
| 1. External formal verifiers through the generic verifier contract | **Integrate optionally, after Agent 3's contract** | Formal results need versioned scope, assumptions, bounds, and artifacts; do not make them mandatory. |
| 2. Formal models of Olorin itself | **Build as development artifacts** | High value for fencing/review semantics; keep model and Rust conformance tests close. |
| 3. Model-based testing / trace replay | **Pilot; optional adapter** | Useful implementation linkage, but a trace pass is not a proof and requires a hand-written driver. |
| 4. Native finite-state workflow/policy checker | **Defer** | No demonstrated gap that justifies a new checker; use an external model first. |
| 5. Native general specification language | **Reject for now** | Scope, semantic stability, solver/kernel cost, and migration burden are disproportionate. |

Recommended first increment: maintain one bounded reference model for the claim/review contract, generate deterministic traces, and run a small replay suite against Olorin in temporary databases. Keep model-check evidence separate from implementation test evidence and from generic command-execution results.

Do not claim source-level formal verification unless a proof or complete model check is explicitly linked to the production implementation by a justified refinement argument. None of the experiments here establishes that link.

Effort estimates below assume one experienced Rust engineer, one repository, and the generic verifier contract is still being designed. They are estimates, not measurements of Olorin team velocity.

**Operational-safety deviation:** a read-only `olor status` preflight was invoked with `OLOR_STATE_DIR=/tmp/...`, but the binary reported the default home DB path. The command was read-only and made no home-DB writes; it did read the reported default database. No further `olor` invocation relied on that variable: all replay operations passed an explicit scratch `--db-path`. See §5.1.

## 2. Practical theory primer, tied to Olorin

### 2.1 Transition systems and state spaces
A transition system can be written as `(S, Init, T, AP)`: states `S`, initial states `Init`, a next-state relation `T(s, s')`, and predicates `AP` of interest.

For Olorin, a state includes the stage's open claim, attempt history, generation, lease deadline, outcome, and review state. A transition is one explicit write: `claim`, `renew`, `release`, `recover`, `transfer`, `submit`, `accept`, or `reject`.

A model state is not a SQLite row. It is a chosen abstraction of the facts the properties need. The experiment uses small integers instead of UUIDs and a three-actor role abstraction; those choices are assumptions, not observations.

Nondeterminism describes any enabled next action or scheduler interleaving. It is how a model asks whether *any* ordering of concurrent workers can violate an invariant, rather than testing only the author's favored order.

A retry, duplicate request, stale worker, timeout, or competing actor should be represented as an explicit transition or as an environmental choice. If it is left out, the checker cannot find a bug that depends on it.

### 2.2 Safety, liveness, and fairness

A safety invariant says that no reachable state is bad. Examples: no stage has two open claims; accepted implies a submitted successful attempt; generation is strictly increasing; a stale token never mutates the current claim.

A safety violation has a finite bad prefix. A counterexample trace is therefore a concrete witness in the model, assuming the model and its transition relation are the intended ones.

A liveness property says that something good eventually happens: e.g. every eligible stage is eventually claimed, or every successful submission is reviewed. A finite safety check does not establish liveness.

Fairness excludes infinite behaviors that indefinitely avoid an enabled action. Weak fairness says an action continuously enabled eventually occurs; strong fairness says an action enabled infinitely often eventually occurs.

Olorin does not schedule actors or auto-release expired leases. An assertion that a stale claim is eventually recovered would need explicit assumptions that authorized actors are scheduled, the DB remains writable, and time progresses. No liveness or fairness claim is made in either experiment.

Lease expiry in Olorin changes how an open claim is reported; it is not itself a write. A live claim remains occupied until an explicit authorized action. See `docs/state-machine.md:16-20,205-265`.

### 2.3 Refinement and implementation linkage

Refinement means that each concrete implementation step corresponds to an allowed abstract step under an abstraction map from concrete state to model state, while preserving the specified observations.

For Olorin, a refinement argument would have to map SQLite rows and transaction boundaries to abstract claims and attempts; prove or validate each storage transition; account for errors and retries; and justify which storage and OS behaviors are abstracted away.

A runtime trace replay checks only the submitted observations and paths. It is useful evidence for conformance but does not quantify over every production execution or prove the abstraction map sound.

A model that mirrors the intended behavior but is not linked to the deployed code can be wrong in the same direction as the code. Model review and implementation replay are separate obligations.

### 2.4 Explicit-state, symbolic, bounded, and inductive checking

Explicit-state checking enumerates concrete reachable states, deduplicates states, and checks transitions/invariants. If the state space is finite and the run completes without cutoff, it is exhaustive for that encoded model.

A state limit, depth limit, abstraction, state constraint, action filter, or solver `unknown` changes that result. “No counterexample found before cutoff” is not an exhaustive pass.

Symbolic checking encodes many states at once as SAT/SMT constraints. A SAT result can yield a counterexample; UNSAT proves only the encoded query under its assumptions and theory. Solver `unknown`/timeout is not success.

Bounded model checking searches executions only up to a chosen depth or bound. A pass cannot exclude bugs requiring a longer trace or larger domain.

Induction can establish a property for arbitrary sizes when the base case and inductive-preservation obligations are proved. The chosen invariant must be inductive or strengthened; solver support and proof assumptions still matter.

A proof result is relative to the formalization, assumptions, logic, solver or proof kernel, and trusted translation path. The word “proof” does not prove that the formalization describes the production code.

### 2.5 Abstraction, soundness, completeness, and counterexamples

Abstraction reduces the state space: finite actors, bounded generations, finite time, collapsed DB rows, or a restricted action alphabet. It makes analysis tractable but can omit behaviors or introduce spurious ones.

For bug finding, an abstraction should over-approximate relevant concrete behavior where possible. A spurious counterexample needs refinement; an under-approximation can miss real defects.

Completeness is always relative to a stated model and bound. “Exhaustive” means all reachable states in that finite encoded model, not all concrete program states or all user deployments.

Soundness depends on the checker/kernel and its interface, but also on the specification translation, assumptions, adapters, and the mapping to production. A small trusted kernel cannot rescue an incorrect front-end translation.

Counterexamples are valuable when minimized and replayable. They are witnesses against the model; they become implementation bugs only after the trace is mapped to real operations and the model/code correspondence is checked.

### 2.6 PBT, MBT, and contracts

Property-based testing (PBT) generates many concrete test inputs, checks a property on the running implementation, and often shrinks a failure. It improves input coverage but remains finite testing, not proof.

Model-based testing (MBT) generates action traces from a state machine, executes them against an implementation adapter, and compares observed state with model state. It is stronger than hand-picked examples for sequence coverage, but still only covers generated traces, bounds, adapters, and observations.

Trace conformance validates that one recorded run is permitted by a model. It does not establish that all real runs are permitted; partial observations may match multiple model paths.

Contracts express preconditions, postconditions, and invariants. A verifier turns them into verification conditions. Refinement/dependent types can encode stronger constraints in types, but require language support and disciplined specification of effects, FFI, unsafe blocks, and external behavior.

Proof-carrying code pairs code with a proof artifact checked by a small trusted checker. The proof must still identify the code and assumptions it covers; a proof of a model or a different compiled artifact is not a proof of production.

| Result class | Honest interpretation |
|---|---|
| Exhaustive finite-state model check | All reachable states in this finite model were explored. |
| Inductive theorem proof | The stated theorem follows under the encoded assumptions and trusted proof pipeline. |
| Bounded symbolic pass | No modeled counterexample exists within the stated bound. |
| PBT / MBT pass | No defect was found in generated/executed samples and adapter observations. |
| Trace-conformance pass | This supplied trace matches at least one allowed model behavior. |
| Generic verifier command passed | The configured command returned its configured success result; semantics depend on that tool. |

## 3. Current facts, upstream tools, and guarantee boundaries

### 3.1 Olorin source baseline

The local checkout is Olorin 0.3.0, Rust 2024 / Rust 1.100+, `rusqlite` 0.43 with bundled SQLite, AGPL-3.0-or-later; see `Cargo.toml:1-14` and `llms.txt:1-8`.

Olorin documents the core correctly: it records facts, validates transitions, and does not run agents, schedule retries, or auto-advance work (`llms.txt:1-8`).

The state-machine guide says no timer, read command, or background process changes execution state (`docs/state-machine.md:16-20`). Lease expiry is inclusive at `now >= expires_at`; stale claims remain open and occupy the stage (`docs/state-machine.md:205-234`).

Claim, attempt, and transfer writes use the shared idempotent mutation path. `src/storage/mod.rs:529-568` starts `BEGIN IMMEDIATE`, checks the receipt first, captures one transaction timestamp, executes the closure, and commits atomically.

`src/storage/schema.rs:541-543` has a partial unique index permitting at most one open claim per stage. The pending-review partial unique index is at `src/storage/schema.rs:499-501`.

`src/storage/execution.rs:551-587` derives the next attempt number and generation from stored rows; `:595-659` writes the attempt and claim in the same transaction. Database constraints additionally encode lifecycle/outcome compatibility (`src/storage/schema.rs:408-501`).

`src/execution.rs:543-590` checks the exact current `(claim_id,generation)`; `:594-626` keeps fencing separate from lease staleness. This is important: expiry does not make an identity current or stale by itself.

Renew checks fencing, holder, then freshness (`src/storage/claim.rs:471-515`). Release authorizes holder/owner/editor before fencing and works on active or stale claims (`:545-604`). Recover requires a stale current claim (`:613-664`). Transfer ends the old attempt and inserts a higher-generation claim in one transaction (`:681-740`).

Submit checks the current claim, holder, and freshness before recording the outcome (`src/storage/review.rs:250-447`). The shared accept/reject body checks effective approver, task openness, stage membership, and `pending_review` (`src/storage/review.rs:788-851`).

Only successful submissions enter review; failed and blocked attempts have no review state (`docs/state-machine.md:270-303`). The DB `CHECK` constraint also makes failed/blocked plus accepted unrepresentable (`src/storage/schema.rs:438-488`).

The implementation is stronger than this abstract model in details such as idempotency receipts, role ordering, task closure, evidence waivers, stage versions, DB constraints, and the real `(UUID, i64)` identifiers. Those were not exhaustively modeled here.

### 3.2 Pinned upstream revisions

Shallow clones were placed under `/tmp/olorin-research/agent-4/upstream/`. SHAs and license declarations below are for the exact checked-out revisions, not floating `main` URLs. The run date was 2026-12-07.

| Project | Canonical repository and pinned SHA | Revision date | Language / version | License |
|---|---|---|---|---|
| Spock | [leostera/spock](https://github.com/leostera/spock/tree/7bf3ebba10c308f6b7cf279ad86009679bf40648), `7bf3ebba10c308f6b7cf279ad86009679bf40648` | 2026-12-07 | Rust; CLI `0.13.0` | MIT |
| Quint | [quint-co/quint](https://github.com/quint-co/quint/tree/18a709556058137f54f94033e0580757aa9138a8), `18a709556058137f54f94033e0580757aa9138a8` | 2026-12-05 | TypeScript / Node; npm `0.35.0` | Apache-2.0 |
| Bend 2, current | [bendlang/bend](https://github.com/bendlang/bend/tree/7ac3ae514b9b3f7caf9ba579e3a3fab012072554), `7ac3ae514b9b3f7caf9ba579e3a3fab012072554` | 2026-12-04 | Bend language; TypeScript/Bun implementation and Lean 4 kernel | Apache-2.0 |
| Quint Connect | [quint-co/quint-connect](https://github.com/quint-co/quint-connect/tree/3b9eab8d817cbcd6de64ca1b05a20f18b96797ef), `3b9eab8d817cbcd6de64ca1b05a20f18b96797ef` | 2026-11-25 | Rust crate `0.1.2` | Apache-2.0 |

License/version facts: Spock workspace manifest `Cargo.toml:4-11`; Quint `quint/package.json:1-15`; Quint Connect workspace `Cargo.toml:1-15`; Bend `bend2/main.ts:33-45` and repository `LICENSE`.

Repository activity dates and licenses for other candidates are summarized in §4. GitHub `pushed_at` is only a maintenance signal; it is not a release or quality guarantee.

### 3.3 Spock: actual implementation and limits

Spock is a Rust project (`Cargo.toml`, workspace members); it is not an SMT-only checker and it is not itself an implementation verifier for arbitrary Rust code.

Its ordinary `spock check` is a reachable-state engine. The source describes TLC-style level/frontier exploration (`crates/spock_engine/src/search.rs:8-15, 388-403`) and exposes a `max_distinct` state budget (`:870-880,1013-1023`). A budget stop marks the report incomplete (`:1355-1356,1411`).

`spock_smt` separates bounded symbolic checking up to a configured depth from automatic inductive-invariant proof obligations (`crates/spock_smt/src/lib.rs:1-8`). The proof path invokes external Z3 by default or cvc5 (`crates/spock/src/prove.rs:16-48`; `crates/spock_smt/src/solver.rs:17-35,271-333`). It reports unknown/timeout separately rather than treating it as a pass (`crates/spock/src/prove.rs:134-141`).

The solver obligations prove properties of the Spock model and its translation, not properties of a production Rust/Python/Go/TypeScript binary. The Lean formalization in `formal/TypedTLA/` formalizes language semantics; it does not by itself prove the model-checker implementation correct (upstream README:43-54).

`spock trace` checks supplied JSONL observations against model behavior. It has a default maximum of 1,000,000 candidate states and optional action/field coverage gates (`crates/spock/src/trace.rs:11-40,162-220`). This is trace conformance, not proof that unobserved production paths conform.

Upstream claims exact state exploration, induction “for every size,” GPU support, and TLC parity for 180 models in `README.md:43-54`. These are upstream claims; this research did not reproduce the full parity suite or GPU backend.

Observed smoke test: `spock check --json --no-cache --model wrap_safe examples/sequence_window.spock` exited 0 with 3 distinct/generated states and no violation. `--model clamped_sequence` exited 13 with a 3-state trace violating `State::sequence_advances` after the sequence reaches 255 twice.

The `clamped_sequence` result is a useful model counterexample, not evidence of an Olorin defect. It demonstrates the actual reachable-state engine and shortest reported trace on a tiny finite model.

`spock prove --json --model conserved examples/stock_ledger.spock --timeout 2` exited 150: `z3` was absent from `PATH`. A separate `sequence_window` proof attempt exited 150 because the SMT path does not support fixed-width integers. No inductive proof was obtained in this environment; cvc5 was absent too.

Current maturity assessment: active and feature-rich, but a relatively new 0.13.0 tool with a draft book and a nontrivial external-solver requirement. Its source distinguishes incomplete budgets and unknown results, which is good; production adoption still needs pinned builds, toolchain/solver policy, and review of model semantics and trace instrumentation.

### 3.4 Quint, Apalache, TLC, Veil, and Quint Connect

Quint is a TypeScript specification tool (`quint/package.json:1-15`). The CLI has separate `run`, `verify`, and compilation commands (`quint/src/cli.ts:547-555`).

`quint run` simulates a bounded number of traces and steps; the simulator records seed, sample count, trace length, and whether a simulated invariant was violated (`quint/src/simulation.ts:18-64`). A simulation pass is not exhaustive.

`quint verify` supports `apalache`, `tlc`, and current-main `veil` backends (`quint/src/cli.ts:362-448`). Quint pins Apalache `0.62.4` by default and fetches/starts its external distribution (`quint/src/apalache.ts:107,391-414`). Apalache is a symbolic model checker; query bounds and unsupported constructs must be reported, not hidden behind “verified.”

The TLC backend compiles the model to TLA+ via Apalache and invokes TLC (`quint/src/verify.ts:50-124`; `quint/src/tlc.ts:8-18,115-182`). TLC can exhaust a finite reachable state space for the supplied constants/configuration; that is still a model result, not a source-code proof.

Current-main Quint also exposes Veil. Its source says the compiled checker explores every reachable model state like TLC, while symbolic checking is bounded by `--max-steps`; induction uses Veil SMT, and `--proofs` can check Lean files (`quint/src/verifyVeil.ts:117-160,447-470,527-548,736-752`; CLI `quint/src/cli.ts:362-448`). CLI documentation says proof results count only on Lean standard axioms unless `--trust-smt` is explicitly enabled.

These are claims about the Quint/Veil formal model pipeline. No Veil, Apalache, TLC, or Lean proof run was performed here. A proof/model check still requires a correct Quint model and a justified relation to Olorin's concrete behavior.

Observed simulation command: `quint run --max-samples=3 --max-steps=5 --seed=20261207 examples/language-features/counters.qnt` under npm Quint 0.35.0. It fetched Rust evaluator 0.8.0, simulated three six-state traces in 1.114 s, and printed “No violation found.” That is exactly three samples, not a model check. It was a tooling smoke test, not the Olorin state-machine experiment.

Quint Connect is a separate Rust MBT crate. Its `run_test` generates traces, replays them through a handwritten `Driver`, and compares driver state with the spec state (`connect/src/runner/mod.rs:19-90`). Its trace generator invokes `quint run` with a seed (`connect/src/trace/generator/run.rs:7-42`). This is useful implementation-linked testing; it does not prove the Rust implementation or execute every possible trace. The driver is an additional trusted adapter.

Current maturity assessment: Quint has a broad CLI and active backends; adoption cost is moderate for model-only work, higher with TLC/Apalache/Veil environments. Quint Connect is a focused, recently active Rust MBT crate (`0.1.2`), not a general adapter for Olorin or a proof engine for non-Rust implementations.

### 3.5 Bend 2: proof-oriented language, not a verifier for existing code

This audit is the current `bendlang/bend` repository, not `HigherOrderCO/Bend1`. Bend's own README says Bend 2 is a new language and Bend 1 programs/HVM do not carry over (`README.md:221-230`).

The language has dependent/affine typing and laws/proofs. The CLI in `bend2/main.ts:33-45,83-95` distinguishes `--check-only` from `--verdict`. `--check-only` runs the TypeScript checker; source says the checker itself has no proof and may have bugs (`README.md:247-251`).

`--verdict` translates the checked book into BendTT and checks it with a Lean 4.34.0 kernel (`bend2/safe.ts:3-8,161,1631-1663`). The Lean source states a consistency/soundness theorem (`bend2/bendtt.lean:1705-1712`) and contains `theorem consistent` at `:3852`. A source search found no `sorry`, `admit`, or `axiom` token, but this run did not compile the Lean file.

Crucial limitation explicitly admitted upstream: the parser and translation into the kernel are not proven (`README.md:249-251`). Therefore even a successful kernel verdict covers the translated terms, not a proven parser/compiler refinement to external program behavior.

Observed test: on `demos/proof_numerics/PROOF.bend`, `--check-only` printed `ALL PROOFS CHECK` and the explicit hint “Use --verdict for mathematical validity.” `--verdict` exited 1 because Lean 4.34.0 was unavailable. No Bend kernel verdict was obtained.

Bend 2 does not verify existing Python, Go, Rust, or TypeScript source in place. The project and its correctness properties must be written in Bend, or an additional refinement argument/tool must relate the Bend model to the deployed implementation. Bend's README also describes a new language, no proof search, and implementation/parser translation limits (`README.md:224-251`).

Verdict: useful research on proof-oriented language design; not an Olorin integration candidate for source verification. Rewriting Olorin in Bend would be a separate product/implementation, not an incremental verifier adapter.

## 4. Tool comparison and current maintenance snapshot

Guarantee class below describes what a successful tool result can mean for its own inputs. It does not claim the production linkage that each row would need.

| Tool/family | Main target and implementation linkage | Result semantics / hard boundary | Cost and maturity |
|---|---|---|---|
| Spock | Rust-written spec language; trace adapter for any JSONL-producing system | Explicit reachable-state MC; separate bounded SMT and inductive proof; trace pass is trace-only | Active new tool; moderate-high learning/solver cost; MIT |
| Quint + TLC | Quint spec to TLA+/TLC; not direct application code | Exhaustive finite-model checking when TLC completes over finite config | Active, broad ecosystem; moderate model cost; Apache-2.0 |
| Quint + Apalache | Quint spec; external SMT symbolic engine | Bounded/symbolic model result; bounds, solver unknown, and temporal support matter | Active, Java/runtime dependency; moderate-high operations cost |
| Quint + Veil | Quint spec; current main backend, not source-language verification | Source reports reachable-state checks, induction, bounded SMT, optional Lean proof interface | Current/main feature; not run here; verify backend/version trust before relying |
| Quint Connect | Rust implementation plus Quint model and handwritten driver | Generated trace conformance / MBT, not proof | Active repo, crate 0.1.2; useful Rust-only pilot; Apache-2.0 |
| Current Bend 2 | Bend-only program; TypeScript checker plus Lean BendTT kernel verdict | Kernel checks translated Bend terms; parser/translation are unproved | New language, high rewrite cost; Apache-2.0 |
| Kani | Rust source harnesses; CBMC-based | Bounded symbolic execution/model checking; loop unwind and harness scope bound what is covered | Active; strong Rust linkage, but bounds/unsupported Rust matter; Apache-2.0 |
| Verus | Supported Rust subset plus specifications | SMT-assisted verification conditions for stated contracts/invariants | Active; high annotation/rewrite subset cost; MIT |
| Prusti | Supported Rust subset with contracts; Viper backend | Method contracts and loop invariants under supported semantics | Active; toolchain/backend friction; metadata has no asserted SPDX license |
| Creusot | Rust annotations translated to Why3 | Verification conditions and proof obligations; subset and solver/Why3 trust matter | Active; higher setup/annotation cost; LGPL-2.1 metadata |
| Dafny | Dafny verification language and compiler | Verifies Dafny code/contracts; does not verify arbitrary existing language source | Active; requires reimplementation/spec in Dafny; license metadata not asserted |
| F* | F* effect/refinement language; extraction | Proofs about F* programs; extracted-code and foreign boundary need assurance | Active; high language/extraction cost; Apache-2.0 |
| Lean | Theorem prover and kernel | Proves theorems about formal definitions; no automatic link to Olorin code | Active; powerful but high formalization cost; Apache-2.0 |
| Alloy Analyzer | Relational model language / SAT analyzer | Bounded scope analysis; useful for structural policies, not unbounded proof by default | Active; model-only and bounded; inspect repository LICENSE before bundling |
| Hypothesis | Python property/state-machine tests | Finite generated executions with shrinking; no proof | Mature Python library; low-medium cost; repository license metadata requires inspection |
| proptest | Rust strategies and generated test inputs | Finite generated tests; write model/commands and shrinking strategy | Mature Rust library; moderate integration; Apache-2.0 |
| TLA+ / TLC | TLA+ mathematical spec and explicit checker | Complete finite-state exploration for finite model/config when it terminates | Mature ecosystem; model skills and state explosion are principal costs |

Kani, Verus, Prusti, Creusot, Dafny, F*, Lean, Hypothesis, proptest, Alloy, and Apalache repository metadata was queried on 2026-12-07. GitHub reported `archived=false`; last-push dates were Kani/Verus/Creusot/Dafny/Hypothesis/ Lean/Apalache 2026-12-07, F* 2026-12-06, Prusti 2026-12-03, proptest 2026-10-10, Alloy 2026-06-11. These are activity metadata, not audited release cadence or a claim that every tool builds on this machine.

GitHub reported SPDX `NOASSERTION` for Prusti, Dafny, Hypothesis, and Alloy in that metadata response. This is not a legal conclusion; inspect each current LICENSE and dependency license before distribution or vendoring.

Security/dependencies: Quint's downloaded Apalache/TLC/Veil components, Spock's solver, and Lean/SMT toolchains are supply-chain inputs; pin versions and digests, sandbox execution, and expose no secrets or write privileges. A sound kernel does not make an untrusted model, adapter, compiler, or host safe.

Implementation verifier applicability: Kani/Verus/Prusti/Creusot are the closest source-linked options for Olorin because it is Rust. They still require annotations/harnesses, subset-compatible code, and maintenance when code or spec changes. Kani is bounded by explicit unwind/harness choices; Verus, Prusti, and Creusot impose progressively significant proof-language/toolchain work. None is a drop-in “prove the whole crate” switch.

Python's practical low-friction option is Hypothesis stateful testing; Go and TypeScript projects can use model-based test harnesses but no verifier in this comparison directly proves arbitrary existing source. For all four languages, external Quint/TLA+/Alloy models are useful only with explicit adapters and honest scope.

Dafny, F*, Lean, and Bend are separate verification-oriented languages. They can be used to build verified components or specs, but translating an existing service requires a refinement argument and ongoing dual-language maintenance.

## 5. Reference experiments

### 5.1 Experiment 1 — Olorin claims, leases, fencing, and acceptance

**Model:** `/tmp/olorin-research/agent-4/exp1-olorin-sm/model.rs` is a standalone Rust explicit-state BFS checker, with no third-party crates. It models three actors (`0=owner`, `1=worker A`, `2=worker B`), claims, generation, lease time, attempt lifecycle/outcome, review, and actions `claim`, `tick`, `renew`, `release`, `recover`, `transfer`, `submit`, `accept`, `reject`.

**Finite bounds:** generations `<=3`; attempts `<=3`; integer time `0..=5`; lease length `2`; depth `<=9`; actors exactly 3. `claim_id` is represented by the generation integer. The bound and abstraction are part of the result.

**Safety checks:** at most one open claim; active attempt/claim consistency; monotonically increasing generations; at most one pending review; accepted only for a submitted succeeded attempt; no active attempt without a claim. A transition property separately rejects a stale `(id,generation)` mutation.

**Liveness:** not checked. No fairness assumptions are encoded.

**Correct-model result:** 17,370 reachable unique abstract states; unique states by shortest depth `[1,4,25,97,376,1132,2493,3813,4587,4842]`; 43,691 accepted transition edges; 593,244 stale-fence refusals. No invariant failed in this finite search. Exploration took 0.085 s, measured with Python's monotonic clock on this run.

**Fault injection — fencing check removed:** exact shortest counterexample:

```text
0: Claim { actor: 0, resume_blocked: false }
1: Transfer { actor: 0, id: 1, generation: 1, to: 1 }
2: Release { actor: 0, id: 1, generation: 1 }
violation: stale_generation_request_was_accepted (depth 3)
```

At step 2 the owner presents generation 1 after transfer created generation 2. With the fence removed, the old token releases the new open claim.

**Fault injection — acceptance prerequisite removed:** exact shortest witness:

```text
0: Claim { actor: 0, resume_blocked: false }
1: Submit { actor: 0, id: 1, generation: 1, outcome: Failed }
2: Accept { actor: 0, attempt: 0 }
violation: failed_or_blocked_accepted (depth 3)
```

A third mutation removing claim exclusivity produced `Claim(owner); Claim(owner)` and `multiple_open_claims` at depth 2.

**BFS-generated valid trace:** `generated-trace.jsonl` contains six actions: claim worker A at generation 1; transfer to worker A at generation 2; submit failed; claim worker B at generation 3; submit succeeded; accept by owner. The replay script queries `task show` after each generated action and compares stage state, current generation/holder, attempt lifecycle, outcome, and review.

**Real CLI/SQLite replay:** the compiled binary is `/tmp/olorin-research/agent-4/target/debug/olor` (Olorin 0.3.0). All replay commands include `--db-path /tmp/olorin-research/agent-4/exp1-db/olorin.sqlite3`; `OLOR_STATE_DIR` is also set but is not relied upon. The scratch DB was freshly created for this replay. No replay mutation targeted the home DB.

The replay made 37 CLI calls: 30 successful and 7 expected refusals. The 7 refusals were stale-generation `renew`, `release`, `submit` (`exit 4, claim_fenced`); accept-after-failed (`exit 5, attempt_not_pending_review`); renew-after-expiry (`exit 5, claim_stale`); accept-after-blocked (`exit 5, attempt_not_pending_review`); and claim-without-resume (`exit 5, stage_externally_blocked`).

Six read snapshots after the generated trace matched the expected derived states: claimed generation 1; claimed generation 2 after transfer; eligible after failed; claimed generation 3; submitted/pending review after success; accepted after review. The final stages in both CLI scenarios were accepted.

The second CLI scenario used a 1 ms lease and slept 30 ms before renew. It then recovered the stale claim, released a new claim, rejected a successful submission, submitted blocked, verified acceptance refusal and blocked-claim refusal, explicitly resumed, submitted succeeded, and accepted. This branch was hand-driven, not emitted as a second BFS-generated trace.

**Reproduction:**

```bash
cd /tmp/olorin-research/agent-4/exp1-olorin-sm
rustc --edition=2021 model.rs -O -o model
./model generated-trace.jsonl

cd /home/cadu/Projects/olorin
CARGO_TARGET_DIR=/tmp/olorin-research/agent-4/target cargo build --locked --bin olor
# Build exited 0; `olor --version` printed `olor 0.3.0`.

rm -rf /tmp/olorin-research/agent-4/exp1-db
uv run --python 3.14 python /tmp/olorin-research/agent-4/exp1-olorin-sm/replay.py
```

**Model omissions:** task and stage DAGs/dependencies, assignments, actor session/harness authorization details, role check ordering except owner/holder, idempotency receipts/replays, evidence and waivers, deferrals, task closure, concurrent SQLite transactions, real UUIDs, integer overflow, and cross-stage constraints are not represented.

The abstract model does not cover SQLite WAL/fsync behavior, OS clock skew, multi-process lock contention, filesystem/database corruption, crash recovery, filesystem durability, or adapter bugs. The 37 (snapshot-instrumented run) selected CLI calls do not replay all 43,691 accepted model edges; they are targeted evidence only.

**Run measurements:** Rust model execution 0.085 s; instrumented CLI replay 0.335 s, measured with Python's monotonic clock. `cargo build --locked --bin olor --quiet` exited 0 in 0.037 s from the existing build cache (not a clean-build benchmark).

### 5.2 Experiment 2 — retry and message deduplication

**Fixture:** `/tmp/olorin-research/agent-4/exp2-retry-dedup/implementation.py` is a small Python 3.14 SQLite outbox and simulated CRM effect store. Enqueue is idempotent on event key; external effect insertion is idempotent only while the receiver's unique event-key constraint is enabled. Two workers can prepare the same unacked message before either acknowledges it.

The implementation models a useful but narrow failure window: the remote effect commits, the worker crashes before outbox acknowledgment, and a redelivery sends the same idempotency key again. No real network/CRM service is involved.

`model_test.py` performs bounded BFS over two event keys, two workers, actions `enqueue`, `prepare`, `send`, `ack`, and `crash`, with depth `<=8`. At each abstract state and generated successor it replays the trace against the Python SQLite implementation and compares normalized outbox, acknowledgment, effect, and prepared-token state.

Correct implementation result: 231 unique abstract states, 864 generated transitions, all explored prefixes conform at the stated depth. Runtime was 0.247 s under `uv run --python 3.14`, measured with Python's monotonic clock.

**Fault injection:** removing the receiver's unique idempotency constraint (`RetrySystem(dedupe_crm=False)`) yields this first divergence at depth 5:

```text
0: enqueue(evt-A)
1: prepare(worker=0, evt-A)
2: prepare(worker=1, evt-A)
3: send(worker=0, evt-A)
4: send(worker=1, evt-A)
expected effects: evt-A count 1
actual effects:   evt-A count 2
```

The explicit crash/redelivery witness also shows one effect with dedupe enabled and two without: enqueue, prepare worker 0, send, crash worker 0, prepare worker 1, resend. These are sequentially enumerated interleavings, not real OS-thread race tests.

The ordinary unit file is 21 LOC and has three deterministic tests. All three passed against the duplicate-send mutant (`unit_mutant.py`, 3/3); none includes the crash-after-send-before-ack or two-worker-prepare/send sequence.

The model-based harness is 108 LOC, versus 21 LOC of ordinary tests (about 5.1x); the production fixture itself is 61 LOC. A focused hand-written regression test for “remote send succeeds, ack is lost, retry sends same key” could likely find this particular defect with much less code. The model's value here is systematic sequence/interleaving exploration and a reusable state oracle, not a universal effort win.

No Hypothesis, pytest, or proptest package was used; this is a stdlib-only exhaustive finite state harness. This keeps the experiment reproducible and makes the bound visible, but it does not assess shrinking quality or a mature PBT library.

**Reproduction:**

```bash
cd /tmp/olorin-research/agent-4/exp2-retry-dedup
uv run --python 3.14 python model_test.py
uv run --python 3.14 python -m unittest -v test_retry_unit.py
uv run --python 3.14 python unit_mutant.py
```

Observed: model harness exit 0, 231 states / 864 transitions; unit suite exit 0, 3 tests; mutant suite exit 0 with 3/3 tests still passing. Measured model run 0.247 s; unit suite 0.050 s; mutant unit suite 0.044 s.

### 5.3 Tool smoke commands and environment

| Component | Version / environment | Observation |
|---|---|---|
| Rust / Cargo | `rustc 1.100.0`; `cargo 1.100.0` | Olorin binary build exit 0; Rust reference model compiled and ran. |
| Olorin | `0.3.0`; schema 6 | Compiled CLI replay in scratch SQLite DB. |
| Spock | CLI `0.13.0`; Rust build | Explicit model checks ran; induction not run because Z3/cvc5 absent or fixed-width SMT unsupported. |
| Quint | npm `0.35.0`; Node `24.3.0`; npm `11.6.2` | Three-trace simulation ran; no Apalache/TLC/Veil check in this experiment. |
| Quint evaluator | Rust evaluator `0.8.0` | Downloaded by Quint CLI into isolated scratch HOME. |
| Bend | CLI `2.0.40`; Bun `1.4.5` | `--check-only` ran; Lean kernel verdict unavailable. |
| Python | `3.14.10`; uv `0.13.13` | Standard-library MBT and unit suite ran. |
| Solvers | Z3, cvc5, Lean absent from `PATH` | Limits formal proof experiments; no solver/kernel proof claimed. |

Commands that established the tool smoke facts:

```bash
# Spock finite model pass and counterexample
cd /tmp/olorin-research/agent-4/upstream/spock
/tmp/olorin-research/agent-4/spock-target/debug/spock --version
/tmp/olorin-research/agent-4/spock-target/debug/spock check --json --no-cache \
  --model wrap_safe examples/sequence_window.spock
/tmp/olorin-research/agent-4/spock-target/debug/spock check --json --no-cache \
  --model clamped_sequence examples/sequence_window.spock
/tmp/olorin-research/agent-4/spock-target/debug/spock prove --json \
  --model conserved examples/stock_ledger.spock --timeout 2

# Quint simulation only (three random/simulation samples, not verification)
HOME=/tmp/olorin-research/agent-4/quint-home \
 npm_config_cache=/tmp/olorin-research/agent-4/npm-cache \
 npx --yes --package @informalsystems/quint@0.35.0 quint run \
 --max-samples=3 --max-steps=5 --seed=20261207 \
 /tmp/olorin-research/agent-4/upstream/quint/examples/language-features/counters.qnt

# Bend current-main checker vs unavailable kernel verdict
cd /tmp/olorin-research/agent-4/upstream/bend
HOME=/tmp/olorin-research/agent-4/bend-home bun bend2/main.ts version
HOME=/tmp/olorin-research/agent-4/bend-home bun bend2/main.ts \
 demos/proof_numerics/PROOF.bend --check-only
HOME=/tmp/olorin-research/agent-4/bend-home bun bend2/main.ts \
 demos/proof_numerics/PROOF.bend --verdict
```

## 6. Integration boundary with Olorin

### 6.1 Evidence metadata for Agent 3's verifier contract

Formal-method results should use Agent 3's generic verifier/evidence envelope, not add a parallel “verified” boolean. Preserve at least these fields:

```text
method_class: explicit_state | symbolic_bounded | inductive_proof |
             theorem_proof | trace_conformance | pbt | mbt
status: proved | exhaustive_model_pass | bounded_pass | trace_match |
        violation | counterexample | unknown | timeout | error |
        unsupported | skipped | waived
subject: implementation/source fingerprint, spec URI + digest, model name,
         adapter/driver digest, relevant configuration digest
checker: name, version, source revision, backend, solver/kernel and versions
scope: constants, actors, state/time/generation limits, max depth/state count,
       state constraints, fairness clauses, exploration complete/incomplete
assumptions: normalized assumptions and digest; vacuity/satisfiability result
result: obligations attempted/proved/failed/unknown, explored states/edges,
        trace length, exit code, elapsed time
artifacts: counterexample, proof/log, generated traces, replay results, hashes
provenance: invocation identity, environment, timestamp, local vs imported result
```

Use typed `status` values; a bounded pass must not serialize as `proved`. “Exhaustive model pass” needs `complete=true`, finite-domain description, and no exhausted state/time budget. “Inductive proof” needs its exact theorem and assumptions. A trace match must retain the trace and adapter version.

A formal artifact is stale when the spec, source, model-to-code adapter, tool, solver/kernel, relevant configuration, dependencies, or declared scope changes. Include dirty/untracked inputs where applicable; Git HEAD alone is insufficient. This should compose with Agent 3's freshness and provenance rules, not duplicate them.

An imported report is an assertion unless Olorin observed its execution and validated artifact integrity. A local command pass is not cryptographic proof against a malicious command or host.

### 6.2 Keep three boundaries distinct

1.  **Formal semantics:** what model/proof result means under a declared logic, scope, assumptions, and trusted checker.
2.  **Implementation linkage:** whether the model corresponds to this exact code, build, adapter, and execution environment.
3.  **Verifier execution:** whether the configured command ran and produced a normalized result under Olorin's execution contract.

A generic verifier can execute `spock check`, `quint verify`, `cargo kani`, or a custom MBT harness; success is not self-describing. The evidence envelope must retain method class and bounds so a downstream policy cannot confuse “command returned 0” with “production code proven correct.”

The useful Olorin artifact is a versioned reference model plus generated traces, not a new run-time policy language. Keep models in development/test workflows; acceptance policy may require a specific current result only when a project explicitly opts in.

No schema or runtime change is proposed by this research. Existing evidence, attempt, and acceptance semantics remain authoritative; a model result should not automatically accept a stage without an explicit policy decision. Backward compatibility: keep formal evidence opt-in, preserve existing CLI/evidence contracts, version any metadata before gating on it, and keep absent artifacts nonblocking unless project policy opts in.

### 6.3 Failure modes to make visible

-  State explosion or explicit-state budget exhaustion.
-  Bounded search depth that misses a later counterexample.
-  Solver timeout/`unknown`, proof failure, or unsupported construct.
-  Unsatisfiable assumptions or vacuous proof.
-  Incorrect abstraction, action omitted, or transition guard too strong.
-  Adapter maps a real result to the wrong abstract state.
-  Stale source/spec/tool fingerprint or dirty file omitted from scope.
-  Trace contains partial observations that match several behaviors.
-  Model is correct but production code does not refine it.
-  A proof relies on untrusted SMT, axioms, `unsafe`, FFI, or compiler translation.
-  Time/lease abstraction hides wall-clock skew or SQLite serialization behavior.

These cases must be `unknown`, `incomplete`, `unsupported`, `error`, or explicit waiver—not `passed`.

### 6.4 Candidate cost and scope

Candidate 1: optional adapter for one model checker or proof command is roughly 3-7 engineering days after Agent 3's contract; robust freshness/provenance and multiple backends may take 2-4 weeks. These are planning estimates.

Candidate 2: first reference model/replay was a small focused experiment. Keeping it synchronized is ongoing test maintenance: every state-machine semantic change must update the model and the replay oracle. Require review by someone other than the model author for changed invariants.

Candidate 3: Quint Connect or a custom CLI driver could be piloted in roughly 3-7 days for one Rust workflow. Each implementation still needs a handwritten mapping and observable-state extractor. Python can use Hypothesis stateful machines; Go/TypeScript need a local harness or another MBT library.

Candidate 4: defer a native DAG/policy checker. First write the candidate policy as a Quint/Alloy/Spock model and demonstrate a bug class external tools cannot handle. A native checker adds semantics, compatibility, diagnostics, and tests.

Candidate 5: reject a native general-purpose spec language, solver, or proof kernel. Revisit only after multiple real projects show a common, small semantic surface that existing tools cannot express economically.

## 7. Open questions, decision gates, and minimal next experiment

Before implementing Candidate 1, Agent 3 should specify how verifier outputs carry scope, assumptions, stale-input fingerprints, artifacts, and explicit unknown/unsupported results. A stable “pass” enum without proof class is not sufficient.

Before making Candidate 2 a CI gate, independently review the abstraction and show that every real claim/review transition maps to the model. Add one mutation test per invariant and keep replay coverage separate from model-state coverage.

Before adopting Quint Connect, establish its reproducible toolchain and driver behavior against the local Olorin CLI or a Rust storage API; compare generated trace coverage with ordinary focused regression tests.

Before considering Candidate 4, identify a concrete Olorin policy/DAG ambiguity that users encounter and show external finite-state tools cannot validate it with acceptable effort.

Before considering Candidate 5, demonstrate a recurring cross-language feature that is used by real Python, Go, Rust, and TypeScript projects and cannot be represented through existing contracts, tests, or formal models.

**Minimal next experiment:** port the bounded claim model into Quint; run a finite `quint verify --backend tlc` or Veil check with explicit constants; use Quint Connect or a small driver to replay a generated trace against Olorin's CLI; then compare counterexample quality and setup/maintenance effort with the Rust BFS experiment. Keep the same assumptions and bounds and require the model and CLI snapshots to agree at every selected transition.

Acceptance gate for that experiment: report the exact backend/version, whether search was exhaustive or bounded, state/transition counts, full failure trace, run time, spec/adapter fingerprints, and independently reviewed abstraction notes. A pass remains a model result plus sampled conformance—not proof of the production implementation.

## References

-  Olorin RFC: `olorin-expansion-spec.md`, especially §§1-3, 7, 10-13.
-  Olorin state machine: `docs/state-machine.md`; `src/storage/claim.rs`, `src/storage/execution.rs`, `src/storage/review.rs`, `src/storage/schema.rs`.
-  Spock pinned source: https://github.com/leostera/spock/tree/7bf3ebba10c308f6b7cf279ad86009679bf40648
-  Quint pinned source: https://github.com/quint-co/quint/tree/18a709556058137f54f94033e0580757aa9138a8
-  Quint Connect pinned source: https://github.com/quint-co/quint-connect/tree/3b9eab8d817cbcd6de64ca1b05a20f18b96797ef
-  Bend 2 pinned source: https://github.com/bendlang/bend/tree/7ac3ae514b9b3f7caf9ba579e3a3fab012072554
-  Kani: https://github.com/model-checking/kani · https://model-checking.github.io/kani/
-  Verus: https://github.com/verus-lang/verus · https://verus-lang.github.io/verus/
-  Prusti: https://github.com/viperproject/prusti-dev
-  Creusot: https://github.com/creusot-rs/creusot
-  Dafny: https://github.com/dafny-lang/dafny · F*: https://github.com/FStarLang/FStar · Lean: https://github.com/leanprover/lean4
-  Alloy: https://github.com/AlloyTools/org.alloytools.alloy
-  Hypothesis: https://github.com/HypothesisWorks/hypothesis · proptest: https://github.com/proptest-rs/proptest
-  Apalache: https://github.com/apalache-mc/apalache · TLA+/TLC: https://lamport.azurewebsites.net/tla/tla.html
