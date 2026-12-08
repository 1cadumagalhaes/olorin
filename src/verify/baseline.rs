//! Append-only baseline seeding rules and the four-state diagnostic delta.
//!
//! Two separate decisions live here, both pure:
//!
//! * **seeding** — may one observed run become a baseline revision? The refusal
//!   predicate deliberately does *not* require zero findings or
//!   `policy_verdict = pass`: a complete diagnostic scan that reports legacy
//!   errors is exactly what a baseline exists to grandfather. It does require a
//!   complete, valid, successful observation with a verified artifact and, when
//!   the report is empty, that the policy permits an empty scan. Failed builds,
//!   truncated reports, execution errors, timeouts and unsupported observations
//!   can never seed.
//! * **delta** — how does a later complete report compare with the pinned
//!   baseline? Identities come from [`super::identity`]; `new`/`reintroduced`
//!   are only meaningful when the intervening history is complete and every
//!   identity is stable. Missing or identity-poor history fails closed:
//!   [`delta`] returns `None` and the policy reports `baseline_run_ineligible`.

use std::collections::BTreeSet;

use crate::models::{
    VerificationEligibility, VerificationOutcome, VerificationRunLifecycle, VerificationRunRecord,
};
use crate::verify::identity::{self, IdentityContext};
use crate::verify::normalize::NormalizedReport;
use crate::verify::policy::BaselineDelta;

/// The four-state comparison of one report against a baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct BaselineDiff {
    pub new: u64,
    pub reintroduced: u64,
    pub unchanged: u64,
    pub fixed: u64,
    /// Every identity needed by the comparison is producer-stated.
    pub stable_identity: bool,
}

impl BaselineDiff {
    /// Project the delta the policy predicate consumes.
    pub(crate) const fn policy_delta(self) -> BaselineDelta {
        BaselineDelta {
            new: self.new,
            reintroduced: self.reintroduced,
            stable_identity: self.stable_identity,
        }
    }
}

/// Why one run cannot seed a baseline revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BaselineRefusal {
    /// The run is not finished or is not a complete, valid, successful observation.
    RunIneligible,
    /// The report artifact is missing or did not verify.
    ArtifactUnavailable,
    /// The report is not a complete, successful framing of the artifact.
    ReportIneligible,
    /// An empty report cannot seed under this policy.
    EmptyScanNotPermitted,
}

impl BaselineRefusal {
    pub(crate) const fn reason(self) -> &'static str {
        match self {
            Self::RunIneligible => "baseline_run_ineligible",
            Self::ArtifactUnavailable => "baseline_artifact_unavailable",
            Self::ReportIneligible => "baseline_report_ineligible",
            Self::EmptyScanNotPermitted => "baseline_empty_scan_not_permitted",
        }
    }
}

/// Apply the seeding predicate to one persisted run and its verified report.
///
/// `report` is the parsed artifact (for dialects with no report, `None` is only
/// acceptable when the run carries no primary artifact; baseline seeding then
/// refuses because the predicate requires a verified artifact).
pub(crate) fn seeding_refusal(
    run: &VerificationRunRecord,
    report: Option<&NormalizedReport>,
    allow_empty_scan: bool,
) -> Result<(), BaselineRefusal> {
    if run.lifecycle != VerificationRunLifecycle::Finished
        || !run.complete
        || !run.scope_complete
        || run.eligibility != Some(VerificationEligibility::Valid)
        || run.outcome != Some(VerificationOutcome::Passed)
    {
        return Err(BaselineRefusal::RunIneligible);
    }
    if run.artifact.is_none() {
        return Err(BaselineRefusal::ArtifactUnavailable);
    }
    // A report with a terminal/invocation truth must say the tool succeeded;
    // a complete diagnostic scan may still carry findings.
    let Some(report) = report else {
        return Err(BaselineRefusal::ReportIneligible);
    };
    if !report.complete || !report.is_clean_success() {
        return Err(BaselineRefusal::ReportIneligible);
    }
    if report.empty_report && !allow_empty_scan {
        return Err(BaselineRefusal::EmptyScanNotPermitted);
    }
    Ok(())
}

/// The identity set of one report, plus whether every identity is stable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiagnosticSet {
    pub identities: BTreeSet<String>,
    pub stable: bool,
}

/// Derive the identity set of one report under its own producer facts.
pub(crate) fn diagnostic_set(
    report: &NormalizedReport,
    stable_identity_declared: bool,
) -> DiagnosticSet {
    let context = IdentityContext::from_report(report, stable_identity_declared);
    let mut identities = BTreeSet::new();
    let mut stable = true;
    for diagnostic in &report.diagnostics {
        match identity::identity_for(diagnostic, &context) {
            Some(identity) => {
                stable &= identity.is_stable();
                identities.insert(identity.key);
            }
            None => stable = false,
        }
    }
    DiagnosticSet { identities, stable }
}

/// Compare one report with a pinned baseline plus the complete intervening
/// successful history.
///
/// `history_known = false` (a missing, tampered or non-successful history) makes
/// the delta unavailable; the caller must then refuse with
/// `baseline_run_ineligible` instead of guessing `new`.
pub(crate) fn delta(
    current: &NormalizedReport,
    baseline: &NormalizedReport,
    intervening: &[NormalizedReport],
    stable_identity_declared: bool,
    history_known: bool,
) -> Option<BaselineDiff> {
    if !history_known || !current.complete || !baseline.complete {
        return None;
    }
    let current = diagnostic_set(current, stable_identity_declared);
    let baseline = diagnostic_set(baseline, stable_identity_declared);
    let mut stable = current.stable && baseline.stable;
    let mut seen = BTreeSet::new();
    for report in intervening {
        let set = diagnostic_set(report, stable_identity_declared);
        stable &= set.stable;
        seen.extend(set.identities);
    }

    let mut new = 0;
    let mut reintroduced = 0;
    let mut unchanged = 0;
    let mut fixed = 0;
    for identity in &current.identities {
        if baseline.identities.contains(identity) {
            unchanged += 1;
        } else if seen.contains(identity) {
            reintroduced += 1;
        } else {
            new += 1;
        }
    }
    for identity in &baseline.identities {
        if !current.identities.contains(identity) {
            fixed += 1;
        }
    }
    Some(BaselineDiff {
        new,
        reintroduced,
        unchanged,
        fixed,
        stable_identity: stable,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VerificationClass;
    use crate::verify::normalize::{
        DiagnosticSeverity, NormalizedDiagnostic, NormalizedOutcome, NormalizedReport,
        RepoRelativePath, ReportDialect, ReportDraft,
    };

    fn report(entries: &[(&str, &str, u32)]) -> NormalizedReport {
        let diagnostics: Vec<NormalizedDiagnostic> = entries
            .iter()
            .map(|(rule, path, line)| NormalizedDiagnostic {
                rule: Some((*rule).to_owned()),
                path: Some(RepoRelativePath::parse(path).expect("path")),
                start_line: Some(*line),
                message: "boom".to_owned(),
                severity: DiagnosticSeverity::Error,
                ..NormalizedDiagnostic::default()
            })
            .collect();
        ReportDraft {
            dialect: ReportDialect::Sarif21,
            producer: Some("scan".to_owned()),
            producer_version: Some("1".to_owned()),
            verification_class: VerificationClass::Command,
            outcome: NormalizedOutcome::Passed,
            invocation_successful: Some(true),
            complete: true,
            empty_report: diagnostics.is_empty(),
            exploration_complete: None,
            formal: None,
            adapter_warnings: Vec::new(),
            diagnostics,
            source_bytes: 1,
        }
        .finalize()
    }

    #[test]
    fn four_states_are_computed_from_stable_identities() {
        let baseline = report(&[
            ("R", "src/a.rs", 1),
            ("R", "src/b.rs", 2),
            ("R", "src/c.rs", 3),
            ("R", "src/d.rs", 4),
        ]);
        let current = report(&[
            ("R", "src/a.rs", 1),
            ("R", "src/b.rs", 2),
            ("R", "src/c.rs", 3),
            ("R", "src/new.rs", 5),
        ]);
        let diff = delta(&current, &baseline, &[], false, true).expect("delta");
        assert_eq!(diff.new, 1);
        assert_eq!(diff.fixed, 1);
        assert_eq!(diff.unchanged, 3);
        assert_eq!(diff.reintroduced, 0);
        // A rule+path+line identity is low confidence, so it can never drive a
        // blocking no-new-findings rule.
        assert!(!diff.stable_identity);
    }

    #[test]
    fn reintroduced_requires_intervening_history_and_unknown_history_fails_closed() {
        let baseline = report(&[("R", "src/a.rs", 1)]);
        let current = report(&[("R", "src/a.rs", 1), ("R", "src/b.rs", 2)]);
        let intervening = report(&[("R", "src/a.rs", 1), ("R", "src/b.rs", 2)]);
        let diff = delta(&current, &baseline, &[intervening], false, true).expect("delta");
        assert_eq!(diff.reintroduced, 1);
        assert_eq!(diff.new, 0);
        assert!(delta(&current, &baseline, &[], false, false).is_none());
    }
}
