"""Compare the Rust port with the Python implementation on real instance data.

    python3 tools/differential.py --instance <dir> --python <matrix.pyz|src> --zion <binary>

Cases come from the instance's current memories and retained observations plus
every Unicode code point. Both implementations answer the same JSON lines; the
report lists counts and the first mismatches (truncated) per function. The
instance is only read.
"""

import argparse
import json
from pathlib import Path
import random
import re
import subprocess
import sys
import tempfile
from collections import Counter

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--instance", type=Path, required=True)
parser.add_argument("--python", required=True)
parser.add_argument("--zion", "--matrix", "--rust", required=True)
parser.add_argument("--observations", type=int, default=400)
parser.add_argument("--queries", type=int, default=400)
parser.add_argument("--seed", type=int, default=7)
parser.add_argument("--owner", help="otherwise uses the most common corpus owner")
parser.add_argument("--runtime", default="local", help="runtime identity of the binding")
parser.add_argument("--provider", default="claude", help="provider identity of the binding")
parser.add_argument("--machine", help="otherwise uses the most common machine scope")
parser.add_argument("--timestamps", type=int, default=20000)
parser.add_argument("--only", help="comma-separated functions to compare")
args = parser.parse_args()
generator = random.Random(args.seed)


def record(path):
    raw = path.read_text()
    _, metadata, body = raw.split("---\n", 2)
    value = json.loads(metadata)
    value["body"] = body[1:-1]
    return value


records = [record(path) for path in sorted((args.instance / "memories").glob("*.md"))]
private = [
    path
    for name in (".zion", ".matrix")
    if (path := args.instance / name).exists() or path.is_symlink()
]
if len(private) != 1 or private[0].is_symlink() or not private[0].is_dir():
    parser.error("Expected exactly one .zion/ or .matrix/ private directory")
observations = sorted((private[0] / "observations").glob("*.json"))
observations = generator.sample(observations, min(args.observations, len(observations)))
observations = [json.loads(path.read_bytes()) for path in observations]
events = [event for observation in observations for event in observation["events"]]

cases = []
codes = [c for c in range(0x110000) if not 0xD800 <= c <= 0xDFFF]
for start in range(0, len(codes), 32768):
    chunk = [chr(c) for c in codes[start : start + 32768]]
    cases.append({"fn": "normalize_many", "args": [chunk]})
    cases.append({"fn": "lower_many", "args": [chunk]})
for item in records:
    for value in (item["title"], item["body"], item["topic"]):
        cases.append({"fn": "terms", "args": [value]})
        cases.append({"fn": "analyze", "args": [value]})
        cases.append({"fn": "redact", "args": [value]})
    cases.append({"fn": "canonical", "args": [item]})
    cases.append({"fn": "digest", "args": [[item["owner"], item["scope"], item["topic"]]]})
    cases.append({"fn": "identity", "args": [item["topic"]]})
    cases.append({"fn": "strip", "args": [item["body"]]})
    cases.append({"fn": "splitlines", "args": [item["body"]]})
    for stamp in (item["created_at"], item["updated_at"], item.get("expires_at") or ""):
        cases.append({"fn": "timestamp", "args": [stamp]})
for stamp in (
    "2026-10-28T03:28:20Z",
    "2026-10-28 03:28:20.5+08:00",
    "2026-10-28T03:28+0530",
    "2026-10-28",
    "2026-10-28T03:28:20",
    "2026-02-29T00:00:00+00:00",
    "2024-02-29T23:59:59.1234567-01:00",
    "garbage",
):
    cases.append({"fn": "timestamp", "args": [stamp]})


def timestamp_variants(count):
    """Mutations of every ISO 8601 shape CPython's fromisoformat accepts."""
    dates = [
        "2026-10-28",
        "20261028",
        "2026-W44",
        "2026W44",
        "2026-W44-3",
        "2026W443",
        "2020-W53-7",
        "2021-W53",
        "0001-01-01",
        "9999-12-31",
        "2024-02-29",
        "2026-00-00",
        "2026-12-31",
        "0000-12-31",
        "2026-13-01",
        "2026-W00",
        "2026-W01-8",
    ]
    times = [
        "03",
        "0328",
        "03:28",
        "032820",
        "03:28:20",
        "03:28:20.5",
        "03:28:20,123456789",
        "0328201",
        "03:28:20.",
        "24:00",
        "24:00:00.000",
        "24:01",
        "23:59:60",
        "12x",
        "1",
        "03:28:2",
        "03:2820",
        "03:28:20 ",
        "",
    ]
    zones = [
        "",
        "Z",
        "z",
        "+00:00",
        "-00:00",
        "+05:30",
        "+0530",
        "+05",
        "-11:59:59.999999",
        "+23:59:59.999999",
        "+24:00",
        "+00:00:00.5",
        "+00:99",
        "+1",
        "+",
        "-0530:00",
        "+05:30Z",
        "Z+01:00",
        "+05:30:00,25",
        "+053000.5",
        "-12:00 ",
    ]
    separators = ["T", " ", "t", "x", "é", "中", "😀", "-", "0", "W"]
    alphabet = "0123456789-:+.,TWZ ×é中\x00"
    found = set()
    while len(found) < count:
        stamp = (
            generator.choice(dates)
            + generator.choice(separators)
            + generator.choice(times)
            + generator.choice(zones)
        )
        for _ in range(generator.choice((0, 0, 1, 2))):
            index = generator.randrange(len(stamp) + 1)
            action = generator.randrange(3)
            if action == 0:
                stamp = stamp[:index] + generator.choice(alphabet) + stamp[index:]
            elif action == 1:
                stamp = stamp[:index] + stamp[index + 1 :]
            else:
                stamp = stamp[:index] + generator.choice(alphabet) + stamp[index + 1 :]
        found.add(stamp)
    return sorted(found)


for stamp in timestamp_variants(args.timestamps):
    cases.append({"fn": "timestamp", "args": [stamp]})


def variants(text):
    start = generator.randrange(max(1, len(text) - 40))
    span = text[start : start + generator.randint(12, 120)]
    yield span
    yield re.sub(r"\s+", " ", span).strip()
    yield span.replace("\n", "\\n").replace('"', '\\"')
    yield re.sub(r"(?m)^\s*\d+[:|-]\s?", "", span)
    yield span[: len(span) // 2] + "  " + span[len(span) // 2 :]
    yield "unrelated words that are not in the event at all " + str(generator.random())


for event in events:
    text = event["text"]
    cases.append({"fn": "redact", "args": [text]})
    cases.append({"fn": "analyze", "args": [text[:4000]]})
    for quote in variants(text):
        if quote.strip():
            cases.append({"fn": "quote_location", "args": [event, quote]})
            cases.append({"fn": "normalized_span", "args": [text, quote]})

cases.append({"fn": "corpus", "args": [records]})
scopes = Counter((r["owner"], r["scope"]["kind"], r["scope"]["id"]) for r in records)
owner = next(iter(Counter(r["owner"] for r in records).most_common(1)), ("none", 0))[0]


def most(kind):
    found = [scope_id for (_, k, scope_id), _ in scopes.most_common() if k == kind]
    return found[0] if found else "none"


binding = {
    "owner": args.owner or owner,
    "provider": args.provider,
    "runtime": args.runtime,
    "project": most("project"),
    "machine": args.machine or most("machine"),
    "session": most("task"),
}
queries = [r["title"] for r in generator.sample(records, min(len(records), args.queries // 2))]
prompts = [e["text"][:600] for e in events if e["role"] == "user"]
queries += generator.sample(prompts, min(len(prompts), args.queries // 2))
queries += [
    "ENOENT",
    "v1.2.3",
    "sess-1234567",
    "memry",
    "Local 内存",
    "Example",
    "deadbeefdeadbeef",
]
options = [
    {},
    {"protect": "boost", "context": True},
    {"protect": "boost", "candidates": True},
    {"mode": "exact"},
    {"mode": "deep", "selected": {"scopes": ["project", "user"]}},
]
for index, query in enumerate(queries):
    cases.append({"fn": "rank", "args": ["@corpus", binding, query, options[index % len(options)]]})


if args.only:
    selected = set(args.only.split(",")) | {"corpus"}
    cases = [case for case in cases if case["fn"] in selected]


def run(command):
    with tempfile.TemporaryFile() as stream:
        for case in cases:
            stream.write(json.dumps(case, ensure_ascii=False).encode() + b"\n")
        stream.seek(0)
        result = subprocess.run(command, stdin=stream, capture_output=True, check=True)
    return [json.loads(line) for line in result.stdout.splitlines()]


python = run([sys.executable, str(Path(__file__).with_name("oracle.py")), args.python])
rust = run([args.zion, "oracle"])
assert len(python) == len(rust) == len(cases), (len(python), len(rust), len(cases))


def same(function, left, right):
    if function != "rank" or "ranked" not in left or "ranked" not in right:
        return left == right
    if left["notice"] != right["notice"] or left["expansions"] != right["expansions"]:
        return False
    if len(left["ranked"]) != len(right["ranked"]):
        return False
    # CPython sums each score over a set intersection, whose order follows the
    # per-process string hash seed, so equal rounded scores may swap places and
    # the last rounded digit may differ. Python disagrees with itself there.
    if any(abs(a[1] - b[1]) > 2e-5 for a, b in zip(left["ranked"], right["ranked"])):
        return False

    def settled(ranked):
        return sorted(
            (-round(score, 4), identity, tuple(channels)) for identity, score, channels in ranked
        )

    return settled(left["ranked"]) == settled(right["ranked"])


def clip(value):
    text = json.dumps(value, ensure_ascii=False)
    return text if len(text) <= 300 else text[:300] + "…"


totals, failures = Counter(), Counter()
shown = Counter()
for case, left, right in zip(cases, python, rust):
    function = case["fn"]
    totals[function] += 1
    if function.endswith("_many") and left != right:
        for value, a, b in zip(case["args"][0], left, right):
            if a != b and shown[function] < 8:
                shown[function] += 1
                print(f"MISMATCH {function} U+{ord(value):04X}: python={a!r} rust={b!r}")
        failures[function] += sum(a != b for a, b in zip(left, right))
        continue
    if not same(function, left, right):
        failures[function] += 1
        if shown[function] < 4:
            shown[function] += 1
            print(
                f"MISMATCH {function}: args={clip(case['args'][1:] if function == 'rank' else case['args'])}"
            )
            if function == "rank" and "ranked" in left and "ranked" in right:
                pairs = list(zip(left["ranked"], right["ranked"]))
                first = next((i for i, (a, b) in enumerate(pairs) if a != b), len(pairs))
                print(
                    f"  lengths python={len(left['ranked'])} rust={len(right['ranked'])}; first difference at {first}"
                )
                only = {r[0] for r in left["ranked"]} ^ {r[0] for r in right["ranked"]}
                for item in records:
                    if item["id"] in only:
                        fields = (
                            "id",
                            "state",
                            "kind",
                            "owner",
                            "scope",
                            "updated_at",
                            "expires_at",
                        )
                        print(f"  one side only: {clip({key: item.get(key) for key in fields})}")
                print(f"  python={clip(left['ranked'][first : first + 3])}")
                print(f"  rust  ={clip(right['ranked'][first : first + 3])}")
            else:
                print(f"  python={clip(left)}")
                print(f"  rust  ={clip(right)}")
print(json.dumps({"cases": sum(totals.values()), "totals": totals, "failures": failures}))
sys.exit(1 if failures else 0)
