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
query/read/list views.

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

## Binding and transport aliases

### req-6q9t4h: One route and binding identity

`POST /mcp` and `/mcp/direct` share the handler, authorization, writer and
overflow state. Read JSON binding from `X-Zion-Binding` or
`X-Matrix-Binding` (case-insensitive names). Reject conflicting values,
including differing duplicates; accept identical aliases. The `/v1`
API uses the body binding but also rejects conflicting binding headers.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::http_binding_header_aliases_and_conflicts`

### req-w4c7n2: Stdio relay

`zion mcp --config <private-client.json>` relays newline-delimited JSON-RPC
with private, nonsymlink config, both binding headers and mirrored modern
routing metadata. Preserve request IDs; valid notifications have no reply
(HTTP 202). `--surface legacy` and `--surface direct` are aliases, not A/B
routing. Golden replay checks stdio/HTTP parity.

- Verified-by: `check:blackbox`

### req-8t3k6m: Binding environment aliases

Prefer `ZION_SESSION_BINDING`; fall back to `MATRIX_SESSION_BINDING` only
when unset. A selected empty value retains configured binding; a nonempty
override must contain exactly project, machine and session. Warn on
different values without printing them; refuse an invalid primary value.

- Verified-by: `test:crates/zion/src/adapters.rs::zion_session_binding_takes_precedence_over_legacy_env`

## Typed views and historical compatibility

### req-s5n8p3: Revision reads and paging snapshots

`/v1/read` takes 1–40 `{id, revision}` refs, optional snapshot and
body/evidence view, budget 512–65,536 bytes (default 65,536). Return matching
record, `changed` with `currentRevision` for a different eligible revision,
or `unavailable`. Opaque signed tokens bind to the resolved binding,
journal sequence and snapshot stage, TTL 30 seconds. Invalid/stale tokens
require fresh search/list; cursors must also match filters.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `check:blackbox`

### req-n7q3p6: Retire guest execution

Retire `memory_read`, `memory_execute`, `memory_receipt`, `/mcp/blitz`,
`/v1/read_program`, `/v1/execute_program`, old SDK resource and program
form of search. `zion sdk` retains `zion-ts-v1` and `matrix-ts-v1`
with identical declarations. `/v1/receipt` resolves historical schema-2
batch receipts for the matching binding, otherwise status unknown.
Keep storage transaction validation, not guest execution. See
[compatibility aliases](../decisions/adr-004-matrix-compatibility-aliases.md).

- Verified-by: `test:crates/zion/src/schema.rs::sdk_labels_share_identical_declarations`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `check:blackbox`
