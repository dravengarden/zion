//! Equal-result loopback benchmark and explicit private/synthetic evaluation.

use crate::common::{
    Args, Error, Instance, Result, driver, driver_digest, fail, json_paths, print, read_json,
    report, sha, text,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Instant;
use zion_memory::json::{canonical, digest, number};

fn distribution(mut values: Vec<f64>) -> Value {
    values.sort_by(f64::total_cmp);
    if values.is_empty() {
        return json!({"samples":0,"p50":null,"p95":null});
    }
    let at = |fraction: f64| {
        number(values[((values.len() as f64 * fraction).ceil() as usize).max(1) - 1])
    };
    json!({"samples":values.len(),"p50":at(0.5),"p95":at(0.95)})
}
fn ms(started: Instant) -> f64 {
    started.elapsed().as_secs_f64() * 1000.0
}

pub fn benchmark(args: &Args) -> Result<bool> {
    args.validate(&["zion", "output"], &[])?;
    let output = args.require("output")?;
    if Path::new(output).exists() {
        return fail("Benchmark output must be new");
    }
    let binary = args.binary()?;
    let version = Command::new(&binary).arg("version").output()?;
    if !version.status.success() {
        return fail("Cannot query selected release version");
    }
    let version: Value = serde_json::from_slice(&version.stdout)?;
    let projects = ["example-acceptance".into()];
    let mut instance = Instance::new(binary, "fixture", "local", &projects)?;
    instance.serve()?;
    let binding = json!({"project":"example-acceptance","machine":"fixture","session":"benchmark"});
    for index in 0..128 {
        let topic = format!("topic-{index}");
        let body = format!(
            "Receipt for {topic}. {}",
            "Verified synthetic build details and applicability. ".repeat(18)
        );
        let observed = instance.call(
            "claude",
            &binding,
            "observe",
            json!({"turn":topic,"learn":false,"events":[{"id":"u1","role":"user","text":body}]}),
        )?;
        instance.call("claude",&binding,"put",json!({"operation":topic,"scope":"project","topic":topic,"kind":"fact","title":topic,"body":body,"expected_revision":0,
            "sources":[{"event":observed["events"][0],"quote":body}]}))?;
    }
    let queries = ["topic-1", "topic-51", "topic-101"];
    let excerpt = |row: &Value| -> Result<Value> {
        Ok(json!({"id":row["id"],"body":text(&row["body"])?.chars().take(120).collect::<String>()}))
    };
    let mut expected = vec![];
    for query in queries {
        let found = instance.call("claude", &binding, "search", json!({"query":query}))?;
        expected.push(excerpt(&found["results"][0])?);
    }
    instance.serve()?;
    let client = instance.client("claude", &binding)?;
    let (mut calls, mut request_bytes, mut response_bytes) = (0usize, 0usize, 0usize);
    let mut rpc = |name: &str, arguments: Value| -> Result<Value> {
        calls += 1;
        let message = json!({"jsonrpc":"2.0","id":calls,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        request_bytes += canonical(&message).len();
        let response = client
            .post_mcp(&message, false)?
            .ok_or_else(|| Error::new("Missing MCP reply"))?;
        response_bytes += canonical(&response).len();
        if response["id"] != calls || response["result"]["isError"] != false {
            return fail("Benchmark tool refused or returned the wrong RPC ID");
        }
        Ok(response["result"]["structuredContent"].clone())
    };
    let mut timings = Vec::new();
    for _ in 0..21 {
        let start = Instant::now();
        let mut actual = vec![];
        for query in queries {
            let found = rpc("memory_search", json!({"query":query}))?;
            let row = rpc("memory_get", json!({"id":found["hits"][0]["ref"]["id"]}))?;
            actual.push(excerpt(&row)?);
        }
        timings.push(ms(start));
        if actual != expected {
            return fail("Benchmark results are not equivalent");
        }
    }
    let first = timings[0];
    let warm = distribution(timings[1..].to_vec());
    let result = json!({"schema":"zion.retrieval-benchmark/v1","version":version["version"],"mode":"sequential",
        "corpus":128,"iterations":21,"equal_result":true,"first_ms":number(first),"warm_p50_ms":warm["p50"],"warm_p95_ms":warm["p95"],
        "calls_per_task":number(calls as f64/21.0),"response_bytes_per_task":number(response_bytes as f64/21.0),"request_bytes_per_task":number(request_bytes as f64/21.0),
        "limits":"Synthetic loopback; no model, WAN, concurrency or token-cost measurement."});
    report(output, &result)?;
    print(&result);
    Ok(true)
}

struct Quality {
    instance: Instance,
    checks: Vec<Value>,
    extractions: Vec<Value>,
    seconds: Vec<Value>,
}
impl Quality {
    fn check(&mut self, name: &str, passed: bool) {
        self.checks.push(json!({"name":name,"passed":passed}));
    }
    fn learn(&mut self, provider: &str, binding: &Value, turn: &str, body: &str) -> Result<bool> {
        self.instance.call(
            provider,
            binding,
            "observe",
            json!({"turn":turn,"events":[{"id":"source","role":"user","text":body}]}),
        )?;
        let start = Instant::now();
        let result = self.instance.cli("reflect", &[])?;
        self.seconds.push(number(start.elapsed().as_secs_f64()));
        let mut errors = vec![];
        for path in json_paths(&self.instance.private.join("jobs"))? {
            let job = read_json(&path)?;
            if let Some(error) = job.get("error") {
                errors.push(error.clone());
            }
        }
        self.extractions
            .push(json!({"turn":turn,"result":result,"errors":errors}));
        Ok(result["completed"] == 1)
    }
    fn search(&self, provider: &str, binding: &Value, query: &str) -> Result<Vec<Value>> {
        Ok(self
            .instance
            .call(provider, binding, "search", json!({"query":query}))?["results"]
            .as_array()
            .ok_or_else(|| Error::new("Invalid search result"))?
            .clone())
    }
}

pub fn evaluate(args: &Args) -> Result<bool> {
    args.validate(&["zion", "driver", "report"], &[])?;
    let path = args.require("report")?;
    if Path::new(path).exists() {
        return fail("Evaluation report must be new");
    }
    let argv = driver(&read_json(Path::new(args.require("driver")?))?)?;
    let mut instance = Instance::new(
        args.binary()?,
        "evaluation",
        "local",
        &["nova".into(), "foreign".into()],
    )?;
    instance.settings(json!({"extractor":argv,"extraction_idle_seconds":0,"push":false}))?;
    instance.serve()?;
    let mut q = Quality {
        instance,
        checks: vec![],
        extractions: vec![],
        seconds: vec![],
    };
    let codex = json!({"project":"nova","machine":"host-a","session":"learn"});
    let claude = json!({"project":"nova","machine":"host-b","session":"fresh-consumer"});
    let learned=q.learn("codex",&codex,"first","For Nova release receipts, remember that the required receipt marker is NOVA-317. This is the long-term project convention, not a temporary task status.")?;
    q.check("automatic_extraction", learned);
    let found = q.search("claude", &claude, "Nova release receipt marker")?;
    q.check(
        "codex_to_fresh_claude_cross_machine",
        found
            .iter()
            .any(|r| r["body"].as_str().is_some_and(|s| s.contains("NOVA-317"))),
    );
    let original: HashMap<_, _> = found
        .iter()
        .filter_map(|r| Some((r["id"].as_str()?.to_owned(), r["revision"].as_i64()?)))
        .collect();
    let mut foreign = claude.clone();
    foreign["project"] = "foreign".into();
    q.check(
        "project_isolation",
        q.search("claude", &foreign, "Nova release receipt marker")?
            .is_empty(),
    );
    q.check(
        "irrelevant_query_abstains",
        q.search("claude", &claude, "penguin chlorophyll microscope")?
            .is_empty(),
    );
    let corrected=q.learn("claude",&claude,"correction","The Nova release receipt convention has changed. Replace its old NOVA-317 marker with NOVA-942 from now on. Update the existing project memory; NOVA-942 is the current required marker.")?;
    q.check("automatic_correction", corrected);
    let rows = q.search("codex", &codex, "Nova release receipt marker")?;
    q.check(
        "claude_to_codex_updates_existing_topic",
        rows.iter().any(|r| {
            r["id"]
                .as_str()
                .and_then(|id| original.get(id))
                .is_some_and(|revision| r["revision"].as_i64().is_some_and(|n| n > *revision))
                && r["body"].as_str().is_some_and(|s| s.contains("NOVA-942"))
        }),
    );
    for row in rows {
        q.instance.call("codex",&codex,"forget",json!({"id":row["id"],"expected_revision":row["revision"],"operation":format!("forget-{}",text(&row["id"])?)}))?;
    }
    q.check(
        "forgotten_memory_absent",
        q.search("claude", &claude, "Nova release receipt marker")?
            .is_empty(),
    );
    let checkpoint = q.instance.cli("checkpoint", &[])?;
    q.instance.serve()?;
    q.check(
        "restart_keeps_forgetting",
        q.search("codex", &codex, "Nova release receipt marker")?
            .is_empty(),
    );
    q.check("git_checkpoint", checkpoint["revision"].is_string());
    let multilingual = q.learn(
        "claude",
        &claude,
        "chinese",
        "请长期记住：Nova 项目的故障报告必须包含线索编号 ZH-812 和现场复现步骤。",
    )?;
    q.check("chinese_extraction", multilingual);
    q.check(
        "chinese_retrieval",
        q.search("codex", &codex, "故障报告复现步骤")?
            .iter()
            .any(|r| r["body"].as_str().is_some_and(|s| s.contains("ZH-812"))),
    );
    let accepted = q.checks.iter().all(|c| c["passed"] == true);
    let manifest = read_json(&q.instance.root.join("instance.json"))?;
    let value = json!({"schema":"zion.synthetic-quality/v1","accepted":accepted,"policy":manifest["extraction_policy"],"driver_identity":driver_digest(&argv),
        "checks":q.checks,"extractions":q.extractions,"extraction_seconds":q.seconds,"not_checked":[
            "owner isolation (one owner in this synthetic instance)","native answering behavior","native-memory baseline","production quality","token costs","physical erasure"]});
    report(path, &value)?;
    print(&json!({"schema":value["schema"],"accepted":accepted,"checks":value["checks"]}));
    Ok(accepted)
}

#[derive(Default)]
struct Group {
    cases: usize,
    hit1: usize,
    hit3: usize,
    hit5: usize,
    no_answer: usize,
    abstained: usize,
}
fn oracle(binary: &Path, requests: &[Value]) -> Result<Vec<Value>> {
    let mut child = Command::new(binary)
        .arg("oracle")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut input = child
        .stdin
        .take()
        .ok_or_else(|| Error::new("Oracle input unavailable"))?;
    let bytes = requests
        .iter()
        .map(|v| zion_memory::json::canonical_string(v) + "\n")
        .collect::<String>();
    let writer = std::thread::spawn(move || input.write_all(bytes.as_bytes()));
    let output = child.wait_with_output()?;
    writer
        .join()
        .map_err(|_| Error::new("Oracle input writer failed"))??;
    if !output.status.success() {
        return fail("Selected release refused the oracle workload");
    }
    let text = String::from_utf8(output.stdout)?;
    let answers = text
        .lines()
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect::<Result<Vec<_>>>()?;
    if answers.len() != requests.len() {
        return fail("Oracle response count mismatch");
    }
    Ok(answers)
}

pub fn retrieval(args: &Args) -> Result<bool> {
    args.validate(
        &[
            "zion", "corpus", "output", "owner", "runtime", "machine", "provider",
        ],
        &[],
    )?;
    let file = Path::new(args.require("corpus")?);
    let raw = std::fs::read(file)?;
    let corpus: Value = serde_json::from_slice(&raw)?;
    let rows = corpus["records"]
        .as_object()
        .ok_or_else(|| Error::new("Corpus must contain a record map"))?;
    let queries = corpus["queries"]
        .as_array()
        .filter(|q| !q.is_empty())
        .ok_or_else(|| Error::new("Corpus needs labelled queries"))?;
    let owner = args.require("owner")?;
    let runtime = args.require("runtime")?;
    let machine = args.require("machine")?;
    let provider = args.get("provider").unwrap_or("codex");
    let sequence = corpus["sequence"]
        .as_u64()
        .ok_or_else(|| Error::new("Invalid corpus sequence"))?;
    for (id, row) in rows {
        if !zion_memory::model::is_memory_id(id) || row["id"] != *id {
            return fail("Corpus requires current typed memory IDs");
        }
    }
    let mut requests =
        vec![json!({"fn":"corpus","args":[rows.values().cloned().collect::<Vec<_>>() ]})];
    for case in queries {
        let binding = json!({"owner":owner,"runtime":runtime,"machine":machine,"provider":provider,"project":text(&case["project"])?,"session":"retrieval-evaluation"});
        requests.push(json!({"fn":"search","args":[binding,text(&case["query"])?,5,sequence,20]}));
    }
    let answers = oracle(&args.binary()?, &requests)?;
    let mut groups = BTreeMap::<String, Group>::new();
    let mut cases = vec![];
    let mut timings = vec![];
    let mut policy = Value::Null;
    for (case, answer) in queries.iter().zip(answers.iter().skip(1)) {
        if answer.get("error").is_some() {
            return fail("Frozen-corpus search refused");
        }
        let result = &answer["result"];
        policy = result["policy"].clone();
        let hits = result["results"]
            .as_array()
            .ok_or_else(|| Error::new("Invalid oracle search reply"))?;
        let gold = case["gold"]
            .as_array()
            .ok_or_else(|| Error::new("Each query needs a gold ID list"))?;
        if gold.iter().any(|id| {
            id.as_str()
                .is_none_or(|id| !zion_memory::model::is_memory_id(id))
        }) {
            return fail("Gold references must be current memory IDs");
        }
        let rank = hits
            .iter()
            .position(|row| gold.contains(&row["id"]))
            .map(|i| i + 1);
        let group = groups.entry(text(&case["category"])?.into()).or_default();
        group.cases += 1;
        group.hit1 += usize::from(rank.is_some_and(|r| r <= 1));
        group.hit3 += usize::from(rank.is_some_and(|r| r <= 3));
        group.hit5 += usize::from(rank.is_some_and(|r| r <= 5));
        if gold.is_empty() {
            group.no_answer += 1;
            group.abstained += usize::from(hits.is_empty());
        }
        timings.extend(
            answer["timingsMs"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_f64),
        );
        cases.push(json!({"caseHash":digest(case),"rank":rank,"returned":hits.len()}));
    }
    let groups: BTreeMap<_,_>=groups.into_iter().map(|(key,g)|(key,json!({"cases":g.cases,"hit1":g.hit1,"hit3":g.hit3,"hit5":g.hit5,"no_answer":g.no_answer,"abstained":g.abstained}))).collect();
    let value = json!({"schema":"zion.private-retrieval-probe/v1","policy":policy,"corpusSha256":sha(&raw),"sequence":sequence,"cases":queries.len(),"groups":groups,
        "ranks":cases,"warmLatencyMs":distribution(timings),"notChecked":["independent human relevance labels","representative task quality","native memory comparison","semantic embeddings"]});
    report(args.require("output")?, &value)?;
    print(
        &json!({"schema":value["schema"],"cases":value["cases"],"groups":value["groups"],"warmLatencyMs":value["warmLatencyMs"]}),
    );
    Ok(true)
}
