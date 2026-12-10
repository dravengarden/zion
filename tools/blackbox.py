"""Black-box acceptance of the Rust binary against the Python reference.

    python3 tools/blackbox.py --golden fixtures/blackbox --zion <binary>
    python3 tools/blackbox.py --python <matrix.pyz> --zion <binary> [--record <dir>]

The reference is either a live Python release or its golden transcript:
the synthetic initialized base instance plus every reference response and
the resulting instance files. The public fixture was regenerated from 0.3.16
with generic runtime and acceptance-cohort labels. One instance is copied
for each implementation. Every scenario step goes to both (HTTP, MCP and CLI);
responses and the resulting instance files are compared after normalizing what
legitimately differs between two runs: timestamps, dates, random request ids,
signed snapshot tokens, latencies, product versions and local paths. Learning
and consolidation run through a deterministic fake extractor. Intentional
differences are listed in EXPECTED and the separate mcp-v2.json contract.
New memory IDs are translated from the reference digest for the short-ID
contract. Zion branding is translated only at the changed response fields;
the checked-in synthetic Python transcript and MCP v2 contract stay fixed
during replay. Recording requires a fresh reference with generic identity
defaults, not a private instance.
"""

import argparse
import atexit
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tarfile
import tempfile
import time
import urllib.request
import urllib.error

parser = argparse.ArgumentParser(description=__doc__)
reference = parser.add_mutually_exclusive_group(required=True)
reference.add_argument("--python", help="a Python release (matrix.pyz) served live")
reference.add_argument("--golden", type=Path, help="a transcript recorded with --record")
parser.add_argument("--record", type=Path, help="write the live Python transcript here")
parser.add_argument("--zion", "--matrix", "--rust", required=True)
parser.add_argument("--keep", action="store_true")
parser.add_argument(
    "--base", type=Path, help="copy this instance (read only) instead of initializing one"
)
parser.add_argument("--show", default="", help="print responses of steps with this name prefix")
args = parser.parse_args()
# All recordings and work copies are private until explicitly reviewed.
os.umask(0o077)
if args.record and (not args.python or args.base):
    # A copied production instance must never land in a fixture.
    parser.error("--record needs --python and a freshly initialized instance")
python_release = Path(args.python).resolve() if args.python else None
golden = None
if args.golden:
    golden = json.loads((args.golden / "transcript.json").read_text())
    if golden["codeact"] or args.base:
        parser.error("golden replay requires a transcript without retired program execution")
    golden = golden["steps"]
v2 = json.loads((Path(__file__).resolve().parents[1] / "fixtures/blackbox/mcp-v2.json").read_text())
recorded = []
work = Path(tempfile.mkdtemp(prefix="zion-blackbox-"))
processes = []


@atexit.register
def cleanup():
    for process in processes:
        if process.poll() is None:
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
    if not args.keep:
        shutil.rmtree(work, ignore_errors=True)


failures = []
checks = 0
# Intentional differences of the Rust release.
EXPECTED = {
    # The bounded Python retrieval language was retired with the interpreter.
    "search-legacy-code",
    # 0.4.2: a new explicit fact whose excerpts do not state it ("Written over
    # MCP." citing "Second line") is stored as a candidate, so the counts and
    # the files that record it differ too.
    "mcp-put",
    "status-cli",
    "report-cli",
    "file journal/000000000011-173045143de289f8cd7e32d96854dc1c229c7b0f5cb20954a5e86b194a1d569e.json",
    "file memories/07871dd6ecb17ef00187749aac289b60.md",
    # 0.4.11: an extraction write fingerprints its request, which names the
    # extraction policy; evidence-deltas-v4 changes the fingerprint of the two
    # extraction entries. Their keys (owner, provider, operation) are unchanged.
    "file journal/000000000012-99140a4a9a946b036933bfb97ef8a4912641bfbf7190e80409dfede1748df847.json",
    "file journal/000000000013-3fc3e4dd8c320eddc1dfd30b04ab7eb5f9a97e28779e8e15b63e5ece3c094e43.json",
    # 0.4.12: consolidation also condenses dated records; its result and state
    # carry a `condensed` entry (empty for this fixture).
    "consolidate-dry-run",
    "consolidate",
    "file .matrix/consolidation.json",
    # 0.4.17: metrics report totals include lock_wait_ms, refresh_ms, and
    # search_ms timing breakdowns (and get records citations).
    "report",
}


def python_command(*rest):
    if python_release.suffix == ".pyz":
        return [sys.executable, str(python_release), *rest]
    return [sys.executable, "-m", "matrix_memory", *rest]


def python_env():
    env = dict(os.environ)
    if python_release.suffix != ".pyz":
        env["PYTHONPATH"] = str(python_release)
    return env


TIME = re.compile(r"\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:\+00:00|Z)?")
DATE = re.compile(r"\b\d{4}-\d{2}-\d{2}\b")
FALSE = shutil.which("false")
PATHS = [(str(work), "<work>"), (sys.executable, "<python>"), (FALSE, "<false>")]


def scrub(value):
    """Replace this run's local paths, which a transcript must not depend on."""
    if isinstance(value, dict):
        return {k: scrub(v) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [scrub(v) for v in value]
    if isinstance(value, str):
        for path, name in PATHS:
            value = value.replace(path, name)
    return value


def recording_value(value, key=None):
    """Persist no ephemeral signed cursor/snapshot or local recording paths."""
    if isinstance(value, dict):
        return {k: recording_value(v, k) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        return [recording_value(v, key) for v in value]
    if isinstance(value, str) and key in ("snapshot", "cursor") and value:
        return "<ephemeral>"
    return scrub(value)


def reference_value(name, live):
    """The reference side of one step: recorded, or live and maybe recorded."""
    if golden is not None:
        recorded_name, value = golden.pop(0)
        if recorded_name != name:
            raise SystemExit(f"golden transcript expected {recorded_name}, scenario ran {name}")
        return value
    value = live()
    recorded.append([name, recording_value(value)])
    return value


HEX32 = re.compile(r"^[a-f0-9]{32}$")
CROCKFORD = "0123456789abcdefghjkmnpqrstvwxyz"
CONTEXT_REF = re.compile(r"(?m)^\[([a-f0-9]{32})(?=@\d+\])")
base_ids = set()
memory_ids = {}
fingerprints = {}


def remember_memory_ids(value):
    """Predict new IDs from Python's digest, never from Rust's responses.

    Existing records in the starting journal must keep their original ID.
    Only records and committed receipts (not missing read refs) introduce
    new identities. The scenario has no 40-bit collisions; salted probing
    is exercised separately by the Rust tests.
    """
    if isinstance(value, dict):
        identifier = value.get("id")
        if (
            "revision" in value
            and "state" in value
            and isinstance(identifier, str)
            and HEX32.fullmatch(identifier)
            and identifier not in base_ids
            and identifier not in memory_ids
        ):
            bits = int(identifier[:10], 16)
            short = "mem-" + "".join(CROCKFORD[(bits >> shift) & 31] for shift in range(35, -1, -5))
            if short in memory_ids.values():
                raise AssertionError("short-ID collision in the reference scenario")
            memory_ids[identifier] = short
        for child in value.values():
            remember_memory_ids(child)
    elif isinstance(value, (list, tuple)):
        for child in value:
            remember_memory_ids(child)


def translate_memory_ids(value, key=None):
    """Translate only known new reference IDs and their derived fingerprints."""
    if isinstance(value, dict):
        translated = {k: translate_memory_ids(v, k) for k, v in value.items()}
        if "citations" in value and "bytes" in value and isinstance(value.get("text"), str):
            old = value["text"]
            translated["text"] = CONTEXT_REF.sub(lambda m: "[" + memory_ids.get(m[1], m[1]), old)
            translated["bytes"] = (
                value["bytes"] + len(translated["text"].encode()) - len(old.encode())
            )
        return translated
    if isinstance(value, (list, tuple)):
        return [translate_memory_ids(v, key) for v in value]
    if isinstance(value, str):
        if key in ("id", "ids", "merged_into"):
            return memory_ids.get(value, value)
        if key == "fingerprint":
            return fingerprints.get(value, value)
        if key == "text" and value.startswith("{"):
            # Tool text duplicates structuredContent. Keep comparing both.
            try:
                return json.dumps(translate_memory_ids(json.loads(value)), ensure_ascii=False)
            except ValueError:
                pass
    return value


def translate_surface_branding(name, expected):
    """Translate the reference's known public branding fields, never evidence.

    This runs after the ID translation has copied the reference response.
    Do not globally replace "Matrix" in text or normalize the observed side:
    body, source, journal, digest and schema comparisons must remain exact.
    """
    if name in ("no-auth", "bad-token"):
        body = expected[1]
        if body["message"] == "Matrix authentication required":
            body["message"] = "Zion authentication required"
    elif name in ("context-1", "context-repeat", "context-reset", "context-browse"):
        body = expected[1]
        text = body["text"]
        if text.startswith("Matrix memory is fallible historical evidence, "):
            body["text"] = "Zion" + text.removeprefix("Matrix")
            body["bytes"] += len(body["text"].encode()) - len(text.encode())
    elif name in ("mcp-initialize", "mcp-initialize-modern"):
        info = expected[1]["result"]["serverInfo"]
        if info["name"] == "matrix-memory":
            info["name"] = "zion-memory"
    elif name in ("mcp-discover", "mcp-search-modern"):
        info = expected[1]["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]
        if info["name"] == "matrix-memory":
            info["name"] = "zion-memory"
    elif name == "mcp-resources":
        error = expected[1]["error"]
        if error["message"] == "Unknown Matrix resource":
            error["message"] = "Unknown Zion resource"
    return expected


def digest(value):
    canonical = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(canonical.encode()).hexdigest()


def normalize(value, key=None):
    if isinstance(value, dict):
        # A metrics event's id is a random sample identity.
        sample = "action" in value and "binding_key" in value
        return {
            k: "<sample>" if sample and k == "id" else normalize(v, k) for k, v in value.items()
        }
    if isinstance(value, (list, tuple)):
        return [normalize(v, key) for v in value]
    if isinstance(value, str):
        if key == "text" and value.startswith("{"):
            try:
                return normalize(json.loads(value))
            except ValueError:
                pass
        if key in ("requestId", "request_id"):
            return "<request>"
        if key in ("snapshot", "cursor") and value:
            return "<token>"
        if key in ("version", "product_version"):
            return "<version>"
        if key in ("protocolVersion", "supportedVersions", "requested", "supported"):
            return value
        if key == "extraction_policy" or (key == "policy" and value.startswith("evidence-deltas-")):
            # The extraction policy advances with the prompt; records keep theirs.
            return "<extraction-policy>"
        if key == "generation":
            return "<generation>"
        if key == "revision" and re.fullmatch(r"[a-f0-9]{40}", value):
            return "<commit>"
        return DATE.sub("<date>", TIME.sub("<time>", scrub(value)))
    if (
        isinstance(value, (int, float))
        and not isinstance(value, bool)
        and key
        in (
            "elapsedMs",
            "compileMs",
            "elapsed_ms",
            "queue_ms",
            "oldest_pending_seconds",
            "p50",
            "p95",
        )
    ):
        return "<duration>"
    # Responses carrying a snapshot token embed a float expiry whose shortest
    # spelling varies in length from run to run, Python against itself too.
    if key == "output_bytes":
        return "<bytes>"
    return value


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def start(command, env=None):
    process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, env=env)
    processes.append(process)
    return process


def wait_ready(port):
    deadline = time.monotonic() + 15
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{port}/healthz", timeout=1) as response:
                if response.status == 200:
                    return
        except OSError:
            time.sleep(0.1)
    raise SystemExit(f"server on {port} did not start")


def request(port, method, path, body=None, headers=None):
    data = (
        None if body is None else (body if isinstance(body, bytes) else json.dumps(body).encode())
    )
    target = urllib.request.Request(
        f"http://127.0.0.1:{port}{path}", data=data, method=method, headers=headers or {}
    )
    try:
        with urllib.request.urlopen(target, timeout=60) as response:
            raw = response.read()
            status = response.status
    except urllib.error.HTTPError as error:
        raw, status = error.read(), error.code
    try:
        return status, json.loads(raw) if raw else None
    except ValueError:
        return status, {"raw": raw.decode(errors="replace")[:200]}


def difference(left, right, path="$"):
    if type(left) is not type(right):
        return path, left, right
    if isinstance(left, dict):
        for key in sorted(set(left) | set(right)):
            if key not in left or key not in right:
                return f"{path}.{key}", left.get(key, "<missing>"), right.get(key, "<missing>")
            found = difference(left[key], right[key], f"{path}.{key}")
            if found:
                return found
        return None
    if isinstance(left, list):
        if len(left) != len(right):
            return f"{path}.length", len(left), len(right)
        for index, (a, b) in enumerate(zip(left, right)):
            found = difference(a, b, f"{path}[{index}]")
            if found:
                return found
        return None
    return None if left == right else (path, left, right)


def compare(name, left, right):
    global checks
    checks += 1
    if args.show and name.startswith(args.show):
        print(f"SHOW {name}: {json.dumps(normalize(right), ensure_ascii=False)[:500]}")
    if name in v2["replacements"]:
        # Compare changed wire responses to the explicit new contract, not
        # an exemption that would accept arbitrary failures.
        if normalize(left) != normalize(right):
            print(f"intentional MCP v2 difference: {name}")
        left = v2["replacements"][name]
    if name == "tools-list":
        print("intentional MCP v2 difference: tools-list")
        # Full catalog and both protocol eras are checked below.
        left = v2["tool_names"]
        right = [tool["name"] for tool in right[1].get("result", {}).get("tools", [])]
    remember_memory_ids(left)
    left = translate_surface_branding(name, translate_memory_ids(left))
    if normalize(left) != normalize(right):
        if name in EXPECTED:
            print(f"expected difference: {name}")
            return
        failures.append(name)
        print(f"MISMATCH {name}")
        found = difference(normalize(left), normalize(right))
        if found:
            print(
                f"  at {found[0]}: python={json.dumps(found[1], ensure_ascii=False)[:600]} rust={json.dumps(found[2], ensure_ascii=False)[:600]}"
            )


# A deterministic extractor: proposes memories citing the observed events and
# merges every consolidation group, so both workers apply identical answers.
fake = work / "fake-extractor.py"
fake.write_text(
    """import json, sys
value = json.load(sys.stdin)
if "groups" in value:
    decisions = []
    for group in value["groups"]:
        members = [m["id"] for m in group["members"]]
        body = "\\n".join(m["body"] for m in group["members"])
        decisions.append({"group": group["group"], "action": "merge", "into": members[0],
            "merge": members, "kind": group["members"][0]["kind"], "state": "active",
            "title": group["members"][0]["title"], "body": body,
            "sources": list(range(min(2, len(group["sources"]))))})
    print(json.dumps({"groups": decisions, "_usage": {"input_tokens": 10, "output_tokens": 2}}))
    sys.exit(0)
memories = []
for index, event in enumerate(value["events"]):
    if event["role"] != "user":
        continue
    line = event["text"].splitlines()[0]
    memories.append({"scope": "project", "topic": "learned.topic-%d" % (index % 3), "kind": "fact",
        "title": "Learned " + line[:40], "body": "The user said: " + line,
        "expected_revision": 0, "state": "active",
        "sources": [{"event": event["id"], "quote": line[:60]}]})
    memories.append({"scope": "project", "topic": "learned.unverifiable", "kind": "fact",
        "title": "Bad", "body": "Unverifiable", "expected_revision": 0, "state": "active",
        "sources": [{"event": event["id"], "quote": "text that never occurred anywhere"}]})
print(json.dumps({"memories": memories[:12], "_usage": {"input_tokens": 100, "cached_input_tokens": 5, "output_tokens": 20}}))
"""
)

base = work / "base"
if golden is not None:
    with tarfile.open(args.golden / "base.tar.gz") as archive:
        archive.extractall(work, filter="data")
    # Client configurations name the instance directory of the recording run.
    for path in base.rglob("*"):
        if path.is_file() and not path.is_symlink() and b"<work>" in path.read_bytes():
            path.write_bytes(path.read_bytes().replace(b"<work>", str(work).encode()))
elif args.base:
    shutil.copytree(
        args.base,
        base,
        symlinks=True,
        ignore=shutil.ignore_patterns("*.lock", "metrics", "reports"),
    )
else:
    subprocess.run(
        python_command(
            "init",
            "--instance",
            str(base),
            "--owner",
            "alice",
            "--project",
            "example",
            "--project",
            "example-acceptance",
        ),
        check=True,
        env=python_env(),
        stdout=subprocess.DEVNULL,
    )
    # Never record random bearer credentials. These conspicuously fake strings
    # are valid only for servers created by this test.
    access_path = base / ".matrix" / "access.json"
    access = json.loads(access_path.read_text())
    for client in access["clients"]:
        provider = client["provider"]
        token = f"synthetic-fixture-credential-for-{provider}-only"
        client["token"] = token
        configuration = base / ".matrix" / f"{provider}.json"
        config = json.loads(configuration.read_text())
        config["token"] = token
        configuration.write_text(json.dumps(config, sort_keys=True, separators=(",", ":")))
    access_path.write_text(json.dumps(access, sort_keys=True, separators=(",", ":")))
if args.record:
    args.record.mkdir(parents=True, exist_ok=True)
    recording = work / "recording" / "base"
    shutil.copytree(base, recording, symlinks=True)
    for path in recording.rglob("*"):
        if path.is_file() and not path.is_symlink() and str(work).encode() in path.read_bytes():
            path.write_bytes(path.read_bytes().replace(str(work).encode(), b"<work>"))

    def synthetic_tarinfo(member):
        # No local uid/gid, user names, timestamps or extended tar metadata.
        if not (member.isfile() or member.isdir()):
            raise ValueError("fixture must contain only files and directories")
        member.uid = member.gid = member.mtime = 0
        member.uname = member.gname = ""
        member.mode = 0o700 if member.isdir() else 0o600
        member.pax_headers = {}
        return member

    with (args.record / "base.tar.gz").open("wb") as stream:
        with gzip.GzipFile(fileobj=stream, mode="wb", filename="", mtime=0) as compressed:
            with tarfile.open(fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT) as archive:
                archive.add(recording, arcname="base", filter=synthetic_tarinfo)
settings = json.loads((base / "instance.json").read_text())
settings["extractor"] = [sys.executable, str(fake)]
settings["push"] = False
(base / "instance.json").write_text(
    json.dumps(settings, sort_keys=True, separators=(",", ":")) + "\n"
)
clients = json.loads((base / ".matrix" / "access.json").read_text())["clients"]
tokens = {c["provider"]: c["token"] for c in clients}
projects = [p for p in settings.get("projects", []) if p != "*"] or ["example"]
# Seed from the authoritative journal, not the rebuildable projections.
for path in (base / "journal").glob("*.json"):
    entry = json.loads(path.read_text())
    for record in entry.get("records", [entry.get("record")]):
        base_ids.add(record["id"])
python_root, rust_root = work / "python", work / "rust"
shutil.copytree(base, rust_root)
ports = {"rust": free_port()}
servers = {
    "rust": start([args.zion, "serve", "--instance", str(rust_root), "--port", str(ports["rust"])]),
}
if golden is None:
    shutil.copytree(base, python_root)
    ports["python"] = free_port()
    servers["python"] = start(
        python_command("serve", "--instance", str(python_root), "--port", str(ports["python"])),
        python_env(),
    )
for port in ports.values():
    wait_ready(port)


def both(name, method, path, body=None, headers=None, provider="claude"):
    merged = {
        "Authorization": "Bearer " + tokens[provider],
        "Content-Type": "application/json",
        **(headers or {}),
    }
    left = reference_value(name, lambda: request(ports["python"], method, path, body, merged))
    rust_body = body
    if path in ("/v1/get", "/v1/read", "/v1/merge", "/v1/forget") or (
        path == "/mcp"
        and isinstance(body, dict)
        and body.get("params", {}).get("name") in ("memory_get", "memory_forget")
    ):
        rust_body = translate_memory_ids(body)
    if path in ("/v1/merge", "/v1/forget") and left[0] == 200 and rust_body != body:
        # These requests include memory IDs, so their fingerprints change by
        # definition. Check the new digest independently; operation keys
        # and all other fingerprints still compare exactly as before.
        client = next(c for c in clients if c["provider"] == provider)
        bound = {key: client[key] for key in ("owner", "provider", "runtime")}
        bound.update({key: body["binding"][key] for key in ("project", "machine", "session")})
        fingerprints[digest([bound, body["payload"]])] = digest([bound, rust_body["payload"]])
    right = request(ports["rust"], method, path, rust_body, merged)
    compare(name, left, right)
    return left[1]


binding = {"project": projects[0], "machine": "host-a", "session": "s-1"}
other = {
    "project": projects[1] if len(projects) > 1 else "example-acceptance",
    "machine": "host-b",
    "session": "s-2",
}


def call(name, action, payload, provider="claude", bound=binding):
    return both(
        name, "POST", "/v1/" + action, {"binding": bound, "payload": payload}, provider=provider
    )


# Transport and authentication.
both("healthz", "GET", "/healthz")
both("get-mcp", "GET", "/mcp")
both("unknown-get", "GET", "/nothing")
both("no-auth", "POST", "/v1/status", {"payload": {}}, headers={"Authorization": ""})
both(
    "bad-token",
    "POST",
    "/v1/status",
    {"payload": {}},
    headers={"Authorization": "Bearer " + "x" * 40},
)
both("bad-type", "POST", "/v1/status", b"{}", headers={"Content-Type": "text/plain"})
both("bad-json", "POST", "/v1/status", b"{nope")
both("bad-path", "POST", "/v2/status", {"payload": {}})
both("query-path", "POST", "/v1/status?x=1", {"payload": {}})
both(
    "foreign-origin",
    "POST",
    "/v1/status",
    {"payload": {}},
    headers={"Origin": "https://evil.example"},
)
both("status-client", "POST", "/v1/status", {"payload": {}})
both("unknown-action", "POST", "/v1/nothing", {"binding": binding, "payload": {}})
both("payload-not-object", "POST", "/v1/get", {"binding": binding, "payload": []})
both(
    "forbidden-project",
    "POST",
    "/v1/get",
    {"binding": {**binding, "project": "secret"}, "payload": {}},
)
both("checkpoint-non-admin", "POST", "/v1/checkpoint", {"payload": {}})

# Capture.
events = [
    {
        "id": "u1",
        "role": "user",
        "text": "Remember: the Builder build cache lives on ZFS at /var/cache/example.\nSecond line",
    },
    {"id": "a1", "role": "assistant", "text": "Understood, ZFS holds the build cache."},
    {
        "id": "t1",
        "role": "tool",
        "text": json.dumps(
            {"stdout": "Version v1.2.3 installed\ncache  hit   ratio 0.97", "code": 0}
        ),
    },
    {
        "id": "u2",
        "role": "user",
        "text": "Also, I prefer replies in Chinese. api_key=not-a-real-secret-123",
    },
]
observed = call("observe", "observe", {"turn": "turn-1", "events": events})
call("observe-repeat", "observe", {"turn": "turn-1", "events": events})
call("observe-conflict", "observe", {"turn": "turn-1", "events": events[:1]})
call(
    "observe-bad-role",
    "observe",
    {"turn": "turn-2", "events": [{"id": "x", "role": "system", "text": "hi"}]},
)
call("observe-duplicate", "observe", {"turn": "turn-3", "events": [events[0], events[0]]})
call(
    "observe-no-learn",
    "observe",
    {
        "turn": "turn-4",
        "events": [
            {"id": "u9", "role": "user", "text": "Just chatting about nothing in particular here."}
        ],
        "learn": False,
    },
)
call("observe-other", "observe", {"turn": "turn-5", "events": events[:2]}, bound=other)
obs = observed["observation"]

# Writes with evidence.
put = {
    "operation": "op-1",
    "scope": "project",
    "topic": "builder.cache.zfs",
    "kind": "fact",
    "title": "Builder build cache on ZFS",
    "body": "The Builder build cache lives on ZFS at /var/cache/example.",
    "expected_revision": 0,
    "sources": [{"event": obs + ":u1", "quote": "the Builder build cache lives on ZFS"}],
}
first = call("put", "put", put)
call("put-repeat", "put", put)
call("put-operation-conflict", "put", {**put, "body": "Different body"})
call("put-stale-revision", "put", {**put, "operation": "op-2"})
call(
    "put-normalized",
    "put",
    {
        **put,
        "operation": "op-3",
        "topic": "builder.cache.ratio",
        "title": "Cache ratio",
        "body": "Cache hit ratio is 0.97.",
        "sources": [{"event": obs + ":t1", "quote": "cache hit ratio 0.97"}],
    },
)
call(
    "put-json-escape",
    "put",
    {
        **put,
        "operation": "op-4",
        "topic": "builder.version",
        "title": "Version",
        "body": "v1.2.3 is installed.",
        "sources": [{"event": obs + ":t1", "quote": "Version v1.2.3 installed\\ncache"}],
    },
)
call(
    "put-preference-assistant",
    "put",
    {
        **put,
        "operation": "op-5",
        "topic": "reply.language",
        "kind": "preference",
        "title": "Chinese",
        "body": "Reply in Chinese.",
        "sources": [{"event": obs + ":a1", "quote": "ZFS holds the build cache"}],
    },
)
call(
    "put-preference",
    "put",
    {
        **put,
        "operation": "op-6",
        "topic": "reply.language",
        "kind": "preference",
        "scope": "user",
        "title": "Chinese",
        "body": "Reply in Chinese.",
        "sources": [{"event": obs + ":u2", "quote": "I prefer replies in Chinese."}],
    },
)
call(
    "put-secret-quote",
    "put",
    {
        **put,
        "operation": "op-7",
        "topic": "secret.thing",
        "title": "Secret",
        "body": "A secret.",
        "sources": [{"event": obs + ":u2", "quote": "api_key=not-a-real-secret-123"}],
    },
)
call(
    "put-missing-quote",
    "put",
    {
        **put,
        "operation": "op-8",
        "topic": "missing",
        "title": "Missing",
        "body": "Missing.",
        "sources": [{"event": obs + ":u1", "quote": "this was never said by anyone at all"}],
    },
)
call(
    "put-candidate-assistant",
    "put",
    {
        **put,
        "operation": "op-9",
        "topic": "assistant.claim",
        "title": "Claim",
        "body": "An assistant claim.",
        "state": "candidate",
        "sources": [{"event": obs + ":a1", "quote": "ZFS holds the build cache"}],
    },
)
call("put-bad-kind", "put", {**put, "operation": "op-10", "kind": "rumor"})
call(
    "put-expired",
    "put",
    {**put, "operation": "op-11", "topic": "expired", "expires_at": "2001-01-01T00:00:00+00:00"},
)
call(
    "put-operator-source",
    "put",
    {
        **put,
        "operation": "op-12",
        "topic": "operator.note",
        "title": "Note",
        "body": "Operator note.",
        "sources": [{"event": "operator", "quote": "Operator says so."}],
    },
    provider="operator",
)
call(
    "put-other-scope-evidence",
    "put",
    {
        **put,
        "operation": "op-13",
        "topic": "scoped",
        "sources": [{"event": obs + ":u1", "quote": "the Builder build cache lives on ZFS"}],
    },
    bound=other,
)
revision = call(
    "put-revision",
    "put",
    {
        **put,
        "operation": "op-14",
        "expected_revision": 1,
        "body": "The Builder build cache lives on ZFS at /var/cache/example (confirmed).",
        "sources": [{"event": obs + ":u1", "quote": "Second line"}],
    },
)
record_id = first["id"] if isinstance(first, dict) and "id" in first else None
call("get", "get", {"id": record_id})
call("get-missing", "get", {"id": "0" * 32})
call("get-other-scope", "get", {"id": record_id}, bound=other)

# Retrieval.
for index, query in enumerate(
    ["ZFS build cache", "Builder", "v1.2.3", "cache ratio", "ENOENT", "zfs cahce", "缓存"]
):
    call(f"search-{index}", "search", {"query": query, "limit": 5})
call("search-bad-limit", "search", {"query": "Builder", "limit": 99})
call("search-empty", "search", {"query": "   "})
call("search-legacy-code", "search", {"code": "return 1"})
call("context-1", "context", {"query": "Where is the Builder build cache?", "budget": 2000})
call("context-repeat", "context", {"query": "Where is the Builder build cache?", "budget": 2000})
call(
    "context-reset",
    "context",
    {"query": "Where is the Builder build cache?", "budget": 2000, "reset": True},
)
call("context-browse", "context", {"query": "", "budget": 600})
call("context-bad-budget", "context", {"query": "x", "budget": 10})
query = call("query", "query", {"query": "Builder cache", "limit": 3, "maxBytes": 2048})
call(
    "query-filters",
    "query",
    {"query": "cache", "filters": {"kinds": ["fact"], "scopes": ["project"]}},
)
call("query-bad-filter", "query", {"query": "cache", "filters": {"colors": ["red"]}})
call("query-exact", "query", {"query": "build cache", "mode": "exact"})
call("query-deep", "query", {"query": "build cache", "mode": "deep"})
refs = [
    {"id": record_id, "revision": 2},
    {"id": record_id, "revision": 1},
    {"id": "f" * 32, "revision": 1},
]
call("read", "read", {"refs": refs, "view": "evidence"})
call("read-small-budget", "read", {"refs": refs[:1], "maxBytes": 512})
call("read-bad-snapshot", "read", {"refs": refs[:1], "snapshot": "abc.def"})
listed = call("list", "list", {"limit": 2})
call("list-budget", "list", {"maxBytes": 512})
call("list-bad-cursor", "list", {"cursor": "bad"})

# Operator maintenance, forgetting and merging.
call("forget-stale", "forget", {"operation": "f-1", "id": record_id, "expected_revision": 1})
ratio = call("search-ratio", "search", {"query": "cache ratio", "limit": 1})
ratio_id = ratio["results"][0]["id"] if isinstance(ratio, dict) and ratio.get("results") else None
version = call("search-version", "search", {"query": "v1.2.3 installed", "limit": 1})
version_id = (
    version["results"][0]["id"] if isinstance(version, dict) and version.get("results") else None
)
call(
    "merge-non-admin",
    "merge",
    {
        "operation": "m-1",
        "into": {"id": ratio_id, "expected_revision": 1},
        "merged": [{"id": version_id, "expected_revision": 1}],
        "title": "M",
        "body": "Merged.",
        "sources": [{"event": obs + ":t1", "quote": "cache  hit   ratio 0.97"}],
    },
)
call(
    "merge",
    "merge",
    {
        "operation": "m-2",
        "into": {"id": ratio_id, "expected_revision": 1},
        "merged": [{"id": version_id, "expected_revision": 1}],
        "title": "Cache facts",
        "body": "Cache hit ratio is 0.97; v1.2.3 is installed.",
        "sources": [{"event": obs + ":t1", "quote": "cache  hit   ratio 0.97"}],
    },
    provider="operator",
)
call("forget", "forget", {"operation": "f-2", "id": record_id, "expected_revision": 2})
call("forget-repeat", "forget", {"operation": "f-2", "id": record_id, "expected_revision": 2})
call("put-after-forget", "put", {**put, "operation": "op-15", "expected_revision": 3})
call(
    "put-revoked-source",
    "put",
    {
        **put,
        "operation": "op-16",
        "topic": "builder.cache.again",
        "sources": [{"event": obs + ":u1", "quote": "the Builder build cache lives on ZFS"}],
    },
)
call(
    "put-restore",
    "put",
    {
        **put,
        "operation": "op-17",
        "expected_revision": 3,
        "restore": True,
        "sources": [{"event": obs + ":u1", "quote": "the Builder build cache lives on ZFS"}],
    },
    provider="operator",
)
call("receipt-unknown", "receipt", {"operation": "nothing"})
call("receipt-bad", "receipt", {"operation": "x", "extra": 1})
call("read-program-help", "read_program", {"help": "read"})
call("read-program-help-all", "read_program", {"help": "all"})
call("read-program-unconfigured", "read_program", {"code": "return 1"})
call("status-admin", "status", {}, provider="operator")
call("report", "report", {"days": 7}, provider="operator")
call("report-bad", "report", {"days": 99}, provider="operator")
call("feedback-bad", "feedback", {"request_id": "x", "verdict": "useful"}, provider="operator")

# MCP transport.
mcp_headers = {"X-Matrix-Binding": json.dumps(binding)}


def mcp(name, message, headers=None):
    return both(name, "POST", "/mcp", message, headers={**mcp_headers, **(headers or {})})


meta = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientCapabilities": {},
}
modern = {"MCP-Protocol-Version": "2026-07-28"}
mcp(
    "mcp-initialize",
    {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {"protocolVersion": "2025-06-18"},
    },
)
mcp(
    "mcp-initialize-modern",
    {
        "jsonrpc": "2.0",
        "id": 2,
        "method": "initialize",
        "params": {"protocolVersion": "2026-07-28"},
    },
)
mcp(
    "mcp-discover",
    {"jsonrpc": "2.0", "id": 3, "method": "server/discover", "params": {"_meta": meta}},
    {**modern, "Mcp-Method": "server/discover"},
)
mcp("tools-list", {"jsonrpc": "2.0", "id": 4, "method": "tools/list"})
mcp(
    "mcp-resources",
    {"jsonrpc": "2.0", "id": 5, "method": "resources/read", "params": {"uri": "matrix://sdk/v1"}},
)
mcp(
    "mcp-search",
    {
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {"name": "memory_search", "arguments": {"query": "cache"}},
    },
)
mcp(
    "mcp-search-modern",
    {
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": {"name": "memory_search", "arguments": {"query": "cache"}, "_meta": meta},
    },
    {**modern, "Mcp-Method": "tools/call", "Mcp-Name": "memory_search"},
)
mcp(
    "mcp-bad-name-header",
    {
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {"name": "memory_search", "arguments": {"query": "cache"}, "_meta": meta},
    },
    {**modern, "Mcp-Method": "tools/call", "Mcp-Name": "other"},
)
mcp(
    "mcp-get",
    {
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {"name": "memory_get", "arguments": {"id": ratio_id}},
    },
)
mcp(
    "mcp-put",
    {
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "memory_put",
            "arguments": {
                "topic": "mcp.note",
                "scope": "project",
                "kind": "fact",
                "title": "MCP note",
                "body": "Written over MCP.",
                "expected_revision": 0,
                "sources": [{"event": obs + ":u1", "quote": "Second line"}],
            },
        },
    },
)
mcp(
    "mcp-bad-arguments",
    {
        "jsonrpc": "2.0",
        "id": 11,
        "method": "tools/call",
        "params": {"name": "memory_get", "arguments": {"x": 1}},
    },
)
mcp(
    "mcp-unknown-tool",
    {"jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": {"name": "nope"}},
)
mcp(
    "mcp-receipt",
    {
        "jsonrpc": "2.0",
        "id": 13,
        "method": "tools/call",
        "params": {"name": "memory_receipt", "arguments": {"operation": "x"}},
    },
)
mcp("mcp-unsupported", {"jsonrpc": "2.0", "id": 14, "method": "prompts/list"})
mcp(
    "mcp-bad-version",
    {
        "jsonrpc": "2.0",
        "id": 15,
        "method": "ping",
        "params": {"_meta": {"io.modelcontextprotocol/protocolVersion": "1999-01-01"}},
    },
)
mcp(
    "mcp-notification",
    {"jsonrpc": "2.0", "method": "notifications/cancelled", "params": {"requestId": 99}},
)
mcp("mcp-bad-json", b"{oops")
mcp("mcp-no-id", {"jsonrpc": "2.0", "method": "ping"})


def check_v2_surface(record_id, ratio_id, version_id):
    """Read-only Rust probes supplement the unchanged storage/digest scenario."""

    legacy_memory_template = v2["memory_template"]
    memory_template = "zion://" + legacy_memory_template.removeprefix("matrix://")

    def check(name, condition):
        global checks
        checks += 1
        if not condition:
            raise AssertionError(name)

    def message(method, params=None, modern=False, rid=101):
        params = dict(params or {})
        if modern:
            params["_meta"] = meta
        return {"jsonrpc": "2.0", "id": rid, "method": method, "params": params}

    def send(msg, path=None, provider="claude", bound=binding, status=200, protocol=None):
        headers = {
            "Authorization": "Bearer " + tokens[provider],
            "Content-Type": "application/json",
            # The reference replay above exercises the old header.
            "X-Zion-Binding": json.dumps(bound),
        }
        if protocol:
            headers["Mcp-Protocol-Version"] = protocol
        if (
            msg.get("params", {}).get("_meta", {}).get("io.modelcontextprotocol/protocolVersion")
            == v2["modern_version"]
        ):
            headers.update(
                {"MCP-Protocol-Version": v2["modern_version"], "Mcp-Method": msg["method"]}
            )
            if msg["method"] == "tools/call":
                headers["Mcp-Name"] = msg["params"]["name"]
            elif msg["method"] == "resources/read":
                headers["Mcp-Name"] = msg["params"]["uri"]
        observed, body = request(ports["rust"], "POST", path or v2["primary_path"], msg, headers)
        check(f"{msg['method']} HTTP {status}", observed == status)
        if status == 200:
            check(f"{msg['method']} RPC success", body["id"] == msg["id"] and "result" in body)
            return body["result"]
        return body

    def tool(name, arguments, **kw):
        return send(message("tools/call", {"name": name, "arguments": arguments}), **kw)

    def read(uri, **kw):
        return send(message("resources/read", {"uri": uri}), **kw)

    def check_legacy_resource(uri, legacy_uri, resource):
        check("requested resource URI", [item["uri"] for item in resource["contents"]] == [uri])
        expected = {**resource, "contents": [{**resource["contents"][0], "uri": legacy_uri}]}
        aliased = read(legacy_uri)
        if uri.startswith("zion://memory/"):
            # Each direct record read creates a new metrics request ID.
            # Require its short-ID shape and compare all remaining fields.
            for reply in (expected, aliased):
                item = reply["contents"][0]
                record = json.loads(item["text"])
                check(
                    "resource request ID",
                    bool(re.fullmatch(rf"req-[{CROCKFORD}]{{10}}", record.pop("request_id"))),
                )
                item["text"] = record
        check(f"legacy URI alias: {str(difference(expected, aliased))[:600]}", aliased == expected)

    for version in v2["legacy_versions"]:
        reply = send(message("initialize", {"protocolVersion": version}))
        check("legacy negotiation", reply["protocolVersion"] == version)
        check("legacy capabilities", reply["capabilities"] == {"tools": {}, "resources": {}})

    for version in v2["text_only_legacy_versions"]:
        reply = send(message("initialize", {"protocolVersion": version}), protocol=version)
        check("old handshake fallback", reply["protocolVersion"] == v2["legacy_versions"][0])

    discover = message("server/discover", modern=True)
    discovered = send(discover)
    check("v2 version", discovered["supportedVersions"] == [v2["modern_version"]])
    check("v2 completion", discovered["resultType"] == "complete")

    for method in ("tools/list", "resources/list", "resources/templates/list"):
        for is_modern in (False, True):
            msg = message(method, modern=is_modern)
            result = send(msg)
            check("route alias", result == send(msg, path=v2["alias_path"]))
            check(
                "private discovery cache",
                result["ttlMs"] == v2["ttlMs"] and result["cacheScope"] == v2["cacheScope"],
            )
            if is_modern:
                check("modern result", result["resultType"] == "complete")
            if method == "tools/list":
                check(
                    "four ordered tools", [t["name"] for t in result["tools"]] == v2["tool_names"]
                )
                for definition in result["tools"]:
                    check(
                        "closed schemas",
                        all(
                            definition[k]["additionalProperties"] is False
                            for k in ("inputSchema", "outputSchema")
                        ),
                    )
                    read_only = definition["name"] in ("memory_search", "memory_get")
                    check(
                        "annotations",
                        definition["annotations"]
                        == {
                            "readOnlyHint": read_only,
                            "destructiveHint": not read_only,
                            "idempotentHint": True,
                            "openWorldHint": False,
                        },
                    )
            elif method == "resources/list":
                check("no private URI enumeration", result["resources"] == [])
            else:
                check(
                    "resource template",
                    [t["uriTemplate"] for t in result["resourceTemplates"]] == [memory_template],
                )

    for retired in v2["retired_tools"]:
        send(message("tools/call", {"name": retired, "arguments": {}}), status=400)
    send(message("tools/list"), path=v2["retired_path"], status=404)
    status, body = request(
        ports["rust"],
        "POST",
        "/v1/execute_program",
        {"binding": binding, "payload": {"code": "return 1", "operation": "retired"}},
        {"Authorization": "Bearer " + tokens["claude"], "Content-Type": "application/json"},
    )
    check("retired program endpoint", [status, body] == v2["retired_v1"])

    uri = memory_template.format(id=ratio_id)
    legacy_uri = legacy_memory_template.format(id=ratio_id)
    resource = read(uri)
    current = json.loads(resource["contents"][0]["text"])
    check("memory resource", current["id"] == ratio_id)
    check_legacy_resource(uri, legacy_uri, resource)
    for template in (memory_template, legacy_memory_template):
        check(
            "scope denial",
            read(template.format(id=ratio_id), bound=other, status=404)["error"]["code"] == -32002,
        )
        check(
            "forgotten denial",
            read(template.format(id=version_id), status=404)["error"]["code"] == -32002,
        )

    missing = "0" * 32
    batch = tool("memory_get", {"ids": [ratio_id, version_id, missing]})["structuredContent"][
        "items"
    ]
    check("batch visible", batch[0]["record"]["id"] == ratio_id)
    check(
        "batch unavailable",
        batch[1:]
        == [
            {"status": "unavailable", "id": version_id},
            {"status": "unavailable", "id": missing},
        ],
    )
    first = tool("memory_search", {"query": "", "filters": {"scopes": ["project"]}, "limit": 1})[
        "structuredContent"
    ]
    check("browse cursor", bool(first["cursor"]))
    page = tool(
        "memory_search", {"filters": {"scopes": ["project"]}, "limit": 1, "cursor": first["cursor"]}
    )["structuredContent"]
    check("browse next page", first["items"][0]["ref"] != page["items"][0]["ref"])

    def linked_result(reply):
        check("overflow metadata", reply["structuredContent"]["overflow"] is True)
        link = reply["content"][0]
        check("resource link", link["type"] == "resource_link")
        check("primary overflow URI", link["uri"].startswith("zion://overflow/"))
        resource = read(link["uri"], path=v2["alias_path"])
        check_legacy_resource(
            link["uri"], "matrix://" + link["uri"].removeprefix("zion://"), resource
        )
        check(
            "mutable resource no client cache",
            resource["cacheScope"] == "private" and resource["ttlMs"] == 0,
        )
        full = json.loads(resource["contents"][0]["text"])
        check("full result size", link["size"] == reply["structuredContent"]["sizeBytes"])
        return link["uri"], full["structuredContent"]

    overflow_uri, full = linked_result(
        tool("memory_get", {"ids": [ratio_id, record_id], "maxBytes": 512})
    )
    check(
        "full overflow batch", [i["record"]["id"] for i in full["items"]] == [ratio_id, record_id]
    )
    for uri in (overflow_uri, "matrix://" + overflow_uri.removeprefix("zion://")):
        check(
            "private overflow",
            read(uri, provider="codex", status=404)["error"]["code"] == -32002,
        )
    _, full_search = linked_result(tool("memory_search", {"query": "cache", "maxBytes": 512}))
    check("full overflow search", len(full_search["hits"]) >= 2)

    # SEP-1303: known tools return actionable, recoverable tool refusals.
    for name, arguments, hint in (
        ("memory_get", {}, "exactly one"),
        ("memory_get", {"id": ratio_id, "ids": [ratio_id]}, "exactly one"),
        ("memory_get", {"id": ratio_id + "@1"}, "without @revision"),
        ("memory_get", {"ids": [ratio_id, ratio_id + "@1"]}, "without @revision"),
        ("memory_get", {"id": ratio_id, "maxBytes": 65537}, "512 to 65536"),
        ("memory_search", {"maxBytes": 511}, "512 to 65536"),
        ("memory_search", {"query": "cache", "cursor": "cursor"}, "omitted/empty"),
        ("memory_search", {"query": 123}, "/query"),
        ("memory_put", {}, "Missing required field"),
        ("memory_forget", {"id": ratio_id, "expected_revision": "1"}, "expected_revision"),
    ):
        reply = tool(name, arguments)
        check("argument tool error", reply["isError"] is True)
        error = json.loads(reply["content"][0]["text"])
        check("invalid argument hint", error["error"] == "invalid" and hint in error["message"])
    for params in ({}, {"name": "unknown"}, {"name": "memory_get", "arguments": []}):
        error = send(message("tools/call", params), status=400)
        check("protocol error", error["error"]["code"] == -32602)

    modern_error = send(
        message(
            "tools/call",
            {"name": "memory_get", "arguments": {"id": ratio_id + "@1"}},
            modern=True,
        )
    )
    check("modern tool error", modern_error["isError"] and modern_error["resultType"] == "complete")
    check("modern syntax hint", "without @revision" in modern_error["content"][0]["text"])

    # Explicit pre-2025-06-18 headers must get text only, never resource links.
    for version in v2["text_only_legacy_versions"]:
        reply = tool("memory_get", {"id": ratio_id}, protocol=version)
        check("early get text-only", not reply["isError"] and "structuredContent" not in reply)
        check(
            "early get body",
            reply["content"][0]["type"] == "text"
            and json.loads(reply["content"][0]["text"])["id"] == ratio_id,
        )
        reply = tool(
            "memory_get", {"ids": [ratio_id, record_id], "maxBytes": 512}, protocol=version
        )
        check("early overflow refusal", reply["isError"] and "structuredContent" not in reply)
        check(
            "early overflow text",
            reply["content"][0]["type"] == "text" and "inline limit" in reply["content"][0]["text"],
        )
    for version in v2["legacy_versions"]:
        reply = tool("memory_get", {"id": ratio_id}, protocol=version)
        check("supported legacy structured result", reply["structuredContent"]["id"] == ratio_id)

    trace = "00-0123456789abcdef0123456789abcdef-0123456789abcdef-01"
    traced = message("tools/list", modern=True)
    traced["params"]["_meta"] = {**meta, "traceparent": trace}
    send(traced)
    traced["params"]["_meta"]["traceparent"] = "00-" + "0" * 32 + "-0123456789abcdef-01"
    send(traced, status=400)

    # Exercise the actual stdio binary, including legacy and modern discovery,
    # a notification (no reply), and reading an HTTP-minted overflow resource.
    frames = [
        message("initialize", {"protocolVersion": "2024-11-05"}, rid=1),
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        message("tools/list", rid=2),
        message("server/discover", modern=True, rid=3),
        message("resources/list", modern=True, rid=4),
        message("resources/templates/list", modern=True, rid=5),
        message("resources/read", {"uri": overflow_uri}, modern=True, rid=6),
        message(
            "tools/call",
            {"name": "memory_get", "arguments": {"ids": [ratio_id, record_id], "maxBytes": 512}},
            modern=True,
            rid=7,
        ),
    ]
    config = work / "stdio-client.json"
    config.write_text(
        json.dumps(
            {
                "endpoint": f"http://127.0.0.1:{ports['rust']}",
                "token": tokens["claude"],
                "binding": binding,
            }
        )
    )
    config.chmod(0o600)
    completed = subprocess.run(
        [args.zion, "mcp", "--config", str(config)],
        input="".join(json.dumps(frame) + "\n" for frame in frames),
        text=True,
        capture_output=True,
        timeout=90,
        env={
            k: v
            for k, v in os.environ.items()
            if k not in ("ZION_SESSION_BINDING", "MATRIX_SESSION_BINDING")
        },
    )
    check("stdio exit", completed.returncode == 0)
    responses = [json.loads(line) for line in completed.stdout.splitlines()]
    check("stdio notification and request IDs", [r["id"] for r in responses] == list(range(1, 8)))
    for frame, response in zip((f for f in frames if "id" in f), responses, strict=True):
        if frame["id"] <= 6:
            check("stdio and HTTP parity", response["result"] == send(frame))
        else:
            check("stdio-created overflow", linked_result(response["result"])[1] == full)


try:
    check_v2_surface(*(memory_ids.get(id, id) for id in (record_id, ratio_id, version_id)))
except (
    AssertionError,
    KeyError,
    IndexError,
    TypeError,
    ValueError,
    OSError,
    subprocess.SubprocessError,
) as error:
    failures.append("mcp-v2-contract")
    print(f"MISMATCH mcp-v2-contract: {error}")


for process in servers.values():
    process.terminate()
    process.wait(timeout=10)


def run_cli(side, rest, stdin):
    root = python_root if side == "python" else rust_root
    command = python_command(*rest) if side == "python" else [args.zion, *rest]
    command = [part.replace("{root}", str(root)) for part in command]
    result = subprocess.run(
        command,
        input=stdin,
        capture_output=True,
        env=python_env() if side == "python" else None,
        timeout=300,
    )
    try:
        output = json.loads(result.stdout or result.stderr or b"null")
    except ValueError:
        output = (result.stdout or result.stderr).decode(errors="replace")[:300]
    return (result.returncode, output)


def cli(name, *rest, stdin=None):
    left = reference_value(name, lambda: run_cli("python", rest, stdin))
    compare(name, left, run_cli("rust", rest, stdin))


# Worker and operator commands.
cli("reflect", "reflect", "--instance", "{root}")
cli("reflect-again", "reflect", "--instance", "{root}")
cli("status-cli", "status", "--instance", "{root}")
cli("consolidate-dry-run", "consolidate", "--instance", "{root}", "--dry-run")
cli("consolidate", "consolidate", "--instance", "{root}")
cli("collect", "collect", "--instance", "{root}")
cli("checkpoint", "checkpoint", "--instance", "{root}")
cli("checkpoint-again", "checkpoint", "--instance", "{root}")
cli("report-cli", "report", "--instance", "{root}", "--days", "3")
# The import key digests the resolved source path, so a golden transcript
# needs the same absolute path on every run.
notes = Path("/tmp/zion-blackbox-public-note.md")
# Use an exclusive synthetic path and never overwrite another process's file.
with notes.open("x") as stream:
    stream.write("Legacy example one.\n\nLegacy example two with token=not-a-real-token.\n")
try:
    cli(
        "import-native",
        "import-native",
        "--instance",
        "{root}",
        "--source",
        str(notes),
        "--owner",
        next(c["owner"] for c in clients if c["provider"] == "codex"),
        "--provider",
        "codex",
        "--project",
        binding["project"],
        "--machine",
        binding["machine"],
    )
finally:
    notes.unlink()

cli(
    "upgrade-storage-conflict",
    "upgrade-storage",
    "--instance",
    "{root}",
    "--expected-sequence",
    "0",
)
cli(
    "infer-codex-failure",
    "infer-codex",
    "--executable",
    shutil.which("false"),
    stdin=b'{"events": []}',
)
cli(
    "infer-codex-missing",
    "infer-codex",
    "--executable",
    "/nonexistent/codex",
    stdin=b'{"events": []}',
)


def files(root):
    found = {}
    for path in sorted(root.rglob("*")):
        relative = path.relative_to(root).as_posix()
        if path.is_dir() or relative.startswith((".git/", ".matrix/metrics/", ".matrix/reports/")):
            continue
        if relative.endswith(".lock"):
            continue
        raw = path.read_bytes()
        if relative.startswith(".matrix/consolidations/"):
            relative = ".matrix/consolidations/<at>.json"
        try:
            content = json.loads(raw)
        except ValueError:
            if relative.startswith("memories/") and raw.startswith(b"---\n"):
                _, metadata, body = raw.decode().split("---\n", 2)
                content = {"metadata": json.loads(metadata), "body": body}
            else:
                content = hashlib.sha256(raw).hexdigest()
        found[TIME.sub("<time>", relative)] = normalize(content)
    return found


python_files, rust_files = reference_value("files", lambda: files(python_root)), files(rust_root)
if args.record:
    transcript = {"codeact": False, "steps": recorded}
    (args.record / "transcript.json").write_text(
        json.dumps(transcript, ensure_ascii=False, indent=0, sort_keys=True) + "\n"
    )
# Learning and import also mint IDs not seen in an earlier HTTP receipt.
# Keep the reference names for the existing intentional differences, but
# require the exact translated projection filenames on the Rust side.
remember_memory_ids(python_files)
for name, content in sorted(python_files.items()):
    expected_name = name
    if name.startswith("memories/") and name.endswith(".md"):
        identifier = name[len("memories/") : -len(".md")]
        expected_name = f"memories/{memory_ids.get(identifier, identifier)}.md"
    compare("file " + name, content, rust_files.pop(expected_name, "<missing>"))
for name, content in sorted(rust_files.items()):
    compare("extra file " + name, "<missing>", content)

if golden:
    failures.append("unconsumed reference steps")
print(json.dumps({"checks": checks, "failures": len(failures), "names": failures[:40]}))
if args.keep:
    print("kept", work)
sys.exit(1 if failures else 0)
