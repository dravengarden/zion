//! Offline instance migration and explicit read-only native import.

mod instance;
pub use instance::migrate_instance;

use crate::json::digest;
use crate::model::{Refusal, Result, redact};
use crate::store::Store;
use serde_json::{Value, json};
use std::path::Path;

fn bodies_from_database(
    source: &Path,
    threads: Option<&[String]>,
) -> Result<Vec<(String, String)>> {
    let unsupported = || Refusal::new("import", "Unsupported native memory database");
    // The source stays open read-only: no schema writes or copying auth.
    let connection = rusqlite::Connection::open_with_flags(
        source,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| unsupported())?;
    connection
        .execute_batch("PRAGMA query_only=ON")
        .map_err(|_| unsupported())?;
    let mut statement = connection
        .prepare("SELECT thread_id, raw_memory FROM stage1_outputs ORDER BY thread_id")
        .map_err(|_| unsupported())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|_| unsupported())?;
    let mut entries = Vec::new();
    for row in rows {
        let (thread, body) = row.map_err(|_| unsupported())?;
        if threads.is_some_and(|threads| !threads.contains(&thread)) {
            continue;
        }
        entries.push((thread, body));
        if entries.len() > 2048 {
            return Err(Refusal::new(
                "capacity",
                "Select a bounded set of native threads",
            ));
        }
    }
    Ok(entries)
}

/// `import_native()`: bounded Markdown or Codex stage1 memories become
/// candidates (or, explicitly, active) project memories.
pub fn import_native(
    store: &Store,
    binding: &Value,
    source: &Path,
    activate: bool,
    threads: Option<&[String]>,
) -> Result<Value> {
    if crate::fs::is_symlink(source) || !source.is_file() {
        return Err(Refusal::new(
            "import",
            "Import requires an explicit regular file",
        ));
    }
    let resolved = source.canonicalize()?;
    let entries = match source.extension().and_then(|e| e.to_str()) {
        Some("sqlite") => {
            if binding["provider"] != "codex" {
                return Err(Refusal::new(
                    "import",
                    "This database reader supports Codex stage1 only",
                ));
            }
            bodies_from_database(&resolved, threads)?
        }
        Some("md") if std::fs::metadata(source)?.len() <= 4 * 1024 * 1024 => {
            let name = source
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            // Path.read_text() decodes with universal newlines.
            let text = std::fs::read_to_string(source).map_err(|_| crate::fs::shape())?;
            vec![(name, text.replace("\r\n", "\n").replace('\r', "\n"))]
        }
        _ => {
            return Err(Refusal::new(
                "import",
                "Expected a bounded Markdown file or Codex memory database",
            ));
        }
    };
    let provider = binding["provider"].as_str().unwrap_or_default();
    let file_name = source
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let mut receipts = Vec::new();
    for (origin, body) in &entries {
        let body: Vec<char> = redact(body).chars().collect();
        for (part, chunk) in body.chunks(3000).enumerate() {
            let fragment: String = chunk.iter().collect();
            if !crate::text::has_content(&fragment) {
                continue;
            }
            let key = digest(&json!([
                provider,
                resolved.to_string_lossy(),
                origin,
                part,
                fragment
            ]));
            let origin_title: String = origin.chars().take(120).collect();
            let request = json!({
                "operation": format!("import-{key}"),
                "scope": "project",
                "topic": format!("legacy-{}", &key[..32]),
                "kind": "fact",
                "title": format!("Imported {provider} memory: {origin_title} ({})", part + 1),
                "body": fragment,
                "expected_revision": 0,
                "state": if activate { "active" } else { "candidate" },
                "sources": [{
                    "event": "operator",
                    "quote": format!("Read-only legacy import: {file_name}; source {origin}; SHA256 {key}. Legacy claims need revalidation."),
                }],
                "policy": "legacy-import-v1",
            });
            receipts.push(store.put(binding, &request, true, None)?);
        }
    }
    Ok(json!({
        "source_entries": entries.len(),
        "imported_chunks": receipts.len(),
        "state": if activate { "active" } else { "candidate" },
        "receipts": receipts,
    }))
}
