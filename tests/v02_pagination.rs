use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "olorin-pagination-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("home")).unwrap();
        fs::create_dir_all(path.join("state")).unwrap();
        Self(path)
    }
    fn db(&self) -> String {
        self.0
            .join("state/olorin/olorin.sqlite3")
            .to_string_lossy()
            .into_owned()
    }
    fn run(&self, args: &[&str]) -> (i32, Value) {
        let out = Command::new(env!("CARGO_BIN_EXE_olor"))
            .args(args)
            .env_remove("HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("OLOR_ACTOR")
            .env_remove("OLOR_SESSION")
            .env_remove("OLOR_HARNESS")
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("OLOR_ACTOR", "test-agent")
            .env("OLOR_SESSION", "test-session")
            .env("OLOR_HARNESS", "test-harness")
            .env("OLOR_TELEMETRY", "0")
            .output()
            .unwrap();
        assert!(
            out.stderr.is_empty(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        (
            out.status.code().unwrap(),
            serde_json::from_slice(&out.stdout).unwrap(),
        )
    }
    fn work(&self, index: usize, repo: &str) -> String {
        let (_, out) = self.run(&[
            "work",
            "create",
            "--db-path",
            &self.db(),
            "--idempotency-key",
            &format!("w-{index}"),
            "--actor",
            "test",
            "--title",
            &format!("Work {index}"),
            "--repository",
            repo,
        ]);
        out["result"]["work_item"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn task(&self, index: usize, work: &str) -> String {
        self.task_as(index, work, "test")
    }
    fn task_as(&self, index: usize, work: &str, owner: &str) -> String {
        let (_, out) = self.run(&[
            "task",
            "create",
            "--db-path",
            &self.db(),
            "--idempotency-key",
            &format!("t-{index}"),
            "--actor",
            owner,
            "--work",
            work,
            "--title",
            &format!("Task {index}"),
        ]);
        out["result"]["task"]["id"].as_str().unwrap().to_owned()
    }
    fn defer_task(&self, index: usize, task: &str) {
        let (_, out) = self.run(&[
            "task",
            "defer",
            task,
            "--db-path",
            &self.db(),
            "--reason",
            "test",
            "--snooze-ms",
            "600000",
            "--expected-version",
            "1",
            "--idempotency-key",
            &format!("defer-{index}"),
            "--actor",
            "test",
        ]);
        assert!(out["ok"].as_bool().unwrap_or(false), "{out}");
    }
    fn finding(&self, index: usize, repo: &str) -> String {
        let (_, out) = self.run(&[
            "finding",
            "add",
            "--db-path",
            &self.db(),
            "--idempotency-key",
            &format!("f-{index}"),
            "--actor",
            "test",
            "--repository",
            repo,
            "--title",
            &format!("Finding {index}"),
        ]);
        out["result"]["finding"]["id"].as_str().unwrap().to_owned()
    }
    fn evidence(&self, index: usize, finding: &str) {
        let (_, out) = self.run(&[
            "evidence",
            "add",
            "--db-path",
            &self.db(),
            "--idempotency-key",
            &format!("e-{index}"),
            "--actor",
            "test",
            "--finding",
            finding,
            "--kind",
            "log",
            "--inline",
            &format!("Evidence {index}"),
        ]);
        assert!(out["ok"].as_bool().unwrap_or(false), "{out}");
    }
    fn repo(&self) -> String {
        let path = self.0.join("repo");
        fs::create_dir_all(&path).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        let (_, out) = self.run(&[
            "repo",
            "register",
            "--db-path",
            &self.db(),
            "--path",
            path.to_str().unwrap(),
            "--idempotency-key",
            "register",
            "--actor",
            "test",
        ]);
        out["result"]["repository"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn walk(&self, args: &[&str], array: &str, id_path: &[&str], expected: usize) -> Vec<String> {
        let mut cursor: Option<String> = None;
        let mut ids = Vec::new();
        let mut pages = Vec::new();
        loop {
            let mut command = args.to_vec();
            command.extend(["--limit", "2"]);
            if let Some(value) = &cursor {
                command.extend(["--cursor", value]);
            }
            let (code, result) = self.run(&command);
            assert_eq!(code, 0, "{result}");
            let payload = &result["result"];
            let rows = payload[array].as_array().unwrap();
            ids.extend(rows.iter().map(|row| {
                id_path
                    .iter()
                    .fold(row, |v, key| &v[*key])
                    .as_str()
                    .unwrap()
                    .to_owned()
            }));
            pages.push((
                payload["has_more"].as_bool().unwrap(),
                payload["next_cursor"].is_null(),
            ));
            cursor = payload["next_cursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(ids.len(), expected);
        assert_eq!(
            ids.iter().collect::<std::collections::HashSet<_>>().len(),
            expected
        );
        assert_eq!(pages, vec![(true, false), (true, false), (false, true)]);
        ids
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn all_four_lists_walk_three_bounded_keyset_pages() {
    let s = Sandbox::new();
    let repo = s.repo();
    let mut works = Vec::new();
    for i in 0..5 {
        works.push(s.work(i, &repo));
    }
    let work = works[0].clone();
    let mut tasks = Vec::new();
    for i in 0..5 {
        tasks.push(s.task(i, &work));
    }
    let mut findings = Vec::new();
    for i in 0..5 {
        findings.push(s.finding(i, &repo));
    }
    for i in 0..5 {
        s.evidence(i, &findings[0]);
    }
    let work_ids = s.walk(
        &["work", "list", "--db-path", &s.db()],
        "work_items",
        &["work_item", "id"],
        5,
    );
    assert_eq!(work_ids.len(), 5);
    let task_ids = s.walk(
        &["task", "list", "--db-path", &s.db(), "--status", "all"],
        "tasks",
        &["task", "id"],
        5,
    );
    assert_eq!(task_ids.len(), 5);
    let finding_ids = s.walk(
        &["finding", "list", "--db-path", &s.db()],
        "findings",
        &["id"],
        5,
    );
    assert_eq!(finding_ids.len(), 5);
    let evidence_ids = s.walk(
        &[
            "evidence",
            "list",
            "--db-path",
            &s.db(),
            "--finding",
            &findings[0],
        ],
        "evidence",
        &["id"],
        5,
    );
    assert_eq!(evidence_ids.len(), 5);
}

#[test]
fn work_item_task_summaries_are_bounded_and_report_exact_totals() {
    let s = Sandbox::new();
    let repo = s.repo();
    let work = s.work(0, &repo);
    for i in 0..250 {
        s.task(i, &work);
    }

    let db = s.db();
    let (code, listed) = s.run(&["work", "list", "--db-path", &db, "--limit", "1"]);
    assert_eq!(code, 0, "{listed}");
    let detail = &listed["result"]["work_items"][0];
    assert_eq!(detail["tasks_total"], json!(250));
    assert_eq!(detail["tasks_has_more"], json!(true));
    let tasks = detail["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 200);
    let keys = tasks
        .iter()
        .map(|task| {
            (
                task["task"]["created_at_ms"].as_i64().unwrap(),
                task["task"]["id"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert!(keys.windows(2).all(|pair| pair[0] <= pair[1]));

    let (code, shown) = s.run(&["work", "show", &work, "--db-path", &db]);
    assert_eq!(code, 0, "{shown}");
    assert_eq!(shown["result"]["tasks_total"], json!(250));
    assert_eq!(shown["result"]["tasks_has_more"], json!(true));
    assert_eq!(shown["result"]["tasks"].as_array().unwrap().len(), 200);

    let small_work = s.work(1, &repo);
    for i in 250..253 {
        s.task(i, &small_work);
    }
    let (code, small) = s.run(&["work", "show", &small_work, "--db-path", &db]);
    assert_eq!(code, 0, "{small}");
    assert_eq!(small["result"]["tasks_total"], json!(3));
    assert_eq!(small["result"]["tasks_has_more"], json!(false));
    assert_eq!(small["result"]["tasks"].as_array().unwrap().len(), 3);
}

#[test]
fn task_pages_are_keyset_ordered_and_do_not_filter_after_limit() {
    let s = Sandbox::new();
    let repo = s.repo();
    let work = s.work(0, &repo);
    let mut created = Vec::new();
    for i in 0..5 {
        let owner = if i >= 3 { "other" } else { "test" };
        let id = s.task_as(i, &work, owner);
        created.push(id);
    }
    let mut cursor: Option<String> = None;
    let mut rows = Vec::new();
    let mut pages = 0;
    loop {
        let db = s.db();
        let mut args = vec![
            "task",
            "list",
            "--db-path",
            &db,
            "--work",
            &work,
            "--owner",
            "other",
            "--limit",
            "1",
        ];
        if let Some(ref value) = cursor {
            args.extend(["--cursor", value]);
        }
        let (code, out) = s.run(&args);
        assert_eq!(code, 0, "{out}");
        let result = &out["result"];
        rows.extend(
            result["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["task"].clone()),
        );
        pages += 1;
        cursor = result["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(pages, 2);
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row["owner"] == "other"));
    let actual = rows
        .iter()
        .map(|row| row["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert_eq!(actual, created[3..]);

    let mut all_cursor: Option<String> = None;
    let mut all_rows = Vec::new();
    let mut all_pages = 0;
    loop {
        let db = s.db();
        let mut args = vec![
            "task",
            "list",
            "--db-path",
            &db,
            "--work",
            &work,
            "--limit",
            "2",
        ];
        if let Some(ref value) = all_cursor {
            args.extend(["--cursor", value]);
        }
        let (code, out) = s.run(&args);
        assert_eq!(code, 0, "{out}");
        all_rows.extend(
            out["result"]["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["task"].clone()),
        );
        all_pages += 1;
        all_cursor = out["result"]["next_cursor"].as_str().map(str::to_owned);
        if all_cursor.is_none() {
            break;
        }
    }
    assert_eq!(all_rows.len(), 5);
    assert_eq!(all_pages, 3);
    let tuples = all_rows
        .iter()
        .map(|row| {
            (
                row["created_at_ms"].as_i64().unwrap(),
                row["id"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert!(tuples.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(
        all_rows
            .iter()
            .map(|row| row["id"].as_str().unwrap())
            .collect::<std::collections::HashSet<_>>()
            .len(),
        5
    );
}

#[test]
fn deferred_task_filter_crosses_page_boundary_and_work_cursor_is_rejected() {
    let s = Sandbox::new();
    let repo = s.repo();
    let work = s.work(0, &repo);
    s.work(1, &repo);
    let mut ids = Vec::new();
    for i in 0..5 {
        ids.push(s.task(i, &work));
    }
    s.defer_task(1, &ids[1]);
    s.defer_task(4, &ids[4]);
    let mut cursor: Option<String> = None;
    let mut selected = Vec::new();
    let mut pages = 0;
    loop {
        let db = s.db();
        let mut args = vec![
            "task",
            "list",
            "--db-path",
            &db,
            "--work",
            &work,
            "--deferred-only",
            "--limit",
            "1",
        ];
        if let Some(ref value) = cursor {
            args.extend(["--cursor", value]);
        }
        let (code, out) = s.run(&args);
        assert_eq!(code, 0, "{out}");
        selected.extend(
            out["result"]["tasks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row["task"]["id"].as_str().unwrap().to_owned()),
        );
        pages += 1;
        cursor = out["result"]["next_cursor"].as_str().map(str::to_owned);
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(pages, 2);
    assert_eq!(selected, vec![ids[1].clone(), ids[4].clone()]);

    let (_, work_page) = s.run(&["work", "list", "--db-path", &s.db(), "--limit", "1"]);
    let cursor = work_page["result"]["next_cursor"].as_str().unwrap();
    let (code, out) = s.run(&["task", "list", "--db-path", &s.db(), "--cursor", cursor]);
    assert_eq!(code, 2, "{out}");
    assert_eq!(out["error"]["code"], json!("usage"));
    assert_eq!(out["error"]["details"]["field"], json!("cursor"));
}

#[test]
fn deferred_only_uses_canonical_active_stage_state_across_filtered_rows() {
    let s = Sandbox::new();
    let repo = s.repo();
    let work = s.work(0, &repo);

    let expired = s.task(0, &work);
    s.defer_task(0, &expired);
    let conn = rusqlite::Connection::open(s.db()).unwrap();
    conn.execute(
        "UPDATE task_deferrals SET until_ms=1 WHERE task_id=?1",
        [uuid_blob(&expired)],
    )
    .unwrap();

    let (_, created) = s.run(&[
        "task",
        "create",
        "--db-path",
        &s.db(),
        "--idempotency-key",
        "superseded",
        "--actor",
        "test",
        "--work",
        &work,
        "--title",
        "Superseded stage",
        "--simple",
    ]);
    let superseded_task = created["result"]["task"]["id"].as_str().unwrap();
    let stage = created["result"]["stages"][0]["id"].as_str().unwrap();
    let (code, deferred) = s.run(&[
        "stage",
        "defer",
        stage,
        "--db-path",
        &s.db(),
        "--reason",
        "test",
        "--snooze-ms",
        "600000",
        "--expected-stage-version",
        "1",
        "--idempotency-key",
        "stage-defer",
        "--actor",
        "test",
    ]);
    assert_eq!(code, 0, "{deferred}");
    let (code, superseded) = s.run(&[
        "stage",
        "supersede",
        stage,
        "--db-path",
        &s.db(),
        "--title",
        "Replacement",
        "--required",
        "--expected-task-version",
        "1",
        "--expected-stage-version",
        "2",
        "--idempotency-key",
        "stage-supersede",
        "--actor",
        "test",
    ]);
    assert_eq!(code, 0, "{superseded}");

    let genuine = s.task(2, &work);
    s.defer_task(2, &genuine);
    let (code, page) = s.run(&[
        "task",
        "list",
        "--db-path",
        &s.db(),
        "--work",
        &work,
        "--deferred-only",
        "--limit",
        "1",
    ]);
    assert_eq!(code, 0, "{page}");
    let rows = page["result"]["tasks"].as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["task"]["id"], json!(genuine));
    assert_eq!(page["result"]["has_more"], json!(false));
    assert_ne!(superseded_task, genuine);
}

#[test]
fn deferred_only_scans_past_expired_candidates_instead_of_returning_an_empty_page() {
    let s = Sandbox::new();
    let repo = s.repo();
    let work = s.work(0, &repo);
    // One genuinely deferred task, buried behind expired candidates. A page that
    // stopped at a scan budget would answer "no deferred tasks" here while
    // `has_more` was true, and a caller that stops on an empty page loses work.
    for index in 0..250 {
        let task = s.task(index, &work);
        s.defer_task(index, &task);
    }
    let genuine = s.task(500, &work);
    s.defer_task(500, &genuine);

    let conn = rusqlite::Connection::open(s.db()).unwrap();
    conn.execute(
        "UPDATE task_deferrals SET until_ms = 1 WHERE task_id <> ?1",
        [uuid_blob(&genuine)],
    )
    .unwrap();
    drop(conn);

    let (code, page) = s.run(&[
        "task",
        "list",
        "--db-path",
        &s.db(),
        "--work",
        &work,
        "--deferred-only",
        "--limit",
        "5",
    ]);
    assert_eq!(code, 0, "{page}");
    let rows = page["result"]["tasks"].as_array().unwrap();
    assert_eq!(
        rows.len(),
        1,
        "expired deferrals must not fill the page: {page}"
    );
    assert_eq!(rows[0]["task"]["id"], json!(genuine));
    assert_eq!(page["result"]["has_more"], json!(false), "{page}");
    assert_eq!(page["result"]["next_cursor"], json!(null), "{page}");
}

fn uuid_blob(value: &str) -> Vec<u8> {
    let hex = value
        .split_once('_')
        .map_or(value, |(_, raw)| raw)
        .replace('-', "");
    let (pairs, remainder) = hex.as_bytes().as_chunks::<2>();
    assert!(remainder.is_empty());
    pairs
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[test]
fn pagination_rejects_bad_limits_and_foreign_or_garbage_cursors() {
    let s = Sandbox::new();
    let repo = s.repo();
    let work = s.work(0, &repo);
    for value in ["0", "201", "-1"] {
        let (code, out) = s.run(&["work", "list", "--db-path", &s.db(), "--limit", value]);
        assert_eq!(code, 2);
        assert_eq!(out["error"]["code"], json!("usage"));
        assert_eq!(out["error"]["details"]["field"], json!("limit"), "{out}");
    }
    let (code, garbage) = s.run(&["work", "list", "--db-path", &s.db(), "--cursor", "garbage"]);
    assert_eq!(code, 2);
    assert_eq!(garbage["error"]["details"]["field"], json!("cursor"));
    for i in 0..3 {
        s.task(i, &work);
    }
    let (_, task_page) = s.run(&["task", "list", "--db-path", &s.db(), "--limit", "1"]);
    let foreign = task_page["result"]["next_cursor"].as_str().unwrap();
    let (code, out) = s.run(&["work", "list", "--db-path", &s.db(), "--cursor", foreign]);
    assert_eq!(code, 2);
    assert_eq!(out["error"]["details"]["field"], json!("cursor"));
}

#[test]
fn work_pages_remain_stable_when_a_row_is_inserted_between_reads() {
    let s = Sandbox::new();
    let repo = s.repo();
    for i in 0..3 {
        s.work(i, &repo);
    }
    let (_, first) = s.run(&["work", "list", "--db-path", &s.db(), "--limit", "2"]);
    let first_ids = first["result"]["work_items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["work_item"]["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    let cursor = first["result"]["next_cursor"].as_str().unwrap().to_owned();
    s.work(4, &repo);
    let (_, second) = s.run(&[
        "work",
        "list",
        "--db-path",
        &s.db(),
        "--limit",
        "2",
        "--cursor",
        &cursor,
    ]);
    let later = second["result"]["work_items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["work_item"]["id"].as_str().unwrap().to_owned())
        .collect::<Vec<_>>();
    assert!(first_ids.iter().all(|id| !later.contains(id)));
    assert_eq!(first_ids.len(), 2);
}

#[test]
fn status_keeps_aggregates_complete_when_active_tasks_are_truncated() {
    let s = Sandbox::new();
    let repo = s.repo();
    let work = s.work(0, &repo);
    for i in 0..55 {
        let (_, out) = s.run(&[
            "task",
            "create",
            "--db-path",
            &s.db(),
            "--idempotency-key",
            &format!("status-task-{i}"),
            "--actor",
            "test",
            "--work",
            &work,
            "--title",
            &format!("Status task {i}"),
            "--simple",
        ]);
        assert!(out["ok"].as_bool().unwrap_or(false), "{out}");
    }
    let finding = s.finding(0, &repo);
    let conn = rusqlite::Connection::open(s.db()).unwrap();
    let open_stages: i64 = conn
        .query_row("SELECT COUNT(*) FROM stages WHERE required=1", [], |r| {
            r.get(0)
        })
        .unwrap();
    let open_findings: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM findings WHERE disposition='open'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(conn);
    let _ = finding;
    let path = s.0.join("repo");
    let (_, status) = s.run(&["status", "--path", path.to_str().unwrap()]);
    let summary = &status["result"]["workflow"]["summary"];
    assert_eq!(summary["active_tasks"].as_array().unwrap().len(), 50);
    assert_eq!(summary["active_tasks_total"], json!(55));
    assert_eq!(summary["active_tasks_has_more"], json!(true));
    assert_eq!(summary["unresolved_findings"], json!(open_findings));
    assert_eq!(summary["stage_counts"]["eligible"], json!(open_stages));
}
