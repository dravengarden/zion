//! Authenticated principal binding, operation dispatch and recall metrics.

use crate::api::{MemoryApi, constant_time_eq};
use crate::fs::{self, load};
use crate::json::{self, canonical};
use crate::mcp;
use crate::metrics::Measure;
use crate::model::{Principal, Refusal, Result};
use crate::store::{OpTimings, Store};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;

pub struct Application {
    pub store: Arc<Store>,
    clients: Vec<(String, Principal)>,
    pub(super) mcp: mcp::Server,
}

fn payload_of(request: &Value) -> Result<Value> {
    match request.get("payload") {
        None => Ok(json!({})),
        Some(payload @ Value::Object(_)) => Ok(payload.clone()),
        Some(_) => Err(Refusal::new("invalid", "Payload must be an object")),
    }
}

fn number(result: &Value, key: &str, default: i64) -> Measure {
    match result.get(key) {
        Some(Value::Number(n)) if json::is_int(n) => Measure::Int(n.as_i64().unwrap_or(default)),
        Some(Value::Number(n)) => Measure::Float(n.as_f64().unwrap_or(0.0)),
        Some(Value::Bool(b)) => Measure::Int(i64::from(*b)),
        _ => Measure::Int(default),
    }
}

impl Application {
    pub fn new(store: Arc<Store>, access: &Value) -> Result<Self> {
        let mut clients = Vec::new();
        for client in access["clients"].as_array().ok_or_else(fs::shape)? {
            let token = client["token"].as_str().filter(|t| t.chars().count() >= 32);
            let Some(token) = token else {
                return Err(Refusal::new(
                    "config",
                    "Client tokens need at least 32 characters",
                ));
            };
            clients.push((token.to_owned(), Principal::from_config(client)?));
        }
        Ok(Self {
            store,
            clients,
            mcp: mcp::Server::default(),
        })
    }

    /// Load the instance's access list. No separate execution runtime is loaded.
    pub fn open(store: Arc<Store>) -> Result<Self> {
        let access = load(&store.private.join("access.json"))?;
        Self::new(store, &access)
    }

    pub fn authenticate(&self, token: &str) -> Result<&Principal> {
        self.clients
            .iter()
            .find(|(expected, _)| constant_time_eq(token.as_bytes(), expected.as_bytes()))
            .map(|(_, principal)| principal)
            .ok_or_else(|| {
                Refusal::with_status("unauthorized", "Zion authentication required", 401)
            })
    }

    pub fn dispatch(&self, principal: &Principal, action: &str, request: &Value) -> Result<Value> {
        if !request.is_object() {
            return Err(Refusal::new("invalid", "Expected an object"));
        }
        let payload = payload_of(request)?;
        match action {
            "status" => {
                if !principal.admin {
                    return Ok(json!({"version": crate::VERSION, "ready": true}));
                }
                let mut status = self.store.status()?;
                status["version"] = crate::VERSION.into();
                return Ok(status);
            }
            "checkpoint" => {
                if !principal.admin {
                    return Err(Refusal::with_status(
                        "forbidden",
                        "Operator grant required",
                        403,
                    ));
                }
                return self
                    .store
                    .checkpoint(payload.get("push") == Some(&Value::Bool(true)));
            }
            "report" | "feedback" => {
                if !principal.admin {
                    return Err(Refusal::with_status(
                        "forbidden",
                        "Operator grant required",
                        403,
                    ));
                }
                if action == "report" {
                    return self
                        .store
                        .metrics
                        .report(payload.get("days").unwrap_or(&json!(14)));
                }
                return self.store.metrics.feedback(
                    payload.get("request_id").unwrap_or(&Value::Null),
                    payload.get("verdict").unwrap_or(&Value::Null),
                );
            }
            _ => {}
        }
        let binding = principal.bind(request.get("binding"))?;
        let started = Instant::now();
        let mut timings = OpTimings::default();
        let outcome = self.operation(principal, &binding, action, &payload, &mut timings);
        let (result, code, reason) = match &outcome {
            Ok(result) => (result.clone(), "ok".to_owned(), None),
            Err(error) => (
                json!({}),
                error.code.clone(),
                crate::metrics::refusal_reason(error),
            ),
        };
        let mut citations: Vec<Value> = result
            .get("citations")
            .or_else(|| result.get("results"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        if let Some(hits) = result.get("hits").and_then(Value::as_array) {
            citations = hits.iter().map(|h| h["ref"].clone()).collect();
        } else if action == "read" {
            citations = result["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|i| i["status"] == "ok")
                .map(|i| i["record"]["ref"].clone())
                .collect();
        } else if action == "list" {
            citations = result["items"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|i| i["ref"].clone())
                .collect();
        } else if action == "get"
            && outcome.is_ok()
            && let (Some(id), Some(revision)) = (result.get("id"), result.get("revision"))
        {
            citations = vec![json!({"id": id, "revision": revision})];
        }
        let hits = match result.get("read_hits") {
            Some(_) => number(&result, "read_hits", 0),
            None => Measure::Int(citations.len() as i64),
        };
        let measures = [
            (
                "elapsed_ms",
                Measure::Float(started.elapsed().as_secs_f64() * 1000.0),
            ),
            ("hits", hits),
            ("calls", number(&result, "calls", 1)),
            ("context_bytes", number(&result, "bytes", 0)),
            (
                "input_bytes",
                Measure::Int(canonical(&payload).len() as i64),
            ),
            (
                "output_bytes",
                Measure::Int(canonical(&result).len() as i64),
            ),
            ("compile_ms", number(&result, "compileMs", 0)),
            ("shell_calls", number(&result, "shellCalls", 0)),
            (
                "compiler_cache_hits",
                number(&result, "compilerCacheHit", 0),
            ),
            ("repeated", number(&result, "repeated", 0)),
            ("symbol_matches", number(&result, "symbolMatches", 0)),
            ("lock_wait_ms", Measure::Float(timings.lock_wait_ms)),
            ("refresh_ms", Measure::Float(timings.refresh_ms)),
            ("search_ms", Measure::Float(timings.search_ms)),
        ];
        let request_id = result
            .get("requestId")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let sample = self.store.metrics.record_refusal(
            action,
            Some(&binding),
            &code,
            reason,
            &citations,
            request_id.as_deref(),
            &measures,
        );
        let mut result = outcome?;
        if let Some(sample) = sample {
            let key = if result.get("requestId").is_some() {
                "requestId"
            } else {
                "request_id"
            };
            result[key] = sample.into();
        }
        Ok(result)
    }

    fn operation(
        &self,
        principal: &Principal,
        binding: &Value,
        action: &str,
        payload: &Value,
        timings: &mut OpTimings,
    ) -> Result<Value> {
        let field = |key: &str| payload.get(key).cloned();
        match action {
            "query" | "read" | "list" => {
                let mut locked = self.store.lock_timed(timings)?;
                locked.refresh_timed(timings)?;
                let mut api = MemoryApi::new(binding);
                let search_started = Instant::now();
                let res = api.call(
                    &mut locked,
                    if action == "query" { "search" } else { action },
                    payload,
                );
                if action == "query" {
                    timings.search_ms += search_started.elapsed().as_secs_f64() * 1000.0;
                }
                res
            }
            "receipt" => {
                let map = payload.as_object().ok_or_else(fs::shape)?;
                if map.len() != 1 || !map.contains_key("operation") {
                    return Err(Refusal::new(
                        "invalid",
                        "Receipt needs an operation identity",
                    ));
                }
                // Historical schema-2 receipts remain queryable through /v1.
                self.store.execution_receipt(binding, &map["operation"])
            }
            "search" => {
                if payload.get("code").is_some() {
                    // The bounded Python retrieval language ended with the
                    // Python implementation.
                    return Err(Refusal::new(
                        "program",
                        "Legacy retrieval code is retired; use query options",
                    ));
                }
                self.store.search(
                    binding,
                    &field("query").unwrap_or(json!("")),
                    &field("limit").unwrap_or(json!(8)),
                )
            }
            "context" => self.store.context_timed(
                binding,
                &field("query").unwrap_or(json!("")),
                &field("budget").unwrap_or(json!(6000)),
                &field("reset").unwrap_or(json!(false)),
                timings,
            ),
            "get" => self
                .store
                .get_timed(binding, &field("id").unwrap_or(Value::Null), timings),
            "get_batch" => {
                let ids = payload
                    .get("ids")
                    .and_then(Value::as_array)
                    .ok_or_else(|| Refusal::new("invalid", "get_batch requires an ids array"))?;
                let max_bytes = payload
                    .get("maxBytes")
                    .and_then(crate::json::as_int)
                    .map(|v| v.max(0) as usize)
                    .unwrap_or(65_536);
                self.store.get_many_timed(binding, ids, max_bytes, timings)
            }
            "put" => self.store.put(binding, payload, principal.admin, None),
            "forget" => self.store.forget(binding, payload),
            "merge" => {
                let mut locked = self.store.lock()?;
                locked.refresh()?;
                locked.merge(binding, payload, principal.admin)
            }
            "observe" => self.store.observe(binding, payload),
            _ => Err(Refusal::with_status(
                "not_found",
                "Unknown API operation",
                404,
            )),
        }
    }
}
