# Direct MCP tools, discovery and resources

Zion owns authorization and memory; public Blitz MCP v2 supplies the wire
profile, discovery, catalog and resource policies. See
[HTTP and transport](http-api.md), [identifiers](identifiers.md),
[access](access.md) and [learning](learning.md). Retired execution
interfaces and scoped merge receipts are specified by the
HTTP contract. Refresh discovery caches when rolling forward from a
retired catalog.

## Protocol and discovery

### req-p7g4y2: JSON-RPC and handshake profiles

Accept single JSON-RPC 2.0 objects with string method, string/integer ID
and object params/metadata when present. Notifications omit ID and use
`notifications/*`; cancellation names a request ID but cannot undo a write.
The supported MCP handshake `initialize` negotiates `2025-11-25` or
`2025-06-18`; other requested
handshake versions may negotiate `2025-11-25`. Explicit HTTP protocol
headers for other versions are refused. Handshake calls need no discovery
profile metadata; these are MCP standards, not old Zion product aliases.

- Verified-by: `test:crates/zion/src/mcp.rs::protocol_and_resource_errors_are_actionable_without_rejected_values`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_handshake_profiles_use_structured_results_and_reject_old_headers`
- Verified-by: `check:blackbox`

### req-3r6n9c: Modern discovery and routing

Use `server/discover` and profile `2026-07-28` with per-request
`params._meta` keys `io.modelcontextprotocol/protocolVersion` and
`io.modelcontextprotocol/clientCapabilities`. HTTP mirrors must match:
`Mcp-Protocol-Version`, `Mcp-Method`, `Mcp-Name` for named calls. Refuse
unsupported explicit versions and inconsistent routing. Advertise only
the modern version in discovery. Modern results include
`resultType: "complete"` and `_meta["io.modelcontextprotocol/serverInfo"]`;
handshake-profile results omit these fields.

- Verified-by: `test:crates/zion/src/mcp.rs::protocol_and_resource_errors_are_actionable_without_rejected_values`
- Verified-by: `check:blackbox`

### req-k8v4t2: One closed catalog

Advertise `serverInfo.name: "zion-memory"`, tools/resources capabilities.
Both profiles support `ping`, `tools/list`, `tools/call`, `resources/list`,
`resources/templates/list`, `resources/read`. Discovery uses SEP-2549
`ttlMs: 300000`, `cacheScope: "private"`; lists reject non-null cursors.
`resources/list` is empty; the sole template is `zion://memory/{id}`.
Expose exactly `memory_forget`, `memory_get`, `memory_put`, `memory_search`
in name order. Closed input/output schemas distinguish search/browse,
single/batch and overflow, retaining optional arguments and provenance.
Publish read-only hints for search/get, destructive hints for put/forget;
all have `idempotentHint: true` and `openWorldHint: false`.

- Verified-by: `test:crates/zion/src/mcp.rs::catalog_is_ordered_closed_and_audited`
- Verified-by: `check:blackbox`

### req-y5m7g2: Tool refusals versus protocol errors

Known tools with invalid arguments/writer refusals return HTTP 200,
`isError: true`, code and correction hint (SEP-1303). Missing/unknown
names and non-object params/arguments are protocol errors. Validate
successful structured results against their schemas; do not echo
rejected argument values in correction hints.

- Verified-by: `test:crates/zion/src/mcp.rs::validation_errors_identify_schema_location_and_safe_corrections`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_argument_refusals_are_tool_errors_with_actionable_hints`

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

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_direct_surface_exposes_four_tools_batch_get_and_empty_query_list`
- Verified-by: `check:blackbox`

### req-7g2t9k: Get by bare ID

`memory_get` accepts exactly one bare `id` or `ids` (1–16), typed memory IDs only.
Return current records/evidence; compare revisions, never append
`@revision`. Preserve batch order: `{status: "ok", record}` or identical
`{status: "unavailable", id}` for missing, hidden, candidate, expired or
forgotten records. The `/v1/get_batch` cap remains 64 KiB.
A legacy 32-hex ID in either form returns an invalid tool error explaining
the migration to `mem-<8>` and pointing the operator to
`.zion/migrations/legacy-id-map.json`, without echoing or aliasing the ID.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::legacy_memory_reads_refuse_with_migration_hint`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_direct_surface_exposes_four_tools_batch_get_and_empty_query_list`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`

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
- Verified-by: `check:blackbox`

### req-4z7m6r: Candidate fallback for new claims

A non-operator explicit put (`memory_put` or `/v1/put`) proposing a new
active fact, pitfall or procedure becomes candidate unless at least one
verified quote shares at least two distinct consolidation tokens with the
concatenated title and body. These tokens are ASCII alphanumeric runs of
at least three characters in lowercased text and CJK bigrams (U+4E00–U+9FFF).
This is a lexical-overlap heuristic, not semantic support or truth
validation. A caller-supplied HTTP `policy` label does not select the
extraction path; the internal extractor has its own
[learning policy](learning.md).

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::nonoperator_explicit_puts_use_the_same_candidate_fallback`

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

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::http_requires_zion_route_and_binding`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `check:blackbox`

### req-h4k8r5: Logical forgetting

`memory_forget` requires scoped bare ID and expected_revision. Commit
a forgotten revision, clear body/sources and revoke supporting events.
Exclude from recall/resources; preserve retry receipt, refuse stale
revisions. Prior Git history remains.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `check:blackbox`

## Resource bounds

### req-6t2y9v: Inline budgets and overflow

Search/get `maxBytes`: inclusive integer 512–65,536 bytes for successful
inline tool results (text, structured content, modern metadata, not RPC
envelope). Defaults: search 16,384, get 65,536; handshake replies no larger.
Oversize bounded results return `zion://overflow/...` resource_link and
`{overflow: true, sizeBytes}`. Store the full serialized result, including
cursor/batch items, at most 1 MiB; refuse oversize, never dangling links.
Unsupported explicit protocol headers (including `2024-11-05` and
`2025-03-26`) are refused. Supported profiles return structured results.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_handshake_profiles_use_structured_results_and_reject_old_headers`

### req-b7m4q8: Scoped resources and URI identity

`resources/read` on `zion://memory/{id}` uses bare IDs and get eligibility.
The only resource schemes are the Zion memory and overflow roots.
Refuse old product schemes, and echo the requested current URI only on
success. A legacy 32-hex ID at the current memory URI root returns JSON-RPC
`-32602` with the same migration hint as `memory_get`, without echoing
the rejected value.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::legacy_memory_reads_refuse_with_migration_hint`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`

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

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`

## Observability

### req-5m8t4c: Private MCP telemetry

Validate SEP-414 trace context in `params._meta` before dispatch. Record
closed method/tool/outcome labels, timing, binding digest and presence
of trace context, not queries, arguments, URIs, bodies, trace IDs, baggage
or citations. Existing recall/storage metrics remain separate. Measure
only current operations and dimensions; the report schema is
`zion.performance-report/v1`, excluding retired execution metrics.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_trace_and_metrics_use_closed_dimensions`
