# 01 — Semantic guardrails, policy engine & Semguard audit

**Scope.** Source-level review of Semguard `main` at pinned SHA `42a390dce0dbe679f4da6d1f84fede65b5d11258`, experiments against the shared seven-case
Rust/Python/Go/TypeScript fixtures and Olorin source, and strategy recommendation for RFC §4. No Olorin production source, database, or schema was changed.
Experiments and build outputs live under `/tmp/olorin-research/agent-1/`.

## 1. Executive conclusion and recommendation

**Recommend Option 5 now: defer native semantic analysis; concentrate on Olorin's acceptance policy and verification orchestration.** Keep Semguard
available as an operator-selected external verifier, but do not ship an adapter until the generic verifier boundary is designed. This is a sequencing
decision, not a rejection of Semguard or a claim that code guardrails have no value.

Semguard is materially more than a syntax grep: it has a Rust workspace/module resolver, Python scope/import/re-export resolution, TypeScript import
resolution and symbol extraction, graph relations, SCCs, and a real Datalog rule engine. The tested static-import fact result is strong: **32/32
hand-labelled direct `use` edges (100% fixture precision and recall)** across the four languages. The warning is equally concrete: the required
dynamic/unresolved cases yielded **0/4 unknown markers**. Go's imports appear as resolved `ref` edges but were absent from the shared `dep`/SCC relations
in the cross-package fixtures, so the same transitive/cycle query works in only 3/4 languages. A clean check is not proof that every relevant construct was
understood.

The seven-case semantic feature coverage is **18/24 positive fact requirements (75%)**: direct imports (4/4), forbidden-edge presence (4/4), transitive
path (3/4), alias/re-export (4/4), cycle (3/4), and explicit unknown classification (0/4). This is a fixture-case recall score, not a production accuracy
estimate. The latter is not estimable from these small fixtures; the denominator contains only deliberately labelled positive facts, and policy
interpretation is not fact extraction. For example, a `domain -> infra` edge is observable, but only a rule knows whether it is forbidden.

A custom Rust Datalog rule proved the narrow path: a four-line recursive query found the planted `c3/a -> c3/c` path and `semguard check` returned exit 1.
A separate one-rule direct-import check also produced a located finding. This proves rule execution, not cross-language policy parity. The rule tested
against all reachable paths also found five valid paths, including cycle-derived ones; filtering and source attribution remain rule-author
responsibilities.

On this machine, fixture `facts` scans were 9.7–46.0 ms cold and 7.2–7.9 ms on a warm cache, peaking at 17.2–23.4 MiB. Olorin's 36,577-reference query took
4.88 s and peaked at 247.3 MiB; full `facts` scans were about 5.10 s cold and 1.59 s warm. Treat these as single-run measurements, not a benchmark claim.

Do not mix this subsystem into stage acceptance. Olorin's core must decide whether an attempt/stage may advance from current, scoped verification evidence,
review, waivers, and policy. A code analyzer supplies findings/evidence; it does not own workflow transitions. Preserve current behavior for projects with
no configured verifiers. No project policy should be able to disable existing hard safety invariants accidentally.

**Decision gate:** revisit Option 1 (optional Semguard CLI verifier) after RFC §6's versioned verifier contract and freshness/trust semantics are accepted.
Revisit Option 3 only if Agent 2 demonstrates a useful, correct, incrementally maintained Olorin graph. Do not choose Option 2 or 4 from a language-count
claim.

## 2. Current facts, pinned source and architecture

### 2.1 Pinned repository and build identity

- Source: <https://github.com/leostera/semguard/tree/42a390dce0dbe679f4da6d1f84fede65b5d11258>
- Commit: `42a390dce0dbe679f4da6d1f84fede65b5d11258` (`main`, 2026-12-07T15:23:23Z; shallow clone; no tag at `HEAD`). Clone command: `git clone --depth 1
  https://github.com/leostera/semguard.git /tmp/olorin-research/agent-1/semguard`.
- Version/edition/license: Semguard 0.8.0, Rust 2024, MIT (`Cargo.toml:5-10`; `LICENSE:1-8`). Datafox 0.9.0 is a separate crates.io dependency and is MIT
  (`Cargo.toml:28`; `~/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/datafox-0.9.0/Cargo.toml:12-16,44`).
- Olorin is Rust 2024, `rust-version = 1.100`, AGPL-3.0-or-later, with a small runtime dependency set (`/home/cadu/Projects/olorin/Cargo.toml:5-27`). MIT
  is permissive and does not block use in an AGPL project; this is a technical compatibility observation, not legal advice.
- Toolchain: `rustc 1.100.0`, Cargo 1.100.0, Go 1.27.4, Node 24.3.0, Python 3.14.10, uv 0.13.13. All four fixture frontends and Olorin ran locally.
- Semguard test suites passed: `cargo test -p semguard` — 109 passed, 1 ignored; `cargo test -p semguard-check --lib` — 42 passed; `cargo test -p
  semguard-lang-rust -p semguard-lang-python -p semguard-lang-ts -p semguard-langs --lib` — 46 passed. Total across these explicit runs: 197 passed, 1
  ignored. Commands used `rtk` and target directory `/tmp/olorin-research/agent-1/target`.
- Debug `target/debug/semguard` was 600 MiB. This includes debug information and is **not** a release-size estimate. Release size and clean-build duration
  were not measured. The package graph includes Rust parser/grammar crates, OXC, Ruff's parser, Datafox, Rayon, serde/TOML, server/MCP and QuickJS
  dependencies; `cargo tree -p semguard --depth 1` lists `datafox`, `semguard-check`, `semguard-cache`, `semguard-graph`, `semguard-lang-ts`,
  `semguard-server`, `rmcp`, `rquickjs`, `tokio`, and others.

### 2.2 What the source actually implements

- The top-level Rust frontend says it parses files with `syn`, resolves paths through the Rust module system, and explicitly labels resolution syntactic:
  macro expansion and `cfg` are approximated (`crates/semguard-lang-rust/src/lib.rs:1-9`). It extracts `use` trees, aliases/globs and spans
  (`crates/semguard-lang-rust/src/extract.rs:309-357`), then resolves module paths. It exposes `rust:reexport`, `rust:unresolved`, and `rust:parse_error`
  (`crates/semguard-lang-rust/src/lib.rs:157-217`). It is not rustc type checking. Rust-analyzer-derived method/type facts are optional and activated when
  rules need them (`crates/semguard-check/src/project.rs:113-115,585-600`).
- Python uses Ruff's parser and an explicit walker (`crates/semguard-lang-python/src/summarize.rs:26-53`; parser crates are pinned to `0.0.23` in root
  `Cargo.toml:42-46`). Its custom scopes resolve imports, aliases, local names, and re-exports; re-export recursion is deliberately capped at four
  (`crates/semguard-lang-python/src/scopes.rs:1-8,124-179`; `MAX_REEXPORTS` at line 49). This is genuine project-local name resolution, not a Python
  interpreter or type checker.
- TypeScript uses OXC AST/semantic packages plus `oxc_resolver` and package/ tsconfig-aware path resolution (`crates/semguard-lang-ts/Cargo.toml:10-23`,
  `crates/semguard-lang-ts/src/resolve.rs:69-99`). It records static imports and explicit re-exports
  (`crates/semguard-lang-ts/src/extract.rs:277-309,365-483`). Literal dynamic imports are included; dynamic import expressions only become facts when the
  source is a string literal (`crates/semguard-lang-ts/src/extract.rs:311-358`). It does not evaluate `import(name)`.
- Go is a Tree-sitter frontend. A Go-specific query captures the import path and optional package alias
  (`crates/semguard-langs/queries/go/imports.scm:1-5`); the frontend describes package-directory units and names looked up in imported packages
  (`crates/semguard-langs/src/go.rs:1-8,22-54`). This is syntax/query extraction with package/name matching, not `go/types` or a build-tag-aware compiler
  analysis.
- The grammar registry contains **45** feature-gated Tree-sitter frontends (`crates/semguard-check/src/grammars.rs:11-58`), including Go; Rust, TypeScript,
  Python, Swift, and C# also have dedicated frontends. The generic grammar path is not an empty stub: it parses, tags syntax, and captures
  language-specific imports. It should not be counted as 45 equivalent semantic resolvers. Explicit unknown configured language IDs fail with a list of
  supported IDs (`crates/semguard-check/src/grammars.rs:166-178`).
- The parser substrate comes from upstream (`syn`, Ruff, OXC, Tree-sitter grammar crates); Semguard's `.rs` extraction/resolution and `.scm` queries are
  hand-maintained. `semguard-check/build.rs` generates embedded rule-pack catalog code, not language extractors
  (`crates/semguard-langs/queries/go/imports.scm:1-5`; `crates/semguard-check/build.rs:24-43,96-118`).
- Test shape is meaningful but per-language: Rust resolver, Python scope/import, TypeScript fact/re-export/parse-error, and Go fact/import/parse-error
  tests assert expected outputs (`crates/semguard-lang-rust/tests/resolve.rs:1-635`; `crates/semguard-lang-python/tests/python.rs:105-343`;
  `crates/semguard-lang-ts/tests/extract.rs:46-240`; `crates/semguard-langs/tests/go.rs:85-272`). Generic Tree-sitter has per-language reparse tests
  (`crates/semguard-langs/tests/reparse_go.rs:1-15`). This is not one shared unknown/negative conformance suite; our four c6 fixtures returned no unknown
  marker. One rust-analyzer integration test is explicitly ignored because it launches that tool (`crates/semguard/tests/types.rs:328-330`).
- Cross-language fact relations are not a single richly typed AST schema. Core `ref(From,To,Kind,File,Line)` records resolved references and a line;
  `parent`/`within` represent containment; `symbol` and `defined_at` describe entities. `dep(Parent,From,To)` is a lifted direct reference between children
  of a common parent, and `scc`/`scc_member` are cycles in that `dep` graph (`crates/semguard-graph/src/facts.rs:174-193`). It is not transitive closure.
- Language-specific relations retain distinctions: Rust has `rust:reexport`; TypeScript has `ts:import`, `ts:reexport`, `ts:import_kind`, and
  `ts:unresolved`; Go mostly uses core `ref` and syntax facts. No universal `imports(kind)` or `provenance`/`certainty` relation exists.
- Source-location quality varies: `ref` stores file and starting line, while syntax relations may carry node start/end lines and diagnostics can carry a
  richer `SourceSpan`. A `dep`/SCC fact has no source edge span. There is no common fact-level `source_span(file,start_line,end_line)`, provenance enum, or
  certainty enum (`crates/semguard-graph/src/facts.rs:174-193`; `crates/semguard-check/src/span.rs:21-27`).

### 2.3 Query engine, rules and embedding surface

- Semguard does **not** implement its own Datalog evaluator. It depends on `datafox = "0.9"` (`Cargo.toml:28`); Semguard's checker parses, validates,
  stores and evaluates rules using Datafox types and `evaluate_in` (`crates/semguard-check/src/evaluate.rs:6-9,122-128,184-216`; rules are parsed via
  `datafox::parse_program` in `crates/semguard-check/src/rules.rs:110-145`). Datafox is a separately published, MIT-licensed Rust Datalog engine, not
  Datafrog, Ascent, or Crepe. Its README claims runtime parsing, recursion, negation, aggregates, comparisons and embeddability; those broader
  performance/formal claims were not independently audited here.
- Semguard-specific work is substantial: its fact schema and extractors, rule directory/config/baseline handling, relation arity checks, diagnostics,
  suppression, incremental caches, and mapping of answers back to sites. Rule syntax is `.semguard/rules/*.dl`; custom `.semguard/lib/*.dl` relations are
  supported (`crates/semguard-check/src/rules.rs:1-6,78-107`). Unknown relation names and invalid rule programs error instead of silently matching nothing
  (`crates/semguard-check/src/rules.rs:5-6,24-49`).
- There is a public library surface: `semguard-check` exports `Project`, `Analysis`, `Report`, `Inputs`, `CacheMode`, `check`, `evaluate`, and related
  types (`crates/semguard-check/src/lib.rs:22-31`; `crates/semguard-check/src/project.rs:100-124,302-344,906-937`). A library embed is technically
  possible, not impossible. It couples Olorin to Semguard's broad frontend/schema/API and its cache layer; the APIs are published at 0.8.0 but this audit
  did not establish a compatibility guarantee or upstream library-support policy.
- A narrower reusable component is Datafox itself: MIT, Rust 1.88 minimum, runtime parser and embeddable facts store. Olorin could depend on it without
  importing Semguard's parsers. But Datafox only evaluates relations Olorin produces; it supplies no source extractor, resolver, evidence freshness, or
  workflow policy.

### 2.4 Shared fact-vocabulary mapping

| Requested concept | Semguard mapping observed | Gap / qualification |
|---|---|---|
| `File` | File paths in `defined_at`, `ref`, and language facts | Not always a first-class typed entity |
| `Module` | `symbol` kind plus `parent`/`within`; language-specific IDs | IDs and module boundaries vary by frontend |
| `Symbol(kind)` | `symbol(Id,Kind,Name)`, definitions and language facts | Kinds are not one stable cross-language enum |
| `Package/Crate` | Rust `cargo:package`/`rust:crate`; Go package symbols | Package identity is frontend-specific |
| `defines` | `defined_at` plus language declaration facts | No universal relation literally named `defines` |
| `imports(direct)` | Usually `ref(...,"use",File,Line)`; TS also `ts:import` | Go has no common `dep` in tested cross-package case |
| `imports(alias)` | Rust use alias; Python import binding; TS local import name; Go alias capture | Separate schemas/resolution behavior |
| `imports(reexport)` | `rust:reexport`, Python re-export scopes, `ts:reexport`; Go type alias + refs | Not normalized to one edge kind |
| `imports(dynamic)` | TS literal dynamic import may become `ts:import` | Non-literal dynamic imports are omitted, not unknown |
| `calls` | `ref(...,"call",...)` when resolution succeeds | Rust method calls are often name-only; not a sound call graph |
| `references` | Core `ref` | Meaning/kind precision is language-dependent |
| `contains` | `parent` or derived `within` | `within` is computed on demand |
| `depends_on` | `dep` means lifted direct edge; user rule can recurse | Not transitive by default; Go gap in this fixture |
| `source_span` | `ref` has file+start line; syntax/diagnostic spans richer | No universal complete span on every relation |
| `provenance` | Extractor-specific relation families imply some origin | No per-fact `syntax_ast/resolved_symbol/scip/lsp/inferred` value |
| `certainty` | Some unresolved and parse-error relations | No normalized `exact/syntactic/unresolved` confidence field |

### 2.5 Cache and error behavior in source

- `Inputs` records file bytes, path kinds and directory listings; its fingerprint is content-based, not timestamp-only
  (`crates/semguard-cache/src/inputs.rs:1-6, 54-70,147-190`). `Inputs::after` reuses prior directory listings only while their observations remain valid
  (`crates/semguard-cache/src/inputs.rs:158-172`).
- Configuration and rules are loaded before analysis, and parse errors fail `Project::open` (`crates/semguard-check/src/project.rs:302-321`). Cache keys
  include extracted file content and extractor versions; Rust keeps path resolutions and replays only when compatible
  (`crates/semguard-lang-rust/src/lib.rs:39-40,457-505`).
- Semguard has language-specific `parse_error` facts for Rust/TypeScript and Rust unresolved-path facts; TypeScript marks unresolved relative specifiers
  (`crates/semguard-lang-rust/src/lib.rs:210-217`; `crates/semguard-lang-ts/src/extract.rs:258-273`). These are not a global “analysis incomplete” status.
  Go/Python dynamic unknowns are not guaranteed to be represented.
- CLI can use a background server for project checks; `--no-server` forces a foreground check (`crates/semguard/src/main.rs:48-50,159-165`; CLI `check
  --help`). Olorin would need explicit timeout, output/resource limits and a policy for tool failure; Semguard does not thereby provide those to Olorin.

## 3. Evidence classes: observed, upstream claims, inference, untested

### 3.1 Observed directly in source or experiments

- The commit, crate version, MIT license, Cargo dependency versions, code paths, and test counts above came from the cloned repository/lockfile and local
  commands. Pin links in §2 point at the exact SHA, not the moving `main` URL.
- `semguard facts` emitted exactly eight static `ref(...,"use",...)` rows per language across the five static-import cases (cases 1–5): 32/32 expected
  imports. They all match the hand labels, including alias/re-export endpoints.
- `semguard query 'dep(P,A,B), dep(P,B,C)'` included the planted c3 path in Rust, Python and TypeScript; Go returned zero answers. `scc` + `scc_member`
  identified the two c5 members in Rust, Python and TypeScript; Go returned zero.
- In each language's c6 dynamic fixture, no fact explicitly classified the dynamic construct as unknown/unresolved. Rust macro-generated `use` was not
  expanded into the expected dependency; Python recorded a call to `importlib.import_module` but no unknown; Go parsed the build-tagged/reflection source
  without an unknown; TS `import(name)` did not create an import or unresolved fact. This is the principal safety gap.
- In Olorin, `semguard query --format json 'ref(From,To,Kind,File,Line)'` produced 36,577 reference rows. Filtering direct `use` edges by source file found
  zero `src/discovery/** -> rusqlite` or `-> olorin::storage` edges and zero `src/models.rs -> olorin::cli` or `-> olorin::storage` edges. Literal source
  scans also found zero forbidden names. This is a clean current source result, not a negative-mutant test of a Semguard policy.
- A Rust custom reachability rule with 3 executable Datalog lines plus a comment ran through `semguard check`, returned exit 1, and yielded five paths; one
  was the expected `c3/a -> c3/c`, the others were valid cycle-induced paths. A direct `ref` rule produced one c2 violation with file/line; changing its
  rule file changed the cached result and matched a cold check semantically.
- Invalidation experiments compared cached and `--no-cache` outputs after edit, deletion, rename, Cargo dependency change, `semguard.toml` exclusion
  change, and Datalog rule change. All six matched on facts or semantic check payload.
- Fixture `facts` output was byte-identical among uncached, first-cache and warm-cache scans for all four fixture roots, and Olorin's full facts output was
  likewise byte-identical in the captured runs.

### 3.2 Claims made upstream; not treated as independent evidence

- Semguard README describes “50 languages”, 1,421 bundled rules in 54 packs, cross-file/agent guardrails, and language-specific speed comparisons
  (`https://github.com/leostera/semguard/blob/42a390dce0dbe679f4da6d1f84fede65b5d11258/README.md`). The checked source confirms 45 grammar registry entries
  plus dedicated analyzers and a large pack tree, but language count is not semantic parity.
- Datafox README claims correctness/performance comparisons against Soufflé and several Rust Datalog engines, and a verified/proven adaptive representation
  (`https://crates.io/crates/datafox`). Not re-benchmarked or independently checked as part of this audit.
- Published benchmark table values were not reproduced. Our fixture measurements are smaller, use one checkout/toolchain, and do not justify a speed
  ranking.

### 3.3 Inferences supported by evidence

- Semguard is a promising optional code-rule producer, not a sound “no violations” oracle for unsupported dynamic constructs. Because unknown is omitted, a
  policy that treats absence of findings as clean can fail open.
- The `dep` relation is a useful graph projection, but not a universal import graph: its common-parent lifting model omits cross-root relationships in the
  Go fixtures. `lift.rs` explains that edges without shared ancestors are not lifted (`crates/semguard-graph/src/lift.rs:16-39`).
- A shared Olorin contract should retain parser provenance, uncertainty and unsupported counts separately; do not flatten `ref`, `dep`, AST nodes, and
  compiler-resolved symbols into one “exact dependency” claim.
- Datafox is a plausible Olorin engine if/when relational policy rules are needed; adopting Semguard's extraction stack is not required to adopt Datafox.

### 3.4 Not established / left untested

- No real OSS repository matrix, mutation corpus, malformed/hostile source stress, noisy-workspace benchmark, or long-lived daemon/watcher test was run.
- No release build/size, clean compile wall time, CPU/RSS under concurrency, Windows/macOS build, or platform-specific Go build-tag matrix was measured.
- No complete false-positive denominator exists for arbitrary code; the fixture precision score covers only the 32 labelled static imports. The 18/24 score
  is positive-case coverage, not a production precision/recall estimate.
- Olorin invariant detection was queried against the current clean code only; no introduced violating import was compiled into Olorin or used to test a
  rule.
- TypeScript `tsconfig.json`/`package.json` cache mutation and Python package-path edge cases were not separately mutated. The Rust Cargo dependency,
  config and rule-file changes were.
- No adoption-level license review, upstream API stability promise, release cadence/SLA, security audit, or maintainer support commitment was established.

## 4. Alternatives and RFC §4 Options

Effort assumes one experienced Rust engineer, an agreed Olorin verifier contract, existing tests/CI, and no full compiler integration. “Maintenance” means
ongoing parser/dependency and fixture work, not Olorin's existing product support.

| Candidate | Fit, licensing, deps and portability | Security/maintenance and rough effort (prototype → production; ongoing) |
|---|---|---|
| **Option 1 — Semguard CLI adapter only** | MIT Semguard; external binary; highest immediate semantic coverage without linking its parser graph. Local Rust-friendly, but users must install/version it. | Isolate subprocess, `--no-server`, timeout/output caps, pinned tool/version and normalized findings. Dynamic unknown gap remains. 2–5 days → 1–2 weeks after verifier API; low ongoing tool/fixture upkeep. Not the choice today because verifier contract is not settled. |
| **Option 2 — Embed Semguard components** | MIT Semguard/Datafox; public `semguard-check` API exists. Olorin inherits Semguard's frontends, facts, cache and dependencies. Rust-only deployment; feature pruning may help. | Highest coupling to upstream schema/API and parser supply chain; parser resource risks remain in-process. 1–3 weeks → 1–2 months including bounded API wrapper and parity tests; medium/high ongoing upgrades. Feasible, not justified by current scope. |
| **Option 3 — Native limited guardrails on Olorin graph** | Olorin controls schema; can use a graph from Option B/Agent 2 and Datafox or simple SQL. Olorin's AGPL permits native work; Datafox MIT if reused. | Best if a measured shared graph already exists; otherwise duplicated extraction and unstable confidence. 2–4 weeks after a validated graph → 1–3 months production; 1–3 days/language per meaningful semantic increment. Defer pending graph evidence. |
| **Option 4 — Native general relational engine + extractors** | Maximum control; Datafrog (Apache-2.0), Ascent (MIT), Crepe (Apache-2.0), or Datafox (MIT) are engines, not parsers. Tree-sitter grammar licenses vary. | Very high parser/resolver correctness and resource burden; dynamic/compiler semantics need per-language adapters. 1–2 months for a toy → 6–12+ months production for 4 languages; 1–2 engineers ongoing, weeks/language initially. Reject for current scope. |
| **Option 5 — No native semantic analysis (recommended now)** | No new runtime dependency or language support promises. Use existing user-run tools; focus on acceptance policies and generic verifier orchestration. | Lowest attack surface and maintenance. Policy/verification prototype 1–2 weeks → 1–2 months production; ongoing core policy and verifier-contract upkeep. Re-evaluate at explicit evidence gates. |
| **Semgrep** | <https://github.com/semgrep/semgrep> and <https://github.com/semgrep/semgrep/blob/HEAD/LICENSE>; CE repository is LGPL-2.1. Mature pattern/taint rules and many languages; Python/OCaml/Rust-backed CLI, larger external toolchain. | Useful for syntactic patterns and taint analysis; cross-file semantics/features vary. External subprocess is safer than embedding, but still needs version pinning, limits and finding normalization. 1–3 days → 1–2 weeks adapter; modest ongoing rules/version work. Not selected over Semguard without target rule corpus. |
| **ast-grep** | <https://github.com/ast-grep/ast-grep>, MIT, Rust CLI over Tree-sitter-compatible AST matching; portable as a binary. Grammar coverage is not equivalent to symbol resolution. | Small, focused structural checks; no general cross-file resolution/closure by itself. Low code-execution risk as a subprocess; parser and grammar maintenance still matter. 1–3 days → 1–2 weeks; low ongoing for a narrow rule set. |
| **Tree-sitter queries** | <https://github.com/tree-sitter/tree-sitter>, MIT core; each grammar has its own license. Embed parser/query runtime or run a Rust implementation. | Excellent fast syntax extraction, not import resolution, type information or policy evaluation. Olorin would own grammar mappings and uncertainty. 1–2 weeks for a Rust vertical slice → 2–4 months for 4 robust extractors; 1–3 days/language per parser upgrade/edge family. |
| **ArchUnit** | <https://github.com/TNG/ArchUnit>, Apache-2.0; Java/JVM bytecode architecture tests. | Mature Java module/package rules, but no Rust/Python/Go/TS support. Helpful design reference only. Near-zero adoption value for Olorin's multi-language target. |
| **Datafrog / Ascent / Crepe** | <https://github.com/rust-lang/datafrog> Apache-2.0; <https://github.com/s-arash/ascent> MIT; <https://github.com/ekzhang/crepe> Apache-2.0. Rust engines/macros, not language frontends or a findings/evidence layer. | Better as implementation choices if Olorin owns a graph. Datafrog is lower-level/incremental; Ascent/Crepe are Rust-embedded compile-time logic, less suited to user-authored runtime rules than Datafox. 1–3 days engine spike → several weeks for a policy surface; extractor cost unchanged. |
| **Do nothing about code facts** | Same as Option 5 in the immediate roadmap: keep all semantic checks user-run and explicit; Olorin still evaluates acceptance policy/evidence. | Zero new parser risk. Misses opportunities for native structural findings but preserves user choice. The recommended near-term state, with a time-boxed revisit rather than a permanent non-goal. |

**Why Option 5 over Option 1 today:** Option 1 is a reasonable first adapter once there is a generic verifier protocol. Before that, hard-coding a Semguard
command, cache identity, output schema, and “unknown” semantics would make the code-analysis tool dictate the core evidence contract. Option 5 avoids that
dependency while keeping a low-cost path to Option 1 later.

## 5. Reproducible experiments and measured results

### 5.1 Fixture construction and scan commands

- Generator: `/tmp/olorin-research/agent-1/make_fixtures.py`; fixtures: `/tmp/olorin-research/agent-1/fixtures/{rust,python,go,typescript}`. The four roots
  contain 77 files total, approximately 280 KiB. Each is a minimal project with `semguard.toml` selecting exactly one frontend.
- Exact shared cases: c1 allowed A→B; c2 forbidden `domain→infra`; c3 A→B→C; c4 alias/re-export; c5 A↔B cycle; c6 dynamic/unresolved; plus the Olorin
  structural invariant in c7. Fixture source for all four languages is in the generator; it uses the requested Rust macro, Python `importlib`, Go build-tag
  / reflection, and TS `import(name)` constructions.
- Semguard was cloned at the pinned SHA and built under the allowed scratch tree. Facts were collected with `semguard --root <fixture-root> [--no-cache]
  facts` using the debug binary. Exact timing harness: `/tmp/olorin-research/agent-1/run_measure.py`; it uses `time.perf_counter()` and
  `resource.getrusage(RUSAGE_CHILDREN).ru_maxrss`.
- The requested `/usr/bin/time -v` was unavailable: shell returned `/bin/bash: /usr/bin/time: No such file or directory`. Peak RSS below therefore comes
  from the Python child-process `ru_maxrss` measurement; Linux reports KiB.
- Query commands, from the fixture root: `semguard --root ROOT query 'dep(P,A,B), dep(P,B,C)'`; `semguard --root ROOT query 'scc(P,S,N), scc_member(S,M)'`.
- Measurement files and raw `.facts`/stderr are in `/tmp/olorin-research/agent-1/measurements/`; no fixture result was written into the Olorin source tree.

### 5.2 Hand-labelled edge and behavior results

`ref(...,"use",...)` is the direct static import/re-export count. The labels were read from the exact generated source files; one expected edge for c1, one
for c2, two for c3, two for c4, and two for c5 in each language.

| Language | Expected c1–c5 `use` edges | Observed | Precision | Recall | c3 transitive query | c5 SCC members |
|---|---:|---:|---:|---:|---|---|
| Rust | 8 | 8 | 100% | 100% | Found | Found (2) |
| Python | 8 | 8 | 100% | 100% | Found | Found (2) |
| Go | 8 | 8 | 100% | 100% | Missing (`dep` query 0) | Missing (`scc` query 0) |
| TypeScript | 8 | 8 | 100% | 100% | Found | Found (2) |
| **Total static edges** | **32** | **32** | **100%** | **100%** | **3/4** | **3/4** |

Fixture precision is exact only for those 32 labelled positive imports: all `Kind="use"` rows in c1–c5 corresponded to the source-labelled import/re-export
edges. This does not label every other `ref` kind or arbitrary code and is not a production false-positive estimate.

| Case | Expected observable | Rust | Python | Go | TypeScript |
|---|---|---|---|---|---|
| 1. Allowed direct import | Exact static edge in facts; policy says allow | Resolved `ref` | Resolved `ref` | Resolved `ref` | Resolved `ref` |
| 2. Forbidden direct import | Exact edge is extractable; “forbidden” is an external policy | Edge present; custom rule tested separately | Edge present | Edge present | Edge present |
| 3. Forbidden transitive A→B→C | Two-hop closure should be queryable | Found via `dep` | Found via `dep` | No `dep` chain | Found via `dep` |
| 4. Alias/re-export | Preserve alias and resolve target | `rust:reexport`; consumer resolves target | Import bindings/re-export resolve | Package alias + type alias refs | `ts:import` + `ts:reexport` |
| 5. Cycle | Cycle/SCC marked | c5 size-2 SCC | c5 size-2 SCC | no SCC | c5 size-2 SCC |
| 6. Dynamic/unresolved | Must return unknown/unresolved, never clean | No unknown for macro-generated use | Call fact only; no unknown | No unknown for reflection/build tag | Non-literal import absent; no unknown |
| 7. Olorin invariant | Report if forbidden edge exists; current source expected clean | Zero matching edges in current code | N/A | N/A | N/A |

The c3 path query returned three Rust answers, four Python answers, zero Go answers and four TypeScript answers; c3's labelled path appeared in the three
successful languages. The cycle query returned two c5 members each for Rust, Python and TypeScript, zero for Go. The positive-case recall is thus 18/24
(75%); Go's direct edges remain available in `ref`, but not in the shared lifted `dep` relation used by these two queries. We cannot call the absent Go SCC
“acyclic”: the required evidence is missing.

### 5.3 Rule-authoring proof and failure modes

- A recursive reachability rule in the Rust scratch fixture used two derived clauses plus a query (3 executable lines; 4 physical lines including comment):
  `reach(A,C) :- dep(P,A,B), dep(P,B,C).` `reach(A,C) :- reach(A,B), dep(P,B,C).` `reach(A,C)`.
- `semguard check --root <fixture> --no-server --format json` exited 1 and emitted five reachable pairs. It included the hand-labelled c3 A→C path and four
  cycle-derived pairs. This confirms recursion/diagnostics but shows a real rule must encode its intended layer/policy filter. The check used `dep` facts,
  which have no originating edge span; its file/line is a site inferred from symbol definitions, not a guaranteed exact source import span.
- A trial final clause with `==` failed exactly with `.semguard/rules/no-transitive.dl:4:17: expected a term, found '='` (exit 2). The final successful
  rule avoided that comparison and was intentionally broad.
- A direct rule against `ref("semguard_fixture::c2::domain",To,"use",File,Line)` returned one c2 finding at `src/c2/domain.rs:1`. Replacing its source
  symbol with c1 changed the finding to `src/c1/a.rs:1`. These are fixture-level rules, not a cross-language pack or production acceptance policy.
- Approximate authoring burden: a basic exact direct rule is one relation clause; recursive reachability was 3 executable lines; a robust architecture rule
  needs project-specific module/layer mapping, exclusion semantics, aliases, unknown handling and tests for allowed/forbidden cases. The common Datalog
  engine does not erase frontend-schema differences.

### 5.4 Cold, first-cache and warm latency/RSS

Each cell is a single process run; “cold” is `--no-cache`, “cache cold” is the first cached scan in a fresh scratch home, and “cache warm” is the immediate
cached repeat. Wall time is milliseconds; RSS is KiB.

| Root | Cold wall / RSS | Cache-cold wall / RSS | Cache-warm wall / RSS | Exit codes |
|---|---:|---:|---:|---|
| Rust fixture | 45.99 ms / 18,476 | 9.66 ms / 18,828 | 7.51 ms / 17,544 | 0 / 0 / 0 |
| Python fixture | 13.35 ms / 19,180 | 8.93 ms / 19,760 | 7.30 ms / 19,240 | 0 / 0 / 0 |
| Go fixture | 19.28 ms / 21,652 | 16.90 ms / 21,128 | 7.23 ms / 20,744 | 0 / 0 / 0 |
| TypeScript fixture | 18.08 ms / 22,248 | 10.81 ms / 24,004 | 7.92 ms / 20,788 | 0 / 0 / 0 |
| Olorin `facts` | 5,100.81 ms / 246,076 | 5,167.62 ms / 247,612 | 1,590.83 ms / 100,880 | 0 / 0 / 0 |

Olorin measurement is materially larger than the fixtures and includes Rust workspace extraction/resolution. The separate Olorin JSON query returned 36,577
`ref` rows in 4,881.23 ms at 253,216 KiB RSS. It was run with `HOME` and `XDG_CONFIG_HOME` redirected under the scratch directory and wrote only to
`/tmp/olorin-research/agent-1/measurements/olorin-refs.json`.

### 5.5 Cache invalidation vs full recomputation

Runner: `python3 /tmp/olorin-research/agent-1/invalidation.py`. Each scenario used a fresh Rust fixture copy and an isolated scratch `HOME`: warm cache
once, apply mutation, capture cached output, then capture `--no-cache` output. Facts were byte-compared. Rule checks compare semantic JSON fields and
deliberately ignore cache counters and timing fields.

| Mutation after warm cache | Cached vs cold | Output changed from baseline? | Result |
|---|---|---|---|
| Edit source: add const/symbol | Byte-identical facts | Yes | Pass |
| Delete imported module file | Byte-identical facts | Yes | Pass |
| Rename module file and update declarations/import | Byte-identical facts | Yes | Pass |
| Add Cargo `serde = "1"` dependency | Byte-identical facts | Yes | Pass |
| Add `files.exclude = ["src/c1/**"]` | Byte-identical facts | Yes | Pass |
| Rewrite custom `.dl` rule from c2 to c1 | Same check payload; both exit 1 | Yes, finding moved c2→c1 | Pass |

This is a small black-box equivalence test, not a proof of cache correctness. It demonstrates that tested content, deletion, directory rename, manifest,
config and rule changes did not return stale results. It did not test TS resolver configuration mutation, concurrent edits during a scan, cache corruption,
or watcher races.

### 5.6 Olorin c7 command and outcome

- Facts command used a clean scratch Semguard home: `semguard --root /home/cadu/Projects/olorin query --format json 'ref(From,To,Kind,File,Line)'`.
- A Python filter over the returned JSON looked only at `Kind == "use"` and the exact source-file scopes/target prefixes from c7. Counts: 0
  discovery→rusqlite, 0 discovery→`olorin::storage`, 0 models→`olorin::cli`, 0 models→`olorin::storage`.
- Independent literal scans `rg -n 'rusqlite|crate::storage' src/discovery` and `rg -n 'crate::cli|crate::storage' src/models.rs` also returned no matches.
  `src/discovery/` currently consists of `src/discovery/mod.rs`; `src/lib.rs` exports discovery, models, and storage. No architecture rule was saved in the
  repository and no mutant was introduced.
- No Olorin CLI was run, no SQLite data was read/written, no application command or build script was executed. Only source files were scanned.

## 6. Proposed Olorin boundary, compatibility and failure modes

### 6.1 Responsibility boundary

- **Policy evaluation (Olorin core):** decides stage/attempt acceptance from workflow policy, required verifier definitions, current evidence, scopes,
  freshness, review requirements, unresolved findings and explicit waivers. This belongs with durable attempt/stage state, not a Datalog rule file.
- **Code fact extraction:** optional external or native verifier input that turns source into facts/findings with tool version, input fingerprint,
  file/span, provenance, confidence and explicit unsupported/unknown counts.
- **Code rule evaluation:** Semguard (or another analyzer) interprets code facts and emits findings. A finding is evidence, not an acceptance transition.
- **Evidence normalization:** a later generic verifier contract may normalize `passed`, `failed`, `execution_error`, `timeout`, `unsupported`, and
  `skipped/waived`; missing output or unsupported syntax must never become `passed` by treating an empty finding set as proof of cleanliness.

### 6.2 Backward compatibility and integration sequence

- Existing projects with no configured verifier keep current stage behavior. No schema migration, SQLite table, default command, network access, or
  implicit repository execution is justified by this research report.
- If Option 1 is approved later, invoke a user-selected/pinned Semguard binary as an explicit verifier subprocess. Default to foreground `--no-server`;
  apply timeout, output and resource limits; capture tool/version, arguments, configuration/rule hashes, workspace identity, exact input fingerprint and
  normalized diagnostics. Do not accept on missing binary, nonzero checker error, parse/config failure, timeout, malformed output, or unsupported findings.
- The present Semguard CLI does not provide a normalized “analysis complete” record. A future adapter must add a conservative completeness check or mark
  dynamic/unresolved constructs as `unsupported`; never infer “clean” from absent `ref`/`dep` facts.
- Preserve baseline delta semantics as a verifier concern; a baseline must not hide a newly unsupported/unresolved construct. Waivers must be auditable and
  should not change hard Olorin invariants.
- If Olorin later adds native code facts, keep the index rebuildable and separate from authoritative execution-state tables. Store parser/version/config
  and dependency fingerprints; delete/rebuild derived rows on invalidation. The schema should be language-neutral only for genuinely shared semantics.

### 6.3 Failure modes to surface explicitly

| Failure | Safe Olorin result |
|---|---|
| Semguard binary absent/version mismatch | `execution_error` or `unsupported`; required verifier blocks stage |
| Semguard process times out/crashes/output truncated | `timeout`/`execution_error`; never a pass |
| Malformed source / parser error | `unsupported` or failed according to policy; retain parse diagnostic |
| Dynamic import/macro/reflection not modeled | `unsupported`/unknown; do not report clean |
| Go import edge lacks `dep`/SCC | incomplete graph capability; use direct `ref` or block a required transitive check |
| Rule syntax, unknown relation, invalid config | checker error; fail closed for a required verifier |
| Cache evidence stale or wrong worktree/attempt | discard and recompute; do not advance stage |
| Baseline includes old findings | allow only explicit configured baseline semantics; keep new/unsupported deltas visible |
| User did not configure code verifier | preserve today's behavior; no surprise command execution |

The Semguard workspace forbids its own `unsafe` Rust (`Semguard Cargo.toml:63-64`), but that does not establish that all transitive dependencies are
`unsafe`-free or that parsing hostile inputs is resource-bounded. Run any future analyzer in a bounded subprocess until trust, cancellation and resource
policy are designed.

## 7. Open questions, decision gates and minimal next experiment

### 7.1 Open questions before implementation

1. Which specific Olorin users need architecture checks, and are they willing to install/pin an external CLI? Which rules (layer boundary, secret
  chokepoint, import cycles) have a real false-positive/negative corpus?
2. Should a verifier require complete source coverage, and what is its policy when a language frontend cannot mark a construct unknown? Can a future
  adapter prove “all relevant files parsed” rather than merely return no findings?
3. What exact fingerprint binds a semantic report: dirty/untracked files, manifests/lockfiles, target/build tags, tool version, parser and rule/config
  versions, external generated code, and worktree/attempt identity?
4. Is Semguard's `semguard-check` API supported as a library across releases, and can a four-language subset be compiled with reasonable release size? The
  public API exists; stability and a pruned release build were not verified.
5. Can the shared code graph from RFC §5/Agent 2 supply Go cross-package direct edges and preserve provenance/certainty so that `dep` closure/SCC semantics
  become equivalent across languages?
6. Which hard safety invariants must remain un-disableable regardless of project policy, and where are they enforced relative to user-defined acceptance
  rules?

### 7.2 Decision gates

- **Gate A — verifier contract:** define explicit result states, trust boundary, freshness, concurrency/worktree identity, baseline delta and waivers
  before wiring any code analyzer into stage advancement.
- **Gate B — value:** show one Olorin architecture policy catches a deliberately introduced violation and allows an approved path, with source-located
  finding.
- **Gate C — completeness:** run dynamic/macro/reflection fixtures; required unknown cases must be marked unsupported rather than silently clean.
- **Gate D — parity:** compare direct imports, aliases/re-exports, transitive closure, cycles and unknowns across all target languages. Go is currently a
  failed gate for common `dep`/SCC semantics.
- **Gate E — cost:** measure cold/warm/release size, RSS under concurrent scans, and fixture equivalence on at least one representative real project per
  target language before making an adapter a supported Olorin capability.

### 7.3 Minimal next experiment

After verifier contract approval, prototype **Option 1 only** in a throwaway branch: one optional Semguard subprocess verifier, pin binary version, run the
c7 structural rule plus one test-only mutation, normalize one JSON finding, mark one dynamic fixture unsupported, and bind results to a dirty-tree hash.
Acceptance criteria: clean source passes; injected forbidden import fails at an accurate location; unsupported c6 blocks a required check; cached evidence
is rejected after edit/rename/config/rule change; timeout/missing binary is not success. Measure release binary size, peak RSS, wall time and user setup
friction. If this cannot meet the contract without embedding or silently claiming completeness, remain on Option 5 and revisit only with evidence from
Agent 2's graph prototype.

### 7.4 Reproducibility artifacts and workspace status

- Source clone: `/tmp/olorin-research/agent-1/semguard` (clean at pinned SHA).
- Fixture source generator: `/tmp/olorin-research/agent-1/make_fixtures.py`.
- Measurement harnesses: `run_measure.py`, `invalidation.py` under `/tmp/olorin-research/agent-1/`.
- Raw facts, JSON findings, timing JSON and scratch invalidation copies: `/tmp/olorin-research/agent-1/measurements/`.
- Required report output only: `docs/research/expansion/01-semantic-guardrails.md`. No tracked Olorin file was modified. Existing unrelated untracked
  research reports/spec files were left untouched; no commit/push was made.
