# Living Specs

This is the navigation map for Zion's public product requirements and
architectural decisions. Adoption is incremental: areas without a Living
Spec still use the existing [product documentation](../docs/INDEX.md).

Start with the [architecture overview](architecture/overview.md).
The [area map](vasco-spec.ts) connects source paths to their Living Specs.
During migration, every area keeps `requireSpec: false`; only existing
Living Spec files are registered.

<!-- vasco:auto-index:start -->

## specs/architecture

- [Architecture overview](architecture/overview.md)

## specs/decisions

- [ADR-001: Replace the Python service with a single Rust binary](decisions/adr-001-single-rust-binary.md)
- [ADR-002: Filesystem memory authority and Git checkpoints](decisions/adr-002-filesystem-git-memory.md)
- [ADR-003: Retire CodeAct guest execution](decisions/adr-003-retire-codeact.md)
- [ADR-004: Retain Matrix compatibility aliases](decisions/adr-004-matrix-compatibility-aliases.md)
- [ADR-005: Public product and private instances](decisions/adr-005-public-product-private-instances.md)
- [ADR-006: Separate deterministic recall from asynchronous inference](decisions/adr-006-separate-recall-from-inference.md)

## specs/domains

- [Client grants and memory scope](domains/access.md)
- [Scoped HTTP API and client transport](domains/http-api.md)
- [Agent-facing identifiers](domains/identifiers.md)
- [Observation, evidence and incremental learning](domains/learning.md)
- [Direct MCP tools, discovery and resources](domains/mcp-surface.md)
- [Scoped retrieval and automatic context](domains/retrieval.md)
- [Durable storage and recovery](domains/storage.md)

<!-- vasco:auto-index:end -->

## Workflow

Use Living Specs for durable requirements, `specs/decisions/` for accepted
architecture decisions, and `specs/changes/` for active change packages.
Closed changes are archived in Git history via Vasco-Closed trailers, not an
archive directory. Keep runbooks and evaluation evidence in `docs/`.

From the pinned development shell, run `vasco spec check`,
`vasco check --only=index` and `vasco spec audit`. The product's
`just verify` gate checks specs, index coverage and public hygiene.
Vasco parses the metadata statically; no TypeScript package is required.
