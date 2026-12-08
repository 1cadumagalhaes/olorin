# 02 — Invocations: what the binary was actually asked to do

**Answer.** Since 0.3.0, the desktop binary is used mostly as a **stop-decision
oracle**: `gate` is 724 of 1,659 post-0.3.0 commands (43.6%) and 37.1% of all
post-0.3.0 events, it costs 9 ms at p50, and it refused a stop 78 times
(10.8% of calls; 12.3% once the fixed timer is removed). The ledger verbs that
0.3.0 was supposed to make cheap are still a minority — writes (`stage.*`,
`evidence.*`, `task.create`, `work.create`) are 478 of 1,659 commands (28.8%)
— and the whole desktop post-0.3.0 window is only **1,953 events across 6.1
days**, versus 2,353 fleet events in the same window. The fleet is still pure
0.2.0 behaviour (0 events on 0.3.0, ever) and it never calls `gate` at all: 0
calls, all-time. Two-fifths of the desktop history is machine traffic, not
product use: 1,858 scripted probe/benchmark events (40.0%) plus 92 timer events
(2.0%), and **zero** events from the repo test suite.

All numbers come from `queries/02-invocations.sh`; each section below names the
query that prints it. Machine-readable copy: `02-invocations.json` (608 metrics,
48 raw samples). Everything is `observed` unless a line says `inferred`.

Window: start `1796160111000` = `2026-12-01T21:21:51Z` (PR #11, tag `v0.3.0`);
end = study run time, last telemetry event desktop `2026-12-07T22:14:54Z`,
fleet `2026-12-07T22:17:18Z`. Read-only: both snapshots opened for read only,
no writes, no `olor` write verb, no commits.

## 1. Events by environment, version, kind and day

`sh queries/02-invocations.sh q1`

| env | events | 0.1.0 | 0.2.0 | 0.3.0 | post-window |
|---|---|---|---|---|---|
| desktop | 4,643 | 1,201 | 1,281 | 2,161 | 1,953 (all 0.3.0) |
| fleet | 3,874 | 1,206 | 2,668 | **0** | 2,353 (all 0.2.0) |

Desktop day × version (`q1`):

| day | 0.1.0 | 0.2.0 | 0.3.0 | total |
|---|---|---|---|---|
| 11-22 | 104 | 0 | 0 | 104 |
| 11-23 | 26 | 0 | 0 | 26 |
| 11-26 | 2 | 0 | 0 | 2 |
| 11-27 | 1,069 | 853 | 0 | 1,922 |
| 11-28 | 0 | 124 | 0 | 124 |
| 11-30 | 0 | 304 | 75 | 379 |
| 12-01 | 0 | 0 | 158 | 158 |
| 12-02 | 0 | 0 | 483 | 483 |
| 12-03 | 0 | 0 | 717 | 717 |
| 12-04 | 0 | 0 | 15 | 15 |
| 12-05 | 0 | 0 | 15 | 15 |
| 12-06 | 0 | 0 | 15 | 15 |
| 12-07 | 0 | 0 | 683 | 683 |

Fleet day × version (`q1`): 11-23 2, 11-24 8, 11-25 370, 11-26 587, 11-27 305
(239 on 0.1.0 + 66 on 0.2.0), 11-28 58, 11-29 19, 11-30 104, 12-01 188,
12-02 876, 12-03 63, 12-04 145, 12-05 541, 12-06 388, 12-07 220 — **every fleet
row is 0.2.0 after 11-27, and 0.3.0 never appears**.

Kind mix, post-window (`q1`, `q2`, `q10`):

| env / version | command | help | parse_error | version |
|---|---|---|---|---|
| desktop 0.3.0, post | 1,659 | 210 | 82 | 2 |
| fleet 0.2.0, post | 1,915 | 334 | 96 | 8 |

Note the label: every fleet number in this document is **0.2.0 behaviour on
that day**, not 0.3.0. Fleet and desktop are never summed.

## 2. Post-0.3.0 desktop: verbs, ok rate, errors

`sh queries/02-invocations.sh q2`

1,659 command events: 1,538 ok, 121 not-ok. Of those 121, **43 are errors**
(exit 4/5/6/3/2) and **78 are `gate` exit 10** — a refusal, not a failure.

| verb | n | ok | ok rate | errors | exit 10 | error codes |
|---|---|---|---|---|---|---|
| gate | 724 | 646 | 89.2% | 0 | 78 | — |
| status | 228 | 228 | 100% | 0 | 0 | — |
| evidence.add | 121 | 115 | 95.0% | 6 | 0 | usage 6 |
| stage.show | 107 | 106 | 99.1% | 1 | 0 | not_found 1 |
| stage.claim | 97 | 86 | 88.7% | 11 | 0 | invalid_transition 9, conflict 2 |
| stage.submit | 87 | 81 | 93.1% | 6 | 0 | invalid_transition 3, usage 2, conflict 1 |
| stage.accept | 63 | 59 | 93.7% | 4 | 0 | invalid_transition 3, usage 1 |
| evidence.list | 59 | 59 | 100% | 0 | 0 | — |
| task.show | 48 | 48 | 100% | 0 | 0 | — |
| task.create | 27 | 21 | 77.8% | 6 | 0 | usage 6 |
| work.create | 15 | 14 | 93.3% | 1 | 0 | usage 1 |
| task.complete | 13 | 13 | 100% | 0 | 0 | — |
| repo.register | 9 | 7 | 77.8% | 2 | 0 | usage 2 |
| stage.defer | 9 | 4 | **44.4%** | 5 | 0 | invalid_transition 3, conflict 2 |
| task.list | 9 | 9 | 100% | 0 | 0 | — |
| stage.release | 7 | 7 | 100% | 0 | 0 | — |
| finding.add / stage.graph.apply | 5 / 5 | 5 / 5 | 100% | 0 | 0 | — |
| stage.reject | 5 | 4 | 80.0% | 1 | 0 | invalid_transition 1 |
| everything else (10 verbs) | 1–4 each | — | 100% | 0 | 0 | — |

Error rate per verb, denominator ≥ 5 (`q2`): `stage.defer` 5/9 (55.6%),
`repo.register` 2/9 (22.2%), `task.create` 6/27 (22.2%), `stage.reject` 1/5
(20.0%), `stage.claim` 11/97 (11.3%), `stage.submit` 6/87 (6.9%), `work.create`
1/15 (6.7%), `stage.accept` 4/63 (6.3%), `evidence.add` 6/121 (5.0%),
`stage.show` 1/107 (0.9%), everything else 0%.

Global error totals (`q2`): `usage` 100, `invalid_transition` 19, `conflict` 5,
`not_found` 1 — **125**, of which 82 are parse-error events (exit 2, no command
id) and 43 are command events. **Reconciliation: 43 + 82 = 125.** Top
`error_reason` values: `actor_not_assignee` 5, `stage_pending_review` 3,
`actor_not_owner_or_editor` 3, `actor_not_approver` 2, `evidence_required` 2,
`attempt_not_pending_review` 2, `dependencies_unmet` 2, then 1 each.

`usage` is 80% of all errors. 82 parse errors / 1,953 events = 4.2% of
invocations failed before doing anything. The offending argv buckets (`q2`):
`stage` 30, `stage show` 21, `evidence list` 14, unknown 5, `task show` 2, then
1 each for `evidence add`, `stage assign`, `stage accept`, `stage graph apply`,
`stage graph`, `task complete`, `stage submit`, `task`, `task create`, `work`.
`stage` and `stage show` alone are 51/82 — an agent (or a person) repeatedly
calling a verb without its id, or with a flag the parser rejects; `argv_hint`
keeps only leading non-flag tokens, so the failing flag is not in the data.

**Behaviour change vs desktop 0.2.0 (pre-release).** `q3` gives both the raw
mix and the mix after removing the probe/benchmark events, because 48.4% of raw
0.2.0 commands are `worktree.inspect` probes that never happen in 0.3.0:

| verb | 0.2.0 raw (471 cmds) | 0.2.0 noise-excluded (243) | 0.3.0 post (1,659) |
|---|---|---|---|
| gate | 2 (0.4%) | 2 (0.8%) | 724 (43.6%) |
| status | 73 (15.5%) | 73 (30.0%) | 228 (13.7%) |
| worktree.inspect | 228 (48.4%) | 0 | 20 (1.2%) |
| task.create | 18 (3.8%) | 18 (7.4%) | 27 (1.6%) |
| evidence.add | 12 (2.5%) | 12 (4.9%) | 121 (7.3%) |
| stage.claim | 12 (2.5%) | 12 (4.9%) | 97 (5.8%) |
| stage.submit | 12 (2.5%) | 12 (4.9%) | 87 (5.2%) |
| stage.accept | 11 (2.3%) | 11 (4.5%) | 63 (3.8%) |

`inferred`: 0.3.0 turned the binary from "poll the worktree, list tasks" into a
"gate + stage lifecycle" tool. `observed`: the 0.2.0 staples
`worktree.inspect` (48.4% of 0.2.0 commands) and `task.list` (5.1%) collapse
to 1.2% and 0.5% of 0.3.0 commands, while `gate` appears from nothing and
`evidence.add` triples its share.

## 3. Attribution coverage

`sh queries/02-invocations.sh q4`

| env | version | events | actor | session | harness | any | none |
|---|---|---|---|---|---|---|---|
| desktop | 0.1.0 | 1,201 | 596 | 0 | 5 | 596 (49.6%) | 605 |
| desktop | 0.2.0 | 1,281 | 112 | 75 | 75 | 112 (8.7%) | 1,169 |
| desktop | 0.3.0 | 2,161 | 535 | 527 | 529 | 535 (24.8%) | 1,626 |
| fleet | 0.1.0 | 1,206 | 473 | 245 | 266 | 473 (39.2%) | 733 |
| fleet | 0.2.0 | 2,668 | 1,019 | 842 | 938 | 1,019 (38.2%) | 1,649 |

Post-0.3.0 desktop, by verb (`q4`): writes are **100% attributed**
(`evidence.add` 121/121, `stage.claim` 97/97, `stage.submit` 87/87,
`stage.accept` 63/63, `task.create` 27/27, `work.create` 15/15,
`task.complete` 13/13, `repo.register` 9/9, `stage.defer` 9/9); reads and gate
are **0%** (`gate` 0/724, `status` 0/228, `stage.show` 0/107, `evidence.list`
0/59, `task.show` 0/48). Actors: `pi-coordinator` 396, `reviewer` 73,
`implementer` 8, `pi-implementation` 1; harness `pi` 475; 46 distinct sessions.

Read this as a contract fact, not a provenance fact (`observed`):
`--actor` is mandatory on writes and absent on reads, so "attributed" measures
the verb class, not who ran it. 28.8% coverage is the *ceiling* the CLI allows
for this mix, and **`gate` could attribute but never did** — 0 of 724 calls
passed `--actor`, so the Pi attachment's default (`pi-adapter`) never appears
on this machine. `inferred`: the gate decisions on desktop were made by
hand or by scripts, not by the Pi extension.

## 4. `gate` on desktop 0.3.0 — the stop-decision feature

`sh queries/02-invocations.sh q5`

All-time `gate`: 801 events (2 on 0.2.0, 799 on 0.3.0). Post-window: **724**,
exit 0 = 646 (89.2%), exit 10 = 78 (10.8%). `exit_code` 10 is the only
non-zero gate exit and it always carries `ok:false` with **no** `error_code` —
a decision, not an error.

| day | gate | exit 0 | exit 10 | timer-pattern | interactive |
|---|---|---|---|---|---|
| 12-01 | 25 | 25 | 0 | 0 | 25 |
| 12-02 | 189 | 179 | 10 | 16 | 173 |
| 12-03 | 272 | 268 | 4 | 16 | 256 |
| 12-04 | 15 | 15 | 0 | 15 | 0 |
| 12-05 | 15 | 15 | 0 | 15 | 0 |
| 12-06 | 15 | 15 | 0 | 15 | 0 |
| 12-07 | 193 | 129 | 64 | 15 | 178 |

Timer pattern (`observed`): 92 events land exactly on `:55` past 01, 06, 10,
15, 20 UTC — 5 slots × 3 calls × 6 days = 90, plus 2 interactive calls that
coincided. 12-04..12-06 are *only* that timer (15 events/day, nothing else), so
those three "active" days are not usage at all. Interactive gate: 632 calls,
78 refusals = **12.3% of deliberate stop attempts were refused**; 12-07 alone
has 64 refusals out of 178 interactive calls (36.0%).

Latency: p50 9 ms, p95 11 ms, max 26 ms (`q5`) — cheap enough to sit in a
pre-stop hook. Zero gate events on fleet, all-time (`q5`, `q10`).

## 5. `storage` / `migration_required` / `schema_too_new`

`sh queries/02-invocations.sh q6`. Desktop 207 events, fleet 1.

| class | events | where | real use? |
|---|---|---|---|
| `storage`/`git_unavailable` on `worktree.inspect` | 186 | desktop, 0.1.0 62 / 0.2.0 114 / 0.3.0 10 | **no** — scripted probe (§6) |
| `storage`/`cannot_open` (6), `schema_collision` (2), `foreign_schema` (1), `schema_incomplete` (1), `missing` (5) | 15 | desktop 11-27 19:46–20:42, actors `a`/`reviewer` | **no** — hand-made schema fixtures |
| `migration_required` | 4 | 11-27 21:12:26, 11-27 21:27:03, 11-27 21:27:18, 11-30 19:08:48 | **yes** |
| `schema_too_new` | 2 | 11-27 21:27:04 (`migrate`), 11-30 21:06:36 (`status`) | **yes** |

The two real sequences (`q6` prints each with its neighbours):

- **0.1.0 → 0.2.0 upgrade, 11-27 21:12–21:27.** `status` fails
  `migration_required` (exit 6) with no hint in the event; the user then runs
  `migrate` **six times in 43 s** (21:27:03, :04 ×3, :44, :46), one of which
  fails `schema_too_new`, before `status` finally succeeds at 21:27:46.
- **0.2.0 → 0.3.0 upgrade, 11-30 19:08 and 21:06.** `status` →
  `migration_required` → `migrate` → ok at 19:08. Then at 21:06:36 the
  **0.2.0 binary reads the v6 database** and `status` dies with
  `schema_too_new`; the operator switches back to 0.3.0 and `migrate` succeeds
  at 21:08:34.

`observed`: 6 hard failures across two upgrades, 4 of them on one day, and the
old-binary-against-new-database case produces a bare exit 6 with no
"upgrade your CLI" signal in telemetry. `inferred`: the upgrade path needs one
`migrate` and one retry loop; the downgrade path needs a clearer message.

Fleet had exactly one storage error in its whole history — `repo.list`
`storage/missing` on 0.1.0 — so none of this is fleet-wide.

## 6. Test noise: how much of the log is machine traffic

`sh queries/02-invocations.sh q7`, `q8`

First, the repo audit (read-only). Every test that spawns the binary sets
`XDG_STATE_HOME` to a sandbox (`foundation_cli.rs` 7 refs, `gate_cli.rs`,
`phase*_cli.rs`, `v02_*.rs`, `telemetry_cli.rs`), and telemetry resolves to
`<state_root>/olorin-telemetry/events.jsonl` (`src/paths.rs`,
`src/telemetry.rs`), so `cargo test` cannot append to the real log;
`gate_cli.rs`, `v02_features.rs`, `v02_migrate.rs`, `v02_pagination.rs`,
`v02_scope.rs` also set `OLOR_TELEMETRY=0`. `integrations/pi/selftest.sh`
(`make gate-check`) sets `OLOR_TELEMETRY=0`. `scripts/check-llms.sh`
(`make llms-check`) sets `OLOR_TELEMETRY=${OLOR_TELEMETRY:-0}`. The only
Makefile target that can reach the real log is `make install` → `olor migrate`
(1 event per run; explains part of the 9 desktop `migrate` events).
**Repo-test-generated events: 0.** (`observed` from source, not from a tag in
the data — telemetry has no test marker.)

What the log does contain is scripted traffic. The classifier
(`q7`) uses three timing signatures that no human and no interactive agent
produces, each `olor` call being a separate process:

- **help dumps**: 17 runs of ≥10 consecutive `help` events ≤100 ms apart —
  984 events, sizes 10–64, ten of them exactly 64 in one second
  (11-22T17, 11-27T21:35–21:37, 11-30T20).
- **task.create loop**: 2 runs of 251 identical `task.create` calls, 5 ms
  median gap, 11-27T21:03:56 and 21:04:20, each preceded in the same second by
  `repo.register`+`work.create` and followed by two `task.list` (actor `a`,
  exit 0 for all) — a 250-task pagination/benchmark scenario run twice across
  the 0.1.0→0.2.0 reinstall. 502 events.
- **worktree.inspect probe**: 372 events that are exactly 186
  `storage/git_unavailable` + 186 ok; 185 of the errors are followed by an ok
  17–50 ms later (median 22 ms). This is the "storage burst": a two-call probe
  run non-repo-then-repo, 0.1.0 62 pairs / 0.2.0 114 / 0.3.0 10, spread over
  11-22 → 12-01. No repo test emits that pair (the only `worktree inspect`
  test emits one ok call, isolated).
- **timer** (§4): 92 `gate` events on a fixed 5×/day schedule.

Quantified (`q7`):

| class | desktop events | share | 0.1.0 | 0.2.0 | 0.3.0 |
|---|---|---|---|---|---|
| scripted probe / benchmark | **1,858** | **40.0%** | 911 | 927 | 20 |
| periodic timer | **92** | **2.0%** | 0 | 0 | 92 |
| interactive (agent or human) | 2,693 | 58.0% | 290 | 354 | 2,049 |
| repo test suite | **0** | 0% | 0 | 0 | 0 |

So **1,950 of 4,643 desktop events (42.0%) are machine-generated, and none of
them by `cargo test`** — they are ad-hoc probes run against the installed
binary with attribution null and `argv_hint` null. Per day (`q7`): 11-22
102/104 scripted, 11-27 1,494/1,922, 11-30 243/379, 12-01 8/158; 12-02 →
12-07 have no scripted events at all, only the gate timer. Fleet: 0 scripted
events (its 9 `worktree.inspect` do not form the mirrored pair).

Two consequences for every other section: (a) the 0.2.0 baseline in §2 is
reported both raw and noise-excluded; (b) post-0.3.0 desktop is 100 machine
events out of 1,953 (5.1%), so the post-window numbers are almost pure
product use.

Hourly histogram (desktop, 2-hour UTC buckets, `q8`) — selected non-zero
buckets; the two spikes are the benchmarks, everything after 12-01 is flatter,
with 12-07 the only busy day:

```
11-22T16  104   11-30T18  201   12-02T16  140   12-04T06    3
11-27T18  127   11-30T20  176   12-02T22  102   12-05T06    3
11-27T20 1743   12-01T18   94   12-03T00  253   12-06T06    3
11-27T22   35   12-01T22   14   12-03T02  292   12-07T06    3
11-28T00   57   12-02T02   26   12-03T16   70   12-07T16  367
11-28T02   67   12-02T04   30   12-03T18   37   12-07T18  285
```

The flat `3` cells every 4–5 hours from 12-04 to 12-07 are the gate timer.

## 7. Latency

`sh queries/02-invocations.sh q9` — `duration_ms` as recorded by the process,
linear-interpolated percentiles.

Desktop post-0.3.0 (n ≥ 20): `gate` 9/11 ms (p50/p95), `status` 9/13,
`evidence.add` 5/8, `stage.show` 1/2, `stage.claim` 6/13, `stage.submit` 6/7.7,
`stage.accept` 5/8.9, `evidence.list` 1/2, `task.show` 1/2, `task.create` 5/7.7;
all 1,659 commands p50 6 ms / p95 11 ms.

Fleet post-window, 0.2.0 behaviour (n ≥ 20): `status` 25/186, `stage.show`
4/44, `evidence.add` 11/80, `stage.claim` 15/94, `task.show` 4/32,
`stage.submit` 12/79, `stage.accept` 11/51, `stage.claim` max **7,944 ms**;
all 1,915 commands p50 14 ms / p95 98 ms.

Same machine across versions (`q9`): desktop `status` p50 9.0 ms on 0.1.0,
8.0 on 0.2.0, 9.0 on 0.3.0 (p95 35.7 / 11.0 / 13.0). `observed`: no latency
regression in 0.3.0 on the desktop. The desktop↔fleet gap is **not** a version
effect — different host, bigger live database — so it is reported and not
compared.

## 8. Samples

`02-invocations.json` → `samples`: 48 raw events, 5 per error code per env
(`desktop.conflict.1…5`, `desktop.invalid_transition.1…5`,
`desktop.migration_required.1…4`, `desktop.not_found.1`,
`desktop.schema_too_new.1…2`, `desktop.storage.1…5`, `desktop.usage.1…5`,
`fleet.conflict.*`, `fleet.invalid_transition.*`, `fleet.not_found.*`,
`fleet.storage.1`, `fleet.usage.1…5`), each with the count it was drawn from.
`sh queries/02-invocations.sh q11` prints them.

## Limits and unknowns

- `argv_hint` is null on 4,490/4,643 desktop events — the only 153 non-null
  hints are on parse errors — so no burst is tied to a path or cwd. The
  scripted/benchmark split rests on timing plus the source audit, not on a
  marker in the data.
- The exact external script behind the 251-task loop and the 64-help dumps is
  not in the repository; only its fingerprint is observed.
- Fleet has no 0.3.0 at all: nothing here can say how fleet would behave on
  0.3.0, and fleet numbers are labelled 0.2.0 throughout.
- Null attribution means "the CLI recorded no attribution", not "no agent".
  `gate` supported `--actor` and never received one.
- 82 parse errors carry at most three leading non-flag tokens; the flag that
  broke the parse is unknown, so "missing id" vs "bad flag" is `inferred`.
- `gate` exit 10 is counted as a refusal because the JSON/exit contract says
  so; a human reading 78 refusals as "friction" vs "correct refusals" is
  outside what telemetry can decide.
- Desktop `duration_ms` is process wall time on the study host; fleet timings
  include host load, so only within-env comparisons are made.

## Query map

| section | query |
|---|---|
| 1 | `q1` |
| 2 (verbs, errors, per-verb rate, reconciliation) | `q2` |
| 2 (0.2.0 baseline) | `q3` |
| 3 | `q4` |
| 4 | `q5` |
| 5 | `q6` |
| 6 | `q7`, `q8` |
| 7 | `q9` |
| fleet (0.2.0) | `q10` |
| 8 | `q11` |
| JSON | `q12` |
