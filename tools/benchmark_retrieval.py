"""Equal-result, loopback MCP benchmark. No model/token-speed claims.

    python3 tools/benchmark_retrieval.py --output report.json [--zion <binary>]

A throwaway instance served by the release binary holds 128 synthetic
memories; each task searches three topics and gets the top record over MCP.
Corpus/setup and the first measured request are reported separately from warm
iterations. The legacy `search` + `code` program mode ended with the Python
release; use the four direct memory MCP tools instead.
"""

import argparse
import json
from pathlib import Path
import statistics
import subprocess
import time

from matrixkit import Instance, default_binary

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--output", type=Path, required=True)
parser.add_argument(
    "--zion", "--matrix", type=Path, help="release binary (default: this checkout's build)"
)
args = parser.parse_args()
binary = args.zion or default_binary()
version = json.loads(subprocess.check_output([str(binary), "version"]))["version"]


def canonical(value):
    return json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":")).encode()


with Instance(binary, "fixture", ["example-acceptance"], prefix="matrix-benchmark-") as instance:
    instance.serve()
    binding = {"project": "example-acceptance", "machine": "fixture", "session": "benchmark"}
    for index in range(128):
        topic = f"topic-{index}"
        body = (
            f"Receipt for {topic}. " + "Verified synthetic build details and applicability. " * 18
        )
        observation = instance.call(
            "observe",
            {"turn": topic, "learn": False, "events": [{"id": "u1", "role": "user", "text": body}]},
            binding,
            "claude",
        )
        instance.call(
            "put",
            {
                "operation": topic,
                "scope": "project",
                "topic": topic,
                "title": topic,
                "body": body,
                "expected_revision": 0,
                "sources": [{"event": observation["events"][0], "quote": body}],
            },
            binding,
            "claude",
        )
    headers = {"X-Matrix-Binding": json.dumps(binding)}
    calls, response_bytes, request_bytes = 0, 0, 0

    def call(name, arguments):
        global calls, response_bytes, request_bytes
        wire = canonical(
            {
                "jsonrpc": "2.0",
                "id": calls + 1,
                "method": "tools/call",
                "params": {"name": name, "arguments": arguments},
            }
        )
        status, raw = instance.post("/mcp", wire, "claude", headers)
        calls += 1
        response_bytes += len(raw)
        request_bytes += len(wire)
        result = json.loads(raw)["result"]
        assert status == 200 and not result["isError"], result
        return json.loads(result["content"][0]["text"])

    queries = ["topic-1", "topic-51", "topic-101"]
    expected = []
    for query in queries:
        top = instance.call("search", {"query": query}, binding, "claude")["results"][0]
        expected.append({"id": top["id"], "body": top["body"][:120]})
    # A fresh server: the first measured task also builds the search index.
    instance.stop()
    instance.serve()
    timings = []
    for _ in range(21):
        started = time.perf_counter()
        value = []
        for query in queries:
            found = call("memory_search", {"query": query})
            record = call("memory_get", {"id": found["hits"][0]["ref"]["id"]})
            value.append({"id": record["id"], "body": record["body"][:120]})
        timings.append((time.perf_counter() - started) * 1000)
        assert value == expected, (value, expected)

report = {
    "schema": "matrix.retrieval-benchmark/v1",
    "version": version,
    "mode": "sequential",
    "corpus": 128,
    "iterations": 21,
    "equal_result": True,
    "first_ms": round(timings[0], 3),
    "warm_p50_ms": round(statistics.median(timings[1:]), 3),
    "warm_p95_ms": round(sorted(timings[1:])[18], 3),
    "calls_per_task": calls / 21,
    "response_bytes_per_task": response_bytes / 21,
    "request_bytes_per_task": request_bytes / 21,
    "limits": "Synthetic loopback; no model, WAN, concurrency or token-cost measurement.",
}
args.output.write_bytes(canonical(report) + b"\n")
print(json.dumps(report, indent=2))
