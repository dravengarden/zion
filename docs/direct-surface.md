# Unified direct MCP surface

Zion serves one typed four-tool MCP catalog (`serverInfo.name: "zion-memory"`)
using the pinned public Blitz MCP v2 dependencies.

- HTTP: `POST /mcp` with `X-Zion-Binding` (legacy `X-Matrix-Binding` is
  accepted as an alias; conflicting or duplicate differing binding headers are
  rejected on both `/mcp` and `/v1/*`). The rolling-compatibility alias
  `/mcp/direct` invokes the same handler, including the same authorization and
  resource state.
- Stdio: `zion mcp --config <private-client.json>` relays newline-delimited
  JSON-RPC to that HTTP handler (sending both `X-Zion-Binding` and
  `X-Matrix-Binding` during transition). It mirrors modern HTTP routing headers
  from the request metadata. The old `--surface legacy` and `--surface direct`
  launch arguments are aliases; **there is no A/B routing**.
- The legacy hybrid CodeAct tools (`memory_read`, `memory_execute`,
  `memory_receipt`) and the separate `/mcp/blitz` endpoint are retired. Old
  execution-runtime configuration files are not loaded; the server no longer
  starts a JavaScript or shell sandbox. The old SDK resource is not served.

## Protocol and discovery

Native clients can initialize with `2025-11-25` or `2025-06-18`.
Other requested versions (including `2024-11-05`, `2025-03-26` and
`2026-07-28`) negotiate the latest handshake-capable version,
`2025-11-25`. Modern clients instead call `server/discover` and use
`2026-07-28` with per-request `params._meta` protocol version and client
capabilities. HTTP modern requests must carry the matching
`Mcp-Protocol-Version`, `Mcp-Method`, and, for named calls,
`Mcp-Name` routing mirrors.

`initialize` and `server/discover` advertise `serverInfo.name: "zion-memory"`,
tools, and resources (modern call results carry the same identity in
`_meta["io.modelcontextprotocol/serverInfo"]`).
`tools/list`, `resources/list`, and `resources/templates/list` work in
both eras. The modern discovery result advertises the single released
Blitz profile version, not the legacy handshake versions. Catalog and
template discovery use SEP-2549 `ttlMs: 300000` and `cacheScope: "private"`.
The tool order is deterministic (sorted by name); discovery never enumerates
private record IDs or overflow URIs.

## Memory tools

The four `memory_*` tool names remain unchanged across the Zion rebrand:

- **`memory_search`**: scoped snippets and revision refs. Omit or pass an
  empty query to browse, with optional scope/kind/topic filters and an
  opaque cursor for the next page. Each call selects at most 40 hits or
  browse rows (default 8); the existing bounded retrieval API supplies its
  snapshot, truncation notice or signed list cursor.
- **`memory_get`**: a single bare `mem-<8>` (or legacy 32-hex) `id` or `ids`
  (1–16), not both.
  Returns the current record and evidence; a batch preserves input order
  and uses indistinguishable `unavailable` entries for missing, candidate,
  expired, forgotten and hidden records. Compare returned revisions to
  cited revisions; never append `@revision` to an ID.
- **`memory_put`**: create or correct using the observed event IDs and exact
  supporting excerpts, plus the expected revision. A new fact unsupported
  by its excerpts stays a candidate.
- **`memory_forget`**: logically forget by ID and expected revision,
  excluding the record from future recall. Prior Git history remains.

The catalog advertises closed JSON Schemas for input and structured output,
and explicit read-only, destructive, idempotent and closed-world hints.
Read output schemas describe distinct single/batch, search/browse and
overflow shapes rather than weakening them to arbitrary objects. Optional
arguments and historical optional provenance fields are intentional; this
is JSON Schema, not a provider-specific all-properties-required format.
For known tools, invalid arguments return HTTP 200 with a recoverable
`isError: true` tool result and a correction hint (SEP-1303). Missing or
unknown tool names and non-object parameters/arguments are protocol errors.

Writes continue to use the original operation digest, evidence checks and
optimistic revisions through the authoritative writer. After an uncertain
response retry the **identical** tool arguments with the same binding, not
a new operation. Stdio and both HTTP paths use the same identity. A
cancellation notification cannot undo a committed direct write.

## Resources and byte bounds

`resources/templates/list` advertises `zion://memory/{id}`.
`resources/read` of a bare ID uses the same scope and recall eligibility
as get. The raw record resource is capped at 512 KiB. Legacy `matrix://memory/{id}`
and `matrix://overflow/...` URIs are accepted as aliases under the same scope,
ID, and revision checks, echoing the requested URI in the resource response.

For search and get, `maxBytes` is an inclusive **inline tool-result** budget
(512–65,536 bytes, including text, structured content and modern result
metadata; legacy replies are no larger). Defaults are
16,384 for search and 65,536 for get. Search still uses the underlying 40-row,
64 KiB retrieval page bound, so its existing pagination/truncation behavior
continues to apply. An otherwise valid page that exceeds the inline budget
returns a `zion://overflow/...` `resource_link` and structured overflow
metadata; read its URI
to obtain the full bounded JSON tool result, including the search cursor or
batch items. An overflow result is capped at 1 MiB (serialized tool result);
an individually oversized result is a refusal, not a dangling link.
Calls bearing an explicit `Mcp-Protocol-Version` header of `2024-11-05`
or `2025-03-26` receive plain text content only (no
`structuredContent` or resource links). If the text result exceeds the
inline budget, these clients receive a text tool refusal.

The process-local overflow store has **8 entries and 1 MiB per principal
key, with a 30-second TTL**. Entries are private to the full authenticated
principal, grant and session binding. Expired entries are removed; a new
result evicts that principal's oldest entries as needed, without consuming
other principals' quota. At most 32 principal buckets are retained (32 MiB
of payloads); admission of a new key at that cap evicts the least recently
written bucket. Entries do not survive a restart. Reading a link
revalidates every disclosed record under the writer lock (ID, revision,
scope, active state, expiry). A revision change or forget makes the cached
page unavailable even before its TTL elapses. If the writer lock is busy,
the read fails closed and may be retried. Mutable memory and overflow
resource responses use `ttlMs: 0` and `cacheScope: "private"`, so clients
must re-read rather than cache across a forget.

## Operations and compatibility

The durable journal, projections, digests, scope grants, evidence checks,
reflection, consolidation and non-execution `/v1/*` API remain the same.
The original `/v1/get_batch` cap remains 64 KiB. The program-execution
`/v1/read_program` and `/v1/execute_program` endpoints are retired along
with the runtime; `/v1/receipt` still resolves historical schema-2 journal
receipts. Historical SDK generation (`zion sdk`, supporting `zion-ts-v1` and
legacy `matrix-ts-v1`) and storage transaction validation
remain available for archived compatibility tooling, not guest execution.

SEP-414 trace context in `params._meta` is validated before dispatch.
Private bounded MCP metrics use closed-vocabulary method/tool and outcome
labels, timing, a binding digest and presence of a valid trace carrier.
They contain no query, tool arguments, resource URI, result body, trace ID,
baggage or citations; existing storage/recall metrics remain intact.

The [synthetic Python-reference transcript](../fixtures/blackbox/transcript.json)
and the [MCP v2 fixture](../fixtures/blackbox/mcp-v2.json) are fixed during
replay. The latter records intentional wire differences; black-box checks
additionally exercise both protocol eras, the HTTP alias, stdio, scope and
overflow reads. See [compatibility](compatibility.md) for the fixture
provenance and retained historical CodeAct interfaces.

Client and relay discovery caches for the retired surfaces
must be refreshed during rollout. This migration changes the Zion server
surface only; it does not migrate an instance's files, release pin or native
provider configuration.
