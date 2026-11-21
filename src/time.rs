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
