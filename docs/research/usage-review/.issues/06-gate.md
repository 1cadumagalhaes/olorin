## Context

In environment A, `gate` ran 724 times and refused 78 stops (12.3% of deliberate
calls; 36% on one day). Telemetry records only the exit code: no decision, no
runnable/blocked ids, and 0/724 calls passed `--actor`.

We cannot answer why the gate refused, nor confirm the Pi adapter is the caller.

## Change

- Telemetry event for `gate`: add `decision` (`can_stop`), `runnable_count`,
  `blocked_count`, `deferred_count`, and bounded `runnable_stage_ids`
  (cap at 10) under `details`.
- Pass `--actor` from the Pi attachment (default `pi-adapter`); document it.
- Add an integration check that the attachment sets the actor; a refusal event
  without an actor is a bug.

## Acceptance

- A refusal writes `decision: "stop_refused"` plus counts; a success writes
  `decision: "stop_allowed"`.
- Event-schema test; payload cap enforced.
- Adapter test asserts `--actor` is set.
- Docs state that ledger reads stay unattributed by design.

## Out of scope

Changing gate semantics; adding a UI.
