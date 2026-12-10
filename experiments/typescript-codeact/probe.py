"""Disposable workerd capability probe using synthetic data and bounded waits."""

import argparse
import http.client
import json
import os
from pathlib import Path
import signal
import socket
import statistics
import subprocess
import time

ROOT = Path(__file__).resolve().parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--workerd", type=Path, required=True)
parser.add_argument("--esbuild", type=Path, required=True)
parser.add_argument("--output", type=Path, required=True)
args = parser.parse_args()
args.workerd = args.workerd.resolve(strict=True)
args.esbuild = args.esbuild.resolve(strict=True)
args.output = args.output.resolve()
args.output.parent.mkdir(parents=True, exist_ok=True)


def compile_source(code, language="ts"):
    start = time.perf_counter()
    result = subprocess.run(
        [str(args.esbuild), f"--loader={language}", "--format=esm", "--target=es2022"],
        input=code,
        text=True,
        capture_output=True,
        check=True,
        timeout=5,
    )
    return result.stdout, (time.perf_counter() - start) * 1000


def start_worker():
    sock = socket.socket()
    sock.bind(("127.0.0.1", 0))
    sock.listen()
    port = sock.getsockname()[1]
    log = args.output.with_suffix(".log").open("a")
    start = time.perf_counter()
    process = subprocess.Popen(
        [
            str(args.workerd),
            "serve",
            "--experimental",
            str(ROOT / "runner.capnp"),
            f"--socket-fd=http={sock.fileno()}",
        ],
        pass_fds=(sock.fileno(),),
        stdout=log,
        stderr=log,
        start_new_session=True,
        cwd=ROOT,
        env={k: v for k, v in os.environ.items() if k.startswith("NIX_LD")},
    )
    sock.close()
    return process, port, log, start


def stop_worker(process, log):
    if process.poll() is None:
        os.killpg(process.pid, signal.SIGKILL)
    process.wait(timeout=5)
    log.close()


def invoke(port, code, timeout=2):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=timeout)
    start = time.perf_counter()
    try:
        connection.request(
            "POST", "/", json.dumps({"code": code}), {"Content-Type": "application/json"}
        )
        response = connection.getresponse()
        result = json.loads(response.read())
        return {
            "status": response.status,
            "body": result,
            "elapsed_ms": round((time.perf_counter() - start) * 1000, 3),
        }
    finally:
        connection.close()


typescript = """
interface Memory {search(args: {query: string}): Promise<{results: Note[]}>}
interface Note {id: string; revision: number; body: string}
enum Kind { Release = 'release', Verify = 'verification' }
export default async function run(memory: Memory): Promise<Partial<Note>[]> {
  const groups = await Promise.all([Kind.Release, Kind.Verify].map(query => memory.search({query})));
  const unique = new Map<string, Note>();
  for (const note of groups.flatMap(group => group.results)) unique.set(note.id, note);
  return [...unique.values()].map(({id, revision, body}) => ({id, revision, body: body.slice(0, 40)}));
}
"""
javascript, transpile_ms = compile_source(typescript)
report = {
    "synthetic": True,
    "transpile_once_ms": round(transpile_ms, 3),
    "cases": {},
}
process, port, log, start = start_worker()
try:
    first = invoke(port, javascript, timeout=5)
    report["cold_start_plus_request_ms"] = round((time.perf_counter() - start) * 1000, 3)
    report["cases"]["typescript_rpc"] = first
    assert first["status"] == 200, first
    assert first["body"]["result"] == [{"id": "demo-1", "revision": 1, "body": "synthetic memory"}]
    timings = [invoke(port, javascript)["elapsed_ms"] for _ in range(30)]
    report["warm_fresh_isolate_30"] = {
        "p50_ms": statistics.median(timings),
        "p95_ms": sorted(timings)[28],
    }
    report["rss_after_warm_requests"] = [
        line.strip()
        for line in Path(f"/proc/{process.pid}/status").read_text().splitlines()
        if line.startswith(("VmRSS:", "VmHWM:"))
    ]
    cases = {
        "global_interfaces": "export default () => ({process: typeof process, Deno: typeof Deno, require: typeof require})",
        "network_blocked": 'export default async () => {try {await fetch("http://127.0.0.1:9");return "unexpected"} catch(e) {return String(e)}}',
        "module_blocked": 'import fs from "node:fs"; export default () => fs.readFileSync("/does-not-exist")',
        "globals_first_run": "export default () => {globalThis.probeState = 42;return globalThis.probeState}",
        "globals_second_run": "export default () => typeof globalThis.probeState",
        "soft_timeout": 'export default async () => {await new Promise(r => setTimeout(r, 100));return "done"}',
        "raw_typescript_rejected": typescript,
        "rpc_limit_not_enforced": 'export default async memory => (await Promise.all(Array.from({length: 9}, () => memory.search({query: "demo"})))).length',
    }
    for name, code in cases.items():
        report["cases"][name] = invoke(port, code)
    assert report["cases"]["global_interfaces"]["body"]["result"] == {
        "process": "undefined",
        "Deno": "undefined",
        "require": "undefined",
    }
    assert "not permitted" in report["cases"]["network_blocked"]["body"]["result"]
    assert report["cases"]["module_blocked"]["status"] == 400
    assert report["cases"]["globals_second_run"]["body"]["result"] == "undefined"
    assert report["cases"]["raw_typescript_rejected"]["status"] == 400

    # The execution policy accepts plain JS and erases TS types without checking
    # them. These fixtures use correct runtime arguments despite a bad annotation.
    plain_js = """
export default async function run(memory) {
  const response = await memory.search({query: "release"});
  return response.results.map(note => note.body);
}
"""
    loose_ts = """
export default async function run(memory) {
  const query: number = "release";
  const response: any = await memory.search({query});
  return response.results.map(note => note.body);
}
"""
    report["language_policy"] = {}
    for name, source, language in [
        ("plain_js_in_ts_mode", plain_js, "ts"),
        ("plain_js_in_js_mode", plain_js, "js"),
        ("loose_ts_with_type_errors", loose_ts, "ts"),
    ]:
        compiled, elapsed = compile_source(source, language)
        outcome = invoke(port, compiled)
        outcome["transform_ms"] = round(elapsed, 3)
        assert outcome["status"] == 200, outcome
        assert outcome["body"]["result"] == ["synthetic memory"], outcome
        report["language_policy"][name] = outcome
    try:
        compile_source("export default async function run( {", "ts")
    except subprocess.CalledProcessError:
        report["language_policy"]["invalid_syntax"] = "rejected_before_execution"
    else:
        raise AssertionError("Invalid syntax was accepted")
finally:
    stop_worker(process, log)

# A process per non-terminating case, with a parent HTTP timeout and forced kill.
# Never rely on the guest's timer or advertised cpuMs for the experiment's bound.
for name, code in {
    "synchronous_loop": "export default () => {while(true) {}}",
    "microtask_loop": "export default async () => {while(true) {await Promise.resolve()}}",
}.items():
    process, port, log, _ = start_worker()
    try:
        invoke(port, 'export default () => "ready"', timeout=5)
        start = time.perf_counter()
        try:
            result = invoke(port, code, timeout=0.5)
        except TimeoutError:
            result = {
                "outcome": "parent_timeout",
                "process_alive_before_kill": process.poll() is None,
            }
        result["elapsed_ms"] = round((time.perf_counter() - start) * 1000, 3)
        report["cases"][name] = result
    finally:
        stop_worker(process, log)

args.output.write_text(json.dumps(report, indent=2) + "\n")
print(json.dumps(report, indent=2))
