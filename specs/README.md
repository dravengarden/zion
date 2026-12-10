# Living Specs

This is the canonical map for Zion's public product requirements and
architectural decisions. The former contract pages in [docs](../docs/INDEX.md)
are navigation pointers; runbooks, fixture procedures, performance methods,
evaluation datasets and research evidence remain in docs.

Start with the [architecture overview](architecture/overview.md).
The [area map](vasco-spec.ts) connects source paths to their Living Specs.
All current areas map to Living Specs. HTTP and MCP have separate specs
within the shared surface area. Source path mappings use exact files rather
than broad module globs. The `integration` area retains the relevant specs
for the CLI and native adapter entrypoints; these files still mix independent
command, worker, capture and transport responsibilities. Their paths are not
duplicated in unrelated areas. Cross-interface test-only files are linked by
verification anchors rather than treated as production policy boundaries.
The architecture, mcp-surface, identifiers, storage, access, learning,
retrieval and evaluation areas set `requireSpec: true`: they have Living
Specs and focused
paths with only the shared invariants listed below. The integration area
keeps `requireSpec: false` until the independent command and adapter
responsibilities have their own file boundaries. Its changes still use the
linked specs through ordinary spec triage.

## Shared implementation invariants

The following are intentional overlaps in the area map. Paths are relative
to `crates/zion/src/`. A dependency on another module alone does not make
that module part of the consuming area's paths.

| Path | Areas | Shared invariant |
| --- | --- | --- |
| `api.rs` | access, mcp-surface, retrieval | Binding-signed snapshots and bounded typed views |
| `json.rs` | identifiers, storage | Canonical encoding of digest inputs and journal bytes |
| `mcp.rs` | access, mcp-surface | Scoped resources and overflow revalidation |
| `metrics.rs` | identifiers, mcp-surface | Request correlation and closed telemetry |
| `model.rs` | access, mcp-surface | Stable refusal code, status and body |
| `model/identifiers.rs` | access, identifiers | Strict identity syntax, including binding identities |
| `model/primitives.rs` | learning, retrieval, storage | Text validation, terms and credential redaction |
| `model/time.rs` | learning, retrieval, storage | Evidence ordering, expiry and durable UTC timestamps |
| `retrieval.rs` | access, learning, retrieval | Scoped eligibility, stale candidates and ranking |
| `service/dispatch.rs` | access, mcp-surface | Authenticated bound operation dispatch |
| `service/transport.rs` | access, mcp-surface | Transport authorization and current binding |
| `store/journal.rs` | identifiers, storage | Typed-ID replay and projection identity |
| `store/mutations.rs` | access, learning, mcp-surface, storage | Evidence-validated scoped revisions and explicit write policy |
| `store/observations.rs` | learning, storage | Durable capture, jobs and evidence retention |
| `store/queries.rs` | access, identifiers, retrieval | Bare-ID lookup, scoped eligibility and browse ordering |
| `text.rs`, `unicode_tables.rs`, `../../zion-tools/src/unicode.rs` | learning, retrieval | Fixed Unicode and span normalization |
| `oracle.rs` | retrieval, evaluation | Frozen-corpus ranking and measurement |
| `migration/instance.rs` | identifiers, storage | Offline allocation and verified storage cutover |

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
- [ADR-007: Zion leads; migrate instances instead of keeping aliases](decisions/adr-007-no-backward-compatibility.md)

## specs/domains

- [Client grants and memory scope](domains/access.md)
- [Scoped HTTP API and client transport](domains/http-api.md)
- [Private evaluation and operator tooling](domains/evaluation.md)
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

From the pinned development shell, run `vasco spec check --strict`,
`vasco check --only=index` and `vasco spec audit`. The product's
`just verify` gate checks specs, index coverage, public hygiene and the
existing deterministic mechanism checks. Named check anchors resolve to
recipes in [justfile](../justfile); Rust tests use file-qualified names.
A missing anchor is a coverage gap, not evidence of a passing test.
Vasco parses the metadata statically; no TypeScript package is required.
