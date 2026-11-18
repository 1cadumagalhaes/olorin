# Olorin foundation

> SUPERSEDED: este rascunho anterior à pesquisa não deve ser executado. O novo plano de fundação incorpora pesquisa, discussão Argon, implementação DeepSeek e validação Hydrogen.

## Preparation completed

- Specification downloaded unchanged to `docs/spec/olorin.md` from https://gist.github.com/1cadumagalhaes/ea27c787ab24dd877b43089947f92e86, revision `558e004973865fa640beb8ccbb040f1f19142ae5`. This is part of the specification, not necessarily its entirety.
- SHA-256: `8abf054f97ce0d904bf85089b282764c1b0630758be1ce28afa2a675c22489ed`.
- Stable Rust updated from 1.95.0 to 1.100.0; Cargo 1.100.0 and rustup 1.29.3 available. Rustfmt/Clippy present. Native compilation, linking, and execution verified; login shell resolves Rust/Cargo. Generated smoke-test binary lives under `target/`.

## Assumptions and boundaries

- Start with Phase 1 of the supplied draft, not the complete MVP in one change. Additional specification supplied by the user takes precedence over implementation proposals.
- Synchronous standalone `olor` CLI and `rusqlite`; no agent runtime, daemon, MCP, UI, or harness adapters.
- Keep one working directory; no worktrees, commits, pushes, or remote repository creation. Do not select a license silently: AGPL-3.0-only remains proposed.

## Proposed first implementation, pending approval

1. Create a minimal Rust workspace with one package exposing the `olor` binary and a testable library; add lockfile, build-output exclusions, and development commands.
2. Define typed identifiers, domain enums, JSON responses, structured errors, and documented exit-code categories.
3. Establish SQLite state-directory resolution and transactional migrations with foreign keys, WAL, and busy timeout. Inspection/status must not initialize or migrate storage, register repositories, or bind worktrees; initialization happens on explicit write paths.
4. Add read-only Git repository/worktree discovery and basic JSON status, covering non-Git directories and uninitialized state without inventing registrations.
5. Verify with formatting, Clippy, unit tests, and real CLI/SQLite integration tests; document setup, commands, and limits. Workflow mutations and execution semantics follow in subsequent phases.

## Verification gates

- `cargo fmt --all -- --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace` with explicit test counts and no silently skipped tests
- CLI smoke checks plus proof that inspection leaves Git context and database state unchanged

## Deferred

Core work/DAG operations, execution correctness, findings/evidence, and release hardening remain Phases 2–5. The 15 acceptance invariants in the specification remain the full MVP release gate; a foundation milestone does not claim to satisfy them all.
