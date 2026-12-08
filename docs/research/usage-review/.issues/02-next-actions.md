## Context

In-window refusals with an empty `next_actions`:

| refusal | count |
|---|---:|
| `claim_stale` | 9 |
| `stage_claim_stale` | 7 |
| `actor_not_owner_or_editor` on `stage.recover` | 6 |
| `actor_not_assignee` | 6 |
| **total** | **28** |

The loop repeated identically 6 times:

```
stage.claim    -> conflict / stage_claim_stale   (a stale claim exists)
stage.renew    -> invalid_transition / claim_stale
stage.recover  -> invalid_transition / actor_not_owner_or_editor
stage.release  -> ok
stage.claim    -> ok
stage.submit   -> ok
```

2–4 failed calls and 10–35 s per loop. The skill documents `release`, but the
error JSON never does.

## Change

Populate `next_actions` at the refusal sites:

- holder + stale claim:
  `{"code":"stage-release","hint":"you hold the claim: olor stage release <STAGE> --claim-id <CLAIM> --generation <G> ... then olor stage claim ..."}`
- non-holder recover: name the owner/editor path; do not suggest `recover`.
- `actor_not_assignee`: `{"code":"stage-assign","hint":"olor stage assign <STAGE> --assignee <you> --expected-stage-version <V> ..."}`
- `actor_not_owner_or_editor` on defer: name the effective approver path.

Align `integrations/skills/olorin/SKILL.md` section 6 (the `claim_stale` row)
with section 5 (`release ... then claim`).

## Acceptance

- `tests/phase3_cli.rs`: expired claim + `stage submit` →
  `error.next_actions[0].code == "stage-release"`.
- `tests/phase3_claims.rs`: `actor_not_assignee` carries `stage-assign`;
  non-holder recover names the owner/editor.
- A test fails on today's tree (empty array) and passes after.

## Out of scope

Changing the permission model; auto-recovering claims.
