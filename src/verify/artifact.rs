//! Content-addressed report artifacts. Stored rows contain only pointers; the
//! primary report and every sidecar are written outside the Git worktree.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::json;
use sha2::{Digest, Sha256};

use crate::error::{ErrorCode, OlorError};
use crate::models::VerificationArtifactRef;

const MAX_ARTIFACT_BYTES: u64 = 50 * 1024 * 1024;
static NEXT_TEMP: AtomicU64 = AtomicU64::new(1);

struct TempGuard(PathBuf);

impl Drop for TempGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Write bytes as one content-addressed artifact, enforcing the shared report
/// ceiling while streaming and reusing existing objects only after verification.
pub(crate) fn put(
    artifact_root: &Path,
    worktree_root: &Path,
    bytes: &[u8],
) -> Result<VerificationArtifactRef, OlorError> {
    put_reader(artifact_root, worktree_root, bytes, MAX_ARTIFACT_BYTES)
}

/// Stream one artifact to the store. The input is never buffered in full.
pub(crate) fn put_reader(
    artifact_root: &Path,
    worktree_root: &Path,
    reader: impl Read,
    max_bytes: u64,
) -> Result<VerificationArtifactRef, OlorError> {
    let root = resolve_root(artifact_root, worktree_root)?;
    fs::create_dir_all(&root).map_err(|error| artifact_io("create artifact root", &error))?;
    set_dir_mode(&root)?;

    let temp_path = root.join(format!(
        ".tmp-{}-{}",
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));
    let _temp_guard = TempGuard(temp_path.clone());
    let mut temp = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|error| artifact_io("create artifact temporary file", &error))?;
    set_file_mode(&temp_path)?;

    let (digest, byte_count) = stream_to_temp(reader, &mut temp, max_bytes)?;
    temp.sync_all()
        .map_err(|error| artifact_io("sync artifact bytes", &error))?;
    drop(temp);

    let shard = root.join(&digest[..2]);
    fs::create_dir_all(&shard).map_err(|error| artifact_io("create artifact shard", &error))?;
    set_dir_mode(&shard)?;
    let destination = shard.join(&digest);
    if destination.exists() {
        let _ = fs::remove_file(&temp_path);
        let artifact = pointer(&digest, byte_count);
        verify_file(&destination, &artifact)?;
        return Ok(artifact);
    }
    match fs::hard_link(&temp_path, &destination) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let _ = fs::remove_file(&temp_path);
            let artifact = pointer(&digest, byte_count);
            verify_file(&destination, &artifact)?;
            return Ok(artifact);
        }
        Err(error) => {
            let _ = fs::remove_file(&temp_path);
            return Err(artifact_io("atomically publish artifact", &error));
        }
    }
    fs::remove_file(&temp_path)
        .map_err(|error| artifact_io("remove artifact temporary file", &error))?;
    let artifact = pointer(&digest, byte_count);
    verify_file(&destination, &artifact)?;
    Ok(artifact)
}

/// Verify a persisted pointer before the caller uses the content. The URI is
/// parsed as data, never joined as an arbitrary filesystem path.
pub(crate) fn verify(
    artifact_root: &Path,
    worktree_root: &Path,
    artifact: &VerificationArtifactRef,
) -> Result<PathBuf, OlorError> {
    let digest = digest_from_pointer(artifact)?;
    let root = resolve_root(artifact_root, worktree_root)?;
    let path = root.join(&digest[..2]).join(&digest);
    verify_file(&path, artifact)?;
    Ok(path)
}

/// Read one verified artifact into memory. Callers must enforce an additional
/// report-specific ceiling before parsing.
pub(crate) fn read_verified(
    artifact_root: &Path,
    worktree_root: &Path,
    artifact: &VerificationArtifactRef,
) -> Result<Vec<u8>, OlorError> {
    let path = verify(artifact_root, worktree_root, artifact)?;
    fs::read(path).map_err(|error| artifact_io("read verified artifact", &error))
}

/// Resolve symlinks in the existing prefix of a not-yet-created artifact root,
/// then reject roots equal to or inside the worktree. No directory is created.
pub(crate) fn resolve_root(root: &Path, worktree: &Path) -> Result<PathBuf, OlorError> {
    let worktree = fs::canonicalize(worktree).map_err(|error| {
        OlorError::usage("verification worktree could not be canonicalized")
            .with_detail("reason", json!("artifact_worktree_unavailable"))
            .with_detail("io_kind", json!(format!("{:?}", error.kind())))
    })?;
    let root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| artifact_io("resolve relative artifact root", &error))?
            .join(root)
    };
    let normalized = canonicalize_existing_prefix(&root)?;
    if path_is_within(&normalized, &worktree) {
        return Err(OlorError::new(
            ErrorCode::Usage,
            "verification artifact root must be outside the Git worktree",
        )
        .with_detail("reason", json!("artifact_root_inside_worktree"))
        .with_detail("artifact_root", json!(normalized.to_string_lossy()))
        .with_detail("worktree_root", json!(worktree.to_string_lossy())));
    }
    Ok(normalized)
}

fn canonicalize_existing_prefix(path: &Path) -> Result<PathBuf, OlorError> {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => resolved.push(prefix.as_os_str()),
            Component::RootDir => resolved.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            Component::Normal(name) => {
                let candidate = resolved.join(name);
                match fs::symlink_metadata(&candidate) {
                    Ok(_) => {
                        resolved = fs::canonicalize(candidate).map_err(|error| {
                            artifact_io("canonicalize artifact root ancestor", &error)
                        })?;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        resolved.push(name);
                    }
                    Err(error) => {
                        return Err(artifact_io("inspect artifact root ancestor", &error));
                    }
                }
            }
        }
    }
    Ok(resolved)
}

fn path_is_within(path: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let path = path.to_string_lossy();
        let root = root.to_string_lossy();
        path.eq_ignore_ascii_case(&root)
            || path
                .to_ascii_lowercase()
                .starts_with(&format!("{}\\", root.to_ascii_lowercase()))
            || path
                .to_ascii_lowercase()
                .starts_with(&format!("{}/", root.to_ascii_lowercase()))
    }
    #[cfg(not(windows))]
    {
        path == root || path.starts_with(root)
    }
}

fn stream_to_temp(
    mut reader: impl Read,
    output: &mut File,
    max_bytes: u64,
) -> Result<(String, i64), OlorError> {
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = reader
            .read(&mut buffer)
            .map_err(|error| artifact_io("read artifact input", &error))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes || total > i64::MAX as u64 {
            return Err(
                OlorError::usage("verification artifact exceeds its byte limit")
                    .with_detail("reason", json!("artifact_size_limit"))
                    .with_detail("max_bytes", json!(max_bytes)),
            );
        }
        output
            .write_all(&buffer[..read])
            .map_err(|error| artifact_io("write artifact bytes", &error))?;
        hasher.update(&buffer[..read]);
    }
    Ok((hex(&hasher.finalize()), total as i64))
}

fn pointer(digest: &str, bytes: i64) -> VerificationArtifactRef {
    VerificationArtifactRef {
        uri: format!("artifact://sha256/{digest}"),
        sha256: digest.to_owned(),
        bytes,
    }
}

fn digest_from_pointer(artifact: &VerificationArtifactRef) -> Result<String, OlorError> {
    if artifact.bytes < 0 || !valid_digest(&artifact.sha256) {
        return Err(digest_mismatch(
            "artifact pointer has invalid size or SHA-256",
        ));
    }
    let expected_uri = format!("artifact://sha256/{}", artifact.sha256);
    if artifact.uri != expected_uri {
        return Err(digest_mismatch("artifact URI does not match its SHA-256"));
    }
    Ok(artifact.sha256.clone())
}

fn verify_file(path: &Path, artifact: &VerificationArtifactRef) -> Result<(), OlorError> {
    let digest = digest_from_pointer(artifact)?;
    let mut file = File::open(path)
        .map_err(|_| digest_mismatch("content-addressed artifact is missing or unreadable"))?;
    let metadata = file
        .metadata()
        .map_err(|_| digest_mismatch("content-addressed artifact metadata is unreadable"))?;
    if metadata.len() != artifact.bytes as u64 {
        return Err(digest_mismatch(
            "content-addressed artifact byte count changed",
        ));
    }
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|_| digest_mismatch("content-addressed artifact could not be read"))?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        hasher.update(&buffer[..read]);
    }
    if total != artifact.bytes as u64 || hex(&hasher.finalize()) != digest {
        return Err(digest_mismatch(
            "content-addressed artifact SHA-256 does not match",
        ));
    }
    Ok(())
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn digest_mismatch(message: &str) -> OlorError {
    OlorError::invalid_persisted_data(message.to_owned())
        .with_detail("reason", json!("artifact_digest_mismatch"))
}

fn artifact_io(action: &str, error: &io::Error) -> OlorError {
    OlorError::storage(format!("could not {action}: {error}"))
        .with_detail("reason", json!("artifact_write_failed"))
}

fn set_dir_mode(path: &Path) -> Result<(), OlorError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|error| artifact_io("restrict artifact directory permissions", &error))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn set_file_mode(path: &Path) -> Result<(), OlorError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))
            .map_err(|error| artifact_io("restrict artifact file permissions", &error))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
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
    use std::io::Cursor;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static NEXT: AtomicU64 = AtomicU64::new(1);

    fn scratch() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "olorin-artifact-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        path
    }

    #[test]
    fn content_addressed_put_reuses_only_verified_bytes() {
        let base = scratch();
        let root = base.join("artifacts");
        let worktree = base.join("repo");
        fs::create_dir(&worktree).expect("worktree");
        let first = put(&root, &worktree, b"report bytes").expect("put");
        let second = put(&root, &worktree, b"report bytes").expect("reuse");
        assert_eq!(first, second);
        let path = verify(&root, &worktree, &first).expect("verified pointer");
        assert_eq!(fs::read(path).expect("artifact bytes"), b"report bytes");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn tampered_artifact_fails_closed() {
        let base = scratch();
        let root = base.join("artifacts");
        let worktree = base.join("repo");
        fs::create_dir(&worktree).expect("worktree");
        let pointer = put(&root, &worktree, b"original").expect("put");
        let path = root.join(&pointer.sha256[..2]).join(&pointer.sha256);
        fs::write(path, b"tampered").expect("tamper");
        let error = verify(&root, &worktree, &pointer).expect_err("tamper rejected");
        assert_eq!(error.code(), ErrorCode::InvalidPersistedData);
        assert_eq!(
            error
                .details()
                .get("reason")
                .and_then(|value| value.as_str()),
            Some("artifact_digest_mismatch")
        );
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn streaming_limit_refuses_oversized_input_without_publishing() {
        let base = scratch();
        let root = base.join("artifacts");
        let worktree = base.join("repo");
        fs::create_dir(&worktree).expect("worktree");
        let error =
            put_reader(&root, &worktree, Cursor::new(b"12345"), 4).expect_err("limit exceeded");
        assert_eq!(error.code(), ErrorCode::Usage);
        let files: Vec<_> = fs::read_dir(&root)
            .expect("artifact root")
            .filter_map(Result::ok)
            .collect();
        assert!(files.is_empty(), "oversized input left no temp or object");
        let _ = fs::remove_dir_all(base);
    }

    #[test]
    fn artifact_root_is_rejected_inside_or_at_worktree() {
        let base = scratch();
        let worktree = base.join("repo");
        fs::create_dir(&worktree).expect("worktree");
        let inside =
            resolve_root(&worktree.join("artifacts"), &worktree).expect_err("inside is refused");
        assert_eq!(inside.code(), ErrorCode::Usage);
        assert_eq!(
            inside
                .details()
                .get("reason")
                .and_then(|value| value.as_str()),
            Some("artifact_root_inside_worktree")
        );
        let equal = resolve_root(&worktree, &worktree).expect_err("equal root is refused");
        assert_eq!(equal.code(), ErrorCode::Usage);
        assert!(
            !worktree.join("artifacts").exists(),
            "resolution creates no root"
        );
        let _ = fs::remove_dir_all(base);
    }

    #[cfg(unix)]
    #[test]
    fn stored_permissions_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let base = scratch();
        let root = base.join("artifacts");
        let worktree = base.join("repo");
        fs::create_dir(&worktree).expect("worktree");
        let pointer = put(&root, &worktree, b"private").expect("put");
        let shard = root.join(&pointer.sha256[..2]);
        let file = shard.join(pointer.sha256);
        assert_eq!(
            fs::metadata(&root).expect("root mode").permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&shard)
                .expect("shard mode")
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(file).expect("file mode").permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(base);
    }
}
