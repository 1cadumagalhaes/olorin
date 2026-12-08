## Context

The ledger and the thread store duplicate 7 facts and have no referential join: a
thread carries no Olorin work/task/stage id, and `task show` cannot answer which
thread/run/PR delivered an attempt. Only 4/133 (A) and 6/274 (B) threads carry a PR
in their payload; the harness PR-link projection has 0 rows on both sides.

## Change (skill + docs, no schema)

- Step C: after claim, `olor ref add --attempt <ATT> --system <harness> --url <thread-link>`.
- Delegated writes: `--session <childThreadId>` (already required) so lineage is
  recorded.
- One title rule: task title = thread title; no second title to drift.
- PR URL goes to `ref add --system github`, never to `evidence` (evidence is a
  review artifact).
- After `finding add`, optionally `ref add --finding --system github --external-id <n>`.

## Acceptance

- `task show` returns the thread ref for an attempt.
- Skill grep checks for the ref line, the session rule and "PR URL is not evidence".
- No schema change; no new verb.

## Out of scope

Automatic PR/CI sync; MCP integration; a lineage table.
