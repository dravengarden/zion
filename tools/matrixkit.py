"""Drive a Zion or legacy Matrix release binary from evaluation tools: a throwaway instance,
its loopback server and its CLI. Nothing here touches a production instance.
"""

import json
from pathlib import Path
import shutil
import socket
import subprocess
import tempfile
import time
from urllib.error import HTTPError
from urllib.request import Request, urlopen


def default_binary():
    """The debug build of this checkout, as `cargo build` leaves it."""
    metadata = subprocess.run(
        ["cargo", "metadata", "--format-version", "1", "--no-deps"],
        capture_output=True,
        check=True,
        cwd=Path(__file__).resolve().parents[1],
    )
    return Path(json.loads(metadata.stdout)["target_directory"]) / "debug" / "zion"


def oracle(binary, cases):
    """Answer JSON-lines oracle cases with `zion oracle`."""
    wire = b"".join(json.dumps(case, ensure_ascii=False).encode() + b"\n" for case in cases)
    result = subprocess.run([str(binary), "oracle"], input=wire, capture_output=True, check=True)
    return [json.loads(line) for line in result.stdout.splitlines()]


def free_port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


class Instance:
    """A temporary instance initialized and served by one release binary."""

    def __init__(self, binary, owner, projects, prefix="matrix-tool-"):
        self.binary = str(binary)
        self.directory = Path(tempfile.mkdtemp(prefix=prefix))
        self.root = self.directory / "instance"
        self.port = free_port()
        command = ["init", "--instance", str(self.root), "--owner", owner]
        for project in projects:
            command += ["--project", project]
        self.cli(*command, "--port", str(self.port))
        # Older evaluation arms initialize .matrix/ instead of .zion/. Do
        # not choose between two private directories (or follow a symlink).
        private = [
            path
            for name in (".zion", ".matrix")
            if (path := self.root / name).exists() or path.is_symlink()
        ]
        if len(private) != 1 or private[0].is_symlink() or not private[0].is_dir():
            raise RuntimeError("Expected exactly one .zion/ or .matrix/ private directory")
        self.private = private[0]
        access = json.loads((self.private / "access.json").read_text())
        self.tokens = {client["provider"]: client["token"] for client in access["clients"]}
        self.server = None

    def settings(self, **changes):
        path = self.root / "instance.json"
        settings = json.loads(path.read_text())
        settings.update(changes)
        path.write_text(json.dumps(settings, sort_keys=True, separators=(",", ":")) + "\n")

    def cli(self, *arguments, check=True):
        result = subprocess.run(
            [self.binary, *arguments], capture_output=True, timeout=600, check=False
        )
        if check and result.returncode:
            raise RuntimeError(
                f"{Path(self.binary).name} {arguments[0]}: {result.stderr.decode()[:500]}"
            )
        return json.loads(result.stdout or b"null")

    def serve(self):
        self.server = subprocess.Popen(
            [self.binary, "serve", "--instance", str(self.root), "--port", str(self.port)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        deadline = time.monotonic() + 30
        while time.monotonic() < deadline:
            try:
                with urlopen(f"http://127.0.0.1:{self.port}/healthz", timeout=1):
                    return
            except OSError:
                time.sleep(0.05)
        raise RuntimeError("Zion/Matrix server did not become ready")

    def stop(self):
        if self.server:
            self.server.terminate()
            self.server.wait(timeout=10)
            self.server = None

    def post(self, path, body, provider, headers=None):
        wire = body if isinstance(body, bytes) else json.dumps(body).encode()
        merged = {
            "Authorization": "Bearer " + self.tokens[provider],
            "Content-Type": "application/json",
            **(headers or {}),
        }
        request = Request(f"http://127.0.0.1:{self.port}{path}", wire, merged)
        try:
            with urlopen(request, timeout=60) as response:
                return response.status, response.read()
        except HTTPError as error:
            return error.code, error.read()

    def call(self, action, payload, binding, provider):
        """One `/v1/<action>` request; refusals raise."""
        status, raw = self.post("/v1/" + action, {"binding": binding, "payload": payload}, provider)
        value = json.loads(raw)
        if status != 200:
            raise RuntimeError(f"{action}: {status} {value}")
        return value

    def close(self):
        self.stop()
        shutil.rmtree(self.directory, ignore_errors=True)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()
