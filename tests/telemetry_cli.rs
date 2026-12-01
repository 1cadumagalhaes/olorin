//! Invocation telemetry tests — the assembled binary, a real JSONL log.
//!
//! Every case runs the built `olor` binary as a child process, because the
//! contract is about the process surface: telemetry is enabled by default,
//! never touches `stdout`/`stderr`, never changes an exit code, lives beside —
//! and never inside — the SQLite state directory, and records frozen command
//! ids and stable error codes instead of anything the caller typed.
//!
//! Fixtures are throwaway directories under the OS temp directory: one sandbox
//! per case with its own `XDG_STATE_HOME`/`HOME`/`LOCALAPPDATA`/`APPDATA`, and
//! Git repositories created with `git init` inside the sandbox only. Both
//! telemetry variables are scrubbed from the inherited environment so a
//! developer shell can never decide what these tests observe.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

/// Variables the child process must never inherit from the test session.
const ISOLATED_ENV: [&str; 16] = [
    "XDG_STATE_HOME",
    "HOME",
    "LOCALAPPDATA",
    "APPDATA",
    "OLOR_TELEMETRY",
    "OLOR_TELEMETRY_LOG",
    "OLOR_ACTOR",
    "OLOR_SESSION",
    "OLOR_HARNESS",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
];

static SANDBOX_COUNTER: AtomicU32 = AtomicU32::new(0);

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let unique = SANDBOX_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "olorin-telemetry-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        for directory in ["state", "home"] {
            fs::create_dir_all(root.join(directory)).expect("create sandbox directory");
        }
        Self { root }
    }

    fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }

    fn home_dir(&self) -> PathBuf {
        self.root.join("home")
    }

    /// Default telemetry log implied by `XDG_STATE_HOME = <sandbox>/state`.
    fn telemetry_log(&self) -> PathBuf {
        self.state_dir()
            .join("olorin-telemetry")
            .join("events.jsonl")
    }

    /// The SQLite state directory telemetry must never create.
    fn sqlite_state_dir(&self) -> PathBuf {
        self.state_dir().join("olorin")
    }

    fn events_file(&self) -> PathBuf {
        self.root.join("events.jsonl")
    }

    /// Create a Git repository inside the sandbox and return its canonical path.
    fn git_repo(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(&path).expect("create repository directory");
        git(&path, &["init", "--quiet"]);
        fs::canonicalize(&path).expect("canonicalize repository path")
    }

    /// A child command with the isolated environment already applied.
    fn command(&self, args: &[&str], env: &[(&str, Option<&str>)]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_olor"));
        command.args(args);
        for key in ISOLATED_ENV {
            command.env_remove(key);
        }
        command.env("XDG_STATE_HOME", self.state_dir());
        command.env("HOME", self.home_dir());
        command.env("LOCALAPPDATA", self.state_dir());
        command.env("APPDATA", self.home_dir());
        command.env("OLOR_ACTOR", "test-agent");
        command.env("OLOR_SESSION", "test-session");
        command.env("OLOR_HARNESS", "test-harness");
        for (key, value) in env {
            match value {
                Some(value) => {
                    command.env(key, value);
                }
                None => {
                    command.env_remove(key);
                }
            }
        }
        command
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }

    fn run_env(&self, args: &[&str], env: &[(&str, Option<&str>)]) -> Run {
        let output = self
            .command(args, env)
            .output()
            .expect("spawn the olor binary");
        Run {
            exit: output
                .status
                .code()
                .expect("olor exits with a status code, never a signal"),
            stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
            stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
        }
    }

    /// Run with the explicit log override used by most cases here.
    fn run_logged(&self, args: &[&str]) -> Run {
        let log = self.events_file();
        self.run_env(args, &[("OLOR_TELEMETRY_LOG", Some(text(&log)))])
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct Run {
    exit: i32,
    stdout: String,
    stderr: String,
}

impl Run {
    /// The single JSON document the contract allows on stdout.
    fn json(&self) -> Value {
        let mut lines = self.stdout.lines();
        let first = lines
            .next()
            .unwrap_or_else(|| panic!("no JSON document on stdout (exit code {})", self.exit));
        assert!(
            lines.next().is_none(),
            "stdout must hold exactly one document, got: {:?}",
            self.stdout
        );
        serde_json::from_str(first)
            .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {first}"))
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn text(path: &Path) -> &str {
    path.to_str().expect("test paths are UTF-8")
}

fn git(directory: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command.current_dir(directory).args(args);
    for variable in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CEILING_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_OPTIONAL_LOCKS",
    ] {
        command.env_remove(variable);
    }
    let null_device = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let output = command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", null_device)
        .output()
        .expect("run git; the telemetry tests require git on PATH");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// Parse a JSONL log, one event per line, refusing anything malformed.
fn read_events(path: &Path) -> Vec<Value> {
    let contents = fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read telemetry log {}: {error}", path.display()));
    contents
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("line {index} is not JSON ({error}): {line}"))
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Default path
// ---------------------------------------------------------------------------

#[test]
fn telemetry_is_on_by_default_and_writes_beside_the_sqlite_state_directory() {
    let sandbox = Sandbox::new("default-on");
    let repository = sandbox.git_repo("repository");

    let run = sandbox.run(&["status", "--path", text(&repository)]);
    assert_eq!(run.exit, 0, "{}", run.stdout);
    assert!(run.stderr.is_empty(), "stderr: {}", run.stderr);
    assert_eq!(run.json()["command"], json!("status"));

    let log = sandbox.telemetry_log();
    assert!(log.exists(), "telemetry is enabled by default");
    assert!(
        !sandbox.sqlite_state_dir().exists(),
        "telemetry must never create <state_root>/olorin/"
    );

    let events = read_events(&log);
    assert_eq!(events.len(), 1, "one event per invocation: {events:?}");
    let event = &events[0];
    assert_eq!(event["schema_version"], json!(1));
    assert_eq!(event["kind"], json!("command"));
    assert_eq!(event["command"], json!("status"));
    assert_eq!(event["ok"], json!(true));
    assert_eq!(event["exit_code"], json!(0));
    assert_eq!(event["error_code"], Value::Null);
    assert_eq!(event["error_reason"], Value::Null);
    assert_eq!(event["argv_hint"], Value::Null);
    assert_eq!(event["actor"], Value::Null);
    assert_eq!(event["olor_version"], json!(env!("CARGO_PKG_VERSION")));
    assert!(
        event["ts_ms"].as_i64().unwrap_or(0) > 0,
        "a wall-clock timestamp is recorded: {event:?}"
    );
    assert!(event["duration_ms"].is_u64(), "duration is recorded");
}

#[test]
fn explicit_log_path_records_status_registration_and_attribution() {
    let sandbox = Sandbox::new("explicit-log");
    let repository = sandbox.git_repo("repository");

    let status = sandbox.run_logged(&["status", "--path", text(&repository)]);
    assert_eq!(status.exit, 0);

    let registered = sandbox.run_logged(&[
        "repo",
        "register",
        "--idempotency-key",
        "register-1",
        "--actor",
        "agent-1",
        "--session",
        "session-1",
        "--harness",
        "harness-1",
        "--path",
        text(&repository),
    ]);
    assert_eq!(registered.exit, 0, "{}", registered.stdout);

    let events = read_events(&sandbox.events_file());
    assert_eq!(events.len(), 2, "one event per invocation: {events:?}");

    assert_eq!(events[0]["command"], json!("status"));
    assert_eq!(events[0]["ok"], json!(true));
    assert_eq!(events[0]["actor"], Value::Null);

    assert_eq!(events[1]["command"], json!("repo.register"));
    assert_eq!(events[1]["ok"], json!(true));
    assert_eq!(events[1]["exit_code"], json!(0));
    assert_eq!(events[1]["actor"], json!("agent-1"));
    assert_eq!(events[1]["session"], json!("session-1"));
    assert_eq!(events[1]["harness"], json!("harness-1"));
}

#[test]
fn write_without_attribution_is_refused_before_state_creation() {
    let sandbox = Sandbox::new("missing-attribution");
    let repository = sandbox.git_repo("repository");
    let run = sandbox.run_env(
        &[
            "repo",
            "register",
            "--path",
            text(&repository),
            "--idempotency-key",
            "missing",
        ],
        &[
            ("OLOR_ACTOR", None),
            ("OLOR_SESSION", None),
            ("OLOR_HARNESS", None),
        ],
    );
    let error = run.json();
    assert_eq!(run.exit, 2);
    assert_eq!(error["error"]["code"], json!("usage"));
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("--actor"));
    assert!(message.contains("OLOR_ACTOR"));
    assert_eq!(error["error"]["next_actions"].as_array().unwrap().len(), 1);
    assert!(!sandbox.sqlite_state_dir().exists());
}

#[test]
fn a_missing_required_flag_is_not_reported_as_missing_actor() {
    // `stage submit` carries `--actor` in its usage line. Reporting a missing
    // `--idempotency-key` as a missing actor hides the flag the caller has to
    // add, so the attribution nudge must only fire when actor is the sole
    // missing argument.
    let sandbox = Sandbox::new("missing-flag-not-actor");
    let run = sandbox.run_env(
        &[
            "stage",
            "submit",
            "stage_00000000-0000-7000-8000-000000000000",
            "--claim-id",
            "claim_00000000-0000-7000-8000-000000000000",
            "--generation",
            "1",
            "--outcome",
            "blocked",
            "--blocker-class",
            "external",
            "--unblock-action",
            "unblock",
            "--actor",
            "test-agent",
            "--session",
            "test-session",
            "--harness",
            "test-harness",
        ],
        &[],
    );
    let error = run.json();
    assert_eq!(run.exit, 2);
    assert_eq!(error["error"]["code"], json!("usage"));
    let message = error["error"]["message"].as_str().unwrap();
    assert!(message.contains("--idempotency-key"), "message: {message}");
    assert!(!message.contains("missing actor"), "message: {message}");
}

#[test]
fn environment_attribution_is_stored_logged_and_overridden_by_explicit_flags() {
    let sandbox = Sandbox::new("env-attribution");
    let first_repo = sandbox.git_repo("first-repository");
    let first = sandbox.run_env(
        &[
            "repo",
            "register",
            "--path",
            text(&first_repo),
            "--idempotency-key",
            "env-register",
        ],
        &[
            ("OLOR_ACTOR", Some("env-actor")),
            ("OLOR_SESSION", Some("env-session")),
            ("OLOR_HARNESS", Some("env-harness")),
            ("OLOR_TELEMETRY_LOG", Some(text(&sandbox.events_file()))),
        ],
    );
    assert_eq!(first.exit, 0, "{}", first.stdout);

    let db = rusqlite::Connection::open(sandbox.sqlite_state_dir().join("olorin.sqlite3"))
        .expect("open created sqlite database");
    let row: (String, Option<String>, Option<String>) = db
        .query_row(
            "SELECT registered_by_actor, registered_by_session, registered_by_harness FROM repositories",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read registered attribution");
    assert_eq!(
        row,
        (
            "env-actor".into(),
            Some("env-session".into()),
            Some("env-harness".into())
        )
    );
    drop(db);

    let read = sandbox.run_env(
        &["status", "--path", text(&first_repo)],
        &[
            ("OLOR_ACTOR", None),
            ("OLOR_SESSION", None),
            ("OLOR_HARNESS", None),
        ],
    );
    assert_eq!(read.exit, 0, "{}", read.stdout);

    let second_repo = sandbox.git_repo("second-repository");
    let second = sandbox.run_env(
        &[
            "repo",
            "register",
            "--path",
            text(&second_repo),
            "--idempotency-key",
            "flag-register",
            "--actor",
            "flag-actor",
        ],
        &[
            ("OLOR_ACTOR", Some("env-actor")),
            ("OLOR_SESSION", Some("env-session")),
            ("OLOR_HARNESS", Some("env-harness")),
            ("OLOR_TELEMETRY_LOG", Some(text(&sandbox.events_file()))),
        ],
    );
    assert_eq!(second.exit, 0, "{}", second.stdout);
    let db = rusqlite::Connection::open(sandbox.sqlite_state_dir().join("olorin.sqlite3"))
        .expect("reopen sqlite database");
    let override_row: (String, Option<String>, Option<String>) = db
        .query_row(
            "SELECT registered_by_actor, registered_by_session, registered_by_harness FROM repositories WHERE registered_by_actor = ?1",
            ["flag-actor"],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("read explicit-flag attribution");
    assert_eq!(
        override_row,
        (
            "flag-actor".into(),
            Some("env-session".into()),
            Some("env-harness".into())
        )
    );
    let events = read_events(&sandbox.events_file());
    assert_eq!(events[0]["actor"], json!("env-actor"));
    assert_eq!(events[0]["session"], json!("env-session"));
    assert_eq!(events[0]["harness"], json!("env-harness"));
}

#[test]
fn whitespace_attribution_is_refused_but_reads_need_no_attribution() {
    let sandbox = Sandbox::new("blank-attribution");
    let repository = sandbox.git_repo("repository");
    let rejected = sandbox.run_env(
        &[
            "repo",
            "register",
            "--path",
            text(&repository),
            "--idempotency-key",
            "blank",
            "--actor",
            "agent",
        ],
        &[
            ("OLOR_ACTOR", None),
            ("OLOR_SESSION", Some("   ")),
            ("OLOR_HARNESS", Some("harness")),
        ],
    );
    assert_eq!(rejected.exit, 2, "{}", rejected.stdout);
    assert_eq!(rejected.json()["error"]["code"], json!("usage"));
    assert!(
        rejected.json()["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--session")
    );
    assert!(!sandbox.sqlite_state_dir().exists());

    let read = sandbox.run_env(
        &["status", "--path", text(&repository)],
        &[
            ("OLOR_ACTOR", None),
            ("OLOR_SESSION", None),
            ("OLOR_HARNESS", None),
        ],
    );
    assert_eq!(read.exit, 0, "{}", read.stdout);
}

#[test]
fn v02_commands_and_stage_add_record_telemetry_attribution() {
    let sandbox = Sandbox::new("v02-commands");
    let work = sandbox.run_logged(&[
        "work",
        "create",
        "--title",
        "Telemetry",
        "--actor",
        "owner",
        "--idempotency-key",
        "telemetry-work",
    ]);
    assert_eq!(work.exit, 0, "{}", work.stdout);
    let work_id = work.json()["result"]["work_item"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let task = sandbox.run_logged(&[
        "task",
        "create",
        "--work",
        &work_id,
        "--title",
        "Task",
        "--actor",
        "owner",
        "--idempotency-key",
        "telemetry-task",
        "--simple",
    ]);
    assert_eq!(task.exit, 0, "{}", task.stdout);
    let result = task.json();
    let task_id = result["result"]["task"]["id"].as_str().unwrap().to_owned();
    let stage_id = result["result"]["stages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let listed = sandbox.run_logged(&["task", "list", "--work", &work_id]);
    assert_eq!(listed.exit, 0, "{}", listed.stdout);
    let deferred_task = sandbox.run_logged(&[
        "task",
        "defer",
        &task_id,
        "--reason",
        "later",
        "--snooze-ms",
        "100000",
        "--expected-version",
        "1",
        "--idempotency-key",
        "telemetry-task-defer",
        "--actor",
        "owner",
    ]);
    assert_eq!(deferred_task.exit, 0, "{}", deferred_task.stdout);
    let resumed_task = sandbox.run_logged(&[
        "task",
        "resume",
        &task_id,
        "--expected-version",
        "2",
        "--idempotency-key",
        "telemetry-task-resume",
        "--actor",
        "owner",
    ]);
    assert_eq!(resumed_task.exit, 0, "{}", resumed_task.stdout);
    let deferred_stage = sandbox.run_logged(&[
        "stage",
        "defer",
        &stage_id,
        "--reason",
        "later",
        "--snooze-ms",
        "100000",
        "--expected-stage-version",
        "1",
        "--idempotency-key",
        "telemetry-stage-defer",
        "--actor",
        "owner",
        "--session",
        "session-stage",
        "--harness",
        "harness-stage",
    ]);
    assert_eq!(deferred_stage.exit, 0, "{}", deferred_stage.stdout);
    let resumed_stage = sandbox.run_logged(&[
        "stage",
        "resume",
        &stage_id,
        "--expected-stage-version",
        "2",
        "--idempotency-key",
        "telemetry-stage-resume",
        "--actor",
        "owner",
    ]);
    assert_eq!(resumed_stage.exit, 0, "{}", resumed_stage.stdout);
    let added = sandbox.run_logged(&[
        "stage",
        "add",
        "--task",
        &task_id,
        "--title",
        "Attributed",
        "--required",
        "--expected-task-version",
        "3",
        "--idempotency-key",
        "telemetry-stage-add",
        "--actor",
        "owner",
        "--session",
        "session-add",
        "--harness",
        "harness-add",
    ]);
    assert_eq!(added.exit, 0, "{}", added.stdout);
    let graph = sandbox.run_logged(&[
        "stage",
        "graph",
        "apply",
        "--task",
        &task_id,
        "--expected-task-version",
        "4",
        "--json",
        r#"{"stages":[{"key":"telemetry-graph","title":"Graph stage","required":true}]}"#,
        "--idempotency-key",
        "telemetry-graph-apply",
        "--actor",
        "owner",
        "--session",
        "session-graph",
        "--harness",
        "harness-graph",
    ]);
    assert_eq!(graph.exit, 0, "{}", graph.stdout);

    let events = read_events(&sandbox.events_file());
    let commands: Vec<_> = events
        .iter()
        .filter_map(|event| event["command"].as_str())
        .collect();
    for command in [
        "task.list",
        "task.defer",
        "task.resume",
        "stage.defer",
        "stage.resume",
        "stage.add",
        "stage.graph.apply",
    ] {
        assert!(
            commands.contains(&command),
            "missing {command}: {commands:?}"
        );
    }
    let add = events
        .iter()
        .find(|event| event["command"] == "stage.add")
        .unwrap();
    assert_eq!(add["session"], json!("session-add"));
    assert_eq!(add["harness"], json!("harness-add"));
    let graph_event = events
        .iter()
        .find(|event| event["command"] == "stage.graph.apply")
        .unwrap();
    assert_eq!(graph_event["actor"], json!("owner"));
    assert_eq!(graph_event["session"], json!("session-graph"));
    assert_eq!(graph_event["harness"], json!("harness-graph"));
    for command in [
        "task.defer",
        "task.resume",
        "stage.defer",
        "stage.resume",
        "stage.graph.apply",
    ] {
        assert_eq!(
            commands.iter().filter(|name| **name == command).count(),
            1,
            "one event for {command}: {events:?}"
        );
        let event = events
            .iter()
            .find(|event| event["command"] == command)
            .unwrap();
        assert_eq!(event["kind"], json!("command"));
        assert_eq!(event["ok"], json!(true));
        assert_eq!(event["actor"], json!("owner"));
    }
    assert_eq!(graph.json()["command"], json!("stage.graph.apply"));
}

// ---------------------------------------------------------------------------
// Non-command outcomes
// ---------------------------------------------------------------------------

#[test]
fn domain_error_help_version_and_parse_error_are_recorded() {
    let sandbox = Sandbox::new("outcomes");

    let missing = sandbox.run_logged(&["repo", "list"]);
    assert_eq!(missing.exit, 6, "{}", missing.stdout);
    let missing_document = missing.json();
    assert_eq!(missing_document["error"]["code"], json!("storage"));

    let help = sandbox.run_logged(&["--help"]);
    assert_eq!(help.exit, 0);

    let version = sandbox.run_logged(&["--version"]);
    assert_eq!(version.exit, 0);

    let invalid = sandbox.run_logged(&["stage", "claim", "--bogus"]);
    assert_eq!(invalid.exit, 2, "{}", invalid.stdout);
    assert!(
        invalid.stderr.is_empty(),
        "a parse error is still a JSON document: {}",
        invalid.stderr
    );

    let events = read_events(&sandbox.events_file());
    assert_eq!(events.len(), 4, "one event per invocation: {events:?}");

    let domain = &events[0];
    assert_eq!(domain["kind"], json!("command"));
    assert_eq!(domain["command"], json!("repo.list"));
    assert_eq!(domain["ok"], json!(false));
    assert_eq!(domain["exit_code"], json!(6));
    assert_eq!(domain["error_code"], json!("storage"));
    assert_eq!(domain["error_reason"], json!("missing"));

    let help_event = &events[1];
    assert_eq!(help_event["kind"], json!("help"));
    assert_eq!(help_event["command"], Value::Null);
    assert_eq!(help_event["ok"], json!(true));
    assert_eq!(help_event["exit_code"], json!(0));

    let version_event = &events[2];
    assert_eq!(version_event["kind"], json!("version"));
    assert_eq!(version_event["command"], Value::Null);
    assert_eq!(version_event["ok"], json!(true));
    assert_eq!(version_event["exit_code"], json!(0));

    let parse_event = &events[3];
    assert_eq!(parse_event["kind"], json!("parse_error"));
    assert_eq!(parse_event["command"], Value::Null);
    assert_eq!(parse_event["argv_hint"], json!(["stage", "claim"]));
    assert_eq!(parse_event["ok"], json!(false));
    assert_eq!(parse_event["exit_code"], json!(2));
    assert_eq!(parse_event["error_code"], json!("usage"));
}

// ---------------------------------------------------------------------------
// Opt-out
// ---------------------------------------------------------------------------

#[test]
fn disabled_values_write_nothing_and_create_no_directory() {
    for value in ["0", "false", "OFF", "no"] {
        let sandbox = Sandbox::new("disabled");
        let repository = sandbox.git_repo("repository");

        let run = sandbox.run_env(
            &["status", "--path", text(&repository)],
            &[("OLOR_TELEMETRY", Some(value))],
        );
        assert_eq!(run.exit, 0, "OLOR_TELEMETRY={value} must not fail the read");
        assert_eq!(run.json()["ok"], json!(true));

        let directory = sandbox.state_dir().join("olorin-telemetry");
        assert!(
            !directory.exists(),
            "OLOR_TELEMETRY={value} must not create {}",
            directory.display()
        );
        assert!(!sandbox.telemetry_log().exists());
    }
}

#[test]
fn disabled_value_beats_an_explicit_log_path() {
    let sandbox = Sandbox::new("disabled-override");
    let repository = sandbox.git_repo("repository");
    let log = sandbox.events_file();

    let run = sandbox.run_env(
        &["status", "--path", text(&repository)],
        &[
            ("OLOR_TELEMETRY", Some("0")),
            ("OLOR_TELEMETRY_LOG", Some(text(&log))),
        ],
    );
    assert_eq!(run.exit, 0);
    assert!(
        !log.exists(),
        "a disabled switch wins over the explicit path"
    );
}

// ---------------------------------------------------------------------------
// Privacy
// ---------------------------------------------------------------------------

#[test]
fn no_sensitive_argument_value_reaches_the_log() {
    const SECRET_PATH_DIR: &str = "SECRET-PATH-SENTINEL-9de1";
    const SECRET_REGISTER_KEY: &str = "SECRET-REGISTER-KEY-SENTINEL-9de1";
    const SECRET_TITLE: &str = "SECRET-TITLE-SENTINEL-9de1";
    const SECRET_DESCRIPTION: &str = "SECRET-DESCRIPTION-SENTINEL-9de1";
    const SECRET_WORK_KEY: &str = "SECRET-WORK-KEY-SENTINEL-9de1";

    let sandbox = Sandbox::new("privacy");
    let repository = sandbox.git_repo(SECRET_PATH_DIR);

    let registered = sandbox.run_logged(&[
        "repo",
        "register",
        "--idempotency-key",
        SECRET_REGISTER_KEY,
        "--actor",
        "agent-privacy",
        "--path",
        text(&repository),
    ]);
    assert_eq!(registered.exit, 0, "{}", registered.stdout);
    let repository_id = registered.json()["result"]["repository"]["id"]
        .as_str()
        .expect("register returns a repository id")
        .to_owned();

    let created = sandbox.run_logged(&[
        "work",
        "create",
        "--idempotency-key",
        SECRET_WORK_KEY,
        "--actor",
        "agent-privacy",
        "--session",
        "session-privacy",
        "--harness",
        "harness-privacy",
        "--title",
        SECRET_TITLE,
        "--description",
        SECRET_DESCRIPTION,
        "--repository",
        &repository_id,
    ]);
    assert_eq!(created.exit, 0, "{}", created.stdout);

    let log = sandbox.events_file();
    let raw = fs::read_to_string(&log).expect("read telemetry log");
    for secret in [
        SECRET_PATH_DIR,
        SECRET_REGISTER_KEY,
        SECRET_TITLE,
        SECRET_DESCRIPTION,
        SECRET_WORK_KEY,
    ] {
        assert!(
            !raw.contains(secret),
            "sensitive value {secret:?} leaked into the log: {raw}"
        );
    }

    // Only frozen ids and the advisory attribution are recorded.
    for expected in [
        "\"command\":\"repo.register\"",
        "\"command\":\"work.create\"",
        "\"session\":\"session-privacy\"",
        "\"harness\":\"harness-privacy\"",
    ] {
        assert!(raw.contains(expected), "missing {expected:?} in {raw}");
    }

    let events = read_events(&log);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["actor"], json!("agent-privacy"));
    assert_eq!(events[1]["session"], json!("session-privacy"));
    assert_eq!(events[1]["harness"], json!("harness-privacy"));
}

#[test]
fn parse_errors_never_leak_positional_paths_ids_or_unknown_tokens() {
    let sandbox = Sandbox::new("parse-privacy");
    let log = sandbox.events_file();

    let cases: [&[&str]; 5] = [
        &["finding", "add", "SECRET-UNFLAGGED-TITLE"],
        &["status", "/secret/repo/path"],
        &["stage", "show", "stage_019abcdef", "--bogus"],
        &["--db-path", "/secret/db.sqlite3", "status", "--bogus"],
        &["SECRET-UNKNOWN-COMMAND"],
    ];
    for args in cases {
        let run = sandbox.run_env(args, &[("OLOR_TELEMETRY_LOG", Some(text(&log)))]);
        assert_eq!(run.exit, 2, "args {args:?}: {}", run.stdout);
    }

    let raw = fs::read_to_string(&log).expect("read parse-privacy log");
    for secret in [
        "SECRET-UNFLAGGED-TITLE",
        "/secret/repo/path",
        "stage_019abcdef",
        "/secret/db.sqlite3",
        "SECRET-UNKNOWN-COMMAND",
    ] {
        assert!(
            !raw.contains(secret),
            "sensitive parse-error token {secret:?} leaked into log: {raw}"
        );
    }

    let events = read_events(&log);
    assert_eq!(events.len(), 5);
    assert_eq!(events[0]["argv_hint"], json!(["finding", "add"]));
    assert_eq!(events[1]["argv_hint"], json!(["status"]));
    assert_eq!(events[2]["argv_hint"], json!(["stage", "show"]));
    assert_eq!(events[3]["argv_hint"], json!(["status"]));
    assert_eq!(events[4]["argv_hint"], json!(null));
}

// ---------------------------------------------------------------------------
// Best effort
// ---------------------------------------------------------------------------

#[test]
fn unwritable_log_path_never_disturbs_the_command() {
    let sandbox = Sandbox::new("unwritable");
    let repository = sandbox.git_repo("repository");

    // A regular file where the log's parent directory would have to be.
    let blocking_file = sandbox.root.join("blocking-file");
    fs::write(&blocking_file, "not a directory").expect("create blocking file");
    let unusable_log = blocking_file.join("events.jsonl");

    let run = sandbox.run_env(
        &["status", "--path", text(&repository)],
        &[("OLOR_TELEMETRY_LOG", Some(text(&unusable_log)))],
    );

    assert_eq!(run.exit, 0, "telemetry must never change the exit code");
    assert!(
        run.stderr.is_empty(),
        "telemetry must never write to stderr: {}",
        run.stderr
    );
    let document = run.json();
    assert_eq!(document["ok"], json!(true));
    assert_eq!(document["command"], json!("status"));
    assert!(!unusable_log.exists());
}

// ---------------------------------------------------------------------------
// Concurrency
// ---------------------------------------------------------------------------

#[test]
fn concurrent_processes_append_independent_valid_lines() {
    let sandbox = Sandbox::new("concurrent");
    let repository = sandbox.git_repo("repository");
    let log = sandbox.events_file();

    let mut children = Vec::new();
    for _ in 0..6 {
        let child = sandbox
            .command(
                &["status", "--path", text(&repository)],
                &[("OLOR_TELEMETRY_LOG", Some(text(&log)))],
            )
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn a concurrent olor process");
        children.push(child);
    }
    for mut child in children {
        let status = child.wait().expect("wait for a concurrent olor process");
        assert_eq!(status.code(), Some(0), "every concurrent status succeeds");
    }

    let events = read_events(&log);
    assert_eq!(
        events.len(),
        6,
        "one line per process, never interleaved: {events:?}"
    );
    for event in &events {
        assert_eq!(event["schema_version"], json!(1));
        assert_eq!(event["kind"], json!("command"));
        assert_eq!(event["command"], json!("status"));
        assert_eq!(event["ok"], json!(true));
    }
}

// ---------------------------------------------------------------------------
// Gate telemetry & attribution
// ---------------------------------------------------------------------------

#[test]
fn gate_records_telemetry_without_session_or_harness_and_marks_exit_10_ok() {
    let sandbox = Sandbox::new("gate");
    let repository = sandbox.git_repo("repository");
    let log = sandbox.events_file();

    let allow = sandbox.run_env(
        &["gate", "--path", text(&repository)],
        &[
            ("OLOR_ACTOR", None),
            ("OLOR_SESSION", None),
            ("OLOR_HARNESS", None),
            ("OLOR_TELEMETRY_LOG", Some(text(&log))),
        ],
    );
    assert_eq!(allow.exit, 0, "{}", allow.stdout);
    assert!(allow.stderr.is_empty(), "{}", allow.stderr);

    let registered = sandbox.run_logged(&[
        "repo",
        "register",
        "--idempotency-key",
        "gate-register",
        "--actor",
        "owner",
        "--path",
        text(&repository),
    ]);
    assert_eq!(registered.exit, 0, "{}", registered.stdout);
    let repository_id = registered.json()["result"]["repository"]["id"]
        .as_str()
        .expect("repository id")
        .to_owned();

    let work = sandbox.run_logged(&[
        "work",
        "create",
        "--idempotency-key",
        "gate-work",
        "--actor",
        "owner",
        "--title",
        "Gate telemetry",
        "--repository",
        &repository_id,
    ]);
    assert_eq!(work.exit, 0, "{}", work.stdout);
    let work_id = work.json()["result"]["work_item"]["id"]
        .as_str()
        .expect("work id")
        .to_owned();

    let task = sandbox.run_logged(&[
        "task",
        "create",
        "--idempotency-key",
        "gate-task",
        "--actor",
        "owner",
        "--work",
        &work_id,
        "--title",
        "Runnable gate task",
        "--simple",
    ]);
    assert_eq!(task.exit, 0, "{}", task.stdout);

    let hold = sandbox.run_env(
        &["gate", "--path", text(&repository), "--actor", "pi-adapter"],
        &[
            ("OLOR_ACTOR", None),
            ("OLOR_SESSION", None),
            ("OLOR_HARNESS", None),
            ("OLOR_TELEMETRY_LOG", Some(text(&log))),
        ],
    );
    assert_eq!(hold.exit, 10, "{}", hold.stdout);
    assert!(hold.stderr.is_empty(), "{}", hold.stderr);
    assert_eq!(hold.json()["ok"], json!(true));

    let events = read_events(&log);
    let allow_event = &events[0];
    assert_eq!(allow_event["kind"], json!("command"));
    assert_eq!(allow_event["command"], json!("gate"));
    assert_eq!(allow_event["ok"], json!(true));
    assert_eq!(allow_event["exit_code"], json!(0));
    assert_eq!(allow_event["error_code"], Value::Null);
    assert_eq!(allow_event["actor"], Value::Null);

    let hold_event = events.last().expect("gate exit-10 event");
    assert_eq!(hold_event["kind"], json!("command"));
    assert_eq!(hold_event["command"], json!("gate"));
    assert_eq!(hold_event["ok"], json!(true));
    assert_eq!(hold_event["exit_code"], json!(10));
    assert_eq!(hold_event["error_code"], Value::Null);
    assert_eq!(hold_event["actor"], json!("pi-adapter"));
    assert_eq!(hold_event["session"], Value::Null);
    assert_eq!(hold_event["harness"], Value::Null);
}

#[test]
fn gate_parse_error_records_argv_hint() {
    let sandbox = Sandbox::new("gate-parse-error");
    let invalid = sandbox.run_logged(&["gate", "--bogus"]);
    assert_eq!(invalid.exit, 2, "{}", invalid.stdout);
    assert!(invalid.stderr.is_empty(), "{}", invalid.stderr);

    let events = read_events(&sandbox.events_file());
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert_eq!(event["kind"], json!("parse_error"));
    assert_eq!(event["command"], Value::Null);
    assert_eq!(event["argv_hint"], json!(["gate"]));
    assert_eq!(event["ok"], json!(false));
    assert_eq!(event["exit_code"], json!(2));
    assert_eq!(event["error_code"], json!("usage"));
}
