## Context

178 parse errors in the window (82 in A, 96 in B) = 66% / 57% of all errors.
They never reach the ledger; each costs a model round-trip.

| bucket | count |
|---|---:|
| bare/unknown `stage` | 43 |
| `stage show` | 38 |
| `evidence list` | 14 |
| unknown top-level verb | 22 |

`evidence list` requires `--attempt` or `--finding`, but callers hold stage ids.
`stage show` already embeds `attempts[]` and `evidence_count`.

## Change

1. `evidence list --stage <STAGE_ID>` and `--task <TASK_ID>`: return the union
   over the stage's attempts; same rows as `--attempt` for that stage.
2. Semantic tips for unknown subcommands: `attempt` → `stage show <STAGE_ID>`;
   never suggest `gate` by edit distance. Keep `details{}` and add
   `unknown_token_class: "subcommand"`.
3. Missing positional on `stage show`: message with the required id form and one
   example.

Do not bundle idempotency-key derivation here; that is a contract change across
37 write verbs and deserves its own decision.

## Acceptance

- `olor evidence list --stage <id>` exits 0 and matches the `--attempt` rows.
- `olor attempt show <id>` exits 2 but the hint mentions `stage show`, not `gate`.
- `olor stage show` with no id exits 2 with a positional hint.
- CLI tests plus the telemetry parse-error test stay green.

## Out of scope

Deriving `--idempotency-key`; renaming verbs.
