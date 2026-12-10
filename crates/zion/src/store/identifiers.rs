//! Resolve stable topic identities against the ledger, including occupied IDs.

use super::Ledger;
use crate::json::digest;
use crate::model::{self, Refusal, Result};
use serde_json::{Value, json};

/// Address a topic without renaming an existing record. All states, including
/// forgotten records, reserve their IDs permanently. Probe under the writer
/// lock (or its snapshot) so the revision check applies to the same record.
pub(super) fn resolve_memory_id(
    ledger: &impl Ledger,
    owner: &Value,
    scope: &Value,
    topic: &str,
) -> Result<String> {
    let matches = |record: &Value| {
        record["owner"] == *owner && record["scope"] == *scope && record["topic"] == topic
    };
    let legacy = digest(&json!([owner, scope, topic]))[..32].to_owned();
    if ledger.records().get(&legacy).is_some_and(|r| matches(r)) {
        return Ok(legacy);
    }
    for salt in 0..=u32::MAX {
        let id = model::derive_memory_id(owner, scope, topic, salt);
        match ledger.records().get(&id) {
            Some(record) if matches(record) => return Ok(id),
            None if !ledger.id_reserved(&id) => return Ok(id),
            _ => {}
        }
    }
    Err(Refusal::new("capacity", "Memory ID salts exhausted"))
}
