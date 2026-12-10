//! Evidence-validated puts, logical forgetting and atomic merges.

use super::identifiers::resolve_memory_id;
use super::{Ledger, Locked, Store, get, prior_sources, str_of};
use crate::evidence::quote_location;
use crate::fs::{self, load};
use crate::json::{as_int, digest};
use crate::model::{
    self, Instant, Refusal, Result, identity, instant_now, now, redact, scope_for, text, timestamp,
    visible,
};
use crate::retrieval;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub const MAX_SOURCES: usize = 8;
/// Shared words an explicit fact needs with one excerpt to count as stated
/// there rather than merely requested.
const STATED_TOKENS: usize = 2;
pub const KINDS: [&str; 5] = ["fact", "preference", "procedure", "decision", "pitfall"];

fn kind_known(kind: &Value) -> bool {
    kind.as_str().is_some_and(|k| KINDS.contains(&k))
}

impl Store {
    pub fn put(
        &self,
        binding: &Value,
        request: &Value,
        manual: bool,
        dropped: Option<&mut Vec<String>>,
    ) -> Result<Value> {
        let mut locked = self.lock()?;
        locked.refresh()?;
        put(&mut locked, binding, request, manual, dropped)
    }

    pub fn forget(&self, binding: &Value, request: &Value) -> Result<Value> {
        let mut locked = self.lock()?;
        locked.refresh()?;
        forget(&mut locked, binding, request)
    }

    /// The live body of the record a put request addresses, if any.
    pub fn current_body(&self, binding: &Value, request: &Value) -> Result<Option<String>> {
        let scope_kind = match request.get("scope") {
            None => "project",
            Some(Value::String(kind)) => kind.as_str(),
            Some(_) => return Ok(None),
        };
        let (Ok(scope), Ok(topic)) = (
            scope_for(binding, scope_kind),
            identity(request.get("topic"), "topic"),
        ) else {
            return Ok(None);
        };
        let mut locked = self.lock()?;
        locked.refresh()?;
        let id = resolve_memory_id(&locked, &binding["owner"], &scope, topic)?;
        Ok(locked
            .state
            .records
            .get(&id)
            .filter(|record| record["state"] != "forgotten")
            .map(|record| str_of(record, "body").to_owned()))
    }
}

impl Locked<'_> {
    /// `merge()`: consolidate duplicates into one record in a single journal batch.
    ///
    /// Unlike forget, merged records do not revoke their source events: the
    /// surviving record may keep citing them, and later learning may cite them
    /// again. Merged records leave recall and point at the survivor.
    pub fn merge(&mut self, binding: &Value, request: &Value, manual: bool) -> Result<Value> {
        if !manual {
            return Err(Refusal::with_status(
                "forbidden",
                "Operator grant required",
                403,
            ));
        }
        let operation = identity(request.get("operation"), "operation")?;
        let key = digest(&json!([binding["owner"], binding["provider"], operation]));
        let fingerprint = digest(&json!([binding, request]));
        if let Some(repeated) = self.repeat(&key, &fingerprint)? {
            return Ok(repeated);
        }
        let (Some(into), Some(merged)) = (
            request.get("into").filter(|v| v.is_object()),
            request.get("merged").and_then(Value::as_array),
        ) else {
            return Err(Refusal::new(
                "invalid",
                "Merge needs into and merged references",
            ));
        };
        if merged.is_empty() || merged.len() > 7 {
            return Err(Refusal::new(
                "invalid",
                "Merge one to seven records at a time",
            ));
        }
        let target = self.get(binding, get(into, "id"))?.clone();
        let mut references: Vec<(Value, Value)> = vec![(target.clone(), into.clone())];
        for item in merged {
            let id = if item.is_object() {
                get(item, "id")
            } else {
                &Value::Null
            };
            references.push((self.get(binding, id)?.clone(), item.clone()));
        }
        let ids: HashSet<&str> = references.iter().map(|(r, _)| str_of(r, "id")).collect();
        if ids.len() != references.len() {
            return Err(Refusal::new("invalid", "Merge references must be distinct"));
        }
        for (record, reference) in &references {
            if str_of(record, "state") == "forgotten" {
                return Err(Refusal::with_status(
                    "forgotten",
                    "Forgotten memories cannot be merged",
                    409,
                ));
            }
            if str_of(record, "state") == "candidate" {
                return Err(Refusal::new(
                    "evidence",
                    "Candidate memories cannot be merged; revise them with new user or tool evidence first",
                ));
            }
            if record["owner"] != target["owner"] || record["scope"] != target["scope"] {
                return Err(Refusal::with_status(
                    "scope",
                    "Merged memories must share one scope",
                    403,
                ));
            }
            if reference.get("expected_revision") != record.get("revision")
                || !reference.is_object()
            {
                return Err(Refusal::with_status(
                    "revision_conflict",
                    "Memory changed before merging",
                    409,
                ));
            }
        }
        let kind = request
            .get("kind")
            .cloned()
            .unwrap_or_else(|| target["kind"].clone());
        if !kind_known(&kind) {
            return Err(Refusal::new("invalid", "Unknown memory kind"));
        }
        let state = request
            .get("state")
            .cloned()
            .unwrap_or_else(|| target["state"].clone());
        if !matches!(state.as_str(), Some("active" | "candidate")) {
            return Err(Refusal::new("invalid", "State must be active or candidate"));
        }
        let body = text(request.get("body"), "body", 16384)?;
        let title = text(request.get("title"), "title", 240)?;
        if redact(body) != body || redact(title) != title {
            return Err(Refusal::new(
                "secret",
                "Memory contains a probable credential",
            ));
        }
        let retained: Vec<Value> = references
            .iter()
            .flat_map(|(r, _)| r["sources"].as_array().cloned().unwrap_or_default())
            .collect();
        let sources = evidence(
            self,
            request.get("sources"),
            binding,
            &target["scope"],
            false,
            &retained,
            None,
        )?;
        if kind == "preference" && !sources.iter().any(|s| s["role"] == "user") {
            return Err(Refusal::new("evidence", "A preference needs user evidence"));
        }
        if state == "active"
            && !sources
                .iter()
                .any(|s| s["role"] == "user" || s["role"] == "tool")
        {
            return Err(Refusal::new(
                "evidence",
                "Active memory needs user or tool evidence",
            ));
        }
        let stamp = now();
        let mut survivor = target.clone();
        let created = references
            .iter()
            .map(|(r, _)| str_of(r, "created_at"))
            .min()
            .unwrap_or_default()
            .to_owned();
        survivor["revision"] = (as_int(&target["revision"]).unwrap_or(0) + 1).into();
        survivor["kind"] = kind;
        survivor["title"] = title.into();
        survivor["body"] = body.into();
        survivor["state"] = state;
        survivor["sources"] = Value::Array(sources);
        survivor["created_at"] = created.into();
        survivor["updated_at"] = stamp.clone().into();
        survivor["policy"] = "merge-v1".into();
        let mut batch = vec![survivor];
        for (record, _) in references.iter().skip(1) {
            let mut retired = record.clone();
            retired["revision"] = (as_int(&record["revision"]).unwrap_or(0) + 1).into();
            retired["state"] = "forgotten".into();
            retired["body"] = "".into();
            retired["sources"] = json!([]);
            retired["merged_into"] = target["id"].clone();
            retired["updated_at"] = stamp.clone().into();
            batch.push(retired);
        }
        let operation = Value::String(operation.to_owned());
        self.commit_batch(&key, &fingerprint, binding, batch, &operation)
    }
}

fn records_get<'a>(ledger: &'a impl Ledger, binding: &Value, id: &Value) -> Result<&'a Value> {
    match id
        .as_str()
        .filter(|id| model::is_memory_id(id))
        .and_then(|id| ledger.records().get(id))
    {
        Some(record) if visible(record, binding) => Ok(record),
        _ => Err(Refusal::with_status(
            "not_found",
            "Memory not found in this scope",
            404,
        )),
    }
}

/// `_evidence()`: verify every source; with a dropped list, unverifiable ones
/// are set aside.
///
/// Automatic extraction passes a list: an excerpt that cannot be located is
/// omitted when verified sources are a strict majority, so a claim resting
/// mostly on unlocatable text is still refused. Revoked sources and probable
/// credentials always refuse the write.
fn evidence(
    ledger: &impl Ledger,
    sources: Option<&Value>,
    binding: &Value,
    scope: &Value,
    manual: bool,
    retained: &[Value],
    dropped: Option<&mut Vec<String>>,
) -> Result<Vec<Value>> {
    let sources = match sources {
        Some(Value::Array(sources)) if (1..=8).contains(&sources.len()) => sources,
        _ => {
            return Err(Refusal::new(
                "evidence",
                "Supply one to eight supporting source excerpts",
            ));
        }
    };
    // Sources already verified into the current revision stay valid after raw
    // retention removes their observation; new excerpts are re-read.
    let mut known: HashMap<(String, String), &Value> = HashMap::new();
    for source in retained {
        known.insert(
            (
                str_of(source, "event").to_owned(),
                str_of(source, "quote").to_owned(),
            ),
            source,
        );
    }
    let collecting = dropped.is_some();
    let (mut verified, mut failures) = (Vec::new(), Vec::new());
    for source in sources {
        match verify_source(ledger, source, binding, scope, manual, &known) {
            Ok(source) => verified.push(source),
            Err(error) if collecting && matches!(error.code.as_str(), "evidence" | "invalid") => {
                failures.push(error)
            }
            Err(error) => return Err(error),
        }
    }
    if !failures.is_empty() && verified.len() <= failures.len() {
        return Err(failures.swap_remove(0));
    }
    if let Some(dropped) = dropped {
        dropped.extend(failures.iter().map(|e| e.message.clone()));
    }
    Ok(verified)
}

fn verify_source(
    ledger: &impl Ledger,
    source: &Value,
    binding: &Value,
    scope: &Value,
    manual: bool,
    known: &HashMap<(String, String), &Value>,
) -> Result<Value> {
    if !source.is_object() {
        return Err(Refusal::new("evidence", "Invalid source"));
    }
    let quote = text(source.get("quote"), "source quote", 4096)?;
    let reference = text(source.get("event"), "source event", 256)?;
    if !manual
        && ledger.records().values().any(|record| {
            record["owner"] == binding["owner"]
                && record["state"] == "forgotten"
                && record["blocked_events"]
                    .as_array()
                    .is_some_and(|events| events.iter().any(|e| e == reference))
        })
    {
        return Err(Refusal::with_status(
            "forgotten",
            "This source was revoked by a forget operation",
            409,
        ));
    }
    if let Some(found) = known.get(&(reference.to_owned(), quote.to_owned())) {
        return Ok((*found).clone());
    }
    if reference == "operator" && manual {
        return Ok(json!({"event": reference, "quote": redact(quote), "role": "user"}));
    }
    if redact(quote) != quote {
        return Err(Refusal::new(
            "secret",
            "Supporting excerpt contains a probable credential",
        ));
    }
    let Some((observation_id, event_id)) = reference.split_once(':') else {
        return Err(Refusal::new("evidence", "Invalid source event"));
    };
    if !model::is_hex(observation_id, 64) {
        return Err(Refusal::new("evidence", "Invalid source event"));
    }
    let path = ledger
        .private()
        .join("observations")
        .join(format!("{observation_id}.json"));
    if !fs::exists(&path) {
        return Err(Refusal::new(
            "evidence",
            "Source observation is unavailable",
        ));
    }
    let observation = load(&path)?;
    let origin = get(&observation, "binding");
    let kind = str_of(scope, "kind");
    if origin.get("owner") != binding.get("owner") || &scope_for(origin, kind)? != scope {
        return Err(Refusal::with_status(
            "evidence",
            "Evidence is outside the memory scope",
            403,
        ));
    }
    let event = observation["events"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|e| e.get("id").and_then(Value::as_str) == Some(event_id))
        .and_then(Value::as_object)
        .ok_or_else(|| {
            Refusal::new(
                "evidence",
                "Supporting excerpt does not occur in the source",
            )
        })?;
    let mut location = quote_location(event, quote)?;
    if event.get("role").and_then(Value::as_str) == Some("memory") {
        return Err(Refusal::new(
            "evidence",
            "Recalled memory is not independent evidence",
        ));
    }
    // A normalized hit stores the source's own span, so later revisions and the
    // search index see exactly what the observation contains.
    let quote = match location.shift_remove("quote") {
        Some(Value::String(span)) => span,
        _ => quote.to_owned(),
    };
    if quote.len() > 4096 {
        return Err(Refusal::new("evidence", "Supporting excerpt is too long"));
    }
    if redact(&quote) != quote {
        return Err(Refusal::new(
            "secret",
            "Supporting excerpt contains a probable credential",
        ));
    }
    let mut found = json!({
        "event": reference,
        "quote": quote,
        "role": event.get("role").cloned().unwrap_or(Value::Null),
        "binding": origin,
        "observed_at": observation.get("observed_at").cloned().ok_or_else(fs::shape)?,
    });
    if let Some(map) = found.as_object_mut() {
        map.extend(location);
    }
    Ok(found)
}

fn observed(source: &Value) -> Result<Instant> {
    match source.get("observed_at") {
        Some(Value::String(stamp)) => timestamp(stamp),
        _ => Err(fs::shape()),
    }
}

/// `put()`: create or revise one memory from verified evidence.
pub fn put(
    ledger: &mut impl Ledger,
    binding: &Value,
    request: &Value,
    manual: bool,
    dropped: Option<&mut Vec<String>>,
) -> Result<Value> {
    let operation = identity(request.get("operation"), "operation")?;
    let key = digest(&json!([binding["owner"], binding["provider"], operation]));
    let fingerprint = digest(&json!([binding, request]));
    if let Some(repeated) = ledger.repeat(&key, &fingerprint)? {
        return Ok(repeated);
    }
    let scope_kind = match request.get("scope") {
        None => "project",
        Some(Value::String(kind)) => kind.as_str(),
        Some(_) => return Err(Refusal::new("scope", "Unknown memory scope")),
    };
    let scope = scope_for(binding, scope_kind)?;
    let topic = identity(request.get("topic"), "topic")?;
    let record_id = resolve_memory_id(ledger, &binding["owner"], &scope, topic)?;
    let previous = ledger.records().get(&record_id).cloned();
    let revision = previous
        .as_ref()
        .map_or(0, |p| as_int(&p["revision"]).unwrap_or(0));
    let mut expected = request.get("expected_revision").and_then(as_int);
    // An extractor cannot see a stale candidate, so it proposes the topic as
    // new; that evidence revises the candidate instead of conflicting.
    if expected == Some(0)
        && let Some(previous) = &previous
        && !manual
        && retrieval::stale_candidate(previous)?
    {
        expected = Some(revision);
    }
    if expected != Some(revision) {
        return Err(Refusal::with_status(
            "revision_conflict",
            format!("Expected current revision {revision}"),
            409,
        ));
    }
    let restore = request.get("restore") == Some(&Value::Bool(true));
    if let Some(previous) = &previous
        && previous["state"] == "forgotten"
        && !(manual && restore)
    {
        return Err(Refusal::with_status(
            "forgotten",
            "Explicit operator restoration is required",
            409,
        ));
    }
    let kind = request
        .get("kind")
        .cloned()
        .unwrap_or_else(|| "fact".into());
    if !kind_known(&kind) {
        return Err(Refusal::new("invalid", "Unknown memory kind"));
    }
    let body = text(request.get("body"), "body", 16384)?;
    let title = text(request.get("title"), "title", 240)?;
    if redact(body) != body || redact(title) != title {
        return Err(Refusal::new(
            "secret",
            "Memory contains a probable credential",
        ));
    }
    let expires = request.get("expires_at").cloned().unwrap_or(Value::Null);
    if !expires.is_null() {
        let moment = match &expires {
            Value::String(stamp) => timestamp(stamp)?,
            _ => return Err(Refusal::new("invalid", "Timestamp must include a timezone")),
        };
        if moment <= instant_now() {
            return Err(Refusal::new("expired", "Expiry must be in the future"));
        }
    }
    let mut retained: Vec<Value> = match &previous {
        Some(previous) if previous["state"] != "forgotten" => {
            previous["sources"].as_array().cloned().unwrap_or_default()
        }
        _ => Vec::new(),
    };
    if manual && restore && previous.is_some() {
        // A merge or forget clears a record's excerpts, and raw input expires;
        // restoring may cite what earlier revisions cited.
        retained.extend(prior_sources(ledger.root(), &record_id)?);
    }
    // Only the internal extraction caller supplies a diagnostics list. A
    // client's policy label is metadata, not a choice of evidence policy.
    let extracting = dropped.is_some();
    let mut sources = evidence(
        ledger,
        request.get("sources"),
        binding,
        &scope,
        manual,
        &retained,
        dropped,
    )?;
    if kind == "preference" && !sources.iter().any(|s| s["role"] == "user") {
        return Err(Refusal::new("evidence", "A preference needs user evidence"));
    }
    let mut state = request
        .get("state")
        .cloned()
        .unwrap_or_else(|| "active".into());
    if !matches!(state.as_str(), Some("active" | "candidate")) {
        return Err(Refusal::new("invalid", "State must be active or candidate"));
    }
    if !manual
        && !extracting
        && state == "active"
        && previous.as_ref().is_none_or(|p| p["state"] == "forgotten")
        && matches!(kind.as_str(), Some("fact" | "pitfall" | "procedure"))
    {
        // A request to investigate is not evidence for the resulting finding.
        // A new fact without supporting terms in its verified excerpts stays
        // a candidate; extraction can confirm it with the turn's tool output.
        let claim = crate::consolidation::tokens(&format!("{title} {body}"));
        let stated = sources.iter().any(|s| {
            crate::consolidation::tokens(str_of(s, "quote"))
                .intersection(&claim)
                .count()
                >= STATED_TOKENS
        });
        if !stated {
            state = "candidate".into();
        }
    }
    let independent: Vec<&Value> = sources
        .iter()
        .filter(|s| s["role"] == "user" || s["role"] == "tool")
        .collect();
    if state == "active" && independent.is_empty() {
        return Err(Refusal::new(
            "evidence",
            "Active memory needs user or tool evidence",
        ));
    }
    if let Some(previous) = &previous
        && !manual
    {
        let mut prior = Vec::new();
        for source in previous["sources"].as_array().into_iter().flatten() {
            if (source["role"] == "user" || source["role"] == "tool")
                && source.get("observed_at").is_some()
            {
                prior.push(observed(source)?);
            }
        }
        let proposed = independent
            .iter()
            .map(|s| observed(s))
            .collect::<Result<Vec<_>>>()?;
        if proposed.is_empty() {
            // Assistant text alone never revises a memory; saying "stale" here
            // hid that cause behind an ordering error.
            return Err(Refusal::new(
                "evidence",
                "An update needs new user or tool evidence",
            ));
        }
        // Delayed extraction may read the newest revision while using older
        // evidence. CAS cannot detect that semantic regression.
        let floor = match prior.iter().max() {
            Some(floor) => *floor,
            None if previous["state"] == "active" => {
                timestamp(previous["updated_at"].as_str().unwrap_or_default())?
            }
            None => Instant::MIN,
        };
        if proposed.iter().max().is_some_and(|newest| *newest < floor) {
            return Err(Refusal::with_status(
                "stale_evidence",
                "Newer independent evidence already exists",
                409,
            ));
        }
    }
    if let Some(previous) = &previous
        && previous["state"] != "forgotten"
    {
        // A revision usually keeps earlier claims, so it keeps their provenance
        // too: new excerpts first, then earlier ones not cited again, newest
        // first, up to eight.
        let cited: HashSet<(String, String)> = sources
            .iter()
            .map(|s| (str_of(s, "event").to_owned(), str_of(s, "quote").to_owned()))
            .collect();
        let earlier: Vec<Value> = previous["sources"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .filter(|s| {
                !cited.contains(&(str_of(s, "event").to_owned(), str_of(s, "quote").to_owned()))
            })
            .cloned()
            .collect();
        sources.extend(earlier);
        sources.truncate(MAX_SOURCES);
    }
    let created = match &previous {
        Some(previous) => previous["created_at"].clone(),
        None => now().into(),
    };
    let record = json!({
        "schema": 1,
        "id": record_id,
        "owner": binding["owner"],
        "scope": scope,
        "topic": topic,
        "revision": revision + 1,
        "kind": kind,
        "title": title,
        "body": body,
        "state": state,
        "sources": sources,
        "created_at": created,
        "updated_at": now(),
        "expires_at": expires,
        "policy": request.get("policy").cloned().unwrap_or_else(|| "explicit-v1".into()),
    });
    ledger.commit(&key, &fingerprint, record)
}

/// `forget()`: logically forget one memory and revoke its source events.
pub fn forget(ledger: &mut impl Ledger, binding: &Value, request: &Value) -> Result<Value> {
    let operation = identity(request.get("operation"), "operation")?;
    let key = digest(&json!([binding["owner"], binding["provider"], operation]));
    let fingerprint = digest(&json!([binding, request]));
    if let Some(repeated) = ledger.repeat(&key, &fingerprint)? {
        return Ok(repeated);
    }
    let mut record =
        records_get(ledger, binding, request.get("id").unwrap_or(&Value::Null))?.clone();
    if request.get("expected_revision").and_then(as_int) != as_int(&record["revision"]) {
        return Err(Refusal::with_status(
            "revision_conflict",
            "Memory changed before forgetting",
            409,
        ));
    }
    let mut blocked: Vec<String> = record["blocked_events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    for source in record["sources"].as_array().into_iter().flatten() {
        blocked.push(str_of(source, "event").to_owned());
    }
    blocked.sort();
    blocked.dedup();
    record["revision"] = (as_int(&record["revision"]).unwrap_or(0) + 1).into();
    record["state"] = "forgotten".into();
    record["body"] = "".into();
    record["blocked_events"] = json!(blocked);
    record["sources"] = json!([]);
    record["updated_at"] = now().into();
    ledger.commit(&key, &fingerprint, record)
}
