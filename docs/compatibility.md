# Compatibility and historical runtime experiments

## Current contract

Zion retains `zion_http_v1`, the current direct four-tool MCP surface and
the existing journal and projection formats. Historical Matrix CLI and
storage names remain accepted where documented. The Rust service can load
mixed legacy hexadecimal and short IDs, and storage schemas 1 and 2.
Operation identity, canonical JSON digests, evidence matching and
optimistic revisions remain authoritative. See [short identifiers](short-identifiers.md)
and [the storage bridge](storage-bridge.md).

The historical CodeAct tools (`memory_read`, `memory_execute`,
`memory_receipt`) and guest-program HTTP endpoints were retired before
the current release. The current server does not start a JavaScript or
shell sandbox. `zion sdk` still supports the historical TypeScript
schema identities, `/v1/receipt` resolves historical journal receipts
and storage transaction validation remains compatible. See
[the current direct MCP surface](direct-surface.md).

## Synthetic frozen-reference fixture

The `fixtures/blackbox` archive and transcript are synthetic test data,
regenerated from the historical Python 0.3.16 implementation. Only the
reference's initial runtime/machine and acceptance-project labels were
generalized for recording; the independent Python arithmetic, canonical
digests, journal, retrieval and evidence logic supplied the expected values.
The scenario uses fictional owner, projects, hosts, paths and claims. The
base is an empty legacy instance with conspicuously fake, test-only
credentials, zeroed tar owner/time metadata and no actual memories or
private observations. Ephemeral signed cursor/snapshot values are not kept.

```sh
nix develop -c cargo build --locked
nix develop -c python tools/blackbox.py --golden fixtures/blackbox \
  --zion target/debug/zion
```

The gate copies the synthetic base into a temporary directory, serves the
release binary on loopback and compares HTTP, MCP, CLI and instance file
results. A deterministic fake extractor exercises learning and consolidation.
It normalizes volatile dates, timings, request IDs and signed tokens and
independently translates new memory IDs and request fingerprints using the
documented short-ID rule. The fixture remains fixed during ordinary replay.

Intentional differences include the retired program execution mode, the
explicit fact-evidence candidate rule, the current extraction policy's
fingerprints, condensation/report fields, and the public Zion branding.
`fixtures/blackbox/mcp-v2.json` contains explicit replacement responses for
the changed MCP wire contract. The harness also checks direct/legacy HTTP
aliases, protocol discovery, stdio parity, scope, resource bounds and invalidated
overflow results. It does not normalize evidence bodies or arbitrary journal
differences to make a comparison pass.

The optional live-reference mode requires the operator to supply a separate
historical Python artifact; the retired implementation is not shipped in this
product tree. To regenerate public fixtures use a freshly initialized,
identity-sanitized reference with `--record`, never a copied private instance.
Review every changed digest/ID and update the narrow hygiene allowance after
the live comparison and golden replay pass.

## CodeAct experiments

The `runtime/` and `experiments/` directories preserve historical TS/JS
SDK and isolated-shell research tooling, not a deployed execution surface.
The Linux development tools can build the pinned experimental runtime and
run the synthetic probes using explicitly provided binaries and output paths.
They are optional and not required by the static Zion server.

The useful design lessons are independent of the old runtime:

- A small typed API and bounded structured results support composition
  without placing the full memory corpus in context.
- Authorization precedes retrieval. Reads should use a scoped, consistent
  snapshot, and a multi-write request needs one durable transaction boundary,
  checked revisions and a replay receipt.
- Typed SDK generation and guest-language compilation are not authority
  checks. Validate calls at the broker, bound execution and output, and
  independently verify isolation in a dedicated test environment.
- Shell and script input should be data with explicit ownership, not
  implicitly granted host access. Do not make a sandbox feasibility probe
  evidence of production containment.
- Measure cold start, warm reuse, compiler work, host/guest transfer,
  memory footprint and end-to-end task quality separately. Preserve an
  equal-result baseline and use synthetic inputs.

For current deployment, use the direct MCP service rather than enabling
historical guest execution. Reintroducing a program runtime would need
a separate design, security review and acceptance suite.
