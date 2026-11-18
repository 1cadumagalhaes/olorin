//! Caller-supplied idempotency key.
//!
//! A key is opaque text, not an entity id: it does not have to be a UUID and it
//! is never derived from a title or other content. Validation is intentionally
//! strict but content-agnostic:
//!
//! * 1 to [`MAX_IDEMPOTENCY_KEY_BYTES`] bytes of UTF-8;
//! * no ASCII control characters (including NUL);
//! * no leading or trailing whitespace, so shell copy/paste cannot silently
//!   create a different key than the one the caller believes it supplied.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const MAX_IDEMPOTENCY_KEY_BYTES: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IdempotencyKey(String);

impl IdempotencyKey {
    pub fn parse(value: &str) -> Result<Self, KeyError> {
        if value.is_empty() {
            return Err(KeyError::new("idempotency key must not be empty"));
        }
        if value.len() > MAX_IDEMPOTENCY_KEY_BYTES {
            return Err(KeyError::new(format!(
                "idempotency key must be at most {MAX_IDEMPOTENCY_KEY_BYTES} bytes, found {}",
                value.len()
            )));
        }
        if value.chars().any(char::is_control) {
            return Err(KeyError::new(
                "idempotency key must not contain control characters",
            ));
        }
        if value.trim() != value {
            return Err(KeyError::new(
                "idempotency key must not start or end with whitespace",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for IdempotencyKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyError {
    message: String,
}

impl KeyError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for KeyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for KeyError {}

impl Serialize for IdempotencyKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for IdempotencyKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        IdempotencyKey::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_opaque_caller_text() {
        for value in [
            "retry-1",
            "0190aef3-2f3c-7c1a-8b1d-3f2c4d5e6f70",
            "team alpha / ticket 42 / attempt #2",
            "clé-idempotente",
        ] {
            let key = IdempotencyKey::parse(value).expect("opaque text is allowed");
            assert_eq!(key.as_str(), value);
        }

        let longest = "k".repeat(MAX_IDEMPOTENCY_KEY_BYTES);
        assert!(IdempotencyKey::parse(&longest).is_ok());
    }

    #[test]
    fn rejects_empty_whitespace_control_and_overlong_keys() {
        assert!(IdempotencyKey::parse("").is_err());
        assert!(IdempotencyKey::parse(" padded").is_err());
        assert!(IdempotencyKey::parse("padded ").is_err());
        assert!(IdempotencyKey::parse("tab\there").is_err());
        assert!(IdempotencyKey::parse("nul\0here").is_err());
        let too_long = "k".repeat(MAX_IDEMPOTENCY_KEY_BYTES + 1);
        let error = IdempotencyKey::parse(&too_long).expect_err("too long");
        assert!(error.message().contains("at most"));
    }

    #[test]
    fn serde_roundtrips_and_revalidates() {
        let key = IdempotencyKey::parse("retry-1").expect("valid");
        let json = serde_json::to_string(&key).expect("serializes");
        assert_eq!(json, "\"retry-1\"");
        assert_eq!(
            serde_json::from_str::<IdempotencyKey>(&json).expect("deserializes"),
            key
        );
        assert!(serde_json::from_str::<IdempotencyKey>("\"\"").is_err());
    }
}
