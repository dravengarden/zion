"""Build one immutable week of the private recall evaluation dataset.

    python3 tools/eval_dataset.py --observations <dir> [--observations <dir>] \\
        --journal <instance>/journal --out <dataset> --week 2024-W20 [--sample 60]

Reads raw observations (the evaluation archive and the instance's retained
ones; duplicates by id are read once) and the instance journal, both only
read. Each case is one real user turn: its prompt, the tail of the same
session's previous assistant message (what `context` adds to the query since
0.4.5), and the journal sequence committed before the turn, so a replay can
rebuild the store as it was. The week directory is written once; building it
again with the same inputs and seed must give the same bytes, and a different
result is refused instead of overwriting labelled cases.

Turns are sampled with a seed derived from the week, at most three per
session. Use repeatable --exclude-prompt-prefix to omit machine-generated
notices from the sample. See docs/evaluation-dataset.md.
"""

import argparse
from collections import defaultdict
from datetime import date, datetime, timezone
import hashlib
import json
from pathlib import Path
import random
import sys

BUILDER = "eval-dataset-v2"
ASSISTANT_TAIL = 800  # RECALL_ASSISTANT_CHARS in crates/zion/src/store/context.rs
PER_SESSION = 3


def week_bounds(label):
    year, week = label.split("-W")
    start = date.fromisocalendar(int(year), int(week), 1)
    end = date.fromisocalendar(int(year), int(week), 7)
    return (
        datetime(start.year, start.month, start.day, tzinfo=timezone.utc),
        datetime(end.year, end.month, end.day, 23, 59, 59, 999999, tzinfo=timezone.utc),
    )


def instant(text):
    return datetime.fromisoformat(text.replace("Z", "+00:00"))


def load_observations(directories):
    seen = {}
    for directory in directories:
        for path in sorted(Path(directory).glob("*.json")):
            if path.name in seen:
                continue
            seen[path.name] = json.loads(path.read_text())
    return list(seen.values())


def turns_of(observations):
    """(session key, turn) -> ordered events, binding and first observation time."""
    turns = {}
    for observation in sorted(observations, key=lambda o: o["observed_at"]):
        binding = observation["binding"]
        key = (binding.get("provider"), binding.get("session"), observation["turn"])
        turn = turns.setdefault(
            key,
            {"binding": binding, "at": observation["observed_at"], "events": [], "ids": []},
        )
        turn["ids"].append(observation["id"])
        turn["events"].extend(observation["events"])
    return turns


def journal_times(journal):
    """Sorted (time, sequence) of committed journal entries."""
    entries = []
    for path in Path(journal).glob("*.json"):
        sequence = int(path.name.split("-", 1)[0])
        entry = json.loads(path.read_text())
        records = entry.get("records") or [entry.get("record") or {}]
        times = [r.get("updated_at") for r in records if r.get("updated_at")]
        if times:
            entries.append((instant(max(times)), sequence))
    entries.sort()
    return entries


def sequence_before(entries, moment):
    sequence = 0
    for at, number in entries:
        if at >= moment:
            break
        sequence = max(sequence, number)
    return sequence


def build(observations, journal, week, exclude_prompt_prefix=()):
    start, end = week_bounds(week)
    turns = turns_of(observations)
    sessions = defaultdict(list)
    for key, turn in turns.items():
        sessions[key[:2]].append(turn)
    for ordered in sessions.values():
        ordered.sort(key=lambda t: t["at"])
    entries = journal_times(journal)
    candidates = []
    for session, ordered in sessions.items():
        previous = ""
        for turn in ordered:
            prompt = next((e["text"] for e in turn["events"] if e["role"] == "user"), "")
            at = instant(turn["at"])
            if (
                start <= at <= end
                and prompt.strip()
                and not prompt.startswith(tuple(exclude_prompt_prefix))
            ):
                binding = turn["binding"]
                candidates.append(
                    {
                        "case": hashlib.sha256(
                            json.dumps([session, turn["ids"][0]]).encode()
                        ).hexdigest()[:24],
                        "observed_at": turn["at"],
                        "binding": {
                            k: binding.get(k) for k in ("project", "machine", "provider", "session")
                        },
                        "observations": turn["ids"],
                        "prompt": prompt,
                        "previous_assistant_tail": previous[-ASSISTANT_TAIL:],
                        "journal_sequence": sequence_before(entries, at),
                    }
                )
            assistant = [e["text"] for e in turn["events"] if e["role"] == "assistant"]
            if assistant:
                previous = assistant[-1]
    candidates.sort(key=lambda c: (c["observed_at"], c["case"]))
    return candidates


def sample(candidates, week, size):
    seed = int(hashlib.sha256(f"{BUILDER}:{week}".encode()).hexdigest()[:16], 16)
    shuffled = list(candidates)
    random.Random(seed).shuffle(shuffled)
    taken, per = [], defaultdict(int)
    for case in shuffled:
        key = (case["binding"]["provider"], case["binding"]["session"])
        if per[key] < PER_SESSION:
            per[key] += 1
            taken.append(case)
        if len(taken) == size:
            break
    return sorted(taken, key=lambda c: (c["observed_at"], c["case"])), seed


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--observations", type=Path, action="append", required=True)
    parser.add_argument("--journal", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--week", required=True, help="ISO week, for example 2024-W20")
    parser.add_argument("--sample", type=int, default=60)
    parser.add_argument(
        "--exclude-prompt-prefix",
        action="append",
        default=[],
        help="omit machine-generated prompt notices (repeatable)",
    )
    args = parser.parse_args()
    _, end = week_bounds(args.week)
    if end >= datetime.now(timezone.utc):
        sys.exit(f"{args.week} is not complete yet")
    candidates = build(
        load_observations(args.observations), args.journal, args.week, args.exclude_prompt_prefix
    )
    cases, seed = sample(candidates, args.week, args.sample)
    lines = "".join(json.dumps(c, ensure_ascii=False, sort_keys=True) + "\n" for c in cases)
    manifest = {
        "builder": BUILDER,
        "week": args.week,
        "seed": seed,
        "sample": args.sample,
        "per_session": PER_SESSION,
        "exclude_prompt_prefix": args.exclude_prompt_prefix,
        "eligible_turns": len(candidates),
        "cases": len(cases),
        "cases_sha256": hashlib.sha256(lines.encode()).hexdigest(),
        "providers": dict(
            sorted(
                {
                    p: sum(c["binding"]["provider"] == p for c in cases)
                    for p in {c["binding"]["provider"] for c in cases}
                }.items()
            )
        ),
    }
    directory = args.out / "weeks" / args.week
    existing = directory / "manifest.json"
    if existing.exists():
        before = json.loads(existing.read_text())
        if before["cases_sha256"] != manifest["cases_sha256"]:
            sys.exit(f"{args.week} already exists with different cases; refusing to overwrite")
        print(json.dumps({"week": args.week, "unchanged": True, "cases": before["cases"]}))
        return
    directory.mkdir(parents=True, mode=0o700)
    (directory / "cases.jsonl").write_text(lines)
    existing.write_text(json.dumps(manifest, indent=1, sort_keys=True) + "\n")
    print(json.dumps(manifest))


if __name__ == "__main__":
    main()
