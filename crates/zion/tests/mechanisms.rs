//! Deterministic worker/recall mechanisms through the actual Rust binary.

mod support;

use serde_json::{Value, json};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use support::{BIN, DRIVER, Instance, binding, lines, read_json, write_json};

fn json_files(dir: &Path) -> Vec<(PathBuf, Value)> {
    let mut paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "json"))
        .collect();
    paths.sort();
    paths
        .into_iter()
        .map(|path| {
            let value = read_json(&path);
            (path, value)
        })
        .collect()
}

fn merge_scenario(behaviour: &str) -> (Value, Value, Vec<Value>, Value) {
    let mut instance = Instance::new("retry", &["fixture"]);
    let bound = binding("fixture", "retry");
    instance.serve();
    for (topic, body) in [
        (
            "deploy.gate",
            "Run the gate in crates/example before every release; see #123.",
        ),
        (
            "deploy.gate.part-2",
            "Then call WithWidgetTrace from example/widget/render.go.",
        ),
    ] {
        instance.seed(
            topic,
            body,
            &bound,
            json!({"kind":"procedure","title":"Deploy gate"}),
        );
    }
    instance.stop();
    let calls = instance.directory.0.join("calls.jsonl");
    instance.settings(json!({"extractor":[DRIVER,"retry",calls,behaviour]}));
    let first = instance.cli("consolidate", &[]);
    let again = instance.cli("consolidate", &[]);
    let asked = lines(&calls);
    let state = read_json(&instance.private.join("consolidation.json"));
    (first, again, asked, state)
}

#[test]
fn consolidation_retry_preserves_identifiers_or_declines() {
    let (first, _, asked, _) = merge_scenario("learns");
    assert_eq!(first["merged"], 1);
    assert_eq!(asked.len(), 2);
    let lost = asked[1]["groups"][0]["feedback"]["declined_merges"][0]["lost_identifiers"]
        .as_array()
        .unwrap();
    assert!(lost.contains(&json!("example/widget/render.go")) && lost.contains(&json!("#123")));
    assert!(asked[0]["groups"][0].get("feedback").is_none());
    let (first, again, asked, state) = merge_scenario("repeats");
    assert_eq!(first["merged"], 0);
    assert_eq!(state["declined"].as_object().unwrap().len(), 1);
    assert_eq!(asked.len(), 2);
    assert_eq!(again["groups"], 0);
}

fn release_backoff(instance: &Instance) {
    let path = instance.private.join("extractor-unavailable.json");
    if path.exists() {
        fs::remove_file(path).unwrap();
    }
    for (path, mut job) in json_files(&instance.private.join("jobs")) {
        job.as_object_mut().unwrap().shift_remove("retry_after");
        write_json(&path, &job);
    }
}

#[test]
fn extractor_unavailable_preserves_attempts_and_pauses_queue() {
    let mut instance = Instance::new("unavailable", &["fixture"]);
    instance.serve();
    for session in ["one", "two"] {
        instance.call("observe",json!({"turn":session,"events":[{"id":"e0","role":"user","text":"Always run the gate."}]}),&binding("fixture",session),"codex");
    }
    instance.stop();
    let mode = instance.directory.0.join("mode");
    let calls = instance.directory.0.join("calls");
    let fake = instance.directory.0.join("native-fixture");
    std::os::unix::fs::symlink(DRIVER, &fake).unwrap();
    instance.settings(json!({"extractor":[BIN,"infer-codex","--executable",fake]}));
    let jobs = || {
        json_files(&instance.private.join("jobs"))
            .into_iter()
            .map(|(_, j)| j)
            .collect::<Vec<_>>()
    };
    let attempts = || lines(&calls).len();
    fs::write(&mode, "refused").unwrap();
    instance.cli("reflect", &[]);
    let state = jobs();
    assert_eq!(attempts(), 1, "refused account stops pass");
    assert_eq!(state.len(), 2);
    assert!(
        state
            .iter()
            .all(|j| j["state"] == "pending" && j["attempts"] == 0)
    );
    assert!(state.iter().any(|j| j["error"] == "extractor_unavailable"));
    let waited = instance.cli("reflect", &[]);
    assert_eq!(waited["unavailable"], true);
    assert_eq!(attempts(), 1);
    let mut outcomes = vec![];
    for entry in fs::read_dir(instance.private.join("metrics")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "jsonl") {
            outcomes.extend(
                lines(&path)
                    .into_iter()
                    .filter(|v| v["action"] == "extract")
                    .map(|v| v["outcome"].clone()),
            );
        }
    }
    assert_eq!(outcomes, vec![json!("extractor_unavailable")]);
    // Retained raw evidence is still available for the successful retry.
    assert_eq!(json_files(&instance.private.join("observations")).len(), 2);
    release_backoff(&instance);
    fs::write(&mode, "broken").unwrap();
    instance.cli("reflect", &[]);
    assert!(
        jobs()
            .iter()
            .all(|j| j["attempts"] == 1 && j["error"] == "extractor_failed")
    );
    release_backoff(&instance);
    fs::write(&mode, "ok").unwrap();
    let result = instance.cli("reflect", &[]);
    assert_eq!(result["completed"], 2);
    assert!(jobs().iter().all(|j| j["state"] == "completed"));
}

const DATED: &str = concat!(
    "Run `just verify` in crates/example before every release and call WithWidgetTrace ",
    "from example/widget/render.go; see #123.\n",
    "2024-05-01 the user asked again to run verify first.\n",
    "2024-05-02 the user confirmed once more: verify before release, also for ",
    "NewWidgetRenderEvent changes, and keep the release notes in docs/INDEX.md."
);
const CLEAN: &str = concat!(
    "Run `just verify` in crates/example before every release, including changes to ",
    "NewWidgetRenderEvent, and call WithWidgetTrace from example/widget/render.go; ",
    "see #123. Keep the release notes in docs/INDEX.md."
);

fn condense_scenario(behaviour: &str, dry: bool) -> (Value, Value, Value, Vec<Value>, Value) {
    let mut instance = Instance::new("condense", &["fixture"]);
    let bound = binding("fixture", "condense");
    instance.serve();
    let observed = instance.call(
        "observe",
        json!({"turn":"t","events":[{"id":"e0","role":"user","text":DATED}],"learn":false}),
        &bound,
        "codex",
    );
    instance.call("put",json!({"operation":"seed","scope":"project","topic":"release.verify","kind":"procedure","title":"Verify","body":DATED,"expected_revision":0,
        "sources":[{"event":observed["events"][0],"quote":DATED.lines().next().unwrap()}]}),&bound,"codex");
    let before =
        instance.call("search", json!({"query":"verify release"}), &bound, "codex")["results"][0]
            .clone();
    instance.stop();
    let calls = instance.directory.0.join("calls.jsonl");
    instance.settings(json!({"extractor":[DRIVER,"condense",calls,behaviour,CLEAN]}));
    let args = if dry {
        ["--dry-run"].as_slice()
    } else {
        [].as_slice()
    };
    let first = instance.cli("consolidate", args);
    let again = instance.cli("consolidate", args);
    let asked = if calls.exists() {
        lines(&calls)
    } else {
        vec![]
    };
    instance.serve();
    let after =
        instance.call("search", json!({"query":"verify release"}), &bound, "codex")["results"][0]
            .clone();
    (before, first, again, asked, after)
}

#[test]
fn condense_keeps_evidence_rejects_loss_and_is_dry_run_safe() {
    let (before, first, again, asked, after) = condense_scenario("keeps", false);
    assert_eq!(first["condensed"]["condensed"], 1);
    assert_eq!(after["id"], before["id"]);
    assert_eq!(
        after["revision"].as_i64().unwrap(),
        before["revision"].as_i64().unwrap() + 1
    );
    assert_eq!(after["body"], CLEAN);
    assert_eq!(after["policy"], "condense-v1");
    assert_eq!(after["sources"], before["sources"]);
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["records"][0]["body"], DATED);
    assert_eq!(again["condensed"]["records"], 0);
    let (_, first, _, asked, after) = condense_scenario("drops", false);
    assert_eq!(first["condensed"]["condensed"], 0);
    assert_eq!(after["body"], DATED);
    assert_eq!(after["revision"], 1);
    assert_eq!(asked.len(), 1);
    let (before, first, _, asked, after) = condense_scenario("keeps", true);
    assert_eq!(
        first["condensed"]["report"]["records"][0]["outcome"],
        "proposed"
    );
    assert_eq!(after, before);
    assert_eq!(after["revision"], 1);
    assert_eq!(asked.len(), 2);
}

#[test]
fn recall_context_uses_only_same_session_assistant_tail() {
    let mut instance = Instance::new("recall", &["fixture"]);
    instance.serve();
    let seed = binding("fixture", "seed");
    let release = instance.seed(
        "release.gate",
        "Run the release gate in crates/example before tagging an example release.",
        &seed,
        json!({"kind":"procedure"}),
    )["id"]
        .clone();
    let palette = instance.seed(
        "palette.tokens",
        "The dark palette uses slate tokens for every panel background.",
        &seed,
        json!({"kind":"procedure"}),
    )["id"]
        .clone();
    let working = binding("fixture", "working");
    instance.call("observe",json!({"turn":"previous","events":[
        {"id":"u1","role":"user","text":"What is left before we tag?"},
        {"id":"a1","role":"assistant","text":"Only the release gate in crates/example remains."}],"learn":false}),&working,"codex");
    let found = instance.call(
        "context",
        json!({"query":"继续","budget":6000}),
        &working,
        "codex",
    );
    let cited = |v: &Value, id: &Value| {
        v["citations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == *id)
    };
    assert!(cited(&found, &release));
    assert!(!cited(&found, &palette));
    let other = instance.call(
        "context",
        json!({"query":"继续","budget":6000}),
        &binding("fixture", "other"),
        "codex",
    );
    assert!(!cited(&other, &release));
}

#[test]
fn read_validity_matches_recall_after_expiry_and_forget() {
    let mut instance = Instance::new("read-validity", &["fixture"]);
    instance.serve();
    let bound = binding("fixture", "s");
    let expires = zion_memory::model::instant_now() + 2_000_000;
    let mut ids = Vec::new();
    for (name, extra) in [
        ("active", json!({})),
        ("candidate", json!({"state":"candidate"})),
        (
            "expired",
            json!({"expires_at":zion_memory::model::format_instant(expires)}),
        ),
        ("forgotten", json!({})),
    ] {
        let row = instance.seed(
            &format!("cache.{name}"),
            &format!("The {name} build cache lives under /var/cache/example/{name}."),
            &bound,
            extra,
        );
        ids.push(row["id"].clone());
    }
    instance.call(
        "forget",
        json!({"operation":"forget-0","id":ids[3],"expected_revision":1}),
        &bound,
        "codex",
    );
    let wait = (expires - zion_memory::model::instant_now()).max(0) as u64;
    std::thread::sleep(Duration::from_micros(wait + 20_000));
    let active = instance.call("get", json!({"id":ids[0]}), &bound, "codex");
    assert_eq!(active["id"], ids[0]);
    for id in &ids[1..] {
        let (status, value) = instance.call_raw("get", json!({"id":id}), &bound, "codex");
        assert_eq!(status, 404);
        assert_eq!(value["error"], "not_found");
    }
}

fn age(path: &Path, days: u64) -> SystemTime {
    let stamp = SystemTime::now() - Duration::from_secs(days * 86_400);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    stamp
}

#[test]
fn eval_archive_moves_expired_observations_with_original_mtime() {
    let mut instance = Instance::new("archive", &["fixture"]);
    instance.serve();
    let bound = binding("fixture", "s");
    let observe = |turn: &str| {
        instance.call("observe",json!({"turn":turn,"events":[{"id":"e0","role":"user","text":format!("Prompt {turn}")}],"learn":false}),&bound,"codex")["observation"].as_str().unwrap().to_owned()
    };
    let expired = observe("old");
    let fresh = observe("new");
    let private = &instance.private;
    let observations = private.join("observations");
    let old = observations.join(format!("{expired}.json"));
    let new = observations.join(format!("{fresh}.json"));
    let stamp = age(&old, 3);
    let archive = instance.directory.0.join("archive");
    let stale = archive.join("observations/stale.json");
    write_json(&stale, &json!({}));
    age(&stale, 200);
    instance.settings(json!({"evaluation_archive":{"dir":"relative","days":180}}));
    assert!(!instance.cli_raw("collect", &[]).status.success());
    instance.settings(json!({"evaluation_archive":{"dir":private,"days":180}}));
    assert!(!instance.cli_raw("collect", &[]).status.success());
    assert!(old.is_file());
    instance.settings(json!({"evaluation_archive":{"dir":archive,"days":180}}));
    let result = instance.cli("collect", &[]);
    let moved = archive.join(format!("observations/{expired}.json"));
    assert!(moved.is_file());
    assert!(!old.exists());
    assert_eq!(fs::metadata(&moved).unwrap().modified().unwrap(), stamp);
    assert!(new.is_file());
    assert!(!stale.exists());
    assert_eq!(result["archived_observations"], 1);
    assert_eq!(result["pruned_archive_observations"], 1);
    instance.settings(json!({"evaluation_archive":null}));
    age(&new, 3);
    instance.cli("collect", &[]);
    assert!(!new.exists());
    assert!(!archive.join(format!("observations/{fresh}.json")).exists());
}
