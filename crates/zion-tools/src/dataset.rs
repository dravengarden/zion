//! Build immutable, deterministic private ISO-week datasets.

use crate::common::{
    Args, Error, Result, fail, journal_times, print, read_json, sequence_before, sha, text,
    unique_values,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use zion_memory::json::{canonical, canonical_string, digest};
use zion_memory::model::{instant_now, timestamp};

const BUILDER: &str = "eval-dataset-v3";
const WEEK: i64 = 7 * 86_400 * 1_000_000;
const PER_SESSION: usize = 3;

fn week_bounds(label: &str) -> Result<(i64, i64)> {
    if label.len() != 8 || label.as_bytes().get(4..6) != Some(b"-W") {
        return fail("Week must be YYYY-Www");
    }
    let start = timestamp(&format!("{label}-1T00:00:00+00:00"))?;
    // The timestamp parser validates ISO week/year and weekday.
    Ok((start, start + WEEK))
}

#[derive(Default)]
struct Turn {
    binding: Value,
    at: String,
    ids: Vec<Value>,
    events: Vec<Value>,
}
fn candidates(
    observations: Vec<Value>,
    times: &[(i64, usize)],
    (start, end): (i64, i64),
    excluded: &[String],
) -> Result<Vec<(String, Value)>> {
    let mut turns: BTreeMap<(String, String), Turn> = BTreeMap::new();
    let mut observations = observations;
    observations.sort_by(|a, b| {
        a["observed_at"]
            .as_str()
            .cmp(&b["observed_at"].as_str())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    for observation in observations {
        let binding = &observation["binding"];
        for field in [
            "owner", "runtime", "provider", "project", "machine", "session",
        ] {
            text(&binding[field])?;
        }
        let session = canonical_string(binding);
        let turn = text(&observation["turn"])?.to_owned();
        let row = turns.entry((session, turn)).or_insert_with(|| Turn {
            binding: binding.clone(),
            at: observation["observed_at"]
                .as_str()
                .unwrap_or_default()
                .into(),
            ..Turn::default()
        });
        row.ids.push(observation["id"].clone());
        row.events.extend(
            observation["events"]
                .as_array()
                .ok_or_else(|| Error::new("Invalid observation events"))?
                .iter()
                .cloned(),
        );
    }
    let mut sessions: BTreeMap<String, Vec<Turn>> = BTreeMap::new();
    for ((session, _), turn) in turns {
        sessions.entry(session).or_default().push(turn);
    }
    let mut eligible = vec![];
    for (session, mut turns) in sessions {
        turns.sort_by(|a, b| {
            a.at.cmp(&b.at)
                .then_with(|| a.ids[0].as_str().cmp(&b.ids[0].as_str()))
        });
        let mut previous = String::new();
        for turn in turns {
            let prompt = turn
                .events
                .iter()
                .find(|e| e["role"] == "user")
                .and_then(|e| e["text"].as_str())
                .unwrap_or_default();
            let at = timestamp(&turn.at)?;
            if (start..end).contains(&at)
                && !prompt.trim().is_empty()
                && !excluded.iter().any(|prefix| prompt.starts_with(prefix))
            {
                let tail = previous
                    .chars()
                    .rev()
                    .take(800)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<String>();
                let case = digest(&json!([session, turn.ids[0]]));
                let value = json!({"case":&case[..24],"observed_at":turn.at,"binding":{
                    "project":turn.binding["project"],"machine":turn.binding["machine"],"provider":turn.binding["provider"],"session":turn.binding["session"]},
                    "observations":turn.ids,"prompt":prompt,"previous_assistant_tail":tail,"journal_sequence":sequence_before(times,at)});
                eligible.push((session.clone(), value));
            }
            if let Some(message) = turn
                .events
                .iter()
                .rev()
                .find(|e| e["role"] == "assistant")
                .and_then(|e| e["text"].as_str())
            {
                previous = message.into();
            }
        }
    }
    Ok(eligible)
}

fn sample(mut candidates: Vec<(String, Value)>, week: &str, size: usize) -> Vec<Value> {
    // Deterministic digest ordering replaces interpreter RNG state. Version 3
    // is a new builder, so existing v2 weeks are never overwritten.
    candidates.sort_by_cached_key(|(_, case)| digest(&json!([BUILDER, week, case["case"]])));
    let mut per = HashMap::<String, usize>::new();
    let mut taken = vec![];
    for (session, case) in candidates {
        if taken.len() == size {
            break;
        }
        let count = per.entry(session).or_default();
        if *count < PER_SESSION {
            *count += 1;
            taken.push(case);
        }
    }
    taken.sort_by(|a, b| {
        a["observed_at"]
            .as_str()
            .cmp(&b["observed_at"].as_str())
            .then_with(|| a["case"].as_str().cmp(&b["case"].as_str()))
    });
    taken
}

pub fn build(args: &Args) -> Result<bool> {
    args.validate(
        &[
            "observations",
            "journal",
            "out",
            "week",
            "sample",
            "exclude-prompt-prefix",
        ],
        &[],
    )?;
    let week = args.require("week")?;
    let bounds = week_bounds(week)?;
    if bounds.1 > instant_now() {
        return fail("ISO week is not complete yet");
    }
    let excluded = args.strings("exclude-prompt-prefix");
    let size = args.count("sample", 60)?;
    if size == 0 {
        return fail("Sample size must be positive");
    }
    let turns = candidates(
        unique_values(&args.many("observations")?)?,
        &journal_times(Path::new(args.require("journal")?))?,
        bounds,
        &excluded,
    )?;
    let eligible = turns.len();
    let cases = sample(turns, week, size);
    let lines = cases
        .iter()
        .map(|case| canonical_string(case) + "\n")
        .collect::<String>();
    let mut providers = BTreeMap::new();
    for case in &cases {
        *providers
            .entry(text(&case["binding"]["provider"])?)
            .or_insert(0usize) += 1;
    }
    let manifest = json!({"builder":BUILDER,"week":week,"sample":size,"per_session":PER_SESSION,"sampling":"sha256-order","exclude_prompt_prefix":excluded,
        "eligible_turns":eligible,"cases":cases.len(),"cases_sha256":sha(lines.as_bytes()),"providers":providers});
    let directory = Path::new(args.require("out")?).join("weeks").join(week);
    let existing = directory.join("manifest.json");
    if directory.exists() {
        if read_json(&existing)? != manifest
            || fs::read(directory.join("cases.jsonl"))? != lines.as_bytes()
        {
            return fail("Week already exists with different inputs; use a new dataset root");
        }
        print(&json!({"week":week,"unchanged":true,"cases":cases.len()}));
        return Ok(true);
    }
    let parent = directory
        .parent()
        .ok_or_else(|| Error::new("Invalid dataset path"))?;
    zion_memory::fs::private_directory(parent)?;
    let stage = parent.join(format!(".pending-{}", zion_memory::fs::random_hex(8)));
    zion_memory::fs::private_directory(&stage)?;
    let result = (|| -> Result<()> {
        zion_memory::fs::atomic(&stage.join("cases.jsonl"), lines.as_bytes())?;
        zion_memory::fs::atomic(&stage.join("manifest.json"), &canonical(&manifest))?;
        if directory.exists() {
            return fail("Dataset week was created concurrently");
        }
        fs::rename(&stage, &directory)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&stage);
    }
    result?;
    print(&manifest);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn iso_weeks_and_sampling_are_deterministic() {
        let (start, end) = week_bounds("2024-W20").unwrap();
        assert_eq!(
            zion_memory::model::format_instant(start),
            "2024-05-13T00:00:00.000000+00:00"
        );
        assert_eq!(end - start, WEEK);
        assert!(week_bounds("2024-W99").is_err());
        let cases: Vec<_> = (0..8)
            .map(|i| {
                (
                    "session".into(),
                    json!({"case":format!("case-{i}"),"observed_at":"2024-05-14"}),
                )
            })
            .collect();
        assert_eq!(
            sample(cases.clone(), "2024-W20", 60),
            sample(cases.clone(), "2024-W20", 60)
        );
        assert_eq!(sample(cases, "2024-W20", 60).len(), 3);
    }

    #[test]
    fn previous_assistant_never_crosses_resolved_binding() {
        let at = "2024-05-14T10:00:00+00:00";
        let bound = json!({"owner":"alice","runtime":"local","provider":"codex","project":"example","machine":"host-a","session":"s"});
        let mut other = bound.clone();
        other["project"] = "other".into();
        let observations = vec![
            json!({"id":"one","binding":bound,"turn":"one","observed_at":at,"events":[{"role":"assistant","text":"private previous answer"}]}),
            json!({"id":"two","binding":other,"turn":"two","observed_at":"2024-05-14T10:01:00+00:00","events":[{"role":"user","text":"continue"}]}),
            json!({"id":"three","binding":bound,"turn":"three","observed_at":"2024-05-14T10:02:00+00:00","events":[{"role":"user","text":"continue"}]}),
        ];
        let rows = candidates(
            observations,
            &[(timestamp(at).unwrap(), 1)],
            week_bounds("2024-W20").unwrap(),
            &[],
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        for (_, row) in rows {
            assert_eq!(row["journal_sequence"], 1);
            if row["binding"]["project"] == "example" {
                assert_eq!(row["previous_assistant_tail"], "private previous answer");
            } else {
                assert_eq!(row["previous_assistant_tail"], "");
            }
        }
    }
}
