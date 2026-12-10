"""Check that consolidation condenses a memory that grew into a dated log.

    python3 tools/condense_check.py [--zion <binary>]

A record whose body carries several work dates is shown to a scripted
extractor. A rewrite that keeps the identifiers becomes the next revision of
the same topic, written by the operator with the record's own sources; one
that drops them is declined; a dry run writes nothing; and a record is not
asked twice at one revision.
"""

import argparse
import json
from pathlib import Path
import sys

from matrixkit import Instance, default_binary

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--zion", "--matrix", type=Path, help="release binary (default: this checkout's build)"
)
args = parser.parse_args()
binary = args.zion or default_binary()

DATED = (
    "Run `just verify` in crates/example before every release and call WithWidgetTrace "
    "from example/widget/render.go; see #123.\n"
    "2024-05-01 the user asked again to run verify first.\n"
    "2024-05-02 the user confirmed once more: verify before release, also for "
    "NewWidgetRenderEvent changes, and keep the release notes in docs/INDEX.md."
)
CLEAN = (
    "Run `just verify` in crates/example before every release, including changes to "
    "NewWidgetRenderEvent, and call WithWidgetTrace from example/widget/render.go; "
    "see #123. Keep the release notes in docs/INDEX.md."
)
DRIVER = """import json, sys
value = json.load(sys.stdin)
open(sys.argv[1], "a").write(json.dumps(value) + "\\n")
body = sys.argv[3] if sys.argv[2] == "keeps" else "Verify before releases."
print(json.dumps({"records": [{"record": r["record"], "action": "condense",
    "title": "Verify before release", "body": body} for r in value["records"]]}))
"""


def scenario(behaviour, dry=False):
    with Instance(binary, "alice", ["fixture"], prefix="matrix-condense-") as instance:
        instance.serve()
        binding = {"project": "fixture", "machine": "host-a", "session": "condense"}
        observed = instance.call(
            "observe",
            {"turn": "t", "events": [{"id": "e0", "role": "user", "text": DATED}], "learn": False},
            binding,
            "codex",
        )
        instance.call(
            "put",
            {
                "operation": "seed",
                "scope": "project",
                "topic": "release.verify",
                "kind": "procedure",
                "title": "Verify",
                "body": DATED,
                "expected_revision": 0,
                "sources": [{"event": observed["events"][0], "quote": DATED.splitlines()[0]}],
            },
            binding,
            "codex",
        )
        before = instance.call("search", {"query": "verify release"}, binding, "codex")["results"]
        instance.stop()
        calls = instance.directory / "calls.jsonl"
        driver = instance.directory / "driver.py"
        driver.write_text(DRIVER)
        instance.settings(extractor=[sys.executable, str(driver), str(calls), behaviour, CLEAN])
        command = ["consolidate", "--instance", str(instance.root)] + (["--dry-run"] if dry else [])
        first = instance.cli(*command)
        again = instance.cli(*command)
        lines = calls.read_text().splitlines() if calls.exists() else []
        asked = [json.loads(line) for line in lines]
        instance.serve()
        after = instance.call("search", {"query": "verify release"}, binding, "codex")["results"]
        return before, first, again, asked, after


checks = []
before, first, again, asked, after = scenario("keeps")
record = after[0] if after else {}
checks.append(("drifted record is condensed", first["condensed"]["condensed"] == 1))
checks.append(("same topic, next revision", record.get("revision") == before[0]["revision"] + 1))
checks.append(("body is the rewrite", record.get("body") == CLEAN))
checks.append(("policy names the pass", record.get("policy") == "condense-v1"))
checks.append(("sources are kept", record.get("sources") == before[0]["sources"]))
checks.append(
    ("prompt carries the record", len(asked) == 1 and asked[0]["records"][0]["body"] == DATED)
)
checks.append(("a condensed record is not asked again", again["condensed"]["records"] == 0))

before, first, again, asked, after = scenario("drops")
outcomes = [r["outcome"] for r in first["condensed"].get("report", {}).get("records", [])]
checks.append(("a lossy rewrite is declined", first["condensed"]["condensed"] == 0))
checks.append(
    ("declined body is untouched", after[0]["body"] == DATED and after[0]["revision"] == 1)
)
checks.append(("a declined record is not asked again", len(asked) == 1))

before, first, again, asked, after = scenario("keeps", dry=True)
proposed = [r["outcome"] for r in first["condensed"]["report"]["records"]]
checks.append(("dry run proposes", proposed == ["proposed"]))
checks.append(("dry run writes nothing", after[0]["revision"] == 1 and len(asked) == 2))

failures = [name for name, passed in checks if not passed]
print(json.dumps({"checks": len(checks), "failures": len(failures), "names": failures}))
sys.exit(1 if failures else 0)
