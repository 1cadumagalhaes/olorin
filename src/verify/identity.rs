//! Stable diagnostic identity, with an honest confidence label.
//!
//! Identity decides whether two observations talk about the *same* finding.
//! It is derived from one diagnostic and follows a frozen precedence:
//!
//! 1. SARIF `partialFingerprints` — the tool's own stable identity, used as-is
//!    (sorted by name so declaration order never matters);
//! 2. an explicit identity supplied by the verifier, accepted **only** when the
//!    verifier declares `stable_identity = true` and the report names both a
//!    producer and a producer version;
//! 3. otherwise a `low_confidence` fallback over
//!    `rule + normalized path/range + message`.
//!
//! The confidence label is not decoration: a `low_confidence` identity is
//! advisory only and can never prove the absence of new findings for a blocking
//! `no_new_findings` baseline rule. That keeps a renamed file or a reworded
//! message from turning "I cannot tell" into a pass.
//!
//! Keys are fixed-length, ASCII and derived by SHA-256, so they are safe to
//! compare, log and store as `verification_waivers.diagnostic_identity`. No raw
//! diagnostic text leaves this module.

use crate::config::sha256_hex;

use super::normalize::{NormalizedDiagnostic, NormalizedReport};

/// Domain separator of the identity wire string.
///
/// Bump this **and** [`DIAGNOSTIC_IDENTITY_VERSION`] together: a changed
/// identity derivation must never silently match pre-change identities.
const DOMAIN: &[u8] = b"olorin:diagnostic-identity:v1\0";

/// Version tag printed in every identity key.
pub const DIAGNOSTIC_IDENTITY_VERSION: u32 = 1;

/// How much a diagnostic identity can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityConfidence {
    /// The producer stated an identity (its own fingerprint, or an explicit one
    /// that the verifier is declared to trust).
    Stable,
    /// Olorin reconstructed the identity from rule, location and message.
    /// Advisory only.
    LowConfidence,
}

impl IdentityConfidence {
    /// Stable lowercase label used in keys and messages.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::LowConfidence => "low_confidence",
        }
    }
}

/// Which rule of the precedence produced an identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentitySource {
    /// SARIF `partialFingerprints`.
    PartialFingerprints,
    /// Explicit verifier-supplied identity, trusted under declaration rules.
    DeclaredStable,
    /// `rule + normalized path/range + message` reconstruction.
    RulePathMessage,
}

impl IdentitySource {
    /// Stable lowercase label used in keys and messages.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::PartialFingerprints => "partial_fingerprints",
            Self::DeclaredStable => "declared_stable",
            Self::RulePathMessage => "rule_path_message",
        }
    }

    /// Confidence implied by this source.
    pub const fn confidence(self) -> IdentityConfidence {
        match self {
            Self::PartialFingerprints | Self::DeclaredStable => IdentityConfidence::Stable,
            Self::RulePathMessage => IdentityConfidence::LowConfidence,
        }
    }
}

/// The identity of one diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticIdentity {
    /// Which precedence rule produced the identity.
    pub source: IdentitySource,
    /// Fixed-length ASCII key: `diag-v1:<source>:<64 lowercase hex>`.
    pub key: String,
}

impl DiagnosticIdentity {
    /// The confidence label of this identity.
    pub const fn confidence(&self) -> IdentityConfidence {
        self.source.confidence()
    }

    /// Whether the producer itself stated this identity.
    pub fn is_stable(&self) -> bool {
        self.confidence() == IdentityConfidence::Stable
    }

    /// Whether this identity may prove the absence of new findings.
    ///
    /// Only a trusted (stable) identity may; a `low_confidence` fallback can
    /// annotate a report but must never turn a blocking rule into a pass.
    pub fn admits_blocking_no_new_findings(&self) -> bool {
        self.is_stable()
    }
}

/// What the verifier and the report say about trusting a declared identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdentityContext<'a> {
    /// `VerifierConfig::stable_identity`.
    pub stable_identity_declared: bool,
    /// Report producer name (SARIF `tool.driver.name`).
    pub producer: Option<&'a str>,
    /// Report producer version.
    pub producer_version: Option<&'a str>,
}

impl<'a> IdentityContext<'a> {
    /// Build a context from the three explicit facts.
    pub const fn new(
        stable_identity_declared: bool,
        producer: Option<&'a str>,
        producer_version: Option<&'a str>,
    ) -> Self {
        Self {
            stable_identity_declared,
            producer,
            producer_version,
        }
    }

    /// Build a context from a normalized report plus the verifier declaration.
    pub fn from_report(report: &'a NormalizedReport, stable_identity_declared: bool) -> Self {
        Self::new(
            stable_identity_declared,
            report.producer.as_deref(),
            report.producer_version.as_deref(),
        )
    }

    /// Whether the report named both a producer and a producer version.
    pub fn names_producer_and_version(&self) -> bool {
        is_named(self.producer) && is_named(self.producer_version)
    }

    /// Whether a verifier-supplied identity may be trusted as stable.
    pub fn trusts_declared_identity(&self) -> bool {
        self.stable_identity_declared && self.names_producer_and_version()
    }
}

impl Default for IdentityContext<'_> {
    fn default() -> Self {
        Self::new(false, None, None)
    }
}

fn is_named(value: Option<&str>) -> bool {
    value.is_some_and(|text| !text.trim().is_empty())
}

/// Derive the identity of one diagnostic, or `None` when it supplies none.
///
/// Precedence is [`IdentitySource::PartialFingerprints`], then
/// [`IdentitySource::DeclaredStable`], then the low-confidence
/// [`IdentitySource::RulePathMessage`] fallback. A diagnostic with no rule, no
/// path and a blank message has no identity: it can still be counted, but it can
/// never be matched against a baseline or a waiver.
pub fn identity_for(
    diagnostic: &NormalizedDiagnostic,
    context: &IdentityContext<'_>,
) -> Option<DiagnosticIdentity> {
    if has_partial_fingerprint(diagnostic) {
        return Some(DiagnosticIdentity {
            source: IdentitySource::PartialFingerprints,
            key: key_for(IdentitySource::PartialFingerprints, |out| {
                for (name, value) in diagnostic
                    .partial_fingerprints
                    .iter()
                    .filter(|(name, value)| !name.trim().is_empty() && !value.trim().is_empty())
                {
                    push_text(out, name);
                    push_text(out, value);
                }
            }),
        });
    }

    if let Some(declared) = diagnostic
        .declared_identity
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        && context.trusts_declared_identity()
    {
        return Some(DiagnosticIdentity {
            source: IdentitySource::DeclaredStable,
            key: key_for(IdentitySource::DeclaredStable, |out| {
                push_text(out, declared)
            }),
        });
    }

    if !has_fallback_material(diagnostic) {
        return None;
    }
    Some(DiagnosticIdentity {
        source: IdentitySource::RulePathMessage,
        key: key_for(IdentitySource::RulePathMessage, |out| {
            push_text(
                out,
                diagnostic
                    .rule
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or_default(),
            );
            match diagnostic.path.as_ref() {
                Some(path) => {
                    out.push(1);
                    push_text(out, path.as_str());
                }
                None => out.push(0),
            }
            push_optional_u32(out, diagnostic.start_line);
            push_optional_u32(out, diagnostic.start_column);
            push_optional_u32(out, diagnostic.end_line);
            push_optional_u32(out, diagnostic.end_column);
            push_text(out, diagnostic.message.trim());
        }),
    })
}

/// Whether the diagnostic carries a usable SARIF `partialFingerprints` entry.
///
/// SARIF requires non-empty names and values; a blank entry is not an identity
/// and must not make every diagnostic of one rule look identical.
fn has_partial_fingerprint(diagnostic: &NormalizedDiagnostic) -> bool {
    diagnostic
        .partial_fingerprints
        .iter()
        .any(|(name, value)| !name.trim().is_empty() && !value.trim().is_empty())
}

/// Whether a diagnostic carries anything the fallback rule can key on.
fn has_fallback_material(diagnostic: &NormalizedDiagnostic) -> bool {
    diagnostic.path.is_some()
        || is_named(diagnostic.rule.as_deref())
        || is_named(Some(diagnostic.message.as_str()))
}

fn key_for(source: IdentitySource, write_payload: impl FnOnce(&mut Vec<u8>)) -> String {
    let mut out = Vec::with_capacity(160);
    out.extend_from_slice(DOMAIN);
    out.extend_from_slice(source.as_str().as_bytes());
    out.push(0);
    write_payload(&mut out);
    format!(
        "diag-v{DIAGNOSTIC_IDENTITY_VERSION}:{}:{}",
        source.as_str(),
        sha256_hex(&out)
    )
}

/// Length-prefixed UTF-8 so no value can impersonate a delimiter.
fn push_text(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(&(text.len() as u64).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
}

/// Presence tag plus value, so "absent" never collides with a real zero.
fn push_optional_u32(out: &mut Vec<u8>, value: Option<u32>) {
    match value {
        Some(number) => {
            out.push(1);
            out.extend_from_slice(&number.to_le_bytes());
        }
        None => out.push(0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::VerificationClass;
    use crate::verify::normalize::{
        DiagnosticSeverity, NormalizedOutcome, RepoRelativePath, ReportDialect, ReportDraft,
    };

    fn diagnostic(rule: &str, path: &str, line: u32, message: &str) -> NormalizedDiagnostic {
        NormalizedDiagnostic {
            rule: Some(rule.to_owned()),
            path: Some(RepoRelativePath::parse(path).expect("test path is repo-relative")),
            start_line: Some(line),
            message: message.to_owned(),
            severity: DiagnosticSeverity::Warning,
            ..NormalizedDiagnostic::default()
        }
    }

    fn trusted() -> IdentityContext<'static> {
        IdentityContext::new(true, Some("demo-tool"), Some("1.2.3"))
    }

    fn untrusted() -> IdentityContext<'static> {
        IdentityContext::default()
    }

    fn assert_bounded_key(key: &str, source: IdentitySource) {
        let prefix = format!("diag-v{DIAGNOSTIC_IDENTITY_VERSION}:{}:", source.as_str());
        assert!(key.starts_with(&prefix), "key {key}");
        let hex = &key[prefix.len()..];
        assert_eq!(hex.len(), 64);
        assert!(hex.chars().all(|character| character.is_ascii_hexdigit()));
        assert!(hex.chars().all(|character| !character.is_ascii_uppercase()));
        assert!(
            key.chars()
                .all(|character| character.is_ascii() && !character.is_control())
        );
    }

    #[test]
    fn partial_fingerprints_win_over_every_lower_rule() {
        let mut source = diagnostic("RULE1", "src/lib.rs", 7, "borrow escapes");
        source.declared_identity = Some("verifier-identity-1".to_owned());
        source
            .partial_fingerprints
            .insert("primaryLocationLineHash".to_owned(), "abc:1".to_owned());

        for context in [trusted(), untrusted()] {
            let identity = identity_for(&source, &context).expect("identity");
            assert_eq!(identity.source, IdentitySource::PartialFingerprints);
            assert_eq!(identity.confidence(), IdentityConfidence::Stable);
            assert!(identity.is_stable());
            assert!(identity.admits_blocking_no_new_findings());
            assert_bounded_key(&identity.key, IdentitySource::PartialFingerprints);
        }
    }

    #[test]
    fn fingerprint_key_is_independent_of_insertion_order() {
        let mut first = diagnostic("R", "src/lib.rs", 1, "m");
        first
            .partial_fingerprints
            .insert("b".to_owned(), "2".to_owned());
        first
            .partial_fingerprints
            .insert("a".to_owned(), "1".to_owned());

        let mut second = diagnostic("R", "src/lib.rs", 1, "m");
        second
            .partial_fingerprints
            .insert("a".to_owned(), "1".to_owned());
        second
            .partial_fingerprints
            .insert("b".to_owned(), "2".to_owned());

        let first = identity_for(&first, &untrusted()).expect("identity");
        let second = identity_for(&second, &untrusted()).expect("identity");
        assert_eq!(first.key, second.key);

        let mut changed = diagnostic("R", "src/lib.rs", 1, "m");
        changed
            .partial_fingerprints
            .insert("a".to_owned(), "1".to_owned());
        changed
            .partial_fingerprints
            .insert("b".to_owned(), "3".to_owned());
        let changed = identity_for(&changed, &untrusted()).expect("identity");
        assert_ne!(first.key, changed.key);
    }

    #[test]
    fn blank_partial_fingerprints_are_not_an_identity() {
        let mut blank = diagnostic("R", "src/lib.rs", 1, "m");
        blank
            .partial_fingerprints
            .insert(" ".to_owned(), "  ".to_owned());
        let identity = identity_for(&blank, &untrusted()).expect("fallback identity");
        assert_eq!(identity.source, IdentitySource::RulePathMessage);

        let mut only_blank_name = NormalizedDiagnostic {
            message: "m".to_owned(),
            ..NormalizedDiagnostic::default()
        };
        only_blank_name
            .partial_fingerprints
            .insert(String::new(), "value".to_owned());
        let identity = identity_for(&only_blank_name, &untrusted()).expect("fallback identity");
        assert_eq!(identity.source, IdentitySource::RulePathMessage);
    }

    #[test]
    fn blank_partial_fingerprints_do_not_change_a_stable_identity() {
        let mut base = diagnostic("R", "src/lib.rs", 1, "m");
        base.partial_fingerprints
            .insert("primary".to_owned(), "abc".to_owned());
        let base = identity_for(&base, &untrusted()).expect("stable identity");

        let mut with_blank_entries = diagnostic("R", "src/lib.rs", 1, "m");
        with_blank_entries
            .partial_fingerprints
            .insert("primary".to_owned(), "abc".to_owned());
        with_blank_entries
            .partial_fingerprints
            .insert(" ".to_owned(), "ignored".to_owned());
        with_blank_entries
            .partial_fingerprints
            .insert("ignored".to_owned(), "  ".to_owned());
        let with_blank_entries =
            identity_for(&with_blank_entries, &untrusted()).expect("stable identity");

        assert_eq!(base.source, IdentitySource::PartialFingerprints);
        assert_eq!(base.key, with_blank_entries.key);
    }

    #[test]
    fn declared_identity_requires_declaration_and_named_producer_and_version() {
        let mut source = diagnostic("RULE1", "src/lib.rs", 7, "borrow escapes");
        source.declared_identity = Some("verifier-identity-1".to_owned());

        let accepted = identity_for(&source, &trusted()).expect("identity");
        assert_eq!(accepted.source, IdentitySource::DeclaredStable);
        assert!(accepted.admits_blocking_no_new_findings());
        assert_bounded_key(&accepted.key, IdentitySource::DeclaredStable);

        let refusals = [
            IdentityContext::new(false, Some("demo-tool"), Some("1.2.3")),
            IdentityContext::new(true, None, Some("1.2.3")),
            IdentityContext::new(true, Some("demo-tool"), None),
            IdentityContext::new(true, Some("   "), Some("")),
        ];
        for context in refusals {
            assert!(!context.trusts_declared_identity());
            let identity = identity_for(&source, &context).expect("fallback identity");
            assert_eq!(identity.source, IdentitySource::RulePathMessage);
            assert_eq!(identity.confidence(), IdentityConfidence::LowConfidence);
            assert!(!identity.is_stable());
            assert!(!identity.admits_blocking_no_new_findings());
        }
    }

    #[test]
    fn fallback_identity_is_low_confidence_and_location_sensitive() {
        let base = identity_for(&diagnostic("R", "src/lib.rs", 7, "boom"), &untrusted())
            .expect("identity");
        assert_eq!(base.source, IdentitySource::RulePathMessage);
        assert_eq!(base.confidence(), IdentityConfidence::LowConfidence);
        assert_bounded_key(&base.key, IdentitySource::RulePathMessage);

        let other_rule = identity_for(&diagnostic("R2", "src/lib.rs", 7, "boom"), &untrusted())
            .expect("identity");
        let other_path = identity_for(&diagnostic("R", "src/other.rs", 7, "boom"), &untrusted())
            .expect("identity");
        let other_line = identity_for(&diagnostic("R", "src/lib.rs", 8, "boom"), &untrusted())
            .expect("identity");
        let other_message = identity_for(&diagnostic("R", "src/lib.rs", 7, "bang"), &untrusted())
            .expect("identity");

        for other in [&other_rule, &other_path, &other_line, &other_message] {
            assert_ne!(base.key, other.key);
        }
    }

    #[test]
    fn fallback_identity_is_stable_across_runs_for_the_same_finding() {
        let first = identity_for(&diagnostic("R", "src/lib.rs", 7, "boom"), &untrusted())
            .expect("identity");
        let mut again = identity_for(&diagnostic("R", "src/lib.rs", 7, " boom "), &untrusted())
            .expect("identity");
        // The fallback trims the message, so surrounding whitespace is not a
        // second finding.
        assert_eq!(first.key, again.key);
        again.key.push('x');
        assert_ne!(first.key, again.key);
    }

    #[test]
    fn fallback_identity_works_with_a_range_and_no_rule() {
        let mut source = NormalizedDiagnostic {
            message: "out of memory".to_owned(),
            start_line: Some(12),
            start_column: Some(3),
            end_line: Some(12),
            end_column: Some(9),
            ..NormalizedDiagnostic::default()
        };
        let with_range = identity_for(&source, &untrusted()).expect("identity");
        assert_bounded_key(&with_range.key, IdentitySource::RulePathMessage);

        source.end_column = Some(10);
        let widened = identity_for(&source, &untrusted()).expect("identity");
        assert_ne!(with_range.key, widened.key);
    }

    #[test]
    fn absent_identity_returns_none() {
        let empty = NormalizedDiagnostic::default();
        assert_eq!(identity_for(&empty, &untrusted()), None);
        assert_eq!(identity_for(&empty, &trusted()), None);

        let blank = NormalizedDiagnostic {
            rule: Some("   ".to_owned()),
            message: " \n\t ".to_owned(),
            ..NormalizedDiagnostic::default()
        };
        assert_eq!(identity_for(&blank, &untrusted()), None);

        // An identity the verifier is not declared to trust, with nothing to fall
        // back on, is also absent rather than a constant colliding key.
        let refused = NormalizedDiagnostic {
            declared_identity: Some("verifier-identity-1".to_owned()),
            ..NormalizedDiagnostic::default()
        };
        assert_eq!(identity_for(&refused, &untrusted()), None);
        assert!(identity_for(&refused, &trusted()).is_some());
    }

    #[test]
    fn context_is_built_from_report_producer_and_version() {
        let mut draft = ReportDraft {
            dialect: ReportDialect::Sarif21,
            producer: None,
            producer_version: None,
            verification_class: VerificationClass::BoundedCheck,
            outcome: NormalizedOutcome::Passed,
            invocation_successful: Some(true),
            complete: true,
            empty_report: false,
            exploration_complete: None,
            formal: None,
            adapter_warnings: Vec::new(),
            diagnostics: Vec::new(),
            source_bytes: 1,
        };
        let mut source = diagnostic("RULE1", "src/lib.rs", 7, "borrow escapes");
        source.declared_identity = Some("verifier-identity-1".to_owned());

        let unnamed = draft.clone().finalize();
        let context = IdentityContext::from_report(&unnamed, true);
        assert!(!context.trusts_declared_identity());
        assert_eq!(
            identity_for(&source, &context).map(|identity| identity.source),
            Some(IdentitySource::RulePathMessage)
        );

        draft.producer = Some("demo-tool".to_owned());
        draft.producer_version = Some("1.2.3".to_owned());
        let named = draft.finalize();
        let context = IdentityContext::from_report(&named, true);
        assert!(context.trusts_declared_identity());
        assert_eq!(
            identity_for(&source, &context).map(|identity| identity.source),
            Some(IdentitySource::DeclaredStable)
        );
    }
}
