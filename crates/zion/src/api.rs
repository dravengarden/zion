//! Bounded views over the store, shared by CodeAct, HTTP and sandbox calls.

use crate::json::{self, as_int, canonical, digest};
use crate::model::{self, Refusal, Result};
use crate::retrieval::{POLICY, eligible, filters};
use crate::schema::{method, validate};
use crate::store::SearchOptions;
use crate::text;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use hmac::{Hmac, Mac};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use sha2::Sha256;

/// What a memory view reads: the durable writer or an execution snapshot.
pub trait View {
    fn records(&self) -> &crate::store::Records;
    fn sequence(&self) -> i64;
    fn stage_version(&self) -> i64 {
        0
    }
    fn cursor_key(&self) -> &[u8; 32];
    fn search(
        &mut self,
        binding: &Value,
        query: &str,
        limit: &Value,
        options: &SearchOptions,
    ) -> Result<Value>;
    fn stage(&mut self, _method: &str, _payload: &Value) -> Result<Value> {
        Err(Refusal::new(
            "read_only",
            "Mutations require memory_execute",
        ))
    }
}

pub fn reference(record: &Value) -> Value {
    json!({"id": record["id"], "revision": record["revision"]})
}

pub fn hit(record: &Value, matched: &[Value]) -> Value {
    json!({
        "ref": reference(record),
        "title": record["title"],
        "snippet": text::utf8_prefix(record["body"].as_str().unwrap_or_default(), 600),
        "scope": record["scope"],
        "kind": record["kind"],
        "topic": record["topic"],
        "matchedBy": matched,
    })
}

fn signature(key: &[u8; 32], encoded: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC key");
    mac.update(encoded.as_bytes());
    json::hex(&mac.finalize().into_bytes())
}

fn expired() -> Refusal {
    Refusal::with_status(
        "snapshot_expired",
        "Snapshot or cursor is expired; search/list again",
        409,
    )
}

/// A session's bounded memory API with the references it has returned.
pub struct MemoryApi {
    pub binding: Value,
    pub references: IndexMap<(String, i64), Value>,
}

impl MemoryApi {
    pub fn new(binding: &Value) -> Self {
        Self {
            binding: binding.clone(),
            references: IndexMap::new(),
        }
    }

    fn token(&self, view: &dyn View, extra: Option<Value>) -> String {
        let mut payload = json!({
            "binding": digest(&self.binding),
            "sequence": view.sequence(),
            "stage": view.stage_version(),
            "expires": json::number(model::clock() + 30.0),
        });
        if let Some(Value::Object(extra)) = extra {
            payload.as_object_mut().expect("object").extend(extra);
        }
        let encoded = URL_SAFE.encode(canonical(&payload));
        let mac = signature(view.cursor_key(), &encoded);
        format!("{encoded}.{mac}")
    }

    fn decode(&self, view: &dyn View, token: &Value) -> Result<Value> {
        let token = token.as_str().ok_or_else(expired)?;
        let parts: Vec<&str> = token.split('.').collect();
        let [encoded, mac] = parts.as_slice() else {
            return Err(expired());
        };
        let expected = signature(view.cursor_key(), encoded);
        if !constant_time_eq(expected.as_bytes(), mac.as_bytes()) {
            return Err(expired());
        }
        let raw = URL_SAFE.decode(encoded).map_err(|_| expired())?;
        let payload: Value = serde_json::from_slice(&raw).map_err(|_| expired())?;
        let valid = payload["binding"] == digest(&self.binding)
            && payload["expires"]
                .as_f64()
                .is_some_and(|e| e >= model::clock())
            && as_int(&payload["sequence"]) == Some(view.sequence())
            && as_int(&payload["stage"]) == Some(view.stage_version());
        if valid { Ok(payload) } else { Err(expired()) }
    }

    /// `call()`: validate, dispatch and validate the answer of one method.
    pub fn call(&mut self, view: &mut dyn View, name: &str, payload: &Value) -> Result<Value> {
        let Some((input, output)) = method(name) else {
            return Err(Refusal::new("invalid", "Unknown memory method"));
        };
        validate(input, payload)?;
        let result = match name {
            "search" => self.search(view, payload)?,
            "read" => self.read(view, payload)?,
            "list" => self.list(view, payload)?,
            _ => view.stage(name, payload)?,
        };
        validate(output, &result)?;
        Ok(result)
    }

    fn search(&mut self, view: &mut dyn View, payload: &Value) -> Result<Value> {
        let options = SearchOptions {
            mode: payload
                .get("mode")
                .and_then(Value::as_str)
                .unwrap_or("auto"),
            selected: payload.get("filters"),
            ..SearchOptions::default()
        };
        let limit = payload.get("limit").cloned().unwrap_or(json!(8));
        let query = payload["query"].as_str().unwrap_or_default().to_owned();
        let found = view.search(&self.binding, &query, &limit, &options)?;
        let mut result = json!({
            "requestId": model::new_request_id(),
            "snapshot": self.token(view, None),
            "policy": POLICY,
            "hits": [],
            "truncated": found["truncated"],
            "notice": found["notice"],
        });
        let budget = payload.get("maxBytes").and_then(as_int).unwrap_or(8192) as usize;
        for record in found["results"].as_array().into_iter().flatten() {
            let summary = hit(
                record,
                record["matchedBy"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default(),
            );
            let mut candidate = result.clone();
            candidate["hits"]
                .as_array_mut()
                .expect("hits")
                .push(summary);
            if canonical(&candidate).len() > budget {
                result["truncated"] = true.into();
                break;
            }
            result = candidate;
            self.remember(record);
        }
        Ok(result)
    }

    fn remember(&mut self, record: &Value) {
        let key = (
            record["id"].as_str().unwrap_or_default().to_owned(),
            as_int(&record["revision"]).unwrap_or(0),
        );
        self.references.insert(key, reference(record));
    }

    fn read(&mut self, view: &mut dyn View, payload: &Value) -> Result<Value> {
        if let Some(snapshot) = payload.get("snapshot") {
            self.decode(view, snapshot)?;
        }
        let mut items = Vec::new();
        let none = Map::new();
        for requested in payload["refs"].as_array().into_iter().flatten() {
            let record = requested["id"]
                .as_str()
                .and_then(|id| view.records().get(id))
                .cloned();
            let item = match record {
                Some(record) if eligible(&record, &self.binding, &none, false)? => {
                    if record["revision"] != requested["revision"] {
                        json!({"status": "changed", "ref": requested, "currentRevision": record["revision"]})
                    } else {
                        let mut value = json!({
                            "ref": reference(&record),
                            "scope": record["scope"],
                            "kind": record["kind"],
                            "topic": record["topic"],
                            "title": record["title"],
                            "body": record["body"],
                            "updatedAt": record["updated_at"],
                            "expiresAt": record["expires_at"],
                        });
                        if payload.get("view").and_then(Value::as_str) == Some("evidence") {
                            value["sources"] = record["sources"]
                                .as_array()
                                .into_iter()
                                .flatten()
                                .map(|s| {
                                    json!({
                                        "event": s["event"],
                                        "quote": s["quote"],
                                        "role": s["role"],
                                        "observedAt": s.get("observed_at").cloned().unwrap_or(Value::Null),
                                    })
                                })
                                .collect();
                        }
                        self.remember(&record);
                        json!({"status": "ok", "record": value})
                    }
                }
                _ => json!({"status": "unavailable", "ref": requested}),
            };
            items.push(item);
        }
        let result = json!({"requestId": model::new_request_id(), "snapshot": self.token(view, None), "items": items});
        let budget = payload.get("maxBytes").and_then(as_int).unwrap_or(65536) as usize;
        if canonical(&result).len() > budget {
            return Err(Refusal::new(
                "capacity",
                "Read exceeds byte budget; select fewer refs or the body view",
            ));
        }
        Ok(result)
    }

    fn list(&mut self, view: &mut dyn View, payload: &Value) -> Result<Value> {
        let selected = filters(payload.get("filters"))?;
        let selected_digest = digest(&Value::Object(selected.clone()));
        let mut after = String::new();
        if let Some(cursor) = payload.get("cursor") {
            let cursor = self.decode(view, cursor)?;
            if cursor.get("filters") != Some(&Value::String(selected_digest.clone()))
                || cursor.get("after").is_none()
            {
                return Err(Refusal::with_status(
                    "snapshot_expired",
                    "Cursor filters changed; list again",
                    409,
                ));
            }
            after = cursor["after"].as_str().unwrap_or_default().to_owned();
        }
        let mut records = Vec::new();
        for record in view.records().values() {
            if record["id"].as_str().unwrap_or_default() > after.as_str()
                && eligible(record, &self.binding, &selected, false)?
            {
                records.push(record.clone());
            }
        }
        records.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        let mut result = json!({"requestId": model::new_request_id(), "snapshot": self.token(view, None), "items": [], "cursor": null});
        let budget = payload.get("maxBytes").and_then(as_int).unwrap_or(8192) as usize;
        let limit = payload.get("limit").and_then(as_int).unwrap_or(8) as usize;
        for (index, record) in records.iter().enumerate() {
            let summary = hit(record, &[]);
            if index >= limit || canonical(&result).len() + canonical(&summary).len() + 600 > budget
            {
                let Some(last) = result["items"]
                    .as_array()
                    .and_then(|items| items.last())
                    .map(|item| item["ref"]["id"].clone())
                else {
                    return Err(Refusal::new(
                        "capacity",
                        "List byte budget cannot fit one result and cursor",
                    ));
                };
                result["cursor"] = self
                    .token(
                        view,
                        Some(json!({"filters": selected_digest, "after": last})),
                    )
                    .into();
                break;
            }
            result["items"].as_array_mut().expect("items").push(summary);
            self.remember(record);
        }
        Ok(result)
    }
}

pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}
