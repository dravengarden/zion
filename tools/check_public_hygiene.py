#!/usr/bin/env python3
"""Reject private identifiers, instance data and unreviewed token-like literals.

Inspect the candidate worktree (tracked and nonignored new files), or a Git
tree with --ref. Never inspect Git history, ignored build output or an actual
instance's credentials. The fixture tarball is inspected without extraction.
Diagnostics contain locations and rule names, not matching secret values.
"""

import argparse
from dataclasses import dataclass
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile

# These names are intentionally present only as deny rules, not as example
# deployment identities. Match substrings, including paths and domains.
INTERNAL_IDENTIFIERS = (
    "draven",
    "dravengarden",
    "columbus",
    "suger",
    "matrix-acceptance",
    "zion-acceptance",
    "matrix-ovh",
    "zion-ovh",
    "hawk",
    "falcon",
    "ovh",
    "sparrow",
    "macbook",
    "stormbird",
    "cowboy",
)
INTERNAL_PATHS = (
    "/home/",
    "/Users/",
    "/srv/storage",
)
DENIED = re.compile(
    "|".join(re.escape(value) for value in (*INTERNAL_IDENTIFIERS, *INTERNAL_PATHS)),
    re.IGNORECASE,
)
LONG_HEX = re.compile(r"[0-9a-f]{32,}", re.IGNORECASE)
CREDENTIAL = re.compile(
    r"-----BEGIN [A-Z ]*PRIVATE KEY-----"
    r"|\b(?:gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{30,})",
    re.IGNORECASE,
)

COPYRIGHT_LINE = "Copyright (c) 2026 Draven Garden / Zion Contributors"
CHECKER = "tools/check_public_hygiene.py"
ALLOWLIST = "tools/public_hygiene_allowlist.json"
ZION_REPO_URL = "https://github.com/dravengarden/zion.git"
BLITZ_REPO_URL = "https://github.com/dravengarden/blitz-mcp.git"
VASCO_FLAKE_URL = "github:dravengarden/vasco/27001c17ef4ac85a675dcefd6d0d504734df92d9"
VASCO_LOCK_OWNER_LINE = '        "owner": "dravengarden",'
URL_ALLOWLIST = {
    "README.md": (ZION_REPO_URL,),
    "Cargo.lock": (BLITZ_REPO_URL,),
    "crates/zion/Cargo.toml": (BLITZ_REPO_URL,),
    "flake.nix": (VASCO_FLAKE_URL,),
}
# An exact definition line, not a checker-file-wide exception.
RULE_LINES = {f'    "{value}",' for value in (*INTERNAL_IDENTIFIERS, *INTERNAL_PATHS)}
RULE_LINES.update({f'ZION_REPO_URL = "{ZION_REPO_URL}"', f'BLITZ_REPO_URL = "{BLITZ_REPO_URL}"'})
RULE_LINES.update(
    {f'VASCO_FLAKE_URL = "{VASCO_FLAKE_URL}"', f"VASCO_LOCK_OWNER_LINE = {VASCO_LOCK_OWNER_LINE!r}"}
)

RULE_LINES.add(f'COPYRIGHT_LINE = "{COPYRIGHT_LINE}"')

ARCHIVE = "fixtures/blackbox/base.tar.gz"
TRANSCRIPT = "fixtures/blackbox/transcript.json"
REVIEWED_FILES = {
    "Cargo.lock",
    "flake.lock",
    "runtime/dependencies.json",
    ARCHIVE,
    TRANSCRIPT,
    "fixtures/blackbox/scenario.json",
}
BASE_DIRS = {
    "base",
    "base/.matrix",
    "base/.matrix/jobs",
    "base/.matrix/observations",
    "base/journal",
    "base/memories",
}
BASE_FILES = {
    "base/.gitignore",
    "base/instance.json",
    "base/.matrix/access.json",
    "base/.matrix/operator.json",
    "base/.matrix/codex.json",
    "base/.matrix/claude.json",
    "base/.matrix/writer.lock",
}
FAKE_TOKENS = {
    f"synthetic-fixture-credential-for-{p}-only" for p in ("operator", "codex", "claude")
}


@dataclass(frozen=True)
class Entry:
    path: str
    data: bytes
    kind: str = "file"


@dataclass(frozen=True)
class Allowlist:
    reviewed: dict
    literals: dict

    @classmethod
    def load(cls, path):
        raw = json.loads(path.read_text())
        if set(raw) != {"reviewed_files", "hex_literals"}:
            raise ValueError("unexpected public-hygiene allowlist sections")
        reviewed = raw["reviewed_files"]
        if set(reviewed) != REVIEWED_FILES:
            raise ValueError("reviewed files must be the specific dependency locks and fixtures")
        hashes = {}
        literals = {}
        for name, rule in reviewed.items():
            if (
                set(rule) != {"sha256", "reason"}
                or not re.fullmatch(r"[0-9a-f]{64}", rule["sha256"])
                or not rule["reason"].strip()
            ):
                raise ValueError("invalid reviewed-file rule")
            hashes[name] = rule["sha256"]
        for name, rule in raw["hex_literals"].items():
            if (
                name in REVIEWED_FILES | {ALLOWLIST, CHECKER}
                or set(rule) != {"values", "reason"}
                or not rule["reason"].strip()
                or not rule["values"]
                or any(not LONG_HEX.fullmatch(value) for value in rule["values"])
                or len(set(rule["values"])) != len(rule["values"])
            ):
                raise ValueError("invalid exact-literal rule")
            literals[name] = set(rule["values"])
        return cls(hashes, literals)

    def allowlist_hex(self):
        # The manifest itself may list only the actual approved hashes/literals.
        return set(self.reviewed.values()).union(*self.literals.values())


def git(root, *arguments):
    return subprocess.check_output(["git", "-C", str(root), *arguments])


def worktree_entries(root):
    names = git(root, "ls-files", "-z", "--cached", "--others", "--exclude-standard")
    for name in sorted(set(names.decode("utf-8").split("\0")) - {""}):
        path = root / name
        if path.parent.resolve() != path.parent:
            # Do not follow an ancestor symlink into another tree.
            yield Entry(name, b"", "unsupported")
        elif path.is_symlink():
            yield Entry(name, str(path.readlink()).encode(), "symlink")
        elif path.is_file():
            yield Entry(name, path.read_bytes())
        elif path.exists():
            yield Entry(name, b"", "unsupported")
        # An uncommitted deletion has no candidate worktree bytes.


def ref_entries(root, ref):
    tree = (
        git(root, "rev-parse", "--verify", "--end-of-options", f"{ref}^{{tree}}").decode().strip()
    )
    for row in git(root, "ls-tree", "-rz", "--full-tree", tree).split(b"\0"):
        if not row:
            continue
        metadata, name = row.split(b"\t", 1)
        mode, kind, object_id = metadata.decode("ascii").split()
        path = name.decode("utf-8")
        if kind != "blob":
            yield Entry(path, b"", "unsupported")
        else:
            data = git(root, "cat-file", "blob", object_id)
            yield Entry(path, data, "symlink" if mode == "120000" else "file")


def content_without_public_urls(path, line):
    for url in URL_ALLOWLIST.get(path, ()):
        # Require the exact public repo URL, not an arbitrary suffix/domain.
        line = re.sub(re.escape(url) + r"""(?=[\s"'?#)`]|$)""", "<public-repo>", line)
    return line


def scan_text(path, data, allowed_hex=(), reviewed=False):
    """Return rule failures for text, without including any matched values."""
    try:
        source = data.decode("utf-8")
    except UnicodeDecodeError:
        return [f"{path}: unreviewed binary or non-UTF-8 content"]
    if "\0" in source:
        return [f"{path}: unreviewed binary content"]
    problems = []
    for line_no, line in enumerate(source.splitlines(), 1):
        if (path == CHECKER and line in RULE_LINES) or (
            path == "LICENSE" and line == COPYRIGHT_LINE
        ):
            continue
        # Nix serializes the public input owner separately from its repo URL.
        # Only the exact owner line in the reviewed, byte-pinned lock is allowed.
        if path == "flake.lock" and reviewed and line == VASCO_LOCK_OWNER_LINE:
            continue
        sanitized = content_without_public_urls(path, line)
        if DENIED.search(sanitized):
            problems.append(f"{path}:{line_no}: private identifier/path")
        if CREDENTIAL.search(sanitized):
            problems.append(f"{path}:{line_no}: credential-like content")
        if not reviewed and any(
            match.group() not in allowed_hex for match in LONG_HEX.finditer(sanitized)
        ):
            problems.append(f"{path}:{line_no}: unreviewed long hexadecimal literal")
    return problems


def fixture_tokens(path, data):
    """The auth fields in the golden reference must not be real credentials."""
    try:
        value = json.loads(data)
    except (UnicodeDecodeError, ValueError):
        return [f"{path}: invalid fixture JSON"]

    def walk(node, schema_properties=False):
        if isinstance(node, dict):
            for key, child in node.items():
                if key == "token" and child not in FAKE_TOKENS:
                    yield "fixture credential is not a known synthetic token"
                if (
                    not schema_properties
                    and key in ("cursor", "snapshot")
                    and child
                    not in (
                        None,
                        "",
                        "<ephemeral>",
                        "<token>",
                    )
                ):
                    yield "fixture contains a signed ephemeral token"
                yield from walk(child, key == "properties" and node.get("type") == "object")
        elif isinstance(node, list):
            for child in node:
                yield from walk(child)

    try:
        return [f"{path}: {rule}" for rule in sorted(set(walk(value)))]
    except TypeError:
        return [f"{path}: malformed fixture credential field"]


def scan_archive(entry, reviewed):
    """Inspect the only binary fixture, its member names, metadata and bytes."""
    seen = set()
    problems = []
    try:
        with tarfile.open(fileobj=io.BytesIO(entry.data), mode="r:gz") as archive:
            for member in archive:
                name = member.name
                path = f"{entry.path}!/{name}"
                if name in seen:
                    problems.append(f"{path}: duplicate archive member")
                seen.add(name)
                if (member.isdir() and name not in BASE_DIRS) or (
                    member.isfile() and name not in BASE_FILES
                ):
                    problems.append(f"{path}: unexpected fixture member")
                if not (member.isdir() or member.isfile()):
                    problems.append(f"{path}: fixture contains a link or special member")
                    continue
                if (
                    member.uid
                    or member.gid
                    or member.uname
                    or member.gname
                    or member.mtime
                    or member.pax_headers
                    or member.mode != (0o700 if member.isdir() else 0o600)
                ):
                    problems.append(f"{path}: non-neutral fixture metadata")
                if DENIED.search(name):
                    problems.append(f"{path}: private identifier/path")
                if LONG_HEX.search(name):
                    problems.append(f"{path}: unreviewed hexadecimal member name")
                if member.isfile():
                    if member.size > 4 * 1024 * 1024:
                        problems.append(f"{path}: oversized fixture member")
                        continue
                    data = archive.extractfile(member).read()
                    problems.extend(scan_text(path, data, reviewed=reviewed))
                    if name.endswith(".json"):
                        problems.extend(fixture_tokens(path, data))
    except (OSError, tarfile.TarError, EOFError, ValueError):
        problems.append(f"{entry.path}: invalid fixture archive")
    if seen != BASE_DIRS | BASE_FILES:
        problems.append(f"{entry.path}: unexpected/missing base-instance members")
    return problems


def scan_entry(entry, allowlist):
    path = entry.path
    problems = []
    if DENIED.search(path):
        problems.append(f"{path}: private identifier/path in filename")
    if LONG_HEX.search(path):
        problems.append(f"{path}: unreviewed long hexadecimal filename")
    parts = PurePosixPath(path).parts
    if (
        {".zion", ".matrix", ".git"} & set(parts)
        or path == "instance.json"
        or parts[0] in ("journal", "memories")
        or parts[-1] == "access.json"
    ):
        problems.append(f"{path}: instance state cannot be in the product tree")

    pin = allowlist.reviewed.get(path)
    reviewed = pin is not None and hashlib.sha256(entry.data).hexdigest() == pin
    if pin is not None and not reviewed:
        problems.append(f"{path}: reviewed dependency/fixture bytes changed; review the allowance")
    if entry.kind == "symlink":
        if (path, entry.data) != ("CLAUDE.md", b"AGENTS.md"):
            problems.append(f"{path}: unreviewed symlink")
        return problems + scan_text(path, entry.data)
    if entry.kind != "file":
        return problems + [f"{path}: unreviewed non-regular file"]
    if path == ARCHIVE:
        return problems + scan_archive(entry, reviewed)

    allowed = (
        allowlist.allowlist_hex() if path == ALLOWLIST else allowlist.literals.get(path, set())
    )
    problems.extend(scan_text(path, entry.data, allowed_hex=allowed, reviewed=reviewed))
    if path == TRANSCRIPT:
        problems.extend(fixture_tokens(path, entry.data))
    if path in allowlist.literals:
        found = {m.group().decode() for m in re.finditer(rb"[0-9a-fA-F]{32,}", entry.data)}
        if allowed - found:
            problems.append(f"{path}: unused hex-literal allowance; narrow the rule")
    return problems


def check(entries, allowlist):
    seen = set()
    problems = []
    for entry in entries:
        seen.add(entry.path)
        problems.extend(scan_entry(entry, allowlist))
    for missing in sorted((allowlist.reviewed.keys() | allowlist.literals.keys()) - seen):
        problems.append(f"{missing}: obsolete/missing hygiene allowance target")
    return len(seen), problems


def safe_diagnostic(message):
    # Filenames could themselves contain a secret. Never echo long hex values.
    return CREDENTIAL.sub("<credential>", LONG_HEX.sub("<hex>", message))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ref", help="inspect this Git tree instead of candidate worktree files")
    args = parser.parse_args()
    root = Path(git(Path.cwd(), "rev-parse", "--show-toplevel").decode().strip()).resolve()
    # The checker/allowlist at this revision can audit an older tree that did
    # not yet have the gate. Ordinary verification reads the candidate rules.
    try:
        allowlist = Allowlist.load(Path(__file__).resolve().with_name(Path(ALLOWLIST).name))
        entries = ref_entries(root, args.ref) if args.ref else worktree_entries(root)
        count, problems = check(entries, allowlist)
    except (OSError, ValueError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"Public hygiene could not inspect the tree ({type(error).__name__})")
        return 1
    if problems:
        for problem in problems[:80]:
            print(safe_diagnostic(problem))
        if len(problems) > 80:
            print(f"... {len(problems) - 80} additional findings")
        print(f"Public hygiene FAILED: {len(problems)} findings in {count} inspected paths")
        return 1
    print(f"Public hygiene passed: {count} paths, including the inspected fixture archive")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
