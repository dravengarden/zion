//! Exercise the exact old public fixture plus a populated synthetic journal.

mod support;

use flate2::read::GzDecoder;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use support::{Instance, TempDir, checkpoint_base, git, output_json, read_json, write_json};
use zion_memory::fs::FileLock;
use zion_memory::json::{canonical, digest};
use zion_memory::model::{self, derive_memory_id};
use zion_memory::store::{STORAGE_SCHEMA, Store};

fn snapshot(root: &Path) -> BTreeMap<PathBuf, (Vec<u8>, SystemTime)> {
    fn walk(root: &Path, relative: &Path, found: &mut BTreeMap<PathBuf, (Vec<u8>, SystemTime)>) {
        for entry in fs::read_dir(root.join(relative)).unwrap() {
            let entry = entry.unwrap();
            let relative = relative.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                walk(root, &relative, found);
            } else {
                found.insert(
                    relative,
                    (
                        fs::read(entry.path()).unwrap(),
                        entry.metadata().unwrap().modified().unwrap(),
                    ),
                );
            }
        }
    }
    let mut found = BTreeMap::new();
    walk(root, Path::new(""), &mut found);
    found
}

fn run(root: &Path, dry: bool) -> std::process::Output {
    let mut args = vec!["migrate-instance", "--instance", root.to_str().unwrap()];
    if dry {
        args.push("--dry-run");
    }
    support::cli(&args, &[])
}

fn migrate(root: &Path, dry: bool) -> Value {
    let receipt = support::ok(run(root, dry));
    println!("{}", zion_memory::json::canonical_string(&receipt));
    receipt
}

fn refused(root: &Path, dry: bool, hint: &str) {
    let out = run(root, dry);
    assert!(!out.status.success());
    assert!(
        output_json(&out).to_string().contains(hint),
        "{:?}",
        output_json(&out)
    );
}

#[test]
fn migrate_historical_base_fixture_and_repeat() {
    let tmp = TempDir::new("historical-migration");
    // The archive is the synthetic pre-Zion base from the public history,
    // not a production instance. It contains no journal entries.
    let archive = support::repository().join("fixtures/blackbox/base.tar.gz");
    tar::Archive::new(GzDecoder::new(File::open(archive).unwrap()))
        .unpack(&tmp.0)
        .unwrap();
    let root = tmp.0.join("base");
    checkpoint_base(&root);
    let original = snapshot(&root);
    assert!(Store::open(&root).is_err());
    let planned = migrate(&root, true);
    assert_eq!(planned["status"], "planned");
    assert_eq!(
        planned["before"],
        json!({"memories":0,"revisions":0,"states":{}})
    );
    assert_eq!(planned["before"], planned["after"]);
    assert_eq!(
        snapshot(&root),
        original,
        "dry run cannot write even a lock or Git index"
    );
    let result = migrate(&root, false);
    assert_eq!(result["before"], result["after"]);
    assert_eq!(result["memory_ids"], 0);
    assert_eq!(result["rename_private_directory"], true);
    assert!(!root.join(".matrix").exists());
    let store = Store::open(&root).unwrap();
    assert_eq!(store.status().unwrap()["sequence"], 0);
    assert_eq!(
        read_json(&root.join("instance.json"))["storage_schema"],
        STORAGE_SCHEMA
    );
    assert_eq!(
        read_json(&store.private.join("codex.json"))["state_dir"],
        "<work>/base/.zion/clients/codex"
    );
    assert_eq!(
        read_json(&store.private.join("codex.json"))["token"],
        "synthetic-fixture-credential-for-codex-only"
    );
    assert_eq!(git(&root, &["rev-list", "--count", "HEAD"]).trim(), "2");
    assert!(git(&root, &["status", "--porcelain"]).is_empty());
    assert!(git(&root, &["ls-files", "--", ".zion"]).is_empty());
    let after = snapshot(&root);
    assert_eq!(migrate(&root, false)["status"], "current");
    assert_eq!(snapshot(&root), after);
}

fn record(id: &str, owner: &str, project: &str, topic: &str, state: &str, body: &str) -> Value {
    json!({"schema":1,"id":id,"owner":owner,"scope":{"kind":"project","id":project},"topic":topic,
        "revision":1,"kind":"fact","title":topic,"body":body,"state":state,
        "created_at":"2024-01-01T00:00:00+00:00","updated_at":"2024-01-01T00:00:00+00:00",
        "expires_at":null,"sources":[{"event":"operator","quote":body,"role":"user"}],"policy":"explicit-v1"})
}

fn projection(record: &Value) -> Vec<u8> {
    let mut metadata = record.clone();
    metadata.as_object_mut().unwrap().shift_remove("body");
    format!(
        "---\n{}\n---\n\n{}\n",
        zion_memory::json::canonical_string(&metadata),
        record["body"].as_str().unwrap()
    )
    .into_bytes()
}

fn write_entry(
    instance: &Instance,
    number: usize,
    schema: i64,
    records: &[Value],
    binding: &Value,
) {
    let operation = format!("fixture-operation-{number}");
    let key = digest(&json!([binding["owner"], binding["provider"], operation]));
    let fingerprint = digest(&json!([binding, operation]));
    let entry = if schema == 1 {
        let r = &records[0];
        json!({"schema":1,"key":key,"fingerprint":fingerprint,"record":r,
            "receipt":{"id":r["id"],"revision":r["revision"],"state":r["state"],"sequence":number}})
    } else {
        let mutations: Vec<Value> = records
            .iter()
            .map(|r| json!({"id":r["id"],"revision":r["revision"],"state":r["state"]}))
            .collect();
        json!({"schema":2,"key":key,"fingerprint":fingerprint,"binding":binding,"records":records,
            "receipt":{"status":"committed","operation":operation,"sequence":number,"mutations":mutations}})
    };
    write_json(
        &instance
            .root
            .join(format!("journal/{number:012}-{key}.json")),
        &entry,
    );
    for r in records {
        fs::write(
            instance
                .root
                .join(format!("memories/{}.md", r["id"].as_str().unwrap())),
            projection(r),
        )
        .unwrap();
    }
}

fn old_instance(tag: &str, matrix: bool) -> Instance {
    let instance = Instance::new(tag, &["example", "other"]);
    instance.settings(json!({"storage_schema":2}));
    if matrix {
        fs::rename(&instance.private, instance.root.join(".matrix")).unwrap();
        fs::write(instance.root.join(".gitignore"), b".matrix/\n*.tmp\n").unwrap();
        for provider in ["codex", "claude", "operator"] {
            let path = instance.root.join(format!(".matrix/{provider}.json"));
            let mut config = read_json(&path);
            config["state_dir"] = config["state_dir"]
                .as_str()
                .unwrap()
                .replace("/.zion/", "/.matrix/")
                .into();
            write_json(&path, &config);
        }
    }
    instance
}

const RETIRED_FIELDS: [&str; 6] = [
    "execution_api",
    "execution_runtime",
    "retrieval_program",
    "mcp_draft_revision",
    "product_revision",
    "product_sha256",
];

fn add_stale_manifest(instance: &Instance) -> Value {
    instance.settings(json!({
        "execution_api": "matrix-ts-v1",
        "execution_runtime": "node",
        "retrieval_program": "matrix-python-v1",
        "mcp_draft_revision": "obsolete",
        "product_revision": "a".repeat(40),
        "product_sha256": "b".repeat(64),
        "product_version": "0.4.16",
        "checkpoint_seconds": 123,
        "extension": {"keep": true},
    }));
    read_json(&instance.root.join("instance.json"))
}

fn assert_clean_manifest(root: &Path, mut expected: Value) {
    for field in RETIRED_FIELDS {
        expected.as_object_mut().unwrap().shift_remove(field);
    }
    expected["storage_schema"] = STORAGE_SCHEMA.into();
    expected["product_version"] = zion_memory::VERSION.into();
    assert_eq!(read_json(&root.join("instance.json")), expected);
}

#[test]
fn migration_cleans_schema_two_manifest() {
    let instance = old_instance("manifest-upgrade", false);
    let expected = add_stale_manifest(&instance);
    let root = &instance.root;
    checkpoint_base(root);
    let original = snapshot(root);
    let planned = migrate(root, true);
    assert_eq!(
        planned["manifest_changes"]["removed"],
        json!(RETIRED_FIELDS)
    );
    assert_eq!(snapshot(root), original);
    let report = migrate(root, false);
    assert_eq!(report["manifest_changes"], planned["manifest_changes"]);
    assert_clean_manifest(root, expected);
    assert_eq!(git(root, &["rev-list", "--count", "HEAD"]).trim(), "2");
    let after = snapshot(root);
    assert_eq!(migrate(root, false)["status"], "current");
    assert_eq!(snapshot(root), after);
}

#[test]
fn migration_refreshes_current_manifest_without_rewriting_data() {
    let instance = old_instance("manifest-refresh", false);
    let root = &instance.root;
    let bound = json!({"owner":"alice","provider":"operator","runtime":"local","project":"example","machine":"host-a","session":"migration"});
    let row = record(&"b".repeat(32), "alice", "example", "row", "active", "body");
    write_entry(&instance, 1, 1, &[row], &bound);
    checkpoint_base(root);
    migrate(root, false);
    // Simulate a manifest left behind by the previous migrator.
    let expected = add_stale_manifest(&instance);
    git(root, &["add", "--", "instance.json"]);
    git(root, &["commit", "-qm", "Synthetic stale manifest"]);
    let original = snapshot(root);
    let planned = migrate(root, true);
    assert_eq!(planned["status"], "planned");
    assert_eq!(planned["files_to_change"], 1);
    assert_eq!(
        planned["manifest_changes"],
        json!({"removed": RETIRED_FIELDS, "updated":["product_version"]})
    );
    assert_eq!(snapshot(root), original);
    let report = migrate(root, false);
    assert_eq!(report["status"], "migrated");
    assert_eq!(report["before"], report["after"]);
    assert_eq!(report["manifest_changes"], planned["manifest_changes"]);
    assert_clean_manifest(root, expected);
    assert_eq!(
        git(root, &["diff", "--name-only", "HEAD^", "HEAD"]).trim(),
        "instance.json"
    );
    assert_eq!(
        report["checkpoint"]["revision"],
        git(root, &["rev-parse", "HEAD"]).trim()
    );
    assert!(git(root, &["status", "--porcelain"]).is_empty());
    let after = snapshot(root);
    for (path, content) in &original {
        if path.starts_with("memories")
            || path.starts_with("journal")
            || path.starts_with(".zion/migrations")
        {
            assert_eq!(&after[path], content, "{path:?}");
        }
    }
    assert_eq!(migrate(root, true)["status"], "current");
    assert_eq!(migrate(root, false)["status"], "current");
    assert_eq!(snapshot(root), after);
}

#[test]
fn migration_rewrites_many_ids_batches_and_private_references_without_losing_visibility() {
    let instance = old_instance("populated-migration", true);
    let root = &instance.root;
    let private = root.join(".matrix");
    let bound = json!({"owner":"alice","provider":"operator","runtime":"local","project":"example","machine":"host-a","session":"migration"});
    let first_scope = json!({"kind":"project","id":"example"});
    let first = digest(&json!(["alice", first_scope, "topic-0"]))[..32].to_owned();
    let second = digest(&json!(["alice", first_scope, "topic-1"]))[..32].to_owned();
    let collision = derive_memory_id(&json!("alice"), &first_scope, "topic-0", 0);
    let occupied = record(
        &collision,
        "other-owner",
        "other",
        "occupied",
        "forgotten",
        "",
    );
    write_entry(&instance, 1, 1, &[occupied], &bound);
    let mut records = Vec::new();
    for i in 0..128 {
        let project = if i % 5 == 4 { "other" } else { "example" };
        let scope = json!({"kind":"project","id":project});
        let topic = format!("topic-{i}");
        let id = digest(&json!(["alice", scope, topic]))[..32].to_owned();
        let state = match i % 7 {
            3 => "candidate",
            5 => "forgotten",
            _ => "active",
        };
        let body = if state == "forgotten" {
            String::new()
        } else {
            format!("Related [{first}@1] and matrix://memory/{second}.")
        };
        let mut r = record(&id, "alice", project, &topic, state, &body);
        if i % 7 == 6 {
            r["expires_at"] = "2001-01-01T00:00:00+00:00".into();
        }
        if state == "forgotten" {
            r["sources"] = json!([]);
            r["blocked_events"] = json!(["operator"]);
        }
        write_entry(&instance, i + 2, 1, &[r.clone()], &bound);
        records.push(r);
    }
    let mut survivor = records[0].clone();
    survivor["revision"] = 2.into();
    survivor["body"] = format!("Survivor of {second}@1; keeps related {first}.").into();
    let mut retired = records[1].clone();
    retired["revision"] = 2.into();
    retired["state"] = "forgotten".into();
    retired["merged_into"] = first.clone().into();
    retired["body"] = "".into();
    retired["sources"] = json!([]);
    write_entry(&instance, 130, 2, &[survivor, retired], &bound);
    write_entry(&instance, 131, 2, &[], &bound);
    let raw_id = digest(&json!([bound, "turn"]));
    let raw_path = private.join(format!("observations/{raw_id}.json"));
    write_json(
        &raw_path,
        &json!({"schema":1,"id":raw_id,"binding":bound,"turn":"turn","observed_at":model::now(),
        "events":[{"id":"event","role":"user","text":format!("Recall [{first}@2] and {second}.") }]}),
    );
    let time = SystemTime::now() - Duration::from_secs(86_400);
    File::options()
        .write(true)
        .open(&raw_path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    write_json(
        &private.join(format!("jobs/{raw_id}.json")),
        &json!({"id":raw_id,"state":"pending","attempts":0,"created_at":model::now(),"citations":[{"id":first,"revision":2}]}),
    );
    write_json(
        &private.join(format!("index/{first}/{second}.json")),
        &json!({"id":first,"related":second}),
    );
    instance.settings(json!({"extractor":[private.join("driver"),"--example"]}));
    write_json(
        &private.join("index.json"),
        &json!({first.clone():{"id":second,"revision":2}}),
    );
    let old_request = "b".repeat(32);
    fs::create_dir_all(private.join("metrics")).unwrap();
    let day = &model::now()[..10];
    let measurement_path = private.join(format!("metrics/{day}.jsonl"));
    let measurement = json!({"schema":1,"id":old_request,"at":model::now(),"action":"context","outcome":"ok","cohort":"production","provider":"codex",
        "product_version":"0.4.16","retrieval_policy":"scoped-lexical-v4","citations":[{"id":first,"revision":2}]});
    fs::write(
        &measurement_path,
        [canonical(&measurement), b"\n".to_vec()].concat(),
    )
    .unwrap();
    write_json(
        &private.join(format!("feedback/{old_request}.json")),
        &json!({"schema":1,"request_id":old_request,"verdict":"useful","at":model::now(),"cohort":"production","provider":"codex"}),
    );
    write_json(
        &private.join("consolidation.json"),
        &json!({"condensed":{format!("{first}@2"):{"outcome":"kept"}}}),
    );
    checkpoint_base(root);
    let original = snapshot(root);
    let planned = migrate(root, true);
    assert_eq!(planned["memory_ids"], 128);
    assert_eq!(planned["request_ids"], 1);
    assert_eq!(planned["journal_entries"], 131);
    assert_eq!(planned["before"]["memories"], 129);
    assert_eq!(planned["before"]["revisions"], 131);
    assert_eq!(planned["before"], planned["after"]);
    assert_eq!(snapshot(root), original);
    let result = migrate(root, false);
    assert_eq!(planned["before"], result["after"]);
    let map = read_json(&instance.private.join("migrations/legacy-id-map.json"));
    let mapped_first = map["memory_ids"][&first].as_str().unwrap();
    let mapped_second = map["memory_ids"][&second].as_str().unwrap();
    assert_eq!(
        mapped_first,
        derive_memory_id(&json!("alice"), &first_scope, "topic-0", 1)
    );
    assert_eq!(map["memory_ids"].as_object().unwrap().len(), 128);
    assert!(
        map["memory_ids"]
            .as_object()
            .unwrap()
            .values()
            .all(|v| model::is_memory_id(v.as_str().unwrap()))
    );
    let mapped_request = map["request_ids"][&old_request].as_str().unwrap();
    assert!(model::is_request_id(mapped_request));
    let mapped_raw = instance.private.join(format!("observations/{raw_id}.json"));
    assert_eq!(fs::metadata(&mapped_raw).unwrap().modified().unwrap(), time);
    assert!(
        read_json(&mapped_raw)["events"][0]["text"]
            .as_str()
            .unwrap()
            .contains(mapped_first)
    );
    assert_eq!(planned["directories_to_rename"], 1);
    assert!(!instance.private.join(format!("index/{first}")).exists());
    assert_eq!(
        read_json(
            &instance
                .private
                .join(format!("index/{mapped_first}/{mapped_second}.json"))
        )["id"],
        mapped_first
    );
    assert_eq!(
        read_json(&root.join("instance.json"))["extractor"][0],
        instance.private.join("driver").to_str().unwrap()
    );
    assert_eq!(
        read_json(&instance.private.join("index.json"))[mapped_first]["id"],
        mapped_second
    );
    assert_eq!(
        read_json(&instance.private.join(format!("jobs/{raw_id}.json")))["citations"][0]["id"],
        mapped_first
    );
    assert_eq!(
        read_json(&instance.private.join("consolidation.json"))["condensed"]
            [format!("{mapped_first}@2")]["outcome"],
        "kept"
    );
    assert!(
        instance
            .private
            .join(format!("feedback/{mapped_request}.json"))
            .exists()
    );
    let store = Store::open(root).unwrap();
    let locked = store.lock().unwrap();
    assert_eq!(locked.state.records.len(), 129);
    assert_eq!(
        locked.state.records[mapped_second]["merged_into"],
        mapped_first
    );
    assert_eq!(locked.state.records[mapped_second]["state"], "forgotten");
    assert_eq!(locked.state.records[&collision]["owner"], "other-owner");
    for r in &records {
        let old = r["id"].as_str().unwrap();
        let mapped = map["memory_ids"][old].as_str().unwrap();
        let found = &locked.state.records[mapped];
        assert_eq!(r["scope"], found["scope"]);
        assert_eq!(r["expires_at"], found["expires_at"]);
        assert!(model::visible(r, &bound) == model::visible(found, &bound));
        assert!(!root.join(format!("memories/{old}.md")).exists());
        assert!(root.join(format!("memories/{mapped}.md")).exists());
    }
    drop(locked);
    assert_eq!(
        store
            .receipt(&bound, &json!("fixture-operation-130"))
            .unwrap()["mutations"][0]["id"],
        mapped_first
    );
    let mut other_binding = bound.clone();
    other_binding["session"] = "other".into();
    assert_eq!(
        store
            .receipt(&other_binding, &json!("fixture-operation-130"))
            .unwrap()["status"],
        "unknown"
    );
    assert_eq!(
        store
            .receipt(&bound, &json!("fixture-operation-131"))
            .unwrap()["mutations"],
        json!([])
    );
    assert_eq!(
        store.get(&bound, &json!(mapped_first)).unwrap()["revision"],
        2
    );
    assert_eq!(
        store.get(&bound, &json!(mapped_second)).unwrap_err().code,
        "not_found"
    );
    let refusal = store.get(&bound, &json!(first)).unwrap_err();
    assert_eq!(refusal.code, "invalid");
    assert_eq!(refusal.status, 400);
    assert_eq!(refusal.message, model::LEGACY_MEMORY_ID_HINT);
    assert!(!refusal.message.contains(&first));
    assert_eq!(
        store
            .metrics
            .feedback(&json!(mapped_request), &json!("useful"))
            .unwrap()["request_id"],
        mapped_request
    );
    assert_eq!(
        store
            .metrics
            .feedback(&json!(old_request), &json!("useful"))
            .unwrap_err()
            .code,
        "invalid"
    );
    assert!(git(root, &["ls-files", "--", ".zion"]).is_empty());
    assert!(git(root, &["status", "--porcelain"]).is_empty());
    assert_eq!(git(root, &["rev-list", "--count", "HEAD"]).trim(), "2");
    assert_eq!(migrate(root, false)["status"], "current");
    let receipt=store.put(&bound,&json!({"operation":"post-migration","scope":"project","topic":"topic-0","kind":"fact","title":"Updated","body":"A revision with typed ID.","expected_revision":2,"sources":[{"event":"operator","quote":"A revision with typed ID."}]}),true,None).unwrap();
    assert_eq!(receipt["id"], mapped_first);
    assert_eq!(receipt["revision"], 3);
}

#[test]
fn migration_refuses_dirty_live_and_corrupt_instances() {
    let instance = old_instance("migration-refusals", false);
    checkpoint_base(&instance.root);
    let root = &instance.root;
    let dirty = root.join("dirty.md");
    fs::write(&dirty, "uncommitted").unwrap();
    refused(root, true, "uncommitted");
    refused(root, false, "uncommitted");
    fs::remove_file(dirty).unwrap();
    let guard = FileLock::exclusive(&instance.private.join("writer.lock")).unwrap();
    refused(root, true, "lock is live");
    refused(root, false, "lock is live");
    drop(guard);
    fs::create_dir(root.join(".matrix")).unwrap();
    refused(root, true, "exactly one");
    fs::remove_dir(root.join(".matrix")).unwrap();
    assert!(Store::open(root).is_err());
    let bound = json!({"owner":"alice","provider":"operator"});
    let row = record(&"b".repeat(32), "alice", "example", "row", "active", "body");
    write_entry(&instance, 2, 1, &[row], &bound); // a missing sequence cannot migrate
    git(root, &["add", "-A", "--", "."]);
    git(root, &["commit", "-qm", "Synthetic invalid journal"]);
    let before = snapshot(root);
    refused(root, true, "journal");
    assert_eq!(snapshot(root), before);
}

#[test]
fn migration_rolls_back_if_checkpoint_cannot_stage_new_projection() {
    let instance = old_instance("migration-rollback", true);
    let root = &instance.root;
    let bound = json!({"owner":"alice","provider":"operator"});
    let row = record(&"b".repeat(32), "alice", "example", "row", "active", "body");
    write_entry(&instance, 1, 1, &[row], &bound);
    fs::write(root.join(".gitignore"), b".matrix/\nmemories/mem-*.md\n").unwrap();
    checkpoint_base(root);
    let planned = migrate(root, true);
    assert_eq!(planned["memory_ids"], 1);
    let before = snapshot(root);
    refused(root, false, "Git migration step failed");
    assert!(root.join(".matrix").exists());
    assert!(!root.join(".zion").exists());
    assert_eq!(read_json(&root.join("instance.json"))["storage_schema"], 2);
    assert!(git(root, &["status", "--porcelain"]).is_empty());
    for (path, (bytes, _)) in before {
        if !path.starts_with(".git") {
            assert_eq!(fs::read(root.join(path)).unwrap(), bytes);
        }
    }
}
