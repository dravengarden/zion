# Zion

Zion is a filesystem-backed, shared long-term memory service for coding
agents. It learns evidence-backed project knowledge, preferences, decisions,
procedures and pitfalls, then retrieves relevant memories for later sessions.
Agents can correct or logically forget memories without changing their native
conversation or execution runtime.

- Scope and authorization are checked before retrieval.
- Durable memory is a journal and Markdown records; search indexes are rebuildable.
- Observations are queued and reflected on in the background by an opt-in extractor.
- The MCP server exposes four typed tools: `memory_search`, `memory_get`,
  `memory_put`, and `memory_forget`.
- Git checkpoints support recovery without making Git the request transaction system.

Zion is a standalone Rust service. Clients can use scoped HTTP or MCP stdio
directly; integration with the Matrix agent control plane is optional.
Keep each instance, its data and its release pin in a separate private
repository. Never put instance credentials, conversations or evaluation
archives in the product repository.

## Quickstart

The pinned Nix development shell and static Linux package provide a
reproducible build.

```sh
git clone https://github.com/dravengarden/zion.git
cd zion
nix build .#zion
result/bin/zion init --instance "$HOME/zion-example" \
  --owner alice --project example --runtime local --machine host-a
result/bin/zion serve --instance "$HOME/zion-example" --bind 127.0.0.1 --port 7331
```

In another terminal, connect a client using the generated private configuration:

```sh
printf '%s\n' '{"query":"release instructions"}' |
  result/bin/zion call --config "$HOME/zion-example/.zion/claude.json" search
```

For an MCP client's stdio server command, use
`result/bin/zion mcp --config "$HOME/zion-example/.zion/claude.json"`, with
absolute paths in the client configuration. Initialization generates separate
client credentials. Learning is disabled until an extractor is explicitly
configured; an empty instance returns no relevant memories. See
[instance operations](docs/operations.md) for capture, worker setup, client
enrollment and recovery.

## Compatibility

Zion defines the current design; clients, including Matrix, follow it.
The HTTP contract is `zion_http_v1`; the MCP server uses `zion-memory`,
`POST /mcp`, `zion://` URIs and `X-Zion-Binding`, the host override is
`ZION_SESSION_BINDING`, and the instance private directory is `.zion/`.
The four `memory_*` tool names are unchanged. Memory and request IDs are
typed short IDs. There are no legacy runtime aliases or historical SDKs.

Before starting the new service against existing data, stop the instance,
checkpoint and back up private state, then run:

```sh
zion migrate-instance --instance "$HOME/zion-example" --dry-run
zion migrate-instance --instance "$HOME/zion-example"
```

Migration preserves data and records the old-to-new ID map privately.
See the [compatibility guide](docs/compatibility.md) for the current
contract and [instance operations](docs/operations.md#migrate-an-instance)
for cutover, verification and rollback.

## Development

All product code, maintenance tools and checks are Rust; Vasco uses its
required static TypeScript spec configuration. The release contains only
`zion`; build the workspace for the explicit `zion-tools` operator CLI.

```sh
nix develop -c just verify
nix build .#zion
```

See [contributing](CONTRIBUTING.md), [security](SECURITY.md), the
[documentation index](docs/INDEX.md), [Living Specs](specs/README.md),
[architecture](specs/architecture/overview.md), [the MCP surface](specs/domains/mcp-surface.md)
and [research evidence](docs/research.md).

Zion is available under the [MIT License](LICENSE).
