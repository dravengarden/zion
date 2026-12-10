# ADR-003: Retire CodeAct guest execution

Status: accepted.

## Context

Historical CodeAct experiments explored typed TypeScript/JavaScript
memory composition and isolated shell execution. Static SDK types and
guest-language compilation were never sufficient authority checks, and
synthetic sandbox probes were not evidence of production containment.
Native agents already own execution.

## Decision

Provide one typed direct MCP memory catalog, not a separate guest runtime.
Retire `memory_read`, `memory_execute`, `memory_receipt`, `/mcp/blitz`,
`/v1/read_program`, `/v1/execute_program` and the historical SDK resource.
The current server does not load an execution runtime or start a guest
JavaScript or shell sandbox. The direct/legacy route and launch aliases
refer to the same catalog, writer and resource state.

Keep historical TypeScript SDK generation, schema-2 journal receipts and
validated staged transaction support for offline compatibility. The
historical 0.2.3 storage bridge read schemas 1 and 2 without executing
guest programs or appending batch operations, providing a rollback floor
at that time. Its executable is not shipped by the current product.
Current rollback also requires support for short memory IDs.

## Consequences

- Agents compose bounded reads and explicit writes using the four
  current tools; authorization and evidence checks remain server-owned.
- The `runtime/` and `experiments/` trees are historical research tooling,
  not a deployed execution surface.
- Refresh discovery caches when rolling forward from retired catalogs.
- Any future guest runtime requires a separate design, security assessment
  and acceptance suite; archived schemas are not authorization to execute.

See [the current MCP contract](../domains/mcp-surface.md),
[HTTP and historical API compatibility](../domains/http-api.md),
[historical experiments](../../docs/compatibility.md#codeact-experiments)
and the [storage bridge](../../docs/storage-bridge.md).
