//! Replay frozen extraction batches using the current worker's durable queue.
//! Only a disposable instance is written; source credentials are never read.

use crate::common::{
    Args, Error, Instance, Result, driver, driver_digest, fail, journal_times, json_paths, print,
    private_write, read_json, sequence_before, text, unique_values,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Instant;
use zion_memory::{
    json::{canonical, digest, number},
    model::{self, timestamp},
};

#[derive(Clone, Debug)]
struct Group {
    lead: String,
    members: Vec<String>,
    created: String,
}
impl Group {
    fn ids(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.lead.as_str()).chain(self.members.iter().map(String::as_str))
    }
    fn view(&self) -> Value {
        json!({"lead":self.lead,"members":self.members})
    }
}

struct Plan {
    observations: BTreeMap<String, Value>,
    groups: Vec<Group>,
    skipped: BTreeMap<&'static str, usize>,
}

struct Selection<'a> {
    start: i64,
    end: i64,
    project: Option<&'a str>,
    owner: &'a str,
    runtime: &'a str,
    limit: usize,
}

fn plan(observations: Vec<Value>, jobs: Vec<Value>, selection: &Selection<'_>) -> Result<Plan> {
    let Selection {
        start,
        end,
        project,
        owner,
        runtime,
        limit,
    } = *selection;
    if start >= end || limit == 0 {
        return fail("Invalid replay window or group limit");
    }
    let mut known = BTreeMap::new();
    for observation in observations {
        let id = text(&observation["id"])?.to_owned();
        if !model::is_hex(&id, 64) {
            return fail("Invalid observation identity");
        }
        known.insert(id, observation);
    }
    let mut by_id = BTreeMap::new();
    for job in jobs {
        by_id.insert(text(&job["id"])?.to_owned(), job);
    }
    let mut skipped = BTreeMap::from([
        ("provider", 0),
        ("project", 0),
        ("no_job", 0),
        ("missing_member", 0),
    ]);
    let mut groups = vec![];
    for (id, observation) in &known {
        let at = timestamp(text(&observation["observed_at"])?)?;
        if !(start..end).contains(&at) {
            continue;
        }
        let binding = &observation["binding"];
        if !matches!(binding["provider"].as_str(), Some("codex" | "claude")) {
            *skipped.get_mut("provider").unwrap() += 1;
            continue;
        }
        if project.is_some_and(|p| binding["project"] != p) {
            *skipped.get_mut("project").unwrap() += 1;
            continue;
        }
        let Some(job) = by_id.get(id).filter(|job| job.get("lead").is_none()) else {
            *skipped.get_mut("no_job").unwrap() += 1;
            continue;
        };
        let members = job["members"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|m| text(m).map(str::to_owned))
            .collect::<Result<Vec<_>>>()?;
        if members.iter().any(|id| !known.contains_key(id)) {
            // Never offer a partial batch as an equal-evidence comparison.
            *skipped.get_mut("missing_member").unwrap() += 1;
            continue;
        }
        groups.push(Group {
            lead: id.clone(),
            members,
            created: text(&job["created_at"])?.to_owned(),
        });
    }
    groups.sort_by(|a, b| (&a.created, &a.lead).cmp(&(&b.created, &b.lead)));
    groups.truncate(limit);
    let mut selected = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for group in &groups {
        let binding = &known[&group.lead]["binding"];
        for id in group.ids() {
            if !seen.insert(id.to_owned()) {
                return fail("Observation appears in multiple selected batches");
            }
            let observation = &known[id];
            if observation["binding"] != *binding
                || binding["owner"] != owner
                || binding["runtime"] != runtime
            {
                return fail("Selected batch does not match owner, runtime and binding");
            }
            if digest(&json!([binding, observation["turn"]])) != id {
                return fail("Frozen observation identity does not match binding and turn");
            }
            if !observation["events"].is_array() {
                return fail("Frozen observation is missing events");
            }
            selected.insert(id.to_owned(), observation.clone());
        }
    }
    Ok(Plan {
        observations: selected,
        groups,
        skipped,
    })
}

fn arm(args: &Args, settings: &Value, binary: &Path) -> Result<Vec<String>> {
    if args.get("driver").is_some()
        && (args.get("model").is_some() || args.get("executable").is_some())
    {
        return fail("Use a driver argv file or model override, not both");
    }
    if let Some(file) = args.get("driver") {
        return driver(&read_json(Path::new(file))?);
    }
    match (args.get("executable"), args.get("model")) {
        (Some(executable), Some(model)) => Ok(vec![
            binary.to_string_lossy().into_owned(),
            "infer-codex".into(),
            "--executable".into(),
            Path::new(executable)
                .canonicalize()?
                .to_string_lossy()
                .into_owned(),
            "--model".into(),
            model.into(),
        ]),
        (None, None) => {
            let mut argv = driver(&settings["extractor"])?;
            let index = argv
                .iter()
                .position(|arg| arg == "infer-codex")
                .filter(|i| *i > 0)
                .ok_or_else(|| {
                    Error::new("Select an infer-codex source driver or explicit --driver argv file")
                })?;
            argv[index - 1] = binary.to_string_lossy().into_owned();
            Ok(argv)
        }
        _ => fail("--executable and --model are required together"),
    }
}

fn copy_journal(source: &Path, target: &Path, sequence: usize) -> Result<usize> {
    let paths = json_paths(source)?;
    if sequence > paths.len() {
        return fail("Frozen journal prefix is unavailable");
    }
    for path in paths.into_iter().take(sequence) {
        let name = path
            .file_name()
            .ok_or_else(|| Error::new("Invalid journal path"))?;
        fs::copy(&path, target.join(name))?;
    }
    Ok(sequence)
}

fn copy_receipt_tree(source: &Path, target: &Path, private: bool) -> Result<()> {
    zion_memory::fs::private_directory(target)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        let text = name
            .to_str()
            .ok_or_else(|| Error::new("Invalid receipt path"))?;
        if text == ".git"
            || text.ends_with(".lock")
            || private
                && (matches!(
                    text,
                    "access.json" | "operator.json" | "codex.json" | "claude.json" | "runtime.json"
                ) || text.contains("enrollment"))
        {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_receipt_tree(
                &entry.path(),
                &target.join(&name),
                private || text == ".zion",
            )?;
        } else if kind.is_file() {
            fs::copy(entry.path(), target.join(&name))?;
        } else {
            return fail("Unexpected non-regular disposable state");
        }
    }
    Ok(())
}

pub fn run(args: &Args) -> Result<bool> {
    args.validate(
        &[
            "zion",
            "instance-json",
            "journal",
            "observations",
            "jobs",
            "from",
            "to",
            "owner",
            "runtime",
            "project",
            "limit",
            "out",
            "driver",
            "executable",
            "model",
        ],
        &["dry-run"],
    )?;
    let start = timestamp(args.require("from")?)?;
    let end = timestamp(args.require("to")?)?;
    let owner = args.require("owner")?;
    let runtime = args.require("runtime")?;
    let source = Path::new(args.require("journal")?);
    let settings = read_json(Path::new(args.require("instance-json")?))?;
    let binary = args.binary()?;
    let argv = arm(args, &settings, &binary)?;
    let plan = plan(
        unique_values(&args.many("observations")?)?,
        unique_values(&args.many("jobs")?)?,
        &Selection {
            start,
            end,
            project: args.get("project"),
            owner,
            runtime,
            limit: args.count("limit", usize::MAX)?,
        },
    )?;
    let sequence = sequence_before(&journal_times(source)?, start);
    let mut summary = json!({"schema":"zion.extraction-replay/v1","driver_identity":driver_digest(&argv),
        "window":{"from":args.require("from")?,"to":args.require("to")?,"project":args.get("project")},
        "journal_sequence":sequence,"observations":plan.observations.len(),"skipped":plan.skipped,
        "groups":plan.groups.iter().map(Group::view).collect::<Vec<_>>()});
    print(
        &json!({"journal_sequence":sequence,"groups":plan.groups.len(),"observations":plan.observations.len(),"skipped":plan.skipped,"driver_identity":summary["driver_identity"]}),
    );
    if args.flag("dry-run") {
        return Ok(true);
    }
    let output = PathBuf::from(args.require("out")?);
    if output.exists() {
        return fail("Replay output directory must be new");
    }
    let projects = settings["projects"]
        .as_array()
        .ok_or_else(|| Error::new("Source manifest needs projects"))?
        .iter()
        .map(|v| text(v).map(str::to_owned))
        .collect::<Result<Vec<_>>>()?;
    for value in plan.observations.values() {
        let project = text(&value["binding"]["project"])?;
        if !projects.iter().any(|p| p == "*" || p == project) {
            return fail("Selected observation is outside source project grants");
        }
    }
    let instance = Instance::new(binary, owner, runtime, &projects)?;
    summary["journal_entries"] =
        copy_journal(source, &instance.root.join("journal"), sequence)?.into();
    instance.settings(json!({"extractor":argv,"extraction_idle_seconds":0,"consolidation_interval_seconds":0,"push":false,"evaluation_archive":null,
        "raw_retention_days":settings["raw_retention_days"].as_i64().unwrap_or(14)}))?;
    let status = instance.cli("status", &[])?;
    if status["sequence"] != sequence {
        return fail("Frozen journal replay sequence mismatch");
    }
    summary["store_before"] = status["memories"].clone();
    // Create output before running inference. It remains private and contains
    // explicit progress even if a group fails; never overwrite an old run.
    if let Some(parent) = output.parent().filter(|p| !p.as_os_str().is_empty()) {
        zion_memory::fs::private_directory(parent)?;
    }
    std::fs::DirBuilder::new().mode(0o700).create(&output)?;
    let mut results = vec![];
    let mut complete = true;
    for (index, group) in plan.groups.iter().enumerate() {
        // Preserve exact original observation bytes/clock and the recorded
        // membership. The worker's resume path honors a lead's member list,
        // so scheduling latency cannot change the inference batch.
        for id in group.ids() {
            let observation = &plan.observations[id];
            zion_memory::fs::atomic(
                &instance.private.join(format!("observations/{id}.json")),
                &canonical(observation),
            )?;
            let mut job = json!({"schema":1,"id":id,"state":"pending","attempts":0,"created_at":group.created});
            if id == group.lead {
                job["members"] = json!(group.members);
            }
            zion_memory::fs::atomic(
                &instance.private.join(format!("jobs/{id}.json")),
                &canonical(&job),
            )?;
        }
        let start = Instant::now();
        let outcome = instance.cli("reflect", &[]);
        let elapsed = number(start.elapsed().as_secs_f64());
        let job = read_json(&instance.private.join(format!("jobs/{}.json", group.lead)))?;
        let finished = matches!(job["state"].as_str(), Some("completed" | "rejected"));
        let reflect = outcome.unwrap_or_else(|_| json!({"error":"reflection_refused"}));
        let result = json!({"group":index,"job":group.lead,"state":job["state"],"error":job["error"],"members":group.members.len(),
            "entries":job["entries"],"receipts":job["receipts"],"memories":job["result"]["memories"],"usage":job["result"]["_usage"],"elapsed":elapsed,
            "reflect":reflect});
        results.push(result);
        print(
            &json!({"group":index,"of":plan.groups.len(),"members":group.members.len(),"state":job["state"],"elapsed":elapsed}),
        );
        if !finished {
            complete = false;
            break;
        }
    }
    summary["results"] = json!(results);
    summary["store_after"] = instance.cli("status", &[])?["memories"].clone();
    summary["complete"] = complete.into();
    copy_receipt_tree(&instance.root, &output.join("instance"), false)?;
    private_write(&output.join("summary.json"), &summary)?;
    print(&json!({"complete":complete,"jobs":results.len(),"store_after":summary["store_after"]}));
    Ok(complete)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn observation(bound: &Value, turn: &str, at: &str) -> Value {
        json!({"id":digest(&json!([bound,turn])),"binding":bound,"turn":turn,"observed_at":at,"events":[{"id":"u1","role":"user","text":"synthetic"}]})
    }
    #[test]
    fn replay_preserves_exact_members_and_rejects_mixed_binding() {
        let binding = json!({"owner":"alice","runtime":"local","provider":"codex","project":"example","machine":"host-a","session":"s"});
        let old = observation(&binding, "one", "2024-05-01T00:00:00Z");
        let lead = observation(&binding, "two", "2024-05-02T00:00:00Z");
        let job =
            json!({"id":lead["id"],"created_at":"2024-05-02T00:00:00Z","members":[old["id"]]});
        let start = timestamp("2024-05-02T00:00:00Z").unwrap();
        let end = timestamp("2024-05-03T00:00:00Z").unwrap();
        let result = plan(
            vec![old.clone(), lead.clone()],
            vec![job.clone()],
            &Selection {
                start,
                end,
                project: None,
                owner: "alice",
                runtime: "local",
                limit: 10,
            },
        )
        .unwrap();
        assert_eq!(result.groups.len(), 1);
        assert_eq!(result.groups[0].members, vec![old["id"].as_str().unwrap()]);
        assert_eq!(result.observations.len(), 2);
        let incomplete = plan(
            vec![lead.clone()],
            vec![job.clone()],
            &Selection {
                start,
                end,
                project: None,
                owner: "alice",
                runtime: "local",
                limit: 10,
            },
        )
        .unwrap();
        assert!(incomplete.groups.is_empty());
        assert_eq!(incomplete.skipped["missing_member"], 1);
        let mut invalid = old;
        invalid["binding"]["project"] = "other".into();
        assert!(
            plan(
                vec![invalid, lead],
                vec![job],
                &Selection {
                    start,
                    end,
                    project: None,
                    owner: "alice",
                    runtime: "local",
                    limit: 10
                }
            )
            .is_err()
        );
    }
}
