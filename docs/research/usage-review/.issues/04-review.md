## Context

A reviewer can only accept or reject an attempt. When a required stage has no
attempt yet, the reviewer cannot accept it, and `stage.defer` is gated by
graph-edit permission (`actor_not_owner_or_editor`).

In one episode the reviewer hit 3 refusals and spent up to 280 s in polling until
the owner claimed and submitted.

## Change

- Allow the effective approver to `defer` a stage with no attempt (reason
  required, reversible, no DAG change), or add `stage reject --reason` for
  attempt-less stages.
- Reviewer playbook: `stage show` is the attempt view; do not call `stage defer`
  unless owner/editor; wait on `gate` or ask the owner.
- Keep graph-edit permission for add/remove/depends/assign/supersede.

## Acceptance

- Effective approver defers an un-attempted stage → exit 0; a non-approver → exit 5.
- Graph edit by the approver still refuses.
- A grep check pins the reviewer playbook line.

## Out of scope

Changing who may accept/reject; auto-submitting an attempt.
