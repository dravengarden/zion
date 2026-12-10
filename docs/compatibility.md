---
description: Frozen-reference fixture provenance, regeneration and historical CodeAct research.
---

# Compatibility and historical runtime experiments

## Current contract

Use the [Living Specs](../specs/README.md) for compatibility requirements:

- [HTTP API and transport](../specs/domains/http-api.md) and
  [direct MCP](../specs/domains/mcp-surface.md) — current routes, tools,
  supported protocols and retired program endpoints.
- [Identifier and digest compatibility](../specs/domains/identifiers.md)
  and [storage](../specs/domains/storage.md) — mixed IDs/journals, receipts,
  upgrade and restore.
- [Grants](../specs/domains/access.md) and [evidence](../specs/domains/learning.md) —
  authorization, source validation and revision policy.
- [ADR-003](../specs/decisions/adr-003-retire-codeact.md) and
  [ADR-004](../specs/decisions/adr-004-matrix-compatibility-aliases.md) —
  historical CodeAct retirement and retained Matrix aliases.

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
[short-ID rule](../specs/domains/identifiers.md). The fixture remains fixed
during ordinary replay.

Intentional differences include the retired program execution mode, the
explicit fact-evidence candidate rule, the current extraction policy's
fingerprints, condensation/report fields, and the public Zion branding.
`fixtures/blackbox/mcp-v2.json` contains explicit replacement responses for
the changed MCP wire contract. The harness also checks direct/legacy HTTP
aliases, protocol discovery, stdio parity, scope, resource bounds and invalidated
overflow results. The harness compares unaffected evidence and journal fields
without blanket content normalization; it has named intentional-difference
exceptions in addition to the explicit MCP fixture. These exceptions are not
assertions of the new values.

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

The experiments motivated design lessons independent of the old runtime;
current requirements are in the specs linked above:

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

See [ADR-003](../specs/decisions/adr-003-retire-codeact.md) for the accepted
retirement decision and prerequisites for any future runtime.
