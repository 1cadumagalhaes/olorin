## Olorin (`olor`) — durable execution state

`olor` records work items, task/stage DAGs, claims, attempts, reviews, findings; stdout is one JSON document and the exit code names the error class.

- **Orient first:** `olor status --path .` is read-only, creates no storage; run it before non-trivial or multi-agent work. If `status` reports `unregistered` or `not_initialized`, do **not** run `repo register` unless the user asks or the job needs durable multi-step/multi-agent state.
- **Escalate** to the `olorin` skill (or `olor <cmd> --help`) when `status` shows active work or the job needs DAGs, handoffs, reviews, leases or findings.
- **Solo shortcut** (work exists):
  1. `olor task create --work <WORK> --title "..." --simple --claim --idempotency-key <KEY> --actor <ACTOR>`
  2. `olor stage submit <STAGE> --claim-id <CLAIM> --generation 1 --outcome succeeded --self-accept --complete-task --idempotency-key <KEY> --actor <ACTOR>`

Rules:

- Writes need a unique `--idempotency-key` and `--actor`; add `--harness`/`--session` when known.
- Payload is `.result`, not `.data`; errors are `.error.{code,message,details,next_actions}`.
- Never invent flags — `--help`. `claim_fenced`: stop. `stale_version`: re-read, retry.
