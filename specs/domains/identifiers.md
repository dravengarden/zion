# Agent-facing identifiers

Zion uses short typed identifiers for memory and request correlation without
changing existing record references or cryptographic identities.
See [storage compatibility](storage.md) and [the MCP surface](mcp-surface.md)
for format and tool usage.

## Syntax and allocation

### req-q2n7k5: Typed, strict ID namespaces

New memory IDs are `mem-<8>` (40-bit suffix, 12 ASCII characters in total).
New recall and measurement request IDs are `req-<10>` (50-bit suffix,
14 ASCII characters). Both use lowercase Crockford Base32 digits
`0123456789abcdefghjkmnpqrstvwxyz`, with no padding, case folding or
ambiguous-character substitutions. The excluded letters are i, l, o and u.
Both namespaces accept historical 32-character lowercase hexadecimal IDs.
Do not accept a short request ID as a memory ID or vice versa, in validators
or wire schemas.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::short_ids_are_typed_and_strict_but_legacy_hex_is_accepted`
- Verified-by: `test:crates/zion/src/mcp.rs::catalog_validates_both_memory_id_forms_and_distinct_request_ids`

### req-g6p2w8: Encode high-order bits directly

Encode successive five-bit groups, most significant bit first.
Memory IDs encode the first 40 raw hash bits; request IDs encode the first
50 bits of random input. Extra low-order input bits do not alter the suffix.
For example, the synthetic IDs `mem-jp7swtrw` and `req-6fbaygwh8v`
are valid memory and request IDs, respectively.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::crockford_bits_use_the_full_alphabet_without_padding`

### req-9c4t6m: Stable memory identity and legacy reuse

Memory identity is the tuple of owner, scope object and stable topic.
First check the legacy ID (the first 32 hexadecimal digits of SHA-256 over
canonical JSON `[owner, scope, topic]`). If the record at that ID matches
the tuple, reuse it, including for an authorized revision of a forgotten
record. Otherwise encode the first 40 bits of the same digest as a short ID.
The scope object's key ordering must not affect derivation.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::memory_ids_hash_the_canonical_identity_with_optional_salt`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`

### req-3v8h5r: Deterministically probe occupied IDs

If a short ID belongs to another owner/scope/topic or is otherwise reserved,
hash the canonical tuple `[owner, scope, topic, salt]` with successive
positive integer salts. Stop at the first free or matching ID; refuse
capacity if the unsigned 32-bit salt range is exhausted. Active, candidate
and forgotten records reserve their IDs. Probe globally, including records
outside the binding; a scoped writable snapshot reserves hidden IDs without
exposing hidden records. Allocation and optimistic revision checks must
use the writer lock or its checked snapshot.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::short_id_collisions_probe_past_visible_and_hidden_records_in_staged_writes`

### req-k2y9p4: Preserve mixed journals and filenames

Do not rename existing records, citations, operation receipts, journal
entries or projection filenames when introducing short IDs. Store the
issued ID as the Markdown projection's filename stem. Storage schema 1
supports both ID forms in single-record entries; storage schema 2 also
replays batch entries and mixed journals. Updates of legacy topics
remain in place. Retain historical operation receipts and retry identities
after reopening. Logical forgetting preserves ID and revision history.
Browse order remains lexicographic by ID, so mixed formats may change
the relative order and use less of the same byte budgets.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`

## References and correlation

### req-n8m3q7: Keep citations separate from IDs

Agents must use the exact returned ID, not derive it from a topic or shorten
an existing ID. Citations carry the revision separately, including rendered
refs such as `mem-jp7swtrw@2`. Pass a bare ID to get, forget and either
memory-resource URI scheme. Compare the returned revision to the citation.
MCP refuses decorated IDs with a syntax hint; `/v1/read` instead accepts
explicit `{id, revision}` refs and detects a changed current revision.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::get_rejects_decorated_revision_with_syntax_hint_and_records_citations_on_ok`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`

### req-5w4r8c: Preserve request correlation

Mint new request IDs using seven bytes of operating-system randomness and
the first 50 bits. These are best-effort correlation identifiers, not
credentials or authorities. Preserve the established response field names
`requestId` and `request_id`, retain valid supplied request IDs when
recording samples, and accept both short and legacy forms in feedback,
reporting and retention. Sample citations still use memory IDs and revisions.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::short_ids_are_typed_and_strict_but_legacy_hex_is_accepted`
- Verified-by: `test:crates/zion/src/metrics.rs::recall_samples_feedback_and_retention_accept_short_and_legacy_ids`

### req-t6p9g3: Preserve full cryptographic identities

Shortening memory and correlation IDs must not shorten observation IDs,
journal operation keys, request fingerprints, content digests, signed
cursors, credentials or opaque overflow handles. Preserve their existing
formats and entropy. The canonical JSON digest encoding remains compatible
with the historical Python implementation: compact UTF-8 JSON, sorted object
keys and the same numeric and escape spelling, hashed with SHA-256.

- Verified-by: `test:crates/zion/src/json.rs::canonical_matches_python_dumps`
- Verified-by: `test:crates/zion/src/json.rs::floats_match_python_repr`
- Verified-by: `check:blackbox`

## Compatibility and evidence

### req-c7k2v9: Upgrade readers before issuing short IDs

Compatibility is the new reader/writer accepting old data and references,
not a promise that older 32-hex-only readers can load a mixed journal.
Before enabling a writer that mints short IDs, ensure all instance readers
and writers accept them and verify checkpoint restore. Do not roll back
to a 32-hex-only reader against a journal containing short IDs.

### req-j9s5m4: Independent golden ID translation

Keep the synthetic [Python reference](../../fixtures/blackbox/transcript.json)
and base archive fixed during replay. The [harness](../../tools/blackbox.py)
predicts newly created short IDs from the reference's first 40 digest bits,
independent of Rust responses, and retains preexisting IDs. Translate known
new IDs in dependent requests, refs, context citations and filenames;
adjust rendered context byte counts and independently recompute fingerprints
when the request's IDs change. Continue comparing operation keys and
unaffected digests, subject to the explicit intentional differences.
Random request IDs are normalized in the replay; the ID and metrics tests
check their typed format and correlation behavior.

- Verified-by: `check:blackbox`
