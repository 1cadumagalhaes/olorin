# Olorin vs T3 threads — usage review (post-0.3.0)

## Why

Evaluate, with measured evidence, how Olorin is actually used versus how T3 Code
threads are used since Olorin **0.3.0** shipped, to find concrete improvements.

This is a **read-only study**. No state writes, no code changes, no commits.

## Window

- Start: `2026-12-01T21:21:51Z` = epoch ms `1796160111000` (merge of PR #11,
  tag `v0.3.0`).
- End: study time (record it).
- "All-time" aggregates may be reported only when explicitly labeled as context,
  never mixed into the post-0.3.0 numbers.

## Two environments (must not be conflated)

| env | olorin | ledger schema | telemetry |
|---|---|---|---|
| desktop (this machine) | 0.3.0 | v6 | `~/olorin-review-data/desktop/telemetry-events.jsonl` |
| fleet (`ssh fleet`) | **0.2.0** | v5 | `~/olorin-review-data/fleet/telemetry-events.jsonl` |

Frozen snapshots were pulled on 2026-12-07 via SSH before this study:
`~/olorin-review-data/{desktop,fleet}/{telemetry-events.jsonl,olorin.sqlite3}`.
The fleet snapshot is a consistent `sqlite3` backup of the live file. Query the
snapshots, not the live databases, except for a bounded spot check.

Fleet never received 0.3.0: there are **zero** 0.3.0 telemetry events there.
Every fleet number in the post-0.3.0 window is therefore 0.2.0 behaviour on that
day, and must be labeled as such. Do not present fleet+desktop as one olorin.

## Data sources

| source | path | notes |
|---|---|---|
| Olorin ledger | `~/olorin-review-data/{desktop,fleet}/olorin.sqlite3` | v6 desktop, v5 fleet. Open read-only: `sqlite3 -readonly`. |
| Olorin CLI | `olor` (`~/.cargo/bin/olor`, 0.3.0) | reads only: `status`, `* list`, `--path`, `--db-path`. Never a write verb. |
| Olorin telemetry | `~/olorin-review-data/{desktop,fleet}/telemetry-events.jsonl` | one JSON object per invocation; fields: `ts_ms,duration_ms,kind,command,argv_hint,ok,exit_code,error_code,error_reason,actor,session,harness,olor_version`. |
| T3 threads/items (desktop) | `~/.t3/userdata/statev2.sqlite` | 2.6 GB + WAL, live server. Always `sqlite3 -readonly`; never copy into the repo. Key tables: `orchestration_v2_projection_threads`, `..._runs`, `..._turn_items`, `..._messages`, `..._subagents`, `projection_thread_pull_requests`, `projection_projects`. |
| T3 threads/items (fleet) | `ssh fleet` → `~/.t3/userdata/statev2.sqlite` | 2.7 GB, 616 threads. Query over SSH with `python3` `sqlite3` in read-only URI mode; return aggregates only. Never copy the DB over the network. Example: `ssh fleet 'python3 - <<PY ... PY'`. |
| Pi transcripts | `~/.pi/agent/sessions/**` | JSONL, 1.6 GB. Bound every scan by date and grep. |
| Olorin repo docs | `~/Projects/olorin/{README.md,DESIGN.md,docs/,integrations/}` | feature surface, contracts, skill/adapters. |

Telemetry note: `argv_hint` is usually null; `actor`/`session`/`harness` are
null on most desktop events. Do not treat null attribution as “no agent”.
Test-suite bursts exist (desktop `worktree.inspect`, `storage` errors): segment
by day/version and say whether a burst is product use or test noise.

## Unit of comparison

- **Olorin unit:** work item → task → stage → attempt/claim → review/evidence.
- **T3 unit:** thread → run → turn items (commands, tools, subagents) → PR/issue
  links.

The study must separate three things:

1. **Adoption** — how much work goes through each, and the overlap.
2. **Value** — what each records that the other does not (claims, evidence,
   reviews, findings, gate vs runs, messages, links, resume, scheduling).
3. **Friction** — what Olorin costs in steps/errors, and where T3 already holds
   the same fact, making an Olorin step redundant.

## Evidence standard

- Every number in prose must have the query that produced it (SQL or shell) in
  the agent's `queries/*.sql` or in the md itself.
- Report raw counts, not only percentages; if you round, give the denominator.
- Mark each conclusion `observed` (data) or `inferred` (judgment). No conclusion
  without at least one observed fact behind it.
- Distinguish `0` from `unknown`; say what you could not verify and why.
- Do not scan full tables without a WHERE on time or an indexed id; keep any
  single shell output under 12 KB (pipe through `head`, `sqlite3 -header`,
  short Python).

## Rules

- Never run `~/.optmem/memo`.
- Never write to either SQLite file, never run Olorin write verbs.
- Do not modify files outside your own two deliverables and `queries/` file.
- Do not commit or push.
- Do not create scratch files in `/tmp`; intermediate files go under
  `docs/research/usage-review/.work/` and are deleted before you finish.
- If a query would exceed ~2 minutes, narrow it or explain why it matters.

## Deliverables

Each agent writes exactly:

- `docs/research/usage-review/<NN>-<name>.md` — findings, tables, queries,
  limits.
- `docs/research/usage-review/<NN>-<name>.json` — machine-readable metrics:

```json
{
  "generated_at": "ISO-8601",
  "window": {"start_ms": 1796160111000, "end": "ISO-8601"},
  "sources": ["..."],
  "metrics": { "any.nested.key": 0 },
  "samples": [{"id": "...", "note": "..."}],
  "unknowns": ["..."]
}
```

- `docs/research/usage-review/queries/<NN>-<name>.sql` (or `.sh`) — every query
  used, in order, runnable.

Final chat report: at most 400 words plus the file paths. Lead with the answer,
then the three most important numbers, then what is unverified.
