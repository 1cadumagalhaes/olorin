#!/usr/bin/env python3
"""03-threads.py -- T3 thread analysis for the Olorin 0.3.0 usage study (agent 3).

Read-only. Writes nothing. Prints one JSON object (compact by default).

Desktop (local live DB, opened mode=ro so the WAL is honoured):

    python3 docs/research/usage-review/queries/03-threads.py --env desktop

Fleet (never copy the DB over the network; the script is streamed to the remote
python and prints compact JSON on the remote stdout):

    ssh fleet python3 - --env fleet < docs/research/usage-review/queries/03-threads.py

Window: threads with created_at >= 2026-12-01T21:21:51Z (Olorin v0.3.0 tag,
epoch ms 1796160111000). We filter on *created_at* (when the unit of work was
opened) and separately report threads whose *updated_at* falls in the window, so
the choice is auditable. Post-window activity on pre-window threads is therefore
counted in `threads.pre_window_touched`, never mixed into the window cohort.

Single LIKE pass per env: the olor scan is one query
  WHERE thread_id IN (<window ids>) AND type IN ('command_execution','dynamic_tool')
    AND payload_json LIKE '%olor%'
followed by an in-process word-boundary regex (`(?<!\\w)olor(?!\\w)`) so that
"color", "valor" and "olorin" do not count.
"""

import argparse
import json
import os
import re
import sqlite3
import statistics
import sys
import time
from collections import Counter, defaultdict
from datetime import datetime, timezone

WINDOW_START_ISO = "2026-12-01T21:21:51Z"
WINDOW_START_MS = 1796160111000
# SQL prefix form: '2026-12-01T21:21:51' sorts below '2026-12-01T21:21:51.123Z',
# which the bare '...Z' literal does not.
WINDOW_START_SQL = "2026-12-01T21:21:51"
LIKE_CAP_SECONDS = 120.0

OLOR_RE = re.compile(r"(?<![\w])olor(?![\w])")
VERB_RE = re.compile(r"(?<![\w])olor\s+([^\s;|&<>]+)")
SHELL_STOP = re.compile(r"[;|&<>`\n]")
# Top-level verbs of `olor 0.3.0` (see `olor --help`), plus the read-only pair.
KNOWN_VERBS = {"status", "gate", "migrate", "repo", "worktree", "work", "task",
               "stage", "finding", "evidence", "ref", "init", "doctor", "telemetry"}
READ_ONLY_VERBS = {"status", "gate", "worktree"}
VERB_TOKEN = re.compile(r"[a-z][a-z0-9_-]{1,19}")


def iso_now():
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")


def parse_ts(value):
    if not value:
        return None
    try:
        return datetime.strptime(value.replace("Z", "+0000"),
                                 "%Y-%m-%dT%H:%M:%S.%f%z")
    except ValueError:
        try:
            return datetime.strptime(value.replace("Z", "+0000"),
                                     "%Y-%m-%dT%H:%M:%S%z")
        except ValueError:
            return None


def hours(a, b):
    if not a or not b:
        return None
    return round((b - a).total_seconds() / 3600.0, 3)


def dist(values):
    vals = sorted(v for v in values if v is not None)
    if not vals:
        return {"n": 0}
    def pct(p):
        idx = min(len(vals) - 1, int(round((p / 100.0) * (len(vals) - 1))))
        return round(vals[idx], 3)
    return {
        "n": len(vals),
        "total": round(sum(vals), 3),
        "mean": round(sum(vals) / len(vals), 3),
        "p50": pct(50),
        "p90": pct(90),
        "max": round(vals[-1], 3),
    }


def jload(raw):
    if not raw:
        return {}
    try:
        obj = json.loads(raw)
        return obj if isinstance(obj, dict) else {}
    except (ValueError, TypeError):
        return {}


def columns(conn, table):
    try:
        return {row[1] for row in conn.execute("PRAGMA table_info(%s)" % table)}
    except sqlite3.Error:
        return set()


def chunked(seq, size=400):
    for i in range(0, len(seq), size):
        yield seq[i:i + size]


def open_ro(path):
    if not os.path.exists(path):
        raise SystemExit("db not found: %s" % path)
    uri = "file:%s?mode=ro" % path
    conn = sqlite3.connect(uri, uri=True, timeout=60)
    conn.execute("PRAGMA query_only=ON")
    return conn


def olor_text(payload):
    """Return the command-ish text of a turn item (input only, not output)."""
    val = payload.get("input")
    if val is None:
        val = payload.get("arguments")
    if val is None:
        return ""
    if isinstance(val, str):
        return val
    try:
        return json.dumps(val, ensure_ascii=False)
    except (TypeError, ValueError):
        return str(val)


def extract_verbs(text):
    """Return the token that follows an `olor` word, e.g. ['stage', 'status']."""
    verbs = []
    for m in OLOR_RE.finditer(text):
        rest = text[m.end():]
        stop = SHELL_STOP.search(rest)
        if stop:
            rest = rest[:stop.start()]
        for tok in rest[:300].split():
            tok = tok.strip("'\"(),[]`")
            if not tok or tok.startswith("-"):
                continue
            low = tok.lower()
            if VERB_TOKEN.fullmatch(low) and not low.isdigit():
                verbs.append(low if low in KNOWN_VERBS else "other")
            break
    return verbs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--env", default="desktop", choices=["desktop", "fleet"])
    ap.add_argument("--db", default="~/.t3/userdata/statev2.sqlite")
    ap.add_argument("--pretty", action="store_true")
    args = ap.parse_args()

    t_start = time.time()
    timings = {}
    db_path = os.path.expanduser(args.db)
    conn = open_ro(db_path)
    out = {
        "env": args.env,
        "generated_at": iso_now(),
        "window": {"start_iso": WINDOW_START_ISO, "start_ms": WINDOW_START_MS},
        "source": {
            "db": db_path,
            "access": "sqlite3 mode=ro (query_only), live file, no copy",
            "unit": "thread -> run -> turn_item -> message/link",
            "cohort_filter": "created_at >= %s" % WINDOW_START_SQL,
            "why_created_at": (
                "created_at is immutable and identifies when the unit of work was "
                "opened; updated_at moves on any projection write (settle, rename, "
                "tool output) and would pull pre-window threads into the cohort. "
                "Threads created before the window but touched inside it are counted "
                "separately in threads.pre_window_touched."),
        },
    }

    # ---------------------------------------------------------------- threads
    t0 = time.time()
    tcols = columns(conn, "orchestration_v2_projection_threads")
    rows = conn.execute(
        "SELECT thread_id, project_id, title, default_provider, runtime_mode, "
        "interaction_mode, created_at, updated_at, archived_at, deleted_at, "
        "payload_json FROM orchestration_v2_projection_threads "
        "WHERE created_at >= ?", (WINDOW_START_SQL,)).fetchall()
    all_threads = conn.execute(
        "SELECT count(*) FROM orchestration_v2_projection_threads").fetchone()[0]
    pre_window_touched = conn.execute(
        "SELECT count(*) FROM orchestration_v2_projection_threads "
        "WHERE created_at < ? AND updated_at >= ?",
        (WINDOW_START_SQL, WINDOW_START_SQL)).fetchone()[0]
    timings["threads_query_ms"] = round((time.time() - t0) * 1000)

    threads = {}
    order = []
    for (tid, pid, title, provider, rmode, imode, created, updated,
         archived, deleted, payload) in rows:
        p = jload(payload)
        lineage = p.get("lineage") or {}
        ms = p.get("modelSelection") or {}
        prs = p.get("pullRequests") or []
        threads[tid] = {
            "project_id": pid,
            "title": (title or "")[:120],
            "provider": provider or ms.get("instanceId") or "unknown",
            "model": ms.get("model") or "unknown",
            "runtime_mode": rmode or "unknown",
            "interaction_mode": imode or "unknown",
            "created_at": created,
            "updated_at": updated,
            "created_dt": parse_ts(created),
            "updated_dt": parse_ts(updated),
            "deleted": deleted is not None,
            "archived": archived is not None,
            "settled": p.get("settledAt") is not None,
            "pinned": (p.get("pinnedAt") is not None) or (p.get("pinOrderKey") is not None),
            "relationship": lineage.get("relationshipToParent") or "root",
            "parent_thread_id": lineage.get("parentThreadId"),
            "is_subagent": lineage.get("relationshipToParent") == "subagent",
            "payload_pr_count": len(prs) if isinstance(prs, list) else 0,
            "payload_linked_pr": bool(p.get("linkedPullRequest")),
            "olor_items": 0,
            "olor_calls": 0,
            "run_count": 0,
            "runs_bad": 0,
            "cmd_items": 0,
            "assistant_msgs": 0,
        }
        order.append(tid)

    live = [t for t in order if not threads[t]["deleted"]]
    subagent = [t for t in order if threads[t]["is_subagent"]]
    non_subagent = [t for t in order if not threads[t]["is_subagent"]]

    def counter(ids, key):
        return dict(Counter(threads[i][key] for i in ids).most_common())

    projects = {}
    try:
        projects = {r[0]: (r[1] or "")[:60] for r in conn.execute(
            "SELECT project_id, title FROM projection_projects")}
    except sqlite3.Error:
        pass

    by_project = Counter()
    for i in live:
        name = projects.get(threads[i]["project_id"], threads[i]["project_id"] or "unknown")
        by_project[name] += 1

    out["threads"] = {
        "all_time_total": all_threads,
        "window_total": len(order),
        "window_deleted": len(order) - len(live),
        "window_live": len(live),
        "subagent": len(subagent),
        "non_subagent": len(non_subagent),
        "subagent_live": len([t for t in subagent if not threads[t]["deleted"]]),
        "non_subagent_live": len([t for t in non_subagent if not threads[t]["deleted"]]),
        "pre_window_touched": pre_window_touched,
        "created_by_day": dict(Counter((c or "?")[:10] for c in
                                       (threads[t]["created_at"] for t in order)).most_common()),
        "updated_by_day": dict(Counter((threads[t]["updated_at"] or "?")[:10] for t in live).most_common()),
        "by_project_live": dict(by_project.most_common()),
        "by_provider_live": counter(live, "provider"),
        "by_model_live": counter(live, "model"),
        "by_runtime_mode_live": counter(live, "runtime_mode"),
        "by_interaction_mode_live": counter(live, "interaction_mode"),
        "settled_live": len([t for t in live if threads[t]["settled"]]),
        "archived_live": len([t for t in live if threads[t]["archived"]]),
        "pinned_live": len([t for t in live if threads[t]["pinned"]]),
        "subagent_settled_live": len([t for t in live if threads[t]["settled"] and threads[t]["is_subagent"]]),
        "non_subagent_settled_live": len([t for t in live if threads[t]["settled"] and not threads[t]["is_subagent"]]),
    }

    # ------------------------------------------------------------------- runs
    t0 = time.time()
    run_rows = conn.execute(
        "SELECT run_id, thread_id, ordinal, provider, status, requested_at, "
        "completed_at, payload_json FROM orchestration_v2_projection_runs").fetchall()
    timings["runs_query_ms"] = round((time.time() - t0) * 1000)
    runs = defaultdict(list)
    run_models = Counter()
    run_providers = Counter()
    for (rid, tid, ordinal, provider, status, req, comp, payload) in run_rows:
        if tid not in threads:
            continue
        p = jload(payload)
        model = ((p.get("modelSelection") or {}).get("model")) or "unknown"
        runs[tid].append({"run_id": rid, "ordinal": ordinal, "status": status,
                          "requested_at": req, "completed_at": comp,
                          "model": model})
        run_models[model] += 1
        run_providers[provider or "unknown"] += 1

    status_counter = Counter()
    bad = {"failed": 0, "interrupted": 0, "cancelled": 0, "running": 0}
    for tid, rs in runs.items():
        for r in rs:
            status_counter[r["status"] or "unknown"] += 1
            if r["status"] in bad:
                bad[r["status"]] += 1
        threads[tid]["run_count"] = len(rs)
        threads[tid]["runs_bad"] = len([r for r in rs if r["status"] in
                                        ("failed", "interrupted", "cancelled")])

    runs_per_thread = [len(runs.get(t, [])) for t in order]
    hist = Counter(runs_per_thread)
    window_runs = sum(runs_per_thread)

    thread_ages = [hours(threads[t]["created_dt"], threads[t]["updated_dt"]) for t in live]

    # messages: assistant presence per thread
    t0 = time.time()
    assistant_per_thread = Counter()
    try:
        for (tid, role) in conn.execute(
                "SELECT thread_id, role FROM orchestration_v2_projection_messages"):
            if tid in threads and role == "assistant":
                assistant_per_thread[tid] += 1
    except sqlite3.Error as exc:
        out.setdefault("unknowns", []).append("messages table unreadable: %s" % exc)
    timings["messages_query_ms"] = round((time.time() - t0) * 1000)
    zero_assistant = [t for t in live if assistant_per_thread.get(t, 0) == 0]
    for t in order:
        threads[t]["assistant_msgs"] = assistant_per_thread.get(t, 0)

    out["runs"] = {
        "window_total": window_runs,
        "by_status": dict(status_counter.most_common()),
        "failed": bad["failed"],
        "interrupted": bad["interrupted"],
        "cancelled": bad["cancelled"],
        "still_running": bad["running"],
        "by_provider": dict(run_providers.most_common()),
        "by_model": dict(run_models.most_common(12)),
        "threads_with_runs": len([t for t in order if threads[t]["run_count"] > 0]),
        "threads_with_zero_runs": len([t for t in order if threads[t]["run_count"] == 0]),
        "threads_with_multiple_runs": len([t for t in order if threads[t]["run_count"] > 1]),
        "threads_with_multiple_runs_live": len([t for t in live if threads[t]["run_count"] > 1]),
        "threads_with_bad_run": len([t for t in order if threads[t]["runs_bad"] > 0]),
        "runs_per_thread_histogram": {str(k): v for k, v in sorted(hist.items())},
        "runs_per_thread_histogram_live": {str(k): v for k, v in sorted(
            Counter(len(runs.get(t, [])) for t in live).items())},
        "median_runs_per_thread": statistics.median(runs_per_thread) if runs_per_thread else 0,
        "thread_age_hours": dist(thread_ages),
        "thread_age_note": ("created_at -> updated_at. updated_at is rewritten by any "
                            "projection write; a bulk touch collapses this metric."),
        "zero_runs_equals_deleted": (
            len([t for t in order if threads[t]["run_count"] == 0]) ==
            len([t for t in order if threads[t]["deleted"]])),
        "threads_zero_assistant_messages_live": len(zero_assistant),
        "threads_zero_assistant_messages_window": len([t for t in order if threads[t]["assistant_msgs"] == 0]),
        "deleted_threads_with_runs": len([t for t in order if threads[t]["deleted"] and threads[t]["run_count"]]),
        "deleted_threads_with_commands": len([t for t in order if threads[t]["deleted"] and threads[t]["cmd_items"]]),
        "sample_zero_assistant": [threads[t]["title"] for t in zero_assistant[:5]],

    }

    # ------------------------------------------------------------- turn items
    t0 = time.time()
    item_types = Counter()
    subagents_by_thread = Counter()
    for ids in chunked(order):
        q = ("SELECT type, count(*) FROM orchestration_v2_projection_turn_items "
             "WHERE thread_id IN (%s) GROUP BY type" % ",".join("?" * len(ids)))
        for typ, n in conn.execute(q, ids):
            item_types[typ or "unknown"] += n
        q2 = ("SELECT thread_id, count(*) FROM orchestration_v2_projection_turn_items "
              "WHERE thread_id IN (%s) AND type='command_execution' GROUP BY thread_id"
              % ",".join("?" * len(ids)))
        for tid, n in conn.execute(q2, ids):
            threads[tid]["cmd_items"] = n
    timings["item_type_scan_ms"] = round((time.time() - t0) * 1000)

    try:
        for tid, n in conn.execute(
                "SELECT thread_id, count(*) FROM orchestration_v2_projection_subagents GROUP BY thread_id"):
            if tid in threads:
                subagents_by_thread[tid] += n
    except sqlite3.Error:
        pass

    out["turn_items"] = {
        "total_window": sum(item_types.values()),
        "by_type": dict(item_types.most_common(24)),
        "command_execution": item_types.get("command_execution", 0),
        "subagent_items": item_types.get("subagent", 0),
        "subagent_table_rows": sum(subagents_by_thread.values()),
        "user_messages": item_types.get("user_message", 0),
        "error_items": item_types.get("error", 0),
        "file_change": item_types.get("file_change", 0),
        "dynamic_tool": item_types.get("dynamic_tool", 0),
        "threads_with_commands": len([t for t in order if threads[t]["cmd_items"] > 0]),
    }

    # ------------------------------------------------------------------ links
    t0 = time.time()
    pr_rows = 0
    pr_threads = set()
    try:
        for tid, n in conn.execute(
                "SELECT thread_id, count(*) FROM projection_thread_pull_requests GROUP BY thread_id"):
            pr_rows += n
            if tid in threads:
                pr_threads.add(tid)
    except sqlite3.Error:
        pass
    timings["links_query_ms"] = round((time.time() - t0) * 1000)
    payload_pr_threads = {t for t in order if threads[t]["payload_pr_count"] > 0}
    payload_linked = {t for t in order if threads[t]["payload_linked_pr"]}
    any_link = pr_threads | payload_pr_threads | payload_linked

    issue_threads = 0
    try:
        issue_cols = columns(conn, "issue_tracker_bindings")
    except sqlite3.Error:
        issue_cols = set()
    out["links"] = {
        "pr_table_rows_window_threads": pr_rows,
        "pr_table_threads": len(pr_threads),
        "payload_pullrequests_threads": len(payload_pr_threads),
        "payload_linkedpr_threads": len(payload_linked),
        "threads_any_pr_link": len(any_link),
        "pct_window_threads_with_pr": round(100.0 * len(any_link) / len(order), 1) if order else 0.0,
        "pct_live_threads_with_pr": round(100.0 * len([t for t in any_link if not threads[t]["deleted"]]) / len(live), 1) if live else 0.0,
        "issue_link_table": "issue_tracker_bindings",
        "issue_link_thread_scoped": "thread_id" in issue_cols,
        "issue_links_window_threads": issue_threads if "thread_id" in issue_cols else None,
    }

    # ------------------------------------------------------- olorin (one scan)
    t0 = time.time()
    olor_rows = 0
    like_timed_out = False
    verbs = Counter()
    families = Counter()  # per-verb counts, kept for the markdown table
    olor_items_by_thread = Counter()
    olor_families_by_thread = defaultdict(set)
    olor_matches = 0
    if order:
        for ids in chunked(order):
            q = ("SELECT thread_id, type, payload_json FROM "
                 "orchestration_v2_projection_turn_items "
                 "WHERE thread_id IN (%s) AND type IN ('command_execution','dynamic_tool') "
                 "AND payload_json LIKE '%%olor%%'" % ",".join("?" * len(ids)))
            for tid, typ, payload in conn.execute(q, ids):
                olor_rows += 1
                p = jload(payload)
                text = olor_text(p)
                if not text:
                    continue
                hits = OLOR_RE.findall(text)
                if not hits:
                    continue
                olor_items_by_thread[tid] += 1
                olor_matches += len(hits)
                for verb in extract_verbs(text):
                    verbs[verb] += 1
                    families[verb] += 1
                    olor_families_by_thread[tid].add(verb)
            if like_timed_out:
                break
            if (time.time() - t0) > LIKE_CAP_SECONDS:
                like_timed_out = True
    timings["olor_like_scan_ms"] = round((time.time() - t0) * 1000)

    for tid, n in olor_items_by_thread.items():
        threads[tid]["olor_items"] = n
        threads[tid]["olor_calls"] = n
    olor_threads = set(olor_items_by_thread)
    status_only = {t for t, fams in olor_families_by_thread.items()
                   if fams and fams <= READ_ONLY_VERBS}
    mutating = {t for t, fams in olor_families_by_thread.items()
                if fams - READ_ONLY_VERBS}

    def prov_split(ids_subset):
        used = Counter()
        total = Counter()
        for t in live:
            total[threads[t]["provider"]] += 1
            if t in ids_subset:
                used[threads[t]["provider"]] += 1
        return {p: {"used": used.get(p, 0), "total": total[p],
                    "pct": round(100.0 * used.get(p, 0) / total[p], 1)}
                for p in sorted(total)}

    out["olorin"] = {
        "scan": "single LIKE '%olor%' pass over command_execution+dynamic_tool of window threads",
        "like_rows_returned": olor_rows,
        "regex_confirmed_items": sum(olor_items_by_thread.values()),
        "regex_confirmed_matches": olor_matches,
        "threads_with_olorin": len(olor_threads),
        "threads_with_olorin_live": len([t for t in olor_threads if not threads[t]["deleted"]]),
        "threads_with_olorin_non_subagent": len([t for t in olor_threads if not threads[t]["is_subagent"]]),
        "pct_window_threads": round(100.0 * len(olor_threads) / len(order), 1) if order else 0.0,
        "pct_live_threads": round(100.0 * len([t for t in olor_threads if not threads[t]["deleted"]]) / len(live), 1) if live else 0.0,
        "calls_per_thread": dict(sorted(((t, n) for t, n in olor_items_by_thread.items()),
                                       key=lambda kv: -kv[1])[:10]),
        "call_histogram": {str(k): v for k, v in sorted(Counter(olor_items_by_thread.values()).items())},
        "verbs": dict(verbs.most_common(15)),
        "calls_by_relationship": {
            "subagent": sum(n for t, n in olor_items_by_thread.items()
                            if threads[t]["is_subagent"]),
            "non_subagent": sum(n for t, n in olor_items_by_thread.items()
                                if not threads[t]["is_subagent"]),
        },
        "threads_read_only_verbs_only": len(status_only),
        "threads_with_mutating_verbs": len(mutating),
        "by_provider": prov_split(olor_threads),
        "by_project": dict(Counter(
            projects.get(threads[t]["project_id"], threads[t]["project_id"] or "unknown")
            for t in olor_threads).most_common()),
        "like_scan_capped": like_timed_out,
    }

    # -------------------------------------------------------------- structure
    live_set = set(live)
    no_olor = [t for t in live if t not in olor_threads]
    with_olor = [t for t in live if t in olor_threads]
    no_olor_working = [t for t in no_olor if threads[t]["cmd_items"] > 0 or threads[t]["assistant_msgs"] > 0]
    # filled after the olor pass so the per-thread olor count is populated
    out["runs"]["top_threads_by_runs"] = [
        {"id": t, "runs": threads[t]["run_count"], "olor": threads[t]["olor_items"],
         "subagent": threads[t]["is_subagent"], "title": threads[t]["title"][:60]}
        for t in sorted(order, key=lambda x: -threads[x]["run_count"])[:5]]

    out["structure"] = {
        "live_threads": len(live),
        "live_threads_with_olorin": len(with_olor),
        "live_threads_without_olorin": len(no_olor),
        "live_threads_without_olorin_that_did_work": len(no_olor_working),
        "both_olorin_and_pr": len([t for t in with_olor if t in any_link]),
        "pr_without_olorin": len([t for t in no_olor if t in any_link]),
        "pct_live_threads_olorin_only_record": round(100.0 * len(no_olor) / len(live), 1) if live else 0.0,
        "subagent_live_with_olorin": len([t for t in with_olor if threads[t]["is_subagent"]]),
        "non_subagent_live_with_olorin": len([t for t in with_olor if not threads[t]["is_subagent"]]),
        "multi_run_with_olorin": len([t for t in with_olor if threads[t]["run_count"] > 1]),
        "multi_run_without_olorin": len([t for t in no_olor if threads[t]["run_count"] > 1]),
    }

    # ---------------------------------------------------- reconciliation block
    recon = {}
    try:
        alt = conn.execute(
            "SELECT count(*) FROM orchestration_v2_projection_threads "
            "WHERE cast(strftime('%s', created_at) AS INTEGER) >= ?",
            (WINDOW_START_MS // 1000,)).fetchone()[0]
        recon["strftime_epoch_count"] = alt
        recon["string_compare_count"] = len(order)
        recon["match"] = (alt == len(order))
    except sqlite3.Error as exc:
        recon["error"] = str(exc)
    try:
        recon["messages_assistant_total"] = conn.execute(
            "SELECT count(*) FROM orchestration_v2_projection_messages "
            "WHERE role='assistant' AND thread_id IN (%s)" % ",".join("?" * len(order)),
            order).fetchone()[0] if order else 0
        recon["turn_items_assistant_message"] = item_types.get("assistant_message", 0)
    except sqlite3.Error:
        pass
    out["reconciliation"] = recon

    out["timings_ms"] = timings
    out["total_ms"] = round((time.time() - t_start) * 1000)

    # ------------------------------------------------------------- provenance
    out["samples"] = [
        {"id": t, "note": "%s | %s/%s | runs=%d olor=%d pr=%d | %s" % (
            threads[t]["title"], threads[t]["provider"], threads[t]["model"],
            threads[t]["run_count"], threads[t]["olor_items"],
            threads[t]["payload_pr_count"], threads[t]["created_at"])}
        for t in order[:5]
    ]
    out["unknowns"] = out.get("unknowns", []) + [
        "threads deleted before the window started are invisible (deleted_at rows are kept, but hard purges are not)",
        "turn_item payloads are provider-shaped; command text may live inside codemode/tool args, so a verb may be nested and is only found via the payload text",
        "issue links are project-scoped in issue_tracker_bindings, not thread-scoped -> no per-thread issue metric",
        "T3 does not store Olorin work/task/stage ids on threads; the olorin/thread join is textual (command payload), not referential",
    ]
    if out.get("reconciliation", {}).get("match") is False:
        out["unknowns"].append("string vs strftime thread counts disagree: %s" % out["reconciliation"])

    text = json.dumps(out, indent=2 if args.pretty else None,
                      separators=None if args.pretty else (",", ":"),
                      sort_keys=False, default=str)
    sys.stdout.write(text + "\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
