//! Durable asynchronous learning, with a replaceable bounded inference driver.

use crate::fs::{self, FileLock, atomic, load};
use crate::json::{self, as_int, canonical, canonical_string, digest};
use crate::metrics::Measure;
use crate::model::{self, Refusal, Result, now, timestamp};
use crate::prompts::EXTRACTION;
use crate::store::{SearchOptions, Store};
use crate::text;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::io::{Read, Seek, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

pub const POLICY: &str = "evidence-deltas-v4";
/// Entry refusals that a repeated attempt cannot change. Anything else leaves
/// the job pending with a bounded, shrinking retry.
pub const PERMANENT: [&str; 10] = [
    "evidence",
    "scope",
    "secret",
    "forgotten",
    "expired",
    "revision_conflict",
    "stale_evidence",
    "operation_conflict",
    "invalid",
    "extractor_shape",
];
const MAX_ATTEMPTS: i64 = 5;
/// Seconds an unavailable extractor waits before its job is offered again.
const UNAVAILABLE_BACKOFF: f64 = 600.0;
const EVENT_TEXT_LIMIT: usize = 65536;
/// A session's turns are learned together once it pauses: per-turn extraction
/// paid the fixed prompt cost every turn and recorded intermediate states.
/// One answer holds at most 12 changes; a replay of 20-turn batches lost
/// durable lessons that per-turn extraction kept, so batches stay small.
pub const BATCH_BYTES: usize = 120_000;
const BATCH_TURNS: usize = 6;
const EXISTING_MEMORIES: usize = 24;
/// What the extractor needs to update a memory: its identity, revision and
/// current claims. Provenance stays out: an update keeps earlier excerpts on
/// its own, and re-citing one cannot pass the newer-evidence check.
const RECALLED_FIELDS: [&str; 8] = [
    "scope",
    "topic",
    "kind",
    "title",
    "body",
    "revision",
    "state",
    "updated_at",
];
const OUTPUT_LIMIT: u64 = 1_048_576;

fn tempfile() -> Result<std::fs::File> {
    let directory = std::env::temp_dir();
    let path = directory.join(format!(".zion-{}", fs::random_hex(8)));
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)?;
    std::fs::remove_file(&path)?;
    Ok(file)
}

fn size(file: &std::fs::File) -> u64 {
    file.metadata().map(|m| m.len()).unwrap_or(0)
}

fn kill_group(child: &std::process::Child) {
    // SAFETY: signalling the child's own process group.
    unsafe {
        libc::killpg(child.id() as i32, libc::SIGKILL);
    }
}

/// Run an argv with `input` on stdin in its own process group; wait at most
/// `timeout`, refusing output beyond 1 MiB on either stream.
fn spawn_bounded(
    command: &mut Command,
    input: Vec<u8>,
    timeout: Duration,
    stdout: &std::fs::File,
    stderr: Option<&std::fs::File>,
    limit: impl Fn() -> Refusal,
) -> Result<std::process::ExitStatus> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::from(stdout.try_clone()?))
        .stderr(match stderr {
            Some(file) => Stdio::from(file.try_clone()?),
            None => Stdio::null(),
        })
        .process_group(0);
    let mut child = command.spawn()?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Ok(status);
        }
        if Instant::now() > deadline
            || size(stdout) > OUTPUT_LIMIT
            || stderr.is_some_and(|e| size(e) > OUTPUT_LIMIT)
        {
            break Err(limit());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // A descendant may outlive the leader and keep stdin open; end the whole
    // group either way. The feeder then fails with a broken pipe; it is never
    // waited for without bound (CPython joined it for at most one second).
    kill_group(&child);
    let _ = child.wait();
    let deadline = Instant::now() + Duration::from_secs(1);
    while !writer.is_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    status
}

fn read_all(file: &std::fs::File, limit: u64) -> Result<Vec<u8>> {
    let mut file = file.try_clone()?;
    file.seek(std::io::SeekFrom::Start(0))?;
    let mut out = Vec::new();
    file.take(limit).read_to_end(&mut out)?;
    Ok(out)
}

/// `run_driver()`: one bounded inference through the configured extractor argv.
pub fn run_driver(
    command: &[String],
    value: &Value,
    timeout: u64,
    answer: &str,
    maximum: usize,
) -> Result<Value> {
    if command.is_empty() || command.iter().any(String::is_empty) {
        return Err(Refusal::new("config", "Extractor requires an argv array"));
    }
    // Temporary files bound memory use even if a defective driver floods output.
    let output = tempfile()?;
    let error = tempfile()?;
    let mut process = Command::new(&command[0]);
    process.args(&command[1..]);
    let status = spawn_bounded(
        &mut process,
        canonical(value),
        Duration::from_secs(timeout),
        &output,
        Some(&error),
        || {
            Refusal::with_status(
                "extractor_limit",
                "Extractor exceeded time/output limit",
                503,
            )
        },
    )?;
    if !status.success() {
        // The driver reports its own refusal code on stderr; keep it visible.
        let detail = String::from_utf8_lossy(&read_all(&error, 4096)?).into_owned();
        let mut code = String::new();
        for line in text::splitlines(&detail).into_iter().rev() {
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(line) {
                code = map.get("error").map(py_str).unwrap_or_default();
                break;
            }
        }
        if code == "extractor_unavailable" {
            return Err(Refusal::with_status(
                "extractor_unavailable",
                "Extractor unavailable; observation remains queued",
                503,
            ));
        }
        let mut message = "Extractor failed; observation remains queued".to_owned();
        if !code.is_empty() {
            message.push_str(&format!(" ({code})"));
        }
        return Err(Refusal::with_status("extractor_failed", message, 503));
    }
    let raw = read_all(&output, OUTPUT_LIMIT + 1)?;
    if raw.len() as u64 > OUTPUT_LIMIT {
        return Err(Refusal::with_status(
            "extractor_limit",
            "Extractor output exceeded limit",
            503,
        ));
    }
    let result: Value = serde_json::from_slice(&raw).map_err(|_| fs::shape())?;
    let valid = result
        .get(answer)
        .and_then(Value::as_array)
        .is_some_and(|items| items.len() <= maximum);
    if !valid {
        return Err(Refusal::with_status(
            "extractor_shape",
            "Extractor returned an invalid memory batch",
            502,
        ));
    }
    Ok(result)
}

/// Python `str()` of a JSON value, as f-strings render it.
pub fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) if !json::is_int(n) => match json::parsed(n) {
            json::Parsed::Float(value) if value.is_infinite() => {
                if value > 0.0 { "inf" } else { "-inf" }.into()
            }
            json::Parsed::Float(value) => json::float_repr(value),
            json::Parsed::Int(token) => token,
        },
        other => canonical_string(other),
    }
}

/// `bounded_events()`: give a retried driver less evidence than the attempt
/// that timed out. Verification still reads the complete observation.
fn bounded_events(observation: &Value, attempts: i64) -> (Vec<Value>, usize) {
    let shift = 2 * (attempts - 1).max(0) as u32;
    let limit = (EVENT_TEXT_LIMIT.checked_shr(shift).unwrap_or(0)).max(4096);
    let mut bounded = 0;
    let mut events = Vec::new();
    for event in observation["events"].as_array().into_iter().flatten() {
        let mut shown = event.clone();
        let content = event["text"].as_str().unwrap_or_default();
        let length = text::length(content);
        if length > limit {
            let (head, tail) = (limit * 3 / 4, limit / 4);
            let omitted = length - head - tail;
            let start: String = content.chars().take(head).collect();
            let end: String = content.chars().skip(length - tail).collect();
            shown["text"] =
                format!("{start}\n[... {omitted} characters omitted ...]\n{end}").into();
            bounded += 1;
        }
        // Short ids are copied faithfully; long observation hashes were
        // abbreviated. The worker qualifies them again before verifying.
        shown["id"] = event["id"].clone();
        shown["observed_at"] = observation["observed_at"].clone();
        events.push(shown);
    }
    (events, bounded)
}

struct Pending {
    created: String,
    name: String,
    path: PathBuf,
    job: Value,
}

fn member_ids(job: &Value) -> Vec<String> {
    job["members"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m.as_str().map(str::to_owned))
        .collect()
}

/// `select()`: lead job paths and their member ids, in creation order.
///
/// Without an idle window every job is its own batch. With one, a session's
/// pending turns wait until it has been quiet for `idle` seconds, its oldest
/// turn is `max_wait` seconds old, or they reach `batch_bytes`; they are then
/// grouped up to `batch_bytes` each. An interrupted batch replays its members.
fn select(
    store: &Store,
    idle: f64,
    max_wait: f64,
    batch_bytes: usize,
) -> Result<Vec<(PathBuf, Vec<String>)>> {
    let clock = model::clock();
    let mut pending = Vec::new();
    for path in fs::listing(&store.private.join("jobs"), ".json")? {
        let job = load(&path)?;
        if matches!(
            job["state"].as_str(),
            Some("completed" | "rejected" | "batched")
        ) {
            continue;
        }
        if job
            .get("retry_after")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            > clock
        {
            continue;
        }
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        pending.push(Pending {
            created: job["created_at"].as_str().unwrap_or_default().to_owned(),
            name,
            path,
            job,
        });
    }
    pending.sort_by(|a, b| (&a.created, &a.name).cmp(&(&b.created, &b.name)));
    // A worker stopped between recording a lead's members and marking them can
    // leave members pending; they belong to that lead, never to a new batch.
    let claimed: std::collections::HashSet<String> =
        pending.iter().flat_map(|p| member_ids(&p.job)).collect();
    pending.retain(|p| !claimed.contains(p.job["id"].as_str().unwrap_or_default()));
    if idle <= 0.0 {
        return Ok(pending
            .into_iter()
            .map(|p| (p.path, member_ids(&p.job)))
            .collect());
    }
    let mut sessions: indexmap::IndexMap<String, Vec<(Pending, usize)>> = indexmap::IndexMap::new();
    for item in pending {
        let observed = load(&store.private.join("observations").join(format!(
            "{}.json",
            item.job["id"].as_str().unwrap_or_default()
        )));
        let (key, size) = match observed {
            Ok(observation) if observation["events"].is_array() => (
                digest(&observation["binding"]),
                observation["events"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|e| e["text"].as_str().unwrap_or_default().len())
                    .sum(),
            ),
            _ => (item.name.clone(), 0),
        };
        sessions.entry(key).or_default().push((item, size));
    }
    let mut ready: Vec<(String, PathBuf, Vec<String>)> = Vec::new();
    for group in sessions.values() {
        let newest = timestamp(&group[group.len() - 1].0.created)? as f64 / 1e6;
        let oldest = timestamp(&group[0].0.created)? as f64 / 1e6;
        let flush = clock - newest >= idle
            || clock - oldest >= max_wait
            || group.iter().map(|g| g.1).sum::<usize>() >= batch_bytes;
        let mut index = 0;
        while index < group.len() {
            let (item, size) = &group[index];
            index += 1;
            let existing = member_ids(&item.job);
            if !existing.is_empty() {
                ready.push((item.created.clone(), item.path.clone(), existing));
                continue;
            }
            if !flush {
                break;
            }
            let (mut members, mut used) = (Vec::new(), *size);
            while index < group.len()
                && member_ids(&group[index].0.job).is_empty()
                && used + group[index].1 <= batch_bytes
                && members.len() + 1 < BATCH_TURNS
            {
                members.push(
                    group[index].0.job["id"]
                        .as_str()
                        .unwrap_or_default()
                        .to_owned(),
                );
                used += group[index].1;
                index += 1;
            }
            ready.push((item.created.clone(), item.path.clone(), members));
        }
    }
    ready.sort_by(|a, b| (&a.0, a.1.file_name()).cmp(&(&b.0, b.1.file_name())));
    Ok(ready
        .into_iter()
        .map(|(_, path, members)| (path, members))
        .collect())
}

/// Seconds `infer-codex` lets native Codex run. Luna max reasons in one
/// continuous stream whose length varies: on 0.4.6 9% of jobs passed 180 s
/// and were killed with all their reasoning spent, while retries of the same
/// input finished in 90-155 s.
pub const NATIVE_TIMEOUT: u64 = 300;

/// Seconds the worker allows an extractor process; longer than
/// `NATIVE_TIMEOUT`, so the native driver reports its own timeout first.
pub const DRIVER_DEADLINE: u64 = 320;
const _: () = assert!(NATIVE_TIMEOUT < DRIVER_DEADLINE);

/// Learning settings of one worker pass.
pub struct Settings {
    pub limit: usize,
    pub timeout: u64,
    pub idle: f64,
    pub max_wait: f64,
    pub batch_bytes: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            limit: 8,
            timeout: DRIVER_DEADLINE,
            idle: 0.0,
            max_wait: 3600.0,
            batch_bytes: BATCH_BYTES,
        }
    }
}

/// Record batch membership on member jobs; callers hold the store lock.
fn mark(store: &Store, members: &[String], lead: &Value, state: &str) -> Result<()> {
    for identifier in members {
        let member = store
            .private
            .join("jobs")
            .join(format!("{identifier}.json"));
        if !fs::exists(&member) {
            continue;
        }
        let mut job = load(&member)?;
        job["state"] = state.into();
        job["lead"] = lead.clone();
        if state != "batched" {
            job["completed_at"] = now().into();
        }
        atomic(&member, &canonical(&job))?;
    }
    Ok(())
}

/// `reflect()`: learn from pending observations through the extractor.
pub fn reflect(store: &Store, command: &[String], settings: &Settings) -> Result<Value> {
    store.check_private_dir()?;
    let Some(_lease) = FileLock::try_exclusive(&store.private.join("reflect.lock"))? else {
        return Ok(json!({"busy": true, "completed": 0, "failed": 0}));
    };
    store.check_private_dir()?;
    let gate = store.private.join("extractor-unavailable.json");
    if fs::exists(&gate)
        && load(&gate)?
            .get("retry_after")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
            > model::clock()
    {
        return Ok(json!({"busy": false, "completed": 0, "failed": 0, "unavailable": true}));
    }
    let (mut completed, mut failed, mut halted) = (0, 0, false);
    for (path, members) in select(
        store,
        settings.idle,
        settings.max_wait,
        settings.batch_bytes,
    )? {
        if halted || completed + failed >= settings.limit {
            break;
        }
        let (mut job, members) = {
            let _locked = store.lock()?;
            let mut job = load(&path)?;
            if matches!(
                job["state"].as_str(),
                Some("completed" | "rejected" | "batched")
            ) || job
                .get("retry_after")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                > model::clock()
            {
                continue;
            }
            if !members.is_empty() && member_ids(&job).is_empty() {
                job["members"] = json!(members);
            }
            let members = member_ids(&job);
            job["state"] = "running".into();
            job["attempts"] = (as_int(&job["attempts"]).unwrap_or(0) + 1).into();
            job["started_at"] = now().into();
            atomic(&path, &canonical(&job))?;
            mark(store, &members, &job["id"], "batched")?;
            (job, members)
        };
        let started = Instant::now();
        let mut binding = Value::Null;
        let mut usage: Vec<(&'static str, Measure)> = Vec::new();
        let mut sizes: Vec<(&'static str, Measure)> = Vec::new();
        let mut receipts = Vec::new();
        let attempt = (|| -> Result<String> {
            let mut observations = Vec::new();
            for identifier in std::iter::once(job["id"].as_str().unwrap_or_default().to_owned())
                .chain(members.iter().cloned())
            {
                observations.push(load(
                    &store
                        .private
                        .join("observations")
                        .join(format!("{identifier}.json")),
                )?);
            }
            let observation = observations[0].clone();
            binding = observation["binding"].clone();
            let aliases: Option<Map<String, Value>> = (!members.is_empty()).then(|| {
                observations
                    .iter()
                    .enumerate()
                    .map(|(index, item)| (format!("o{}", index + 1), item["id"].clone()))
                    .collect()
            });
            if !members.is_empty() {
                sizes.push((
                    "batched_observations",
                    Measure::Int(observations.len() as i64),
                ));
            }
            if job.get("result").is_none() {
                let (mut events, mut bounded) = (Vec::new(), 0);
                for (index, item) in observations.iter().enumerate() {
                    let (shown, omitted) =
                        bounded_events(item, as_int(&job["attempts"]).unwrap_or(1));
                    bounded += omitted;
                    for mut event in shown {
                        if aliases.is_some() {
                            event["id"] = format!("o{}:{}", index + 1, py_str(&event["id"])).into();
                        }
                        events.push(event);
                    }
                }
                let found = existing(store, &binding, &observations)?;
                sizes.push(("existing_memories", Measure::Int(found.len() as i64)));
                if bounded > 0 {
                    sizes.push(("bounded_events", Measure::Int(bounded as i64)));
                }
                let driver_input = json!({
                    "policy": POLICY,
                    "instructions": EXTRACTION,
                    "binding": binding,
                    "events": events,
                    "existing_memories": found.iter().map(recalled).collect::<Vec<_>>(),
                });
                // Record the input before inference so timeouts stay measurable.
                sizes.push((
                    "input_bytes",
                    Measure::Int(canonical(&driver_input).len() as i64),
                ));
                job["result"] =
                    run_driver(command, &driver_input, settings.timeout, "memories", 12)?;
                usage = token_usage(job["result"].get("_usage"));
                sizes.push((
                    "output_bytes",
                    Measure::Int(canonical(&job["result"]).len() as i64),
                ));
                // Persist model output before applying its first operation.
                // Retries replay exactly these deltas, never fresh inference.
                let _locked = store.lock()?;
                atomic(&path, &canonical(&job))?;
            }
            let mut entries = Vec::new();
            let (mut appended, mut dated) = (0, 0);
            let memories = job["result"]["memories"]
                .as_array()
                .cloned()
                .ok_or_else(fs::shape)?;
            for (index, entry) in coalesce(&memories) {
                let outcome = (|| -> Result<Value> {
                    let Some(map) = entry.as_object() else {
                        return Err(Refusal::new("extractor_shape", "Invalid extracted entry"));
                    };
                    // The body this update replaces, for the drift measures below.
                    let before = match as_int(&entry["expected_revision"]) {
                        Some(revision) if revision > 0 => store.current_body(&binding, &entry)?,
                        _ => None,
                    };
                    let mut request = Map::new();
                    for key in [
                        "scope",
                        "topic",
                        "kind",
                        "title",
                        "body",
                        "expected_revision",
                        "sources",
                        "state",
                        "expires_at",
                    ] {
                        if let Some(value) = map.get(key) {
                            request.insert(key.into(), value.clone());
                        }
                    }
                    if let Some(Value::Array(sources)) = request.get("sources") {
                        let qualified = qualify(
                            sources,
                            observation["id"].as_str().unwrap_or_default(),
                            aliases.as_ref(),
                        );
                        request.insert("sources".into(), Value::Array(qualified));
                    }
                    request.insert(
                        "operation".into(),
                        format!("reflect-{}-{index}", py_str(&job["id"])).into(),
                    );
                    request.insert("policy".into(), POLICY.into());
                    let mut dropped = Vec::new();
                    let receipt =
                        store.put(&binding, &Value::Object(request), false, Some(&mut dropped))?;
                    receipts.push(receipt);
                    let mut result = json!({"index": index, "outcome": "ok"});
                    if !dropped.is_empty() {
                        result["dropped_sources"] = json!(dropped);
                    }
                    if let Some(before) = before {
                        let after = map.get("body").and_then(Value::as_str).unwrap_or_default();
                        let drift = update_drift(&before, after);
                        if drift.appended {
                            appended += 1;
                            result["appended"] = true.into();
                        }
                        if drift.dated {
                            dated += 1;
                            result["dated"] = true.into();
                        }
                    }
                    Ok(result)
                })();
                match outcome {
                    Ok(result) => entries.push(result),
                    Err(error) if PERMANENT.contains(&error.code.as_str()) => {
                        // One unverifiable entry must not discard verified
                        // siblings; each operation ID keeps the accepted ones
                        // exactly-once.
                        entries.push(json!({"index": index, "outcome": error.code, "message": error.message}));
                    }
                    Err(error) => return Err(error),
                }
            }
            let rejected: Vec<&Value> = entries.iter().filter(|e| e["outcome"] != "ok").collect();
            sizes.push(("rejected_entries", Measure::Int(rejected.len() as i64)));
            sizes.push(("appended_updates", Measure::Int(appended)));
            sizes.push(("dated_updates", Measure::Int(dated)));
            let dropped: usize = entries
                .iter()
                .map(|e| e["dropped_sources"].as_array().map_or(0, Vec::len))
                .sum();
            sizes.push(("dropped_sources", Measure::Int(dropped as i64)));
            let outcome = if !rejected.is_empty() && rejected.len() == entries.len() {
                rejected[0]["outcome"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            } else {
                "ok".to_owned()
            };
            job["entries"] = Value::Array(entries);
            Ok(outcome)
        })();
        let outcome = match attempt {
            Ok(outcome) if outcome == "ok" => {
                if fs::exists(&gate) {
                    let _ = std::fs::remove_file(&gate);
                }
                job["state"] = "completed".into();
                job["receipts"] = Value::Array(receipts.clone());
                job["completed_at"] = now().into();
                if let Some(map) = job.as_object_mut() {
                    map.shift_remove("error");
                }
                completed += 1;
                outcome
            }
            Ok(outcome) => {
                job["state"] = "rejected".into();
                job["error"] = outcome.clone().into();
                job["completed_at"] = now().into();
                failed += 1;
                outcome
            }
            Err(error) if error.code == "extractor_unavailable" => {
                // The account, not the job, failed: keep the attempt and the
                // full evidence for the next pass, and stop this one, since
                // every other job would fail the same way.
                let attempts = as_int(&job["attempts"]).unwrap_or(1);
                job["attempts"] = (attempts - 1).max(0).into();
                job["state"] = "pending".into();
                job["error"] = error.code.clone().into();
                if let Some(map) = job.as_object_mut() {
                    map.shift_remove("retry_after");
                }
                // One gate for the instance: per-job backoff would let every
                // other pending job probe the refused account in turn.
                atomic(
                    &gate,
                    &canonical(&json!({
                        "retry_after": json::number(model::clock() + UNAVAILABLE_BACKOFF)
                    })),
                )?;
                failed += 1;
                halted = true;
                error.code.clone()
            }
            Err(error) => {
                // CPython counted ValueError, KeyError, TypeError and OSError
                // as a failed extraction to retry, not a refusal of the entry.
                let unexpected = error.code == "unavailable" || error == fs::shape();
                let code = if unexpected {
                    "extractor_failed".to_owned()
                } else {
                    error.code.clone()
                };
                let attempts = as_int(&job["attempts"]).unwrap_or(0);
                let permanent = PERMANENT.contains(&code.as_str()) || attempts >= MAX_ATTEMPTS;
                job["state"] = if permanent { "rejected" } else { "pending" }.into();
                job["error"] = code.clone().into();
                let backoff = (30.0 * 2f64.powi(attempts.min(6) as i32)).min(3600.0);
                job["retry_after"] = json::number(model::clock() + backoff);
                failed += 1;
                code
            }
        };
        {
            let _locked = store.lock()?;
            atomic(&path, &canonical(&job))?;
            if let Some(state @ ("completed" | "rejected")) = job["state"].as_str() {
                // Members finish with their lead so raw retention can expire them.
                mark(store, &members, &job["id"], state)?;
            }
        }
        let queued = (timestamp(job["started_at"].as_str().unwrap_or_default())?
            - timestamp(job["created_at"].as_str().unwrap_or_default())?)
            as f64
            / 1e3;
        let mut numbers = vec![
            (
                "elapsed_ms",
                Measure::Float(started.elapsed().as_secs_f64() * 1000.0),
            ),
            ("queue_ms", Measure::Float(queued.max(0.0))),
            ("mutations", Measure::Int(receipts.len() as i64)),
        ];
        numbers.extend(sizes);
        numbers.extend(usage);
        store.metrics.record_measures(
            "extract",
            (!binding.is_null()).then_some(&binding),
            &outcome,
            &[],
            None,
            &numbers,
        );
    }
    Ok(json!({"busy": false, "completed": completed, "failed": failed}))
}

/// `existing()`: memories related to any turn of a batch, interleaved by rank.
///
/// One query built from a batch's last turns missed the topics of its earlier
/// turns, so their updates became duplicates or were dropped.
fn existing(store: &Store, binding: &Value, observations: &[Value]) -> Result<Vec<Value>> {
    let mut ranked = Vec::new();
    for observation in observations {
        let query = learning_query(
            observation["events"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default(),
        );
        if !query.is_empty() {
            let options = SearchOptions {
                candidates: true,
                protect: "boost",
                ..SearchOptions::default()
            };
            let found = store.search_with(binding, &query, 20, &options)?;
            ranked.push(found["results"].as_array().cloned().unwrap_or_default());
        }
    }
    let limit = if observations.len() == 1 {
        20
    } else {
        EXISTING_MEMORIES
    };
    let (mut chosen, mut seen) = (Vec::new(), std::collections::HashSet::new());
    for position in 0..20 {
        for results in &ranked {
            if let Some(result) = results.get(position)
                && seen.insert(result["id"].as_str().unwrap_or_default().to_owned())
            {
                chosen.push(result.clone());
            }
        }
    }
    chosen.truncate(limit);
    Ok(chosen)
}

/// `qualify()`: expand short event ids and batch aliases; full references pass.
fn qualify(
    sources: &[Value],
    observation: &str,
    aliases: Option<&Map<String, Value>>,
) -> Vec<Value> {
    sources
        .iter()
        .map(|source| {
            let Some(reference) = source.get("event").and_then(Value::as_str) else {
                return source.clone();
            };
            let mut source = source.clone();
            match reference.split_once(':') {
                None => source["event"] = format!("{observation}:{reference}").into(),
                Some((prefix, rest)) => {
                    if let Some(target) = aliases.and_then(|a| a.get(prefix)) {
                        source["event"] = format!("{}:{rest}", py_str(target)).into();
                    }
                }
            }
            source
        })
        .collect()
}

/// How an update changed a body: `appended` keeps the old body as a prefix
/// and adds to it; `dated` adds a work date. Repeated appends can turn
/// durable knowledge into a progress log. The worker records both counts
/// per job so the extraction policy's effect stays measurable.
pub struct UpdateDrift {
    pub appended: bool,
    pub dated: bool,
}

pub static WORK_DATE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?:19|20)\d\d-\d\d-\d\d|(?:19|20)\d\d年\d{1,2}月|\d{1,2}月\d{1,2}日")
        .expect("work date pattern")
});

pub fn update_drift(before: &str, after: &str) -> UpdateDrift {
    let before = text::rstrip(before);
    let after = text::rstrip(after);
    UpdateDrift {
        appended: !before.is_empty() && after.len() > before.len() && after.starts_with(before),
        dated: WORK_DATE.find_iter(after).count() > WORK_DATE.find_iter(before).count(),
    }
}

fn recalled(record: &Value) -> Value {
    let mut view = Map::new();
    for key in RECALLED_FIELDS {
        if let Some(value) = record.get(key) {
            view.insert(key.into(), value.clone());
        }
    }
    if model::truthy(record.get("expires_at")) {
        view.insert("expires_at".into(), record["expires_at"].clone());
    }
    Value::Object(view)
}

/// `coalesce()`: fold repeated (scope, topic) entries of one answer into the
/// first one, keeping the first entry's index so operation IDs stay stable.
pub fn coalesce(memories: &[Value]) -> Vec<(usize, Value)> {
    let mut order: Vec<(usize, Option<String>, Value)> = Vec::new();
    let mut positions: indexmap::IndexMap<String, usize> = indexmap::IndexMap::new();
    for (index, entry) in memories.iter().enumerate() {
        let Some(topic) = entry
            .get("topic")
            .and_then(Value::as_str)
            .filter(|_| entry.is_object())
        else {
            order.push((index, None, entry.clone()));
            continue;
        };
        let scope = entry
            .get("scope")
            .cloned()
            .unwrap_or_else(|| "project".into());
        let key = canonical_string(&json!([scope, topic]));
        let Some(&position) = positions.get(&key) else {
            positions.insert(key.clone(), order.len());
            order.push((index, Some(key), entry.clone()));
            continue;
        };
        let first = &mut order[position].2;
        if let (Some(left), Some(right)) = (
            first.get("body").and_then(Value::as_str),
            entry.get("body").and_then(Value::as_str),
        ) && !left.contains(right)
        {
            first["body"] = format!("{}\n\n{}", text::rstrip(left), text::strip(right)).into();
        }
        let mut sources: Vec<Value> = first
            .get("sources")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for source in entry
            .get("sources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if !sources.contains(source) {
                sources.push(source.clone());
            }
        }
        sources.truncate(8);
        first["sources"] = Value::Array(sources);
        if entry.get("state").and_then(Value::as_str) == Some("candidate") {
            first["state"] = "candidate".into();
        }
    }
    order
        .into_iter()
        .map(|(index, _, entry)| (index, entry))
        .collect()
}

/// `learning_query()`: what the turn was about, not its last tool log.
fn learning_query(events: &[Value]) -> String {
    let texts = |role: &str| -> Vec<&str> {
        events
            .iter()
            .filter(|e| e["role"] == role)
            .filter_map(|e| e["text"].as_str())
            .collect()
    };
    let (users, assistants) = (texts("user"), texts("assistant"));
    let mut parts: Vec<&str> = users[users.len().saturating_sub(2)..].to_vec();
    parts.extend(&assistants[assistants.len().saturating_sub(1)..]);
    if parts.is_empty() {
        parts = events[events.len().saturating_sub(2)..]
            .iter()
            .filter_map(|e| e["text"].as_str())
            .collect();
    }
    let joined = parts
        .iter()
        .map(|part| text::utf8_prefix(part, 4096))
        .collect::<Vec<_>>()
        .join(" ");
    text::strip(text::utf8_prefix(&joined, 8192)).to_owned()
}

/// `token_usage()`: the non-negative integer token counts a driver reported.
pub fn token_usage(value: Option<&Value>) -> Vec<(&'static str, Measure)> {
    let Some(Value::Object(map)) = value else {
        return Vec::new();
    };
    ["input_tokens", "cached_input_tokens", "output_tokens"]
        .into_iter()
        .filter_map(|key| {
            map.get(key)
                .and_then(as_int)
                .filter(|v| *v >= 0)
                .map(|v| (key, Measure::Int(v)))
        })
        .collect()
}

fn usage_value(value: Option<&Value>) -> Value {
    Value::Object(
        token_usage(value)
            .into_iter()
            .map(|(key, measure)| {
                (
                    key.to_owned(),
                    match measure {
                        Measure::Int(v) => json!(v),
                        Measure::Float(v) => json::number(v),
                    },
                )
            })
            .collect(),
    )
}

/// `render_evidence()`: event text with its real line breaks; other inputs
/// stay canonical JSON. A per-prompt nonce keeps event text from forging a marker.
fn render_evidence(value: &Value) -> String {
    let nonce = fs::random_hex(8);
    let mut context = value.as_object().cloned().unwrap_or_default();
    for key in ["instructions", "events", "output_schema"] {
        context.shift_remove(key);
    }
    let mut parts = vec![canonical_string(&Value::Object(context))];
    for event in value
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        match event
            .get("text")
            .and_then(Value::as_str)
            .filter(|_| event.is_object())
        {
            Some(body) => {
                let fields: Vec<String> = ["role", "observed_at"]
                    .into_iter()
                    .filter_map(|key| event.get(key).map(|v| format!("{key}={}", py_str(v))))
                    .collect();
                parts.push(format!(
                    "===== event {} | {} | boundary {nonce} =====\n{body}\n===== end boundary {nonce} =====",
                    py_str(event.get("id").unwrap_or(&Value::Null)),
                    fields.join(" | ")
                ));
            }
            None => parts.push(canonical_string(event)),
        }
    }
    parts.join("\n\n")
}

/// `infer_codex()`: use the operator's normal CLI authentication without
/// copying its home.
pub fn infer_codex(
    executable: &str,
    value: &Value,
    timeout: u64,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Value> {
    let directory = std::env::temp_dir().join(format!("zion-reflect-{}", fs::random_hex(6)));
    fs::private_directory(&directory)?;
    let result = infer_in(&directory, executable, value, timeout, model, effort);
    let _ = std::fs::remove_dir_all(&directory);
    result
}

fn extraction_schema() -> Value {
    let string = json!({"type": "string"});
    let mut properties = Map::new();
    properties.insert(
        "scope".into(),
        json!({"type": "string", "enum": ["user", "project", "machine", "provider", "task"]}),
    );
    properties.insert(
        "topic".into(),
        json!({"type": "string", "pattern": "^[A-Za-z0-9][A-Za-z0-9_.:@/-]{0,159}$"}),
    );
    properties.insert("kind".into(), json!({"type": "string", "enum": ["fact", "preference", "procedure", "decision", "pitfall"]}));
    properties.insert("title".into(), string.clone());
    // Bodies longer than the recall budget are only ever shown as titles. A
    // pattern counts characters; 1500 keeps even Chinese under the budget.
    properties.insert(
        "body".into(),
        json!({"type": "string", "pattern": "^[\\s\\S]{1,1500}$"}),
    );
    properties.insert("expected_revision".into(), json!({"type": "integer"}));
    properties.insert(
        "state".into(),
        json!({"type": "string", "enum": ["active", "candidate"]}),
    );
    properties.insert(
        "sources".into(),
        json!({
            "type": "array",
            "minItems": 1,
            "maxItems": 8,
            "items": {
                "type": "object",
                // Structured outputs support pattern, not maxLength.
                "properties": {"event": string, "quote": {"type": "string", "pattern": "^[^\\n]{1,400}$"}},
                "required": ["event", "quote"],
                "additionalProperties": false,
            },
        }),
    );
    let required: Vec<String> = properties.keys().cloned().collect();
    json!({
        "type": "object",
        "properties": {"memories": {"type": "array", "items": {
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        }}},
        "required": ["memories"],
        "additionalProperties": false,
    })
}

/// Native Codex tools that extraction and consolidation never call. On Codex
/// 0.159.3 disabling them and the base instructions cut a job's fixed input
/// from about 10,400 to 4,200 tokens.
const UNUSED_FEATURES: &[&str] = &[
    "shell_tool",
    "unified_exec",
    "apps",
    "browser_use",
    "browser_use_external",
    "in_app_browser",
    "computer_use",
    "image_generation",
    "view_image",
    "goals",
    "multi_agent",
    "plugins",
    "remote_plugin",
    "plugin_sharing",
    "skill_search",
    "skill_mcp_dependency_install",
    "tool_suggest",
    "sleep_tool",
    "worktrees",
    "realtime_conversation",
    // Models whose catalog requires Code Mode may report a missing host.
    // Extraction needs no execution tools; keep the host disabled rather than
    // granting execution authority over untrusted evidence.
    "code_mode_host",
    "hooks",
    "workspace_dependencies",
];

const UNAVAILABLE_MESSAGE: &str = "Native Codex is unauthenticated or out of quota";

/// Whether native Codex failed its turn because the account was refused
/// (401/403) or limited (429), not because of this job's input. A shared
/// account failure should pause the queue without spending individual
/// attempts or shrinking the evidence of otherwise valid jobs.
pub fn unavailable_turn(stream: &[u8]) -> bool {
    String::from_utf8_lossy(stream)
        .lines()
        .rev()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|event| event.get("type").and_then(Value::as_str) == Some("turn.failed"))
        .and_then(|event| event["error"]["message"].as_str().map(str::to_owned))
        .is_some_and(|message| {
            ["401 Unauthorized", "403 Forbidden", "429 Too Many Requests"]
                .iter()
                .any(|status| message.contains(status))
        })
}

/// A TOML basic string for a `-c key=value` override.
fn toml_string(text: &str) -> String {
    serde_json::to_string(text).expect("string serializes")
}

fn infer_in(
    directory: &Path,
    executable: &str,
    value: &Value,
    timeout: u64,
    model: Option<&str>,
    effort: Option<&str>,
) -> Result<Value> {
    let output = directory.join("answer.json");
    let schema = directory.join("schema.json");
    // Consolidation supplies its own answer shape; extraction uses memories.
    let custom = value
        .get("output_schema")
        .filter(|v| v.is_object())
        .cloned();
    std::fs::write(
        &schema,
        canonical(&custom.unwrap_or_else(extraction_schema)),
    )?;
    // The worker's instructions replace Codex's coding-agent base instructions,
    // so the untrusted evidence is the only user input and every job shares
    // one instruction prefix.
    let instructions = value
        .get("instructions")
        .and_then(Value::as_str)
        .filter(|i| !i.is_empty())
        .unwrap_or(EXTRACTION);
    let instructions_file = directory.join("instructions.md");
    std::fs::write(&instructions_file, instructions)?;
    let prompt = format!("<evidence>\n{}\n</evidence>", render_evidence(value));
    let mut command = Command::new(executable);
    command.args([
        "-c",
        "memories.generate_memories=false",
        "-c",
        "memories.use_memories=false",
        "-c",
        "web_search=\"disabled\"",
        "-c",
        "include_permissions_instructions=false",
        "-c",
        "include_environment_context=false",
        "-c",
        "include_apps_instructions=false",
        "-c",
        "project_doc_max_bytes=0",
    ]);
    command.arg("-c").arg(format!(
        "model_instructions_file={}",
        toml_string(&instructions_file.to_string_lossy())
    ));
    // Each enabled tool adds its definition to every request; extraction
    // calls none. Codex ignores feature names it does not know.
    for feature in UNUSED_FEATURES {
        command.args(["-c".to_owned(), format!("features.{feature}=false")]);
    }
    if let Some(effort) = effort {
        command.args([
            "-c".to_owned(),
            format!("model_reasoning_effort=\"{effort}\""),
        ]);
    }
    command.args(["exec", "--json"]);
    if let Some(model) = model {
        command.args(["--model", model]);
    }
    command
        .args([
            "--ephemeral",
            "--skip-git-repo-check",
            "--sandbox",
            "read-only",
            "--output-last-message",
        ])
        .arg(&output)
        .arg("--output-schema")
        .arg(&schema)
        .arg("-")
        .current_dir(directory);
    let stream = tempfile()?;
    let status = spawn_bounded(
        &mut command,
        prompt.into_bytes(),
        Duration::from_secs(timeout),
        &stream,
        None,
        || {
            Refusal::with_status(
                "extractor_limit",
                "Native Codex exceeded its time/output budget",
                503,
            )
        },
    )?;
    let failed = || Refusal::with_status("extractor_failed", "Native Codex extraction failed", 503);
    if !status.success() && unavailable_turn(&read_all(&stream, OUTPUT_LIMIT)?) {
        return Err(Refusal::with_status(
            "extractor_unavailable",
            UNAVAILABLE_MESSAGE,
            503,
        ));
    }
    let answer_size = std::fs::metadata(&output).map(|m| m.len());
    if !status.success()
        || answer_size.is_err()
        || answer_size.is_ok_and(|s| s > OUTPUT_LIMIT)
        || size(&stream) > OUTPUT_LIMIT
    {
        return Err(failed());
    }
    let mut result: Value =
        serde_json::from_slice(&std::fs::read(&output)?).map_err(|_| fs::shape())?;
    let events = String::from_utf8_lossy(&read_all(&stream, OUTPUT_LIMIT)?).into_owned();
    for line in events.split_inclusive('\n') {
        if let Ok(event) = serde_json::from_str::<Value>(line)
            && event.get("type").and_then(Value::as_str) == Some("turn.completed")
            && let Some(map) = result.as_object_mut()
        {
            map.insert("_usage".into(), usage_value(event.get("usage")));
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reflect_refuses_changed_private_directory_before_locking() {
        let root = std::env::temp_dir().join(format!("zion-reflect-test-{}", fs::random_hex(8)));
        let store = Store::open(&root).unwrap();
        fs::private_directory(&root.join(".matrix")).unwrap();
        let result = reflect(&store, &[], &Settings::default());
        let locked = store.private.join("reflect.lock").exists();
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(result.unwrap_err().code, "config");
        assert!(!locked);
    }

    #[test]
    fn update_drift_detects_appended_dates() {
        let before = "Use `just verify` before commits.";
        let appended = "Use `just verify` before commits.\n2024-05-02 用户再次要求先跑 verify。";
        let drift = update_drift(before, appended);
        assert!(drift.appended && drift.dated);
        let rewritten = update_drift(
            before,
            "Run `just verify` before every commit; it lints docs too.",
        );
        assert!(!rewritten.appended && !rewritten.dated);
        assert!(!update_drift("", "new").appended);
        assert!(update_drift("a", "a 11月6日 again").dated);
        assert!(!update_drift("2026-10-10 一次", "2026-10-10 一次，重跑通过").dated);
    }

    #[test]
    fn unavailable_turn_names_refused_accounts_only() {
        let failed = |message: &str| {
            format!(
                "{{\"type\":\"error\",\"message\":\"Reconnecting... 5/5\"}}\n{}\n",
                json!({"type": "turn.failed", "error": {"message": message}})
            )
        };
        let refused = "unexpected status 401 Unauthorized: Missing bearer or basic authentication";
        assert!(unavailable_turn(failed(refused).as_bytes()));
        assert!(unavailable_turn(
            failed("unexpected status 429 Too Many Requests").as_bytes()
        ));
        assert!(!unavailable_turn(
            failed("stream disconnected before completion").as_bytes()
        ));
        // A 401 in evidence text or a retry notice is not the turn's outcome.
        assert!(!unavailable_turn(
            b"{\"type\":\"error\",\"message\":\"401 Unauthorized\"}\n{\"type\":\"turn.completed\"}\n"
        ));
    }

    #[test]
    fn prompts_are_verbatim() {
        use sha2::{Digest, Sha256};
        let hash = |text: &str| json::hex(&Sha256::digest(text.as_bytes()))[..16].to_owned();
        // evidence-deltas-v4 (0.4.11); v3 hashed to 099407829078d3cc.
        assert_eq!(hash(EXTRACTION), "a6983c239c2784b9");
        assert_eq!(hash(crate::prompts::CONSOLIDATION), "ad949f484e6213d0");
    }

    #[test]
    fn native_codex_receives_instructions_as_base_instructions() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("zion-infer-test-{}", fs::random_hex(6)));
        std::fs::create_dir_all(&root).unwrap();
        // The fake records its argv, stdin and instructions file, then answers
        // like `codex exec --json --output-last-message`.
        let fake = root.join("codex");
        std::fs::write(
            &fake,
            format!(
                r#"#!/bin/sh
out=""; prev=""
for arg in "$@"; do
  printf '%s\n' "$arg" >> {root}/argv
  case "$arg" in model_instructions_file=*) f=${{arg#model_instructions_file=}}; f=${{f#\"}}; cp "${{f%\"}}" {root}/instructions;; esac
  [ "$prev" = "--output-last-message" ] && out="$arg"
  prev="$arg"
done
cat > {root}/stdin
printf '{{"memories": []}}' > "$out"
printf '{{"type":"turn.completed","usage":{{"input_tokens":7,"output_tokens":1}}}}\n'
"#,
                root = root.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let job = json!({"instructions": "Return JSON only.", "events": [{"id": "e1", "role": "user", "text": "hello"}]});
        let answer = infer_codex(fake.to_str().unwrap(), &job, 30, None, Some("max")).unwrap();
        assert_eq!(answer["memories"], json!([]));
        assert_eq!(answer["_usage"]["input_tokens"], 7);
        let read = |name: &str| std::fs::read_to_string(root.join(name)).unwrap();
        assert_eq!(read("instructions"), "Return JSON only.");
        let stdin = read("stdin");
        assert!(stdin.starts_with("<evidence>\n") && stdin.contains("\nhello\n"));
        assert!(!stdin.contains("Return JSON only."));
        let argv: Vec<String> = read("argv").lines().map(str::to_owned).collect();
        for expected in [
            "features.shell_tool=false",
            "features.apps=false",
            "project_doc_max_bytes=0",
        ] {
            assert!(argv.iter().any(|arg| arg == expected), "{expected} missing");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn coalescing_and_qualifying() {
        let memories = json!([
            {"topic": "a", "body": "one", "sources": [{"event": "e1", "quote": "q"}]},
            {"topic": "b", "body": "two"},
            {"topic": "a", "body": "three", "state": "candidate", "sources": [{"event": "e2", "quote": "r"}]},
        ]);
        let folded = coalesce(memories.as_array().unwrap());
        assert_eq!(folded.len(), 2);
        assert_eq!(folded[0].1["body"], "one\n\nthree");
        assert_eq!(folded[0].1["state"], "candidate");
        assert_eq!(folded[0].1["sources"].as_array().unwrap().len(), 2);
        let aliases: Map<String, Value> = [("o2".to_owned(), json!("obs2"))].into_iter().collect();
        let sources = qualify(
            &[
                json!({"event": "e1"}),
                json!({"event": "o2:e3"}),
                json!({"event": "x:y"}),
            ],
            "obs1",
            Some(&aliases),
        );
        assert_eq!(
            sources,
            vec![
                json!({"event": "obs1:e1"}),
                json!({"event": "obs2:e3"}),
                json!({"event": "x:y"})
            ]
        );
    }
}
