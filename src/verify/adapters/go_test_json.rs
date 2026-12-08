//! `go test -json` adapter.
//!
//! The stream is newline-delimited JSON with one terminal action
//! (`pass`/`fail`/`skip`) per `(Package, Test)` pair **and** per package
//! (`Test` absent). The contract requires every observed package and test to
//! reach a terminal: a stream that merely stops, contradicts itself or carries
//! unstructured noise is incomplete, never a clean pass.
//!
//! Package-level terminals decide invocation success; a failed test also makes
//! the observation `failed`. `skip` is a terminal, honest outcome, not a
//! failure.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::verify::normalize::{
    DiagnosticSeverity, NormalizedDiagnostic, NormalizedOutcome, NormalizedReport, ReportDialect,
    ReportDraft,
};

use super::{
    Diagnostics, Ndjson, ReportInput, Warnings, new_draft, oversize_guard, parse_json_unique,
    report_text,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Terminal {
    Pass,
    Fail,
    Skip,
}

impl Terminal {
    fn from_action(action: &str) -> Option<Self> {
        match action {
            "pass" => Some(Self::Pass),
            "fail" => Some(Self::Fail),
            "skip" => Some(Self::Skip),
            _ => None,
        }
    }
}

#[derive(Debug, Default)]
struct UnitState {
    terminal: Option<Terminal>,
    /// A contradictory duplicate (`pass` after `fail`, etc.) poisons the unit.
    contradictory: bool,
}

/// Parse one `go test -json` stream.
pub(crate) fn parse(input: ReportInput<'_>) -> NormalizedReport {
    let mut warnings = Warnings::default();
    if let Some(report) = oversize_guard(
        ReportDialect::GoTestJson,
        input.verification_class,
        input.bytes,
        &mut warnings,
    ) {
        return report;
    }
    let draft = new_draft(
        ReportDialect::GoTestJson,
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
    let mut units: BTreeMap<(String, Option<String>), UnitState> = BTreeMap::new();
    let mut packages: BTreeMap<String, UnitState> = BTreeMap::new();
    let mut diagnostics = Diagnostics::default();
    let mut records = 0usize;

    for line in stream.lines() {
        if line.trim().is_empty() {
            complete = false;
            warnings.push("go_blank_line");
            continue;
        }
        let value = match parse_json_unique(line) {
            Ok(value) => value,
            Err(rejection) => {
                complete = false;
                warnings.push(rejection.warning_code());
                warnings.push("go_unstructured_line");
                continue;
            }
        };
        let Value::Object(record) = value else {
            complete = false;
            warnings.push("go_record_not_object");
            continue;
        };
        records += 1;
        let Some(package) = record.get("Package").and_then(Value::as_str) else {
            complete = false;
            warnings.push("go_record_without_package");
            continue;
        };
        let Some(action) = record.get("Action").and_then(Value::as_str) else {
            complete = false;
            warnings.push("go_record_without_action");
            continue;
        };
        if action == "output" {
            continue;
        }
        let Some(terminal) = Terminal::from_action(action) else {
            // `run`, `pause`, `cont`, `start` and future actions are legal
            // progress records; they establish nothing by themselves.
            continue;
        };
        let test = record.get("Test").and_then(Value::as_str);
        let state = match test {
            Some(test) => units
                .entry((package.to_owned(), Some(test.to_owned())))
                .or_default(),
            None => packages.entry(package.to_owned()).or_default(),
        };
        if state.terminal.is_some() && state.terminal != Some(terminal) {
            state.contradictory = true;
            complete = false;
            warnings.push("go_contradictory_terminal");
        }
        state.terminal = Some(terminal);
        if terminal == Terminal::Fail {
            let name = test.unwrap_or(package);
            diagnostics.push(NormalizedDiagnostic {
                rule: Some(name.to_owned()),
                message: format!("go test terminal failure: {name}"),
                severity: DiagnosticSeverity::Error,
                ..NormalizedDiagnostic::default()
            });
        }
    }

    if records == 0 {
        complete = false;
        warnings.push("go_empty_stream");
    }
    for ((package, test), state) in &units {
        if state.terminal.is_none() || state.contradictory {
            complete = false;
            warnings.push("go_missing_test_terminal");
            let _ = (package, test);
        }
    }
    for (package, state) in &packages {
        if state.terminal.is_none() || state.contradictory {
            complete = false;
            warnings.push("go_missing_package_terminal");
            let _ = package;
        }
    }
    // A package the report mentions only through a test but never terminates is
    // already caught above; this additionally refuses a stream with tests but
    // no package records at all.
    if !units.is_empty() && packages.is_empty() {
        complete = false;
        warnings.push("go_missing_package_terminal");
    }

    let mut failed = false;
    let mut skipped = true;
    for state in packages.values() {
        match state.terminal {
            Some(Terminal::Fail) => failed = true,
            Some(Terminal::Pass) => skipped = false,
            Some(Terminal::Skip) | None => {}
        }
    }
    for state in units.values() {
        match state.terminal {
            Some(Terminal::Fail) => failed = true,
            Some(Terminal::Pass) => skipped = false,
            Some(Terminal::Skip) | None => {}
        }
    }
    let (outcome, invocation) = if failed {
        (NormalizedOutcome::Failed, Some(false))
    } else if packages.is_empty() || !complete {
        (NormalizedOutcome::ExecutionError, None)
    } else if skipped {
        (NormalizedOutcome::Skipped, Some(true))
    } else {
        (NormalizedOutcome::Passed, Some(true))
    };
    finish(draft, warnings, complete, outcome, invocation, diagnostics)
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
    fn every_package_and_test_terminal_is_required() {
        let report = parse_text(
            "{\"Action\":\"start\",\"Package\":\"example.com/a\"}\n\
             {\"Action\":\"run\",\"Package\":\"example.com/a\",\"Test\":\"TestOne\"}\n\
             {\"Action\":\"pass\",\"Package\":\"example.com/a\",\"Test\":\"TestOne\"}\n\
             {\"Action\":\"pass\",\"Package\":\"example.com/a\"}\n",
        );
        assert!(report.is_clean_success(), "{:?}", report.adapter_warnings);
        assert!(report.empty_report);
    }

    #[test]
    fn a_missing_package_terminal_is_incomplete_even_when_tests_pass() {
        let report = parse_text(
            "{\"Action\":\"run\",\"Package\":\"example.com/a\",\"Test\":\"TestOne\"}\n\
             {\"Action\":\"pass\",\"Package\":\"example.com/a\",\"Test\":\"TestOne\"}\n",
        );
        assert!(!report.complete);
        assert!(!report.is_clean_success());
    }

    #[test]
    fn a_failed_test_is_a_complete_failure_and_contradictions_are_incomplete() {
        let failed = parse_text(
            "{\"Action\":\"fail\",\"Package\":\"example.com/a\",\"Test\":\"TestOne\"}\n\
             {\"Action\":\"fail\",\"Package\":\"example.com/a\"}\n",
        );
        assert!(failed.complete);
        assert_eq!(failed.effective_outcome(), NormalizedOutcome::Failed);
        assert_eq!(failed.counts.errors, 2);

        let contradictory = parse_text(
            "{\"Action\":\"pass\",\"Package\":\"example.com/a\"}\n\
             {\"Action\":\"fail\",\"Package\":\"example.com/a\"}\n",
        );
        assert!(!contradictory.complete);
        assert!(!contradictory.is_clean_success());
    }
}
