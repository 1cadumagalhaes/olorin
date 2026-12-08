# 03 — T3 threads as the unit of work (post-0.3.0)

Scope: T3 Code threads only (desktop + fleet). Olorin ledger counts are other
agents' deliverables; this file counts *what threads did* and *whether they
touched Olorin*.

**Answer.** Inside the post-0.3.0 window the thread is the only durable record
for roughly half of the real work: **43 of 92 live desktop threads (46.7 %)** and
**136 of 260 live fleet threads (52.3 %)** contain no `olor` invocation at all.
Where Olorin *is* used, it is used as a side ledger written in the middle of a
thread: 49 desktop threads (53.3 % of live) and 124 fleet threads (47.7 %) ran at
least one `olor` command, with `stage` dominating (434 of 1 045 desktop verb
matches, 872 of 1 710 fleet). Threads that are *only* conversation (zero runs,
zero items) are deleted tombstones, not abandoned work: **41/41** deleted desktop
threads and **14/14** deleted fleet threads hold no runs and no turn items.

## Method

| item | choice |
|---|---|
| window start | `2026-12-01T21:21:51Z` (epoch ms `1796160111000`, v0.3.0 tag) |
| window end | `2026-12-07T22:26:02Z` (recorded study time) |
| cohort filter | `orchestration_v2_projection_threads.created_at >= '2026-12-01T21:21:51'` |
| access | desktop `sqlite3 mode=ro` (WAL honoured), fleet `ssh fleet python3 -` with `mode=ro` |
| script | `queries/03-threads.py`, one code path for both envs |

**Why `created_at`, not `updated_at`.** `created_at` is immutable and marks when
the unit of work was opened. `updated_at` is rewritten by every projection write
(settle, rename, tool output) and demonstrably collapses: **222 of the 274 fleet
window threads (all rows, tombstones included) share the single timestamp
`2026-12-07T15:32`** — one bulk write — and 248 of the 260 live ones were updated
on 2026-12-07 at all. Filtering on `updated_at`
would have pulled pre-window threads into the cohort. Pre-window threads that
were touched inside the window are counted separately: **21 desktop, 44 fleet**
(`threads.pre_window_touched`).

Commands (exact):

```
python3 docs/research/usage-review/queries/03-threads.py --env desktop --pretty
ssh fleet python3 - --env fleet < docs/research/usage-review/queries/03-threads.py
```

Fleet output stayed under 10 KB compact JSON (< 12 KB cap; 8.8 KB and 9.7 KB on
two runs), scan took 31 s cold / 1.2 s warm; the `LIKE` pass was never capped (`like_scan_capped: false`).

## 1. Threads created in the window

| metric | desktop | fleet (0.2.0) |
|---|---|---|
| threads all-time | 864 | 617 |
| **created in window** | **133** | **274** |
| deleted (tombstone) | 41 | 14 |
| live | 92 | 260 |
| subagent (`lineage.relationshipToParent='subagent'`) | 96 (63 live) | 253 (246 live) |
| non-subagent | 37 (29 live) | 21 (14 live) |
| created per day | 12-01: 1, 12-02: 28, 12-03: 56, 12-07: 48 | 12-01: 12, 12-02: 129, 12-03: 43, 12-04: 8, 12-05: 35, 12-06: 21, 12-07: 26 |
| settled / archived / pinned (live) | 73 / 0 / 0 | 257 / 7 / 0 |

By project (live):

| project | desktop | | project | fleet |
|---|---|---|---|---|
| retize-core | 25 | | retize-track | 132 |
| retize-dags | 20 | | palco-dev | 83 |
| "Orquestração em Escala com Kubernetes (5861)" | 11 | | Linhagem | 34 |
| olorin | 9 | | No project | 7 |
| retize-track | 8 | | infra | 3 |
| retize-sql | 7 | | skills | 1 |
| ui-skills-benchmark | 4 | | | |
| skills | 3 | | | |
| 4 more (1–2 each) | 5 | | | |

By provider / model / modes (live): desktop `pi` 78, `opencode` 8,
`antigravity` 6; fleet `pi` 228, `antigravity` 32. Top model in both:
`opencode-go/deepseek-v4.1-flash` (71/92 desktop, 144/260 fleet), then
`ollama-cloud/deepseek-v4.1-flash:1017` and `openai-codex*/gpt-6-luna`.
`runtime_mode` is `full-access` and `interaction_mode` is `default` for
**all** 352 live window threads in both envs — T3 threads carry no mode variety
in this window.

Subagent share is the sharpest env difference: **72.2 %** of desktop window
threads are subagents (96/133) versus **92.3 %** on fleet (253/274). Fleet work is
delegation-driven: 253 subagent threads for 21 non-subagent threads, a ratio of
about 12:1.

Deleted threads (41 desktop, 14 fleet) retain **no** runs, turn items or
messages: `SELECT count(*) … WHERE deleted_at IS NOT NULL AND EXISTS(runs|items)`
returns 0 on both envs. They are tombstones; everything below uses live threads.

## 2. Runs and lifecycle

| metric | desktop | fleet |
|---|---|---|
| runs in window threads | 409 | 723 |
| completed | 378 (92.4 %) | 696 (96.3 %) |
| failed | 11 | 15 |
| interrupted | 7 | 3 |
| cancelled | 0 | 7 |
| still `running` at read time | 13 | 2 |
| threads with ≥ 1 run | 92/92 live | 255/260 live |
| threads with > 1 run | 20 (21.7 % of live) | 32 (12.3 %) |
| threads with ≥ 1 failed/interrupted/cancelled run | 12 | 17 |
| median runs per thread | 1 | 1 |
| threads with zero assistant messages | 0 live (41 window = the tombstones) | 4 live (18 window) |
| max runs on one thread | 72 | 128 |

Run-count is extremely skewed: desktop `{1: 72, 3: 3, 4: 1, 5: 4, 6: 2, … 72: 1}`
on live threads (no desktop thread has exactly 2 runs), i.e. 78 % of live threads
are single-run and a handful of
top-level threads (72, 48, 33, 30, 26 runs) carry most wall time. Fleet has the
same shape with longer tails (128, 119, 72, 33 runs).

Thread age (`created_at → updated_at`, live): desktop p50 **0.23 h**, p90
112.7 h, max 131.6 h; fleet p50 **111.5 h**, max 137.7 h. **The fleet number is
an artifact**: 222 threads were stamped `2026-12-07T15:32` in one write, so
fleet "age" measures time-to-backfill, not work duration. Desktop's p50 is
believable (48 threads were created on 12-07 itself) but still not a duration
claim — `updated_at` moves on any projection write.

## 3. Turn items (window threads)

| type | desktop | fleet |
|---|---|---|
| total | 16 390 | 49 197 |
| reasoning | 6 287 | 17 213 |
| **command_execution** | **5 976** | **20 154** |
| dynamic_tool | 1 937 | 5 805 |
| assistant_message | 756 | 1 523 |
| user_message | 421 | 728 |
| file_change | 312 | 2 638 |
| checkpoint | 385 | 699 |
| **subagent** | **94** | **123** |
| notification | 67 | 118 |
| file_search | 45 | 16 |
| **error** | **33** | **33** |
| system_notice | 30 | 92 |
| user_input_request | 29 | 24 |
| run_interrupt_request/result | 8 / 7 | 3 / 3 |
| todo_list | 2 | 18 |
| compaction / handoff | 1 / 0 | 2 / 5 |

Threads with ≥ 1 command: 89/92 desktop, 241/260 fleet. `subagent` turn items
(94 / 123) equal `orchestration_v2_projection_subagents` rows exactly on both
envs, so the item type and the subagent table agree. `assistant_message` items
(756 / 1 523) equal `projection_messages WHERE role='assistant'` row counts
exactly — two independent tables reconciling.

Errors are rare per item (33/16 390 = 0.20 % desktop, 33/49 197 = 0.07 % fleet)
but the unit is an item, not a turn: 33 error items cannot be read as 33 failed
turns.

## 4. Links

`projection_thread_pull_requests` is **empty on both envs** (0 rows total, not
just in-window). PR linkage lives only in thread payload:

| metric | desktop | fleet |
|---|---|---|
| `projection_thread_pull_requests` rows (window threads) | 0 | 0 |
| threads with `payload_json.pullRequests` non-empty | 4 | 6 |
| threads with `payload_json.linkedPullRequest` | 0 | 0 |
| **threads with any PR link** | **4 / 133 = 3.0 %** (4/92 = 4.3 % of live) | **6 / 274 = 2.2 %** (2.3 % of live) |

Issue links: `issue_tracker_bindings` exists but is keyed by `project_id`, not
`thread_id` (`thread_id` absent from its columns). **There is no per-thread issue
link to count** — recorded as `null`, not 0.

## 5. Olorin usage inside threads

One `LIKE '%olor%'` pass per env over `command_execution` + `dynamic_tool` of
window threads, then an in-process word-boundary regex
`(?<![\w])olor(?![\w])` so `color`, `valor` and `olorin` do not count. The regex
removes ~52 % of the LIKE hits (desktop 1 565 → 753 items).

| metric | desktop | fleet |
|---|---|---|
| LIKE rows returned | 1 565 | 2 759 |
| regex-confirmed items | 753 | 1 150 |
| regex matches (incl. repeats in one item) | 1 045 | 1 710 |
| **threads that ran `olor`** | **49 / 133 = 36.8 %** (49/92 = 53.3 % live) | **124 / 274 = 45.3 %** (124/260 = 47.7 % live) |
| … of which subagent threads | 35 | 119 |
| … of which non-subagent | 14 | 5 |
| call items from subagent threads | 267 | 902 |
| call items from non-subagent threads | 486 | 248 |
| threads whose only verbs are read-only (`status`/`gate`/`worktree`) | 15 | 18 |
| threads with ≥ 1 mutating verb | 33 | 106 |

Verbs (first token after `olor`):

| verb | desktop | fleet |
|---|---|---|
| stage | 434 | 872 |
| evidence | 142 | 267 |
| status | 155 | 260 |
| task | 106 | 151 |
| gate | 32 | — |
| work | 30 | 20 |
| repo | 14 | 4 |
| finding | 11 | 27 |
| worktree | — | 1 |
| init | 3 | — |
| other/unclassified | 19 | 25 |

By provider (live threads that used `olor` / all live threads of that provider):

| provider | desktop | fleet |
|---|---|---|
| pi | 45 / 78 = 57.7 % | 112 / 228 = 49.1 % |
| opencode | 2 / 8 = 25.0 % | — |
| antigravity | 2 / 6 = 33.3 % | 12 / 32 = 37.5 % |

By project (threads using `olor`): desktop retize-core 16, retize-dags 13,
olorin 7, retize-track 4, ui-skills-benchmark 3, retize-sql 2, 4 singles;
fleet retize-track 103, palco-dev 14, Linhagem 7.

Concentration: the top 4 desktop threads account for 367 of 753 items
(48.7 %), and two of them are `rtk olor status --path .` polling loops (127 and
110 items). That is monitoring, not ledger work. Fleet's top 2 threads are 106
and 94 items; the other 122 threads average ~7.8 items each.

## 6. Fleet remote

Run over SSH with the exact same script; only aggregates cross the wire (8.8 KB
compact JSON). Cold run 31.0 s, warm run 1.2 s, `olor_like_scan_ms` 26 704 cold /
582 warm, `like_scan_capped: false`. Fleet is **0.2.0** — every fleet number here
is 0.2.0 behaviour and is reported separately from desktop 0.3.0.

## 7. Thread vs Olorin work/task/stage

| structure | desktop | fleet |
|---|---|---|
| live window threads | 92 | 260 |
| … with an `olor` call ("both records") | 49 | 124 |
| … with no `olor` call (thread is the only durable record) | **43 (46.7 %)** | **136 (52.3 %)** |
| … of those, threads that nonetheless ran commands/assistant turns | 43 | 134 |
| … with `olor` **and** a PR link | 4 | 3 |
| … with a PR link but no `olor` | 0 | 3 |

`observed`:

1. A thread is a container, not a work item. Median 1 run; 78 % (desktop) / 86 %
   (fleet) of live threads are single-run; the unit of durable work in T3 is the
   thread payload, and T3 stores **no** Olorin work/task/stage id on it.
2. Half the work never reaches Olorin (43/92, 136/260). Those threads still ran
   commands (43/43, 134/136), so the absence is a choice, not an empty thread.
3. Where Olorin is used, the *subagent* is the writer on fleet (119/124 threads,
   902/1 150 call items) and the *top-level* thread on desktop (486/753 items
   from 14 threads). The two envs differ in who does the ledger bookkeeping.
4. Olorin's read-only surface is used a lot and Olorin's write surface is used
   less: 15/49 desktop threads and 18/124 fleet threads only ever poll
   `status`/`gate`; and `gate` (32 desktop items) is the one Olorin verb with no
   T3 equivalent — it answers "may this turn stop?".
5. T3 records things Olorin does not: 5 976 command executions, 756 assistant
   messages, 385 checkpoints, 312 file changes, 33 errors, 20 multi-run threads
   with resume. Olorin records things T3 does not: work/task/stage/gate/evidence/
   finding identity (`olor --help`, read-only).

`inferred`: if PR links are the proxy for "shipped", T3's own link table is dead
(0 rows on both envs, ≤ 3 % of threads with a payload PR) — so a thread cannot
itself answer "what did this work land?", which is the gap Olorin's
work/stage/evidence chain is meant to fill. But 43/92 desktop threads never even
tried, which means the cost of the Olorin step is currently higher than the
value of that answer for most work.

## Reconciliation

Thread count, three independent paths, no drift (threads are created rarely):

```
sqlite3 -readonly ~/.t3/userdata/statev2.sqlite "select count(*) from orchestration_v2_projection_threads where created_at>='2026-12-01T21:21:51Z'"   -> 133
script string-compare count                                                                                                                        -> 133
script strftime('%s', created_at) >= 1796160111                                                                                                    -> 133
```

Fleet, two different filters, both 274:

```
where created_at >= '2026-12-01T21:21:51'                                  -> 274
where cast(strftime('%s',created_at) as integer) >= 1796160111             -> 274
where created_at >= '2026-12-01' minus created_at < '2026-12-01T21:21:51'  -> 274
```

Item counts do **not** reconcile to the unit, because both databases are live and
are being written by running agents while this query runs. Measured over ~60 s
on desktop `command_execution` for window threads:

```
22:25:19  cli  5960
22:25:21  cli  5960
22:25:26  py   5961, then 5962
22:25:34  py   5969   cli immediately after 5969
22:26:01  py   5976
```

Thread counts were 133/274 in every read. So: thread-level numbers are exact;
turn-item/runs numbers are exact for the recorded run and drift upward by a few
tens of items (≈0.6 % over 6 minutes: 5 976 → 6 014 desktop command executions)
between reads. The JSON records the 22:26:01/02 run. Part of that drift is
self-inflicted: querying the DB from inside a T3 thread adds turn items to that
thread.

## Unknowns

1. Turn-item totals are a moving target (above); a few-tenths-of-a-percent band
   applies to items and runs, not to threads. The observer is part of the system:
   running this analysis inside a T3 thread adds turn items to that thread.
2. Deleted threads are tombstones (0 runs/items/messages). Whether they ever had
   content, and what it was, is unrecoverable from this projection — 41 desktop
   threads and 14 fleet threads are permanently opaque.
3. `error` items count individual tool/command failures; there is no
   thread-level "this turn failed" flag beyond `runs.status`.
4. The olorin↔thread join is textual (`payload_json.input`), not referential. A
   call through an unrelated MCP tool name, or one made by a skill that shells
   out under another name, is missed; prose mentions inside codemode/JS code are
   counted, so the item count is a proxy with both false positives (`other` 19/25)
   and false negatives.
5. 13 desktop and 2 fleet runs are non-terminal `running` rows at read time; the
   projection cannot say whether they are live or orphaned, so "completed %" is a
   lower bound.
6. Fleet `thread_age` is unusable: 222 of the 274 window rows share the update
   timestamp `2026-12-07T15:32`, so the metric measures a backfill, not work.
7. Fleet DB is live: `all_time_total` moved 616 → 617 between the first probe and
   the recorded run; 274 vs the 273 seen minutes earlier is a real new thread.
8. `projection_thread_pull_requests` being empty everywhere may mean "feature
   unused" or "projection never populated" — this query cannot distinguish them.

## Queries

All numbers come from `queries/03-threads.py` (one run per env). Key SQL inside
it:

```sql
-- cohort
SELECT thread_id, project_id, title, default_provider, runtime_mode, interaction_mode,
       created_at, updated_at, archived_at, deleted_at, payload_json
FROM orchestration_v2_projection_threads WHERE created_at >= ?;   -- '2026-12-01T21:21:51'

-- runs
SELECT run_id, thread_id, ordinal, provider, status, requested_at, completed_at, payload_json
FROM orchestration_v2_projection_runs;                            -- joined in Python to the cohort

-- item histogram
SELECT type, count(*) FROM orchestration_v2_projection_turn_items
WHERE thread_id IN (?, …) GROUP BY type;

-- olor pass (single LIKE, chunked thread ids)
SELECT thread_id, type, payload_json FROM orchestration_v2_projection_turn_items
WHERE thread_id IN (?, …) AND type IN ('command_execution','dynamic_tool')
  AND payload_json LIKE '%olor%';

-- links
SELECT thread_id, count(*) FROM projection_thread_pull_requests GROUP BY thread_id;
SELECT name FROM pragma_table_info('issue_tracker_bindings');      -- no thread_id
```

Independent reconciliation commands (bash) are quoted verbatim in the
Reconciliation section.
