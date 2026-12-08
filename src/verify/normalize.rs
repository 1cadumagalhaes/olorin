//! Normalized observation facts shared by every adapter.
//!
//! [`NormalizedReport`] is the in-memory result of parsing one report: every
//! fact an adapter can establish stays its own field, and the shared caps of
//! [`super`] are applied exactly once, in [`ReportDraft::finalize`]. Keeping the
//! facts separate is what lets the policy predicate later say "the tool failed
//! but the observation is complete and fresh" or "the scan was clean but the
//! report was too large to trust".
//!
//! Diagnostics are memory only. They carry unfiltered rule text, messages and
//! SARIF `partialFingerprints`; none of that is ever written to a v7 row or
//! emitted in JSON — only the derived identity of [`super::identity`] may leave
//! this module.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

use crate::config::VerificationClass;

use super::{MAX_DIAGNOSTICS_PER_REPORT, MAX_FORMAL_SUMMARY_BYTES, MAX_REPORT_BYTES};

/// Terminal outcome of one observation, mirroring `verification_runs.outcome`.
///
/// The frozen enum has **no** `waived` member: a waiver is a policy result, not
/// a fabricated outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NormalizedOutcome {
    /// Complete observation whose tool reported success.
    Passed,
    /// Complete observation whose tool reported failure (that is not an error).
    Failed,
    /// The tool could not run or the report could not be framed/parsed.
    ExecutionError,
    /// The observation ran out of time.
    Timeout,
    /// The verifier or adapter does not support the requested observation.
    Unsupported,
    /// The observation was skipped by an explicit decision.
    Skipped,
}

impl NormalizedOutcome {
    /// Exact `verification_runs.outcome` member.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::ExecutionError => "execution_error",
            Self::Timeout => "timeout",
            Self::Unsupported => "unsupported",
            Self::Skipped => "skipped",
        }
    }

    /// Whether this outcome claims success.
    pub const fn is_success_claim(self) -> bool {
        matches!(self, Self::Passed)
    }
}

impl fmt::Display for NormalizedOutcome {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Report protocol the facts came from (the "dialect" of the observation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportDialect {
    /// No machine report: an exit status compared with `success_exit_codes`.
    RawExit,
    /// SARIF 2.1.0 (+ Errata 01).
    Sarif21,
    /// `cargo --message-format json` NDJSON.
    CargoJson,
    /// `go test -json` NDJSON.
    GoTestJson,
    /// Common JUnit XML subset.
    JunitXml,
    /// Olorin's own versioned `custom-json` envelope.
    CustomJson,
}

impl ReportDialect {
    /// Stable lowercase dialect name used in messages and tests.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RawExit => "raw_exit",
            Self::Sarif21 => "sarif_21",
            Self::CargoJson => "cargo_json",
            Self::GoTestJson => "go_test_json",
            Self::JunitXml => "junit_xml",
            Self::CustomJson => "custom_json",
        }
    }

    /// Whether the dialect carries an invocation-truth signal that a clean
    /// observation must state explicitly.
    ///
    /// SARIF must say `executionSuccessful=true`, Cargo/Go must reach a terminal
    /// success and a raw exit must map through the definition. A JUnit document
    /// or a `custom-json` envelope has no invocation signal, so `None` is the
    /// honest value there rather than a reason to distrust a clean document.
    pub const fn requires_explicit_invocation_success(self) -> bool {
        matches!(
            self,
            Self::RawExit | Self::Sarif21 | Self::CargoJson | Self::GoTestJson
        )
    }
}

impl fmt::Display for ReportDialect {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Severity of one diagnostic, as far as counts are concerned.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DiagnosticSeverity {
    /// Counted in `verification_runs.errors`.
    Error,
    /// Counted in `verification_runs.warnings`.
    Warning,
    /// Counted in `verification_runs.notes`.
    Note,
    /// Reported but counted nowhere (SARIF `level: "none"`).
    #[default]
    None,
}

/// The three diagnostic counters stored on a run row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiagnosticCounts {
    /// `verification_runs.errors`.
    pub errors: u64,
    /// `verification_runs.warnings`.
    pub warnings: u64,
    /// `verification_runs.notes`.
    pub notes: u64,
}

impl DiagnosticCounts {
    /// All counters at zero.
    pub const ZERO: Self = Self {
        errors: 0,
        warnings: 0,
        notes: 0,
    };

    /// Sum of all three counters.
    pub const fn total(&self) -> u64 {
        self.errors + self.warnings + self.notes
    }

    /// Count one diagnostic by severity.
    pub fn add(&mut self, severity: DiagnosticSeverity) {
        match severity {
            DiagnosticSeverity::Error => self.errors += 1,
            DiagnosticSeverity::Warning => self.warnings += 1,
            DiagnosticSeverity::Note => self.notes += 1,
            DiagnosticSeverity::None => {}
        }
    }

    /// Count every diagnostic the report supplied, including those dropped from
    /// the in-memory vector by [`MAX_DIAGNOSTICS_PER_REPORT`]: the counters
    /// describe the report, not the retained sample.
    pub fn from_diagnostics(diagnostics: &[NormalizedDiagnostic]) -> Self {
        let mut counts = Self::ZERO;
        for diagnostic in diagnostics {
            counts.add(diagnostic.severity);
        }
        counts
    }
}

/// Which shared ceiling of [`super`] the report hit.
///
/// Any hit makes the observation incomplete: a capped report can never be a
/// clean success, never seed a baseline and never satisfy a blocking rule.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapFlags {
    /// The report (or sidecar) exceeded [`MAX_REPORT_BYTES`].
    pub report_bytes: bool,
    /// The report supplied more than [`MAX_DIAGNOSTICS_PER_REPORT`] diagnostics.
    pub diagnostics: bool,
    /// The formal metadata exceeded [`MAX_FORMAL_SUMMARY_BYTES`].
    pub formal_summary: bool,
}

impl CapFlags {
    /// Whether any ceiling was hit.
    pub const fn any(&self) -> bool {
        self.report_bytes || self.diagnostics || self.formal_summary
    }

    /// Stable identifier of the first hit ceiling, used in adapter warnings.
    pub const fn first_hit(&self) -> Option<&'static str> {
        if self.report_bytes {
            Some("max_report_bytes")
        } else if self.diagnostics {
            Some("max_diagnostics_per_report")
        } else if self.formal_summary {
            Some("max_formal_summary_bytes")
        } else {
            None
        }
    }
}

/// Bounded formal metadata of one observation.
///
/// Every field is a separate typed fact; the raw `bounds` value is kept as JSON
/// because a formal tool owns its own shape. The whole block is capped by
/// [`MAX_FORMAL_SUMMARY_BYTES`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FormalMetadata {
    /// Human-readable formal statement or outcome summary.
    pub summary: Option<String>,
    /// Typed bounds the observation was performed under.
    pub bounds: Option<Value>,
    /// Assumptions the observation depends on.
    pub assumptions: Vec<String>,
    /// Counterexamples the observation produced.
    pub counterexamples: Vec<String>,
}

impl FormalMetadata {
    /// Byte length of all formal statement text plus the serialized bounds.
    pub fn byte_len(&self) -> usize {
        self.summary.as_ref().map_or(0, String::len)
            + self
                .bounds
                .as_ref()
                .map_or(0, |bounds| bounds.to_string().len())
            + self.assumptions.iter().map(String::len).sum::<usize>()
            + self.counterexamples.iter().map(String::len).sum::<usize>()
    }

    /// Truncate to `cap` bytes at UTF-8 boundaries, dropping whole trailing
    /// assumptions/counterexamples first.
    ///
    /// Returns whether anything was dropped. A truncated block is always paired
    /// with `complete = false`, so the shortened text is never mistaken for a
    /// complete formal result.
    fn truncate_to(&mut self, cap: usize) -> bool {
        if self.byte_len() <= cap {
            return false;
        }
        if let Some(summary) = self.summary.as_mut() {
            truncate_utf8(summary, cap);
        }
        while self.byte_len() > cap && self.counterexamples.pop().is_some() {}
        while self.byte_len() > cap && self.assumptions.pop().is_some() {}
        if self.byte_len() > cap {
            self.bounds = None;
        }
        let over = self.byte_len().saturating_sub(cap);
        if over > 0
            && let Some(summary) = self.summary.as_mut()
        {
            let keep = summary.len().saturating_sub(over);
            truncate_utf8(summary, keep);
        }
        true
    }
}

fn truncate_utf8(text: &mut String, max_bytes: usize) {
    if max_bytes >= text.len() {
        return;
    }
    let mut boundary = max_bytes;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    text.truncate(boundary);
}

/// Why a reported path is not a usable repo-relative path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PathRejection {
    /// The path was empty.
    Empty,
    /// The path contained a control character (including NUL).
    ControlCharacter,
    /// The path used a backslash separator; report paths are always `/`.
    Backslash,
    /// The path was absolute (leading `/`).
    Absolute,
    /// The first component began with a Windows drive prefix.
    DrivePrefix,
    /// The path ended with a separator.
    TrailingSeparator,
    /// The path contained an empty component (`a//b`).
    EmptyComponent,
    /// The path contained a `.` component.
    CurrentComponent,
    /// The path contained a `..` component.
    ParentComponent,
}

impl PathRejection {
    /// Stable reason code, used in adapter warnings.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::ControlCharacter => "control_character",
            Self::Backslash => "backslash",
            Self::Absolute => "absolute",
            Self::DrivePrefix => "drive_prefix",
            Self::TrailingSeparator => "trailing_separator",
            Self::EmptyComponent => "empty_component",
            Self::CurrentComponent => "current_component",
            Self::ParentComponent => "parent_component",
        }
    }
}

impl fmt::Display for PathRejection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl std::error::Error for PathRejection {}

/// A path that is safe to name in an Olorin row: repo-relative, `/`-separated,
/// with no `.`/`..`/empty components and no Windows drive prefix. Format
/// adapters must resolve or reject URI schemes before constructing this type.
///
/// Normalisation is lexical only, never touches the filesystem, and never folds
/// case or Unicode: `src/Ä.rs` and `src/ä.rs` stay distinct, exactly as the
/// fingerprint contract requires. A single leading `./` is removed so
/// `./src/lib.rs` and `src/lib.rs` normalise to the same identity.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepoRelativePath(String);

impl RepoRelativePath {
    /// Normalise one reported path, or explain why it is unusable.
    pub fn parse(raw: &str) -> Result<Self, PathRejection> {
        if raw.is_empty() {
            return Err(PathRejection::Empty);
        }
        if raw.chars().any(char::is_control) {
            return Err(PathRejection::ControlCharacter);
        }
        if raw.contains('\\') {
            return Err(PathRejection::Backslash);
        }
        if raw.starts_with('/') {
            return Err(PathRejection::Absolute);
        }
        if raw.ends_with('/') {
            return Err(PathRejection::TrailingSeparator);
        }
        let normalized = raw.strip_prefix("./").unwrap_or(raw);
        let mut components = normalized.split('/');
        let first = components.next().unwrap_or_default();
        if first
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphabetic)
            && first.as_bytes().get(1) == Some(&b':')
        {
            return Err(PathRejection::DrivePrefix);
        }
        for component in std::iter::once(first).chain(components) {
            match component {
                "" => return Err(PathRejection::EmptyComponent),
                "." => return Err(PathRejection::CurrentComponent),
                ".." => return Err(PathRejection::ParentComponent),
                _ => {}
            }
        }
        Ok(Self(normalized.to_owned()))
    }

    /// The normalised path text.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RepoRelativePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// One diagnostic, as parsed from a report.
///
/// Memory only: `message`, `declared_identity` and `partial_fingerprints` are
/// raw report text and never reach a v7 row or JSON output.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NormalizedDiagnostic {
    /// Rule or check identifier the tool assigned.
    pub rule: Option<String>,
    /// Normalized repo-relative location, when the report carried a usable one.
    pub path: Option<RepoRelativePath>,
    /// Inclusive start line.
    pub start_line: Option<u32>,
    /// Start column.
    pub start_column: Option<u32>,
    /// Inclusive end line.
    pub end_line: Option<u32>,
    /// End column.
    pub end_column: Option<u32>,
    /// Diagnostic message, verbatim.
    pub message: String,
    /// Severity driving the three counters.
    pub severity: DiagnosticSeverity,
    /// Explicit stable identity supplied by the verifier (`custom_json` only).
    pub declared_identity: Option<String>,
    /// SARIF `partialFingerprints`, sorted by name so order never matters.
    pub partial_fingerprints: BTreeMap<String, String>,
}

/// Everything an adapter established before the shared caps are applied.
///
/// [`ReportDraft::finalize`] is the only place a cap is enforced, so an adapter
/// cannot forget one and cannot quietly promote an incomplete report.
#[derive(Debug, Clone, PartialEq)]
pub struct ReportDraft {
    /// Report dialect the facts were parsed from.
    pub dialect: ReportDialect,
    /// Producer name the report named (SARIF `tool.driver.name`).
    pub producer: Option<String>,
    /// Producer version the report named.
    pub producer_version: Option<String>,
    /// Verification class of the verifier that produced the report.
    pub verification_class: VerificationClass,
    /// Outcome the adapter observed.
    pub outcome: NormalizedOutcome,
    /// `executionSuccessful`/terminal-truth signal; `None` when the dialect has
    /// none. A clean success requires `Some(true)` whenever the dialect carries
    /// the signal (see [`ReportDialect::requires_explicit_invocation_success`]).
    pub invocation_successful: Option<bool>,
    /// Whether the adapter could frame and parse the report completely.
    pub complete: bool,
    /// Whether the report carried zero findings.
    pub empty_report: bool,
    /// `exploration_complete` when the formal dialect states it.
    pub exploration_complete: Option<bool>,
    /// Bounded formal metadata, when the dialect has any.
    pub formal: Option<FormalMetadata>,
    /// Bounded adapter warnings (caps, rejected paths, preserved unknowns).
    pub adapter_warnings: Vec<String>,
    /// Parsed diagnostics; truncated to the shared cap and never persisted.
    pub diagnostics: Vec<NormalizedDiagnostic>,
    /// Size in bytes of the report (or sidecar) these facts were parsed from.
    pub source_bytes: u64,
}

impl ReportDraft {
    /// Apply the shared caps and produce the normalized report.
    ///
    /// Any cap hit forces `complete = false`, which is what keeps a capped
    /// report from ever being a clean success.
    pub fn finalize(mut self) -> NormalizedReport {
        let mut caps = CapFlags::default();
        if self.source_bytes > MAX_REPORT_BYTES {
            caps.report_bytes = true;
        }
        let counts = DiagnosticCounts::from_diagnostics(&self.diagnostics);
        if self.diagnostics.len() > MAX_DIAGNOSTICS_PER_REPORT {
            caps.diagnostics = true;
            self.diagnostics.truncate(MAX_DIAGNOSTICS_PER_REPORT);
        }
        if let Some(formal) = self.formal.as_mut()
            && formal.truncate_to(MAX_FORMAL_SUMMARY_BYTES)
        {
            caps.formal_summary = true;
        }
        if let Some(hit) = caps.first_hit() {
            self.adapter_warnings.push(format!("cap hit: {hit}"));
        }
        let complete = self.complete && !caps.any();
        NormalizedReport {
            dialect: self.dialect,
            producer: self.producer,
            producer_version: self.producer_version,
            verification_class: self.verification_class,
            outcome: self.outcome,
            invocation_successful: self.invocation_successful,
            complete,
            empty_report: self.empty_report,
            exploration_complete: self.exploration_complete,
            counts,
            caps,
            formal: self.formal,
            adapter_warnings: self.adapter_warnings,
            diagnostics: self.diagnostics,
        }
    }
}

/// The normalized observation of one report, with every fact kept separate.
///
/// Not `Serialize` on purpose: the struct owns raw diagnostic text and
/// fingerprints, which must never be emitted in JSON.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedReport {
    /// Report dialect the facts were parsed from.
    pub dialect: ReportDialect,
    /// Producer name the report named.
    pub producer: Option<String>,
    /// Producer version the report named.
    pub producer_version: Option<String>,
    /// Verification class of the verifier that produced the report.
    pub verification_class: VerificationClass,
    /// Outcome the adapter observed; see [`Self::effective_outcome`] for the
    /// value that may be persisted as `verification_runs.outcome`.
    pub outcome: NormalizedOutcome,
    /// Invocation truth signal; `None` when the dialect carries none.
    pub invocation_successful: Option<bool>,
    /// Complete AND uncapped framing and parse.
    pub complete: bool,
    /// The report carried zero findings.
    pub empty_report: bool,
    /// `exploration_complete`, when the formal dialect states it.
    pub exploration_complete: Option<bool>,
    /// Diagnostic counters of the whole report.
    pub counts: DiagnosticCounts,
    /// Which shared ceiling was hit, if any.
    pub caps: CapFlags,
    /// Bounded formal metadata.
    pub formal: Option<FormalMetadata>,
    /// Adapter warnings (bounded by the adapter).
    pub adapter_warnings: Vec<String>,
    /// Diagnostics, memory only; never stored in a v7 row and never emitted.
    pub diagnostics: Vec<NormalizedDiagnostic>,
}

impl NormalizedReport {
    /// A clean success: the tool passed, the observation is complete, the
    /// invocation was not reported as unsuccessful and no cap was hit.
    ///
    /// A dialect that carries an invocation-truth signal must state success
    /// explicitly; `None` is only acceptable where the dialect has no signal.
    pub fn is_clean_success(&self) -> bool {
        self.outcome.is_success_claim()
            && self.complete
            && !self.caps.any()
            && self.invocation_is_clean()
    }

    /// Whether the invocation truth permits a clean success.
    fn invocation_is_clean(&self) -> bool {
        match self.invocation_successful {
            Some(successful) => successful,
            None => !self.dialect.requires_explicit_invocation_success(),
        }
    }

    /// The outcome that may be persisted as `verification_runs.outcome`.
    ///
    /// A success claim is only preserved when [`Self::is_clean_success`] holds;
    /// a capped or incomplete "pass" is an execution error, and an explicitly
    /// unsuccessful invocation is a failure. Other outcomes are never rewritten,
    /// so a complete failing run stays `failed`.
    pub fn effective_outcome(&self) -> NormalizedOutcome {
        if self.is_clean_success() {
            return NormalizedOutcome::Passed;
        }
        if self.outcome.is_success_claim() {
            return if self.invocation_successful == Some(false) {
                NormalizedOutcome::Failed
            } else {
                NormalizedOutcome::ExecutionError
            };
        }
        self.outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(dialect: ReportDialect, outcome: NormalizedOutcome, complete: bool) -> ReportDraft {
        ReportDraft {
            dialect,
            producer: Some("demo-tool".to_owned()),
            producer_version: Some("1.2.3".to_owned()),
            verification_class: VerificationClass::Command,
            outcome,
            invocation_successful: Some(true),
            complete,
            empty_report: true,
            exploration_complete: None,
            formal: None,
            adapter_warnings: Vec::new(),
            diagnostics: Vec::new(),
            source_bytes: 128,
        }
    }

    #[test]
    fn clean_report_preserves_every_fact_separately() {
        let report = draft(ReportDialect::Sarif21, NormalizedOutcome::Passed, true).finalize();

        assert!(report.is_clean_success());
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Passed);
        assert_eq!(report.counts, DiagnosticCounts::ZERO);
        assert!(report.empty_report);
        assert!(report.complete);
        assert!(!report.caps.any());
        assert_eq!(report.verification_class, VerificationClass::Command);
        assert_eq!(report.producer.as_deref(), Some("demo-tool"));
        assert_eq!(report.producer_version.as_deref(), Some("1.2.3"));
        assert!(report.adapter_warnings.is_empty());
    }

    #[test]
    fn complete_failing_run_is_not_a_clean_success_but_stays_failed() {
        let mut source = draft(ReportDialect::CargoJson, NormalizedOutcome::Failed, true);
        source.invocation_successful = Some(false);
        let report = source.finalize();

        assert!(report.complete);
        assert!(!report.is_clean_success());
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Failed);
    }

    #[test]
    fn dialect_without_an_invocation_signal_can_produce_a_clean_success() {
        let mut silent = draft(ReportDialect::JunitXml, NormalizedOutcome::Passed, true);
        silent.invocation_successful = None;
        let report = silent.finalize();

        // A JUnit document has no terminal-truth field: absence of an invocation
        // signal is not distrust, so a complete clean document stays clean.
        assert!(!report.dialect.requires_explicit_invocation_success());
        assert!(report.complete);
        assert!(report.is_clean_success());
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Passed);
    }

    #[test]
    fn dialect_with_an_invocation_signal_requires_explicit_success() {
        for dialect in [
            ReportDialect::Sarif21,
            ReportDialect::CargoJson,
            ReportDialect::GoTestJson,
            ReportDialect::RawExit,
        ] {
            let mut silent = draft(dialect, NormalizedOutcome::Passed, true);
            silent.invocation_successful = None;
            let report = silent.finalize();

            assert!(report.dialect.requires_explicit_invocation_success());
            assert!(report.complete);
            assert!(!report.is_clean_success(), "dialect {dialect}");
            assert_eq!(
                report.effective_outcome(),
                NormalizedOutcome::ExecutionError,
                "dialect {dialect}"
            );
        }
    }

    #[test]
    fn explicit_invocation_failure_turns_a_pass_claim_into_a_failure() {
        let mut source = draft(ReportDialect::Sarif21, NormalizedOutcome::Passed, true);
        source.invocation_successful = Some(false);
        let report = source.finalize();

        assert!(!report.is_clean_success());
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Failed);
    }

    #[test]
    fn report_byte_cap_invalidates_the_observation() {
        let mut source = draft(ReportDialect::Sarif21, NormalizedOutcome::Passed, true);
        source.source_bytes = MAX_REPORT_BYTES + 1;
        let report = source.finalize();

        assert!(report.caps.report_bytes);
        assert_eq!(report.caps.first_hit(), Some("max_report_bytes"));
        assert!(!report.complete);
        assert!(!report.is_clean_success());
        assert_eq!(
            report.effective_outcome(),
            NormalizedOutcome::ExecutionError
        );
        assert_eq!(report.adapter_warnings, vec!["cap hit: max_report_bytes"]);
    }

    #[test]
    fn report_byte_cap_keeps_a_failed_outcome_failed() {
        let mut source = draft(ReportDialect::Sarif21, NormalizedOutcome::Failed, true);
        source.source_bytes = MAX_REPORT_BYTES + 1;
        let report = source.finalize();

        assert!(report.caps.report_bytes);
        assert!(!report.complete);
        assert_eq!(report.effective_outcome(), NormalizedOutcome::Failed);
    }

    #[test]
    fn diagnostic_cap_truncates_and_invalidates() {
        let mut source = draft(ReportDialect::Sarif21, NormalizedOutcome::Passed, true);
        source.diagnostics = (0..=MAX_DIAGNOSTICS_PER_REPORT)
            .map(|index| NormalizedDiagnostic {
                rule: Some("rule".to_owned()),
                message: format!("finding {index}"),
                severity: DiagnosticSeverity::Warning,
                ..NormalizedDiagnostic::default()
            })
            .collect();
        let supplied = source.diagnostics.len();
        let report = source.finalize();

        assert!(report.caps.diagnostics);
        assert!(!report.complete);
        assert!(!report.is_clean_success());
        assert_eq!(report.diagnostics.len(), MAX_DIAGNOSTICS_PER_REPORT);
        // Counters describe the report that was supplied, not the retained sample.
        assert_eq!(report.counts.warnings, supplied as u64);
        assert_eq!(report.counts.total(), supplied as u64);
    }

    #[test]
    fn formal_summary_cap_truncates_at_a_character_boundary() {
        let mut source = draft(ReportDialect::CustomJson, NormalizedOutcome::Passed, true);
        source.formal = Some(FormalMetadata {
            summary: Some("ß".repeat(MAX_FORMAL_SUMMARY_BYTES)),
            bounds: Some(serde_json::json!({ "depth": 7 })),
            assumptions: vec!["a".repeat(1024)],
            counterexamples: vec!["c".repeat(1024)],
        });
        let report = source.finalize();

        assert!(report.caps.formal_summary);
        assert!(!report.complete);
        assert!(!report.is_clean_success());
        let formal = report.formal.expect("formal metadata is preserved");
        assert!(formal.byte_len() <= MAX_FORMAL_SUMMARY_BYTES);
        let summary = formal.summary.expect("summary is preserved");
        assert!(summary.len() <= MAX_FORMAL_SUMMARY_BYTES);
        assert!(summary.chars().all(|character| character == 'ß'));
        assert_eq!(formal.assumptions, Vec::<String>::new());
        assert_eq!(formal.counterexamples, Vec::<String>::new());
    }

    #[test]
    fn formal_bounds_alone_are_dropped_when_the_summary_cap_is_exceeded() {
        let mut source = draft(ReportDialect::CustomJson, NormalizedOutcome::Passed, true);
        source.formal = Some(FormalMetadata {
            summary: None,
            bounds: Some(serde_json::json!({
                "model": "x".repeat(MAX_FORMAL_SUMMARY_BYTES + 1)
            })),
            assumptions: Vec::new(),
            counterexamples: Vec::new(),
        });
        let report = source.finalize();

        assert!(report.caps.formal_summary);
        assert!(!report.complete);
        assert_eq!(
            report.formal.expect("formal facts remain present").bounds,
            None
        );
    }

    #[test]
    fn formal_metadata_under_the_cap_is_untouched() {
        let formal = FormalMetadata {
            summary: Some("checked 12 states".to_owned()),
            bounds: Some(serde_json::json!({ "depth": 3 })),
            assumptions: vec!["closed world".to_owned()],
            counterexamples: Vec::new(),
        };
        let mut source = draft(ReportDialect::CustomJson, NormalizedOutcome::Failed, true);
        source.formal = Some(formal.clone());
        let report = source.finalize();

        assert!(!report.caps.any());
        assert_eq!(report.formal, Some(formal));
        assert!(report.complete);
    }

    #[test]
    fn counts_split_by_severity_and_ignore_uncounted_levels() {
        let diagnostics = vec![
            NormalizedDiagnostic {
                severity: DiagnosticSeverity::Error,
                ..NormalizedDiagnostic::default()
            },
            NormalizedDiagnostic {
                severity: DiagnosticSeverity::Warning,
                ..NormalizedDiagnostic::default()
            },
            NormalizedDiagnostic {
                severity: DiagnosticSeverity::Note,
                ..NormalizedDiagnostic::default()
            },
            NormalizedDiagnostic {
                severity: DiagnosticSeverity::None,
                ..NormalizedDiagnostic::default()
            },
        ];
        let counts = DiagnosticCounts::from_diagnostics(&diagnostics);

        assert_eq!(counts.errors, 1);
        assert_eq!(counts.warnings, 1);
        assert_eq!(counts.notes, 1);
        assert_eq!(counts.total(), 3);
    }

    #[test]
    fn empty_report_flag_is_independent_of_completeness() {
        let mut source = draft(ReportDialect::CargoJson, NormalizedOutcome::Passed, true);
        source.empty_report = false;
        let report = source.finalize();

        assert!(!report.empty_report);
        assert!(report.complete);
        assert!(report.is_clean_success());
    }

    #[test]
    fn path_normalizes_a_single_leading_current_directory() {
        for raw in [
            "src/lib.rs",
            "./src/lib.rs",
            "a b/c.rs",
            "ünicode/файл.rs",
            "notes:v2.md",
        ] {
            let path = RepoRelativePath::parse(raw).expect(raw);
            assert!(!path.as_str().starts_with("./"));
            assert!(!path.as_str().starts_with('/'));
        }
        assert_eq!(
            RepoRelativePath::parse("./src/lib.rs"),
            RepoRelativePath::parse("src/lib.rs")
        );
        // No Unicode folding and no case folding: distinct paths stay distinct.
        assert_ne!(
            RepoRelativePath::parse("src/Ä.rs"),
            RepoRelativePath::parse("src/ä.rs")
        );
    }

    #[test]
    fn path_rejects_escapes_drives_and_ambiguous_forms() {
        let table = [
            ("", PathRejection::Empty),
            ("src//lib.rs", PathRejection::EmptyComponent),
            ("src/lib.rs/", PathRejection::TrailingSeparator),
            ("/etc/passwd", PathRejection::Absolute),
            ("src\\lib.rs", PathRejection::Backslash),
            ("C:/work/lib.rs", PathRejection::DrivePrefix),
            ("C:work/lib.rs", PathRejection::DrivePrefix),
            ("../outside.rs", PathRejection::ParentComponent),
            ("src/../../outside.rs", PathRejection::ParentComponent),
            ("src/./lib.rs", PathRejection::CurrentComponent),
            (".", PathRejection::CurrentComponent),
            ("src/lib\u{0}.rs", PathRejection::ControlCharacter),
            ("src/lib\n.rs", PathRejection::ControlCharacter),
        ];
        for (raw, expected) in table {
            assert_eq!(RepoRelativePath::parse(raw), Err(expected), "input {raw:?}");
            assert!(!expected.as_str().is_empty());
        }
    }
}
