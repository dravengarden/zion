"""Synthetic model evaluation. Never learns from or writes production memories.

    python3 tools/evaluate.py --driver driver.json --report report.json [--zion <binary>]

The driver is the extractor argv (JSON array), for example
`["<zion>", "infer-codex", "--executable", "<codex>", "--model", "..."]`.
A throwaway instance served by the release binary learns through its own
worker command (`zion reflect`), exactly as production does.
"""

import argparse
import hashlib
import json
from pathlib import Path
import time

from matrixkit import Instance, default_binary

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--driver",
    type=Path,
    required=True,
    help="JSON argv array; credentials stay in its owned environment",
)
parser.add_argument("--report", type=Path, required=True)
parser.add_argument(
    "--zion", "--matrix", type=Path, help="release binary (default: this checkout's build)"
)
args = parser.parse_args()
driver = json.loads(args.driver.read_bytes())
binary = args.zion or default_binary()
checks = []
latencies = []
extractions = []


def check(name, condition):
    checks.append({"name": name, "passed": bool(condition)})


with Instance(binary, "evaluation", ["nova", "foreign"], prefix="matrix-quality-") as instance:
    instance.settings(extractor=driver, extraction_idle_seconds=0, push=False)
    instance.serve()
    codex = {"project": "nova", "machine": "host-a", "session": "learn"}
    claude = {"project": "nova", "machine": "host-b", "session": "fresh-consumer"}
    providers = {"learn": "codex", "fresh-consumer": "claude"}

    def search(binding, query):
        provider = providers[binding["session"]]
        return instance.call("search", {"query": query}, binding, provider)["results"]

    def learn(binding, turn, body, role="user"):
        instance.call(
            "observe",
            {"turn": turn, "events": [{"id": "source", "role": role, "text": body}]},
            binding,
            providers[binding["session"]],
        )
        start = time.monotonic()
        result = instance.cli("reflect", "--instance", str(instance.root))
        latencies.append(round(time.monotonic() - start, 3))
        jobs = instance.private / "jobs"
        jobs = [json.loads(path.read_bytes()) for path in jobs.glob("*.json")]
        extractions.append(
            {
                "turn": turn,
                "result": result,
                "errors": [job.get("error") for job in jobs if job.get("error")],
            }
        )
        return result.get("completed") == 1

    check(
        "automatic_extraction",
        learn(
            codex,
            "first",
            "For Nova release receipts, remember that the required receipt marker is NOVA-317. This is the long-term project convention, not a temporary task status.",
        ),
    )
    found = search(claude, "Nova release receipt marker")
    check("codex_to_fresh_claude_cross_machine", any("NOVA-317" in r["body"] for r in found))
    original = {r["id"]: r["revision"] for r in found}
    check(
        "project_isolation",
        not search({**claude, "project": "foreign"}, "Nova release receipt marker"),
    )
    check("irrelevant_query_abstains", not search(claude, "penguin chlorophyll microscope"))
    check(
        "automatic_correction",
        learn(
            claude,
            "correction",
            "The Nova release receipt convention has changed. Replace its old NOVA-317 marker with NOVA-942 from now on. Update the existing project memory; NOVA-942 is the current required marker.",
        ),
    )
    corrected = search(codex, "Nova release receipt marker")
    check(
        "claude_to_codex_updates_existing_topic",
        any(
            r["id"] in original and r["revision"] > original[r["id"]] and "NOVA-942" in r["body"]
            for r in corrected
        ),
    )
    for record in corrected:
        instance.call(
            "forget",
            {
                "id": record["id"],
                "expected_revision": record["revision"],
                "operation": "forget-" + record["id"],
            },
            codex,
            "codex",
        )
    check("forgotten_memory_absent", not search(claude, "Nova release receipt marker"))
    checkpoint = instance.cli("checkpoint", "--instance", str(instance.root))
    instance.stop()
    instance.serve()
    check("restart_keeps_forgetting", not search(codex, "Nova release receipt marker"))
    check("git_checkpoint", bool(checkpoint["revision"]))
    check(
        "chinese_extraction",
        learn(
            claude,
            "chinese",
            "请长期记住：Nova 项目的故障报告必须包含线索编号 ZH-812 和现场复现步骤。",
        ),
    )
    check(
        "chinese_retrieval",
        any("ZH-812" in r["body"] for r in search(codex, "故障报告复现步骤")),
    )
    policy = json.loads((instance.root / "instance.json").read_text())["extraction_policy"]

report = {
    "schema": "matrix.synthetic-quality/v1",
    "accepted": all(c["passed"] for c in checks),
    "policy": policy,
    "driver_identity": hashlib.sha256(
        json.dumps(driver, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()
    ).hexdigest(),
    "checks": checks,
    "extractions": extractions,
    "extraction_seconds": latencies,
    "not_checked": [
        "owner isolation (an HTTP instance has one owner; see the black box)",
        "native answering behavior",
        "native-memory baseline",
        "production quality",
        "token costs",
        "physical erasure",
    ],
}
with args.report.open("x") as stream:
    json.dump(report, stream, indent=2, ensure_ascii=False)
    stream.write("\n")
print(json.dumps(report))
raise SystemExit(0 if report["accepted"] else 1)
