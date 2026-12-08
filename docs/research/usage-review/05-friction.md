# 05 — Friction forensics (Olorin 0.3.0, post-window)

Owner: friction forensics lane. Read-only study; no ledger writes, no CLI write verbs.
Window: `2026-12-01T21:21:51Z` (`1796160111000`) → snapshot freeze `2026-12-07T22:17:41Z`
(`1796681861000`). Every number below is produced by a numbered query in
`queries/05-friction.sh` (`bash queries/05-friction.sh q1 q2 …`, or no argument for
all 30 of them; ~1 s, exit 0).

Labels: **[obs]** = read directly from the data; **[inf]** = my judgement on top of
observed facts. `0` and `unknown` are kept distinct.

---

## 0. Answer first

1. **The error mix is dominated by argument-shaped friction, not state-machine
   friction.** In-window: desktop 125 errors / 1953 events (6.4 %), fleet 169 / 2353
   (7.2 %). Of those, **82/125 (66 %)** and **96/169 (57 %)** are clap parse errors
   (exit 2) that never reached the ledger at all — they are *typing* errors against a
   51-command, 320-flag surface. [obs, `q26`, `q3`, `q18`]
2. **The single largest root-caused cost is a missing pointer in the error JSON.**
   `next_actions` is empty on essentially every `OlorError` (3 construction sites in
   the whole crate); `claim_stale`/`stage_claim_stale` never mentions
   `olor stage release`, which is what actually unblocks the caller in **6/6**
   in-window recovery loops. [obs, `q18`, `q23`]
3. **State-side, the ledger is healthy where 0.3.0 enforces proof and thin where it
   does not.** Desktop: 0 pending reviews, 0 completed task with a missing required
   attempt, 2/86 accepted attempts without evidence (both explicitly waived).
   Fleet (0.2.0): 8 reviews stuck (oldest 7.1 days), 2/60 completed tasks with no
   accepted attempt on a required stage, 67/183 accepted attempts with **zero**
   evidence. [obs, `q9`–`q14`]

---

## 1. Recount (authoritative)

The brief's totals are **all-time**, not in-window. My recount matches them exactly;
the window column is what the study may cite as post-0.3.0 behaviour. [`q1`]

| env | code | all-time | in-window | brief | match |
|---|---|---:|---:|---:|:--:|
| desktop (0.3.0, v6) | usage | 231 | 100 | 231 | ✅ |
| | storage | 201 | **0** | 201 | ✅ |
| | invalid_transition | 29 | 19 | 29 | ✅ |
| | conflict | 10 | 5 | 10 | ✅ |
| | migration_required | 4 | **0** | 4 | ✅ |
| | schema_too_new | 2 | **0** | 2 | ✅ |
| | not_found | 1 | 1 | 1 | ✅ |
| | **total** | **478** | **125** | | |
| fleet (0.2.0, v5) | usage | 163 | 115 | 163 | ✅ |
| | invalid_transition | 38 | 35 | 38 | ✅ |
| | conflict | 15 | 14 | 15 | ✅ |
| | not_found | 7 | 5 | 7 | ✅ |
| | storage | 1 | **0** | 1 | ✅ |
| | **total** | **224** | **169** | | |

Why the difference matters: **the biggest all-time desktop cluster (storage, 201 of 478)
and the whole version-skew group are pre-window.**

- 201 `storage` errors: 186 are `worktree.inspect` / `git_unavailable`, all before
  `2026-12-01T21:21:51Z`; the remaining 15 (`cannot_open` 6, `missing` 5,
  `schema_collision` 2, `foreign_schema` 1, `schema_incomplete` 1) are also pre-window.
  [`q2`, `q4`]
- 4 `migration_required` + 2 `schema_too_new` are all `0.2.0` runs on 2026-11-27/11-30,
  i.e. the 0.1→0.2 upgrade wave, not 0.3.0. [`q2`]
- Fleet's window is 100 % `0.2.0` (2353/2353 events); desktop's is 100 % `0.3.0`
  (1953/1953). No environment mixes versions inside the window. [`q0`]

---

## 2. Test noise vs agent use

**Verdict: the storage/`worktree.inspect` burst is test noise, and it is entirely
outside the study window.** [`q4`, `q21`]

| fact | value |
|---|---|
| `worktree.inspect` calls / storage failures / successes (desktop) | 372 / 186 / 186 |
| failure immediately followed (<2 s) by a success | 185 of 186 |
| median fail→success gap | 22 ms |
| failures inside the window | **0** |
| fixture actors (`a`, `s`, `demo`, `smoke`, `test`, `tester`, `lab-tester`) | 612 events, all 0.1.0/0.2.0, 597 on 2026-11-27, **0 in window** |

A 50 % failure rate on the same verb, each failure 22 ms before a success, with no
actor and no session, is a deterministic harness, not a user. Same for the 2026-11-27
19:00–21:10 block: 145 errors in 1065 events, dominated by actor `a` (522 events),
`smoke` (37), `s` (5) — fixture identities. [`q21`]

Inside the window every actor is a real one (`pi-coordinator`, `reviewer`,
`pi-implementation`, `antigravity-coordinator`, `pi-research`, `pi-worker`, …) and
fixture-actor events are 0. [obs, `q21`]

Caveat: parse errors carry `actor: null` **by construction** (clap fails before
attribution is resolved), so the actor column cannot separate agent from harness for
that class — inside the window I lean agent because the surrounding non-parse events
in the same second are real actors. [inf, `q5`]

---

## 3. Top patterns (in-window, with samples)

`q2w` ranks clusters; `q20` pins the sample `ts_ms` the brief asks for.

### Desktop (0.3.0), 125 errors

| # | command / argv | error_reason | n | version | sample `ts_ms` (UTC) | who |
|---|---|---|---:|---|---|---|
| 1 | `stage` (bare/unknown 2nd token) | – (parse) | 30 | 0.3.0 | `1796236758712` (12-02 18:39:18) | agent |
| 2 | `stage show` | – (parse) | 21 | 0.3.0 | `1796227524638` (12-02 16:05:24) | agent |
| 3 | `evidence list` | – (parse) | 14 | 0.3.0 | `1796259641273` (12-03 01:00:41) | agent |
| 4 | `task.create` | – (runtime usage) | 6 | 0.3.0 | `1796229634781` (12-02 16:40:34) | agent |
| 5 | `evidence.add` | – (runtime usage) | 6 | 0.3.0 | `1796319655369` (12-03 17:40:55) | agent |
| 6 | unknown top-level verb | – (parse) | 5 | 0.3.0 | `1796227524641` (12-02 16:05:24) | agent (1 confirmed `attempt show`) |
| 7 | `stage.claim` | `actor_not_assignee` | 5 | 0.3.0 | `1796259624219` (12-03 01:00:24) | agent |
| 8 | `stage.defer` | `actor_not_owner_or_editor` | 3 | 0.3.0 | `1796664215149` (12-07 17:23:35) | agent (reviewer role) |
| 9 | `stage.submit` | `evidence_required` | 2 | 0.3.0 | `1796319649081` (12-03 17:40:49) | agent |
| 10 | `stage.defer` | `stage_pending_review` | 2 | 0.3.0 | `1796238169191` (12-02 19:02:49) | agent |

All-time cluster #1 on desktop is `worktree.inspect`/`git_unavailable` (186) — test
noise, 0 in window (§2). `migration_required` (4) and `schema_too_new` (2) never occur
in the window. [`q2`, `q4`]

### Fleet (0.2.0), 169 errors

| # | command / argv | error_reason | n | version | sample `ts_ms` (UTC) | who |
|---|---|---|---:|---|---|---|
| 1 | `stage show` | – (parse) | 17 | 0.2.0 | `1796162616752` (12-01 22:03:36) | agent |
| 2 | unknown top-level verb | – (parse) | 17 | 0.2.0 | `1796162805050` (12-01 22:06:45) | agent |
| 3 | `stage` (bare/unknown 2nd) | – (parse) | 13 | 0.2.0 | `1796163277922` (12-01 22:14:37) | agent |
| 4 | `stage claim` | – (parse) | 13 | 0.2.0 | `1796186031555` (12-02 04:33:51) | agent (template loop, §7 EP5) |
| 5 | `evidence.add` | – (runtime usage) | 10 | 0.2.0 | `1796186038184` (12-02 04:33:58) | agent (same loop) |
| 6 | `stage.submit` | `claim_stale` | 9 | 0.2.0 | `1796181368766` (12-02 03:16:08) | agent |
| 7 | `stage submit` | – (parse) | 8 | 0.2.0 | `1796186031511` (12-02 04:33:51) | agent (same loop) |
| 8 | `stage.accept` | – (4 parse + 4 runtime) | 8 | 0.2.0 | `1796186031514` (12-02 04:33:51) | agent (same loop) |
| 9 | `stage.claim` | `dependencies_unmet` | 7 | 0.2.0 | `1796186038051` (12-02 04:33:58) | agent |
| 10 | `stage.claim` | `stage_claim_stale` | 7 | 0.2.0 | `1796424745152` (12-04 22:52:25) | agent |
| 11 | `stage.recover` | `actor_not_owner_or_editor` | 6 | 0.2.0 | `1796424760826` (12-04 22:52:40) | agent |
| 12 | `evidence add` | – (parse) | 6 | 0.2.0 | `1796161926711` (12-01 21:52:06) | agent |

Repeat counts are real repeats: `stage claim` parse errors recur on 6 distinct days
(12-01 → 12-07), `stage.recover` refusals recur in the same 6 recovery loops (§7 EP3).

### Cost per error

For every in-window runtime error that carries a command, the next success of the
same command [`q6`]: desktop median **10.3 s** (p90 98.7 s, max 791.9 s), 35/43
recovered within 15 min, 8 never; fleet median **14.6 s** (p90 44.0 s, max 358.3 s),
63/73 recovered, 10 never. Parse errors are usually corrected faster (same-shape retry
within a second, e.g. 12-07 18:34:53 → 18:34:55) but cost an extra model round-trip,
which this data cannot price.

---

## 4. Root-cause hypotheses, tested

Each hypothesis below was checked, not assumed. Verdicts: **supported**, **refuted**,
**unverifiable**.

### H1. Test-suite noise explains the storage/worktree bursts — **supported, outside window**
See §2. 186/201 desktop `storage` errors are paired harness calls; 0 in window. [`q4`]

### H2. Missing actor/session is a usage-error driver — **supported for 0.2.0, unmeasurable for 0.3.0**
`v0.2.0` declares **zero** clap `env = "OLOR_*"` fallbacks; `v0.3.0` declares **106**
(`q17`). On 0.2.0 a write verb without an explicit `--actor` therefore fails as a
**clap parse error (exit 2)** before any domain logic, and the skill's "resolved from
flags or `OLOR_ACTOR`" statement is simply false for that build. Fleet shows 96 such
parse errors in-window vs desktop's 82, on a surface that is otherwise identical.

But 0.3.0 also has 82 parse errors, and parse errors record `actor: null` because
attribution never runs — so *how many* are missing-actor cases is **unknown** from
telemetry. This is a measurement defect in the telemetry, not just a CLI defect:
the event keeps `argv_hint` (grammar tokens only) but drops the failing flag.
[obs, `q3`, `q5`, `q17`]

### H3. Wrong flag order / wrong flag form — **unverifiable in aggregate, 1 confirmed instance**
Only **one** flag is global in 0.3.0: `--db-path` (`q18`). `--path` exists on 4 verbs
(`status`, `gate`, `migrate`, `repo register`) and nowhere else, so `olor repo list
--path .` is a parse error while `olor status --path .` is valid. 37 of 82 desktop
window parse errors sit on three read verbs (`stage show` 21, `evidence list` 14,
`task show` 2) — consistent with stray/renamed flags, e.g.
`evidence list --attempt-id` (clap: *"unexpected argument '--attempt-id' found — tip: a
similar argument exists: '--attempt'"*, reproduced locally on 0.3.0). One instance is
confirmed from a transcript: `olor attempt show att_…` — the verb does not exist (§7 EP1).
Aggregate attribution is **unknown**: `argv_hint` deliberately drops the offending
token. [obs for the mechanisms, inf for the split]

### H4. Stale file version / wrong ID form — **refuted for the window**
`migration_required` 4 and `schema_too_new` 2 are all 0.2.0 runs on 11-27/11-30, i.e.
a 0.2.0 binary meeting a v6 database during the upgrade; **0 in window**. ID-form
errors inside the window: exactly **1** (`stage.show` / `unknown_stage`, 12-07
18:33:03, recovered 8 s later with a valid id), which is not a pattern. [`q2`, `q20`]

### H5. Missing migration — **refuted**
No `migration_required` event inside the window on either environment; migration
friction belongs to the 0.2.0 upgrade week and was already handled (`olor migrate`
succeeds 11-27 21:27 after the `schema_too_new` at 21:27:04). [`q2`]

### H6. Duplicate idempotency key — **marginal**
`OlorError::idempotency_conflict` sets no `reason` detail, so an idempotency conflict
appears as `conflict` with `error_reason: null`: **2 events, both fleet**, 0 desktop
(0.9 % of fleet errors). Both receipts tables hold only unique keys (563/563 desktop,
1417/1417 fleet), so no duplicate key was ever persisted; replays of an identical
request are invisible in both telemetry and state. **Unknown**: replay volume. [`q27`, `q16`]

### H7. Evidence after closure — **refuted for the window**
`evidence.add`/`task_closed`: 3 events, all 2026-11-25/11-29 (pre-window), 0 in
window. [`q2`]

### H8. `stage.recover` misuse — **split by window; the in-window failure is a role asymmetry**
The 6 `stage.recover` **usage** errors cited in the kickoff are all one 12-second burst,
`2026-11-28T03:44:51Z`–`03:45:03Z`, across four actors (`antigravity`, `pi-codex`×2,
`cadu`) followed by four successes in the same second — a script/loop over actors, not
an agent flow, and **pre-window**. [`q2`]
The in-window failure is different: 6 × `invalid_transition`/`actor_not_owner_or_editor`.
In **6/6** cases the recovery that worked was `stage release` → `stage claim`
(§7 EP3), i.e. the *holder* can release its own expired claim but cannot `recover` it
(recover requires owner/editor). [`q23`]

### H9. Required stages never attempted — **supported, but age-split**
Desktop 13, **all created 2026-12-07T16:13Z or later** (< 6.1 h before freeze) → work
not yet started, not abandonment. Fleet 52, **all older than 3 days**, plus 3 belonging to
tasks already `completed` (closure invariant hole). [`q8`]

---

## 5. State-side friction per repository

State as of the frozen snapshot (v6 desktop / v5 fleet). `req0` = required stages with
zero attempts; `pend` = attempts in `pending_review`; `expired` = claims never ended
whose lease lapsed; `open_f` = findings `open`; `done` = completed tasks. [`q7`]

| env | repository | tasks | stages | req0 | pend | expired | open_f | open_f>3d | done |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| desktop | retize-core | 6 | 18 | 4 | 0 | 0 | 1 | 0 | 4 |
| desktop | olorin (dogfood) | 6 | 18 | 0 | 0 | 0 | 0 | 0 | 6 |
| desktop | retize-dags | 5 | 12 | 0 | 0 | 0 | 1 | 1 | 5 |
| desktop | retize-sql | 4 | 9 | 0 | 0 | 0 | 2 | 2 | 4 |
| desktop | gate-lab (`/tmp`) | 3 | 3 | 0 | 0 | **1** | 0 | 0 | 1 |
| desktop | 5861-cnpj-intel | 2 | 23 | 0 | 0 | 0 | 0 | 0 | 2 |
| desktop | ui-skills-benchmark | 2 | 11 | **9** | 0 | 0 | 1 | 0 | 0 |
| desktop | retize-docs | 1 | 4 | 0 | 0 | 0 | 0 | 0 | 0 |
| desktop | retize-track / dotfiles / gh.io | 3 | 5 | 0 | 0 | 0 | 0 | 0 | 2 |
| fleet | retize-track | 57 | 144 | 13 | **5** | 0 | 38 | **35** | 38 |
| fleet | retize-live | 12 | 12 | 0 | 0 | 0 | 0 | 0 | 12 |
| fleet | eventos-tech | 8 | 41 | 3 | **3** | **2** | 4 | 4 | 6 |
| fleet | datacareer-guide | 5 | 33 | 5 | 0 | **4** | 0 | 0 | 4 |
| fleet | retize-torrent | 4 | 45 | **34** | 0 | 0 | 2 | 2 | 0 |

Detail:

- **Required stages, 0 attempts** (`q8`): desktop 13 (0 older than 1 day); fleet 52
  open (52 older than 3 days) + 3 in completed tasks. retize-torrent alone holds 34 of
  45 stages never attempted and 0 completed tasks — a plan that was filed and dropped.
- **Completed tasks missing a required attempt** (`q9`): desktop **0/24**; fleet
  **2/60** (`M2: Manual design line…` with 3 unaccepted required stages; `Promover
  candidatos positivos #27…` with 2).
- **Pending reviews > 1 h** (`q10`): desktop **0** (no attempt sits in
  `pending_review` at all). Fleet **8/8 pending are >1 h**, ages 189 427 s → 612 426 s
  (**2.2 → 7.1 days**). Review is a dead end when the reviewer session ends.
- **Claims older than 24 h / lapsed** (`q11`, `q25`): desktop 1 (`pi-adapter`,
  lease 15 min, lapsed 169 h — never released, never recovered); fleet 6, all
  `antigravity-coordinator`, lapsed 123–141 h. These are the 7 orphan `active`
  attempts of `q25`; each keeps its stage in `conflict`/`stage_claim_stale` for every
  other caller until the claim is released or recovered.
- **Findings open > 3 days** (`q12`): desktop 3 of 5 open; fleet 41 of 44 open.
- **Attempts interrupted by claim recovery** (`q13`): `claim_recovered` desktop 4
  (2 in window), fleet 17 (**8 in window**); `claim_released` desktop 8 (8 in window),
  fleet 13 (13 in window). Recovery is always performed by the task owner
  (`pi-coordinator`: 3 desktop / 8 fleet) or a legacy actor; no non-owner recovery
  succeeded in the window.
- **Closures without evidence** (`q14`): desktop **2/86** accepted attempts carry no
  evidence — and both have a row in `attempt_evidence_waivers` (0.3.0 `--no-evidence`).
  Fleet **67/183 (36.6 %)**, 45 of them started inside the window; schema v5 has no
  waiver table at all, so 0.2.0 accepted "succeeded" attempts with no proof by design.
  This is the sharpest 0.2.0→0.3.0 delta in the dataset.
- **Assignment vs identity** (`q15`, `q24`): desktop has 14 stage assignments of which
  **7 point at actors that never act** (`coordinator` 3, `verifier` 2, `cadu` 2);
  fleet has 28 assignments, all to real actors. Those phantom assignees are what
  produce the 5 `actor_not_assignee` errors (§7 EP4).

---

## 6. Episodes

Transcript coverage first, because it bounds how much of the above can be replayed end
to end: after the window opened there are **17 `olor` shell invocations in 1 Pi session
on this machine**, against 4306 window telemetry events — **0.39 %** [`q19`]. Fleet
transcripts are not on this host (antigravity harness) and the T3 adapter calls `olor`
directly, so reconstruction is telemetry + ledger for the rest. This is an
evidence-coverage limit, not evidence of absence.

### EP1 — `olor attempt show` does not exist, and the tip is wrong
Observed, complete (transcript + telemetry + ledger).

- 12-07 17:23:08 reviewer runs `olor stage show stage_01a2517f-…be094c186f60` → ok.
- 17:23:09 (`ts_ms 1796664189966`) `olor attempt show att_01a2517f-6054-7374-a7f3-a855ff22b4f0`
  → telemetry `parse_error`, `command: null`, exit 2. Verbatim payload:
  `{"code":"usage","message":"error: unrecognized subcommand 'attempt'\n\n tip: a
  similar subcommand exists: 'gate' …","details":{},"next_actions":[]}`.
- The agent then burned `olor --help`, `olor evidence --help`, `olor evidence list
  --attempt att_…` and only accepted at 17:23:23 — **14 s and 4 calls** to learn that
  `stage show` already embeds `attempts[].state`, `evidence_count` and the claim fence
  (the ledger row `att_01a2517f-6054` was visible in the 17:23:08 response).
- Cause: an invented verb (**no `attempt` subcommand exists**, and no doc mentions one)
  plus a clap edit-distance tip that suggests `gate`. [obs, `q19`, `q22`]

### EP2 — a reviewer cannot settle a stage that has no attempt
Observed, complete.

- The reviewer's own reason string (transcript): *"Reviewer session is scoped to
  review-only Olorin accept/reject; no attempt exists to accept and this stage is
  blocking…"*. At 17:23:29 `stage show …be0a7d16d05f` returns no attempt yet.
- 17:23:35 (`ts_ms 1796664215149`) `olor stage defer <stage> --reason '…'` →
  `invalid_transition` / `actor_not_owner_or_editor`, message *"only the task owner or
  an editor may change the graph"*, `next_actions: []`. Deferral reuses the graph-edit
  permission gate, so the one actor who cannot accept (reviewer) also cannot settle.
- Fallback: two blind polling loops (`for i in 1 2 3 4 5 6; do sleep 20; olor stage
  show …` and a second with 8 iterations) — up to **280 s** of sleeps — until the
  coordinator claimed at 17:23:57, submitted at 17:24:07, and the reviewer accepted at
  17:24:31 (submit→review 24 s). Two more stages the same way (55 s, 14 s). [obs, `q19`, `q22`]

### EP3 — stale-claim recovery loop, 6/6 identical
Observed (telemetry), ledger corroborates.

Shape, repeated verbatim at 12-04 22:52, 12-05 00:20, 12-05 18:37, 12-05 19:57,
12-06 04:05, 12-06 04:27 — anchored on every `stage.recover` refusal [`q23`]:

```
stage.claim    exit 4  conflict            stage_claim_stale        (a stale claim exists)
stage.renew    exit 5  invalid_transition  claim_stale              (cannot renew an expired lease)
stage.recover  exit 5  invalid_transition  actor_not_owner_or_editor (holder is not owner/editor)
stage.release  exit 0  ──── the verb that works
stage.claim    exit 0
stage.submit   exit 0
```

Cost per loop: 2–4 failed calls, 10–35 s. Ledger: 8 in-window `claim_recovered`
interruptions, 13 `claim_released`, and the failed attempts are **never settled** —
the ledger keeps them `active` (6 fleet + 1 desktop) with lapsed leases of 123–141 h
[`q25`]. The skill already documents the correct path (`SKILL.md:158`: *"You are the
holder and the lease expired … release … then claim again"*) but the error JSON never
does, and §6's `claim_stale` row says "re-claim or have an owner/editor recover",
which is the path that fails. [obs `q23`; inf on why the skill text lost]

### EP4 — assignee names are role names, not actor identities
Observed, complete.

- 19:09:12 the coordinator applies a 6-stage graph for "Run prototype x opencode-go/
  deepseek-v4.1-flash" with assignees `pi-coordinator`, `coordinator`×2, `verifier`,
  `reviewer`, `cadu` [`q24`].
- 19:09:24 and 19:09:32 (`ts_ms 1796670564587`, `1796670572273`) `stage.claim` as `pi-coordinator` →
  `invalid_transition`/`actor_not_assignee` (twice, on the `coordinator` stages).
- 19:09:45 `stage.assign <stage> --assignee pi-coordinator` → `stage.claim` → ok,
  `stage.submit` → ok. **21 s, 3 extra calls.**
- Root cause is in the template, not the CLI: 5 of 5 desktop `actor_not_assignee`
  errors are `pi-coordinator` claiming stages assigned to `coordinator`/`verifier`,
  and desktop has 7 such phantom assignments in total (§5). [obs, `q15`, `q24`]

### EP5 — one wrong command template, fanned out three times
Observed (telemetry); the template itself is inferred.

12-02 04:33:51–04:34:20, single session `01a233f5-04e9-7676-9b2e-27c0378bd370` [`q28`]:

- **14 parse errors + 14 domain errors in 29.4 s**, out of 61 invocations in the band.
  Counted: 6 `stage submit` (parse), 4 `stage.claim` `dependencies_unmet`, 3
  `evidence add` (parse), 3 `stage accept` (parse), 3 `evidence.add` (runtime usage),
  3 `stage.accept` (runtime usage), 2 `stage claim` (parse), 2 `stage.submit`
  `claim_stale`, 1 `stage.accept` `attempt_not_pending_review`, 1 `stage.claim`
  `actor_not_assignee`.
- The same block repeats (12 successful `stage.show` in the band, 4–5 verbs per loop):
  `stage.show` → `stage claim` → `evidence add` → `stage submit` → `stage accept` →
  `evidence.add` → `stage.accept`.
- 04:34:20 the owner `stage.recover`s, 04:34:29 `stage.assign`s, and from 04:34:35 the
  **same verbs succeed back-to-back**, three identical success blocks at 04:34:40
  followed by `task.complete`.
- Read: the agent had correct ids (its `stage.show` succeeded each iteration) and a
  wrong argument template; it retried the template instead of the error, because the
  errors say which token is wrong but never which value is expected. [obs for the
  sequence; inf for "template"]

---

## 7. Fix ranking

Counts are in-window unless stated. Each fix names a test that fails on today's code.

### A. Error hint text (highest ratio of fix to code)

**A1. Give `next_actions` a value on the recovery failures — 28 errors, 6 repeated loops.**
`next_actions` is populated at 3 sites in the whole crate (`src/storage/context.rs:112`,
`:219`, plus the builder itself) and is `[]` on every error observed here; the skill
already contains the correct recovery text, so today the hint exists only in
documentation the model must recall at the moment it is failing. [`q18`, `q23`, `q19`]
Evidence: 9 `claim_stale` + 7 `stage_claim_stale` (fleet) + 6 `actor_not_owner_or_editor`
(fleet, recover) + 6 `actor_not_assignee` (5 desktop + 1 fleet) = **28 errors where the
single next action is known**, plus 3 desktop `stage.defer` refusals whose next action
is D2 below.
Change: `require_claim_not_stale` (`src/execution.rs:595`) and the `stage_claim_stale`
site return
`next_actions: [{"code":"stage-release","hint":"you are the holder: olor stage release <STAGE> --claim-id <CLAIM> --generation <G> --idempotency-key <KEY> --actor <ACTOR>, then stage claim"}]`;
`require_assignee` (`src/execution.rs:516`) returns
`[{"code":"stage-assign","hint":"olor stage assign <STAGE> --assignee <you> --expected-stage-version <V> …"}]`;
`actor_not_owner_or_editor` names the owner and the editor path.
Test (fails today, passes after): in `tests/phase3_cli.rs`, expire a claim, run
`stage submit`, assert `error.next_actions[0].code == "stage-release"`; and in
`tests/phase3_claims.rs`, assert `actor_not_assignee` carries a `stage-assign` action.

**A2. Stop the wrong clap suggestion for unknown verbs — 22 errors (5 desktop / 17 fleet).**
`olor attempt show` suggests `gate`. Change: after `Cli::try_parse_from` fails with
`UnknownArgument`/`InvalidSubcommand`, rewrite the tip from a semantic table
(`attempt` → `stage show <STAGE_ID>`, which already embeds attempts; `claim` →
`stage show`) instead of edit distance; keep `details{}` but add
`{"unknown_token_class":"subcommand"}`.
Test: `tests/telemetry_cli.rs` — `olor attempt show att_x` must produce a message
mentioning `stage show` and must not mention `gate`; and the telemetry event must carry
`details.unknown_token_class == "subcommand"`.

### B. CLI default / flag

**B1. Derive `--idempotency-key` instead of requiring it — 178 parse errors in window
(82 desktop + 96 fleet), `stage claim` alone 13 on fleet.**
Every write verb requires a key that carries no information the CLI does not already
have (verb + entity + actor + generation + canonical request). Change: make the flag
optional and derive
`key = hex(sha256(operation, entity_id, actor, generation, canonical_request))[..32]`;
an explicit key still wins and still replays. Same idempotency semantics, one fewer
required flag on 37 verbs (`src/cli/mod.rs`: `idempotency_key: String` ×37).
Test: `tests/phase3_cli.rs` — `olor stage claim <stage> --actor a --harness h --session s`
(no key) exits 0, and a second identical call replays the same claim id; today both
exit 2.

**B2. `evidence list --stage/--task` — 14 in-window errors (all parse); 6 more desktop
runtime `usage` errors pre-window.**
`evidence list` demands `--attempt` or `--finding`, while the sibling `finding list`
already accepts `--work/--task/--stage` (`SKILL.md:123`). Agents hold stage ids.
Change: accept `--stage <STAGE_ID>` and `--task <TASK_ID>` and return the union over
the stage's attempts; keep "exactly one target" validation.
Test: `olor evidence list --stage <stage>` exits 0 and returns the same rows as
`--attempt <att>` for that stage; today exit 2.

**B3. `stage claim --take` for the task owner on a role-assigned stage — 5 errors + 21 s detour.**
Rather than inventing an auto-take for arbitrary stages, add an explicit
`--take` (owner/editor only: `stage.assign` + `claim` in one transaction). This
turns EP4 into one call without weakening `actor_not_assignee`, which is a real guard.
Test: `stage claim <stage> --take` by the task owner succeeds and writes one
`stage_assignments` row; by a non-owner it fails `actor_not_owner_or_editor`. Both
fail today (flag unknown).

### C. Skill / instruction

**C1. Cross-link §6 `claim_stale` / `stage_claim_stale` rows to the §5 release path — 16 errors, 6 loops.**
`integrations/skills/olorin/SKILL.md:158` already says "release … then claim again",
but the error table at line 170 says "re-claim or have an owner/editor recover" — the
two paths that fail for a holder. Change: rewrite those two rows to start with
`olor stage release <STAGE> --claim-id <CLAIM> --generation <G>` and only then
"owner/editor `recover` if you are not the holder".
Test: `bash -c 'grep -A1 "| 4 | \`stage_already_claimed\`, \`stage_claim_stale\`" integrations/skills/olorin/SKILL.md | grep -q "stage release"'`
— fails today, passes after.

**C2. Ban role names in `assignee`; require `$OLOR_ACTOR` — 7 phantom assignments, 5 errors.**
`SKILL.md:61/65` shows a graph with "each with an `assignee`" and never says the value
must be a live actor. Change: add one sentence + the canonical example
`"assignee": "$OLOR_ACTOR"`, and a line in §3 Worker: "claim only stages assigned to
you; if the plan assigned a role name, the owner must `stage.assign` first".
Test: `grep -q 'assignee.*OLOR_ACTOR' integrations/skills/olorin/SKILL.md` — fails today.

**C3. Reviewer playbook: `stage show` is the attempt view — 1 episode, 4 wasted calls.**
Add to the reviewer section: "`stage show` returns `attempts[]` with
`evidence_count`; there is no `attempt show`; never `stage defer` (editor-only) — wait
via `olor gate`, and ask the owner to defer." Test:
`grep -q 'there is no .attempt show' integrations/skills/olorin/SKILL.md` — fails today.

### D. State machine / product

**D1. Let the holder recover its own stale claim — 6 errors, 6 loops, 7 co-occurring orphan attempts.**
`recover` is owner/editor-only, yet `release` by the holder is already sufficient and
was used 6/6 times. Change: `stage recover` accepts the current holder of the stale
claim (it already interrupts + re-opens the stage, which is exactly
release+claim). Keeps `claim_not_stale` for live leases.
Test: `tests/phase3_claims.rs` — after expiry, the holder's `recover` exits 0 and
produces one `claim_recovered` interruption; today `actor_not_owner_or_editor`.

**D2. Let the effective approver settle a stage with no attempt — 1 episode, 3 errors.**
`stage.defer` is gated by the graph-edit role (`actor_not_owner_or_editor`) even for a
reviewer with no attempt to accept. Change: allow the effective approver to `defer`
(reason required) — it is a reversible annotation, not a graph edit — or add
`stage reject --reason` for attempt-less stages.
Test: `tests/gate_cli.rs`/`phase3_cli.rs` — effective approver defers an un-attempted
stage: exit 0; today exit 5.

**D3. Make stuck state visible: review age + evidence coverage in `status` — 8 + 67 objects.**
8 fleet attempts sit in `pending_review` for 2.2–7.1 days; `status` counts submitted
stages (`stage_counts.submitted`) but not the oldest review age, and it has no
evidence coverage. Stale claims are **already** reported (`stage_counts.stale`,
`active_tasks[].stale_stage_ids`, per-stage `holder`/`claim_age_ms`; #5 closed), so
do not re-add them. Change: add `workflow.pending_reviews{count,oldest_age_ms}` and
`workflow.evidence_coverage{accepted_attempts,with_evidence,waived}` to `status`
output; both are pure reads.
Test: `tests/foundation_cli.rs` — status JSON contains both keys and counts the fixture
rows; today the keys are absent.

**D4. An auditable proof-coverage number — 67/183 fleet accepted attempts without evidence.**
`task show` cannot answer "was this accepted without evidence?". Change: add
`evidence_coverage: {accepted_attempts, with_evidence, waived}` to `task show` / `stage
show`. Test: fixture with one waived and one evidenced attempt yields
`{2,1,1}`; today the field is absent.

Not recommended: shortening the default lease. 141/280 fleet claims and 74/115 desktop
claims already use the 15-minute default, median submit lag is 239 s (desktop) /
739 s (fleet), and **0** attempts submitted after their lease expired (`q25`) — the
`claim_stale` population is an artefact of interrupted work, not of a default that is
too short.

---

## 8. Limits and unknowns

1. **Parse-error attribution is structurally unknown.** `argv_hint` keeps grammar
   tokens only; the offending flag, the actor and the session are all dropped
   (`actor: null` on 100 % of the 178 window parse errors). Any split of those 178 by
   cause is inferred. Fix A2/B1 make it measurable.
2. **Transcripts cover 0.39 % of window events** (17 shell invocations, 1 session,
   desktop only). EP1/EP2 are complete; EP3/EP4/EP5 are telemetry + ledger only, and
   the fleet has no local transcript at all.
3. **Telemetry has no payloads.** Runtime `usage` errors (43 desktop / 73 fleet) record
   `error_reason: null`; the specific bad flag is unrecoverable from the log.
4. **Replays are invisible.** `idempotency_keys` keeps one row per key, so "same key,
   same request" replays leave no trace; only the 2 conflicting cases are visible.
5. **`worktree.inspect` pairing is an inference from timing** (185/186 pairs 22 ms
   apart), not from a test marker. The 22 ms gap makes any other explanation implausible.
6. **Side effect of this study:** running the installed `olor` 0.3.0 binary to verify
   clap messages appended 8 events (7 `parse_error` + 1 `command`/`usage`) to the
   *live* `~/.local/state/olorin-telemetry/events.jsonl` before `OLOR_TELEMETRY=0` was
   set; every later probe ran with telemetry disabled and wrote nothing.
   The frozen snapshots analysed here were not modified (verified: 4643 desktop lines,
   database opened `mode=ro` throughout). No ledger write verb was ever run.
