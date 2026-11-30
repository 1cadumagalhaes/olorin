//! CLI/status lane tests — the assembled binary, real JSON, real exit codes.
//!
//! Every case runs the built `olor` binary as a child process, because the
//! contract is about the process surface: exactly one JSON document on stdout,
//! an empty stderr, the frozen exit codes, and reads that create nothing.
//!
//! Fixtures are throwaway directories under the OS temp directory: one
//! sandbox per case, its own `XDG_STATE_HOME`/`HOME`, and Git repositories
//! created with `git init` inside the sandbox only. Nothing here touches the
//! Olorin checkout, the developer's Git configuration or the real state
//! directory, and no fixture is a network clone: remote URLs are synthetic
//! strings added locally, so the candidate-hint case is deterministic.
//!
//! Database fixtures for the schema gate are synthetic SQLite files created
//! with `rusqlite` directly (user_version only, no Olorin tables), which is
//! enough to prove that reads refuse a non-current schema and migrate nothing.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

use olorin::storage::SCHEMA_VERSION;

/// Variables the child process must never inherit from the test session.
const ISOLATED_ENV: [&str; 14] = [
    "XDG_STATE_HOME",
    "HOME",
    "LOCALAPPDATA",
    "APPDATA",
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

static SANDBOX_COUNTER: AtomicU32 = AtomicU32::new(0);

// ---------------------------------------------------------------------------
// Sandbox: private temp root, private state directory, private Git fixtures
// ---------------------------------------------------------------------------

struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(label: &str) -> Self {
        let unique = SANDBOX_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "olorin-cli-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        for directory in ["state", "home", "scratch"] {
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

    fn scratch_dir(&self) -> PathBuf {
        self.root.join("scratch")
    }

    /// Default database path implied by `XDG_STATE_HOME = <sandbox>/state`.
    fn db_path(&self) -> PathBuf {
        self.state_dir().join("olorin").join("olorin.sqlite3")
    }

    /// Create a Git repository inside the sandbox and return its canonical path.
    fn git_repo(&self, name: &str) -> PathBuf {
        let path = self.root.join(name);
        fs::create_dir_all(&path).expect("create repository directory");
        git(&path, &["init", "--quiet"]);
        fs::canonicalize(&path).expect("canonicalize repository path")
    }

    fn run(&self, args: &[&str]) -> Run {
        self.run_env(args, &[])
    }

    fn run_env(&self, args: &[&str], env: &[(&str, Option<&str>)]) -> Run {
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

        let output = command.output().expect("spawn the olor binary");
        assert!(
            output.stderr.is_empty(),
            "stderr must stay empty (contract §8), got: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        Run {
            exit: output
                .status
                .code()
                .expect("olor exits with a status code, never a signal"),
            stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        }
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
        .expect("run git; the CLI/status lane tests require git on PATH");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// `repo register --db-path <sandbox default>` for a prepared repository.
fn register(sandbox: &Sandbox, repository: &Path, key: &str, actor: &str) -> Run {
    sandbox.run(&[
        "repo",
        "register",
        "--idempotency-key",
        key,
        "--actor",
        actor,
        "--path",
        text(repository),
        "--db-path",
        text(&sandbox.db_path()),
    ])
}

/// Synthetic storage fixture: a readable SQLite file carrying only a header version.
fn create_fixture_database(path: &Path, user_version: i64) {
    fs::create_dir_all(path.parent().expect("fixture parent")).expect("create fixture directory");
    let connection = rusqlite::Connection::open(path).expect("create fixture database");
    connection
        .pragma_update(None, "user_version", user_version)
        .expect("set fixture user_version");
}

fn read_user_version(path: &Path) -> i64 {
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open fixture database read-only");
    connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .expect("read user_version")
}

// ---------------------------------------------------------------------------
// `status`
// ---------------------------------------------------------------------------

#[test]
fn status_reports_not_initialized_without_creating_storage() {
    let sandbox = Sandbox::new("status-missing");
    let repository = sandbox.git_repo("repository");
    let db_path = sandbox.db_path();

    let run = sandbox.run(&["status", "--path", text(&repository)]);
    assert_eq!(run.exit, 0, "status on a missing database must succeed");
    let document = run.json();
    assert_eq!(document["schema_version"], json!(1));
    assert_eq!(document["ok"], json!(true));
    assert_eq!(document["command"], json!("status"));

    let result = &document["result"];
    assert_eq!(result["storage"]["state"], json!("not_initialized"));
    assert_eq!(result["storage"]["db_path"], json!(text(&db_path)));
    assert_eq!(result["context"]["state"], json!("unavailable"));
    assert_eq!(
        result["context"]["reason"],
        json!("storage_not_initialized")
    );
    assert_eq!(
        result["workflow"],
        json!({ "implemented": true, "summary": null })
    );
    assert_eq!(result["git"]["location"]["kind"], json!("worktree"));

    assert!(
        !db_path.exists(),
        "status must not create the database file"
    );
    assert!(
        !db_path.parent().expect("database parent").exists(),
        "status must not create the state directory"
    );
}

#[test]
fn status_reports_the_current_schema_with_real_counts() {
    let sandbox = Sandbox::new("status-current");
    let repository = sandbox.git_repo("repository");
    let registered = register(&sandbox, &repository, "register-1", "agent-1");
    assert_eq!(registered.exit, 0, "{}", registered.stdout);

    let run = sandbox.run(&["status", "--path", text(&repository)]);
    assert_eq!(run.exit, 0);
    let document = run.json();
    let result = &document["result"];

    assert_eq!(result["storage"]["state"], json!("current"));
    assert_eq!(result["storage"]["schema_version"], json!(SCHEMA_VERSION));
    assert_eq!(result["storage"]["repositories"], json!(1));
    assert_eq!(result["storage"]["worktrees"], json!(1));
    assert_eq!(
        result["storage"]["db_path"],
        json!(text(&sandbox.db_path()))
    );
    assert_eq!(result["context"]["state"], json!("registered"));
    assert_eq!(
        result["context"]["worktree"]["canonical_path"],
        json!(text(&repository))
    );
    assert_eq!(result["workflow"]["implemented"], json!(true));
    assert_eq!(
        result["workflow"]["summary"],
        json!({
            "repository_id": registered.json()["result"]["repository"]["id"],
            "bound_work_item_id": null,
            "active_tasks": [],
            "active_tasks_total": 0,
            "active_tasks_has_more": false,
            "stage_counts": {
                "eligible": 0,
                "claimed": 0,
                "stale": 0,
                "submitted": 0,
                "blocked_by_dependencies": 0,
                "externally_blocked": 0,
                "externally_blocked_unclassified": 0,
                "deferred": 0,
                "accepted": 0
            },
            "unresolved_findings": 0
        })
    );
}

#[test]
fn status_and_reads_refuse_older_and_newer_schemas_without_migrating() {
    let sandbox = Sandbox::new("schema-gate");
    let repository = sandbox.git_repo("repository");

    for (user_version, expected_code) in [
        (0_i64, "migration_required"),
        (1_i64, "migration_required"),
        (99_i64, "schema_too_new"),
    ] {
        let db_path = sandbox
            .scratch_dir()
            .join(format!("schema-{user_version}.sqlite3"));
        create_fixture_database(&db_path, user_version);

        let status = sandbox.run(&[
            "status",
            "--path",
            text(&repository),
            "--db-path",
            text(&db_path),
        ]);
        assert_eq!(
            status.exit, 6,
            "status must refuse a non-current schema: {}",
            status.stdout
        );
        let document = status.json();
        assert_eq!(document["command"], json!("status"));
        assert_eq!(document["ok"], json!(false));
        assert_eq!(document["error"]["code"], json!(expected_code));
        assert_eq!(
            document["error"]["details"]["found_version"],
            json!(user_version)
        );
        if expected_code == "migration_required" {
            assert_eq!(
                document["error"]["details"]["required_version"],
                json!(SCHEMA_VERSION),
                "an older database must name the version this binary requires"
            );
        } else {
            assert_eq!(
                document["error"]["details"]["supported_version"],
                json!(SCHEMA_VERSION),
                "a newer database must name the version this binary supports"
            );
        }
        assert_eq!(
            document["error"]["details"]["db_path"],
            json!(text(&db_path))
        );

        let list = sandbox.run(&["repo", "list", "--db-path", text(&db_path)]);
        assert_eq!(list.exit, 6);
        assert_eq!(list.json()["error"]["code"], json!(expected_code));

        assert_eq!(
            read_user_version(&db_path),
            user_version,
            "reads must never migrate or rewrite the header"
        );
    }
}

// ---------------------------------------------------------------------------
// `worktree inspect`
// ---------------------------------------------------------------------------

#[test]
fn worktree_inspect_never_opens_or_creates_the_database() {
    let sandbox = Sandbox::new("worktree-inspect");
    let repository = sandbox.git_repo("repository");
    let missing_db = sandbox.scratch_dir().join("nested").join("olorin.sqlite3");

    let run = sandbox.run(&[
        "worktree",
        "inspect",
        "--path",
        text(&repository),
        "--db-path",
        text(&missing_db),
    ]);
    assert_eq!(run.exit, 0);
    let document = run.json();
    assert_eq!(document["command"], json!("worktree.inspect"));
    let result = &document["result"];
    assert_eq!(result["location"]["kind"], json!("worktree"));
    assert_eq!(result["location"]["root"], json!(text(&repository)));
    assert_eq!(result["input_path"], json!(text(&repository)));
    assert!(result["remotes"].is_array());

    assert!(!missing_db.exists());
    assert!(
        !missing_db.parent().expect("database parent").exists(),
        "worktree inspect must not create a state directory"
    );
}

// ---------------------------------------------------------------------------
// `repo register`
// ---------------------------------------------------------------------------

#[test]
fn register_creates_then_replays_with_identical_json() {
    let sandbox = Sandbox::new("register-replay");
    let repository = sandbox.git_repo("repository");
    let db_path = sandbox.db_path();

    let first = register(&sandbox, &repository, "register-1", "agent-1");
    assert_eq!(first.exit, 0, "register failed: {}", first.stdout);
    let first_document = first.json();
    assert_eq!(first_document["ok"], json!(true));
    assert_eq!(first_document["command"], json!("repo.register"));
    assert!(db_path.exists(), "register is the write path");

    let repository_id = first_document["result"]["repository"]["id"]
        .as_str()
        .expect("repository id")
        .to_owned();
    assert!(repository_id.starts_with("repo_"));
    assert_eq!(
        first_document["result"]["repository"]["canonical_git_common_dir"],
        json!(text(&repository.join(".git")))
    );
    assert_eq!(
        first_document["result"]["worktrees"][0]["canonical_path"],
        json!(text(&repository))
    );
    assert_eq!(
        first_document["result"]["worktrees"][0]["linked"],
        json!(false)
    );
    assert!(
        first_document["result"].get("replayed").is_none(),
        "the internal replay marker must not cross the wire"
    );

    let replay = register(&sandbox, &repository, "register-1", "agent-1");
    assert_eq!(replay.exit, 0, "{}", replay.stdout);
    assert_eq!(
        replay.json()["result"],
        first_document["result"],
        "a replay must produce identical wire JSON"
    );

    let conflict = register(&sandbox, &repository, "register-1", "agent-2");
    assert_eq!(conflict.exit, 4);
    let conflict_document = conflict.json();
    assert_eq!(conflict_document["error"]["code"], json!("conflict"));
    assert_eq!(
        conflict_document["error"]["details"]["idempotency_key"],
        json!("register-1")
    );
    assert_eq!(
        conflict_document["error"]["details"]["stored_operation"],
        json!("repo.register")
    );
    assert_eq!(
        conflict_document["error"]["details"]["requested_operation"],
        json!("repo.register")
    );

    let listed = sandbox.run(&["repo", "list", "--db-path", text(&db_path)]);
    assert_eq!(listed.exit, 0);
    let listed_document = listed.json();
    assert_eq!(listed_document["command"], json!("repo.list"));
    assert_eq!(
        listed_document["result"]["repositories"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "a conflicting or replayed request must not add rows"
    );
    assert_eq!(
        listed_document["result"]["repositories"][0]["worktrees"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    let shown = sandbox.run(&["repo", "show", &repository_id, "--db-path", text(&db_path)]);
    assert_eq!(shown.exit, 0);
    assert_eq!(shown.json()["command"], json!("repo.show"));
    assert_eq!(
        shown.json()["result"]["repository"]["id"],
        json!(repository_id)
    );

    let inspected = sandbox.run(&[
        "repo",
        "inspect",
        "--path",
        text(&repository),
        "--db-path",
        text(&db_path),
    ]);
    assert_eq!(inspected.exit, 0);
    let inspected_document = inspected.json();
    assert_eq!(inspected_document["command"], json!("repo.inspect"));
    assert_eq!(
        inspected_document["result"]["context"]["state"],
        json!("registered")
    );
}

#[test]
fn register_replay_survives_branch_and_head_drift() {
    let sandbox = Sandbox::new("register-drift");
    let repository = sandbox.git_repo("repository");

    let first = register(&sandbox, &repository, "register-drift", "agent-1");
    assert_eq!(first.exit, 0, "register failed: {}", first.stdout);
    let original_result = first.json()["result"].clone();
    assert_eq!(
        original_result["worktrees"][0]["head_commit"],
        json!(null),
        "the fixture starts on an unborn branch"
    );

    // Observed Git facts change: a commit moves HEAD, a new branch renames it.
    // Neither is part of the caller's request, so the same key must replay.
    fs::write(repository.join("file.txt"), "content\n").expect("write a file");
    git(&repository, &["add", "file.txt"]);
    git(
        &repository,
        &[
            "-c",
            "user.name=CLI Test",
            "-c",
            "user.email=cli@example.invalid",
            "commit",
            "--quiet",
            "-m",
            "first",
        ],
    );
    git(&repository, &["checkout", "--quiet", "-b", "renamed"]);

    let replay = register(&sandbox, &repository, "register-drift", "agent-1");
    assert_eq!(replay.exit, 0, "replay failed: {}", replay.stdout);
    assert_eq!(
        replay.json()["result"],
        original_result,
        "a replay returns the original snapshot after branch/HEAD drift"
    );

    // A new key sees the new facts, reuses the registered identity, and never
    // rewrites the existing worktree row.
    let fresh = register(&sandbox, &repository, "register-drift-2", "agent-1");
    assert_eq!(
        fresh.exit, 0,
        "second registration failed: {}",
        fresh.stdout
    );
    let fresh_document = fresh.json();
    assert_eq!(
        fresh_document["result"]["repository"]["id"],
        original_result["repository"]["id"]
    );
    assert_eq!(
        fresh_document["result"]["worktrees"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        fresh_document["result"]["worktrees"][0], original_result["worktrees"][0],
        "an existing worktree row keeps its registration-time branch and HEAD"
    );
}

#[test]
fn register_treats_nested_paths_of_one_checkout_as_the_same_target() {
    let sandbox = Sandbox::new("register-nested");
    let repository = sandbox.git_repo("repository");
    fs::create_dir_all(repository.join("sub/deep")).expect("create a nested directory");

    let root_run = register(&sandbox, &repository, "nested-key", "agent-1");
    assert_eq!(root_run.exit, 0, "register failed: {}", root_run.stdout);
    let root_result = root_run.json()["result"].clone();
    assert_eq!(
        root_result["worktrees"][0]["canonical_path"],
        json!(text(&repository)),
        "the registered worktree is the checkout root, not the inspected subdirectory"
    );

    let nested = repository.join("sub/deep");
    let nested_run = register(&sandbox, &nested, "nested-key", "agent-1");
    assert_eq!(
        nested_run.exit, 0,
        "nested replay failed: {}",
        nested_run.stdout
    );
    assert_eq!(
        nested_run.json()["result"],
        root_result,
        "an equivalent nested path replays the same target instead of conflicting"
    );

    let listed = sandbox.run(&["repo", "list", "--db-path", text(&sandbox.db_path())]);
    assert_eq!(listed.exit, 0);
    assert_eq!(
        listed.json()["result"]["repositories"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "one checkout is one repository row and one worktree row"
    );
    assert_eq!(
        listed.json()["result"]["repositories"][0]["worktrees"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
}

#[test]
fn register_rejects_a_non_git_path_without_creating_storage() {
    let sandbox = Sandbox::new("register-not-git");
    let plain = sandbox.scratch_dir().join("plain");
    fs::create_dir_all(&plain).expect("create plain directory");
    let plain = fs::canonicalize(&plain).expect("canonicalize plain directory");
    let db_path = sandbox.db_path();

    let run = sandbox.run(&[
        "repo",
        "register",
        "--idempotency-key",
        "register-1",
        "--actor",
        "agent-1",
        "--path",
        text(&plain),
        "--db-path",
        text(&db_path),
    ]);
    assert_eq!(run.exit, 2, "{}", run.stdout);
    let document = run.json();
    assert_eq!(document["command"], json!("repo.register"));
    assert_eq!(document["error"]["code"], json!("usage"));
    assert_eq!(document["error"]["details"]["path"], json!(text(&plain)));

    assert!(!db_path.exists());
    assert!(
        !db_path.parent().expect("database parent").exists(),
        "an unregistrable path must never create the state directory"
    );
}

// ---------------------------------------------------------------------------
// Default database path resolution
// ---------------------------------------------------------------------------

#[test]
fn register_and_reads_share_the_xdg_default_path() {
    let sandbox = Sandbox::new("xdg-default");
    let repository = sandbox.git_repo("repository");

    let run = sandbox.run(&[
        "repo",
        "register",
        "--idempotency-key",
        "register-1",
        "--actor",
        "agent-1",
        "--path",
        text(&repository),
    ]);
    assert_eq!(run.exit, 0, "{}", run.stdout);
    assert!(
        sandbox.db_path().exists(),
        "the default path is $XDG_STATE_HOME/olorin/olorin.sqlite3"
    );

    let listed = sandbox.run(&["repo", "list"]);
    assert_eq!(listed.exit, 0);
    assert_eq!(
        listed.json()["result"]["repositories"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
}

#[test]
fn default_db_path_falls_back_to_home_and_ignores_invalid_xdg() {
    let sandbox = Sandbox::new("state-fallback");
    let (primary_var, fallback_var, fallback_db) = if cfg!(target_os = "windows") {
        (
            "LOCALAPPDATA",
            "APPDATA",
            sandbox.home_dir().join("olorin").join("olorin.sqlite3"),
        )
    } else if cfg!(target_os = "macos") {
        (
            "XDG_STATE_HOME",
            "HOME",
            sandbox
                .home_dir()
                .join("Library")
                .join("Application Support")
                .join("olorin")
                .join("olorin.sqlite3"),
        )
    } else {
        (
            "XDG_STATE_HOME",
            "HOME",
            sandbox
                .home_dir()
                .join(".local")
                .join("state")
                .join("olorin")
                .join("olorin.sqlite3"),
        )
    };

    for invalid in [Some(""), Some("relative/state")] {
        let run = sandbox.run_env(&["repo", "list"], &[(primary_var, invalid)]);
        assert_eq!(run.exit, 6, "{}", run.stdout);
        let document = run.json();
        assert_eq!(document["error"]["code"], json!("storage"));
        assert_eq!(document["error"]["details"]["reason"], json!("missing"));
        assert_eq!(
            document["error"]["details"]["db_path"],
            json!(text(&fallback_db)),
            "an empty or relative {primary_var} is ignored, not honoured"
        );
    }

    let unset = sandbox.run_env(
        &["repo", "list"],
        &[(primary_var, None), (fallback_var, None)],
    );
    assert_eq!(unset.exit, 2, "{}", unset.stdout);
    let document = unset.json();
    assert_eq!(document["error"]["code"], json!("usage"));
    assert_eq!(
        document["error"]["next_actions"][0]["code"],
        json!("pass-db-path")
    );

    assert!(!fallback_db.exists(), "reads create nothing");
}

// ---------------------------------------------------------------------------
// `repo show`: id validation precedes storage
// ---------------------------------------------------------------------------

#[test]
fn repo_show_separates_invalid_ids_from_unknown_ids() {
    let sandbox = Sandbox::new("repo-show");
    let repository = sandbox.git_repo("repository");
    let registered = register(&sandbox, &repository, "register-1", "agent-1");
    assert_eq!(registered.exit, 0, "{}", registered.stdout);
    let db_path = sandbox.db_path();

    let invalid = sandbox.run(&[
        "repo",
        "show",
        "repo_not-a-uuid",
        "--db-path",
        text(&db_path),
    ]);
    assert_eq!(invalid.exit, 2, "{}", invalid.stdout);
    assert_eq!(invalid.json()["error"]["code"], json!("usage"));

    let unknown_id = format!("repo_{}", uuid::Uuid::now_v7().hyphenated());
    let unknown = sandbox.run(&[
        "repo",
        "show",
        unknown_id.as_str(),
        "--db-path",
        text(&db_path),
    ]);
    assert_eq!(unknown.exit, 3, "{}", unknown.stdout);
    let document = unknown.json();
    assert_eq!(document["error"]["code"], json!("not_found"));
    assert_eq!(document["error"]["details"]["entity"], json!("repository"));
    assert_eq!(document["error"]["details"]["id"], json!(unknown_id));
}

// ---------------------------------------------------------------------------
// Read commands on a missing database
// ---------------------------------------------------------------------------

#[test]
fn read_commands_refuse_a_missing_database_and_create_nothing() {
    let sandbox = Sandbox::new("missing-database");
    let repository = sandbox.git_repo("repository");
    let db_path = sandbox.scratch_dir().join("absent").join("olorin.sqlite3");
    let unknown_id = format!("repo_{}", uuid::Uuid::now_v7().hyphenated());

    let check = |args: &[&str]| {
        let run = sandbox.run(args);
        assert_eq!(run.exit, 6, "{}", run.stdout);
        let document = run.json();
        assert_eq!(document["error"]["code"], json!("storage"));
        assert_eq!(document["error"]["details"]["reason"], json!("missing"));
        assert_eq!(
            document["error"]["details"]["db_path"],
            json!(text(&db_path))
        );
        assert_eq!(
            document["error"]["next_actions"][0]["code"],
            json!("write-path")
        );
    };

    check(&["repo", "list", "--db-path", text(&db_path)]);
    check(&[
        "repo",
        "show",
        unknown_id.as_str(),
        "--db-path",
        text(&db_path),
    ]);
    check(&[
        "repo",
        "inspect",
        "--path",
        text(&repository),
        "--db-path",
        text(&db_path),
    ]);

    assert!(!db_path.exists());
    assert!(
        !db_path.parent().expect("database parent").exists(),
        "no read command may create the state directory"
    );
}

// ---------------------------------------------------------------------------
// Argument parsing
// ---------------------------------------------------------------------------

#[test]
fn parse_failures_report_a_null_command_and_usage() {
    let sandbox = Sandbox::new("parse-failure");

    let unknown_command = sandbox.run(&["frobnicate"]);
    assert_eq!(unknown_command.exit, 2);
    let document = unknown_command.json();
    assert_eq!(document["command"], Value::Null);
    assert_eq!(document["ok"], json!(false));
    assert_eq!(document["error"]["code"], json!("usage"));

    let unknown_flag = sandbox.run(&["status", "--nope"]);
    assert_eq!(unknown_flag.exit, 2);
    assert_eq!(unknown_flag.json()["command"], Value::Null);
}

// ---------------------------------------------------------------------------
// Candidate hints: remote equality is evidence, never identity
// ---------------------------------------------------------------------------

#[test]
fn status_offers_remote_matches_as_candidates_only() {
    let sandbox = Sandbox::new("candidates");
    let origin = "https://example.test/acme/widgets.git";

    let registered_repo = sandbox.git_repo("registered");
    git(&registered_repo, &["remote", "add", "origin", origin]);
    let registered = register(&sandbox, &registered_repo, "register-1", "agent-1");
    assert_eq!(registered.exit, 0, "{}", registered.stdout);
    let registered_id = registered.json()["result"]["repository"]["id"]
        .as_str()
        .expect("repository id")
        .to_owned();

    let other_checkout = sandbox.git_repo("other-checkout");
    git(&other_checkout, &["remote", "add", "origin", origin]);

    let candidate = sandbox.run(&["status", "--path", text(&other_checkout)]);
    assert_eq!(candidate.exit, 0, "{}", candidate.stdout);
    let document = candidate.json();
    let context = &document["result"]["context"];
    assert_eq!(context["state"], json!("needs_selection"));
    let candidates = context["candidates"].as_array().expect("candidate list");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0]["repository"]["id"], json!(registered_id));
    assert_eq!(candidates[0]["matched_remote_urls"], json!([origin]));
    assert_eq!(candidates[0]["worktrees"].as_array().map(Vec::len), Some(1));
    assert_eq!(document["result"]["storage"]["state"], json!("current"));

    // The registered checkout itself still resolves by path identity.
    let own = sandbox.run(&["status", "--path", text(&registered_repo)]);
    assert_eq!(own.exit, 0);
    let own_document = own.json();
    assert_eq!(
        own_document["result"]["context"]["state"],
        json!("registered")
    );
    assert_eq!(
        own_document["result"]["context"]["worktree"]["canonical_path"],
        json!(text(&registered_repo))
    );
}

// ---------------------------------------------------------------------------
// `work create` / `work list` / `work show`
// ---------------------------------------------------------------------------

/// `work create` against an explicit database path.
fn work_create(
    sandbox: &Sandbox,
    key: &str,
    title: &str,
    repositories: &[&str],
    description: Option<&str>,
) -> Run {
    let db_binding = sandbox.db_path();
    let db_path = text(&db_binding);
    let mut args = vec![
        "work",
        "create",
        "--idempotency-key",
        key,
        "--actor",
        "agent-1",
        "--title",
        title,
        "--db-path",
        db_path,
    ];
    for repository in repositories {
        args.push("--repository");
        args.push(repository);
    }
    if let Some(description) = description {
        args.push("--description");
        args.push(description);
    }
    sandbox.run(&args)
}

#[test]
fn work_create_list_and_show_use_the_frozen_envelope() {
    let sandbox = Sandbox::new("work-crud");
    let alpha = sandbox.git_repo("alpha");
    let beta = sandbox.git_repo("beta");
    let alpha_registered = register(&sandbox, &alpha, "register-alpha", "agent-1");
    assert_eq!(alpha_registered.exit, 0, "{}", alpha_registered.stdout);
    let beta_registered = register(&sandbox, &beta, "register-beta", "agent-1");
    assert_eq!(beta_registered.exit, 0, "{}", beta_registered.stdout);
    let alpha_id = alpha_registered.json()["result"]["repository"]["id"]
        .as_str()
        .expect("alpha id")
        .to_owned();
    let beta_id = beta_registered.json()["result"]["repository"]["id"]
        .as_str()
        .expect("beta id")
        .to_owned();

    let created = work_create(
        &sandbox,
        "work-1",
        "Ship the work model",
        &[&beta_id, &alpha_id],
        Some("first vertical slice"),
    );
    assert_eq!(created.exit, 0, "{}", created.stdout);
    let document = created.json();
    assert_eq!(document["schema_version"], json!(1));
    assert_eq!(document["ok"], json!(true));
    assert_eq!(document["command"], json!("work.create"));
    let result = &document["result"];
    assert_eq!(result["work_item"]["title"], json!("Ship the work model"));
    assert_eq!(
        result["work_item"]["description"],
        json!("first vertical slice")
    );
    assert_eq!(result["work_item"]["version"], json!(1));
    let work_item_id = result["work_item"]["id"]
        .as_str()
        .expect("work item id")
        .to_owned();
    assert!(work_item_id.starts_with("work_"));
    assert_eq!(
        result["repositories"].as_array().map(Vec::len),
        Some(2),
        "both explicitly named repositories are associated"
    );
    assert_eq!(
        result["repositories"][0]["canonical_git_common_dir"],
        json!(format!("{}/.git", text(&alpha)))
    );

    // Replay: same key and request, identical document, nothing new.
    let replayed = work_create(
        &sandbox,
        "work-1",
        "Ship the work model",
        &[&alpha_id, &beta_id, &alpha_id],
        Some("first vertical slice"),
    );
    assert_eq!(replayed.exit, 0, "{}", replayed.stdout);
    assert_eq!(replayed.json()["result"], created.json()["result"]);

    let listed = sandbox.run(&["work", "list", "--db-path", text(&sandbox.db_path())]);
    assert_eq!(listed.exit, 0, "{}", listed.stdout);
    let listed_document = listed.json();
    assert_eq!(listed_document["command"], json!("work.list"));
    assert_eq!(
        listed_document["result"]["work_items"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        listed_document["result"]["work_items"][0]["work_item"]["id"],
        json!(work_item_id)
    );

    let filtered = sandbox.run(&[
        "work",
        "list",
        "--repository",
        &beta_id,
        "--db-path",
        text(&sandbox.db_path()),
    ]);
    assert_eq!(filtered.exit, 0, "{}", filtered.stdout);
    assert_eq!(
        filtered.json()["result"]["work_items"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );

    let shown = sandbox.run(&[
        "work",
        "show",
        &work_item_id,
        "--db-path",
        text(&sandbox.db_path()),
    ]);
    assert_eq!(shown.exit, 0, "{}", shown.stdout);
    let shown_document = shown.json();
    assert_eq!(shown_document["command"], json!("work.show"));
    assert_eq!(shown_document["result"]["work_item"], result["work_item"]);
    assert_eq!(
        shown_document["result"]["repositories"],
        result["repositories"]
    );
    assert_eq!(shown_document["result"]["bound_worktree_ids"], json!([]));
    assert_eq!(
        shown_document["result"]["work_item"]["created_at_ms"],
        result["work_item"]["created_at_ms"]
    );

    // `work list` writes nothing, and `status` still reports the real counts it
    // owns instead of inventing workflow numbers.
    let status = sandbox.run(&["status", "--path", text(&alpha)]);
    assert_eq!(status.exit, 0, "{}", status.stdout);
    assert_eq!(
        status.json()["result"]["storage"]["schema_version"],
        json!(SCHEMA_VERSION)
    );
    assert_eq!(
        status.json()["result"]["workflow"],
        json!({
            "implemented": true,
            "summary": {
                "repository_id": alpha_id,
                "bound_work_item_id": null,
                "active_tasks": [],
                "active_tasks_total": 0,
                "active_tasks_has_more": false,
                "stage_counts": {
                    "eligible": 0,
                    "claimed": 0,
                    "stale": 0,
                    "submitted": 0,
                    "blocked_by_dependencies": 0,
                    "externally_blocked": 0,
                    "externally_blocked_unclassified": 0,
                    "deferred": 0,
                    "accepted": 0
                },
                "unresolved_findings": 0
            }
        })
    );
}

#[test]
fn work_commands_report_structured_errors_and_never_create_storage() {
    let sandbox = Sandbox::new("work-errors");
    let db_path = sandbox.db_path();

    // Missing database: a read refuses, creates nothing.
    let missing = sandbox.run(&["work", "list", "--db-path", text(&db_path)]);
    assert_eq!(missing.exit, 6, "{}", missing.stdout);
    assert_eq!(missing.json()["error"]["code"], json!("storage"));
    assert_eq!(
        missing.json()["error"]["details"]["reason"],
        json!("missing")
    );
    assert!(!db_path.exists(), "work list must not create the database");

    // Write path initialises, then an unknown repository id is `not_found`.
    let created = work_create(&sandbox, "work-1", "First", &[], None);
    assert_eq!(created.exit, 0, "{}", created.stdout);
    let work_item_id = created.json()["result"]["work_item"]["id"]
        .as_str()
        .expect("work item id")
        .to_owned();

    let unknown = format!("repo_{}", uuid_like());
    let rejected = work_create(&sandbox, "work-2", "Second", &[&unknown], None);
    assert_eq!(rejected.exit, 3, "{}", rejected.stdout);
    let document = rejected.json();
    assert_eq!(document["command"], json!("work.create"));
    assert_eq!(document["error"]["code"], json!("not_found"));
    assert_eq!(
        document["error"]["details"]["reason"],
        json!("unknown_repository")
    );
    assert_eq!(document["error"]["details"]["id"], json!(unknown));

    // A malformed positional id is `usage`, not `not_found`.
    let bad_id = sandbox.run(&[
        "work",
        "show",
        "not-a-work-item",
        "--db-path",
        text(&db_path),
    ]);
    assert_eq!(bad_id.exit, 2, "{}", bad_id.stdout);
    assert_eq!(bad_id.json()["error"]["code"], json!("usage"));

    let absent = sandbox.run(&[
        "work",
        "show",
        &format!("work_{}", uuid_like()),
        "--db-path",
        text(&db_path),
    ]);
    assert_eq!(absent.exit, 3, "{}", absent.stdout);
    assert_eq!(
        absent.json()["error"]["details"]["entity"],
        json!("work item")
    );

    // Invalid text is `usage` with the offending field.
    let empty_title = work_create(&sandbox, "work-3", " ", &[], None);
    assert_eq!(empty_title.exit, 2, "{}", empty_title.stdout);
    assert_eq!(
        empty_title.json()["error"]["details"]["field"],
        json!("title")
    );

    // A bad `--repository` value is `usage` before storage is touched.
    let bad_repository = work_create(&sandbox, "work-4", "Third", &["repo_nope"], None);
    assert_eq!(bad_repository.exit, 2, "{}", bad_repository.stdout);
    assert_eq!(
        bad_repository.json()["error"]["details"]["id"],
        json!("repo_nope")
    );

    // Exactly one work item exists: every failure above wrote nothing.
    let listed = sandbox.run(&["work", "list", "--db-path", text(&db_path)]);
    assert_eq!(listed.exit, 0, "{}", listed.stdout);
    assert_eq!(
        listed.json()["result"]["work_items"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    assert_eq!(
        listed.json()["result"]["work_items"][0]["work_item"]["id"],
        json!(work_item_id)
    );
}

/// A canonical-looking but unused UUID payload for negative id cases.
fn uuid_like() -> &'static str {
    "01234567-89ab-7cde-8f01-23456789abcd"
}
