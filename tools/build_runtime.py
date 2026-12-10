"""Build a pinned portable Linux x86_64 runtime; never run npm lifecycle scripts."""

import argparse
import base64
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import tarfile
from urllib.request import urlopen

from matrixkit import default_binary

ROOT = Path(__file__).resolve().parents[1]


def typescript(zion, part="all", api_version=None):
    """The SDK declarations the release binary generates."""
    command = [str(zion), "sdk", "--part", part]
    if api_version is not None:
        command += ["--api-version", api_version]
    return subprocess.run(command, check=True, capture_output=True, text=True).stdout


def runtime_assets(root):
    """Prefer the Zion bundle layout; use a legacy Matrix bundle as a unit."""
    for relative in ("etc/zion", "etc/matrix"):
        directory = root / relative
        if directory.exists():
            if not directory.is_dir():
                raise ValueError(f"Expected runtime asset directory: {directory}")
            return directory
    raise FileNotFoundError(f"No etc/zion/ or etc/matrix/ runtime assets under {root}")


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def package(name, pin, cache):
    target = cache / "node_modules" / name
    archive_path = (
        cache / "archives" / (hashlib.sha256(pin["integrity"].encode()).hexdigest() + ".tgz")
    )
    if archive_path.exists():
        blob = archive_path.read_bytes()
    else:
        with urlopen(pin["tarball"], timeout=60) as response:
            blob = response.read(100 * 1024 * 1024)
    actual = "sha512-" + base64.b64encode(hashlib.sha512(blob).digest()).decode()
    if actual != pin["integrity"]:
        raise ValueError(f"Integrity mismatch: {name}")
    archive_path.parent.mkdir(parents=True, exist_ok=True)
    archive_path.write_bytes(blob)
    if target.exists():
        shutil.rmtree(target)
    with tarfile.open(fileobj=io.BytesIO(blob), mode="r:gz") as archive:
        for member in archive.getmembers():
            path = PurePosixPath(member.name)
            if path.is_absolute() or path.parts[0] != "package" or ".." in path.parts:
                raise ValueError("Unexpected archive path")
            if member.isfile():
                destination = target.joinpath(*path.parts[1:])
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_bytes(archive.extractfile(member).read())
                destination.chmod(0o755 if member.mode & 0o111 else 0o644)
    return target


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--binary-cache", type=Path)
    parser.add_argument(
        "--zion", "--matrix", type=Path, help="release binary (default: this checkout's build)"
    )
    args = parser.parse_args()
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=False)
    for path in ("bin", "lib", "lib64", "etc/zion", "bridge", "proc", "dev", "tmp", "licenses"):
        (root / path).mkdir(parents=True, exist_ok=True)
    assets = root / "etc/zion"
    pins = json.loads((ROOT / "runtime/dependencies.json").read_text())
    shell_pins = json.loads(
        (ROOT / "experiments/api-retrieval-shell/dependencies.json").read_text()
    )
    provenance = {}
    for name, pin in pins.items():
        if "binary" not in pin:
            continue
        binary_name = Path(pin["binary"]).name
        source = args.binary_cache / binary_name if args.binary_cache else None
        if source is None or not source.is_file():
            source = package(name, pin, args.cache) / pin["binary"]
        if sha(source) != pin["sha256"]:
            raise ValueError(f"Binary digest mismatch: {name}")
        shutil.copyfile(source, root / "bin" / binary_name)
        (root / "bin" / binary_name).chmod(0o755)
    for name, pin in shell_pins.items():
        directory = package(name, pin, args.cache)
        for license_file in directory.glob("*LICENSE*"):
            shutil.copyfile(license_file, root / "licenses" / (name + "-" + license_file.name))
    subprocess.run(
        [
            str(root / "bin/esbuild"),
            str(args.cache / "node_modules/just-bash/dist/bundle/browser.js"),
            "--bundle",
            "--platform=browser",
            "--format=esm",
            "--target=es2022",
            f"--alias:node:zlib={ROOT / 'experiments/api-retrieval-shell/no-zlib.js'}",
            f"--outfile={assets / 'just-bash.js'}",
        ],
        check=True,
        timeout=30,
    )
    subprocess.run(
        [
            "cc",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            str(ROOT / "tools/sandbox-launcher.c"),
            "-Wl,--dynamic-linker=/lib64/ld-linux-x86-64.so.2",
            "-o",
            str(root / "bin/launcher"),
        ],
        check=True,
        timeout=30,
    )
    libraries = subprocess.check_output(["ldd", str(root / "bin/workerd")], text=True)
    for library in re.findall(r"(/nix/store/[^\s()]+)", libraries):
        source = Path(library)
        subdir = "lib64" if source.name.startswith("ld-linux") else "lib"
        destination = root / subdir / source.name
        shutil.copyfile(source, destination)
        destination.chmod(0o755)
        provenance[str(destination.relative_to(root))] = str(source)
    if not (root / "lib64/ld-linux-x86-64.so.2").exists():
        # Nix ldd reports the system interpreter separately on some hosts.
        libc = Path(next(v for k, v in provenance.items() if k == "lib/libc.so.6"))
        source = libc.parent.parent / "lib64/ld-linux-x86-64.so.2"
        shutil.copyfile(source, root / "lib64/ld-linux-x86-64.so.2")
        (root / "lib64/ld-linux-x86-64.so.2").chmod(0o755)
        provenance["lib64/ld-linux-x86-64.so.2"] = str(source)
    for name in ("harness.js", "entry.js", "shell.js", "runner.capnp"):
        shutil.copyfile(ROOT / "runtime" / name, assets / name)
    (assets / "sdk.d.ts").write_text(typescript(args.zion or default_binary()))
    # Older pinned runners open /etc/matrix/runner.capnp. Keep that layout
    # usable without relying on an unpinned symlink: hash both sets of files
    # in the manifest, including the embedded sources and declarations.
    shutil.copytree(assets, root / "etc/matrix")
    dirty = bool(subprocess.check_output(["git", "status", "--porcelain"], cwd=ROOT).strip())
    manifest = {
        "schema": 1,
        "revision": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=ROOT, text=True
        ).strip(),
        "dirty": dirty,
        "platform": "linux-x86_64",
        "dependencies": {**pins, **shell_pins},
        "nixLibraries": provenance,
        "files": {str(p.relative_to(root)): sha(p) for p in sorted(root.rglob("*")) if p.is_file()},
    }
    (root / "runtime.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(json.dumps({"runtime": str(root), "sha256": sha(root / "runtime.json"), "dirty": dirty}))


if __name__ == "__main__":
    main()
