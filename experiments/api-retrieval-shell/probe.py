"""Synthetic retrieval diagnostics and a just-bash/browser + workerd probe.

Historical: it imports the Python implementation, retired in 0.4.0. Run it with
PYTHONPATH pointing at src/ of a 0.3.16 checkout (a3d84875), the pinned Nix
shell and externally verified dependencies.
No production data, credentials, network access from guests, or deployment.
"""

import argparse
import hashlib
import http.client
import json
import math
import os
from pathlib import Path
import shutil
import signal
import socket
import sqlite3
import statistics
import subprocess
import tempfile
import time

from matrix_memory.model import terms
from matrix_memory.store import Store

ROOT = Path(__file__).resolve().parent


def retrieval_probe(root):
    store = Store(root)
    binding = {
        "owner": "probe",
        "project": "synthetic",
        "machine": "local",
        "provider": "codex",
        "runtime": "local",
        "session": "diagnostic",
    }
    fixtures = {
        "path": "Inspect web/src/store.ts before making edits.",
        "camel": "The reconnectSession handler retries a socket.",
        "typo": "Always reconnect after a transient disconnection.",
        "semantic": "Activate immutable release artifacts after verification.",
        "hanzi": "发布流程必须先验证。",
        "identifier": "Failure ERR-2026-401 is retryable.",
    }
    for name, body in fixtures.items():
        observed = store.observe(
            binding,
            {
                "turn": name,
                "events": [{"id": name, "role": "user", "text": body}],
            },
        )
        store.put(
            binding,
            {
                "operation": name,
                "scope": "project",
                "topic": name,
                "kind": "procedure",
                "title": f"Fixture {name}",
                "body": body,
                "expected_revision": 0,
                "sources": [{"event": observed["events"][0], "quote": body}],
            },
        )
    cases = {
        "full_path": ("web/src/store.ts", ["path"]),
        "basename": ("store.ts", []),
        "camel_exact": ("reconnectSession", ["camel"]),
        "camel_component": ("session", []),
        "ordinary_word_exact": ("reconnect", ["typo"]),
        "ordinary_word_typo": ("reconect", []),
        "english_paraphrase": ("deployment safeguards", []),
        "chinese_for_english": ("上线前要做什么", []),
        "cjk_bigram": ("发布", ["hanzi"]),
        "cjk_single_character": ("发", []),
        "identifier_exact": ("ERR-2026-401", ["identifier"]),
        "identifier_near_miss": ("ERR-2026-402", []),
        "punctuation": ("???", sorted(fixtures)),
        "kana": ("メモリ", sorted(fixtures)),
        "empty": ("", sorted(fixtures)),
    }
    results = {}
    for name, (query, expected) in cases.items():
        found = store.search(binding, query)
        topics = sorted(record["topic"] for record in found["results"])
        assert topics == expected, (name, topics, expected)
        results[name] = {"query": query, "terms": terms(query), "returned_topics": topics}
    assert store.search({**binding, "project": "other"}, "???")["results"] == []
    # Show why replacing every tokenizer with SQLite's trigram is insufficient.
    with sqlite3.connect(":memory:") as db:
        db.execute("CREATE VIRTUAL TABLE notes USING fts5(body, tokenize='trigram')")
        db.executemany("INSERT INTO notes(body) VALUES (?)", [(b,) for b in fixtures.values()])
        trigram = {
            query: len(
                db.execute("SELECT body FROM notes WHERE notes MATCH ?", (query,)).fetchall()
            )
            for query in ('"store.ts"', "reconect", "发布", "发布流")
        }
    assert list(trigram.values()) == [1, 0, 0, 1], trigram
    return {
        "policy": "scoped-lexical-v1",
        "fixtures": fixtures,
        "cases": results,
        "foreign_project_empty": True,
        "sqlite_version": sqlite3.sqlite_version,
        "sqlite_trigram_match_counts": trigram,
    }


def shell_probe(args, root):
    for filename in ("runner.capnp", "harness.js"):
        shutil.copyfile(ROOT / filename, root / filename)
    shutil.copyfile(args.just_bash, root / "just-bash.js")
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sock.listen()
    port = sock.getsockname()[1]
    log = (root / "workerd.log").open("w")
    process = subprocess.Popen(
        [
            str(args.workerd),
            "serve",
            "--experimental",
            str(root / "runner.capnp"),
            f"--socket-fd=http={sock.fileno()}",
        ],
        pass_fds=(sock.fileno(),),
        stdout=log,
        stderr=log,
        start_new_session=True,
        cwd=root,
        env={k: v for k, v in os.environ.items() if k.startswith("NIX_LD")},
    )
    sock.close()

    def invoke(source, timeout=3, language="ts", with_shell=True):
        started = time.perf_counter()
        compiled = subprocess.run(
            [
                str(args.esbuild),
                f"--loader={language}",
                "--format=esm",
                "--target=es2022",
            ],
            input=source,
            capture_output=True,
            text=True,
            check=True,
            timeout=5,
        )
        transform_ms = (time.perf_counter() - started) * 1000
        connection = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
        started = time.perf_counter()
        try:
            connection.request(
                "POST",
                "/",
                json.dumps({"code": compiled.stdout, "withShell": with_shell}),
                {"Content-Type": "application/json"},
            )
            response = connection.getresponse()
            outcome = {
                "http_status": response.status,
                "body": json.loads(response.read()),
                "request_ms": round((time.perf_counter() - started) * 1000, 3),
                "transform_ms": round(transform_ms, 3),
            }
            assert response.status == 200, outcome
            return outcome
        finally:
            connection.close()

    cases = {
        "jq_from_ts_rpc": """export default async ({memory, shell}) => {
          const data: any = await memory.search({query: "release"});
          return shell.run({script: "jq -c '[.results[] | {id, revision}]'",
                            stdin: JSON.stringify(data)});
        }""",
        "shell_cli_rpc": """export default async ({shell}) =>
          shell.run({script: "set -o pipefail; matrix search release | jq -r '.results[].id' | sort"});""",
        "rg_pipeline": """export default ({shell}) =>
          shell.run({script: "rg alpha /scratch/seed.txt | sort | uniq -c"});""",
        "stdin_is_data": """export default async ({shell}) => {
          const result = await shell.run({script: "cat > /scratch/input; cat /scratch/input",
            stdin: "$(touch /scratch/injected); 发布流程"});
          const check = await shell.run({script: "test ! -e /scratch/injected"});
          return {result, check};
        }""",
        "argv_is_data": """export default ({shell}) =>
          shell.run({script: "printf", args: ["%s", "$(touch /scratch/injected)"]});""",
        "pipefail": """export default ({shell}) =>
          shell.run({script: "set -o pipefail; false | cat"});""",
        "grep_no_match": """export default ({shell}) =>
          shell.run({script: "rg nonexistent /scratch/seed.txt"});""",
        "host_fs_absent": """export default ({shell}) =>
          shell.run({script: "cat /etc/passwd"});""",
        "network_unavailable": """export default ({shell}) =>
          shell.run({script: "curl http://127.0.0.1:9"});""",
        "gzip_unavailable": """export default ({shell}) =>
          shell.run({script: "gzip -c /scratch/seed.txt"});""",
        "scratch_write": """export default ({shell}) =>
          shell.run({script: "echo marker > /scratch/marker && test -e /scratch/marker"});""",
        "scratch_fresh_next_execution": """export default ({shell}) =>
          shell.run({script: "test ! -e /scratch/marker"});""",
        "loop_budget": """export default ({shell}) =>
          shell.run({script: "while true; do :; done"});""",
    }
    report = {"cases": {}}
    try:
        for name, source in cases.items():
            report["cases"][name] = invoke(source)
        results = {name: value["body"]["result"] for name, value in report["cases"].items()}
        assert json.loads(results["jq_from_ts_rpc"]["stdout"]) == [
            {"id": "demo-release", "revision": 1},
            {"id": "demo-gate", "revision": 2},
        ]
        assert results["shell_cli_rpc"]["stdout"] == "demo-gate\ndemo-release\n"
        assert "2 alpha" in results["rg_pipeline"]["stdout"]
        assert (
            results["stdin_is_data"]["result"]["stdout"] == "$(touch /scratch/injected); 发布流程"
        )
        assert results["stdin_is_data"]["check"]["exitCode"] == 0
        assert results["argv_is_data"]["stdout"] == "$(touch /scratch/injected)"
        for name in (
            "pipefail",
            "grep_no_match",
            "host_fs_absent",
            "network_unavailable",
            "gzip_unavailable",
            "loop_budget",
        ):
            assert results[name]["exitCode"] != 0, (name, results[name])
        assert results["pipefail"]["exitCode"] == 1
        assert results["grep_no_match"]["exitCode"] == 1
        assert results["scratch_write"]["exitCode"] == 0
        assert results["scratch_fresh_next_execution"]["exitCode"] == 0
        assert results["loop_budget"]["exitCode"] == 126
        assert "too many commands" in results["loop_budget"]["stderr"]
        # A paired pure-JS baseline, with identical mock data and a fresh Worker.
        pure = """export default async ({memory}) => {
          const {results} = await memory.search({query: "release"});
          return results.map(({id, revision}) => ({id, revision}));
        }"""
        timing = {"pure_js_no_shell_bundle": [], "pure_js_lazy_shell_bundle": [], "ts_plus_jq": []}
        for _ in range(20):
            for name, source, with_shell in (
                ("pure_js_no_shell_bundle", pure, False),
                ("pure_js_lazy_shell_bundle", pure, True),
                ("ts_plus_jq", cases["jq_from_ts_rpc"], True),
            ):
                timing[name].append(invoke(source, with_shell=with_shell)["request_ms"])
        report["warm_process_raw_request_ms"] = timing
        report["warm_process_fresh_isolate_20"] = {
            name: {
                "p50_ms": statistics.median(values),
                "p95_ms": sorted(values)[math.ceil(len(values) * 0.95) - 1],
            }
            for name, values in timing.items()
        }
        report["rss_after_warm_requests"] = [
            line.strip()
            for line in Path(f"/proc/{process.pid}/status").read_text().splitlines()
            if line.startswith(("VmRSS:", "VmHWM:"))
        ]
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGKILL)
        process.wait(timeout=5)
        log.close()
        report["worker_log"] = (root / "workerd.log").read_text()[-4096:]
        args.output.write_text(json.dumps({"shell_partial": report}, indent=2) + "\n")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--workerd", type=Path, required=True)
    parser.add_argument("--esbuild", type=Path, required=True)
    parser.add_argument("--just-bash", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    for name in ("workerd", "esbuild", "just_bash"):
        setattr(args, name, getattr(args, name).resolve(strict=True))
    args.output = args.output.resolve()
    args.output.parent.mkdir(parents=True, exist_ok=True)
    report = {
        "synthetic": True,
        "workerd_version": "1.20261005.1",
        "esbuild_version": "0.28.2",
        "just_bash_version": "3.6.0",
        "sha256": {
            name: hashlib.sha256(getattr(args, name).read_bytes()).hexdigest()
            for name in ("workerd", "esbuild", "just_bash")
        },
    }
    expected_binaries = {
        "workerd": "a388ebe7e39a68f9ec15e8543a215fc45c45dcbd1411a5d0a3efb6365d100e73",
        "esbuild": "e1698a3d5c6c0798fee4fd3b5cc816651f460c63d390a7a26ea4beb0b1884100",
    }
    for name, expected in expected_binaries.items():
        if report["sha256"][name] != expected:
            raise ValueError(f"Unexpected {name} binary; audit and update the experiment pin")
    with tempfile.TemporaryDirectory(prefix="matrix-api-probe-") as directory:
        root = Path(directory)
        report["retrieval"] = retrieval_probe(root / "memory")
        (root / "runtime").mkdir()
        report["shell"] = shell_probe(args, root / "runtime")
    args.output.write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    print(
        json.dumps(
            {
                "output": str(args.output),
                "retrieval_cases": len(report["retrieval"]["cases"]),
                "shell_cases": len(report["shell"]["cases"]),
                "timings": report["shell"]["warm_process_fresh_isolate_20"],
            },
            indent=2,
        )
    )


if __name__ == "__main__":
    main()
