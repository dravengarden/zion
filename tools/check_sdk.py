"""Strict-check generated context with the exact pinned TypeScript compiler."""

import argparse
import json
from pathlib import Path
import subprocess
import tempfile

from build_runtime import package, runtime_assets, typescript
from matrixkit import default_binary

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, help="also verify a packaged SDK (Zion or Matrix)")
    parser.add_argument(
        "--zion", "--matrix", type=Path, help="release binary (default: this checkout's build)"
    )
    args = parser.parse_args()
    zion = args.zion or default_binary()
    sdk = typescript(zion)
    if args.runtime:
        assets = runtime_assets(args.runtime)
        if not (assets / "just-bash.js").is_file():
            raise ValueError(f"Missing runtime shell bundle in {assets}")
        packaged = (assets / "sdk.d.ts").read_text()
        if packaged != sdk and packaged.startswith(
            "// Generated from Matrix runtime schemas. API: matrix-ts-v1\n"
        ):
            # The legacy heading is supported by the current release; compare
            # every declaration, rather than accepting a different SDK schema.
            sdk = typescript(zion, api_version="matrix-ts-v1")
        if packaged != sdk:
            raise ValueError(f"Packaged SDK does not match {zion}: {assets / 'sdk.d.ts'}")
    name = "@typescript/typescript-linux-x64"
    pin = json.loads((ROOT / "runtime/dependencies.json").read_text())[name]
    compiler = package(name, pin, args.cache) / "lib/tsc"
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        (root / "sdk.ts").write_text(sdk)
        (root / "context.ts").write_text(typescript(zion, "read") + typescript(zion, "write"))
        (root / "sample.ts").write_text("""import type {ReadContext, WriteContext} from "./sdk";
export async function read({memory, shell}: ReadContext): Promise<unknown> {
  const found = await memory.search({query: "verification", mode: "auto"});
  const records = found.hits.length ? await memory.read({refs: found.hits.map(h => h.ref), snapshot: found.snapshot}) : null;
  if (records) for (const item of records.items) if (item.status === "ok") console.log(item.record.body);
  return await shell.exec({command: "jq", args: [".hits[].ref"], stdin: JSON.stringify(found)});
}
export async function write({memory}: WriteContext): Promise<void> {
  await memory.put({scope: "project", topic: "verification", title: "Verification", kind: "procedure", body: "Run checks.", expected_revision: 0, sources: [{event: "observed:user", quote: "Run checks."}]});
}
export async function rejects({memory}: ReadContext): Promise<void> {
  // @ts-expect-error Strict declaration rejects unknown options.
  await memory.search({query: "x", madeUp: true});
  // @ts-expect-error A readonly context has no mutations.
  await memory.forget({id: "x", expected_revision: 1});
  const found = await memory.search({query: "x"});
  // @ts-expect-error SDK results are immutable.
  found.hits.push({});
  // @ts-expect-error Revision and ID are required together.
  await memory.read({refs: [{id: "x"}]});
}
""")
        subprocess.run(
            [
                str(compiler),
                "--noEmit",
                "--strict",
                "--exactOptionalPropertyTypes",
                "--noUncheckedIndexedAccess",
                "--noImplicitOverride",
                "--noFallthroughCasesInSwitch",
                "--noUnusedLocals",
                "--noUnusedParameters",
                "--target",
                "ES2022",
                "--module",
                "ESNext",
                "--moduleResolution",
                "bundler",
                *map(str, root.glob("*.ts")),
            ],
            check=True,
            timeout=30,
        )
    print(json.dumps({"compiler": pin["version"], "strictSdk": "passed", "negativeAssertions": 4}))


if __name__ == "__main__":
    main()
