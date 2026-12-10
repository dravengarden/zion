//! Observation admission, durable learning jobs and private input retention.

use super::{Store, get, str_of};
use crate::fs::{self, atomic, load};
use crate::json::{as_int, canonical, digest};
use crate::model::{self, Refusal, Result, identity, now, redact, text};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// Admission bounds raw evidence on disk. Evidence-only turns (no learning job)
/// expire quickly because their events are repeated in the completed segment.
const OBSERVATION_LIMIT: usize = 16384;
const EVIDENCE_ONLY_RETENTION_SECONDS: f64 = 2.0 * 86400.0;

impl Store {
    /// `observe()`: retain one turn's public events and queue it for learning.
    pub fn observe(&self, binding: &Value, request: &Value) -> Result<Value> {
        let turn = identity(request.get("turn"), "turn")?;
        let events = match request.get("events") {
            Some(Value::Array(events)) if (1..=256).contains(&events.len()) => events,
            _ => return Err(Refusal::new("invalid", "Expected one to 256 public events")),
        };
        let mut clean = Vec::with_capacity(events.len());
        let mut seen = HashSet::new();
        for event in events {
            if !event.is_object() {
                return Err(fs::shape());
            }
            let id = identity(event.get("id"), "event")?;
            if !seen.insert(id) {
                return Err(Refusal::new("invalid", "Duplicate event ID"));
            }
            let role = event.get("role").and_then(Value::as_str);
            if !matches!(role, Some("user" | "assistant" | "tool")) {
                return Err(Refusal::new(
                    "invalid",
                    "Only public user, assistant, and tool events are accepted",
                ));
            }
            clean.push(json!({
                "id": id,
                "role": role,
                "text": redact(text(event.get("text"), "event text", 65536)?),
            }));
        }
        self.remember_assistant_tail(binding, &clean);
        let clean = Value::Array(clean);
        if canonical(&clean).len() > 262_144 {
            return Err(Refusal::with_status(
                "capacity",
                "Observation exceeds its byte budget",
                413,
            ));
        }
        let id = digest(&json!([binding, turn]));
        let observation = json!({
            "schema": 1,
            "id": id,
            "binding": binding,
            "turn": turn,
            "events": clean,
            "observed_at": now(),
        });
        let path = self.private.join("observations").join(format!("{id}.json"));
        {
            let _locked = self.lock()?;
            if fs::exists(&path) {
                if get(&load(&path)?, "events") != &clean {
                    return Err(Refusal::with_status(
                        "operation_conflict",
                        "Turn was already captured with different events",
                        409,
                    ));
                }
            } else {
                if fs::listing(&self.private.join("observations"), ".json")?.len()
                    >= OBSERVATION_LIMIT
                {
                    return Err(Refusal::with_status(
                        "capacity",
                        "Observation retention limit reached",
                        503,
                    ));
                }
                atomic(&path, &canonical(&observation))?;
            }
            let job = self.private.join("jobs").join(format!("{id}.json"));
            if !fs::exists(&job) && request.get("learn") != Some(&Value::Bool(false)) {
                atomic(
                    &job,
                    &canonical(&json!({
                        "schema": 1,
                        "id": id,
                        "state": "pending",
                        "attempts": 0,
                        "created_at": now(),
                    })),
                )?;
            }
        }
        let references: Vec<String> = clean
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| format!("{id}:{}", str_of(e, "id")))
            .collect();
        Ok(json!({"observation": id, "events": references}))
    }

    /// `collect()`: expire raw input after learning; memories keep their excerpts.
    /// With an evaluation archive, expired observations and their jobs move
    /// into it instead of being deleted, and it drops entries older than its
    /// own retention.
    pub fn collect(&self, retention_days: i64, archive: Option<&Archive>) -> Result<Value> {
        if !(1..=365).contains(&retention_days) {
            return Err(Refusal::new(
                "config",
                "Raw retention must be one to 365 days",
            ));
        }
        if let Some(archive) = archive {
            // Pruning an archive inside the instance would delete its own
            // observations and pending jobs.
            let root = std::fs::canonicalize(&self.root)?;
            let dir = std::fs::canonicalize(&archive.dir).unwrap_or_else(|_| archive.dir.clone());
            if dir.starts_with(&root) {
                return Err(Refusal::new(
                    "config",
                    "evaluation_archive must be outside the instance",
                ));
            }
        }
        let clock = model::clock();
        let cutoff = clock - retention_days as f64 * 86400.0;
        let evidence_cutoff = cutoff.max(clock - EVIDENCE_ONLY_RETENTION_SECONDS);
        let mut removed = 0;
        let _locked = self.lock()?;
        for path in fs::listing(&self.private.join("observations"), ".json")? {
            let job = self
                .private
                .join("jobs")
                .join(path.file_name().unwrap_or_default());
            let has_job = fs::exists(&job);
            let limit = if has_job { cutoff } else { evidence_cutoff };
            if fs::mtime(&path)? >= limit {
                continue;
            }
            if has_job {
                let state = str_of(&load(&job)?, "state").to_owned();
                if state != "completed" && state != "rejected" {
                    continue;
                }
                retire(&job, archive.map(|a| a.dir.join("jobs")))?;
            }
            retire(&path, archive.map(|a| a.dir.join("observations")))?;
            removed += 1;
        }
        let mut result = json!({"removed_observations": removed, "retention_days": retention_days});
        if let Some(archive) = archive {
            let cutoff = clock - archive.days as f64 * 86400.0;
            let mut pruned = 0;
            for kind in ["observations", "jobs"] {
                let directory = archive.dir.join(kind);
                if !fs::exists(&directory) {
                    continue;
                }
                for path in fs::listing(&directory, ".json")? {
                    if fs::mtime(&path)? < cutoff {
                        std::fs::remove_file(&path)?;
                        pruned += usize::from(kind == "observations");
                    }
                }
            }
            result["archived_observations"] = removed.into();
            result["pruned_archive_observations"] = pruned.into();
            result["archive_days"] = archive.days.into();
        }
        Ok(result)
    }
}

/// A private directory outside the instance that keeps expired raw input for
/// evaluation datasets, with its own retention.
pub struct Archive {
    pub dir: PathBuf,
    pub days: i64,
}

impl Archive {
    /// `evaluation_archive` in instance.json: `{"dir": <absolute path>, "days": 1..=730}`.
    pub fn from_settings(settings: &Value) -> Result<Option<Archive>> {
        let Some(value) = settings.get("evaluation_archive").filter(|v| !v.is_null()) else {
            return Ok(None);
        };
        let dir = value["dir"].as_str().map(PathBuf::from);
        let days = as_int(&value["days"]);
        match (dir, days) {
            (Some(dir), Some(days)) if dir.is_absolute() && (1..=730).contains(&days) => {
                Ok(Some(Archive { dir, days }))
            }
            _ => Err(Refusal::new(
                "config",
                "evaluation_archive needs an absolute dir and one to 730 days",
            )),
        }
    }
}

/// Delete `path`, or move it into `into` keeping its modification time.
fn retire(path: &Path, into: Option<PathBuf>) -> Result<()> {
    let Some(into) = into else {
        std::fs::remove_file(path)?;
        return Ok(());
    };
    fs::private_directory(&into)?;
    let target = into.join(path.file_name().unwrap_or_default());
    if let Err(error) = std::fs::rename(path, &target) {
        // EXDEV: another filesystem. Copy, restore the time retention reads,
        // then delete.
        if error.raw_os_error() != Some(18) {
            return Err(error.into());
        }
        let modified = std::fs::metadata(path)?.modified()?;
        std::fs::copy(path, &target)?;
        std::fs::File::options()
            .write(true)
            .open(&target)?
            .set_modified(modified)?;
        std::fs::remove_file(path)?;
    }
    Ok(())
}
