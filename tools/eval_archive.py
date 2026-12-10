"""Check that collect moves expired raw input into the evaluation archive.

    python3 tools/eval_archive.py [--zion <binary>]

Raw observations expire after 14 days (evidence-only turns after two), which
loses the prompts that evaluation datasets replay. With `evaluation_archive`
set, collect moves expired observations and their jobs into the archive,
keeping their modification time, and drops archived entries older than the
archive's own retention. Without it, collect deletes them as before.
"""

import argparse
import json
import os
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
DAY = 86400


def observe(instance, turn):
    binding = {"project": "fixture", "machine": "host-a", "session": "s"}
    events = [{"id": "e0", "role": "user", "text": f"Prompt {turn}"}]
    payload = {"turn": turn, "events": events, "learn": False}
    return instance.call("observe", payload, binding, "codex")["observation"]


def age(path, days):
    stamp = time.time() - days * DAY
    os.utime(path, (stamp, stamp))
    return stamp


checks = []
with Instance(binary, "alice", ["fixture"], prefix="matrix-archive-") as instance:
    instance.serve()
    private = instance.private / "observations"
    archive = instance.directory / "archive"
    expired, fresh = observe(instance, "old"), observe(instance, "new")
    stamp = age(private / f"{expired}.json", 3)
    stale = archive / "observations" / "stale.json"
    stale.parent.mkdir(parents=True)
    stale.write_text("{}")
    age(stale, 200)

    instance.settings(evaluation_archive={"dir": "relative", "days": 180})
    refused = instance.cli("collect", "--instance", str(instance.root), check=False)
    checks.append(("a relative archive is refused", refused is None))

    inside = instance.private
    instance.settings(evaluation_archive={"dir": str(inside), "days": 180})
    refused = instance.cli("collect", "--instance", str(instance.root), check=False)
    checks.append(("an archive inside the instance is refused", refused is None))
    checks.append(("and nothing moved", (private / f"{expired}.json").exists()))

    instance.settings(evaluation_archive={"dir": str(archive), "days": 180})
    result = instance.cli("collect", "--instance", str(instance.root))
    moved = archive / "observations" / f"{expired}.json"
    checks.append(("expired observation moves", moved.exists()))
    checks.append(("it leaves the instance", not (private / f"{expired}.json").exists()))
    checks.append(("its time is kept", moved.exists() and abs(moved.stat().st_mtime - stamp) < 1))
    checks.append(("fresh observation stays", (private / f"{fresh}.json").exists()))
    checks.append(("old archive entry is pruned", not stale.exists()))
    checks.append(
        (
            "collect reports both",
            result.get("archived_observations") == 1
            and result.get("pruned_archive_observations") == 1,
        )
    )

    instance.settings(evaluation_archive=None)
    age(private / f"{fresh}.json", 3)
    instance.cli("collect", "--instance", str(instance.root))
    checks.append(("without an archive it is deleted", not (private / f"{fresh}.json").exists()))
    checks.append(("and not archived", not (archive / "observations" / f"{fresh}.json").exists()))

failures = [name for name, passed in checks if not passed]
print(json.dumps({"checks": len(checks), "failures": len(failures), "names": failures}))
sys.exit(1 if failures else 0)
