//! Cross-platform default state-database path resolution.
//!
//! Contract:
//! * An explicit `--db-path` always wins and is returned unchanged.
//! * Otherwise, the default database lives at `<state_root>/olorin/olorin.sqlite3`:
//!   - **Linux / other Unix:** `$XDG_STATE_HOME`, else `$HOME/.local/state`.
//!   - **macOS:** `$XDG_STATE_HOME`, else `$HOME/Library/Application Support`.
//!   - **Windows:** `%LOCALAPPDATA%`, else `%APPDATA%`.
//! * Empty or relative environment values are ignored, never honoured.
//! * When no absolute environment root is set, Olorin fails with a structured
//!   `usage` error instead of guessing or writing into the current directory.
//! * The invocation telemetry log lives at
//!   `<state_root>/olorin-telemetry/events.jsonl`, deliberately beside the
//!   SQLite directory: read commands promise to create nothing under
//!   `<state_root>/olorin/`, so telemetry can never share that directory.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::OlorError;

/// Directory created under the platform state root for Olorin's own storage.
pub const STATE_DIR_NAME: &str = "olorin";
/// Default database file name inside [`STATE_DIR_NAME`].
pub const DATABASE_FILE_NAME: &str = "olorin.sqlite3";
/// Directory created under the platform state root for invocation telemetry.
pub const TELEMETRY_DIR_NAME: &str = "olorin-telemetry";
/// Telemetry log file name inside [`TELEMETRY_DIR_NAME`].
pub const TELEMETRY_FILE_NAME: &str = "events.jsonl";
/// Environment variable that overrides the telemetry log path outright.
pub const TELEMETRY_LOG_ENV: &str = "OLOR_TELEMETRY_LOG";
/// Directory name for content-addressed verification artifacts.
pub const ARTIFACT_DIR_NAME: &str = "olorin-artifacts";
/// Environment variable that overrides the verification artifact root.
pub const ARTIFACT_DIR_ENV: &str = "OLOR_ARTIFACT_DIR";

/// Target OS family for default state-directory resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
    Windows,
}

impl Platform {
    /// Platform this binary was compiled for.
    pub const fn current() -> Self {
        if cfg!(target_os = "macos") {
            Self::MacOs
        } else if cfg!(target_os = "windows") {
            Self::Windows
        } else {
            Self::Linux
        }
    }
}

/// Resolve the SQLite database path for the current platform and process environment.
pub fn resolve_db_path(explicit: Option<&Path>) -> Result<PathBuf, OlorError> {
    resolve_db_path_for(Platform::current(), explicit, |name| std::env::var_os(name))
}

/// Pure, testable path resolution for any [`Platform`] and environment lookup.
pub fn resolve_db_path_for(
    platform: Platform,
    explicit: Option<&Path>,
    mut env_var: impl FnMut(&str) -> Option<OsString>,
) -> Result<PathBuf, OlorError> {
    if let Some(path) = explicit {
        if path.as_os_str().is_empty() {
            return Err(
                OlorError::usage("invalid --db-path: path must not be empty").with_next_action(
                    "pass-db-path",
                    "pass a non-empty file path to --db-path <PATH>",
                ),
            );
        }
        return Ok(path.to_path_buf());
    }

    match state_root_for(platform, &mut env_var) {
        Some(root) => Ok(root.join(STATE_DIR_NAME).join(DATABASE_FILE_NAME)),
        None => {
            let vars = match platform {
                Platform::Linux | Platform::MacOs => "neither XDG_STATE_HOME nor HOME",
                Platform::Windows => "neither LOCALAPPDATA nor APPDATA",
            };
            Err(OlorError::usage(format!(
                "cannot resolve the default state database path: {vars} is set to an absolute path"
            ))
            .with_next_action(
                "pass-db-path",
                "pass --db-path <PATH> to choose the database location explicitly",
            ))
        }
    }
}

/// Resolve the invocation telemetry log path for the current platform and
/// process environment.
///
/// `None` means telemetry cannot be written anywhere sane; the caller skips
/// logging silently instead of failing the command.
pub fn resolve_telemetry_log_path() -> Option<PathBuf> {
    resolve_telemetry_log_path_for(Platform::current(), |name| std::env::var_os(name))
}

/// Pure, testable telemetry path resolution for any [`Platform`] and
/// environment lookup.
///
/// `OLOR_TELEMETRY_LOG` wins when it is set to a non-empty value; otherwise the
/// log is `<state_root>/olorin-telemetry/events.jsonl` under the same
/// cross-platform state root the database uses.
pub fn resolve_telemetry_log_path_for(
    platform: Platform,
    mut env_var: impl FnMut(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    if let Some(explicit) = env_var(TELEMETRY_LOG_ENV)
        && !explicit.is_empty()
        && explicit.to_str().is_none_or(|text| !text.trim().is_empty())
    {
        return Some(PathBuf::from(explicit));
    }

    state_root_for(platform, &mut env_var)
        .map(|root| root.join(TELEMETRY_DIR_NAME).join(TELEMETRY_FILE_NAME))
}

/// Resolve the content-addressed artifact root for this process.
pub fn resolve_artifact_dir(explicit_db_path: Option<&Path>) -> Result<PathBuf, OlorError> {
    resolve_artifact_dir_for(Platform::current(), explicit_db_path, |name| {
        std::env::var_os(name)
    })
}

/// Pure, testable artifact-root resolution for any platform and environment.
///
/// The resolver is metadata-only: it never creates the returned directory.
pub fn resolve_artifact_dir_for(
    platform: Platform,
    explicit_db_path: Option<&Path>,
    mut env_var: impl FnMut(&str) -> Option<OsString>,
) -> Result<PathBuf, OlorError> {
    if let Some(explicit) = env_var(ARTIFACT_DIR_ENV)
        && !explicit.is_empty()
        && explicit.to_str().is_none_or(|text| !text.trim().is_empty())
    {
        return Ok(PathBuf::from(explicit));
    }
    if let Some(db_path) = explicit_db_path {
        let parent = db_path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        return Ok(parent.join(ARTIFACT_DIR_NAME));
    }
    state_root_for(platform, &mut env_var)
        .map(|root| root.join(ARTIFACT_DIR_NAME))
        .ok_or_else(|| {
            OlorError::usage("cannot resolve the default verification artifact directory")
                .with_next_action(
                    "pass-artifact-dir",
                    "set OLOR_ARTIFACT_DIR or configure an absolute platform state root",
                )
        })
}

/// Absolute state root of the platform, before any Olorin subdirectory.
fn state_root_for(
    platform: Platform,
    env_var: &mut impl FnMut(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    match platform {
        Platform::Linux => absolute_env_path(platform, env_var, "XDG_STATE_HOME").or_else(|| {
            absolute_env_path(platform, env_var, "HOME")
                .map(|home| home.join(".local").join("state"))
        }),
        Platform::MacOs => absolute_env_path(platform, env_var, "XDG_STATE_HOME").or_else(|| {
            absolute_env_path(platform, env_var, "HOME")
                .map(|home| home.join("Library").join("Application Support"))
        }),
        Platform::Windows => absolute_env_path(platform, env_var, "LOCALAPPDATA")
            .or_else(|| absolute_env_path(platform, env_var, "APPDATA")),
    }
}

fn absolute_env_path(
    platform: Platform,
    env_var: &mut impl FnMut(&str) -> Option<OsString>,
    name: &str,
) -> Option<PathBuf> {
    let value = env_var(name)?;
    if value.is_empty() {
        return None;
    }
    let path = PathBuf::from(&value);
    if !is_absolute_for_platform(platform, &path) {
        return None;
    }
    Some(path)
}

fn is_absolute_for_platform(platform: Platform, path: &Path) -> bool {
    match platform {
        Platform::Linux | Platform::MacOs => {
            if cfg!(windows) {
                // Deterministic unit-testing of POSIX roots on a Windows host.
                return path.to_str().is_some_and(|text| text.starts_with('/'));
            }
            path.is_absolute()
        }
        Platform::Windows => {
            if cfg!(windows) {
                return path.is_absolute();
            }
            // Allow deterministic unit-testing of Windows drive and UNC paths on Unix hosts.
            let Some(text) = path.to_str() else {
                return false;
            };
            let bytes = text.as_bytes();
            let is_drive = bytes.len() >= 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && matches!(bytes[2], b'\\' | b'/');
            let is_unc = text
                .strip_prefix(r"\\")
                .or_else(|| text.strip_prefix("//"))
                .and_then(|rest| {
                    let mut parts = rest.split(['\\', '/']);
                    let server = parts.next()?;
                    let share = parts.next()?;
                    Some(!server.is_empty() && !share.is_empty())
                })
                .unwrap_or(false);
            is_drive || is_unc
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::error::ErrorCode;

    fn env_map(pairs: &[(&str, &str)]) -> impl FnMut(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        move |name| map.get(name).cloned()
    }

    #[test]
    fn explicit_db_path_always_wins_on_every_platform() {
        let explicit = Path::new("/custom/olorin.sqlite3");
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            let resolved = resolve_db_path_for(platform, Some(explicit), env_map(&[]))
                .expect("explicit path succeeds without env vars");
            assert_eq!(resolved, explicit);
        }
    }

    #[test]
    fn linux_prefers_absolute_xdg_state_home_then_home_local_state() {
        let xdg = resolve_db_path_for(
            Platform::Linux,
            None,
            env_map(&[("XDG_STATE_HOME", "/var/state"), ("HOME", "/home/alice")]),
        )
        .expect("xdg");
        assert_eq!(xdg, PathBuf::from("/var/state/olorin/olorin.sqlite3"));

        let fallback = resolve_db_path_for(
            Platform::Linux,
            None,
            env_map(&[
                ("XDG_STATE_HOME", "relative/state"),
                ("HOME", "/home/alice"),
            ]),
        )
        .expect("home fallback");
        assert_eq!(
            fallback,
            PathBuf::from("/home/alice/.local/state/olorin/olorin.sqlite3")
        );

        let missing = resolve_db_path_for(
            Platform::Linux,
            None,
            env_map(&[("XDG_STATE_HOME", ""), ("HOME", "relative")]),
        )
        .expect_err("must refuse relative/empty paths");
        assert_eq!(missing.code(), ErrorCode::Usage);
    }

    #[test]
    fn macos_prefers_xdg_state_home_then_application_support() {
        let xdg = resolve_db_path_for(
            Platform::MacOs,
            None,
            env_map(&[("XDG_STATE_HOME", "/opt/state"), ("HOME", "/Users/alice")]),
        )
        .expect("xdg on macos");
        assert_eq!(xdg, PathBuf::from("/opt/state/olorin/olorin.sqlite3"));

        let app_support =
            resolve_db_path_for(Platform::MacOs, None, env_map(&[("HOME", "/Users/alice")]))
                .expect("macOS Application Support");
        assert_eq!(
            app_support,
            PathBuf::from("/Users/alice/Library/Application Support/olorin/olorin.sqlite3")
        );
    }

    #[test]
    fn windows_prefers_localappdata_then_appdata_and_rejects_relative() {
        let local = resolve_db_path_for(
            Platform::Windows,
            None,
            env_map(&[
                ("LOCALAPPDATA", r"C:\Users\alice\AppData\Local"),
                ("APPDATA", r"C:\Users\alice\AppData\Roaming"),
            ]),
        )
        .expect("LOCALAPPDATA");
        assert_eq!(
            local,
            PathBuf::from(r"C:\Users\alice\AppData\Local")
                .join("olorin")
                .join("olorin.sqlite3")
        );

        let roaming = resolve_db_path_for(
            Platform::Windows,
            None,
            env_map(&[
                ("LOCALAPPDATA", r"relative\path"),
                ("APPDATA", r"C:\Users\alice\AppData\Roaming"),
            ]),
        )
        .expect("APPDATA fallback");
        assert_eq!(
            roaming,
            PathBuf::from(r"C:\Users\alice\AppData\Roaming")
                .join("olorin")
                .join("olorin.sqlite3")
        );

        let unc = resolve_db_path_for(
            Platform::Windows,
            None,
            env_map(&[("LOCALAPPDATA", r"\\fileserver\profiles\alice")]),
        )
        .expect("UNC path");
        assert_eq!(
            unc,
            PathBuf::from(r"\\fileserver\profiles\alice")
                .join("olorin")
                .join("olorin.sqlite3")
        );

        let missing = resolve_db_path_for(
            Platform::Windows,
            None,
            env_map(&[("LOCALAPPDATA", ""), ("APPDATA", "relative")]),
        )
        .expect_err("must refuse missing Windows env vars");
        assert_eq!(missing.code(), ErrorCode::Usage);
        assert!(missing.message().contains("LOCALAPPDATA"));

        for invalid in [
            r"C:relative\dir",
            r"\root-relative",
            r"\\server-only",
            r"\\\share",
        ] {
            let rejected = resolve_db_path_for(
                Platform::Windows,
                None,
                env_map(&[("LOCALAPPDATA", invalid)]),
            )
            .expect_err("must reject non-absolute or incomplete Windows path");
            assert_eq!(rejected.code(), ErrorCode::Usage, "rejected: {invalid}");
        }
    }

    #[test]
    fn explicit_empty_db_path_is_rejected_as_usage() {
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            let error = resolve_db_path_for(platform, Some(Path::new("")), env_map(&[]))
                .expect_err("empty --db-path must fail as usage");
            assert_eq!(error.code(), ErrorCode::Usage);
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_accepts_absolute_non_utf8_state_root_and_rejects_relative() {
        use std::os::unix::ffi::OsStringExt;

        let abs = OsString::from_vec(b"/var/state-\xff".to_vec());
        let resolved = resolve_db_path_for(Platform::Linux, None, |name| {
            (name == "XDG_STATE_HOME").then(|| abs.clone())
        })
        .expect("absolute non-UTF-8 Unix path resolves cleanly");
        assert_eq!(
            resolved,
            PathBuf::from(abs)
                .join(STATE_DIR_NAME)
                .join(DATABASE_FILE_NAME)
        );

        let rel = OsString::from_vec(b"relative-\xff".to_vec());
        let rejected = resolve_db_path_for(Platform::Linux, None, |name| {
            (name == "XDG_STATE_HOME").then(|| rel.clone())
        })
        .expect_err("relative non-UTF-8 path must be ignored");
        assert_eq!(rejected.code(), ErrorCode::Usage);
    }

    #[test]
    fn linux_telemetry_log_sits_beside_the_state_directory() {
        let xdg = resolve_telemetry_log_path_for(
            Platform::Linux,
            env_map(&[("XDG_STATE_HOME", "/var/state"), ("HOME", "/home/alice")]),
        )
        .expect("xdg telemetry path");
        assert_eq!(
            xdg,
            PathBuf::from("/var/state/olorin-telemetry/events.jsonl")
        );
        assert_ne!(
            xdg,
            PathBuf::from("/var/state/olorin/olorin-telemetry/events.jsonl"),
            "telemetry must never live inside the SQLite state directory"
        );

        let fallback =
            resolve_telemetry_log_path_for(Platform::Linux, env_map(&[("HOME", "/home/alice")]))
                .expect("home fallback");
        assert_eq!(
            fallback,
            PathBuf::from("/home/alice/.local/state/olorin-telemetry/events.jsonl")
        );

        assert_eq!(
            resolve_telemetry_log_path_for(
                Platform::Linux,
                env_map(&[("XDG_STATE_HOME", "relative/state"), ("HOME", "relative")]),
            ),
            None,
            "relative environment roots must be ignored, never guessed"
        );
        assert_eq!(
            resolve_telemetry_log_path_for(Platform::Linux, env_map(&[])),
            None
        );
    }

    #[test]
    fn macos_telemetry_log_uses_xdg_then_application_support() {
        let xdg = resolve_telemetry_log_path_for(
            Platform::MacOs,
            env_map(&[("XDG_STATE_HOME", "/opt/state"), ("HOME", "/Users/alice")]),
        )
        .expect("xdg on macos");
        assert_eq!(
            xdg,
            PathBuf::from("/opt/state/olorin-telemetry/events.jsonl")
        );

        let app_support =
            resolve_telemetry_log_path_for(Platform::MacOs, env_map(&[("HOME", "/Users/alice")]))
                .expect("macOS Application Support");
        assert_eq!(
            app_support,
            PathBuf::from("/Users/alice/Library/Application Support/olorin-telemetry/events.jsonl")
        );

        assert_eq!(
            resolve_telemetry_log_path_for(Platform::MacOs, env_map(&[])),
            None
        );
    }

    #[test]
    fn windows_telemetry_log_prefers_localappdata_then_appdata() {
        let local = resolve_telemetry_log_path_for(
            Platform::Windows,
            env_map(&[
                ("LOCALAPPDATA", r"C:\Users\alice\AppData\Local"),
                ("APPDATA", r"C:\Users\alice\AppData\Roaming"),
            ]),
        )
        .expect("LOCALAPPDATA");
        assert_eq!(
            local,
            PathBuf::from(r"C:\Users\alice\AppData\Local")
                .join("olorin-telemetry")
                .join("events.jsonl")
        );

        let roaming = resolve_telemetry_log_path_for(
            Platform::Windows,
            env_map(&[
                ("LOCALAPPDATA", r"relative\path"),
                ("APPDATA", r"C:\Users\alice\AppData\Roaming"),
            ]),
        )
        .expect("APPDATA fallback");
        assert_eq!(
            roaming,
            PathBuf::from(r"C:\Users\alice\AppData\Roaming")
                .join("olorin-telemetry")
                .join("events.jsonl")
        );

        assert_eq!(
            resolve_telemetry_log_path_for(
                Platform::Windows,
                env_map(&[("LOCALAPPDATA", ""), ("APPDATA", "relative")]),
            ),
            None
        );
    }

    #[test]
    fn telemetry_log_env_override_wins_on_every_platform() {
        let explicit = PathBuf::from("/tmp/custom/olorin-events.jsonl");
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            let resolved = resolve_telemetry_log_path_for(
                platform,
                env_map(&[
                    (TELEMETRY_LOG_ENV, "/tmp/custom/olorin-events.jsonl"),
                    ("XDG_STATE_HOME", "/var/state"),
                    ("HOME", "/home/alice"),
                    ("LOCALAPPDATA", r"C:\Users\alice\AppData\Local"),
                ]),
            );
            assert_eq!(resolved, Some(explicit.clone()));
        }

        let empty_override = resolve_telemetry_log_path_for(
            Platform::Linux,
            env_map(&[(TELEMETRY_LOG_ENV, ""), ("XDG_STATE_HOME", "")]),
        );
        assert_eq!(empty_override, None, "an empty override falls through");

        for blank in ["", "   \t "] {
            let empty_override_with_root = resolve_telemetry_log_path_for(
                Platform::Linux,
                env_map(&[(TELEMETRY_LOG_ENV, blank), ("HOME", "/home/alice")]),
            );
            assert_eq!(
                empty_override_with_root,
                Some(PathBuf::from(
                    "/home/alice/.local/state/olorin-telemetry/events.jsonl"
                )),
                "blank override {blank:?} falls through"
            );
        }
    }

    #[test]
    fn artifact_root_override_and_explicit_database_precedence_are_deterministic() {
        for platform in [Platform::Linux, Platform::MacOs, Platform::Windows] {
            assert_eq!(
                resolve_artifact_dir_for(
                    platform,
                    Some(Path::new("/db/olorin.sqlite3")),
                    env_map(&[(ARTIFACT_DIR_ENV, "/custom/artifacts")]),
                )
                .expect("override wins"),
                PathBuf::from("/custom/artifacts")
            );
            assert_eq!(
                resolve_artifact_dir_for(
                    platform,
                    Some(Path::new("/db/olorin.sqlite3")),
                    env_map(&[]),
                )
                .expect("database parent wins"),
                PathBuf::from("/db").join(ARTIFACT_DIR_NAME)
            );
        }
        assert_eq!(
            resolve_artifact_dir_for(
                Platform::Linux,
                Some(Path::new("olorin.sqlite3")),
                env_map(&[]),
            )
            .expect("bare filename uses current directory"),
            PathBuf::from(".").join(ARTIFACT_DIR_NAME)
        );
    }

    #[test]
    fn artifact_root_uses_platform_state_root_without_creating_it() {
        let cases = [
            (
                Platform::Linux,
                vec![("XDG_STATE_HOME", "/state")],
                PathBuf::from("/state/olorin-artifacts"),
            ),
            (
                Platform::MacOs,
                vec![("HOME", "/Users/a")],
                PathBuf::from("/Users/a/Library/Application Support/olorin-artifacts"),
            ),
            (
                Platform::Windows,
                vec![("LOCALAPPDATA", r"C:\Users\a\AppData\Local")],
                PathBuf::from(r"C:\Users\a\AppData\Local").join(ARTIFACT_DIR_NAME),
            ),
        ];
        for (platform, env, expected) in cases {
            assert_eq!(
                resolve_artifact_dir_for(platform, None, env_map(&env)).expect("state root"),
                expected
            );
        }
        assert!(resolve_artifact_dir_for(Platform::Linux, None, env_map(&[])).is_err());
    }
}
