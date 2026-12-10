//! Closed schemas for typed HTTP views and MCP tools.

use crate::model::{self, Refusal, Result};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

fn string(maximum: i64) -> Value {
    json!({"type": "string", "maxLength": maximum})
}

fn string_with(maximum: i64, extra: Value) -> Value {
    let mut value = string(maximum);
    value
        .as_object_mut()
        .expect("object")
        .extend(extra.as_object().cloned().unwrap_or_default());
    value
}

fn integer(minimum: i64, maximum: i64) -> Value {
    json!({"type": "integer", "minimum": minimum, "maximum": maximum})
}

const MAX_SAFE: i64 = (1 << 53) - 1;

fn enumeration(values: Value) -> Value {
    json!({"enum": values})
}

fn array(items: Value, maximum: i64, minimum: i64) -> Value {
    json!({"type": "array", "items": items, "minItems": minimum, "maxItems": maximum})
}

fn object(properties: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let mut map = Map::new();
    for (key, value) in properties {
        map.insert(key.to_owned(), value);
    }
    json!({"type": "object", "properties": map, "required": required, "additionalProperties": false})
}

fn reference(name: &str) -> Value {
    json!({"$ref": name})
}

fn optional(schema: Value) -> Value {
    json!({"anyOf": [schema, {"type": "null"}]})
}

pub(crate) fn memory_id_schema() -> Value {
    string_with(12, json!({"pattern": model::MEMORY_ID_PATTERN}))
}

pub(crate) fn request_id_schema() -> Value {
    string_with(14, json!({"pattern": model::REQUEST_ID_PATTERN}))
}

pub static SCHEMAS: LazyLock<IndexMap<&'static str, Value>> = LazyLock::new(|| {
    let mut s: IndexMap<&'static str, Value> = IndexMap::new();
    s.insert(
        "ScopeKind",
        enumeration(json!(["user", "project", "machine", "provider", "task"])),
    );
    s.insert(
        "Kind",
        enumeration(json!([
            "fact",
            "preference",
            "procedure",
            "decision",
            "pitfall"
        ])),
    );
    s.insert(
        "MemoryRef",
        object(
            vec![
                ("id", memory_id_schema()),
                ("revision", integer(1, MAX_SAFE)),
            ],
            &["id", "revision"],
        ),
    );
    s.insert(
        "Scope",
        object(
            vec![("kind", reference("ScopeKind")), ("id", string(160))],
            &["kind", "id"],
        ),
    );
    s.insert(
        "Filters",
        object(
            vec![
                ("scopes", array(reference("ScopeKind"), 5, 1)),
                ("kinds", array(reference("Kind"), 5, 1)),
                (
                    "topics",
                    array(string_with(160, json!({"minLength": 1})), 32, 1),
                ),
            ],
            &[],
        ),
    );
    s.insert(
        "SourceInput",
        object(
            vec![
                ("event", string_with(256, json!({"minLength": 1}))),
                ("quote", string_with(4096, json!({"minLength": 1}))),
            ],
            &["event", "quote"],
        ),
    );
    s.insert(
        "Evidence",
        object(
            vec![
                ("event", string(256)),
                ("quote", string(4096)),
                ("role", enumeration(json!(["user", "tool", "assistant"]))),
                ("observedAt", optional(string(64))),
            ],
            &["event", "quote", "role", "observedAt"],
        ),
    );
    s.insert(
        "SearchInput",
        object(
            vec![
                ("query", string_with(8192, json!({"minLength": 1}))),
                ("mode", enumeration(json!(["exact", "auto", "deep"]))),
                ("limit", integer(1, 40)),
                ("maxBytes", integer(512, 65536)),
                ("filters", reference("Filters")),
            ],
            &["query"],
        ),
    );
    s.insert(
        "SearchHit",
        object(
            vec![
                ("ref", reference("MemoryRef")),
                ("title", string(240)),
                ("snippet", string(600)),
                ("scope", reference("Scope")),
                ("kind", reference("Kind")),
                ("topic", string(160)),
                (
                    "matchedBy",
                    array(enumeration(json!(["exact", "lexical", "typo"])), 3, 0),
                ),
            ],
            &[
                "ref",
                "title",
                "snippet",
                "scope",
                "kind",
                "topic",
                "matchedBy",
            ],
        ),
    );
    s.insert(
        "SearchResult",
        object(
            vec![
                ("requestId", request_id_schema()),
                ("snapshot", string(1024)),
                ("policy", string(64)),
                ("hits", array(reference("SearchHit"), 40, 0)),
                ("truncated", json!({"type": "boolean"})),
                (
                    "notice",
                    enumeration(json!([null, "unsupported_query", "semantic_unavailable"])),
                ),
            ],
            &[
                "requestId",
                "snapshot",
                "policy",
                "hits",
                "truncated",
                "notice",
            ],
        ),
    );
    s.insert(
        "ReadInput",
        object(
            vec![
                ("refs", array(reference("MemoryRef"), 40, 1)),
                ("snapshot", string(1024)),
                ("view", enumeration(json!(["body", "evidence"]))),
                ("maxBytes", integer(512, 65536)),
            ],
            &["refs"],
        ),
    );
    s.insert(
        "MemoryRecord",
        object(
            vec![
                ("ref", reference("MemoryRef")),
                ("scope", reference("Scope")),
                ("kind", reference("Kind")),
                ("topic", string(160)),
                ("title", string(240)),
                ("body", string(16384)),
                ("updatedAt", string(64)),
                ("expiresAt", optional(string(64))),
                ("sources", array(reference("Evidence"), 8, 0)),
            ],
            &[
                "ref",
                "scope",
                "kind",
                "topic",
                "title",
                "body",
                "updatedAt",
                "expiresAt",
            ],
        ),
    );
    s.insert(
        "ReadItem",
        json!({"anyOf": [
            object(vec![("status", enumeration(json!(["ok"]))), ("record", reference("MemoryRecord"))], &["status", "record"]),
            object(vec![("status", enumeration(json!(["unavailable"]))), ("ref", reference("MemoryRef"))], &["status", "ref"]),
            object(
                vec![
                    ("status", enumeration(json!(["changed"]))),
                    ("ref", reference("MemoryRef")),
                    ("currentRevision", integer(1, MAX_SAFE)),
                ],
                &["status", "ref", "currentRevision"],
            ),
        ]}),
    );
    s.insert(
        "ReadResult",
        object(
            vec![
                ("requestId", request_id_schema()),
                ("snapshot", string(1024)),
                ("items", array(reference("ReadItem"), 40, 0)),
            ],
            &["requestId", "snapshot", "items"],
        ),
    );
    s.insert(
        "ListInput",
        object(
            vec![
                ("filters", reference("Filters")),
                ("limit", integer(1, 40)),
                ("maxBytes", integer(512, 65536)),
                ("cursor", string(1024)),
            ],
            &[],
        ),
    );
    s.insert(
        "ListResult",
        object(
            vec![
                ("requestId", request_id_schema()),
                ("snapshot", string(1024)),
                ("items", array(reference("SearchHit"), 40, 0)),
                ("cursor", optional(string(1024))),
            ],
            &["requestId", "snapshot", "items", "cursor"],
        ),
    );
    s.insert(
        "PutInput",
        object(
            vec![
                ("scope", reference("ScopeKind")),
                ("topic", string_with(160, json!({"minLength": 1}))),
                ("kind", reference("Kind")),
                ("title", string_with(240, json!({"minLength": 1}))),
                ("body", string_with(16384, json!({"minLength": 1}))),
                ("expected_revision", integer(0, MAX_SAFE)),
                ("sources", array(reference("SourceInput"), 8, 1)),
                ("state", enumeration(json!(["active", "candidate"]))),
                ("expires_at", optional(string(64))),
            ],
            &[
                "scope",
                "topic",
                "kind",
                "title",
                "body",
                "expected_revision",
                "sources",
            ],
        ),
    );
    s.insert(
        "ForgetInput",
        object(
            vec![
                ("id", memory_id_schema()),
                ("expected_revision", integer(1, MAX_SAFE)),
            ],
            &["id", "expected_revision"],
        ),
    );
    s
});

/// Memory methods: (input schema, output schema), in declaration order.
pub const METHODS: [(&str, &str, &str); 3] = [
    ("search", "SearchInput", "SearchResult"),
    ("read", "ReadInput", "ReadResult"),
    ("list", "ListInput", "ListResult"),
];

pub fn method(name: &str) -> Option<(&'static str, &'static str)> {
    METHODS
        .iter()
        .find(|(m, _, _)| *m == name)
        .map(|(_, input, output)| (*input, *output))
}

fn same_type_equal(item: &Value, option: &Value) -> bool {
    match (item, option) {
        (Value::Number(a), Value::Number(b)) => {
            match (crate::json::parsed(a), crate::json::parsed(b)) {
                (crate::json::Parsed::Int(a), crate::json::Parsed::Int(b)) => a == b,
                (crate::json::Parsed::Float(a), crate::json::Parsed::Float(b)) => a == b,
                _ => false,
            }
        }
        _ => std::mem::discriminant(item) == std::mem::discriminant(option) && item == option,
    }
}

fn pattern_matches(pattern: &str, value: &str) -> bool {
    match pattern {
        model::MEMORY_ID_PATTERN => model::is_memory_id(value),
        model::REQUEST_ID_PATTERN => model::is_request_id(value),
        "^[a-z][a-z0-9-]*$" => {
            let mut bytes = value.bytes();
            bytes.next().is_some_and(|b| b.is_ascii_lowercase())
                && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        }
        _ => false,
    }
}

fn walk(schema: &Value, item: &Value, path: &str) -> Result<()> {
    if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
        return walk(&SCHEMAS[name], item, path);
    }
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        if options
            .iter()
            .any(|option| walk(option, item, path).is_ok())
        {
            return Ok(());
        }
        return Err(Refusal::new(
            "invalid",
            format!("{path}: does not match a permitted shape"),
        ));
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        if values.iter().any(|v| same_type_equal(item, v)) {
            return Ok(());
        }
        return Err(Refusal::new("invalid", format!("{path}: unknown value")));
    }
    let kind = schema["type"].as_str().unwrap_or_default();
    let valid = match (kind, item) {
        ("object", Value::Object(map)) => {
            let properties = schema["properties"].as_object().expect("properties");
            let required = schema["required"].as_array().expect("required");
            let valid = required
                .iter()
                .all(|key| map.contains_key(key.as_str().unwrap_or_default()))
                && map.keys().all(|key| properties.contains_key(key));
            if valid {
                for (key, child) in map {
                    walk(&properties[key], child, &format!("{path}.{key}"))?;
                }
            }
            valid
        }
        ("array", Value::Array(items)) => {
            let (minimum, maximum) = (
                schema["minItems"].as_u64().unwrap_or(0),
                schema["maxItems"].as_u64().unwrap_or(0),
            );
            let valid = (minimum..=maximum).contains(&(items.len() as u64));
            if valid {
                for (index, child) in items.iter().enumerate() {
                    walk(&schema["items"], child, &format!("{path}[{index}]"))?;
                }
            }
            valid
        }
        ("string", Value::String(text)) => {
            let minimum = schema.get("minLength").and_then(Value::as_u64).unwrap_or(0) as usize;
            let maximum = schema["maxLength"].as_u64().unwrap_or(0) as usize;
            let mut valid = (minimum..=maximum).contains(&text.len()) && !text.contains('\0');
            if let Some(pattern) = schema.get("pattern").and_then(Value::as_str) {
                valid = valid && pattern_matches(pattern, text);
            }
            valid
        }
        ("integer", Value::Number(number)) if crate::json::is_int(number) => {
            match number.as_i64() {
                Some(value) => {
                    let (minimum, maximum) = (
                        schema["minimum"].as_i64().unwrap_or(0),
                        schema["maximum"].as_i64().unwrap_or(0),
                    );
                    (minimum..=maximum).contains(&value)
                }
                None => false,
            }
        }
        ("boolean", Value::Bool(_)) => true,
        ("null", Value::Null) => true,
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(Refusal::new(
            "invalid",
            format!("{path}: invalid {kind} or bounds"),
        ))
    }
}

/// `validate()`: refuse a value that does not match the named schema.
pub fn validate(name: &str, value: &Value) -> Result<()> {
    walk(&SCHEMAS[name], value, name)
}

/// `json_schema()`: a schema with local references expanded, for MCP clients.
pub fn json_schema(name: &str) -> Value {
    fn expand(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                if let Some(name) = map.get("$ref").and_then(Value::as_str) {
                    return expand(&SCHEMAS[name]);
                }
                Value::Object(map.iter().map(|(k, v)| (k.clone(), expand(v))).collect())
            }
            Value::Array(items) => Value::Array(items.iter().map(expand).collect()),
            other => other.clone(),
        }
    }
    expand(&SCHEMAS[name])
}
