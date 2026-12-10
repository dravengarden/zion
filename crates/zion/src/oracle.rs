//! Differential oracle: answers JSON-lines cases exactly as `tools/oracle.py`
//! answers them with the Python implementation, so both can be compared on
//! real instance data before any Rust code replaces the Python service.

use crate::evidence;
use crate::json::{self, canonical_string};
use crate::model::{self, Refusal};
use crate::retrieval::{self, RankOptions, SearchIndex};
use crate::text;
use serde_json::{Map, Value, json};
use std::io::{BufRead, Write};

fn refusal(error: Refusal) -> Value {
    json!({"error": error.code})
}

fn string(args: &[Value], index: usize) -> &str {
    args.get(index).and_then(Value::as_str).unwrap_or_default()
}

static CORPUS: std::sync::Mutex<Vec<Value>> = std::sync::Mutex::new(Vec::new());

pub fn answer(case: &Value) -> Value {
    let function = case.get("fn").and_then(Value::as_str).unwrap_or_default();
    let empty = Vec::new();
    let args = case.get("args").and_then(Value::as_array).unwrap_or(&empty);
    match function {
        "corpus" => {
            let mut corpus = CORPUS.lock().expect("corpus");
            *corpus = args[0].as_array().cloned().unwrap_or_default();
            corpus.len().into()
        }
        "normalize_many" => Value::Array(
            args[0]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .map(|v| text::normalize(v.as_str().unwrap_or_default()).into())
                .collect(),
        ),
        "lower_many" => Value::Array(
            args[0]
                .as_array()
                .unwrap_or(&empty)
                .iter()
                .map(|v| text::lower(v.as_str().unwrap_or_default()).into())
                .collect(),
        ),
        "terms" => json!(model::terms(string(args, 0))),
        "analyze" => {
            let mut pairs: Vec<(String, f64)> =
                retrieval::analyze(string(args, 0)).into_iter().collect();
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Array(
                pairs
                    .into_iter()
                    .map(|(t, w)| json!([t, json::round(w, 6)]))
                    .collect(),
            )
        }
        "redact" => model::redact(string(args, 0)).into(),
        "canonical" => canonical_string(&args[0]).into(),
        "digest" => json::digest(&args[0]).into(),
        "json_value" => match crate::schema::json_value(&args[0], 0) {
            Ok(()) => true.into(),
            Err(error) => refusal(error),
        },
        "identity" => model::is_identity(string(args, 0)).into(),
        "strip" => text::strip(string(args, 0)).into(),
        "splitlines" => json!(text::splitlines(string(args, 0))),
        "timestamp" => match model::timestamp(string(args, 0)) {
            Ok(micros) => micros.into(),
            Err(error) => refusal(error),
        },
        "normalized_span" => evidence::normalized_span(string(args, 0), string(args, 1)).into(),
        "quote_location" => {
            let event = args[0].as_object().cloned().unwrap_or_default();
            match evidence::quote_location(&event, string(args, 1)) {
                Ok(found) => Value::Object(found),
                Err(error) => refusal(error),
            }
        }
        "search" => {
            // Store.search() over the corpus; args: binding, query, limit,
            // sequence. Reports the warm latency of `repeat` further calls.
            let corpus = CORPUS.lock().expect("corpus");
            let records: crate::store::Records = corpus
                .iter()
                .map(|record| {
                    (
                        record["id"].as_str().unwrap_or_default().to_owned(),
                        std::sync::Arc::new(record.clone()),
                    )
                })
                .collect();
            let mut index = SearchIndex::default();
            let sequence = args.get(3).and_then(Value::as_i64).unwrap_or(0);
            let search = |index: &mut SearchIndex| {
                crate::store::search_in(
                    &records,
                    index,
                    sequence,
                    &args[0],
                    string(args, 1),
                    &args[2],
                    &crate::store::SearchOptions::default(),
                )
            };
            match search(&mut index) {
                Ok(found) => {
                    let repeat = args.get(4).and_then(Value::as_u64).unwrap_or(0);
                    let timings: Vec<Value> = (0..repeat)
                        .map(|_| {
                            let started = std::time::Instant::now();
                            let _ = search(&mut index);
                            json::number(started.elapsed().as_secs_f64() * 1000.0)
                        })
                        .collect();
                    json!({"result": found, "timingsMs": timings})
                }
                Err(error) => refusal(error),
            }
        }
        "rank" => {
            let corpus = CORPUS.lock().expect("corpus");
            let records = if args[0] == "@corpus" {
                &*corpus
            } else {
                args[0].as_array().unwrap_or(&empty)
            };
            let options = args[3].as_object().cloned().unwrap_or_default();
            let get = |key: &str, default: &'static str| -> String {
                options
                    .get(key)
                    .and_then(Value::as_str)
                    .unwrap_or(default)
                    .to_owned()
            };
            let (mode, protect) = (get("mode", "auto"), get("protect", "filter"));
            let rank_options = RankOptions {
                mode: &mode,
                selected: options.get("selected"),
                candidates: options
                    .get("candidates")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                protect: &protect,
                context: options
                    .get("context")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            };
            let mut index = SearchIndex::default();
            match retrieval::rank(
                records.iter(),
                &args[1],
                string(args, 2),
                &mut index,
                &rank_options,
            ) {
                Ok(found) => json!({
                    "ranked": found.ranked.iter().map(|r| json!([
                        r.record.get("id"), json::round(r.score, 5), r.channels
                    ])).collect::<Vec<_>>(),
                    "notice": found.notice,
                    "expansions": Value::Object(found.expansions.into_iter().map(|(k, v)| (k, json!(v))).collect::<Map<_, _>>()),
                }),
                Err(error) => refusal(error),
            }
        }
        _ => json!({"error": "unknown_function"}),
    }
}

/// Answer one case per input line.
pub fn run() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::BufWriter::new(std::io::stdout());
    for line in stdin.lock().lines() {
        let line = line?;
        let case: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        stdout.write_all(canonical_string(&answer(&case)).as_bytes())?;
        stdout.write_all(b"\n")?;
    }
    stdout.flush()
}
