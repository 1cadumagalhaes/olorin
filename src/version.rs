//! Positive, checked counters: `Version` and `Generation`.
//!
//! Both are distinct newtypes over [`std::num::NonZeroI64`]. Zero and negative
//! values are rejected at every boundary (constructor, serde, SQLite decode),
//! increments are checked, and overflow is an error rather than a wrap or a
//! truncated cast. The two types are not interchangeable: a generation number
//! can never be passed where a record version is expected.

use std::fmt;
use std::num::NonZeroI64;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Failure to build or increment a positive counter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CounterError {
    message: String,
}

impl CounterError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for CounterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for CounterError {}

macro_rules! positive_counter {
    ($(#[$meta:meta])* $name:ident, $label:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(NonZeroI64);

        impl $name {
            /// First valid value (1) for a freshly created record.
            pub const INITIAL: Self = match NonZeroI64::new(1) {
                Some(value) => Self(value),
                None => panic!("1 is non-zero"),
            };

            /// Validate a caller- or database-supplied value.
            pub fn new(value: i64) -> Result<Self, CounterError> {
                NonZeroI64::new(value)
                    .filter(|_| value > 0)
                    .map(Self)
                    .ok_or_else(|| {
                        CounterError::new(format!(
                            "{} must be a positive integer, found {}",
                            $label, value
                        ))
                    })
            }

            /// Decode the SQLite INTEGER form; identical validation to [`Self::new`].
            pub fn from_db(value: i64) -> Result<Self, CounterError> {
                Self::new(value)
            }

            /// Encode the SQLite INTEGER form.
            pub fn to_db(self) -> i64 {
                self.0.get()
            }

            pub const fn get(self) -> i64 {
                self.0.get()
            }

            /// Build from an already-validated positive non-zero value.
            /// The caller is responsible for the value being positive; prefer
            /// [`Self::new`] for untrusted input.
            pub const fn from_non_zero(value: NonZeroI64) -> Self {
                Self(value)
            }

            /// Increment, refusing overflow instead of wrapping.
            pub fn checked_next(self) -> Result<Self, CounterError> {
                let next = self.0.get().checked_add(1).ok_or_else(|| {
                    CounterError::new(format!(
                        "{} overflow: {} cannot be incremented",
                        $label,
                        self.0.get()
                    ))
                })?;
                Ok(Self::from_non_zero(
                    NonZeroI64::new(next).expect("positive value incremented by one stays positive"),
                ))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.get())
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", $label, self.0.get())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_i64(self.0.get())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = i64::deserialize(deserializer)?;
                $name::new(raw).map_err(serde::de::Error::custom)
            }
        }
    };
}

positive_counter!(
    /// Optimistic-concurrency version of a mutable record.
    Version,
    "version"
);

positive_counter!(
    /// Monotonic fencing generation of a mutating record (for example a claim).
    Generation,
    "generation"
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_reject_zero_and_negative_values() {
        assert_eq!(
            Version::new(0),
            Err(CounterError::new(
                "version must be a positive integer, found 0"
            ))
        );
        assert!(Version::new(-1).is_err());
        assert!(Version::new(i64::MIN).is_err());
        assert!(Generation::new(0).is_err());
        assert_eq!(Version::new(1).map(Version::get), Ok(1));
        assert_eq!(Version::INITIAL.get(), 1);
        assert_eq!(Generation::INITIAL.get(), 1);
        assert_eq!(Version::from_db(2).map(Version::to_db), Ok(2));
        assert!(Version::from_db(-3).is_err());
    }

    #[test]
    fn increments_are_checked_and_overflow_is_an_error() {
        let version = Version::new(41).expect("valid");
        let next = version.checked_next().expect("increments");
        assert_eq!(next.get(), 42);
        assert_eq!(version.get(), 41);

        let max = Version::new(i64::MAX).expect("valid");
        let error = max.checked_next().expect_err("overflow must be reported");
        assert!(error.message().contains("overflow"));

        let generation = Generation::INITIAL.checked_next().expect("increments");
        assert_eq!(generation.get(), 2);
    }

    #[test]
    fn serde_uses_plain_numbers_and_rejects_non_positive() {
        let version = Version::new(7).expect("valid");
        assert_eq!(serde_json::to_string(&version).expect("serializes"), "7");
        assert_eq!(
            serde_json::from_str::<Version>("7").expect("deserializes"),
            version
        );

        assert!(serde_json::from_str::<Version>("0").is_err());
        assert!(serde_json::from_str::<Generation>("-2").is_err());
        assert!(serde_json::from_str::<Version>("\"7\"").is_err());
    }

    #[test]
    fn versions_and_generations_are_distinct_types() {
        fn requires_version(_: Version) {}
        requires_version(Version::INITIAL);
        // A `Generation` cannot be passed here; that is enforced by the type
        // system, so the assertion is the successful compile of the line above.
        assert_eq!(Generation::INITIAL.get(), 1);
    }
}
