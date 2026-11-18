//! JSON document contract at the CLI boundary.
//!
//! Every command emits exactly one JSON document on stdout:
//!
//! ```json
//! {"schema_version":1,"ok":true,"command":"status","result":{...}}
//! {"schema_version":1,"ok":false,"command":"repo.register","error":{...}}
//! ```
//!
//! `command` is the frozen dotted operation id; it is `null` only when argument
//! parsing failed before an operation was identified. Exit codes are the error
//! class mapping in [`crate::error::ErrorCode::exit_code`].

use serde::Serialize;

use crate::error::OlorError;

/// Version of the document envelope, independent of the database schema version.
pub const ENVELOPE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize)]
pub struct SuccessDocument<T: Serialize> {
    pub schema_version: u32,
    pub ok: bool,
    pub command: String,
    pub result: T,
}

impl<T: Serialize> SuccessDocument<T> {
    pub fn new(command: &str, result: T) -> Self {
        Self {
            schema_version: ENVELOPE_SCHEMA_VERSION,
            ok: true,
            command: command.to_owned(),
            result,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ErrorDocument {
    pub schema_version: u32,
    pub ok: bool,
    pub command: Option<String>,
    pub error: OlorError,
}

impl ErrorDocument {
    pub fn new(command: Option<&str>, error: OlorError) -> Self {
        Self {
            schema_version: ENVELOPE_SCHEMA_VERSION,
            ok: false,
            command: command.map(str::to_owned),
            error,
        }
    }

    pub fn exit_code(&self) -> u8 {
        self.error.exit_code()
    }
}

/// Render a document as a single compact JSON line.
pub fn render<T: Serialize>(document: &T) -> Result<String, OlorError> {
    serde_json::to_string(document)
        .map_err(|error| OlorError::internal(format!("failed to serialize JSON document: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ErrorCode;

    #[test]
    fn success_document_has_stable_envelope() {
        let document = SuccessDocument::new("status", serde_json::json!({"state": "ok"}));
        let value = serde_json::to_value(&document).expect("serializes");
        assert_eq!(
            value["schema_version"],
            serde_json::json!(ENVELOPE_SCHEMA_VERSION)
        );
        assert_eq!(value["ok"], serde_json::json!(true));
        assert_eq!(value["command"], serde_json::json!("status"));
        assert_eq!(value["result"]["state"], serde_json::json!("ok"));
        assert!(value.get("error").is_none());
    }

    #[test]
    fn error_document_has_stable_envelope_and_exit_code() {
        let document = ErrorDocument::new(
            Some("repo.register"),
            OlorError::not_implemented("repo.register"),
        );
        let value = serde_json::to_value(&document).expect("serializes");
        assert_eq!(
            value["schema_version"],
            serde_json::json!(ENVELOPE_SCHEMA_VERSION)
        );
        assert_eq!(value["ok"], serde_json::json!(false));
        assert_eq!(value["command"], serde_json::json!("repo.register"));
        assert_eq!(value["error"]["code"], serde_json::json!("not_implemented"));
        assert_eq!(document.exit_code(), ErrorCode::NotImplemented.exit_code());

        let unknown = ErrorDocument::new(None, OlorError::usage("unknown flag"));
        let value = serde_json::to_value(&unknown).expect("serializes");
        assert_eq!(value["command"], serde_json::Value::Null);
    }

    #[test]
    fn render_produces_one_compact_line() {
        let document = SuccessDocument::new("worktree.inspect", serde_json::json!({}));
        let rendered = render(&document).expect("renders");
        assert!(!rendered.contains('\n'));
        assert!(rendered.starts_with(r#"{"schema_version":1,"ok":true"#));
    }
}
