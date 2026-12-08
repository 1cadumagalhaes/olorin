## Context

Read-only study of how Olorin 0.3.0 is actually used, versus how work is recorded
in a thread-based harness. Two independent environments:

| | environment A | environment B |
|---|---|---|
| Olorin | 0.3.0, schema v6 | 0.2.0, schema v5 |
| window events | 1,953 | 2,353 |
| commands | 1,659 | 1,915 |
| live threads in window | 92 | 260 |
| errors (parse errors) | 125 (82) | 169 (96) |
| `gate` calls | 724 | 0 |
| accepted attempts without evidence | 0 / 64 | 45 / 134 |

Window: 2026-12-01T21:21Z → 2026-12-07T22:30Z. Environment B was upgraded to
0.3.0 after the study, so the same split now supports a before/after measurement.

## What the data says

1. **The gate is the wedge.** In A, `gate` is 724 of 1,659 commands (43.6%),
   p50 9 ms, and refused 78 stops (12.3% of deliberate calls; 36% on one day).
   B, on 0.2.0, never calls it.
2. **Threads are the unit of work.** 43/92 live threads in A (46.7%) and
   136/260 in B (52.3%) never invoke `olor`; they still run commands and turns.
3. **Proof is the biggest 0.3.0 delta.** A has 0/64 in-window accepted attempts
   without evidence (2 all-time lab waivers). B has 45/134 (33.6%) in-window and
   67/183 all-time.
4. **Friction is argument-shaped.** 178 parse errors in-window (82 A / 96 B) =
   66% / 57% of all errors. `stage`, `stage show` and `evidence list` dominate.
5. **The two records overlap in 15 of 39 capabilities and duplicate 7 facts.**
   The harness PR-link projection has 0 rows on both sides; only 4/133 and
   6/274 threads carry a PR in their payload.
6. **Some surface is unused.** Optional stages 0/378 all-time; worktree binding
   0 in A (1 in B in-window); real waivers 0. Used: 12 blockers, 4 rejections,
   2 deferrals, 34 artifacts.

## Direction

- Keep the scope: local ledger + pre-stop gate. Do not grow into an orchestrator
  or a UI.
- Make existing state actionable before adding fields.
- Join the ledger to the harness by reference, not by re-typing.
- Measure each change with the same version-split telemetry.

## Measurement after rollout

Re-run the same query set split by `olor_version` and compare: gate calls and
refusals, accepted attempts without evidence, parse-error rate, and the share of
live threads that invoke `olor`.

## Evidence

The study is local and not committed: five reports plus runnable queries under
`docs/research/usage-review/`. Raw snapshots are outside the repository.

## Sub-issues

- #13 status: make review age and evidence coverage actionable
- #14 errors: populate next_actions on claim, assignment, and review refusals
- #15 cli: accept stage ids in evidence list and fix parse-error tips
- #16 review: let the effective approver defer an attempt-less stage
- #17 docs: reconcile 0.3.0 scope, telemetry, and version claims
- #18 gate: record the decision and attribute the caller
- #19 harness join: reference the thread/run from an attempt
- #20 surface: decide unused features and PR/CI ownership

## Related

- #5 (closed) — stale-claim visibility in `status`; already implemented, not reopened.
- #6 — evidence and review live only in the skill.
- #9 (closed) — Pi adapter for the gate; #18 checks whether it is actually wired.
- #10 — opencode adapter for the gate.
