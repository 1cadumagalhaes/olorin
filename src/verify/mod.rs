//! Verification observation contract for schema v7 (`verify import`, slice 2).
//!
//! This module is the single place where the shared limits of the verification
//! contract live, so every adapter, sidecar parser and later policy/baseline
//! module reuses the same ceilings instead of restating them.
//!
//! Two rules are frozen here:
//!
//! * the caps are hard and not configurable — a report that exceeds one is
//!   incomplete, never "passed";
//! * normalisation keeps facts **separate** ([`normalize::NormalizedReport`]):
//!   outcome, completeness, invocation success, counts, empty-report, adapter
//!   warnings, producer/version, dialect, class, exploration completeness and
//!   bounded formal metadata are never collapsed into one another.
//!
//! Raw diagnostic text and fingerprints stay in memory only: they are never
//! stored in a v7 row and never emitted in envelopes or JSON output (`verify
//! list`/`verify show` report counts and bounded formal fields). Diagnostic
//! identity is the only derived value that leaves this module, and it is a
//! fixed-length text key produced by [`identity`].

pub(crate) mod adapters;
pub(crate) mod artifact;
pub(crate) mod baseline;
pub(crate) mod fingerprint;
pub mod identity;
pub mod normalize;
pub(crate) mod policy;
pub(crate) mod runner;

/// Hard cap on the bytes of one imported report (`50 MiB`).
pub const MAX_REPORT_BYTES: u64 = 50 * 1024 * 1024;

/// Hard cap on the bytes of one sidecar file (`50 MiB`), same ceiling as a report.
pub const MAX_SIDECAR_BYTES: u64 = 50 * 1024 * 1024;

/// Hard cap on the diagnostics a single report may contribute.
pub const MAX_DIAGNOSTICS_PER_REPORT: usize = 100_000;

/// Hard cap on the formal statement text one report may carry (`64 KiB`).
pub const MAX_FORMAL_SUMMARY_BYTES: usize = 64 * 1024;
