//! Deterministic, synthetic inference driver. Never calls a real provider.

use serde_json::{Value, json};
use std::io::{Read, Write};
use std::path::Path;

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn log(path: &str, value: &Value) {
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    writeln!(file, "{}", zion_memory::json::canonical_string(value)).unwrap();
}

fn blackbox(value: &Value) -> Value {
    if let Some(groups) = value["groups"].as_array() {
        let decisions: Vec<Value> = groups.iter().map(|group| {
            let members = group["members"].as_array().unwrap();
            let ids: Vec<&Value> = members.iter().map(|m| &m["id"]).collect();
            let body = members.iter().map(|m| text(&m["body"])).collect::<Vec<_>>().join("\n");
            json!({"group":group["group"],"action":"merge","into":ids[0],"merge":ids,
                "kind":members[0]["kind"],"state":"active","title":members[0]["title"],"body":body,
                "sources":(0..group["sources"].as_array().unwrap().len().min(2)).collect::<Vec<_>>()})
        }).collect();
        return json!({"groups":decisions,"_usage":{"input_tokens":10,"output_tokens":2}});
    }
    if value.get("records").is_some() {
        return json!({"records":[]});
    }
    let mut memories = Vec::new();
    for (index, event) in value["events"].as_array().unwrap().iter().enumerate() {
        if event["role"] != "user" {
            continue;
        }
        let line = text(&event["text"]).lines().next().unwrap_or_default();
        memories.push(json!({"scope":"project","topic":format!("learned.topic-{}",index%3),"kind":"fact",
            "title":format!("Learned {}", line.chars().take(40).collect::<String>()),"body":format!("The user said: {line}"),
            "expected_revision":0,"state":"active","sources":[{"event":event["id"],"quote":line.chars().take(60).collect::<String>()}]}));
        memories.push(
            json!({"scope":"project","topic":"learned.unverifiable","kind":"fact",
            "title":"Bad","body":"Unverifiable","expected_revision":0,"state":"active",
            "sources":[{"event":event["id"],"quote":"text that never occurred anywhere"}]}),
        );
    }
    memories.truncate(12);
    json!({"memories":memories,"_usage":{"input_tokens":100,"cached_input_tokens":5,"output_tokens":20}})
}

fn retry(value: &Value, behaviour: &str) -> Value {
    let group = &value["groups"][0];
    let members = group["members"].as_array().unwrap();
    let ids: Vec<&Value> = members.iter().map(|m| &m["id"]).collect();
    let body = if group.get("feedback").is_some() && behaviour == "learns" {
        members
            .iter()
            .map(|m| text(&m["body"]))
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        "Deploy only after the release gate passes, then follow the outcome attribution steps."
            .into()
    };
    json!({"groups":[{"group":group["group"],"action":"merge","into":ids[0],"merge":ids,
        "kind":"procedure","state":"active","title":"Deploy gate","body":body,
        "sources":group["sources"].as_array().unwrap().iter().take(2).map(|s| &s["index"]).collect::<Vec<_>>() }]})
}

fn quality(value: &Value) -> Value {
    let event = value["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["role"] == "user")
        .unwrap();
    let text = text(&event["text"]);
    let (topic, title, body, quote) = if text.contains("NOVA-942") {
        (
            "nova.release.marker",
            "Nova release receipt convention",
            "The required receipt marker is NOVA-942.",
            "NOVA-942 is the current required marker.",
        )
    } else if text.contains("NOVA-317") {
        (
            "nova.release.marker",
            "Nova release receipt convention",
            "The required receipt marker is NOVA-317.",
            "required receipt marker is NOVA-317",
        )
    } else {
        (
            "nova.incident.report",
            "Nova 故障报告",
            "Nova 项目的故障报告必须包含线索编号 ZH-812 和现场复现步骤。",
            "Nova 项目的故障报告必须包含线索编号 ZH-812 和现场复现步骤。",
        )
    };
    let revision = value["existing_memories"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["topic"] == topic)
        .and_then(|row| row["revision"].as_i64())
        .unwrap_or(0);
    json!({"memories":[{"scope":"project","topic":topic,"kind":"fact","title":title,"body":body,
        "expected_revision":revision,"state":"active","sources":[{"event":event["id"],"quote":quote}]}]})
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    // A fake native executable is invoked with the native CLI's argv. A
    // staged symlink uses its adjacent mode/calls files, not account state.
    if args.first().is_some_and(|arg| arg == "-c") {
        let executable = std::env::args_os().next().unwrap();
        let directory = Path::new(&executable).parent().unwrap();
        let mode = std::fs::read_to_string(directory.join("mode")).unwrap();
        log(directory.join("calls").to_str().unwrap(), &json!("run"));
        match mode.trim() {
            "refused" => {
                println!("{}", json!({"type":"turn.started"}));
                println!(
                    "{}",
                    json!({"type":"turn.failed","error":{"message":"unexpected status 401 Unauthorized: Missing bearer or basic authentication in header"}})
                );
                std::process::exit(1);
            }
            "broken" => {
                println!(
                    "{}",
                    json!({"type":"turn.failed","error":{"message":"stream disconnected before completion"}})
                );
                std::process::exit(1);
            }
            "ok" => {
                let position = args
                    .iter()
                    .position(|a| a == "--output-last-message")
                    .unwrap();
                std::fs::write(&args[position + 1], b"{\"memories\":[]}").unwrap();
                println!(
                    "{}",
                    json!({"type":"turn.completed","usage":{"input_tokens":7,"output_tokens":1}})
                );
                return;
            }
            _ => panic!("unknown synthetic native mode"),
        }
    }
    let value: Value = serde_json::from_str(&input).unwrap();
    let answer = match args[0].as_str() {
        "blackbox" => blackbox(&value),
        "quality" => quality(&value),
        "condense" => {
            log(&args[1], &value);
            let body = if args[2] == "keeps" {
                args[3].as_str()
            } else {
                "Verify before releases."
            };
            json!({"records":value["records"].as_array().unwrap().iter().map(|r| json!({
                "record":r["record"],"action":"condense","title":"Verify before release","body":body
            })).collect::<Vec<_>>()})
        }
        "retry" => {
            log(&args[1], &value);
            retry(&value, &args[2])
        }
        _ => panic!("unknown synthetic test driver"),
    };
    println!("{}", zion_memory::json::canonical_string(&answer));
}
