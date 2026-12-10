//! Explicit file inputs, private disposable instances, and new-only reports.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use zion_memory::{
    fs as durable,
    json::{canonical, digest, hex},
    service::Client,
};

#[derive(Debug)]
pub struct Error(String);
impl Error {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
pub fn fail<T>(message: &str) -> Result<T> {
    Err(Error::new(message).into())
}

pub struct Args {
    options: BTreeMap<String, Vec<String>>,
    flags: Vec<String>,
}
impl Args {
    pub fn parse(mut args: impl Iterator<Item = String>) -> Result<Self> {
        let mut parsed = Self {
            options: BTreeMap::new(),
            flags: vec![],
        };
        while let Some(arg) = args.next() {
            let key = arg
                .strip_prefix("--")
                .ok_or_else(|| Error::new("Expected a named --option"))?;
            if matches!(key, "dry-run" | "check") {
                parsed.flags.push(key.into());
            } else {
                let value = args
                    .next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| Error::new("Missing option value"))?;
                parsed
                    .options
                    .entry(key.to_owned())
                    .or_default()
                    .push(value);
            }
        }
        Ok(parsed)
    }
    pub fn validate(&self, options: &[&str], flags: &[&str]) -> Result<()> {
        if self.options.keys().any(|k| !options.contains(&k.as_str()))
            || self.flags.iter().any(|k| !flags.contains(&k.as_str()))
        {
            return fail("Unknown option for this command");
        }
        Ok(())
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.options
            .get(key)
            .and_then(|v| v.last())
            .map(String::as_str)
    }
    pub fn require(&self, key: &str) -> Result<&str> {
        self.get(key)
            .ok_or_else(|| Error::new(format!("Missing --{key}")).into())
    }
    pub fn many(&self, key: &str) -> Result<Vec<PathBuf>> {
        let values = self
            .options
            .get(key)
            .ok_or_else(|| Error::new(format!("Missing --{key}")))?;
        Ok(values.iter().map(PathBuf::from).collect())
    }
    pub fn strings(&self, key: &str) -> Vec<String> {
        self.options.get(key).cloned().unwrap_or_default()
    }
    pub fn flag(&self, key: &str) -> bool {
        self.flags.iter().any(|k| k == key)
    }
    pub fn count(&self, key: &str, default: usize) -> Result<usize> {
        self.get(key)
            .map_or(Ok(default), |v| v.parse::<usize>().map_err(Into::into))
    }
    pub fn binary(&self) -> Result<PathBuf> {
        let path = if let Some(path) = self.get("zion") {
            PathBuf::from(path)
        } else {
            std::env::current_exe()?
                .parent()
                .ok_or_else(|| Error::new("Supply --zion release binary"))?
                .join("zion")
        };
        let binary = path.canonicalize()?;
        if !binary.is_file() {
            return fail("Select a Zion executable");
        }
        Ok(binary)
    }
}

pub fn text(value: &Value) -> Result<&str> {
    value
        .as_str()
        .ok_or_else(|| Error::new("Invalid input JSON field").into())
}
pub fn read_json(path: &Path) -> Result<Value> {
    if !fs::symlink_metadata(path)?.is_file() {
        return fail("Input must be a regular nonsymlink file");
    }
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
pub fn sha(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}
pub fn private_write(path: &Path, value: &Value) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(&canonical(value))?;
    file.write_all(b"\n")?;
    file.sync_all()?;
    Ok(())
}
pub fn report(path: &str, value: &Value) -> Result<()> {
    private_write(Path::new(path), value)?;
    Ok(())
}
pub fn print(value: &Value) {
    println!("{}", zion_memory::json::canonical_string(value));
}

pub fn json_paths(dir: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = vec![];
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|s| s == "json")
            && !path.file_name().unwrap().to_string_lossy().starts_with('.')
        {
            if !entry.file_type()?.is_file() {
                return fail("Dataset input must contain regular JSON files");
            }
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

pub fn unique_values(dirs: &[PathBuf]) -> Result<Vec<Value>> {
    let mut values: BTreeMap<String, Value> = BTreeMap::new();
    for dir in dirs {
        for path in json_paths(dir)? {
            let value = read_json(&path)?;
            let id = text(&value["id"])?;
            if let Some(previous) = values.get(id) {
                if previous != &value {
                    return fail("Frozen inputs contain conflicting duplicate IDs");
                }
            } else {
                values.insert(id.to_owned(), value);
            }
        }
    }
    Ok(values.into_values().collect())
}

pub fn journal_times(dir: &Path) -> Result<Vec<(i64, usize)>> {
    let mut times = vec![];
    for (index, path) in json_paths(dir)?.into_iter().enumerate() {
        let sequence = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.split_once('-'))
            .and_then(|(n, _)| n.parse::<usize>().ok())
            .ok_or_else(|| Error::new("Invalid journal filename"))?;
        if sequence != index + 1 {
            return fail("Discontinuous frozen journal");
        }
        let entry = read_json(&path)?;
        if entry["schema"] != zion_memory::store::STORAGE_SCHEMA {
            return fail("Use migrated current-format journal data");
        }
        let records = entry["records"]
            .as_array()
            .ok_or_else(|| Error::new("Invalid journal records"))?;
        let mut at = None;
        for record in records {
            let instant = zion_memory::model::timestamp(text(&record["updated_at"])?)?;
            at = Some(at.map_or(instant, |prior: i64| prior.max(instant)));
        }
        // Empty scoped receipts have no record clock. They affect no knowledge.
        if let Some(at) = at {
            times.push((at, sequence));
        }
    }
    Ok(times)
}
pub fn sequence_before(times: &[(i64, usize)], moment: i64) -> usize {
    times
        .iter()
        .filter(|(at, _)| *at < moment)
        .map(|(_, n)| *n)
        .max()
        .unwrap_or(0)
}

pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new() -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("zion-evaluation-{}", durable::random_hex(12)));
        durable::private_directory(&dir)?;
        Ok(Self(dir))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub struct Instance {
    _temp: TempDir,
    pub root: PathBuf,
    pub private: PathBuf,
    binary: PathBuf,
    port: u16,
    server: Option<Child>,
}
impl Instance {
    pub fn new(binary: PathBuf, owner: &str, runtime: &str, projects: &[String]) -> Result<Self> {
        if projects.is_empty() {
            return fail("Need at least one project");
        }
        let temp = TempDir::new()?;
        let root = temp.0.join("instance");
        let port = TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port();
        let mut command = Command::new(&binary);
        command.args(["init", "--instance"]).arg(&root).args([
            "--owner",
            owner,
            "--runtime",
            runtime,
            "--port",
            &port.to_string(),
        ]);
        for project in projects {
            command.args(["--project", project]);
        }
        let output = command.output()?;
        if !output.status.success() {
            return fail("Disposable instance initialization failed");
        }
        Ok(Self {
            _temp: temp,
            private: root.join(".zion"),
            root,
            binary,
            port,
            server: None,
        })
    }
    pub fn settings(&self, changes: Value) -> Result<()> {
        let path = self.root.join("instance.json");
        let mut manifest = read_json(&path)?;
        manifest
            .as_object_mut()
            .ok_or_else(|| Error::new("Invalid manifest"))?
            .extend(
                changes
                    .as_object()
                    .ok_or_else(|| Error::new("Invalid settings"))?
                    .clone(),
            );
        durable::atomic(&path, &canonical(&manifest))?;
        Ok(())
    }
    pub fn cli(&self, action: &str, rest: &[&str]) -> Result<Value> {
        let output = Command::new(&self.binary)
            .args([action, "--instance"])
            .arg(&self.root)
            .args(rest)
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            return fail("Disposable Zion command refused");
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    }
    pub fn serve(&mut self) -> Result<()> {
        self.stop()?;
        self.server = Some(
            Command::new(&self.binary)
                .args(["serve", "--instance"])
                .arg(&self.root)
                .args(["--port", &self.port.to_string()])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?,
        );
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if self.server.as_mut().unwrap().try_wait()?.is_some() {
                return fail("Disposable Zion server exited");
            }
            if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                break;
            }
            if Instant::now() >= deadline {
                return fail("Disposable Zion server did not start");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(())
    }
    pub fn stop(&mut self) -> Result<()> {
        if let Some(mut child) = self.server.take() {
            let _ = child.kill();
            child.wait()?;
        }
        Ok(())
    }
    pub fn client(&self, provider: &str, binding: &Value) -> Result<Client> {
        if !zion_memory::model::CLIENT_PROVIDERS.contains(&provider) {
            return fail("Invalid enrolled provider");
        }
        let config = read_json(&self.private.join(format!("{provider}.json")))?;
        Ok(Client::new(&config, Some(binding.clone()))?)
    }
    pub fn call(
        &self,
        provider: &str,
        binding: &Value,
        operation: &str,
        payload: Value,
    ) -> Result<Value> {
        Ok(self.client(provider, binding)?.call(operation, payload)?)
    }
}
impl Drop for Instance {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

pub fn driver(value: &Value) -> Result<Vec<String>> {
    let argv = value
        .as_array()
        .ok_or_else(|| Error::new("Driver must be an explicit JSON argv array"))?;
    let values = argv
        .iter()
        .map(|v| text(v).map(str::to_owned))
        .collect::<Result<Vec<_>>>()?;
    if values.is_empty() || values.iter().any(String::is_empty) {
        return fail("Driver argv cannot be empty");
    }
    Ok(values)
}
pub fn driver_digest(argv: &[String]) -> String {
    digest(&json!(argv))
}
