# Olorin vs T3 threads — what the data says (post-0.3.0)

**Window:** 2026-12-01T21:21:51Z (v0.3.0 merge) → 2026-12-07T22:30Z.
**Environments:** desktop = Olorin 0.3.0 / schema v6; fleet = Olorin **0.2.0** /
schema v5. Fleet never received 0.3.0; the two are never summed.
**Method:** frozen ledger snapshots + telemetry JSONL from both machines, T3
thread stores on both machines, and a docs/tool-surface matrix. Every number has
a runnable query in `queries/`. This file is the synthesis; the five reports hold
the detail and the limits.

## Answer

1. **T3 threads are the real unit of work; Olorin is a side ledger.** Of the live
   threads created in the window, **43/92 (46.7%) desktop** and **136/260 (52.3%)
   fleet** never invoke `olor` at all. Those threads still ran commands and
   turns — the absence is a choice, not an empty container.
2. **0.3.0 turned `olor` into a stop oracle.** On desktop, `gate` is **724 of
   1,659 commands (43.6%)**, p50 9 ms, and refused a stop **78 times (12.3% of
   deliberate calls; 36% on 12-07)**. Fleet, still 0.2.0, has **0 gate calls
   ever**.
3. **Half the work has only the thread as its durable record.** Where Olorin is
   used, it is mostly `stage` lifecycle plus `status` polling; `gate` is the one
   verb with no T3 equivalent.
4. **The dominant friction is argument-shaped, not state-machine-shaped.** In
   window, **82/125 (66%) of desktop errors** and **96/169 (57%) of fleet errors**
   are clap parse errors that never reach the ledger. `stage` / `stage show` /
   `evidence list` alone account for ~94 of them.
5. **0.3.0's proof enforcement is the largest behavioural delta.** Desktop has
   **0/64 in-window accepted attempts without evidence** (the only 2 all-time
exceptions are pre-window waivers); fleet has **45/134 (33.6%)** accepted attempts
with zero evidence and 67/183 all-time.
6. **Most v6 additions are still unused.** Optional stages: **0/378 all-time**;
   worktree bindings: **0 desktop, 0 all-time**; real waivers: **0**. Used:
   12 external blockers, 4 review rejections, 2 deferrals, 34 evidence artifacts.

## Adoption at a glance

| metric | desktop 0.3.0 | fleet 0.2.0 |
|---|---:|---:|
| threads created / live in window | 133 / 92 | 274 / 260 |
| live threads that ran `olor` | 49 (53.3%) | 124 (47.7%) |
| live threads with only the thread record | 43 (46.7%) | 136 (52.3%) |
| threads with a PR link | 4 (4.3%) | 6 (2.3%) |
| T3 command executions | 5,976 | 20,154 |
| `olor` commands | 1,659 | 1,915 |
| `gate` calls | 724 | 0 |
| errors / events | 125 / 1,953 (6.4%) | 169 / 2,353 (7.2%) |
| parse errors | 82 (66% of errors) | 96 (57%) |
| accepted attempts without evidence | 0 / 64 | 45 / 134 (33.6%) |

Fresh ledger work in the window: desktop 13 work items, 21 tasks, 80 stages, 90
attempts, 159 evidence, 5 findings — **all real projects, 0 Olorin dogfood**.
Fleet: 11 work items, 33 tasks, 155 stages, 186 attempts, 376 evidence, 19
findings. The last Olorin-dogfood closure was 2026-12-01 19:20Z, two hours before
the window.

## What 0.3.0 changed (desktop 0.2.0 → 0.3.0 mix)

`worktree.inspect` 48.4% → 1.2% of commands; `gate` 0.4% → 43.6%; `evidence.add`
2.5% → 7.3%; `task.list` 5.1% → 0.5%. The binary moved from "poll worktrees and
list tasks" to "decide whether the turn may stop, then settle stages". Caveat:
the 0.2.0 side is polluted by a scripted benchmark (48.4% of its commands were
`worktree.inspect` probes); the noise-free comparison is in
[02-invocations.md](02-invocations.md) §2.

## Friction, rooted

| pattern | evidence | root cause |
|---|---|---|
| 178 parse errors in window | `stage` bare/unknown 43; `stage show` 38; `evidence list` 14; unknown verb 22 | 51-verb/320-flag CLI; ids required where an agent holds a stage, not an attempt |
| stale-claim loop, 6/6 identical | 9 `claim_stale` + 7 `stage_claim_stale` + 6 recover refusals | `next_actions: []` on every error; `recover` excludes the holder; `release` (the working verb) is never suggested |
| reviewer dead-end | 3 `stage.defer` refusals; up to 280 s of polling | effective approver cannot settle an attempt-less stage; reviewer playbook says `stage.defer` |
| phantom assignees | 7 role-name assignments; 5 `actor_not_assignee`; 21 s detour | skill example uses role names (`coordinator`, `verifier`, `cadu`), not live actors |
| stuck state invisible | 8 reviews pending 2.2–7.1 d; 41/44 fleet findings open >3 d; 67/183 accepted attempts without evidence | `status` reports stale claims (holder + `claim_age_ms`, #5) but not review age, evidence coverage or finding age |
| parse errors undiagnosable | `argv_hint` keeps leading tokens only; actor null on 100% of parse errors | telemetry does not record the failing flag or a parse-error origin |

## Olorin vs T3: overlap and gaps

- **15/39 capabilities are recorded twice**: title, run outcome vs stage outcome,
  PR link, settle vs closure, handoff text, assignee vs child thread, defer vs
  snooze. Each pair can drift with no error.
- **T3 owns process liveness**: interrupt, queue/steer, schedule, context
  transfer, cost, multi-machine, previews — none of which Olorin should build.
- **Olorin owns judgment**: claim fencing, evidence, approver verdict, findings,
  the pre-stop gate — none of which T3 records.
- **T3 does not answer "what did this work land?"**: its PR-link projection table
  has **0 rows** on both environments; only 4/133 and 6/274 threads carry a PR in
  their payload. Olorin's `ref`/evidence chain is the candidate, but nothing joins
  an attempt to a T3 thread today.
- **Neither covers** artifact integrity re-check or cross-machine claim fencing.

## Ranked improvements

### P0 — cheap, measured, no schema churn

1. **Make stuck work actionable in `status`.** `status` already exposes stale
   claims (`stage_counts.stale`, `active_tasks[].stale_stage_ids`, per-stage
   `holder`/`claim_age_ms`, #5), so do not re-add them. Add
   `workflow.pending_reviews{count,oldest_age_ms}`,
   `workflow.evidence_coverage{accepted_attempts,with_evidence,waived}`, and
   finding age alongside the existing count. Evidence: 8 pending reviews
   (2.2–7.1 d), 67/183 accepted attempts without evidence, 41/44 open findings
   older than 3 d. Test: fixture with one pending review and one waived attempt
   exposes both keys.
2. **Populate `next_actions` on claim/assignment/review refusals.** `claim_stale`,
   `stage_claim_stale`, `actor_not_owner_or_editor` (recover), and
   `actor_not_assignee` are 28 errors across 6 identical loops. Return the exact
   `stage release … then claim` / `stage assign …` hint; align
   `integrations/skills/olorin/SKILL.md` §6 with §5. Test: expired holder submits,
   error carries `stage-release`.
3. **Fix the CLI grammar that agents actually hit.** `evidence list --stage/--task`
   (14 parse errors); semantic tips for unknown verbs (`attempt show` → `stage
   show`, never `gate`; 22 errors); a clearer message when `stage show` lacks an
   id. These are 178 parse errors / 66% of desktop errors. Test:
   `olor evidence list --stage <id>` exits 0; `olor attempt show` names
   `stage show`.
4. **Unblock the reviewer path.** Let the effective approver `stage defer` a stage
   with no attempt (3 refusals, 280 s polling), and state in the reviewer playbook
   that `stage show` is the attempt view and `stage defer` is editor-only. Test:
   effective approver defers an un-attempted stage; exits 0.
5. **Docs truth pass.** 8 contradictions: spec §1 says harness integrations are
   out of scope while `integrations/pi/` ships; README says reads "never write"
   while telemetry appends a line per invocation; `DESIGN.md` still says 50
   subcommands / 0.2.0; architecture still says "awaiting plan approval". S cost.

### P1 — next

6. **Upgrade fleet to 0.3.0 and measure.** Fleet is 0.2.0/v5 with 2,353 events in
   the window, 0 gate calls, 33.6% accepted attempts without evidence, 8 stuck
   reviews. The migration v5→v6 is additive; the expected effect is the 0→1 of the
   gate and proof enforcement, not a new feature. Verify with the same telemetry
   split (`olor_version`).
7. **Join the two ledgers.** Require one write per attempt:
   `olor ref add --attempt <ATT> --system t3 --url <thread-link>`, and use
   `--session <childThreadId>` for delegated writes. One title rule (thread title
   = task title), PR URLs go to `ref`, never `evidence`. Evidence: 7 duplicated
   facts; T3 PR table empty; 0 join today. Test: `task show` returns the thread
   ref for an attempt.
8. **Make the gate observable.** Telemetry records only its exit code: 724 calls,
   78 refusals, **0/724 with `--actor`**. Record decision codes and runnable
   stage ids (counts at minimum) and pass `--actor` in the Pi adapter; 0
   attributed calls suggests the adapter is not actually wired on this machine.
   Test: a gate refusal writes `decision` + `runnable` in the event.

### P2 — trim or decide

9. **Stop carrying dead surface.** Optional stages 0/378 all-time; worktree
   bindings 0 desktop (1 fleet in window, 4 all-time); real waivers 0. Either wire
   worktree binding into the skill (a bound worktree is what makes attempt→PR
   traceable) or remove it from the docs; do not add more bookkeeping.
10. **Decide who owns PR/CI state.** T3's link table is empty and Olorin's refs
    are opaque. Pick one: either T3 links PRs and Olorin consumes the ref, or
    Olorin declares PR state out of scope and stops inviting pasted URLs.

## Limits

- The observer is part of the system: both T3 databases are live; item/run counts
  drift a few tenths of a percent between reads. Thread counts reconcile exactly.
- Fleet and desktop are different versions and different operators; the
  evidence-discipline contrast is confounded, not causal.
- Parse-error causes are inferred: telemetry drops the offending argv and actor.
  The 0.39% transcript coverage (17 `olor` shell invocations) bounds replay.
- Deleted T3 threads are tombstones (0 runs/items); their prior content is
  unrecoverable. Fleet "thread age" is a backfill artifact (222 rows share one
  timestamp).

## Artifacts

| file | content |
|---|---|
| [01-ledger.md](01-ledger.md) | adoption, completion, evidence, findings, overhead (both ledgers) |
| [02-invocations.md](02-invocations.md) | telemetry: verbs, errors, gate, noise, latency |
| [03-threads.md](03-threads.md) | T3 threads, runs, links, Olorin usage inside threads |
| [04-matrix.md](04-matrix.md) | 39-capability matrix, 7 duplicated facts, 12 candidates |
| [05-friction.md](05-friction.md) | error recount, 5 episodes, 10 fixes with tests |
| [queries/](queries/) | every SQL/shell query behind the numbers |
