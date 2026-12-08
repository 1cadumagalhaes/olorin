#!/usr/bin/env bash
# 05-friction.sh — friction forensics queries for the Olorin 0.3.0 usage study.
#
# Every number in 05-friction.md / 05-friction.json is produced by one of these
# queries. Nothing here writes: both SQLite files are opened with mode=ro, and
# no Olorin verb is invoked.
#
# Usage:
#   bash queries/05-friction.sh            # run every query, in order
#   bash queries/05-friction.sh q3 q7      # run selected queries
#
# Environment (all overridable):
#   DATA=$HOME/olorin-review-data   frozen snapshots, pulled 2026-12-07
#   START_MS=1796160111000          v0.3.0 merge (2026-12-01T21:21:51Z)
#   END_MS=1796681861000            snapshot freeze (2026-12-07T22:17:41Z)
set -euo pipefail

export DATA="${DATA:-$HOME/olorin-review-data}"
export START_MS="${START_MS:-1796160111000}"
export END_MS="${END_MS:-1796681861000}"
export REPO_ROOT="${REPO_ROOT:-$(cd "$(dirname "$0")/../../../.." && pwd)}"

python3 - "$@" <<'PY'
import collections
import datetime
import json
import os
import re
import sqlite3
import statistics
import subprocess
import sys
import uuid

DATA = os.environ["DATA"]
START = int(os.environ["START_MS"])
END = int(os.environ["END_MS"])
ROOT = os.environ["REPO_ROOT"]
ENVS = ("desktop", "fleet")
DAY = 86_400_000


def utc(ms):
    return datetime.datetime.fromtimestamp(ms / 1000, datetime.UTC).strftime("%Y-%m-%dT%H:%M:%SZ")


def events(env):
    path = os.path.join(DATA, env, "telemetry-events.jsonl")
    return [json.loads(line) for line in open(path) if line.strip()]


def ev_ts(env):
    return events(env)


def db(env):
    path = os.path.join(DATA, env, "olorin.sqlite3")
    conn = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    conn.row_factory = sqlite3.Row
    return conn


def tid(blob):
    return str(uuid.UUID(bytes=blob)) if isinstance(blob, (bytes, bytearray)) else blob


def show(rows, columns=None, limit=40):
    rows = list(rows)
    if not rows:
        print("  (none)")
        return
    cols = columns or list(rows[0].keys())
    print("  " + " | ".join(cols))
    for row in rows[:limit]:
        print("  " + " | ".join(str(tid(row[c]) if isinstance(row[c], (bytes, bytearray)) else row[c]) for c in cols))
    if len(rows) > limit:
        print(f"  ... {len(rows)} rows")


def showq(conn, sql, args=(), limit=40):
    show(conn.execute(sql, args), limit=limit)


def header(name, note=""):
    print()
    print("=" * 78)
    print(f"{name}  {note}".rstrip())
    print("=" * 78)


def inwin(e):
    return e["ts_ms"] >= START


# ---------------------------------------------------------------- q0 provenance
def q0():
    header("q0", "provenance: snapshot files, window bounds, event volumes")
    print(f"  START_MS={START} ({utc(START)})   END_MS={END} ({utc(END)})")
    for env in ENVS:
        path = os.path.join(DATA, env, "olorin.sqlite3")
        st = os.stat(path)
        ev = events(env)
        win = [e for e in ev if inwin(e)]
        ver = collections.Counter(e["olor_version"] for e in win)
        print(f"  {env}: db_user_version={db(env).execute('pragma user_version').fetchone()[0]}"
              f" db_mtime={utc(st.st_mtime * 1000)} events={len(ev)} window_events={len(win)}"
              f" window_versions={dict(ver)}")
        print(f"         telemetry_span={utc(ev[0]['ts_ms'])}..{utc(ev[-1]['ts_ms'])}")


# ------------------------------------------------------- q1 recount (authoritative)
def q1():
    header("q1", "RECOUNT every error_code, all-time and in-window, per environment")
    claimed = {
        "desktop": {"usage": 231, "storage": 201, "invalid_transition": 29, "conflict": 10,
                    "migration_required": 4, "schema_too_new": 2, "not_found": 1},
        "fleet": {"usage": 163, "invalid_transition": 38, "conflict": 15, "not_found": 7, "storage": 1},
    }
    for env in ENVS:
        ev = events(env)
        allc = collections.Counter(e["error_code"] for e in ev if e.get("error_code"))
        winc = collections.Counter(e["error_code"] for e in ev if e.get("error_code") and inwin(e))
        print(f"  -- {env}")
        print(f"  {'code':20} {'all-time':>9} {'in-window':>10} {'claimed':>8} {'match':>6}")
        for code in sorted(set(allc) | set(claimed[env])):
            a = allc.get(code, 0)
            claim = claimed[env].get(code, 0)
            print(f"  {code:20} {a:9} {winc.get(code, 0):10} {claim:8} "
                  f"{'yes' if a == claim else 'NO':>6}")
        print(f"  {'TOTAL':20} {sum(allc.values()):9} {sum(winc.values()):10}")


# ------------------------------------------------- q2 error matrix command x reason
def label(e):
    if e["kind"] == "parse_error":
        return "parse:" + " ".join(e["argv_hint"] or [])
    return e["command"] or "-"


def q2():
    header("q2", "error clusters: command/argv x reason x version, first/last ts, window count")
    for env in ENVS:
        print(f"  -- {env}")
        errs = [e for e in events(env) if e.get("error_code")]
        groups = collections.defaultdict(list)
        for e in errs:
            groups[(label(e), e.get("error_reason"), e["olor_version"])].append(e)
        print(f"  {'cluster':30} {'reason':26} {'ver':6} {'n':>4} {'win':>4} {'first':20} {'last':20}")
        for key, hits in sorted(groups.items(), key=lambda kv: -len(kv[1]))[:22]:
            print(f"  {key[0][:30]:30} {str(key[1])[:26]:26} {key[2]:6} {len(hits):4}"
                  f" {sum(1 for e in hits if inwin(e)):4}"
                  f" {utc(min(e['ts_ms'] for e in hits)):20}"
                  f" {utc(max(e['ts_ms'] for e in hits)):20}")


# ------------------------------------------------- q2w window-only cluster ranking
def q2w():
    header("q2w", "in-window cluster ranking (what the study window actually contains)")
    for env in ENVS:
        print(f"  -- {env}")
        errs = [e for e in events(env) if e.get("error_code") and inwin(e)]
        groups = collections.defaultdict(list)
        for e in errs:
            groups[(label(e), e.get("error_reason"))].append(e)
        print(f"  {'cluster':26} {'reason':26} {'n':>4}  sample_ts_ms   sample_utc")
        for key, hits in sorted(groups.items(), key=lambda kv: -len(kv[1]))[:14]:
            first = hits[0]
            print(f"  {key[0][:26]:26} {str(key[1])[:26]:26} {len(hits):4}  {first['ts_ms']}"
                  f"  {utc(first['ts_ms'])}")


# ------------------------------------------------- q3 parse-error buckets
def q3():
    header("q3", "parse_error (clap, exit 2) buckets by argv_hint x version")
    for env in ENVS:
        print(f"  -- {env}")
        pe = [e for e in events(env) if e["kind"] == "parse_error"]
        print(f"     parse_errors={len(pe)} in_window={sum(1 for e in pe if inwin(e))}"
              f" exit_codes={dict(collections.Counter(e['exit_code'] for e in pe))}"
              f" versions={dict(collections.Counter(e['olor_version'] for e in pe))}")
        win = [e for e in pe if inwin(e)]
        for hint, n in collections.Counter(" ".join(e["argv_hint"] or ["<unknown-verb>"]) for e in win).most_common(12):
            print(f"     window {n:3}  argv_hint={hint!r}")


# ------------------------------------------------- q4 test-noise proof
def q4():
    header("q4", "worktree.inspect storage errors: paired-harness proof (test noise)")
    for env in ENVS:
        ev = [e for e in events(env) if e["command"] == "worktree.inspect"]
        fails = [e for e in ev if e.get("error_code") == "storage"]
        pairs, gaps = 0, []
        for a, b in zip(ev, ev[1:]):
            if not a["ok"] and b["ok"] and b["ts_ms"] - a["ts_ms"] < 2000:
                pairs += 1
                gaps.append(b["ts_ms"] - a["ts_ms"])
        print(f"  {env}: inspect_calls={len(ev)} storage_failures={len(fails)}"
              f" ok_calls={sum(1 for e in ev if e['ok'])}"
              f" fail_then_ok_under_2s={pairs}"
              f" median_gap_ms={statistics.median(gaps) if gaps else None}"
              f" failures_in_window={sum(1 for e in fails if inwin(e))}"
              f" actors={dict(collections.Counter(e['actor'] for e in fails))}")
        print(f"     by version={dict(collections.Counter(e['olor_version'] for e in fails))}"
              f" by day={dict(collections.Counter(utc(e['ts_ms'])[:10] for e in fails).most_common(6))}")


# ------------------------------------------------ q5 attribution coverage
def q5():
    header("q5", "attribution: actor/session/harness null share, window")
    for env in ENVS:
        win = [e for e in events(env) if inwin(e)]
        err = [e for e in win if e.get("error_code")]
        print(f"  {env}: window={len(win)} actor_null={sum(1 for e in win if not e['actor'])}"
              f" session_null={sum(1 for e in win if not e['session'])}"
              f" | errored={len(err)} errored_with_actor={sum(1 for e in err if e['actor'])}")
        print(f"    actors={dict(collections.Counter(e['actor'] for e in win).most_common(8))}")


# ------------------------------------------------ q6 cost of a runtime error
def q6():
    header("q6", "cost: seconds from a runtime error to the next success of the same command")
    for env in ENVS:
        ev = [e for e in events(env) if inwin(e)]
        lags, unrecovered = [], 0
        for i, e in enumerate(ev):
            if not e.get("error_code") or e["kind"] == "parse_error" or not e["command"]:
                continue
            hit = next((f for f in ev[i + 1:]
                        if f["ts_ms"] - e["ts_ms"] <= 900_000
                        and f["command"] == e["command"] and f["ok"]), None)
            if hit:
                lags.append((hit["ts_ms"] - e["ts_ms"]) / 1000)
            else:
                unrecovered += 1
        if lags:
            print(f"  {env}: runtime_errors={len(lags) + unrecovered} recovered_within_15min={len(lags)}"
                  f" never_recovered={unrecovered} median_s={statistics.median(lags):.1f}"
                  f" p90_s={sorted(lags)[int(len(lags) * 0.9)]:.1f} max_s={max(lags):.1f}")


# ------------------------------------------------ q7 per-repo state friction
REPO_SQL = """
with repo as (
  select distinct r.id rid, r.canonical_git_common_dir dir
  from work_items w join work_item_repositories wr on wr.work_item_id = w.id
  join repositories r on r.id = wr.repository_id),
t as (select id tid, work_item_id wid from tasks)
select dir,
 (select count(*) from t join repo x on x.rid in
    (select repository_id from work_item_repositories where work_item_id = t.wid)
  where x.dir = repo.dir) tasks,
 (select count(*) from stages s join t on t.tid = s.task_id join repo x on x.rid in
    (select repository_id from work_item_repositories where work_item_id = t.wid)
  where x.dir = repo.dir) stages,
 (select count(*) from stages s join t on t.tid = s.task_id join repo x on x.rid in
    (select repository_id from work_item_repositories where work_item_id = t.wid)
  where x.dir = repo.dir and s.required = 1
    and not exists(select 1 from attempts a where a.stage_id = s.id)) req0,
 (select count(*) from attempts a join t on t.tid = a.task_id join repo x on x.rid in
    (select repository_id from work_item_repositories where work_item_id = t.wid)
  where x.dir = repo.dir and a.review_state = 'pending_review') pend,
 (select count(*) from claims cl join t on t.tid = cl.task_id join repo x on x.rid in
    (select repository_id from work_item_repositories where work_item_id = t.wid)
  where x.dir = repo.dir and cl.ended_at_ms is null and cl.expires_at_ms < {end}) expired,
 (select count(*) from findings f where f.disposition = 'open' and f.repository_id = repo.rid) open_f,
 (select count(*) from findings f where f.disposition = 'open' and f.repository_id = repo.rid
    and f.created_at_ms < {end} - 3 * 86400000) open_f3d,
 (select count(*) from task_closures tc join t on t.tid = tc.task_id join repo x on x.rid in
    (select repository_id from work_item_repositories where work_item_id = t.wid)
  where x.dir = repo.dir and tc.outcome = 'completed') done
from repo order by tasks desc
"""


def q7():
    header("q7", "state friction per repository (state as of snapshot freeze)")
    for env in ENVS:
        print(f"  -- {env}")
        show(db(env).execute(REPO_SQL.format(end=END)))


# ------------------------------------------------ q8 required stages, 0 attempts
def q8():
    header("q8", "required stages with zero attempts, split by task closure state")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select case when tc.task_id is null then 'open' else tc.outcome end closure,
                   count(*) n, min(s.created_at_ms) oldest
                 from stages s left join task_closures tc on tc.task_id = s.task_id
                 where s.required = 1
                   and not exists(select 1 from attempts a where a.stage_id = s.id)
                 group by 1 order by n desc""")
        showq(c, """select case when tc.task_id is null then 'open' else tc.outcome end closure,
                   count(*) n,
                   sum(case when s.created_at_ms < ? - 86400000 then 1 else 0 end) older_1d,
                   sum(case when s.created_at_ms < ? - 3 * 86400000 then 1 else 0 end) older_3d
                 from stages s left join task_closures tc on tc.task_id = s.task_id
                 where s.required = 1
                   and not exists(select 1 from attempts a where a.stage_id = s.id)
                 group by 1 order by n desc""", (END, END))
        print("     in-window only:")
        showq(c, """select case when tc.task_id is null then 'open' else tc.outcome end closure,
                   count(*) n
                 from stages s left join task_closures tc on tc.task_id = s.task_id
                 where s.required = 1 and s.created_at_ms >= ?
                   and not exists(select 1 from attempts a where a.stage_id = s.id)
                 group by 1 order by n desc""", (START,))


# -------------------------------------- q9 completed tasks missing a required attempt
def q9():
    header("q9", "tasks completed while a required stage has no accepted attempt")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select count(*) completed_tasks,
                   sum(case when bad.task_id is null then 0 else 1 end) missing_required
                 from task_closures tc
                 left join (select distinct s.task_id from stages s
                            where s.required = 1
                              and not exists(select 1 from attempts a
                                             where a.stage_id = s.id and a.review_state = 'accepted')
                           ) bad on bad.task_id = tc.task_id
                 where tc.outcome = 'completed'""")
        print("     offending tasks:")
        showq(c, """select t.id task_id, t.title, s.id stage_id, s.title stage_title
                 from task_closures tc join tasks t on t.id = tc.task_id
                 join stages s on s.task_id = t.id
                 where tc.outcome = 'completed' and s.required = 1
                   and not exists(select 1 from attempts a
                                  where a.stage_id = s.id and a.review_state = 'accepted')
                 limit 6""")


# ------------------------------------------------ q10 pending reviews > 1h
def q10():
    header("q10", "attempts stuck in pending_review for more than one hour")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select id, submitted_at_ms, (? - submitted_at_ms) / 1000 age_s
                 from attempts where review_state = 'pending_review'
                   and ? - submitted_at_ms > 3600000
                 order by submitted_at_ms""", (END, END))
        showq(c, """select count(*) pending_now,
                   sum(case when ? - submitted_at_ms > 3600000 then 1 else 0 end) older_than_1h
                 from attempts where review_state = 'pending_review'""", (END,))


# ------------------------------------------------ q11 stale active claims
def q11():
    header("q11", "claims never ended whose lease expired (abandoned work)")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select holder_actor, acquired_at_ms, expires_at_ms, lease_ms,
                   round((? - acquired_at_ms) / 3600000.0, 1) age_h
                 from claims where ended_at_ms is null and expires_at_ms < ?
                 order by acquired_at_ms""", (END, END))
        showq(c, """select count(*) open_claims,
                   sum(case when expires_at_ms < ? then 1 else 0 end) lapsed
                 from claims where ended_at_ms is null""", (END,))


# ------------------------------------------------ q12 findings open > 3d
def q12():
    header("q12", "findings still open after three days")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select disposition, count(*) n,
                   sum(case when disposition = 'open' and created_at_ms < ? - 3 * 86400000
                            then 1 else 0 end) open_over_3d
                 from findings group by 1""", (END,))


# ------------------------------------------------ q13 claim-recovery interruptions
def q13():
    header("q13", "attempts interrupted by claim recovery / release (all-time vs window)")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select interruption_reason, count(*) all_n,
                   sum(case when interrupted_at_ms >= ? then 1 else 0 end) window_n
                 from attempts where interruption_reason is not null group by 1
                 order by all_n desc""", (START,))
        showq(c, """select ended_by_actor, count(*) n, min(ended_at_ms) first, max(ended_at_ms) last
                 from claims where end_reason = 'recovered' group by 1 order by n desc""")


# ------------------------------------------------ q14 accepted attempts sans evidence
def q14():
    header("q14", "accepted attempts with zero evidence rows (closures without proof)")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select count(*) accepted,
                   sum(case when not exists(select 1 from evidence e where e.attempt_id = a.id)
                            then 1 else 0 end) no_evidence,
                   sum(case when a.started_at_ms >= ?
                             and not exists(select 1 from evidence e where e.attempt_id = a.id)
                            then 1 else 0 end) no_evidence_window
                 from attempts a where a.review_state = 'accepted'""", (START,))
        try:
            n = db(env).execute("select count(*) from attempt_evidence_waivers").fetchone()[0]
            print(f"     waivers recorded: {n}")
        except sqlite3.OperationalError:
            print("     waivers recorded: table absent (schema v5 has no waiver mechanic)")


# ------------------------------------------------ q15 phantom assignees
def q15():
    header("q15", "stage assignees that never act (assignment to a role name, not an actor)")
    for env in ENVS:
        ev = events(env)
        actors = {e["actor"] for e in ev if e["actor"]}
        holders = {r[0] for r in db(env).execute("select distinct holder_actor from claims")}
        rows = list(db(env).execute(
            "select assignee_actor, count(*) n from stage_assignments group by 1 order by n desc"))
        print(f"  -- {env} telemetry_actors={sorted(actors)}")
        for r in rows:
            tag = "phantom" if r[0] not in actors and r[0] not in holders else "real"
            print(f"     {r[0]:26} stages={r[1]:3} {tag}")


# ------------------------------------------------ q16 write volume / idempotency
def q16():
    header("q16", "idempotency receipts by operation (write volume) — duplicate keys impossible")
    for env in ENVS:
        print(f"  -- {env}")
        c = db(env)
        showq(c, """select operation, count(*) n from idempotency_keys group by 1
                 order by n desc limit 8""")
        showq(c, """select count(*) receipts, count(distinct key) distinct_keys from idempotency_keys""")


# ------------------------------------------------ q17 version skew (source)
def git_show(tag, path):
    return subprocess.run(["git", "-C", ROOT, "show", f"{tag}:{path}"],
                          capture_output=True, text=True, check=True).stdout


def q17():
    header("q17", "version skew: clap env fallbacks and submit flags, v0.2.0 vs v0.3.0")
    for tag in ("v0.2.0", "v0.3.0"):
        src = git_show(tag, "src/cli/mod.rs")
        print(f"  {tag}: args_with_env_fallback={src.count('env = \"OLOR_')}"
              f" actor_args={src.count('value_name = \"NAME\"')}"
              f" has_no_evidence_flag={'--no-evidence' in src or 'no_evidence: bool' in src}"
              f" has_gate_command={'Gate {\n' in src}")
    print("  (v0.2.0 `stage submit` declares --actor without env fallback: missing --actor is a"
          " clap parse error; v0.3.0 falls back to $OLOR_ACTOR)")


# ------------------------------------------------ q18 next_actions coverage
def q18():
    header("q18", "error hint coverage in the product source")
    out = subprocess.run(["grep", "-rn", "NextAction::new(", f"{ROOT}/src"],
                         capture_output=True, text=True).stdout.strip().splitlines()
    print(f"  NextAction::new( occurrences in src/: {len(out)}")
    for line in out:
        print(f"    {line.replace(ROOT + '/', '')[:120]}")
    err = open(f"{ROOT}/src/error.rs").read()
    print(f"  default in OlorError: next_actions initialized empty -> {'next_actions: Vec::new()' in err}")
    cli = open(f"{ROOT}/src/cli/mod.rs").read()
    print(f"  global clap flags: {len(re.findall(r'global = true', cli))} (--db-path only); "
          f"per-subcommand --path args: {cli.count('/// Path to inspect')}")
    print(f"  command identifiers: {len(re.findall(r'pub const COMMAND_[A-Z_]+', cli))};"
          f" clap --flag args: {cli.count('arg(long')};"
          f" verbs requiring --idempotency-key: {cli.count('idempotency_key: String')}")


# ------------------------------------------------ q19 transcript coverage
def q19():
    header("q19", "Pi transcript coverage: `olor` shell invocations after the window opened")
    root = os.path.expanduser("~/.pi/agent/sessions")
    skip = ("2026-12-07T22-13-34", "subagent-artifacts")  # this study's own sessions
    pat = re.compile(r"(^|[;&|\n(]\s*|&&\s*)(~?/\S*/)?olor\s+\w")
    hits, files = [], set()
    for dirpath, _dirnames, filenames in os.walk(root):
        if any(s in dirpath for s in skip):
            continue
        for fn in filenames:
            if fn != "session.jsonl":
                continue
            path = os.path.join(dirpath, fn)
            for line in open(path, errors="replace"):
                if "olor" not in line or '"toolCall"' not in line:
                    continue
                try:
                    obj = json.loads(line)
                except Exception:
                    continue
                ts = obj.get("timestamp") or ""
                if ts < "2026-12-01T21:21:51Z":
                    continue
                content = obj.get("message", {}).get("content")
                if not isinstance(content, list):
                    continue
                for part in content:
                    if isinstance(part, dict) and part.get("type") == "toolCall":
                        cmd = (part.get("arguments") or {}).get("command")
                        if isinstance(cmd, str) and pat.search(cmd):
                            hits.append((ts, cmd))
                            files.add(path)
    print(f"  olor shell invocations after {utc(START)}: {len(hits)} in {len(files)} session(s)")
    for ts, cmd in hits:
        print(f"    {ts}  {cmd[:150]}")
    win_events = sum(len([e for e in events(env) if inwin(e)]) for env in ENVS)
    print(f"  window telemetry events (both envs): {win_events}"
          f" -> transcript-attributed fraction = {len(hits)}/{win_events}"
          f" = {100.0 * len(hits) / win_events:.2f}%")


# ------------------------------------------------ q20 cluster samples
def q20():
    header("q20", "sample ts_ms for the top clusters (READY-WHEN evidence)")
    wanted = [
        ("desktop", lambda e: e["kind"] == "parse_error" and (e["argv_hint"] or []) == ["stage"]),
        ("desktop", lambda e: e["command"] == "stage.show" and e.get("error_reason") == "unknown_stage"),
        ("desktop", lambda e: e["command"] == "stage.claim" and e.get("error_reason") == "actor_not_assignee"),
        ("desktop", lambda e: e["command"] == "worktree.inspect" and e.get("error_code") == "storage"),
        ("fleet", lambda e: e["command"] == "stage.submit" and e.get("error_reason") == "claim_stale"),
        ("fleet", lambda e: e["command"] == "stage.recover" and e.get("error_reason") == "actor_not_owner_or_editor"),
        ("fleet", lambda e: e["kind"] == "parse_error" and (e["argv_hint"] or []) == ["stage", "claim"]),
    ]
    for env, pred in wanted:
        hits = [e for e in events(env) if pred(e)]
        if not hits:
            print(f"  {env}: (none)")
            continue
        first = hits[0]
        print(f"  {env} {first['command'] or 'parse:' + ' '.join(first['argv_hint'] or [])}"
              f" /{first.get('error_reason')} n={len(hits)}"
              f" sample_ts_ms={first['ts_ms']} ({utc(first['ts_ms'])})"
              f" in_window={sum(1 for e in hits if inwin(e))}")



# ------------------------------------------------ q21 test-vs-agent split
def q21():
    header("q21", "test noise vs agent use: fixture-actor share of events and errors")
    fixture = {"a", "s", "demo", "smoke", "test", "tester", "lab-tester"}
    for env in ENVS:
        ev = events(env)
        fx = [e for e in ev if e["actor"] in fixture]
        fx_err = [e for e in fx if e.get("error_code")]
        win = [e for e in ev if inwin(e)]
        print(f"  {env}: events={len(ev)} fixture_actor_events={len(fx)}"
              f" fixture_errors={len(fx_err)}"
              f" versions={dict(collections.Counter(e['olor_version'] for e in fx))}"
              f" days={dict(collections.Counter(utc(e['ts_ms'])[:10] for e in fx).most_common(4))}")
        print(f"     window events={len(win)} fixture_actor_in_window="
              f"{sum(1 for e in win if e['actor'] in fixture)}")


# ------------------------------------------------ q22 episode: retize-docs review
def q22():
    header("q22", "EP1/EP2: desktop 2026-12-07 17:22:50-17:26:40, retize-docs reviewer flow")
    lo, hi = 1796664170000, 1796664400000
    for e in events("desktop"):
        if lo <= e["ts_ms"] <= hi:
            print(f"  {utc(e['ts_ms'])} {e['kind']:11} {str(e['command'] or e['argv_hint'])[:22]:22}"
                  f" ok={str(e['ok'])[0]} {e['error_code']}/{e['error_reason']}"
                  f" actor={e['actor']}")
    c = db("desktop")
    print("  -- ledger rows for the three stages the reviewer touched")
    for sid in ("01a2517f-4b51-7781-80ab-be094c186f60",
                "01a2517f-4b51-7781-80ab-be0a7d16d05f",
                "01a2517f-4b51-7781-80ab-be0b0662f41e"):
        s = c.execute("select title, required from stages where id=?", (uuid.UUID(sid).bytes,)).fetchone()
        a = c.execute("""select attempt_number, lifecycle, execution_outcome, review_state,
                                submitted_at_ms, reviewed_at_ms, executor_actor,
                                (select count(*) from evidence e where e.attempt_id = attempts.id) ev
                         from attempts where stage_id=? and stage_id in (select stage_id from attempts)""",
                      (uuid.UUID(sid).bytes,)).fetchone()
        if s and a:
            print(f"  stage_{sid} {s['title'][:38]:38} attempt#{a['attempt_number']}"
                  f" {a['lifecycle']}/{a['execution_outcome']}/{a['review_state']}"
                  f" submit->review={round((a['reviewed_at_ms'] - a['submitted_at_ms']) / 1000)}s"
                  f" evidence={a['ev']}")


# ------------------------------------------------ q23 episode: stale-claim loop
def q23():
    header("q23", "EP3: fleet stale-claim recovery loop, +/-60s around every recover refusal")
    ev = [e for e in events("fleet")]
    for anchor in [e for e in ev if e["command"] == "stage.recover"
                   and e.get("error_reason") == "actor_not_owner_or_editor"]:
        print(f"  -- anchor {utc(anchor['ts_ms'])} ({anchor['ts_ms']})")
        for e in ev:
            if abs(e["ts_ms"] - anchor["ts_ms"]) <= 60_000:
                print(f"     {utc(e['ts_ms'])[11:]} {str(e['command'] or e['argv_hint'])[:20]:20}"
                      f" ok={str(e['ok'])[0]} {e['error_code']}/{e['error_reason']}"
                      f" a={e['actor']}")


# ------------------------------------------------ q24 episode: assignee mismatch
def q24():
    header("q24", "EP4: desktop stage.claim actor_not_assignee -> stage.assign -> claim")
    t = db("desktop").execute("select id from tasks where title like 'Run prototype x opencode-go%'").fetchone()
    if not t:
        print("  (task absent)")
        return
    showq(db("desktop"), """select s.title, sa.assignee_actor,
               (select count(*) from claims cl where cl.stage_id = s.id) claims
             from stages s left join stage_assignments sa on sa.stage_id = s.id
             where s.task_id = ? order by s.created_at_ms""", (t["id"],))


# ------------------------------------------------ q25 lease mechanics
def q25():
    header("q25", "EP3 mechanics: submits after lease expiry, attempts left active forever")
    for env in ENVS:
        c = db(env)
        n = c.execute("""select count(*) from attempts a join claims cl on cl.id = a.claim_id
                         where a.submitted_at_ms is not null
                           and a.submitted_at_ms > cl.expires_at_ms""").fetchone()[0]
        active = c.execute("select count(*) from attempts where lifecycle = 'active'").fetchone()[0]
        print(f"  {env}: submitted_after_lease_expiry={n} attempts_still_active={active}")
        showq(c, """select a.id, a.executor_actor, a.started_at_ms, cl.expires_at_ms,
                   round((? - a.started_at_ms) / 60000.0, 1) age_min
                 from attempts a join claims cl on cl.id = a.claim_id
                 where a.lifecycle = 'active' order by a.started_at_ms""", (END,))


# ------------------------------------------------ q26 error rate
def q26():
    header("q26", "error rate per environment inside the window")
    for env in ENVS:
        win = [e for e in events(env) if inwin(e)]
        err = [e for e in win if e.get("error_code")]
        pe = [e for e in err if e["kind"] == "parse_error"]
        print(f"  {env}: window_events={len(win)} errors={len(err)}"
              f" rate={100.0 * len(err) / len(win):.1f}%"
              f" parse_errors={len(pe)} runtime_errors={len(err) - len(pe)}")



# ------------------------------------------------ q27 conflict reasons
def q27():
    header("q27", "conflict reasons (idempotency-key reuse has NO reason detail)")
    for env in ENVS:
        c = [e for e in events(env) if e.get("error_code") == "conflict"]
        print(f"  {env}: n={len(c)} all={dict(collections.Counter(e.get('error_reason') for e in c))}")
        print(f"     in_window={dict(collections.Counter(e.get('error_reason') for e in c if inwin(e)))}")



# ------------------------------------------------ q28 episode band summary
def q28():
    header("q28", "EP5 band: fleet 2026-12-02T04:33:51Z-04:34:50Z, one session fan-out")
    lo, hi = 1796186031000, 1796186090000
    band = [e for e in events("fleet") if lo <= e["ts_ms"] <= hi]
    errs = [e for e in band if e.get("error_code")]
    print(f"  invocations={len(band)} errors={len(errs)}"
          f" parse={sum(1 for e in errs if e['kind'] == 'parse_error')}"
          f" domain={sum(1 for e in errs if e['kind'] == 'command')}"
          f" span_s={(errs[-1]['ts_ms'] - errs[0]['ts_ms']) / 1000:.1f}")
    for key, n in collections.Counter(
            (label(e), e.get("error_reason")) for e in errs).most_common():
        print(f"    {n:3} {key[0]:24} {key[1]}")
    print(f"  stage.show successes in band={sum(1 for e in band if e['command'] == 'stage.show' and e['ok'])}"
          f" sessions={set(e['session'] for e in band if e['session'])}")


def _qkey(name):
    m = re.fullmatch(r"q(\d+)([a-z]*)", name)
    return (int(m.group(1)), m.group(2))


QUERIES = {name: globals()[name] for name in sorted(
    (n for n in globals() if re.fullmatch(r"q\d+[a-z]*", n)), key=_qkey)}


def main(argv):
    selected = argv or list(QUERIES)
    for name in selected:
        QUERIES[name]()
    print()


if __name__ == "__main__":
    main(sys.argv[1:])
PY
