//! Report adapters: one module per dialect of the verification contract.
//!
//! Every adapter turns one untrusted report into a [`NormalizedReport`] and owns
//! exactly one job: establish the facts of its dialect without collapsing them.
//! The shared ceilings of [`super`] are applied once, by
//! [`normalize::ReportDraft::finalize`], so no adapter can forget one and no
//! adapter can quietly promote a capped or truncated report to a clean success.
//!
//! Rules that hold for every adapter here:
//!
//! * a report larger than [`MAX_REPORT_BYTES`] is refused **before** parsing, so
//!   an untrusted size never turns into an untrusted allocation;
//! * the retained diagnostics stop at `MAX_DIAGNOSTICS_PER_REPORT + 1`, which is
//!   enough for [`normalize::ReportDraft::finalize`] to observe the cap without
//!   unbounded memory;
//! * adapter warnings are stable reason codes only — never a raw path, a raw URI
//!   or diagnostic text, because a warning can be emitted in a CLI envelope;
//! * JSON object members are rejected when duplicated at any depth, because
//!   `serde_json` would otherwise keep the last one and silently disagree with
//!   the producer about the report;
//! * nothing here persists, serializes or logs report material.

#![allow(dead_code)] // The only caller is `verify import` dispatch, which lands later in the same slice.

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use serde_json::Value;

use crate::config::{VerificationClass, VerifierProtocol};
use crate::verify::normalize::{
    NormalizedDiagnostic, NormalizedReport, PathRejection, RepoRelativePath, ReportDialect,
    ReportDraft,
};
use crate::verify::{MAX_DIAGNOSTICS_PER_REPORT, MAX_REPORT_BYTES};

pub(crate) mod cargo_json;
pub(crate) mod go_test_json;
pub(crate) mod junit;
pub(crate) mod raw;
pub(crate) mod sarif;

/// Adapter implementation version stored on every run (`adapter_version`).
///
/// Bump the matching constant when an adapter's framing/parsing semantics
/// change: fingerprints and policy rules bind this string, so a silent parser
/// change must invalidate old evidence rather than re-interpret it.
pub(crate) const ADAPTER_VERSION_RAW_EXIT: &str = "olorin-raw-exit-v1";
pub(crate) const ADAPTER_VERSION_SARIF: &str = "olorin-sarif-2.1.0-v1";
pub(crate) const ADAPTER_VERSION_CARGO_JSON: &str = "olorin-cargo-json-v1";
pub(crate) const ADAPTER_VERSION_GO_TEST_JSON: &str = "olorin-go-test-json-v1";
pub(crate) const ADAPTER_VERSION_JUNIT: &str = "olorin-junit-v1";
pub(crate) const ADAPTER_VERSION_CUSTOM_JSON: &str = "olorin-custom-json-v1";

/// The adapter version of one declared protocol.
pub(crate) const fn adapter_version(protocol: VerifierProtocol) -> &'static str {
    match protocol {
        VerifierProtocol::RawExit => ADAPTER_VERSION_RAW_EXIT,
        VerifierProtocol::Sarif21 => ADAPTER_VERSION_SARIF,
        VerifierProtocol::CargoJson => ADAPTER_VERSION_CARGO_JSON,
        VerifierProtocol::GoTestJson => ADAPTER_VERSION_GO_TEST_JSON,
        VerifierProtocol::JunitXml => ADAPTER_VERSION_JUNIT,
        VerifierProtocol::CustomJson => ADAPTER_VERSION_CUSTOM_JSON,
    }
}

/// One untrusted report handed to an adapter.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReportInput<'a> {
    /// Raw bytes of the report exactly as the producer wrote them.
    pub(crate) bytes: &'a [u8],
    /// Verification class the importing verifier declared.
    pub(crate) verification_class: VerificationClass,
}

impl<'a> ReportInput<'a> {
    /// Pair report bytes with the declared verification class.
    pub(crate) const fn new(bytes: &'a [u8], verification_class: VerificationClass) -> Self {
        Self {
            bytes,
            verification_class,
        }
    }
}

/// Parse one report of a declared `protocol` into the normalized observation.
///
/// `exit_status` and `success_exit_codes` are only consulted by the raw-exit
/// dialect; every other dialect ignores them, because an exit code is not part
/// of its report.
pub(crate) fn parse(
    protocol: VerifierProtocol,
    input: ReportInput<'_>,
    exit_status: Option<i32>,
    success_exit_codes: &[i32],
) -> NormalizedReport {
    match protocol {
        VerifierProtocol::RawExit => {
            raw::parse_exit(exit_status, success_exit_codes, input.verification_class)
        }
        VerifierProtocol::Sarif21 => sarif::parse(input),
        VerifierProtocol::CargoJson => cargo_json::parse(input),
        VerifierProtocol::GoTestJson => go_test_json::parse(input),
        VerifierProtocol::JunitXml => junit::parse(input),
        VerifierProtocol::CustomJson => raw::parse_custom_json(input),
    }
}

/// Parse the typed `--formal-meta` sidecar of a formal observation.
pub(crate) fn parse_formal_meta(
    bytes: &[u8],
) -> Result<crate::verify::normalize::FormalMetadata, raw::FormalMetaError> {
    raw::parse_formal_meta(bytes)
}

/// Bounded, deduplicated adapter warnings.
///
/// Each warning is a stable reason code, so the collection cannot grow with the
/// report and cannot carry report material: at most one entry per distinct code.
#[derive(Debug, Default)]
pub(super) struct Warnings {
    codes: Vec<&'static str>,
}

impl Warnings {
    /// Record one reason code, ignoring a repeat.
    pub(super) fn push(&mut self, code: &'static str) {
        if self.codes.contains(&code) {
            return;
        }
        self.codes.push(code);
    }

    /// Consume the collection into the draft's warning vector.
    pub(super) fn into_vec(self) -> Vec<String> {
        self.codes.into_iter().map(str::to_owned).collect()
    }
}

/// Collector for parsed diagnostics, bounded by the shared cap.
///
/// One diagnostic beyond [`MAX_DIAGNOSTICS_PER_REPORT`] is kept so that
/// [`ReportDraft::finalize`] observes the cap and marks the report incomplete;
/// everything after that is dropped instead of being retained.
#[derive(Debug, Default)]
pub(super) struct Diagnostics {
    items: Vec<NormalizedDiagnostic>,
}

impl Diagnostics {
    /// Retain a diagnostic while staying bounded by the shared cap.
    pub(super) fn push(&mut self, diagnostic: NormalizedDiagnostic) {
        if self.items.len() > MAX_DIAGNOSTICS_PER_REPORT {
            return;
        }
        self.items.push(diagnostic);
    }

    /// Number of retained diagnostics.
    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    /// Consume the collector into the draft's diagnostic vector.
    pub(super) fn into_vec(self) -> Vec<NormalizedDiagnostic> {
        self.items
    }
}

/// Start a fail-closed draft for one report.
///
/// `outcome` is `execution_error` and `complete` is `false` until the adapter
/// has actually established otherwise, so an early return can never claim a
/// clean observation.
pub(super) fn new_draft(
    dialect: ReportDialect,
    verification_class: VerificationClass,
    source_bytes: u64,
) -> ReportDraft {
    ReportDraft {
        dialect,
        producer: None,
        producer_version: None,
        verification_class,
        outcome: crate::verify::normalize::NormalizedOutcome::ExecutionError,
        invocation_successful: None,
        complete: false,
        empty_report: true,
        exploration_complete: None,
        formal: None,
        adapter_warnings: Vec::new(),
        diagnostics: Vec::new(),
        source_bytes,
    }
}

/// Refuse an oversized report before any parsing or allocation.
///
/// Returns `None` when the report is within [`MAX_REPORT_BYTES`]; otherwise a
/// finalizable draft with the byte-cap reason recorded. [`ReportDraft::finalize`]
/// also observes `source_bytes`, so the cap flag is set exactly once.
pub(super) fn oversize_guard(
    dialect: ReportDialect,
    verification_class: VerificationClass,
    bytes: &[u8],
    warnings: &mut Warnings,
) -> Option<NormalizedReport> {
    let draft = new_draft(dialect, verification_class, bytes.len() as u64);
    if draft.source_bytes <= MAX_REPORT_BYTES {
        return None;
    }
    warnings.push("max_report_bytes");
    let mut draft = draft;
    draft.adapter_warnings = std::mem::take(warnings).into_vec();
    Some(draft.finalize())
}

/// Decode a report as UTF-8 text, dropping one leading byte-order mark.
///
/// Reports are UTF-8 by contract; a BOM is tolerated because editors and some
/// producers add one, but invalid UTF-8 is refused rather than replaced, since
/// replacement characters would silently rewrite a path or a message.
pub(super) fn report_text(bytes: &[u8]) -> Option<&str> {
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.strip_prefix('\u{feff}').unwrap_or(text))
}

/// Why a reported path is not a usable repo-relative path.
///
/// This is the adapter-side superset of [`PathRejection`]: a report may also
/// name a path through a URI, and a URI brings its own ways to be unsafe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PathProblem {
    /// A lexical [`RepoRelativePath`] rule refused the value.
    Path(PathRejection),
    /// The value carried a URI scheme or a network-path reference.
    UriScheme,
    /// The value carried a query or a fragment.
    UriQueryOrFragment,
    /// The value carried a percent escape that is not valid UTF-8.
    UriEscape,
}

impl PathProblem {
    /// Stable reason code used in adapter warnings. No raw evidence inside.
    pub(super) const fn warning_code(self) -> &'static str {
        match self {
            Self::Path(rejection) => rejection.as_str(),
            Self::UriScheme => "uri_scheme",
            Self::UriQueryOrFragment => "uri_query_or_fragment",
            Self::UriEscape => "uri_escape",
        }
    }
}

impl fmt::Display for PathProblem {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.warning_code())
    }
}

/// Normalize a plain (non-URI) reported path.
pub(super) fn resolve_plain_path(raw: &str) -> Result<RepoRelativePath, PathProblem> {
    RepoRelativePath::parse(raw).map_err(PathProblem::Path)
}

/// Normalize a SARIF `artifactLocation.uri` into a repo-relative path.
///
/// The URI must be a same-repository relative reference: no scheme, no
/// authority, no query and no fragment. Percent escapes are decoded first and
/// then re-validated by [`RepoRelativePath`], so `%2e%2e/` is a traversal and
/// `%00` is a control character rather than a surprise for the next consumer.
pub(super) fn resolve_uri(raw: &str) -> Result<RepoRelativePath, PathProblem> {
    if raw.is_empty() {
        return Err(PathProblem::Path(PathRejection::Empty));
    }
    if raw.contains('?') || raw.contains('#') {
        return Err(PathProblem::UriQueryOrFragment);
    }
    if raw.starts_with("//") || has_uri_scheme(raw) {
        return Err(PathProblem::UriScheme);
    }
    let decoded = percent_decode(raw)?;
    RepoRelativePath::parse(&decoded).map_err(PathProblem::Path)
}

/// Whether the value starts with an RFC 3986 scheme (`scheme ":"`).
///
/// Only the part before the first separator is considered, so `src/a:b.rs` is a
/// path with a colon in a component, not a scheme.
fn has_uri_scheme(value: &str) -> bool {
    let Some(colon) = value.find(':') else {
        return false;
    };
    let candidate = &value[..colon];
    if candidate.is_empty() || candidate.contains('/') {
        return false;
    }
    let mut bytes = candidate.bytes();
    let first_is_alpha = bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic());
    first_is_alpha
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'-' | b'.'))
}

/// Percent-decode a URI path, refusing escapes that are not UTF-8.
fn percent_decode(raw: &str) -> Result<String, PathProblem> {
    if !raw.contains('%') {
        return Ok(raw.to_owned());
    }
    let bytes = raw.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'%' {
            decoded.push(bytes[index]);
            index += 1;
            continue;
        }
        let high = bytes.get(index + 1).copied().and_then(hex_value);
        let low = bytes.get(index + 2).copied().and_then(hex_value);
        let (Some(high), Some(low)) = (high, low) else {
            return Err(PathProblem::UriEscape);
        };
        decoded.push(high << 4 | low);
        index += 3;
    }
    String::from_utf8(decoded).map_err(|_| PathProblem::UriEscape)
}

/// Value of one ASCII hex digit.
fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Why a JSON document could not be framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JsonRejection {
    /// The document is not one well-formed JSON value.
    Malformed,
    /// The same object member appeared twice at some depth.
    DuplicateMember,
}

impl JsonRejection {
    /// Stable reason code used in adapter warnings.
    pub(super) const fn warning_code(self) -> &'static str {
        match self {
            Self::Malformed => "malformed_json",
            Self::DuplicateMember => "duplicate_json_member",
        }
    }
}

/// Error text a duplicate-member rejection carries out of the deserializer.
const DUPLICATE_MEMBER: &str = "olorin:duplicate-json-member";

/// Parse one JSON value, rejecting duplicate object members at every depth.
///
/// Trailing data after the first value is malformed: an NDJSON line must carry
/// exactly one object, and a report must carry exactly one document.
pub(super) fn parse_json_unique(text: &str) -> Result<Value, JsonRejection> {
    let mut deserializer = serde_json::Deserializer::from_str(text);
    let UniqueValue(value) = UniqueValue::deserialize(&mut deserializer).map_err(|error| {
        if error.to_string().contains(DUPLICATE_MEMBER) {
            JsonRejection::DuplicateMember
        } else {
            JsonRejection::Malformed
        }
    })?;
    deserializer.end().map_err(|_| JsonRejection::Malformed)?;
    Ok(value)
}

/// A JSON value that refuses duplicate object members while deserializing.
struct UniqueValue(Value);

impl<'de> Deserialize<'de> for UniqueValue {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(UniqueVisitor)
    }
}

struct UniqueVisitor;

impl<'de> Visitor<'de> for UniqueVisitor {
    type Value = UniqueValue;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON value without duplicate object members")
    }

    fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Bool(value)))
    }

    fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Number(value.into())))
    }

    fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Number(value.into())))
    }

    fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        serde_json::Number::from_f64(value)
            .map(Value::Number)
            .map(UniqueValue)
            .ok_or_else(|| de::Error::custom("non-finite JSON number"))
    }

    fn visit_str<E>(self, value: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(UniqueValue(Value::String(value.to_owned())))
    }

    fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::String(value)))
    }

    fn visit_none<E>(self) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Null))
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E> {
        Ok(UniqueValue(Value::Null))
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        UniqueValue::deserialize(deserializer)
    }

    fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut items = Vec::new();
        while let Some(UniqueValue(item)) = sequence.next_element::<UniqueValue>()? {
            items.push(item);
        }
        Ok(UniqueValue(Value::Array(items)))
    }

    fn visit_map<A>(self, mut members: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut object = serde_json::Map::new();
        while let Some(key) = members.next_key::<String>()? {
            if object.contains_key(&key) {
                return Err(de::Error::custom(DUPLICATE_MEMBER));
            }
            let UniqueValue(value) = members.next_value::<UniqueValue>()?;
            object.insert(key, value);
        }
        Ok(UniqueValue(Value::Object(object)))
    }
}

/// Why a line-oriented JSON stream could not be framed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NdjsonProblem {
    /// The stream was empty: nothing was observed at all.
    Empty,
    /// The stream did not end with a newline, so its last record is truncated.
    Truncated,
}

impl NdjsonProblem {
    /// Stable reason code used in adapter warnings.
    pub(super) const fn warning_code(self) -> &'static str {
        match self {
            Self::Empty => "empty_stream",
            Self::Truncated => "truncated_stream",
        }
    }
}

/// A newline-delimited JSON stream that has been framed, not yet parsed.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ndjson<'a> {
    body: &'a str,
}

impl<'a> Ndjson<'a> {
    /// Frame the stream: non-empty, newline-terminated.
    pub(super) fn new(text: &'a str) -> Result<Self, NdjsonProblem> {
        if text.is_empty() {
            return Err(NdjsonProblem::Empty);
        }
        let Some(body) = text.strip_suffix('\n') else {
            return Err(NdjsonProblem::Truncated);
        };
        Ok(Self { body })
    }

    /// Iterate over the records, without the trailing line break.
    pub(super) fn lines(&self) -> impl Iterator<Item = &'a str> {
        self.body
            .split('\n')
            .map(|line| line.strip_suffix('\r').unwrap_or(line))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_json_parsing_accepts_nested_values() {
        let value = parse_json_unique(r#"{"a":[1,{"b":null}],"c":"d"}"#).expect("valid JSON");
        assert_eq!(value["a"][1]["b"], Value::Null);
    }

    #[test]
    fn duplicate_members_are_rejected_at_every_depth() {
        for document in [
            r#"{"a":1,"a":2}"#,
            r#"{"outer":{"a":1,"a":2}}"#,
            r#"[{"a":1},{"b":1,"b":2}]"#,
            r#"{"outer":[{"a":1,"a":1}]}"#,
        ] {
            assert_eq!(
                parse_json_unique(document),
                Err(JsonRejection::DuplicateMember),
                "document {document}"
            );
        }
    }

    #[test]
    fn malformed_and_trailing_json_are_rejected() {
        for document in ["", "{", "{} {}", "[1,]", "nul"] {
            assert_eq!(
                parse_json_unique(document),
                Err(JsonRejection::Malformed),
                "document {document}"
            );
        }
    }

    #[test]
    fn oversized_report_is_refused_without_parsing() {
        let bytes = vec![b' '; (MAX_REPORT_BYTES as usize) + 1];
        let mut warnings = Warnings::default();
        let report = oversize_guard(
            ReportDialect::Sarif21,
            VerificationClass::Command,
            &bytes,
            &mut warnings,
        )
        .expect("an oversized report is refused");

        assert!(report.caps.report_bytes);
        assert!(!report.complete);
        assert!(!report.is_clean_success());
        assert!(
            report
                .adapter_warnings
                .iter()
                .any(|warning| warning == "max_report_bytes")
        );
        // The refusal happens before parsing: nothing is retained.
        assert!(report.diagnostics.is_empty());
    }

    #[test]
    fn uri_resolution_decodes_and_revalidates() {
        assert_eq!(
            resolve_uri("src/a%20b.rs")
                .expect("percent escape decodes to a valid path")
                .as_str(),
            "src/a b.rs"
        );
        // A percent-encoded traversal is still a traversal.
        assert_eq!(
            resolve_uri("%2e%2e/outside.rs"),
            Err(PathProblem::Path(PathRejection::ParentComponent))
        );
        // A percent-encoded NUL is still a control character.
        assert_eq!(
            resolve_uri("src/a%00b.rs"),
            Err(PathProblem::Path(PathRejection::ControlCharacter))
        );
        assert_eq!(
            resolve_uri("src/a b.rs").expect("plain").as_str(),
            "src/a b.rs"
        );
    }

    #[test]
    fn uri_resolution_rejects_schemes_queries_and_bad_escapes() {
        for (raw, expected) in [
            ("file:///etc/passwd", PathProblem::UriScheme),
            ("https://example.com/a.rs", PathProblem::UriScheme),
            ("//host/share/a.rs", PathProblem::UriScheme),
            ("C:/work/a.rs", PathProblem::UriScheme),
            ("src/a.rs?x=1", PathProblem::UriQueryOrFragment),
            ("src/a.rs#frag", PathProblem::UriQueryOrFragment),
            ("src/a%2.rs", PathProblem::UriEscape),
            ("src/%FF.rs", PathProblem::UriEscape),
            ("/etc/passwd", PathProblem::Path(PathRejection::Absolute)),
            (
                "../outside.rs",
                PathProblem::Path(PathRejection::ParentComponent),
            ),
        ] {
            assert_eq!(resolve_uri(raw), Err(expected), "input {raw}");
        }
        assert!(!PathProblem::UriScheme.warning_code().is_empty());
    }

    #[test]
    fn uri_scheme_detection_ignores_a_colon_inside_the_path() {
        assert_eq!(
            resolve_uri("src/notes:v2.md")
                .expect("colon in a component")
                .as_str(),
            "src/notes:v2.md"
        );
    }

    #[test]
    fn ndjson_framing_rejects_empty_and_truncated_streams() {
        assert!(matches!(Ndjson::new(""), Err(NdjsonProblem::Empty)));
        assert!(matches!(
            Ndjson::new(r#"{"a":1}"#),
            Err(NdjsonProblem::Truncated)
        ));
        let stream = Ndjson::new("{\"a\":1}\r\n{\"b\":2}\n").expect("framed stream");
        assert_eq!(
            stream.lines().collect::<Vec<_>>(),
            vec![r#"{"a":1}"#, r#"{"b":2}"#]
        );
    }

    #[test]
    fn diagnostics_keep_one_entry_past_the_cap_and_then_stop() {
        let mut diagnostics = Diagnostics::default();
        for index in 0..(MAX_DIAGNOSTICS_PER_REPORT + 5) {
            diagnostics.push(NormalizedDiagnostic {
                message: format!("finding {index}"),
                ..NormalizedDiagnostic::default()
            });
        }
        // One past the cap is retained so `finalize` observes the hit; the rest
        // is dropped instead of being allocated and held.
        assert_eq!(diagnostics.len(), MAX_DIAGNOSTICS_PER_REPORT + 1);
    }

    #[test]
    fn warnings_are_deduplicated_reason_codes() {
        let mut warnings = Warnings::default();
        warnings.push("path_rejected");
        warnings.push("path_rejected");
        warnings.push("truncated_stream");
        assert_eq!(
            warnings.into_vec(),
            vec!["path_rejected".to_owned(), "truncated_stream".to_owned()]
        );
    }
}
