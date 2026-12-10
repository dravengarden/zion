"""Prepare a pinned browser-only just-bash probe bundle without npm lifecycle scripts."""

import argparse
import base64
import hashlib
import io
import json
from pathlib import Path, PurePosixPath
import subprocess
import tarfile
from urllib.request import urlopen

ROOT = Path(__file__).resolve().parent


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--directory", type=Path, required=True)
    parser.add_argument("--esbuild", type=Path, required=True)
    args = parser.parse_args()
    directory = args.directory.resolve()
    directory.mkdir(parents=True, exist_ok=True)
    lock = json.loads((ROOT / "dependencies.json").read_text())
    for name, package in lock.items():
        with urlopen(package["tarball"], timeout=30) as response:
            blob = response.read()
        integrity = "sha512-" + base64.b64encode(hashlib.sha512(blob).digest()).decode()
        if integrity != package["integrity"]:
            raise ValueError(f"Integrity mismatch: {name}")
        target = directory / "node_modules" / name
        with tarfile.open(fileobj=io.BytesIO(blob), mode="r:gz") as archive:
            for member in archive.getmembers():
                path = PurePosixPath(member.name)
                if path.is_absolute() or path.parts[0] != "package" or ".." in path.parts:
                    raise ValueError("Unexpected archive path")
                if member.isfile():
                    destination = target.joinpath(*path.parts[1:])
                    destination.parent.mkdir(parents=True, exist_ok=True)
                    destination.write_bytes(archive.extractfile(member).read())
    source = directory / "node_modules/just-bash/dist/bundle/browser.js"
    output = directory / "just-bash-bundled.js"
    subprocess.run(
        [
            str(args.esbuild.resolve(strict=True)),
            str(source),
            "--bundle",
            "--platform=browser",
            "--format=esm",
            "--target=es2022",
            f"--alias:node:zlib={ROOT / 'no-zlib.js'}",
            f"--outfile={output}",
            f"--metafile={directory / 'bundle-meta.json'}",
        ],
        check=True,
        timeout=30,
    )
    print(
        json.dumps(
            {"bundle": str(output), "sha256": hashlib.sha256(output.read_bytes()).hexdigest()}
        )
    )


if __name__ == "__main__":
    main()
