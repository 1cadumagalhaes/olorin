# 01 — Ledger: adoption, completion, evidence, findings, overhead

**Status:** final, read-only. **Study end:** `2026-12-07T22:21:21Z`
(`1796682081000`; snapshot file mtime `22:17:41Z`). **Window start:**
`2026-12-01T21:21:51Z` (`1796160111000`, v0.3.0 / PR #11 merge).

**Sources (frozen, opened `sqlite3 -readonly`):**

- `~/olorin-review-data/desktop/olorin.sqlite3` — olor **0.3.0**, schema **v6**
- `~/olorin-review-data/fleet/olorin.sqlite3` — olor **0.2.0**, schema **v5**

**Queries:** `docs/research/usage-review/queries/01-ledger.sql`, numbered Q01–Q55.
Every number below cites its query. Desktop and fleet are reported separately and
are **never summed**: they are different Olorin versions, different schemas and
different days of use. Fleet is 0.2.0 behaviour after 0.3.0 shipped, not 0.3.0.

**Filter convention:** attempts by `started_at_ms >= :win`; other tables by their
event timestamp (`created_at_ms`, `closed_at_ms`, `deferred_at_ms`,
`recorded_at_ms`, `bound_at_ms`, `waived_at_ms`, `reviewed_at_ms`).
`task_closures` has no `created_at_ms`, so closure counts necessarily use
`closed_at_ms` — the one deliberate deviation from the brief's wording.

---

## Answer in one paragraph

`[observed]` Post-0.3.0 desktop usage is **real-project-only**: 13 work items,
21 tasks, 80 stages, 90 attempts, 159 evidence items and 5 findings; **zero**
Olorin-repo dogfood work items (Q02, Q09, Q54). Fleet 0.2.0 is heavier in the same
window: 11 work items, 33 tasks, 155 stages, 186 attempts, 376 evidence items and
19 findings (Q02) — but it is a different Olorin. The sharpest friction contrast
is evidence discipline: desktop has 13/90 attempts (14.4%) with no evidence, all
blocked or interrupted, and **0/64 accepted** attempts lack evidence; fleet has
75/186 attempts (40.3%) with no evidence and **45/134 accepted** attempts (33.6%)
lack it, with 4/25 completed tasks closed with zero evidence (Q24, Q25, Q32,
Q52). `[inferred]` On this data, 0.3.0's evidence/waiver surface coincides with
better evidence coverage, but version, day and operator behaviour are confounded;
this is not a controlled comparison.

---

## 1. Adoption

### 1.1 In-window totals (observed)

| entity | desktop (0.3.0/v6) | fleet (0.2.0/v5) | query |
|---|---:|---:|---|
| work items | 13 | 11 | Q02 |
| tasks | 21 | 33 | Q02 |
| stages | 80 | 155 | Q02 |
| attempts | 90 | 186 | Q02 |
| claims | 90 | 186 | Q02 |
| evidence on attempts | 159 | 376 | Q02 |
| evidence on findings | 0 | 0 | Q02 |
| findings | 5 | 19 | Q02 |
| task closures | 16 | 25 | Q02 |

Claims equal attempts 1:1 in both ledgers (90/90 and 186/186; Q46). There is no
independent claim cycle to measure: every claim is the claim of exactly one
attempt (schema `claims.attempt_id UNIQUE`).

### 1.2 By repository and bucket (observed, Q03)

Desktop post-0.3.0:

| bucket | repo | work items | tasks | stages | attempts | evidence | closures |
|---|---|---:|---:|---:|---:|---:|---:|
| real | `1cadumagalhaes.github.io` | 1 | 1 | 3 | 3 | 7 | 1 |
| real | `retize-core` | 3 | 6 | 18 | 20 | 50 | 4 |
| real | `retize-dags` | 3 | 5 | 12 | 22 | 35 | 5 |
| real | `retize-docs` | 1 | 1 | 4 | 4 | 3 | 0 |
| real | `retize-sql` | 2 | 4 | 9 | 11 | 21 | 4 |
| real | `retize-track` | 0 | 0 | 0 | 0 | 0 | 0 |
| real | `ui-skills-benchmark` | 2 | 2 | 11 | 3 | 4 | 0 |
| real | `dotfiles` | 0 | 0 | 0 | 0 | 0 | 0 |
| real | `alura/5861-cnpj-intel` | 1 | 2 | 23 | 27 | 39 | 2 |
| dogfood | `Projects/olorin` | **0** | **0** | **0** | **0** | **0** | **0** |
| lab | `/tmp/.../gate-lab` | **0** | **0** | **0** | **0** | **0** | **0** |
| **total** | 7 repos with activity | **13** | **21** | **80** | **90** | **159** | **16** |

Fleet post-0.2.0-day window (Q03):

| repo | work items | tasks | stages | attempts | evidence | closures |
|---|---:|---:|---:|---:|---:|---:|
| `datacareer-guide.github.io` | 5 | 5 | 33 | 30 | 72 | 4 |
| `eventos-tech` | 3 | 8 | 41 | 39 | 70 | 6 |
| `retize-track` | 3 | 20 | 81 | 117 | 234 | 15 |
| **total** | **11** | **33** | **155** | **186** | **376** | **25** |

Fleet has no Olorin repo registered and no `/tmp` lab repo (Q01), so all 11 work
items are real-project usage.

### 1.3 Dogfooding separation (observed)

- Desktop post-window: **0 dogfood work items** and **0** dogfood tasks,
  stages, attempts, evidence or closures (Q09b, Q54). The 13/13 in-window work
  items are real projects; 11 desktop repositories are registered, only 7 have
  any in-window activity (Q01, Q03b).
- Desktop all-time context (explicitly **not** post-0.3.0): 4 dogfood work items,
  6 tasks, 18 stages, 19 attempts, 19 evidence items, 6 closures; plus 3
  `gate-lab` work items / 3 tasks used as a test fixture (Q05). The last dogfood
  attempt is 2026-12-01 19:19:20Z and the last dogfood closure 19:20:25Z, about
  two hours before the window start (Q09c).
- Fleet: no dogfood repository exists (Q01); 0 dogfood work items (Q54).

`[inferred]` Olorin's own repo stopped being used through Olorin immediately
before the 0.3.0 merge and never reappears in the window: the post-0.3.0 work
that produced these deliverables is not in the ledger. This is an observed
absence, not an inference that no work happened.

### 1.4 Actors, sessions, harnesses (observed, Q06–Q08)

| measure | desktop | fleet |
|---|---:|---:|
| distinct attempt executors | 3 | 27 |
| distinct attempt sessions | 13 | 37 |
| distinct attempt harnesses | 1 (`pi`) | 3 (`pi`, `antigravity`, `t3`; 4 null) |
| attempts by top actor | 85 `pi-coordinator` | 48 `pi-coordinator` |
| top actor share | 94.4% | 25.8% |
| attempts with null session | 0 | 30 (16.1%) |
| attempts with null harness | 0 | 4 |

Desktop's other attempt actors are `reviewer` (3) and `implementer` (2); 85/90
attempts were executed by the coordinator itself (Q07). Fleet's top eight actors
cover 160/186 attempts (86.0%) and the tail is long (27 actors; Q07b). Fleet
attribution is visibly incomplete: 30 attempts have no session and 4 no harness
(Q06), so "27 actors" is a lower bound on distinct agents.

---

## 2. Completion

### 2.1 Task status (observed, Q10, Q11, Q11b)

| status | desktop | fleet |
|---|---:|---:|
| completed (closure row) | 16 | 25 |
| open (no closure row) | 5 | 8 |
| failed | 0 | 0 |
| cancelled | 0 | 0 |
| **tasks created in window** | **21** | **33** |

All in-window closure rows are `completed` (16 desktop, 25 fleet; Q11). All-time
context: desktop 24 completed / 0 failed / 0 cancelled; fleet 60 completed /
1 cancelled / 0 failed (Q11b). `[inferred]` The closure vocabulary is effectively
binary in this data: work either closes as completed or stays open. Failure and
cancellation are not used to record post-0.3.0 outcomes, so "completion rate" here
means "closed, therefore completed", not "verified successful".

Task durations for tasks created and closed in the window (Q16): desktop mean
41.7 min, max 143.1 min (n=16); fleet mean 170.6 min, max 2,461.1 min ≈ 41 h
(n=25).

### 2.2 Required vs optional stages (observed, Q12, Q55)

Every stage in the window is required: desktop **80 required / 0 optional**;
fleet **155 required / 0 optional** (Q12). It is not a window artifact: desktop
has 103/103 required stages and fleet 275/275 all-time (Q55). `[observed]` The
optional-stage feature has never been used in either ledger.

### 2.3 Required stages with zero attempts (observed, Q13, Q13b)

| measure | desktop | fleet |
|---|---:|---:|
| zero-attempt required stages | 13 / 80 (16.3%) | 11 / 155 (7.1%) |
| …on still-open tasks | 13 | 8 |
| …on completed tasks | 0 | 3 |

Desktop's 13 are all on three still-open tasks (Q13b, Q13c): 4 on "Audit, ignore
plans, and publish changes", 4 on the frontend-taste run and 5 on the prototype
run. They read as not-yet-started stages, not abandoned ones. `[inferred]` For open tasks this is planned work, not
friction.

Fleet's 3 on a completed task are M2's "Content review", "Unslop the PT/EN copy"
and "Commit and push in semantic micro-commits" (Q13c; task closed 2026-12-02
06:13). `[observed]` A task can close with required stages that were
never attempted in 0.2.0.

### 2.4 Attempts per required stage (observed, Q14)

| attempts on stage | desktop stages | fleet stages |
|---:|---:|---:|
| 0 | 13 | 11 |
| 1 | 51 | 124 |
| 2 | 12 | 15 |
| 3 | 2 | 3 |
| 4 | 1 | 0 |
| 5 | 1 | 0 |
| 6 | 0 | 1 |
| 7 | 0 | 1 |

Retries (attempts beyond the first on stages created in the window; Q53):
desktop 23 extra attempts on 90 attempts (25.6%), 67 distinct stages attempted;
fleet 32 extra attempts on 176 attempts on in-window stages (18.2%), 144 distinct
stages attempted (Q53).

### 2.5 Gate compliance on completed tasks (observed, Q15)

| measure | desktop | fleet |
|---|---:|---:|
| completed tasks with any required stage never attempted | 0 / 16 | 1 / 25 |
| completed tasks with any required stage not accepted | 0 / 16 | 2 / 25 |
| required stages on completed tasks | 58 | 122 |
| required stages on completed tasks with no accepted attempt | **0 / 58** | **5 / 122 (4.1%)** |

Fleet's five unaccepted required stages on completed tasks: M2's three
zero-attempt stages plus two blocked stages on "Promover candidatos positivos
#27…" (Q15b). `[inferred]` 0.2.0 did not gate closure on every required stage; the 0/58 desktop
result is consistent with gating, but this is not a controlled version
comparison (Q15).

### 2.6 Pending reviews and active claims (observed, Q17–Q20)

| measure | desktop | fleet |
|---|---:|---:|
| pending reviews, attempts started in window | **0** | **6** |
| pending review age | — | mean 4.4 d, range 2.2–5.1 d |
| all pending reviews at snapshot | 0 | 8 (2 started pre-window) |
| active claims, acquired in window | **0** | **6** |
| active claim age | — | mean 5.4 d, range 5.1–5.9 d |
| all active claims at snapshot | 1 (pre-window `gate-lab` fixture) | 6 |

Fleet's 6 pending reviews are all `succeeded` attempts awaiting review; one
("Gate suplementar…") has no evidence (Q18). Ages are computed from `submitted_at_ms` to the study end (Q17,
Q18). Fleet's 6 active claims are all held by `antigravity-coordinator`, lease
900,000 ms (15 min), and expired **5.1–5.9 days** before the snapshot (Q19, Q20).
`[inferred]` These are stale claims from dead sessions, not live work. Desktop's
only active claim is a pre-window `gate-lab` test fixture ("held by adapter"),
outside the window and outside real-project use (Q20).

Claim endings (Q21): desktop 80 submitted / 8 released / 2 recovered / 0 open;
fleet 159 submitted / 13 released / 8 recovered / 6 open. Claim-interruption
share is 10/90 (11.1%) desktop and 21/186 (11.3%) fleet.

---

## 3. Evidence

### 3.1 Evidence per attempt (observed, Q23)

| evidence items on attempt | desktop attempts | fleet attempts |
|---:|---:|---:|
| 0 | 13 | 75 |
| 1 | 38 | 31 |
| 2 | 18 | 29 |
| 3 | 8 | 17 |
| 4 | 6 | 7 |
| 5 | 5 | 4 |
| 6 | 2 | 7 |
| 7 | 0 | 4 |
| 8 | 0 | 6 |
| 9 | 0 | 2 |
| 10 | 0 | 1 |
| 11 | 0 | 2 |
| 14 | 0 | 1 |

Desktop: 159 evidence items on 90 in-window attempts (1.77/attempt); fleet 370
items on 186 in-window attempts (1.99/attempt), plus 6 items created in-window
on attempts started pre-window, for the Q02 total of 376 (Q47). Desktop has no
such carry-over (Q47).

### 3.2 Attempts with no evidence or waiver (observed, Q24, Q25, Q42)

| measure | desktop | fleet |
|---|---:|---:|
| attempts with zero evidence | 13 / 90 (14.4%) | 75 / 186 (40.3%) |
| …blocked | 6 | 4 |
| …interrupted | 7 | 15 |
| …active | 0 | 6 |
| …failed | 0 | 1 |
| …succeeded | 0 | 49 |
| accepted attempts with zero evidence | **0 / 64** | **45 / 134 (33.6%)** |
| evidence waivers used | 0 in window (2 all-time, pre-window lab) | table absent in v5 |

Desktop's 13 no-evidence attempts are exactly the 6 blocked and 7 interrupted
attempts; every accepted desktop attempt has at least one evidence item (Q25).
Fleet's 49 no-evidence succeeded attempts sit on completed tasks: 47 of the 49
are on tasks closed `completed`, 2 on open tasks (Q25b).
All 2 desktop waivers are 2026-11-30 `gate-lab` capability tests, before the
window (Q42b). `[observed]` The waiver feature was not used for real work after
0.3.0.

### 3.3 Evidence after task closure (observed, Q26)

Desktop: **1** evidence item created after its task closed — evidence
`01A23CFF48EA745E90B87C5A15DB2670`, 0.3 min (17 s) after the task closure at
2026-12-03 17:41:16 (Q26b). Fleet: **0** (Q26). `[inferred]` This is a benign race of the same second, not a systematic
post-hoc evidence pattern.

### 3.4 Evidence vocabulary (observed, Q27b)

Desktop uses 26 distinct `kind` values across 159 items; fleet uses 30 across 376 (Q27b).
Top three: desktop artifact 30, test 29, log 28; fleet test 104, log 95, artifact
43. `[observed]` `kind` is free text and already contains near-synonyms
(`measurement`/`measurements`, `bench`/`benchmark`), so cross-version or
cross-repo evidence taxonomies cannot be compared without normalization.

---

## 4. Findings

### 4.1 In-window disposition and age (observed, Q28)

| disposition | desktop | fleet |
|---|---:|---:|
| open | 5 (age mean 3.1 d, max 5.2 d) | 15 (age mean 4.5 d, max 6.0 d) |
| resolved | 0 | 1 (0.2 d) |
| dismissed | 0 | 3 (5.7 d) |
| **total** | **5** | **19** |

Desktop's 5 open findings are 1 each in `retize-core`, `retize-dags`,
`ui-skills-benchmark` and 2 in `retize-sql` (Q04). Fleet's 19 are 15 open
(11 `retize-track`, 4 `eventos-tech`), 3 dismissed (`datacareer-guide`) and 1
resolved (`retize-track`) (Q04, Q28).

### 4.2 All-time context (observed, Q29) — not post-0.3.0

Desktop: 8 findings total — 5 open (62.5%), 3 resolved (37.5%); the 3 resolved
are Olorin-dogfood findings from 2026-11-28, before the window (Q29, Q29b). Fleet: 49 total —
44 open (89.8%), 4 dismissed (8.2%), **1 resolved (2.0%)**. `[observed]` On fleet,
findings are mostly a write-only backlog; on desktop, post-window findings have
not yet been dispositioned at all.

No evidence was attached to any finding in either in-window set (Q02:
`evidence_on_findings` = 0). Desktop has never attached evidence to a finding
(all-time 0); fleet's 12 finding-evidence rows are all 2026-11-26 → 2026-11-30,
before the window (Q02b).

---

## 5. Overhead

### 5.1 Stages and attempts per task (observed, Q30, Q31)

| per-task count | desktop stages | desktop attempts | fleet stages | fleet attempts |
|---:|---:|---:|---:|---:|
| 1 | 5 | 6 | 3 | 3 |
| 2 | 3 | 5 | 5 | 4 |
| 3 | 4 | 2 | 12 | 8 |
| 4 | 3 | 2 | 2 | 6 |
| 5 | 2 | 2 | 2 | 2 |
| 6 | 2 | 0 | 1 | 2 |
| 7 | 0 | 0 | 4 | 2 |
| 8 | 1 | 1 | 1 | 0 |
| 9 | 0 | 1 | 0 | 3 |
| 10 | 0 | 0 | 0 | 1 |
| 11 | 0 | 0 | 1 | 0 |
| 14 | 0 | 1 | 0 | 1 |
| 15 | 1 | 0 | 1 | 0 |
| 19 | 0 | 1 | 0 | 0 |
| 20 | 0 | 0 | 1 | 0 |
| 30 | 0 | 0 | 0 | 1 |

Averages: desktop 80/21 = 3.8 stages and 90/21 = 4.3 attempts per task; fleet
155/33 = 4.7 stages and 186/33 = 5.6 attempts per task (Q02, Q45). The heaviest
desktop task has 15 stages / 19 attempts ("Reconstrução CNPJ no desktop"); the
heaviest fleet task 20 / 30 (Q30b). `[inferred]` These are small-sample distributions: the maximum drives
the mean, and per-task overhead is not a stable per-version property.

### 5.2 Evidence per completed task (observed, Q32, Q32b)

| evidence on completed task | desktop tasks | fleet tasks |
|---|---:|---:|
| 0 | 0 | 4 |
| 1–5 | 7 | 6 |
| 6–10 | 6 | 7 |
| 11–20 | 0 | 3 |
| 21+ | 3 | 5 |
| **completed tasks** | **16** | **25** |

Desktop: 145 evidence items across 16 completed tasks = **9.1 per completed
task**. Fleet: 285 across 25 = **11.4 per completed task**, but only 21 of the 25
have any evidence (13.6 per evidenced task) (Q32b). The 4 zero-evidence
completed fleet tasks are `01A24312B25672CAB8DD9A4D97E869B5`,
`01A24380C28E70EE85E54F19F5A9FE82`, `01A247CAB9E977BDB0B51C157165BF22`,
`01A2489A13B7703AAC4464A361443976` (Q32c).

### 5.3 Near-duplicate tasks by title (observed, Q33–Q36)

- Exact normalized task titles duplicated within a repo: **0** desktop, **0**
  fleet (Q33).
- Whitespace-token Jaccard ≥ 0.4 between same-repo task titles: **0 pairs** in
  both (Q34); maximum Jaccard is **0.143** desktop and **0.133** fleet (Q35),
  so even the closest pairs are far below the duplicate threshold.
- Exact normalized **work-item** titles: **1 duplicate pair on fleet** — two
  "Validação rotulada às cegas do I1 como caminho padrão único" work items
  created 16 s apart (19:32:13 and 19:32:29), one with zero tasks and one with
  one task (Q36). No desktop work-item duplicates (Q36).

`[inferred]` The closest desktop task pairs ("Run frontend-taste…"/"Run
prototype…", the three social-posts dedupe tasks, the two "Latest-everywhere"
tasks) are sequential follow-ups, not duplicate capture; titles alone cannot
prove intent.

---

## 6. v6-only features on desktop after 0.3.0

All counts are in-window unless stated; Q37–Q43.

| feature | desktop count | interpretation |
|---|---:|---|
| task deferrals | **1** | used: frontend-taste run deferred to 2026-12-14 |
| stage deferrals | **1** | used: Grafana audit stage deferred pending user decision |
| attempt blockers (`external` class) | **12** | used: 12/12 blockers on 12 blocked attempts; all `external` |
| review rejections | **4** | used: 4 rejected attempts on 3 stages (Q40b) |
| worktree work-item bindings | **0** | **zero** — 11 worktrees registered, never bound |
| evidence waivers | **0** | zero in window; 2 all-time pre-window lab tests |
| evidence artifacts | **34** | used on 3 tasks: 22 + 10 + 2 (Q43b) |

`[observed]` Deferrals, blockers and review rejections were used after 0.3.0;
worktree binding was **not used at all** (0 desktop, and 0 all-time). The 12
blockers are all `external` and each is attached to a blocked attempt: 6
`retize-dags`, 2 `alura`, and 1 each in `retize-core`, `retize-docs`,
`retize-sql`, `ui-skills-benchmark` (Q39b). `[inferred]` The blocker feature
captures exactly the human/delegated-task waiting states that the zero-evidence
desktop attempts represent; it is the most informative 0.3.0 addition in this
sample.

For contrast, on fleet v5 (not equivalent): task deferrals 0, stage deferrals 0,
review rejections 7 on in-window attempts / 8 review events in window (1 on a
pre-window attempt), worktree bindings 4 all-time / 1 in window; blockers,
waivers and artifacts are **unknown**, not zero, because the v5 schema lacks
those tables (Q37–Q43).

---

## 7. Cross-checks (10 required)

Each primary number is re-derived by a structurally independent second query.

### Adoption — five most important numbers

| # | metric | primary (query) | independent cross-check (query) | result |
|---|---|---|---|---|
| A1 | work items | 13 desktop / 11 fleet (Q02) | count via `work_items ⨝ work_item_repositories ⨝ repositories` (Q44) | 13 = 13; 11 = 11 |
| A2 | tasks | 21 / 33 (Q02) | sum of tasks grouped by work item (Q45) | 21 = 21; 33 = 33 |
| A3 | attempts | 90 / 186 (Q02) | claims in window and attempts⨝claims, 1:1 (Q46) | 90 = 90 = 90; 186 = 186 = 186 |
| A4 | evidence on attempts | 159 / 376 (Q02) | evidence-side join to window attempts, decomposed by attempt cohort (Q47) | desktop 159 = 159 + 0; fleet 376 = 370 + 6 |
| A5 | dogfood separation | 0 dogfood / 13 real desktop; 0 / 11 fleet (Q09) | same split computed as dogfood + non-dogfood work items (Q54) | 0 + 13 = 13; 0 + 11 = 11 |

### Friction — five most important numbers

| # | metric | primary (query) | independent cross-check (query) | result |
|---|---|---|---|---|
| F1 | attempts with no evidence | 13/90 desktop; 75/186 fleet (Q24) | total attempts minus distinct evidence-bearing attempts (Q48) | 13 = 13; 75 = 75 |
| F2 | required stages with zero attempts | 13/80; 11/155 (Q13) | required stages minus distinct attempted stages (Q49) | 13 = 13; 11 = 11 |
| F3 | pending reviews + active claims | 0+0 desktop; 6+6 fleet (Q17, Q19) | pending by review columns (Q50) and active attempts by lifecycle (Q51) | 0=0/0=0; 6=6/6=6 |
| F4 | completed tasks with zero evidence | 0/16; 4/25 (Q32, Q52) | histogram zero bucket vs anti-join (Q52) | 0 = 0; 4 = 4 |
| F5 | retry attempts | 23 desktop; 32 fleet (Q53) | `attempt_number > 1` vs attempts minus distinct attempted stages (Q53) | 23 = 23; 32 = 32 |

The cross-check queries are intentionally in the same runnable file: Q44–Q53.
F5 uses only stages created in the window, which is why fleet is 32, not the 37
`attempt_number > 1` attempts across all stages (Q53b; 10 fleet attempts ran on
stages created before the window). Stating the denominator avoids the apparent
disagreement.

---

## 8. What I could not verify

- **Telemetry attribution:** this analysis uses ledger attribution only. Fleet
  has 30/186 attempts with null session and 4 with null harness (Q06), so actor
  and session counts are lower bounds. The brief's telemetry files were not used
  (out of this ledger agent's source set).
- **Intent of zero-attempt stages:** the ledger shows 13 desktop and 8 fleet
  zero-attempt required stages on open tasks; it cannot distinguish planned,
  abandoned, or impossible work without reading the task descriptions/threads.
- **Version equivalence:** no desktop-vs-fleet causal claim is possible. Desktop
  is 0.3.0/v6; fleet is 0.2.0/v5 on the same calendar window. Where I contrast
  evidence coverage, it is descriptive and confounded by version, operator,
  project and day.
- **0.2.0 gate semantics:** fleet closes 2 tasks with 5 required stages lacking
  an accepted attempt; whether 0.2.0 intended to allow this or it is a bug is
  not determinable from the ledger.
- **Worktree binding absence:** desktop has 11 worktrees registered and 0
  bindings. The ledger cannot tell whether bindings were expected from the CLI
  surface or are a dormant feature.
- **Near-duplicates:** lexical Jaccard on titles only; semantic duplicates
  across differently worded tasks are not detectable. Threshold 0.4 is a
  heuristic, so "0" means "none above this lexical threshold".
- **Closure timing:** `task_closures` has no `created_at_ms`; closure counts use
  `closed_at_ms`. This is the only deviation from the brief's filter convention.
- **Snapshot end:** study end is 2026-12-07T22:21:21Z; the frozen files were
  written at 22:17:41Z, so no events are expected after the snapshot.

---

## Query map

| queries | contents |
|---|---|
| Q01–Q05 | repository inventory, in-window totals, per-repo adoption, findings by repo, all-time context (incl. Q02b) |
| Q06–Q09 | actors/sessions/harnesses, attempt actors/harnesses, top-8 concentration, dogfood separation |
| Q10–Q16 | task status, closures, required/optional stages, zero-attempt stages (summary + detail), per-stage attempts, gate compliance (+ detail), task duration |
| Q17–Q22 | pending reviews (+ detail), active claims (+ detail), claim endings, attempt lifecycle/outcome/review state |
| Q23–Q27 | evidence per attempt, no-evidence attempts (+ outcome/task-state split), post-closure evidence (+ detail), evidence kinds |
| Q28–Q32c | findings disposition/age (+ repo detail), stages and attempts per task, evidence per completed task (+ zero-evidence task IDs) |
| Q33–Q36 | exact/near-duplicate tasks, duplicate work items |
| Q37–Q43 | deferrals (+ detail), blockers (+ repo/outcome), rejections (+ stage detail), worktree bindings, waivers (+ detail), artifacts (+ per task) |
| Q44–Q54 | independent cross-checks for A1–A5 and F1–F5 |
| Q55 | all-time required/optional stage usage |

Run:

```sh
sqlite3 -readonly ~/olorin-review-data/desktop/olorin.sqlite3 < docs/research/usage-review/queries/01-ledger.sql
sqlite3 -readonly ~/olorin-review-data/fleet/olorin.sqlite3   < docs/research/usage-review/queries/01-ledger.sql
# fleet prints "no such table" for Q39/Q42/Q43 (v6-only); those are unknown, not 0.
```
