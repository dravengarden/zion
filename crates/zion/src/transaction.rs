//! An execution snapshot stages validated mutations, then appends one journal entry.

use crate::api::{MemoryApi, View};
use crate::json::digest;
use crate::model::{Refusal, Result, identity, visible};
use crate::retrieval::{SearchIndex, eligible};
use crate::store::{self, Ledger, Locked, Records, SearchOptions, Store};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::borrow::Borrow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The records `binding` can see, plus the owner's forgotten records whose
/// source events stay revoked. The Python release copied every record of the
/// owner, and 0.4.0 to 0.4.13 still copied every visible one under a size
/// bound (4 MiB, then 16 MiB). Revisions are immutable, so the snapshot now
/// shares them with the store: it costs one pointer per record and avoids
/// rejecting otherwise valid snapshots merely because the visible corpus grows.
pub(crate) fn scoped_snapshot(records: &Records, binding: &Value) -> Records {
    records
        .iter()
        .filter(|(_, record)| {
            record["owner"] == binding["owner"]
                && (record["state"] == "forgotten" || visible(record, binding))
        })
        .map(|(id, record)| (id.clone(), Arc::clone(record)))
        .collect()
}

pub struct Transaction<S: Borrow<Store>> {
    parent: S,
    pub binding: Value,
    writable: bool,
    operation: Option<String>,
    fingerprint: Option<String>,
    key: String,
    manual: bool,
    requests: Vec<(String, Value)>,
    pub changed: IndexMap<String, Value>,
    stage_version: i64,
    pub failed: bool,
    pub closed: bool,
    records: Records,
    // IDs outside the scoped snapshot still occupy the short-ID namespace.
    // Retain only their IDs for collision probing, not their record contents.
    reserved_ids: HashSet<String>,
    sequence: i64,
    index: SearchIndex,
    pub api: MemoryApi,
    /// Set by a cancellation from another thread.
    abort: Arc<AtomicBool>,
}

pub struct Options<'a> {
    pub writable: bool,
    pub operation: Option<&'a Value>,
    pub fingerprint: Option<&'a str>,
    pub manual: bool,
}

impl<S: Borrow<Store> + Clone> Transaction<S> {
    pub fn new(parent: S, binding: &Value, options: &Options) -> Result<Self> {
        let lock_store = parent.clone();
        let mut locked = lock_store.borrow().lock()?;
        locked.refresh()?;
        Self::from_locked(parent, &locked, binding, options)
    }

    pub fn from_locked(
        parent: S,
        locked: &Locked,
        binding: &Value,
        options: &Options,
    ) -> Result<Self> {
        let operation = if options.writable {
            Some(identity(options.operation, "operation")?.to_owned())
        } else {
            None
        };
        let key = digest(&json!([binding["owner"], binding["provider"], operation]));
        let owned = scoped_snapshot(&locked.state.records, binding);
        let reserved_ids = if options.writable {
            locked
                .state
                .records
                .keys()
                .filter(|id| id.starts_with("mem-") && !owned.contains_key(*id))
                .cloned()
                .collect()
        } else {
            HashSet::new()
        };
        Ok(Self {
            parent,
            binding: binding.clone(),
            writable: options.writable,
            operation,
            fingerprint: options.fingerprint.map(str::to_owned),
            key,
            manual: options.manual,
            requests: Vec::new(),
            changed: IndexMap::new(),
            stage_version: 0,
            failed: false,
            closed: false,
            records: owned,
            reserved_ids,
            sequence: locked.state.sequence,
            // Cached immutable term vectors remain keyed by record revision.
            index: locked.state.index.snapshot(),
            api: MemoryApi::new(binding),
            abort: Arc::new(AtomicBool::new(false)),
        })
    }

    pub fn abort_flag(&self) -> Arc<AtomicBool> {
        self.abort.clone()
    }

    fn ensure_open(&self) -> Result<()> {
        if self.closed || self.abort.load(Ordering::SeqCst) {
            Err(Refusal::new("cancelled", "Execution lease is closed"))
        } else {
            Ok(())
        }
    }

    /// One guest memory call. A guest cannot hide a refused mutation behind a
    /// caught exception: any refusal fails the execution.
    pub fn call(&mut self, method: &str, payload: &Value) -> Result<Value> {
        let result = self.ensure_open().and_then(|()| {
            let mut api = std::mem::replace(&mut self.api, MemoryApi::new(&Value::Null));
            let result = api.call(self, method, payload);
            self.api = api;
            result
        });
        if result.is_err() {
            self.failed = true;
        }
        result
    }

    pub fn abort(&mut self) {
        self.failed = true;
        self.closed = true;
    }

    /// Commit staged writes, or confirm a read-only snapshot, under the writer lock.
    pub fn finalize(&mut self) -> Result<Value> {
        if self.failed || self.closed || self.abort.load(Ordering::SeqCst) {
            return Err(Refusal::new(
                "cancelled",
                "Execution aborted; staged writes were discarded",
            ));
        }
        let mut locked = self.parent.borrow().lock()?;
        locked.refresh()?;
        if self.writable {
            if let Some(repeated) = Ledger::repeat(
                &locked,
                &self.key,
                self.fingerprint.as_deref().unwrap_or_default(),
            )? {
                self.closed = true;
                return Ok(repeated);
            }
            if locked.state.sequence != self.sequence {
                self.closed = true;
                return Err(Refusal::with_status(
                    "revision_conflict",
                    "Memory changed; start a new operation",
                    409,
                ));
            }
        }
        // Expiry and forgetting override even a read-only execution snapshot.
        let none = Map::new();
        for reference in self.api.references.values() {
            let id = reference["id"].as_str().unwrap_or_default();
            let mut current = locked.state.records.get(id).map(Arc::as_ref);
            if let Some(changed) = self.changed.get(id)
                && changed["revision"] == reference["revision"]
            {
                current = Some(changed);
            }
            let valid = match current {
                Some(current) => {
                    eligible(current, &self.binding, &none, false)?
                        && current["revision"] == reference["revision"]
                }
                None => false,
            };
            if !valid {
                self.closed = true;
                return Err(Refusal::with_status(
                    "revision_conflict",
                    "A recalled memory changed or was revoked",
                    409,
                ));
            }
        }
        if !self.writable {
            self.closed = true;
            return Ok(json!({"status": "read", "sequence": self.sequence}));
        }
        // Recheck evidence under the writer lock. Retention may remove an
        // observation without changing the journal sequence.
        let operation = self.operation.clone().map(Value::String);
        let mut checked = Transaction::from_locked(
            self.parent.borrow(),
            &locked,
            &self.binding,
            &Options {
                writable: true,
                operation: operation.as_ref(),
                fingerprint: self.fingerprint.as_deref(),
                manual: self.manual,
            },
        )?;
        for (method, payload) in &self.requests {
            checked.call(method, payload)?;
        }
        self.closed = true;
        let staged: Vec<Value> = checked.changed.into_values().collect();
        locked.commit_batch(
            &self.key,
            self.fingerprint.as_deref().unwrap_or_default(),
            &self.binding,
            staged,
            &operation.unwrap_or(Value::Null),
        )
    }
}

impl<S: Borrow<Store>> Ledger for Transaction<S> {
    fn records(&self) -> &Records {
        &self.records
    }

    fn id_reserved(&self, id: &str) -> bool {
        self.reserved_ids.contains(id)
    }

    fn private(&self) -> &Path {
        &self.parent.borrow().private
    }

    fn root(&self) -> &Path {
        &self.parent.borrow().root
    }

    fn repeat(&self, _key: &str, _fingerprint: &str) -> Result<Option<Value>> {
        Ok(None)
    }

    fn commit(&mut self, _key: &str, _fingerprint: &str, record: Value) -> Result<Value> {
        let id = record["id"].as_str().unwrap_or_default().to_owned();
        if self.changed.contains_key(&id) {
            return Err(Refusal::with_status(
                "revision_conflict",
                "Mutate each memory at most once per execution",
                409,
            ));
        }
        self.index.forget(&id);
        self.records.insert(id.clone(), Arc::new(record.clone()));
        self.changed.insert(id, record.clone());
        self.stage_version += 1;
        Ok(json!({
            "status": "pending",
            "ref": {"id": record["id"], "revision": record["revision"]},
            "state": record["state"],
        }))
    }
}

impl<S: Borrow<Store> + Clone> View for Transaction<S> {
    fn records(&self) -> &Records {
        &self.records
    }

    fn sequence(&self) -> i64 {
        self.sequence
    }

    fn stage_version(&self) -> i64 {
        self.stage_version
    }

    fn cursor_key(&self) -> &[u8; 32] {
        &self.parent.borrow().cursor_key
    }

    fn search(
        &mut self,
        binding: &Value,
        query: &str,
        limit: &Value,
        options: &SearchOptions,
    ) -> Result<Value> {
        self.ensure_open()?;
        store::search_in(
            &self.records,
            &mut self.index,
            self.sequence,
            binding,
            query,
            limit,
            options,
        )
    }

    fn stage(&mut self, method: &str, payload: &Value) -> Result<Value> {
        if !self.writable {
            return Err(Refusal::new(
                "read_only",
                "This execution cannot mutate memory",
            ));
        }
        if self.requests.len() >= 8 {
            return Err(Refusal::new(
                "program_limit",
                "At most eight mutations per execution",
            ));
        }
        let mut request = payload.clone();
        request["operation"] = format!("staged-{}", self.requests.len()).into();
        let binding = self.binding.clone();
        let result = if method == "put" {
            let manual = self.manual;
            store::put(self, &binding, &request, manual, None)?
        } else {
            store::forget(self, &binding, &request)?
        };
        self.requests.push((method.to_owned(), payload.clone()));
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str, project: &str, state: &str, body: &str) -> (String, Arc<Value>) {
        (
            id.to_owned(),
            Arc::new(json!({
                "id": id,
                "owner": "alice",
                "state": state,
                "scope": {"kind": "project", "id": project},
                "body": body,
            })),
        )
    }

    #[test]
    fn snapshot_keeps_visible_and_forgotten_records() {
        let records: Records = [
            record("a", "example", "active", "kept"),
            record("b", "other-project", "active", "other project"),
            record(
                "c",
                "other-project",
                "forgotten",
                "still revokes its sources",
            ),
            record("d", "example", "candidate", "kept"),
        ]
        .into_iter()
        .collect();
        let binding = json!({"owner": "alice", "project": "example", "machine": "host-a"});
        let owned = scoped_snapshot(&records, &binding);
        assert_eq!(owned.keys().collect::<Vec<_>>(), ["a", "c", "d"]);
    }

    #[test]
    fn snapshot_shares_records_past_the_former_bounds() {
        let body = "x".repeat(4096);
        let records: Records = (0..5000)
            .map(|index| record(&format!("{index:032x}"), "example", "active", &body))
            .collect();
        let binding = json!({"owner": "alice", "project": "example", "machine": "host-a"});
        let owned = scoped_snapshot(&records, &binding);
        assert_eq!(owned.len(), 5000);
        // 20 MB of bodies, beyond the 16 MiB bound of 0.4.13, without a copy.
        assert!(
            owned
                .values()
                .zip(records.values())
                .all(|(a, b)| Arc::ptr_eq(a, b))
        );
    }
}
