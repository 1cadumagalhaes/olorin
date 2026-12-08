## Context

`olor status` already exposes stale claims: `stage_counts.stale`,
`active_tasks[].stale_stage_ids`, and per-stage `holder`, `claim_age_ms`,
`claim_expires_at_ms` (#5). This issue does not re-add that.

## Gap

Review and proof are still invisible:

- 8 attempts sat in `pending_review` for 2.2–7.1 days in environment B.
  `status` counts `stage_counts.submitted` but not the oldest review age.
- 67/183 accepted attempts in B had no evidence items (45/134 in-window);
  A had 0/64 in-window, with 2 all-time lab waivers.
- 41/44 open findings in B were older than 3 days; `status` reports only the
  `unresolved_findings` count.

## Change

Add read-only fields to `workflow`:

```json
{
  "pending_reviews": {"count": 8, "oldest_age_ms": 612426000},
  "evidence_coverage": {"accepted_attempts": 183, "with_evidence": 116, "waived": 0},
  "unresolved_findings": 44,
  "oldest_unresolved_finding_age_ms": 518400000
}
```

Keep `unresolved_findings` an integer for compatibility; add the age beside it.

## Acceptance

- `olor status --path <repo>` includes the new keys; existing keys unchanged.
- Fixture with one pending review, one accepted attempt with evidence, one waived
  attempt and one old finding returns exact counts and age.
- No schema change; read-only; `cargo test` and the phase suites stay green.

## Out of scope

Stale claim display (#5); UI; new write verbs.
