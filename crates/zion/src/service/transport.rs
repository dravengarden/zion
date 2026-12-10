//! Bounded HTTP request handling, MCP routing and loopback clients.

use super::Application;
use crate::fs;
use crate::json::{canonical, canonical_string, digest};
use crate::mcp::{self, ProtocolError};
use crate::model::{Principal, Refusal, Result};
use serde_json::{Value, json};
use std::io::{BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const REQUEST_LIMIT: usize = 524_288;
const CONNECTIONS: usize = 32;

/// Request headers, matched case-insensitively.
pub struct HeaderMap(Vec<(String, String)>);

impl HeaderMap {
    fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Both names denote the same session binding. Reject conflicting raw
    /// values, including duplicate headers, instead of choosing a principal
    /// according to header order.
    fn binding_header(&self) -> Result<&str> {
        let mut values = self
            .0
            .iter()
            .filter(|(key, _)| {
                key.eq_ignore_ascii_case("X-Zion-Binding")
                    || key.eq_ignore_ascii_case("X-Matrix-Binding")
            })
            .map(|(_, value)| value.as_str());
        let binding = values.next().unwrap_or_default();
        if values.any(|value| value != binding) {
            return Err(Refusal::new(
                "invalid",
                "Conflicting X-Zion-Binding or X-Matrix-Binding headers; supply one binding",
            ));
        }
        Ok(binding)
    }

    /// Preserve duplicate routing headers for Blitz's mirror validator.
    fn mcp_routing(&self) -> std::result::Result<http::HeaderMap, ProtocolError> {
        let mut headers = http::HeaderMap::new();
        for (key, value) in &self.0 {
            for name in ["mcp-protocol-version", "mcp-method", "mcp-name"] {
                if key.eq_ignore_ascii_case(name) {
                    let value = http::HeaderValue::from_str(value)
                        .map_err(|_| ProtocolError::new(-32020, "Invalid MCP routing header"))?;
                    headers.append(name, value);
                }
            }
        }
        Ok(headers)
    }
}

struct Request {
    method: String,
    path: String,
    headers: HeaderMap,
}

const LINE_LIMIT: usize = 65_536;

fn read_head(reader: &mut BufReader<TcpStream>) -> std::io::Result<Option<Request>> {
    let Some(line) = fs::read_line(reader, LINE_LIMIT)? else {
        return Ok(None);
    };
    let parts: Vec<&str> = line.split_whitespace().collect();
    if parts.len() < 2 || parts.len() > 3 {
        return Ok(None);
    }
    let (method, path) = (parts[0].to_owned(), parts[1].to_owned());
    let mut headers = Vec::new();
    while let Some(line) = fs::read_line(reader, LINE_LIMIT)? {
        if line == "\r\n" || line == "\n" {
            break;
        }
        if headers.len() >= 100 {
            return Ok(None);
        }
        if let Some((key, value)) = line.split_once(':') {
            headers.push((key.trim().to_owned(), value.trim().to_owned()));
        }
    }
    Ok(Some(Request {
        method,
        path,
        headers: HeaderMap(headers),
    }))
}

fn status_text(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Request Entity Too Large",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Unknown",
    }
}

fn reply(stream: &mut TcpStream, status: u16, data: &Value) {
    let body = canonical(data);
    let head = format!(
        "HTTP/1.0 {status} {}\r\nServer: Zion\r\nContent-Type: application/json\r\nContent-Length: {}\r\nCache-Control: no-store\r\n\r\n",
        status_text(status),
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

fn reply_empty(stream: &mut TcpStream, status: u16) {
    let head = format!(
        "HTTP/1.0 {status} {}\r\nServer: Zion\r\nContent-Length: 0\r\n\r\n",
        status_text(status)
    );
    let _ = stream.write_all(head.as_bytes());
}

/// The authority part of an Origin URL, as urlparse().netloc.
fn netloc(origin: &str) -> &str {
    let rest = origin.split_once("://").map_or("", |(_, rest)| rest);
    rest.split(['/', '?', '#']).next().unwrap_or_default()
}

/// What a POST handler answers: a JSON status and body, or an empty 202.
enum Answer {
    Json(u16, Value),
    Accepted,
}

fn handle_post(
    application: &Application,
    request: &Request,
    reader: &mut BufReader<TcpStream>,
) -> Answer {
    match post(application, request, reader) {
        Ok(answer) => answer,
        Err(error) => Answer::Json(error.status, error.body()),
    }
}

fn post(
    application: &Application,
    request: &Request,
    reader: &mut BufReader<TcpStream>,
) -> Result<Answer> {
    let headers = &request.headers;
    if let Some(origin) = headers.get("Origin")
        && Some(netloc(origin)) != headers.get("Host")
    {
        return Err(Refusal::with_status(
            "origin",
            "Foreign browser origins are not accepted",
            403,
        ));
    }
    let authorization = headers.get("Authorization").unwrap_or_default();
    let Some(token) = authorization.strip_prefix("Bearer ") else {
        return Err(Refusal::with_status(
            "unauthorized",
            "Zion authentication required",
            401,
        ));
    };
    let principal = application.authenticate(token)?;
    let content_type = headers
        .get("Content-Type")
        .map(|value| {
            value
                .split(';')
                .next()
                .unwrap_or_default()
                .trim()
                .to_ascii_lowercase()
        })
        .unwrap_or_else(|| "text/plain".into());
    if headers
        .get("Transfer-Encoding")
        .is_some_and(|v| !v.is_empty())
        || content_type != "application/json"
    {
        return Err(Refusal::new("invalid", "Expected bounded JSON request"));
    }
    let length: i64 = match headers.get("Content-Length") {
        None => -1,
        Some(value) => value.trim().parse().map_err(|_| fs::shape())?,
    };
    if !(1..=REQUEST_LIMIT as i64).contains(&length) {
        return Err(Refusal::with_status(
            "capacity",
            "Invalid request length",
            413,
        ));
    }
    let path = request.path.as_str();
    let is_mcp = matches!(path, "/mcp" | "/mcp/direct");
    if (!path.starts_with("/v1/") && !is_mcp) || path.contains('?') {
        return Err(Refusal::with_status("not_found", "Unknown API path", 404));
    }
    let mut raw = vec![0; length as usize];
    reader
        .read_exact(&mut raw)
        .map_err(|_| Refusal::new("invalid", "Incomplete request"))?;
    let data: Value = match serde_json::from_slice(&raw) {
        Ok(data) => data,
        Err(_) if is_mcp => {
            return Ok(Answer::Json(
                400,
                ProtocolError::new(-32700, "Invalid JSON").response(None),
            ));
        }
        Err(_) => return Err(fs::shape()),
    };
    if is_mcp {
        return mcp_request(application, principal, headers, &data);
    }
    // /v1/ still takes its binding from the JSON body, but ambiguous
    // binding headers must not be accepted on either HTTP surface.
    headers.binding_header()?;
    Ok(Answer::Json(
        200,
        application.dispatch(principal, &path[4..], &data)?,
    ))
}

fn mcp_request(
    application: &Application,
    principal: &Principal,
    headers: &HeaderMap,
    message: &Value,
) -> Result<Answer> {
    let encoded = headers.binding_header()?;
    if encoded.len() > 2048 {
        return Err(Refusal::new("scope", "MCP binding exceeded limit"));
    }
    let binding: Value = serde_json::from_str(encoded).map_err(|_| fs::shape())?;
    let bound = principal.bind(Some(&binding))?;
    // Include the whole authenticated authorization context, not caller-
    // supplied owner/provider fields or metadata. The ephemeral store is
    // shared by both HTTP aliases and by the stdio bridge.
    let principal_key = digest(&json!([bound, principal.projects, principal.admin]));
    let client = mcp::Session {
        store: &application.store,
        raw_binding: &binding,
        binding: &bound,
        principal_key: &principal_key,
        call: &|action, payload| {
            application.dispatch(
                principal,
                action,
                &json!({"binding": binding, "payload": payload}),
            )
        },
    };
    let started = Instant::now();
    let id = message.get("id");
    let mut traced = false;
    let answer = match headers
        .mcp_routing()
        .and_then(|h| mcp::validate(message, Some(&h)))
    {
        Err(error) => Answer::Json(error.status, error.response(id)),
        Ok(validated) => {
            traced = validated.traced;
            match id {
                // Legacy notifications are acknowledged. Direct writes have
                // a durable commit point; a cancellation cannot undo it.
                None => Answer::Accepted,
                Some(id) => match application.mcp.dispatch(&client, message, &validated) {
                    Ok(result) => {
                        Answer::Json(200, json!({"jsonrpc": "2.0", "id": id, "result": result}))
                    }
                    Err(error) => Answer::Json(error.status, error.response(Some(id))),
                },
            }
        }
    };
    let outcome = match &answer {
        Answer::Accepted => "ok".to_owned(),
        Answer::Json(status, body) => match status {
            200 if body.pointer("/result/isError") == Some(&Value::Bool(true)) => {
                // The refusal is produced locally; only its closed-vocabulary
                // code can enter metrics, not its text or tool arguments.
                body.pointer("/result/content/0/text")
                    .and_then(Value::as_str)
                    .and_then(|text| serde_json::from_str::<Value>(text).ok())
                    .and_then(|error| error["error"].as_str().map(str::to_owned))
                    .unwrap_or_else(|| "unavailable".into())
            }
            200 => "ok".into(),
            400 => "invalid".into(),
            401 | 403 => "scope".into(),
            404 => "not_found".into(),
            413 | 429 => "capacity".into(),
            _ => "unavailable".into(),
        },
    };
    application.store.metrics.record_mcp(
        &bound,
        message["method"].as_str().unwrap_or_default(),
        message.pointer("/params/name").and_then(Value::as_str),
        &outcome,
        started.elapsed(),
        traced,
    );
    Ok(answer)
}

fn connection(application: &Application, stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let Ok(clone) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(clone);
    let mut stream = stream;
    let Ok(Some(request)) = read_head(&mut reader) else {
        return;
    };
    match request.method.as_str() {
        "GET" => match request.path.as_str() {
            "/healthz" => reply(
                &mut stream,
                200,
                &json!({"ready": true, "version": crate::VERSION}),
            ),
            "/mcp" | "/mcp/direct" => {
                reply(&mut stream, 405, &json!({"error": "method_not_allowed"}))
            }
            _ => reply(&mut stream, 404, &json!({"error": "not_found"})),
        },
        "DELETE" => reply(&mut stream, 405, &json!({"error": "method_not_allowed"})),
        "POST" => match handle_post(application, &request, &mut reader) {
            Answer::Json(status, body) => reply(&mut stream, status, &body),
            Answer::Accepted => reply_empty(&mut stream, 202),
        },
        _ => reply(&mut stream, 501, &json!({"error": "unsupported_method"})),
    }
}

/// `serve()`: the loopback HTTP listener with at most 32 concurrent requests.
pub fn serve(application: Arc<Application>, bind: &str, port: u16) -> Result<()> {
    if !matches!(bind, "127.0.0.1" | "localhost") {
        return Err(Refusal::new(
            "config",
            "This release serves loopback only; terminate TLS in front of it for remote clients",
        ));
    }
    let listener = TcpListener::bind((bind, port))?;
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        if active.fetch_add(1, Ordering::SeqCst) >= CONNECTIONS {
            active.fetch_sub(1, Ordering::SeqCst);
            drop(stream);
            continue;
        }
        let application = application.clone();
        let active = active.clone();
        std::thread::spawn(move || {
            connection(&application, stream);
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
    Ok(())
}

/// A loopback HTTP client of one Zion instance.
pub struct Client {
    endpoint: (String, u16),
    token: String,
    pub binding: Value,
}

impl Client {
    pub fn new(configuration: &Value, binding: Option<Value>) -> Result<Self> {
        let config = || Refusal::new("config", "Invalid Zion endpoint");
        let endpoint = configuration["endpoint"]
            .as_str()
            .ok_or_else(config)?
            .trim_end_matches('/');
        let Some(rest) = endpoint.strip_prefix("http://") else {
            return Err(Refusal::new(
                "config",
                "This release connects to loopback HTTP endpoints only",
            ));
        };
        if rest.contains(['@', '?', '#', '/']) {
            return Err(config());
        }
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) => (host, port.parse().map_err(|_| config())?),
            None => (rest, 80),
        };
        if !matches!(host, "127.0.0.1" | "localhost" | "[::1]") {
            return Err(Refusal::new(
                "config",
                "Non-loopback endpoints require HTTPS",
            ));
        }
        let host = if host == "[::1]" { "::1" } else { host };
        Ok(Self {
            endpoint: (host.to_owned(), port),
            token: configuration["token"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            binding: binding
                .unwrap_or_else(|| configuration.get("binding").cloned().unwrap_or(Value::Null)),
        })
    }

    pub fn call(&self, action: &str, payload: Value) -> Result<Value> {
        let unavailable = || Refusal::with_status("unavailable", "Zion service unavailable", 503);
        let body = canonical(&json!({"binding": self.binding, "payload": payload}));
        let mut stream = TcpStream::connect((self.endpoint.0.as_str(), self.endpoint.1))
            .map_err(|_| unavailable())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        let head = format!(
            "POST /v1/{action} HTTP/1.0\r\nHost: {}:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
            self.endpoint.0,
            self.endpoint.1,
            self.token,
            body.len()
        );
        stream
            .write_all(head.as_bytes())
            .map_err(|_| unavailable())?;
        stream.write_all(&body).map_err(|_| unavailable())?;
        let mut response = Vec::new();
        stream
            .take(REQUEST_LIMIT as u64 + 65_536)
            .read_to_end(&mut response)
            .map_err(|_| unavailable())?;
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(unavailable)?;
        let head = String::from_utf8_lossy(&response[..split]);
        let status: u16 = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(unavailable)?;
        let body = &response[split + 4..];
        if body.len() > REQUEST_LIMIT {
            return Err(Refusal::with_status(
                "capacity",
                "Zion response exceeded limit",
                502,
            ));
        }
        if status == 200 {
            return serde_json::from_slice(body).map_err(|_| fs::shape());
        }
        match serde_json::from_slice::<Value>(&body[..body.len().min(8192)]) {
            Ok(detail) => Err(Refusal::with_status(
                detail["error"].as_str().unwrap_or("remote"),
                detail["message"].as_str().unwrap_or("Zion refused"),
                status,
            )),
            Err(_) => Err(Refusal::with_status(
                "remote",
                "Zion refused the request",
                status,
            )),
        }
    }

    /// Post a newline-delimited stdio request to the unified HTTP endpoint.
    /// Returns None only for HTTP 202 notifications.
    pub fn post_mcp(&self, message: &Value, modern: bool) -> Result<Option<Value>> {
        let unavailable = || Refusal::with_status("unavailable", "Zion service unavailable", 503);
        let body = canonical(message);
        let binding = canonical_string(&self.binding);
        let mut stream = TcpStream::connect((self.endpoint.0.as_str(), self.endpoint.1))
            .map_err(|_| unavailable())?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(65)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
        // Mirror the primary binding under the legacy name during rollout so
        // the same client can still talk to a pinned Matrix server.
        let mut head = format!(
            "POST /mcp HTTP/1.0\r\nHost: {}:{}\r\nAuthorization: Bearer {}\r\nX-Zion-Binding: {binding}\r\nX-Matrix-Binding: {binding}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            self.endpoint.0,
            self.endpoint.1,
            self.token,
            body.len()
        );
        if modern {
            let headers = blitz_discovery::RoutingHeaders::for_request(message)
                .and_then(|routing| routing.to_http())
                .map_err(|_| Refusal::new("invalid", "Invalid MCP routing metadata"))?;
            for (name, value) in &headers {
                let value = value
                    .to_str()
                    .map_err(|_| Refusal::new("invalid", "Invalid MCP routing header"))?;
                head.push_str(&format!("{}: {value}\r\n", name.as_str()));
            }
        }
        head.push_str("\r\n");
        stream
            .write_all(head.as_bytes())
            .map_err(|_| unavailable())?;
        stream.write_all(&body).map_err(|_| unavailable())?;
        let mut response = Vec::new();
        stream
            .take(mcp::RESPONSE_LIMIT as u64 + 65_536)
            .read_to_end(&mut response)
            .map_err(|_| unavailable())?;
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(unavailable)?;
        let head = String::from_utf8_lossy(&response[..split]);
        let status: u16 = head
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(unavailable)?;
        let body = &response[split + 4..];
        if body.len() > mcp::RESPONSE_LIMIT {
            return Err(Refusal::with_status(
                "capacity",
                "Zion response exceeded limit",
                502,
            ));
        }
        if status == 202 {
            return Ok(None);
        }
        if let Ok(parsed) = serde_json::from_slice::<Value>(body)
            && parsed.get("jsonrpc") == Some(&json!("2.0"))
        {
            return Ok(Some(parsed));
        }
        match serde_json::from_slice::<Value>(&body[..body.len().min(8192)]) {
            Ok(detail) => Err(Refusal::with_status(
                detail["error"].as_str().unwrap_or("remote"),
                detail["message"].as_str().unwrap_or("Zion refused"),
                status,
            )),
            Err(_) => Err(Refusal::with_status(
                "remote",
                "Zion refused the request",
                status,
            )),
        }
    }
}

#[cfg(test)]
mod tests;
