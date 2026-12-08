//! Lightweight, local-only invocation telemetry.
//!
//! Contract:
//! * **Enabled by default.** `OLOR_TELEMETRY` disables it when its trimmed,
//!   ASCII-lowercase value is `0`, `false`, `off` or `no`; every other value
//!   (including unset and empty) leaves it on.
//! * **Local only.** Events are appended as JSONL to
//!   `<state_root>/olorin-telemetry/events.jsonl`, or to `OLOR_TELEMETRY_LOG`
//!   when that is set to a non-empty path. Nothing leaves the machine.
//! * **Zero interference.** Any failure creating the directory or opening or
//!   writing the file is swallowed. Telemetry never writes to `stdout` or
//!   `stderr` and never changes an exit code.
//! * **Content free.** Titles, descriptions, reasons, paths, URLs, references,
//!   inline text, idempotency keys and raw error messages are never recorded;
//!   the event carries frozen command ids and stable error codes only.
//! * **Line atomic.** Each event and its trailing newline are serialized into
//!   one buffer and handed to a single `write_all` on a `create + append`
//!   file, so concurrent processes appending short lines do not interleave.
//!
//! The log deliberately lives beside — never inside — the SQLite state
//! directory: `olor status` and the other read verbs promise to create nothing
//! under `<state_root>/olorin/`.

use std::io::Write;
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

/// Frozen telemetry event schema version.
pub const SCHEMA_VERSION: u8 = 1;
/// Environment variable that turns telemetry off.
pub const TELEMETRY_ENV: &str = "OLOR_TELEMETRY";
/// Values (trimmed, ASCII-lowercase) that disable telemetry.
const DISABLED_VALUES: [&str; 4] = ["0", "false", "off", "no"];

/// What produced the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryKind {
    /// A dispatched command, successful or not.
    Command,
    /// `--help`.
    Help,
    /// `--version`.
    Version,
    /// The command line did not parse.
    ParseError,
}

/// One invocation, exactly as it is appended to the log.
#[derive(Debug, Clone, Serialize)]
pub struct TelemetryEvent<'a> {
    /// Frozen schema version, always [`SCHEMA_VERSION`].
    pub schema_version: u8,
    /// Wall-clock Unix epoch milliseconds; best effort, `0` if unavailable.
    pub ts_ms: i64,
    /// How long the invocation took.
    pub duration_ms: u64,
    /// What produced the event.
    pub kind: TelemetryKind,
    /// Frozen command id, e.g. `stage.claim`; absent for help/version/parse errors.
    pub command: Option<&'a str>,
    /// Parse errors only: up to three leading non-flag tokens after `argv[0]`.
    pub argv_hint: Option<Vec<String>>,
    /// Whether the invocation succeeded.
    pub ok: bool,
    /// Process exit code of the invocation.
    pub exit_code: u8,
    /// Stable `error.code` spelling, when the invocation failed.
    pub error_code: Option<&'a str>,
    /// Stable `error.details.reason` token, when the failure carries one.
    pub error_reason: Option<&'a str>,
    /// Advisory `--actor` of the parsed command, when it carries one.
    pub actor: Option<&'a str>,
    /// Advisory `--session` of the parsed command, when it carries one.
    pub session: Option<&'a str>,
    /// Advisory `--harness` of the parsed command, when it carries one.
    pub harness: Option<&'a str>,
    /// Olorin version that produced the event.
    pub olor_version: &'a str,
}

impl<'a> TelemetryEvent<'a> {
    /// Event skeleton: schema version, best-effort wall clock and measured
    /// duration filled in, every optional field empty and `ok` true.
    pub fn new(kind: TelemetryKind, duration_ms: u64) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            ts_ms: wall_clock_millis(),
            duration_ms,
            kind,
            command: None,
            argv_hint: None,
            ok: true,
            exit_code: 0,
            error_code: None,
            error_reason: None,
            actor: None,
            session: None,
            harness: None,
            olor_version: env!("CARGO_PKG_VERSION"),
        }
    }
}

/// Whether telemetry is on for the given raw `OLOR_TELEMETRY` value.
///
/// Unset and empty mean enabled: telemetry is opt-out, not opt-in.
pub fn is_enabled(raw: Option<&str>) -> bool {
    let Some(raw) = raw else {
        return true;
    };
    let normalised = raw.trim().to_ascii_lowercase();
    !DISABLED_VALUES.contains(&normalised.as_str())
}

/// Whether telemetry is on for this process.
pub fn enabled() -> bool {
    is_enabled(std::env::var(TELEMETRY_ENV).ok().as_deref())
}

/// Milliseconds elapsed since `started`.
pub fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Log destination for this process, or `None` when none is resolvable.
pub fn resolve_log_path() -> Option<PathBuf> {
    crate::paths::resolve_telemetry_log_path()
}

/// Known `olor` command/subcommand tokens leading a failed parse, validated
/// strictly against the CLI grammar so positional values, ids, paths, titles
/// or arbitrary text can never enter the telemetry log.
///
/// The caller passes arguments *after* `argv[0]`. A leading global `--db-path`
/// option (either `--db-path <VALUE>` or `--db-path=<VALUE>`) is skipped
/// without inspecting its value.
pub fn argv_hint<I, S>(args: I) -> Option<Vec<String>>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut iter = args.into_iter();
    let mut next_token = || -> Option<String> {
        while let Some(raw) = iter.next() {
            let token = raw.as_ref();
            if token == "--db-path" {
                let _ = iter.next();
                continue;
            }
            if token.starts_with("--db-path=") {
                continue;
            }
            return Some(token.to_owned());
        }
        None
    };

    let first = next_token()?;
    if !matches!(
        first.as_str(),
        "status"
            | "gate"
            | "migrate"
            | "repo"
            | "worktree"
            | "work"
            | "task"
            | "stage"
            | "finding"
            | "evidence"
            | "ref"
            | "config"
            | "init"
            | "verify"
    ) {
        return None;
    }

    let mut hint = vec![first];
    let Some(second) = next_token() else {
        return Some(hint);
    };
    let valid_second = match hint[0].as_str() {
        "repo" => matches!(second.as_str(), "register" | "list" | "show" | "inspect"),
        "worktree" => matches!(second.as_str(), "inspect" | "bind" | "unbind"),
        "work" => matches!(second.as_str(), "create" | "list" | "show"),
        "task" => matches!(
            second.as_str(),
            "create"
                | "list"
                | "show"
                | "editors"
                | "approver"
                | "complete"
                | "fail"
                | "cancel"
                | "defer"
                | "resume"
                | "policy"
        ),
        "stage" => matches!(
            second.as_str(),
            "add"
                | "show"
                | "edit"
                | "approver"
                | "depends"
                | "remove"
                | "assign"
                | "supersede"
                | "claim"
                | "renew"
                | "release"
                | "recover"
                | "transfer"
                | "submit"
                | "accept"
                | "reject"
                | "graph"
                | "defer"
                | "resume"
        ),
        "finding" => matches!(second.as_str(), "add" | "update" | "list" | "show"),
        "evidence" | "ref" => matches!(second.as_str(), "add" | "list"),
        "config" => matches!(second.as_str(), "validate" | "effective"),
        "verify" => matches!(
            second.as_str(),
            "import" | "run" | "assert" | "list" | "show" | "baseline" | "waiver"
        ),
        "init" => false,
        _ => false,
    };
    if !valid_second {
        return Some(hint);
    }

    hint.push(second);
    let Some(third) = next_token() else {
        return Some(hint);
    };
    let valid_third = match (hint[0].as_str(), hint[1].as_str()) {
        ("task", "editors" | "approver") | ("stage", "approver") => third == "set",
        ("task", "policy") => third == "refresh",
        ("stage", "depends") => matches!(third.as_str(), "add" | "remove"),
        ("stage", "graph") => third == "apply",
        ("verify", "baseline") => matches!(third.as_str(), "set" | "show"),
        ("verify", "waiver") => matches!(third.as_str(), "add" | "revoke" | "list"),
        _ => false,
    };
    if valid_third {
        hint.push(third);
    }
    Some(hint)
}

/// Append one event to the log. Never fails, never prints, never panics.
pub fn record(event: &TelemetryEvent<'_>) {
    if !enabled() {
        return;
    }
    let Some(path) = resolve_log_path() else {
        return;
    };

    let Ok(mut line) = serde_json::to_string(event) else {
        return;
    };
    line.push('\n');

    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && std::fs::create_dir_all(parent).is_err()
    {
        return;
    }

    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    else {
        return;
    };
    let _ = file.write_all(line.as_bytes());
}

fn wall_clock_millis() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(elapsed) => i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_is_enabled_unless_explicitly_disabled() {
        assert!(is_enabled(None), "unset means enabled (opt-out)");
        assert!(is_enabled(Some("")));
        assert!(is_enabled(Some("1")));
        assert!(is_enabled(Some("true")));
        assert!(is_enabled(Some("whatever")));

        assert!(!is_enabled(Some("0")));
        assert!(!is_enabled(Some("false")));
        assert!(!is_enabled(Some("OFF")), "matching is ASCII-lowercased");
        assert!(!is_enabled(Some(" No ")), "surrounding space is trimmed");
    }

    #[test]
    fn argv_hint_keeps_only_valid_command_grammar_tokens() {
        assert_eq!(
            argv_hint(["stage", "claim", "--bogus"]),
            Some(vec!["stage".to_owned(), "claim".to_owned()])
        );
        assert_eq!(
            argv_hint(["stage", "depends", "add", "--bogus"]),
            Some(vec![
                "stage".to_owned(),
                "depends".to_owned(),
                "add".to_owned(),
            ])
        );
        assert_eq!(
            argv_hint(["--db-path", "/secret/db.sqlite3", "status", "--bogus"]),
            Some(vec!["status".to_owned()]),
            "leading --db-path value is skipped without leaking"
        );
        assert_eq!(
            argv_hint(["--db-path=/secret/db.sqlite3", "task", "approver", "set"]),
            Some(vec![
                "task".to_owned(),
                "approver".to_owned(),
                "set".to_owned(),
            ])
        );
        // Content-free guarantee: positional args, IDs, paths, titles and
        // unknown words never enter argv_hint.
        for args in [
            vec!["task", "list"],
            vec!["task", "defer"],
            vec!["task", "resume"],
            vec!["stage", "graph", "apply"],
            vec!["stage", "defer"],
            vec!["stage", "resume"],
        ] {
            assert_eq!(
                argv_hint(args.clone()),
                Some(args.iter().map(|value| value.to_string()).collect())
            );
        }
        assert_eq!(
            argv_hint(["finding", "add", "secret title"]),
            Some(vec!["finding".to_owned(), "add".to_owned()])
        );
        assert_eq!(
            argv_hint(["status", "/secret/repo/path"]),
            Some(vec!["status".to_owned()])
        );
        assert_eq!(
            argv_hint(["stage", "show", "stage_019abcdef", "--bogus"]),
            Some(vec!["stage".to_owned(), "show".to_owned()])
        );
        assert_eq!(
            argv_hint(["task", "policy", "refresh", "task_secret"]),
            Some(vec!["task".into(), "policy".into(), "refresh".into()])
        );
        assert_eq!(
            argv_hint(["config", "validate", "/private/repo"]),
            Some(vec!["config".into(), "validate".into()])
        );
        assert_eq!(
            argv_hint(["config", "unknown", "secret"]),
            Some(vec!["config".into()])
        );
        assert_eq!(
            argv_hint(["init", "--apply", "--confirm"]),
            Some(vec!["init".into()])
        );
        assert_eq!(
            argv_hint(["verify", "baseline", "set", "vbase_private"]),
            Some(vec!["verify".into(), "baseline".into(), "set".into()])
        );
        assert_eq!(argv_hint(["secret phrase"]), None);
        assert_eq!(argv_hint(["--bogus"]), None);
        assert_eq!(
            argv_hint(["stage", "--bogus", "claim"]),
            Some(vec!["stage".to_owned()])
        );
        assert_eq!(argv_hint(Vec::<String>::new()), None);
    }

    #[test]
    fn argv_hint_recognizes_gate_and_migrate() {
        assert_eq!(
            argv_hint(["gate", "--bogus"]),
            Some(vec!["gate".to_owned()])
        );
        assert_eq!(
            argv_hint(["migrate", "--bogus"]),
            Some(vec!["migrate".to_owned()])
        );
    }

    #[test]
    fn event_serializes_the_frozen_schema() {
        let mut event = TelemetryEvent::new(TelemetryKind::Command, 7);
        event.command = Some("stage.claim");
        event.ok = false;
        event.exit_code = 5;
        event.error_code = Some("invalid_transition");
        event.error_reason = Some("claim_stale");
        event.actor = Some("agent-1");
        let value = serde_json::to_value(&event).expect("event serializes");

        assert_eq!(value["schema_version"], serde_json::json!(SCHEMA_VERSION));
        assert_eq!(value["kind"], serde_json::json!("command"));
        assert_eq!(value["command"], serde_json::json!("stage.claim"));
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["exit_code"], serde_json::json!(5));
        assert_eq!(value["error_code"], serde_json::json!("invalid_transition"));
        assert_eq!(value["error_reason"], serde_json::json!("claim_stale"));
        assert_eq!(value["actor"], serde_json::json!("agent-1"));
        assert_eq!(value["session"], serde_json::Value::Null);
        assert_eq!(value["harness"], serde_json::Value::Null);
        assert_eq!(value["argv_hint"], serde_json::Value::Null);
        assert_eq!(
            value["olor_version"],
            serde_json::json!(env!("CARGO_PKG_VERSION"))
        );
        assert_eq!(
            serde_json::to_value(TelemetryKind::ParseError).expect("kind serializes"),
            serde_json::json!("parse_error")
        );
    }
}
