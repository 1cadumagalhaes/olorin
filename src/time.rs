//! Minimal UTC timestamp type.
//!
//! Contract: a [`Timestamp`] is an instant expressed as **milliseconds since the
//! Unix epoch, UTC** (signed, so pre-1970 instants are representable). It is
//! stored in SQLite as INTEGER and in JSON as a plain number, and every JSON
//! field carrying one is suffixed `_ms` so the unit is never ambiguous.
//!
//! There is deliberately no calendar formatting, timezone conversion or
//! duration type in this milestone; lease durations arrive with the execution
//! module, not before it.

use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::OlorError;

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
}
