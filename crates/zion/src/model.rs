//! Validation and identity shared by every Zion interface.

mod identifiers;
mod primitives;
mod principal;
mod time;

pub use identifiers::{
    LEGACY_MEMORY_ID_HINT, MEMORY_ID_PATTERN, REQUEST_ID_PATTERN, derive_memory_id,
    encode_crockford_bits, identity, is_hex, is_identity, is_legacy_memory_id, is_memory_id,
    is_request_id, new_request_id,
};
pub use primitives::{map, redact, terms, text, truthy};
pub use principal::{CLIENT_PROVIDERS, Principal, scope_for, visible};
pub use time::{Instant, clock, format_instant, instant_now, now, timestamp};

use serde_json::{Value, json};
use std::fmt;

/// A refused operation: a stable code, a human message and an HTTP status.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub code: String,
    pub message: String,
    pub status: u16,
}

impl Refusal {
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self::with_status(code, message, 400)
    }

    pub fn with_status(code: &str, message: impl Into<String>, status: u16) -> Self {
        Self {
            code: code.to_owned(),
            message: message.into(),
            status,
        }
    }

    pub fn body(&self) -> Value {
        json!({"error": self.code, "message": self.message})
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for Refusal {}

impl From<std::io::Error> for Refusal {
    fn from(_: std::io::Error) -> Self {
        Refusal::with_status("unavailable", "Memory operation unavailable", 503)
    }
}

pub type Result<T> = std::result::Result<T, Refusal>;
