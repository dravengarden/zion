//! Periodic consolidation of duplicate and continuation memories.
//!
//! Extraction resolves one turn against nearby memories; it cannot see that two
//! topics written weeks apart say the same thing, or that a body overflowed
//! into ".part-N" continuations. This pass finds such groups cheaply, lets the
//! extractor decide whether each group is one memory, and applies its answer
//! with the operator merge: one atomic, revision-checked journal batch whose
//! retired records keep `merged_into`.

use crate::fs::{self, atomic, load};
use crate::json::{canonical, digest};
use crate::metrics::Measure;
use crate::model::{self, Refusal, Result, now, timestamp};
use crate::prompts::{CONDENSE, CONSOLIDATION};
use crate::reflection::{WORK_DATE, run_driver, token_usage};
use crate::store::Store;
use crate::text;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

pub const POLICY: &str = "consolidation-v1";
const GROUP_LIMIT: usize = 8;
/// A merge keeps one body of at most ~1800 bytes; continuations exist because
/// the content did not fit, so merging large groups drops detail.
const MERGE_BYTES: usize = 3000;
/// A merged body shorter than this share of its longest member is declined as lossy.
const RETAINED_SHARE: f64 = 0.6;
/// A shorter body may preserve prose while losing file paths, functions and
/// API names. A merge must keep this share of its
/// members' code identifiers once they name at least `IDENTIFIER_MINIMUM`.
const IDENTIFIER_SHARE: f64 = 0.75;
const IDENTIFIER_MINIMUM: usize = 4;
/// Dotted names and paths, snake_case, camelCase, inner-capital PascalCase and
/// ticket numbers. Bare commit hashes are task progress and do not count.
static IDENTIFIER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"[A-Za-z_][A-Za-z0-9_-]*(?:[./][A-Za-z0-9_-]+)+",
        r"|[A-Za-z][A-Za-z0-9]*_[A-Za-z0-9_]+",
        r"|[a-z]+[A-Z][A-Za-z0-9]*",
        r"|[A-Z][a-z0-9]+[A-Z][A-Za-z0-9]*",
        r"|#[0-9]{3,}",
    ))
    .expect("identifier pattern")
});

fn identifiers(text: &str) -> HashSet<String> {
    IDENTIFIER
        .find_iter(text)
        .map(|found| found.as_str().to_owned())
        .collect()
}

/// Identifiers of the members that a merged body no longer names.
fn dropped_identifiers(bodies: &[&str], merged: &str) -> Option<Vec<String>> {
    let before: HashSet<String> = bodies.iter().flat_map(|body| identifiers(body)).collect();
    if before.len() < IDENTIFIER_MINIMUM {
        return None;
    }
    let after = identifiers(merged);
    let mut lost: Vec<String> = before.difference(&after).cloned().collect();
    if ((before.len() - lost.len()) as f64) < IDENTIFIER_SHARE * before.len() as f64 {
        lost.sort();
        return Some(lost);
    }
    None
}
/// Groups per inference: the native driver stops at 300 seconds.
const CHUNK: usize = 4;
const CHUNK_BYTES: usize = 32_000;
const TITLE_SIMILARITY: f64 = 0.5;
const TOPIC_SIMILARITY: f64 = 0.75;
const BODY_SIMILARITY: f64 = 0.6;

static CONTINUATION: LazyLock<Regex> = LazyLock::new(|| {
    let d = text::digit_class();
    Regex::new(&format!(r"(\.part-[{d}]+|[-_.]cont(inued)?[{d}]*)$")).expect("continuation pattern")
});

static TITLE_CONTINUATION: LazyLock<Regex> = LazyLock::new(|| {
    let (s, d) = (text::space_class(), text::digit_class());
    Regex::new(&format!(
        r"[（(][{s}]*(续|continued)[{s}]*[{d}]*[{s}]*[)）]"
    ))
    .expect("title continuation pattern")
});

fn answer_schema() -> Value {
    let string = json!({"type": "string"});
    let mut group = Map::new();
    group.insert("group".into(), json!({"type": "integer"}));
    group.insert(
        "action".into(),
        json!({"type": "string", "enum": ["merge", "keep"]}),
    );
    group.insert("into".into(), string.clone());
    group.insert(
        "merge".into(),
        json!({"type": "array", "items": string, "maxItems": GROUP_LIMIT}),
    );
    group.insert("kind".into(), json!({"type": "string", "enum": ["fact", "preference", "procedure", "decision", "pitfall"]}));
    group.insert(
        "state".into(),
        json!({"type": "string", "enum": ["active", "candidate"]}),
    );
    group.insert("title".into(), string);
    group.insert(
        "body".into(),
        json!({"type": "string", "pattern": "^[\\s\\S]{0,1500}$"}),
    );
    group.insert(
        "sources".into(),
        json!({"type": "array", "items": {"type": "integer"}, "maxItems": 8}),
    );
    let required: Vec<String> = group.keys().cloned().collect();
    json!({
        "type": "object",
        "properties": {"groups": {"type": "array", "items": {
            "type": "object",
            "properties": group,
            "required": required,
            "additionalProperties": false,
        }}},
        "required": ["groups"],
        "additionalProperties": false,
    })
}

fn root(record: &Value) -> String {
    let topic = text::lower(record["topic"].as_str().unwrap_or_default());
    CONTINUATION
        .replace_all(&topic, "")
        .replace(['-', '_'], ".")
}

pub(crate) fn tokens(value: &str) -> HashSet<String> {
    let value: Vec<char> = text::lower(value).chars().collect();
    let mut found = HashSet::new();
    let mut index = 0;
    while index < value.len() {
        let start = index;
        while index < value.len()
            && (value[index].is_ascii_lowercase() || value[index].is_ascii_digit())
        {
            index += 1;
        }
        if index - start >= 3 {
            found.insert(value[start..index].iter().collect());
        }
        if index == start {
            index += 1;
        }
    }
    let cjk = |c: char| ('一'..='鿿').contains(&c);
    for pair in value.windows(2) {
        if cjk(pair[0]) && cjk(pair[1]) {
            found.insert(pair.iter().collect());
        }
    }
    found
}

fn similar(left: &HashSet<String>, right: &HashSet<String>) -> f64 {
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    let shared = left.intersection(right).count();
    shared as f64 / (left.len() + right.len() - shared) as f64
}

fn str_of<'a>(record: &'a Value, key: &str) -> &'a str {
    record[key].as_str().unwrap_or_default()
}

/// `candidate_groups()`: active records of one owner and scope that may describe one thing.
///
/// Candidates stay out. Their path to active is new user or tool evidence,
/// not a merge: merging into or from a candidate could make unverified
/// claims visible or hide a previously active record.
pub fn candidate_groups(records: &[Value]) -> Vec<Vec<Value>> {
    let mut scopes: IndexMap<(String, String, String), Vec<&Value>> = IndexMap::new();
    for record in records {
        if str_of(record, "state") == "active" {
            let key = (
                str_of(record, "owner").to_owned(),
                record["scope"]["kind"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                record["scope"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            );
            scopes.entry(key).or_default().push(record);
        }
    }
    let mut groups = Vec::new();
    for members in scopes.values_mut() {
        members.sort_by(|a, b| str_of(a, "id").cmp(str_of(b, "id")));
        let mut parent: Vec<usize> = (0..members.len()).collect();
        fn find(parent: &mut [usize], mut node: usize) -> usize {
            while parent[node] != node {
                parent[node] = parent[parent[node]];
                node = parent[node];
            }
            node
        }
        let roots: Vec<String> = members.iter().map(|r| root(r)).collect();
        let segments: Vec<HashSet<String>> = roots
            .iter()
            .map(|r| r.split('.').map(str::to_owned).collect())
            .collect();
        let titles: Vec<HashSet<String>> = members
            .iter()
            .zip(&roots)
            .map(|(record, root)| {
                tokens(&format!(
                    "{} {root}",
                    TITLE_CONTINUATION.replace_all(str_of(record, "title"), "")
                ))
            })
            .collect();
        let bodies: Vec<HashSet<String>> =
            members.iter().map(|r| tokens(str_of(r, "body"))).collect();
        for a in 0..members.len() {
            for b in a + 1..members.len() {
                if roots[a] == roots[b]
                    || similar(&segments[a], &segments[b]) >= TOPIC_SIMILARITY
                    || similar(&titles[a], &titles[b]) >= TITLE_SIMILARITY
                    || similar(&bodies[a], &bodies[b]) >= BODY_SIMILARITY
                {
                    let (x, y) = (find(&mut parent, a), find(&mut parent, b));
                    parent[x] = y;
                }
            }
        }
        let mut clusters: IndexMap<usize, Vec<Value>> = IndexMap::new();
        for (index, member) in members.iter().enumerate() {
            let leader = find(&mut parent, index);
            clusters.entry(leader).or_default().push((*member).clone());
        }
        for mut cluster in clusters.into_values() {
            if cluster.len() > 1 {
                cluster.sort_by(|a, b| str_of(b, "updated_at").cmp(str_of(a, "updated_at")));
                cluster.truncate(GROUP_LIMIT);
                groups.push(cluster);
            }
        }
    }
    groups.sort_by_key(|cluster| std::cmp::Reverse(cluster.len()));
    groups
}

pub fn consolidation_due(store: &Store, interval: f64) -> Result<bool> {
    let path = store.private.join("consolidation.json");
    if !fs::exists(&path) {
        return Ok(true);
    }
    let last = load(&path)?
        .get("last_run")
        .and_then(Value::as_str)
        .map(str::to_owned);
    match last {
        Some(last) if !last.is_empty() => {
            Ok(model::clock() - timestamp(&last)? as f64 / 1e6 >= interval)
        }
        _ => Ok(true),
    }
}

fn signature(group: &[Value]) -> String {
    let mut parts: Vec<String> = group
        .iter()
        .map(|r| format!("{}@{}", str_of(r, "id"), r["revision"]))
        .collect();
    parts.sort();
    digest(&json!(parts))
}

fn binding_for(record: &Value) -> Value {
    let field = match record["scope"]["kind"].as_str().unwrap_or_default() {
        "user" => "owner",
        "project" => "project",
        "machine" => "machine",
        "provider" => "provider",
        _ => "session",
    };
    // Keep the historical provider identity in operation keys and provenance.
    let mut binding = json!({"owner": record["owner"], "provider": "matrix-consolidation"});
    binding[field] = record["scope"]["id"].clone();
    binding
}

fn body_bytes(group: &[Value]) -> usize {
    group.iter().map(|r| str_of(r, "body").len()).sum()
}

/// `consolidate()`: merge duplicate groups, then condense drifted records.
pub fn consolidate(
    store: &Store,
    command: &[String],
    (limit, condense_limit): (usize, usize),
    timeout: u64,
    apply: bool,
) -> Result<Value> {
    let mut result = merge_groups(store, command, limit, timeout, apply)?;
    result["condensed"] = condense(store, command, condense_limit, timeout, apply)?;
    Ok(result)
}

/// Ask the extractor about unseen candidate groups and merge its answers.
fn merge_groups(
    store: &Store,
    command: &[String],
    limit: usize,
    timeout: u64,
    apply: bool,
) -> Result<Value> {
    let started = std::time::Instant::now();
    let state_path = store.private.join("consolidation.json");
    let mut state = if fs::exists(&state_path) {
        load(&state_path)?
    } else {
        json!({"kept": {}})
    };
    if !state.get("declined").is_some_and(Value::is_object) {
        state["declined"] = json!({});
    }
    let records: Vec<Value> = {
        let mut locked = store.lock()?;
        locked.refresh()?;
        locked
            .state
            .records
            .values()
            .map(|r| Value::clone(r))
            .collect()
    };
    let known = |group: &[Value], state: &Value| {
        let sig = signature(group);
        state["kept"].get(&sig).is_some() || state["declined"].get(&sig).is_some()
    };
    let fresh: Vec<Vec<Value>> = candidate_groups(&records)
        .into_iter()
        .filter(|g| !known(g, &state))
        .collect();
    let oversized = fresh.iter().filter(|g| body_bytes(g) > MERGE_BYTES).count();
    let groups: Vec<Vec<Value>> = fresh
        .into_iter()
        .filter(|g| body_bytes(g) <= MERGE_BYTES)
        .take(limit)
        .collect();
    let mut report =
        json!({"schema": 1, "policy": POLICY, "at": now(), "apply": apply, "groups": []});
    if groups.is_empty() {
        if apply {
            state["last_run"] = now().into();
            atomic(&state_path, &canonical(&state))?;
        }
        return Ok(json!({"groups": 0, "merged": 0, "kept": 0, "oversized": oversized}));
    }
    let mut shown = Vec::new();
    for (index, group) in groups.iter().enumerate() {
        let mut unique: Vec<Value> = Vec::new();
        for source in group
            .iter()
            .flat_map(|r| r["sources"].as_array().cloned().unwrap_or_default())
        {
            if unique.iter().all(|other| {
                (&other["event"], &other["quote"]) != (&source["event"], &source["quote"])
            }) {
                unique.push(source);
            }
        }
        let members: Vec<Value> = group
            .iter()
            .map(|r| {
                let mut member = Map::new();
                for key in [
                    "id",
                    "topic",
                    "kind",
                    "state",
                    "title",
                    "body",
                    "updated_at",
                ] {
                    member.insert(key.into(), r[key].clone());
                }
                Value::Object(member)
            })
            .collect();
        let sources: Vec<Value> = unique
            .iter()
            .enumerate()
            .map(|(position, s)| {
                json!({
                    "index": position,
                    "role": s.get("role").cloned().unwrap_or(Value::Null),
                    "observed_at": s.get("observed_at").cloned().unwrap_or(Value::Null),
                    "quote": s["quote"],
                })
            })
            .collect();
        shown.push(json!({"group": index, "scope": group[0]["scope"], "members": members, "sources": sources}));
        report["groups"]
            .as_array_mut()
            .expect("groups")
            .push(json!({"signature": signature(group), "before": group, "sources": unique}));
    }
    let (mut outcome, mut usage, mut merged, mut kept) =
        ("ok".to_owned(), IndexMap::<&str, i64>::new(), 0, 0);
    let run = (|| -> Result<()> {
        let mut retry: Vec<usize> = Vec::new();
        let mut chunks = Vec::new();
        let mut start = 0;
        while start < shown.len() {
            let (mut end, mut used) = (start + 1, canonical(&shown[start]).len());
            while end < shown.len()
                && end - start < CHUNK
                && used + canonical(&shown[end]).len() <= CHUNK_BYTES
            {
                used += canonical(&shown[end]).len();
                end += 1;
            }
            chunks.push((start, shown[start..end].to_vec()));
            start = end;
        }
        for (start, chunk) in chunks {
            let value = json!({"policy": POLICY, "instructions": CONSOLIDATION, "groups": chunk, "output_schema": answer_schema()});
            let answer = match run_driver(
                command,
                &value,
                timeout,
                "groups",
                chunk.len() * GROUP_LIMIT / 2,
            ) {
                Ok(answer) => answer,
                Err(error) => {
                    // One failed chunk leaves its groups for the next run.
                    outcome = error.code.clone();
                    let errors = report
                        .as_object_mut()
                        .expect("report")
                        .entry("errors")
                        .or_insert_with(|| json!([]));
                    errors.as_array_mut().expect("errors").push(json!({
                        "groups": [start, start + chunk.len()],
                        "error": error.code,
                        "message": error.message,
                    }));
                    continue;
                }
            };
            for (key, measure) in token_usage(answer.get("_usage")) {
                if let Measure::Int(count) = measure {
                    *usage.entry(key).or_insert(0) += count;
                }
            }
            record_answer(
                store,
                &mut report,
                &mut state,
                &answer,
                (start, chunk.len()),
                (apply, false),
                &mut merged,
                &mut retry,
            )?;
        }
        for index in std::mem::take(&mut retry) {
            let decisions: Vec<Value> = report["groups"][index]["decisions"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            let (lossy, others): (Vec<Value>, Vec<Value>) =
                decisions.into_iter().partition(|d| d["outcome"] == "lossy");
            report["groups"][index]["decisions"] = json!(others);
            report["groups"][index]["retried"] = json!(lossy);
            let mut group = shown[index].clone();
            // Only the declined merge's members: siblings merged in the first
            // answer are already retired.
            let declined: HashSet<&str> = lossy
                .iter()
                .flat_map(|d| d["members"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
                .collect();
            if let Some(members) = group["members"].as_array_mut() {
                members.retain(|m| declined.contains(str_of(m, "id")));
            }
            group["feedback"] = json!({
                "declined_merges": lossy
                    .iter()
                    .map(|d| json!({
                        "members": d["members"],
                        "reason": d["message"],
                        "lost_identifiers": d.get("lost").cloned().unwrap_or_else(|| json!([])),
                    }))
                    .collect::<Vec<_>>(),
            });
            let value = json!({"policy": POLICY, "instructions": CONSOLIDATION, "groups": [group], "output_schema": answer_schema()});
            match run_driver(command, &value, timeout, "groups", GROUP_LIMIT / 2) {
                Ok(answer) => {
                    for (key, measure) in token_usage(answer.get("_usage")) {
                        if let Measure::Int(count) = measure {
                            *usage.entry(key).or_insert(0) += count;
                        }
                    }
                    record_answer(
                        store,
                        &mut report,
                        &mut state,
                        &answer,
                        (index, 1),
                        (apply, true),
                        &mut merged,
                        &mut Vec::new(),
                    )?;
                }
                Err(error) => {
                    // The group is asked again next run.
                    outcome = error.code.clone();
                    report
                        .as_object_mut()
                        .expect("report")
                        .entry("errors")
                        .or_insert_with(|| json!([]))
                        .as_array_mut()
                        .expect("errors")
                        .push(json!({"groups": [index, index + 1], "error": error.code, "message": error.message}));
                }
            }
        }
        for group in report["groups"].as_array().into_iter().flatten() {
            let outcomes: Vec<&Value> = group["decisions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|d| &d["outcome"])
                .collect();
            if !outcomes.is_empty() && outcomes.iter().all(|o| *o == "kept") {
                kept += 1;
                if apply {
                    // A kept group is not asked again until one member changes.
                    state["kept"][group["signature"].as_str().unwrap_or_default()] = now().into();
                }
            }
        }
        Ok(())
    })();
    if let Err(error) = run {
        outcome = if error.code == "unavailable" || error == fs::shape() {
            "extractor_failed".into()
        } else {
            error.code.clone()
        };
        report["error"] = outcome.clone().into();
    }
    if apply {
        state["last_run"] = now().into();
        let directory = store.private.join("consolidations");
        fs::private_directory(&directory)?;
        let name = report["at"]
            .as_str()
            .unwrap_or_default()
            .replace(':', "")
            .replace('+', "Z");
        atomic(&directory.join(format!("{name}.json")), &canonical(&report))?;
        atomic(&state_path, &canonical(&state))?;
    }
    let mut numbers = vec![
        (
            "elapsed_ms",
            Measure::Float(started.elapsed().as_secs_f64() * 1000.0),
        ),
        ("mutations", Measure::Int(merged)),
        ("hits", Measure::Int(groups.len() as i64)),
    ];
    numbers.extend(usage.iter().map(|(k, v)| (*k, Measure::Int(*v))));
    store
        .metrics
        .record_measures("consolidate", None, &outcome, &[], None, &numbers);
    let mut result = json!({"groups": groups.len(), "merged": merged, "kept": kept, "oversized": oversized, "outcome": outcome});
    if !apply {
        result["report"] = report;
    }
    Ok(result)
}

/// Record one answer's decisions for groups `start..start + len`. A lossy
/// decision is declined on the final pass; before that its group is queued
/// for one retry that names what the merge lost.
#[allow(clippy::too_many_arguments)]
fn record_answer(
    store: &Store,
    report: &mut Value,
    state: &mut Value,
    answer: &Value,
    (start, len): (usize, usize),
    (apply, final_pass): (bool, bool),
    merged: &mut i64,
    retry: &mut Vec<usize>,
) -> Result<()> {
    for decision in answer["groups"].as_array().into_iter().flatten() {
        let Some(index) = decision.get("group").and_then(crate::json::as_int) else {
            continue;
        };
        if !decision.is_object() || index < start as i64 || index >= (start + len) as i64 {
            continue;
        }
        let index = index as usize;
        let mut named: HashSet<String> = HashSet::new();
        if let Some(into) = decision.get("into").and_then(Value::as_str) {
            named.insert(into.to_owned());
        }
        for item in decision
            .get("merge")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(item) = item.as_str() {
                named.insert(item.to_owned());
            }
        }
        let decided_twice = report["groups"][index]
            .get("decisions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|earlier| {
                earlier["members"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .any(|m| m.as_str().is_some_and(|m| named.contains(m)))
            });
        let group = report["groups"][index].as_object_mut().expect("group");
        let decisions = group.entry("decisions").or_insert_with(|| json!([]));
        if decided_twice {
            decisions
                .as_array_mut()
                .expect("decisions")
                .push(json!({"outcome": "invalid", "message": "Member decided twice"}));
            continue;
        }
        let mut entry = apply_decision(store, report, decision, apply)?;
        let mut members: Vec<String> = named.into_iter().filter(|m| !m.is_empty()).collect();
        members.sort();
        entry["members"] = json!(members);
        if entry["outcome"] == "merged" {
            *merged += 1;
        }
        if entry["outcome"] == "lossy" {
            if !final_pass {
                // One retry with what the merge lost; declined only if that fails.
                if !retry.contains(&index) {
                    retry.push(index);
                }
            } else if apply {
                // Asked again only after a member changes.
                let signature = report["groups"][index]["signature"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned();
                state["declined"][signature] = now().into();
            }
        }
        report["groups"][index]["decisions"]
            .as_array_mut()
            .expect("decisions")
            .push(entry);
    }
    Ok(())
}

fn apply_decision(store: &Store, report: &Value, decision: &Value, apply: bool) -> Result<Value> {
    let Some(index) = decision
        .get("group")
        .and_then(crate::json::as_int)
        .filter(|i| *i >= 0)
    else {
        return Ok(json!({"outcome": "invalid"}));
    };
    let Some(entry) = report["groups"].get(index as usize) else {
        return Ok(json!({"outcome": "invalid"}));
    };
    let members: HashMap<&str, &Value> = entry["before"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| (str_of(r, "id"), r))
        .collect();
    if decision.get("action").and_then(Value::as_str) != Some("merge") {
        return Ok(json!({"outcome": "kept"}));
    }
    let unnamed = || Ok(json!({"outcome": "invalid", "message": "Merge must name group members"}));
    let into_value = decision.get("into").cloned().unwrap_or(Value::Null);
    let mut chosen: Vec<&str> = Vec::new();
    for item in decision
        .get("merge")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if item == &into_value {
            continue;
        }
        match item.as_str().filter(|item| members.contains_key(item)) {
            Some(item) => chosen.push(item),
            None => return unnamed(),
        }
    }
    let Some(into) = into_value
        .as_str()
        .filter(|into| members.contains_key(into))
    else {
        return unnamed();
    };
    if chosen.is_empty() {
        return unnamed();
    }
    let known = entry["sources"].as_array().cloned().unwrap_or_default();
    let mut sources = Vec::new();
    for position in decision
        .get("sources")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        // A Python list index: negative positions count from the end.
        let index = crate::json::as_int(position).and_then(|p| {
            let p = if p < 0 { p + known.len() as i64 } else { p };
            usize::try_from(p).ok()
        });
        let Some(source) = index.and_then(|i| known.get(i)) else {
            return Ok(json!({"outcome": "invalid", "message": "Unknown source index"}));
        };
        sources.push(json!({"event": source["event"], "quote": source["quote"]}));
    }
    let mut body = decision.get("body").cloned().unwrap_or(Value::Null);
    if let Some(text) = body.as_str()
        && !text.contains('\n')
        && text.matches("\\n").count() >= 2
    {
        // The members were shown as JSON; an all-escaped body is unescaped once.
        body = text.replace("\\n", "\n").into();
    }
    let mut sorted = chosen.clone();
    sorted.sort();
    let operation = format!(
        "consolidate-{}",
        &digest(&json!([entry["signature"], into, sorted]))[..32]
    );
    let request = json!({
        "operation": operation,
        "into": {"id": into, "expected_revision": members[into]["revision"]},
        "merged": chosen.iter().map(|id| json!({"id": id, "expected_revision": members[id]["revision"]})).collect::<Vec<_>>(),
        "kind": decision.get("kind").cloned().unwrap_or(Value::Null),
        "state": decision.get("state").cloned().unwrap_or(Value::Null),
        "title": decision.get("title").cloned().unwrap_or(Value::Null),
        "body": body,
        "sources": sources,
    });
    let longest = std::iter::once(into)
        .chain(chosen.iter().copied())
        .map(|id| str_of(members[id], "body").len())
        .max()
        .unwrap_or(0);
    if body
        .as_str()
        .is_none_or(|b| (b.len() as f64) < RETAINED_SHARE * longest as f64)
    {
        return Ok(
            json!({"outcome": "lossy", "message": "Merged body drops too much", "request": request}),
        );
    }
    let bodies: Vec<&str> = std::iter::once(into)
        .chain(chosen.iter().copied())
        .map(|id| str_of(members[id], "body"))
        .collect();
    if let Some(lost) = body
        .as_str()
        .and_then(|merged| dropped_identifiers(&bodies, merged))
    {
        return Ok(json!({
            "outcome": "lossy",
            "message": "Merged body drops identifiers",
            "lost": lost,
            "request": request,
        }));
    }
    if !apply {
        return Ok(json!({"outcome": "proposed", "request": request}));
    }
    let merged = (|| {
        let mut locked = store.lock()?;
        locked.refresh()?;
        locked.merge(&binding_for(members[into]), &request, true)
    })();
    match merged {
        Ok(receipt) => Ok(json!({"outcome": "merged", "receipt": receipt, "request": request})),
        Err(error) => {
            Ok(json!({"outcome": error.code, "message": error.message, "request": request}))
        }
    }
}

pub const CONDENSE_POLICY: &str = "condense-v1";
/// Records condensed per run; one run a day drains the backlog in weeks
/// without letting one pass rewrite much of the store at once.
pub const CONDENSE_LIMIT: usize = 8;
const CONDENSE_CHUNK: usize = 4;
const CONDENSE_CHUNK_BYTES: usize = 24_000;
/// A record qualifies once its body carries this many work dates.
const CONDENSE_DATES: usize = 2;
const CONDENSE_MIN_BYTES: usize = 300;
/// A condensed body keeps at least this share of the original's bytes.
const CONDENSED_SHARE: f64 = 0.4;
const BODY_LIMIT: usize = 1800;

/// Share of CJK ideographs among a text's letters.
fn cjk_share(text: &str) -> f64 {
    let (mut letters, mut cjk) = (0usize, 0usize);
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        letters += 1;
        if ('\u{4e00}'..='\u{9fff}').contains(&c) || ('\u{3400}'..='\u{4dbf}').contains(&c) {
            cjk += 1;
        }
    }
    if letters == 0 {
        0.0
    } else {
        cjk as f64 / letters as f64
    }
}

fn work_dates(body: &str) -> usize {
    WORK_DATE.find_iter(body).count()
}

/// Active records whose bodies grew into dated progress logs, most revised first.
pub fn drifted(records: &[Value], seen: &Value) -> Vec<Value> {
    let mut found: Vec<&Value> = records
        .iter()
        .filter(|r| str_of(r, "state") == "active")
        .filter(|r| {
            let body = str_of(r, "body");
            body.len() >= CONDENSE_MIN_BYTES && work_dates(body) >= CONDENSE_DATES
        })
        .filter(|r| seen.get(revision_key(r)).is_none())
        .collect();
    found.sort_by(|a, b| {
        crate::json::as_int(&b["revision"])
            .cmp(&crate::json::as_int(&a["revision"]))
            .then_with(|| str_of(a, "id").cmp(str_of(b, "id")))
    });
    found.into_iter().cloned().collect()
}

fn revision_key(record: &Value) -> String {
    format!("{}@{}", str_of(record, "id"), record["revision"])
}

fn condense_schema() -> Value {
    json!({
        "type": "object",
        "properties": {"records": {"type": "array", "items": {
            "type": "object",
            "properties": {
                "record": {"type": "integer"},
                "action": {"type": "string", "enum": ["condense", "keep"]},
                "title": {"type": "string"},
                "body": {"type": "string", "pattern": "^[\\s\\S]{0,1500}$"},
            },
            "required": ["record", "action", "title", "body"],
            "additionalProperties": false,
        }}},
        "required": ["records"],
        "additionalProperties": false,
    })
}

/// Judge one condensed body against its record; `None` accepts it.
fn condense_refusal(before: &str, after: &str) -> Option<Value> {
    if after.trim().is_empty() || after.len() > BODY_LIMIT {
        return Some(json!({"outcome": "invalid", "message": "Body is empty or too long"}));
    }
    if work_dates(after) >= work_dates(before) {
        return Some(json!({"outcome": "unchanged", "message": "Condensed body keeps its dates"}));
    }
    let (was, now) = (cjk_share(before), cjk_share(after));
    if (was - now).abs() > 0.25 || (was < 0.02 && now >= 0.05) {
        // The dry run translated English records into Chinese, which loses
        // the retrieval keywords agents search with.
        return Some(json!({"outcome": "language", "message": "Condensed body changes language"}));
    }
    if (after.len() as f64) < CONDENSED_SHARE * before.len() as f64 {
        return Some(json!({"outcome": "lossy", "message": "Condensed body drops too much"}));
    }
    if let Some(lost) = dropped_identifiers(&[before], after) {
        return Some(
            json!({"outcome": "lossy", "message": "Condensed body drops identifiers", "lost": lost}),
        );
    }
    None
}

/// `condense()`: rewrite records that grew into dated progress logs as the
/// knowledge they now hold. Each rewrite is an operator put on the same topic
/// at its current revision with its own verified sources, so a concurrent
/// update makes it a revision conflict, never a lost write. Every record is
/// asked once per revision.
pub fn condense(
    store: &Store,
    command: &[String],
    limit: usize,
    timeout: u64,
    apply: bool,
) -> Result<Value> {
    let started = std::time::Instant::now();
    let state_path = store.private.join("consolidation.json");
    let mut state = if fs::exists(&state_path) {
        load(&state_path)?
    } else {
        json!({"kept": {}})
    };
    if !state.get("condensed").is_some_and(Value::is_object) {
        state["condensed"] = json!({});
    }
    let records: Vec<Value> = {
        let mut locked = store.lock()?;
        locked.refresh()?;
        locked
            .state
            .records
            .values()
            .map(|r| Value::clone(r))
            .collect()
    };
    let backlog = drifted(&records, &state["condensed"]);
    let chosen: Vec<Value> = backlog.iter().take(limit).cloned().collect();
    let mut report =
        json!({"schema": 1, "policy": CONDENSE_POLICY, "at": now(), "apply": apply, "records": []});
    let (mut outcome, mut usage, mut condensed) =
        ("ok".to_owned(), IndexMap::<&str, i64>::new(), 0i64);
    let mut start = 0;
    while start < chosen.len() {
        let (mut end, mut used) = (start, 0);
        while end < chosen.len()
            && end - start < CONDENSE_CHUNK
            && (end == start || used + str_of(&chosen[end], "body").len() <= CONDENSE_CHUNK_BYTES)
        {
            used += str_of(&chosen[end], "body").len();
            end += 1;
        }
        let shown: Vec<Value> = chosen[start..end]
            .iter()
            .enumerate()
            .map(|(offset, r)| {
                json!({"record": start + offset, "kind": r["kind"], "title": r["title"], "body": r["body"], "updated_at": r["updated_at"]})
            })
            .collect();
        let value = json!({"policy": CONDENSE_POLICY, "instructions": CONDENSE, "records": shown, "output_schema": condense_schema()});
        let answer = match run_driver(command, &value, timeout, "records", end - start) {
            Ok(answer) => answer,
            Err(error) => {
                // These records are asked again next run.
                outcome = error.code.clone();
                report.as_object_mut().expect("report").entry("errors").or_insert_with(|| json!([]))
                    .as_array_mut().expect("errors")
                    .push(json!({"records": [start, end], "error": error.code, "message": error.message}));
                start = end;
                continue;
            }
        };
        for (key, measure) in token_usage(answer.get("_usage")) {
            if let Measure::Int(count) = measure {
                *usage.entry(key).or_insert(0) += count;
            }
        }
        let mut answered = HashSet::new();
        for decision in answer["records"].as_array().into_iter().flatten() {
            let Some(index) = decision.get("record").and_then(crate::json::as_int) else {
                continue;
            };
            if index < start as i64 || index >= end as i64 || !answered.insert(index) {
                continue;
            }
            let record = &chosen[index as usize];
            let entry = condense_one(store, record, decision, apply)?;
            if entry["outcome"] == "condensed" {
                condensed += 1;
            }
            if apply && entry["outcome"] != "revision_conflict" {
                // Asked again only after the record changes.
                state["condensed"][revision_key(record)] =
                    json!({"at": now(), "outcome": entry["outcome"]});
            }
            report["records"]
                .as_array_mut()
                .expect("records")
                .push(entry);
        }
        start = end;
    }
    if apply {
        // Forget the verdicts of revisions that no longer exist.
        let live: HashSet<String> = records.iter().map(revision_key).collect();
        if let Some(map) = state["condensed"].as_object_mut() {
            map.retain(|key, _| live.contains(key) || key.ends_with(&format!("@{}", u64::MAX)));
        }
        if !chosen.is_empty() {
            let directory = store.private.join("consolidations");
            fs::private_directory(&directory)?;
            let name = report["at"]
                .as_str()
                .unwrap_or_default()
                .replace(':', "")
                .replace('+', "Z");
            atomic(
                &directory.join(format!("{name}-condense.json")),
                &canonical(&report),
            )?;
        }
        state["last_run"] = now().into();
        atomic(&state_path, &canonical(&state))?;
    }
    if !chosen.is_empty() {
        let mut numbers = vec![
            (
                "elapsed_ms",
                Measure::Float(started.elapsed().as_secs_f64() * 1000.0),
            ),
            ("mutations", Measure::Int(condensed)),
            ("hits", Measure::Int(chosen.len() as i64)),
            ("condensed", Measure::Int(condensed)),
        ];
        numbers.extend(usage.iter().map(|(k, v)| (*k, Measure::Int(*v))));
        store
            .metrics
            .record_measures("consolidate", None, &outcome, &[], None, &numbers);
    }
    let mut result = json!({"records": chosen.len(), "condensed": condensed, "backlog": backlog.len(), "outcome": outcome});
    if !apply {
        result["report"] = report;
    }
    Ok(result)
}

fn condense_one(store: &Store, record: &Value, decision: &Value, apply: bool) -> Result<Value> {
    let before = str_of(record, "body");
    let base = json!({"id": record["id"], "revision": record["revision"], "title": record["title"], "before": before});
    let mut entry = base.clone();
    if decision.get("action").and_then(Value::as_str) != Some("condense") {
        entry["outcome"] = "kept".into();
        return Ok(entry);
    }
    let mut body = decision
        .get("body")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if !body.contains('\n') && body.matches("\\n").count() >= 2 {
        body = body.replace("\\n", "\n");
    }
    entry["after"] = body.clone().into();
    if let Some(refusal) = condense_refusal(before, &body) {
        for (key, value) in refusal.as_object().into_iter().flatten() {
            entry[key.as_str()] = value.clone();
        }
        return Ok(entry);
    }
    let title = decision
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map_or_else(|| record["title"].clone(), |t| t.into());
    let sources: Vec<Value> = record["sources"]
        .as_array()
        .into_iter()
        .flatten()
        .take(8)
        .map(|s| json!({"event": s["event"], "quote": s["quote"]}))
        .collect();
    let mut request = json!({
        "operation": format!("condense-{}", &digest(&json!([record["id"], record["revision"], body]))[..32]),
        "scope": record["scope"]["kind"],
        "topic": record["topic"],
        "kind": record["kind"],
        "title": title,
        "body": body,
        "expected_revision": record["revision"],
        "state": record["state"],
        "sources": sources,
        "policy": CONDENSE_POLICY,
    });
    if crate::model::truthy(record.get("expires_at")) {
        request["expires_at"] = record["expires_at"].clone();
    }
    if !apply {
        entry["outcome"] = "proposed".into();
        return Ok(entry);
    }
    match store.put(&binding_for(record), &request, true, None) {
        Ok(receipt) => {
            entry["outcome"] = "condensed".into();
            entry["receipt"] = receipt;
        }
        Err(error) => {
            entry["outcome"] = error.code.clone().into();
            entry["message"] = error.message.into();
        }
    }
    Ok(entry)
}

/// Fail on a refusal of the whole pass, as the Python driver did.
pub fn require_extractor(settings: &Value) -> Result<Vec<String>> {
    let command: Vec<String> = settings["extractor"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    if command.is_empty() {
        return Err(Refusal::new(
            "config",
            "Consolidation needs the instance extractor",
        ));
    }
    Ok(command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn continuation_roots_and_tokens() {
        assert_eq!(
            root(&json!({"topic": "Example.local_memory.part-2"})),
            "example.local.memory"
        );
        assert_eq!(root(&json!({"topic": "a-b-cont3"})), "a.b");
        assert!(tokens("Builder 内存优化 abc").contains("内存"));
        assert!(!tokens("ab").contains("ab"));
        assert_eq!(TITLE_CONTINUATION.replace_all("标题（续 2）", ""), "标题");
    }

    #[test]
    fn drifted_records_and_condense_guards() {
        let record = |id: &str, revision: i64, body: &str| json!({"id": id, "state": "active", "revision": revision, "body": body});
        let dated = "Use `just verify` in example/widget/render.go before commits; WithWidgetTrace \
                     sets WidgetSource_API. 2024-05-01 用户要求先跑 verify。2024-05-02 用户再次明确：\
                     先跑 verify 再提交，NewWidgetRenderEvent 也一样。";
        let long = dated.repeat(2);
        let found = drifted(
            &[
                record("a", 3, &long),
                record("b", 9, &long),
                record("c", 9, "short 2024-05-01 2024-05-02"),
            ],
            &json!({"a@3": {"outcome": "kept"}}),
        );
        assert_eq!(found.len(), 1);
        assert_eq!(found[0]["id"], "b");
        let kept = "Run `just verify` in example/widget/render.go before commits; WithWidgetTrace \
                    sets WidgetSource_API, and NewWidgetRenderEvent follows the same rule.";
        assert_eq!(condense_refusal(dated, kept), None);
        let outcome = |after: &str| condense_refusal(dated, after).unwrap()["outcome"].clone();
        assert_eq!(outcome(dated), "unchanged");
        assert_eq!(outcome("Run verify first."), "lossy");
        let english = "Run `just verify` in example/widget/render.go before every release on 2024-05-01 \
                       and 2024-05-02; WithWidgetTrace sets WidgetSource_API there.";
        let translated = "发布前在 example/widget/render.go 运行 `just verify`；WithWidgetTrace 设置 WidgetSource_API。";
        assert_eq!(
            condense_refusal(english, translated).unwrap()["outcome"],
            "language"
        );
        assert_eq!(
            outcome(
                "Run `just verify` before every commit, without exception, for every change here."
            ),
            "lossy"
        );
    }

    #[test]
    fn groups_hold_only_active_records() {
        let record = |id: &str, state: &str| {
            json!({"id": id, "owner": "o", "scope": {"kind": "project", "id": "p"}, "state": state,
                   "topic": "host-a.path.setup", "title": "Builder PATH setup", "body": "Set PATH on host-a",
                   "updated_at": "2024-05-03T00:00:00+00:00"})
        };
        let groups = candidate_groups(&[
            record("a", "active"),
            record("b", "candidate"),
            record("c", "forgotten"),
        ]);
        assert!(groups.is_empty());
        let groups = candidate_groups(&[record("a", "active"), record("d", "active")]);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].len(), 2);
    }

    #[test]
    fn merges_must_keep_code_identifiers() {
        let members = [
            "Call `WithWidgetTrace` from example/widget/render.go; see #456.",
            "NewWidgetRenderEvent sets WidgetSource_API for RENDERED.",
        ];
        let kept = "WithWidgetTrace in example/widget/render.go (#456); \
                    NewWidgetRenderEvent uses WidgetSource_API.";
        assert_eq!(dropped_identifiers(&members, kept), None);
        let lost =
            dropped_identifiers(&members, "Tracing comes from the render event.").expect("lossy");
        assert!(lost.contains(&"example/widget/render.go".to_owned()));
        assert!(lost.contains(&"#456".to_owned()));
        // Commit hashes and short identifier sets never decide.
        assert_eq!(
            dropped_identifiers(&["fixed in 1234abcd and 5678efab"], "fixed"),
            None
        );
        assert_eq!(dropped_identifiers(&["uses foo_bar"], "uses it"), None);
    }
}
