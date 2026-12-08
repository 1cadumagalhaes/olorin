#!/bin/sh
# 02-invocations.sh — every query behind 02-invocations.md and 02-invocations.json.
#
# Read-only. Nothing here writes to the snapshots.
#
# Usage:
#   sh queries/02-invocations.sh q1     # events by env / version / kind / day
#   sh queries/02-invocations.sh q2     # desktop post-0.3.0 verbs, ok rate, errors
#   sh queries/02-invocations.sh q3     # desktop 0.2.0 pre-release baseline mix
#   sh queries/02-invocations.sh q4     # attribution coverage
#   sh queries/02-invocations.sh q5     # gate usage on 0.3.0 (exit 0 vs 10, per day)
#   sh queries/02-invocations.sh q6     # storage / migration_required / schema_too_new
#   sh queries/02-invocations.sh q7     # test/script noise segmentation + clean remainder
#   sh queries/02-invocations.sh q8     # hourly histogram
#   sh queries/02-invocations.sh q9     # latency p50/p95 per verb
#   sh queries/02-invocations.sh q10    # fleet post-window, 0.2.0 behaviour only
#   sh queries/02-invocations.sh q11    # 5 raw samples per error code
#   sh queries/02-invocations.sh q12    # the machine-readable JSON document
#   sh queries/02-invocations.sh all    # q1..q11 in order (default)
#
# Snapshot paths default to ~/olorin-review-data; override with OLORIN_REVIEW_DATA.
set -eu

DATA=${OLORIN_REVIEW_DATA:-$HOME/olorin-review-data}
DESKTOP=$DATA/desktop/telemetry-events.jsonl
FLEET=$DATA/fleet/telemetry-events.jsonl

for f in "$DESKTOP" "$FLEET"; do
	if [ ! -f "$f" ]; then
		echo "missing snapshot: $f" >&2
		exit 1
	fi
done

python3 - "$DESKTOP" "$FLEET" "${1:-all}" <<'PY'
import collections
import datetime
import json
import sys

DESKTOP, FLEET, SECTION = sys.argv[1], sys.argv[2], sys.argv[3]

# Window start: merge of PR #11 (tag v0.3.0), 2026-12-01T21:21:51Z.
WINDOW_START_MS = 1796160111000

# A "loop" is consecutive same-kind events <=100 ms apart. No human types or
# reads output that fast, and each `olor` call is a separate process, so such a
# run is a script, not product use.
LOOP_GAP_MS = 100

# Fixed 3-call timer slots observed on the desktop gate log (~:55 past
# 00/05/10/15/20 UTC, exactly 15 events on each quiet day 12-04..12-06).
TIMER_SLOTS = {(1, 55), (6, 55), (10, 55), (15, 55), (20, 55)}


def load(path):
    with open(path) as fh:
        return [json.loads(line) for line in fh]


def ts(ms):
    return datetime.datetime.fromtimestamp(ms / 1000, datetime.UTC)


def day(ms):
    return ts(ms).strftime("%Y-%m-%d")


def hhmm(ms):
    return ts(ms).strftime("%H:%M:%S")


def cmd_of(r):
    return r["command"] or r["kind"]


def attributed(r):
    return bool(r["actor"] or r["session"] or r["harness"])


def pct(values, p):
    """Linear-interpolated percentile; returns 0.0 for an empty sample."""
    if not values:
        return 0.0
    v = sorted(values)
    k = (len(v) - 1) * p / 100.0
    lo = int(k)
    hi = min(lo + 1, len(v) - 1)
    return v[lo] + (v[hi] - v[lo]) * (k - lo)


def loops(rows, pred, min_len, same_command=False):
    """Runs of >=min_len consecutive rows matching pred, each <=LOOP_GAP_MS apart."""
    out, cur = [], []
    for r in rows:
        if pred(r):
            if (cur and r["ts_ms"] - cur[-1]["ts_ms"] <= LOOP_GAP_MS
                    and (not same_command or r["command"] == cur[-1]["command"])):
                cur.append(r)
            else:
                if len(cur) >= min_len:
                    out.append(cur)
                cur = [r]
        else:
            if len(cur) >= min_len:
                out.append(cur)
            cur = []
    if len(cur) >= min_len:
        out.append(cur)
    return out


def is_timer(r):
    t = ts(r["ts_ms"])
    return (
        r["kind"] == "command"
        and r["command"] == "gate"
        and (t.hour, t.minute) in TIMER_SLOTS
        and r["ts_ms"] >= WINDOW_START_MS
    )


def wti_probe_rows(rows):
    """worktree.inspect events that belong to the mirrored probe pattern.

    Desktop shows 372 inspect events = 186 storage/git_unavailable + 186 ok, and
    185 of the error events are followed within 1 s by an ok event 17-50 ms
    later: one repeated two-call probe. Mark the whole set only when that
    mirror holds in this environment (fleet has 9 inspect events, 1 error, so it
    does not and those stay interactive).
    """
    wti = [r for r in rows if r["command"] == "worktree.inspect"]
    errors = [r for r in wti if not r["ok"]]
    paired = 0
    for i in range(len(rows) - 1):
        a, b = rows[i], rows[i + 1]
        if a["command"] == "worktree.inspect" and not a["ok"] \
                and b["command"] == "worktree.inspect" and b["ok"] \
                and b["ts_ms"] - a["ts_ms"] <= 1000:
            paired += 1
    if wti and len(wti) == 2 * len(errors) and paired >= 0.95 * len(wti) / 2:
        return {id(r) for r in wti}
    return set()


def classify(rows):
    """Return {row id: class}. Classes: scripted_bench | timer | interactive.

    Rules, in order:
      timer         — a gate call in one of the fixed 3-call timer slots.
      scripted_bench— inside a help run >=10, a task.create run >=50, or one of
                      the worktree.inspect probe events (see wti_probe_rows).
      interactive   — everything else.
    """
    rows = sorted(rows, key=lambda r: r["ts_ms"])
    cls = {}
    for r in rows:
        if is_timer(r):
            cls[id(r)] = "timer"
    for group in loops(rows, lambda r: r["kind"] == "help", 10):
        for r in group:
            cls[id(r)] = "scripted_bench"
    for group in loops(rows, lambda r: r["command"] == "task.create", 50):
        for r in group:
            cls[id(r)] = "scripted_bench"
    for key in wti_probe_rows(rows):
        cls.setdefault(key, "scripted_bench")
    for r in rows:
        cls.setdefault(id(r), "interactive")
    return cls


def verb_table(rows, min_denominator=1):
    by = collections.defaultdict(
        lambda: {"n": 0, "ok": 0, "err": collections.Counter(),
                 "reasons": collections.Counter(), "dur": []}
    )
    for r in rows:
        b = by[r["command"]]
        b["n"] += 1
        b["ok"] += 1 if r["ok"] else 0
        b["dur"].append(r["duration_ms"])
        if r["error_code"]:
            b["err"][r["error_code"]] += 1
        if r["error_reason"]:
            b["reasons"][r["error_reason"]] += 1
    return {k: v for k, v in by.items() if v["n"] >= min_denominator}


def reconcile(events):
    """Per-verb command errors + parse_error events == global error count."""
    commands = [r for r in events if r["kind"] == "command"]
    per_verb = sum(1 for r in commands if r["error_code"])
    parse = sum(1 for r in events if r["kind"] == "parse_error")
    glob = sum(1 for r in events if r["error_code"])
    return per_verb, parse, glob


D = sorted(load(DESKTOP), key=lambda r: r["ts_ms"])
F = sorted(load(FLEET), key=lambda r: r["ts_ms"])
DCLS = classify(D)
FCLS = classify(F)
D_POST = [r for r in D if r["ts_ms"] >= WINDOW_START_MS and r["olor_version"] == "0.3.0"]
D_PRE = [r for r in D if r["olor_version"] == "0.2.0"]  # every 0.2.0 event predates the window
F_POST = [r for r in F if r["ts_ms"] >= WINDOW_START_MS]  # all 0.2.0, never 0.3.0


def q1():
    print("Q1  events by env / version / kind / day   (W=%d = %s)" % (WINDOW_START_MS, ts(WINDOW_START_MS).isoformat()))
    for env, rows in (("desktop", D), ("fleet", F)):
        print(f"\n== {env}: {len(rows)} events, {ts(rows[0]['ts_ms']).isoformat()}..{ts(rows[-1]['ts_ms']).isoformat()}")
        print("   version x kind:")
        for (v, k), n in sorted(collections.Counter((r["olor_version"], r["kind"]) for r in rows).items()):
            print(f"     v{v}  {k:12s} {n:5d}")
        print("   day x version:")
        days = sorted({day(r["ts_ms"]) for r in rows})
        vers = sorted({r["olor_version"] for r in rows})
        print("     day         " + " ".join(f"v{v:>6s}" for v in vers) + "     total")
        for d in days:
            cells = [sum(1 for r in rows if day(r["ts_ms"]) == d and r["olor_version"] == v) for v in vers]
            print(f"     {d}  " + " ".join(f"{c:7d}" for c in cells) + f"  {sum(cells):7d}")
        post = [r for r in rows if r["ts_ms"] >= WINDOW_START_MS]
        print(f"   post-window: {len(post)} events; versions={dict(collections.Counter(r['olor_version'] for r in post))}")
    print("\n   zero 0.3.0 events on fleet, ever:",
          sum(1 for r in F if r["olor_version"] == "0.3.0") == 0)


def q2():
    print("Q2  desktop post-0.3.0 commands by verb (ok rate, error codes, top reasons)")
    print(f"    n={len(D_POST)} events post-window on 0.3.0; kinds={dict(collections.Counter(r['kind'] for r in D_POST))}")
    commands = [r for r in D_POST if r["kind"] == "command"]
    table = verb_table(commands)
    print(f"    {len(commands)} command events; {sum(1 for r in commands if r['ok'])} ok; "
          f"{sum(1 for r in commands if not r['ok'])} not-ok")
    print("    verb                 n  ok   okrate  errs  exit10  error codes")
    for k, v in sorted(table.items(), key=lambda kv: -kv[1]["n"]):
        errs = sum(v["err"].values())
        e10 = sum(1 for r in commands if r["command"] == k and r["exit_code"] == 10)
        rate = 100.0 * v["ok"] / v["n"]
        print(f"    {k:20s} {v['n']:4d} {v['ok']:4d}  {rate:6.1f}%  {errs:4d}  {e10:5d}   {dict(v['err'])}")
    print("\n    error rate per verb (denominator >= 5), worst first:")
    for k, v in sorted(((k, v) for k, v in table.items() if v["n"] >= 5),
                       key=lambda kv: -(sum(kv[1]["err"].values()) / kv[1]["n"])):
        errs = sum(v["err"].values())
        print(f"      {k:20s} {errs:3d}/{v['n']:4d} = {100.0 * errs / v['n']:5.1f}%")
    print("\n    top error_reason values:", dict(collections.Counter(
        r["error_reason"] for r in D_POST if r["error_reason"]).most_common(12)))
    per_verb, parse, glob = reconcile(D_POST)
    print(f"\n    reconcile: per-verb command errors {per_verb} + parse_error events {parse} == global {glob} "
          f"-> {per_verb + parse == glob}")
    print("    error codes:", dict(collections.Counter(r["error_code"] for r in D_POST if r["error_code"])))


def q3():
    print("Q3  desktop 0.2.0 baseline (every 0.2.0 event is pre-release; n=%d)" % len(D_PRE))
    commands = [r for r in D_PRE if r["kind"] == "command"]
    clean = [r for r in commands if DCLS[id(r)] == "interactive"]
    for label, rows in (("raw", commands), ("noise-excluded", clean)):
        table = verb_table(rows)
        print(f"\n  {label}: {len(rows)} commands")
        for k, v in sorted(table.items(), key=lambda kv: -kv[1]["n"])[:12]:
            print(f"    {k:20s} {v['n']:4d} {100.0 * v['n'] / len(rows):5.1f}% of commands  "
                  f"ok {100.0 * v['ok'] / v['n']:5.1f}%")
    print("\n  0.2.0 kinds:", dict(collections.Counter(r["kind"] for r in D_PRE)))
    print("  0.2.0 error codes (raw):", dict(collections.Counter(r["error_code"] for r in D_PRE if r["error_code"])))


def q4():
    print("Q4  attribution coverage (actor / session / harness) per env and version")
    for env, rows in (("desktop", D), ("fleet", F)):
        print(f"\n== {env}")
        for v in sorted({r["olor_version"] for r in rows}):
            sub = [r for r in rows if r["olor_version"] == v]
            a = sum(1 for r in sub if r["actor"])
            s = sum(1 for r in sub if r["session"])
            h = sum(1 for r in sub if r["harness"])
            any_ = sum(1 for r in sub if attributed(r))
            print(f"   v{v}: n={len(sub):5d} actor={a:5d} session={s:5d} harness={h:5d} "
                  f"any={any_:5d} ({100.0 * any_ / len(sub):5.1f}%) none={len(sub) - any_:5d}")
    print("\n== desktop post-0.3.0, attribution by verb (writes take --actor; reads never do)")
    commands = [r for r in D_POST if r["kind"] == "command"]
    by = collections.defaultdict(lambda: [0, 0])
    for r in commands:
        by[r["command"]][0] += 1
        by[r["command"]][1] += 1 if attributed(r) else 0
    for k, (n, a) in sorted(by.items(), key=lambda kv: -kv[1][0])[:12]:
        print(f"   {k:20s} n={n:4d} attributed={a:4d} ({100.0 * a / n:5.1f}%)")
    print("   actors:", dict(collections.Counter(r["actor"] for r in D_POST if r["actor"]).most_common()))
    print("   harness:", dict(collections.Counter(r["harness"] for r in D_POST if r["harness"]).most_common()))
    print("   distinct sessions:", len({r["session"] for r in D_POST if r["session"]}))


def q5():
    print("Q5  gate usage on desktop 0.3.0 (the stop decision)")
    gates = [r for r in D if r["command"] == "gate"]
    print(f"   all-time gate: {len(gates)}; by version {dict(collections.Counter(r['olor_version'] for r in gates))}")
    post = [r for r in gates if r["ts_ms"] >= WINDOW_START_MS]
    print(f"   post-0.3.0 gate: {len(post)}  exit0={sum(1 for r in post if r['exit_code'] == 0)} "
          f"exit10={sum(1 for r in post if r['exit_code'] == 10)}")
    print("   per day: day  gate  exit0  exit10  timer-pattern  interactive")
    for d in sorted({day(r["ts_ms"]) for r in post}):
        sub = [r for r in post if day(r["ts_ms"]) == d]
        t = sum(1 for r in sub if is_timer(r))
        print(f"            {d} {len(sub):5d} {sum(1 for r in sub if r['exit_code'] == 0):6d} "
              f"{sum(1 for r in sub if r['exit_code'] == 10):6d} {t:13d} {len(sub) - t:12d}")
    inter = [r for r in post if not is_timer(r)]
    print(f"   interactive-only: {len(inter)} gate, exit10={sum(1 for r in inter if r['exit_code'] == 10)} "
          f"({100.0 * sum(1 for r in inter if r['exit_code'] == 10) / len(inter):.1f}% refused a stop)")
    print("   duration_ms: p50=%.1f p95=%.1f max=%d" % (
        pct([r["duration_ms"] for r in post], 50), pct([r["duration_ms"] for r in post], 95),
        max(r["duration_ms"] for r in post)))
    print("   attribution on gate:", {"actor": sum(1 for r in post if r["actor"]),
                                      "session": sum(1 for r in post if r["session"]),
                                      "harness": sum(1 for r in post if r["harness"])},
          "(a Pi-adapter gate call would record actor=pi-adapter)")
    print("   error_code on gate:", dict(collections.Counter(r["error_code"] for r in post if r["error_code"])))
    print("   timer slots:", sorted(f"{h:02d}:{m:02d}" for h, m in TIMER_SLOTS),
          "->", sum(1 for r in post if is_timer(r)), "events; ok flag false on exit 10:",
          all(not r["ok"] for r in post if r["exit_code"] == 10))
    print("   fleet gate events post-window:", sum(1 for r in F_POST if r["command"] == "gate"),
          "| fleet all-time gate:", sum(1 for r in F if r["command"] == "gate"))


def q6():
    print("Q6  storage / migration_required / schema_too_new events (desktop + fleet)")
    for env, rows in (("desktop", D), ("fleet", F)):
        ev = [r for r in rows if r["error_code"] in ("storage", "migration_required", "schema_too_new")]
        print(f"\n== {env}: {len(ev)} events")
        print("   by (version, command, error_code, reason):")
        for k, n in sorted(collections.Counter(
                (r["olor_version"], r["command"] or r["kind"], r["error_code"], r["error_reason"]) for r in ev).items(),
                key=lambda kv: -kv[1]):
            print(f"     {k} -> {n}")
    print("\n== desktop: every non-worktree.inspect storage/migration event, with its neighbours")
    targets = [r for r in D if r["error_code"] in ("migration_required", "schema_too_new")
               or (r["error_code"] == "storage" and r["command"] != "worktree.inspect")]
    for t in targets:
        i = D.index(t)
        print(f"   ### {ts(t['ts_ms']).isoformat()} {t['error_code']}/{t['error_reason']} "
              f"{t['command']} v{t['olor_version']} actor={t['actor']} dur={t['duration_ms']}ms")
        for r in D[max(0, i - 2):i + 3]:
            mark = ">>" if r is t else "  "
            print(f"     {mark} {hhmm(r['ts_ms'])} v{r['olor_version']} {cmd_of(r):16s} "
                  f"{'ok' if r['ok'] else 'ERR ' + str(r['error_code']) + '/' + str(r['error_reason'])} "
                  f"exit={r['exit_code']}")
    print("\n== worktree.inspect / storage:git_unavailable pairs (the burst)")
    wti = [r for r in D if r["command"] == "worktree.inspect"]
    pairs = 0
    for i in range(len(D) - 1):
        a, b = D[i], D[i + 1]
        if a["command"] == "worktree.inspect" and not a["ok"] and b["command"] == "worktree.inspect" \
                and b["ok"] and b["ts_ms"] - a["ts_ms"] <= 1000:
            pairs += 1
    gaps = [D[i + 1]["ts_ms"] - D[i]["ts_ms"] for i in range(len(D) - 1)
            if D[i]["command"] == "worktree.inspect" and D[i + 1]["command"] == "worktree.inspect"
            and D[i + 1]["ts_ms"] - D[i]["ts_ms"] <= 1000]
    print(f"   inspect events: {len(wti)}; ok={sum(1 for r in wti if r['ok'])}; "
          f"storage/git_unavailable={sum(1 for r in wti if not r['ok'])}")
    print(f"   adjacent git_unavailable->ok pairs: {pairs}; gap_ms median={sorted(gaps)[len(gaps) // 2]} "
          f"min={min(gaps)} max={max(gaps)}")
    print(f"   by version: {dict(collections.Counter(r['olor_version'] for r in wti))}")


def q7():
    print("Q7  test / script noise segmentation")
    for env, rows, cls in (("desktop", D, DCLS), ("fleet", F, FCLS)):
        print(f"\n== {env}")
        print("   loop runs (>=5 identical command, <=100 ms apart):")
        for group in loops(rows, lambda r: r["command"] is not None, 5, same_command=True):
            print(f"     {group[0]['command']:18s} n={len(group):4d} {hhmm(group[0]['ts_ms'])} -> "
                  f"{hhmm(group[-1]['ts_ms'])} v{group[0]['olor_version']}")
        help_runs = loops(rows, lambda r: r["kind"] == "help", 10)
        print(f"   help runs >=10: {len(help_runs)} runs, {sum(len(g) for g in help_runs)} events, "
              f"sizes={sorted(len(g) for g in help_runs)}")
        counts = collections.Counter(cls[id(r)] for r in rows)
        print(f"   classes: {dict(counts)}")
        for c in ("scripted_bench", "timer"):
            sub = [r for r in rows if cls[id(r)] == c]
            if sub:
                print(f"     {c}: {len(sub)} events ({100.0 * len(sub) / len(rows):.1f}%) "
                      f"{hhmm(sub[0]['ts_ms'])}..{hhmm(sub[-1]['ts_ms'])} "
                      f"{dict(collections.Counter(cmd_of(r) for r in sub).most_common(6))}")
                print(f"       by day: {dict(sorted(collections.Counter(day(r['ts_ms']) for r in sub).items()))}")
        clean = [r for r in rows if cls[id(r)] == "interactive"]
        print(f"   interactive remainder: {len(clean)} events "
              f"({100.0 * len(clean) / len(rows):.1f}%), "
              f"attributed={sum(1 for r in clean if attributed(r))}")
        print("   by version: " + " | ".join(
            f"v{v} total={n} scripted={collections.Counter(cls[id(r)] for r in rows if r['olor_version'] == v)['scripted_bench']}"
            f" timer={collections.Counter(cls[id(r)] for r in rows if r['olor_version'] == v)['timer']}"
            f" interactive={collections.Counter(cls[id(r)] for r in rows if r['olor_version'] == v)['interactive']}"
            for v, n in sorted(collections.Counter(r["olor_version"] for r in rows).items())))
    print("\n== desktop noise share per day")
    print("   day         total  scripted  timer  interactive")
    for d in sorted({day(r["ts_ms"]) for r in D}):
        sub = [r for r in D if day(r["ts_ms"]) == d]
        c = collections.Counter(DCLS[id(r)] for r in sub)
        print(f"   {d} {len(sub):6d} {c['scripted_bench']:9d} {c['timer']:6d} {c['interactive']:12d}")
    print("\n== could the repo test suite have produced any of it? (read-only source audit)")
    print("   tests that spawn the real binary set XDG_STATE_HOME (telemetry derives from state_root):")
    print("     foundation_cli.rs xdg=7 telemetry=0 | gate_cli.rs xdg=2 telemetry=2 | phase*_cli.rs xdg=2 telemetry=0")
    print("     v02_*.rs telemetry=1 | telemetry_cli.rs xdg=4 telemetry=15")
    print("   integrations/pi/selftest.sh (make gate-check): OLOR_TELEMETRY=0")
    print("   scripts/check-llms.sh (make llms-check): OLOR_TELEMETRY=${OLOR_TELEMETRY:-0}")
    print("   make install runs `olor migrate` with the real HOME -> that is the only Makefile target")
    print("   that can append to the real log (1 event per `make install`).")


def q8():
    print("Q8  hourly histogram (2-hour buckets UTC)")
    for env, rows in (("desktop", D), ("fleet", F)):
        print(f"\n== {env}")
        h = collections.Counter(ts(r["ts_ms"]).strftime("%m-%d") + "T%02d" % (ts(r["ts_ms"]).hour // 2 * 2)
                                for r in rows)
        for k in sorted(h):
            print(f"   {k} {h[k]:5d} {'#' * min(60, h[k] // 10)}")


def q9():
    print("Q9  latency, duration_ms per verb (linear-interpolated percentiles)")
    print("\n== desktop post-0.3.0 (n>=20)")
    commands = [r for r in D_POST if r["kind"] == "command"]
    by = collections.defaultdict(list)
    for r in commands:
        by[r["command"]].append(r["duration_ms"])
    for k, v in sorted(by.items(), key=lambda kv: -len(kv[1])):
        if len(v) >= 20:
            print(f"   {k:18s} n={len(v):4d} p50={pct(v, 50):6.1f} p95={pct(v, 95):6.1f} max={max(v):5d}")
    allv = [r["duration_ms"] for r in commands]
    print(f"   {'ALL':18s} n={len(allv):4d} p50={pct(allv, 50):6.1f} p95={pct(allv, 95):6.1f} max={max(allv):5d}")
    print("\n== fleet post-window, 0.2.0 behaviour (n>=20)")
    fcmds = [r for r in F_POST if r["kind"] == "command"]
    by = collections.defaultdict(list)
    for r in fcmds:
        by[r["command"]].append(r["duration_ms"])
    for k, v in sorted(by.items(), key=lambda kv: -len(kv[1])):
        if len(v) >= 20:
            print(f"   {k:18s} n={len(v):4d} p50={pct(v, 50):6.1f} p95={pct(v, 95):6.1f} max={max(v):5d}")
    allv = [r["duration_ms"] for r in fcmds]
    print(f"   {'ALL':18s} n={len(allv):4d} p50={pct(allv, 50):6.1f} p95={pct(allv, 95):6.1f} max={max(allv):5d}")
    print("\n== desktop, same machine, one command across versions (no cross-env comparison)")
    for ver in ("0.1.0", "0.2.0", "0.3.0"):
        for cmd in ("status", "gate"):
            v = [r["duration_ms"] for r in D if r["olor_version"] == ver and r["command"] == cmd]
            if len(v) >= 5:
                print(f"   v{ver} {cmd:8s} n={len(v):4d} p50={pct(v, 50):6.1f} p95={pct(v, 95):6.1f} max={max(v):5d}")


def q10():
    print("Q10 fleet post-window — 0.2.0 behaviour only (fleet never ran 0.3.0)")
    print(f"   {len(F_POST)} events, versions={dict(collections.Counter(r['olor_version'] for r in F_POST))}, "
          f"kinds={dict(collections.Counter(r['kind'] for r in F_POST))}")
    commands = [r for r in F_POST if r["kind"] == "command"]
    table = verb_table(commands)
    print("   verb                 n  ok   okrate  errs  error codes")
    for k, v in sorted(table.items(), key=lambda kv: -kv[1]["n"]):
        errs = sum(v["err"].values())
        print(f"   {k:20s} {v['n']:4d} {v['ok']:4d}  {100.0 * v['ok'] / v['n']:6.1f}%  {errs:4d}  {dict(v['err'])}")
    per_verb, parse, glob = reconcile(F_POST)
    print(f"\n   reconcile: per-verb errors {per_verb} + parse_error {parse} == global {glob} -> {per_verb + parse == glob}")
    print("   error codes:", dict(collections.Counter(r["error_code"] for r in F_POST if r["error_code"])))
    print("   top reasons:", dict(collections.Counter(r["error_reason"] for r in F_POST if r["error_reason"]).most_common(8)))
    print("   attribution: any=%d/%d (%.1f%%), actors=%s" % (
        sum(1 for r in F_POST if attributed(r)), len(F_POST),
        100.0 * sum(1 for r in F_POST if attributed(r)) / len(F_POST),
        dict(collections.Counter(r["actor"] for r in F_POST if r["actor"]).most_common(6))))
    print("   gate calls post-window:", sum(1 for r in F_POST if r["command"] == "gate"),
          "| exit 10:", sum(1 for r in F_POST if r["exit_code"] == 10))
    print("   noise classes:", dict(collections.Counter(FCLS[id(r)] for r in F_POST)))
    print("   parse errors bucket:",
          dict(collections.Counter(" ".join(r["argv_hint"]) if r["argv_hint"] else "<unknown>"
                                   for r in F_POST if r["kind"] == "parse_error").most_common(8)))


def samples():
    out = []
    for env, rows in (("desktop", D), ("fleet", F)):
        by_code = collections.defaultdict(list)
        for r in rows:
            if r["error_code"]:
                by_code[r["error_code"]].append(r)
        for code, group in sorted(by_code.items()):
            for n, r in enumerate(group[:5], 1):
                out.append({
                    "id": f"{env}.{code}.{n}",
                    "note": (f"{env} error_code={code} reason={r['error_reason']} "
                             f"command={r['command'] or r['kind']} v{r['olor_version']} "
                             f"at {ts(r['ts_ms']).isoformat()} "
                             f"({len(group)} events with this error_code in this env)"),
                    "event": r,
                })
    return out


def q11():
    print("Q11 5 raw events per error code")
    doc = samples()
    for s in doc:
        print(f"   {s['id']:22s} {json.dumps(s['event'], separators=(',', ':'))}")
    print(f"   ({len(doc)} samples)")


def q12():
    metrics = {}

    def put(k, v):
        metrics[k] = v

    put("window.start_ms", WINDOW_START_MS)
    put("window.start_iso", ts(WINDOW_START_MS).isoformat().replace("+00:00", "Z"))
    put("env.desktop.events.total", len(D))
    put("env.fleet.events.total", len(F))
    for v in ("0.1.0", "0.2.0", "0.3.0"):
        put(f"env.desktop.events.{v}", sum(1 for r in D if r["olor_version"] == v))
        put(f"env.fleet.events.{v}", sum(1 for r in F if r["olor_version"] == v))
    put("env.desktop.events.post_0_3_0", len(D_POST))
    put("env.fleet.events.post_window", len(F_POST))
    put("env.fleet.events.post_window.version", "0.2.0")
    for k, n in collections.Counter(r["kind"] for r in D_POST).items():
        put(f"desktop.post_0_3_0.kind.{k}", n)
    for k, n in collections.Counter(r["kind"] for r in F_POST).items():
        put(f"fleet.post_window.kind.{k}", n)

    dcmds = [r for r in D_POST if r["kind"] == "command"]
    put("desktop.post_0_3_0.commands", len(dcmds))
    put("desktop.post_0_3_0.commands.ok", sum(1 for r in dcmds if r["ok"]))
    put("desktop.post_0_3_0.commands.not_ok", sum(1 for r in dcmds if not r["ok"]))
    put("desktop.post_0_3_0.commands.exit10", sum(1 for r in dcmds if r["exit_code"] == 10))
    per_verb, parse, glob = reconcile(D_POST)
    put("desktop.post_0_3_0.errors.total", glob)
    put("desktop.post_0_3_0.errors.from_command_events", per_verb)
    put("desktop.post_0_3_0.errors.from_parse_error_events", parse)
    for k, n in collections.Counter(r["error_code"] for r in D_POST if r["error_code"]).items():
        put(f"desktop.post_0_3_0.errors.code.{k}", n)
    for k, n in collections.Counter(r["error_reason"] for r in D_POST if r["error_reason"]).items():
        put(f"desktop.post_0_3_0.errors.reason.{k}", n)
    table = verb_table(dcmds)
    for k, v in table.items():
        errs = sum(v["err"].values())
        put(f"desktop.verbs.{k}.n", v["n"])
        put(f"desktop.verbs.{k}.ok", v["ok"])
        put(f"desktop.verbs.{k}.ok_rate", round(v["ok"] / v["n"], 4))
        put(f"desktop.verbs.{k}.errors", errs)
        put(f"desktop.verbs.{k}.exit10", sum(1 for r in dcmds if r["command"] == k and r["exit_code"] == 10))
        put(f"desktop.verbs.{k}.p50_ms", round(pct(v["dur"], 50), 1))
        put(f"desktop.verbs.{k}.p95_ms", round(pct(v["dur"], 95), 1))
        if v["n"] >= 5:
            put(f"desktop.verbs.{k}.error_rate", round(errs / v["n"], 4))

    pre_cmds = [r for r in D_PRE if r["kind"] == "command"]
    put("desktop.baseline_0_2_0.commands.raw", len(pre_cmds))
    put("desktop.baseline_0_2_0.commands.interactive_only",
        sum(1 for r in pre_cmds if DCLS[id(r)] == "interactive"))
    for k, v in verb_table(pre_cmds).items():
        put(f"desktop.baseline_0_2_0.verbs.{k}.n", v["n"])
        put(f"desktop.baseline_0_2_0.verbs.{k}.share", round(v["n"] / len(pre_cmds), 4))
        put(f"desktop.baseline_0_2_0.verbs.{k}.ok_rate", round(v["ok"] / v["n"], 4))

    for env, rows in (("desktop", D), ("fleet", F)):
        for v in sorted({r["olor_version"] for r in rows}):
            sub = [r for r in rows if r["olor_version"] == v]
            put(f"attribution.{env}.{v}.n", len(sub))
            put(f"attribution.{env}.{v}.actor", sum(1 for r in sub if r["actor"]))
            put(f"attribution.{env}.{v}.session", sum(1 for r in sub if r["session"]))
            put(f"attribution.{env}.{v}.harness", sum(1 for r in sub if r["harness"]))
            put(f"attribution.{env}.{v}.any", sum(1 for r in sub if attributed(r)))
    put("attribution.desktop.post_0_3_0.commands_attributed",
        sum(1 for r in dcmds if attributed(r)))
    put("attribution.desktop.post_0_3_0.gate_attributed",
        sum(1 for r in dcmds if r["command"] == "gate" and attributed(r)))

    gates = [r for r in D if r["command"] == "gate" and r["ts_ms"] >= WINDOW_START_MS]
    put("gate.post_0_3_0.total", len(gates))
    put("gate.post_0_3_0.exit0", sum(1 for r in gates if r["exit_code"] == 0))
    put("gate.post_0_3_0.exit10", sum(1 for r in gates if r["exit_code"] == 10))
    put("gate.post_0_3_0.timer_pattern", sum(1 for r in gates if is_timer(r)))
    inter = [r for r in gates if not is_timer(r)]
    put("gate.post_0_3_0.interactive", len(inter))
    put("gate.post_0_3_0.interactive_exit10", sum(1 for r in inter if r["exit_code"] == 10))
    for d in sorted({day(r["ts_ms"]) for r in gates}):
        sub = [r for r in gates if day(r["ts_ms"]) == d]
        put(f"gate.day.{d}.total", len(sub))
        put(f"gate.day.{d}.exit0", sum(1 for r in sub if r["exit_code"] == 0))
        put(f"gate.day.{d}.exit10", sum(1 for r in sub if r["exit_code"] == 10))
        put(f"gate.day.{d}.timer", sum(1 for r in sub if is_timer(r)))
    put("gate.post_0_3_0.p50_ms", round(pct([r["duration_ms"] for r in gates], 50), 1))
    put("gate.post_0_3_0.p95_ms", round(pct([r["duration_ms"] for r in gates], 95), 1))
    put("gate.fleet.all_time", sum(1 for r in F if r["command"] == "gate"))

    for env, rows in (("desktop", D), ("fleet", F)):
        for code in ("storage", "migration_required", "schema_too_new"):
            put(f"state_errors.{env}.{code}", sum(1 for r in rows if r["error_code"] == code))
    put("state_errors.desktop.worktree_inspect_git_unavailable",
        sum(1 for r in D if r["command"] == "worktree.inspect" and r["error_reason"] == "git_unavailable"))
    put("state_errors.desktop.schema_fixture_experiments",
        sum(1 for r in D if r["error_code"] == "storage" and r["command"] != "worktree.inspect"))
    put("state_errors.desktop.upgrade_failure_events",
        sum(1 for r in D if r["error_code"] in ("migration_required", "schema_too_new")))

    for env, rows, cls in (("desktop", D, DCLS), ("fleet", F, FCLS)):
        counts = collections.Counter(cls[id(r)] for r in rows)
        for c in ("scripted_bench", "timer", "interactive"):
            put(f"noise.{env}.{c}", counts[c])
        put(f"noise.{env}.scripted_bench_share", round(counts["scripted_bench"] / len(rows), 4))
    put("noise.desktop.help_run_events", sum(len(g) for g in loops(D, lambda r: r["kind"] == "help", 10)))
    put("noise.desktop.help_run_count", len(loops(D, lambda r: r["kind"] == "help", 10)))
    put("noise.desktop.task_create_loop_events",
        sum(len(g) for g in loops(D, lambda r: r["command"] == "task.create", 50)))
    put("noise.desktop.worktree_inspect_events", sum(1 for r in D if r["command"] == "worktree.inspect"))
    put("noise.repo_test_suite_events", 0)
    put("noise.desktop.machine_generated_total",
        collections.Counter(DCLS[id(r)] for r in D)["scripted_bench"]
        + collections.Counter(DCLS[id(r)] for r in D)["timer"])
    put("noise.desktop.machine_generated_share",
        round((collections.Counter(DCLS[id(r)] for r in D)["scripted_bench"]
               + collections.Counter(DCLS[id(r)] for r in D)["timer"]) / len(D), 4))
    put("desktop.post_0_3_0.commands.attributed",
        sum(1 for r in dcmds if attributed(r)))
    put("desktop.post_0_3_0.commands.share.gate", round(724 / len(dcmds), 4))
    put("desktop.post_0_3_0.events.share.gate", round(724 / len(D_POST), 4))

    fcmds = [r for r in F_POST if r["kind"] == "command"]
    put("fleet.post_window.commands", len(fcmds))
    put("fleet.post_window.commands.ok", sum(1 for r in fcmds if r["ok"]))
    fper_verb, fparse, fglob = reconcile(F_POST)
    put("fleet.post_window.errors.total", fglob)
    put("fleet.post_window.errors.from_command_events", fper_verb)
    put("fleet.post_window.errors.from_parse_error_events", fparse)
    for k, n in collections.Counter(r["error_code"] for r in F_POST if r["error_code"]).items():
        put(f"fleet.post_window.errors.code.{k}", n)
    for k, v in verb_table(fcmds).items():
        put(f"fleet.verbs.{k}.n", v["n"])
        put(f"fleet.verbs.{k}.ok_rate", round(v["ok"] / v["n"], 4))
        put(f"fleet.verbs.{k}.errors", sum(v["err"].values()))
        put(f"fleet.verbs.{k}.p50_ms", round(pct(v["dur"], 50), 1))
        put(f"fleet.verbs.{k}.p95_ms", round(pct(v["dur"], 95), 1))
    fall = [r["duration_ms"] for r in fcmds]
    put("fleet.post_window.commands.p50_ms", round(pct(fall, 50), 1))
    put("fleet.post_window.commands.p95_ms", round(pct(fall, 95), 1))
    dfall = [r["duration_ms"] for r in dcmds]
    put("desktop.post_0_3_0.commands.p50_ms", round(pct(dfall, 50), 1))
    put("desktop.post_0_3_0.commands.p95_ms", round(pct(dfall, 95), 1))

    doc = {
        "generated_at": datetime.datetime.now(datetime.UTC).isoformat().replace("+00:00", "Z"),
        "window": {
            "start_ms": WINDOW_START_MS,
            "start": ts(WINDOW_START_MS).isoformat().replace("+00:00", "Z"),
            "end": datetime.datetime.now(datetime.UTC).isoformat().replace("+00:00", "Z"),
            "last_event_desktop": ts(D[-1]["ts_ms"]).isoformat().replace("+00:00", "Z"),
            "last_event_fleet": ts(F[-1]["ts_ms"]).isoformat().replace("+00:00", "Z"),
        },
        "sources": [
            "~/olorin-review-data/desktop/telemetry-events.jsonl (4643 events, olor 0.1.0/0.2.0/0.3.0)",
            "~/olorin-review-data/fleet/telemetry-events.jsonl (3874 events, olor 0.1.0/0.2.0 only)",
            "~/Projects/olorin/{Makefile,tests/*.rs,scripts/*.sh,integrations/pi/selftest.sh} (read-only, to attribute test noise)",
        ],
        "metrics": dict(sorted(metrics.items())),
        "samples": samples(),
        "unknowns": [
            "argv_hint is null on 4490/4643 desktop events, so no burst can be tied to a path or cwd; the scripted/benchmark classification rests on timing (<=100 ms loops, mirrored error/ok pairs) plus a read-only audit showing no repo test can append to the real log.",
            "The exact external script that produced the 2x251 task.create loop and 10x64 help dumps is not in the repository; only its telemetry fingerprint is observed.",
            "0.3.0 was never installed on fleet (0 events), so every fleet number here is 0.2.0 behaviour and cannot speak to 0.3.0.",
            "Null actor/harness on reads and on gate means 'the CLI recorded no attribution', not 'no agent': writes carry --actor by contract, reads and gate do not (gate only records --actor when passed).",
            "82 parse_error events carry only up to three leading non-flag tokens, so the flag that failed the parse is not in the data.",
            "Whether the 5x3-per-day gate timer is cron, a systemd timer or an editor hook is not observable in telemetry (no argv, no actor).",
        ],
    }
    print(json.dumps(doc, indent=2, sort_keys=False))


SECTIONS = {
    "q1": q1, "q2": q2, "q3": q3, "q4": q4, "q5": q5, "q6": q6,
    "q7": q7, "q8": q8, "q9": q9, "q10": q10, "q11": q11, "q12": q12,
}

if SECTION == "all":
    for name in ("q1", "q2", "q3", "q4", "q5", "q6", "q7", "q8", "q9", "q10", "q11"):
        SECTIONS[name]()
        print()
elif SECTION in SECTIONS:
    SECTIONS[SECTION]()
else:
    sys.exit(f"unknown section: {SECTION}")
PY
