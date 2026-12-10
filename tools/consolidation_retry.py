"""Check that a lossy consolidation merge is retried once with what it lost.

    python3 tools/consolidation_retry.py [--zion <binary>]

The black box's fake extractor merges every group losslessly, so it never
reaches the retry. Here a scripted extractor first drops the members' code
identifiers. With feedback it either keeps them (merged) or drops them again
(declined, and not asked on the next run).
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

DRIVER = """import json, sys
value = json.load(sys.stdin)
open(sys.argv[1], "a").write(json.dumps(value) + "\\n")
group = value["groups"][0]
feedback = group.get("feedback")
members = [m["id"] for m in group["members"]]
if feedback and sys.argv[2] == "learns":
    body = "\\n".join(m["body"] for m in group["members"])
else:
    body = "Deploy only after the release gate passes, then follow the outcome attribution steps."
print(json.dumps({"groups": [{"group": group["group"], "action": "merge", "into": members[0],
    "merge": members, "kind": "procedure", "state": "active", "title": "Deploy gate",
    "body": body, "sources": [s["index"] for s in group["sources"]][:2]}]}))
"""


def scenario(behaviour):
    with Instance(binary, "alice", ["fixture"], prefix="matrix-retry-") as instance:
        instance.serve()
        binding = {"project": "fixture", "machine": "host-a", "session": "retry"}
        bodies = {
            "deploy.gate": "Run the gate in crates/example before every release; see #123.",
            "deploy.gate.part-2": "Then call WithWidgetTrace from example/widget/render.go.",
        }
        for index, (topic, body) in enumerate(bodies.items()):
            observed = instance.call(
                "observe",
                {
                    "turn": topic,
                    "events": [{"id": "e0", "role": "user", "text": body}],
                    "learn": False,
                },
                binding,
                "codex",
            )
            instance.call(
                "put",
                {
                    "operation": f"seed-{index}",
                    "scope": "project",
                    "topic": topic,
                    "kind": "procedure",
                    "title": "Deploy gate",
                    "body": body,
                    "expected_revision": 0,
                    "sources": [{"event": observed["events"][0], "quote": body}],
                },
                binding,
                "codex",
            )
        instance.stop()
        calls = instance.directory / "calls.jsonl"
        driver = instance.directory / "driver.py"
        driver.write_text(DRIVER)
        instance.settings(extractor=[sys.executable, str(driver), str(calls), behaviour])
        first = instance.cli("consolidate", "--instance", str(instance.root))
        again = instance.cli("consolidate", "--instance", str(instance.root))
        asked = [json.loads(line) for line in calls.read_text().splitlines()]
        state = json.loads((instance.private / "consolidation.json").read_text())
        return first, again, asked, state


checks = []
first, again, asked, state = scenario("learns")
feedback = (
    asked[1]["groups"][0].get("feedback", {}).get("declined_merges", []) if len(asked) > 1 else []
)
lost = feedback[0]["lost_identifiers"] if feedback else []
checks.append(("retry merges after feedback", first["merged"] == 1 and len(asked) == 2))
checks.append(
    ("feedback names the lost identifiers", "example/widget/render.go" in lost and "#123" in lost)
)
checks.append(("first answer carries no feedback", "feedback" not in asked[0]["groups"][0]))

first, again, asked, state = scenario("repeats")
checks.append(("a repeated loss is declined", first["merged"] == 0 and len(state["declined"]) == 1))
checks.append(("a declined group is not asked again", len(asked) == 2 and again["groups"] == 0))

failures = [name for name, passed in checks if not passed]
print(json.dumps({"checks": len(checks), "failures": len(failures), "names": failures}))
sys.exit(1 if failures else 0)
