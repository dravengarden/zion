# ADR-004: Retain Matrix compatibility aliases

Status: superseded by [ADR-007](adr-007-no-backward-compatibility.md).

This record describes the former decision, not a current product contract.

## Context

Renaming the memory product to Zion must not require rewriting existing
instances, identifiers, operation receipts or trusted client launch
configuration. A compatibility alias is not a separate service identity.

## Decision

Use the primary Zion identity and retain the supported historical aliases:

| Contract | Primary | Retained compatibility |
| --- | --- | --- |
| Executable/package | `zion` | `matrix` alias of the same binary |
| Private instance state | `.zion/` | Existing `.matrix/` |
| Client environment | `ZION_SESSION_BINDING` | `MATRIX_SESSION_BINDING` fallback |
| Binding header | `X-Zion-Binding` | `X-Matrix-Binding` |
| Resource schemes | `zion://` | `matrix://` |
| Archived SDK label | `zion-ts-v1` | `matrix-ts-v1` |

The API remains `zion_http_v1`, MCP server identity is `zion-memory`,
and the four `memory_*` tool names are unchanged. Bindings, aliases and
resource URIs must preserve scope, validation and retry identity. Reject
conflicting binding headers and dual private directories. Do not
automatically migrate legacy instance state.

Service templates prefer `ZION_COMMAND` and `ZION_INSTANCE` with the
`MATRIX_COMMAND` and `MATRIX_INSTANCE` fallbacks and retain the legacy
environment-file locations. Keep the historical `matrix.tool-surface/v1`
report schema and capture exclusion of the old Matrix recall-context header.
Historical evaluation utilities still accept their `--matrix` binary option.

## Consequences

- Existing readers and launch descriptors can move to the new binary
  without changing their scoped data or supported names.
- Aliases share the same writer lock and authorization context, not
  another quota, cache or execution mode.
- Compatibility does not reinstate retired CodeAct tools, nor justify
  rolling back to a reader that cannot parse newer IDs or journal schemas.

See [the HTTP/transport contract](../domains/http-api.md),
[the MCP contract](../domains/mcp-surface.md),
[identifiers](../domains/identifiers.md) and
[instance initialization](../../crates/zion/src/cli.rs).
