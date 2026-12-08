## Context

Usage in the window:

- optional stages: **0/378** all-time
- worktree binding: **0** in A; 1 in B in-window, 4 all-time
- evidence waivers: **0** for real work (2 lab tests)
- used: 12 blockers, 4 rejections, 2 deferrals, 34 artifacts

Separately, neither side owns PR/CI state: the harness PR-link table has 0 rows;
Olorin refs are opaque and nothing reads remote state. 41/44 open findings in B
were older than 3 days and none carried evidence.

## Decisions

1. **Worktree binding:** wire it into the skill (bind at task start; it is what
   makes attempt→PR traceable) or remove it from docs/CLI.
2. **Optional stages:** keep with a documented use case or remove to shrink the
   51-verb surface.
3. **Waivers:** keep for blocked/external work; document when not to use.
4. **PR/CI:** either the harness links PRs and Olorin consumes the ref, or Olorin
   declares PR/CI out of scope and stops inviting pasted URLs.
5. **Findings:** add a lifecycle prompt (stale finding → issue ref) or declare
   findings a local backlog only.

## Acceptance

- One ADR/doc records each decision.
- If wiring: skill step + test. If removing: CLI/docs removal with no dead
  references.
- No new surface without a measured use case.

## Out of scope

Building a PR sync engine; building a UI.
