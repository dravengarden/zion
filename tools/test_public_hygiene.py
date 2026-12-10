"""Regression tests for the public-tree gate; all injected values are synthetic."""

import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import unittest

import check_public_hygiene as hygiene

ROOT = Path(__file__).resolve().parents[1]


class HygieneTest(unittest.TestCase):
    def test_denied_names_and_paths_are_case_insensitive(self):
        for marker in (*hygiene.INTERNAL_IDENTIFIERS, *hygiene.INTERNAL_PATHS):
            with self.subTest(marker=marker):
                problems = hygiene.scan_text(
                    "example.txt", f"prefix{marker.upper()}suffix".encode()
                )
                self.assertTrue(any("private identifier/path" in rule for rule in problems))
        self.assertFalse(
            hygiene.scan_text(
                "example.md",
                b"Legacy .matrix/, MATRIX_SESSION_BINDING, X-Matrix-Binding, matrix://",
            )
        )

    def test_public_urls_are_exact_and_path_specific(self):
        data = f"git clone {hygiene.ZION_REPO_URL}\n".encode()
        self.assertEqual(hygiene.scan_text("README.md", data), [])
        self.assertTrue(hygiene.scan_text("other.md", data))
        self.assertTrue(hygiene.scan_text("README.md", data.rstrip() + b"-private\n"))
        self.assertTrue(
            hygiene.scan_text("README.md", data + hygiene.INTERNAL_IDENTIFIERS[0].upper().encode())
        )
        dependency = f'source = "git+{hygiene.BLITZ_REPO_URL}?rev=example"'.encode()
        self.assertEqual(hygiene.scan_text("Cargo.lock", dependency), [])
        self.assertTrue(hygiene.scan_text("docs/example.md", dependency))
        self.assertTrue(
            hygiene.scan_text(
                hygiene.CHECKER,
                f'PRIVATE = "{hygiene.INTERNAL_IDENTIFIERS[0]}"'.encode(),
            )
        )
        self.assertEqual(
            hygiene.scan_text(
                hygiene.CHECKER, f'    "{hygiene.INTERNAL_IDENTIFIERS[0]}",'.encode()
            ),
            [],
        )

    def test_copyright_allowance_is_exact_and_path_specific(self):
        line = hygiene.COPYRIGHT_LINE.encode()
        self.assertEqual(hygiene.scan_text("LICENSE", line), [])
        self.assertTrue(hygiene.scan_text("README.md", line))
        self.assertTrue(hygiene.scan_text("LICENSE", line + b" extra"))
        self.assertTrue(
            hygiene.scan_text("LICENSE", line + b"\n" + hygiene.INTERNAL_IDENTIFIERS[0].encode())
        )

    def test_vasco_pin_and_reviewed_lock_allowances_are_narrow(self):
        url = hygiene.VASCO_FLAKE_URL.encode()
        owner = hygiene.VASCO_LOCK_OWNER_LINE.encode()
        self.assertEqual(hygiene.scan_text("flake.nix", url), [])
        self.assertTrue(hygiene.scan_text("specs/example.md", url))
        self.assertTrue(hygiene.scan_text("flake.nix", url + b"-private"))
        self.assertEqual(hygiene.scan_text("flake.lock", owner, reviewed=True), [])
        self.assertTrue(hygiene.scan_text("flake.lock", owner))
        self.assertTrue(hygiene.scan_text("specs/example.md", owner, reviewed=True))
        self.assertTrue(hygiene.scan_text("flake.lock", owner + b" extra", reviewed=True))

    def test_hex_literals_require_exact_value_and_path(self):
        token32, token64 = "a" * 32, "B" * 64
        allowlist = hygiene.Allowlist({}, {"example.rs": {token32}})
        self.assertEqual(
            hygiene.scan_entry(hygiene.Entry("example.rs", token32.encode()), allowlist),
            [],
        )
        for entry in (
            hygiene.Entry("example.rs", (token32 + "a").encode()),
            hygiene.Entry("example.rs", (token32 + "\n" + token64).encode()),
            hygiene.Entry("different.rs", token32.encode()),
            hygiene.Entry(f"{token64}.md", b"example"),
        ):
            with self.subTest(path=entry.path):
                problems = hygiene.scan_entry(entry, allowlist)
                self.assertTrue(problems)
                self.assertNotIn(
                    token64, "\n".join(hygiene.safe_diagnostic(problem) for problem in problems)
                )

    def test_review_pin_fails_closed_on_changed_bytes_and_still_scans_names(self):
        data = b"checksum: " + b"1" * 64
        path = "Cargo.lock"
        allowlist = hygiene.Allowlist({path: hashlib.sha256(data).hexdigest()}, {})
        self.assertEqual(hygiene.scan_entry(hygiene.Entry(path, data), allowlist), [])
        modified = data + b"\n" + b"2" * 64
        problems = hygiene.scan_entry(hygiene.Entry(path, modified), allowlist)
        self.assertTrue(any("reviewed dependency/fixture bytes changed" in p for p in problems))
        self.assertTrue(any("unreviewed long hexadecimal" in p for p in problems))
        denied = data + b"\n" + hygiene.INTERNAL_IDENTIFIERS[-1].encode()
        self.assertTrue(
            hygiene.scan_entry(
                hygiene.Entry(path, denied),
                hygiene.Allowlist({path: hashlib.sha256(denied).hexdigest()}, {}),
            )
        )

    def test_binary_private_paths_and_symlinks_fail_closed(self):
        allowlist = hygiene.Allowlist({}, {})
        self.assertEqual(
            hygiene.scan_entry(hygiene.Entry("CLAUDE.md", b"AGENTS.md", "symlink"), allowlist),
            [],
        )
        for entry in (
            hygiene.Entry("binary.dat", b"\0private"),
            hygiene.Entry(".zion/config.json", b"{}"),
            hygiene.Entry("path/.matrix/config.json", b"{}"),
            hygiene.Entry("memories/example.md", b"example"),
            hygiene.Entry("path/access.json", b"{}"),
            hygiene.Entry("other.md", b"/tmp/example", "symlink"),
        ):
            with self.subTest(path=entry.path):
                self.assertTrue(hygiene.scan_entry(entry, allowlist))

    def mutate_base(self, name, modify, add=None):
        """Copy just the shipped synthetic archive, changing one member in memory."""
        output = io.BytesIO()
        with (
            tarfile.open(ROOT / hygiene.ARCHIVE, "r:gz") as source,
            tarfile.open(fileobj=output, mode="w:gz") as target,
        ):
            for member in source:
                data = source.extractfile(member).read() if member.isfile() else None
                if member.name == name:
                    member, data = modify(member, data)
                if data is None:
                    target.addfile(member)
                else:
                    member.size = len(data)
                    target.addfile(member, io.BytesIO(data))
            if add is not None:
                target.addfile(add)
        return hygiene.Entry(hygiene.ARCHIVE, output.getvalue())

    def test_archive_is_inspected_even_if_pinned(self):
        shipped = hygiene.Entry(hygiene.ARCHIVE, (ROOT / hygiene.ARCHIVE).read_bytes())
        self.assertEqual(hygiene.scan_archive(shipped, reviewed=True), [])

        def private_member(member, data):
            value = json.loads(data)
            value["name"] = hygiene.INTERNAL_IDENTIFIERS[-1].upper()
            return member, json.dumps(value).encode()

        changed = self.mutate_base("base/instance.json", private_member)
        self.assertTrue(
            any(
                "private identifier/path" in p for p in hygiene.scan_archive(changed, reviewed=True)
            )
        )

        def fake_real_token(member, data):
            value = json.loads(data)
            value["token"] = "a" * 64
            return member, json.dumps(value).encode()

        changed = self.mutate_base("base/.matrix/operator.json", fake_real_token)
        self.assertTrue(
            any("not a known synthetic token" in p for p in hygiene.scan_archive(changed, True))
        )

        def private_metadata(member, data):
            member.uname = "user"
            return member, data

        changed = self.mutate_base("base", private_metadata)
        self.assertTrue(
            any("non-neutral fixture metadata" in p for p in hygiene.scan_archive(changed, True))
        )
        link = tarfile.TarInfo("base/linked")
        link.type = tarfile.SYMTYPE
        link.linkname = "../outside"
        changed = self.mutate_base("", None, add=link)
        self.assertTrue(
            any("link or special member" in p for p in hygiene.scan_archive(changed, True))
        )

    def test_ephemeral_credentials_are_never_in_the_transcript(self):
        actual = (ROOT / hygiene.TRANSCRIPT).read_bytes()
        self.assertEqual(hygiene.fixture_tokens(hygiene.TRANSCRIPT, actual), [])
        self.assertTrue(
            hygiene.fixture_tokens("fixture.json", b'{"cursor": "signed-example-value"}')
        )
        self.assertTrue(
            hygiene.fixture_tokens("fixture.json", b'{"token": "unreviewed-example-value"}')
        )

    def test_worktree_enumerates_tracked_and_new_nonignored_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            (root / ".gitignore").write_text("ignored.txt\n")
            (root / "tracked.md").write_text("example\n")
            (root / "ignored.txt").write_text("private untracked build output\n")
            subprocess.run(["git", "-C", str(root), "add", ".gitignore", "tracked.md"], check=True)
            (root / "new.md").write_text("example\n")
            self.assertEqual(
                {entry.path for entry in hygiene.worktree_entries(root)},
                {".gitignore", "tracked.md", "new.md"},
            )

    def test_docs_index_covers_all_docs(self):
        docs = ROOT / "docs"
        index = (docs / "INDEX.md").read_text()
        links = set(re.findall(r"\]\(([^)]+\.md)\)", index))
        self.assertEqual(links, {path.name for path in docs.glob("*.md")} - {"INDEX.md"})

    def test_specs_are_scanned_as_tracked_and_untracked_files(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            subprocess.run(["git", "init", "-q", str(root)], check=True)
            specs = root / "specs"
            specs.mkdir()
            (specs / "README.md").write_text(hygiene.INTERNAL_IDENTIFIERS[-1] + "\n")
            subprocess.run(["git", "-C", str(root), "add", "specs/README.md"], check=True)
            (specs / "vasco-spec.ts").write_text("a" * 64)
            _, problems = hygiene.check(hygiene.worktree_entries(root), hygiene.Allowlist({}, {}))
            self.assertIn("specs/README.md:1: private identifier/path", problems)
            self.assertIn("specs/vasco-spec.ts:1: unreviewed long hexadecimal literal", problems)


if __name__ == "__main__":
    unittest.main()
