//! Common JUnit (`junit_xml`) adapter over the small, portable core subset.
//!
//! Accepted documents are well-formed XML whose root is `testsuites` or
//! `testsuite` and whose test cases are carried by `testcase` elements with
//! optional `failure`, `error` and `skipped` children. Everything else is
//! outside the frozen subset:
//!
//! * `DOCTYPE` is refused outright, because it is the only way to introduce an
//!   entity expansion in an otherwise flat report;
//! * malformed or truncated XML is incomplete;
//! * a suite that declares counts must agree with its own `<testcase>` children;
//! * a document with no test case at all is a complete, empty observation — the
//!   policy snapshot (not the adapter) decides whether an empty scan is allowed.

use std::collections::BTreeMap;

use quick_xml::Reader;
use quick_xml::events::Event;

use crate::verify::normalize::{
    DiagnosticSeverity, NormalizedDiagnostic, NormalizedOutcome, NormalizedReport, ReportDialect,
    ReportDraft,
};

use super::{Diagnostics, ReportInput, Warnings, new_draft, oversize_guard, report_text};

#[derive(Debug, Default)]
struct SuiteFacts {
    declared: BTreeMap<&'static str, u64>,
    tests: u64,
    failures: u64,
    errors: u64,
    skipped: u64,
}

/// Parse one JUnit document.
pub(crate) fn parse(input: ReportInput<'_>) -> NormalizedReport {
    let mut warnings = Warnings::default();
    if let Some(report) = oversize_guard(
        ReportDialect::JunitXml,
        input.verification_class,
        input.bytes,
        &mut warnings,
    ) {
        return report;
    }
    let draft = new_draft(
        ReportDialect::JunitXml,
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
            0,
            Diagnostics::default(),
        );
    };

    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<String> = Vec::new();
    let mut complete = true;
    let mut root_seen = false;
    let mut root_is_junit = false;
    let mut suites: Vec<SuiteFacts> = Vec::new();
    let mut current_test: Option<(String, String)> = None;
    let mut current_test_failed = false;
    let mut diagnostics = Diagnostics::default();
    let mut saw_document_end = false;

    loop {
        match reader.read_event() {
            Ok(Event::Eof) => {
                saw_document_end = true;
                break;
            }
            Ok(Event::DocType(_)) => {
                complete = false;
                warnings.push("junit_doctype_rejected");
                break;
            }
            Ok(Event::Start(element)) => {
                let name = local_name(element.name().as_ref());
                if stack.is_empty() {
                    root_seen = true;
                    root_is_junit = name == "testsuites" || name == "testsuite";
                    if !root_is_junit {
                        complete = false;
                        warnings.push("junit_unsupported_root");
                    }
                }
                enter_element(
                    &name,
                    &element,
                    &stack,
                    &mut suites,
                    &mut current_test,
                    &mut current_test_failed,
                    &mut diagnostics,
                    &mut warnings,
                    &mut complete,
                );
                stack.push(name);
            }
            Ok(Event::Empty(element)) => {
                let name = local_name(element.name().as_ref());
                if stack.is_empty() {
                    root_seen = true;
                    root_is_junit = name == "testsuites" || name == "testsuite";
                    if !root_is_junit {
                        complete = false;
                        warnings.push("junit_unsupported_root");
                    }
                }
                enter_element(
                    &name,
                    &element,
                    &stack,
                    &mut suites,
                    &mut current_test,
                    &mut current_test_failed,
                    &mut diagnostics,
                    &mut warnings,
                    &mut complete,
                );
                // An empty test case / suite is complete on its own.
                if current_test.is_some() && matches!(name.as_str(), "testcase") {
                    if current_test_failed {
                        // `failure` was an empty child already handled above.
                    }
                    current_test = None;
                }
            }
            Ok(Event::End(element)) => {
                let name = local_name(element.name().as_ref());
                match stack.pop() {
                    Some(open) if open == name => {}
                    _ => {
                        complete = false;
                        warnings.push("junit_unbalanced_elements");
                    }
                }
                if name == "testcase" {
                    if let Some((classname, test_name)) = current_test.take() {
                        let rule = if classname.is_empty() {
                            test_name
                        } else {
                            format!("{classname}#{test_name}")
                        };
                        if current_test_failed {
                            diagnostics.push(NormalizedDiagnostic {
                                rule: Some(rule),
                                message: "junit test case failed".to_owned(),
                                severity: DiagnosticSeverity::Error,
                                ..NormalizedDiagnostic::default()
                            });
                        }
                    } else {
                        complete = false;
                        warnings.push("junit_testcase_without_open_state");
                    }
                }
                if stack.is_empty() {
                    saw_document_end = true;
                }
            }
            Ok(Event::Text(_))
            | Ok(Event::CData(_))
            | Ok(Event::Comment(_))
            | Ok(Event::PI(_))
            | Ok(Event::Decl(_))
            | Ok(Event::GeneralRef(_)) => {}
            Err(_) => {
                complete = false;
                warnings.push("junit_malformed_xml");
                break;
            }
        }
    }

    if !saw_document_end || !stack.is_empty() {
        complete = false;
        warnings.push("junit_truncated");
    }
    if !root_seen {
        complete = false;
        warnings.push("junit_missing_root");
    }
    if !root_is_junit {
        complete = false;
    }
    check_declared_counts(&suites, &mut warnings, &mut complete);

    let failures: u64 = suites
        .iter()
        .map(|suite| suite.failures + suite.errors)
        .sum();
    let tests: u64 = suites.iter().map(|suite| suite.tests).sum();
    let outcome = if failures > 0 {
        NormalizedOutcome::Failed
    } else if complete {
        NormalizedOutcome::Passed
    } else {
        NormalizedOutcome::ExecutionError
    };
    finish(draft, warnings, complete, outcome, tests, diagnostics)
}

#[allow(clippy::too_many_arguments)]
fn enter_element(
    name: &str,
    element: &quick_xml::events::BytesStart<'_>,
    stack: &[String],
    suites: &mut Vec<SuiteFacts>,
    current_test: &mut Option<(String, String)>,
    current_test_failed: &mut bool,
    diagnostics: &mut Diagnostics,
    warnings: &mut Warnings,
    complete: &mut bool,
) {
    match name {
        "testsuites" => {}
        "testsuite" => {
            if !stack.is_empty() && stack.last().map(String::as_str) != Some("testsuites") {
                *complete = false;
                warnings.push("junit_suite_outside_testsuites");
            }
            suites.push(read_suite(element));
        }
        "testcase" => {
            if current_test.is_some() {
                *complete = false;
                warnings.push("junit_nested_testcase");
            }
            let attributes = attributes(element);
            *current_test = Some((
                attributes.get("classname").cloned().unwrap_or_default(),
                attributes.get("name").cloned().unwrap_or_default(),
            ));
            *current_test_failed = false;
            if let Some(suite) = suites.last_mut() {
                suite.tests += 1;
            } else {
                *complete = false;
                warnings.push("junit_testcase_outside_suite");
            }
        }
        "failure" | "error" => {
            if current_test.is_some() {
                if !*current_test_failed {
                    *current_test_failed = true;
                    if let Some(suite) = suites.last_mut() {
                        suite.failures += u64::from(name == "failure");
                        suite.errors += u64::from(name == "error");
                    }
                }
            } else if !stack.iter().any(|open| open == "testcase") {
                *complete = false;
                warnings.push("junit_outcome_outside_testcase");
            }
        }
        "skipped" => {
            if current_test.is_some()
                && let Some(suite) = suites.last_mut()
            {
                {
                    suite.skipped += 1;
                }
                diagnostics.push(NormalizedDiagnostic {
                    message: attributes(element)
                        .get("message")
                        .cloned()
                        .unwrap_or_else(|| "junit test case skipped".to_owned()),
                    severity: DiagnosticSeverity::Note,
                    ..NormalizedDiagnostic::default()
                });
            }
        }
        _ => {}
    }
}

fn read_suite(element: &quick_xml::events::BytesStart<'_>) -> SuiteFacts {
    let attributes = attributes(element);
    let declared = ["tests", "failures", "errors", "skipped"]
        .into_iter()
        .filter_map(|name| {
            attributes
                .get(name)
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(|value| (name, value))
        })
        .collect();
    SuiteFacts {
        declared,
        ..SuiteFacts::default()
    }
}

fn check_declared_counts(suites: &[SuiteFacts], warnings: &mut Warnings, complete: &mut bool) {
    for suite in suites {
        for (name, declared) in &suite.declared {
            let observed = match *name {
                "tests" => suite.tests,
                "failures" => suite.failures,
                "errors" => suite.errors,
                "skipped" => suite.skipped,
                _ => continue,
            };
            if *declared != observed {
                *complete = false;
                warnings.push("junit_declared_count_mismatch");
            }
        }
    }
}

fn attributes(element: &quick_xml::events::BytesStart<'_>) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for attribute in element.attributes().flatten() {
        let key = local_name(attribute.key.as_ref());
        let Ok(value) = attribute.unescape_value() else {
            continue;
        };
        map.insert(key, value.into_owned());
    }
    map
}

fn local_name(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    match text.rsplit_once(':') {
        Some((_, local)) => local.to_owned(),
        None => text.into_owned(),
    }
}

fn finish(
    mut draft: ReportDraft,
    warnings: Warnings,
    complete: bool,
    outcome: NormalizedOutcome,
    tests: u64,
    diagnostics: Diagnostics,
) -> NormalizedReport {
    draft.complete = complete;
    draft.outcome = outcome;
    draft.invocation_successful = None;
    draft.diagnostics = diagnostics.into_vec();
    draft.empty_report = tests == 0;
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
    fn a_consistent_clean_document_is_a_clean_success() {
        let report = parse_text(
            r#"<?xml version="1.0"?><testsuites tests="2" failures="0"><testsuite name="a" tests="2"><testcase classname="C" name="one"/><testcase classname="C" name="two"><skipped/></testcase></testsuite></testsuites>"#,
        );
        assert!(report.complete, "{:?}", report.adapter_warnings);
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Passed);
        assert_eq!(report.counts.notes, 1);
        assert!(!report.empty_report);
    }

    #[test]
    fn doctype_and_truncation_are_never_clean() {
        for text in [
            r#"<!DOCTYPE testsuite [<!ENTITY x "y">]><testsuite/>"#,
            r#"<testsuite><testcase name="one">"#,
            r#"<not-junit/>"#,
        ] {
            let report = parse_text(text);
            assert!(!report.is_clean_success(), "document {text}");
            assert!(!report.complete, "document {text}");
        }
    }

    #[test]
    fn declared_counts_must_match_the_document() {
        let report =
            parse_text(r#"<testsuite tests="2" failures="0"><testcase name="one"/></testsuite>"#);
        assert!(!report.complete);
        assert!(!report.is_clean_success());
    }

    #[test]
    fn failures_and_errors_are_complete_failures() {
        let report = parse_text(
            r#"<testsuite tests="1" failures="1"><testcase name="one"><failure type="AssertionError" message="boom"/></testcase></testsuite>"#,
        );
        assert!(report.complete, "{:?}", report.adapter_warnings);
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Failed);
        assert_eq!(report.counts.errors, 1);
    }

    #[test]
    fn an_empty_document_is_a_complete_empty_observation() {
        let report = parse_text(r#"<testsuite tests="0"/>"#);
        assert!(report.complete);
        assert!(report.empty_report);
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Passed);
    }
}
