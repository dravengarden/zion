# ADR-007: Zion leads; migrate instances instead of keeping aliases

Status: accepted. Supersedes [ADR-004](adr-004-matrix-compatibility-aliases.md)
and amends the historical compatibility provisions of ADR-001 and ADR-003.

## Context

Zion owns the shared-memory contract. Matrix and native client integrations
consume it. Multiple product identities, mixed journal formats and retired
execution interfaces complicate verification, ownership and maintenance.
Existing memory is valuable regardless of the product generation that wrote it.

## Decision

Use the best current Zion design. Its clients must follow the current
contract, not preserve older Zion names, schemas or launch flags at runtime.
MCP standard protocol profiles are explicit supported interfaces, not
aliases for retired Zion products. Keep exactly the four memory tools.

Breaking storage changes ship an explicit, one-shot, offline migration
command. It validates a clean instance under the writer and maintenance
locks, supports a write-free preview, allocates current identifiers with
collision handling, rewrites references, preserves memory counts, revisions,
visibility and operation history, and commits a local Git checkpoint.
Unknown or inconsistent data is refused, never silently discarded.
The mapping remains private; services do not resolve old IDs through it.

For the 0.5.0 cutover use storage schema 3 (a single records-array entry
format), typed short IDs, and the sole `.zion/` state directory. The
canonical encoding and full cryptographic identities do not change.
Keep no historical SDK, guest transaction layer, route alias or telemetry
labels for retired execution.

## Consequences

- Coordinate upgrades: stop the old generation, migrate and verify its
  single instance, refresh client contracts and caches, then repin.
- A rollback across the migration requires the matching pre-migration
  Git checkpoint and private data backup, not merely an older executable.
- Keep the Rust golden fixture frozen during ordinary verification;
  explicitly rebaseline and review synthetic expectations for deliberate
  changes.
- Historical research and implementation are available in Git history,
  not executable compatibility surfaces in the product.

See [identifiers](../domains/identifiers.md),
[storage](../domains/storage.md), [HTTP API](../domains/http-api.md),
[MCP](../domains/mcp-surface.md) and [operations](../../docs/operations.md).
