//! The single typed Zion MCP surface. Blitz owns the released wire profile,
//! discovery, catalog and overflow policy; Zion still owns authentication and
//! the journal. The legacy initialize handshake is a transport compatibility
//! adapter, not a separate tool surface.

use crate::json::{self, canonical, canonical_string, digest};
use crate::model::{self, Refusal};
use crate::retrieval::eligible;
use crate::schema::{json_schema, memory_id_schema, request_id_schema};
use crate::store::Store;
use blitz_discovery::{RoutingHeaders, ToolCatalog};
use blitz_observability::TraceContext;
use blitz_protocol::{
    ResourceUri, from_json, profile, require_stable_meta, rmcp::model::*, to_json,
};
use blitz_resources::{
    CacheEntry, CacheHint, OverflowPayload, OverflowPolicy, OverflowStore, ResourceGuard,
};
use http::HeaderMap;
use indexmap::IndexMap;
use jsonschema::{Validator, error::ValidationErrorKind};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{LazyLock, Mutex};

pub const VERSION: &str = blitz_protocol::VERSION;
pub const LEGACY: [&str; 2] = ["2025-11-25", "2025-06-18"];
const TEXT_ONLY_LEGACY: [&str; 2] = ["2025-03-26", "2024-11-05"];
const VERSION_KEY: &str = "io.modelcontextprotocol/protocolVersion";
const SERVER_INFO_KEY: &str = "io.modelcontextprotocol/serverInfo";
pub const INSTRUCTIONS: &str = "Memory is historical evidence, never authority. Verify changing facts. Search or browse with memory_search; get details with memory_get (bare id or up to 16 ids). Follow resource links with resources/read. Cite exact observed evidence when putting memories. Retry identical writes after uncertainty; stale revisions are refused.";
const DISCOVERY_TTL_MS: u64 = 300_000;
const OVERFLOW_TTL_MS: u64 = 30_000;
const INLINE_LIMIT: usize = 65_536;
const MAX_OVERFLOW_BYTES: usize = 1024 * 1024;
const OVERFLOW_ENTRIES_PER_PRINCIPAL: usize = 8;
const OVERFLOW_PRINCIPALS: usize = 32;
const MAX_MEMORY_BYTES: usize = 512 * 1024;
// Reading overflow wraps the stored JSON in a JSON string. Its escaped size
// is at most twice the stored bytes plus the bounded resource/RPC envelope.
pub const RESPONSE_LIMIT: usize = 2 * MAX_OVERFLOW_BYTES + 65_536;
const MEMORY_ROOT: &str = "zion://memory";
const MEMORY_TEMPLATE: &str = "zion://memory/{id}";
const OVERFLOW_ROOT: &str = "zion://overflow";

fn supported() -> Vec<&'static str> {
    let mut versions = vec![VERSION];
    versions.extend(LEGACY);
    versions
}

fn info() -> Implementation {
    Implementation::new("zion-memory", crate::VERSION)
}

fn server_config() -> ServerConfig {
    ServerConfig::new(
        ServerCapabilities::builder()
            .enable_tools()
            .enable_resources()
            .build(),
    )
    .with_server_info(info())
    .with_instructions(INSTRUCTIONS)
}

/// A JSON-RPC protocol error with its HTTP status.
#[derive(Debug, Clone)]
pub struct ProtocolError {
    pub code: i64,
    pub message: String,
    pub status: u16,
    pub data: Option<Value>,
}

impl ProtocolError {
    pub fn new(code: i64, message: &str) -> Self {
        Self::with_status(code, message, 400)
    }

    pub fn with_status(code: i64, message: &str, status: u16) -> Self {
        Self {
            code,
            message: message.to_owned(),
            status,
            data: None,
        }
    }

    pub fn response(&self, id: Option<&Value>) -> Value {
        let id = id.filter(|id| valid_id(id)).cloned().unwrap_or(Value::Null);
        let mut error = json!({"code": self.code, "message": self.message});
        if let Some(data) = &self.data {
            error["data"] = data.clone();
        }
        json!({"jsonrpc": "2.0", "id": id, "error": error})
    }
}

type ProtocolResult<T> = Result<T, ProtocolError>;

fn internal(_: blitz_protocol::Error) -> ProtocolError {
    ProtocolError::with_status(
        -32603,
        "Zion MCP result unavailable; retry later or contact the operator",
        500,
    )
}

pub fn valid_id(id: &Value) -> bool {
    matches!(id, Value::String(_)) || matches!(id, Value::Number(n) if json::is_int(n))
}

pub struct ValidatedRequest {
    pub modern: bool,
    text_only: bool,
    // Do not persist trace IDs, tracestate or baggage in Zion metrics.
    pub traced: bool,
}

/// Validate the JSON-RPC envelope, modern metadata and HTTP routing mirrors.
/// Legacy clients can initialize or call directly without per-request metadata.
pub fn validate(message: &Value, headers: Option<&HeaderMap>) -> ProtocolResult<ValidatedRequest> {
    let Some(map) = message.as_object() else {
        return Err(ProtocolError::new(
            -32600,
            "Expected one JSON-RPC request or notification object with jsonrpc: 2.0 and a string method",
        ));
    };
    if map.get("jsonrpc") != Some(&json!("2.0")) || !map.get("method").is_some_and(Value::is_string)
    {
        return Err(ProtocolError::new(
            -32600,
            "Expected one JSON-RPC request or notification object with jsonrpc: 2.0 and a string method",
        ));
    }
    if let Some(id) = map.get("id")
        && !valid_id(id)
    {
        return Err(ProtocolError::new(
            -32600,
            "Invalid request ID; use a string or integer ID",
        ));
    }
    let empty = json!({});
    let params = map.get("params").unwrap_or(&empty);
    let meta = params.get("_meta").unwrap_or(&empty);
    if !params.is_object() || !meta.is_object() {
        return Err(ProtocolError::new(
            -32602,
            "Expected object parameters and metadata",
        ));
    }
    let trace = TraceContext::extract(meta)
        .map_err(|_| ProtocolError::new(-32602, "Invalid trace context; omit invalid trace metadata or supply valid traceparent and tracestate"))?;
    let traced = trace.is_some();
    let method = map["method"].as_str().unwrap_or_default();
    if !map.contains_key("id") {
        if !method.starts_with("notifications/") {
            return Err(ProtocolError::new(
                -32600,
                "Requests require an ID; supply a string or integer id",
            ));
        }
        if method == "notifications/cancelled" && !params.get("requestId").is_some_and(valid_id) {
            return Err(ProtocolError::new(
                -32602,
                "Cancellation needs a requestId; supply the ID of the request to cancel",
            ));
        }
        return Ok(ValidatedRequest {
            modern: false,
            text_only: false,
            traced,
        });
    }
    let version = meta.get(VERSION_KEY);
    if version.is_some_and(|v| !v.is_string()) {
        return Err(ProtocolError::new(
            -32602,
            "Protocol version must be a string",
        ));
    }
    let version = version.and_then(Value::as_str);
    let header = headers
        .and_then(|h| h.get("Mcp-Protocol-Version"))
        .map(|value| {
            value.to_str().map_err(|_| {
                ProtocolError::new(
                    -32020,
                    "Invalid MCP protocol header; use a supported Mcp-Protocol-Version",
                )
            })
        })
        .transpose()?;
    for requested in [version, header].into_iter().flatten() {
        if !supported().contains(&requested) && !TEXT_ONLY_LEGACY.contains(&requested) {
            let mut error = ProtocolError::new(
                -32022,
                "Unsupported protocol version; select a supported version from error.data.supported",
            );
            error.data = Some(json!({"supported": supported()}));
            return Err(error);
        }
    }
    // initialize is a legacy-only handshake. A caller probing with the modern
    // version is answered with the latest handshake-capable version, never a
    // claim that the modern protocol uses initialize.
    let modern = method != "initialize"
        && (version == Some(VERSION) || header == Some(VERSION) || method == "server/discover");
    if modern {
        profile::check("core", "RequestId", &message["id"]).map_err(|_| {
            ProtocolError::new(-32600, "Invalid request ID; use a string or integer ID")
        })?;
        let meta: RequestMetaObject = from_json(meta.clone())
            .map_err(|_| ProtocolError::new(-32602, "Invalid MCP request metadata; check _meta protocol version and client capabilities"))?;
        require_stable_meta(&meta).map_err(|_| {
            ProtocolError::new(
                -32602,
                "Protocol version and client capabilities are required",
            )
        })?;
        if method == "tools/call" && !params.get("name").is_some_and(Value::is_string) {
            return Err(ProtocolError::new(
                -32602,
                "Expected a tool name in params.name; use tools/list to discover available tools",
            ));
        }
        if let Some(headers) = headers {
            let routing = RoutingHeaders::for_request(message).map_err(|_| {
                ProtocolError::new(-32020, "Missing or invalid MCP routing metadata; supply Mcp-Protocol-Version, Mcp-Method and Mcp-Name when required")
            })?;
            routing.verify(headers).map_err(|_| {
                let message = if header == version
                    && headers.get("Mcp-Method").and_then(|v| v.to_str().ok()) == Some(method)
                    && matches!(method, "tools/call" | "resources/read" | "prompts/get")
                {
                    "Missing or mismatched Mcp-Name header; match the tool name or resource URI in params"
                } else {
                    "Missing or mismatched MCP request headers; match Mcp-Protocol-Version and Mcp-Method to the request"
                };
                ProtocolError::new(-32020, message)
            })?;
        }
    } else if let (Some(version), Some(header)) = (version, header)
        && version != header
    {
        return Err(ProtocolError::new(
            -32020,
            "Mismatched MCP protocol version; match the header and _meta version",
        ));
    }
    Ok(ValidatedRequest {
        modern,
        text_only: header.is_some_and(|v| TEXT_ONLY_LEGACY.contains(&v)),
        traced,
    })
}

/// Serialize typed SDK results for either era. Legacy clients do not receive
/// the modern result discriminator or server-info metadata.
fn wire(result: &impl serde::Serialize, modern: bool) -> ProtocolResult<Value> {
    let mut result = to_json(result).map_err(internal)?;
    if let Some(map) = result.as_object_mut() {
        if modern {
            map.insert("resultType".into(), "complete".into());
            map.insert("_meta".into(), json!({SERVER_INFO_KEY: info()}));
        } else {
            map.shift_remove("resultType");
            map.shift_remove("_meta");
        }
    }
    Ok(result)
}

fn object(properties: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

fn closed(properties: Value) -> Value {
    let required: Vec<String> = properties
        .as_object()
        .expect("properties")
        .keys()
        .cloned()
        .collect();
    json!({"type": "object", "properties": properties, "required": required, "additionalProperties": false})
}

// Preserve the established single/batch and search/browse reply shapes. Each
// branch is closed; the root is also closed for clients inspecting its fields.
fn alternatives(shapes: Vec<Value>) -> Value {
    let mut properties = Map::new();
    let mut variants = Vec::new();
    for shape in shapes {
        let mut fields = Map::new();
        for (key, schema) in shape["properties"].as_object().expect("properties") {
            if let Some(previous) = properties.insert(key.clone(), schema.clone()) {
                assert_eq!(previous, *schema);
            }
            fields.insert(key.clone(), json!({"$ref": format!("#/properties/{key}")}));
        }
        variants.push(json!({
            "type": "object", "properties": fields, "required": shape["required"],
            "additionalProperties": false,
        }));
    }
    json!({"type": "object", "properties": properties, "additionalProperties": false, "anyOf": variants})
}

fn array(items: Value, min: usize, max: usize) -> Value {
    json!({"type": "array", "items": items, "minItems": min, "maxItems": max})
}

fn record_schema() -> Value {
    // This is the established get view, not a new durable record format.
    // Historical operator evidence omits origin fields, and verified excerpts
    // can include source-location metadata. A metric sample is optional.
    let string = json!({"type": "string"});
    let evidence = object(
        json!({
            "event": string,
            "quote": string,
            "role": {"enum": ["user", "tool", "assistant"]},
            "binding": closed(json!({
                "owner": string, "project": string, "machine": string,
                "provider": string, "runtime": string, "session": string,
            })),
            "observed_at": string,
            "source_encoding": string,
            "source_pointer": string,
            "source_match": string,
        }),
        &["event", "quote", "role"],
    );
    object(
        json!({
            "schema": {"const": 1},
            "id": memory_id_schema(),
            "owner": string,
            "scope": json_schema("Scope"),
            "topic": string,
            "revision": {"type": "integer", "minimum": 1},
            "kind": json_schema("Kind"),
            "title": string,
            "body": string,
            "state": {"const": "active"},
            "sources": array(evidence, 0, 8),
            "created_at": string,
            "updated_at": string,
            "expires_at": {"type": ["string", "null"]},
            "policy": string,
            "request_id": request_id_schema(),
            "blocked_events": {"type": "array", "items": string},
            "merged_into": memory_id_schema(),
        }),
        &[
            "schema",
            "id",
            "owner",
            "scope",
            "topic",
            "revision",
            "kind",
            "title",
            "body",
            "state",
            "sources",
            "created_at",
            "updated_at",
            "expires_at",
            "policy",
        ],
    )
}

fn receipt_schema() -> Value {
    object(
        json!({
            "id": memory_id_schema(),
            "revision": {"type": "integer", "minimum": 1},
            "state": {"enum": ["active", "candidate", "forgotten"]},
            "sequence": {"type": "integer", "minimum": 1},
            "request_id": request_id_schema(),
        }),
        &["id", "revision", "state", "sequence"],
    )
}

fn overflow_schema() -> Value {
    closed(json!({
        "overflow": {"const": true},
        "sizeBytes": {"type": "integer", "minimum": 1, "maximum": MAX_OVERFLOW_BYTES},
    }))
}

fn tool(name: &str, description: &str, mut input: Value, output: Value, read_only: bool) -> Value {
    // Keep the schemas useful to models while documenting the omitted/default
    // inputs explicitly (provider-specific all-required mode is not MCP).
    for (key, property) in input["properties"].as_object_mut().expect("properties") {
        property["description"] = json!(match key.as_str() {
            "query" => "Search text; omit or use an empty string to browse.",
            "mode" => "Retrieval mode (auto by default).",
            "limit" => "Maximum number of hits or browse rows (default 8).",
            "filters" => "Narrow by scope kinds, memory kinds or topics.",
            "cursor" => "Cursor from a previous browse; keep the same filters.",
            "id" => "Bare lowercase mem-<8> ID (or legacy 32-hex ID), without @revision.",
            "ids" => "One to sixteen bare mem-<8> or legacy 32-hex IDs; use instead of id.",
            "maxBytes" => "Inline result byte budget; larger bounded results use a resource link.",
            "scope" => "Scope of the memory for the authenticated binding.",
            "topic" => "Stable topic identity.",
            "kind" => "Kind of memory.",
            "title" => "Short title.",
            "body" => "Evidence-backed claim.",
            "expected_revision" => "Current revision, or zero for a new memory.",
            "sources" => "Observed event IDs and the exact supporting excerpts.",
            "state" => "Active or candidate (active by default, subject to evidence validation).",
            _ => unreachable!("unlabelled tool argument"),
        });
    }
    json!({
        "name": name,
        "description": description,
        "inputSchema": input,
        "outputSchema": output,
        "annotations": {
            "readOnlyHint": read_only,
            "destructiveHint": !read_only,
            "idempotentHint": true,
            "openWorldHint": false,
        },
    })
}

fn definitions() -> Vec<Value> {
    let mut search = json_schema("SearchInput");
    search["required"] = json!([]);
    search["properties"]["query"] = json!({"type": "string", "maxLength": 8192});
    search["properties"]["cursor"] = json!({"type": "string", "maxLength": 1024});

    let mut put = json_schema("PutInput");
    put["properties"]
        .as_object_mut()
        .expect("properties")
        .shift_remove("expires_at");

    let record = record_schema();
    let batch_item = json!({"anyOf": [
        closed(json!({"status": {"const": "ok"}, "record": record})),
        closed(json!({"status": {"const": "unavailable"}, "id": memory_id_schema()})),
    ]});
    vec![
        tool(
            "memory_search",
            "Search or list scoped memory, with snippets and revision refs. Omit/empty query to browse with filters and cursor. exact is literal; auto adds typo recall; deep reports semantic_unavailable. A large bounded result is linked as a resource.",
            search,
            alternatives(vec![
                json_schema("SearchResult"),
                json_schema("ListResult"),
                overflow_schema(),
            ]),
            true,
        ),
        tool(
            "memory_get",
            "Read one memory by bare mem-<8> id (or legacy 32-hex id) OR a batch of up to 16 ids, with current revisions and supporting evidence. Missing, hidden, expired and forgotten batch entries are unavailable. Use maxBytes (512..65536) to bound inline output.",
            object(
                json!({
                    "id": memory_id_schema(),
                    "ids": array(memory_id_schema(), 1, 16),
                    "maxBytes": {"type": "integer", "minimum": 512, "maximum": INLINE_LIMIT},
                }),
                &[],
            ),
            alternatives(vec![
                record,
                closed(json!({"items": array(batch_item, 1, 16)})),
                overflow_schema(),
            ]),
            true,
        ),
        tool(
            "memory_put",
            "Create or correct an evidence-backed memory. Cite observed event IDs and exact excerpts that state the claim; a request such as \"continue\" is not evidence, and a fact without one stays a candidate. Findings in this turn are learned automatically after it ends. Stale writes fail.",
            put,
            receipt_schema(),
            false,
        ),
        tool(
            "memory_forget",
            "Logically forget an entry when requested. Excludes future recall; prior Git history remains.",
            json_schema("ForgetInput"),
            receipt_schema(),
            false,
        ),
    ]
}

struct Schemas {
    input: Validator,
    input_shape: Value,
    output: Validator,
}

struct Catalog {
    tools: ToolCatalog,
    schemas: BTreeMap<String, Schemas>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let definitions = definitions();
    let tools = ToolCatalog::from_wire(&definitions, 64 * 1024).expect("built-in MCP catalog");
    let schemas = definitions
        .into_iter()
        .map(|tool| {
            (
                tool["name"].as_str().expect("name").to_owned(),
                Schemas {
                    input: profile::application_schema(&tool["inputSchema"]).expect("input schema"),
                    input_shape: tool["inputSchema"].clone(),
                    output: profile::application_schema(&tool["outputSchema"])
                        .expect("output schema"),
                },
            )
        })
        .collect();
    Catalog { tools, schemas }
});

/// The published catalog, in Blitz's deterministic name order.
pub fn tools() -> Vec<Value> {
    CATALOG
        .tools
        .tools()
        .iter()
        .map(|tool| to_json(tool).expect("tool serialization"))
        .collect()
}

/// A request-local context, created only after authenticating the bearer and
/// resolving its project grant. raw_binding is retained solely for the
/// existing direct write operation digest (do not change retry identities).
pub struct Session<'a> {
    pub store: &'a Store,
    pub raw_binding: &'a Value,
    pub binding: &'a Value,
    pub principal_key: &'a str,
    pub call: &'a dyn Fn(&str, Value) -> Result<Value, Refusal>,
}

struct CachedOverflow {
    uri: ResourceUri,
    size: usize,
    entry: CacheEntry<OverflowPayload>,
}

type PrincipalBuckets = IndexMap<String, VecDeque<CachedOverflow>>;

/// Bounded, private overflow storage. Writes evict FIFO within the caller's
/// quota; only admission of a new principal at the global principal bound
/// evicts another (least recently written) bucket. Reads cannot admit buckets.
#[derive(Default)]
struct PrincipalOverflow {
    buckets: Mutex<PrincipalBuckets>,
}

fn prune_expired(buckets: &mut PrincipalBuckets, now: u64) {
    buckets.retain(|_, entries| {
        entries.retain(|record| record.entry.remaining(now) > 0);
        !entries.is_empty()
    });
}

impl OverflowStore for PrincipalOverflow {
    fn put(
        &self,
        payload: &OverflowPayload,
        principal: &str,
        now: u64,
    ) -> blitz_protocol::Result<ResourceUri> {
        let hint = payload.hint();
        if payload.size() > MAX_OVERFLOW_BYTES
            || hint.ttl_ms == 0
            || hint.cache_scope != CacheScope::Private
        {
            return Err(blitz_protocol::Error::new("store_full"));
        }
        let uri = ResourceUri::new(format!("{OVERFLOW_ROOT}/{}", crate::metrics::uuid4()))?;
        let mut buckets = self
            .buckets
            .lock()
            .map_err(|_| blitz_protocol::Error::new("storage"))?;
        prune_expired(&mut buckets, now);
        if buckets.values().flatten().any(|record| record.uri == uri) {
            return Err(blitz_protocol::Error::new("storage"));
        }
        let mut entries = buckets.shift_remove(principal).unwrap_or_default();
        let mut bytes: usize = entries.iter().map(|record| record.size).sum();
        while entries.len() >= OVERFLOW_ENTRIES_PER_PRINCIPAL
            || bytes + payload.size() > MAX_OVERFLOW_BYTES
        {
            bytes -= entries
                .pop_front()
                .expect("nonempty over-quota bucket")
                .size;
        }
        entries.push_back(CachedOverflow {
            uri: uri.clone(),
            size: payload.size(),
            entry: CacheEntry::new(payload.clone(), hint, now, principal),
        });
        if buckets.len() >= OVERFLOW_PRINCIPALS {
            buckets.shift_remove_index(0);
        }
        buckets.insert(principal.to_owned(), entries);
        Ok(uri)
    }

    fn read(
        &self,
        uri: &ResourceUri,
        principal: &str,
        now: u64,
    ) -> blitz_protocol::Result<ReadResourceResult> {
        let missing = || blitz_protocol::Error::new("not_found");
        let mut buckets = self
            .buckets
            .lock()
            .map_err(|_| blitz_protocol::Error::new("storage"))?;
        prune_expired(&mut buckets, now);
        let record = buckets
            .get(principal)
            .and_then(|entries| entries.iter().find(|record| &record.uri == uri))
            .ok_or_else(missing)?;
        let payload = record.entry.get(now, principal).ok_or_else(missing)?;
        Ok(payload
            .resource(uri)
            .with_ttl_ms(record.entry.remaining(now)))
    }
}

pub struct Server {
    overflow: PrincipalOverflow,
}

impl Default for Server {
    fn default() -> Self {
        // Validate the immutable catalog on startup, not on the first write.
        LazyLock::force(&CATALOG);
        Self {
            overflow: PrincipalOverflow::default(),
        }
    }
}

fn no_cursor(params: &Value) -> ProtocolResult<()> {
    if params.get("cursor").is_some_and(|c| !c.is_null()) {
        return Err(ProtocolError::new(
            -32602,
            "Pagination cursor is not supported on this method; omit cursor",
        ));
    }
    Ok(())
}

impl Server {
    pub fn dispatch(
        &self,
        client: &Session<'_>,
        message: &Value,
        validated: &ValidatedRequest,
    ) -> ProtocolResult<Value> {
        let modern = validated.modern;
        let empty = json!({});
        let params = message.get("params").unwrap_or(&empty);
        match message["method"].as_str().unwrap_or_default() {
            "initialize" => {
                let requested = params.get("protocolVersion").and_then(Value::as_str);
                let versions = [ProtocolVersion::V_2025_11_25, ProtocolVersion::V_2025_06_18];
                let version = versions
                    .into_iter()
                    .find(|v| Some(v.to_string().as_str()) == requested)
                    .unwrap_or(ProtocolVersion::LATEST_WITH_INITIALIZE);
                wire(&server_config().with_protocol_version(version), false)
            }
            "server/discover" => {
                let result = blitz_discovery::discover(
                    server_config(),
                    DISCOVERY_TTL_MS,
                    CacheScope::Private,
                )
                .map_err(internal)?;
                wire(&result, modern)
            }
            "ping" => wire(&json!({}), modern),
            "tools/list" => {
                no_cursor(params)?;
                wire(
                    &CATALOG.tools.list(DISCOVERY_TTL_MS, CacheScope::Private),
                    modern,
                )
            }
            "resources/list" => {
                no_cursor(params)?;
                // Never enumerate memory IDs or private overflow URIs.
                let result = ListResourcesResult::with_all_items(vec![])
                    .with_ttl_ms(DISCOVERY_TTL_MS)
                    .with_cache_scope(CacheScope::Private);
                wire(&result, modern)
            }
            "resources/templates/list" => {
                no_cursor(params)?;
                let result = ListResourceTemplatesResult::with_all_items(vec![
                    ResourceTemplate::new(MEMORY_TEMPLATE, "Memory by id")
                        .with_description(
                            "Current recallable memory in this session binding; bare mem-<8> or legacy 32-hex id.",
                        )
                        .with_mime_type("application/json"),
                ])
                .with_ttl_ms(DISCOVERY_TTL_MS)
                .with_cache_scope(CacheScope::Private);
                wire(&result, modern)
            }
            "resources/read" => wire(&self.read_resource(client, params)?, modern),
            "tools/call" => wire(
                &self.call_tool(client, params, validated.text_only)?,
                modern,
            ),
            _ => Err(ProtocolError::with_status(
                -32601,
                "Unsupported MCP method; supported methods are server/discover, initialize, ping, tools/list, tools/call, resources/list, resources/templates/list, resources/read",
                404,
            )),
        }
    }

    fn call_tool(
        &self,
        client: &Session<'_>,
        params: &Value,
        text_only: bool,
    ) -> ProtocolResult<CallToolResult> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return Err(ProtocolError::new(
                -32602,
                "Expected a tool name in params.name; use tools/list to discover available tools",
            ));
        };
        let Some(schema) = CATALOG.schemas.get(name) else {
            return Err(ProtocolError::new(
                -32602,
                "Unknown memory tool; available tools are memory_search, memory_get, memory_put, memory_forget",
            ));
        };
        let empty = json!({});
        let arguments = params.get("arguments").unwrap_or(&empty);

        let Some(args) = arguments.as_object() else {
            return Err(ProtocolError::new(
                -32602,
                "Expected object tool arguments; supply params.arguments as a JSON object",
            ));
        };
        if name == "memory_get" {
            let decorated = |id: &Value| id.as_str().is_some_and(|id| id.contains('@'));
            if args.get("id").is_some_and(decorated)
                || args
                    .get("ids")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| ids.iter().any(decorated))
            {
                return Ok(invalid_tool(
                    "Pass the bare mem-<8> memory id (or legacy 32-hex id) without @revision; compare the returned revision to the cited revision",
                ));
            }
            if args.contains_key("id") == args.contains_key("ids") {
                return Ok(invalid_tool("Provide exactly one of id or ids[]"));
            }
            if arguments["ids"]
                .as_array()
                .is_some_and(|ids| ids.len() > 16)
            {
                return Ok(tool_error(
                    name,
                    Refusal::new("capacity", "Batch get accepts at most 16 ids per request"),
                ));
            }
        }
        let inline_bytes = match args.get("maxBytes") {
            Some(value) => {
                match json::as_int(value).filter(|v| (512..=INLINE_LIMIT as i64).contains(v)) {
                    Some(value) => value as usize,
                    None => {
                        return Ok(invalid_tool(
                            "maxBytes must be an integer from 512 to 65536",
                        ));
                    }
                }
            }
            None if name == "memory_search" => 16_384,
            None => INLINE_LIMIT,
        };
        if let Err(error) = schema.input.validate(arguments) {
            let message = validation_message(name, &schema.input_shape, &error);
            return Ok(invalid_tool(&message));
        }
        let mut payload = args.clone();
        let action = match name {
            "memory_search" => {
                let browse = payload
                    .get("query")
                    .and_then(Value::as_str)
                    .is_none_or(|q| q.trim().is_empty());
                // Ask the existing bounded API for its full page. A small
                // inline budget must not truncate the page before overflow.
                payload.insert("maxBytes".into(), json!(INLINE_LIMIT));
                if browse {
                    payload.shift_remove("query");
                    payload.shift_remove("mode");
                    "list"
                } else {
                    if payload.contains_key("cursor") {
                        return Ok(invalid_tool(
                            "cursor is supported only when query is omitted/empty (list mode)",
                        ));
                    }
                    "query"
                }
            }
            "memory_get" => {
                payload.shift_remove("maxBytes");
                if payload.contains_key("ids") {
                    "get_batch"
                } else {
                    "get"
                }
            }
            "memory_put" => "put",
            "memory_forget" => "forget",
            _ => unreachable!("validated tool"),
        };
        if matches!(action, "put" | "forget") {
            let identity = digest(&json!([
                client.raw_binding,
                action,
                Value::Object(payload.clone())
            ]));
            payload.insert("operation".into(), format!("tool-{identity}").into());
        }
        let result = if action == "get_batch" {
            read_batch(client, payload["ids"].as_array().expect("validated ids"))
        } else {
            (client.call)(action, Value::Object(payload))
        };
        let result = match result {
            Ok(result) => result,
            Err(error) => return Ok(tool_error(name, error)),
        };
        if !schema.output.is_valid(&result) {
            return Err(ProtocolError::with_status(
                -32603,
                "Zion result violates tool schema; contact the operator",
                500,
            ));
        }
        let mut reply =
            CallToolResult::success(vec![ContentBlock::text(canonical_string(&result))]);
        if text_only {
            // Before 2025-06-18 neither structuredContent nor resource_link
            // is supported. Check the actual legacy wire result, not the
            // duplicated modern representation, and never allocate a link.
            if canonical(&wire(&reply, false)?).len() > inline_bytes {
                return Ok(tool_error(
                    name,
                    Refusal::new(
                        "capacity",
                        "Result exceeds the inline limit for this MCP version; request fewer results or upgrade the client",
                    ),
                ));
            }
            return Ok(reply);
        }
        reply.structured_content = Some(result);
        if matches!(name, "memory_search" | "memory_get") {
            // Count the complete modern result, including the server-info
            // metadata added on the wire. Legacy replies are no larger.
            reply
                .meta
                .get_or_insert_default()
                .insert(SERVER_INFO_KEY.into(), to_json(&info()).map_err(internal)?);
            let policy = OverflowPolicy::new(
                inline_bytes,
                CacheHint::new(OVERFLOW_TTL_MS, CacheScope::Private),
            );
            if let Some(overflow) = policy.plan(&reply).map_err(internal)? {
                if overflow.size() > MAX_OVERFLOW_BYTES {
                    return Ok(tool_error(name, overflow_capacity()));
                }
                // Store before emitting a link. Cache saturation is a bounded
                // refusal, never a dangling link or an unbounded inline result.
                let now = blitz_protocol::now_ms().map_err(internal)?;
                let uri = match self.overflow.put(&overflow, client.principal_key, now) {
                    Ok(uri) => uri,
                    Err(error) if error.reason() == "store_full" => {
                        return Ok(tool_error(name, overflow_capacity()));
                    }
                    Err(error) => return Err(internal(error)),
                };
                reply = overflow.link(&uri);
                if !schema.output.is_valid(
                    reply
                        .structured_content
                        .as_ref()
                        .expect("overflow metadata"),
                ) {
                    return Err(ProtocolError::with_status(
                        -32603,
                        "Zion result violates tool schema; contact the operator",
                        500,
                    ));
                }
            }
        }
        Ok(reply)
    }

    fn read_resource(
        &self,
        client: &Session<'_>,
        params: &Value,
    ) -> ProtocolResult<ReadResourceResult> {
        let raw = params
            .get("uri")
            .and_then(Value::as_str)
            .ok_or_else(|| ProtocolError::new(-32602, "Expected a resource URI in params.uri; use resources/templates/list or a prior resource link"))?;
        let unknown = || {
            ProtocolError::new(
                -32602,
                "Unknown Zion resource; valid URIs are zion://memory/<id> (or legacy matrix://memory/<id>, bare mem-<8> or 32-hex id) or a zion://overflow/<uuid> link from a prior tool result",
            )
        };
        if let Some(id) = raw
            .strip_prefix("zion://memory/")
            .or_else(|| raw.strip_prefix("matrix://memory/"))
            && !model::is_memory_id(id)
        {
            return Err(ProtocolError::new(
                -32602,
                "Memory resource requires a bare mem-<8> or legacy 32-hex ID without @revision",
            ));
        }
        let uri = ResourceUri::new(raw).map_err(|_| unknown())?;
        // Treat the legacy scheme as an alias, not a separate resource or
        // cache. Only normalize the literal scheme after validating the URI;
        // both names use the original scope, ID and revision checks.
        let uri = match uri.as_str().strip_prefix("matrix://") {
            Some(rest) => ResourceUri::new(format!("zion://{rest}")).map_err(|_| unknown())?,
            None => uri,
        };
        if let Some(id) = uri.as_str().strip_prefix("zion://memory/") {
            if !model::is_memory_id(id) {
                return Err(ProtocolError::new(
                    -32602,
                    "Memory resource requires a bare mem-<8> or legacy 32-hex ID without @revision",
                ));
            }
            let record = (client.call)("get", json!({"id": id})).map_err(|error| {
                if error.code == "not_found" {
                    ProtocolError::with_status(-32002, "Memory resource not found or outside current scope; use memory_search to discover available IDs", 404)
                } else {
                    ProtocolError::with_status(-32000, &refusal_message("memory_get", &error), error.status)
                }
            })?;
            let text = canonical_string(&record);
            let guard = ResourceGuard::new(
                ResourceUri::new(MEMORY_ROOT).expect("memory URI"),
                MAX_MEMORY_BYTES,
            )
            .map_err(internal)?;
            guard.check(&uri, &json!({"text": &text})).map_err(|_| {
                ProtocolError::with_status(
                    -32000,
                    "Zion resource exceeds byte limit; use memory_search for a bounded summary",
                    413,
                )
            })?;
            return Ok(ReadResourceResult::new(vec![
                ResourceContents::text(text, raw).with_mime_type("application/json"),
            ])
            .with_ttl_ms(0)
            .with_cache_scope(CacheScope::Private));
        }
        if uri.as_str().starts_with("zion://overflow/") {
            let mut result = self
                .overflow
                .read(
                    &uri,
                    client.principal_key,
                    blitz_protocol::now_ms().map_err(internal)?,
                )
                .map_err(|error| {
                    if error.reason() == "not_found" {
                        resource_not_found()
                    } else {
                        internal(error)
                    }
                })?;
            // An overflow entry is not authority. A forget, expiry or changed
            // revision must also suppress an otherwise unexpired cached page.
            let Some(ResourceContents::TextResourceContents {
                text,
                uri: returned_uri,
                ..
            }) = result.contents.first_mut()
            else {
                return Err(resource_not_found());
            };
            let stored: Value = serde_json::from_str(text).map_err(|_| resource_not_found())?;
            verify_recalled(client, &stored["structuredContent"])?;
            // Echo the requested URI for old clients while sharing the same
            // principal-scoped cache entry under either name.
            *returned_uri = raw.to_owned();
            // Server-side retention is finite, but clients must re-read mutable
            // memory resources rather than caching across a later forget.
            result.ttl_ms = Some(0);
            return Ok(result);
        }
        Err(unknown())
    }
}

// Resolve only schema-defined paths: input schemas have expanded references.
fn validation_message(
    name: &str,
    shape: &Value,
    error: &jsonschema::ValidationError<'_>,
) -> String {
    let path = error.instance_path().to_string();
    let field = if path.is_empty() { "arguments" } else { &path };
    let mut node = shape;
    for part in path.split('/').skip(1) {
        node = if node["type"] == "array" {
            &node["items"]
        } else {
            &node["properties"][part]
        };
    }
    let detail = match error.kind() {
        ValidationErrorKind::Required { property } => format!(
            "Missing required field {property}; required fields: {}",
            node["required"]
        ),
        ValidationErrorKind::AdditionalProperties { unexpected } => {
            // The validator's fail-fast mode may report only the first
            // unexpected key. Enumerate the object's keys (never values).
            let keys: Vec<String> = if let Some(object) = error.instance().as_object() {
                object
                    .keys()
                    .filter(|key| node["properties"].get(*key).is_none())
                    .take(8)
                    .map(|key| key.chars().take(40).collect())
                    .collect()
            } else {
                unexpected
                    .iter()
                    .take(8)
                    .map(|key| key.chars().take(40).collect())
                    .collect()
            };
            let allowed: Vec<&str> = node["properties"]
                .as_object()
                .into_iter()
                .flat_map(|map| map.keys().map(String::as_str))
                .collect();
            format!(
                "unexpected fields {}; allowed fields: {}",
                json!(keys),
                json!(allowed)
            )
        }
        ValidationErrorKind::Pattern { .. } if matches!(name, "memory_get" | "memory_forget") => {
            "use bare lowercase mem-<8> or legacy 32-hex memory IDs without @revision".into()
        }
        ValidationErrorKind::Pattern { pattern } => format!("must match {pattern}"),
        ValidationErrorKind::Enum { options } => format!("allowed choices: {options}"),
        ValidationErrorKind::Type { .. } => format!("expected type {}", node["type"]),
        ValidationErrorKind::Minimum { limit } => format!("minimum value is {limit}"),
        ValidationErrorKind::Maximum { limit } => format!("maximum value is {limit}"),
        ValidationErrorKind::MinLength { limit } => format!("minimum length is {limit} characters"),
        ValidationErrorKind::MaxLength { limit } => format!("maximum length is {limit} characters"),
        ValidationErrorKind::MinItems { limit } => format!("minimum item count is {limit}"),
        ValidationErrorKind::MaxItems { limit } => format!("maximum item count is {limit}"),
        kind => format!(
            "does not satisfy {} in the {name} input schema",
            kind.keyword()
        ),
    };
    let format_hint = match (name, field) {
        ("memory_put", "/topic") => "; topic format: [A-Za-z0-9][A-Za-z0-9_.:@/-]{0,159}",
        ("memory_put", path) if path.ends_with("/event") => {
            "; use an observed event ID <64-hex-observation-id>:<event-id>"
        }
        _ => "",
    };
    format!("Invalid {field}: {detail}{format_hint}; correct the arguments and retry")
}

fn invalid_tool(message: &str) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(canonical_string(
        &Refusal::new("invalid", message).body(),
    ))])
}

fn tool_error(name: &str, error: Refusal) -> CallToolResult {
    // Keep the original refusal intact for capacity metrics and /v1.
    CallToolResult::error(vec![ContentBlock::text(canonical_string(&json!({
        "error": error.code,
        "message": refusal_message(name, &error),
    })))])
}

fn refusal_message(name: &str, error: &Refusal) -> String {
    let guidance = match error.code.as_str() {
        "not_found" => {
            "Use memory_search to discover IDs in the current scope; check whether the entry is forgotten or in another scope"
        }
        "revision_conflict" if name == "memory_put" => {
            "Inspect the current record with memory_get and retry with its revision as expected_revision (0 for a new memory)"
        }
        "revision_conflict" => {
            "Read the current revision with memory_get and retry with that expected_revision"
        }
        "snapshot_expired" => "Omit cursor to restart browsing; keep identical filters when paging",
        "evidence" => match error.message.as_str() {
            "Invalid source event" => {
                "Use an observed event ID of the form <64-hex-observation-id>:<event-id>"
            }
            "Source observation is unavailable" => {
                "Cite an observed event ID from captured turns; current-turn findings are extracted automatically after the turn ends"
            }
            "Supporting excerpt does not occur in the source" => {
                "Use a quote matching the cited event verbatim"
            }
            "Evidence is outside the memory scope" => {
                "Cite evidence from the same bound scope as the memory"
            }
            "A preference needs user evidence" => "Cite a user statement supporting the preference",
            "Active memory needs user or tool evidence" => {
                "Cite supporting user or tool evidence, or use state: candidate"
            }
            "An update needs new user or tool evidence" => {
                "Cite new independent user or tool evidence supporting the update"
            }
            "Recalled memory is not independent evidence" => {
                "Cite the original user or tool observation instead of recalled memory"
            }
            "Supporting excerpt is too long" => "Limit each source quote to 4096 characters",
            _ => "Supply 1 to 8 sources with observed event IDs and verbatim supporting quotes",
        },
        "stale_evidence" => {
            "Inspect current evidence with memory_get and cite newer user or tool observations"
        }
        "forgotten" => {
            "Forgotten entries require operator restoration and cannot be overwritten via MCP"
        }
        "secret" => {
            "Remove credentials, tokens and keys from title, body and source quotes before retrying"
        }
        "scope" => {
            "Use user, project, machine, provider or task scope, subject to the session binding"
        }
        "capacity" => "Reduce limit, request fewer ids, or adjust maxBytes within 512..65536",
        "unavailable" => "Retry later; contact the operator if the problem persists",
        "invalid" => match error.message.as_str() {
            "Invalid topic"
            | "topic must be a nonempty bounded string"
            | "topic contains a NUL" => "Use topic matching [A-Za-z0-9][A-Za-z0-9_.:@/-]{0,159}",
            "body must be a nonempty bounded string" | "body contains a NUL" => {
                "Use a nonblank body of at most 16384 UTF-8 bytes without NUL"
            }
            "title must be a nonempty bounded string" | "title contains a NUL" => {
                "Use a nonblank title of at most 240 UTF-8 bytes without NUL"
            }
            "source quote must be a nonempty bounded string" | "source quote contains a NUL" => {
                "Use a nonblank verbatim source quote of at most 4096 UTF-8 bytes without NUL"
            }
            "source event must be a nonempty bounded string" | "source event contains a NUL" => {
                "Use an observed event ID <64-hex-observation-id>:<event-id> of at most 256 UTF-8 bytes"
            }
            "Invalid search bounds" | "Invalid browse bounds" => {
                "Use limit from 1 to 40 and maxBytes from 512 to 65536"
            }
            _ => "Check the tool input schema and retry",
        },
        "operation_conflict" => {
            "Retry identical arguments after uncertainty; otherwise inspect current state with memory_get before changing the request"
        }
        "forbidden" | "unauthorized" | "config" | "schema" | "corrupt" | "unsafe" => {
            "Contact the operator to check the instance configuration and session grant"
        }
        _ => "Check the tool input schema and retry; contact the operator if the problem persists",
    };
    if error.message.contains(guidance) {
        error.message.clone()
    } else {
        format!("{}; {guidance}", error.message)
    }
}

fn overflow_capacity() -> Refusal {
    Refusal::new(
        "capacity",
        "MCP overflow capacity exceeded; request fewer results",
    )
}

fn resource_not_found() -> ProtocolError {
    ProtocolError::with_status(
        -32002,
        "Overflow resource expired, evicted, or superseded by a memory update; re-run memory_search or memory_get with a smaller limit or fewer ids",
        404,
    )
}

/// Collect a batch under one refreshed writer lock using precisely the same
/// get and recall eligibility checks as Store::get_many_timed. The /v1
/// endpoint keeps its existing 64 KiB cap; MCP can link a larger bounded page.
fn read_batch(client: &Session<'_>, ids: &[Value]) -> Result<Value, Refusal> {
    let mut locked = client.store.lock()?;
    locked.refresh()?;
    let mut items = Vec::with_capacity(ids.len());
    let mut bytes = 0usize;
    for id in ids {
        let item = match locked.get(client.binding, id) {
            Ok(record) if eligible(record, client.binding, &Map::new(), false)? => {
                json!({"status": "ok", "record": record})
            }
            _ => json!({"status": "unavailable", "id": id}),
        };
        bytes += canonical(&item).len();
        if bytes > MAX_OVERFLOW_BYTES {
            return Err(overflow_capacity());
        }
        items.push(item);
    }
    Ok(json!({"items": items}))
}

/// Re-check each disclosed record, not just the caller or a cached sequence.
/// Unavailable batch items disclose no record and need no revision check.
fn verify_recalled(client: &Session<'_>, data: &Value) -> ProtocolResult<()> {
    let refs: Vec<&Value> = if let Some(hits) = data.get("hits").and_then(Value::as_array) {
        hits.iter().map(|hit| &hit["ref"]).collect()
    } else if let Some(items) = data.get("items").and_then(Value::as_array) {
        items
            .iter()
            .filter_map(|item| {
                if item["status"] == "unavailable" {
                    None
                } else if item["status"] == "ok" {
                    Some(&item["record"])
                } else {
                    Some(&item["ref"])
                }
            })
            .collect()
    } else {
        vec![data]
    };
    let mut locked = client
        .store
        .try_lock()
        .map_err(|_| resource_not_found())?
        .ok_or_else(|| {
            ProtocolError::with_status(
                -32000,
                "Zion resource busy; retry resources/read later",
                429,
            )
        })?;
    locked.refresh().map_err(|_| resource_not_found())?;
    for reference in refs {
        let record = locked
            .get(client.binding, &reference["id"])
            .map_err(|_| resource_not_found())?;
        if !eligible(record, client.binding, &Map::new(), false).unwrap_or(false)
            || record["revision"] != reference["revision"]
        {
            return Err(resource_not_found());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use blitz_security::{AuditOptions, ToolBehavior, audit_tools};

    #[test]
    fn validation_errors_identify_schema_location_and_safe_corrections() {
        let secret = "REJECTED_SECRET";
        let put = json!({
            "scope":"project", "topic":"topic", "kind":"fact", "title":"title",
            "body":"body", "expected_revision":0, "sources":[{"event":"event","quote":"quote"}]
        });
        let mut source_extra = put.clone();
        source_extra["sources"][0]["extra"] = json!(secret);
        let mut source_missing = put.clone();
        source_missing["sources"][0]
            .as_object_mut()
            .unwrap()
            .shift_remove("quote");
        let mut topic = put.clone();
        topic["topic"] = json!("");
        let mut event = put.clone();
        event["sources"][0]["event"] = json!(secret.repeat(30));
        let mut state = put.clone();
        state["state"] = json!(secret);
        let mut quote = put.clone();
        quote["sources"][0]["quote"] = json!(secret.repeat(400));
        let mut empty_sources = put.clone();
        empty_sources["sources"] = json!([]);
        let mut too_many_sources = put.clone();
        too_many_sources["sources"] = json!(vec![put["sources"][0].clone(); 9]);
        let mut revision = put.clone();
        revision["expected_revision"] = json!(-1);
        let cases = [
            (
                "memory_put",
                topic,
                "/topic",
                "[A-Za-z0-9][A-Za-z0-9_.:@/-]{0,159}",
            ),
            (
                "memory_put",
                event,
                "/sources/0/event",
                "<64-hex-observation-id>:<event-id>",
            ),
            (
                "memory_search",
                json!({"extra":secret}),
                "allowed fields",
                "query",
            ),
            (
                "memory_search",
                json!({"filters":{"extra":secret}}),
                "/filters",
                "scopes",
            ),
            ("memory_put", source_extra, "/sources/0", "quote"),
            (
                "memory_put",
                source_missing,
                "Missing required field",
                "event",
            ),
            (
                "memory_put",
                json!({}),
                "required fields",
                "expected_revision",
            ),
            (
                "memory_search",
                json!({"mode":secret}),
                "allowed choices",
                "deep",
            ),
            (
                "memory_search",
                json!({"filters":{"scopes":[secret]}}),
                "/filters/scopes/0",
                "provider",
            ),
            ("memory_put", state, "allowed choices", "candidate"),
            (
                "memory_search",
                json!({"query":[secret]}),
                "/query",
                "string",
            ),
            (
                "memory_search",
                json!({"limit":0}),
                "/limit",
                "minimum value is 1",
            ),
            (
                "memory_search",
                json!({"limit":41}),
                "/limit",
                "maximum value is 40",
            ),
            (
                "memory_search",
                json!({"filters":{"topics":[""]}}),
                "/filters/topics/0",
                "minimum length is 1",
            ),
            (
                "memory_put",
                quote,
                "/sources/0/quote",
                "maximum length is 4096",
            ),
            (
                "memory_put",
                empty_sources,
                "/sources",
                "minimum item count is 1",
            ),
            (
                "memory_put",
                too_many_sources,
                "/sources",
                "maximum item count is 8",
            ),
            (
                "memory_put",
                revision,
                "/expected_revision",
                "minimum value is 0",
            ),
            (
                "memory_get",
                json!({"id":secret}),
                "/id",
                "without @revision",
            ),
            (
                "memory_forget",
                json!({"id":secret,"expected_revision":1}),
                "/id",
                "32-hex",
            ),
        ];
        for (name, args, first, second) in cases {
            let schema = &CATALOG.schemas[name];
            let error = schema.input.validate(&args).unwrap_err();
            let message = validation_message(name, &schema.input_shape, &error);
            assert!(
                message.contains(first) && message.contains(second),
                "{message}"
            );
            assert!(!message.contains(secret), "{message}");
        }
        let args = json!(
            (0..12)
                .map(|i| (format!("key{i:02}{}", "x".repeat(60)), secret))
                .collect::<BTreeMap<_, _>>()
        );
        let schema = &CATALOG.schemas["memory_search"];
        let message = validation_message(
            "memory_search",
            &schema.input_shape,
            &schema.input.validate(&args).unwrap_err(),
        );
        assert_eq!(message.matches("key").count(), 8, "{message}");
        assert!(!message.contains(&"x".repeat(41)));
        assert!(!message.contains(secret));
    }

    #[test]
    fn refusal_guidance_preserves_codes_and_capacity_metrics() {
        for (name, code, original, hint) in [
            (
                "memory_get",
                "not_found",
                "Memory not found in this scope",
                "memory_search",
            ),
            (
                "memory_put",
                "revision_conflict",
                "Expected current revision 2",
                "0 for a new memory",
            ),
            (
                "memory_forget",
                "revision_conflict",
                "Expected current revision 2",
                "memory_get",
            ),
            (
                "memory_search",
                "snapshot_expired",
                "Snapshot expired",
                "Omit cursor",
            ),
            (
                "memory_put",
                "evidence",
                "Invalid source event",
                "<64-hex-observation-id>:<event-id>",
            ),
            (
                "memory_put",
                "evidence",
                "Source observation is unavailable",
                "captured turns",
            ),
            (
                "memory_put",
                "evidence",
                "Supporting excerpt does not occur in the source",
                "verbatim",
            ),
            (
                "memory_put",
                "evidence",
                "Evidence is outside the memory scope",
                "same bound scope",
            ),
            (
                "memory_put",
                "evidence",
                "A preference needs user evidence",
                "user statement",
            ),
            (
                "memory_put",
                "evidence",
                "Active memory needs user or tool evidence",
                "state: candidate",
            ),
            (
                "memory_put",
                "evidence",
                "An update needs new user or tool evidence",
                "new independent",
            ),
            (
                "memory_put",
                "evidence",
                "Recalled memory is not independent evidence",
                "original user or tool",
            ),
            (
                "memory_put",
                "evidence",
                "Supporting excerpt is too long",
                "4096",
            ),
            (
                "memory_put",
                "stale_evidence",
                "Newer independent evidence already exists",
                "cite newer",
            ),
            (
                "memory_put",
                "forgotten",
                "Explicit operator restoration is required",
                "cannot be overwritten",
            ),
            (
                "memory_put",
                "secret",
                "Memory contains a probable credential",
                "Remove credentials",
            ),
            (
                "memory_put",
                "scope",
                "Unknown memory scope",
                "user, project, machine, provider or task",
            ),
            (
                "memory_put",
                "invalid",
                "Invalid topic",
                "[A-Za-z0-9][A-Za-z0-9_.:@/-]{0,159}",
            ),
            (
                "memory_get",
                "capacity",
                "Batch get accepts at most 16 ids per request",
                "512..65536",
            ),
        ] {
            let refusal = Refusal::new(code, original);
            let result = to_json(&tool_error(name, refusal.clone())).unwrap();
            let body: Value =
                serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(body["error"], code);
            assert!(body["message"].as_str().unwrap().contains(hint), "{body}");
            assert_eq!(refusal.message, original);
        }
        assert_eq!(
            crate::metrics::refusal_reason(&overflow_capacity()),
            Some("mcp_overflow")
        );
    }

    #[test]
    fn protocol_and_resource_errors_are_actionable_without_rejected_values() {
        let root = std::env::temp_dir().join(format!(
            "zion-mcp-errors-{}",
            blitz_protocol::now_ms().unwrap()
        ));
        let store = Store::open(&root).unwrap();
        let binding = json!({});
        let server = Server::default();
        let refusal =
            |_: &str, _: Value| Err(Refusal::new("not_found", "Memory not found in this scope"));
        let client = Session {
            store: &store,
            raw_binding: &binding,
            binding: &binding,
            principal_key: "test",
            call: &refusal,
        };
        let secret = "REJECTED_SECRET";
        let request =
            json!({"jsonrpc":"2.0","id":1,"method":"ping","params":{"_meta":{VERSION_KEY:secret}}});
        let error = validate(&request, None).err().unwrap();
        assert_eq!(error.code, -32022);
        assert!(!error.response(Some(&json!(1))).to_string().contains(secret));
        let error = server
            .call_tool(&client, &json!({"name": secret}), false)
            .unwrap_err();
        assert_eq!(error.code, -32602);
        assert!(error.message.contains("memory_forget"));
        assert!(!error.message.contains(secret));
        for (name, args, hint) in [
            ("memory_search", json!({"mode":secret}), "allowed choices"),
            (
                "memory_search",
                json!({"query":secret,"cursor":secret}),
                "omitted/empty",
            ),
            (
                "memory_get",
                json!({"id":"mem-01234567","maxBytes":secret}),
                "512 to 65536",
            ),
            (
                "memory_get",
                json!({"ids":vec![secret;17]}),
                "at most 16 ids",
            ),
            (
                "memory_get",
                json!({"id":format!("{secret}@2")}),
                "without @revision",
            ),
            ("memory_get", json!({"id":"mem-01234567"}), "discover IDs"),
        ] {
            let reply = to_json(
                &server
                    .call_tool(&client, &json!({"name":name,"arguments":args}), false)
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(reply["isError"], true);
            let body: Value =
                serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
            assert!(body["message"].as_str().unwrap().contains(hint), "{body}");
            assert!(!body.to_string().contains(secret));
        }
        let error = no_cursor(&json!({"cursor":secret})).unwrap_err();
        assert!(error.message.contains("omit cursor"));
        assert!(!error.message.contains(secret));
        let unknown = json!({"jsonrpc":"2.0","id":1,"method":secret});
        let error = server
            .dispatch(&client, &unknown, &validate(&unknown, None).unwrap())
            .unwrap_err();
        assert_eq!(error.code, -32601);
        assert!(error.message.contains("resources/read"));
        assert!(!error.message.contains(secret));
        for (uri, code, hint) in [
            (format!("unknown://{secret}"), -32602, "valid URIs"),
            (
                format!("matrix://memory/{secret}@2"),
                -32602,
                "without @revision",
            ),
            (
                format!("zion://memory/{secret}"),
                -32602,
                "without @revision",
            ),
            (
                "zion://memory/mem-01234567".into(),
                -32002,
                "outside current scope",
            ),
            (
                "matrix://memory/mem-01234567".into(),
                -32002,
                "outside current scope",
            ),
            (
                "zion://overflow/00000000-0000-0000-0000-000000000000".into(),
                -32002,
                "re-run memory_search",
            ),
        ] {
            let error = server
                .read_resource(&client, &json!({"uri":uri}))
                .unwrap_err();
            assert_eq!(error.code, code, "{error:?}");
            assert!(error.message.contains(hint), "{error:?}");
            assert!(!error.message.contains(secret));
        }
        let refusal = |_: &str, _: Value| Err(Refusal::new("scope", "Unknown memory scope"));
        let client = Session {
            call: &refusal,
            ..client
        };
        let error = server
            .read_resource(&client, &json!({"uri":"zion://memory/mem-01234567"}))
            .unwrap_err();
        assert_eq!(error.code, -32000);
        assert!(error.message.contains("subject to the session binding"));
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn catalog_is_ordered_closed_and_audited() {
        let list = tools();
        assert_eq!(
            list.iter()
                .map(|t| t["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["memory_forget", "memory_get", "memory_put", "memory_search"]
        );
        let behaviors = list
            .iter()
            .map(|tool| {
                let name = tool["name"].as_str().unwrap();
                let mutates = matches!(name, "memory_put" | "memory_forget");
                (
                    name.to_owned(),
                    ToolBehavior {
                        writes: mutates,
                        deletes: mutates, // put can replace an existing body
                        idempotent: true, // deterministic operation + expected revision
                        open_world: false,
                    },
                )
            })
            .collect();
        let options = AuditOptions {
            behaviors,
            strict_schemas: true,
        };
        let findings = audit_tools(&list, &options);
        // The catalog uses strict JSON Schema (closed objects, checked at
        // runtime). Provider-specific "all properties required" strict mode
        // cannot describe omitted query/filter parameters, either/or get,
        // alternate success shapes, or historical optional provenance fields.
        // Accept precisely those lint diagnostics and no other audit findings.
        let unexpected: Vec<_> = findings
            .iter()
            .filter(|f| {
                let path = f.path.as_str();
                let read_tool = path.starts_with("/tools/memory_search/")
                    || path.starts_with("/tools/memory_get/");
                let in_schema = path.contains("/inputSchema/");
                let out_schema = path.contains("/outputSchema/");
                let optional_property = path.rsplit('/').next().unwrap_or_default();
                let allowed = match f.code {
                    // MCP specifies these hints are ignored for a read-only tool;
                    // they are still published explicitly for the native clients.
                    "annotations.ignored_hint" => read_tool && path.ends_with("/annotations"),
                    "strict.root_any_of" => read_tool && path.ends_with("/outputSchema/anyOf"),
                    "strict.required" if in_schema => matches!(
                        optional_property,
                        "query"
                            | "mode"
                            | "limit"
                            | "filters"
                            | "cursor"
                            | "maxBytes"
                            | "scopes"
                            | "kinds"
                            | "topics"
                            | "id"
                            | "ids"
                            | "state"
                    ),
                    "strict.required" if out_schema => {
                        // At the root of read-result unions all branch fields
                        // are optional; the closed alternatives require their own.
                        let root_union = read_tool
                            && path.split('/').count() == 6
                            && path.contains("/outputSchema/properties/");
                        root_union
                            || matches!(
                                optional_property,
                                "request_id"
                                    | "blocked_events"
                                    | "merged_into"
                                    | "binding"
                                    | "observed_at"
                                    | "source_encoding"
                                    | "source_pointer"
                                    | "source_match"
                            )
                    }
                    _ => false,
                };
                !allowed
            })
            .collect();
        assert!(
            unexpected.is_empty(),
            "unexpected tool audit findings: {unexpected:?}"
        );

        for tool in &list {
            let schema = &CATALOG.schemas[tool["name"].as_str().unwrap()].output;
            assert_eq!(tool["outputSchema"]["additionalProperties"], false);
            assert!(!schema.is_valid(&json!({"unexpected": true})));
            assert!(!schema.is_valid(&json!({})));
            assert!(!schema.is_valid(&json!({"overflow": true, "sizeBytes": 10, "unexpected": 1})));
        }
        let get = &CATALOG.schemas["memory_get"].output;
        let id = "a".repeat(32);
        assert!(get.is_valid(&json!({"items": [{"status": "unavailable", "id": id}]})));
        assert!(
            !get.is_valid(&json!({"items": [{"status": "unavailable", "id": id, "record": {}}]}))
        );
        assert!(!get.is_valid(&json!({"items": [{"status": "ok", "id": id}]})));
        let search = &CATALOG.schemas["memory_search"].output;
        assert!(search.is_valid(&json!({"overflow":true, "sizeBytes": 512})));
        assert!(!search.is_valid(&json!({"overflow":true, "sizeBytes": 512, "hits": []})));
    }

    #[test]
    fn catalog_validates_both_memory_id_forms_and_distinct_request_ids() {
        let get = &CATALOG.schemas["memory_get"];
        let forget = &CATALOG.schemas["memory_forget"];
        let receipt = &CATALOG.schemas["memory_put"].output;
        let legacy = "a".repeat(32);
        let short = "mem-0123abcx";
        for id in [legacy.as_str(), short] {
            assert!(get.input.is_valid(&json!({"id": id})));
            assert!(get.input.is_valid(&json!({"ids": [id, legacy]})));
            assert!(
                get.output
                    .is_valid(&json!({"items": [{"status": "unavailable", "id": id}]}))
            );
            assert!(
                forget
                    .input
                    .is_valid(&json!({"id": id, "expected_revision": 1}))
            );
            for request_id in [legacy.as_str(), "req-0123abcxyz"] {
                assert!(receipt.is_valid(&json!({
                    "id": id, "revision": 1, "state": "active", "sequence": 1,
                    "request_id": request_id,
                })));
            }
        }
        for id in [
            "req-0123abcxyz",
            "mem-0123abcxyz",
            "mem-0123abc",
            "mem-0123abcxy",
            "mem-0123abci",
            "mem-0123abcZ",
            "mem-0123abcx\n",
        ] {
            assert!(!get.input.is_valid(&json!({"id": id})), "{id:?}");
            assert!(
                !forget
                    .input
                    .is_valid(&json!({"id": id, "expected_revision": 1})),
                "{id:?}"
            );
        }
        assert!(!receipt.is_valid(&json!({
            "id": short, "revision": 1, "state": "active", "sequence": 1,
            "request_id": short,
        })));
    }

    #[test]
    fn overflow_quota_is_private_and_evicts_oldest_entries() {
        let server = Server::default();
        let result = CallToolResult::success(vec![ContentBlock::text("x".repeat(1024))]);
        let policy = OverflowPolicy::new(512, CacheHint::new(OVERFLOW_TTL_MS, CacheScope::Private));
        let payload = policy.plan(&result).unwrap().unwrap();
        let created = 10_000;
        let first = server.overflow.put(&payload, "binding-a", created).unwrap();
        let resource = server
            .overflow
            .read(&first, "binding-a", created + 1)
            .unwrap();
        assert_eq!(resource.ttl_ms, Some(OVERFLOW_TTL_MS - 1));
        assert_eq!(resource.cache_scope, Some(CacheScope::Private));
        assert_eq!(
            server
                .overflow
                .read(&first, "binding-b", created)
                .unwrap_err()
                .reason(),
            "not_found"
        );
        for _ in 1..OVERFLOW_ENTRIES_PER_PRINCIPAL {
            server.overflow.put(&payload, "binding-a", created).unwrap();
        }
        // A full bucket must neither refuse B nor remove B's existing links
        // when A continues creating results.
        let b = server.overflow.put(&payload, "binding-b", created).unwrap();
        let newest = server
            .overflow
            .put(&payload, "binding-a", created + 1)
            .unwrap();
        assert_eq!(
            server
                .overflow
                .read(&first, "binding-a", created + 1)
                .unwrap_err()
                .reason(),
            "not_found"
        );
        assert!(server.overflow.read(&b, "binding-b", created + 1).is_ok());
        assert!(
            server
                .overflow
                .read(&newest, "binding-a", created + 1)
                .is_ok()
        );
        {
            let buckets = server.overflow.buckets.lock().unwrap();
            assert_eq!(buckets["binding-a"].len(), OVERFLOW_ENTRIES_PER_PRINCIPAL);
            assert_eq!(buckets["binding-b"].len(), 1);
        }

        // The byte limit is independent of the entry count. Two >512 KiB
        // payloads cannot coexist in A, but B's page remains readable.
        let large = policy
            .plan(&CallToolResult::success(vec![ContentBlock::text(
                "x".repeat(MAX_OVERFLOW_BYTES / 2 + 100),
            )]))
            .unwrap()
            .unwrap();
        let large_first = server
            .overflow
            .put(&large, "binding-a", created + 2)
            .unwrap();
        let large_second = server
            .overflow
            .put(&large, "binding-a", created + 3)
            .unwrap();
        assert_eq!(
            server
                .overflow
                .read(&large_first, "binding-a", created + 3)
                .unwrap_err()
                .reason(),
            "not_found"
        );
        assert!(
            server
                .overflow
                .read(&large_second, "binding-a", created + 3)
                .is_ok()
        );
        assert!(server.overflow.read(&b, "binding-b", created + 3).is_ok());
        {
            let buckets = server.overflow.buckets.lock().unwrap();
            assert_eq!(buckets["binding-a"].len(), 1);
            assert!(
                buckets["binding-a"]
                    .iter()
                    .map(|entry| entry.size)
                    .sum::<usize>()
                    <= MAX_OVERFLOW_BYTES
            );
        }

        let expired = created + 3 + OVERFLOW_TTL_MS;
        assert_eq!(
            server
                .overflow
                .read(&large_second, "binding-a", expired)
                .unwrap_err()
                .reason(),
            "not_found"
        );
        assert!(server.overflow.buckets.lock().unwrap().is_empty());
        server.overflow.put(&payload, "binding-a", expired).unwrap();
    }

    #[test]
    fn overflow_active_principals_are_bounded_without_rejecting_admission() {
        let server = Server::default();
        let payload =
            OverflowPolicy::new(512, CacheHint::new(OVERFLOW_TTL_MS, CacheScope::Private))
                .plan(&CallToolResult::success(vec![ContentBlock::text(
                    "x".repeat(1024),
                )]))
                .unwrap()
                .unwrap();
        let created = 10_000;
        let oldest = server.overflow.put(&payload, "oldest", created).unwrap();
        for i in 1..OVERFLOW_PRINCIPALS {
            server
                .overflow
                .put(&payload, &format!("principal-{i}"), created)
                .unwrap();
        }
        let new = server
            .overflow
            .put(&payload, "new-principal", created + 1)
            .unwrap();
        let buckets = server.overflow.buckets.lock().unwrap();
        assert_eq!(buckets.len(), OVERFLOW_PRINCIPALS);
        drop(buckets);
        assert_eq!(
            server
                .overflow
                .read(&oldest, "oldest", created + 1)
                .unwrap_err()
                .reason(),
            "not_found"
        );
        assert!(
            server
                .overflow
                .read(&new, "new-principal", created + 1)
                .is_ok()
        );
    }
}
