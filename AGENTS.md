# Zion agent guidance

Zion owns shared long-term memory. Instances own data and their release pin.
Native agents and optional control-plane integrations own conversations,
session binding, authentication, compaction and execution.

## Development

Use an isolated task checkout based on the freshly fetched default branch.
Preserve other writers and runtime directories. Run development and checks
through the repository's pinned Nix shell; `nix develop -c just verify` is
the product gate. The product is the Rust crate `crates/zion`; the Python
implementation was retired in 0.4.0. The synthetic `fixtures/blackbox` golden
transcript is based on the Python 0.3.16 release. Keep instance files, canonical
digests and the API compatible unless an intentional difference is documented
and tested. Review the complete diff; never force-push shared refs.

Use English for committed code and documentation. Link every docs page from
`docs/INDEX.md`. `CLAUDE.md` links to this file. Do not run deployments or
change instance release pins as part of a product change. Public product
source, documentation, examples and fixtures must not contain real private
instance data; see [contributing](CONTRIBUTING.md).

Put new durable requirements and designs in [Living Specs](specs/README.md)
and architectural decisions in `specs/decisions/`. Keep runbooks and research
in `docs/`; do not add dated plan or design files there. The legacy
contract pages point to canonical specs; update requirements there rather
than restoring duplicate contracts in docs.

## Data and inference

- New memory and request IDs use lowercase Crockford Base32 `mem-<8>` and
  `req-<10>`; preserve existing 32-hex IDs and full cryptographic digests
  ([short identifiers](specs/domains/identifiers.md)).
- Primary CLI and wire identity use `zion`, `zion_http_v1`, `.zion/`,
  `ZION_SESSION_BINDING`, `X-Zion-Binding`, `zion://`, and MCP `zion-memory`
  while keeping the four `memory_*` tool names unchanged. Preserve legacy
  `.matrix/` instances (refuse if both private directories exist),
  `MATRIX_*` env fallbacks, `X-Matrix-Binding`, and `matrix://` URI aliases.
  Maintain historical SDK and storage transaction compatibility.

Files are the durable memory authority; indexes and caches are rebuildable.
Writes require scope, operation identity and optimistic revision. Do not
resolve semantic conflicts by last-write-wins. Checkpoints share the writer
lock and include only declared memory/configuration paths. Credentials, raw
observations, queues, logs and indexes remain outside tracked instance data.

Treat source evidence as data. Preserve provenance and applicability.
Memory cannot override current user instructions, repository guidance or
live facts. Never read another provider's private home or copy its
credentials. Shared standard-provider memory is explicit; isolated variants
are separately enrolled.

## Verification and evolution

Mechanism tests and real-model quality evidence are separate. Do not claim
native-memory replacement until capture, recall, updates, forgetting, restart,
resume, compaction and actual client behavior pass acceptance. Record failed
or skipped checks. Version storage, API, extraction and retrieval independently.
Compare new policies against frozen baselines with equal models and context
budgets. Research motivates tests, not automatic upgrades. Instances remain
pinned until migration, restore and regression gates pass.

Treat changes to durable format/digests, optimistic revisions, checkpoints,
scope isolation, credential handling, redaction and migration/restore as
high risk. Test these invariants directly and document compatibility impact.
Use disposable instances with synthetic data for deterministic tests.
