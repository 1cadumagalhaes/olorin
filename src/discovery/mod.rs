//! Git discovery — read-only physical inspection of a path.
//!
//! [`inspect`] answers one question: what does Git say about this path *right
//! now*, without touching Olorin's database and without writing anything in the
//! repository. It never registers, never binds a worktree to a work item, never
//! opens SQLite, and never runs a Git command that mutates state.
//!
//! # What is probed
//!
//! Fixed argv, no shell, always `git -C <directory>` with the requested path:
//! `rev-parse --is-bare-repository`, `--absolute-git-dir`, `--git-common-dir`,
//! `--is-inside-work-tree`, `--show-toplevel`, `symbolic-ref --quiet --short
//! HEAD`, `rev-parse --verify --quiet HEAD` and `config -z --get-regexp
//! '^remote\..*\.url$'`. Every returned path is canonicalized, so a symlinked
//! checkout has exactly one identity.
//!
//! Child processes cannot be redirected by an inherited repository-local
//! environment (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`, `GIT_INDEX_FILE`,
//! `GIT_OBJECT_DIRECTORY`, `GIT_ALTERNATE_OBJECT_DIRECTORIES`,
//! `GIT_CEILING_DIRECTORIES`, `GIT_NAMESPACE`, `GIT_PREFIX`,
//! `GIT_QUARANTINE_PATH`): those variables are removed for every probe, because
//! the explicit `--path` is the only thing that decides what is inspected.
//! `GIT_OPTIONAL_LOCKS=0` keeps read-only probes from refreshing the index,
//! `GIT_TERMINAL_PROMPT=0` forbids prompts, `GIT_NO_LAZY_FETCH=1` forbids lazy
//! object fetching (no network), and `LC_ALL=C` keeps Git's own messages
//! stable.
//!
//! # Outcomes
//!
//! * inside a working tree → [`GitLocation::Worktree`]; a nested repository
//!   resolves to the innermost one because Git resolves it that way;
//! * a bare repository → [`GitLocation::Bare`] (no working tree);
//! * a path Git knows nothing about → [`GitLocation::NotGit`], not an error;
//! * an unreadable path → `storage` (with `details.path` and `details.reason`);
//! * a path that contains a `.git` marker, or that sits in a bare repository
//!   layout, but that Git refuses to use (broken repository, dangling worktree
//!   pointer, damaged bare repository with an invalid `HEAD` or a missing object
//!   store) → `storage`, never `NotGit`: losing the difference between "nothing
//!   here" and "something broken here" would make `status` lie.
//!
//! Git's own stderr is never copied into an error message or into `details`: it
//! can quote untrusted configuration values. Only a small classification code is
//! exposed.
//!
//! # Remote URLs
//!
//! Remotes are hints, never identity. They are sorted by name, deduplicated by
//! name preserving the first configured URL, and sanitized before they leave
//! this module: the userinfo of a scheme URL (`https://user:token@host/…`) and
//! any `?query`/`#fragment` are removed, because they routinely carry
//! credentials. Path components of a URL are *kept* and can still be sensitive:
//! a `file:///srv/secret-project` remote stays visible. Local paths (including
//! paths with spaces) and scp-style URLs pass through unchanged.
//!
//! # Known limits
//!
//! * A path that points *inside* a Git directory (for example `<repo>/.git`)
//!   belongs to no working tree. The frozen location model of this milestone has
//!   only worktree, bare and not-Git, so such a path is reported as
//!   [`GitLocation::NotGit`] and cannot be registered. It is never silently
//!   treated as a checkout of its repository.
//! * A symbolic `HEAD` whose ref does not exist yet is reported as an unborn
//!   branch (`branch = Some(…)`, `head_commit = None`). Git exposes no other
//!   distinction for that case.
//! * Git subprocesses have no timeout: a pathological Git installation can block
//!   the caller. Nothing in this module waits on the network.
//! * Discovery reads the Git data of the requested path only. It never scans
//!   other repositories and never inspects this project's own worktrees.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::json;

use crate::error::{ErrorCode, OlorError};
use crate::models::{
    GitLocation, PhysicalGitContext, RemoteRef, path_to_text, sanitize_remote_url,
};

/// Environment variables that could redirect Git away from the requested path.
const REPOSITORY_ENV_OVERRIDES: [&str; 10] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CEILING_DIRECTORIES",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
    "GIT_QUARANTINE_PATH",
];

const PREFIX_REMOTE_URL: &str = "remote.";
const SUFFIX_REMOTE_URL: &str = ".url";

/// Inspect the physical Git context of `path`. Pure read: no database, no writes.
pub fn inspect(path: &Path) -> Result<PhysicalGitContext, OlorError> {
    let input = canonical_input(path)?;
    let base = probe_directory(&input);
    let input_text = path_to_text(&input)?;

    let bare_probe = run_git(&base, &["rev-parse", "--is-bare-repository"])?;
    if !bare_probe.succeeded() {
        return classify_unresolved(&input, &base, &bare_probe);
    }
    let bare = parse_boolean(&bare_probe.text()?, &input, "is-bare-repository")?;

    let git_dir = canonical_git_path(&base, &["rev-parse", "--absolute-git-dir"])?;
    let git_common_dir = canonical_git_path(&base, &["rev-parse", "--git-common-dir"])?;

    if bare {
        if git_dir != git_common_dir {
            return Err(OlorError::storage(
                "Git reported different git and common directories for a bare repository",
            )
            .with_detail("path", json!(input_text))
            .with_detail("reason", json!("inconsistent_git_dirs")));
        }
        let head = head_state(&base)?;
        return Ok(PhysicalGitContext {
            input_path: input_text,
            location: GitLocation::Bare {
                git_dir: path_to_text(&git_dir)?,
                head_commit: head.head_commit,
            },
            remotes: remotes(&base)?,
        });
    }

    let inside = run_git(&base, &["rev-parse", "--is-inside-work-tree"])?;
    if !inside.succeeded() {
        return Err(failed_probe(&input, &inside, "git_failed"));
    }
    if !parse_boolean(&inside.text()?, &input, "is-inside-work-tree")? {
        // Inside a Git directory, not inside a work tree: documented limitation.
        return Ok(not_git(input_text));
    }

    let root = canonical_git_path(&base, &["rev-parse", "--show-toplevel"])?;
    let head = head_state(&base)?;

    Ok(PhysicalGitContext {
        input_path: input_text,
        location: GitLocation::Worktree {
            root: path_to_text(&root)?,
            linked: git_dir != git_common_dir,
            git_dir: path_to_text(&git_dir)?,
            git_common_dir: path_to_text(&git_common_dir)?,
            branch: head.branch,
            head_commit: head.head_commit,
        },
        remotes: remotes(&base)?,
    })
}

fn not_git(input_path: String) -> PhysicalGitContext {
    PhysicalGitContext {
        input_path,
        location: GitLocation::NotGit,
        remotes: Vec::new(),
    }
}

/// Canonicalize the inspected path. A missing path is `not_found`; any other
/// filesystem failure is `storage` with the offending path and a reason.
fn canonical_input(path: &Path) -> Result<PathBuf, OlorError> {
    match fs::canonicalize(path) {
        Ok(canonical) => Ok(canonical),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(OlorError::new(
            ErrorCode::NotFound,
            format!("path does not exist: {}", path.display()),
        )
        .with_detail("path", json!(path.display().to_string()))
        .with_detail("reason", json!("missing"))
        .with_next_action(
            "pass-existing-path",
            "pass a --path that exists on this machine",
        )),
        Err(error) => Err(io_failure(path, &error)),
    }
}

/// The directory Git runs in: the path itself when it is a directory, else its
/// parent. `git -C <file>` is an error, and a file inside a repository is a
/// legitimate input.
fn probe_directory(input: &Path) -> PathBuf {
    if input.is_dir() {
        return input.to_path_buf();
    }
    input
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| input.to_path_buf())
}

/// One finished Git probe. Git's stderr is kept only for classification.
struct GitProbe {
    base: PathBuf,
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl GitProbe {
    fn succeeded(&self) -> bool {
        self.code == Some(0)
    }

    fn exited_with(&self, code: i32) -> bool {
        self.code == Some(code)
    }

    fn text(&self) -> Result<String, OlorError> {
        decode(&self.stdout, &self.base, "stdout")
    }

    fn line(&self) -> Result<String, OlorError> {
        Ok(self.text()?.trim().to_owned())
    }
}

/// Run `git -C <base> <args…>` with a scrubbed, read-only environment.
fn run_git(base: &Path, args: &[&str]) -> Result<GitProbe, OlorError> {
    let mut command = Command::new("git");
    command.arg("-C").arg(base);
    command.args(args);
    for variable in REPOSITORY_ENV_OVERRIDES {
        command.env_remove(variable);
    }
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let output = command.output().map_err(|error| {
        let reason = if error.kind() == std::io::ErrorKind::NotFound {
            "git_unavailable"
        } else {
            "git_spawn_failed"
        };
        OlorError::storage(format!(
            "could not run Git to inspect {}: {reason}",
            base.display()
        ))
        .with_detail("path", json!(base.display().to_string()))
        .with_detail("reason", json!(reason))
        .with_next_action("install-git", "make sure `git` is on PATH and executable")
    })?;

    Ok(GitProbe {
        base: base.to_path_buf(),
        code: output.status.code(),
        stdout: output.stdout,
        stderr: output.stderr,
    })
}

fn decode(bytes: &[u8], base: &Path, stream: &str) -> Result<String, OlorError> {
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        OlorError::storage(format!("Git wrote non-UTF-8 data on {stream}"))
            .with_detail("path", json!(base.display().to_string()))
            .with_detail("reason", json!("non_utf8_git_output"))
    })
}

/// Git could not resolve the path to a repository. This is either an honest
/// "no repository here" or a broken repository that Git refuses to use; the two
/// are told apart from the filesystem, never from Git's message text.
fn classify_unresolved(
    input: &Path,
    base: &Path,
    probe: &GitProbe,
) -> Result<PhysicalGitContext, OlorError> {
    let stderr = String::from_utf8_lossy(&probe.stderr).to_lowercase();
    let no_repository = stderr.contains("not a git repository");
    let marker = has_git_marker(base);

    // An ordinary "no repository here" answer: Git says so, and the filesystem
    // agrees there is nothing that even looks like one.
    if no_repository && !marker && probe.code == Some(128) {
        return Ok(not_git(path_to_text(input)?));
    }

    let reason = if stderr.contains("permission denied") {
        "permission_denied"
    } else if no_repository {
        "unrecognized_repository"
    } else if probe.code.is_none() {
        "git_terminated"
    } else {
        "git_failed"
    };
    Err(failed_probe(input, probe, reason))
}

/// A `.git` entry (directory or gitdir file) at `base` or above it means the
/// filesystem claims this is a repository even though Git refused it. So does a
/// bare layout: a bare repository has no `.git` entry, so without checking its
/// Git-owned entries a damaged one would be mistaken for an ordinary directory.
fn has_git_marker(base: &Path) -> bool {
    let mut current = Some(base);
    while let Some(directory) = current {
        if fs::symlink_metadata(directory.join(".git")).is_ok()
            || looks_like_bare_repository(directory)
        {
            return true;
        }
        current = directory.parent();
    }
    false
}

/// Conservative recognition of a bare repository by its Git-owned layout, never
/// by its name or extension. Requiring a `HEAD` file plus a `refs` directory and
/// either an `objects` directory or a `config` file keeps an ordinary directory
/// that happens to contain a file called `HEAD` from being reported as a broken
/// repository, while still recognising one whose `HEAD` is invalid or whose
/// object store is missing.
fn looks_like_bare_repository(directory: &Path) -> bool {
    let is_file = |name: &str| {
        fs::symlink_metadata(directory.join(name))
            .map(|metadata| metadata.file_type().is_file())
            .unwrap_or(false)
    };
    let is_directory = |name: &str| {
        fs::symlink_metadata(directory.join(name))
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false)
    };
    is_file("HEAD") && is_directory("refs") && (is_directory("objects") || is_file("config"))
}

/// A probe that must succeed: its failure is an IO/consistency problem, never
/// an ordinary "not a repository" answer.
fn failed_probe(input: &Path, probe: &GitProbe, reason: &str) -> OlorError {
    let detail = if probe.code.is_none() {
        "the Git process was terminated by a signal"
    } else {
        "Git could not inspect the requested path"
    };
    OlorError::storage(format!("{detail}: reason `{reason}`"))
        .with_detail("path", json!(input.display().to_string()))
        .with_detail("reason", json!(reason))
}

fn io_failure(path: &Path, error: &std::io::Error) -> OlorError {
    let reason = match error.kind() {
        std::io::ErrorKind::NotFound => "missing",
        std::io::ErrorKind::PermissionDenied => "permission_denied",
        _ => "io",
    };
    OlorError::storage(format!(
        "could not inspect {}: reason `{reason}`",
        path.display()
    ))
    .with_detail("path", json!(path.display().to_string()))
    .with_detail("reason", json!(reason))
}

fn parse_boolean(text: &str, path: &Path, probe: &str) -> Result<bool, OlorError> {
    match text.trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(
            OlorError::storage(format!("Git returned an unexpected `{probe}` value"))
                .with_detail("path", json!(path.display().to_string()))
                .with_detail("reason", json!("unexpected_git_output"))
                .with_detail("probe", json!(probe))
                .with_detail("value", json!(other)),
        ),
    }
}

/// Resolve a path reported by Git to a canonical absolute path. Git may report
/// a path relative to the directory it ran in (for example `--git-common-dir`
/// answers `../.git` from a subdirectory).
fn canonical_git_path(base: &Path, args: &[&str]) -> Result<PathBuf, OlorError> {
    let probe = run_git(base, args)?;
    if !probe.succeeded() {
        return Err(failed_probe(base, &probe, "git_failed"));
    }
    let reported = probe.line()?;
    if reported.is_empty() {
        return Err(OlorError::storage("Git returned an empty path")
            .with_detail("path", json!(base.display().to_string()))
            .with_detail("reason", json!("empty_git_path")));
    }
    let candidate = Path::new(&reported);
    let absolute = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base.join(candidate)
    };
    fs::canonicalize(&absolute).map_err(|error| io_failure(&absolute, &error))
}

/// HEAD facts: a branch name when `HEAD` is symbolic, and the commit when the
/// branch (or detached HEAD) actually resolves.
struct HeadState {
    branch: Option<String>,
    head_commit: Option<String>,
}

fn head_state(base: &Path) -> Result<HeadState, OlorError> {
    let symbolic = run_git(base, &["symbolic-ref", "--quiet", "--short", "HEAD"])?;
    let branch = if symbolic.succeeded() {
        Some(symbolic.line()?)
    } else if symbolic.exited_with(1) {
        // Detached HEAD: `--quiet` turns the "not a symbolic ref" failure into
        // exit status 1.
        None
    } else {
        return Err(failed_probe(base, &symbolic, "git_failed"));
    };

    let head = run_git(base, &["rev-parse", "--verify", "--quiet", "HEAD"])?;
    let head_commit = if head.succeeded() {
        Some(head.line()?)
    } else if head.exited_with(1) {
        if branch.is_some() {
            // An unborn branch: HEAD is symbolic and its ref does not exist yet.
            None
        } else {
            return Err(failed_probe(base, &head, "missing_head"));
        }
    } else {
        return Err(failed_probe(base, &head, "git_failed"));
    };

    Ok(HeadState {
        branch,
        head_commit,
    })
}

/// Configured remote URLs, sanitized, sorted by name, one entry per remote.
fn remotes(base: &Path) -> Result<Vec<RemoteRef>, OlorError> {
    let probe = run_git(
        base,
        &["config", "-z", "--get-regexp", r"^remote\..*\.url$"],
    )?;
    if !probe.succeeded() {
        // No remote is configured at all: a valid, empty answer.
        if probe.exited_with(1) {
            return Ok(Vec::new());
        }
        return Err(failed_probe(base, &probe, "git_failed"));
    }

    let raw = decode(&probe.stdout, base, "stdout")?;
    let mut remotes: Vec<RemoteRef> = Vec::new();
    for entry in raw.split('\0') {
        if entry.is_empty() {
            continue;
        }
        let Some((key, value)) = entry.split_once('\n') else {
            continue;
        };
        let Some(name) = key
            .strip_prefix(PREFIX_REMOTE_URL)
            .and_then(|rest| rest.strip_suffix(SUFFIX_REMOTE_URL))
        else {
            continue;
        };
        if name.is_empty() || value.is_empty() {
            continue;
        }
        // `git config` reports one entry per URL; the first one is the fetch
        // URL, which is what `git remote -v` would list first.
        if remotes.iter().any(|remote| remote.name == name) {
            continue;
        }
        remotes.push(RemoteRef {
            name: name.to_owned(),
            url: sanitize_remote_url(value),
        });
    }
    remotes.sort_by(|left, right| left.name.cmp(&right.name));
    Ok(remotes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_environment_drops_repository_overrides() {
        assert!(REPOSITORY_ENV_OVERRIDES.contains(&"GIT_DIR"));
        assert_eq!(REPOSITORY_ENV_OVERRIDES.len(), 10);
    }
}
