//! UTC timestamp and validated lease duration types.
//!
//! Contract: a [`Timestamp`] is an instant expressed as **milliseconds since the
//! Unix epoch, UTC** (signed, so pre-1970 instants are representable). It is
//! stored in SQLite as INTEGER and in JSON as a plain number, and every JSON
//! field carrying one is suffixed `_ms` so the unit is never ambiguous.
//!
//! [`LeaseDuration`] is a positive millisecond duration bounded by
//! [`MIN_LEASE_MS`] and [`MAX_LEASE_MS`], with [`DEFAULT_LEASE_MS`] (15 minutes)
//! as the explicit default when `--lease-ms` is omitted.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::json;

use crate::error::OlorError;

/// Minimum allowed lease duration (1 ms).
pub const MIN_LEASE_MS: i64 = 1;

/// Default lease duration (15 minutes = 900_000 ms).
pub const DEFAULT_LEASE_MS: i64 = 15 * 60 * 1_000;

/// Minimum allowed snooze duration (1 ms).
pub const MIN_SNOOZE_MS: i64 = 1;
/// Maximum allowed snooze duration (365 days).
pub const MAX_SNOOZE_MS: i64 = 365 * 24 * 60 * 60 * 1_000;

/// Maximum allowed lease duration (7 days = 604_800_000 ms).
pub const MAX_LEASE_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

/// Validated positive lease duration in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LeaseDuration(i64);

impl LeaseDuration {
    pub const DEFAULT: Self = Self(DEFAULT_LEASE_MS);

    /// Validate a caller-supplied lease duration in milliseconds.
    pub fn from_millis(value: i64) -> Result<Self, OlorError> {
        if !(MIN_LEASE_MS..=MAX_LEASE_MS).contains(&value) {
            return Err(OlorError::usage(format!(
                "lease_ms must be between {MIN_LEASE_MS} and {MAX_LEASE_MS}, found {value}"
            ))
            .with_detail("field", json!("lease_ms")));
        }
        Ok(Self(value))
    }

    /// Validate a persisted lease duration from SQLite.
    pub fn from_db(value: i64) -> Result<Self, String> {
        if !(MIN_LEASE_MS..=MAX_LEASE_MS).contains(&value) {
            return Err(format!(
                "lease_ms must be between {MIN_LEASE_MS} and {MAX_LEASE_MS}, found {value}"
            ));
        }
        Ok(Self(value))
    }

    pub const fn as_millis(self) -> i64 {
        self.0
    }
}

impl Default for LeaseDuration {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl fmt::Display for LeaseDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms", self.0)
    }
}

impl Serialize for LeaseDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.0)
    }
}

impl<'de> Deserialize<'de> for LeaseDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = i64::deserialize(deserializer)?;
        LeaseDuration::from_db(raw).map_err(serde::de::Error::custom)
    }
}

/// Validated positive snooze duration in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SnoozeDuration(i64);

impl SnoozeDuration {
    pub fn from_millis(value: i64) -> Result<Self, OlorError> {
        if !(MIN_SNOOZE_MS..=MAX_SNOOZE_MS).contains(&value) {
            return Err(OlorError::usage(format!(
                "snooze_ms must be between {MIN_SNOOZE_MS} and {MAX_SNOOZE_MS}, found {value}"
            ))
            .with_detail("field", json!("snooze_ms")));
        }
        Ok(Self(value))
    }
    pub fn from_db(value: i64) -> Result<Self, String> {
        if !(MIN_SNOOZE_MS..=MAX_SNOOZE_MS).contains(&value) {
            return Err(format!(
                "snooze_ms must be between {MIN_SNOOZE_MS} and {MAX_SNOOZE_MS}, found {value}"
            ));
        }
        Ok(Self(value))
    }
    pub const fn as_millis(self) -> i64 {
        self.0
    }
}
impl fmt::Display for SnoozeDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms", self.0)
    }
}
impl Serialize for SnoozeDuration {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.0)
    }
}
impl<'de> Deserialize<'de> for SnoozeDuration {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = i64::deserialize(deserializer)?;
        Self::from_db(raw).map_err(serde::de::Error::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp(i64);

impl Timestamp {
    pub const fn from_unix_millis(value: i64) -> Self {
        Self(value)
    }

    /// Current UTC instant, captured once by the caller and passed down so a
    /// single operation never observes two different "now" values.
    pub fn now() -> Result<Self, OlorError> {
        let elapsed = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|error| {
                OlorError::internal(format!("system clock is before the Unix epoch: {error}"))
            })?;
        let millis = i64::try_from(elapsed.as_millis()).map_err(|_| {
            OlorError::internal(
                "system clock is too far in the future to represent in milliseconds",
            )
        })?;
        Ok(Self(millis))
    }

    pub const fn unix_millis(self) -> i64 {
        self.0
    }

    pub fn checked_add_snooze(self, snooze: SnoozeDuration) -> Result<Self, OlorError> {
        self.0
            .checked_add(snooze.as_millis())
            .map(Self)
            .ok_or_else(|| {
                OlorError::usage("timestamp overflow while computing deferral expiration")
                    .with_detail("field", json!("until"))
            })
    }

    /// Parse the supported RFC3339 timestamp form without external dependencies.
    pub fn parse_rfc3339(raw: &str) -> Result<Self, OlorError> {
        fn invalid() -> OlorError {
            OlorError::usage("until must be a valid RFC3339 timestamp")
                .with_detail("field", json!("until"))
        }
        fn number(bytes: &[u8]) -> Option<i64> {
            if bytes.is_empty() || !bytes.iter().all(u8::is_ascii_digit) {
                return None;
            }
            bytes.iter().try_fold(0i64, |n, b| {
                n.checked_mul(10)?.checked_add((b - b'0') as i64)
            })
        }
        let b = raw.as_bytes();
        if b.len() < 20
            || b[4] != b'-'
            || b[7] != b'-'
            || !matches!(b[10], b'T' | b't')
            || b[13] != b':'
            || b[16] != b':'
        {
            return Err(invalid());
        }
        let year = number(&b[0..4]).ok_or_else(invalid)?;
        let month = number(&b[5..7]).ok_or_else(invalid)?;
        let day = number(&b[8..10]).ok_or_else(invalid)?;
        let hour = number(&b[11..13]).ok_or_else(invalid)?;
        let minute = number(&b[14..16]).ok_or_else(invalid)?;
        let second = number(&b[17..19]).ok_or_else(invalid)?;
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let month_days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return Err(invalid()),
        };
        if day < 1 || day > month_days || hour > 23 || minute > 59 || second > 59 {
            return Err(invalid());
        }
        let mut i = 19usize;
        let mut millis = 0i64;
        if i < b.len() && b[i] == b'.' {
            i += 1;
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let digits = &b[start..i];
            if digits.is_empty() || digits.len() > 9 {
                return Err(invalid());
            }
            let take = digits.len().min(3);
            millis = number(&digits[..take]).ok_or_else(invalid)?;
            for _ in take..3 {
                millis *= 10;
            }
        }
        let offset_minutes: i64;
        if i + 1 == b.len() && matches!(b[i], b'Z' | b'z') {
            offset_minutes = 0;
            i += 1;
        } else if i + 6 == b.len() && matches!(b[i], b'+' | b'-') && b[i + 3] == b':' {
            let oh = number(&b[i + 1..i + 3]).ok_or_else(invalid)?;
            let om = number(&b[i + 4..i + 6]).ok_or_else(invalid)?;
            if oh > 23 || om > 59 {
                return Err(invalid());
            }
            let sign = if b[i] == b'+' { 1 } else { -1 };
            offset_minutes = sign * (oh * 60 + om);
            i += 6;
        } else {
            return Err(invalid());
        }
        if i != b.len() {
            return Err(invalid());
        }
        let y = year - (month <= 2) as i64;
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let mp = month + if month > 2 { -3 } else { 9 };
        let doy = (153 * mp + 2) / 5 + day - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        let days = era * 146097 + doe - 719468;
        let seconds = days
            .checked_mul(86400)
            .and_then(|v| v.checked_add(hour * 3600 + minute * 60 + second))
            .and_then(|v| v.checked_sub(offset_minutes * 60))
            .ok_or_else(invalid)?;
        let total = seconds
            .checked_mul(1000)
            .and_then(|v| v.checked_add(millis))
            .ok_or_else(invalid)?;
        Ok(Self(total))
    }

    /// Add a validated lease duration, refusing overflow instead of wrapping.
    pub fn checked_add_lease(self, lease: LeaseDuration) -> Result<Self, OlorError> {
        self.0
            .checked_add(lease.as_millis())
            .map(Self)
            .ok_or_else(|| {
                OlorError::internal("timestamp overflow while computing lease expiration")
            })
    }
}

impl fmt::Display for Timestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms", self.0)
    }
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_i64(self.0)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        i64::deserialize(deserializer).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamps_roundtrip_through_sqlite_and_json_numbers() {
        let timestamp = Timestamp::from_unix_millis(1_763_500_000_123);
        assert_eq!(timestamp.unix_millis(), 1_763_500_000_123);
        assert_eq!(
            serde_json::to_string(&timestamp).expect("serializes"),
            "1763500000123"
        );
        assert_eq!(
            serde_json::from_str::<Timestamp>("1763500000123").expect("deserializes"),
            timestamp
        );
        assert!(serde_json::from_str::<Timestamp>("\"1763500000123\"").is_err());
    }

    #[test]
    fn snooze_duration_validates_bounds_and_serializes_as_milliseconds() {
        let duration = SnoozeDuration::from_millis(1).expect("minimum snooze");
        assert_eq!(duration.as_millis(), 1);
        assert_eq!(duration.to_string(), "1ms");
        assert_eq!(serde_json::to_string(&duration).expect("json"), "1");
        assert!(SnoozeDuration::from_millis(0).is_err());
        assert!(SnoozeDuration::from_millis(MAX_SNOOZE_MS + 1).is_err());
        assert!(
            Timestamp::from_unix_millis(i64::MAX)
                .checked_add_snooze(duration)
                .is_err()
        );
    }

    #[test]
    fn rfc3339_parser_validates_dates_offsets_and_fractional_seconds() {
        let parse = |s| {
            Timestamp::parse_rfc3339(s)
                .expect("valid timestamp")
                .unix_millis()
        };
        assert_eq!(parse("1970-01-01T00:00:00Z"), 0);
        assert_eq!(parse("1970-01-01T03:00:00+03:00"), 0);
        assert_eq!(parse("1969-12-31T21:00:00-03:00"), 0);
        assert_eq!(parse("1970-01-01T00:00:00.5Z"), 500);
        assert_eq!(parse("1970-01-01T00:00:00.123Z"), 123);
        assert_eq!(parse("1970-01-01T00:00:00.123456Z"), 123);
        assert!(Timestamp::parse_rfc3339("2024-02-29T00:00:00Z").is_ok());
        for bad in [
            "2025-02-29T00:00:00Z",
            "2024-13-01T00:00:00Z",
            "2024-04-31T00:00:00Z",
            "2024-01-01T00:00:00+24:00",
            "2024-01-01 00:00:00Z",
            "2024-01-01T00:00:00.1234567890Z",
            "2024-01-01T00:00:00+01:60",
        ] {
            let error = Timestamp::parse_rfc3339(bad).expect_err("invalid timestamp");
            assert_eq!(error.details().get("field"), Some(&json!("until")));
        }
    }

    #[test]
    fn now_is_non_negative_and_monotonic_enough() {
        let first = Timestamp::now().expect("clock is after the epoch");
        let second = Timestamp::now().expect("clock is after the epoch");
        assert!(first.unix_millis() > 0);
        assert!(second >= first);
    }

    #[test]
    fn lease_duration_validates_bounds_and_checked_addition() {
        assert_eq!(LeaseDuration::default().as_millis(), DEFAULT_LEASE_MS);
        assert!(LeaseDuration::from_millis(0).is_err());
        assert!(LeaseDuration::from_millis(-5).is_err());
        assert!(LeaseDuration::from_millis(MAX_LEASE_MS + 1).is_err());
        let lease = LeaseDuration::from_millis(500).expect("valid");
        let start = Timestamp::from_unix_millis(1_000);
        assert_eq!(
            start.checked_add_lease(lease).expect("no overflow"),
            Timestamp::from_unix_millis(1_500)
        );
        assert!(
            Timestamp::from_unix_millis(i64::MAX)
                .checked_add_lease(lease)
                .is_err()
        );
    }
}
