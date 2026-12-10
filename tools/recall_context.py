"""Check that automatic recall reads the session's previous assistant message.

    python3 tools/recall_context.py [--zion <binary>]

A reply such as "继续" names no topic. Recall adds the tail of the same
session's latest assistant message to the query; another session does not
see it.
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

checks = []
with Instance(binary, "alice", ["fixture"], prefix="matrix-recall-") as instance:
    instance.serve()
    seed = {"project": "fixture", "machine": "host-a", "session": "seed"}
    bodies = {
        "release.gate": "Run the release gate in crates/example before tagging an example release.",
        "palette.tokens": "The dark palette uses slate tokens for every panel background.",
    }
    ids = {}
    for index, (topic, body) in enumerate(bodies.items()):
        observed = instance.call(
            "observe",
            {"turn": topic, "events": [{"id": "e0", "role": "user", "text": body}], "learn": False},
            seed,
            "codex",
        )
        receipt = instance.call(
            "put",
            {
                "operation": f"seed-{index}",
                "scope": "project",
                "topic": topic,
                "kind": "procedure",
                "title": topic,
                "body": body,
                "expected_revision": 0,
                "sources": [{"event": observed["events"][0], "quote": body}],
            },
            seed,
            "codex",
        )
        ids[topic] = receipt["id"]

    working = {"project": "fixture", "machine": "host-a", "session": "working"}
    instance.call(
        "observe",
        {
            "turn": "previous",
            "events": [
                {"id": "u1", "role": "user", "text": "What is left before we tag?"},
                {
                    "id": "a1",
                    "role": "assistant",
                    "text": "Only the release gate in crates/example remains.",
                },
            ],
            "learn": False,
        },
        working,
        "codex",
    )
    found = instance.call("context", {"query": "继续", "budget": 6000}, working, "codex")
    cited = [c["id"] for c in found["citations"]]
    checks.append(("previous assistant message names the topic", ids["release.gate"] in cited))
    checks.append(("unrelated memory stays out", ids["palette.tokens"] not in cited))

    other = {"project": "fixture", "machine": "host-a", "session": "other"}
    found = instance.call("context", {"query": "继续", "budget": 6000}, other, "codex")
    checks.append(
        (
            "another session does not see it",
            ids["release.gate"] not in [c["id"] for c in found["citations"]],
        )
    )

failures = [name for name, passed in checks if not passed]
print(json.dumps({"checks": len(checks), "failures": len(failures), "names": failures}))
sys.exit(1 if failures else 0)
