//! Discovery lane tests: real Git fixtures, real filesystem permissions.
//!
//! Every repository here is synthetic: created with `git init` inside a private
//! temporary directory, never a worktree of this checkout, never the developer's
//! Git configuration. The `git` helper scrubs repository-local environment
//! variables and points `GIT_CONFIG_GLOBAL`/`GIT_CONFIG_SYSTEM` at `/dev/null`,
//! so host settings cannot change what a fixture means.
//!
//! Cases covered: normal checkout, nested directory, file input, nested
//! repository, bare repository, linked worktree, detached HEAD, unborn HEAD,
//! non-Git directory, path inside a `.git` directory, missing path, unreadable
//! path, broken repository, inherited repository-local Git environment, remote
//! sanitizing/sorting, symlinked checkout, no-filesystem-mutation, and a missing
//! `git` binary.

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

use olorin::discovery::inspect;
use olorin::error::ErrorCode;
use olorin::models::{GitLocation, PhysicalGitContext};
use serde_json::Value;

static FIXTURE_COUNTER: AtomicU32 = AtomicU32::new(0);

struct Scratch {
    root: PathBuf,
}

impl Scratch {
    fn new(label: &str) -> Self {
        let unique = FIXTURE_COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!(
            "olorin-discovery-{label}-{}-{unique}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("create scratch directory");
        Self { root }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    /// A repository with a `main` branch and one commit, at `<root>/<name>`.
    fn repository(&self, name: &str) -> PathBuf {
        let path = self.path(name);
        fs::create_dir_all(&path).expect("create repository directory");
        git(&path, &["init", "--quiet", "--initial-branch=main"]);
        fs::write(path.join("tracked.txt"), "content\n").expect("write tracked file");
        git(&path, &["add", "tracked.txt"]);
        git(
            &path,
            &[
                "-c",
                "user.name=Discovery Test",
                "-c",
                "user.email=discovery@example.invalid",
                "commit",
                "--quiet",
                "-m",
                "initial",
            ],
        );
        canonical(&path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// Restores directory permissions even if an assertion panics first.
#[cfg(unix)]
struct PermissionGuard {
    path: PathBuf,
    mode: u32,
}

#[cfg(unix)]
impl Drop for PermissionGuard {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.path, fs::Permissions::from_mode(self.mode));
    }
}

fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).expect("canonicalize fixture path")
}

fn as_text(path: &Path) -> String {
    canonical(path).to_string_lossy().into_owned()
}

/// Run Git for fixture setup only, isolated from the host configuration.
fn git(directory: &Path, args: &[&str]) -> String {
    let mut command = Command::new("git");
    command.arg("-C").arg(directory);
    command.args(args);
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
    command.env("GIT_CONFIG_GLOBAL", null_device);
    command.env("GIT_CONFIG_SYSTEM", null_device);
    command.env("GIT_TERMINAL_PROMPT", "0");
    command.env("LC_ALL", "C");

    let output = command.output().expect("run git");
    assert!(
        output.status.success(),
        "git {args:?} failed in {}: {}",
        directory.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("git stdout is UTF-8")
}

fn worktree(
    context: &PhysicalGitContext,
) -> (String, String, String, bool, Option<String>, Option<String>) {
    match &context.location {
        GitLocation::Worktree {
            root,
            git_dir,
            git_common_dir,
            linked,
            branch,
            head_commit,
        } => (
            root.clone(),
            git_dir.clone(),
            git_common_dir.clone(),
            *linked,
            branch.clone(),
            head_commit.clone(),
        ),
        other => panic!("expected a worktree location, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Normal, nested and file inputs
// ---------------------------------------------------------------------------

#[test]
fn a_normal_checkout_reports_canonical_absolute_worktree_facts() {
    let scratch = Scratch::new("normal");
    let repository = scratch.repository("checkout");
    let head = git(&repository, &["rev-parse", "HEAD"]).trim().to_owned();

    let context = inspect(&repository).expect("inspect a normal checkout");
    let (root, git_dir, common_dir, linked, branch, head_commit) = worktree(&context);

    assert_eq!(context.input_path, as_text(&repository));
    assert_eq!(root, as_text(&repository));
    assert_eq!(git_dir, as_text(&repository.join(".git")));
    assert_eq!(common_dir, git_dir);
    assert!(!linked);
    assert_eq!(branch.as_deref(), Some("main"));
    assert_eq!(head_commit.as_deref(), Some(head.as_str()));
    assert!(!context.is_bare());
    assert!(!context.is_linked_worktree());
    assert!(context.is_registrable());
    assert_eq!(context.worktree_root(), Some(root.as_str()));
    assert!(context.remotes.is_empty(), "a fresh fixture has no remotes");
}

#[test]
fn nested_directories_and_files_resolve_to_the_same_checkout() {
    let scratch = Scratch::new("nested-inputs");
    let repository = scratch.repository("checkout");
    fs::create_dir_all(repository.join("sub/deep")).expect("create nested directory");
    let nested = repository.join("sub/deep");
    let file = repository.join("tracked.txt");

    let from_root = worktree(&inspect(&repository).expect("inspect root"));
    let from_nested = inspect(&nested).expect("inspect a nested directory");
    let from_file = inspect(&file).expect("inspect a file");

    assert_eq!(from_nested.input_path, as_text(&nested));
    assert_eq!(from_file.input_path, as_text(&file));
    assert_eq!(worktree(&from_nested).0, from_root.0);
    assert_eq!(worktree(&from_file).0, from_root.0);
    assert_eq!(worktree(&from_nested).1, from_root.1);
    assert_eq!(worktree(&from_file).1, from_root.1);
    assert_eq!(
        from_nested.git_common_dir(),
        inspect(&repository).expect("root").git_common_dir()
    );
}

#[test]
fn a_nested_repository_resolves_to_the_innermost_one() {
    let scratch = Scratch::new("nested-repos");
    let outer = scratch.repository("outer");
    let inner = scratch.path("outer/inner");
    fs::create_dir_all(&inner).expect("create inner directory");
    git(&inner, &["init", "--quiet", "--initial-branch=main"]);

    let outer_context = inspect(&outer).expect("inspect the outer repository");
    let inner_context = inspect(&inner).expect("inspect the nested repository");

    assert_eq!(worktree(&outer_context).0, as_text(&outer));
    assert_eq!(worktree(&inner_context).0, as_text(&inner));
    assert_ne!(worktree(&inner_context).1, worktree(&outer_context).1);
    // The nested repository is unborn: no commit yet, but a symbolic HEAD.
    assert_eq!(worktree(&inner_context).4.as_deref(), Some("main"));
    assert_eq!(worktree(&inner_context).5, None);
}

// ---------------------------------------------------------------------------
// Bare repositories and linked worktrees
// ---------------------------------------------------------------------------

#[test]
fn a_bare_repository_has_no_working_tree() {
    let scratch = Scratch::new("bare");
    let source = scratch.repository("source");
    let bare = scratch.path("mirror.git");
    git(
        &scratch.root,
        &[
            "init",
            "--quiet",
            "--bare",
            bare.to_str().expect("utf-8 path"),
        ],
    );
    git(
        &source,
        &[
            "push",
            "--quiet",
            bare.to_str().expect("utf-8 path"),
            "main:main",
        ],
    );
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let head = git(&bare, &["rev-parse", "HEAD"]).trim().to_owned();

    let context = inspect(&bare).expect("inspect a bare repository");
    match &context.location {
        GitLocation::Bare {
            git_dir,
            head_commit,
        } => {
            assert_eq!(git_dir, &as_text(&bare));
            assert_eq!(head_commit.as_deref(), Some(head.as_str()));
        }
        other => panic!("expected a bare location, got {other:?}"),
    }
    assert!(context.is_bare());
    assert!(context.is_registrable());
    assert_eq!(context.worktree_root(), None);
    assert_eq!(context.git_common_dir(), Some(as_text(&bare).as_str()));
    assert!(context.remotes.is_empty());
}

#[test]
fn a_linked_worktree_is_linked_and_shares_the_main_common_dir() {
    let scratch = Scratch::new("linked");
    let main = scratch.repository("main");
    let linked_path = scratch.path("linked");
    git(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "topic",
            linked_path.to_str().expect("utf-8 path"),
        ],
    );

    let context = inspect(&linked_path).expect("inspect a linked worktree");
    let (root, git_dir, common_dir, linked, branch, head_commit) = worktree(&context);

    assert_eq!(root, as_text(&linked_path));
    assert_eq!(common_dir, as_text(&main.join(".git")));
    assert!(git_dir.starts_with(&format!("{}/worktrees/", as_text(&main.join(".git")))));
    assert!(linked);
    assert!(context.is_linked_worktree());
    assert_eq!(branch.as_deref(), Some("topic"));
    assert!(head_commit.is_some());

    // The same repository identity as the main checkout, different worktree.
    let main_context = inspect(&main).expect("inspect the main checkout");
    assert_eq!(context.git_common_dir(), main_context.git_common_dir());
    assert_ne!(context.git_dir(), main_context.git_dir());
    assert_ne!(
        context.worktree_root(),
        main_context.worktree_root(),
        "a linked worktree is a distinct working tree, not the main one"
    );
}

// ---------------------------------------------------------------------------
// HEAD states
// ---------------------------------------------------------------------------

#[test]
fn a_detached_head_has_a_commit_and_no_branch() {
    let scratch = Scratch::new("detached");
    let repository = scratch.repository("checkout");
    git(&repository, &["checkout", "--quiet", "--detach"]);
    let head = git(&repository, &["rev-parse", "HEAD"]).trim().to_owned();

    let (_, _, _, _, branch, head_commit) = worktree(&inspect(&repository).expect("inspect"));
    assert_eq!(branch, None);
    assert_eq!(head_commit.as_deref(), Some(head.as_str()));
}

#[test]
fn an_unborn_branch_has_a_name_and_no_commit() {
    let scratch = Scratch::new("unborn");
    let repository = scratch.path("empty");
    fs::create_dir_all(&repository).expect("create repository directory");
    git(&repository, &["init", "--quiet", "--initial-branch=main"]);

    let (_, _, _, _, branch, head_commit) = worktree(&inspect(&repository).expect("inspect"));
    assert_eq!(branch.as_deref(), Some("main"));
    assert_eq!(head_commit, None);
}

// ---------------------------------------------------------------------------
// Paths that are not a usable checkout
// ---------------------------------------------------------------------------

#[test]
fn a_directory_outside_every_repository_is_not_git_without_an_error() {
    let scratch = Scratch::new("not-git");
    let plain = scratch.path("plain");
    fs::create_dir_all(&plain).expect("create plain directory");

    let context = inspect(&plain).expect("a non-repository is not an error");
    assert!(matches!(context.location, GitLocation::NotGit));
    assert!(context.remotes.is_empty());
    assert_eq!(context.input_path, as_text(&plain));
    assert!(!context.is_registrable());
    assert_eq!(context.git_common_dir(), None);
    assert_eq!(context.worktree_root(), None);
}

#[test]
fn a_path_inside_a_git_directory_is_not_git_and_never_registrable() {
    let scratch = Scratch::new("inside-git-dir");
    let repository = scratch.repository("checkout");

    let context = inspect(&repository.join(".git")).expect("inspect a git directory");
    assert!(
        matches!(context.location, GitLocation::NotGit),
        "the frozen location model cannot describe a git directory; got {:?}",
        context.location
    );
    assert!(!context.is_registrable());
}

#[test]
fn a_missing_path_is_not_found_and_changes_nothing() {
    let scratch = Scratch::new("missing");
    let missing = scratch.path("absent");

    let error = inspect(&missing).expect_err("a missing path is not_found");
    assert_eq!(error.code(), ErrorCode::NotFound);
    assert_eq!(error.exit_code(), 3);
    assert_eq!(
        error.details()["path"],
        Value::String(missing.to_string_lossy().into_owned())
    );
    assert!(!missing.exists(), "inspection must not create the path");
}

#[cfg(unix)]
#[test]
fn an_unreadable_directory_is_a_storage_error_with_the_path_and_reason() {
    let scratch = Scratch::new("unreadable");
    let blocked = scratch.path("blocked");
    fs::create_dir_all(&blocked).expect("create blocked directory");
    let original = fs::metadata(&blocked)
        .expect("metadata")
        .permissions()
        .mode();
    fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).expect("chmod 000");
    let _guard = PermissionGuard {
        path: blocked.clone(),
        mode: original,
    };

    let readable = fs::read_dir(&blocked).is_ok();
    assert!(
        !readable,
        "this test needs a process whose permission bits are enforced (uid != 0); \
         it would pass without proving anything as root"
    );

    let error = inspect(&blocked).expect_err("an unreadable path cannot be inspected");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(error.exit_code(), 6);
    assert_eq!(
        error.details()["reason"],
        Value::String("permission_denied".into())
    );
    assert_eq!(
        error.details()["path"],
        Value::String(blocked.to_string_lossy().into_owned())
    );
}

#[test]
fn a_broken_repository_is_a_storage_error_not_not_git_and_hides_git_stderr() {
    let scratch = Scratch::new("broken");
    let repository = scratch.repository("checkout");
    fs::write(repository.join(".git/HEAD"), "this-is-not-a-ref-or-sha\n").expect("corrupt HEAD");

    let error = inspect(&repository).expect_err("a broken repository must not be reported as ok");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(error.exit_code(), 6);
    assert_eq!(
        error.details()["reason"],
        Value::String("unrecognized_repository".into())
    );

    let rendered = serde_json::to_string(&error).expect("error serializes");
    for leaked in ["fatal", "not a git repository", "this-is-not-a-ref-or-sha"] {
        assert!(
            !rendered.contains(leaked),
            "raw Git stderr leaked into the error: {rendered}"
        );
    }
}

#[test]
fn a_bare_repository_with_an_invalid_head_is_a_storage_error_not_not_git() {
    let scratch = Scratch::new("bare-broken-head");
    let bare = scratch.path("mirror.git");
    git(&scratch.root, &["init", "--quiet", "--bare", "mirror.git"]);
    fs::write(bare.join("HEAD"), "this-is-not-a-ref-or-sha\n").expect("corrupt HEAD");

    let error = inspect(&bare).expect_err("a damaged bare repository must not be reported as ok");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(error.exit_code(), 6);
    assert_eq!(
        error.details()["reason"],
        Value::String("unrecognized_repository".into())
    );
    assert_eq!(
        error.details()["path"],
        Value::String(bare.to_string_lossy().into_owned())
    );
    let rendered = serde_json::to_string(&error).expect("error serializes");
    for leaked in ["fatal", "not a git repository", "this-is-not-a-ref-or-sha"] {
        assert!(
            !rendered.contains(leaked),
            "raw Git stderr leaked into the error: {rendered}"
        );
    }
}

#[test]
fn a_bare_repository_without_its_object_store_is_a_storage_error_not_not_git() {
    let scratch = Scratch::new("bare-broken-objects");
    let bare = scratch.path("mirror.git");
    git(&scratch.root, &["init", "--quiet", "--bare", "mirror.git"]);
    fs::remove_dir_all(bare.join("objects")).expect("remove the object store");

    let error = inspect(&bare).expect_err("a bare repository without objects must not pass");
    assert_eq!(error.code(), ErrorCode::Storage);
    assert_eq!(error.exit_code(), 6);
    assert_eq!(
        error.details()["reason"],
        Value::String("unrecognized_repository".into())
    );
    assert_eq!(
        error.details()["path"],
        Value::String(bare.to_string_lossy().into_owned())
    );
}

#[test]
fn a_directory_that_only_imitates_part_of_a_bare_layout_stays_not_git() {
    let scratch = Scratch::new("bare-imitation");
    let imitation = scratch.path("not-a-repo");
    fs::create_dir_all(imitation.join("objects")).expect("create imitation directory");
    fs::write(imitation.join("HEAD"), "ref: refs/heads/main\n").expect("write HEAD");
    fs::write(imitation.join("config"), "[core]\n").expect("write config");
    // No `refs` directory: three Git-owned entries are required, so a stray
    // `HEAD` beside `objects`/`config` is not enough to claim a broken repo.
    let context = inspect(&imitation).expect("an imitation is not an error");
    assert!(
        matches!(context.location, GitLocation::NotGit),
        "a directory that is not Git-shaped must stay not_git, got {:?}",
        context.location
    );
    assert!(!context.is_registrable());
}

// ---------------------------------------------------------------------------
// Environment isolation and remote hints
// ---------------------------------------------------------------------------

#[test]
fn inherited_repository_environment_cannot_redirect_an_explicit_path() {
    let scratch = Scratch::new("env-isolation");
    let requested = scratch.repository("requested");
    let other = scratch.repository("other");
    let requested_head = git(&requested, &["rev-parse", "HEAD"]).trim().to_owned();

    let mut command = Command::new(env!("CARGO_BIN_EXE_olor"));
    command.args([
        "worktree",
        "inspect",
        "--path",
        requested.to_str().expect("utf-8 path"),
    ]);
    command.env("GIT_DIR", other.join(".git"));
    command.env("GIT_WORK_TREE", &other);
    command.env("GIT_COMMON_DIR", other.join(".git"));
    command.env("GIT_INDEX_FILE", other.join(".git/index"));
    command.env("GIT_OBJECT_DIRECTORY", other.join(".git/objects"));
    command.env(
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        other.join(".git/objects"),
    );
    command.env("GIT_CEILING_DIRECTORIES", &scratch.root);

    let output = command.output().expect("spawn the olor binary");
    assert!(
        output.stderr.is_empty(),
        "stderr must stay empty, got {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(0));
    let document: Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON document");
    let location = &document["result"]["location"];
    assert_eq!(
        location["git_dir"],
        Value::String(as_text(&requested.join(".git"))),
        "the explicit --path decides which repository is inspected"
    );
    assert_eq!(
        location["head_commit"],
        Value::String(requested_head),
        "the explicit --path decides which repository is inspected"
    );
    assert_eq!(location["kind"], Value::String("worktree".into()));
    assert_ne!(
        location["git_common_dir"],
        Value::String(as_text(&other.join(".git")))
    );
}

#[test]
fn remote_urls_are_sorted_sanitized_and_keep_local_paths() {
    let scratch = Scratch::new("remotes");
    let repository = scratch.repository("checkout");
    let local = scratch.path("other repo");

    git(
        &repository,
        &["remote", "add", "zeta", "git@example.com:acme/olorin.git"],
    );
    git(
        &repository,
        &[
            "remote",
            "add",
            "origin",
            "https://user:token@example.com/acme/olorin.git?ref=main#readme",
        ],
    );
    git(
        &repository,
        &[
            "remote",
            "add",
            "alpha",
            local.to_str().expect("utf-8 path"),
        ],
    );

    let context = inspect(&repository).expect("inspect");
    let names: Vec<&str> = context
        .remotes
        .iter()
        .map(|remote| remote.name.as_str())
        .collect();
    assert_eq!(
        names,
        vec!["alpha", "origin", "zeta"],
        "remotes sort by name"
    );
    assert_eq!(
        context.remotes[1].url, "https://example.com/acme/olorin.git",
        "userinfo, query and fragment are stripped"
    );
    assert_eq!(context.remotes[0].url, local.to_string_lossy());
    assert_eq!(context.remotes[2].url, "git@example.com:acme/olorin.git");
    assert_eq!(
        context.remote_urls().collect::<Vec<_>>(),
        vec![
            local.to_string_lossy().as_ref(),
            "https://example.com/acme/olorin.git",
            "git@example.com:acme/olorin.git"
        ]
    );
}

#[cfg(unix)]
#[test]
fn a_symlinked_checkout_has_exactly_one_identity() {
    let scratch = Scratch::new("symlink");
    let repository = scratch.repository("checkout");
    let link = scratch.path("checkout-link");
    std::os::unix::fs::symlink(&repository, &link).expect("create symlink");

    let direct = inspect(&repository).expect("inspect the real path");
    let through_link = inspect(&link).expect("inspect the symlink");

    assert_eq!(through_link.input_path, as_text(&repository));
    assert_eq!(direct, through_link);
}

#[test]
fn inspection_creates_and_modifies_nothing() {
    let scratch = Scratch::new("no-writes");
    let repository = scratch.repository("checkout");
    let bare = scratch.path("mirror.git");
    git(
        &scratch.root,
        &[
            "init",
            "--quiet",
            "--bare",
            bare.to_str().expect("utf-8 path"),
        ],
    );
    let before = snapshot(&scratch.root);

    inspect(&repository).expect("inspect a checkout");
    inspect(&repository.join("tracked.txt")).expect("inspect a file");
    inspect(&repository.join(".git")).expect("inspect a git directory");
    inspect(&bare).expect("inspect a bare repository");

    let after = snapshot(&scratch.root);
    assert_eq!(before, after, "inspection must not create or modify files");
}

/// Relative path, size and modification time of every fixture entry.
fn snapshot(root: &Path) -> Vec<(String, u64, std::time::SystemTime)> {
    let mut entries = Vec::new();
    collect(root, root, &mut entries);
    entries.sort();
    entries
}

fn collect(root: &Path, directory: &Path, entries: &mut Vec<(String, u64, std::time::SystemTime)>) {
    for entry in fs::read_dir(directory).expect("read fixture directory") {
        let entry = entry.expect("fixture entry");
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path).expect("fixture metadata");
        let relative = path
            .strip_prefix(root)
            .expect("fixture path is inside the root")
            .to_string_lossy()
            .into_owned();
        let modified = metadata.modified().expect("modification time");
        entries.push((relative, metadata.len(), modified));
        if metadata.is_dir() {
            collect(root, &path, entries);
        }
    }
}

#[test]
fn a_missing_git_binary_is_a_storage_error_not_a_not_git_answer() {
    let scratch = Scratch::new("no-git");
    let repository = scratch.repository("checkout");
    let empty_path = scratch.path("empty-path");
    fs::create_dir_all(&empty_path).expect("create an empty PATH directory");

    let mut command = Command::new(env!("CARGO_BIN_EXE_olor"));
    command.args([
        "worktree",
        "inspect",
        "--path",
        repository.to_str().expect("utf-8 path"),
    ]);
    command.env("PATH", &empty_path);
    let output = command.output().expect("spawn the olor binary");
    assert!(
        output.stderr.is_empty(),
        "stderr must stay empty, got {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(6));
    let document: Value =
        serde_json::from_slice(&output.stdout).expect("stdout is one JSON document");
    assert_eq!(document["ok"], Value::Bool(false));
    assert_eq!(document["error"]["code"], Value::String("storage".into()));
    assert_eq!(
        document["error"]["details"]["reason"],
        Value::String("git_unavailable".into())
    );
}
