//! Public-tree scan. Exact reviewed-file pins do not suppress private-name or
//! token scans. Archive inspection does not extract anything to disk.

use flate2::read::GzDecoder;
use regex::{Regex, RegexBuilder};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

pub const INTERNAL_IDENTIFIERS: &[&str] = &[
    "draven",
    "dravengarden",
    "columbus",
    "suger",
    "matrix-acceptance",
    "zion-acceptance",
    "matrix-ovh",
    "zion-ovh",
    "hawk",
    "falcon",
    "ovh",
    "sparrow",
    "macbook",
    "stormbird",
    "cowboy",
];
#[rustfmt::skip]
pub const INTERNAL_PATHS: &[&str] = &[
    "/home/",
    "/Users/",
    "/srv/storage",
];
pub const COPYRIGHT_LINE: &str = "Copyright (c) 2026 Draven Garden / Zion Contributors";
pub const CHECKER: &str = "crates/zion/tests/support/hygiene.rs";
pub const ALLOWLIST: &str = "fixtures/public-hygiene-allowlist.json";
pub const ZION_REPO_URL: &str = "https://github.com/dravengarden/zion.git";
pub const BLITZ_REPO_URL: &str = "https://github.com/dravengarden/blitz-mcp.git";
pub const VASCO_FLAKE_URL: &str =
    "github:dravengarden/vasco/27001c17ef4ac85a675dcefd6d0d504734df92d9";
pub const VASCO_LOCK_OWNER_LINE: &str = r#"        "owner": "dravengarden","#;
pub const ARCHIVE: &str = "fixtures/blackbox/base.tar.gz";
pub const TRANSCRIPT: &str = "fixtures/blackbox/transcript.json";
pub const SCENARIO: &str = "fixtures/blackbox/scenario.json";
const REVIEWED: &[&str] = &["Cargo.lock", "flake.lock", ARCHIVE, TRANSCRIPT, SCENARIO];
const BASE_DIRS: &[&str] = &[
    "base",
    "base/.matrix",
    "base/.matrix/jobs",
    "base/.matrix/observations",
    "base/journal",
    "base/memories",
];
const BASE_FILES: &[&str] = &[
    "base/.gitignore",
    "base/instance.json",
    "base/.matrix/access.json",
    "base/.matrix/operator.json",
    "base/.matrix/codex.json",
    "base/.matrix/claude.json",
    "base/.matrix/writer.lock",
];
const MAX_ARCHIVE_BYTES: u64 = 16 * 1024 * 1024;

static DENIED: LazyLock<Regex> = LazyLock::new(|| {
    RegexBuilder::new(
        &INTERNAL_IDENTIFIERS
            .iter()
            .chain(INTERNAL_PATHS)
            .map(|s| regex::escape(s))
            .collect::<Vec<_>>()
            .join("|"),
    )
    .case_insensitive(true)
    .build()
    .unwrap()
});
static LONG_HEX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)[0-9a-f]{32,}").unwrap());
static CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)-----BEGIN [A-Z ]*PRIVATE KEY-----|\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,})").unwrap()
});
static RULE_LINES: LazyLock<BTreeSet<String>> = LazyLock::new(|| {
    let mut lines: BTreeSet<String> = INTERNAL_IDENTIFIERS
        .iter()
        .chain(INTERNAL_PATHS)
        .map(|s| format!("    \"{s}\","))
        .collect();
    for (name, value) in [
        ("COPYRIGHT_LINE", COPYRIGHT_LINE),
        ("ZION_REPO_URL", ZION_REPO_URL),
        ("BLITZ_REPO_URL", BLITZ_REPO_URL),
        ("VASCO_FLAKE_URL", VASCO_FLAKE_URL),
    ] {
        lines.insert(format!("pub const {name}: &str = \"{value}\";"));
        lines.insert(format!("    \"{value}\";"));
    }
    lines.insert(format!(
        "pub const VASCO_LOCK_OWNER_LINE: &str = r#\"{VASCO_LOCK_OWNER_LINE}\"#;"
    ));
    lines
});

pub fn checksum(bytes: &[u8]) -> String {
    zion_memory::json::hex(&Sha256::digest(bytes))
}
fn invalid() -> io::Error {
    io::Error::other("invalid public hygiene input")
}
pub fn git(root: &Path, args: &[&str]) -> io::Result<Vec<u8>> {
    let output = Command::new("git")
        .args(["--no-optional-locks", "-C"])
        .arg(root)
        .args(args)
        .output()?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(io::Error::other("Git tree inspection failed"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    File,
    Symlink,
    Unsupported,
}
#[derive(Debug)]
pub struct Entry {
    pub path: String,
    pub data: Vec<u8>,
    pub kind: Kind,
}
impl Entry {
    pub fn file(path: &str, data: impl AsRef<[u8]>) -> Self {
        Self {
            path: path.into(),
            data: data.as_ref().to_vec(),
            kind: Kind::File,
        }
    }
}

#[derive(Default)]
pub struct Allowlist {
    pub reviewed: BTreeMap<String, String>,
    pub literals: BTreeMap<String, BTreeSet<String>>,
}

fn object_keys(value: &Value) -> io::Result<BTreeSet<&str>> {
    Ok(value
        .as_object()
        .ok_or_else(invalid)?
        .keys()
        .map(String::as_str)
        .collect())
}
fn keys<'a>(values: &[&'a str]) -> BTreeSet<&'a str> {
    values.iter().copied().collect()
}
fn long_hex(value: &str) -> bool {
    value.len() >= 32 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Allowlist {
    pub fn load(path: &Path) -> io::Result<Self> {
        let data: Value = serde_json::from_slice(&fs::read(path)?).map_err(|_| invalid())?;
        if object_keys(&data)? != keys(&["reviewed_files", "hex_literals"])
            || object_keys(&data["reviewed_files"])? != keys(REVIEWED)
        {
            return Err(invalid());
        }
        let mut allow = Self::default();
        for (name, rule) in data["reviewed_files"].as_object().ok_or_else(invalid)? {
            let sha = rule["sha256"].as_str().ok_or_else(invalid)?;
            if object_keys(rule)? != keys(&["sha256", "reason"])
                || !zion_memory::model::is_hex(sha, 64)
                || rule["reason"].as_str().is_none_or(|s| s.trim().is_empty())
            {
                return Err(invalid());
            }
            allow.reviewed.insert(name.clone(), sha.into());
        }
        for (name, rule) in data["hex_literals"].as_object().ok_or_else(invalid)? {
            if REVIEWED.contains(&name.as_str())
                || [CHECKER, ALLOWLIST].contains(&name.as_str())
                || object_keys(rule)? != keys(&["reason", "values"])
                || rule["reason"].as_str().is_none_or(|s| s.trim().is_empty())
            {
                return Err(invalid());
            }
            let values = rule["values"].as_array().ok_or_else(invalid)?;
            let mut unique = BTreeSet::new();
            for value in values {
                let value = value.as_str().filter(|v| long_hex(v)).ok_or_else(invalid)?;
                if !unique.insert(value.to_owned()) {
                    return Err(invalid());
                }
            }
            if unique.is_empty() {
                return Err(invalid());
            }
            allow.literals.insert(name.clone(), unique);
        }
        Ok(allow)
    }

    fn manifest_hex(&self) -> BTreeSet<String> {
        self.reviewed
            .values()
            .cloned()
            .chain(self.literals.values().flatten().cloned())
            .collect()
    }
}

pub fn worktree_entries(root: &Path) -> io::Result<Vec<Entry>> {
    let raw = git(
        root,
        &[
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ],
    )?;
    let names = std::str::from_utf8(&raw)
        .map_err(|_| invalid())?
        .split('\0')
        .filter(|n| !n.is_empty())
        .collect::<BTreeSet<_>>();
    let mut result = Vec::new();
    for name in names {
        let relative = Path::new(name);
        if relative.is_absolute()
            || relative
                .components()
                .any(|c| !matches!(c, std::path::Component::Normal(_)))
        {
            return Err(invalid());
        }
        let path = root.join(relative);
        let parent = path.parent().ok_or_else(invalid)?;
        match parent.canonicalize() {
            Ok(resolved) if resolved != parent => {
                result.push(Entry {
                    path: name.into(),
                    data: vec![],
                    kind: Kind::Unsupported,
                });
                continue;
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let (kind, data) = if meta.file_type().is_symlink() {
            (
                Kind::Symlink,
                fs::read_link(path)?
                    .into_os_string()
                    .into_string()
                    .map_err(|_| invalid())?
                    .into_bytes(),
            )
        } else if meta.is_file() {
            (Kind::File, fs::read(path)?)
        } else {
            (Kind::Unsupported, vec![])
        };
        result.push(Entry {
            path: name.into(),
            data,
            kind,
        });
    }
    Ok(result)
}

pub fn ref_entries(root: &Path, reference: &str) -> io::Result<Vec<Entry>> {
    let revision = format!("{reference}^{{tree}}");
    let tree = String::from_utf8(git(
        root,
        &["rev-parse", "--verify", "--end-of-options", &revision],
    )?)
    .map_err(|_| invalid())?;
    let raw = git(root, &["ls-tree", "-rz", "--full-tree", tree.trim()])?;
    let mut result = vec![];
    for row in std::str::from_utf8(&raw)
        .map_err(|_| invalid())?
        .split('\0')
        .filter(|r| !r.is_empty())
    {
        let (metadata, name) = row.split_once('\t').ok_or_else(invalid)?;
        let fields: Vec<&str> = metadata.split_whitespace().collect();
        let [mode, kind, id] = fields.as_slice() else {
            return Err(invalid());
        };
        let (data, kind) = if *kind != "blob" {
            (vec![], Kind::Unsupported)
        } else {
            (
                git(root, &["cat-file", "blob", id])?,
                if *mode == "120000" {
                    Kind::Symlink
                } else {
                    Kind::File
                },
            )
        };
        result.push(Entry {
            path: name.into(),
            data,
            kind,
        });
    }
    Ok(result)
}

fn without_public_urls(path: &str, line: &str) -> String {
    let url = match path {
        "README.md" => ZION_REPO_URL,
        "Cargo.lock" | "crates/zion/Cargo.toml" => BLITZ_REPO_URL,
        "flake.nix" => VASCO_FLAKE_URL,
        _ => return line.into(),
    };
    let pattern = Regex::new(&format!(r#"{}([\s"'?#)`]|$)"#, regex::escape(url))).unwrap();
    pattern
        .replace_all(line, |caps: &regex::Captures<'_>| {
            format!("<public-repo>{}", &caps[1])
        })
        .into_owned()
}

pub fn scan_text(
    path: &str,
    data: &[u8],
    allowed: &BTreeSet<String>,
    reviewed: bool,
) -> Vec<String> {
    let Ok(source) = std::str::from_utf8(data) else {
        return vec![format!("{path}: unreviewed binary or non-UTF-8 content")];
    };
    if source.contains('\0') {
        return vec![format!("{path}: unreviewed binary content")];
    }
    let mut problems = vec![];
    for (index, line) in source.lines().enumerate() {
        if (path == CHECKER && RULE_LINES.contains(line))
            || (path == "LICENSE" && line == COPYRIGHT_LINE)
            || (path == "flake.lock" && reviewed && line == VASCO_LOCK_OWNER_LINE)
        {
            continue;
        }
        let text = without_public_urls(path, line);
        let location = format!("{path}:{}", index + 1);
        if DENIED.is_match(&text) {
            problems.push(format!("{location}: private identifier/path"));
        }
        if CREDENTIAL.is_match(&text) {
            problems.push(format!("{location}: credential-like content"));
        }
        if !reviewed
            && LONG_HEX
                .find_iter(&text)
                .any(|m| !allowed.contains(m.as_str()))
        {
            problems.push(format!("{location}: unreviewed long hexadecimal literal"));
        }
    }
    problems
}

pub fn fixture_tokens(path: &str, data: &[u8]) -> Vec<String> {
    let Ok(value) = serde_json::from_slice::<Value>(data) else {
        return vec![format!("{path}: invalid fixture JSON")];
    };
    fn walk(
        node: &Value,
        schema_properties: bool,
        scenario: bool,
        problems: &mut BTreeSet<&'static str>,
    ) {
        match node {
            Value::Object(object) => {
                for (key, child) in object {
                    if key == "token"
                        && !["operator", "codex", "claude"].iter().any(|p| {
                            child
                                == &Value::String(format!(
                                    "synthetic-fixture-credential-for-{p}-only"
                                ))
                        })
                    {
                        problems.insert("fixture credential is not a known synthetic token");
                    }
                    let allowed_token = child.is_null()
                        || child.as_str().is_some_and(|s| {
                            matches!(s, "" | "<ephemeral>" | "<token>")
                                || scenario && matches!(s, "bad" | "abc.def" | "cursor")
                        })
                        || schema_properties && child.is_object();
                    if matches!(key.as_str(), "cursor" | "snapshot") && !allowed_token {
                        problems.insert("fixture contains a signed ephemeral token");
                    }
                    walk(
                        child,
                        key == "properties" && node["type"] == "object",
                        scenario,
                        problems,
                    );
                }
            }
            Value::Array(items) => {
                for child in items {
                    walk(child, false, scenario, problems);
                }
            }
            _ => {}
        }
    }
    let mut problems = BTreeSet::new();
    walk(&value, false, path == SCENARIO, &mut problems);
    problems
        .into_iter()
        .map(|rule| format!("{path}: {rule}"))
        .collect()
}

pub fn scan_archive(entry: &Entry, reviewed: bool) -> Vec<String> {
    let mut problems = vec![];
    let result = (|| -> io::Result<BTreeSet<String>> {
        let mut plain = Vec::new();
        GzDecoder::new(entry.data.as_slice())
            .take(MAX_ARCHIVE_BYTES + 1)
            .read_to_end(&mut plain)?;
        if plain.len() as u64 > MAX_ARCHIVE_BYTES {
            return Err(invalid());
        }
        let mut archive = tar::Archive::new(plain.as_slice());
        let mut seen = BTreeSet::new();
        for item in archive.entries()?.raw(true) {
            let mut item = item?;
            let name = item
                .path()?
                .to_str()
                .ok_or_else(invalid)?
                .trim_end_matches('/')
                .to_owned();
            let path = format!("{}!/{name}", entry.path);
            let header = item.header();
            if !seen.insert(name.clone()) {
                problems.push(format!("{path}: duplicate archive member"));
            }
            let kind = header.entry_type();
            if kind.is_dir() && !BASE_DIRS.contains(&name.as_str())
                || kind.is_file() && !BASE_FILES.contains(&name.as_str())
            {
                problems.push(format!("{path}: unexpected fixture member"));
            }
            if !(kind.is_dir() || kind.is_file()) {
                problems.push(format!("{path}: fixture contains a link or special member"));
                continue;
            }
            let neutral = header.uid()? == 0
                && header.gid()? == 0
                && header.mtime()? == 0
                && header.mode()? == if kind.is_dir() { 0o700 } else { 0o600 }
                && header
                    .username()
                    .map_err(|_| invalid())?
                    .unwrap_or("")
                    .is_empty()
                && header
                    .groupname()
                    .map_err(|_| invalid())?
                    .unwrap_or("")
                    .is_empty();
            if !neutral {
                problems.push(format!("{path}: non-neutral fixture metadata"));
            }
            if DENIED.is_match(&name) {
                problems.push(format!("{path}: private identifier/path"));
            }
            if LONG_HEX.is_match(&name) {
                problems.push(format!("{path}: unreviewed hexadecimal member name"));
            }
            if kind.is_file() {
                if item.size() > 4 * 1024 * 1024 {
                    problems.push(format!("{path}: oversized fixture member"));
                    continue;
                }
                let mut bytes = vec![];
                item.read_to_end(&mut bytes)?;
                problems.extend(scan_text(&path, &bytes, &BTreeSet::new(), reviewed));
                if name.ends_with(".json") {
                    problems.extend(fixture_tokens(&path, &bytes));
                }
            }
        }
        Ok(seen)
    })();
    match result {
        Ok(seen)
            if seen
                == BASE_DIRS
                    .iter()
                    .chain(BASE_FILES)
                    .map(|s| (*s).to_owned())
                    .collect() => {}
        Ok(_) => problems.push(format!(
            "{}: unexpected/missing base-instance members",
            entry.path
        )),
        Err(_) => problems.push(format!("{}: invalid fixture archive", entry.path)),
    }
    problems
}

pub fn scan_entry(entry: &Entry, allowlist: &Allowlist) -> Vec<String> {
    let path = &entry.path;
    let mut problems = vec![];
    if DENIED.is_match(path) {
        problems.push(format!("{path}: private identifier/path in filename"));
    }
    if LONG_HEX.is_match(path) {
        problems.push(format!("{path}: unreviewed long hexadecimal filename"));
    }
    let parts: Vec<&str> = path.split('/').collect();
    if parts
        .iter()
        .any(|part| matches!(*part, ".zion" | ".matrix" | ".git"))
        || path == "instance.json"
        || parts
            .first()
            .is_some_and(|s| matches!(*s, "journal" | "memories"))
        || parts.last() == Some(&"access.json")
    {
        problems.push(format!(
            "{path}: instance state cannot be in the product tree"
        ));
    }
    let pin = allowlist.reviewed.get(path);
    let reviewed = pin.is_some_and(|p| *p == checksum(&entry.data));
    if pin.is_some() && !reviewed {
        problems.push(format!(
            "{path}: reviewed dependency/fixture bytes changed; review the allowance"
        ));
    }
    match entry.kind {
        Kind::Symlink => {
            if path != "CLAUDE.md" || entry.data != b"AGENTS.md" {
                problems.push(format!("{path}: unreviewed symlink"));
            }
            problems.extend(scan_text(path, &entry.data, &BTreeSet::new(), false));
            return problems;
        }
        Kind::Unsupported => {
            problems.push(format!("{path}: unreviewed non-regular file"));
            return problems;
        }
        Kind::File => {}
    }
    if path == ARCHIVE {
        problems.extend(scan_archive(entry, reviewed));
        return problems;
    }
    let allowed = if path == ALLOWLIST {
        allowlist.manifest_hex()
    } else {
        allowlist.literals.get(path).cloned().unwrap_or_default()
    };
    problems.extend(scan_text(path, &entry.data, &allowed, reviewed));
    if path == TRANSCRIPT || path == SCENARIO {
        problems.extend(fixture_tokens(path, &entry.data));
    }
    if allowlist.literals.contains_key(path) {
        let found: BTreeSet<String> = LONG_HEX
            .find_iter(&String::from_utf8_lossy(&entry.data))
            .map(|m| m.as_str().to_owned())
            .collect();
        if !allowed.is_subset(&found) {
            problems.push(format!(
                "{path}: unused hex-literal allowance; narrow the rule"
            ));
        }
    }
    problems
}

pub fn check(entries: &[Entry], allowlist: &Allowlist) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut problems = vec![];
    for entry in entries {
        seen.insert(entry.path.as_str());
        problems.extend(scan_entry(entry, allowlist));
    }
    for name in allowlist.reviewed.keys().chain(allowlist.literals.keys()) {
        if !seen.contains(name.as_str()) {
            problems.push(format!("{name}: obsolete/missing hygiene allowance target"));
        }
    }
    problems
}

pub fn safe_diagnostic(message: &str) -> String {
    let message = CREDENTIAL.replace_all(message, "<credential>");
    let message = LONG_HEX.replace_all(&message, "<hex>");
    // Diagnostics must not echo matching private identifiers, including in file paths.
    DENIED.replace_all(&message, "<private>").into_owned()
}

pub fn allowed_source_language(path: &str) -> bool {
    let extension = PathBuf::from(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_owned);
    !matches!(
        extension.as_deref(),
        Some("py" | "js" | "ts" | "c" | "capnp")
    ) || path == "specs/vasco-spec.ts"
}
