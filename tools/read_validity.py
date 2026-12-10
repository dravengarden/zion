"""Check that `get` returns only records that recall would use.

    python3 tools/read_validity.py [--zion <binary>]

Search, context and `memory_read` skip candidate, expired and forgotten
records. The legacy `get` (MCP `memory_get`) returned any record in scope,
including a forgotten record's title, so a reference recalled earlier in a
session could still be read after it stopped being valid.
"""

import argparse
from datetime import datetime, timedelta, timezone
import json
from pathlib import Path
import sys
import time

from matrixkit import Instance, default_binary

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--zion", "--matrix", type=Path, help="release binary (default: this checkout's build)"
)
args = parser.parse_args()
binary = args.zion or default_binary()


def refused(call):
    try:
        call()
    except RuntimeError as error:
        return "404" in str(error)
    return False


checks = []
with Instance(binary, "alice", ["fixture"], prefix="matrix-read-") as instance:
    instance.serve()
    binding = {"project": "fixture", "machine": "host-a", "session": "s"}
    entries = {
        "active": {},
        "candidate": {"state": "candidate"},
        "expired": {"expires_at": (datetime.now(timezone.utc) + timedelta(seconds=2)).isoformat()},
        "forgotten": {},
    }
    ids = {}
    for index, (name, extra) in enumerate(entries.items()):
        body = f"The {name} build cache lives under /var/cache/example/{name}."
        observed = instance.call(
            "observe",
            {"turn": name, "events": [{"id": "e0", "role": "user", "text": body}], "learn": False},
            binding,
            "codex",
        )
        receipt = instance.call(
            "put",
            {
                "operation": f"seed-{index}",
                "scope": "project",
                "topic": f"cache.{name}",
                "kind": "fact",
                "title": f"{name} cache",
                "body": body,
                "expected_revision": 0,
                "sources": [{"event": observed["events"][0], "quote": body}],
            }
            | extra,
            binding,
            "codex",
        )
        ids[name] = receipt["id"]
    instance.call(
        "forget",
        {"operation": "forget-0", "id": ids["forgotten"], "expected_revision": 1},
        binding,
        "codex",
    )

    # Expiry must be in the future when written; wait for it to pass.
    time.sleep(2.5)
    record = instance.call("get", {"id": ids["active"]}, binding, "codex")
    checks.append(("active record is returned", record["id"] == ids["active"]))
    for name in ("candidate", "expired", "forgotten"):
        checks.append(
            (
                f"{name} record is not found",
                refused(
                    lambda name=name: instance.call("get", {"id": ids[name]}, binding, "codex")
                ),
            )
        )

failures = [name for name, passed in checks if not passed]
print(json.dumps({"checks": len(checks), "failures": len(failures), "names": failures}))
sys.exit(1 if failures else 0)
