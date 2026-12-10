---
description: Current Zion contract, offline migration and synthetic fixture regeneration.
---

# Compatibility

Zion leads its client contract. Matrix and native adapters follow the current
design. [ADR-007](../specs/decisions/adr-007-no-backward-compatibility.md)
supersedes the former compatibility-alias decision. A breaking storage change
requires a one-shot migration, not a legacy reader at runtime.

| Contract | Current identity |
| --- | --- |
| Binary and Nix package | `zion` |
| Private instance state | `.zion/` |
| HTTP | `zion_http_v1`, `POST /v1/<action>` |
| MCP | `zion-memory`, `POST /mcp` |
| Binding | `X-Zion-Binding`, `ZION_SESSION_BINDING` |
| Resource URIs | `zion://memory/<id>`, `zion://overflow/<handle>` |
| Memory IDs | lowercase Crockford Base32 `mem-<8>` |
| Request IDs | lowercase Crockford Base32 `req-<10>` |
| Storage | schema 3, records-array journal |
| Operational reports | `zion.performance-report/v1`, `zion.tool-surface/v1` |

The four `memory_*` tool names are unchanged. Supported MCP handshake
profiles and the discovery profile share the catalog; outdated product
identities, alternate MCP routes and text-only early MCP headers are not
supported. The runtime SDK and guest program interface are gone.

Use [instance migration](operations.md#migrate-an-instance) for previous
instances. Client configurations outside the instance and cached references
must be refreshed as part of cutover. Do not retry a pre-migration write
with a modified fingerprint under the same operation identity. Historical
receipts and their hashes are preserved as data; a changed request needs
a new operation and current revision.

Canonical contracts: [HTTP](../specs/domains/http-api.md),
[MCP](../specs/domains/mcp-surface.md), [identifiers](../specs/domains/identifiers.md),
[storage](../specs/domains/storage.md), [grants](../specs/domains/access.md),
[evidence](../specs/domains/learning.md).

## Synthetic frozen-reference fixture

The current [Rust integration replay](../crates/zion/tests/blackbox.rs) runs
an initialized disposable instance on loopback, with fictional identities
and a deterministic Rust inference driver. The checked-in scenario exercises
HTTP capture, writes, scope, evidence, retry, retrieval, forget/restore,
merge, MCP discovery/resources/overflow, stdio parity, extraction,
consolidation, checkpoint/restore behavior, import and refusals. It compares
every result and durable file with the frozen current-Rust transcript.
Generated clocks, random request and resource handles, signed tokens, local
paths and nondeterministic measurements are normalized; IDs, operation keys,
fingerprints, evidence and other semantic content are not. There are no
historical-reference exceptions.

```sh
nix develop -c just blackbox
# Explicitly re-record after an intentional, verified contract change:
ZION_RECORD_BLACKBOX=1 nix develop -c cargo test --locked --test blackbox
```

Recording cannot use an external instance. Inspect every changed response or
file and update the reviewed fixture pin before ordinary verification.

The original synthetic `fixtures/blackbox/base.tar.gz` is the old empty
instance from Git history; it is used only by migration testing, not golden
replay. It contains fake test-only credentials and neutral archive metadata.
The migration suite also constructs a populated journal with both old entry
formats, collisions and linked private state.

```sh
nix develop -c cargo test --locked --test instance_migration -- --nocapture
```

The retired execution research remains documented in
[ADR-003](../specs/decisions/adr-003-retire-codeact.md) and Git history.
