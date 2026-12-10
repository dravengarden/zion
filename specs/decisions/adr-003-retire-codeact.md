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
JavaScript or shell sandbox. [ADR-007](adr-007-no-backward-compatibility.md)
removes the route/launch aliases, historical SDK generation and staged
transaction implementation. Existing journal receipts are migrated offline,
not kept as legacy readers. Current atomic merge uses the shared writer.

## Consequences

- Agents compose bounded reads and explicit writes using the four
  current tools; authorization and evidence checks remain server-owned.
- Retired runtime and research tooling is removed from the product tree;
  its implementation is available in Git history.
- Refresh discovery caches when rolling forward from retired catalogs.
- Any future guest runtime requires a separate design, security assessment
  and acceptance suite; archived schemas are not authorization to execute.

See [the current MCP contract](../domains/mcp-surface.md),
[HTTP and retired interfaces](../domains/http-api.md) and
[storage migration](../domains/storage.md).
