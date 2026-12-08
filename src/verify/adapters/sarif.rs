//! SARIF 2.1.0 (+ Errata 01) adapter.
//!
//! Framing is deliberately strict, because a SARIF log is the most common way an
//! untrusted producer enters Olorin:
//!
//! * the document must be one JSON object with `version = "2.1.0"`;
//! * `runs` must be a non-empty array and every run must carry `results`;
//! * a clean observation requires every relevant invocation to state
//!   `executionSuccessful = true` — an absent invocation block is not trust;
//! * URIs must resolve inside the repository, and an unknown `uriBaseId` makes
//!   the report unframeable rather than silently dropping locations;
//! * `baselineState` is never read: a delta is Olorin's own computation, so a
//!   producer cannot declare a finding old by itself.
//!
//! Unknown properties are preserved by simply not rejecting them, and the
//! producer's own `partialFingerprints` are carried through to identity.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::verify::normalize::{
    DiagnosticSeverity, NormalizedDiagnostic, NormalizedOutcome, NormalizedReport, ReportDialect,
    ReportDraft,
};

use super::{
    Diagnostics, ReportInput, Warnings, new_draft, oversize_guard, parse_json_unique, report_text,
    resolve_uri,
};

/// The only `uriBaseId` this adapter can resolve from a report alone.
const SRCROOT: &str = "%SRCROOT%";

/// Parse one SARIF 2.1.0 log.
pub(crate) fn parse(input: ReportInput<'_>) -> NormalizedReport {
    let mut warnings = Warnings::default();
    if let Some(report) = oversize_guard(
        ReportDialect::Sarif21,
        input.verification_class,
        input.bytes,
        &mut warnings,
    ) {
        return report;
    }

    let mut draft = new_draft(
        ReportDialect::Sarif21,
        input.verification_class,
        input.bytes.len() as u64,
    );

    let Some(text) = report_text(input.bytes) else {
        warnings.push("not_utf8");
        return finish(draft, warnings, false, None, None, Diagnostics::default());
    };

    let root = match parse_json_unique(text) {
        Ok(value) => value,
        Err(rejection) => {
            warnings.push(rejection.warning_code());
            return finish(draft, warnings, false, None, None, Diagnostics::default());
        }
    };
    let Value::Object(root) = root else {
        warnings.push("sarif_root_not_object");
        return finish(draft, warnings, false, None, None, Diagnostics::default());
    };

    match root.get("version").and_then(Value::as_str) {
        Some("2.1.0") => {}
        _ => {
            warnings.push("sarif_version_unsupported");
            draft.outcome = NormalizedOutcome::Unsupported;
            return finish(draft, warnings, false, None, None, Diagnostics::default());
        }
    }

    let Some(Value::Array(runs)) = root.get("runs") else {
        warnings.push("sarif_missing_runs");
        return finish(draft, warnings, false, None, None, Diagnostics::default());
    };
    if runs.is_empty() {
        warnings.push("sarif_empty_runs");
        return finish(draft, warnings, false, None, None, Diagnostics::default());
    }

    let mut complete = true;
    let mut invocation = InvocationTruth::default();
    let mut diagnostics = Diagnostics::default();
    let mut producers: Vec<(Option<String>, Option<String>)> = Vec::with_capacity(runs.len());

    for run in runs {
        let Value::Object(run) = run else {
            complete = false;
            warnings.push("sarif_run_not_object");
            continue;
        };
        producers.push(driver_identity(run));
        read_invocations(run, &mut invocation, &mut warnings, &mut complete);
        match run.get("results") {
            Some(Value::Array(results)) => {
                for result in results {
                    collect_result(result, &mut diagnostics, &mut warnings, &mut complete);
                }
            }
            Some(_) => {
                complete = false;
                warnings.push("sarif_results_not_array");
            }
            None => {
                // A log without `results` cannot say "nothing found"; the
                // contract requires the producer to emit `results: []`.
                complete = false;
                warnings.push("sarif_missing_results");
            }
        }
    }

    let (producer, producer_version) = agreed_producer(producers, &mut warnings);
    let (outcome, invocation_successful) = invocation.resolve();
    finish(
        draft,
        warnings,
        complete,
        Some((
            outcome,
            Some((producer, producer_version, invocation_successful)),
        )),
        None,
        diagnostics,
    )
}

/// Invocation truth gathered from every run's `invocations[]`.
#[derive(Debug, Default)]
struct InvocationTruth {
    failed: bool,
    unknown: bool,
}

impl InvocationTruth {
    /// Outcome and invocation signal. Failure wins: it is the only observation
    /// that a later invocation cannot retract.
    fn resolve(&self) -> (NormalizedOutcome, Option<bool>) {
        if self.failed {
            (NormalizedOutcome::Failed, Some(false))
        } else if self.unknown {
            (NormalizedOutcome::ExecutionError, None)
        } else {
            (NormalizedOutcome::Passed, Some(true))
        }
    }
}

/// Read `invocations[].executionSuccessful` for one run.
fn read_invocations(
    run: &Map<String, Value>,
    invocation: &mut InvocationTruth,
    warnings: &mut Warnings,
    complete: &mut bool,
) {
    let Some(value) = run.get("invocations") else {
        *complete = false;
        warnings.push("sarif_missing_invocations");
        invocation.unknown = true;
        return;
    };
    let Value::Array(entries) = value else {
        *complete = false;
        warnings.push("sarif_invocations_not_array");
        invocation.unknown = true;
        return;
    };
    if entries.is_empty() {
        *complete = false;
        warnings.push("sarif_missing_invocations");
        invocation.unknown = true;
        return;
    }
    for entry in entries {
        let Value::Object(entry) = entry else {
            *complete = false;
            warnings.push("sarif_invocation_not_object");
            invocation.unknown = true;
            continue;
        };
        match entry.get("executionSuccessful").and_then(Value::as_bool) {
            Some(true) => {}
            Some(false) => invocation.failed = true,
            None => {
                *complete = false;
                warnings.push("sarif_invocation_without_execution_successful");
                invocation.unknown = true;
            }
        }
    }
}

/// Producer name and version named by `tool.driver`.
fn driver_identity(run: &Map<String, Value>) -> (Option<String>, Option<String>) {
    let driver = run
        .get("tool")
        .and_then(Value::as_object)
        .and_then(|tool| tool.get("driver"))
        .and_then(Value::as_object);
    let Some(driver) = driver else {
        return (None, None);
    };
    let name = driver
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let version = driver
        .get("version")
        .and_then(Value::as_str)
        .or_else(|| driver.get("semanticVersion").and_then(Value::as_str))
        .map(str::to_owned);
    (name, version)
}

/// Producer identity, kept only when every run agrees about it.
///
/// A report whose runs name different tools cannot be attributed to one
/// producer, and identity trust must not be granted on a guess.
fn agreed_producer(
    producers: Vec<(Option<String>, Option<String>)>,
    warnings: &mut Warnings,
) -> (Option<String>, Option<String>) {
    let Some((first, rest)) = producers.split_first() else {
        return (None, None);
    };
    if rest.iter().all(|other| other == first) {
        return first.clone();
    }
    warnings.push("sarif_conflicting_producers");
    (None, None)
}

/// Collect one `result`, keeping its rule, location and fingerprints.
fn collect_result(
    result: &Value,
    diagnostics: &mut Diagnostics,
    warnings: &mut Warnings,
    complete: &mut bool,
) {
    let Value::Object(result) = result else {
        *complete = false;
        warnings.push("sarif_result_not_object");
        return;
    };
    let severity = match result.get("level").and_then(Value::as_str) {
        None | Some("warning") => DiagnosticSeverity::Warning,
        Some("error") => DiagnosticSeverity::Error,
        Some("note") => DiagnosticSeverity::Note,
        Some("none") => DiagnosticSeverity::None,
        Some(_) => {
            warnings.push("sarif_unknown_level");
            DiagnosticSeverity::None
        }
    };
    let message = result
        .get("message")
        .and_then(Value::as_object)
        .and_then(|message| message.get("text"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let rule = result
        .get("ruleId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let partial_fingerprints = partial_fingerprints(result, warnings);
    let location = location_facts(result, warnings, complete);

    diagnostics.push(NormalizedDiagnostic {
        rule,
        path: location.path,
        start_line: location.start_line,
        start_column: location.start_column,
        end_line: location.end_line,
        end_column: location.end_column,
        message,
        severity,
        declared_identity: None,
        partial_fingerprints,
    });
}

/// Read `partialFingerprints` entries that are usable as an identity.
fn partial_fingerprints(
    result: &Map<String, Value>,
    warnings: &mut Warnings,
) -> BTreeMap<String, String> {
    let mut fingerprints = BTreeMap::new();
    let Some(Value::Object(entries)) = result.get("partialFingerprints") else {
        return fingerprints;
    };
    for (name, value) in entries {
        match value.as_str() {
            Some(value) => {
                fingerprints.insert(name.clone(), value.to_owned());
            }
            None => warnings.push("sarif_partial_fingerprint_not_string"),
        }
    }
    fingerprints
}

/// Location facts of one result; the first location is the relevant one.
#[derive(Debug, Default)]
struct LocationFacts {
    path: Option<crate::verify::normalize::RepoRelativePath>,
    start_line: Option<u32>,
    start_column: Option<u32>,
    end_line: Option<u32>,
    end_column: Option<u32>,
}

/// Read `locations[0].physicalLocation` into a repo-relative path plus region.
fn location_facts(
    result: &Map<String, Value>,
    warnings: &mut Warnings,
    complete: &mut bool,
) -> LocationFacts {
    let mut facts = LocationFacts::default();
    let Some(Value::Array(locations)) = result.get("locations") else {
        return facts;
    };
    let Some(Value::Object(location)) = locations.first() else {
        return facts;
    };
    let Some(physical) = location.get("physicalLocation").and_then(Value::as_object) else {
        return facts;
    };
    facts.path = artifact_path(physical, warnings, complete);
    if let Some(region) = physical.get("region").and_then(Value::as_object) {
        facts.start_line = coordinate(region, "startLine");
        facts.start_column = coordinate(region, "startColumn");
        facts.end_line = coordinate(region, "endLine");
        facts.end_column = coordinate(region, "endColumn");
    }
    facts
}

/// Resolve one `artifactLocation` into a repo-relative path.
fn artifact_path(
    physical: &Map<String, Value>,
    warnings: &mut Warnings,
    complete: &mut bool,
) -> Option<crate::verify::normalize::RepoRelativePath> {
    let artifact = physical
        .get("artifactLocation")
        .and_then(Value::as_object)?;
    match artifact.get("uriBaseId").and_then(Value::as_str) {
        None | Some(SRCROOT) => {}
        Some(_) => {
            // The base cannot be resolved from the report alone, so the whole
            // location is untrustworthy rather than merely pathless.
            *complete = false;
            warnings.push("sarif_unknown_uri_base");
            return None;
        }
    }
    let uri = artifact.get("uri").and_then(Value::as_str)?;
    match resolve_uri(uri) {
        Ok(path) => Some(path),
        Err(problem) => {
            // A URI the adapter cannot safely resolve makes the report
            // incomplete: an unlocatable finding is not a clean observation.
            *complete = false;
            warnings.push(problem.warning_code());
            None
        }
    }
}

/// One non-negative region coordinate, dropped when it does not fit a line.
fn coordinate(region: &Map<String, Value>, name: &str) -> Option<u32> {
    let value = region.get(name)?.as_u64()?;
    u32::try_from(value).ok()
}

/// Apply the collected facts and finalize through the shared caps.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn finish(
    mut draft: ReportDraft,
    warnings: Warnings,
    complete: bool,
    identity: Option<(
        NormalizedOutcome,
        Option<(Option<String>, Option<String>, Option<bool>)>,
    )>,
    invocation: Option<(NormalizedOutcome, Option<bool>)>,
    diagnostics: Diagnostics,
) -> NormalizedReport {
    draft.complete = complete;
    if let Some((outcome, producer_and_invocation)) = identity {
        draft.outcome = outcome;
        if let Some((producer, producer_version, invocation_successful)) = producer_and_invocation {
            draft.producer = producer;
            draft.producer_version = producer_version;
            draft.invocation_successful = invocation_successful;
        }
    }
    if let Some((outcome, invocation_successful)) = invocation {
        draft.outcome = outcome;
        draft.invocation_successful = invocation_successful;
    }
    draft.diagnostics = diagnostics.into_vec();
    draft.empty_report = draft.diagnostics.is_empty();
    draft.adapter_warnings = warnings.into_vec();
    draft.finalize()
}
