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

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::error::OlorError;

/// Directory created under the platform state root for Olorin's own storage.
pub const STATE_DIR_NAME: &str = "olorin";
/// Default database file name inside [`STATE_DIR_NAME`].
pub const DATABASE_FILE_NAME: &str = "olorin.sqlite3";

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

    let state_root = match platform {
        Platform::Linux => {
            absolute_env_path(platform, &mut env_var, "XDG_STATE_HOME").or_else(|| {
                absolute_env_path(platform, &mut env_var, "HOME")
                    .map(|home| home.join(".local").join("state"))
            })
        }
        Platform::MacOs => {
            absolute_env_path(platform, &mut env_var, "XDG_STATE_HOME").or_else(|| {
                absolute_env_path(platform, &mut env_var, "HOME")
                    .map(|home| home.join("Library").join("Application Support"))
            })
        }
        Platform::Windows => absolute_env_path(platform, &mut env_var, "LOCALAPPDATA")
            .or_else(|| absolute_env_path(platform, &mut env_var, "APPDATA")),
    };

    match state_root {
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
        Platform::Linux | Platform::MacOs => path.is_absolute(),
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
}
