//! File-backed memory store, with one shared writer state and focused policies.
//!
//! The journal is the authority. `memories/*.md` projections, the in-memory
//! records and the search index are rebuilt from it.

mod context;
mod identifiers;
mod journal;
mod mutations;
mod observations;
mod queries;

pub use context::{CONTEXT_HEADER, CONTEXT_QUERY_BYTES};
pub(crate) use identifiers::resolve_in_records;
pub use journal::{Ledger, Operation, STORAGE_SCHEMA, prior_sources};
pub(crate) use journal::{projection, replay_entries};
pub use mutations::{KINDS, MAX_SOURCES, forget, put};
pub use observations::Archive;
pub use queries::{SearchOptions, search_in};

use crate::fs::FileLock;
use crate::metrics::Metrics;
use crate::model::{format_instant, instant_now};
use crate::retrieval::SearchIndex;
use context::Recalled;
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

/// Current records by id. Each revision is immutable once committed, so an
/// execution snapshot shares them instead of copying the store.
pub type Records = IndexMap<String, Arc<Value>>;

/// The writer's view of the journal.
pub struct State {
    pub records: Records,
    /// Operation key -> what repeats and receipts need of the entry.
    pub operations: HashMap<String, Operation>,
    pub sequence: i64,
    pub index: SearchIndex,
}

pub struct Store {
    pub root: PathBuf,
    pub private: PathBuf,
    state: Mutex<State>,
    recalled: Mutex<Recalled>,
    pub cursor_key: [u8; 32],
    pub metrics: Metrics,
    started: std::time::Instant,
}

/// The writer lock: the in-process mutex and the instance flock.
pub struct Locked<'a> {
    pub store: &'a Store,
    pub state: MutexGuard<'a, State>,
    _lease: FileLock,
}

fn get<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).unwrap_or(&Value::Null)
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    get(value, key).as_str().unwrap_or_default()
}

/// Breakdown of lock wait, journal refresh, and search time for metrics.
#[derive(Clone, Copy, Debug, Default)]
pub struct OpTimings {
    pub lock_wait_ms: f64,
    pub refresh_ms: f64,
    pub search_ms: f64,
}

pub fn format_now() -> String {
    format_instant(instant_now())
}
