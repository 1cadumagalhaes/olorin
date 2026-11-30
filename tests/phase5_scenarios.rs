//! Phase 5 — real-binary end-to-end scenarios.
//!
//! Every case here drives the **compiled binary** (`CARGO_BIN_EXE_olor`) across
//! a real process boundary, against real Git repositories and a real SQLite
//! file. Nothing calls the library directly, so what is proven is the assembled
//! product: argument parsing, the frozen `command` ids, the one-JSON-document
//! invariant, the exit-code mapping and the persisted state machine.
//!
//! The three scenarios are the Phase 5 acceptance shape:
//!
//! 1. **single agent, two commands** — `task create --simple --claim` followed by
//!    `stage submit --self-accept --complete-task` closes a task without a
//!    second reviewer, and a repository-scoped finding recorded afterwards
//!    survives that closure, is editable, and drives `olor status` counts;
//! 2. **multi-agent, multi-repository** — two distinct Git repositories, a work
//!    item spanning both, an explicitly bound linked worktree, a task with a
//!    default approver, editors, a three-stage DAG, an assignment, a
//!    supersession, a genuinely expired lease, an administrative recovery, an
//!    explicit transfer that fences the previous holder, a rejected attempt that
//!    is retried, and a review-gated completion — plus the per-repository
//!    isolation that `olor status` must keep;
//! 3. **multi-process contention** — eight concurrent OS processes against one
//!    database, mixing competing claims, definition edits, an assignment and
//!    finding writes. No process may ever surface a storage or lock failure: a
//!    loser receives a clean domain error document, and SQLite still reports a
//!    consistent, referentially intact database afterwards.
//!
//! Each case owns a private temporary directory: its own state root, its own
//! `HOME`, its own Git repositories and its own database file. Nothing reads or
//! writes a real user state directory.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command as Process, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::sleep;
use std::time::Duration;

use serde_json::{Value, json};

/// Environment variables that could leak the developer's real state, `HOME` or
/// Git repository into a child process.
const ISOLATED_ENV: [&str; 12] = [
    "XDG_STATE_HOME",
    "HOME",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "OLOR_ACTOR",
    "OLOR_SESSION",
    "OLOR_HARNESS",
];

/// Lease used when a test deliberately lets a claim expire. The sleep beside it
/// is longer than the lease even on a loaded machine.
const SHORT_LEASE_MS: u32 = 1_000;
const STALE_SLEEP: Duration = Duration::from_millis(1_300);

/// Exit codes a clean domain outcome may use in the contention scenario:
/// success, conflict (or ambiguous), invalid transition.
const CLEAN_EXIT_CODES: [i32; 3] = [0, 4, 5];

static NEXT_SANDBOX: AtomicU64 = AtomicU64::new(0);

/// Build a `Vec<String>` argv from mixed literals and owned ids.
macro_rules! args {
    ($($value:expr),* $(,)?) => { vec![$($value.to_string()),*] };
}

// ---------------------------------------------------------------------------
// Sandbox
// ---------------------------------------------------------------------------

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let unique = NEXT_SANDBOX.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "olorin-phase5-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        for directory in ["state", "home"] {
            fs::create_dir_all(root.join(directory)).expect("sandbox directory");
        }
        Self { root }
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    /// The default state database path this sandbox resolves to.
    fn db_path(&self) -> PathBuf {
        self.state_dir().join("olorin").join("olorin.sqlite3")
    }

    fn repo_path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// One isolated `olor` invocation with `--db-path` pinned explicitly, so no
    /// stray environment can redirect the test at a real database.
    fn command(&self, db: &Path, args: &[String]) -> Process {
        let mut command = Process::new(env!("CARGO_BIN_EXE_olor"));
        command.args(args);
        for key in ISOLATED_ENV {
            command.env_remove(key);
        }
        command.env("XDG_STATE_HOME", self.state_dir());
        command.env("HOME", self.root.join("home"));
        command.env("OLOR_ACTOR", "test-agent");
        command.env("OLOR_SESSION", "test-session");
        command.env("OLOR_HARNESS", "test-harness");
        command.arg("--db-path").arg(db);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run(&self, args: Vec<String>) -> Run {
        self.run_on(&self.db_path(), args)
    }

    fn run_on(&self, db: &Path, mut args: Vec<String>) -> Run {
        if args.starts_with(&["stage".into(), "submit".into()])
            && args.iter().any(|arg| arg == "succeeded")
            && !args.iter().any(|arg| arg == "--no-evidence")
        {
            args.push("--no-evidence".into());
            if !args.iter().any(|arg| arg == "--reason") {
                args.extend(["--reason".into(), "legacy scenario has no artifact".into()]);
            }
        }
        let label = args.join(" ");
        Run::new(
            self.command(db, &args)
                .output()
                .expect("spawn the olor binary"),
            &label,
        )
    }

    /// Create one non-empty Git repository with a first commit on `main`.
    fn init_repo(&self, name: &str) -> PathBuf {
        let path = self.repo_path(name);
        fs::create_dir_all(&path).expect("repository directory");
        git(&self.root, &["init", "-q", "-b", "main", name]);
        git(&path, &["config", "user.email", "olorin@example.invalid"]);
        git(&path, &["config", "user.name", "Olorin Tests"]);
        fs::write(path.join("README.md"), format!("# {name}\n")).expect("seed file");
        git(&path, &["add", "README.md"]);
        git(&path, &["commit", "-q", "-m", "initial commit"]);
        path
    }

    /// Add a linked worktree on a new branch, the way a parallel agent would.
    fn add_linked_worktree(&self, repo: &Path, name: &str, branch: &str) -> PathBuf {
        let path = self.repo_path(name);
        git(
            repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().expect("utf-8 worktree path"),
            ],
        );
        path
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Run one Git command, failing the test with the command line on error.
fn git(cwd: &Path, args: &[&str]) {
    let output = Process::new("git")
        .arg("-C")
        .arg(cwd)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        cwd.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn path_text(path: &Path) -> String {
    path.to_str().expect("utf-8 path").to_owned()
}

// ---------------------------------------------------------------------------
// One finished invocation
// ---------------------------------------------------------------------------

struct Run {
    exit: i32,
    document: Value,
}

impl Run {
    fn new(output: Output, label: &str) -> Self {
        let stdout = String::from_utf8(output.stdout).expect("stdout is UTF-8");
        let stderr = String::from_utf8(output.stderr).expect("stderr is UTF-8");
        assert!(
            stderr.is_empty(),
            "`{label}` wrote to stderr: {stderr}\nstdout: {stdout}"
        );
        let document: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
            panic!("`{label}` did not print one JSON document ({error}): {stdout}")
        });
        Self {
            exit: output.status.code().unwrap_or(-1),
            document,
        }
    }

    /// Assert success and return the `result` payload.
    fn ok(&self, label: &str) -> &Value {
        assert_eq!(
            self.exit, 0,
            "`{label}` should have succeeded: {}",
            self.document
        );
        assert_eq!(
            self.document["ok"],
            json!(true),
            "`{label}` should report ok=true: {}",
            self.document
        );
        self.document
            .get("result")
            .unwrap_or_else(|| panic!("`{label}` has no result: {}", self.document))
    }

    /// Assert a structured failure with `code` and `exit`, and return the
    /// `error` payload.
    fn failed(&self, label: &str, code: &str, exit: i32) -> &Value {
        assert_eq!(
            self.exit, exit,
            "`{label}` should exit {exit}: {}",
            self.document
        );
        assert_eq!(
            self.document["ok"],
            json!(false),
            "`{label}` should report ok=false: {}",
            self.document
        );
        let error = self
            .document
            .get("error")
            .unwrap_or_else(|| panic!("`{label}` has no error object: {}", self.document));
        assert_eq!(
            error["code"],
            json!(code),
            "`{label}` should be `{code}`: {error}"
        );
        error
    }

    fn command(&self) -> &str {
        self.document["command"]
            .as_str()
            .expect("every envelope carries a command id")
    }
}

/// Read a string out of a JSON document by pointer, failing loudly.
fn text<'a>(value: &'a Value, pointer: &str) -> &'a str {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("missing string at `{pointer}` in {value}"))
}

/// Read an array out of a JSON document by pointer, failing loudly.
fn array<'a>(value: &'a Value, pointer: &str) -> &'a Vec<Value> {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("missing array at `{pointer}` in {value}"))
}

/// Assert that a JSON array contains exactly one element equal to `needle`.
fn contains_once(value: &[Value], needle: &str, what: &str) {
    let hits = value.iter().filter(|entry| *entry == needle).count();
    assert_eq!(hits, 1, "`{what}` should contain `{needle}` exactly once");
}

// ---------------------------------------------------------------------------
// Scenario 1 — single agent, two commands, then a post-closure finding
// ---------------------------------------------------------------------------

#[test]
fn single_agent_two_command_workflow_then_finding_outlives_the_task() {
    let sandbox = Sandbox::new("single-agent");
    let repo = sandbox.init_repo("solo-repo");
    let repo_path = path_text(&repo);

    let register = sandbox.run(args![
        "repo",
        "register",
        "--path",
        repo_path.as_str(),
        "--idempotency-key",
        "solo-register",
        "--actor",
        "human",
    ]);
    let registered = register.ok("repo register");
    assert_eq!(register.command(), "repo.register");
    let repository_id = text(registered, "/repository/id").to_owned();
    assert!(repository_id.starts_with("repo_"));
    assert_eq!(text(registered, "/worktrees/0/canonical_path"), repo_path);
    assert_eq!(registered["worktrees"][0]["linked"], json!(false));

    let work = sandbox.run(args![
        "work",
        "create",
        "--title",
        "Fix the flaky login test",
        "--repository",
        repository_id.as_str(),
        "--idempotency-key",
        "solo-work",
        "--actor",
        "human",
    ]);
    let work_item_id = text(work.ok("work create"), "/work_item/id").to_owned();
    assert!(work_item_id.starts_with("work_"));

    // Command 1 of 2: create the task, its single required stage, the claim and
    // the `active` attempt in one transaction.
    let created = sandbox.run(args![
        "task",
        "create",
        "--work",
        work_item_id.as_str(),
        "--title",
        "Fix the flaky login test",
        "--simple",
        "--claim",
        "--lease-ms",
        60_000,
        "--idempotency-key",
        "solo-task",
        "--actor",
        "solo",
    ]);
    let created = created.ok("task create --simple --claim");
    let task_id = text(created, "/task/id").to_owned();
    let stage_id = text(created, "/stages/0/id").to_owned();
    let claim_id = text(created, "/initial_claim/claim/id").to_owned();
    let attempt_id = text(created, "/initial_claim/attempt/id").to_owned();
    assert!(task_id.starts_with("task_"));
    assert!(stage_id.starts_with("stage_"));
    assert!(claim_id.starts_with("claim_"));
    assert!(attempt_id.starts_with("att_"));
    assert_eq!(created["task"]["owner"], json!("solo"));
    assert_eq!(created["task"]["version"], json!(1));
    assert_eq!(created["stages"][0]["required"], json!(true));
    assert_eq!(created["initial_claim"]["claim"]["generation"], json!(1));
    assert_eq!(
        created["initial_claim"]["claim"]["status"]["state"],
        json!("active")
    );
    assert_eq!(
        created["initial_claim"]["attempt"]["state"]["lifecycle"],
        json!("active")
    );

    // Command 2 of 2: submit, self-accept and complete the task atomically.
    let submitted = sandbox.run(args![
        "stage",
        "submit",
        stage_id.as_str(),
        "--claim-id",
        claim_id.as_str(),
        "--generation",
        1,
        "--outcome",
        "succeeded",
        "--reason",
        "guard clause added",
        "--self-accept",
        "--complete-task",
        "--idempotency-key",
        "solo-submit",
        "--actor",
        "solo",
    ]);
    let submitted = submitted.ok("stage submit --self-accept --complete-task");
    assert_eq!(submitted["claim"]["status"]["state"], json!("ended"));
    assert_eq!(
        submitted["claim"]["status"]["end_reason"],
        json!("submitted")
    );
    assert_eq!(
        submitted["attempt"]["state"]["lifecycle"],
        json!("submitted")
    );
    assert_eq!(
        submitted["attempt"]["state"]["submission"]["review"]["state"],
        json!("accepted")
    );
    assert_eq!(submitted["task_status"]["state"], json!("completed"));
    assert!(array(submitted, "/eligible_stage_ids").is_empty());

    // The task is completed, the stage is accepted and no claim stays open.
    let detail = sandbox.run(args!["task", "show", task_id.as_str()]);
    let detail = detail.ok("task show");
    assert_eq!(detail["status"]["state"], json!("completed"));
    assert_eq!(detail["task"]["version"], json!(2));
    assert_eq!(array(detail, "/stages").len(), 1);
    assert_eq!(detail["stage_states"][0]["stage_id"], json!(stage_id));
    assert_eq!(detail["stage_states"][0]["state"], json!("accepted"));
    assert_eq!(detail["stage_states"][0]["eligible"], json!(false));
    assert_eq!(detail["stage_states"][0]["open_claim"], Value::Null);

    let status = sandbox.run(args!["status", "--path", repo_path.as_str()]);
    let summary = &status.ok("status")["workflow"]["summary"];
    assert!(array(summary, "/active_tasks").is_empty());
    assert_eq!(summary["unresolved_findings"], json!(0));
    for bucket in ["eligible", "claimed", "stale", "submitted"] {
        assert_eq!(
            summary["stage_counts"][bucket],
            json!(0),
            "`{bucket}` should be empty after the task closed"
        );
    }

    // A durable, repository-scoped finding that references the closed task, its
    // accepted stage and its attempt: closure never invalidates the context.
    let finding = sandbox.run(args![
        "finding",
        "add",
        "--repository",
        repository_id.as_str(),
        "--title",
        "Login test still flaky on CI",
        "--description",
        "one red build in twenty",
        "--task",
        task_id.as_str(),
        "--stage",
        stage_id.as_str(),
        "--attempt",
        attempt_id.as_str(),
        "--idempotency-key",
        "solo-finding",
        "--actor",
        "solo",
    ]);
    let finding = finding.ok("finding add");
    let finding_id = text(finding, "/finding/id").to_owned();
    assert!(finding_id.starts_with("find_"));
    assert_eq!(finding["finding"]["disposition"], json!("open"));
    assert_eq!(finding["finding"]["version"], json!(1));
    assert_eq!(finding["finding"]["repository_id"], json!(repository_id));
    assert_eq!(finding["finding"]["origin"]["task_id"], json!(task_id));
    assert_eq!(finding["finding"]["origin"]["stage_id"], json!(stage_id));
    assert_eq!(
        finding["finding"]["origin"]["attempt_id"],
        json!(attempt_id)
    );

    let status = sandbox.run(args!["status", "--path", repo_path.as_str()]);
    let summary = &status.ok("status")["workflow"]["summary"];
    assert!(array(summary, "/active_tasks").is_empty());
    assert_eq!(
        summary["unresolved_findings"],
        json!(1),
        "the open finding must be counted even though the task is closed"
    );

    // Resolve it: the count drops, and the closed task remains closed.
    let resolved = sandbox.run(args![
        "finding",
        "update",
        finding_id.as_str(),
        "--expected-version",
        1,
        "--disposition",
        "resolved",
        "--reason",
        "root cause was a shared fixture",
        "--idempotency-key",
        "solo-finding-resolve",
        "--actor",
        "solo",
    ]);
    let resolved = resolved.ok("finding update");
    assert_eq!(resolved["finding"]["disposition"], json!("resolved"));
    assert_eq!(resolved["finding"]["version"], json!(2));
    assert_eq!(resolved["applied"], json!(true));

    let status = sandbox.run(args!["status", "--path", repo_path.as_str()]);
    assert_eq!(
        status.ok("status")["workflow"]["summary"]["unresolved_findings"],
        json!(0)
    );

    // A terminal task accepts no further work: closure is not reversible.
    let renew = sandbox.run(args![
        "stage",
        "renew",
        stage_id.as_str(),
        "--claim-id",
        claim_id.as_str(),
        "--generation",
        1,
        "--idempotency-key",
        "solo-renew-after-close",
        "--actor",
        "solo",
    ]);
    let error = renew.failed("stage renew after completion", "invalid_transition", 5);
    assert_eq!(error["details"]["reason"], json!("task_closed"));
    assert_eq!(error["details"]["task_status"], json!("completed"));

    let cancel = sandbox.run(args![
        "task",
        "cancel",
        task_id.as_str(),
        "--expected-version",
        2,
        "--reason",
        "no longer needed",
        "--idempotency-key",
        "solo-cancel",
        "--actor",
        "solo",
    ]);
    let error = cancel.failed("task cancel after completion", "invalid_transition", 5);
    assert_eq!(error["details"]["reason"], json!("task_closed"));
    assert_eq!(error["details"]["task_status"], json!("completed"));
}

// ---------------------------------------------------------------------------
// Scenario 2 — multi-agent, multi-repository coordinated feature
// ---------------------------------------------------------------------------

#[test]
fn multi_agent_multi_repository_feature_end_to_end() {
    let sandbox = Sandbox::new("multi-agent");

    // Two distinct repositories. `repo-a` owns a linked worktree, `repo-b` does
    // not: the explicit binding below must exist in exactly one of them.
    let repo_a = sandbox.init_repo("repo-a");
    let repo_a_wt = sandbox.add_linked_worktree(&repo_a, "repo-a-wt", "feature");
    let repo_b = sandbox.init_repo("repo-b");
    let repo_a_path = path_text(&repo_a);
    let repo_a_wt_path = path_text(&repo_a_wt);
    let repo_b_path = path_text(&repo_b);

    // `repo register` answers with every worktree of the repository, so the
    // one that was just registered is selected by its canonical path.
    let register = |path: &str, key: &str| -> (String, String) {
        let run = sandbox.run(args![
            "repo",
            "register",
            "--path",
            path,
            "--idempotency-key",
            key,
            "--actor",
            "human",
        ]);
        let registered = run.ok("repo register");
        let worktree = array(registered, "/worktrees")
            .iter()
            .find(|worktree| worktree["canonical_path"] == json!(path))
            .unwrap_or_else(|| panic!("`{path}` was not registered as a worktree"));
        (
            text(registered, "/repository/id").to_owned(),
            text(worktree, "/id").to_owned(),
        )
    };

    let (repo_a_id, _) = register(repo_a_path.as_str(), "multi-register-a");
    let (repo_a_again, repo_a_wt_id) = register(repo_a_wt_path.as_str(), "multi-register-a-wt");
    let (repo_b_id, _) = register(repo_b_path.as_str(), "multi-register-b");
    assert_eq!(
        repo_a_again, repo_a_id,
        "a linked worktree belongs to the same repository identity"
    );
    assert_ne!(repo_a_id, repo_b_id);

    // `planner` owns the objective; it spans both repositories.
    let work = sandbox.run(args![
        "work",
        "create",
        "--title",
        "Ship the coordinated feature",
        "--description",
        "touches the API and the client",
        "--repository",
        repo_a_id.as_str(),
        "--repository",
        repo_b_id.as_str(),
        "--idempotency-key",
        "multi-work",
        "--actor",
        "planner",
    ]);
    let work = work.ok("work create");
    let work_item_id = text(work, "/work_item/id").to_owned();
    assert_eq!(array(work, "/repositories").len(), 2);

    // The linked worktree is bound explicitly — never inferred by registration.
    let bound = sandbox.run(args![
        "worktree",
        "bind",
        repo_a_wt_id.as_str(),
        "--work",
        work_item_id.as_str(),
        "--idempotency-key",
        "multi-bind",
        "--actor",
        "planner",
    ]);
    let bound = bound.ok("worktree bind");
    assert_eq!(bound["binding"]["worktree_id"], json!(repo_a_wt_id));
    assert_eq!(bound["binding"]["work_item_id"], json!(work_item_id));
    assert_eq!(bound["applied"], json!(true));

    let task = sandbox.run(args![
        "task",
        "create",
        "--work",
        work_item_id.as_str(),
        "--title",
        "Ship the coordinated feature",
        "--idempotency-key",
        "multi-task",
        "--actor",
        "planner",
    ]);
    let task_id = text(task.ok("task create"), "/task/id").to_owned();

    // Default approver, then editors, then the graph — each a versioned write.
    let approver = sandbox.run(args![
        "task",
        "approver",
        "set",
        task_id.as_str(),
        "--expected-version",
        1,
        "--approver",
        "reviewer",
        "--idempotency-key",
        "multi-approver",
        "--actor",
        "planner",
    ]);
    assert_eq!(
        approver.ok("task approver set")["task"]["default_approver"],
        json!("reviewer")
    );

    let editors = sandbox.run(args![
        "task",
        "editors",
        "set",
        task_id.as_str(),
        "--expected-version",
        2,
        "--add",
        "lead",
        "--idempotency-key",
        "multi-editors",
        "--actor",
        "planner",
    ]);
    assert_eq!(
        editors.ok("task editors set")["task"]["editors"],
        json!(["lead"])
    );

    let mut task_version: u32 = 3;
    let mut add_stage = |title: &str, key: &str| -> String {
        let run = sandbox.run(args![
            "stage",
            "add",
            "--task",
            task_id.as_str(),
            "--title",
            title,
            "--required",
            "--expected-task-version",
            task_version,
            "--idempotency-key",
            key,
            "--actor",
            "lead",
        ]);
        let added = run.ok("stage add");
        task_version += 1;
        assert_eq!(added["task_version"], json!(task_version));
        text(added, "/stage/id").to_owned()
    };

    let design = add_stage("design", "multi-stage-design");
    let implementation = add_stage("impl", "multi-stage-impl");
    let docs = add_stage("docs", "multi-stage-docs");
    assert_eq!(task_version, 6);

    // DAG: impl waits for design, docs waits for impl.
    let depend = |stage: &str, on: &str, expected: u32, key: &str| {
        let run = sandbox.run(args![
            "stage",
            "depends",
            "add",
            stage,
            "--on",
            on,
            "--expected-task-version",
            expected,
            "--idempotency-key",
            key,
            "--actor",
            "lead",
        ]);
        assert_eq!(
            run.ok("stage depends add")["task"]["version"],
            json!(expected + 1)
        );
    };
    depend(
        implementation.as_str(),
        design.as_str(),
        6,
        "multi-dep-impl",
    );
    depend(docs.as_str(), implementation.as_str(), 7, "multi-dep-docs");

    // Assignment restricts who may claim; it grants nothing else.
    let assigned = sandbox.run(args![
        "stage",
        "assign",
        implementation.as_str(),
        "--expected-stage-version",
        1,
        "--assignee",
        "worker-1",
        "--idempotency-key",
        "multi-assign",
        "--actor",
        "lead",
    ]);
    let assigned = assigned.ok("stage assign");
    assert_eq!(assigned["assignee"], json!("worker-1"));
    assert_eq!(assigned["stage"]["version"], json!(2));

    // Replace the docs definition. The superseded stage keeps its history and
    // the superseding stage starts with no dependency edges of its own.
    let superseded = sandbox.run(args![
        "stage",
        "supersede",
        docs.as_str(),
        "--title",
        "docs-v2",
        "--required",
        "--expected-task-version",
        8,
        "--expected-stage-version",
        1,
        "--idempotency-key",
        "multi-supersede",
        "--actor",
        "lead",
    ]);
    let superseded = superseded.ok("stage supersede");
    let docs_v2 = text(superseded, "/superseding_stage/id").to_owned();
    assert_eq!(superseded["superseded_stage"]["id"], json!(docs));
    assert_eq!(superseded["superseded_stage"]["version"], json!(2));
    assert_eq!(superseded["superseding_stage"]["version"], json!(1));
    assert_eq!(superseded["task_version"], json!(9));
    task_version = 9;

    // `worker-1` claims design with a lease short enough to genuinely expire.
    let claimed = sandbox.run(args![
        "stage",
        "claim",
        design.as_str(),
        "--lease-ms",
        SHORT_LEASE_MS,
        "--idempotency-key",
        "multi-claim-design-1",
        "--actor",
        "worker-1",
    ]);
    let claimed = claimed.ok("stage claim");
    let stale_claim_id = text(claimed, "/claim/id").to_owned();
    assert_eq!(claimed["claim"]["generation"], json!(1));
    assert_eq!(claimed["claim"]["status"]["state"], json!("active"));
    assert_eq!(claimed["attempt"]["attempt_number"], json!(1));

    sleep(STALE_SLEEP);

    // `olor status` in `repo-a` sees the stale claim, and keeps it open.
    let status = sandbox.run(args!["status", "--path", repo_a_path.as_str()]);
    let summary = &status.ok("status")["workflow"]["summary"];
    assert_eq!(summary["stage_counts"]["stale"], json!(1));
    assert_eq!(summary["stage_counts"]["claimed"], json!(0));
    let active = array(summary, "/active_tasks");
    assert_eq!(active.len(), 1);
    assert_eq!(active[0]["task_id"], json!(task_id));
    contains_once(
        array(&active[0], "/stale_stage_ids"),
        design.as_str(),
        "stale_stage_ids",
    );
    assert!(
        array(&active[0], "/claimed_stage_ids").is_empty(),
        "an expired lease is still an open claim, reported as stale"
    );

    // Expiry never auto-releases: only an authorized verb may recover it.
    let recovered = sandbox.run(args![
        "stage",
        "recover",
        design.as_str(),
        "--claim-id",
        stale_claim_id.as_str(),
        "--generation",
        1,
        "--reason",
        "lease expired",
        "--idempotency-key",
        "multi-recover",
        "--actor",
        "lead",
    ]);
    let recovered = recovered.ok("stage recover");
    assert_eq!(
        recovered["claim"]["status"]["end_reason"],
        json!("recovered")
    );
    assert_eq!(
        recovered["attempt"]["state"]["lifecycle"],
        json!("interrupted")
    );
    assert_eq!(
        recovered["attempt"]["state"]["interruption_reason"],
        json!("claim_recovered")
    );

    let reclaimed = sandbox.run(args![
        "stage",
        "claim",
        design.as_str(),
        "--idempotency-key",
        "multi-claim-design-2",
        "--actor",
        "worker-2",
    ]);
    let reclaimed = reclaimed.ok("stage claim after recover");
    let worker_two_claim = text(reclaimed, "/claim/id").to_owned();
    assert_eq!(reclaimed["claim"]["generation"], json!(2));

    // Explicit transfer: worker-1 receives generation 3.
    let transferred = sandbox.run(args![
        "stage",
        "transfer",
        design.as_str(),
        "--claim-id",
        worker_two_claim.as_str(),
        "--generation",
        2,
        "--to",
        "worker-1",
        "--reason",
        "handing back",
        "--idempotency-key",
        "multi-transfer",
        "--actor",
        "lead",
    ]);
    let transferred = transferred.ok("stage transfer");
    let design_claim = text(transferred, "/claim/id").to_owned();
    let design_attempt = text(transferred, "/attempt/id").to_owned();
    assert_eq!(transferred["claim"]["generation"], json!(3));
    assert_eq!(transferred["claim"]["holder"]["actor"], json!("worker-1"));
    // The response carries the *new* claim's attempt; the interrupted one is
    // preserved on the stage, not rewritten into this payload.
    assert_eq!(transferred["attempt"]["claim_id"], json!(design_claim));
    assert_eq!(transferred["attempt"]["generation"], json!(3));
    assert_eq!(
        transferred["attempt"]["state"]["lifecycle"],
        json!("active")
    );

    // The previous holder is fenced out by `(claim_id, generation)`.
    let fenced_renew = sandbox.run(args![
        "stage",
        "renew",
        design.as_str(),
        "--claim-id",
        worker_two_claim.as_str(),
        "--generation",
        2,
        "--lease-ms",
        60_000,
        "--idempotency-key",
        "multi-fenced-renew",
        "--actor",
        "worker-2",
    ]);
    let error = fenced_renew.failed("fenced stage renew", "conflict", 4);
    assert_eq!(error["details"]["reason"], json!("claim_fenced"));
    assert_eq!(error["details"]["expected_generation"], json!(2));
    assert_eq!(error["details"]["current_generation"], json!(3));
    assert_eq!(error["details"]["current_claim_id"], json!(design_claim));

    let fenced_submit = sandbox.run(args![
        "stage",
        "submit",
        design.as_str(),
        "--claim-id",
        worker_two_claim.as_str(),
        "--generation",
        2,
        "--outcome",
        "succeeded",
        "--idempotency-key",
        "multi-fenced-submit",
        "--actor",
        "worker-2",
    ]);
    let error = fenced_submit.failed("fenced stage submit", "conflict", 4);
    assert_eq!(error["details"]["reason"], json!("claim_fenced"));
    assert_eq!(
        error["details"]["expected_claim_id"],
        json!(worker_two_claim)
    );

    // Evidence and an external reference attach to the surviving records.
    let evidence = sandbox.run(args![
        "evidence",
        "add",
        "--attempt",
        design_attempt.as_str(),
        "--kind",
        "log",
        "--ref",
        "src/api/design.md",
        "--description",
        "design note",
        "--idempotency-key",
        "multi-evidence",
        "--actor",
        "worker-1",
    ]);
    let evidence = evidence.ok("evidence add");
    assert_eq!(evidence["evidence"]["target"]["entity"], json!("attempt"));
    assert_eq!(evidence["evidence"]["kind"], json!("log"));

    let reference = sandbox.run(args![
        "ref",
        "add",
        "--work",
        work_item_id.as_str(),
        "--system",
        "github",
        "--external-id",
        "42",
        "--url",
        "https://example.invalid/pr/42",
        "--idempotency-key",
        "multi-ref",
        "--actor",
        "worker-1",
    ]);
    let reference = reference.ok("ref add");
    assert_eq!(
        reference["external_ref"]["target"]["entity"],
        json!("work_item")
    );
    assert_eq!(reference["external_ref"]["system"], json!("github"));

    // First attempt: submitted, reviewed, rejected, preserved, retried.
    let first_submit = sandbox.run(args![
        "stage",
        "submit",
        design.as_str(),
        "--claim-id",
        design_claim.as_str(),
        "--generation",
        3,
        "--outcome",
        "succeeded",
        "--reason",
        "design written",
        "--idempotency-key",
        "multi-design-submit-1",
        "--actor",
        "worker-1",
    ]);
    let first_submit = first_submit.ok("stage submit attempt 1");
    assert_eq!(
        first_submit["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );

    let rejected = sandbox.run(args![
        "stage",
        "reject",
        design.as_str(),
        "--attempt",
        design_attempt.as_str(),
        "--reason",
        "missing the failure matrix",
        "--idempotency-key",
        "multi-design-reject",
        "--actor",
        "reviewer",
    ]);
    let rejected = rejected.ok("stage reject");
    assert_eq!(
        rejected["attempt"]["state"]["submission"]["review"]["state"],
        json!("rejected")
    );
    assert_eq!(
        rejected["attempt"]["state"]["submission"]["review"]["reason"],
        json!("missing the failure matrix")
    );
    contains_once(
        array(rejected, "/eligible_stage_ids"),
        design.as_str(),
        "eligible_stage_ids after rejection",
    );

    let second_claim = sandbox.run(args![
        "stage",
        "claim",
        design.as_str(),
        "--idempotency-key",
        "multi-claim-design-3",
        "--actor",
        "worker-1",
    ]);
    let second_claim = second_claim.ok("stage claim attempt 2");
    let design_claim_2 = text(second_claim, "/claim/id").to_owned();
    let design_attempt_2 = text(second_claim, "/attempt/id").to_owned();
    assert_eq!(second_claim["claim"]["generation"], json!(4));
    assert_eq!(second_claim["attempt"]["attempt_number"], json!(4));

    let second_submit = sandbox.run(args![
        "stage",
        "submit",
        design.as_str(),
        "--claim-id",
        design_claim_2.as_str(),
        "--generation",
        4,
        "--outcome",
        "succeeded",
        "--reason",
        "failure matrix added",
        "--idempotency-key",
        "multi-design-submit-2",
        "--actor",
        "worker-1",
    ]);
    assert_eq!(
        second_submit.ok("stage submit attempt 2")["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );

    let accepted = sandbox.run(args![
        "stage",
        "accept",
        design.as_str(),
        "--attempt",
        design_attempt_2.as_str(),
        "--reason",
        "good",
        "--idempotency-key",
        "multi-design-accept",
        "--actor",
        "reviewer",
    ]);
    let accepted = accepted.ok("stage accept");
    assert_eq!(
        accepted["attempt"]["state"]["submission"]["review"]["state"],
        json!("accepted")
    );
    contains_once(
        array(accepted, "/eligible_stage_ids"),
        implementation.as_str(),
        "eligible_stage_ids after design accepted",
    );

    // impl: assigned to worker-1, reviewed by the task's default approver.
    let impl_claim = sandbox.run(args![
        "stage",
        "claim",
        implementation.as_str(),
        "--idempotency-key",
        "multi-impl-claim",
        "--actor",
        "worker-1",
    ]);
    let impl_claim = impl_claim.ok("stage claim impl");
    let impl_claim_id = text(impl_claim, "/claim/id").to_owned();
    let impl_attempt = text(impl_claim, "/attempt/id").to_owned();
    let impl_submit = sandbox.run(args![
        "stage",
        "submit",
        implementation.as_str(),
        "--claim-id",
        impl_claim_id.as_str(),
        "--generation",
        1,
        "--outcome",
        "succeeded",
        "--idempotency-key",
        "multi-impl-submit",
        "--actor",
        "worker-1",
    ]);
    assert_eq!(
        impl_submit.ok("stage submit impl")["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );
    let impl_accept = sandbox.run(args![
        "stage",
        "accept",
        implementation.as_str(),
        "--attempt",
        impl_attempt.as_str(),
        "--idempotency-key",
        "multi-impl-accept",
        "--actor",
        "reviewer",
    ]);
    let impl_accept = impl_accept.ok("stage accept impl");
    assert_eq!(
        impl_accept["attempt"]["state"]["submission"]["review"]["state"],
        json!("accepted")
    );

    // docs-v2 inherited no edge, so it becomes eligible on its own.
    let docs_claim = sandbox.run(args![
        "stage",
        "claim",
        docs_v2.as_str(),
        "--idempotency-key",
        "multi-docs-claim",
        "--actor",
        "worker-1",
    ]);
    let docs_claim = docs_claim.ok("stage claim docs-v2");
    let docs_claim_id = text(docs_claim, "/claim/id").to_owned();
    let docs_attempt = text(docs_claim, "/attempt/id").to_owned();
    let docs_submit = sandbox.run(args![
        "stage",
        "submit",
        docs_v2.as_str(),
        "--claim-id",
        docs_claim_id.as_str(),
        "--generation",
        1,
        "--outcome",
        "succeeded",
        "--idempotency-key",
        "multi-docs-submit",
        "--actor",
        "worker-1",
    ]);
    assert_eq!(
        docs_submit.ok("stage submit docs-v2")["attempt"]["state"]["submission"]["review"]["state"],
        json!("pending_review")
    );
    let docs_accept = sandbox.run(args![
        "stage",
        "accept",
        docs_v2.as_str(),
        "--attempt",
        docs_attempt.as_str(),
        "--idempotency-key",
        "multi-docs-accept",
        "--actor",
        "reviewer",
    ]);
    let docs_accept = docs_accept.ok("stage accept docs-v2");
    assert_eq!(
        docs_accept["attempt"]["state"]["submission"]["review"]["state"],
        json!("accepted")
    );

    // The owner closes the task once every non-superseded required stage is
    // accepted; the superseded stage is not required any more.
    let completed = sandbox.run(args![
        "task",
        "complete",
        task_id.as_str(),
        "--expected-version",
        task_version,
        "--reason",
        "shipped",
        "--idempotency-key",
        "multi-complete",
        "--actor",
        "planner",
    ]);
    let completed = completed.ok("task complete");
    assert_eq!(completed["status"]["state"], json!("completed"));
    assert_eq!(completed["status"]["reason"], json!("shipped"));
    assert!(array(completed, "/invalidated_claim_ids").is_empty());

    let detail = sandbox.run(args!["task", "show", task_id.as_str()]);
    let detail = detail.ok("task show");
    assert_eq!(detail["status"]["state"], json!("completed"));
    assert_eq!(array(detail, "/dependencies").len(), 2);
    assert_eq!(array(detail, "/stages").len(), 4);
    let states: Vec<(&str, &str)> = array(detail, "/stage_states")
        .iter()
        .map(|state| {
            (
                state["stage_id"].as_str().expect("stage id"),
                state["state"].as_str().expect("state name"),
            )
        })
        .collect();
    assert!(states.contains(&(design.as_str(), "accepted")));
    assert!(states.contains(&(implementation.as_str(), "accepted")));
    assert!(states.contains(&(docs_v2.as_str(), "accepted")));
    assert!(states.contains(&(docs.as_str(), "superseded")));
    for state in array(detail, "/stage_states") {
        assert_eq!(state["eligible"], json!(false));
        assert_eq!(state["open_claim"], Value::Null);
    }

    // Repository isolation in `olor status`: the binding lives on `repo-a`'s
    // linked worktree only, and both repositories are quiet.
    let repo_a_status = sandbox.run(args!["status", "--path", repo_a_path.as_str()]);
    let repo_a_status = repo_a_status.ok("status repo-a");
    assert_eq!(
        repo_a_status["context"]["repository"]["id"],
        json!(repo_a_id)
    );
    let summary = &repo_a_status["workflow"]["summary"];
    assert_eq!(summary["bound_work_item_id"], Value::Null);
    assert!(array(summary, "/active_tasks").is_empty());
    for bucket in [
        "eligible",
        "claimed",
        "stale",
        "submitted",
        "blocked_by_dependencies",
    ] {
        assert_eq!(summary["stage_counts"][bucket], json!(0));
    }

    let worktree_status = sandbox.run(args!["status", "--path", repo_a_wt_path.as_str()]);
    let worktree_status = worktree_status.ok("status repo-a worktree");
    assert_eq!(
        worktree_status["context"]["worktree"]["linked"],
        json!(true)
    );
    assert_eq!(
        worktree_status["workflow"]["summary"]["bound_work_item_id"],
        json!(work_item_id)
    );

    let repo_b_status = sandbox.run(args!["status", "--path", repo_b_path.as_str()]);
    let repo_b_status = repo_b_status.ok("status repo-b");
    assert_eq!(
        repo_b_status["context"]["repository"]["id"],
        json!(repo_b_id)
    );
    assert_eq!(
        repo_b_status["workflow"]["summary"]["bound_work_item_id"],
        Value::Null
    );
    assert!(array(&repo_b_status["workflow"]["summary"], "/active_tasks").is_empty());

    // Findings are repository-scoped: one repository's open finding is not the
    // other's, and neither is affected by the closed task.
    let repo_b_finding = sandbox.run(args![
        "finding",
        "add",
        "--repository",
        repo_b_id.as_str(),
        "--title",
        "Client retry policy drifts from the API",
        "--idempotency-key",
        "multi-finding-b",
        "--actor",
        "worker-1",
    ]);
    assert_eq!(
        repo_b_finding.ok("finding add repo-b")["finding"]["repository_id"],
        json!(repo_b_id)
    );

    let repo_a_status = sandbox.run(args!["status", "--path", repo_a_path.as_str()]);
    assert_eq!(
        repo_a_status.ok("status repo-a")["workflow"]["summary"]["unresolved_findings"],
        json!(0),
        "a repo-b finding must not appear in repo-a's count"
    );
    let repo_b_status = sandbox.run(args!["status", "--path", repo_b_path.as_str()]);
    assert_eq!(
        repo_b_status.ok("status repo-b")["workflow"]["summary"]["unresolved_findings"],
        json!(1)
    );

    let repo_a_findings = sandbox.run(args!["finding", "list", "--repository", repo_a_id.as_str()]);
    assert!(array(repo_a_findings.ok("finding list repo-a"), "/findings").is_empty());
    let repo_b_findings = sandbox.run(args!["finding", "list", "--repository", repo_b_id.as_str()]);
    assert_eq!(
        array(repo_b_findings.ok("finding list repo-b"), "/findings").len(),
        1
    );
}

// ---------------------------------------------------------------------------
// Scenario 3 — multi-process mixed contention against one database
// ---------------------------------------------------------------------------

/// One planned concurrent invocation.
struct Contender {
    name: String,
    args: Vec<String>,
}

#[test]
fn concurrent_processes_never_surface_storage_or_lock_failures() {
    let sandbox = Sandbox::new("contention");
    let repo = sandbox.init_repo("contended-repo");
    let repo_path = path_text(&repo);
    let db = sandbox.db_path();

    let register = sandbox.run(args![
        "repo",
        "register",
        "--path",
        repo_path.as_str(),
        "--idempotency-key",
        "contend-register",
        "--actor",
        "human",
    ]);
    let repository_id = text(register.ok("repo register"), "/repository/id").to_owned();

    let work = sandbox.run(args![
        "work",
        "create",
        "--title",
        "Contended feature",
        "--repository",
        repository_id.as_str(),
        "--idempotency-key",
        "contend-work",
        "--actor",
        "owner",
    ]);
    let work_item_id = text(work.ok("work create"), "/work_item/id").to_owned();

    let task = sandbox.run(args![
        "task",
        "create",
        "--work",
        work_item_id.as_str(),
        "--title",
        "Contended feature",
        "--idempotency-key",
        "contend-task",
        "--actor",
        "owner",
    ]);
    let task_id = text(task.ok("task create"), "/task/id").to_owned();

    // Four required stages with no edges: all four are eligible immediately, so
    // the graph itself never decides the race.
    let mut stage_ids: Vec<String> = Vec::new();
    for (index, title) in ["alpha", "beta", "gamma", "delta"].iter().enumerate() {
        let run = sandbox.run(args![
            "stage",
            "add",
            "--task",
            task_id.as_str(),
            "--title",
            title,
            "--required",
            "--expected-task-version",
            index + 1,
            "--idempotency-key",
            format!("contend-stage-{index}"),
            "--actor",
            "owner",
        ]);
        stage_ids.push(text(run.ok("stage add"), "/stage/id").to_owned());
    }
    let contended = stage_ids[0].clone();
    let other = stage_ids[1].clone();

    // Eight processes: three racing for the same stage, two racing to rewrite
    // its definition (same expected version), one assigning another stage and
    // two writing findings. Every write carries a unique idempotency key.
    let mut contenders: Vec<Contender> = Vec::new();
    for worker in ["worker-1", "worker-2", "worker-3"] {
        contenders.push(Contender {
            name: format!("claim:{worker}"),
            args: args![
                "stage",
                "claim",
                contended.as_str(),
                "--idempotency-key",
                format!("contend-claim-{worker}"),
                "--actor",
                worker,
            ],
        });
    }
    for key in ["contend-edit-1", "contend-edit-2"] {
        contenders.push(Contender {
            name: format!("edit:{key}"),
            args: args![
                "stage",
                "edit",
                contended.as_str(),
                "--expected-stage-version",
                1,
                "--title",
                format!("rewritten-by-{key}"),
                "--idempotency-key",
                key,
                "--actor",
                "owner",
            ],
        });
    }
    contenders.push(Contender {
        name: "assign".into(),
        args: args![
            "stage",
            "assign",
            other.as_str(),
            "--expected-stage-version",
            1,
            "--assignee",
            "worker-2",
            "--idempotency-key",
            "contend-assign",
            "--actor",
            "owner",
        ],
    });
    for key in ["contend-finding-1", "contend-finding-2"] {
        contenders.push(Contender {
            name: format!("finding:{key}"),
            args: args![
                "finding",
                "add",
                "--repository",
                repository_id.as_str(),
                "--title",
                format!("concurrent finding {key}"),
                "--idempotency-key",
                key,
                "--actor",
                "observer",
            ],
        });
    }
    assert_eq!(contenders.len(), 8);

    let sandbox_ref = &sandbox;
    let results: Vec<(String, Run)> = std::thread::scope(|scope| {
        let handles: Vec<_> = contenders
            .iter()
            .map(|contender| {
                let db = db.clone();
                scope.spawn(move || {
                    let run = sandbox_ref.run_on(&db, contender.args.clone());
                    (contender.name.clone(), run)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().expect("contender thread must not panic"))
            .collect()
    });

    for (name, run) in &results {
        assert_eq!(
            run.document["schema_version"],
            json!(1),
            "`{name}` must answer with the frozen envelope"
        );
        assert!(
            CLEAN_EXIT_CODES.contains(&run.exit),
            "`{name}` exited {} — only clean domain codes are acceptable: {}",
            run.exit,
            run.document
        );
        let rendered = run.document.to_string();
        assert!(
            !rendered.contains("SQLITE_BUSY") && !rendered.contains("database is locked"),
            "`{name}` surfaced a raw SQLite lock failure: {rendered}"
        );
        if run.exit == 0 {
            assert_eq!(run.document["ok"], json!(true), "`{name}`: {rendered}");
        } else {
            assert_eq!(run.document["ok"], json!(false), "`{name}`: {rendered}");
            let code = text(&run.document, "/error/code");
            assert!(
                matches!(code, "conflict" | "ambiguous" | "invalid_transition"),
                "`{name}` failed with `{code}`, which is not a domain outcome: {rendered}"
            );
        }
    }

    let claim_results: Vec<&(String, Run)> = results
        .iter()
        .filter(|(name, _)| name.starts_with("claim:"))
        .collect();
    assert_eq!(claim_results.len(), 3);
    let winners = claim_results
        .iter()
        .filter(|(_, run)| run.exit == 0)
        .count();
    assert_eq!(
        winners,
        1,
        "exactly one contender may win the contended claim: {:?}",
        claim_results
            .iter()
            .map(|(name, run)| (name.clone(), run.exit))
            .collect::<Vec<_>>()
    );

    // The winner is the claim the database actually holds.
    let detail = sandbox.run(args!["task", "show", task_id.as_str()]);
    let detail = detail.ok("task show after the race");
    let contended_state = array(detail, "/stage_states")
        .iter()
        .find(|state| state["stage_id"] == json!(contended))
        .expect("the contended stage is part of the task");
    assert_eq!(contended_state["state"], json!("claimed"));
    assert_eq!(contended_state["open_claim"]["generation"], json!(1));
    let winner_holder = text(contended_state, "/open_claim/holder/actor").to_owned();
    assert!(
        claim_results
            .iter()
            .any(|(name, run)| { run.exit == 0 && name == &format!("claim:{winner_holder}") }),
        "the reported holder `{winner_holder}` is not the contender that succeeded"
    );

    // Every finding write succeeded — findings never contend on execution state.
    for (name, run) in results
        .iter()
        .filter(|(name, _)| name.starts_with("finding:"))
    {
        assert_eq!(run.exit, 0, "`{name}` must succeed: {}", run.document);
        assert_eq!(
            run.document["ok"],
            json!(true),
            "`{name}`: {}",
            run.document
        );
    }
    let findings = sandbox.run(args![
        "finding",
        "list",
        "--repository",
        repository_id.as_str()
    ]);
    assert_eq!(
        array(findings.ok("finding list"), "/findings").len(),
        2,
        "both concurrent findings must be durable"
    );

    // At most one of the competing stage edits (both expecting version 1 on
    // `contended`) may succeed; if a claim won first, neither may succeed.
    let edit_winners = results
        .iter()
        .filter(|(name, run)| name.starts_with("edit:") && run.exit == 0)
        .count();
    assert!(
        edit_winners <= 1,
        "at most one competing stage edit on expected_stage_version=1 may win, got {edit_winners}"
    );

    // Nothing else contends on `other`, so the assignment must succeed cleanly.
    let assign = results
        .iter()
        .find(|(name, _)| name == "assign")
        .expect("assign contender");
    assert_eq!(
        assign.1.exit, 0,
        "the uncontended assignment on `other` must succeed: {}",
        assign.1.document
    );

    // Two raw SQLite invariants over the file the processes wrote.
    let connection =
        rusqlite::Connection::open_with_flags(&db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open the database read-only for inspection");
    let integrity: String = connection
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("run integrity_check");
    assert_eq!(integrity, "ok", "SQLite reports a damaged database");
    let violations = connection
        .prepare("PRAGMA foreign_key_check")
        .expect("prepare foreign_key_check")
        .query_map([], |_| Ok(()))
        .expect("run foreign_key_check")
        .count();
    assert_eq!(violations, 0, "foreign_key_check must report no rows");
}
