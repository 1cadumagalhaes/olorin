## Context

8 contradictions; four are load-bearing:

1. `docs/spec/olorin.md` section 1 says harness integrations are "entirely out of
   scope"; `CHANGELOG.md` v0.3.0 ships `integrations/pi/` and
   `integrations/README.md` documents attaching the gate.
2. `README.md` JSON contract says reads "never write"; `README.md` telemetry says
   every invocation appends a line. The narrower claim in `docs/state-machine.md`
   ("no read changes execution state") is correct.
3. `DESIGN.md` says "50 subcommands" and the footer says 0.2.0; README says 51 and
   `olor --version` is 0.3.0.
4. `docs/architecture.md` says the design is "awaiting plan approval" and the
   license is "not selected"; README/spec say AGPL-3.0-or-later and shipped.

## Change

- Define the boundary: binary vs shipped attachments. The binary records facts and
  never advances work; the Pi attachment may request up to 2 continuations.
- Fix the read/write sentence to "no read changes execution state; telemetry
  appends one local line per invocation".
- Remove stale counts/versions or derive them from the binary; add a CI check for
  version strings.
- Mark architecture as implemented and the license as selected.

## Acceptance

- No doc claims harness integrations are out of scope while `integrations/` ships.
- Version strings match `Cargo.toml` and `olor --version`.
- Docs checks pass; a grep test pins the stale strings away.

## Out of scope

Rewriting the docs; site copy beyond the same facts.
