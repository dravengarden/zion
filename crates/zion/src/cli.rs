//! Operator, client and worker entrypoints, with the Python release's commands
//! and options so service units and extractor argv only change their executable.

use crate::adapters::{configuration, hook, mcp};
use crate::consolidation::{CONDENSE_LIMIT, consolidate, consolidation_due, require_extractor};
use crate::fs::{self, atomic, load};
use crate::json::{as_int, canonical, canonical_string};
use crate::migration::import_native;
use crate::model::{Refusal, Result, identity};
use crate::reflection::{
    BATCH_BYTES, DRIVER_DEADLINE, NATIVE_TIMEOUT, Settings, infer_codex, reflect,
};
use crate::retrieval::POLICY as RETRIEVAL_POLICY;
use crate::service::{Application, Client, serve};
use crate::store::{Archive, Store};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const DEFAULT_RUNTIME: &str = "local";

const USAGE: &str = "usage: zion {init,serve,upgrade-storage,status,checkpoint,reflect,work,collect,report,feedback,consolidate,call,mcp,hook,infer-codex,import-native,version} [options]";

/// Parsed `--name value` options, repeated ones in order, and positionals.
struct Arguments {
    options: HashMap<String, Vec<String>>,
    flags: Vec<String>,
    positional: Vec<String>,
}

const FLAGS: [&str; 3] = ["--push", "--dry-run", "--activate"];

impl Arguments {
    fn parse(values: &[String]) -> std::result::Result<Self, String> {
        let mut parsed = Self {
            options: HashMap::new(),
            flags: Vec::new(),
            positional: Vec::new(),
        };
        let mut index = 0;
        while index < values.len() {
            let value = &values[index];
            if FLAGS.contains(&value.as_str()) {
                parsed.flags.push(value.clone());
            } else if let Some(name) = value.strip_prefix("--") {
                let (name, inline) = match name.split_once('=') {
                    Some((name, inline)) => (name, Some(inline.to_owned())),
                    None => (name, None),
                };
                let argument = match inline {
                    Some(inline) => inline,
                    None => {
                        index += 1;
                        values
                            .get(index)
                            .cloned()
                            .ok_or_else(|| format!("argument --{name}: expected one argument"))?
                    }
                };
                parsed
                    .options
                    .entry(name.to_owned())
                    .or_default()
                    .push(argument);
            } else {
                parsed.positional.push(value.clone());
            }
            index += 1;
        }
        Ok(parsed)
    }

    fn get(&self, name: &str) -> Option<&str> {
        self.options
            .get(name)
            .and_then(|values| values.last())
            .map(String::as_str)
    }

    fn require(&self, name: &str) -> std::result::Result<&str, String> {
        self.get(name)
            .ok_or_else(|| format!("the following arguments are required: --{name}"))
    }

    fn all(&self, name: &str) -> Vec<String> {
        self.options.get(name).cloned().unwrap_or_default()
    }

    fn flag(&self, name: &str) -> bool {
        self.flags.iter().any(|f| f == name)
    }

    fn number(&self, name: &str, default: i64) -> std::result::Result<i64, String> {
        match self.get(name) {
            Some(value) => value
                .parse()
                .map_err(|_| format!("argument --{name}: invalid int value: '{value}'")),
            None => Ok(default),
        }
    }
}

fn instance(arguments: &Arguments) -> std::result::Result<PathBuf, String> {
    arguments.require("instance").map(PathBuf::from)
}

/// `initialize()`: create a new instance with operator, Codex and Claude grants.
fn initialize(
    root: &Path,
    owner: &str,
    projects: &[String],
    port: i64,
    runtime: &str,
    machine: &str,
) -> Result<Value> {
    let owner = identity(Some(&json!(owner)), "owner")?.to_owned();
    let runtime = identity(Some(&json!(runtime)), "runtime")?.to_owned();
    let machine = identity(Some(&json!(machine)), "machine")?.to_owned();
    for project in projects {
        identity(Some(&json!(project)), "project")?;
    }
    let store = Store::open(root)?;
    let _locked = store.lock()?;
    let root = store.root.clone();
    if fs::exists(&root.join("instance.json")) || fs::exists(&store.private.join("access.json")) {
        return Err(Refusal::with_status(
            "exists",
            "Instance already exists; initialization never replaces it",
            409,
        ));
    }
    let instance = json!({
        "schema": 1,
        "instance": root.file_name().unwrap_or_default().to_string_lossy(),
        "product_version": crate::VERSION,
        "storage_schema": 2,
        "api_version": 1,
        "projects": projects,
        "retrieval_policy": RETRIEVAL_POLICY,
        "extraction_policy": crate::reflection::POLICY,
        "checkpoint_seconds": 900,
        "push": false,
        "extractor": [],
        "raw_retention_days": 14,
    });
    let mut bytes = canonical(&instance);
    bytes.push(b'\n');
    atomic(&root.join("instance.json"), &bytes)?;
    atomic(&root.join(".gitignore"), b".zion/\n.matrix/\n*.tmp\n")?;
    let mut clients = Vec::new();
    for provider in ["operator", "codex", "claude"] {
        let token = fs::random_hex(32);
        clients.push(json!({
            "owner": owner,
            "provider": provider,
            "runtime": runtime,
            "projects": projects,
            "admin": provider == "operator",
            "token": token,
        }));
        let config = json!({
            "schema": 1,
            "endpoint": format!("http://127.0.0.1:{port}"),
            "token": token,
            "binding": {"project": projects[0], "machine": machine, "session": "operator"},
            "state_dir": store.private.join("clients").join(provider).to_string_lossy(),
            "transcript_roots": [],
        });
        atomic(
            &store.private.join(format!("{provider}.json")),
            &canonical(&config),
        )?;
    }
    atomic(
        &store.private.join("access.json"),
        &canonical(&json!({"schema": 1, "clients": clients})),
    )?;
    Ok(json!({
        "instance": root.to_string_lossy(),
        "configuration": root.join("instance.json").to_string_lossy(),
        "credentials_directory": store.private.to_string_lossy(),
    }))
}

/// An import uses the enrolled runtime when it is unambiguous. In
/// particular this preserves the binding (and its operation fingerprint)
/// when retrying an import against an existing instance. An offline import
/// without enrollment can supply its original runtime explicitly.
fn import_runtime(store: &Store, binding: &Value, requested: Option<&str>) -> Result<String> {
    if let Some(runtime) = requested {
        return identity(Some(&json!(runtime)), "runtime").map(str::to_owned);
    }
    let path = store.private.join("access.json");
    if fs::exists(&path) {
        let access = load(&path)?;
        let mut runtime: Option<&str> = None;
        for client in access["clients"].as_array().into_iter().flatten() {
            if client["owner"] == binding["owner"] && client["provider"] == binding["provider"] {
                let found = identity(client.get("runtime"), "runtime")?;
                if runtime.is_some_and(|prior| prior != found) {
                    return Err(Refusal::new(
                        "config",
                        "Multiple enrolled runtimes; select the original --runtime for import",
                    ));
                }
                runtime = Some(found);
            }
        }
        if let Some(runtime) = runtime {
            return Ok(runtime.to_owned());
        }
    }
    Ok(DEFAULT_RUNTIME.to_owned())
}

fn stdin_json() -> Result<Value> {
    let mut raw = Vec::new();
    std::io::stdin().read_to_end(&mut raw)?;
    serde_json::from_slice(&raw).map_err(|_| fs::shape())
}

fn extractor(settings: &Value) -> Vec<String> {
    settings["extractor"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect()
}

fn setting_f64(settings: &Value, key: &str, default: f64) -> f64 {
    settings.get(key).and_then(Value::as_f64).unwrap_or(default)
}

/// The learning worker: extraction, consolidation, checkpoints and retention.
fn work(root: &Path, once: bool) -> Result<Value> {
    let store = Store::open(root)?;
    let mut last_checkpoint: Option<Instant> = None;
    loop {
        let settings = load(&root.join("instance.json"))?;
        let command = extractor(&settings);
        let result = if command.is_empty() {
            json!({"disabled": true})
        } else {
            reflect(
                &store,
                &command,
                &Settings {
                    idle: setting_f64(&settings, "extraction_idle_seconds", 0.0),
                    max_wait: setting_f64(&settings, "extraction_max_wait_seconds", 3600.0),
                    batch_bytes: BATCH_BYTES,
                    ..Settings::default()
                },
            )?
        };
        if once {
            return Ok(result);
        }
        let interval = setting_f64(&settings, "consolidation_interval_seconds", 0.0);
        let completed = as_int(&result["completed"]).unwrap_or(0) != 0;
        if interval > 0.0
            && !command.is_empty()
            && !completed
            && consolidation_due(&store, interval)?
        {
            consolidate(
                &store,
                &command,
                (12, CONDENSE_LIMIT),
                DRIVER_DEADLINE,
                true,
            )?;
        }
        let period = setting_f64(&settings, "checkpoint_seconds", 900.0);
        if last_checkpoint.is_none_or(|last| last.elapsed().as_secs_f64() >= period) {
            let retention = as_int(&settings["raw_retention_days"]).unwrap_or(14);
            let maintained = store
                .checkpoint(settings.get("push") == Some(&Value::Bool(true)))
                .and_then(|_| Archive::from_settings(&settings))
                .and_then(|archive| store.collect(retention, archive.as_ref()));
            if let Err(error) = maintained {
                eprintln!(
                    "{}",
                    canonical_string(&json!({"checkpoint_error": error.code}))
                );
            }
            if store.metrics.snapshot().is_err() {
                eprintln!("{{\"report_error\":\"unavailable\"}}");
            }
            last_checkpoint = Some(Instant::now());
        }
        std::thread::sleep(Duration::from_secs(10));
    }
}

fn command(name: &str, arguments: &Arguments) -> std::result::Result<Option<Value>, CommandError> {
    let usage = |message: String| CommandError::Usage(message);
    Ok(Some(match name {
        "version" => json!({"version": crate::VERSION}),
        "init" => {
            let root = instance(arguments).map_err(usage)?;
            let projects = arguments.all("project");
            if projects.is_empty() {
                return Err(usage(
                    "the following arguments are required: --project".into(),
                ));
            }
            let port = arguments.number("port", 7331).map_err(usage)?;
            let owner = arguments.require("owner").map_err(usage)?.to_owned();
            fs::private_directory(&root)?;
            let runtime = arguments.get("runtime").unwrap_or(DEFAULT_RUNTIME);
            let machine = arguments.get("machine").unwrap_or(runtime);
            initialize(
                &root.canonicalize()?,
                &owner,
                &projects,
                port,
                runtime,
                machine,
            )?
        }
        "serve" => {
            let root = instance(arguments).map_err(usage)?;
            let bind = arguments.get("bind").unwrap_or("127.0.0.1");
            let port = arguments.number("port", 7331).map_err(usage)?;
            if arguments.get("cert").is_some() || arguments.get("key").is_some() {
                return Err(Refusal::new(
                    "config",
                    "This release serves loopback HTTP only; terminate TLS in front of it",
                )
                .into());
            }
            let store = Arc::new(Store::open(&root.canonicalize()?)?);
            let application = Arc::new(Application::open(store)?);
            let port = u16::try_from(port)
                .map_err(|_| usage(format!("argument --port: invalid port '{port}'")))?;
            serve(application, bind, port)?;
            return Ok(None);
        }
        "upgrade-storage" => {
            let root = instance(arguments).map_err(usage)?;
            let expected = arguments.number("expected-sequence", -1).map_err(usage)?;
            if arguments.get("expected-sequence").is_none() {
                return Err(usage(
                    "the following arguments are required: --expected-sequence".into(),
                ));
            }
            Store::open(&root)?.upgrade_storage(&json!(expected))?
        }
        "import-native" => {
            let root = instance(arguments).map_err(usage)?;
            let mut binding = serde_json::Map::new();
            for name in ["owner", "provider", "project", "machine"] {
                let value = arguments.require(name).map_err(usage)?;
                binding.insert(name.into(), identity(Some(&json!(value)), name)?.into());
            }
            if !matches!(arguments.get("provider"), Some("codex" | "claude")) {
                return Err(usage("argument --provider: invalid choice".into()));
            }
            binding.insert("session".into(), "native-migration".into());
            let threads = arguments.options.get("thread").cloned();
            let store = Store::open(&root)?;
            let runtime = import_runtime(
                &store,
                &Value::Object(binding.clone()),
                arguments.get("runtime"),
            )?;
            binding.insert("runtime".into(), runtime.into());
            let source = PathBuf::from(arguments.require("source").map_err(usage)?);
            import_native(
                &store,
                &Value::Object(binding),
                &source,
                arguments.flag("--activate"),
                threads.as_deref(),
            )?
        }
        "status" | "checkpoint" | "reflect" | "work" | "collect" | "report" | "feedback"
        | "consolidate" => {
            let root = instance(arguments).map_err(usage)?;
            if matches!(name, "reflect" | "work") {
                return Ok(Some(work(&root, name == "reflect")?));
            }
            let store = Store::open(&root)?;
            match name {
                "status" => store.status()?,
                "report" => store
                    .metrics
                    .report(&json!(arguments.number("days", 14).map_err(usage)?))?,
                "feedback" => store.metrics.feedback(
                    &json!(arguments.require("request-id").map_err(usage)?),
                    &json!(arguments.require("verdict").map_err(usage)?),
                )?,
                "checkpoint" => store.checkpoint(arguments.flag("--push"))?,
                "consolidate" => {
                    let settings = load(&root.join("instance.json"))?;
                    let command = require_extractor(&settings)?;
                    let limit = arguments.number("limit", 12).map_err(usage)?.max(0) as usize;
                    let condense_limit = arguments
                        .number("condense-limit", CONDENSE_LIMIT as i64)
                        .map_err(usage)?
                        .max(0) as usize;
                    consolidate(
                        &store,
                        &command,
                        (limit, condense_limit),
                        DRIVER_DEADLINE,
                        !arguments.flag("--dry-run"),
                    )?
                }
                _ => {
                    let settings = load(&root.join("instance.json"))?;
                    let archive = Archive::from_settings(&settings)?;
                    store.collect(
                        as_int(&settings["raw_retention_days"]).unwrap_or(14),
                        archive.as_ref(),
                    )?
                }
            }
        }
        "mcp" => {
            let config = configuration(Path::new(arguments.require("config").map_err(usage)?))?;
            // Old direct/legacy launch descriptors are aliases, not distinct
            // tool surfaces. The execution and A/B modes are retired.
            if arguments
                .get("surface")
                .is_some_and(|value| !matches!(value, "legacy" | "direct"))
            {
                return Err(usage("MCP surface selection is retired".into()));
            }
            mcp(&config)?;
            return Ok(None);
        }
        "hook" => {
            let provider = arguments.require("provider").map_err(usage)?;
            if !matches!(provider, "codex" | "claude") {
                return Err(usage("argument --provider: invalid choice".into()));
            }
            let config = configuration(Path::new(arguments.require("config").map_err(usage)?))?;
            hook(&config, provider, &stdin_json()?)?
        }
        "call" => {
            let action = arguments
                .positional
                .first()
                .ok_or_else(|| usage("the following arguments are required: action".into()))?;
            let config = configuration(Path::new(arguments.require("config").map_err(usage)?))?;
            Client::new(&config, None)?.call(action, stdin_json()?)?
        }
        "infer-codex" => {
            let executable = arguments.require("executable").map_err(usage)?;
            let effort = arguments.get("reasoning-effort");
            if effort.is_some_and(|e| {
                !["none", "low", "medium", "high", "xhigh", "max", "ultra"].contains(&e)
            }) {
                return Err(usage("argument --reasoning-effort: invalid choice".into()));
            }
            let timeout = arguments
                .number("timeout", NATIVE_TIMEOUT as i64)
                .map_err(usage)?
                .max(1) as u64;
            infer_codex(
                executable,
                &stdin_json()?,
                timeout,
                arguments.get("model"),
                effort,
            )?
        }
        _ => return Err(usage(format!("invalid choice: '{name}'"))),
    }))
}

enum CommandError {
    Usage(String),
    Refused(Refusal),
}

impl From<Refusal> for CommandError {
    fn from(error: Refusal) -> Self {
        CommandError::Refused(error)
    }
}

impl From<std::io::Error> for CommandError {
    fn from(error: std::io::Error) -> Self {
        CommandError::Refused(error.into())
    }
}

/// Run one command and return the process exit status.
pub fn run(values: &[String]) -> i32 {
    // SAFETY: umask has no preconditions.
    unsafe {
        libc::umask(0o077);
    }
    let Some(name) = values.first() else {
        eprintln!("{USAGE}");
        return 2;
    };
    if name == "sdk" {
        // Historical/offline maintenance: the generated TypeScript SDK (`--part all|read|write`).
        let arguments = match Arguments::parse(&values[1..]) {
            Ok(arguments) => arguments,
            Err(message) => {
                eprintln!("zion sdk: {message}");
                return 2;
            }
        };
        let part = arguments.get("part").unwrap_or("all");
        if !matches!(part, "all" | "read" | "write") {
            eprintln!("zion sdk: --part must be all, read or write");
            return 2;
        }
        let api_version = arguments
            .get("api-version")
            .unwrap_or(crate::schema::API_VERSION);
        return match crate::schema::typescript_for_version(part, api_version) {
            Ok(types) => {
                print!("{types}");
                0
            }
            Err(error) => {
                eprintln!("zion sdk: {}", error.message);
                2
            }
        };
    }
    if name == "surface" {
        // Maintenance: resident MCP bytes (tool schemas and instructions).
        let definitions = crate::mcp::tools();
        let wire = canonical_string(&serde_json::json!({
            "instructions": crate::mcp::INSTRUCTIONS,
            "tools": definitions,
        }));
        let description_bytes: usize = definitions
            .iter()
            .map(|tool| tool["description"].as_str().unwrap_or_default().len())
            .sum();
        let names: Vec<&Value> = definitions.iter().map(|tool| &tool["name"]).collect();
        println!(
            "{}",
            canonical_string(&serde_json::json!({
                // Historical machine-readable schema identifier, not branding.
                "schema": "matrix.tool-surface/v1",
                "tools": names,
                "residentBytes": wire.len(),
                "descriptionBytes": description_bytes,
                "sdkBytes": 0,
                "tokenCount": null,
                "limits": "Bytes, not provider tokens or cache/billing measurements.",
            }))
        );
        return 0;
    }
    if name == "oracle" {
        return match crate::oracle::run() {
            Ok(()) => 0,
            Err(error) => {
                eprintln!("oracle: {error}");
                1
            }
        };
    }
    let arguments = match Arguments::parse(&values[1..]) {
        Ok(arguments) => arguments,
        Err(message) => {
            eprintln!("{USAGE}\nzion: error: {message}");
            return 2;
        }
    };
    match command(name, &arguments) {
        Ok(Some(result)) => {
            println!("{}", canonical_string(&result));
            0
        }
        Ok(None) => 0,
        Err(CommandError::Usage(message)) => {
            eprintln!("{USAGE}\nzion: error: {message}");
            2
        }
        Err(CommandError::Refused(error)) => {
            // CPython reported OS and malformed-input failures generically.
            if error.code == "unavailable" && error.message == "Memory operation unavailable"
                || error == fs::shape()
            {
                eprintln!(
                    "{{\"error\":\"configuration_or_input\",\"message\":\"Invalid configuration or input\"}}"
                );
            } else {
                eprintln!("{}", canonical_string(&error.body()));
            }
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initialize_uses_zion_by_default_and_excludes_both_private_paths() {
        struct TempRoot(PathBuf);
        impl Drop for TempRoot {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }

        for (private_name, unused_name) in [(".zion", ".matrix"), (".matrix", ".zion")] {
            let root =
                TempRoot(std::env::temp_dir().join(format!("zion-init-{}", fs::random_hex(8))));
            // If the legacy private directory was provisioned beforehand,
            // initialization must not introduce a second lock domain.
            if private_name == ".matrix" {
                fs::private_directory(&root.0.join(private_name)).unwrap();
            }
            let result = initialize(
                &root.0,
                "alice",
                &["example".into()],
                7331,
                "runtime-a",
                "host-a",
            )
            .unwrap();
            let store = Arc::new(Store::open(&root.0).unwrap());
            assert_eq!(store.private, store.root.join(private_name));
            assert_eq!(
                result["credentials_directory"],
                store.private.to_str().unwrap()
            );
            assert!(!store.root.join(unused_name).exists());
            assert_eq!(
                std::fs::read(store.root.join(".gitignore")).unwrap(),
                b".zion/\n.matrix/\n*.tmp\n"
            );
            assert!(store.private.join("writer.lock").is_file());
            let config = load(&store.private.join("codex.json")).unwrap();
            assert_eq!(
                config["state_dir"],
                store.private.join("clients/codex").to_str().unwrap()
            );
            assert_eq!(config["binding"]["machine"], "host-a");
            let access = load(&store.private.join("access.json")).unwrap();
            assert!(
                access["clients"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|c| c["runtime"] == "runtime-a")
            );
            let binding = json!({"owner": "alice", "provider": "codex"});
            assert_eq!(import_runtime(&store, &binding, None).unwrap(), "runtime-a");
            assert_eq!(
                import_runtime(&store, &binding, Some("runtime-b")).unwrap(),
                "runtime-b"
            );
            assert_eq!(
                import_runtime(&store, &json!({"owner": "bob", "provider": "codex"}), None)
                    .unwrap(),
                DEFAULT_RUNTIME
            );
            let mut ambiguous = access;
            let mut client = ambiguous["clients"][1].clone();
            client["runtime"] = "runtime-b".into();
            ambiguous["clients"].as_array_mut().unwrap().push(client);
            atomic(&store.private.join("access.json"), &canonical(&ambiguous)).unwrap();
            assert_eq!(
                import_runtime(&store, &binding, None).unwrap_err().code,
                "config"
            );
            assert!(Application::open(store).is_ok());
            let duplicate = initialize(
                &root.0,
                "alice",
                &["example".into()],
                7331,
                "runtime-a",
                "host-a",
            );
            assert_eq!(duplicate.unwrap_err().code, "exists");
        }
    }
}
