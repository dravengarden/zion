# Scoped HTTP and direct MCP surface

Zion owns authorization and memory; public Blitz MCP v2 supplies the wire
profile, discovery, catalog and resource policies. See
[identifiers](identifiers.md), [direct surface](../../docs/direct-surface.md)
and [compatibility](../../docs/compatibility.md). The product gate includes
the [black-box replay](../../tools/blackbox.py), notably transport/auth,
`read-bad-snapshot`, `list-bad-cursor` and `check_v2_surface`.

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

- Verified-by: `check:verify`

### req-4p9m2x: Authenticate and authorize before access

Every POST, including discovery, needs a valid instance bearer (401 on
failure). Reject an Origin authority differing from Host. The principal
fixes owner, provider, runtime, project grants and operator privilege.
Bind trusted project/machine/session; require a granted project and same
owner/matching scope (user, project, machine, provider or task/session).
Filter before ranking; ordinary recall exposes only active, unexpired
records. Checkpoint/report/feedback/manual merge require operator privilege;
non-operator status returns only readiness/version.

- Verified-by: `test:crates/zion/src/model.rs::every_enrolled_provider_is_its_own_principal`
- Verified-by: `check:verify`

### req-r8n3c5: Bound the transports

Bundled transport is loopback HTTP only. POSTs need `application/json` and
Content-Length 1–524,288 bytes; no transfer encoding or query-string paths.
MCP GET and DELETE are refused (405).
Limit concurrent connections to 32, server socket timeouts to 10 seconds,
header lines to 64 KiB, parsed headers to 100 and MCP binding headers
to 2,048 bytes. Stdio frames: 1 MiB; relay HTTP response bodies: 2 MiB
plus 64 KiB (bundled `/v1` client: 512 KiB).

### req-6q9t4h: One route and binding identity

`POST /mcp` and `/mcp/direct` share the handler, authorization, writer and
overflow state. Read JSON binding from `X-Zion-Binding` or
`X-Matrix-Binding` (case-insensitive names). Reject conflicting values,
including differing duplicates; accept identical aliases. The `/v1`
API uses the body binding but also rejects conflicting binding headers.

- Verified-by: `test:crates/zion/src/service.rs::http_binding_header_aliases_and_conflicts`

### req-w4c7n2: Stdio relay

`zion mcp --config <private-client.json>` relays newline-delimited JSON-RPC
with private, nonsymlink config, both binding headers and mirrored modern
routing metadata. Preserve request IDs; valid notifications have no reply
(HTTP 202). `--surface legacy` and `--surface direct` are aliases, not A/B
routing. Golden replay checks stdio/HTTP parity.

- Verified-by: `check:verify`

### req-8t3k6m: Binding environment aliases

Prefer `ZION_SESSION_BINDING`; fall back to `MATRIX_SESSION_BINDING` only
when unset. A selected empty value retains configured binding; a nonempty
override must contain exactly project, machine and session. Warn on
different values without printing them; refuse an invalid primary value.

- Verified-by: `test:crates/zion/src/adapters.rs::zion_session_binding_takes_precedence_over_legacy_env`

## Protocol and discovery

### req-p7g4y2: JSON-RPC and legacy negotiation

Accept single JSON-RPC 2.0 objects with string method, string/integer ID
and object params/metadata when present. Notifications omit ID and use
`notifications/*`; cancellation names a request ID but cannot undo a write.
Legacy `initialize` negotiates `2025-11-25` or `2025-06-18`; other requested
handshake versions fall back to `2025-11-25`. Legacy calls need no modern
per-request metadata.

- Verified-by: `test:crates/zion/src/mcp.rs::protocol_and_resource_errors_are_actionable_without_rejected_values`
- Verified-by: `test:crates/zion/src/service.rs::early_legacy_handshake_falls_back_and_explicit_calls_are_text_only`
- Verified-by: `check:verify`

### req-3r6n9c: Modern discovery and routing

Use `server/discover` and profile `2026-07-28` with per-request
`params._meta` keys `io.modelcontextprotocol/protocolVersion` and
`io.modelcontextprotocol/clientCapabilities`. HTTP mirrors must match:
`Mcp-Protocol-Version`, `Mcp-Method`, `Mcp-Name` for named calls. Refuse
unsupported explicit versions and inconsistent routing. Advertise only
the modern version in discovery. Modern results include
`resultType: "complete"` and `_meta["io.modelcontextprotocol/serverInfo"]`;
legacy results omit these fields.

- Verified-by: `check:verify`

### req-k8v4t2: One closed catalog

Advertise `serverInfo.name: "zion-memory"`, tools/resources capabilities.
Both eras support `ping`, `tools/list`, `tools/call`, `resources/list`,
`resources/templates/list`, `resources/read`. Discovery uses SEP-2549
`ttlMs: 300000`, `cacheScope: "private"`; lists reject non-null cursors.
`resources/list` is empty; the sole template is `zion://memory/{id}`.
Expose exactly `memory_forget`, `memory_get`, `memory_put`, `memory_search`
in name order. Closed input/output schemas distinguish search/browse,
single/batch and overflow, retaining optional arguments and provenance.
Publish read-only hints for search/get, destructive hints for put/forget;
all have `idempotentHint: true` and `openWorldHint: false`.

- Verified-by: `test:crates/zion/src/mcp.rs::catalog_is_ordered_closed_and_audited`
- Verified-by: `check:verify`

### req-y5m7g2: Tool refusals versus protocol errors

Known tools with invalid arguments/writer refusals return HTTP 200,
`isError: true`, code and correction hint (SEP-1303). Missing/unknown
names and non-object params/arguments are protocol errors. Validate
successful structured results against their schemas; do not echo
rejected argument values in correction hints.

- Verified-by: `test:crates/zion/src/mcp.rs::validation_errors_identify_schema_location_and_safe_corrections`
- Verified-by: `test:crates/zion/src/service.rs::mcp_argument_refusals_are_tool_errors_with_actionable_hints`

## Memory tools

### req-2h9w6r: Search or browse

`memory_search` uses `/v1/query` semantics for nonblank text and
`/v1/list` for omitted/empty/whitespace queries. Accept query up to 8,192
bytes, scope/kind/topic filters, limit 1–40 (default 8), mode
exact/auto/deep (default auto), browse-only cursor. Return snippets/revision
refs in `hits` with snapshot, policy,
truncation and notice (deep may report `semantic_unavailable`). Browse
returns `items` in ID order, snapshot and nullable next-page cursor.
Both carry `requestId`; the underlying MCP page budget is 64 KiB.

- Verified-by: `test:crates/zion/src/service.rs::mcp_direct_surface_exposes_four_tools_batch_get_and_empty_query_list`
- Verified-by: `check:verify`

### req-s5n8p3: Revision reads and paging snapshots

`/v1/read` takes 1–40 `{id, revision}` refs, optional snapshot and
body/evidence view, budget 512–65,536 bytes (default 65,536). Return matching
record, `changed` with `currentRevision` for a different eligible revision,
or `unavailable`. Opaque signed tokens bind to the resolved binding,
journal sequence and snapshot stage, TTL 30 seconds. Invalid/stale tokens
require fresh search/list; cursors must also match filters.

- Verified-by: `check:verify`

### req-7g2t9k: Get by bare ID

`memory_get` accepts exactly one bare `id` or `ids` (1–16), either ID form.
Return current records/evidence; compare revisions, never append
`@revision`. Preserve batch order: `{status: "ok", record}` or identical
`{status: "unavailable", id}` for missing, hidden, candidate, expired or
forgotten records. The `/v1/get_batch` cap remains 64 KiB.

- Verified-by: `test:crates/zion/src/service.rs::mcp_direct_surface_exposes_four_tools_batch_get_and_empty_query_list`
- Verified-by: `test:crates/zion/src/service.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`
- Verified-by: `test:crates/zion/src/service.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`

### req-n5c8v2: Evidence-backed put

`memory_put` requires scope, topic, kind, title, body, expected_revision
and 1–8 sources (event, quote); state defaults to active, may be candidate.
No caller operation ID, expiry or restore option. Bound nonblank UTF-8
text: title 240, body 16,384, event 256, quote 4,096 bytes. Use stable
topic and exact excerpts (`<64-hex-observation-id>:<event-id>` refs).
Verify exact/normalized spans; prior verified excerpts remain valid.
Reject out-of-scope or unverified evidence
and probable credentials. Active requires user/tool evidence, preference
user evidence. Ordinary updates need independent evidence at least as
recent as the existing evidence floor. The operator grant retains manual
operator sources.

- Verified-by: `test:crates/zion/src/mcp.rs::validation_errors_identify_schema_location_and_safe_corrections`
- Verified-by: `check:verify`

### req-4z7m6r: Candidate fallback for new claims

A non-operator explicit new active fact, pitfall or procedure becomes
candidate if no verified quote shares at least two consolidation tokens
with title/body. This heuristic is not semantic truth validation.

### req-a8r5t2: Optimistic revisions and stale candidates

Use expected_revision zero for new topics, current revision for correction.
Refuse mismatches except non-operator puts proposing zero for candidates
not updated for over 14 days: substitute the current revision. Evidence
checks still apply. Forgotten records require operator restoration outside MCP.

### req-d9p3t7: Stable retry identity

Direct-write operation is `tool-<digest>` of canonical SHA-256
`[raw_binding, action, arguments]`. The writer hashes owner/provider/operation
for the key and bound binding/request for the fingerprint. Retry identical
binding/arguments after uncertainty. Refuse changed payloads under reused
identity; repeats preserve ID/revision/state/sequence. Samples are separate.

- Verified-by: `test:crates/zion/src/service.rs::http_binding_header_aliases_and_conflicts`
- Verified-by: `test:crates/zion/src/service.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `check:verify`

### req-h4k8r5: Logical forgetting

`memory_forget` requires scoped bare ID and expected_revision. Commit
a forgotten revision, clear body/sources and revoke supporting events.
Exclude from recall/resources; preserve retry receipt, refuse stale
revisions. Prior Git history remains.

- Verified-by: `test:crates/zion/src/service.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `check:verify`

## Resource bounds

### req-6t2y9v: Inline budgets and overflow

Search/get `maxBytes`: inclusive integer 512–65,536 bytes for successful
inline tool results (text, structured content, modern metadata, not RPC
envelope). Defaults: search 16,384, get 65,536; legacy replies no larger.
Oversize bounded results return `zion://overflow/...` resource_link and
`{overflow: true, sizeBytes}`. Store the full serialized result, including
cursor/batch items, at most 1 MiB; refuse oversize, never dangling links.
Explicit HTTP `Mcp-Protocol-Version` headers `2024-11-05` or `2025-03-26`
select text only: oversize gets a text refusal, not an overflow link.

- Verified-by: `test:crates/zion/src/service.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `test:crates/zion/src/service.rs::early_legacy_handshake_falls_back_and_explicit_calls_are_text_only`

### req-b7m4q8: Scoped resources and URI aliases

`resources/read` on `zion://memory/{id}` uses bare IDs and get eligibility.
Accept `matrix://memory/{id}` and `matrix://overflow/...` with the same
scope/revision checks. Echo requested URI.

- Verified-by: `test:crates/zion/src/service.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `test:crates/zion/src/service.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`

### req-c3w7p9: Bound raw record text

Direct memory resources return canonical JSON text (`application/json`),
at most 512 KiB raw bytes; refuse rather than truncate.

### req-z2c5n8: Private overflow quotas

8 entries and 1 MiB payload per principal key, TTL 30 seconds. Key by
resolved binding, project grant and operator privilege. Prune expired
entries; evict caller's oldest to fit quota. At most 32 buckets (32 MiB);
new-key admission at capacity evicts the least recently written bucket.
Process-local state does not survive restart.

- Verified-by: `test:crates/zion/src/mcp.rs::overflow_quota_is_private_and_evicts_oldest_entries`
- Verified-by: `test:crates/zion/src/mcp.rs::overflow_active_principals_are_bounded_without_rejecting_admission`

### req-r3k6w9: Revalidate overflow

Under a refreshed writer lock, revalidate each disclosed ID, revision,
scope, active state and expiry. Update/forget invalidates the page;
busy lock returns a retryable refusal. Mutable resources return
`ttlMs: 0`, `cacheScope: "private"`; re-read rather than cache across forget.

- Verified-by: `test:crates/zion/src/service.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `test:crates/zion/src/service.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`

## Compatibility and observability

### req-5m8t4c: Private MCP telemetry

Validate SEP-414 trace context in `params._meta` before dispatch. Record
closed method/tool/outcome labels, timing, binding digest and presence
of trace context, not queries, arguments, URIs, bodies, trace IDs, baggage
or citations. Existing recall/storage metrics remain separate.

- Verified-by: `test:crates/zion/src/service.rs::mcp_trace_and_metrics_use_closed_dimensions`

### req-n7q3p6: Retire guest execution

Retire `memory_read`, `memory_execute`, `memory_receipt`, `/mcp/blitz`,
`/v1/read_program`, `/v1/execute_program`, old SDK resource and program
form of search. `zion sdk` retains `zion-ts-v1` and `matrix-ts-v1`
with identical declarations. `/v1/receipt` resolves historical schema-2
batch receipts for the matching binding, otherwise status unknown.
Keep storage transaction validation, not guest execution. See
[compatibility aliases](../decisions/adr-004-matrix-compatibility-aliases.md).

- Verified-by: `test:crates/zion/src/schema.rs::sdk_labels_share_identical_declarations`
- Verified-by: `test:crates/zion/src/service.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `check:verify`
