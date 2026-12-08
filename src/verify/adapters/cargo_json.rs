//! `cargo --message-format json` (Cargo JSON) adapter.
//!
//! Cargo emits newline-delimited JSON: compiler diagnostics, build-script
//! execution records and exactly one terminal `build-finished` record. The
//! terminal record is the only invocation truth, so an absent, duplicated or
//! conflicting terminal can never be a clean observation. Unstructured bytes
//! (a leading `warning: ...`, a partial write, human output on stdout) also make
//! the framing incomplete: the stream is either fully framed machine output or
//! it is not trusted.

use serde_json::Value;

use crate::verify::normalize::{
    DiagnosticSeverity, NormalizedDiagnostic, NormalizedOutcome, NormalizedReport, ReportDialect,
    ReportDraft,
};

use super::{
    Diagnostics, Ndjson, ReportInput, Warnings, new_draft, oversize_guard, parse_json_unique,
    report_text,
};

/// Parse one Cargo JSON stream.
pub(crate) fn parse(input: ReportInput<'_>) -> NormalizedReport {
    let mut warnings = Warnings::default();
    if let Some(report) = oversize_guard(
        ReportDialect::CargoJson,
        input.verification_class,
        input.bytes,
        &mut warnings,
    ) {
        return report;
    }
    let draft = new_draft(
        ReportDialect::CargoJson,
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
    let stream = match Ndjson::new(text) {
        Ok(stream) => stream,
        Err(problem) => {
            warnings.push(problem.warning_code());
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

    let mut complete = true;
    let mut terminal: Option<bool> = None;
    let terminal_conflict = false;
    let mut diagnostics = Diagnostics::default();
    for line in stream.lines() {
        if line.trim().is_empty() {
            complete = false;
            warnings.push("cargo_blank_line");
            continue;
        }
        let value = match parse_json_unique(line) {
            Ok(value) => value,
            Err(rejection) => {
                complete = false;
                warnings.push(rejection.warning_code());
                warnings.push("cargo_unstructured_line");
                continue;
            }
        };
        let Value::Object(record) = value else {
            complete = false;
            warnings.push("cargo_record_not_object");
            continue;
        };
        match record.get("reason").and_then(Value::as_str) {
            Some("compiler-message") => {
                collect_message(&record, &mut diagnostics, &mut warnings, &mut complete)
            }
            Some("build-finished") => {
                let success = record.get("success").and_then(Value::as_bool);
                match (success, terminal) {
                    (Some(success), None) => terminal = Some(success),
                    (Some(_), Some(_)) => {
                        complete = false;
                        warnings.push("cargo_duplicate_build_finished");
                    }
                    (None, _) => {
                        complete = false;
                        warnings.push("cargo_build_finished_without_success");
                    }
                }
            }
            Some(_) => {}
            None => {
                complete = false;
                warnings.push("cargo_record_without_reason");
            }
        }
    }
    if terminal.is_none() && !terminal_conflict {
        complete = false;
        warnings.push("cargo_missing_build_finished");
    }
    let (outcome, invocation) = match terminal {
        Some(true) => (NormalizedOutcome::Passed, Some(true)),
        Some(false) => (NormalizedOutcome::Failed, Some(false)),
        None => (NormalizedOutcome::ExecutionError, None),
    };
    finish(draft, warnings, complete, outcome, invocation, diagnostics)
}

/// Record one compiler message as a diagnostic.
fn collect_message(
    record: &serde_json::Map<String, Value>,
    diagnostics: &mut Diagnostics,
    warnings: &mut Warnings,
    complete: &mut bool,
) {
    let Some(message) = record.get("message").and_then(Value::as_object) else {
        *complete = false;
        warnings.push("cargo_message_not_object");
        return;
    };
    let level = message.get("level").and_then(Value::as_str);
    let severity = match level {
        Some("error") | Some("error: internal compiler error") => DiagnosticSeverity::Error,
        Some("warning") | Some("failure-note") => DiagnosticSeverity::Warning,
        Some("note") | Some("help") => DiagnosticSeverity::Note,
        Some(_) => DiagnosticSeverity::None,
        None => {
            *complete = false;
            warnings.push("cargo_message_without_level");
            DiagnosticSeverity::None
        }
    };
    let Some(text) = message.get("message").and_then(Value::as_str) else {
        *complete = false;
        warnings.push("cargo_message_without_text");
        return;
    };
    let rule = message
        .get("code")
        .and_then(Value::as_object)
        .and_then(|code| code.get("code"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let (path, start_line, start_column, end_line, end_column) =
        first_span(message.get("spans")).unwrap_or((None, None, None, None, None));
    diagnostics.push(NormalizedDiagnostic {
        rule,
        path,
        start_line,
        start_column,
        end_line,
        end_column,
        message: text.to_owned(),
        severity,
        declared_identity: None,
        partial_fingerprints: Default::default(),
    });
}

type SpanFacts = (
    Option<crate::verify::normalize::RepoRelativePath>,
    Option<u32>,
    Option<u32>,
    Option<u32>,
    Option<u32>,
);

/// The first primary span, or the first span, as location facts.
fn first_span(spans: Option<&Value>) -> Option<SpanFacts> {
    let spans = spans?.as_array()?;
    let chosen = spans
        .iter()
        .find(|span| span.get("is_primary").and_then(Value::as_bool) == Some(true))
        .or_else(|| spans.first())?;
    let file = chosen.get("file_name").and_then(Value::as_str)?;
    let path = crate::verify::normalize::RepoRelativePath::parse(file).ok();
    let bound = |name: &str| {
        chosen
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
    };
    Some((
        path,
        bound("line_start"),
        bound("column_start"),
        bound("line_end"),
        bound("column_end"),
    ))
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
    draft.empty_report = draft.diagnostics.is_empty();
    draft.adapter_warnings = warnings.into_vec();
    draft.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VerificationClass;

    fn parse_text(text: &str) -> NormalizedReport {
        parse(ReportInput::new(
            text.as_bytes(),
            VerificationClass::Command,
        ))
    }

    #[test]
    fn successful_terminal_is_the_only_clean_signal() {
        let report = parse_text(
            "{\"reason\":\"compiler-artifact\",\"target\":{}}\n\
             {\"reason\":\"build-finished\",\"success\":true}\n",
        );
        assert!(report.is_clean_success());
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Passed);
        assert!(report.empty_report);
    }

    #[test]
    fn missing_duplicate_and_truncated_terminals_are_never_clean() {
        for text in [
            "{\"reason\":\"compiler-artifact\"}\n",
            "{\"reason\":\"build-finished\",\"success\":true}\n\
             {\"reason\":\"build-finished\",\"success\":true}\n",
            "{\"reason\":\"build-finished\",\"success\":true}",
            "warning: unused variable\n{\"reason\":\"build-finished\",\"success\":true}\n",
        ] {
            let report = parse_text(text);
            assert!(!report.is_clean_success(), "stream {text}");
            assert!(!report.complete, "stream {text}");
        }
    }

    #[test]
    fn failed_build_is_a_complete_failure_not_an_error() {
        let report = parse_text(
            "{\"reason\":\"compiler-message\",\"message\":{\"level\":\"error\",\"message\":\"bad\",\"code\":{\"code\":\"E1\"},\"spans\":[{\"file_name\":\"src/lib.rs\",\"line_start\":3,\"column_start\":1,\"line_end\":3,\"column_end\":4,\"is_primary\":true}]}}\n\
             {\"reason\":\"build-finished\",\"success\":false}\n",
        );
        assert!(report.complete);
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Failed);
        assert_eq!(report.counts.errors, 1);
        assert!(!report.empty_report);
        assert_eq!(
            report.diagnostics[0]
                .path
                .as_ref()
                .map(|path| path.as_str()),
            Some("src/lib.rs")
        );
    }
}
