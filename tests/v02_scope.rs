use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

static NEXT: AtomicU32 = AtomicU32::new(0);

struct Sandbox(PathBuf);

impl Sandbox {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "olorin-scope-{label}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(path.join("home")).unwrap();
        fs::create_dir_all(path.join("state")).unwrap();
        fs::create_dir_all(path.join("outside")).unwrap();
        Self(path)
    }

    fn db(&self) -> String {
        self.0
            .join("state/olorin/olorin.sqlite3")
            .to_string_lossy()
            .into_owned()
    }

    fn outside(&self) -> PathBuf {
        self.0.join("outside")
    }

    fn run(&self, args: &[&str]) -> (i32, Value) {
        self.run_in(None, args)
    }

    fn run_in(&self, cwd: Option<&Path>, args: &[&str]) -> (i32, Value) {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_olor"));
        cmd.args(args)
            .env_remove("HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("OLOR_ACTOR")
            .env_remove("OLOR_SESSION")
            .env_remove("OLOR_HARNESS")
            .env("HOME", self.0.join("home"))
            .env("XDG_STATE_HOME", self.0.join("state"))
            .env("OLOR_ACTOR", "test-agent")
            .env("OLOR_SESSION", "test-session")
            .env("OLOR_HARNESS", "test-harness")
            .env("OLOR_TELEMETRY", "0");
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let out = cmd.output().unwrap();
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

    fn init_git(&self, name: &str) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(&path).unwrap();
        assert!(
            Command::new("git")
                .args(["init", "-q"])
                .arg(&path)
                .status()
                .unwrap()
                .success()
        );
        path
    }

    fn register_repo(&self, name: &str, remote: Option<&str>) -> (PathBuf, String) {
        let path = self.init_git(name);
        if let Some(url) = remote {
            assert!(
                Command::new("git")
                    .arg("-C")
                    .arg(&path)
                    .args(["remote", "add", "origin", url])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let (code, out) = self.run(&[
            "repo",
            "register",
            "--db-path",
            &self.db(),
            "--path",
            path.to_str().unwrap(),
            "--idempotency-key",
            &format!("register-{name}"),
            "--actor",
            "test",
        ]);
        assert_eq!(code, 0, "{out}");
        let id = out["result"]["repository"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        (path, id)
    }

    fn work(&self, key: &str, repo: &str) -> String {
        let (code, out) = self.run(&[
            "work",
            "create",
            "--db-path",
            &self.db(),
            "--idempotency-key",
            key,
            "--actor",
            "test",
            "--title",
            &format!("Work {key}"),
            "--repository",
            repo,
        ]);
        assert_eq!(code, 0, "{out}");
        out["result"]["work_item"]["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn task(&self, key: &str, work: &str) -> String {
        let (code, out) = self.run(&[
            "task",
            "create",
            "--db-path",
            &self.db(),
            "--idempotency-key",
            key,
            "--actor",
            "test",
            "--work",
            work,
            "--title",
            &format!("Task {key}"),
            "--simple",
        ]);
        assert_eq!(code, 0, "{out}");
        out["result"]["task"]["id"].as_str().unwrap().to_owned()
    }

    fn finding(&self, key: &str, repo: &str) -> String {
        let (code, out) = self.run(&[
            "finding",
            "add",
            "--db-path",
            &self.db(),
            "--idempotency-key",
            key,
            "--actor",
            "test",
            "--repository",
            repo,
            "--title",
            &format!("Finding {key}"),
        ]);
        assert_eq!(code, 0, "{out}");
        out["result"]["finding"]["id"].as_str().unwrap().to_owned()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ids_of(rows: &Value, path: &[&str]) -> Vec<String> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| {
            path.iter()
                .fold(row, |v, key| &v[*key])
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

#[test]
fn list_commands_default_to_registered_repository_and_support_global_and_override() {
    let s = Sandbox::new("default-and-override");
    let (repo_a_path, repo_a) = s.register_repo("repo-a", Some("https://example.invalid/a.git"));
    let (repo_b_path, repo_b) = s.register_repo("repo-b", None);

    let work_a = s.work("w-a", &repo_a);
    let work_b = s.work("w-b", &repo_b);
    let task_a = s.task("t-a", &work_a);
    let task_b = s.task("t-b", &work_b);
    let finding_a = s.finding("f-a", &repo_a);
    let finding_b = s.finding("f-b", &repo_b);

    // Standing inside repo A (both via default `.` cwd and via `--path`)
    // scopes all three list verbs to repo A.
    let db = s.db();
    for cwd in [Some(repo_a_path.as_path()), None] {
        let path_arg = repo_a_path.to_str().unwrap();
        let (task_args, work_args, finding_args): (Vec<&str>, Vec<&str>, Vec<&str>) =
            if cwd.is_some() {
                (
                    vec!["task", "list", "--db-path", &db],
                    vec!["work", "list", "--db-path", &db],
                    vec!["finding", "list", "--db-path", &db],
                )
            } else {
                (
                    vec!["task", "list", "--db-path", &db, "--path", path_arg],
                    vec!["work", "list", "--db-path", &db, "--path", path_arg],
                    vec!["finding", "list", "--db-path", &db, "--path", path_arg],
                )
            };

        let (code, tasks) = s.run_in(cwd, &task_args);
        assert_eq!(code, 0, "{tasks}");
        assert_eq!(tasks["result"]["scope"], json!("repository"));
        assert_eq!(tasks["result"]["repository_id"], json!(repo_a));
        assert_eq!(
            ids_of(&tasks["result"]["tasks"], &["task", "id"]),
            vec![task_a.clone()]
        );

        let (code, works) = s.run_in(cwd, &work_args);
        assert_eq!(code, 0, "{works}");
        assert_eq!(works["result"]["scope"], json!("repository"));
        assert_eq!(works["result"]["repository_id"], json!(repo_a));
        assert_eq!(
            ids_of(&works["result"]["work_items"], &["work_item", "id"]),
            vec![work_a.clone()]
        );

        let (code, findings) = s.run_in(cwd, &finding_args);
        assert_eq!(code, 0, "{findings}");
        assert_eq!(findings["result"]["scope"], json!("repository"));
        assert_eq!(findings["result"]["repository_id"], json!(repo_a));
        assert_eq!(
            ids_of(&findings["result"]["findings"], &["id"]),
            vec![finding_a.clone()]
        );
    }

    // `--all-repositories` from inside repo A forces global scope and returns both.
    let (code, global_tasks) = s.run_in(
        Some(&repo_a_path),
        &["task", "list", "--db-path", &s.db(), "--all-repositories"],
    );
    assert_eq!(code, 0, "{global_tasks}");
    assert_eq!(global_tasks["result"]["scope"], json!("global"));
    assert_eq!(global_tasks["result"]["repository_id"], json!(null));
    assert_eq!(
        ids_of(&global_tasks["result"]["tasks"], &["task", "id"]),
        vec![task_a.clone(), task_b.clone()]
    );

    let (code, global_works) = s.run_in(
        Some(&repo_a_path),
        &["work", "list", "--db-path", &s.db(), "--all-repositories"],
    );
    assert_eq!(code, 0, "{global_works}");
    assert_eq!(global_works["result"]["scope"], json!("global"));
    assert_eq!(global_works["result"]["repository_id"], json!(null));
    assert_eq!(
        ids_of(&global_works["result"]["work_items"], &["work_item", "id"]),
        vec![work_a.clone(), work_b.clone()]
    );

    let (code, global_findings) = s.run_in(
        Some(&repo_a_path),
        &[
            "finding",
            "list",
            "--db-path",
            &s.db(),
            "--all-repositories",
        ],
    );
    assert_eq!(code, 0, "{global_findings}");
    assert_eq!(global_findings["result"]["scope"], json!("global"));
    assert_eq!(global_findings["result"]["repository_id"], json!(null));
    assert_eq!(
        ids_of(&global_findings["result"]["findings"], &["id"]),
        vec![finding_a.clone(), finding_b.clone()]
    );

    // `--repository <B>` from inside repo A overrides context resolution to B.
    let (code, override_tasks) = s.run_in(
        Some(&repo_a_path),
        &[
            "task",
            "list",
            "--db-path",
            &s.db(),
            "--repository",
            &repo_b,
        ],
    );
    assert_eq!(code, 0, "{override_tasks}");
    assert_eq!(override_tasks["result"]["scope"], json!("repository"));
    assert_eq!(override_tasks["result"]["repository_id"], json!(repo_b));
    assert_eq!(
        ids_of(&override_tasks["result"]["tasks"], &["task", "id"]),
        vec![task_b.clone()]
    );

    let (code, override_works) = s.run_in(
        Some(&repo_a_path),
        &[
            "work",
            "list",
            "--db-path",
            &s.db(),
            "--repository",
            &repo_b,
        ],
    );
    assert_eq!(code, 0, "{override_works}");
    assert_eq!(override_works["result"]["scope"], json!("repository"));
    assert_eq!(override_works["result"]["repository_id"], json!(repo_b));
    assert_eq!(
        ids_of(
            &override_works["result"]["work_items"],
            &["work_item", "id"]
        ),
        vec![work_b.clone()]
    );

    let (code, override_findings) = s.run_in(
        Some(&repo_a_path),
        &[
            "finding",
            "list",
            "--db-path",
            &s.db(),
            "--repository",
            &repo_b,
        ],
    );
    assert_eq!(code, 0, "{override_findings}");
    assert_eq!(override_findings["result"]["scope"], json!("repository"));
    assert_eq!(override_findings["result"]["repository_id"], json!(repo_b));
    assert_eq!(
        ids_of(&override_findings["result"]["findings"], &["id"]),
        vec![finding_b.clone()]
    );

    // `--path` to B also matches B, and a subdirectory inside A resolves to A.
    let sub_a = repo_a_path.join("nested");
    fs::create_dir_all(&sub_a).unwrap();
    let (code, sub_tasks) = s.run(&[
        "task",
        "list",
        "--db-path",
        &s.db(),
        "--path",
        sub_a.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{sub_tasks}");
    assert_eq!(sub_tasks["result"]["scope"], json!("repository"));
    assert_eq!(sub_tasks["result"]["repository_id"], json!(repo_a));

    let (code, path_b_tasks) = s.run(&[
        "task",
        "list",
        "--db-path",
        &s.db(),
        "--path",
        repo_b_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{path_b_tasks}");
    assert_eq!(path_b_tasks["result"]["scope"], json!("repository"));
    assert_eq!(path_b_tasks["result"]["repository_id"], json!(repo_b));
    assert_eq!(
        ids_of(&path_b_tasks["result"]["tasks"], &["task", "id"]),
        vec![task_b]
    );
}

#[test]
fn an_explicit_entity_filter_is_not_narrowed_by_the_implicit_scope() {
    let s = Sandbox::new("entity-filter");
    let (repo_a_path, _repo_a) = s.register_repo("repo-a", None);
    let (_repo_b_path, repo_b) = s.register_repo("repo-b", None);
    let work_b = s.work("w-b", &repo_b);
    let task_b = s.task("t-b", &work_b);
    let (code, created) = s.run(&[
        "finding",
        "add",
        "--db-path",
        &s.db(),
        "--idempotency-key",
        "f-b-worked",
        "--actor",
        "test",
        "--repository",
        &repo_b,
        "--title",
        "Finding tied to work B",
        "--work",
        &work_b,
    ]);
    assert_eq!(code, 0, "{created}");
    let finding_b = created["result"]["finding"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = s.db();

    // Standing in repo A and naming a work item of repo B: the caller named one
    // specific entity, so an implicit repository scope must not answer "none".
    let (code, tasks) = s.run_in(
        Some(&repo_a_path),
        &["task", "list", "--db-path", &db, "--work", &work_b],
    );
    assert_eq!(code, 0, "{tasks}");
    assert_eq!(tasks["result"]["scope"], json!("global"), "{tasks}");
    assert_eq!(tasks["result"]["repository_id"], json!(null));
    assert_eq!(
        ids_of(&tasks["result"]["tasks"], &["task", "id"]),
        vec![task_b]
    );

    let (code, findings) = s.run_in(
        Some(&repo_a_path),
        &["finding", "list", "--db-path", &db, "--work", &work_b],
    );
    assert_eq!(code, 0, "{findings}");
    assert_eq!(findings["result"]["scope"], json!("global"), "{findings}");
    assert_eq!(
        ids_of(&findings["result"]["findings"], &["id"]),
        vec![finding_b]
    );

    // An explicit --repository still wins over the entity filter.
    let (code, scoped) = s.run_in(
        Some(&repo_a_path),
        &[
            "task",
            "list",
            "--db-path",
            &db,
            "--repository",
            &repo_b,
            "--work",
            &work_b,
        ],
    );
    assert_eq!(code, 0, "{scoped}");
    assert_eq!(scoped["result"]["scope"], json!("repository"));
    assert_eq!(scoped["result"]["repository_id"], json!(repo_b));
}

#[test]
fn non_git_unregistered_and_ambiguous_paths_fall_back_to_global_scope() {
    let s = Sandbox::new("fallbacks");
    let (_repo_a_path, repo_a) =
        s.register_repo("repo-a", Some("https://example.invalid/shared.git"));
    let (_repo_b_path, repo_b) = s.register_repo("repo-b", None);

    let work_a = s.work("w-a", &repo_a);
    let work_b = s.work("w-b", &repo_b);
    let task_a = s.task("t-a", &work_a);
    let task_b = s.task("t-b", &work_b);
    let finding_a = s.finding("f-a", &repo_a);
    let finding_b = s.finding("f-b", &repo_b);

    // Unregistered Git repo (no remote match -> Unregistered)
    let unregistered = s.init_git("unregistered");
    // Unregistered Git repo with remote matching A (-> NeedsSelection / ambiguous)
    let ambiguous = s.init_git("ambiguous");
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&ambiguous)
            .args([
                "remote",
                "add",
                "origin",
                "https://example.invalid/shared.git"
            ])
            .status()
            .unwrap()
            .success()
    );

    let outside = s.outside();
    for path in [&outside, &unregistered, &ambiguous] {
        let (code, tasks) = s.run_in(Some(path), &["task", "list", "--db-path", &s.db()]);
        assert_eq!(code, 0, "{tasks}");
        assert_eq!(tasks["result"]["scope"], json!("global"));
        assert_eq!(tasks["result"]["repository_id"], json!(null));
        assert_eq!(
            ids_of(&tasks["result"]["tasks"], &["task", "id"]),
            vec![task_a.clone(), task_b.clone()]
        );

        let (code, works) = s.run_in(Some(path), &["work", "list", "--db-path", &s.db()]);
        assert_eq!(code, 0, "{works}");
        assert_eq!(works["result"]["scope"], json!("global"));
        assert_eq!(works["result"]["repository_id"], json!(null));
        assert_eq!(
            ids_of(&works["result"]["work_items"], &["work_item", "id"]),
            vec![work_a.clone(), work_b.clone()]
        );

        let (code, findings) = s.run_in(Some(path), &["finding", "list", "--db-path", &s.db()]);
        assert_eq!(code, 0, "{findings}");
        assert_eq!(findings["result"]["scope"], json!("global"));
        assert_eq!(findings["result"]["repository_id"], json!(null));
        assert_eq!(
            ids_of(&findings["result"]["findings"], &["id"]),
            vec![finding_a.clone(), finding_b.clone()]
        );
    }
}

#[test]
fn linked_worktree_resolves_to_same_repository_scope() {
    let s = Sandbox::new("linked-wt");
    let (repo_a_path, repo_a) = s.register_repo("repo-a", None);
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo_a_path)
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "init"
            ])
            .status()
            .unwrap()
            .success()
    );
    let linked = s.0.join("repo-a-linked");
    assert!(
        Command::new("git")
            .arg("-C")
            .arg(&repo_a_path)
            .args([
                "worktree",
                "add",
                "-q",
                "-b",
                "wt",
                linked.to_str().unwrap()
            ])
            .status()
            .unwrap()
            .success()
    );

    let work_a = s.work("w-a", &repo_a);
    let task_a = s.task("t-a", &work_a);

    // Even before registering the linked worktree itself, its git-common-dir
    // resolves to repo A without mutating storage.
    let (code, out) = s.run(&[
        "task",
        "list",
        "--db-path",
        &s.db(),
        "--path",
        linked.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{out}");
    assert_eq!(out["result"]["scope"], json!("repository"));
    assert_eq!(out["result"]["repository_id"], json!(repo_a));
    assert_eq!(
        ids_of(&out["result"]["tasks"], &["task", "id"]),
        vec![task_a]
    );
}

#[test]
fn all_repositories_with_repository_is_usage_and_never_creates_db() {
    let s = Sandbox::new("flag-conflict");
    let fake_repo = "repo_01a1eca4-6d97-723b-9de1-32280a55933d";
    for sub in ["work", "task", "finding"] {
        let (code, out) = s.run(&[
            sub,
            "list",
            "--db-path",
            &s.db(),
            "--repository",
            fake_repo,
            "--all-repositories",
        ]);
        assert_eq!(code, 2, "{out}");
        assert_eq!(out["error"]["code"], json!("usage"), "{out}");
        let field = out["error"]["details"]["field"].as_str().unwrap();
        assert!(field.contains("repository"), "{field}");
        assert!(field.contains("all_repositories"), "{field}");
    }
    assert!(
        !Path::new(&s.db()).exists(),
        "usage refusal must not create the database"
    );
}

#[test]
fn cursors_are_bound_to_their_resolved_scope() {
    let s = Sandbox::new("cursor-scope");
    let (repo_a_path, repo_a) = s.register_repo("repo-a", None);
    let (repo_b_path, repo_b) = s.register_repo("repo-b", None);

    let work_a1 = s.work("wa1", &repo_a);
    let _work_a2 = s.work("wa2", &repo_a);
    let work_b1 = s.work("wb1", &repo_b);
    let _work_b2 = s.work("wb2", &repo_b);

    let task_a1 = s.task("ta1", &work_a1);
    let task_a2 = s.task("ta2", &work_a1);
    let _task_b1 = s.task("tb1", &work_b1);
    let _task_b2 = s.task("tb2", &work_b1);

    let _find_a1 = s.finding("fa1", &repo_a);
    let _find_a2 = s.finding("fa2", &repo_a);
    let _find_b1 = s.finding("fb1", &repo_b);
    let _find_b2 = s.finding("fb2", &repo_b);

    for (verb, array, id_path) in [
        ("task", "tasks", vec!["task", "id"]),
        ("work", "work_items", vec!["work_item", "id"]),
        ("finding", "findings", vec!["id"]),
    ] {
        // Mint a cursor scoped to repo A via `--path`.
        let (code, page_a) = s.run(&[
            verb,
            "list",
            "--db-path",
            &s.db(),
            "--path",
            repo_a_path.to_str().unwrap(),
            "--limit",
            "1",
        ]);
        assert_eq!(code, 0, "{page_a}");
        let cursor_a = page_a["result"]["next_cursor"].as_str().unwrap();

        // Replaying cursor A under explicit `--repository <A>` works (same scope).
        let (code, page_a2) = s.run(&[
            verb,
            "list",
            "--db-path",
            &s.db(),
            "--repository",
            &repo_a,
            "--limit",
            "1",
            "--cursor",
            cursor_a,
        ]);
        assert_eq!(code, 0, "{page_a2}");
        assert_eq!(page_a2["result"]["scope"], json!("repository"));
        assert_eq!(page_a2["result"]["repository_id"], json!(repo_a));
        if verb == "task" {
            let p1 = ids_of(&page_a["result"][array], &id_path);
            let p2 = ids_of(&page_a2["result"][array], &id_path);
            assert_eq!(p1, vec![task_a1.clone()]);
            assert_eq!(p2, vec![task_a2.clone()]);
        }

        // Replaying cursor A under repo B (`--path <B>` or `--repository <B>`) fails.
        let db = s.db();
        for extra in [
            vec!["--path", repo_b_path.to_str().unwrap()],
            vec!["--repository", &repo_b],
            vec!["--all-repositories"],
            vec!["--path", s.outside().to_str().unwrap()],
        ] {
            let mut args = vec![verb, "list", "--db-path", &db, "--cursor", cursor_a];
            args.extend(extra);
            let (code, rejected) = s.run(&args);
            assert_eq!(code, 2, "{rejected}");
            assert_eq!(rejected["error"]["code"], json!("usage"), "{rejected}");
            assert_eq!(
                rejected["error"]["details"]["field"],
                json!("cursor"),
                "{rejected}"
            );
        }

        // Mint a global cursor and verify it is rejected under repo A.
        let (code, page_global) = s.run(&[
            verb,
            "list",
            "--db-path",
            &s.db(),
            "--all-repositories",
            "--limit",
            "1",
        ]);
        assert_eq!(code, 0, "{page_global}");
        let cursor_global = page_global["result"]["next_cursor"].as_str().unwrap();
        let (code, rejected) = s.run(&[
            verb,
            "list",
            "--db-path",
            &s.db(),
            "--path",
            repo_a_path.to_str().unwrap(),
            "--cursor",
            cursor_global,
        ]);
        assert_eq!(code, 2, "{rejected}");
        assert_eq!(rejected["error"]["code"], json!("usage"), "{rejected}");
        assert_eq!(
            rejected["error"]["details"]["field"],
            json!("cursor"),
            "{rejected}"
        );
    }
}

#[test]
fn list_never_creates_missing_database_and_agrees_with_status() {
    let s = Sandbox::new("readonly-and-status");
    let missing_db = s.0.join("never/olorin.sqlite3");
    for verb in ["work", "task", "finding"] {
        let (code, out) = s.run(&[
            verb,
            "list",
            "--db-path",
            missing_db.to_str().unwrap(),
            "--path",
            s.outside().to_str().unwrap(),
        ]);
        assert_eq!(code, 6, "{out}");
        assert_eq!(out["error"]["code"], json!("storage"), "{out}");
        assert_eq!(out["error"]["details"]["reason"], json!("missing"), "{out}");
    }
    assert!(!missing_db.exists());

    let (repo_a_path, repo_a) = s.register_repo("repo-a", None);
    let (_repo_b_path, repo_b) = s.register_repo("repo-b", None);
    let work_a = s.work("w-a", &repo_a);
    let work_b = s.work("w-b", &repo_b);
    let task_a = s.task("t-a", &work_a);
    let _task_b = s.task("t-b", &work_b);
    let _find_a = s.finding("f-a", &repo_a);
    let _find_b = s.finding("f-b", &repo_b);

    let (code, status_a) = s.run(&[
        "status",
        "--db-path",
        &s.db(),
        "--path",
        repo_a_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{status_a}");
    let (code, tasks_a) = s.run(&[
        "task",
        "list",
        "--db-path",
        &s.db(),
        "--path",
        repo_a_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{tasks_a}");
    let (code, findings_a) = s.run(&[
        "finding",
        "list",
        "--db-path",
        &s.db(),
        "--path",
        repo_a_path.to_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{findings_a}");

    let active_in_status = ids_of(
        &status_a["result"]["workflow"]["summary"]["active_tasks"],
        &["task_id"],
    );
    let tasks_in_list = ids_of(&tasks_a["result"]["tasks"], &["task", "id"]);
    assert_eq!(active_in_status, vec![task_a.clone()]);
    assert_eq!(tasks_in_list, active_in_status);
    assert_eq!(
        status_a["result"]["workflow"]["summary"]["unresolved_findings"],
        json!(findings_a["result"]["findings"].as_array().unwrap().len())
    );
}
