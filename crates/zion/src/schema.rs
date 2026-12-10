//! The CodeAct contract generates both runtime validation and strict TS context.
//!
//! Declaration order is part of the published SDK text, so schemas stay in an
//! ordered map built exactly in the order of the Python definitions.

use crate::model::{self, Refusal, Result};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

pub const API_VERSION: &str = "zion-ts-v1";
pub const LEGACY_API_VERSION: &str = "matrix-ts-v1";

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
    string_with(32, json!({"pattern": model::MEMORY_ID_PATTERN}))
}

pub(crate) fn request_id_schema() -> Value {
    string_with(32, json!({"pattern": model::REQUEST_ID_PATTERN}))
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
    s.insert(
        "PendingReceipt",
        object(
            vec![
                ("status", enumeration(json!(["pending"]))),
                ("ref", reference("MemoryRef")),
                (
                    "state",
                    enumeration(json!(["active", "candidate", "forgotten"])),
                ),
            ],
            &["status", "ref", "state"],
        ),
    );
    s.insert(
        "ShellInput",
        object(
            vec![
                ("script", string_with(8192, json!({"minLength": 1}))),
                ("stdin", string(65536)),
                ("acceptExitCodes", array(integer(0, 255), 16, 1)),
            ],
            &["script"],
        ),
    );
    s.insert(
        "ShellArgvInput",
        object(
            vec![
                (
                    "command",
                    string_with(64, json!({"pattern": "^[a-z][a-z0-9-]*$"})),
                ),
                ("args", array(string(8192), 64, 0)),
                ("stdin", string(65536)),
                ("acceptExitCodes", array(integer(0, 255), 16, 1)),
            ],
            &["command", "args"],
        ),
    );
    s.insert(
        "ShellResult",
        object(
            vec![
                ("stdout", string(65536)),
                ("stderr", string(65536)),
                ("exitCode", integer(0, 255)),
                ("truncated", json!({"type": "boolean"})),
            ],
            &["stdout", "stderr", "exitCode", "truncated"],
        ),
    );
    s.insert(
        "ProgramInput",
        object(
            vec![
                ("code", string_with(32768, json!({"minLength": 1}))),
                ("language", enumeration(json!(["ts", "js"]))),
                ("format", enumeration(json!(["body", "module"]))),
            ],
            &["code"],
        ),
    );
    let mut execute = s["ProgramInput"]["properties"]
        .as_object()
        .cloned()
        .expect("properties");
    execute.insert(
        "operation".into(),
        string_with(160, json!({"minLength": 1})),
    );
    s.insert(
        "ExecuteInput",
        json!({"type": "object", "properties": execute, "required": ["code", "operation"], "additionalProperties": false}),
    );
    s
});

/// Memory methods: (input schema, output schema), in declaration order.
pub const METHODS: [(&str, &str, &str); 5] = [
    ("search", "SearchInput", "SearchResult"),
    ("read", "ReadInput", "ReadResult"),
    ("list", "ListInput", "ListResult"),
    ("put", "PutInput", "PendingReceipt"),
    ("forget", "ForgetInput", "PendingReceipt"),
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

/// `json_value()`: a finite JSON value nested at most 32 levels.
pub fn json_value(value: &Value, depth: usize) -> Result<()> {
    if depth > 32 {
        return Err(Refusal::new(
            "program_limit",
            "Result nesting exceeds 32 levels",
        ));
    }
    match value {
        Value::Number(number) => {
            let finite = match crate::json::parsed(number) {
                crate::json::Parsed::Int(_) => number
                    .as_i64()
                    .is_some_and(|integer| integer.unsigned_abs() <= MAX_SAFE as u64),
                crate::json::Parsed::Float(value) => value.is_finite(),
            };
            if finite {
                Ok(())
            } else {
                Err(Refusal::new(
                    "invalid",
                    "Program results must be finite JSON values",
                ))
            }
        }
        Value::Array(items) => items
            .iter()
            .try_for_each(|item| json_value(item, depth + 1)),
        Value::Object(map) => map
            .values()
            .try_for_each(|item| json_value(item, depth + 1)),
        _ => Ok(()),
    }
}

fn emit(schema: &Value) -> String {
    if let Some(name) = schema.get("$ref").and_then(Value::as_str) {
        return name.to_owned();
    }
    if let Some(values) = schema.get("enum").and_then(Value::as_array) {
        // json.dumps with its default ASCII escaping; every enum value is ASCII.
        return values
            .iter()
            .map(|v| serde_json::to_string(v).expect("enum"))
            .collect::<Vec<_>>()
            .join(" | ");
    }
    if let Some(options) = schema.get("anyOf").and_then(Value::as_array) {
        return options.iter().map(emit).collect::<Vec<_>>().join(" | ");
    }
    match schema["type"].as_str().unwrap_or_default() {
        "object" => {
            let required: Vec<&str> = schema["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            let fields: Vec<String> = schema["properties"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(key, value)| {
                    let marker = if required.contains(&key.as_str()) {
                        ""
                    } else {
                        "?"
                    };
                    format!("readonly {key}{marker}: {};", emit(value))
                })
                .collect();
            format!("{{ {} }}", fields.join(" "))
        }
        "array" => format!("ReadonlyArray<{}>", emit(&schema["items"])),
        "integer" => "number".to_owned(),
        other => other.to_owned(),
    }
}

/// `typescript()`: the generated SDK declarations for one part.
pub fn typescript(part: &str) -> String {
    typescript_for_version(part, API_VERSION).expect("primary SDK version")
}

/// The two API labels describe the same schemas and declaration order.
/// Keep the legacy heading available for consumers pinned to its exact text.
pub fn typescript_for_version(part: &str, api_version: &str) -> Result<String> {
    let product = match api_version {
        API_VERSION => "Zion",
        LEGACY_API_VERSION => "Matrix",
        _ => {
            return Err(Refusal::new(
                "invalid",
                "SDK API version must be zion-ts-v1 or matrix-ts-v1",
            ));
        }
    };
    let writes = ["SourceInput", "PutInput", "ForgetInput", "PendingReceipt"];
    let transport = ["ProgramInput", "ExecuteInput"];
    let mut declarations: Vec<String> = SCHEMAS
        .iter()
        .filter(|(name, _)| {
            part == "all"
                || (part == "read" && !writes.contains(name) && !transport.contains(name))
                || (part == "write" && writes.contains(name))
        })
        .map(|(name, schema)| format!("export type {name} = {};", emit(schema)))
        .collect();
    let api = |write: bool| -> String {
        METHODS
            .iter()
            .filter(|(m, _, _)| matches!(*m, "put" | "forget") == write)
            .map(|(m, input, output)| {
                format!("readonly {m}: (input: {input}) => Promise<{output}>;")
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    declarations.push(format!(
        "export interface MemoryReadApi {{ {} }}",
        api(false)
    ));
    declarations.push(format!(
        "export interface MemoryWriteApi extends MemoryReadApi {{ {} }}",
        api(true)
    ));
    declarations.push("export interface ShellApi { readonly run: (input: ShellInput) => Promise<ShellResult>; readonly exec: (input: ShellArgvInput) => Promise<ShellResult>; }".to_owned());
    declarations.push("export interface ReadContext { readonly memory: MemoryReadApi; readonly shell: ShellApi; }".to_owned());
    declarations.push("export interface WriteContext { readonly memory: MemoryWriteApi; readonly shell: ShellApi; }".to_owned());
    if part == "read" {
        declarations.retain(|line| {
            !line.starts_with("export interface MemoryWriteApi")
                && !line.starts_with("export interface WriteContext")
        });
    } else if part == "write" {
        declarations.retain(|line| {
            !line.starts_with("export interface MemoryReadApi")
                && !line.starts_with("export interface ReadContext")
                && !line.starts_with("export interface ShellApi")
        });
    }
    Ok(format!(
        "// Generated from {product} runtime schemas. API: {api_version}\n{}\n",
        declarations.join("\n")
    ))
}

/// `sdk_help()`: discovery is authenticated but independent of the runtime.
pub fn sdk_help(topic: &Value) -> Result<Value> {
    sdk_help_for_version(topic, API_VERSION)
}

/// Return SDK discovery for either version label without changing validation.
pub fn sdk_help_for_version(topic: &Value, api_version: &str) -> Result<Value> {
    let Some(topic) = topic
        .as_str()
        .filter(|t| matches!(*t, "read" | "write" | "all"))
    else {
        return Err(Refusal::new("invalid", "Help topics: read, write, all"));
    };
    Ok(json!({
        "api": api_version,
        // Write programs also compose reads; their declaration is self-contained.
        "types": typescript_for_version(if topic == "read" { "read" } else { "all" }, api_version)?,
        "usage": "Default code is an async ({memory,shell}) function body; return JSON. format=module requires export default async function({memory,shell}). TS strips types without type-checking; API arguments are validated. Await every call. Limits: source32KiB, result16KiB, logs4KiB, 16 memory calls, 4 shell calls, 2s execution. Shell is lazy, isolated scratch only; acceptExitCodes:[0,1] permits rg no-match. Use native execution tools for project Git/builds. Write operations stage at most8 memories and commit atomically; only the outer receipt establishes commitment. A refused call aborts even when caught. Retry identical code/identity after uncertainty, or query memory_receipt. Forget suppresses returned data.",
        "example": "const s=await memory.search({query:'release'}); return s.hits.length ? await memory.read({refs:s.hits.slice(0,2).map(h=>h.ref),snapshot:s.snapshot}) : [];",
    }))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sdk_labels_share_identical_declarations() {
        for part in ["all", "read", "write"] {
            let primary = typescript_for_version(part, "zion-ts-v1").unwrap();
            let legacy = typescript_for_version(part, "matrix-ts-v1").unwrap();
            assert_eq!(typescript(part), primary);
            let (heading, declarations) = primary.split_once('\n').unwrap();
            assert_eq!(
                heading,
                "// Generated from Zion runtime schemas. API: zion-ts-v1"
            );
            let (heading, old_declarations) = legacy.split_once('\n').unwrap();
            assert_eq!(
                heading,
                "// Generated from Matrix runtime schemas. API: matrix-ts-v1"
            );
            assert_eq!(declarations, old_declarations);
        }
        let topic = json!("read");
        let primary = sdk_help(&topic).unwrap();
        assert_eq!(primary["api"], "zion-ts-v1");
        assert_eq!(primary["types"], typescript("read"));
        let legacy = sdk_help_for_version(&topic, "matrix-ts-v1").unwrap();
        assert_eq!(legacy["api"], "matrix-ts-v1");
        assert_eq!(
            legacy["types"],
            typescript_for_version("read", "matrix-ts-v1").unwrap()
        );
        assert!(typescript_for_version("all", "unknown-ts-v1").is_err());
        assert!(sdk_help_for_version(&topic, "unknown-ts-v1").is_err());
    }
}
