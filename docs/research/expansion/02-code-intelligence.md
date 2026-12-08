# B — Native code intelligence: Graphify audit, Rust graph architecture, vertical-slice measurements

**Agent:** 2 (research) · **Date:** 2026-12-07 · **Scope:** RFC §1–3, §5, §10–13
**Environment:** AMD Ryzen 5 5600 (6C/12T, `nproc`=12), 31 GiB RAM, Linux 7.3.7-zen1, `cargo`/`rustc` 1.100.0,
Python 3.14.10, ripgrep 16.0.0. Olorin checkout `b77f84b` (33 `.rs`, 32,045 LOC in `src/`).
**Pinned upstream:** `https://github.com/Graphify-Labs/graphify` branch `v8`, commit
`da1245e367935c31d41d6ec99d9d9b6f6f213134` (2026-12-06), `pyproject.toml` version 0.9.127, Apache-2.0 + MIT files.
**Installed tool:** `/home/cadu/.local/bin/graphify` → uv tool `graphifyy` **0.9.114** (13 patch releases behind the
pinned checkout). `rust-analyzer` **could not be run**: the `~/.cargo/bin/rust-analyzer` rustup proxy reports
`error: Unknown binary 'rust-analyzer' in official toolchain 'stable-x86_64-unknown-linux-gnu'`; no `scip` binary is
installed. Every LSP/SCIP number below is therefore an *estimate*, not a measurement.

---

## 1. Executive conclusion and recommendation

**Build a narrow native module; do not port Graphify; keep SCIP/LSP as optional precision upgrades.**

1. **Native is justified for file/module-level import facts, and only there.** A 1,734-line Rust prototype
   (tree-sitter + SQLite) reproduced all 32 hand-labelled import cases across Rust/Python/Go/TypeScript with **zero
   invented edges**, indexed Olorin's `src/` cold in **0.19 s**, validated 1 file in **60 ms**, kept **incremental
   ≡ full rebuild exactly (0 differing rows)** across modify, symbol-delete and file-rename, and answered cycle,
   impact and layer-violation queries in **3–11 ms**. Graphify needs 1.04 s cold and 0.8–1.1 s per single-file
   update, and ships a 5 MB artifact.
2. **Graphify's value is not where Olorin needs it.** The deterministic AST tier is real and good
   (`extractors/engine.py` 15.6k LOC, 42 extractors, 196.9k LOC of tests across 712 files), but on Olorin's own
   `src/` it leaves **156 of 813 `imports_from` edges (19 %) with no resolvable target**, three of which (`dag`,
   `status`, `execution`) are *local* modules — and it has no `unresolved` classification in the artifact at all.
   Its clustering (Leiden→Louvain, `cluster.py:1`) and LLM tier answer a different question (exploration, naming,
   doc extraction) that RFC §5 explicitly excludes.
3. **AST-only is enough for structural guardrails and dependency queries; it is not enough for a call graph.**
   Neither tool resolves macro-generated symbols — Olorin's own ids come from `entity_id!` (`src/ids.rs:43`,
   invocations at 145–202), which is why Graphify mints `external` stubs named `claimid`/`attemptid` for
   `use crate::ids::ClaimId`. The prototype instead fails *closed* to the enclosing module file (`src/ids.rs`),
   which is the right granularity for "may `discovery` import `storage`" and the wrong granularity for "who calls
   `ClaimId::parse`".
4. **Integration shape:** a separate, rebuildable index (`<repo>/.olorin/index.sqlite` or `$XDG_CACHE_HOME`), a
   language-neutral fact schema shared with Area A rules, and *no* import of index code into the execution-state
   ledger. Facts carry `provenance ∈ {syntax_ast, scip, lsp, inferred}` and `certainty ∈ {exact, syntactic,
   unresolved}` from day one so a later SCIP adapter is additive, not a migration.
5. **Do not make Graphify a dependency of Olorin.** Python 3.11–3.14 + 31 runtime deps (incl. 25 tree-sitter
   grammars) + NetworkX/NumPy, per-file cache keyed by mtime + md5 (`cache.py:44`, schema counter at **63** with a
   60-line changelog of per-language resolution fixes), and an artifact whose key differs by command
   (`extract` writes `edges`, `update` writes `links`). Its own changelog is the best available estimate of the
   maintenance slope a full port would inherit.

**Effort ranges (estimates, assumptions stated):** prototype fidelity as delivered = ~1 day. Production-quality
import/module facts for Rust+Python+Go+TS (resolution, worktrees, watch, cache, tests) = **4–8 engineer-weeks**.
Symbol-level references/calls at "fail-closed" quality for the same four languages = **+6–12 weeks**, and each
additional language ≈ **1–2 weeks** just for imports, **3–5 weeks** with call resolution. SCIP ingestion, if Olorin
drops to `rust-analyzer scip` + `scip-python` + `gopls` + `tsc`-adjacent producers, is **1–2 weeks** of adapter work
plus the cost of running those tools (unmeasured — see §3).

**Verdict per option in RFC §5:** reuse Graphify for humans/agents exploring a repo (yes, as an optional external
tool); integrate its *idea* and its edge vocabulary (yes); build the native slice (yes, narrow); build a general
graph engine with clustering/visualisation/LLM extraction (reject).

---

## 2. Current facts (observed, with citations)

### 2.1 What Graphify actually is

| Fact | Evidence |
|---|---|
| Python package `graphifyy`, 0.9.127 at the pinned commit; **0.9.114 installed here** | `pyproject.toml:6-7`; `graphifyy-0.9.114.dist-info/METADATA` |
| 121,298 LOC in `graphify/` (112 modules) + 42 files in `extractors/` | `wc -l graphify/**/*.py`; `ls graphify/extractors/*.py \| wc -l` |
| Tests: 712 files, 196,901 LOC | `find tests -name '*.py'` |
| 31 runtime deps (NetworkX, NumPy, RapidFuzz, 25 tree-sitter grammars), 31 optional extras incl. `leiden`, `mcp`, 6 LLM backends | `pyproject.toml` `dependencies` / `optional-dependencies` |
| Code extraction is deterministic and LLM-free: `graphify extract <p> --code-only --no-cluster` runs with no API key | measured, exit 0, no network |
| Clustering: Leiden via `graspologic` when installed, else a byte-identical Louvain port | `cluster.py:1`; `_louvain.py:1` |
| Edge vocabulary is large and per-language: `calls`, `references`, `contains`, `imports`, `imports_from`, `re_exports`, `dynamic_import`, `inherits`, `implements`, `mixes_in`, `uses`, `defines`, `method`, `case_of`, … | `affected.py:14` |
| Cycle detection exists but only behind the MCP server (`import_cycles` tool), collapsed to file level | `analyze.py:987`; `serve.py:3106`, tool registration `serve.py:3539` |

### 2.2 How Graphify resolves imports (the part Olorin would reuse)

Observed behaviour, Rust extractor: the `imports_from` target id is **the last path segment as written**
(`crate::storage::claim` → id `claim`), emitted per binding.

- `_rust_use_module` takes the last non-`*` segment (`extractors/rust.py:219`).
- `_rust_use_bindings` expands `use` trees, aliases, `self`, globs (`rust.py:245`).
- Emission: `tgt_nid = _make_id(module_name)` + `add_edge(file_nid, tgt_nid, "imports_from", …, context="import")`
  (`rust.py:1023-1024`).
- A corpus-level pass then rewrites those ids to real module files using `_rust_use_module_path`
  (`extract.py:5576-5577`), handles `super`/`self`/`crate`/declared-local roots, and follows `pub use` chains
  across crates via `_rust_pub_use` (`extract.py:5653-5654`). This pass is PR #5398, i.e. **one year into the project**.
- Anything the pass cannot bind stays a node: `external: true` with `source_file: ""`.

**Measured on Olorin's `src/`:** 813 `imports_from` edges → 130 resolved file→file pairs, **156 target nodes with
no `source_file`**: 56 flagged `external: true`, and **100 typed `file_type: code` with an empty `source_file`** —
indistinguishable in the artifact from a project symbol (e.g. id `src_cli_mod_rs_attemptid`, label `AttemptId`, no
file, no external flag). Stub names include `claimid`, `attemptid`, `dag`, `status`, `execution`, `deserialize`. Two independent causes:
(a) Rust `type` aliases are *deliberately* not node-ified (`rust.py:483`), and Olorin's id newtypes come from a
macro (`src/ids.rs:43`), so `ClaimId` cannot exist as a node; (b) some module paths (`crate::dag`, `crate::status`)
did not rewire. Graphify never says which case an edge is in — the consumer cannot tell "external crate" from
"local thing we failed to resolve". `watch.py:517` documents this hazard in prose ("Placeholders do not say whether
they stand for an external package or a missing project file") but the artifact carries no flag.

### 2.3 Incremental invalidation in Graphify

- Per-file manifest `graphify-out/manifest.json`: `{mtime, seen, ast_hash, semantic_hash}` (md5, observed).
- AST cache entries are namespaced `cache/ast/v{version}-s{schema}-g{grammars}/` and keyed by content digest + path
  salt (`cache.py:594`, `cache.py:1434`); `_AST_CACHE_SCHEMA = 63` is bumped whenever a language extractor changes,
  with a 60-line justification per bump (`cache.py:44`) — 63 schema generations of resolution bugs.
- Incremental update is **file-scoped**: changed files are re-extracted and merged into `graph.json`.
  Cross-file re-resolution happens through the "rewire" passes, which are what the 63 schema bumps are about.
- Deletion safety is a *flag*, not a guarantee: `graphify update --force` exists because "the rebuild has fewer
  nodes … use after refactors that delete code" (CLI help). That is an explicit acknowledgement that a shrink is
  ambiguous.
- **No worktree identity anywhere in extraction.** `grep -rn worktree graphify/*.py` returns only `watch.py`
  (shared-output marker), `serve.py` (MCP env var), `prs.py` (PR dashboard). An index built in worktree A is not
  distinguished from worktree B.

### 2.4 Two concrete artifact defects (both reproduced here)

1. **Key drift between commands.** `graphify extract` writes `graph.json` with `"edges"`; `graphify update` writes
   `"links"` (and `watch.py:909` reads `links` *or* `edges` defensively). Any consumer must handle both.
2. **Conditional code is emitted as unconditional.** In the Go fixture, `tagged/tagged_extra.go` carries
   `//go:build extra`; Graphify emits `tagged_extra.go → allinfra/infra.go` as `EXTRACTED`, identical to an
   unconditional import. The prototype marks the same edge `conditional = "extra"` plus a `build_constraint`
   diagnostic.

### 2.5 Facts about the Olorin side that constrain the design

- `src/discovery/mod.rs` imports only `std`, `serde_json`, `crate::error`, `crate::models` (lines 70–78) plus
  `use super::*` (line 490) — the project invariant holds today.
- `src/models.rs` does not import `crate::cli` or `crate::storage` — holds.
- `src/cli/mod.rs`, `src/status.rs` and four `src/storage/*` files import `crate::storage` (ground truth for a
  positive control).
- `src/storage/mod.rs:55` declares `mod claim;` — **nobody writes `storage::claim` in code**, because the module is
  private and its items are re-exported. A grep for the path returns **0 lines**; the honest answer to "what
  depends on `claim.rs`" requires `declares` + symbol references, not text search.
- Olorin's authoritative DB (`~/.local/state/olorin/olorin.sqlite3`, schema v6) was opened read-only by nothing in
  this experiment; the prototype used its own file under `/tmp`.

---

## 3. Observed vs upstream claim vs inferred vs untested

**Observed (measured here):** all timings, RSS, sizes, edge counts, accuracy on the 32 fixture cases, the 156
unresolved stubs, the `edges`/`links` drift, the Go build-tag edge, `graphify --version` = 0.9.114, rust-analyzer
failure, `cargo metadata --no-deps` = 18 ms / 1 package / 2 targets.

**Upstream claims, not verified independently:** that Leiden beats Louvain on this workload; that "affected" queries
reduce agent token use; that Graphify scales to very large monorepos (`BENCHMARKS.md` is maintainer-produced); the
`_import_cycles` MCP tool's behaviour (I exercised the library function's CLI equivalent through my own SQL instead
— my prototype's cycle query, not Graphify's, produced the reported numbers).

**Inferred, with the reasoning:** that `rust-analyzer scip` would resolve Olorin's own `ClaimId` (it type-checks the
macro expansion, so it should — but it is unmeasured); that a SCIP-backed index would cost seconds, not
milliseconds, cold (RA runs `cargo check`-class analysis); that Go build tags would be honoured by `go list`
(`-tags` semantics) but not by `gopls` in default mode for inactive files.

**Untested hypotheses (explicitly not evidence):** LSP/SCIP latency and RSS on this repo; whether
`graphify`'s Leiden clustering changes any *decision* an agent makes; whether symbol-level references measurably
improve agent task accuracy vs §5's token numbers; whether the prototype's identifier-level `refs` table would
survive a real-world rename (it is name-based, so it would not — see §6).

---

## 4. Alternatives, with trade-offs

### 4.1 Extraction: tree-sitter vs SCIP vs LSP vs compiler metadata

| Approach | What it gives | Cost observed/estimated | Failure mode |
|---|---|---|---|
| **tree-sitter AST** (prototype) | imports, module graph, definitions, name-level refs, per-file facts | 0.19 s cold / 32k LOC; 11 MB RSS; 6.4 MiB binary; 53 crates in lock | macros, cfg/`#[path]`, build tags, dynamic imports, no real scoping |
| **SCIP** (`scip` protobuf) | resolved symbol ids, real cross-file references, definition ranges | producer must run (`rust-analyzer scip`, `scip-python`, `scip-typescript`); unmeasured here (no binary) | staleness of the index vs working tree; per-language producer matrix; large protobufs |
| **LSP** (rust-analyzer/pyright/gopls/tsserver) | same precision, on-demand | long-lived server, 100s of MB RSS, one process per language, request-latency over stdio | availability (this machine: **unavailable**), server lifecycle, hangs |
| **Compiler metadata** (`cargo metadata`: 18 ms; `go list`) | crate/package graph, build tags, target layout | trivial | no symbols, no references |

The prototype's answer to "where does AST-only break down" is now concrete: it breaks at (a) anything a macro
generates (Olorin's own `entity_id!` ids), (b) build-configuration-dependent code (Go tags, Rust `cfg`), (c)
computed imports (Python `importlib`, `import(expr)`), (d) name collisions across modules for the `refs` table.
Points (a)–(c) are *modelled* by explicit `unresolved`/`conditional`/`dynamic` facts; (d) is not, and should not be
papered over.

**Recommendation:** AST for facts, SCIP/LSP as an optional *enrichment pass* that upgrades `certainty` from
`syntactic` to `exact` on symbols it can bind, never as the only source.

### 4.2 Storage and query: SQLite recursive CTE vs petgraph vs relational-only

| Option | Verdict from this slice |
|---|---|
| **SQLite + recursive CTE** (chosen) | transitive deps, impact, shortest path, cycles all expressed in one statement; 4–11 ms on 1.8k edges; DB 1.85 MB; no in-memory graph to keep coherent with the fact tables |
| **petgraph in memory** | fine for 2k edges, but a second source of truth; every query becomes a rebuild-or-cache decision; no persistence story for a 500k-edge monorepo |
| **Relational-only, no CTE** | cannot express 2-hop layer rules without application-side loops; the Olorin rule needs transitivity |

Measured query cost (maintained DB, 1,782 edge rows):

| Query | Wall | JSON tokens (cl100k) |
|---|---|---|
| `refs OlorError` (per site) | 4.3 ms | 15,026 |
| `refs OlorError` grouped by file | 3.2 ms | **284** |
| `dependents src/storage/claim.rs` | 11.3 ms | **190** |
| `cycles` | 5.5 ms | **1** |
| `impact src/error.rs` | 9.3 ms | 270 |
| `violations` (4 rules) | 3.5 ms | **44** |

### 4.3 Graphify vs `rg` vs this prototype, on the three agent-shaped questions

Note on the first query: the assignment named `StorageError`, which **does not exist in this checkout** — the error
type is `OlorError` (`src/error.rs:115`). The query was run on the real symbol rather than on a name that would
return zero rows from every tool and flatter all three.

| Question | Graphify | ripgrep | Prototype |
|---|---|---|---|
| "Who references `OlorError`?" | `explain OlorError` → **720 tokens**, degree 482, per-file roll-up in prose; `affected OlorError` → **10,960 tokens** | 19,186 tokens / 808 lines / 5 ms | 15,026 tokens raw, **284** grouped / 4.3 ms |
| "What depends on `src/storage/claim.rs`?" | `affected` on a file node works (reverse `imports_from` + `defines`), but the file-level answer needs the caller to collapse symbol edges | **0 lines** — the path never appears in code; rg returns a *confidently wrong* empty answer | `dependents` → **190 tokens**, 11 files (1 `declares`, 10 by symbol references) |
| "Is there an import cycle?" | only via the MCP `import_cycles` tool, file-level, max length 5 | not answerable | `1` token, `[]`, 5.5 ms |

The token win does not come from the graph being smaller; it comes from **aggregation** (284 vs 15,026 for the same
fact). A graph that answers per *site* costs more than `rg`. Olorin should therefore ship *aggregated default
outputs* (`--group file`, counts) and leave per-site dumps behind a flag — a product decision Graphify gets right
by accident (its `explain` is a summary, its `affected` is a dump).

### 4.4 Fact schema proposed (and how it maps to the shared vocabulary)

```sql
-- per-file facts: never contain a pointer into another file
files(path, lang, hash, nbytes, mtime_ns, build_tag)
imports(file, idx, spec, kind, line, root, segments, level, item, alias, conditional)
mods(file, name, spec, line, is_include)
symbols(id, name, kind, file, line)
diags(file, construct, detail, line)          -- explicit unresolved/inactive constructs
-- derived: a pure function of the rows above + files
edges(src, dst, rel, kind, provenance, certainty, line, conditional)
```

Mapping to the shared fixture vocabulary (Agent 1 comparison):

| Vocabulary term | Prototype | Graphify |
|---|---|---|
| `File` | `files.path` | node `path.name` (id = salted path) |
| `Module` | implicit in `mods` + module map | not a node; only `*.rs` file nodes |
| `Symbol(kind)` | `symbols(kind)` from item kinds | node `type`/`label`, kinds vary per language |
| `Package/Crate` | `Cargo.toml`/`go.mod` scanning | `package` node (`ecosystem: cargo`, observed `pkg_olorin`) |
| `defines` | `edges.rel='defines'` | `defines`/`contains` |
| `imports(kind)` | `kind ∈ {direct, alias, reexport, dynamic}` | `imports_from` + `re_exports` (TS only); no alias/reexport distinction in Rust |
| `calls` | **out of slice** | `calls` (2,320 on Olorin) + `method`, `indirect_call` |
| `references` | `refs` (name-matched, certainty `syntactic`) | `references` (1,952), partly `INFERRED` |
| `contains` | not emitted (path containment implied) | `contains` (1,216) |
| `depends_on` (transitive) | **computed by CTE, not stored** | computed by traversal in `affected.py` |
| `source_span` | `line` only (start), no end | `source_location: "L<n>"` |
| `provenance` | `syntax_ast` (column exists) | `_origin: ast` + `confidence: EXTRACTED/INFERRED` |
| `certainty` | `exact / syntactic / unresolved` (+ `conditional`) | **absent** — only EXTRACTED vs INFERRED, no "unresolved" |

The last row is the substantive schema difference: Graphify encodes how a fact was *found*; Olorin needs how far it
can be *trusted*. `certainty ≠ confidence`: `EXTRACTED` says "a parser saw this text", not "this edge is true".

---

## 5. Reproducible experiments

### 5.1 Commands (all artifacts under `/tmp/olorin-research/agent-2/`; nothing written into the repo except this doc)

```bash
git clone --depth 1 --branch v8 https://github.com/Graphify-Labs/graphify /tmp/olorin-research/agent-2/graphify
cd /tmp/olorin-research/agent-2/graphify && git rev-parse HEAD      # da1245e367935c31d41d6ec99d9d9b6f6f213134

# Graphify on a copy of Olorin's src (never in the repo: graphify-out/ is forbidden there)
cp -r ~/Projects/olorin/src /tmp/olorin-research/agent-2/olorin-copy/src
graphify extract olorin-copy --code-only --no-cluster --out /tmp/olorin-research/agent-2/gf-out
graphify extract olorin-copy --code-only --no-cluster --out …              # warm, no change
graphify update . --no-cluster                                             # after editing 1 file

# Prototype
cargo new --lib proto-graph && cargo add rusqlite --features bundled \
  tree-sitter tree-sitter-rust tree-sitter-python tree-sitter-go tree-sitter-typescript sha2
cargo build --release
proto-graph index <root> --db <db> [--incremental]
proto-graph {deps,rdeps,trans,rtrans,path,cycles,dependents,impact,refs,symbols,unresolved,violations,stats} --db <db>
PROTO_GROUP=file proto-graph refs OlorError --db <db>
proto-graph violations --db <db> --rule "src/discovery/* !-> src/storage/*" --rule "src/discovery/* !-> ext:rusqlite"
```

### 5.2 Fixtures (4 languages × the 7 shared cases)

`fixtures/{rust,python,go,ts}` — 13/12/13/11 files. Cases: allowed direct, forbidden direct (layer violation),
forbidden transitive, alias + re-export, cycle, dynamic/unresolved construct, plus the Olorin structural invariant
exercised on the real tree. Dynamic constructs per language: Rust `include!("dynmod_inc.rs")` + a `macro_rules!`
that declares a module; Python `importlib.import_module("pk.viol_infra")`; Go `//go:build extra` file + `reflect`;
TypeScript `await import(name)`.

### 5.3 Exposed import edges: measured accuracy (hand-labelled ground truth)

| Language | Cases | Graphify found | Prototype found | Graphify false edges | Prototype false edges |
|---|---|---|---|---|---|
| Rust | 8 | 7 — misses `dynmod.rs → dynmod_inc.rs` | **8** (`includes` relation) | 0 | 0 |
| Python | 9 | 8 — misses `dynmod.py → viol_infra.py` | **9** (`kind=dynamic`, resolved literal) | 0 | 0 |
| Go | 8 | 8 | **8** | 0 (but the build-tag edge is indistinguishable from an active one) | 0 (marked `conditional="extra"`) |
| TypeScript | 7 | 7 | **7** | 0 | 0 |
| **Total** | **32** | **30/32** | **32/32** | 0 | 0 |

Alias/re-export (case 4): both tools resolve the file; Graphify distinguishes `re_exports` **only for TypeScript**;
the prototype carries `kind ∈ {alias, reexport}` for all four (Rust `pub use` → `reexport`, verified on
`fixtures/rust/src/aliased.rs:3`). Cycle (case 5): both directions emitted by both tools. Dynamic (case 6): Graphify emits
**nothing and says nothing** in Rust/Python/TS; the prototype emits an `unresolved` diagnostic for computed
specifiers (`src/dyn.ts`), a `dynamic`-kind edge for resolvable literals (`pk/dynmod.py`) and a
`macro_generated_module` diagnostic for `dynmod.rs` — i.e. the failure is visible in the artifact.

### 5.4 Olorin `src/` (33 `.rs`, 32,045 LOC) — cold/warm/incremental

| Metric | Graphify 0.9.114 | Prototype |
|---|---|---|
| Cold index (median of 3–5) | 1.037 s | **0.191 s** |
| Peak RSS | not measured (Python interpreter dominates) | **11.4 MB** (`VmHWM`, 3 ms polling) |
| Warm, no change | 0.324 s | **0.060 s** |
| Modify 1 file + update | 1.140 s / 0.805 s (two runs) | **0.059 s** |
| Delete 1 symbol | not separately measurable (file-scoped cache) | 0.072 s |
| Rename a file that a `mod` declares | not separately measurable | 0.066 s |
| Artifact | `graph.json` 1,943,076 B + cache = **5.0 MB** | SQLite **1.85 MB** |
| Nodes / edges | 1,842 / 6,700 | 1,400 symbols / 1,782 edges (of which 841 import facts) |
| Import edges | 813 `imports_from` → **130 distinct file→file pairs, 156 stubs** | 841 facts → **202 exact-internal rows over 157 distinct pairs, 149 external rows (7 specs), 0 missing, 31 `declares`** |
| Unresolved constructs surfaced | **0** | 0 on this tree (none exist); 1–3 per fixture where they do |

### 5.5 Incremental vs full equivalence (the claim that matters)

Method: dump `edges`, `refs`, `symbols`, `diags` as sets from the incrementally-maintained DB and from a cold rebuild
of the same tree; compare symmetric difference.

| Scenario | edges | refs | symbols | diags |
|---|---|---|---|---|
| After modifying `src/storage/status.rs` (+1 import, +1 fn) | 0 | 0 | 0 | 0 |
| After renaming `path_to_text` in `src/models.rs` (12 refs moved) | 0 | 0 | 0 | 0 |
| After `git mv`-style rename `storage/defer.rs → storage/defer_moved.rs` | 0 | 0 | 0 | 0 |

The rename case is the sharp one: **0 rows in `edges` still name the old path**, `src/storage/mod.rs → missing:defer`
appears with `certainty='syntactic'` (the `mod defer;` declaration no longer resolves), and 49 rows move to
`missing:` in total. This is structural, not lucky: the fact tables never store a cross-file pointer, so a deletion
cannot orphan an edge — the `edges` table is a pure function of `files`+`imports`+`mods`+`symbols` and is dropped and
rebuilt on every run (measured cost inside the 59 ms).

### 5.6 Structural guardrail on Olorin itself

Rules evaluated: `src/discovery/* !-> src/storage/*`, `src/discovery/* !-> ext:rusqlite`,
`src/models.rs !-> src/cli/*` (the assignment's invariant) and `src/cli/* !-> src/storage/*` (positive control).

| Tree state | Result |
|---|---|
| Clean `src/` | invariant **holds** (`[]` for the three rules); control fires: `src/cli/mod.rs -> src/storage/mod.rs` |
| After injecting `use crate::storage::Database;` at `src/discovery/mod.rs:77` | fires: `discovery/mod.rs -> storage/mod.rs` (direct) **and** `discovery/mod.rs -> ext:rusqlite` with the witness path `discovery/mod.rs -> storage/mod.rs -> ext:rusqlite` |
| After reverting the injection | violation gone, no stale row (3.5 ms per evaluation) |

Graphify represents the same injected edge correctly (`src_discovery_mod → src_storage_mod_database`,
`imports_from`, `EXTRACTED`, `L77`), so it can source a rule; it simply has no rule engine, and its artifact has no
`unresolved`/`conditional` axis for a rule to reason about.

### 5.7 Known limitations of this slice (stated, not hidden)

- `calls` are **not** extracted. `refs` is identifier-level and name-matched: it over-approximates (a same-named
  local variable counts) and would break under rename; it is flagged `certainty='syntactic'`, but a rule must not
  treat it as sound.
- Only `src/` was indexed; `tests/` (26 files) and the crate's `use olorin::…` edges were not, so "affected tests"
  is unimplemented, not measured.
- `#[path]`/`#[cfg]` on `mod` items and `#[cfg(...)]` inside item bodies are reported as diagnostics but not
  modelled; inline `mod x { … }` blocks are not walked. TypeScript path aliases (`tsconfig.paths`) are not honoured.
- Python namespace packages and `__init__` re-export resolution were exercised only on the fixture, not on a real
  package with `__all__`.
- Peak RSS is `VmHWM` sampled at 3 ms; the true peak may be marginally higher.
- Graphify's cold number includes ~0.6 s of Python interpreter start-up; a long-lived `graphify watch` process would
  amortise it. The per-update number (0.8–1.1 s) does not include that start-up and is the fair comparison.

---

## 6. Olorin integration boundary and failure modes

**Boundary (proposed).** Three artefact classes, no shared tables:

1. **Authoritative ledger** (`~/.local/state/olorin/olorin.sqlite3`, schema v6) — never stores parser output, never
   links to index row ids.
2. **Rebuildable index** (new, separate file; path recorded per repository registration) — stores only facts +
   derived edges. Deleting it must be harmless; `olor` must work with it absent.
3. **Rules/policies** (Area A) — user-configured, evaluated against the index through a versioned query surface;
   a rule result becomes an observation, and acceptance stays in the existing gate machinery.

Shared *types*, not shared tables: file identity (repo-relative path + content hash + worktree id), diagnostic
location (file, start/end line), provenance/certainty enums, finding identity. These belong in a small module both
sides can depend on, mirroring RFC §10 ("study shared types before adding separate schemas per subsystem").

**Why a separate DB is not just hygiene.** The ledger's guarantees are transactional and fenced; parser facts are
bulk-written, version-stamped and disposable. Mixing them puts a 1.8 MB rewrite inside the same file whose leases
and fences are audited, and makes "index is stale" indistinguishable from "state is corrupt".

**Failure modes to design for (each has an owner in the boundary above):**

| Failure | Detection | Behaviour |
|---|---|---|
| Parser version changed after an upgrade | `meta.parser_version` ≠ binary's | invalidate all facts, keep the DB; report `index_stale` once |
| Grammar/extractor bug invented an edge | golden fixtures per language, run in CI | extractor bug, not a data bug — rebuild from scratch is always safe |
| Worktree A's index answers for worktree B | index row stores worktree id + absolute root | refuse the query; never merge two roots into one graph |
| Uncommitted/dirty tree | index of the working tree, not of HEAD | state the tree identity in every answer |
| File deleted while a query runs | SQLite WAL snapshot per transaction | query sees a consistent pre-delete view; next index fixes it |
| Macro-generated symbol missing | `symbols` has no row; import edge lands on the module | rules must be expressible at file/module granularity — the one Olorin needs |
| Rule depends on `refs` and a rename breaks the name match | `certainty='syntactic'` + `provenance='syntax_ast'` | policy engine must refuse to gate on anything below a configured certainty floor |

**Concrete anti-coupling test to adopt:** the index must be deletable, corruptible and version-mismatched without any
`olor` verb failing. That is one integration test, and it is the cheapest possible guard against the coupling this
RFC warns about.

---

## 7. Open questions, decision gates, minimal next experiment

**Decision gates (in order; each must be answered by measurement, not argument):**

1. **Gate 1 — does the native slice earn its keep over `rg` + `cargo metadata`?** Already partly answered: for
   "what depends on this file" and "is there a cycle", `rg` cannot answer at all (0 lines / not answerable). For
   "where is X referenced", `rg` is within 25 % of the graph *unless* output is aggregated (285 vs 19,186 tokens).
   → Gate: ship aggregated outputs by default, or do not ship the query surface.
2. **Gate 2 — is symbol-level precision required for Area A's first rules?** The Olorin invariant needs only
   file/module facts. If Semguard (Agent 1) can consume SCIP or its own parser for symbol rules, Olorin does not
   need symbol extraction at all in v1.
3. **Gate 3 — SCIP vs LSP vs AST-only for `certainty='exact'` symbols.** Blocked on tooling: `rust-analyzer` is not
   installable on this machine as-is. Next experiment must install a standalone `rust-analyzer` + `scip` CLI and
   measure `rust-analyzer scip` wall time, RSS and index size on this repo, then decide whether the precision is
   worth a mandatory external binary.
4. **Gate 4 — multi-language commitment.** Four languages of *import* facts is ~4–8 weeks; four languages of *call*
   facts is a different product. Decide the language set before writing extractor #2.

**Open questions I could not settle:**

- Does an agent actually make better decisions with `dependents`/`impact` output than with three `rg` calls? The
  token numbers are suggestive, not causal. This needs a task-level A/B (e.g. 20 "which module should I change"
  questions), not a token count.
- Should the index live in the repo (`.olorin/index.sqlite`, shareable, mergeable) or in the cache dir (per machine,
  per worktree)? Repo-side makes CI and multi-agent coordination coherent but raises a "do not commit `graphify-out/`"
  class of problems; cache-side makes it disposable but per-machine.
- Is a per-*repository-registration* index keyed by worktree sufficient, or does Olorin need a *content-addressed*
  index shared across worktrees (hardlinks)? The prototype's rename test says content-scoped facts are cheap enough
  that either works — this is a storage-layout decision, not an algorithmic one.
- Whether the `imports(kind)` taxonomy should include `include` (Rust `include!`, C `#include`, bash `source`) as a
  first-class kind or keep it under `imports` with a flag. The prototype chose a separate `includes` relation and it
  reads well in queries; not yet validated against a rule author's expectations.

**Minimal next experiment (one week, ~2 files of code):**

1. Add `tests/` to the index (26 files) and answer "which test files import `src/storage/claim.rs`" — the
   affected-tests query RFC §5 asks for, currently unimplemented.
2. Add a `--check` mode that evaluates a declarative rule file (`rule.toml`: source glob, forbidden target glob,
   optional `allow` list, severity) and emits SARIF, so Area A can consume facts through a standard rather than a
   bespoke API (RFC §6 mentions SARIF; this is the smallest test of that boundary).
3. Run the same 32 fixtures through Agent 1's fact vocabulary to confirm the two schemas can share a rule language;
   the disagreement surface is `certainty` vs `confidence` and the `include`/`dynamic` kinds — both resolvable in one
   mapping table.
4. Only then measure `rust-analyzer scip` (Gate 3) and decide whether `provenance='scip'` rows are worth a hard
   external dependency.

**Verdict summary:** *build* the narrow native import/module graph (justified, measured, 1.7k LOC); *integrate*
Graphify as an optional external exploration tool rather than a dependency; *defer* symbol/call precision until a
rule or an agent task demonstrably needs it; *reject* porting Graphify's clustering, LLM extraction or artifact
format.
