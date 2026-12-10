//! Writer serialization, operation replay, projections and Git checkpoints.

use super::context::Recalled;
use super::{Locked, OpTimings, Records, State, Store, get, str_of};
use crate::fs::{self, FileLock, atomic, load};
use crate::json::{self, as_int, canonical, digest};
use crate::metrics::Metrics;
use crate::model::{self, Refusal, Result, identity, now, timestamp};
use crate::retrieval::{self, SearchIndex};
use crate::text as pytext;
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// What a journaled operation keeps resident: enough to answer a repeat or
/// a receipt. Records stay in the journal on disk.
pub struct Operation {
    pub schema: i64,
    pub fingerprint: Box<str>,
    /// The canonical binding of a batch (schema 2) entry.
    binding: Option<Box<str>>,
    receipt: Box<str>,
}

impl Operation {
    fn from_entry(entry: &Value) -> Self {
        let schema = as_int(get(entry, "schema")).unwrap_or(0);
        Self {
            schema,
            fingerprint: str_of(entry, "fingerprint").into(),
            binding: entry
                .get("binding")
                .map(|b| json::canonical_string(b).into_boxed_str()),
            receipt: json::canonical_string(get(entry, "receipt")).into_boxed_str(),
        }
    }

    pub fn receipt(&self) -> Value {
        serde_json::from_str(&self.receipt).unwrap_or(Value::Null)
    }

    /// Whether this is a committed batch of exactly this binding.
    pub fn committed_for(&self, binding: &Value) -> bool {
        self.schema == 2
            && self.binding.as_deref() == Some(json::canonical_string(binding).as_str())
    }
}

fn journal_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 12 + 1 + 64 + 5
        && bytes[..12].iter().all(u8::is_ascii_digit)
        && bytes[12] == b'-'
        && model::is_hex(&name[13..77], 64)
        && name.ends_with(".json")
}

impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        fs::private_directory(root)?;
        let root = root.canonicalize()?;
        let private = fs::instance_private(&root)?.unwrap_or_else(|| root.join(".zion"));
        let manifest = root.join("instance.json");
        if fs::exists(&manifest) {
            let schema = as_int(get(&load(&manifest)?, "storage_schema"));
            if !matches!(schema, Some(1 | 2)) {
                return Err(Refusal::new(
                    "schema",
                    "Unsupported instance storage schema",
                ));
            }
        }
        for path in [
            private.clone(),
            private.join("observations"),
            private.join("jobs"),
            root.join("journal"),
            root.join("memories"),
        ] {
            if fs::is_symlink(&path) {
                return Err(Refusal::new(
                    "unsafe",
                    "Instance directories must not be symlinks",
                ));
            }
            fs::private_directory(&path)?;
        }
        let mut key = [0u8; 32];
        getrandom::fill(&mut key).expect("operating system randomness");
        let store = Self {
            metrics: Metrics::new(&private),
            root,
            private,
            state: Mutex::new(State {
                records: IndexMap::new(),
                operations: HashMap::new(),
                sequence: 0,
                index: SearchIndex::default(),
            }),
            recalled: Mutex::new(Recalled::default()),
            cursor_key: key,
            started: std::time::Instant::now(),
        };
        {
            let mut locked = store.lock()?;
            locked.refresh()?;
            // Shared pointers: projection needs the lock, not a copy.
            let records: Vec<Arc<Value>> = locked.state.records.values().cloned().collect();
            for record in &records {
                locked.project(record, false)?;
            }
        }
        Ok(store)
    }

    /// An opened store never switches private directories. Refuse further
    /// lock acquisition if a second directory appears or the original moves.
    pub(crate) fn check_private_dir(&self) -> Result<()> {
        if fs::instance_private(&self.root)?.as_deref() != Some(self.private.as_path()) {
            return Err(Refusal::new(
                "config",
                "Instance private directory changed; stop all instance processes before reopening",
            ));
        }
        Ok(())
    }

    pub fn lock(&self) -> Result<Locked<'_>> {
        let mut ignored = OpTimings::default();
        self.lock_timed(&mut ignored)
    }

    pub fn lock_timed(&self, timings: &mut OpTimings) -> Result<Locked<'_>> {
        let started = std::time::Instant::now();
        let state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.check_private_dir()?;
        let lease = FileLock::exclusive(&self.private.join("writer.lock"))?;
        self.check_private_dir()?;
        timings.lock_wait_ms += started.elapsed().as_secs_f64() * 1000.0;
        Ok(Locked {
            store: self,
            state,
            _lease: lease,
        })
    }

    /// Non-blocking variant of [`Store::lock`]; returns `Ok(None)` on either
    /// in-process state-lock or cross-process writer-lock contention.
    pub(crate) fn try_lock(&self) -> Result<Option<Locked<'_>>> {
        let state = match self.state.try_lock() {
            Ok(guard) => guard,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return Ok(None),
        };
        self.check_private_dir()?;
        let Some(lease) = FileLock::try_exclusive(&self.private.join("writer.lock"))? else {
            return Ok(None);
        };
        self.check_private_dir()?;
        Ok(Some(Locked {
            store: self,
            state,
            _lease: lease,
        }))
    }

    pub fn storage_schema(&self) -> Result<Option<i64>> {
        let manifest = self.root.join("instance.json");
        if fs::exists(&manifest) {
            Ok(as_int(get(&load(&manifest)?, "storage_schema")))
        } else {
            Ok(Some(2))
        }
    }

    pub fn upgrade_storage(&self, expected: &Value) -> Result<Value> {
        let mut locked = self.lock()?;
        locked.refresh()?;
        if as_int(expected) != Some(locked.state.sequence) {
            return Err(Refusal::with_status(
                "revision_conflict",
                "Checkpoint sequence changed before migration",
                409,
            ));
        }
        let path = self.root.join("instance.json");
        let mut manifest = load(&path)?;
        let previous = manifest
            .get("storage_schema")
            .cloned()
            .ok_or_else(fs::shape)?;
        manifest["storage_schema"] = 2.into();
        let mut bytes = canonical(&manifest);
        bytes.push(b'\n');
        atomic(&path, &bytes)?;
        Ok(
            json!({"previous_schema": previous, "storage_schema": 2, "sequence": locked.state.sequence}),
        )
    }

    pub fn execution_receipt(&self, binding: &Value, operation: &Value) -> Result<Value> {
        let name = identity(Some(operation), "operation")?;
        let key = digest(&json!([binding["owner"], binding["provider"], name]));
        let mut locked = self.lock()?;
        locked.refresh()?;
        if let Some(found) = locked.state.operations.get(&key)
            && found.committed_for(binding)
        {
            return Ok(found.receipt());
        }
        Ok(json!({"status": "unknown", "operation": operation}))
    }

    pub fn status(&self) -> Result<Value> {
        let mut locked = self.lock()?;
        locked.refresh()?;
        let mut states: IndexMap<String, i64> = IndexMap::new();
        let mut stale = 0;
        for record in locked.state.records.values() {
            *states
                .entry(str_of(record, "state").to_owned())
                .or_insert(0) += 1;
            if retrieval::stale_candidate(record)? {
                stale += 1;
            }
        }
        let mut jobs: IndexMap<String, i64> = IndexMap::new();
        let mut oldest: f64 = 0.0;
        let clock = model::clock();
        for path in fs::listing(&self.private.join("jobs"), ".json")? {
            let job = load(&path)?;
            let state = str_of(&job, "state").to_owned();
            if state != "completed" && state != "rejected" {
                let created = timestamp(str_of(&job, "created_at"))? as f64 / 1e6;
                oldest = oldest.max((clock - created).max(0.0));
            }
            *jobs.entry(state).or_insert(0) += 1;
        }
        let checkpoint = self.private.join("checkpoint.json");
        let attempt = self.private.join("checkpoint-attempt.json");
        Ok(json!({
            "schema": 1,
            "sequence": locked.state.sequence,
            "memories": states,
            "stale_candidates": stale,
            "jobs": jobs,
            "oldest_pending_seconds": if oldest == 0.0 { json!(0) } else { json::number(oldest) },
            "checkpoint": if fs::exists(&checkpoint) { load(&checkpoint)? } else { Value::Null },
            "checkpoint_attempt": if fs::exists(&attempt) { load(&attempt)? } else { Value::Null },
        }))
    }

    /// `checkpoint()`: commit the journal and projections to the instance's
    /// Git repository, optionally publishing them.
    pub fn checkpoint(&self, push: bool) -> Result<Value> {
        self.check_private_dir()?;
        let started = std::time::Instant::now();
        GIT_FAILURE.with(|last| last.take());
        let result = (|| {
            let _serial = FileLock::exclusive(&self.private.join("checkpoint.lock"))?;
            self.check_private_dir()?;
            self.checkpoint_locked(push)
        })();
        let outcome = match &result {
            Ok(_) => "ok".to_owned(),
            Err(error) => {
                let mut attempt =
                    json!({"at": now(), "outcome": error.code, "push_requested": push});
                if let Some(detail) = GIT_FAILURE.with(|last| last.take())
                    && error.code == "git"
                {
                    attempt["detail"] = detail;
                }
                let _ = atomic(
                    &self.private.join("checkpoint-attempt.json"),
                    &canonical(&attempt),
                );
                error.code.clone()
            }
        };
        self.metrics.record(
            "checkpoint",
            None,
            &outcome,
            &[],
            None,
            &[("elapsed_ms", started.elapsed().as_secs_f64() * 1000.0)],
        );
        result.map_err(|error| {
            if error.code == "unavailable" {
                Refusal::with_status(
                    "git",
                    "Git checkpoint failed; local memory remains durable",
                    503,
                )
            } else {
                error
            }
        })
    }

    fn git(&self, args: &[&str]) -> Result<String> {
        GIT_FAILURE.with(|last| last.take());
        let failed = || {
            Refusal::with_status(
                "git",
                "Git checkpoint failed; local memory remains durable",
                503,
            )
        };
        // The refusal stays generic; the step and Git's own explanation go to
        // the operator log and the checkpoint attempt receipt.
        let explain = |reason: String, stderr: &[u8]| {
            let detail = git_failure(args.first().copied().unwrap_or(""), reason, stderr);
            eprintln!(
                "{}",
                json::canonical_string(&json!({"git_failure": &detail}))
            );
            GIT_FAILURE.with(|last| last.replace(Some(detail)));
            failed()
        };
        let mut child = Command::new("git")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "commit.gpgsign=false",
                "-C",
            ])
            .arg(&self.root)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|_| failed())?;
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");
        let reader = std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stdout, &mut out);
            out
        });
        let drain = std::thread::spawn(move || {
            let mut sink = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stderr, &mut sink);
            sink
        });
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if std::time::Instant::now() > deadline {
                let _ = child.kill();
                let _ = child.wait();
                let err = drain.join().unwrap_or_default();
                return Err(explain("timeout".into(), &err));
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        let out = reader.join().unwrap_or_default();
        let err = drain.join().unwrap_or_default();
        if !status.success() {
            let reason = status
                .code()
                .map_or_else(|| "signal".to_owned(), |code| format!("exit {code}"));
            return Err(explain(reason, &err));
        }
        Ok(pytext::strip(&String::from_utf8_lossy(&out)).to_owned())
    }

    fn published(&self, revision: &Value) -> bool {
        let path = self.private.join("checkpoint.json");
        let previous = if path.is_file() {
            match load(&path) {
                Ok(previous) => previous,
                Err(_) => return false,
            }
        } else {
            json!({})
        };
        model::truthy(Some(revision))
            && get(&previous, "pushed") == &Value::Bool(true)
            && get(&previous, "revision") == revision
    }

    fn checkpoint_locked(&self, push: bool) -> Result<Value> {
        let (mut receipt, revision, changed) = {
            let mut locked = self.lock()?;
            locked.refresh()?;
            // A previous process may have committed a batch and died while
            // projecting it. Checkpoints must contain a complete projection.
            // Shared pointers: projection needs the lock, not a copy.
            let records: Vec<Arc<Value>> = locked.state.records.values().cloned().collect();
            for record in &records {
                locked.project(record, false)?;
            }
            if !fs::exists(&self.root.join(".git")) {
                self.git(&["init", "-b", "main"])?;
            }
            // Refuse to accidentally commit unrelated files staged by a human.
            let staged = self.git(&["diff", "--cached", "--name-only"])?;
            let mut paths: Vec<String> = Vec::new();
            for (directory, suffix) in [("journal", ".json"), ("memories", ".md")] {
                for path in fs::listing(&self.root.join(directory), suffix)? {
                    paths.push(format!(
                        "{directory}/{}",
                        path.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
            }
            for name in ["instance.json", ".gitignore"] {
                if self.root.join(name).is_file() {
                    paths.push(name.to_owned());
                }
            }
            let known: HashSet<&str> = paths.iter().map(String::as_str).collect();
            if pytext::splitlines(&staged)
                .iter()
                .any(|path| !known.contains(path))
            {
                return Err(Refusal::with_status(
                    "git_index",
                    "Unrelated staged files must be resolved before checkpoint",
                    409,
                ));
            }
            for chunk in paths.chunks(256) {
                let mut args = vec!["add", "--"];
                args.extend(chunk.iter().map(String::as_str));
                self.git(&args)?;
            }
            let changed = !self.git(&["diff", "--cached", "--name-only"])?.is_empty();
            let sequence = locked.state.sequence;
            if changed {
                let message = format!("Checkpoint memory through operation {sequence}");
                self.git(&[
                    "-c",
                    "user.name=Zion",
                    "-c",
                    "user.email=zion@localhost",
                    "commit",
                    "-m",
                    &message,
                ])?;
            }
            let revision =
                if self.root.join(".git/refs/heads/main").exists() || changed || sequence != 0 {
                    Value::String(self.git(&["rev-parse", "--verify", "HEAD"])?)
                } else {
                    Value::Null
                };
            let receipt = json!({
                "revision": revision,
                "sequence": sequence,
                "changed": changed,
                "pushed": false,
                "at": now(),
            });
            (receipt, revision, changed)
        };
        // Network publication must not hold the memory writer lock. The separate
        // checkpoint lock serializes publishers; push the exact committed snapshot.
        // An unchanged snapshot that the last receipt already published is not
        // pushed again; a failed or missing receipt publishes it again.
        if push && !changed && self.published(&revision) {
            receipt["pushed"] = true.into();
            receipt["push"] = "unchanged".into();
        } else if push {
            let target = format!("{}:refs/heads/main", revision.as_str().unwrap_or("None"));
            self.git(&["push", "origin", &target])?;
            receipt["pushed"] = true.into();
        }
        receipt["at"] = now().into();
        atomic(&self.private.join("checkpoint.json"), &canonical(&receipt))?;
        atomic(
            &self.private.join("checkpoint-attempt.json"),
            &canonical(&json!({"at": now(), "outcome": "ok", "push_requested": push})),
        )?;
        Ok(receipt)
    }
}

impl Locked<'_> {
    pub fn refresh_timed(&mut self, timings: &mut OpTimings) -> Result<()> {
        let started = std::time::Instant::now();
        let outcome = self.refresh();
        timings.refresh_ms += started.elapsed().as_secs_f64() * 1000.0;
        outcome
    }

    pub fn refresh(&mut self) -> Result<()> {
        let schema = self.store.storage_schema()?;
        let state = &mut *self.state;
        let mut names: Vec<String> = Vec::new();
        for path in fs::listing(&self.store.root.join("journal"), ".json")? {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            if !journal_name(&name) {
                return Err(Refusal::with_status(
                    "corrupt",
                    "Invalid journal filename",
                    500,
                ));
            }
            names.push(name);
        }
        for name in names {
            let number: i64 = name[..12].parse().unwrap_or_default();
            if number <= state.sequence {
                continue;
            }
            let operation = load(&self.store.root.join("journal").join(&name))?;
            let entry_schema = as_int(get(&operation, "schema"));
            if !matches!(entry_schema, Some(1 | 2)) || number != state.sequence + 1 {
                return Err(Refusal::with_status(
                    "corrupt",
                    "Unsupported or discontinuous memory journal",
                    500,
                ));
            }
            let key = &name[13..77];
            if get(&operation, "key") != key {
                return Err(Refusal::with_status(
                    "corrupt",
                    "Invalid journal operation",
                    500,
                ));
            }
            let records: Vec<Value> = if entry_schema == Some(1) {
                vec![get(&operation, "record").clone()]
            } else {
                match get(&operation, "records") {
                    Value::Array(records) if records.len() <= 8 => records.clone(),
                    _ => {
                        return Err(Refusal::with_status(
                            "corrupt",
                            "Invalid journal batch",
                            500,
                        ));
                    }
                }
            };
            if records.len() > 8 {
                return Err(Refusal::with_status(
                    "corrupt",
                    "Invalid journal batch",
                    500,
                ));
            }
            if entry_schema == Some(2) && schema != Some(2) {
                return Err(Refusal::with_status(
                    "schema",
                    "Batch journal requires storage schema 2",
                    500,
                ));
            }
            let mut seen = HashSet::new();
            // Validate the complete entry before publishing any of its records.
            for record in &records {
                let id = record.get("id").and_then(Value::as_str).unwrap_or_default();
                let valid = record.is_object()
                    && as_int(get(record, "schema")) == Some(1)
                    && model::is_memory_id(id)
                    && !seen.contains(id)
                    && matches!(
                        str_of(record, "state"),
                        "active" | "candidate" | "forgotten"
                    )
                    && get(record, "state").is_string()
                    && get(record, "body").is_string()
                    && as_int(get(record, "revision")).is_some();
                if !valid {
                    return Err(Refusal::with_status(
                        "corrupt",
                        "Invalid journal record",
                        500,
                    ));
                }
                let expected = state
                    .records
                    .get(id)
                    .map_or(1, |p| as_int(get(p, "revision")).unwrap_or(0) + 1);
                if as_int(get(record, "revision")) != Some(expected) {
                    return Err(Refusal::with_status(
                        "corrupt",
                        "Memory journal revision mismatch",
                        500,
                    ));
                }
                seen.insert(id.to_owned());
            }
            if state.operations.contains_key(key) {
                return Err(Refusal::with_status(
                    "corrupt",
                    "Repeated operation in journal",
                    500,
                ));
            }
            for record in records {
                let id = str_of(&record, "id").to_owned();
                state.index.forget(&id);
                state.records.insert(id, Arc::new(record));
            }
            // Repeats and receipts need only the operation's identity. Keeping
            // the whole entry would hold every superseded revision in memory;
            // the journal on disk retains them (prior_sources).
            state
                .operations
                .insert(key.to_owned(), Operation::from_entry(&operation));
            state.sequence = number;
        }
        Ok(())
    }

    /// Write a record's Markdown projection; `always` rewrites unchanged files.
    pub fn project(&mut self, record: &Value, always: bool) -> Result<()> {
        let id = str_of(record, "id").to_owned();
        self.state.index.forget(&id);
        let mut metadata = record.as_object().cloned().unwrap_or_default();
        metadata.shift_remove("body");
        let mut content = b"---\n".to_vec();
        content.extend(canonical(&Value::Object(metadata)));
        content.extend_from_slice(b"\n---\n\n");
        content.extend_from_slice(str_of(record, "body").as_bytes());
        content.push(b'\n');
        let path = self.store.root.join("memories").join(format!("{id}.md"));
        if always {
            atomic(&path, &content)?
        } else {
            fs::atomic_if_changed(&path, &content)?
        }
        Ok(())
    }

    pub fn commit_batch(
        &mut self,
        key: &str,
        fingerprint: &str,
        binding: &Value,
        records: Vec<Value>,
        operation: &Value,
    ) -> Result<Value> {
        if self.store.storage_schema()? != Some(2) {
            return Err(Refusal::new(
                "schema",
                "Upgrade storage to schema 2 before transactional writes",
            ));
        }
        let number = self.state.sequence + 1;
        let mutations: Vec<Value> = records
            .iter()
            .map(|r| json!({"id": r["id"], "revision": r["revision"], "state": r["state"]}))
            .collect();
        let receipt = json!({"status": "committed", "operation": operation, "sequence": number, "mutations": mutations});
        let entry = json!({
            "schema": 2,
            "key": key,
            "fingerprint": fingerprint,
            "binding": binding,
            "records": records,
            "receipt": receipt,
        });
        atomic(
            &self
                .store
                .root
                .join("journal")
                .join(format!("{number:012}-{key}.json")),
            &canonical(&entry),
        )?;
        self.refresh()?;
        for record in entry["records"].as_array().into_iter().flatten() {
            self.project(record, true)?;
        }
        Ok(receipt)
    }
}

/// The record store a write operates on: the durable writer or an execution
/// snapshot that stages mutations.
pub trait Ledger {
    fn records(&self) -> &Records;
    /// Whether an ID is occupied outside a scoped execution snapshot. These
    /// reservations are used only for allocation, never lookup or recall.
    fn id_reserved(&self, _id: &str) -> bool {
        false
    }
    fn private(&self) -> &Path;
    fn root(&self) -> &Path;
    fn repeat(&self, key: &str, fingerprint: &str) -> Result<Option<Value>>;
    fn commit(&mut self, key: &str, fingerprint: &str, record: Value) -> Result<Value>;
}

impl Ledger for Locked<'_> {
    fn records(&self) -> &Records {
        &self.state.records
    }

    fn private(&self) -> &Path {
        &self.store.private
    }

    fn root(&self) -> &Path {
        &self.store.root
    }

    fn repeat(&self, key: &str, fingerprint: &str) -> Result<Option<Value>> {
        match self.state.operations.get(key) {
            Some(existing) => {
                if &*existing.fingerprint != fingerprint {
                    return Err(Refusal::with_status(
                        "operation_conflict",
                        "Operation ID was used for another request",
                        409,
                    ));
                }
                Ok(Some(existing.receipt()))
            }
            None => Ok(None),
        }
    }

    fn commit(&mut self, key: &str, fingerprint: &str, record: Value) -> Result<Value> {
        let number = self.state.sequence + 1;
        let receipt = json!({
            "id": record["id"],
            "revision": record["revision"],
            "state": record["state"],
            "sequence": number,
        });
        let operation = json!({
            "schema": 1,
            "key": key,
            "fingerprint": fingerprint,
            "record": record,
            "receipt": receipt,
        });
        atomic(
            &self
                .store
                .root
                .join("journal")
                .join(format!("{number:012}-{key}.json")),
            &canonical(&operation),
        )?;
        self.refresh()?;
        // The durable journal is the commit point. A failed projection can be
        // repaired by restart; retrying the operation returns the same receipt.
        self.project(&operation["record"], true)?;
        Ok(receipt)
    }
}

impl Locked<'_> {
    pub(super) fn repeat(&self, key: &str, fingerprint: &str) -> Result<Option<Value>> {
        Ledger::repeat(self, key, fingerprint)
    }
}

/// `_prior_sources()`: excerpts verified into any journaled revision of one record.
pub fn prior_sources(root: &Path, record_id: &str) -> Result<Vec<Value>> {
    let mut sources = Vec::new();
    for path in fs::listing(&root.join("journal"), ".json")? {
        let operation = load(&path)?;
        let records: Vec<Value> = if as_int(get(&operation, "schema")) == Some(1) {
            vec![get(&operation, "record").clone()]
        } else {
            get(&operation, "records")
                .as_array()
                .cloned()
                .ok_or_else(fs::shape)?
        };
        for record in records {
            if record.get("id").and_then(Value::as_str) == Some(record_id) {
                sources.extend(record["sources"].as_array().cloned().unwrap_or_default());
            }
        }
    }
    Ok(sources)
}

thread_local! {
    /// The last failed Git step on this thread, for its checkpoint receipt.
    static GIT_FAILURE: std::cell::RefCell<Option<Value>> = const { std::cell::RefCell::new(None) };
}

static URL_USERINFO: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"://[^/@\s]+@").expect("userinfo pattern"));

/// `git_failure()`: the failed step, its reason and the last 400 bytes of
/// Git's stderr without credentials.
fn git_failure(step: &str, reason: String, stderr: &[u8]) -> Value {
    let text = String::from_utf8_lossy(stderr);
    let text = text.trim();
    let mut start = text.len().saturating_sub(400);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    let tail = URL_USERINFO.replace_all(&text[start..], "://[redacted]@");
    json!({"step": step, "reason": reason, "stderr": crate::model::redact(&tail)})
}

#[cfg(test)]
mod git_failure_tests {
    use super::*;

    #[test]
    fn git_failure_keeps_the_reason_without_credentials() {
        let stderr = "x".repeat(500)
            + "\nfatal: unable to access 'https://bot:ghp_abcdefghijklmnopqrstuv@github.com/o/r.git/': timed out\n";
        let detail = git_failure("push", "exit 128".into(), stderr.as_bytes());
        assert_eq!(detail["step"], "push");
        assert_eq!(detail["reason"], "exit 128");
        let text = detail["stderr"].as_str().unwrap();
        assert!(text.len() <= 400 && text.ends_with("timed out"));
        assert!(!text.contains("ghp_") && !text.contains("bot:"));
    }
}
