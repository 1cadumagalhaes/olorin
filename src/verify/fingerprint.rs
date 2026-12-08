//! Versioned working-tree fingerprints used by explicit verification CLI paths.
//!
//! This module is intentionally not reachable from `status` or `gate`: callers
//! must opt in through a verification command. Git is invoked with fixed argv
//! and a scrubbed environment; no report or file contents leave this module.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::SystemTime;

use serde::Serialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::error::OlorError;
use crate::ids::{RepositoryId, WorktreeId};
use crate::models::path_to_text;

use super::normalize::RepoRelativePath;

const DOMAIN: &[u8] = b"olorin:working-tree-manifest:v1\0";
const LOCK_SPEC_FILES: &[&str] = &[
    "Cargo.toml",
    "Cargo.lock",
    "package.json",
    "package-lock.json",
    "npm-shrinkwrap.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
    "pyproject.toml",
    "uv.lock",
    "poetry.lock",
    "Pipfile",
    "Pipfile.lock",
    "go.mod",
    "go.sum",
    "go.work",
    "go.work.sum",
    "Makefile",
];
const GIT_CONFIG: &[(&str, &str)] = &[
    ("core.fsmonitor", "false"),
    ("core.untrackedCache", "false"),
    ("core.quotePath", "false"),
    ("core.excludesFile", ""),
];

/// The only input to a working-tree fingerprint.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FingerprintRequest<'a> {
    pub path: &'a Path,
    pub repository_id: RepositoryId,
    pub worktree_id: Option<WorktreeId>,
    pub scope: &'a [String],
    pub scope_declared: bool,
    pub definition_sha256: &'a str,
    pub adapter_version: &'a str,
    pub tool_version: Option<&'a str>,
    pub resolved_executable: Option<&'a Path>,
    pub freshness_mode: &'a str,
    pub artifact_root: Option<&'a Path>,
}

/// Fingerprint and the independent completeness/reuse facts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    pub sha256: String,
    pub input_scope_digest: String,
    pub scope_declared: bool,
    pub scope_complete: bool,
    pub reusable: bool,
    pub worktree_root: PathBuf,
    pub git_common_dir: PathBuf,
}

#[derive(Debug, Clone)]
struct IndexRecord {
    mode: String,
    oid: String,
    stage: u8,
}

#[derive(Debug, Clone)]
struct StatusRecord {
    xy: String,
    submodule: String,
}

impl Default for StatusRecord {
    fn default() -> Self {
        Self {
            xy: "  ".to_owned(),
            submodule: "N...".to_owned(),
        }
    }
}

#[derive(Debug)]
enum Payload {
    File(PathBuf, u64, FsSignature),
    Bytes(Vec<u8>),
    Empty,
}

#[derive(Debug)]
struct Entry {
    path: String,
    kind: u8,
    worktree_mode: String,
    index_mode: String,
    status: String,
    oid: String,
    stage: u8,
    payload: Payload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FsSignature {
    len: u64,
    modified: Option<SystemTime>,
    readonly: bool,
    mode: u64,
}

#[derive(Serialize)]
struct CanonicalScope<'a> {
    patterns: &'a [String],
}

/// Compute the v1 manifest digest. Any ambiguous or partial filesystem/Git
/// observation is represented by `scope_complete=false`; callers must not
/// promote it to a valid or reusable run.
pub(crate) fn compute(request: &FingerprintRequest<'_>) -> Result<Fingerprint, OlorError> {
    let worktree_root = canonical_worktree_root(request.path)?;
    let git_common_dir = canonical_git_common_dir(&worktree_root)?;
    let patterns = normalize_scope(request.scope, request.scope_declared)?;
    let scope_bytes = serde_json::to_vec(&CanonicalScope {
        patterns: &patterns,
    })
    .map_err(|error| OlorError::internal(format!("serialize fingerprint scope: {error}")))?;
    // §2.4: input_scope_digest is the SHA-256 of the canonical JSON *list* of
    // sorted, normalized patterns — not of the manifest's wrapper object — so
    // the config digest, fingerprint digest and snapshot rule agree exactly.
    let input_scope_digest =
        crate::config::sha256_hex(&serde_json::to_vec(&patterns).map_err(|error| {
            OlorError::internal(format!("serialize input scope digest: {error}"))
        })?);
    let artifact_relative = request
        .artifact_root
        .and_then(|root| root.canonicalize().ok())
        .and_then(|root| {
            root.strip_prefix(&worktree_root)
                .ok()
                .map(Path::to_path_buf)
        });

    let index = git_output(&worktree_root, &["ls-files", "--cached", "--stage", "-z"]);
    let status = git_output(
        &worktree_root,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    );
    let mut complete =
        index.as_ref().is_ok_and(successful) && status.as_ref().is_ok_and(successful);
    let mut index_map = BTreeMap::<String, Vec<IndexRecord>>::new();
    if let Ok(output) = index
        && output.status.success()
    {
        parse_index(&output.stdout, &mut index_map, &mut complete);
    }
    let mut status_map = BTreeMap::<String, StatusRecord>::new();
    if let Ok(output) = status
        && output.status.success()
    {
        parse_status(&output.stdout, &mut status_map, &mut complete);
    }

    let mut paths = BTreeSet::new();
    paths.extend(index_map.keys().cloned());
    paths.extend(status_map.keys().cloned());
    let ignore_paths: Vec<String> = paths
        .iter()
        .filter(|path| path.rsplit('/').next() == Some(".gitignore"))
        .cloned()
        .collect();
    let mut entries = Vec::new();
    for path in paths {
        if !in_scope(&path, &patterns, request.scope_declared)
            || excluded_path(&path, artifact_relative.as_deref())
        {
            continue;
        }
        let indexes = index_map.remove(&path).unwrap_or_default();
        let status = status_map.remove(&path).unwrap_or_default();
        let indexes = if indexes.is_empty() {
            vec![IndexRecord {
                mode: String::new(),
                oid: String::new(),
                stage: 0,
            }]
        } else {
            indexes
        };
        for index in indexes {
            if index.stage != 0 || status.submodule != "N..." {
                complete = false;
            }
            entries.push(make_entry(
                &worktree_root,
                &path,
                index,
                &status,
                &mut complete,
            ));
        }
    }

    // Ignore rules affect which untracked paths Git reports. The worktree
    // copies of .gitignore are already ordinary entries; include the shared
    // exclude file separately, and record the fixed lock/spec inventory even
    // when a declared scope does not name those files.
    let mut synthetic = Vec::new();
    let exclude_path = git_common_dir.join("info").join("exclude");
    match read_optional(&exclude_path) {
        Ok(Some(bytes)) => {
            synthetic.push(make_bytes_entry("@olorin/ignore-rules/info-exclude", bytes))
        }
        Ok(None) => synthetic.push(make_bytes_entry(
            "@olorin/ignore-rules/info-exclude",
            b"absent-v1".to_vec(),
        )),
        Err(_) => complete = false,
    }
    for path in ignore_paths {
        match read_optional(&worktree_root.join(&path)) {
            Ok(Some(bytes)) => synthetic.push(make_bytes_entry(
                &format!("@olorin/ignore-rules/{path}"),
                bytes,
            )),
            Ok(None) => synthetic.push(make_bytes_entry(
                &format!("@olorin/ignore-rules/{path}"),
                b"absent-v1".to_vec(),
            )),
            Err(_) => complete = false,
        }
    }
    if request.scope_declared {
        for name in LOCK_SPEC_FILES {
            let path = worktree_root.join(name);
            match read_optional(&path) {
                Ok(Some(bytes)) => synthetic.push(make_bytes_entry(
                    &format!("@olorin/lock-spec/{name}"),
                    bytes,
                )),
                Ok(None) => synthetic.push(make_bytes_entry(
                    &format!("@olorin/lock-spec/{name}"),
                    b"absent-v1".to_vec(),
                )),
                Err(_) => complete = false,
            }
        }
    }
    entries.extend(synthetic);
    entries.sort_by(|a, b| {
        a.path
            .as_bytes()
            .cmp(b.path.as_bytes())
            .then(a.stage.cmp(&b.stage))
    });

    let mut hasher = Sha256::new();
    hasher.update(DOMAIN);
    let common = text_path(&git_common_dir, &mut complete);
    let root = text_path(&worktree_root, &mut complete);
    hash_field(&mut hasher, common.as_bytes());
    hash_field(&mut hasher, root.as_bytes());
    hash_field(
        &mut hasher,
        request
            .worktree_id
            .map_or_else(String::new, |id| id.to_string())
            .as_bytes(),
    );
    hash_field(&mut hasher, request.repository_id.to_string().as_bytes());
    hash_field(&mut hasher, &[u8::from(request.scope_declared)]);
    hash_field(&mut hasher, &scope_bytes);
    hash_field(&mut hasher, input_scope_digest.as_bytes());
    hash_field(&mut hasher, request.definition_sha256.as_bytes());
    hash_field(&mut hasher, request.adapter_version.as_bytes());
    hash_field(
        &mut hasher,
        request.tool_version.unwrap_or_default().as_bytes(),
    );
    let executable = match request.resolved_executable {
        Some(path) => match path.canonicalize() {
            Ok(path) => text_path(&path, &mut complete),
            Err(_) => {
                complete = false;
                String::new()
            }
        },
        None => String::new(),
    };
    hash_field(&mut hasher, executable.as_bytes());
    hash_field(&mut hasher, request.freshness_mode.as_bytes());

    for entry in &entries {
        hash_entry(&mut hasher, entry, &mut complete);
    }
    hash_field(&mut hasher, b"end-v1");
    hash_field(&mut hasher, &(entries.len() as u64).to_be_bytes());
    let sha256 = hex(&hasher.finalize());
    let reusable = request.scope_declared && complete;
    Ok(Fingerprint {
        sha256,
        input_scope_digest,
        scope_declared: request.scope_declared,
        scope_complete: complete,
        reusable,
        worktree_root,
        git_common_dir,
    })
}

fn canonical_worktree_root(path: &Path) -> Result<PathBuf, OlorError> {
    let input = fs::canonicalize(path).map_err(|_| {
        OlorError::storage("verification path could not be canonicalized")
            .with_detail("reason", json!("fingerprint_path_unavailable"))
    })?;
    let output = git_output(&input, &["rev-parse", "--show-toplevel"])
        .map_err(|_| git_failure("resolve the worktree root"))?;
    if !output.status.success() {
        return Err(git_failure("resolve the worktree root"));
    }
    let text = std::str::from_utf8(&output.stdout)
        .map_err(|_| git_failure("decode the worktree root"))?
        .trim();
    fs::canonicalize(text).map_err(|_| git_failure("canonicalize the worktree root"))
}

fn canonical_git_common_dir(root: &Path) -> Result<PathBuf, OlorError> {
    let output = git_output(root, &["rev-parse", "--git-common-dir"])
        .map_err(|_| git_failure("resolve the Git common directory"))?;
    if !output.status.success() {
        return Err(git_failure("resolve the Git common directory"));
    }
    let text = std::str::from_utf8(&output.stdout)
        .map_err(|_| git_failure("decode the Git common directory"))?
        .trim();
    let path = Path::new(text);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    fs::canonicalize(absolute).map_err(|_| git_failure("canonicalize the Git common directory"))
}

fn git_failure(step: &str) -> OlorError {
    OlorError::storage(format!("could not {step} for verification fingerprint"))
        .with_detail("reason", json!("fingerprint_git_failed"))
}

fn git_output(root: &Path, args: &[&str]) -> io::Result<Output> {
    let mut command = Command::new("git");
    command.arg("-C").arg(root);
    for (key, value) in GIT_CONFIG {
        command.arg("-c").arg(format!("{key}={value}"));
    }
    command.args(args);
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    for name in ["SYSTEMROOT", "WINDIR"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
}

fn successful(output: &Output) -> bool {
    output.status.success()
}

fn normalize_scope(scope: &[String], declared: bool) -> Result<Vec<String>, OlorError> {
    if !declared {
        return Ok(Vec::new());
    }
    if scope.is_empty() {
        return Err(OlorError::usage("declared input scope must not be empty")
            .with_detail("field", json!("input_scope"))
            .with_detail("reason", json!("empty_input_scope")));
    }
    let mut normalized = Vec::with_capacity(scope.len());
    for pattern in scope {
        if pattern == "." {
            normalized.push(pattern.clone());
            continue;
        }
        let parsed = RepoRelativePath::parse(pattern).map_err(|error| {
            OlorError::usage(format!("invalid fingerprint scope pattern: {error}"))
                .with_detail("field", json!("input_scope"))
                .with_detail("reason", json!("invalid_scope_path"))
        })?;
        normalized.push(parsed.as_str().to_owned());
    }
    normalized.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
    normalized.dedup();
    Ok(normalized)
}

fn in_scope(path: &str, patterns: &[String], declared: bool) -> bool {
    !declared
        || patterns
            .iter()
            .any(|pattern| pattern == "." || glob_matches(pattern, path))
}

fn glob_matches(pattern: &str, path: &str) -> bool {
    fn matches(
        p: &[char],
        s: &[char],
        i: usize,
        j: usize,
        memo: &mut BTreeMap<(usize, usize), bool>,
    ) -> bool {
        if let Some(result) = memo.get(&(i, j)) {
            return *result;
        }
        let result = if i == p.len() {
            j == s.len()
        } else if p[i] == '*' {
            let double = p.get(i + 1) == Some(&'*');
            let next = i + usize::from(double) + 1;
            matches(p, s, next, j, memo)
                || (j < s.len() && (double || s[j] != '/') && matches(p, s, i, j + 1, memo))
        } else if p[i] == '?' {
            j < s.len() && s[j] != '/' && matches(p, s, i + 1, j + 1, memo)
        } else {
            j < s.len() && p[i] == s[j] && matches(p, s, i + 1, j + 1, memo)
        };
        memo.insert((i, j), result);
        result
    }
    matches(
        &pattern.chars().collect::<Vec<_>>(),
        &path.chars().collect::<Vec<_>>(),
        0,
        0,
        &mut BTreeMap::new(),
    )
}

fn excluded_path(path: &str, artifact_root: Option<&Path>) -> bool {
    path.split('/').any(|part| part == ".git")
        || artifact_root.is_some_and(|root| {
            let relative = root.to_string_lossy().replace('\\', "/");
            path == relative || path.starts_with(&format!("{relative}/"))
        })
}

fn parse_index(bytes: &[u8], index: &mut BTreeMap<String, Vec<IndexRecord>>, complete: &mut bool) {
    for raw in bytes
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
    {
        let Some(tab) = raw.iter().position(|byte| *byte == b'\t') else {
            *complete = false;
            continue;
        };
        let Ok(header) = std::str::from_utf8(&raw[..tab]) else {
            *complete = false;
            continue;
        };
        let Ok(path) = std::str::from_utf8(&raw[tab + 1..]) else {
            *complete = false;
            continue;
        };
        let Ok(path) = RepoRelativePath::parse(path) else {
            *complete = false;
            continue;
        };
        let fields: Vec<_> = header.split(' ').collect();
        if fields.len() != 3 {
            *complete = false;
            continue;
        }
        let Ok(stage) = fields[2].parse::<u8>() else {
            *complete = false;
            continue;
        };
        index
            .entry(path.as_str().to_owned())
            .or_default()
            .push(IndexRecord {
                mode: fields[0].to_owned(),
                oid: fields[1].to_owned(),
                stage,
            });
    }
}

fn parse_status(bytes: &[u8], status: &mut BTreeMap<String, StatusRecord>, complete: &mut bool) {
    let mut records = bytes.split(|byte| *byte == 0).peekable();
    while let Some(raw) = records.next() {
        if raw.is_empty() {
            continue;
        }
        let Ok(record) = std::str::from_utf8(raw) else {
            *complete = false;
            continue;
        };
        if let Some(path) = record.strip_prefix("? ") {
            insert_status(path, "??", "N...", status, complete);
            continue;
        }
        if record.starts_with("! ") {
            continue;
        }
        let kind = record.as_bytes()[0];
        let fields: Vec<_> = record
            .splitn(
                match kind {
                    b'1' => 9,
                    b'2' => 10,
                    b'u' => 11,
                    _ => 0,
                },
                ' ',
            )
            .collect();
        let path_index = match kind {
            b'1' => 8,
            b'2' => 9,
            b'u' => 10,
            _ => usize::MAX,
        };
        if path_index == usize::MAX || fields.len() != path_index + 1 {
            *complete = false;
            continue;
        }
        let xy = fields[1];
        let submodule = fields[2];
        if kind == b'u' {
            *complete = false;
        }
        insert_status(fields[path_index], xy, submodule, status, complete);
        if kind == b'2' {
            if let Some(original) = records.next() {
                if let Ok(original) = std::str::from_utf8(original) {
                    insert_status(original, "D.", "N...", status, complete);
                } else {
                    *complete = false;
                }
            } else {
                *complete = false;
            }
        }
    }
}

fn insert_status(
    raw_path: &str,
    xy: &str,
    submodule: &str,
    status: &mut BTreeMap<String, StatusRecord>,
    complete: &mut bool,
) {
    match RepoRelativePath::parse(raw_path) {
        Ok(path) => {
            let record = StatusRecord {
                xy: xy.to_owned(),
                submodule: submodule.to_owned(),
            };
            if let Some(previous) = status.insert(path.as_str().to_owned(), record.clone())
                && previous.xy != record.xy
            {
                *complete = false;
            }
        }
        Err(_) => *complete = false,
    }
}

fn make_entry(
    root: &Path,
    path: &str,
    index: IndexRecord,
    status: &StatusRecord,
    complete: &mut bool,
) -> Entry {
    let full_path = root.join(path);
    let (kind, worktree_mode, payload) = match fs::symlink_metadata(&full_path) {
        Ok(metadata) if metadata.file_type().is_symlink() => match fs::read_link(&full_path) {
            Ok(target) => {
                let bytes = target.as_os_str().as_encoded_bytes().to_vec();
                (2, "symlink".to_owned(), Payload::Bytes(bytes))
            }
            Err(_) => {
                *complete = false;
                (0, "unreadable".to_owned(), Payload::Empty)
            }
        },
        Ok(metadata) if metadata.is_file() => {
            let signature = fs_signature(&metadata);
            (
                1,
                format!("regular:{:o}", signature.mode),
                Payload::File(full_path, signature.len, signature),
            )
        }
        Ok(_) => {
            *complete = false;
            (0, "unsupported".to_owned(), Payload::Empty)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            (3, "deleted".to_owned(), Payload::Empty)
        }
        Err(_) => {
            *complete = false;
            (0, "unreadable".to_owned(), Payload::Empty)
        }
    };
    Entry {
        path: path.to_owned(),
        kind,
        worktree_mode,
        index_mode: index.mode,
        status: status.xy.clone(),
        oid: index.oid,
        stage: index.stage,
        payload,
    }
}

fn make_bytes_entry(path: &str, bytes: Vec<u8>) -> Entry {
    Entry {
        path: path.to_owned(),
        kind: 1,
        worktree_mode: "synthetic".to_owned(),
        index_mode: String::new(),
        status: "synthetic".to_owned(),
        oid: String::new(),
        stage: 0,
        payload: Payload::Bytes(bytes),
    }
}

fn hash_entry(hasher: &mut Sha256, entry: &Entry, complete: &mut bool) {
    hash_field(hasher, b"entry-v1");
    hash_field(hasher, entry.path.as_bytes());
    hash_field(hasher, &[entry.kind]);
    hash_field(hasher, entry.worktree_mode.as_bytes());
    hash_field(hasher, entry.index_mode.as_bytes());
    hash_field(hasher, entry.status.as_bytes());
    hash_field(hasher, entry.oid.as_bytes());
    hash_field(hasher, &[entry.stage]);
    match &entry.payload {
        Payload::Empty => hash_field(hasher, &0u64.to_be_bytes()),
        Payload::Bytes(bytes) => {
            hash_field(hasher, &(bytes.len() as u64).to_be_bytes());
            hasher.update(bytes);
        }
        Payload::File(path, expected_len, before) => {
            hash_field(hasher, &expected_len.to_be_bytes());
            let mut read = 0u64;
            let mut buffer = [0u8; 64 * 1024];
            match File::open(path) {
                Ok(mut file) => loop {
                    match file.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(count) => {
                            read = read.saturating_add(count as u64);
                            hasher.update(&buffer[..count]);
                        }
                        Err(_) => {
                            *complete = false;
                            break;
                        }
                    }
                },
                Err(_) => *complete = false,
            }
            let after = fs::metadata(path).map(|metadata| fs_signature(&metadata));
            let changed = match after {
                Ok(after) => &after != before,
                Err(_) => true,
            };
            if read != *expected_len || changed {
                *complete = false;
            }
        }
    }
}

fn fs_signature(metadata: &Metadata) -> FsSignature {
    FsSignature {
        len: metadata.len(),
        modified: metadata.modified().ok(),
        readonly: metadata.permissions().readonly(),
        mode: fs_mode(metadata),
    }
}

fn fs_mode(metadata: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        u64::from(metadata.permissions().mode() & 0o7777)
    }
    #[cfg(not(unix))]
    {
        u64::from(metadata.permissions().readonly())
    }
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn text_path(path: &Path, complete: &mut bool) -> String {
    match path_to_text(path) {
        Ok(path) => path,
        Err(_) => {
            *complete = false;
            path.to_string_lossy().into_owned()
        }
    }
}

fn hash_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_be_bytes());
    hasher.update(bytes);
}

fn hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(1);

    fn repo() -> PathBuf {
        let suffix = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "olorin-fingerprint-{}-{suffix}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("test repo directory");
        let output = Command::new("git")
            .arg("-C")
            .arg(&path)
            .args(["init", "--quiet"])
            .output()
            .expect("git init");
        assert!(output.status.success(), "git init succeeds");
        path
    }

    fn request<'a>(path: &'a Path, scope: &'a [String]) -> FingerprintRequest<'a> {
        FingerprintRequest {
            path,
            repository_id: RepositoryId::from_uuid(uuid::Uuid::from_u128(1)),
            worktree_id: Some(WorktreeId::from_uuid(uuid::Uuid::from_u128(2))),
            scope,
            scope_declared: !scope.is_empty(),
            definition_sha256: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            adapter_version: "v1",
            tool_version: Some("tool 1"),
            resolved_executable: None,
            freshness_mode: "point_in_time_import",
            artifact_root: None,
        }
    }

    fn git_add(path: &Path, file: &str) {
        let output = Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["add", "--", file])
            .output()
            .expect("git add");
        assert!(output.status.success(), "git add succeeds");
    }

    #[test]
    fn scope_order_is_canonical_and_declared_scope_is_reusable() {
        let path = repo();
        fs::create_dir_all(path.join("src")).expect("src directory");
        fs::write(path.join("src/lib.rs"), "pub fn f() {}\n").expect("source");
        fs::write(path.join("Cargo.lock"), "version = 4\n").expect("lockfile");
        let first_scope = vec!["src/**".to_owned(), "Cargo.lock".to_owned()];
        let second_scope = vec!["Cargo.lock".to_owned(), "src/**".to_owned()];
        let first = compute(&request(&path, &first_scope)).expect("first fingerprint");
        let second = compute(&request(&path, &second_scope)).expect("second fingerprint");
        assert_eq!(first.sha256, second.sha256);
        assert_eq!(first.input_scope_digest, second.input_scope_digest);
        assert!(first.scope_complete);
        assert!(first.reusable);
        let _ = fs::remove_dir_all(path);
    }

    #[test]
    fn staged_unstaged_and_deleted_states_change_the_manifest() {
        let path = repo();
        fs::create_dir_all(path.join("src")).expect("src directory");
        fs::write(path.join("src/lib.rs"), "first\n").expect("source");
        git_add(&path, "src/lib.rs");
        let broad = request(&path, &[]);
        let staged = compute(&broad).expect("staged fingerprint");
        fs::write(path.join("src/lib.rs"), "second\n").expect("modify source");
        let unstaged = compute(&broad).expect("unstaged fingerprint");
        assert_ne!(staged.sha256, unstaged.sha256);
        fs::remove_file(path.join("src/lib.rs")).expect("delete source");
        let deleted = compute(&broad).expect("deleted fingerprint");
        assert_ne!(unstaged.sha256, deleted.sha256);
        assert!(
            !deleted.reusable,
            "undeclared broad scans are never reusable"
        );
        let _ = fs::remove_dir_all(path);
    }

    #[cfg(unix)]
    #[test]
    fn mode_and_symlink_payload_are_fingerprinted() {
        use std::os::unix::fs::{PermissionsExt, symlink};

        let path = repo();
        fs::write(path.join("script"), "#!/bin/sh\n").expect("script");
        git_add(&path, "script");
        let broad = request(&path, &[]);
        let original = compute(&broad).expect("original");
        fs::set_permissions(path.join("script"), fs::Permissions::from_mode(0o755)).expect("chmod");
        let executable = compute(&broad).expect("executable");
        assert_ne!(original.sha256, executable.sha256);
        symlink("one", path.join("link")).expect("symlink");
        let first_target = compute(&broad).expect("first target");
        fs::remove_file(path.join("link")).expect("remove symlink");
        symlink("two", path.join("link")).expect("second symlink");
        let second_target = compute(&broad).expect("second target");
        assert_ne!(first_target.sha256, second_target.sha256);
        let _ = fs::remove_dir_all(path);
    }

    #[test]
    fn ignore_rules_are_hashed_even_outside_the_declared_scope() {
        let path = repo();
        fs::create_dir_all(path.join("src")).expect("src directory");
        fs::write(path.join("src/lib.rs"), "source\n").expect("source");
        fs::write(path.join(".gitignore"), "first\n").expect("ignore rules");
        let scope = vec!["src/**".to_owned()];
        let first = compute(&request(&path, &scope)).expect("first fingerprint");
        fs::write(path.join(".gitignore"), "second\n").expect("update ignore rules");
        let second = compute(&request(&path, &scope)).expect("second fingerprint");
        assert_ne!(first.sha256, second.sha256);
        let _ = fs::remove_dir_all(path);
    }

    #[test]
    fn narrow_scope_ignores_unrelated_file_changes() {
        let path = repo();
        fs::create_dir_all(path.join("src")).expect("src directory");
        fs::create_dir_all(path.join("docs")).expect("docs directory");
        fs::write(path.join("src/lib.rs"), "source\n").expect("source");
        fs::write(path.join("docs/readme.md"), "first\n").expect("docs");
        let scope = vec!["src/**".to_owned()];
        let first = compute(&request(&path, &scope)).expect("first fingerprint");
        fs::write(path.join("docs/readme.md"), "second\n").expect("change unrelated");
        let second = compute(&request(&path, &scope)).expect("second fingerprint");
        assert_eq!(first.sha256, second.sha256);
        let _ = fs::remove_dir_all(path);
    }
}
