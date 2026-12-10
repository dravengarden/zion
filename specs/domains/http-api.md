# Scoped HTTP API and client transport

Zion owns authentication, bound operations and the authoritative writer.
Both the direct HTTP API and the [MCP surface](mcp-surface.md) use the
same [access](access.md), [storage](storage.md) and
[retrieval](retrieval.md) contracts. See [compatibility](../../docs/compatibility.md)
for the frozen-reference fixture.

## HTTP contract

### req-x38p7m: The zion_http_v1 wire contract

`zion_http_v1` names the HTTP API (manifest `api_version: 1`), not an extra
wire field. `POST /v1/<action>` takes a JSON object with `binding` (required
for scoped actions) and `payload` (default empty object). Return HTTP 200
and the JSON result, or a failure status with `error` and `message`.
`GET /healthz` gives readiness/version without auth; unknown paths/actions
return 404. Retain `status`, `checkpoint`, `report`, `feedback`, `observe`,
`context`, `search`, `get`, `get_batch`, `put`, `forget`, `merge`, `query`,
`read`, `list` and `receipt`. Historical search differs from typed
query/read/list views. For `get` and `get_batch`, a legacy 32-hex memory ID
returns HTTP 400 `invalid` with a syntax-only hint: migration replaced
hexadecimal IDs with `mem-<8>` short IDs, and the operator mapping is in
`.zion/migrations/legacy-id-map.json`. Never echo or resolve the supplied
legacy ID.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::legacy_memory_reads_refuse_with_migration_hint`
- Verified-by: `check:blackbox`

### req-4p9m2x: Authenticate and authorize before access

Every POST, including discovery, needs a valid instance bearer (401 on
failure). Reject an Origin authority differing from Host. The principal
fixes owner, provider, runtime, project grants and operator privilege.
Bind trusted project/machine/session; require a granted project and same
owner/matching scope (user, project, machine, provider or task/session).
Filter before ranking; ordinary recall exposes only active, unexpired
records. Checkpoint/report/feedback/manual merge require operator privilege;
non-operator status returns only readiness/version.

- Verified-by: `test:crates/zion/src/model/principal.rs::every_enrolled_provider_is_its_own_principal`
- Verified-by: `check:blackbox`

### req-r8n3c5: Bound the transports

Bundled transport is loopback HTTP only. POSTs need `application/json` and
Content-Length 1–524,288 bytes; no transfer encoding or query-string paths.
MCP GET and DELETE are refused (405).
Limit concurrent connections to 32, server socket timeouts to 10 seconds,
header lines to 64 KiB, parsed headers to 100 and MCP binding headers
to 2,048 bytes. Stdio frames: 1 MiB; relay HTTP response bodies: 2 MiB
plus 64 KiB (bundled `/v1` client: 512 KiB).

## Binding and transport

### req-6q9t4h: One route and binding identity

`POST /mcp` reads its JSON binding only from `X-Zion-Binding`
(case-insensitive header name). Reject conflicting duplicate values.
The `/v1` API uses the body binding and rejects conflicting current
binding headers. No other MCP path or binding header is supported.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::http_requires_zion_route_and_binding`

### req-w4c7n2: Stdio relay

`zion mcp --config <private-client.json>` relays newline-delimited JSON-RPC
with private, nonsymlink config, the Zion binding header and mirrored
modern routing metadata. Preserve request IDs; valid notifications have
no reply (HTTP 202). Reject unknown command options. Golden replay checks
stdio/HTTP parity.

- Verified-by: `check:blackbox`

### req-8t3k6m: Host binding override

`ZION_SESSION_BINDING` is the sole host override. An unset or empty value
retains configured binding; a nonempty override must contain exactly
project, machine and session. Refuse invalid overrides without logging
their content.

- Verified-by: `test:crates/zion/src/adapters.rs::session_binding_uses_only_explicit_override`

## Typed views and retired interfaces

### req-s5n8p3: Revision reads and paging snapshots

`/v1/read` takes 1–40 `{id, revision}` refs, optional snapshot and
body/evidence view, budget 512–65,536 bytes (default 65,536). Return matching
record, `changed` with `currentRevision` for a different eligible revision,
or `unavailable`. Opaque signed tokens bind to the resolved binding,
journal sequence, TTL 30 seconds. Invalid/stale tokens
require fresh search/list; cursors must also match filters.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`
- Verified-by: `check:blackbox`

### req-n7q3p6: Retire guest execution

No runtime SDK generation, guest execution, direct-route alias or
program form of search is supported. Retire `memory_read`,
`memory_execute`, `memory_receipt`, `/mcp/blitz`, `/v1/read_program`,
`/v1/execute_program`, and the old SDK resource. `/v1/receipt` resolves
scoped atomic merge receipts, otherwise status unknown. The service
does not accept old product identifiers or storage formats. See
[ADR-007](../decisions/adr-007-no-backward-compatibility.md).

- Verified-by: `test:crates/zion/tests/blackbox.rs::rust_binary_golden_replay`
- Verified-by: `check:blackbox`
