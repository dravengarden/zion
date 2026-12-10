# Scoped retrieval and automatic context

The retrieval policy is `scoped-lexical-v4`. Ordinary recall is deterministic
and needs no model call. Use a small initial context and explicit reads for
details, under the [access contract](access.md) and
[bounded HTTP](http-api.md) and [MCP](mcp-surface.md) contracts. See
[research](../../docs/research.md) for the evidence behind policy choices.

## Eligibility and text analysis

### req-8h3r6p: Rank only authorized, eligible records

First select same-owner, matching-scope, active and unexpired records.
Learning may additionally select candidates not older than 14 days since
update. Only scopes, kinds and topics may be filtered; each filter is a
nonempty array of up to 32 bounded strings, and known scope/kind choices
must be valid. Combine filters by intersection across dimensions and
alternatives within each dimension. Compute corpus statistics, typo
vocabulary and ranking from that eligible set, not from hidden records.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_direct_surface_exposes_four_tools_batch_get_and_empty_query_list`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`
- Verified-by: `check:blackbox`

### req-y6k2w8: Normalize with the fixed Unicode text profile

Use NFKC followed by full case folding for matching. Preserve the
the fixed Unicode 16.0 character classes, case maps, whitespace and
line boundaries (generated tables and Unicode normalization). Regenerate
the tables from pinned official UCD files with the Rust generator; only
a separately evaluated policy change can alter the profile bytes.
Truncate byte-limited text at a UTF-8 boundary; character counts are
code points, not UTF-8 byte lengths. Normalize for ranking without
rewriting stored body/evidence.

- Verified-by: `test:crates/zion/src/text.rs::unicode_case_maps`
- Verified-by: `test:crates/zion/src/text.rs::unicode_lines_and_space`
- Verified-by: `test:crates/zion-tools/src/unicode.rs::unicode_profile_regenerates_exactly`
- Verified-by: `check:unicode-check`
- Verified-by: `test:crates/zion/src/text.rs::byte_prefix_drops_partial_character`

### req-p3c8n7: Analyze names, words and multilingual text

Retain exact normalized ASCII alphanumeric tokens with embedded
underscore/dot/slash/colon/hyphen connectors. Include adjacent CJK
ideograph bigrams or a single isolated ideograph. Add basename,
camel/Pascal case and alphanumeric components at weight 0.35 where
distinct from the whole token; keep non-ASCII alphabetic word forms
that the legacy tokenizer did not cover. Match title and topic as
weighted headings, not simply the body. Memory record IDs themselves
remain addressable by bare ID through get.

- Verified-by: `test:crates/zion/src/model/identifiers.rs::identities_and_terms`
- Verified-by: `test:crates/zion/src/retrieval.rs::camel_and_runs`

## Lexical ranking

### req-v2g7m4: Weight lexical and literal matches

Index title/topic at triple term weight; include body and supporting
quotes not already contained in the body. Use BM25-style term frequency
and inverse document frequency over eligible records, with k1=1.2,
b=0.75. A normalized full-query literal match adds 4.0 in auto/deep.
Return positive-score hits in descending score order, ties broken by
ID; the historical search response rounds score to five decimals and
reports matched channels. An unmatched query produces no results.

- Verified-by: `check:blackbox`

### req-t6w9q2: Protect exact code symbols

Recognize long hexadecimal strings, version strings, numbered
identifiers, error codes and uppercase underscore symbols as protected
terms. Explicit search requires all protected terms at word boundaries;
do not use typo expansion to satisfy them. For context and learning,
protected matches instead boost score (1.5 per matched protected
term), since a whole prompt or transcript may mention unrelated symbols.

- Verified-by: `test:crates/zion/src/retrieval.rs::protected_terms`
- Verified-by: `check:blackbox`

### req-m7h3x9: Limit typo recall to small lexical expansions

Auto/deep can expand an unmatched lowercase ASCII word of length 5–32
by one insertion, deletion or substitution over the eligible vocabulary.
Inspect at most 16 sorted query terms and 8,192 sorted vocabulary
words; keep at most four alternatives per term. A matching expansion
adds 0.15 for that query term. No expansion in exact mode or explicitly
protected search; never guess a different protected version or symbol.

- Verified-by: `test:crates/zion/src/retrieval.rs::edits`
- Verified-by: `check:blackbox`

### req-4n8v5k: Keep search modes deterministic

Explicit search requires nonblank text of at most 8,192 bytes and
limit 1–40 (default 8). Exact mode uses normalized literal containment
and a constant score (subject to protected-term and eligibility checks);
auto is lexical ranking. Deep uses the same lexical policy and reports
`semantic_unavailable` when semantic retrieval is not implemented.
A query with no analyzable terms and no results reports
`unsupported_query`. Do not invoke inference from ordinary recall or
silently treat a blank explicit query as a full-corpus search.

- Verified-by: `check:blackbox`

### req-k2r5y7: Keep indexes disposable and scoped

Cache term vectors by record ID and revision; invalidate on revision
change rather than serving stale content. Corpus statistics are cached
by the eligible ID/revision set, including its scoped selection, with
at most 16 cached sets of up to 8,192 frequency terms each. Compute
larger statistics without retaining them. Transaction snapshots may
share immutable term vectors. Filtering and live expiry checks remain
authoritative regardless of cached vectors or statistics.

## Automatic context

### req-h9p4c6: Use the same session's recent topic evidence

For a nonblank prompt, append the tail of the latest captured
assistant message (up to 800 characters) from the same resolved
binding; truncate the combined query to 8,192 UTF-8 bytes, prompt
first. Store tails in process-local state for at most 512 bindings.
Do not borrow another session's topic or call a model to rewrite the
query. Blank context queries instead browse up to 16 live records in
ID order, with no appended tail.

- Verified-by: `test:crates/zion/tests/mechanisms.rs::recall_context_uses_only_same_session_assistant_tail`
- Verified-by: `check:blackbox`

### req-7c3m8w: Require a subject for automatic search recall

For nonblank context, discard conversational stop terms and binding
identities from query subjects. Prefer subjects occurring in at most
half the eligible records (minimum threshold two); require a subject
match or a nontrivial literal match. Use protected-term boosting, not
the explicit-search filter. From the top 16 ranked results retain
scores at least 25% of the best result. This relative floor is part
of the current policy, not a universal confidence threshold. With no
relevant results return the evidence header but no memory citations.

- Verified-by: `test:crates/zion/tests/mechanisms.rs::recall_context_uses_only_same_session_assistant_tail`
- Verified-by: `check:blackbox`

### req-f4n7g2: Render bounded context with exact citations

Context budget is 512–24,000 bytes (default 6,000). Begin with the
historical-evidence warning, then render selected records with
`[id@revision]` and title plus body if it fits. Otherwise use a title
with a read-for-details hint, or omit the record if even that cannot
fit. Return text, actual UTF-8 byte count, sequence, policy and citations
for rendered memories. A citation identifies a revision; it is not a
permission or substitute for checking the current record.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`
- Verified-by: `check:blackbox`

### req-w8v2t5: Suppress repeated bodies, not current eligibility

Within one binding, a revision whose body was fully injected less
than 24 hours ago may be represented by a compact still-relevant ref
instead. Prefer new/full records before repeated refs, within the same
budget; title-only output does not mark a body seen. Keep up to 256
record revisions per binding and 512 binding histories. Revision change,
explicit context reset, eviction or process restart allows full
re-injection. Always select eligible current results first so the
repeat cache cannot bring back a forgotten/expired record.

- Verified-by: `check:blackbox`

## Explicit reads and budgets

### req-6m9x3r: Use bounded summaries and progressive disclosure

Historical `/v1/search` returns complete ranked records plus policy,
sequence, score, expansion and truncation information; the row limit
is its search bound. Typed `/v1/query` returns hits with revision refs,
scope/kind/topic, title and body snippet (at most 600 UTF-8 bytes),
policy/notice, truncation and snapshot. List browses eligible records
in lexical ID order with a nullable continuation cursor. Typed
query/list budgets are 512–65,536 bytes (default 8,192); omit further
hits or page with a cursor instead of serializing an unbounded corpus.
List refuses when the budget cannot fit a result and cursor.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_direct_surface_exposes_four_tools_batch_get_and_empty_query_list`
- Verified-by: `check:blackbox`

### req-q5k8p4: Read current and revision-specific views

Use get/get_batch for current eligible records; typed read for
1–40 refs with optional signed snapshot and body/evidence views.
For an eligible record of another revision return changed and
currentRevision, not the old body; ineligible or missing records are
unavailable. Evidence view includes supporting event, quote, role and
observation time. Typed read budget is 512–65,536 bytes (default
65,536), and /v1/get_batch accepts 1–16 bare IDs with a 64 KiB cap.
Refuse oversize reads instead of silently truncating records. Clients
use fresh query/list after stale tokens, as in the
[paging contract](http-api.md). MCP inline-result/overflow budgets
are a separate layer. Current-record reads refuse legacy hexadecimal IDs
with an actionable migration hint rather than looking them up.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::legacy_memory_reads_refuse_with_migration_hint`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mcp_overflow_is_bounded_and_revalidates_revisions_and_scope`
- Verified-by: `check:blackbox`

## Availability and evolution

### req-n8w4h2: Degrade without inventing a local memory authority

Clients should omit recall during service outages, retain completed
observations in a bounded private outbox and retry pending mutations
with their original operation identity and conflict checks. Never fall
back to stale cached memories or an unauthorized mutable replica.
The bundled hook reports HTTP failure and retains its previous
transcript cursor; a general durable outbox and graceful native-client
fallback are integration responsibilities, not implemented by the hook.
No remote filesystem mount is needed.

### req-3p6v9g: Change retrieval strategy only with comparable evidence

Keep the scoped lexical baseline and stored memory semantics independent
of optional embeddings, graph expansion, reranking or query rewriting.
Reserve expensive investigation for explicit retrieval, not per-prompt
inference. Compare against frozen baselines with independently labelled
positive, negative, stale, multilingual and exact identifier queries,
equal context budgets and the same answering model. Measure relevance,
abstention, foreground latency and total learning/retrieval cost.
Do not promote fixed thresholds or new mechanisms from a single
sample. See [performance](../../docs/performance.md) and
[evaluation datasets](../../docs/evaluation-dataset.md).
