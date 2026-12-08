//! Raw-exit and Olorin `custom-json` adapters, plus the typed `--formal-meta`
//! sidecar parser.
//!
//! Raw exit is the only dialect without a report: the caller supplies the exit
//! status observed from the tool, and the verifier definition maps it through
//! `success_exit_codes`. A missing exit status is never a success.
//!
//! `custom-json` is the versioned envelope for producers that are not one of
//! the standard tools. `schema_version` gates the shape; every enum is closed;
//! an unknown version or enum value is `unsupported`, never a pass.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::VerificationClass;
use crate::error::OlorError;
use crate::verify::normalize::FormalMetadata;
use crate::verify::normalize::{
    DiagnosticSeverity, NormalizedDiagnostic, NormalizedOutcome, NormalizedReport,
    RepoRelativePath, ReportDialect, ReportDraft,
};
use crate::verify::{MAX_FORMAL_SUMMARY_BYTES, MAX_SIDECAR_BYTES};

use super::{
    Diagnostics, ReportInput, Warnings, new_draft, oversize_guard, parse_json_unique, report_text,
};

/// Parse a raw exit status against the declared success codes.
pub(crate) fn parse_exit(
    exit_status: Option<i32>,
    success_exit_codes: &[i32],
    verification_class: VerificationClass,
) -> NormalizedReport {
    let mut draft = new_draft(ReportDialect::RawExit, verification_class, 0);
    let Some(exit_status) = exit_status else {
        draft.adapter_warnings = vec!["missing_exit_status".to_owned()];
        return draft.finalize();
    };
    let success = success_exit_codes.contains(&exit_status);
    draft.outcome = if success {
        NormalizedOutcome::Passed
    } else {
        NormalizedOutcome::Failed
    };
    draft.invocation_successful = Some(success);
    draft.complete = true;
    draft.empty_report = true;
    draft.finalize()
}

/// Parse one `custom-json` envelope.
pub(crate) fn parse_custom_json(input: ReportInput<'_>) -> NormalizedReport {
    let mut warnings = Warnings::default();
    if let Some(report) = oversize_guard(
        ReportDialect::CustomJson,
        input.verification_class,
        input.bytes,
        &mut warnings,
    ) {
        return report;
    }
    let mut draft = new_draft(
        ReportDialect::CustomJson,
        input.verification_class,
        input.bytes.len() as u64,
    );
    let Some(text) = report_text(input.bytes) else {
        warnings.push("not_utf8");
        return finish(
            draft,
            warnings,
            false,
            NormalizedOutcome::ExecutionError,
            None,
            Diagnostics::default(),
        );
    };
    let root = match parse_json_unique(text) {
        Ok(value) => value,
        Err(rejection) => {
            warnings.push(rejection.warning_code());
            return finish(
                draft,
                warnings,
                false,
                NormalizedOutcome::ExecutionError,
                None,
                Diagnostics::default(),
            );
        }
    };
    let Value::Object(root) = root else {
        warnings.push("custom_json_root_not_object");
        return finish(
            draft,
            warnings,
            false,
            NormalizedOutcome::ExecutionError,
            None,
            Diagnostics::default(),
        );
    };
    match root.get("schema_version").and_then(Value::as_u64) {
        Some(1) => {}
        Some(_) => {
            warnings.push("custom_json_unsupported_version");
            return finish(
                draft,
                warnings,
                false,
                NormalizedOutcome::Unsupported,
                None,
                Diagnostics::default(),
            );
        }
        None => {
            warnings.push("custom_json_missing_schema_version");
            return finish(
                draft,
                warnings,
                false,
                NormalizedOutcome::ExecutionError,
                None,
                Diagnostics::default(),
            );
        }
    }
    let Some(verification) = root.get("verification").and_then(Value::as_object) else {
        warnings.push("custom_json_missing_verification");
        return finish(
            draft,
            warnings,
            false,
            NormalizedOutcome::ExecutionError,
            None,
            Diagnostics::default(),
        );
    };
    let Some(outcome_text) = verification.get("outcome").and_then(Value::as_str) else {
        warnings.push("custom_json_missing_outcome");
        return finish(
            draft,
            warnings,
            false,
            NormalizedOutcome::ExecutionError,
            None,
            Diagnostics::default(),
        );
    };
    let outcome = match outcome_text {
        "passed" => NormalizedOutcome::Passed,
        "failed" => NormalizedOutcome::Failed,
        "execution_error" => NormalizedOutcome::ExecutionError,
        "timeout" => NormalizedOutcome::Timeout,
        "unsupported" => NormalizedOutcome::Unsupported,
        "skipped" => NormalizedOutcome::Skipped,
        _ => {
            warnings.push("custom_json_unknown_outcome");
            return finish(
                draft,
                warnings,
                false,
                NormalizedOutcome::Unsupported,
                None,
                Diagnostics::default(),
            );
        }
    };
    let complete = match verification.get("complete") {
        None => true,
        Some(Value::Bool(complete)) => *complete,
        Some(_) => {
            warnings.push("custom_json_complete_not_bool");
            false
        }
    };
    let invocation_successful = match verification.get("invocation_successful") {
        None => None,
        Some(Value::Bool(success)) => Some(*success),
        Some(_) => {
            warnings.push("custom_json_invocation_not_bool");
            None
        }
    };
    let producer = verification
        .get("producer")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let producer_version = verification
        .get("producer_version")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let exploration_complete = match verification.get("exploration_complete") {
        None => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(_) => {
            warnings.push("custom_json_exploration_not_bool");
            None
        }
    };
    let formal = match verification.get("formal") {
        None => None,
        Some(value) => match serde_json::from_value::<FormalMetadataFile>(value.clone()) {
            Ok(meta) => Some(meta.into_metadata()),
            Err(_) => {
                warnings.push("custom_json_invalid_formal");
                None
            }
        },
    };
    let mut diagnostics = Diagnostics::default();
    let mut diagnostics_present = false;
    if let Some(value) = root.get("diagnostics") {
        diagnostics_present = true;
        let Some(items) = value.as_array() else {
            warnings.push("custom_json_diagnostics_not_array");
            return finish(
                draft,
                warnings,
                false,
                NormalizedOutcome::ExecutionError,
                invocation_successful,
                Diagnostics::default(),
            );
        };
        for item in items {
            match diagnostic(item) {
                Ok(diagnostic) => diagnostics.push(diagnostic),
                Err(code) => warnings.push(code),
            }
        }
    }
    let mut complete = complete;
    let empty_report = match verification.get("empty_report") {
        None => diagnostics.len() == 0,
        Some(Value::Bool(empty)) => {
            if *empty && diagnostics_present && diagnostics.len() > 0 {
                warnings.push("custom_json_empty_report_contradiction");
                complete = false;
            }
            *empty
        }
        Some(_) => {
            warnings.push("custom_json_empty_report_not_bool");
            complete = false;
            diagnostics.len() == 0
        }
    };
    draft.producer = producer;
    draft.producer_version = producer_version;
    draft.exploration_complete = exploration_complete;
    draft.formal = formal;
    draft.empty_report = empty_report;
    finish(
        draft,
        warnings,
        complete,
        outcome,
        invocation_successful,
        diagnostics,
    )
}

fn diagnostic(value: &Value) -> Result<NormalizedDiagnostic, &'static str> {
    let Value::Object(object) = value else {
        return Err("custom_json_diagnostic_not_object");
    };
    let Some(message) = object.get("message").and_then(Value::as_str) else {
        return Err("custom_json_diagnostic_without_message");
    };
    let severity = match object.get("severity").and_then(Value::as_str) {
        None => DiagnosticSeverity::Warning,
        Some("error") => DiagnosticSeverity::Error,
        Some("warning") => DiagnosticSeverity::Warning,
        Some("note") => DiagnosticSeverity::Note,
        Some("none") => DiagnosticSeverity::None,
        Some(_) => return Err("custom_json_unknown_severity"),
    };
    let path = match object.get("path").and_then(Value::as_str) {
        None => None,
        Some(raw) => Some(RepoRelativePath::parse(raw).map_err(|_| "custom_json_invalid_path")?),
    };
    let coordinate = |name: &str| {
        object
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
    };
    Ok(NormalizedDiagnostic {
        rule: object
            .get("rule")
            .and_then(Value::as_str)
            .map(str::to_owned),
        path,
        start_line: coordinate("start_line"),
        start_column: coordinate("start_column"),
        end_line: coordinate("end_line"),
        end_column: coordinate("end_column"),
        message: message.to_owned(),
        severity,
        declared_identity: object
            .get("identity")
            .and_then(Value::as_str)
            .map(str::to_owned),
        partial_fingerprints: Default::default(),
    })
}

#[allow(clippy::too_many_arguments)]
fn finish(
    mut draft: ReportDraft,
    warnings: Warnings,
    complete: bool,
    outcome: NormalizedOutcome,
    invocation_successful: Option<bool>,
    diagnostics: Diagnostics,
) -> NormalizedReport {
    draft.complete = complete;
    draft.outcome = outcome;
    draft.invocation_successful = invocation_successful;
    draft.diagnostics = diagnostics.into_vec();
    draft.adapter_warnings = warnings.into_vec();
    draft.finalize()
}

/// Typed sidecar accepted by `--formal-meta`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FormalMetadataFile {
    #[serde(default)]
    summary: Option<String>,
    #[serde(default)]
    bounds: Option<Value>,
    #[serde(default)]
    assumptions: Vec<String>,
    #[serde(default)]
    counterexamples: Vec<String>,
}

impl FormalMetadataFile {
    fn into_metadata(self) -> FormalMetadata {
        FormalMetadata {
            summary: self.summary,
            bounds: self.bounds,
            assumptions: self.assumptions,
            counterexamples: self.counterexamples,
        }
    }
}

/// Why a `--formal-meta` sidecar was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FormalMetaError {
    pub(crate) reason: &'static str,
}

impl std::fmt::Display for FormalMetaError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.reason)
    }
}

impl std::error::Error for FormalMetaError {}

/// Parse the typed formal sidecar.
pub(crate) fn parse_formal_meta(bytes: &[u8]) -> Result<FormalMetadata, FormalMetaError> {
    if bytes.len() as u64 > MAX_SIDECAR_BYTES {
        return Err(FormalMetaError {
            reason: "max_sidecar_bytes",
        });
    }
    let text = report_text(bytes).ok_or(FormalMetaError { reason: "not_utf8" })?;
    let value = parse_json_unique(text).map_err(|rejection| FormalMetaError {
        reason: rejection.warning_code(),
    })?;
    let file: FormalMetadataFile = serde_json::from_value(value).map_err(|_| FormalMetaError {
        reason: "invalid_formal_meta",
    })?;
    let metadata = file.into_metadata();
    if metadata.byte_len() > MAX_FORMAL_SUMMARY_BYTES {
        return Err(FormalMetaError {
            reason: "max_formal_summary_bytes",
        });
    }
    Ok(metadata)
}

/// Parse a `--formal-meta` path or JSON text into typed metadata.
pub(crate) fn formal_meta_error(error: FormalMetaError) -> OlorError {
    OlorError::usage(format!("invalid --formal-meta: {}", error.reason))
        .with_detail("field", serde_json::json!("formal_meta"))
        .with_detail("reason", serde_json::json!(error.reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_exit_status_is_never_a_pass() {
        let report = parse_exit(None, &[0], VerificationClass::Command);
        assert!(!report.is_clean_success());
        assert!(!report.complete);
        let failed = parse_exit(Some(1), &[0], VerificationClass::Command);
        assert_eq!(failed.effective_outcome(), NormalizedOutcome::Failed);
        assert!(failed.complete);
        let passed = parse_exit(Some(0), &[0], VerificationClass::Command);
        assert!(passed.is_clean_success());
    }

    fn parse_custom(text: &str) -> NormalizedReport {
        parse_custom_json(ReportInput::new(
            text.as_bytes(),
            VerificationClass::BoundedCheck,
        ))
    }

    #[test]
    fn custom_json_version_and_outcome_are_closed() {
        for text in [
            r#"{"schema_version":2,"verification":{"outcome":"passed"}}"#,
            r#"{"schema_version":1,"verification":{"outcome":"maybe"}}"#,
            r#"{"schema_version":1}"#,
            r#"{"verification":{"outcome":"passed"}}"#,
        ] {
            let report = parse_custom(text);
            assert!(!report.is_clean_success(), "document {text}");
        }
    }

    #[test]
    fn custom_json_carries_typed_facts_and_bounded_diagnostics() {
        let report = parse_custom(
            r#"{"schema_version":1,
                "verification":{"outcome":"passed","complete":true,"producer":"solver","producer_version":"1.0","exploration_complete":true,"formal":{"summary":"ok","bounds":{"k":2},"assumptions":["a"],"counterexamples":[]}},
                "diagnostics":[{"rule":"R","path":"src/lib.rs","start_line":3,"message":"note","severity":"note","identity":"id-1"}]}"#,
        );
        assert!(report.complete, "{:?}", report.adapter_warnings);
        assert_eq!(report.producer.as_deref(), Some("solver"));
        assert_eq!(report.exploration_complete, Some(true));
        assert_eq!(report.counts.notes, 1);
        assert_eq!(
            report.diagnostics[0].declared_identity.as_deref(),
            Some("id-1")
        );
        assert_eq!(
            report.formal.as_ref().and_then(|f| f.summary.as_deref()),
            Some("ok")
        );
    }

    #[test]
    fn formal_meta_is_typed_and_bounded() {
        let meta = parse_formal_meta(
            br#"{"summary":"proved","bounds":{"n":3},"assumptions":["a"],"counterexamples":[]}"#,
        )
        .expect("valid sidecar");
        assert_eq!(meta.summary.as_deref(), Some("proved"));
        assert_eq!(
            parse_formal_meta(br#"{"unknown":1}"#).unwrap_err().reason,
            "invalid_formal_meta"
        );
        assert_eq!(
            parse_formal_meta(br#"{"summary":1}"#).unwrap_err().reason,
            "invalid_formal_meta"
        );
    }
}
