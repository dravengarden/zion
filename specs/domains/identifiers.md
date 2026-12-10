# Agent-facing identifiers

Zion uses short typed identifiers for memory and request correlation.
The offline instance migration converts prior IDs; cryptographic identities
remain full length. See [storage](storage.md) and [the MCP surface](mcp-surface.md)
for format and tool usage.

## Syntax and allocation

### req-q2n7k5: Typed, strict ID namespaces

New memory IDs are `mem-<8>` (40-bit suffix, 12 ASCII characters in total).
New recall and measurement request IDs are `req-<10>` (50-bit suffix,
14 ASCII characters). Both use lowercase Crockford Base32 digits
`0123456789abcdefghjkmnpqrstvwxyz`, with no padding, case folding or
ambiguous-character substitutions. The excluded letters are i, l, o and u.
Refuse historical 32-character hexadecimal IDs in runtime validators and
wire schemas. Do not accept a request ID as a memory ID or vice versa.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::short_ids_are_typed_and_strict`
- Verified-by: `test:crates/zion/src/mcp.rs::catalog_validates_typed_ids_only`

### req-g6p2w8: Encode high-order bits directly

Encode successive five-bit groups, most significant bit first.
Memory IDs encode the first 40 raw hash bits; request IDs encode the first
50 bits of random input. Extra low-order input bits do not alter the suffix.
For example, the synthetic IDs `mem-jp7swtrw` and `req-6fbaygwh8v`
are valid memory and request IDs, respectively.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::crockford_bits_use_the_full_alphabet_without_padding`

### req-9c4t6m: Stable memory identity

Memory identity is the tuple of owner, scope object and stable topic.
Use an issued short ID for that tuple, including authorized revisions of
forgotten records. Mint an unissued ID by encoding the first 40 bits of
SHA-256 over canonical JSON `[owner, scope, topic]`. The scope object's
key ordering must not affect derivation.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::memory_ids_hash_the_canonical_identity_with_optional_salt`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`

### req-3v8h5r: Deterministically probe occupied IDs

If a short ID belongs to another owner/scope/topic or is otherwise reserved,
hash the canonical tuple `[owner, scope, topic, salt]` with successive
positive integer salts. Stop at the first free or matching ID; refuse
capacity if the unsigned 32-bit salt range is exhausted. Active, candidate
and forgotten records reserve their IDs. Probe globally, including records
outside the binding without exposing
them. An already issued ID remains authoritative even outside the probe
chain. Allocation and optimistic revision checks use the writer lock.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::short_id_collisions_probe_past_visible_and_hidden_records`

### req-k2y9p4: Migrate old identities once

During an explicit offline migration, reserve all issued short memory IDs
first, then allocate each old 32-hex memory identity through the same
collision-resolving allocator. Map all revisions and references including
receipts and projection filenames, preserving visibility and tombstones.
Use a private migration receipt to translate historical citations. Never
introduce a runtime ID alias. Storage schema 3 contains only current ID
forms. New browse order is lexicographic by short ID.

- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_rewrites_many_ids_batches_and_private_references_without_losing_visibility`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`

## References and correlation

### req-n8m3q7: Keep citations separate from IDs

Agents must use the exact returned ID, not derive it from a topic or shorten
an existing ID. Citations carry the revision separately, including rendered
refs such as `mem-jp7swtrw@2`. Pass a bare ID to get, forget and the
`zion://memory/<id>` resource. Compare the returned revision to the citation.
MCP refuses decorated IDs with a syntax hint; `/v1/read` instead accepts
explicit `{id, revision}` refs and detects a changed current revision.
Refuse 32-hex IDs in current-record reads with the migration hint, never
resolve or alias them. The private operator mapping is not a runtime index.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::legacy_memory_reads_refuse_with_migration_hint`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::get_rejects_decorated_revision_with_syntax_hint_and_records_citations_on_ok`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`

### req-5w4r8c: Preserve request correlation

Mint new request IDs using seven bytes of operating-system randomness and
the first 50 bits. These are best-effort correlation identifiers, not
credentials or authorities. Preserve the established response field names
`requestId` and `request_id`, retain valid supplied request IDs when
recording samples, and accept only typed request IDs in feedback, reporting
and retention.
Offline migration converts old request IDs and feedback filenames with
collision handling. Sample citations use memory IDs and revisions.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::short_ids_are_typed_and_strict`
- Verified-by: `test:crates/zion/src/metrics.rs::recall_samples_feedback_and_retention_use_typed_ids`

### req-t6p9g3: Preserve full cryptographic identities

Shortening memory and correlation IDs must not shorten observation IDs,
journal operation keys, request fingerprints, content digests, signed
cursors, credentials or opaque overflow handles. Preserve their existing
formats and entropy. The canonical JSON digest encoding remains fixed:
compact UTF-8 JSON, sorted object
keys and the same numeric and escape spelling, hashed with SHA-256.

- Verified-by: `test:crates/zion/src/json.rs::canonical_json_encoding_and_digest_are_stable`
- Verified-by: `test:crates/zion/src/json.rs::float_spelling_is_canonical`
- Verified-by: `test:crates/zion/src/json.rs::rounding_preserves_binary_value`
- Verified-by: `check:blackbox`

## Migration and evidence

### req-c7k2v9: Migrate before starting the current reader

A breaking data change is a one-shot offline migration. Stop all readers
and writers, take a verified checkpoint and private backup, dry-run the
migration, and verify its result before restarting clients. Roll back only
by restoring the pre-migration data with its prior release. Clients refresh
their discovery, cached IDs, resources and snapshots; no runtime aliases.

- Verified-by: `test:crates/zion/tests/instance_migration.rs::migrate_historical_base_fixture_and_repeat`
- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_refuses_dirty_live_and_corrupt_instances`

### req-j9s5m4: Frozen current-format golden replay

Record the current Rust binary against a fresh synthetic workload. Compare
every HTTP, MCP, CLI result and resulting instance file against the frozen
[transcript](../../fixtures/blackbox/transcript.json), including exact
memory IDs, operation keys, fingerprints, record revisions and evidence.
Normalize only runtime-generated clocks, signed tokens, random request
and overflow IDs, local paths and nondeterministic measurement bytes.
Validate typed IDs, overflow sizes and stdio parity separately. No
historical-reference exceptions are permitted. Regeneration is explicit.

- Verified-by: `test:crates/zion/tests/blackbox.rs::rust_binary_golden_replay`
- Verified-by: `check:blackbox`
