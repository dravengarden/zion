#![allow(dead_code)] // Each integration suite uses a different subset.

use serde_json::{Value, json};
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant};
use zion_memory::json::{canonical, canonical_string};

pub const BIN: &str = env!("CARGO_BIN_EXE_zion");
pub const DRIVER: &str = env!("CARGO_BIN_EXE_zion-fixture-driver");

pub fn repository() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("zion-{tag}-{}", zion_memory::fs::random_hex(12)));
        zion_memory::fs::private_directory(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

pub fn write_json(path: &Path, value: &Value) {
    zion_memory::fs::atomic(path, &canonical(value)).unwrap();
}

pub fn lines(path: &Path) -> Vec<Value> {
    fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

pub fn cli(args: &[&str], input: &[u8]) -> Output {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .env_remove("ZION_SESSION_BINDING")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = input.to_vec();
    let writer = thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let output = child.wait_with_output().unwrap();
    writer.join().unwrap();
    output
}

pub fn output_json(output: &Output) -> Value {
    let raw = if output.stdout.is_empty() {
        &output.stderr
    } else {
        &output.stdout
    };
    if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(raw)
            .unwrap_or_else(|_| String::from_utf8_lossy(raw).into_owned().into())
    }
}

pub fn ok(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output_json(&output)
}

pub fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@localhost",
            "-C",
        ])
        .arg(root)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

pub fn checkpoint_base(root: &Path) {
    git(root, &["init", "-q", "-b", "main"]);
    git(root, &["add", "-A", "--", "."]);
    git(root, &["commit", "-qm", "Synthetic fixture"]);
}

pub fn binding(project: &str, session: &str) -> Value {
    json!({"project":project, "machine":"host-a", "session":session})
}

pub fn free_port() -> u16 {
    TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

pub struct Instance {
    pub directory: TempDir,
    pub root: PathBuf,
    pub private: PathBuf,
    pub port: u16,
    tokens: Value,
    server: Option<Child>,
}

impl Instance {
    pub fn new(tag: &str, projects: &[&str]) -> Self {
        let directory = TempDir::new(tag);
        let root = directory.0.join("instance");
        let port = free_port();
        let port_string = port.to_string();
        let mut args = vec![
            "init",
            "--instance",
            root.to_str().unwrap(),
            "--owner",
            "alice",
            "--port",
            &port_string,
        ];
        for project in projects {
            args.extend(["--project", project]);
        }
        ok(cli(&args, &[]));
        let private = root.join(".zion");
        let mut access = read_json(&private.join("access.json"));
        let mut tokens = serde_json::Map::new();
        // Never put random or real credentials in a golden fixture.
        for client in access["clients"].as_array_mut().unwrap() {
            let provider = client["provider"].as_str().unwrap().to_owned();
            let token = format!("synthetic-fixture-credential-for-{provider}-only");
            tokens.insert(provider.clone(), token.clone().into());
            client["token"] = token.clone().into();
            let path = private.join(format!("{provider}.json"));
            let mut config = read_json(&path);
            config["token"] = token.into();
            write_json(&path, &config);
        }
        write_json(&private.join("access.json"), &access);
        Self {
            directory,
            root,
            private,
            port,
            tokens: Value::Object(tokens),
            server: None,
        }
    }

    pub fn settings(&self, changes: Value) {
        let path = self.root.join("instance.json");
        let mut settings = read_json(&path);
        settings
            .as_object_mut()
            .unwrap()
            .extend(changes.as_object().unwrap().clone());
        write_json(&path, &settings);
    }

    pub fn cli_raw(&self, action: &str, rest: &[&str]) -> Output {
        let mut args = vec![action, "--instance", self.root.to_str().unwrap()];
        args.extend(rest);
        cli(&args, &[])
    }

    pub fn cli(&self, action: &str, rest: &[&str]) -> Value {
        ok(self.cli_raw(action, rest))
    }

    pub fn serve(&mut self) {
        assert!(self.server.is_none());
        self.server = Some(
            Command::new(BIN)
                .args([
                    "serve",
                    "--instance",
                    self.root.to_str().unwrap(),
                    "--port",
                    &self.port.to_string(),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                break;
            }
            assert!(
                self.server.as_mut().unwrap().try_wait().unwrap().is_none(),
                "fixture server exited"
            );
            assert!(
                Instant::now() < deadline,
                "fixture server did not become ready"
            );
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(self.request("GET", "/healthz", &[], "operator", &[]).0, 200);
    }

    pub fn stop(&mut self) {
        if let Some(mut child) = self.server.take() {
            let _ = child.kill();
            child.wait().unwrap();
        }
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: &[u8],
        provider: &str,
        headers: &[(&str, &str)],
    ) -> (u16, Value) {
        let authorization = format!("Bearer {}", self.tokens[provider].as_str().unwrap());
        let mut merged = vec![
            ("Authorization", authorization.as_str()),
            ("Content-Type", "application/json"),
        ];
        for (name, value) in headers {
            merged.retain(|(existing, _)| !existing.eq_ignore_ascii_case(name));
            merged.push((name, value));
        }
        let mut wire = format!(
            "{method} {path} HTTP/1.0\r\nHost: 127.0.0.1:{}\r\nContent-Length: {}\r\n",
            self.port,
            body.len()
        )
        .into_bytes();
        for (name, value) in merged {
            write!(wire, "{name}: {value}\r\n").unwrap();
        }
        wire.extend_from_slice(b"\r\n");
        wire.extend_from_slice(body);
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(15)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        stream.write_all(&wire).unwrap();
        let mut response = Vec::new();
        if let Err(error) = stream.read_to_end(&mut response) {
            // A server rejecting an invalid request may close with unread input.
            assert!(
                error.kind() == std::io::ErrorKind::ConnectionReset && !response.is_empty(),
                "{error}"
            );
        }
        let split = response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("complete HTTP headers");
        let head = std::str::from_utf8(&response[..split]).unwrap();
        let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        let raw = &response[split + 4..];
        let body = if raw.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(raw).unwrap()
        };
        (status, body)
    }

    pub fn post(
        &self,
        path: &str,
        body: &Value,
        provider: &str,
        headers: &[(&str, &str)],
    ) -> (u16, Value) {
        self.request("POST", path, &canonical(body), provider, headers)
    }

    pub fn call_raw(
        &self,
        action: &str,
        payload: Value,
        bound: &Value,
        provider: &str,
    ) -> (u16, Value) {
        self.post(
            &format!("/v1/{action}"),
            &json!({"binding":bound,"payload":payload}),
            provider,
            &[],
        )
    }

    pub fn call(&self, action: &str, payload: Value, bound: &Value, provider: &str) -> Value {
        let (status, value) = self.call_raw(action, payload, bound, provider);
        assert_eq!(status, 200, "{action}: {value}");
        value
    }

    pub fn rpc(
        &self,
        message: &Value,
        bound: &Value,
        provider: &str,
        extra: &[(&str, &str)],
    ) -> (u16, Value) {
        let binding = canonical_string(bound);
        let mut headers = vec![("X-Zion-Binding", binding.as_str())];
        headers.extend(extra);
        self.post("/mcp", message, provider, &headers)
    }

    pub fn tool(&self, name: &str, args: Value, bound: &Value, provider: &str) -> Value {
        let (status, response) = self.rpc(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":name,"arguments":args}}),bound,provider,&[]);
        assert_eq!(status, 200, "{response}");
        response["result"].clone()
    }

    pub fn seed(&self, topic: &str, body: &str, bound: &Value, extra: Value) -> Value {
        let observed = self.call(
            "observe",
            json!({"turn":topic,"events":[{"id":"e0","role":"user","text":body}],"learn":false}),
            bound,
            "codex",
        );
        let mut request = json!({"operation":format!("seed-{topic}"),"scope":"project","topic":topic,"kind":"fact","title":topic,"body":body,"expected_revision":0,
            "sources":[{"event":observed["events"][0],"quote":body}]});
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.call("put", request, bound, "codex")
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        self.stop();
    }
}
