---
name: olorin
description: Use olor for multi-step or multi-agent work, task/stage DAGs, deferrals and blockers, evidence-backed review, and pre-stop status checks.
---

# Olorin (`olor`)

Olorin v0.4 uses Schema v7. `olor` records work and validates transitions. It does not run agents or choose the next step. Read state, choose an allowed transition, and write it with a unique idempotency key.

## Envelope and exit codes

Success JSON stores payload in `.result`, never `.data`. Failure JSON stores details in `.error`. Read `error.next_actions` before retrying.

Exit codes: `0` success; `2` usage; `3` not found; `4` conflict or ambiguous; `5` invalid transition; `6` storage, migration, schema, or persisted-data error; `7` not implemented; `8` internal error; `10` runnable work remains (`olor gate` only, inside a success envelope). `status` can report unavailable storage as a successful read with exit 0.

## 1. Orientation and auto-registration

Start with the read-only status check:

```sh
olor status --path .
```

This check is also the entire Olorin workflow for questions and trivial edits. For two or more deliverables, delegation, or multi-step validation, register the repository and create a work item before editing:

```sh
olor repo register --path . --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor work create --title "<objective>" --repository <REPO> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
```

Use the `repository.id` from status or register as `<REPO>`, and the returned work item id as `<WORK>`. Review history with `olor task list --work <WORK>` and `olor work show <WORK>`. They show completed and open work. Never lose track of done or remaining.

### Reading state: scope and pages

List verbs resolve the same repository `status` does, from `--path` (default `.`): `work list`, `task list` and `finding list` return only that repository's rows and report `scope: "repository"` plus `repository_id`. Widen with `--all-repositories` (`scope: "global"`), or target another project with `--repository <ID>`, which wins over both. An explicit entity filter (`--work`, `--task`, `--stage`) is never narrowed by the implicit scope — it answers with `scope: "global"` so a work item of another repository is not silently reported as empty.

Reads are paged. `--limit` defaults to 50 and accepts 1–200; `next_cursor` continues a listing and `has_more` says whether one exists. Cursors are opaque and bound to the scope they were minted in: replaying one under another repository is a `usage` error, not a silent jump.

`olor status` keeps the aggregate counters complete (`stage_counts`, `unresolved_findings`) while `active_tasks` is a single page — `active_tasks_total` gives the real count and `active_tasks_has_more` says whether the page was cut, so never conclude "nothing remains" from the array alone.

After upgrading the binary, `olor migrate` upgrades an existing state file in place and reports `{applied, from, to}`. `make install` runs it; a read never migrates. On a fresh machine it answers `storage_not_initialized` and creates nothing.

## 2. Orchestrator and coordinator playbook

The coordinator owns the graph, claims, evidence, submissions, and task closure by default. The Graph Engineering loop is plan the DAG, execute stages, attach evidence, review, reconcile new work, and check status. Repeat it until the pre-stop gate passes.

### Step A. Decompose the work as one batch DAG

Before the first edit, model every requested deliverable and engineering gate as a stage. Mark gates `required: true`. Create the task and graph atomically:

```sh
olor task create --work <WORK> --title "<objective>" --approver reviewer --graph-json '<JSON>' --idempotency-key <KEY> --actor <HARNESS>-coordinator --harness <HARNESS> --session <SESSION>
```

For stdin, use `--graph-file -`. For an existing task, add stages and edges with `olor stage graph apply --task <TASK> --expected-task-version <N> --json '<JSON>' --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>`.

Add `depends_on` edges only when a later stage consumes an earlier stage's output or contract. Keep independent work unconnected so workers can run in parallel. Include a required `commit` stage only when the request or repository policy calls for a commit. Exploratory work does not imply permission to commit.

Canonical graph shapes:

- **Feature or refactor:** `contract` precedes parallel `slice-a` and `slice-b` (each with an `assignee`), then `integrate`, then `verify` (`approver: reviewer`), then `commit` when required.
- **Bug fix:** `reproduce` (red evidence) precedes `fix` (green evidence), then `verify` (`approver: reviewer`).
- **Spike or arena:** parallel optional options; once chosen, run `olor stage supersede <STAGE> --title "<implementation>" --required --expected-task-version <N> --expected-stage-version <M> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>` to replace the selected stage.

For graph JSON, each stage has a unique `key`, `title`, `required`, and optional `description`, `assignee`, `approver`, and `depends_on`. See `references/commands.md` for the exact graph schema.

### Step B. Assign ledger ownership and delegate

The coordinator creates the DAG, runs `stage claim`, adds evidence, submits stages, and completes the task using validated worker output. Give a worker `stage_id` and `claim_id` only when a long-running subagent must renew or record its own claim.

Use a consistent agent actor such as `<harness>-coordinator` or `reviewer`, never a human username. Every write requires `--idempotency-key` plus `--actor`, `--harness`, and `--session` (from flags or `OLOR_ACTOR`, `OLOR_HARNESS`, `OLOR_SESSION`; missing or blank values fail with `usage` / exit 2 before opening storage). Never impersonate another actor to pass an authority check.

Delegate each independent slice separately. Every dispatch must include these three rules:

1. Use a fresh context window.
2. The literal first line is `You are a subagent. Don't run memo. Read ~/.agents/worker.md first.`
3. Give a closed file scope, keep shell stdout below 12 KB per command, and state a verifiable completion criterion.

### Step C. Require evidence and independent review

Run deterministic checks such as lint, build, and tests. Add concrete evidence to the attempt before submitting success:

```sh
olor evidence add --attempt <ATT> --batch-json '[{"kind":"test","inline":"<command, exit status, and result>"}]' --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor stage submit <STAGE> --claim-id <CLAIM> --generation <G> --outcome succeeded --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
```

Single evidence uses `--kind <KIND>` and one of `--inline <TEXT>`, `--ref <TEXT>`, or `--artifact <URI> --sha256 <HEX>`. Before `succeeded`, attach concrete artifact evidence (a real frame, measurement, or artifact URI with digest), not merely a claim that a check passed. If evidence genuinely cannot be produced, use `stage submit --outcome succeeded --no-evidence --reason "..."` to record the waiver. Evidence added after task closure is marked late; defects discovered then belong on a finding.

Never use `--self-accept` on non-trivial code, infrastructure, or validation stages. With `--approver reviewer`, Olorin refuses the whole call with `actor_not_approver`: nothing is submitted, the claim stays open and the attempt stays `active`. Submit again without `--self-accept` and let the approver decide.

Dispatch an independent reviewer from a different model family. The reviewer inspects `olor evidence list --attempt <ATT>`, the actual diff, and test outputs. The reviewer then runs one of:

```sh
olor stage accept <STAGE> --attempt <ATT> --reason "<review result>" --idempotency-key <KEY> --actor reviewer --harness <HARNESS> --session <SESSION>
olor stage reject <STAGE> --attempt <ATT> --reason "<specific gap>" --idempotency-key <KEY> --actor reviewer --harness <HARNESS> --session <SESSION>
```

After two or three rejections on the same stage, stop retrying. Use `stage supersede` or `finding add`, then replan.

Before `stage release` or `stage transfer`, record a handoff:

```sh
olor evidence add --attempt <ATT> --kind handoff --inline "<done, changed files, last check, next step>" --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
```

### Step D. Handle the three waiting states

- `blocked_by_dependencies` means a DAG predecessor is not accepted. Continue eligible peer stages.
- `externally_blocked` means a human or external action is needed. Submit only with `--blocker-class external`, a specific `--reason`, and a distinct `--unblock-action` describing the exact action needed:

  ```sh
  olor stage submit <STAGE> --claim-id <CLAIM> --generation <G> --outcome blocked --blocker-class external --reason "<blocker>" --unblock-action "<exact user action>" --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
  ```

  `deprioritized` must use `stage defer`; `failed` must use `--outcome failed`. The stage becomes ineligible. Resume only after the blocker clears, with `olor stage claim <STAGE> --resume-blocked --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>`.
- `deferred` means temporary deprioritization, or "agora não". Defer a stage with `olor stage defer <STAGE> --reason "<why>" --expected-stage-version <N> (--snooze-ms <MS> | --until <RFC3339>) [--claim-id <CLAIM> --generation <G>]`. Defer a task with `olor task defer <TASK> --reason "<why>" --expected-version <N> (--snooze-ms <MS> | --until <RFC3339>)`. Add write attribution and a unique key to either command. Snoozes expire by clock on read. Resume early with `stage resume`, `task resume`, or claim with `--resume-deferred`. Required deferred stages still block task completion.

Never mark unfinished self-runnable work blocked or deferred.

### Step E. Reconcile new work and pass the pre-stop gate

When integration, tests, or review finds a defect or missing work, add required stages with `olor stage graph apply`. Reference existing `stage_<uuid>` values in `depends_on` where a new stage consumes existing work. Do not leave required gaps in prose. Put out-of-scope issues in `olor finding add --repository <REPO> --title "<issue>" --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>`; filter them with `olor finding list --work <WORK>`, `--task <TASK>`, or `--stage <STAGE>`.

Before stopping, re-read `olor status --path .` (optionally with `--work <WORK> --owner <ACTOR>`) and run `olor gate --path .` (pass `--actor <ACTOR>` or set `OLOR_ACTOR` when holding claims). Exit 10 means runnable work remains — continue while any `eligible`, `submitted`, or `stale` stages (or your own live claim) remain. Complete the task with `olor task complete <TASK> --expected-version <N> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>` only when every required stage is accepted with evidence (or an explicit `--no-evidence` waiver) and no newly discovered work remains. Exit 0 is the only valid stop: every remaining open stage is `deferred` with `until_ms`, `externally_blocked` with `unblock_action`, `blocked_by_dependencies` through a chain that ends in one of those checkable states, or held under a peer's live claim. Do not fabricate a deferral on a transitively blocked stage just to satisfy the rule. Surface each blocker and the exact user action needed.

## 3. Worker

Use this playbook when the kickoff assigns a stage and claim directly. Read eligible stages with `olor task show <TASK>`, claim only an id in `result.eligible_stage_ids`, and keep the returned claim id and generation as the fencing pair.

```sh
olor stage claim <STAGE> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor stage renew <STAGE> --claim-id <CLAIM> --generation <G> --lease-ms 1800000 --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor evidence add --attempt <ATT> --kind log --ref <PATH-OR-URL> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor stage submit <STAGE> --claim-id <CLAIM> --generation <G> --outcome succeeded --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
```

Renew only when work may outlive the lease. Report out-of-scope issues with `olor finding add --repository <REPO> --title "<issue>" --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>` and valid origin flags. Do not claim an ineligible stage or edit a submitted attempt.

## 4. Reviewer and approver

Read `olor stage show <STAGE>` for the effective approver and attempts, then `olor evidence list --attempt <ATT>`. Verify the evidence against the diff and the check output. Accept or reject as the effective approver. Approval does not grant edit authority. Accept and reject apply only to attempts pending review.

## 5. Recovery and handoff

- Use `olor stage release <STAGE> --claim-id <CLAIM> --generation <G> --reason "<reason>" --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>` to release a live claim without an outcome.
- Use `olor stage recover <STAGE> --claim-id <CLAIM> --generation <G> --reason "<reason>" --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>` only for a stale lease, as owner or editor.
- Use `olor stage transfer <STAGE> --claim-id <CLAIM> --generation <G> --to <ACTOR> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>` for an explicit handoff. The recipient gets a new fencing pair.
- Resume deferrals with `olor stage resume <STAGE> --expected-stage-version <N> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>` or `olor task resume <TASK> --expected-version <N> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>`. To claim a deferred stage directly, use `--resume-deferred`. To resume an external blocker, use `--resume-blocked` only after it clears.
- Before release or transfer, attach handoff evidence as described in Step C.

### When a claim has expired

`olor status` reports `holder`, `claim_age_ms` and `claim_expires_at_ms` for every claimed stage, and `stale_stage_ids` for the ones whose lease ran out. Read who holds it and for how long before deciding — an expired lease held by a peer who is still working is not the same thing as one abandoned two days ago.

Three cases, three different actions:

- **You are the holder and the lease expired.** `renew` is refused in that state. `recover` is not yours to call: release with `olor stage release <STAGE> --claim-id <CLAIM> --generation <G> --reason "<why the work stopped>" …`, then claim again with a fresh fencing pair.
- **You are neither owner nor editor.** There is no command for you. Escalate: name the stage id, its holder, the age from `status`, and the exact action the owner has to take (`stage recover` for that claim, or `stage transfer` to hand it to you).
- **The stage is required and its holder is gone.** Do not wait and do not treat it as background noise. That is a blocker: report it with the stage id and the holder, and say what happens if nobody acts.

## 6. Error recovery

| Exit | Reason | Action |
|---|---|---|
| 2 | `usage` | Read the message. Correct the flag, value, id, or path. Never retry blindly. |
| 3 | `not_found` | Re-read status or the parent record. Never invent an id. |
| 4 | `stale_version` | Re-read with `task show` or `stage show`, then use the current version. |
| 4 | `claim_fenced` | Stop work. Re-read the stage and claim fresh only if allowed. |
| 4 | `stage_already_claimed`, `stage_claim_stale` | Do not fight the claim. Pick eligible work or have an owner/editor recover a stale claim. |
| 4 | `stage_pending_review` | Wait for the approver. |
| 4 | Idempotency conflict | Reuse the same key only for the exact same request. Use a new key for new intent. |
| 5 | `task_closed` | Create a new task. |
| 5 | `dependencies_unmet`, `required_stages_incomplete` | Wait for predecessors or update the graph as owner/editor. |
| 5 | `stage_externally_blocked`, `stage_deferred`, `task_deferred` | Clear the external blocker or resume the deferral using the documented transition. |
| 5 | `task_has_open_claims` | Resolve open claims before deferring the task. |
| 5 | `defer_until_in_past` | Supply a future RFC3339 time or positive snooze duration. |
| 5 | `claim_stale` | Re-claim or have an owner/editor recover the stale claim. The old attempt cannot be submitted. |
| 5 | `actor_not_owner`, `actor_not_owner_or_editor`, `actor_not_approver`, `actor_not_assignee`, `actor_not_claim_holder`, `actor_not_holder_or_editor` | Do not spoof the actor. Hand off or ask the authorized actor. |
| 6 | `missing` | Register the repository or accept that no state is recorded. |
| 6 | `migration_required`, `schema_too_new` | Use the matching `olor` build. Do not delete the state file. |
| 8 | `internal` | Report the command, JSON error, and exit code. Do not loop. |

## 7. Idempotency and attribution

Every write requires `--idempotency-key <KEY>` plus complete attribution (`--actor <NAME>`, `--harness <ID>`, and `--session <ID>`), resolved from flags or `OLOR_ACTOR`, `OLOR_HARNESS`, and `OLOR_SESSION`. Missing or blank values are refused with `usage` (exit 2) before opening storage. A key is bound to the command and request bytes. The same key and same request replays the result; a changed request needs a new key. Use a stable key per intended action, including claim generation or attempt where relevant.

`--actor` determines owner, editor, assignee, claim-holder, and approver checks. Never pass an actor you are not. Read verbs take no key or attribution and never write ledger state (`olor gate --actor` is the one read-verb exception: a filter for whose live claims hold the turn, also reading `OLOR_ACTOR`); the local telemetry writer still appends one event to `<state_root>/olorin-telemetry/events.jsonl` unless `OLOR_TELEMETRY=0` disables it.

## 8. Solo trivial shortcut

Use this only for a single trivial step with no review or delegation. Otherwise use the coordinator workflow.

```sh
olor task create --work <WORK> --title "<what>" --simple --claim --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor evidence add --attempt <ATT> --kind test --inline "<command, exit status, and result>" --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor stage submit <STAGE> --claim-id <CLAIM> --generation <G> --outcome succeeded --self-accept --complete-task --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
```

`--self-accept` is valid only when the actor is the effective approver. Evidence (via `olor evidence add`) or an explicit waiver (`--no-evidence --reason "..."` on `stage submit`) is mandatory for `--outcome succeeded`.

## 9. Verification workflow

Verification is opt-in. Declare verifiers under `[verifiers.<key>]` in `.olorin/config.toml`, then run them only with `olor verify run <VERIFIER> --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>`. This is the one verb that launches a subprocess; the command runs with **your** caller privileges, so treat it as observed execution, not a sandbox. `gate` and `status` never fingerprint the tree and never spawn; `stage submit` / `stage accept` fingerprint only when the task policy snapshot requires verifiers, and never spawn anything.

```sh
olor verify run <VERIFIER> --path . --idempotency-key <KEY> --actor <ACTOR> --harness <HARNESS> --session <SESSION>
olor verify show <VRUN_ID> --path .
```

- Read `result.verification_run.outcome` and `.eligibility`. `valid` needs equal pre/post fingerprints, a complete report and a live fence; a tree edited during the run is `stale`, a changed/expired/transferred claim is `stale_fence`, and a cap/unparseable/missing artifact is `ineligible`.
- A recorded `failed`, `timeout` or `unsupported` is a successful command (`ok:true`, exit 0) and a real result; do not retry the same command blindly.
- A `running` row whose recorded pid is provably absent is reported as `orphaned`. Olorin never mutates or cleans it up on a read.
- **After `stale`, `stale_fence` or `orphaned`, use a new idempotency key** for a new observation. Reusing the old key reports the old run and never respawns.
- Imported observations (`verify import`) are `point_in_time_import` evidence and claim no snapshot isolation. A complete fresh failing run is still `valid`; policy decides whether it blocks.
- `stage submit` / `stage accept` evaluate policy from persisted runs; they fingerprint only when the task policy snapshot requires verifiers, and never spawn. When a required verifier is missing, stale or failing, the transition is refused with `details.reason` and `details.verification[]`.

## 10. Command reference

`references/commands.md` documents all 65 leaf subcommands, required flags, graph schema, versions, and result fields. Use it when composing any command.
