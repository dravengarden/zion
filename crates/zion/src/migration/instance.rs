//! One-shot migration. No old-format reader is available in the service.
//!
//! Plan and validate without writing, take the old lock domain, stage every
//! replacement on the same filesystem, then install and checkpoint locally.
//! Services must be stopped; the locks also refuse an accidental live writer.

use crate::fs::{self, FileLock, atomic, load};
use crate::json::{as_int, canonical, digest, parse};
use crate::model::{self, Refusal, Result};
use crate::store::{Records, STORAGE_SCHEMA, projection, replay_entries, resolve_in_records};
use regex::Regex;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self as disk, File, Permissions};
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, LazyLock};

type IdMap = BTreeMap<String, String>;
type Entries = Vec<(String, Value)>;
static HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[0-9a-fA-F]+").unwrap());

fn refuse(message: &str) -> Refusal {
    Refusal::with_status("migration", message, 409)
}

fn git(root: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args([
            "--no-optional-locks",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "commit.gpgsign=false",
            "-C",
        ])
        .arg(root)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(refuse(
            "Local Git migration step failed; verify instance checkpoint and Git configuration",
        ));
    }
    String::from_utf8(output.stdout).map_err(|_| fs::corrupt())
}

fn clean(root: &Path) -> Result<String> {
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    if Path::new(top.trim_end()) != root {
        return Err(refuse("Migration needs its own instance Git repository"));
    }
    let index_lock = git(root, &["rev-parse", "--git-path", "index.lock"])?;
    if root.join(index_lock.trim()).exists() {
        return Err(refuse("Instance Git index is locked"));
    }
    let head = git(root, &["rev-parse", "--verify", "HEAD"])?;
    if !git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?
    .is_empty()
    {
        return Err(refuse(
            "Instance has uncommitted changes; checkpoint before migrating",
        ));
    }
    if !git(root, &["ls-files", "--", ".matrix", ".zion"])?.is_empty() {
        return Err(refuse("Private instance state must not be tracked by Git"));
    }
    Ok(head.trim().to_owned())
}

fn directory(path: &Path) -> Result<bool> {
    match disk::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(true),
        Ok(_) => Err(refuse("Migration requires nonsymlink instance directories")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn locks(private: &Path, dry_run: bool) -> Result<Vec<FileLock>> {
    let mut held = Vec::new();
    for name in ["writer.lock", "checkpoint.lock", "reflect.lock"] {
        let path = private.join(name);
        let lock = if dry_run {
            match FileLock::try_existing(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                other => other?,
            }
        } else {
            FileLock::try_exclusive(&path)?
        };
        held.push(lock.ok_or_else(|| {
            refuse("Instance writer or maintenance lock is live; stop all services")
        })?);
    }
    Ok(held)
}

fn text(value: &Value) -> Result<&str> {
    value.as_str().ok_or_else(fs::corrupt)
}

fn entry_records(entry: &Value) -> Result<Vec<Value>> {
    match as_int(&entry["schema"]) {
        Some(1) if entry["record"].is_object() => Ok(vec![entry["record"].clone()]),
        Some(2 | STORAGE_SCHEMA) => entry["records"]
            .as_array()
            .filter(|records| records.len() <= 8)
            .cloned()
            .ok_or_else(fs::corrupt),
        _ => Err(fs::corrupt()),
    }
}

fn read_entries(root: &Path) -> Result<Entries> {
    if !directory(&root.join("journal"))? || !directory(&root.join("memories"))? {
        return Err(refuse(
            "Migration needs the instance journal and memory directories",
        ));
    }
    fs::listing(&root.join("journal"), ".json")?
        .into_iter()
        .map(|path| {
            let name = path
                .file_name()
                .and_then(|v| v.to_str())
                .ok_or_else(fs::corrupt)?;
            Ok((name.to_owned(), load(&path)?))
        })
        .collect()
}

/// Inspect every revision independently of the current-format replay. Preserve
/// the exact visibility tuple, expiry, state and revision across the mapping.
fn old_records(entries: &Entries, schema: i64) -> Result<Records> {
    let mut records = Records::new();
    let mut identities = HashSet::new();
    for (_, entry) in entries {
        let version = as_int(&entry["schema"]).ok_or_else(fs::corrupt)?;
        if version > schema || (schema == STORAGE_SCHEMA && version != STORAGE_SCHEMA) {
            return Err(fs::corrupt());
        }
        let mut seen = HashSet::new();
        for record in entry_records(entry)? {
            let id = text(&record["id"])?.to_owned();
            let identity = canonical(&json!([record["owner"], record["scope"], record["topic"]]));
            if !(model::is_memory_id(&id) || model::is_hex(&id, 32))
                || !seen.insert(id.clone())
                || !record["owner"].is_string()
                || !record["topic"].is_string()
                || !matches!(
                    record["scope"]["kind"].as_str(),
                    Some("user" | "project" | "machine" | "provider" | "task")
                )
                || !record["scope"]["id"].is_string()
                || !matches!(
                    record["state"].as_str(),
                    Some("active" | "candidate" | "forgotten")
                )
                || !record["body"].is_string()
                || as_int(&record["schema"]) != Some(1)
            {
                return Err(fs::corrupt());
            }
            let expected = if let Some(previous) = records.get(&id) {
                if previous["owner"] != record["owner"]
                    || previous["scope"] != record["scope"]
                    || previous["topic"] != record["topic"]
                {
                    return Err(refuse("Memory identity changed between revisions"));
                }
                as_int(&previous["revision"])
                    .and_then(|r| r.checked_add(1))
                    .ok_or_else(fs::corrupt)?
            } else {
                if !identities.insert(identity) {
                    return Err(refuse(
                        "Two memory IDs belong to the same owner, scope and topic",
                    ));
                }
                1
            };
            if as_int(&record["revision"]) != Some(expected) {
                return Err(fs::corrupt());
            }
            records.insert(id, Arc::new(record));
        }
    }
    Ok(records)
}

fn memory_map(records: &Records) -> Result<IdMap> {
    // Reserve every issued short ID first, even a hidden or forgotten one.
    let mut reserved: Records = records
        .iter()
        .filter(|(id, _)| model::is_memory_id(id))
        .map(|(id, record)| (id.clone(), record.clone()))
        .collect();
    let mut map = IdMap::new();
    for (old, record) in records.iter().filter(|(id, _)| model::is_hex(id, 32)) {
        let id = resolve_in_records(
            &reserved,
            &record["owner"],
            &record["scope"],
            text(&record["topic"])?,
        )?;
        if reserved.contains_key(&id) {
            return Err(refuse("Memory ID collision could not be resolved"));
        }
        let mut record = (**record).clone();
        record["id"] = id.clone().into();
        reserved.insert(id.clone(), Arc::new(record));
        map.insert(old.clone(), id);
    }
    // Subsequent normal writes must resolve every tuple to its issued ID.
    for (id, record) in &reserved {
        if resolve_in_records(
            &reserved,
            &record["owner"],
            &record["scope"],
            text(&record["topic"])?,
        )? != *id
        {
            return Err(refuse(
                "Existing short memory ID does not follow the allocator",
            ));
        }
    }
    Ok(map)
}

fn replace_ids(value: &str, map: &IdMap) -> String {
    // Match complete hex runs, not prefixes of 64-hex observation IDs,
    // fingerprints, Git objects or cryptographic operation keys.
    HEX.replace_all(value, |m: &regex::Captures<'_>| {
        map.get(&m[0]).cloned().unwrap_or_else(|| m[0].to_owned())
    })
    .into_owned()
}

fn replace_refs(value: &str, map: &IdMap) -> String {
    replace_ids(value, map)
        .replace("matrix://memory/", "zion://memory/")
        .replace("matrix://overflow/", "zion://overflow/")
}

fn migrate_path(value: &str) -> String {
    value
        .split('/')
        .map(|part| if part == ".matrix" { ".zion" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

/// These fields are identities or cryptographic material, not record refs.
/// Preserve them; a matching substring is not a license to change an owner,
/// topic, event identity, credential or digest.
fn opaque_field(key: &str) -> bool {
    matches!(
        key,
        "owner"
            | "scope"
            | "topic"
            | "binding"
            | "token"
            | "key"
            | "fingerprint"
            | "binding_key"
            | "event"
            | "turn"
            | "blocked_events"
            | "provider"
            | "runtime"
            | "project"
            | "machine"
            | "session"
            | "operation"
            | "observed_at"
            | "created_at"
            | "updated_at"
            | "expires_at"
            | "digest"
            | "signature"
    )
}

fn rewrite(value: &mut Value, memory: &IdMap, requests: &IdMap) -> Result<()> {
    match value {
        Value::String(value) => *value = replace_refs(value, memory),
        Value::Array(values) => {
            for value in values {
                rewrite(value, memory, requests)?;
            }
        }
        Value::Object(object) => {
            let measurement = object.contains_key("action")
                && object.contains_key("at")
                && object.contains_key("cohort")
                && object.contains_key("outcome");
            // Observation event IDs and turn identities are not memory IDs.
            let event = object.contains_key("role") && object.contains_key("text");
            let mut result = Map::new();
            for (key, mut value) in std::mem::take(object) {
                if matches!(key.as_str(), "request_id" | "requestId")
                    || (measurement && key == "id")
                {
                    if let Some(id) = value.as_str().and_then(|id| requests.get(id)) {
                        value = id.clone().into();
                    }
                } else if !(opaque_field(&key) || event && key == "id") {
                    rewrite(&mut value, memory, requests)?;
                }
                let key = replace_refs(&key, memory);
                if result.insert(key, value).is_some() {
                    return Err(refuse(
                        "Reference rewrite would collide with an existing object key",
                    ));
                }
            }
            *object = result;
        }
        _ => {}
    }
    Ok(())
}

fn convert_entries(entries: &Entries, memory: &IdMap, requests: &IdMap) -> Result<Entries> {
    let mut converted = Vec::with_capacity(entries.len());
    for (name, entry) in entries {
        let mut current = entry.clone();
        let records = entry_records(entry)?;
        let object = current.as_object_mut().ok_or_else(fs::corrupt)?;
        object.shift_remove("record");
        object.insert("records".into(), json!(records));
        object.insert("schema".into(), json!(STORAGE_SCHEMA));
        rewrite(&mut current, memory, requests)?;
        converted.push((name.clone(), current));
    }
    Ok(converted)
}

fn summary(records: &Records) -> Value {
    let mut states = BTreeMap::new();
    let mut revisions = 0;
    for record in records.values() {
        *states
            .entry(record["state"].as_str().unwrap_or_default())
            .or_insert(0usize) += 1;
        revisions += as_int(&record["revision"]).unwrap_or(0);
    }
    json!({"memories": records.len(), "revisions": revisions, "states": states})
}

fn verify_records(before: &Records, after: &Records, map: &IdMap) -> Result<()> {
    if summary(before) != summary(after) {
        return Err(refuse(
            "Memory counts or revision totals changed during migration",
        ));
    }
    for (old, record) in before {
        let id = map.get(old).unwrap_or(old);
        let found = after.get(id).ok_or_else(fs::corrupt)?;
        for field in ["owner", "scope", "topic", "state", "revision", "expires_at"] {
            if record[field] != found[field] {
                return Err(refuse(
                    "Memory revision or visibility changed during migration",
                ));
            }
        }
    }
    Ok(())
}

fn files(
    root: &Path,
    relative: &Path,
    output: &mut Vec<PathBuf>,
    directories: &mut Vec<PathBuf>,
) -> Result<()> {
    for entry in disk::read_dir(root.join(relative))? {
        let entry = entry?;
        let name = entry.file_name();
        let path = relative.join(name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            directories.push(path.clone());
            files(root, &path, output, directories)?;
        } else if kind.is_file() {
            output.push(path);
        } else {
            return Err(refuse("Private state contains a symlink or special file"));
        }
    }
    Ok(())
}

fn json_lines(raw: &[u8]) -> Result<Vec<Value>> {
    // Retain every complete measurement. A torn append cannot be rewritten
    // safely; refuse rather than silently dropping its bytes.
    let text = std::str::from_utf8(raw).map_err(|_| fs::corrupt())?;
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| parse(line.as_bytes()).map_err(|_| fs::corrupt()))
        .collect()
}

fn is_measurement(value: &Value) -> bool {
    value.get("action").is_some()
        && value.get("at").is_some()
        && value.get("cohort").is_some()
        && value.get("outcome").is_some()
}

fn collect_requests(value: &Value, ids: &mut BTreeSet<String>) {
    match value {
        Value::Object(object) => {
            for (key, child) in object {
                if (matches!(key.as_str(), "request_id" | "requestId")
                    || (key == "id" && is_measurement(value)))
                    && let Some(id) = child.as_str()
                    && (model::is_hex(id, 32) || model::is_request_id(id))
                {
                    ids.insert(id.to_owned());
                }
                collect_requests(child, ids);
            }
        }
        Value::Array(values) => values.iter().for_each(|v| collect_requests(v, ids)),
        _ => {}
    }
}

fn request_map(private: &Path, paths: &[PathBuf], entries: &Entries) -> Result<IdMap> {
    let mut all = BTreeSet::new();
    for (_, entry) in entries {
        collect_requests(entry, &mut all);
    }
    for path in paths {
        let ext = path.extension().and_then(|e| e.to_str());
        if ext == Some("json") {
            let raw = disk::read(private.join(path))?;
            collect_requests(&parse(&raw).map_err(|_| fs::corrupt())?, &mut all);
        } else if ext == Some("jsonl") {
            for value in json_lines(&disk::read(private.join(path))?)? {
                collect_requests(&value, &mut all);
            }
        }
        if path.starts_with("feedback")
            && let Some(id) = path.file_stem().and_then(|n| n.to_str())
            && (model::is_hex(id, 32) || model::is_request_id(id))
        {
            all.insert(id.to_owned());
        }
    }
    let mut used: HashSet<String> = all
        .iter()
        .filter(|id| model::is_request_id(id))
        .cloned()
        .collect();
    let mut map = IdMap::new();
    for old in all.into_iter().filter(|id| model::is_hex(id, 32)) {
        for salt in 0..=u32::MAX {
            let hash = Sha256::digest(canonical(&json!([&old, salt])));
            let id = format!("req-{}", model::encode_crockford_bits(&hash, 10));
            if used.insert(id.clone()) {
                map.insert(old.clone(), id);
                break;
            }
            if salt == u32::MAX {
                return Err(refuse("Request ID salts exhausted"));
            }
        }
    }
    Ok(map)
}

fn group_signature(records: &[Value]) -> Result<String> {
    let mut parts = records
        .iter()
        .map(|r| Ok(format!("{}@{}", text(&r["id"])?, r["revision"])))
        .collect::<Result<Vec<_>>>()?;
    parts.sort();
    Ok(digest(&json!(parts)))
}

fn signature_map(
    private: &Path,
    paths: &[PathBuf],
    before: &Records,
    memory: &IdMap,
) -> Result<IdMap> {
    let mut map = IdMap::new();
    let mut groups = crate::consolidation::candidate_groups(
        &before.values().map(|r| (**r).clone()).collect::<Vec<_>>(),
    );
    for path in paths
        .iter()
        .filter(|p| p.starts_with("consolidations") && p.extension().is_some_and(|e| e == "json"))
    {
        let report = load(&private.join(path))?;
        for group in report["groups"].as_array().into_iter().flatten() {
            if let Some(records) = group["before"].as_array() {
                groups.push(records.clone());
            }
        }
    }
    for group in groups {
        let old = group_signature(&group)?;
        let mut group = json!(group);
        rewrite(&mut group, memory, &IdMap::new())?;
        let new = group_signature(group.as_array().ok_or_else(fs::corrupt)?)?;
        if old != new {
            map.insert(old, new);
        }
    }
    Ok(map)
}

fn consolidate_refs(value: &mut Value, signatures: &IdMap) -> Result<()> {
    match value {
        Value::Object(object) => {
            let mut next = Map::new();
            for (key, mut value) in std::mem::take(object) {
                if key == "signature" {
                    if let Some(new) = value.as_str().and_then(|s| signatures.get(s)) {
                        value = new.clone().into();
                    }
                } else {
                    consolidate_refs(&mut value, signatures)?;
                }
                if next
                    .insert(signatures.get(&key).cloned().unwrap_or(key), value)
                    .is_some()
                {
                    return Err(refuse("Consolidation signature rewrite would collide"));
                }
            }
            *object = next;
        }
        Value::Array(values) => {
            for value in values {
                consolidate_refs(value, signatures)?;
            }
        }
        _ => {}
    }
    Ok(())
}

struct Change {
    from: Option<PathBuf>,
    to: PathBuf,
    bytes: Vec<u8>,
    // Preserve retention timestamps and file modes for rewritten private files.
    metadata: Option<disk::Metadata>,
}

struct Plan {
    changes: Vec<Change>,
    directories: Vec<(PathBuf, PathBuf)>,
    destinations: BTreeSet<PathBuf>,
    sources: BTreeSet<PathBuf>,
}

impl Plan {
    fn new() -> Self {
        Self {
            changes: Vec::new(),
            directories: Vec::new(),
            destinations: BTreeSet::new(),
            sources: BTreeSet::new(),
        }
    }

    fn add(
        &mut self,
        root: &Path,
        old: Option<&Path>,
        from: Option<PathBuf>,
        to: PathBuf,
        bytes: Vec<u8>,
    ) -> Result<()> {
        if !self.destinations.insert(to.clone())
            || from
                .as_ref()
                .is_some_and(|path| !self.sources.insert(path.clone()))
        {
            return Err(refuse("Migration would overwrite an existing file"));
        }
        let metadata = if let Some(path) = old {
            let path = root.join(path);
            let meta = disk::symlink_metadata(&path)?;
            if !meta.is_file() {
                return Err(refuse("Migration requires regular files"));
            }
            if from.as_ref() == Some(&to) && disk::read(path)? == bytes {
                return Ok(());
            }
            Some(meta)
        } else {
            None
        };
        self.changes.push(Change {
            from,
            to,
            bytes,
            metadata,
        });
        Ok(())
    }
}

fn mapped_path(relative: &Path, memory: &IdMap, requests: &IdMap) -> Result<PathBuf> {
    let name = relative.to_str().ok_or_else(fs::corrupt)?;
    Ok(PathBuf::from(replace_ids(
        name,
        if relative.starts_with("feedback") {
            requests
        } else {
            memory
        },
    )))
}

fn directory_plan(
    plan: &mut Plan,
    directories: &[PathBuf],
    memory: &IdMap,
    requests: &IdMap,
) -> Result<()> {
    // Parent moves precede child moves. Files use the already-mapped parent
    // but their original basename until the per-file replacement executes.
    for relative in directories {
        let parent = relative.parent().ok_or_else(fs::corrupt)?;
        let from = Path::new(".zion")
            .join(mapped_path(parent, memory, requests)?)
            .join(relative.file_name().ok_or_else(fs::corrupt)?);
        let to = Path::new(".zion").join(mapped_path(relative, memory, requests)?);
        if !plan.destinations.insert(to.clone()) {
            return Err(refuse("Migration directory rename would collide"));
        }
        if from != to {
            plan.directories.push((from, to));
        }
    }
    Ok(())
}

fn private_plan(
    plan: &mut Plan,
    root: &Path,
    private: &Path,
    paths: &[PathBuf],
    memory: &IdMap,
    requests: &IdMap,
    signatures: &IdMap,
) -> Result<()> {
    for relative in paths {
        if relative.extension().is_some_and(|e| e == "lock") {
            continue;
        }
        if relative.starts_with("migrations") {
            // A previously successful migration is never rewritten.
            return Err(refuse(
                "Unexpected prior migration receipt in an old instance",
            ));
        }
        let path = private.join(relative);
        let raw = disk::read(&path)?;
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default();
        let mut converted = raw.clone();
        if ext == "json" || ext == "jsonl" {
            let mut values = if ext == "json" {
                vec![parse(&raw).map_err(|_| fs::corrupt())?]
            } else {
                json_lines(&raw)?
            };
            let mut changed = false;
            for value in &mut values {
                let original = value.clone();
                rewrite(value, memory, requests)?;
                if relative.starts_with("consolidations")
                    || relative == Path::new("consolidation.json")
                {
                    consolidate_refs(value, signatures)?;
                }
                if relative.components().count() == 1 && value.get("state_dir").is_some() {
                    let state = text(&value["state_dir"])?;
                    value["state_dir"] = migrate_path(state).into();
                }
                changed |= *value != original;
            }
            if changed {
                converted.clear();
                for value in values {
                    converted.extend(canonical(&value));
                    if ext == "jsonl" {
                        converted.push(b'\n');
                    }
                }
            }
        } else if let Ok(value) = std::str::from_utf8(&raw)
            && !value.contains('\0')
        {
            converted = replace_refs(value, memory).into_bytes();
        } else if memory
            .keys()
            .any(|id| raw.windows(id.len()).any(|bytes| bytes == id.as_bytes()))
            || raw
                .windows(b"matrix://".len())
                .any(|bytes| bytes == b"matrix://")
        {
            return Err(refuse(
                "Unsupported binary private state contains an old memory reference",
            ));
        }
        let from = Path::new(".zion")
            .join(mapped_path(
                relative.parent().ok_or_else(fs::corrupt)?,
                memory,
                requests,
            )?)
            .join(relative.file_name().ok_or_else(fs::corrupt)?);
        let to = Path::new(".zion").join(mapped_path(relative, memory, requests)?);
        plan.add(
            root,
            Some(path.strip_prefix(root).map_err(|_| fs::corrupt())?),
            Some(from),
            to,
            converted,
        )?;
    }
    Ok(())
}

fn manifest_plan(plan: &mut Plan, root: &Path, manifest: &Value, upgrade: bool) -> Result<Value> {
    let mut next = manifest.clone();
    let object = next.as_object_mut().ok_or_else(fs::corrupt)?;
    let mut removed = Vec::new();
    for name in [
        "execution_api",
        "execution_runtime",
        "retrieval_program",
        "mcp_draft_revision",
        "product_revision",
        "product_sha256",
    ] {
        if object.shift_remove(name).is_some() {
            removed.push(name);
        }
    }
    next["storage_schema"] = STORAGE_SCHEMA.into();
    next["product_version"] = crate::VERSION.into();
    if upgrade && let Some(argv) = next["extractor"].as_array_mut() {
        for arg in argv {
            if let Some(text) = arg.as_str() {
                *arg = migrate_path(text).into();
            }
        }
    }
    let updated: Vec<_> = next
        .as_object()
        .ok_or_else(fs::corrupt)?
        .iter()
        .filter(|(key, value)| manifest.get(*key) != Some(*value))
        .map(|(key, _)| key)
        .collect();
    if next != *manifest {
        let mut bytes = canonical(&next);
        bytes.push(b'\n');
        let path = PathBuf::from("instance.json");
        plan.add(root, Some(&path), Some(path.clone()), path.clone(), bytes)?;
    }
    Ok(json!({"removed": removed, "updated": updated}))
}

fn ignore_plan(plan: &mut Plan, root: &Path) -> Result<()> {
    let path = PathBuf::from(".gitignore");
    let raw = disk::read_to_string(root.join(&path))?;
    let mut ignore = raw
        .split_inclusive('\n')
        .map(|line| {
            let path = line.trim_end_matches('\n');
            format!(
                "{}{}",
                migrate_path(path),
                if line.ends_with('\n') { "\n" } else { "" }
            )
        })
        .collect::<String>();
    if !ignore
        .lines()
        .any(|line| matches!(line, ".zion/" | "/.zion/"))
    {
        if !ignore.ends_with('\n') {
            ignore.push('\n');
        }
        ignore.push_str(".zion/\n");
    }
    plan.add(
        root,
        Some(&path),
        Some(path.clone()),
        path.clone(),
        ignore.into_bytes(),
    )?;
    Ok(())
}

fn projection_plan(
    plan: &mut Plan,
    root: &Path,
    entries: &Entries,
    after: &Records,
    memory: &IdMap,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    // A stale projection may lag a committed revision. Never discard a
    // projection which is not derivable from any journal revision.
    let mut historical = BTreeMap::<String, Vec<Value>>::new();
    for (_, entry) in entries {
        for record in entry_records(entry)? {
            historical
                .entry(text(&record["id"])?.to_owned())
                .or_default()
                .push(record);
        }
    }
    for path in fs::listing(&root.join("memories"), ".md")? {
        let old = path
            .file_stem()
            .and_then(|v| v.to_str())
            .ok_or_else(fs::corrupt)?;
        let meta = disk::symlink_metadata(&path)?;
        if !meta.is_file() {
            return Err(fs::corrupt());
        }
        let raw = disk::read(&path)?;
        if !historical
            .get(old)
            .is_some_and(|records| records.iter().any(|r| projection(r) == raw))
        {
            return Err(refuse(
                "Memory projection is not a journaled revision; reconcile before migrating",
            ));
        }
        let id = memory.get(old).map(String::as_str).unwrap_or(old);
        let found = after.get(id).ok_or_else(fs::corrupt)?;
        let from = path
            .strip_prefix(root)
            .map_err(|_| fs::corrupt())?
            .to_owned();
        let to = PathBuf::from(format!("memories/{id}.md"));
        plan.add(root, Some(&from), Some(from.clone()), to, projection(found))?;
        seen.insert(id.to_owned());
    }
    for (id, record) in after {
        if !seen.contains(id) {
            plan.add(
                root,
                None,
                None,
                PathBuf::from(format!("memories/{id}.md")),
                projection(record),
            )?;
        }
    }
    Ok(())
}

fn stage_file(path: &Path, change: &Change) -> Result<()> {
    atomic(path, &change.bytes)?;
    if let Some(meta) = &change.metadata {
        // Keep private files private, including fixtures with permissive mode.
        let mode = meta.permissions().mode() & 0o700;
        disk::set_permissions(path, Permissions::from_mode(mode))?;
        if change.to.starts_with(".zion") {
            File::options()
                .write(true)
                .open(path)?
                .set_modified(meta.modified()?)?;
        }
        File::open(path)?.sync_all()?;
    }
    Ok(())
}

fn install(
    root: &Path,
    stage: &Path,
    plan: &Plan,
    old_private: bool,
    before: &Records,
    memory: &IdMap,
    manifest_only: bool,
) -> Result<Value> {
    atomic(
        &stage.join("plan.json"),
        &canonical(&json!({
            "root": root, "rename_private_directory": old_private,
            "source_checkpoint": git(root, &["rev-parse", "--verify", "HEAD"])?.trim(),
            "files": plan.changes.iter().map(|c| json!({"from":c.from,"to":c.to})).collect::<Vec<_>>(),
            "directories": plan.directories,
        })),
    )?;
    for (i, change) in plan.changes.iter().enumerate() {
        stage_file(&stage.join(format!("new-{i}")), change)?;
    }
    let mut applied = Vec::new();
    let mut moved_private = false;
    let mut moved_directories = Vec::new();
    let mut staged_git = false;
    let mut committed = false;
    let result = (|| {
        if old_private {
            disk::rename(root.join(".matrix"), root.join(".zion"))?;
            moved_private = true;
            File::open(root)?.sync_all()?;
        }
        for (from, to) in &plan.directories {
            if root.join(to).exists() {
                return Err(refuse("Migration directory destination already exists"));
            }
            disk::rename(root.join(from), root.join(to))?;
            moved_directories.push((from, to));
            File::open(root.join(to).parent().ok_or_else(fs::corrupt)?)?.sync_all()?;
        }
        for (i, change) in plan.changes.iter().enumerate() {
            let to = root.join(&change.to);
            if to.exists() && change.from.as_ref() != Some(&change.to) {
                return Err(refuse("Migration destination already exists"));
            }
            if let Some(from) = &change.from {
                disk::rename(root.join(from), stage.join(format!("old-{i}")))?;
            }
            applied.push(i);
            File::open(stage)?.sync_all()?;
            fs::private_directory(to.parent().ok_or_else(fs::corrupt)?)?;
            disk::rename(stage.join(format!("new-{i}")), &to)?;
            File::open(to.parent().ok_or_else(fs::corrupt)?)?.sync_all()?;
        }
        let entries = read_entries(root)?;
        let after = replay_entries(&entries)?;
        verify_records(before, &after, memory)?;
        if !manifest_only {
            for (id, record) in &after {
                if disk::read(root.join(format!("memories/{id}.md")))? != projection(record) {
                    return Err(refuse("Memory projection verification failed"));
                }
            }
        }
        git(
            root,
            &["check-ignore", ".zion/migrations/legacy-id-map.json"],
        )?;
        if !git(
            root,
            &["ls-files", "--others", "--exclude-standard", "--", ".zion"],
        )?
        .is_empty()
        {
            return Err(refuse("Migrated private files must remain ignored by Git"));
        }
        // Stage precisely the changed durable files, including deleted old
        // projection names. Never stage private state or unrelated paths.
        let mut paths = BTreeSet::new();
        for change in &plan.changes {
            for path in change.from.iter().chain(std::iter::once(&change.to)) {
                if !path.starts_with(".zion") {
                    paths.insert(path.to_str().ok_or_else(fs::corrupt)?);
                }
            }
        }
        staged_git = true;
        for chunk in paths.into_iter().collect::<Vec<_>>().chunks(128) {
            let mut args = vec!["add", "-A", "--"];
            args.extend(chunk);
            git(root, &args)?;
        }
        git(
            root,
            &[
                "-c",
                "user.name=Zion",
                "-c",
                "user.email=zion@localhost",
                "commit",
                "-m",
                if manifest_only {
                    "Refresh Zion instance manifest"
                } else {
                    "Migrate instance to Zion storage schema 3"
                },
            ],
        )?;
        committed = true;
        let revision = git(root, &["rev-parse", "--verify", "HEAD"])?;
        Ok(
            json!({"revision": revision.trim(), "sequence": entries.len(), "changed": true, "pushed": false, "at": model::now()}),
        )
    })();
    if result.is_err() && committed {
        return Err(refuse(
            "Migration committed but checkpoint receipt failed; preserve the sibling staging directory",
        ));
    }
    if result.is_err() {
        // Restore original bytes (renames preserve modification times), and the
        // clean index. Keep the staging directory if rollback itself fails.
        let rollback = (|| -> Result<()> {
            for i in applied.into_iter().rev() {
                let change = &plan.changes[i];
                let to = root.join(&change.to);
                if to.is_file() {
                    disk::remove_file(&to)?;
                }
                if let Some(from) = &change.from {
                    disk::rename(stage.join(format!("old-{i}")), root.join(from))?;
                }
            }
            for (from, to) in moved_directories.into_iter().rev() {
                disk::rename(root.join(to), root.join(from))?;
            }
            if moved_private {
                disk::rename(root.join(".zion"), root.join(".matrix"))?;
            }
            if staged_git {
                git(root, &["reset", "--mixed", "HEAD"])?;
            }
            Ok(())
        })();
        if rollback.is_err() {
            return Err(refuse(
                "Migration rollback failed; preserve the sibling staging directory and restore the pre-migration checkpoint",
            ));
        }
    }
    result
}

/// Migrate a stopped, clean, checkpointed instance. Dry run never creates a
/// lock, directory, mapping, projection or Git index.
pub fn migrate_instance(root: &Path, dry_run: bool) -> Result<Value> {
    if fs::is_symlink(root) {
        return Err(refuse("Instance root must not be a symlink"));
    }
    let root = root.canonicalize()?;
    let revision = clean(&root)?;
    let old = directory(&root.join(".matrix"))?;
    let new = directory(&root.join(".zion"))?;
    if old == new {
        return Err(refuse(
            "Migration needs exactly one instance private directory",
        ));
    }
    let private = root.join(if old { ".matrix" } else { ".zion" });
    let _locks = locks(&private, dry_run)?;
    if clean(&root)? != revision {
        return Err(refuse("Instance checkpoint changed during migration"));
    }
    let manifest = load(&root.join("instance.json"))?;
    let schema = as_int(&manifest["storage_schema"]).ok_or_else(fs::corrupt)?;
    let entries = read_entries(&root)?;
    if schema == STORAGE_SCHEMA && new {
        let records = replay_entries(&entries)?;
        let mut plan = Plan::new();
        let manifest_changes = manifest_plan(&mut plan, &root, &manifest, false)?;
        let mut report = json!({
            "status": if plan.changes.is_empty() { "current" } else if dry_run { "planned" } else { "migrated" },
            "dry_run": dry_run, "storage_schema": STORAGE_SCHEMA,
            "before": summary(&records), "after": summary(&records), "journal_entries": entries.len(),
            "visibility_verified": true, "source_checkpoint": revision,
            "files_to_change": plan.changes.len(), "manifest_changes": manifest_changes,
        });
        if plan.changes.is_empty() {
            report["checkpoint"] = revision.into();
        } else if !dry_run {
            report["checkpoint"] = apply_plan(&root, &plan, false, &records, &IdMap::new(), true)?;
        }
        return Ok(report);
    }
    if !matches!(schema, 1 | 2) {
        return Err(refuse("Unsupported source instance schema"));
    }

    let before = old_records(&entries, schema)?;
    let memory = memory_map(&before)?;
    let mut paths = Vec::new();
    let mut directories = Vec::new();
    files(&private, Path::new(""), &mut paths, &mut directories)?;
    paths.sort();
    directories.sort_by_key(|p| (p.components().count(), p.clone()));
    let requests = request_map(&private, &paths, &entries)?;
    let signatures = signature_map(&private, &paths, &before, &memory)?;
    let converted = convert_entries(&entries, &memory, &requests)?;
    let after = replay_entries(&converted)?;
    verify_records(&before, &after, &memory)?;
    let mut plan = Plan::new();
    directory_plan(&mut plan, &directories, &memory, &requests)?;
    let manifest_changes = manifest_plan(&mut plan, &root, &manifest, true)?;
    ignore_plan(&mut plan, &root)?;
    for (name, entry) in &converted {
        let path = Path::new("journal").join(name);
        plan.add(
            &root,
            Some(&path),
            Some(path.clone()),
            path.clone(),
            canonical(entry),
        )?;
    }
    projection_plan(&mut plan, &root, &entries, &after, &memory)?;
    private_plan(
        &mut plan,
        &root,
        &private,
        &paths,
        &memory,
        &requests,
        &signatures,
    )?;
    plan.add(&root, None, None, PathBuf::from(".zion/migrations/legacy-id-map.json"),
        canonical(&json!({"schema": 1, "memory_ids": memory, "request_ids": requests,
            "from_storage_schema": schema, "to_storage_schema": STORAGE_SCHEMA, "source_checkpoint": revision})))?;
    let mut report = json!({"status": if dry_run { "planned" } else { "migrated" }, "dry_run": dry_run,
        "from_storage_schema": schema, "storage_schema": STORAGE_SCHEMA, "rename_private_directory": old,
        "memory_ids": memory.len(), "request_ids": requests.len(), "journal_entries": entries.len(),
        "files_to_change": plan.changes.len(), "directories_to_rename": plan.directories.len(), "before": summary(&before), "after": summary(&after), "visibility_verified":true,
        "source_checkpoint": revision, "manifest_changes": manifest_changes});
    if dry_run {
        return Ok(report);
    }
    report["checkpoint"] = apply_plan(&root, &plan, old, &before, &memory, false)?;
    Ok(report)
}

fn apply_plan(
    root: &Path,
    plan: &Plan,
    old: bool,
    before: &Records,
    memory: &IdMap,
    manifest_only: bool,
) -> Result<Value> {
    let stage = root
        .parent()
        .ok_or_else(fs::corrupt)?
        .join(format!(".zion-migration-{}", fs::random_hex(12)));
    fs::private_directory(&stage)?;
    let receipt = match install(root, &stage, plan, old, before, memory, manifest_only) {
        Ok(receipt) => receipt,
        Err(error) => {
            // Retain backup files on any failed rollback; otherwise remove
            // the disposable staged replacements only.
            if !error.message.contains("rollback failed")
                && !error.message.contains("Migration committed")
            {
                disk::remove_dir_all(&stage)?;
            }
            return Err(error);
        }
    };
    atomic(&root.join(".zion/checkpoint.json"), &canonical(&receipt))?;
    atomic(
        &root.join(".zion/checkpoint-attempt.json"),
        &canonical(&json!({"at":model::now(),"outcome":"ok","push_requested":false})),
    )?;
    disk::remove_dir_all(&stage)?;
    Ok(receipt)
}
