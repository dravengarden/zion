//! Private, bounded operational measurements and explicit operator feedback.
//!
//! No prompts, memory bodies, credentials, or raw project/session names are
//! logged. Measurements are best effort; memory durability never depends on
//! telemetry.

use crate::fs::{self, FileLock};
use crate::json::{self, as_int, canonical, digest};
use crate::model::{self, Refusal, Result, now};
use crate::retrieval::POLICY;
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

pub const RETENTION_DAYS: i64 = 35;
const DAY_BYTES: u64 = 4 * 1024 * 1024;
const ACTIONS: [&str; 33] = [
    "context",
    "search",
    "get",
    "put",
    "forget",
    "merge",
    "consolidate",
    "observe",
    "extract",
    "checkpoint",
    "query",
    "read",
    "list",
    // Retain historical action labels so archived reports still aggregate.
    "read_program",
    "execute_program",
    "receipt",
    "blitz_status",
    "blitz_read",
    "blitz_execute",
    "blitz_receipt",
    "mcp_initialize",
    "mcp_discover",
    "mcp_tools_list",
    "mcp_resources_list",
    "mcp_resource_templates_list",
    "mcp_resources_read",
    "mcp_ping",
    "mcp_notification",
    "mcp_search",
    "mcp_get",
    "mcp_put",
    "mcp_forget",
    "mcp_other",
];
const NUMBERS: [&str; 28] = [
    "condensed",
    "appended_updates",
    "dated_updates",
    "elapsed_ms",
    "hits",
    "context_bytes",
    "input_bytes",
    "output_bytes",
    "calls",
    "queue_ms",
    "mutations",
    "input_tokens",
    "cached_input_tokens",
    "output_tokens",
    "compile_ms",
    "shell_calls",
    "compiler_cache_hits",
    "repeated",
    "symbol_matches",
    "existing_memories",
    "rejected_entries",
    "dropped_sources",
    "bounded_events",
    "batched_observations",
    "lock_wait_ms",
    "refresh_ms",
    "search_ms",
    "trace_context",
];
const ERRORS: [&str; 27] = [
    "ok",
    "invalid",
    "evidence",
    "scope",
    "secret",
    "forgotten",
    "expired",
    "revision_conflict",
    "stale_evidence",
    "operation_conflict",
    "extractor_shape",
    "extractor_failed",
    "extractor_limit",
    "extractor_unavailable",
    "git",
    "git_index",
    "capacity",
    "not_found",
    "program",
    "program_limit",
    "unavailable",
    "snapshot_expired",
    "read_only",
    "cancelled",
    "schema",
    "compile",
    "shell",
];
/// Which bound a `capacity` refusal hit. Metrics hold no free text, so only
/// these fixed messages map to a reason; any other message records none.
const CAPACITY_REASONS: [(&str, &str); 10] = [
    (
        "MCP overflow capacity exceeded; request fewer results",
        "mcp_overflow",
    ),
    ("Batch get accepts at most 16 ids per request", "batch_ids"),
    ("Invalid request length", "request_length"),
    ("Zion response exceeded limit", "response_length"),
    ("MCP frame exceeded limit", "mcp_frame"),
    ("Observation exceeds its byte budget", "observation_bytes"),
    (
        "Observation retention limit reached",
        "observation_retention",
    ),
    (
        "Read exceeds byte budget; select fewer refs or the body view",
        "read_budget",
    ),
    (
        "List byte budget cannot fit one result and cursor",
        "list_budget",
    ),
    ("Select a bounded set of native threads", "native_threads"),
];

/// The metrics reason of a refusal, when it is a known capacity bound.
pub fn refusal_reason(refusal: &model::Refusal) -> Option<&'static str> {
    if refusal.code != "capacity" {
        return None;
    }
    if refusal.message == "Matrix response exceeded limit" {
        // A client may still be talking to a pinned Matrix release.
        return Some("response_length");
    }
    CAPACITY_REASONS
        .iter()
        .find(|(message, _)| *message == refusal.message)
        .map(|(_, reason)| *reason)
}

const VERDICTS: [&str; 6] = [
    "useful",
    "irrelevant",
    "stale",
    "incorrect",
    "missed",
    "unknown",
];
const RECALLS: [&str; 8] = [
    "context",
    "search",
    "get",
    "query",
    "read",
    "list",
    "read_program",
    "execute_program",
];

/// `uuid.uuid4().hex`. Retained for opaque MCP overflow resource handles.
pub fn uuid4() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("operating system randomness");
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    json::hex(&bytes)
}

/// A measurement value: integers stay integers, as in the Python events.
#[derive(Clone, Copy)]
pub enum Measure {
    Int(i64),
    Float(f64),
}

impl From<usize> for Measure {
    fn from(value: usize) -> Self {
        Measure::Int(value as i64)
    }
}

impl From<i64> for Measure {
    fn from(value: i64) -> Self {
        Measure::Int(value)
    }
}

impl From<f64> for Measure {
    fn from(value: f64) -> Self {
        Measure::Float(value)
    }
}

impl From<bool> for Measure {
    fn from(value: bool) -> Self {
        Measure::Int(i64::from(value))
    }
}

pub struct Metrics {
    private: PathBuf,
    root: PathBuf,
    failed: AtomicBool,
}

/// Acceptance workloads use a conventional project suffix. The classification
/// affects metrics only, never access grants, storage or retrieval.
fn cohort(binding: Option<&Value>) -> &'static str {
    match binding {
        None => "operator",
        Some(b) if b["provider"] == "operator" => "operator",
        Some(b)
            if b["project"].as_str().is_some_and(|project| {
                project == "acceptance" || project.ends_with("-acceptance")
            }) =>
        {
            "acceptance"
        }
        Some(_) => "production",
    }
}

fn distribution(values: &[f64]) -> Value {
    if values.is_empty() {
        return json!({"samples": 0, "p50": null, "p95": null});
    }
    let mut ordered = values.to_vec();
    ordered.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let at = |share: f64| ordered[((ordered.len() as f64 * share).ceil() as usize).max(1) - 1];
    json!({"samples": ordered.len(), "p50": json::number(at(0.5)), "p95": json::number(at(0.95))})
}

fn private_directory(path: &Path) -> std::io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    let meta = std::fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(std::io::Error::other("Metrics directory must be private"));
    }
    Ok(())
}

impl Metrics {
    pub fn new(private: &Path) -> Self {
        Self {
            private: private.to_owned(),
            root: private.join("metrics"),
            failed: AtomicBool::new(false),
        }
    }

    /// Record one authenticated MCP operation. Only finite action/outcome
    /// labels, a binding digest, duration and presence of a validated trace
    /// carrier are recorded here. No arguments, result content, URIs, trace
    /// IDs, baggage, or citations enter MCP call telemetry.
    pub fn record_mcp(
        &self,
        binding: &Value,
        method: &str,
        tool: Option<&str>,
        outcome: &str,
        elapsed: std::time::Duration,
        traced: bool,
    ) {
        let action = match (method, tool) {
            ("initialize", _) => "mcp_initialize",
            ("server/discover", _) => "mcp_discover",
            ("tools/list", _) => "mcp_tools_list",
            ("resources/list", _) => "mcp_resources_list",
            ("resources/templates/list", _) => "mcp_resource_templates_list",
            ("resources/read", _) => "mcp_resources_read",
            ("ping", _) => "mcp_ping",
            ("tools/call", Some("memory_search")) => "mcp_search",
            ("tools/call", Some("memory_get")) => "mcp_get",
            ("tools/call", Some("memory_put")) => "mcp_put",
            ("tools/call", Some("memory_forget")) => "mcp_forget",
            (method, _) if method.starts_with("notifications/") => "mcp_notification",
            _ => "mcp_other",
        };
        self.record_measures(
            action,
            Some(binding),
            outcome,
            &[],
            None,
            &[
                ("elapsed_ms", Measure::Float(elapsed.as_secs_f64() * 1000.0)),
                ("trace_context", traced.into()),
            ],
        );
    }

    /// Record one operation; returns the sample identity when it was written.
    pub fn record(
        &self,
        action: &str,
        binding: Option<&Value>,
        outcome: &str,
        citations: &[Value],
        request_id: Option<&str>,
        numbers: &[(&str, f64)],
    ) -> Option<String> {
        let numbers: Vec<(&str, Measure)> = numbers
            .iter()
            .map(|(k, v)| (*k, Measure::Float(*v)))
            .collect();
        self.record_measures(action, binding, outcome, citations, request_id, &numbers)
    }

    pub fn record_measures(
        &self,
        action: &str,
        binding: Option<&Value>,
        outcome: &str,
        citations: &[Value],
        request_id: Option<&str>,
        numbers: &[(&str, Measure)],
    ) -> Option<String> {
        self.record_refusal(
            action, binding, outcome, None, citations, request_id, numbers,
        )
    }

    /// `record_measures` with the reason of a refusal (see `refusal_reason`).
    #[allow(clippy::too_many_arguments)]
    pub fn record_refusal(
        &self,
        action: &str,
        binding: Option<&Value>,
        outcome: &str,
        reason: Option<&str>,
        citations: &[Value],
        request_id: Option<&str>,
        numbers: &[(&str, Measure)],
    ) -> Option<String> {
        if !ACTIONS.contains(&action) {
            return None;
        }
        match self.write(
            action, binding, outcome, reason, citations, request_id, numbers,
        ) {
            Ok(id) => id,
            Err(_) => {
                if !self.failed.swap(true, Ordering::Relaxed) {
                    eprintln!("Zion metrics unavailable; memory operations continue");
                }
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn write(
        &self,
        action: &str,
        binding: Option<&Value>,
        outcome: &str,
        reason: Option<&str>,
        citations: &[Value],
        request_id: Option<&str>,
        numbers: &[(&str, Measure)],
    ) -> std::io::Result<Option<String>> {
        private_directory(&self.root)?;
        let stamp = now();
        let id = match request_id {
            Some(id) if model::is_request_id(id) => id.to_owned(),
            _ => model::new_request_id(),
        };
        let provider = binding
            .and_then(|b| b.get("provider"))
            .and_then(Value::as_str);
        let mut event = json!({
            "schema": 1,
            "id": id,
            "at": stamp,
            "action": action,
            "product_version": crate::VERSION,
            "retrieval_policy": POLICY,
            "outcome": if ERRORS.contains(&outcome) { outcome } else { "unavailable" },
            "cohort": cohort(binding),
            "provider": match provider {
                Some(p) if binding.is_some() && crate::model::CLIENT_PROVIDERS.contains(&p) => p,
                _ => "operator",
            },
        });
        if let Some(binding) = binding {
            event["binding_key"] = digest(binding).into();
        }
        if let Some(reason) = reason.filter(|r| CAPACITY_REASONS.iter().any(|(_, k)| k == r)) {
            event["reason"] = reason.into();
        }
        for (key, value) in numbers {
            if !NUMBERS.contains(key) {
                continue;
            }
            match *value {
                Measure::Int(v) if (0..=1_000_000_000_000_000).contains(&v) => {
                    event[*key] = v.into()
                }
                Measure::Float(v) if v.is_finite() && (0.0..=1e15).contains(&v) => {
                    event[*key] = json::number(json::round(v, 3));
                }
                _ => {}
            }
        }
        let kept: Vec<Value> = citations
            .iter()
            .take(16)
            .filter(|c| {
                c.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(model::is_memory_id)
                    && c.get("revision").and_then(as_int).is_some()
            })
            .map(|c| json!({"id": c["id"], "revision": c["revision"]}))
            .collect();
        event["citations"] = Value::Array(kept);
        let mut encoded = canonical(&event);
        encoded.push(b'\n');
        let path = self.root.join(format!("{}.jsonl", &stamp[..10]));
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)?;
        let _lease = FileLock::exclusive_file(&file)?;
        if file.metadata()?.len() + encoded.len() as u64 > DAY_BYTES {
            let marker = self.root.join(format!("{}.saturated", &stamp[..10]));
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(marker)?;
            return Ok(None);
        }
        (&file).write_all(&encoded)?;
        Ok(Some(id))
    }

    fn cutoff(days: i64) -> String {
        model::format_instant(model::instant_now() - days * 86_400_000_000)
    }

    fn events(&self, days: i64) -> Result<Vec<Value>> {
        if !(1..=RETENTION_DAYS).contains(&days) {
            return Err(Refusal::new("invalid", "Report window must be 1..35 days"));
        }
        let cutoff = Self::cutoff(days);
        let mut events = Vec::new();
        let Ok(paths) = fs::listing(&self.root, ".jsonl") else {
            return Ok(events);
        };
        for path in paths {
            let stem = path
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let day_name = stem.len() == 10
                && stem.bytes().enumerate().all(|(i, b)| {
                    if i == 4 || i == 7 {
                        b == b'-'
                    } else {
                        b.is_ascii_digit()
                    }
                });
            if !day_name || stem.as_str() < &cutoff[..10] || fs::is_symlink(&path) {
                continue;
            }
            if std::fs::metadata(&path)
                .map(|m| m.len() > DAY_BYTES)
                .unwrap_or(true)
            {
                continue;
            }
            let Ok(file) = std::fs::File::open(&path) else {
                continue;
            };
            for line in std::io::BufReader::new(file).split(b'\n') {
                let Ok(line) = line else { break };
                // A torn final append is diagnostic loss, never memory corruption.
                let Ok(event) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                let valid = as_int(&event["schema"]) == Some(1)
                    && event["at"].as_str().is_some_and(|at| at >= cutoff.as_str())
                    && event["action"]
                        .as_str()
                        .is_some_and(|a| ACTIONS.contains(&a))
                    && matches!(
                        event["cohort"].as_str(),
                        Some("production" | "operator" | "acceptance")
                    );
                if valid {
                    events.push(event);
                }
            }
        }
        Ok(events)
    }

    pub fn feedback(&self, request_id: &Value, verdict: &Value) -> Result<Value> {
        let Some(request_id) = request_id.as_str().filter(|id| model::is_request_id(id)) else {
            return Err(Refusal::new(
                "invalid",
                "Feedback needs a recorded recall ID",
            ));
        };
        let Some(verdict) = verdict.as_str().filter(|v| VERDICTS.contains(v)) else {
            return Err(Refusal::new("invalid", "Unknown feedback verdict"));
        };
        let event = self
            .events(35)?
            .into_iter()
            .find(|e| {
                e["id"] == request_id && e["action"].as_str().is_some_and(|a| RECALLS.contains(&a))
            })
            .ok_or_else(|| {
                Refusal::with_status(
                    "not_found",
                    "Recall sample has expired or was never recorded",
                    404,
                )
            })?;
        let directory = self.private.join("feedback");
        private_directory(&directory)?;
        let result = json!({
            "schema": 1,
            "request_id": request_id,
            "verdict": verdict,
            "at": now(),
            "cohort": event["cohort"],
            "provider": event["provider"],
        });
        fs::atomic(
            &directory.join(format!("{request_id}.json")),
            &canonical(&result),
        )?;
        Ok(result)
    }

    pub fn report(&self, days: &Value) -> Result<Value> {
        let days = as_int(days)
            .ok_or_else(|| Refusal::new("invalid", "Report window must be 1..35 days"))?;
        let events = self.events(days)?;
        let mut groups: BTreeMap<(String, String, String, String, String), Group> = BTreeMap::new();
        let mut samples: VecDeque<Value> = VecDeque::new();
        for event in events {
            let text = |key: &str, default: &str| event[key].as_str().unwrap_or(default).to_owned();
            let key = (
                text("cohort", ""),
                text("provider", ""),
                text("action", ""),
                text("product_version", "legacy"),
                text("retrieval_policy", "legacy"),
            );
            let group = groups.entry(key).or_default();
            group.count += 1;
            *group.outcomes.entry(text("outcome", "")).or_insert(0) += 1;
            for (name, values) in [
                ("elapsed_ms", &mut group.elapsed),
                ("queue_ms", &mut group.queue),
            ] {
                if let Some(value) = event[name].as_f64() {
                    values.push(value);
                }
            }
            if event["hits"].as_f64().unwrap_or(0.0) > 0.0 {
                group.with_hits += 1;
            }
            if event.get("input_tokens").is_some() {
                group.usage_samples += 1;
            }
            for name in NUMBERS {
                if name == "elapsed_ms" || name == "queue_ms" {
                    continue;
                }
                if let Some(value) = event.get(name).filter(|v| v.is_number()) {
                    group.add(name, value);
                }
            }
            if event["action"] == "context" && event["cohort"] == "production" {
                if samples.len() == 20 {
                    samples.pop_front();
                }
                samples.push_back(event);
            }
        }
        let output: Vec<Value> = groups
            .into_iter()
            .map(|((cohort, provider, action, version, policy), group)| {
                json!({
                    "count": group.count,
                    "outcomes": group.outcomes,
                    "with_hits": group.with_hits,
                    "totals": group.totals,
                    "usage_samples": group.usage_samples,
                    "cohort": cohort,
                    "provider": provider,
                    "action": action,
                    "product_version": version,
                    "retrieval_policy": policy,
                    "elapsed_ms": distribution(&group.elapsed),
                    "queue_ms": distribution(&group.queue),
                })
            })
            .collect();
        let cutoff = Self::cutoff(days);
        let mut labels: IndexMap<String, i64> = IndexMap::new();
        if let Ok(paths) = fs::listing(&self.private.join("feedback"), ".json") {
            for path in paths {
                if !path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(model::is_request_id)
                    || fs::is_symlink(&path)
                    || std::fs::metadata(&path)
                        .map(|m| m.len() > 4096)
                        .unwrap_or(true)
                {
                    continue;
                }
                let Ok(raw) = std::fs::read(&path) else {
                    continue;
                };
                let Ok(value) = serde_json::from_slice::<Value>(&raw) else {
                    continue;
                };
                if value["at"].as_str().is_some_and(|at| at >= cutoff.as_str())
                    && value["cohort"] == "production"
                    && let Some(verdict) =
                        value["verdict"].as_str().filter(|v| VERDICTS.contains(v))
                {
                    *labels.entry(verdict.to_owned()).or_insert(0) += 1;
                }
            }
        }
        let mut saturated = Vec::new();
        if let Ok(paths) = fs::listing(&self.root, ".saturated") {
            for path in paths {
                let stem = path
                    .file_stem()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                if stem.as_str() >= &cutoff[..10] {
                    saturated.push(stem);
                }
            }
        }
        Ok(json!({
            // Keep the versioned report contract for existing report readers.
            "schema": "matrix.performance-report/v1",
            "generated_at": now(),
            "days": days,
            "groups": output,
            "operator_feedback": labels,
            "recent_production_recalls": samples,
            "saturated_days": saturated,
            "measurement_limits": [
                "server operation time excludes client transport and model inference",
                "hits are retrieval exposure, not proof of usefulness",
                "missing token usage is unknown, never zero-cost evidence",
                "best-effort local metrics can lose final appends on crash",
            ],
        }))
    }

    /// Write today's report and expire measurements past the retention window.
    pub fn snapshot(&self) -> Result<Value> {
        let report = self.report(&json!(14))?;
        let directory = self.private.join("reports");
        private_directory(&directory)?;
        let day = report["generated_at"].as_str().unwrap_or_default()[..10].to_owned();
        fs::atomic(&directory.join(format!("{day}.json")), &canonical(&report))?;
        let cutoff = &Self::cutoff(RETENTION_DAYS)[..10];
        let cutoff_seconds = model::timestamp(&format!("{cutoff}T00:00:00+00:00"))? as f64 / 1e6;
        let day_file = |name: &str, suffixes: &[&str]| {
            suffixes.iter().any(|suffix| {
                name.len() == 10 + suffix.len()
                    && name.ends_with(suffix)
                    && name[..10].bytes().enumerate().all(|(i, b)| {
                        if i == 4 || i == 7 {
                            b == b'-'
                        } else {
                            b.is_ascii_digit()
                        }
                    })
            })
        };
        type Pattern = Box<dyn Fn(&str) -> bool>;
        let folders: [(PathBuf, Pattern); 3] = [
            (
                self.root.clone(),
                Box::new(move |name: &str| day_file(name, &[".jsonl", ".saturated"])),
            ),
            (
                directory.clone(),
                Box::new(move |name: &str| day_file(name, &[".json"])),
            ),
            (
                self.private.join("feedback"),
                Box::new(|name: &str| name.strip_suffix(".json").is_some_and(model::is_request_id)),
            ),
        ];
        for (folder, pattern) in folders {
            let Ok(entries) = std::fs::read_dir(&folder) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                if pattern(&name)
                    && path.is_file()
                    && !fs::is_symlink(&path)
                    && fs::mtime(&path).is_ok_and(|mtime| mtime < cutoff_seconds)
                {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        Ok(report)
    }
}

#[derive(Default)]
struct Group {
    count: i64,
    outcomes: IndexMap<String, i64>,
    elapsed: Vec<f64>,
    queue: Vec<f64>,
    with_hits: i64,
    totals: Map<String, Value>,
    usage_samples: i64,
}

impl Group {
    fn add(&mut self, name: &str, value: &Value) {
        let current = self.totals.get(name).cloned().unwrap_or(json!(0));
        let sum = match (as_int(&current), as_int(value)) {
            (Some(a), Some(b)) => json!(a + b),
            _ => json::number(current.as_f64().unwrap_or(0.0) + value.as_f64().unwrap_or(0.0)),
        };
        self.totals.insert(name.to_owned(), sum);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_refusals_name_their_bound() {
        let overflow = Refusal::new(
            "capacity",
            "MCP overflow capacity exceeded; request fewer results",
        );
        assert_eq!(refusal_reason(&overflow), Some("mcp_overflow"));
        for message in [
            "Zion response exceeded limit",
            "Matrix response exceeded limit",
        ] {
            assert_eq!(
                refusal_reason(&Refusal::new("capacity", message)),
                Some("response_length")
            );
        }
        assert_eq!(
            refusal_reason(&Refusal::new("capacity", "anything else")),
            None
        );
        assert_eq!(
            refusal_reason(&Refusal::new("invalid", "Invalid request length")),
            None
        );
        // Every mapped message is still raised somewhere, so the table cannot
        // silently go stale when a refusal is reworded.
        let sources = [
            include_str!("adapters.rs"),
            include_str!("api.rs"),
            include_str!("migration.rs"),
            include_str!("mcp.rs"),
            include_str!("service.rs"),
            include_str!("service/dispatch.rs"),
            include_str!("service/transport.rs"),
            include_str!("store.rs"),
            include_str!("store/context.rs"),
            include_str!("store/identifiers.rs"),
            include_str!("store/journal.rs"),
            include_str!("store/mutations.rs"),
            include_str!("store/observations.rs"),
            include_str!("store/queries.rs"),
        ]
        .concat();
        for (message, _) in CAPACITY_REASONS {
            assert!(sources.contains(&format!("\"{message}\"")), "{message}");
        }
    }

    #[test]
    fn metrics_cohorts_use_generic_project_names() {
        assert_eq!(cohort(None), "operator");
        for (project, provider, expected) in [
            ("example", "codex", "production"),
            ("acceptance", "claude", "acceptance"),
            ("example-acceptance", "codex", "acceptance"),
            ("example-acceptance", "operator", "operator"),
        ] {
            assert_eq!(
                cohort(Some(&json!({"project": project, "provider": provider}))),
                expected
            );
        }
    }

    #[test]
    fn recall_samples_feedback_and_retention_accept_short_and_legacy_ids() {
        struct TempRoot(PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir =
            TempRoot(std::env::temp_dir().join(format!("zion-metrics-ids-{}", fs::random_hex(8))));
        private_directory(&dir.0).unwrap();
        let metrics = Metrics::new(&dir.0);
        let binding = json!({"provider": "codex", "project": "matrix"});
        let valid_citations = [
            json!({"id": "mem-0123abcx", "revision": 2}),
            json!({"id": "0123456789abcdef0123456789abcdef", "revision": 1}),
        ];
        let mut citations = valid_citations.to_vec();
        citations.push(json!({"id": "req-0123abcxyz", "revision": 1}));
        let minted = metrics
            .record_measures("context", Some(&binding), "ok", &citations, None, &[])
            .unwrap();
        assert!(minted.starts_with("req-") && model::is_request_id(&minted));
        let legacy = "a".repeat(32);
        let supplied = if minted == "req-0123abcxyz" {
            "req-0000000000"
        } else {
            "req-0123abcxyz"
        };
        for id in [&minted[..], &legacy, supplied] {
            if id != minted {
                let recorded = metrics
                    .record_measures("context", Some(&binding), "ok", &citations, Some(id), &[])
                    .unwrap();
                assert_eq!(recorded, id);
            }
            let feedback = metrics.feedback(&json!(id), &json!("useful")).unwrap();
            assert_eq!(feedback["request_id"], id);
            assert_eq!(feedback["verdict"], "useful");
        }
        let events = metrics.events(1).unwrap();
        assert_eq!(events.len(), 3);
        for event in events {
            assert_eq!(event["citations"], json!(valid_citations));
        }
        let err = metrics
            .feedback(&json!("mem-0123abcx"), &json!("useful"))
            .unwrap_err();
        assert_eq!(err.code, "invalid");

        let directory = dir.0.join("feedback");
        let paths = [&minted[..], &legacy, supplied].map(|id| directory.join(format!("{id}.json")));
        let unrelated = directory.join("req-0123abcxyi.json");
        std::fs::copy(&paths[0], &unrelated).unwrap();
        assert_eq!(
            metrics.report(&json!(1)).unwrap()["operator_feedback"]["useful"],
            3
        );
        let old = std::time::SystemTime::now()
            - std::time::Duration::from_secs((RETENTION_DAYS as u64 + 2) * 86_400);
        for path in paths.iter().chain(std::iter::once(&unrelated)) {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        metrics.snapshot().unwrap();
        assert!(paths.iter().all(|path| !path.exists()));
        assert!(
            unrelated.exists(),
            "retention must only remove feedback identities"
        );
    }
}
