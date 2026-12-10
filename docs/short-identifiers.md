# Short identifiers

Zion uses typed prefixes and lowercase Crockford Base32 digits for
agent-facing identifiers. Memory records use a 40-bit suffix; high-volume
recall and measurement requests use a 50-bit suffix.

| Identity | Newly issued form | Bits | Example |
| --- | --- | --- | --- |
| Memory record | `mem-<8>` | 40 | `mem-jp7swtrw` |
| Recall or measurement request | `req-<10>` | 50 | `req-6fbaygwh8v` |

Each suffix encodes bits in most-significant-bit-first order, using
`0123456789abcdefghjkmnpqrstvwxyz`. Including the prefix, memory
IDs have 12 ASCII characters and request IDs have 14. There is no padding,
case folding or ambiguous-character substitution: `i`, `l`, `o` and `u`
are excluded.
Both namespaces continue to accept their historical 32-character lowercase
hexadecimal IDs. A `req-` ID is not a memory ID, and vice versa.

Agents should pass the exact returned ID to memory tools (including
`zion://memory/{id}` resources, or legacy `matrix://memory/{id}` aliases), not
derive it from a topic or shorten an
existing ID. Recall citations still carry a revision, for example
`mem-jp7swtrw@2`. Pass the bare ID to `memory_get` and compare the
returned revision; the bounded `/v1/read` API accepts explicit
`{id, revision}` references. The retired CodeAct tools remain retired.

## Memory allocation and compatibility

A memory is addressed by its owner, scope object and stable topic.
The writer first computes the previous ID, the first 32 hex characters of
the SHA-256 digest of canonical JSON `[owner, scope, topic]`. If that ID
already belongs to the topic, it is reused, including for revisions of
forgotten records. Otherwise the writer encodes the first 40 raw digest
bits as `mem-<8>`. This gives about 1.10 trillion possible short memory IDs,
with a roughly 0.1% probability of at least one initial collision at 47,000
independently hashed topics. Deterministic probing resolves collisions.

If a short ID is occupied by another owner, scope or topic, the writer
retries the hash with canonical JSON `[owner, scope, topic, salt]`, starting
at integer salt 1 and increasing deterministically. It stops at the first
unoccupied ID or one already belonging to the same tuple. Active,
candidate and forgotten records all reserve their IDs. The check includes
records outside the binding; writable execution snapshots reserve those
IDs without exposing their contents. Allocation and optimistic revision
checks run under the writer lock or its checked snapshot.

No existing record, citation, operation receipt, journal entry or
projection filename is renamed. Both storage schemas can reload mixed
legacy and short IDs, and legacy topics update in place instead of
creating a second memory. New projections use the issued ID as their
filename stem.

Backward compatibility here means the new reader and writer accept the
old data and references. Older releases that validate only 32-hex memory
IDs cannot read a journal once a short ID has been committed. Before
activating a writer that mints short IDs, pin all instance readers and
writers to compatible releases and verify a checkpoint restore. Do not
roll back to a 32-hex-only reader against a mixed journal. Instance
activation and release pins are not changed by this implementation.

## Request IDs and other identities

New recall and measurement IDs use seven bytes of operating-system
randomness, encoding the first 50 bits. The response field names
(`requestId` or `request_id`) and feedback semantics are unchanged.
Metrics preserve valid supplied request IDs, and feedback lookup,
reporting and retention accept both formats. These are best-effort
correlation identifiers, not credentials or authorities.

Observation IDs, journal operation keys, content digests, signed cursors,
credential tokens and opaque overflow resource handles keep their existing
formats and entropy. Canonical JSON and SHA-256 digest functions do not
change.

## Intentional differences from the Python golden transcript

The [synthetic Python-reference transcript](../fixtures/blackbox/transcript.json)
and its base instance stay fixed during replay. The black-box harness predicts
each newly created memory's short ID from the first 40 bits of its
reference digest, independent of the Rust response. It keeps preexisting
journal IDs intact, translates new IDs in dependent requests, refs,
context citations and projection filenames, adjusts the context byte
count for the shorter rendered IDs, and independently recomputes the
fingerprints of requests whose ID arguments change. Operation keys and
all other digests still compare to the reference (subject to the already
recorded intentional differences). Random request IDs are still normalized
by the harness; tests check the new format and feedback correlation.

ID lexicographic ordering remains the browse order, so mixed legacy and
short IDs may sort differently from an all-hex corpus. Shorter IDs also
leave more room within the unchanged byte budgets. Tests cover
deterministic derivation and collision probing, mixed journal replay,
legacy in-place updates, staged writes, scoped get/read/forget, resources,
and retention of both request-ID formats.
