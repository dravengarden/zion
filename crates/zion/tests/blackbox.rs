//! Synthetic end-to-end replay against a frozen current-Rust transcript.
//! Only runtime-generated identities, clocks and measurement noise normalize.
//! Every response and durable file otherwise compares exactly.

mod support;

use regex::Regex;
use serde_json::{Value, json};
use sha2::Digest;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use support::{DRIVER, Instance, binding, cli, output_json, read_json, repository};
use zion_memory::{
    json::{canonical, canonical_string, hex},
    model,
};

const MODERN: &str = zion_memory::mcp::VERSION;
const META_VERSION: &str = "io.modelcontextprotocol/protocolVersion";
const META_CAPS: &str = "io.modelcontextprotocol/clientCapabilities";
static REF: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<ref:([^:>]+):([^>]+)>").unwrap());
static TIMESTAMP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:\+00:00|Z)").unwrap()
});
static OVERFLOW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"zion://overflow/[0-9a-f]{32}").unwrap());

struct Replay {
    instance: Instance,
    results: HashMap<String, Value>,
    steps: Vec<Value>,
    assertions: usize,
}

impl Replay {
    fn new() -> Self {
        let instance = Instance::new("blackbox", &["example", "example-acceptance"]);
        instance.settings(json!({"extractor":[DRIVER,"blackbox"],"push":false}));
        Self {
            instance,
            results: HashMap::new(),
            steps: vec![],
            assertions: 0,
        }
    }

    fn normalize(&self, value: &Value, key: &str) -> Value {
        match value {
            Value::Object(object) => {
                let sample = object.contains_key("action")
                    && object.contains_key("at")
                    && object.contains_key("id");
                let overflow = object.get("overflow") == Some(&Value::Bool(true))
                    || object.get("type") == Some(&json!("resource_link"));
                Value::Object(
                    object
                        .iter()
                        .map(|(key, value)| {
                            let value = if sample && key == "id" {
                                assert!(model::is_request_id(value.as_str().unwrap()));
                                json!("<request>")
                            } else if overflow
                                && matches!(key.as_str(), "size" | "sizeBytes")
                                && value.is_number()
                            {
                                assert!(value.as_u64().unwrap() > 0);
                                json!("<wire-size>")
                            } else {
                                self.normalize(value, key)
                            };
                            (key.clone(), value)
                        })
                        .collect(),
                )
            }
            Value::Array(items) => {
                Value::Array(items.iter().map(|v| self.normalize(v, key)).collect())
            }
            Value::String(text) => {
                if key == "text"
                    && text.starts_with('{')
                    && let Ok(inner) = serde_json::from_str::<Value>(text)
                {
                    return self.normalize(&inner, "");
                }
                if matches!(key, "requestId" | "request_id") {
                    assert!(model::is_request_id(text), "invalid correlation ID");
                    return json!("<request>");
                }
                if matches!(key, "snapshot" | "cursor") && !text.is_empty() {
                    assert!(text.contains('.'), "expected signed cursor/snapshot");
                    return json!("<token>");
                }
                if matches!(key, "revision" | "source_checkpoint") && model::is_hex(text, 40) {
                    return json!("<commit>");
                }
                let text = text
                    .replace(DRIVER, "<fixture-driver>")
                    .replace(self.instance.directory.0.to_str().unwrap(), "<work>")
                    .replace(
                        &format!("127.0.0.1:{}", self.instance.port),
                        "127.0.0.1:<port>",
                    );
                let text = OVERFLOW.replace_all(&text, "zion://overflow/<handle>");
                // Explicit fixture deadlines are semantic, not generated clocks.
                let text = TIMESTAMP.replace_all(&text, |caps: &regex::Captures<'_>| {
                    if caps[0].starts_with("2001-") {
                        caps[0].to_owned()
                    } else {
                        "<time>".into()
                    }
                });
                if key == "saturated_days" {
                    return json!("<day>");
                }
                text.into_owned().into()
            }
            Value::Number(_)
                if matches!(
                    key,
                    "elapsed_ms"
                        | "queue_ms"
                        | "lock_wait_ms"
                        | "refresh_ms"
                        | "search_ms"
                        | "p50"
                        | "p95"
                        | "oldest_pending_seconds"
                ) =>
            {
                assert!(value.as_f64().unwrap() >= 0.0);
                json!("<duration>")
            }
            // Serialized signed cursors and timestamp spellings vary in size.
            Value::Number(_) if matches!(key, "input_bytes" | "output_bytes") => {
                assert!(value.as_u64().is_some() || value.as_f64().is_some_and(|n| n >= 0.0));
                json!("<bytes>")
            }
            _ => value.clone(),
        }
    }

    fn push(&mut self, name: &str, value: Value) {
        let normalized = self.normalize(&value, "");
        assert!(
            self.results.insert(name.to_owned(), value).is_none(),
            "duplicate step {name}"
        );
        self.steps.push(json!([name, normalized]));
    }

    fn resolve(&self, value: &Value) -> Value {
        match value {
            Value::String(text) => REF
                .replace_all(text, |caps: &regex::Captures<'_>| {
                    self.results[&caps[1]]
                        .pointer(&caps[2])
                        .and_then(Value::as_str)
                        .unwrap_or_else(|| {
                            panic!("unresolved scenario result reference: {}", &caps[0])
                        })
                        .to_owned()
                })
                .into_owned()
                .into(),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.resolve(v)).collect()),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), self.resolve(v)))
                    .collect(),
            ),
            _ => value.clone(),
        }
    }

    fn check(&mut self, condition: bool, name: &str) {
        assert!(condition, "{name}");
        self.assertions += 1;
    }

    fn scenario(&mut self) {
        let steps = read_json(&repository().join("fixtures/blackbox/scenario.json"));
        for step in steps.as_array().unwrap() {
            let name = step["name"].as_str().unwrap();
            let method = step["method"].as_str().unwrap();
            let path = step["path"].as_str().unwrap();
            let provider = step["provider"].as_str().unwrap();
            let body = if let Some(raw) = step.get("raw") {
                raw.as_str().unwrap().as_bytes().to_vec()
            } else if let Some(body) = step.get("body") {
                canonical(&self.resolve(body))
            } else {
                vec![]
            };
            let headers: Vec<(&str, &str)> = step["headers"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
                .collect();
            let (status, body) = self
                .instance
                .request(method, path, &body, provider, &headers);
            // Store raw bodies for dependent requests, not normalized IDs or tokens.
            self.push(name, json!([status, body.clone()]));
            self.results.insert(name.to_owned(), body);
        }
        for name in [
            "observe",
            "put",
            "put-repeat",
            "merge",
            "forget",
            "put-restore",
            "mcp-put",
            "receipt-merge",
        ] {
            self.check(self.results[name].is_object(), name);
        }
        self.check(
            self.results["put"]["id"] == self.results["put-repeat"]["id"],
            "repeat preserves ID",
        );
        self.check(
            self.results["put"]["sequence"] == self.results["put-repeat"]["sequence"],
            "repeat preserves sequence",
        );
        self.check(
            self.results["merge"]["status"] == "committed",
            "atomic merge receipt",
        );
        self.check(
            self.results["receipt-merge"]["mutations"] == self.results["merge"]["mutations"],
            "scoped receipt lookup",
        );
        self.check(self.results["get"]["revision"] == 2, "revision read");
        self.check(
            self.results["put-operation-conflict"]["error"] == "operation_conflict",
            "operation conflict",
        );
        self.check(
            self.results["put-stale-revision"]["error"] == "revision_conflict",
            "revision conflict",
        );
        self.check(
            self.results["get-other-scope"]["error"] == "not_found",
            "scope denied",
        );
        self.check(
            self.results["removed-route"]["error"] == "not_found",
            "removed MCP route",
        );
        self.check(
            self.results["removed-header"].get("error").is_some(),
            "removed header cannot bind",
        );
        self.check(
            self.results["removed-hex-id"].get("error").is_some(),
            "old hex ID cannot read",
        );
    }

    fn rpc(
        &mut self,
        name: &str,
        message: &Value,
        bound: &Value,
        provider: &str,
        status: u16,
        protocol: Option<&str>,
    ) -> Value {
        let mut headers = Vec::new();
        if message["params"]["_meta"][META_VERSION] == MODERN {
            headers.push(("Mcp-Protocol-Version", MODERN));
            headers.push(("Mcp-Method", message["method"].as_str().unwrap()));
            if let Some(name) = message["params"]
                .get("name")
                .or_else(|| message["params"].get("uri"))
            {
                headers.push(("Mcp-Name", name.as_str().unwrap()));
            }
        } else if let Some(protocol) = protocol {
            headers.push(("Mcp-Protocol-Version", protocol));
        }
        let (observed, body) = self.instance.rpc(message, bound, provider, &headers);
        self.check(
            observed == status,
            &format!("{name}: expected {status}, got {observed}: {body}"),
        );
        if status == 200 {
            self.check(
                body["id"] == message["id"] && body.get("result").is_some(),
                "RPC envelope",
            );
        }
        self.push(name, json!([observed, body.clone()]));
        if status == 200 {
            body["result"].clone()
        } else {
            body
        }
    }

    fn tool(&mut self, name: &str, tool: &str, args: Value, bound: &Value) -> Value {
        self.rpc(
            name,
            &message(
                "tools/call",
                json!({"name":tool,"arguments":args}),
                false,
                101,
            ),
            bound,
            "claude",
            200,
            None,
        )
    }

    fn read_resource(
        &mut self,
        name: &str,
        uri: &str,
        bound: &Value,
        provider: &str,
        status: u16,
    ) -> Value {
        self.rpc(
            name,
            &message("resources/read", json!({"uri":uri}), false, 101),
            bound,
            provider,
            status,
            None,
        )
    }

    fn full_link(&mut self, name: &str, reply: &Value, bound: &Value) -> (String, Value) {
        self.check(
            reply["structuredContent"]["overflow"] == true,
            "overflow metadata",
        );
        let link = &reply["content"][0];
        self.check(link["type"] == "resource_link", "overflow link");
        let uri = link["uri"].as_str().unwrap();
        self.check(
            uri.strip_prefix("zion://overflow/")
                .is_some_and(|id| model::is_hex(id, 32)),
            "typed overflow URI",
        );
        let read = self.read_resource(name, uri, bound, "claude", 200);
        self.check(
            read["cacheScope"] == "private" && read["ttlMs"] == 0,
            "mutable resources never cached",
        );
        self.check(read["contents"][0]["uri"] == uri, "resource URI");
        let text = read["contents"][0]["text"].as_str().unwrap();
        self.check(
            link["size"] == reply["structuredContent"]["sizeBytes"],
            "overflow advertised size",
        );
        self.check(
            link["size"].as_u64().unwrap() == text.len() as u64,
            "overflow exact size",
        );
        let full: Value = serde_json::from_str(text).unwrap();
        (uri.into(), full["structuredContent"].clone())
    }

    fn mcp_profile(&mut self) {
        let bound = binding("example", "s-1");
        let other = json!({"project":"example-acceptance","machine":"host-b","session":"s-2"});
        let record = self.results["put"]["id"].as_str().unwrap().to_owned();
        let ratio = self.results["search-ratio"]["results"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let version = self.results["search-version"]["results"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();

        for version in ["2025-11-25", "2025-06-18"] {
            let result = self.rpc(
                &format!("profile-initialize-{version}"),
                &message("initialize", json!({"protocolVersion":version}), false, 101),
                &bound,
                "claude",
                200,
                None,
            );
            self.check(result["protocolVersion"] == version, "handshake version");
            self.check(
                result["capabilities"] == json!({"tools":{},"resources":{}}),
                "capabilities",
            );
            let result = self.rpc(
                &format!("profile-structured-{version}"),
                &message(
                    "tools/call",
                    json!({"name":"memory_get","arguments":{"id":ratio}}),
                    false,
                    101,
                ),
                &bound,
                "claude",
                200,
                Some(version),
            );
            self.check(
                result["structuredContent"]["id"] == ratio,
                "structured handshake result",
            );
        }
        for version in ["2024-11-05", "2025-03-26"] {
            let error = self.rpc(
                &format!("profile-unsupported-{version}"),
                &message("ping", json!({}), false, 101),
                &bound,
                "claude",
                400,
                Some(version),
            );
            self.check(
                error["error"]["code"] == -32022,
                "unsupported old protocol refusal",
            );
        }
        let discovered = self.rpc(
            "profile-discover",
            &message("server/discover", json!({}), true, 101),
            &bound,
            "claude",
            200,
            None,
        );
        self.check(
            discovered["supportedVersions"] == json!([MODERN]),
            "discovery version",
        );
        self.check(
            discovered["resultType"] == "complete",
            "discovery completion",
        );
        for method in ["tools/list", "resources/list", "resources/templates/list"] {
            for modern in [false, true] {
                let result = self.rpc(
                    &format!("profile-{method}-{modern}"),
                    &message(method, json!({}), modern, 101),
                    &bound,
                    "claude",
                    200,
                    None,
                );
                self.check(
                    result["ttlMs"] == 300000 && result["cacheScope"] == "private",
                    "private discovery",
                );
                if modern {
                    self.check(result["resultType"] == "complete", "modern completion");
                }
                match method {
                    "tools/list" => {
                        let tools = result["tools"].as_array().unwrap();
                        self.check(
                            tools
                                .iter()
                                .map(|t| t["name"].as_str().unwrap())
                                .collect::<Vec<_>>()
                                == ["memory_forget", "memory_get", "memory_put", "memory_search"],
                            "four ordered tools",
                        );
                        for tool in tools {
                            self.check(
                                tool["inputSchema"]["additionalProperties"] == false
                                    && tool["outputSchema"]["additionalProperties"] == false,
                                "closed schemas",
                            );
                            let read = matches!(
                                tool["name"].as_str().unwrap(),
                                "memory_search" | "memory_get"
                            );
                            self.check(tool["annotations"]==json!({"readOnlyHint":read,"destructiveHint":!read,"idempotentHint":true,"openWorldHint":false}),"annotations");
                        }
                    }
                    "resources/list" => {
                        self.check(result["resources"] == json!([]), "no private enumeration")
                    }
                    _ => self.check(
                        result["resourceTemplates"][0]["uriTemplate"] == "zion://memory/{id}",
                        "resource template",
                    ),
                }
            }
        }
        for tool in ["memory_read", "memory_execute", "memory_receipt"] {
            self.rpc(
                &format!("profile-retired-{tool}"),
                &message(
                    "tools/call",
                    json!({"name":tool,"arguments":{}}),
                    false,
                    101,
                ),
                &bound,
                "claude",
                400,
                None,
            );
        }
        for path in ["/mcp/blitz", "/mcp/direct", "/v1/execute_program"] {
            let body = if path.starts_with("/mcp") {
                message("tools/list", json!({}), false, 101)
            } else {
                json!({"binding":bound,"payload":{"code":"return 1","operation":"retired"}})
            };
            let (status, body) = self.instance.post(
                path,
                &body,
                "claude",
                &[("X-Zion-Binding", &canonical_string(&bound))],
            );
            self.check(status == 404, "retired path");
            self.push(&format!("profile-retired-{path}"), json!([status, body]));
        }
        let uri = format!("zion://memory/{ratio}");
        let direct = self.read_resource("profile-resource", &uri, &bound, "claude", 200);
        let current: Value =
            serde_json::from_str(direct["contents"][0]["text"].as_str().unwrap()).unwrap();
        self.check(
            current["id"] == ratio && direct["contents"][0]["uri"] == uri,
            "record URI",
        );
        self.read_resource(
            "profile-obsolete-uri",
            &format!("matrix://memory/{ratio}"),
            &bound,
            "claude",
            400,
        );
        self.read_resource("profile-scope", &uri, &other, "claude", 404);
        self.read_resource(
            "profile-forgotten",
            &format!("zion://memory/{version}"),
            &bound,
            "claude",
            404,
        );
        let missing = "mem-00000000";
        let batch = self.tool(
            "profile-batch",
            "memory_get",
            json!({"ids":[ratio,version,missing]}),
            &bound,
        );
        let items = batch["structuredContent"]["items"].as_array().unwrap();
        self.check(items[0]["record"]["id"] == ratio, "visible batch row");
        self.check(
            items[1..]
                == [
                    json!({"status":"unavailable","id":version}),
                    json!({"status":"unavailable","id":missing}),
                ],
            "unavailable batch indistinguishable",
        );
        let first = self.tool(
            "profile-browse",
            "memory_search",
            json!({"query":"","filters":{"scopes":["project"]},"limit":1}),
            &bound,
        );
        let cursor = first["structuredContent"]["cursor"].as_str().unwrap();
        let next = self.tool(
            "profile-browse-next",
            "memory_search",
            json!({"filters":{"scopes":["project"]},"limit":1,"cursor":cursor}),
            &bound,
        );
        self.check(
            first["structuredContent"]["items"][0]["ref"]
                != next["structuredContent"]["items"][0]["ref"],
            "browse next page",
        );
        let batch = self.tool(
            "profile-overflow-batch",
            "memory_get",
            json!({"ids":[ratio,record],"maxBytes":512}),
            &bound,
        );
        let (overflow_uri, full) = self.full_link("profile-overflow-batch-read", &batch, &bound);
        self.check(
            full["items"][0]["record"]["id"] == ratio && full["items"][1]["record"]["id"] == record,
            "full overflow batch",
        );
        self.read_resource(
            "profile-overflow-private",
            &overflow_uri,
            &bound,
            "codex",
            404,
        );
        self.read_resource(
            "profile-overflow-obsolete",
            &overflow_uri.replace("zion://", "matrix://"),
            &bound,
            "claude",
            400,
        );
        let search = self.tool(
            "profile-overflow-search",
            "memory_search",
            json!({"query":"cache","maxBytes":512}),
            &bound,
        );
        let (_, found) = self.full_link("profile-overflow-search-read", &search, &bound);
        self.check(
            found["hits"].as_array().unwrap().len() >= 2,
            "full overflow search",
        );

        for (index, (tool, args, hint)) in [
            ("memory_get", json!({}), "exactly one"),
            (
                "memory_get",
                json!({"id":ratio,"ids":[ratio]}),
                "exactly one",
            ),
            (
                "memory_get",
                json!({"id":format!("{ratio}@1")}),
                "without @revision",
            ),
            (
                "memory_get",
                json!({"ids":[ratio,format!("{ratio}@1")]}),
                "without @revision",
            ),
            (
                "memory_get",
                json!({"id":ratio,"maxBytes":65537}),
                "512 to 65536",
            ),
            ("memory_search", json!({"maxBytes":511}), "512 to 65536"),
            (
                "memory_search",
                json!({"query":"cache","cursor":"cursor"}),
                "omitted/empty",
            ),
            ("memory_search", json!({"query":123}), "/query"),
            ("memory_put", json!({}), "Missing required field"),
            (
                "memory_forget",
                json!({"id":ratio,"expected_revision":"1"}),
                "expected_revision",
            ),
            (
                "memory_get",
                json!({"id":"a".repeat(32)}),
                ".zion/migrations/legacy-id-map.json",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let reply = self.tool(
                &format!("profile-invalid-argument-{index}"),
                tool,
                args,
                &bound,
            );
            self.check(reply["isError"] == true, "known tool refusal");
            let error: Value =
                serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
            self.check(
                error["error"] == "invalid" && error["message"].as_str().unwrap().contains(hint),
                hint,
            );
        }
        for (i, params) in [
            json!({}),
            json!({"name":"unknown"}),
            json!({"name":"memory_get","arguments":[]}),
        ]
        .into_iter()
        .enumerate()
        {
            let error = self.rpc(
                &format!("profile-protocol-error-{i}"),
                &message("tools/call", params, false, 101),
                &bound,
                "claude",
                400,
                None,
            );
            self.check(error["error"]["code"] == -32602, "protocol error");
        }
        let error = self.rpc(
            "profile-modern-refusal",
            &message(
                "tools/call",
                json!({"name":"memory_get","arguments":{"id":format!("{ratio}@1")}}),
                true,
                101,
            ),
            &bound,
            "claude",
            200,
            None,
        );
        self.check(
            error["isError"] == true && error["resultType"] == "complete",
            "modern tool refusal",
        );
        self.check(
            error["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("without @revision"),
            "modern ID syntax hint",
        );

        let mut traced = message("tools/list", json!({}), true, 101);
        traced["params"]["_meta"]["traceparent"] =
            format!("00-{}-0123456789abcdef-01", "0123456789abcdef".repeat(2)).into();
        self.rpc("profile-traced", &traced, &bound, "claude", 200, None);
        traced["params"]["_meta"]["traceparent"] =
            format!("00-{}-0123456789abcdef-01", "0".repeat(32)).into();
        self.rpc(
            "profile-invalid-trace",
            &traced,
            &bound,
            "claude",
            400,
            None,
        );

        let config = self.instance.directory.0.join("stdio.json");
        let mut client = read_json(&self.instance.private.join("claude.json"));
        client["binding"] = bound.clone();
        support::write_json(&config, &client);
        let frames = [
            message(
                "initialize",
                json!({"protocolVersion":"2025-11-25"}),
                false,
                1,
            ),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            message("tools/list", json!({}), false, 2),
            message("server/discover", json!({}), true, 3),
            message("resources/list", json!({}), true, 4),
            message("resources/templates/list", json!({}), true, 5),
            message("resources/read", json!({"uri":overflow_uri}), true, 6),
            message(
                "tools/call",
                json!({"name":"memory_get","arguments":{"ids":[ratio,record],"maxBytes":512}}),
                true,
                7,
            ),
        ];
        let wire = frames
            .iter()
            .map(canonical_string)
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        let output = cli(
            &["mcp", "--config", config.to_str().unwrap()],
            wire.as_bytes(),
        );
        self.check(output.status.success(), "stdio relay exit");
        let responses: Vec<Value> = String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        self.check(
            responses
                .iter()
                .map(|r| r["id"].as_u64().unwrap())
                .collect::<Vec<_>>()
                == (1..=7).collect::<Vec<_>>(),
            "stdio notification and ID parity",
        );
        for (frame, response) in frames
            .iter()
            .filter(|f| f.get("id").is_some())
            .zip(&responses)
        {
            let id = frame["id"].as_i64().unwrap();
            self.push(&format!("stdio-{id}"), response.clone());
            if id <= 6 {
                let http = self.rpc(
                    &format!("stdio-http-{id}"),
                    frame,
                    &bound,
                    "claude",
                    200,
                    None,
                );
                self.check(
                    self.normalize(&response["result"], "") == self.normalize(&http, ""),
                    "stdio HTTP parity",
                );
            } else {
                let (_, stdio) = self.full_link("stdio-overflow-read", &response["result"], &bound);
                self.check(
                    self.normalize(&stdio, "") == self.normalize(&full, ""),
                    "stdio overflow matches HTTP",
                );
            }
        }
    }

    fn command(&mut self, name: &str, args: &[&str], input: &[u8]) -> Value {
        let out = cli(args, input);
        let body = output_json(&out);
        self.push(name, json!([out.status.code().unwrap(), body.clone()]));
        body
    }

    fn worker(&mut self) {
        let root = self.instance.root.to_str().unwrap().to_owned();
        for (name, args) in [
            ("reflect", vec!["reflect"]),
            ("reflect-again", vec!["reflect"]),
            ("status-cli", vec!["status"]),
            ("consolidate-dry-run", vec!["consolidate", "--dry-run"]),
            ("consolidate", vec!["consolidate"]),
            ("collect", vec!["collect"]),
            ("checkpoint", vec!["checkpoint"]),
            ("checkpoint-again", vec!["checkpoint"]),
            ("report-cli", vec!["report", "--days", "3"]),
        ] {
            let mut args = args;
            args.extend(["--instance", root.as_str()]);
            let value = self.command(name, &args, &[]);
            self.check(value.get("error").is_none(), name);
        }
        self.check(
            self.results["checkpoint"][1]["changed"] == true
                && self.results["checkpoint-again"][1]["changed"] == false,
            "checkpoint idempotent",
        );
        // Native import identity includes the source's resolved pathname.
        // Exclusive synthetic path preserves the independent digest check.
        struct Note(PathBuf);
        impl Drop for Note {
            fn drop(&mut self) {
                let _ = fs::remove_file(&self.0);
            }
        }
        let path = PathBuf::from("/tmp/zion-blackbox-public-note.md");
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let note = Note(path);
        file.write_all(
            b"Imported example one.\n\nImported example two with token=not-a-real-token.\n",
        )
        .unwrap();
        drop(file);
        let imported = self.command(
            "import-native",
            &[
                "import-native",
                "--instance",
                &root,
                "--source",
                note.0.to_str().unwrap(),
                "--owner",
                "alice",
                "--provider",
                "codex",
                "--project",
                "example",
                "--machine",
                "host-a",
            ],
            &[],
        );
        self.check(imported["imported_chunks"] == 1, "native import");
        self.command(
            "migrate-dirty",
            &["migrate-instance", "--instance", &root, "--dry-run"],
            &[],
        );
        self.check(
            self.results["migrate-dirty"][0] == 1,
            "dirty migration refused",
        );
        self.command(
            "removed-upgrade-storage",
            &[
                "upgrade-storage",
                "--instance",
                &root,
                "--expected-sequence",
                "0",
            ],
            &[],
        );
        self.command("removed-sdk", &["sdk"], &[]);
        self.command(
            "removed-surface-option",
            &["mcp", "--config", "missing", "--surface", "direct"],
            &[],
        );
        self.command(
            "infer-codex-failure",
            &["infer-codex", "--executable", "false"],
            b"{\"events\":[]}",
        );
        self.command(
            "infer-codex-missing",
            &["infer-codex", "--executable", "/nonexistent/codex"],
            b"{\"events\":[]}",
        );
    }

    fn durable_files(&self) -> BTreeMap<String, Value> {
        fn visit(root: &Path, dir: &Path, found: &mut Vec<PathBuf>) {
            for entry in fs::read_dir(root.join(dir)).unwrap() {
                let entry = entry.unwrap();
                let path = dir.join(entry.file_name());
                if path.starts_with(".git")
                    || path.starts_with(".zion/metrics")
                    || path.starts_with(".zion/reports")
                    || path.extension().is_some_and(|e| e == "lock")
                {
                    continue;
                }
                if entry.file_type().unwrap().is_dir() {
                    visit(root, &path, found);
                } else {
                    found.push(path);
                }
            }
        }
        let mut paths = vec![];
        visit(&self.instance.root, Path::new(""), &mut paths);
        let mut found = BTreeMap::new();
        for path in paths {
            let raw = fs::read(self.instance.root.join(&path)).unwrap();
            let content = if path.starts_with("memories") {
                let source = std::str::from_utf8(&raw).unwrap();
                let (_, rest) = source.split_once("---\n").unwrap();
                let (metadata, body) = rest.split_once("\n---\n").unwrap();
                json!({"metadata":serde_json::from_str::<Value>(metadata).unwrap(),"body":body})
            } else {
                serde_json::from_slice(&raw)
                    .unwrap_or_else(|_| json!(hex(&sha2::Sha256::digest(&raw))))
            };
            let name = if path.starts_with(".zion/consolidations") {
                if path.to_str().unwrap().ends_with("-condense.json") {
                    ".zion/consolidations/<time>-condense.json".into()
                } else {
                    ".zion/consolidations/<time>.json".into()
                }
            } else {
                path.to_str().unwrap().to_owned()
            };
            assert!(
                found.insert(name, self.normalize(&content, "")).is_none(),
                "duplicate normalized file"
            );
        }
        found
    }
}

fn message(method: &str, mut params: Value, modern: bool, id: i64) -> Value {
    if modern {
        params["_meta"] = json!({META_VERSION:MODERN,META_CAPS:{}});
    }
    json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
}

#[test]
fn rust_binary_golden_replay() {
    let mut replay = Replay::new();
    replay.instance.serve();
    replay.scenario();
    replay.mcp_profile();
    replay.instance.stop();
    replay.worker();
    let files = replay.durable_files();
    let transcript = json!({"schema":"zion.blackbox/v1","steps":replay.steps,"files":files});
    let path = repository().join("fixtures/blackbox/transcript.json");
    if std::env::var_os("ZION_RECORD_BLACKBOX").as_deref() == Some(std::ffi::OsStr::new("1")) {
        // This test cannot accept an external instance or live provider.
        fs::write(
            &path,
            serde_json::to_string_pretty(&transcript).unwrap() + "\n",
        )
        .unwrap();
    } else {
        let expected = read_json(&path);
        let expected_steps = expected["steps"].as_array().unwrap();
        let actual_steps = transcript["steps"].as_array().unwrap();
        assert_eq!(
            actual_steps.len(),
            expected_steps.len(),
            "golden step count"
        );
        for (actual, expected) in actual_steps.iter().zip(expected_steps) {
            assert_eq!(actual, expected, "golden response {}", actual[0]);
        }
        let expected_files = expected["files"].as_object().unwrap();
        assert_eq!(
            files.keys().collect::<Vec<_>>(),
            expected_files.keys().collect::<Vec<_>>(),
            "durable file paths"
        );
        for (name, actual) in &files {
            assert_eq!(actual, &expected_files[name], "durable file {name}");
        }
        assert_eq!(transcript["schema"], expected["schema"]);
    }
    println!(
        "blackbox: {} responses, {} durable files, {} direct assertions",
        replay.steps.len(),
        files.len(),
        replay.assertions
    );
}
