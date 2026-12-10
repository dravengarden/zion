//! Scoped lookups, ranked search and browse views of the current journal.

use super::{Locked, OpTimings, Records, Store, str_of};
use crate::json::{self, as_int};
use crate::model::{self, Refusal, Result, visible};
use crate::retrieval::{
    self, POLICY as RETRIEVAL_POLICY, RankOptions, SearchIndex, eligible, filters,
};
use serde_json::{Map, Value, json};
use std::sync::Arc;

/// Options of `Store.search` beyond binding, query and limit.
pub struct SearchOptions<'a> {
    pub candidates: bool,
    pub mode: &'a str,
    pub selected: Option<&'a Value>,
    pub protect: &'a str,
    pub context: bool,
}

impl Default for SearchOptions<'_> {
    fn default() -> Self {
        Self {
            candidates: false,
            mode: "auto",
            selected: None,
            protect: "filter",
            context: false,
        }
    }
}

impl Store {
    /// Ordinary reads share recall's validity: candidate, expired and forgotten
    /// records are not found. Merge keeps the scope-only
    /// lookup so it can explain why a candidate or forgotten member is refused.
    pub fn get(&self, binding: &Value, id: &Value) -> Result<Value> {
        let mut ignored = OpTimings::default();
        self.get_timed(binding, id, &mut ignored)
    }

    pub fn get_timed(&self, binding: &Value, id: &Value, timings: &mut OpTimings) -> Result<Value> {
        if id.as_str().is_some_and(model::is_legacy_memory_id) {
            return Err(Refusal::with_status(
                "invalid",
                model::LEGACY_MEMORY_ID_HINT,
                400,
            ));
        }
        // Syntax-only hint before lock/scope lookup: callers often paste
        // `<id>@<rev>` from injected memory context into `memory_get`.
        // Rejecting here never substitutes a newer revision for a cited one
        // and never discloses whether the record exists in scope.
        if let Some(raw) = id.as_str()
            && let Some((bare, rev)) = raw.split_once('@')
            && model::is_memory_id(bare)
            && !rev.is_empty()
            && rev.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(Refusal::with_status(
                "invalid",
                "Pass the bare mem-<8> memory id without @revision to read the latest record, or use /v1/read with refs:[{id, revision}] for an exact revision",
                400,
            ));
        }
        let mut locked = self.lock_timed(timings)?;
        locked.refresh_timed(timings)?;
        let record = locked.get(binding, id)?;
        if !eligible(record, binding, &Map::new(), false)? {
            return Err(Refusal::with_status(
                "not_found",
                "Memory not found in this scope",
                404,
            ));
        }
        Ok(record.clone())
    }

    /// Bounded batch get: up to 16 bare memory IDs,
    /// reusing exact scope authorization and logical-forgetting eligibility so
    /// missing, forgotten, expired, candidate, and unauthorized records all
    /// produce indistinguishable `unavailable` entries.
    pub fn get_many_timed(
        &self,
        binding: &Value,
        ids: &[Value],
        max_bytes: usize,
        timings: &mut OpTimings,
    ) -> Result<Value> {
        const MAX_BATCH_IDS: usize = 16;
        if ids.is_empty() {
            return Err(Refusal::with_status(
                "invalid",
                "ids must contain at least one mem-<8> memory id",
                400,
            ));
        }
        if ids.len() > MAX_BATCH_IDS {
            return Err(Refusal::with_status(
                "capacity",
                "Batch get accepts at most 16 ids per request",
                400,
            ));
        }
        let budget = max_bytes.clamp(512, 65_536);
        // Syntax validation before lock/scope lookup (never discloses existence).
        for id in ids {
            let Some(raw) = id.as_str() else {
                return Err(Refusal::with_status(
                    "invalid",
                    "Each id in ids must be a mem-<8> string",
                    400,
                ));
            };
            if model::is_legacy_memory_id(raw) {
                return Err(Refusal::with_status(
                    "invalid",
                    model::LEGACY_MEMORY_ID_HINT,
                    400,
                ));
            }
            if let Some((bare, rev)) = raw.split_once('@')
                && model::is_memory_id(bare)
                && !rev.is_empty()
                && rev.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(Refusal::with_status(
                    "invalid",
                    "Pass bare mem-<8> memory ids without @revision to read latest records",
                    400,
                ));
            }
            if !model::is_memory_id(raw) {
                return Err(Refusal::with_status(
                    "invalid",
                    "Each id in ids must be a lowercase mem-<8> memory id",
                    400,
                ));
            }
        }
        let mut locked = self.lock_timed(timings)?;
        locked.refresh_timed(timings)?;
        let mut items = Vec::with_capacity(ids.len());
        for id in ids {
            let item = match locked.get(binding, id) {
                Ok(record) if eligible(record, binding, &Map::new(), false)? => {
                    json!({"status": "ok", "record": record.clone()})
                }
                _ => json!({"status": "unavailable", "id": id}),
            };
            items.push(item);
        }
        let result = json!({"items": items});
        if crate::json::canonical(&result).len() > budget {
            return Err(Refusal::new(
                "capacity",
                "Batch get exceeds byte budget; request fewer ids or raise maxBytes",
            ));
        }
        Ok(result)
    }

    pub fn search(&self, binding: &Value, query: &Value, limit: &Value) -> Result<Value> {
        let mut locked = self.lock()?;
        locked.refresh()?;
        let query = query.as_str().ok_or_else(|| {
            Refusal::new(
                "invalid",
                "Search needs a nonempty query; use list for browsing",
            )
        })?;
        locked.search(binding, query, limit, &SearchOptions::default())
    }

    /// `Store.search()` with learning options: candidates and boosted symbols.
    pub fn search_with(
        &self,
        binding: &Value,
        query: &str,
        limit: i64,
        options: &SearchOptions,
    ) -> Result<Value> {
        let mut locked = self.lock()?;
        locked.refresh()?;
        locked.search(binding, query, &json!(limit), options)
    }

    pub fn browse(&self, binding: &Value) -> Result<Value> {
        let mut locked = self.lock()?;
        locked.refresh()?;
        locked.browse(binding, &json!(16), None)
    }
}

impl Locked<'_> {
    pub fn get(&self, binding: &Value, id: &Value) -> Result<&Value> {
        match id
            .as_str()
            .filter(|id| model::is_memory_id(id))
            .and_then(|id| self.state.records.get(id))
        {
            Some(record) if visible(record, binding) => Ok(record),
            _ => Err(Refusal::with_status(
                "not_found",
                "Memory not found in this scope",
                404,
            )),
        }
    }

    pub fn search(
        &mut self,
        binding: &Value,
        query: &str,
        limit: &Value,
        options: &SearchOptions,
    ) -> Result<Value> {
        let state = &mut *self.state;
        search_in(
            &state.records,
            &mut state.index,
            state.sequence,
            binding,
            query,
            limit,
            options,
        )
    }

    pub fn browse(
        &self,
        binding: &Value,
        limit: &Value,
        selected: Option<&Value>,
    ) -> Result<Value> {
        let limit = match as_int(limit) {
            Some(limit) if (1..=40).contains(&limit) => limit as usize,
            _ => return Err(Refusal::new("invalid", "Invalid browse bounds")),
        };
        let selected = filters(selected)?;
        let mut records = Vec::new();
        for record in self.state.records.values() {
            if eligible(record, binding, &selected, false)? {
                records.push(record.as_ref());
            }
        }
        records.sort_by(|a, b| str_of(a, "id").cmp(str_of(b, "id")));
        Ok(json!({
            "sequence": self.state.sequence,
            "policy": RETRIEVAL_POLICY,
            "results": records.iter().take(limit).collect::<Vec<_>>(),
            "truncated": records.len() > limit,
        }))
    }
}

/// `Store.search()` over one set of records and its index.
pub fn search_in(
    records: &Records,
    index: &mut SearchIndex,
    sequence: i64,
    binding: &Value,
    query: &str,
    limit: &Value,
    options: &SearchOptions,
) -> Result<Value> {
    let limit = match as_int(limit) {
        Some(limit) if (1..=40).contains(&limit) => limit as usize,
        _ => return Err(Refusal::new("invalid", "Invalid search bounds")),
    };
    let ranking = retrieval::rank(
        records.values().map(Arc::as_ref),
        binding,
        query,
        index,
        &RankOptions {
            mode: options.mode,
            selected: options.selected,
            candidates: options.candidates,
            protect: options.protect,
            context: options.context,
        },
    )?;
    let truncated = ranking.ranked.len() > limit;
    let results: Vec<Value> = ranking
        .ranked
        .iter()
        .take(limit)
        .map(|hit| {
            let mut record = hit.record.clone();
            record["score"] = json::number(json::round(hit.score, 5));
            record["matchedBy"] = json!(hit.channels);
            record
        })
        .collect();
    let expansions: Map<String, Value> = ranking
        .expansions
        .into_iter()
        .map(|(k, v)| (k, json!(v)))
        .collect();
    Ok(json!({
        "sequence": sequence,
        "policy": RETRIEVAL_POLICY,
        "notice": ranking.notice,
        "expansions": expansions,
        "results": results,
        "truncated": truncated,
    }))
}

impl crate::api::View for Locked<'_> {
    fn records(&self) -> &Records {
        &self.state.records
    }

    fn sequence(&self) -> i64 {
        self.state.sequence
    }

    fn cursor_key(&self) -> &[u8; 32] {
        &self.store.cursor_key
    }

    fn search(
        &mut self,
        binding: &Value,
        query: &str,
        limit: &Value,
        options: &SearchOptions,
    ) -> Result<Value> {
        Locked::search(self, binding, query, limit, options)
    }
}
