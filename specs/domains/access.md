# Client grants and memory scope

Authorization is owned by the service, not by memory text, a native provider's
account, or a prompt's working-directory context. This contract complements
the [HTTP API](http-api.md), [MCP surface](mcp-surface.md),
[storage](storage.md) and [instance operations](../../docs/operations.md).

## Principals and binding

### req-6k3p8t: Authenticate enrolled clients

Load the private instance's `access.json` client list on application open.
Each entry binds a bearer token (at least 32 characters), owner, provider,
runtime, nonempty explicit project grants and operator flag (`admin`).
Authenticate all POST operations, including MCP discovery, before memory
access. Reject a foreign browser Origin against Host. Instance bearer
credentials are distinct from native inference credentials. Keep them
private; client adapters load private nonsymlink configuration files.

- Verified-by: `check:blackbox`

### req-7w4n9c: Enroll providers separately

Supported provider identities are operator, codex, claude, grok,
deepseek-harness, claude-deepseek, codex-deepseek and antigravity; refuse
unknown providers. Initialization generates independent operator, Codex
and Claude tokens; additional providers require explicit enrollment.
The admin flag, not the provider name, determines operator privilege.
Keep isolated variants separately enrolled. Share scope only where the
same owner and bound scope authorize it, never by provider-family name.

- Verified-by: `test:crates/zion/src/model/principal.rs::every_enrolled_provider_is_its_own_principal`
- Verified-by: `test:crates/zion/src/cli.rs::initialize_uses_only_zion_private_state`

### req-3m8g5v: Resolve a trusted session binding

A scoped request selects project, machine and session. Resolve owner,
provider and runtime from the authenticated principal, ignoring
caller-supplied replacements for those fields. The project must occur
in its grants (or the configured grant list contains `*`). Identities
are 1–160 ASCII bytes, starting alphanumeric with remaining characters
alphanumeric or `_.:@/-`. Machine and session are trusted adapter-supplied
identities, not independently enrolled server grants. Use stable logical
project IDs across machine registrations, not matching folder names or
ephemeral worktree hashes. See the [binding aliases](http-api.md).

- Verified-by: `test:crates/zion/src/model/principal.rs::every_enrolled_provider_is_its_own_principal`
- Verified-by: `check:blackbox`

## Record visibility and evidence

### req-9h2r7k: Match owner and the selected scope

Require the same owner and exact scope object; one of these scope kinds
maps to its ID from the resolved binding:

| Kind | ID | Sharing among bound clients with the same owner |
| --- | --- | --- |
| user | owner | Across projects/providers |
| project | project | Same logical project, across machines/providers |
| machine | machine | Same executor identity |
| provider | provider | Same enrolled provider identity |
| task | session | Same native session identity |

A granted project is required even for non-project scopes. Machine,
provider and task are single scopes, not intersections with project
or runtime. A task ID must therefore denote the intended session
unambiguously. Operator privilege does not expand a scoped read or write
to another owner or mismatched scope. Filter before ranking and never
expose hidden record contents. The offline ID migration preserves the
owner and scope of every revision; translated IDs cannot expand grants.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::short_id_collisions_probe_past_visible_and_hidden_records`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `check:blackbox`

### req-v8t2x5: Separate recall eligibility from mutation scope

Ordinary context, search, query, list, get, read, and memory resources
return only active, unexpired, visible records, including for an operator.
Scope/kind/topic filters can narrow, never broaden that set. Single get
returns `not_found` for missing or ineligible memory. Batch and revision
reads preserve indistinguishable unavailable entries; only an eligible
record may disclose a changed current revision. Learning may consider
nonstale candidates internally. Mutation lookups check visibility, not
recall eligibility: a scoped put can revise a candidate/expired topic,
and forget can address a visible record irrespective of its recall state.
Restoring a forgotten record needs explicit operator authorization.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`
- Verified-by: `test:crates/zion/tests/mechanisms.rs::read_validity_matches_recall_after_expiry_and_forget`
- Verified-by: `check:blackbox`

### req-n9c6w4: Bind evidence to the destination scope

For new excerpts require a captured observation with the same owner and
the same scope ID under the destination scope kind, not necessarily the
same full binding. Preserve the original runtime, provider, machine,
project/session and observation time as provenance. This lets project
knowledge cross providers with the same owner's grant, without treating
provider-specific evidence as portable to another provider scope.
Retained verified excerpts may survive raw retention. Revoke supporting
events on explicit forget for nonmanual writes across that owner's
scopes. Do not trust a caller's proposed evidence role or provenance.

- Verified-by: `check:blackbox`

### req-p4y7m2: Bind private cached results to authorization

A resource alias cannot grant extra visibility. Private overflow results
are keyed by resolved binding, project grants and operator flag; recheck
disclosed records under the writer lock on read. Signed snapshots and
cursors are bound to the resolved binding and journal sequence and
do not bypass current eligibility. See the
[resource contract](mcp-surface.md) and [paging contract](http-api.md).

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`
- Verified-by: `check:blackbox`

## Operator boundary and refusals

### req-2g8v6r: Restrict privileged maintenance

Allow authenticated nonoperators to observe, recall, put and forget within
their scope subject to evidence and revision checks. `status` gives them
only readiness/version. Admin status exposes instance-wide counters and
checkpoint state; checkpoint, report and feedback require admin and do
not require a session binding. Manual merge also requires admin but
still uses scoped records. Manual writes may cite an operator excerpt
and explicitly restore using earlier source history; ordinary writes
cannot use those privileges. The four MCP tools do not offer restoration,
merge, grant management or guest execution. Local instance CLI maintenance
(including native import) is an operator/filesystem boundary, not a
bearer-authenticated API.

- Verified-by: `check:blackbox`

### req-5r9h3x: Fail closed on rejected access and writes

The HTTP API uses a stable error code, message and status. In particular:

| Status | Error | Condition |
| --- | --- | --- |
| 401 | unauthorized | Missing or bad bearer |
| 403 | origin, forbidden | Foreign browser origin, ungranted project or missing admin |
| 403 | evidence, scope | Evidence outside destination scope, or incompatible merge scopes |
| 404 | not_found | Missing or inaccessible record (ordinary get) |
| 400 | invalid, scope, evidence, secret, expired | Malformed binding/scope/input, failed evidence checks, probable credential or invalid expiry |
| 409 | operation_conflict, revision_conflict | Reused identity with different request, or wrong revision |
| 409 | forgotten, stale_evidence | Revoked evidence/forgotten topic, or older independent evidence |
| 409 | snapshot_expired | Invalid, stale or mismatched snapshot/cursor |

For known MCP tools a writer refusal becomes a tool error with a useful
correction hint, not a successful mutation. Transport authentication and
binding failures precede the tool handler. Read failures must not
distinguish whether a hidden record exists; syntax hints may explain the
expected ID form. Legacy hexadecimal read refusals are syntax-only and
never disclose the supplied ID, its mapping, or existence.
Use the returned codes for recovery, not a local write
or stale cached record as a substitute.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_argument_refusals_are_tool_errors_with_actionable_hints`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::get_rejects_decorated_revision_with_syntax_hint_and_records_citations_on_ok`
- Verified-by: `check:blackbox`
