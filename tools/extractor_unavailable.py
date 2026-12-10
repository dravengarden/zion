"""Check that a refused native account neither spends attempts nor rejects jobs.

    python3 tools/extractor_unavailable.py [--zion <binary>]

A fake native Codex behind the real `zion infer-codex` driver ends its turn
in `turn.failed` with `401 Unauthorized`. The job must stay pending with its attempt count
and full evidence, and the pass must stop instead of failing every other job.
An ordinary failure still spends an attempt.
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

# Answers like `codex exec --json --output-last-message <file>`; the mode file
# selects a refused account, an ordinary failure or success.
CODEX = """#!/bin/sh
mode=$(cat "{mode}")
echo run >> "{calls}"
cat > /dev/null
if [ "$mode" = refused ]; then
  echo '{{"type":"turn.started"}}'
  echo '{{"type":"turn.failed","error":{{"message":"unexpected status 401 Unauthorized: Missing bearer or basic authentication in header"}}}}'
  exit 1
fi
if [ "$mode" = broken ]; then
  echo '{{"type":"turn.failed","error":{{"message":"stream disconnected before completion"}}}}'
  exit 1
fi
out=""; prev=""
for arg in "$@"; do
  [ "$prev" = "--output-last-message" ] && out="$arg"
  prev="$arg"
done
printf '{{"memories": []}}' > "$out"
echo '{{"type":"turn.completed","usage":{{"input_tokens":7,"output_tokens":1}}}}'
"""


def jobs(instance):
    directory = instance.private / "jobs"
    return [json.loads(path.read_text()) for path in sorted(directory.glob("*.json"))]


def release(instance):
    """Pretend the backoff elapsed."""
    (instance.private / "extractor-unavailable.json").unlink(missing_ok=True)
    for path in (instance.private / "jobs").glob("*.json"):
        job = json.loads(path.read_text())
        job.pop("retry_after", None)
        path.write_text(json.dumps(job, sort_keys=True, separators=(",", ":")))


def outcomes(instance):
    directory = instance.private / "metrics"
    return [
        record["outcome"]
        for path in sorted(directory.glob("*.jsonl"))
        for record in map(json.loads, path.read_text().splitlines())
        if record["action"] == "extract"
    ]


checks = []
with Instance(binary, "alice", ["fixture"], prefix="matrix-unavailable-") as instance:
    instance.serve()
    for session in ("one", "two"):
        binding = {"project": "fixture", "machine": "host-a", "session": session}
        instance.call(
            "observe",
            {
                "turn": session,
                "events": [{"id": "e0", "role": "user", "text": "Always run the gate."}],
            },
            binding,
            "codex",
        )
    instance.stop()
    mode, calls = instance.directory / "mode", instance.directory / "calls"
    codex = instance.directory / "codex"
    codex.write_text(CODEX.format(mode=mode, calls=calls))
    codex.chmod(0o755)
    instance.settings(extractor=[str(binary), "infer-codex", "--executable", str(codex)])
    reflect = ("reflect", "--instance", str(instance.root))

    mode.write_text("refused")
    instance.cli(*reflect)
    state = jobs(instance)
    checks.append(("a refused account stops the pass", calls.read_text().count("run") == 1))
    checks.append(
        (
            "the job stays pending without spending an attempt",
            all(j["state"] == "pending" and j["attempts"] == 0 for j in state),
        )
    )
    checks.append(
        ("the refusal is named", any(j.get("error") == "extractor_unavailable" for j in state))
    )
    waited = instance.cli(*reflect)
    checks.append(
        (
            "the instance waits for the backoff",
            waited.get("unavailable") is True and calls.read_text().count("run") == 1,
        )
    )
    checks.append(("metrics name the refusal", outcomes(instance) == ["extractor_unavailable"]))

    release(instance)
    mode.write_text("broken")
    instance.cli(*reflect)
    checks.append(
        (
            "an ordinary failure spends an attempt",
            all(j["attempts"] == 1 and j["error"] == "extractor_failed" for j in jobs(instance)),
        )
    )

    release(instance)
    mode.write_text("ok")
    result = instance.cli(*reflect)
    checks.append(
        (
            "jobs complete once the account works",
            result["completed"] == 2 and all(j["state"] == "completed" for j in jobs(instance)),
        )
    )

failures = [name for name, passed in checks if not passed]
print(json.dumps({"checks": len(checks), "failures": len(failures), "names": failures}))
sys.exit(1 if failures else 0)
