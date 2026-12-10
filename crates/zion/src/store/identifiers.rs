//! Resolve stable topic identities against the ledger, including occupied IDs.

use super::{Ledger, Records};
use crate::model::{self, Refusal, Result};
use serde_json::Value;

/// Address a topic without renaming an existing record. All states, including
/// forgotten records, reserve their IDs permanently. Probe under the writer
/// lock (or its snapshot) so the revision check applies to the same record.
pub(super) fn resolve_memory_id(
    ledger: &impl Ledger,
    owner: &Value,
    scope: &Value,
    topic: &str,
) -> Result<String> {
    resolve_in_records(ledger.records(), owner, scope, topic)
}

/// Shared by online allocation and the offline migration, over all occupied
/// IDs, including tombstones and scopes invisible to a caller.
pub(crate) fn resolve_in_records(
    records: &Records,
    owner: &Value,
    scope: &Value,
    topic: &str,
) -> Result<String> {
    let matches = |record: &Value| {
        record["owner"] == *owner && record["scope"] == *scope && record["topic"] == topic
    };
    for salt in 0..=u32::MAX {
        let id = model::derive_memory_id(owner, scope, topic, salt);
        match records.get(&id) {
            Some(record) if matches(record) => return Ok(id),
            None => {
                // An issued ID remains authoritative even if a migration
                // reserved it outside the current probe chain.
                if let Some((issued, _)) = records.iter().find(|(_, record)| matches(record)) {
                    return Ok(issued.clone());
                }
                return Ok(id);
            }
            _ => {}
        }
    }
    Err(Refusal::new("capacity", "Memory ID salts exhausted"))
}
