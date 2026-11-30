//! Structured error contract shared by every Olorin lane.
//!
//! Every failure that reaches the CLI boundary is an [`OlorError`]: a stable
//! machine-readable [`ErrorCode`], a human message, structured `details`, and
//! safe next actions. The JSON shape and the exit-code mapping are frozen by
//! `docs/implementation-contract.md`; change them only through the parent
//! integrator, because storage, discovery and CLI all depend on them.

use std::fmt;
use std::path::Path;

use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value, json};

/// Machine-readable failure class. The `snake_case` string is part of the
/// public JSON contract (`error.code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// Invalid caller input: bad flags, bad paths, unregistrable context.
    Usage,
    /// A requested entity, file or path does not exist.
    NotFound,
    /// Idempotency-key reuse with different request bytes, or a stale write.
    Conflict,
    /// More than one plausible registry match; the caller must choose.
    Ambiguous,
    /// The requested transition is not allowed in the current state.
    InvalidTransition,
    /// Storage/IO failure: SQLite error, unreadable path, unopenable database.
    Storage,
    /// The database exists with an older schema; reads do not migrate it.
    MigrationRequired,
    /// The database was written by a newer Olorin schema.
    SchemaTooNew,
    /// Persisted data violates the domain contract (corruption, not user error).
    InvalidPersistedData,
    /// The operation belongs to a later milestone and is not implemented.
    NotImplemented,
    /// A bug or an unexpected invariant violation.
    Internal,
}

impl ErrorCode {
    /// Stable JSON/text spelling of the code.
    pub const fn as_str(self) -> &'static str {
        match self {
            ErrorCode::Usage => "usage",
            ErrorCode::NotFound => "not_found",
            ErrorCode::Conflict => "conflict",
            ErrorCode::Ambiguous => "ambiguous",
            ErrorCode::InvalidTransition => "invalid_transition",
            ErrorCode::Storage => "storage",
            ErrorCode::MigrationRequired => "migration_required",
            ErrorCode::SchemaTooNew => "schema_too_new",
            ErrorCode::InvalidPersistedData => "invalid_persisted_data",
            ErrorCode::NotImplemented => "not_implemented",
            ErrorCode::Internal => "internal",
        }
    }

    /// Process exit code for this failure class. Frozen contract:
    ///
    /// | exit | codes |
    /// |------|-------|
    /// | 0 | success (no error) |
    /// | 2 | `usage` |
    /// | 3 | `not_found` |
    /// | 4 | `conflict`, `ambiguous` |
    /// | 5 | `invalid_transition` |
    /// | 6 | `storage`, `migration_required`, `schema_too_new`, `invalid_persisted_data` |
    /// | 7 | `not_implemented` |
    /// | 8 | `internal` |
    /// | 10 | `olor gate` with runnable work remaining (a decision, not an error) |
    ///
    /// Exit 10 is not an `ErrorCode`: it keeps the success envelope and only
    /// says that a turn must not stop yet. Nothing else produces it.
    pub const fn exit_code(self) -> u8 {
        match self {
            ErrorCode::Usage => 2,
            ErrorCode::NotFound => 3,
            ErrorCode::Conflict | ErrorCode::Ambiguous => 4,
            ErrorCode::InvalidTransition => 5,
            ErrorCode::Storage
            | ErrorCode::MigrationRequired
            | ErrorCode::SchemaTooNew
            | ErrorCode::InvalidPersistedData => 6,
            ErrorCode::NotImplemented => 7,
            ErrorCode::Internal => 8,
        }
    }
}

/// A safe, machine-readable suggestion for what the caller may do next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextAction {
    /// Short stable code, e.g. `write-path`, `inspect-git`, `choose-repository`.
    pub code: String,
    /// One-line instruction for a human or agent.
    pub hint: String,
}

impl NextAction {
    pub fn new(code: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            hint: hint.into(),
        }
    }
}

/// The single error type crossing lane boundaries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OlorError {
    code: ErrorCode,
    message: String,
    details: Map<String, Value>,
    next_actions: Vec<NextAction>,
}

impl OlorError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            details: Map::new(),
            next_actions: Vec::new(),
        }
    }

    pub fn code(&self) -> ErrorCode {
        self.code
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn details(&self) -> &Map<String, Value> {
        &self.details
    }

    pub fn next_actions(&self) -> &[NextAction] {
        &self.next_actions
    }

    pub fn exit_code(&self) -> u8 {
        self.code.exit_code()
    }

    /// Attach one structured detail. Values must already be JSON-safe.
    pub fn with_detail(mut self, key: &str, value: Value) -> Self {
        self.details.insert(key.to_owned(), value);
        self
    }

    pub fn with_next_action(mut self, code: &str, hint: impl Into<String>) -> Self {
        self.next_actions.push(NextAction::new(code, hint));
        self
    }

    pub fn usage(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Usage, message)
    }

    pub fn not_found(entity: &str, id: impl fmt::Display) -> Self {
        Self::new(ErrorCode::NotFound, format!("{entity} not found"))
            .with_detail("entity", Value::String(entity.to_owned()))
            .with_detail("id", Value::String(id.to_string()))
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }

    pub fn ambiguous(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Ambiguous, message)
    }

    pub fn invalid_transition(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidTransition, message)
    }

    pub fn storage(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Storage, message)
    }

    pub fn migration_required(db_path: &Path, found: i64, required: i64) -> Self {
        Self::new(
            ErrorCode::MigrationRequired,
            "database schema is older than this binary; only an explicit write path migrates it",
        )
        .with_detail("db_path", path_detail(db_path))
        .with_detail("found_version", json!(found))
        .with_detail("required_version", json!(required))
        .with_next_action(
            "write-path",
            "run an explicit write command (for example `olor repo register`) to migrate",
        )
    }

    pub fn schema_too_new(db_path: &Path, found: i64, supported: i64) -> Self {
        Self::new(
            ErrorCode::SchemaTooNew,
            "database schema is newer than this binary supports",
        )
        .with_detail("db_path", path_detail(db_path))
        .with_detail("found_version", json!(found))
        .with_detail("supported_version", json!(supported))
        .with_next_action(
            "upgrade",
            "upgrade the olor binary to a version that supports this schema",
        )
    }

    pub fn invalid_persisted_data(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidPersistedData, message)
    }

    pub fn not_implemented(operation: &str) -> Self {
        Self::new(
            ErrorCode::NotImplemented,
            format!("operation `{operation}` is not implemented in this milestone"),
        )
        .with_detail("operation", Value::String(operation.to_owned()))
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    /// Idempotency-key reuse where the stored request bytes differ.
    pub fn idempotency_conflict(
        key: &str,
        stored_operation: &str,
        requested_operation: &str,
    ) -> Self {
        Self::new(
            ErrorCode::Conflict,
            "idempotency key was already used with a different request",
        )
        .with_detail("idempotency_key", Value::String(key.to_owned()))
        .with_detail(
            "stored_operation",
            Value::String(stored_operation.to_owned()),
        )
        .with_detail(
            "requested_operation",
            Value::String(requested_operation.to_owned()),
        )
        .with_next_action(
            "new-key",
            "retry the new intent with a fresh --idempotency-key",
        )
    }
}

fn path_detail(path: &Path) -> Value {
    Value::String(path.display().to_string())
}

impl fmt::Display for OlorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code.as_str(), self.message)?;
        if !self.details.is_empty() {
            write!(f, " ({})", Value::Object(self.details.clone()))?;
        }
        Ok(())
    }
}

impl std::error::Error for OlorError {}

impl Serialize for OlorError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("OlorError", 4)?;
        state.serialize_field("code", &self.code)?;
        state.serialize_field("message", &self.message)?;
        state.serialize_field("details", &self.details)?;
        state.serialize_field("next_actions", &self.next_actions)?;
        state.end()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_map_to_frozen_exit_codes() {
        assert_eq!(ErrorCode::Usage.exit_code(), 2);
        assert_eq!(ErrorCode::NotFound.exit_code(), 3);
        assert_eq!(ErrorCode::Conflict.exit_code(), 4);
        assert_eq!(ErrorCode::Ambiguous.exit_code(), 4);
        assert_eq!(ErrorCode::InvalidTransition.exit_code(), 5);
        assert_eq!(ErrorCode::Storage.exit_code(), 6);
        assert_eq!(ErrorCode::MigrationRequired.exit_code(), 6);
        assert_eq!(ErrorCode::SchemaTooNew.exit_code(), 6);
        assert_eq!(ErrorCode::InvalidPersistedData.exit_code(), 6);
        assert_eq!(ErrorCode::NotImplemented.exit_code(), 7);
        assert_eq!(ErrorCode::Internal.exit_code(), 8);
        assert_ne!(ErrorCode::NotImplemented.exit_code(), 0);
    }

    #[test]
    fn error_serializes_as_structured_body_with_stable_keys() {
        let error = OlorError::storage("could not open database")
            .with_detail("db_path", json!("/tmp/olorin.sqlite3"))
            .with_next_action(
                "check-permissions",
                "verify the state directory is readable",
            );

        let value = serde_json::to_value(&error).expect("error must serialize");
        assert_eq!(value["code"], json!("storage"));
        assert_eq!(value["message"], json!("could not open database"));
        assert_eq!(value["details"]["db_path"], json!("/tmp/olorin.sqlite3"));
        assert_eq!(value["next_actions"][0]["code"], json!("check-permissions"));
        assert!(value["next_actions"][0]["hint"].is_string());
    }

    #[test]
    fn error_details_and_next_actions_are_always_present() {
        let value = serde_json::to_value(OlorError::internal("boom")).expect("serializes");
        assert_eq!(value["details"], json!({}));
        assert_eq!(value["next_actions"], json!([]));
        assert_eq!(value["code"], json!("internal"));
    }

    #[test]
    fn idempotency_conflict_reports_key_and_operations() {
        let error = OlorError::idempotency_conflict("k-1", "repo.register", "worktree.register");
        assert_eq!(error.code(), ErrorCode::Conflict);
        assert_eq!(error.details()["idempotency_key"], json!("k-1"));
        assert_eq!(error.details()["stored_operation"], json!("repo.register"));
        assert_eq!(
            error.details()["requested_operation"],
            json!("worktree.register")
        );
    }

    #[test]
    fn migration_errors_carry_schema_numbers() {
        let error = OlorError::migration_required(Path::new("/tmp/db.sqlite3"), 0, 1);
        assert_eq!(error.code(), ErrorCode::MigrationRequired);
        assert_eq!(error.details()["found_version"], json!(0));
        assert_eq!(error.details()["required_version"], json!(1));
    }
}
