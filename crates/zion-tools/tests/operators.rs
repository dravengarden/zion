//! Operator CLI smoke tests: actual workspace binaries, synthetic data only.

use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use zion_memory::json::{canonical, digest};

const TOOLS: &str = env!("CARGO_BIN_EXE_zion-tools");
struct Temp(PathBuf);
impl Temp {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "zion-operator-fixture-{}",
            zion_memory::fs::random_hex(12)
        ));
        zion_memory::fs::private_directory(&path).unwrap();
        Self(path)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn sibling(name: &str) -> PathBuf {
    let path = Path::new(TOOLS).parent().unwrap().join(name);
    assert!(
        path.is_file(),
        "build workspace binaries before running operator tests"
    );
    path
}
fn run(args: &[&str]) -> Output {
    Command::new(TOOLS).args(args).output().unwrap()
}
fn ok(args: &[&str]) -> Value {
    let output = run(args);
    assert!(
        output.status.success(),
        "{:?}: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_str(
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .last()
            .unwrap(),
    )
    .unwrap()
}
fn write(path: &Path, value: &Value) {
    zion_memory::fs::atomic(path, &canonical(value)).unwrap();
}
fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn benchmark_and_quality_use_disposable_current_binary() {
    let temp = Temp::new();
    let zion = sibling("zion");
    let driver = sibling("zion-fixture-driver");
    let bench = temp.0.join("benchmark.json");
    let value = ok(&[
        "benchmark",
        "--zion",
        zion.to_str().unwrap(),
        "--output",
        bench.to_str().unwrap(),
    ]);
    assert_eq!(value["corpus"], 128);
    assert_eq!(value["iterations"], 21);
    assert_eq!(value["calls_per_task"], 6.0);
    assert_eq!(value["equal_result"], true);
    assert!(value["response_bytes_per_task"].as_f64().unwrap() > 0.0);
    assert_eq!(read(&bench), value);
    let config = temp.0.join("driver.json");
    write(&config, &json!([driver, "quality"]));
    let report = temp.0.join("quality.json");
    let args = [
        "evaluate",
        "--zion",
        zion.to_str().unwrap(),
        "--driver",
        config.to_str().unwrap(),
        "--report",
        report.to_str().unwrap(),
    ];
    let result = run(&args);
    assert!(
        result.status.success(),
        "{}; {}",
        String::from_utf8_lossy(&result.stderr),
        String::from_utf8_lossy(&result.stdout)
    );
    let checked = read(&report);
    assert_eq!(checked["accepted"], true);
    assert_eq!(checked["checks"].as_array().unwrap().len(), 11);
    assert_eq!(checked["extractions"].as_array().unwrap().len(), 3);
    // A real output path is new-only; retry cannot overwrite the receipt.
    assert!(!run(&args).status.success());
    assert_eq!(read(&report), checked);
}

#[test]
fn dataset_and_replay_keep_sources_private_and_frozen() {
    let temp = Temp::new();
    let observations = temp.0.join("observations");
    let jobs = temp.0.join("jobs");
    let journal = temp.0.join("journal");
    for dir in [&observations, &jobs, &journal] {
        fs::create_dir(dir).unwrap();
    }
    let bound = json!({"owner":"alice","provider":"codex","runtime":"local","project":"example","machine":"host-a","session":"s"});
    let make = |turn: &str, at: &str, body: &str| {
        let id = digest(&json!([bound, turn]));
        json!({"schema":1,"id":id,"turn":turn,"binding":bound,"observed_at":at,"events":[
            {"id":"u1","role":"user","text":body},{"id":"a1","role":"assistant","text":"Synthetic previous assistant."}]})
    };
    let lead = make(
        "one",
        "2024-05-14T10:00:00Z",
        "Remember the example release gate.",
    );
    let member = make(
        "two",
        "2024-05-14T10:01:00Z",
        "The Widget validation gate needs review.",
    );
    let lead_id = lead["id"].as_str().unwrap();
    let member_id = member["id"].as_str().unwrap();
    let lead_path = observations.join(format!("{lead_id}.json"));
    let member_path = observations.join(format!("{member_id}.json"));
    write(&lead_path, &lead);
    write(&member_path, &member);
    let job_path = jobs.join(format!("{lead_id}.json"));
    write(
        &job_path,
        &json!({"schema":1,"id":lead_id,"state":"completed","created_at":lead["observed_at"],"members":[member_id]}),
    );
    write(
        &jobs.join(format!("{member_id}.json")),
        &json!({"schema":1,"id":member_id,"state":"completed","created_at":member["observed_at"],"lead":lead_id}),
    );
    let before = [
        fs::read(&lead_path).unwrap(),
        fs::read(&member_path).unwrap(),
        fs::read(&job_path).unwrap(),
    ];
    let dataset = temp.0.join("dataset");
    let args = [
        "dataset",
        "--observations",
        observations.to_str().unwrap(),
        "--journal",
        journal.to_str().unwrap(),
        "--out",
        dataset.to_str().unwrap(),
        "--week",
        "2024-W20",
    ];
    let manifest = ok(&args);
    assert_eq!(manifest["cases"], 2);
    assert_eq!(ok(&args)["unchanged"], true);
    let cases = fs::read_to_string(dataset.join("weeks/2024-W20/cases.jsonl")).unwrap();
    let rows: Vec<Value> = cases
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        rows[1]["previous_assistant_tail"],
        "Synthetic previous assistant."
    );
    let mut changed = member.clone();
    changed["events"][0]["text"] = "Different input".into();
    write(&member_path, &changed);
    assert!(!run(&args).status.success());
    assert_eq!(
        fs::read_to_string(dataset.join("weeks/2024-W20/cases.jsonl")).unwrap(),
        cases
    );
    write(&member_path, &member);
    let manifest = temp.0.join("source-manifest.json");
    let driver = temp.0.join("driver.json");
    write(
        &manifest,
        &json!({"storage_schema":3,"projects":["example"],"raw_retention_days":14}),
    );
    write(
        &driver,
        &json!([sibling("zion-fixture-driver"), "blackbox"]),
    );
    let output = temp.0.join("arm");
    let binary = sibling("zion");
    let args = [
        "replay-extraction",
        "--zion",
        binary.to_str().unwrap(),
        "--instance-json",
        manifest.to_str().unwrap(),
        "--journal",
        journal.to_str().unwrap(),
        "--observations",
        observations.to_str().unwrap(),
        "--jobs",
        jobs.to_str().unwrap(),
        "--from",
        "2024-05-14T00:00:00Z",
        "--to",
        "2024-05-15T00:00:00Z",
        "--owner",
        "alice",
        "--runtime",
        "local",
        "--driver",
        driver.to_str().unwrap(),
        "--out",
        output.to_str().unwrap(),
    ];
    let mut dry = args.to_vec();
    dry.push("--dry-run");
    let planned = ok(&dry);
    assert_eq!(planned["groups"], 1);
    assert_eq!(planned["observations"], 2);
    assert!(!output.exists());
    let result = ok(&args);
    assert_eq!(result["complete"], true);
    let summary = read(&output.join("summary.json"));
    assert_eq!(summary["groups"][0]["members"], json!([member_id]));
    assert_eq!(summary["results"][0]["state"], "completed");
    let copied = output.join("instance/.zion");
    assert!(!copied.join("access.json").exists());
    assert!(!copied.join("codex.json").exists());
    assert_eq!(
        read(&copied.join(format!("observations/{lead_id}.json"))),
        lead
    );
    assert_eq!(
        read(&copied.join(format!("jobs/{lead_id}.json")))["members"],
        json!([member_id])
    );
    assert!(fs::read_dir(&journal).unwrap().next().is_none());
    assert_eq!(
        [
            fs::read(&lead_path).unwrap(),
            fs::read(&member_path).unwrap(),
            fs::read(&job_path).unwrap()
        ],
        before
    );
}

#[test]
fn retrieval_probe_checks_hits_and_abstention() {
    let temp = Temp::new();
    let scope = json!({"kind":"project","id":"example"});
    let id = zion_memory::model::derive_memory_id(&json!("alice"), &scope, "widget.gate", 0);
    let record = json!({"schema":1,"id":id,"owner":"alice","scope":scope,"topic":"widget.gate","revision":1,
        "kind":"fact","title":"Widget release gate","body":"Run the Widget release gate before tagging.","state":"active",
        "updated_at":"2024-05-14T00:00:00Z","created_at":"2024-05-14T00:00:00Z","expires_at":null,"sources":[],"policy":"explicit-v1"});
    let corpus = temp.0.join("corpus.json");
    write(
        &corpus,
        &json!({"sequence":1,"records":{id.clone():record},"queries":[
            {"project":"example","query":"Widget release gate","category":"exact","gold":[id]},
            {"project":"example","query":"penguin chlorophyll microscope","category":"no-answer","gold":[]}
        ]}),
    );
    let out = temp.0.join("report.json");
    let binary = sibling("zion");
    let args = [
        "evaluate-retrieval",
        "--zion",
        binary.to_str().unwrap(),
        "--corpus",
        corpus.to_str().unwrap(),
        "--owner",
        "alice",
        "--runtime",
        "local",
        "--machine",
        "host-a",
        "--output",
        out.to_str().unwrap(),
    ];
    let report = ok(&args);
    assert_eq!(report["cases"], 2);
    assert_eq!(report["groups"]["exact"]["hit1"], 1);
    assert_eq!(report["groups"]["no-answer"]["abstained"], 1);
    assert_eq!(report["warmLatencyMs"]["samples"], 40);
    assert!(!run(&args).status.success());
}
