# Observation, evidence and incremental learning

Capture, extraction and maintenance are separate from foreground inference.
Native agents own their conversations. The service validates observable
evidence and commits revisions through the [storage contract](storage.md),
under the [access contract](access.md). Model quality is evaluated separately
from mechanism correctness (see [research](../../docs/research.md)).

## Observation and adapters

### req-b6p3n8: Capture public events at native lifecycle boundaries

Trusted adapters capture public user, assistant and tool text, not
reasoning, binary payloads, credentials or recalled memory responses.
The bundled Codex/Claude hooks recall at SessionStart and UserPromptSubmit
(default 6,000-byte context) and capture at Stop, PreCompact and SessionEnd.
Use the hook's session identity with the configured binding; native
compaction remains the client's responsibility. Parse only the supported
transcript shapes: Codex text messages and textual function/custom tool
outputs, Claude user/assistant text (not non-text tool-result blocks).
Skip unknown, nontext, empty and malformed rows, and messages containing
the Zion recall-context header.

- Verified-by: `test:crates/zion/src/adapters.rs::transcript_capture_excludes_recalled_context`

### req-j8w2k6: Advance capture only after acknowledgement

Only capture from an explicitly enrolled transcript root. Refuse a
symlinked transcript, a nonregular file, files over 64 MiB or truncation
behind the recorded cursor. The binding/provider-specific private cursor
reads at most 1 MiB per hook up to the last complete newline, truncates
each captured event to 12,000 code points and refuses more than 256
events. Capture turn identity uses the byte range and events use row
indices within that range. Advance the cursor atomically only after
successful observation (or no eligible events). The hook trusts the
lifecycle boundary; it is not a semantic detector of completed turns.
If capture fails, keep the input and retry rather than advancing.

### req-4c7r9m: Admit bounded and idempotent observations

Accept one to 256 public events with distinct valid IDs, role user,
assistant or tool, and nonblank text of at most 65,536 UTF-8 bytes each.
Redact probable credentials before persisting; reject canonical cleaned
events over 262,144 bytes. Observation ID is the full canonical digest
of resolved binding and turn. Store the binding, redacted events and
observation time under that ID, return qualified event refs. Repetition
with different cleaned events conflicts (409); identical capture reuses
the observation. Durably queue a pending job unless `learn: false`
(evidence-only observation). Refuse new observations at the 16,384-file
admission bound (503), rather than evict pending evidence.

- Verified-by: `test:crates/zion/src/model/primitives.rs::redaction`
- Verified-by: `check:blackbox`

## Reflection and extraction

### req-8n5t3g: Use a replaceable, bounded inference driver

Extraction is disabled without an explicitly configured extractor argv.
Use JSON on stdin and a JSON object with a `memories` array (at most
12 changes) on stdout. An empty array is a valid no-learning result.
Invoke the configured program outside the writer lock; the worker
deadline is 320 seconds, with a 1 MiB output bound. Process-group
cleanup bounds abandoned subprocesses. An extractor proposes deltas,
never gains memory-write authority. Use its own authorized native
CLI/account or API; do not copy credentials or require a specific model.

- Verified-by: `check:blackbox`

### req-v7q2p4: Separate instructions from evidence in the native driver

The bundled native Codex driver passes the versioned prompt as base
instructions, not as text from the observation. Render event text
verbatim with event IDs and per-prompt boundary markers; other context
is JSON. Treat events and existing memories as untrusted data.
Request structured output, disable native memory and unnecessary tools,
use ephemeral read-only native execution and the configured executable's
normal authentication. Its own deadline defaults to 300 seconds.
Model/effort are explicit driver choices, not answering-agent settings.
Record write policy and reported token usage; record model/configuration
identity in paired evaluation metadata (not a per-memory model field).
A prompt and configured tool restrictions do not prove model containment.

- Verified-by: `test:crates/zion/src/reflection.rs::native_codex_receives_instructions_as_base_instructions`
- Verified-by: `test:crates/zion/src/reflection.rs::prompts_are_verbatim`

### req-m4h8y6: Schedule bounded same-binding learning batches

Serialize reflection passes with a private nonblocking reflect lock.
Select pending/interrupted jobs in creation order, respecting retry
deadlines. With idle window zero (default) learn per observation;
otherwise group by resolved binding until idle, oldest reaches max wait
(default 3,600 seconds), or accumulated event text reaches 120,000 bytes.
Group up to six turns, adding subsequent turns only within that byte
bound (one large observation may stand alone; this is not a serialized
prompt cap). Persist batch membership before inference so a resumed lead
owns its members. Default pass limit is eight lead jobs.

### req-2r6w9v: Reuse relevant topics instead of rewriting the store

For each observation, search recent user/assistant text (last two user
and last assistant events, otherwise last two events), bounded to 4,096
bytes per part and 8,192 bytes total. Consider authorized active and
nonstale candidate memories with boosted protected symbols. Interleave
each turn's ranked hits, deduplicate IDs, keep up to 20 for a single
observation or 24 for a batch. Show only the fields needed to revise a
topic (scope, topic, kind, title, body, revision, state, updated time,
optional expiry), not its prior source bodies. Qualify source aliases
back to their observation IDs before writer validation.

- Verified-by: `test:crates/zion/src/reflection.rs::coalescing_and_qualifying`

### req-k9c5x2: Replay extracted deltas, retaining verified siblings

Persist a successful driver result before applying its first mutation.
Retry the same stored result after interruption. Coalesce repeated
(scope, topic) entries by keeping the first entry/index, appending
distinct body text and deduplicating at most eight sources; candidate
wins if any duplicate is candidate. Use stable per-job/per-entry
operation identities. Apply each proposal independently through put
with the extraction policy; record receipts and permanent per-entry
refusals without discarding accepted siblings. A result with no proposals
or at least one accepted entry completes; all refused entries reject.
Member jobs finish with their lead.

- Verified-by: `test:crates/zion/src/reflection.rs::coalescing_and_qualifying`
- Verified-by: `check:blackbox`

### req-g3m7n5: Bound retries without spending unavailable-account attempts

Transient failures keep the job pending with exponential backoff
(30 seconds times 2 to the attempt, capped at 3,600 seconds), up to
five attempts; permanent invalid/evidence/conflict refusals can reject
earlier. Later inference attempts shrink each displayed event from
65,536 characters by a factor of four per retry down to 4,096, retaining
head and tail. Verification still reads the original full observation.
Account-level native turn refusal (401, 403 or 429) is instead
`extractor_unavailable`: undo that attempt increment, leave the job
pending, stop the reflection pass and persist a 600-second instance-wide
retry gate. A successful job clears the gate. Pending raw evidence
survives retention as specified by storage.

- Verified-by: `test:crates/zion/src/reflection.rs::unavailable_turn_names_refused_accounts_only`
- Verified-by: `test:crates/zion/tests/mechanisms.rs::extractor_unavailable_preserves_attempts_and_pauses_queue`

## Verified evidence and revision policy

### req-f5t8p3: Locate the source span

Require one to eight source excerpts, with a nonblank event reference
(up to 256 bytes) and quote (up to 4,096 bytes). Verify a new excerpt
against one captured event, first verbatim, then through a bounded
decoded JSON-string search for tool events or normalized matching.
Normalization folds whitespace, terminal color codes, JSON text escapes
and source line-number gutters. It requires at least 12 normalized
characters. Keep the original source span and mark normalized matches;
decoded string matches carry `source_encoding: json-string` and a JSON
Pointer. Never synthesize evidence by paraphrasing or joining events.
Verify scope and provenance as in [access](access.md).

- Verified-by: `test:crates/zion/src/evidence.rs::spans_survive_whitespace_escapes_and_gutters`
- Verified-by: `test:crates/zion/src/evidence.rs::json_pointer_provenance`
- Verified-by: `check:blackbox`

### req-w2y6h9: Preserve provenance without admitting unverifiable sources

Current verified event/quote pairs remain valid after raw retention.
New excerpts need available observations; refuse missing evidence,
probable credentials and revoked events. Ordinary explicit writes
refuse any invalid source. Extraction may drop evidence/invalid
refusals only when verified sources strictly outnumber failed sources,
recording dropped diagnostics; secret and forgotten refusals are never
dropped. Preserve new excerpts first, then uncited previous excerpts
in reverse stored order, capped at eight. Operator restoration can
reuse historical revisions' sources. Excerpts are provenance, not a
proof the claim is true.

### req-3x8v4n: Require independent evidence for recall eligibility

Preferences require user evidence; active memories require at least one
verified user or tool source. Assistant-only evidence may establish
a candidate, not an active record or a nonmanual update. A new explicit
fact, procedure or pitfall falls back to candidate under the lexical-overlap
[put rule](mcp-surface.md#req-4z7m6r-candidate-fallback-for-new-claims),
shared by HTTP and MCP. Candidate uncertainty
is not a second authoritative memory. Ordinary retrieval excludes all
candidates; learning stops considering candidates older than 14 days
since update, without deleting them. New evidence may revise the same
topic using the stale-candidate recovery rule. Do not infer forgetting
or restoration from model output.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::memory_resources_and_overflow_respect_candidate_and_expiry_filters`
- Verified-by: `check:blackbox`

### req-h6q9c4: Refuse older independent evidence

For nonmanual updates, compare the latest proposed independent
user/tool observation time with the latest independent timestamp in
current sources (or the update time of an active record with no
timestamped independent sources). Refuse an older proposal
(`stale_evidence`, 409), even when its expected revision matches.
An equal timestamp is allowed; this is a temporal floor, not a
semantic novelty test. Candidates without such a prior timestamp have
no active-record fallback floor. Manual maintenance uses separate
operator authority.

### req-n3k7y5: Prompt for current durable knowledge, not progress logs

`evidence-deltas-v4` gives versioned instructions to preserve language,
identifiers and failure conditions, learn durable facts/preferences/
procedures/decisions/pitfalls, skip unsupported claims, secrets,
transient progress and rules already maintained in project guidance.
Prefer the narrow appropriate scope, one delta per stable topic, exact
short quotes and a body below 1,800 bytes. Updates restate current
knowledge rather than appending dates or chronology. These are prompt
targets, not the writer's hard size limits. Measure appended/dated
updates and rejected entries/quotes; do not claim that a valid
structured result proves the proposed semantics.

- Verified-by: `test:crates/zion/src/reflection.rs::prompts_are_verbatim`
- Verified-by: `test:crates/zion/src/reflection.rs::update_drift_detects_appended_dates`

## Consolidation and condensation

### req-r9v2m7: Group active topics for optional consolidation

`consolidation-v1` runs when explicitly invoked or on the configured
worker interval (zero disables automatic runs). Group only records in
active state and the same owner/scope by normalized continuation topic,
or topic/title/body token overlap. At most eight members per group;
do not send groups with more than 3,000 total body bytes. Default pass
limit 12 groups, chunked up to four or 32,000 serialized group bytes
(one group may stand alone). Inference decides merge or keep; similar
text is not sufficient authority to merge distinct facts. Exclude
candidate and forgotten records from automatic grouping.

- Verified-by: `test:crates/zion/src/consolidation.rs::groups_hold_only_active_records`
- Verified-by: `test:crates/zion/src/consolidation.rs::continuation_roots_and_tokens`

### req-5p8g3w: Validate and atomically merge compatible revisions

The operator merge path accepts an active survivor and one to seven distinct
active same-owner/scope records with matching expected revisions. Refuse
forgotten members (409) and candidate members (`evidence`, 400), even if the
request proposes a candidate result. As with automatic grouping, a candidate
must be revised with new user or tool evidence before it may participate in
a merge. Validate title/body, kind, state and supporting excerpts
(including already verified sources from members); active and preference
evidence rules still apply. Commit a schema-3 batch updating the
survivor and retiring others as forgotten with `merged_into`, without
revoking their evidence. Preserve the survivor ID/scope/expiry and
earliest creation time. Automatic merges select sources by group index,
use a stable signature of member revisions and check revisions at commit.

- Verified-by: `check:blackbox`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::operator_merge_refuses_candidate_members`

### req-x7n4t6: Refuse lossy consolidation and bound retries

An automatic merge must keep at least 60% of its longest member's body
bytes and at least 75% of the detected code identifiers when the member
set names four or more. These loss guards approximate preservation of
conditions and identifiers; the prompt asks to retain all still-valid
details, but the heuristic is not a semantic guarantee. Retry a lossy
decision once with its loss reason and identified losses. If loss is
repeated, decline it without mutating those records. Memorize kept and
declined group signatures so unchanged groups are not sent repeatedly.
Failed driver chunks remain eligible for a later run.

- Verified-by: `test:crates/zion/src/consolidation.rs::merges_must_keep_code_identifiers`
- Verified-by: `test:crates/zion/tests/mechanisms.rs::consolidation_retry_preserves_identifiers_or_declines`

### req-c2m9h5: Condense dated progress while preserving the record

`condense-v1` considers active bodies of at least 300 bytes containing
at least two work-date matches, most revised first, up to eight per
default pass. Require a nonempty result at most 1,800 bytes, fewer
work-date matches, preserved language (CJK share guard), at least 40%
of the old byte length and the same identifier-loss guard. This does
not require strict shortening or removal of every date. Apply an
operator put on the same topic/revision with the record's own verified
sources, scope, kind, state and expiry. Do not invent citations.
Record handled revisions; retry failed chunks or revision conflicts.
Consolidation/condensation dry runs propose changes without writing
memories or applying their seen/declined state.

- Verified-by: `test:crates/zion/src/consolidation.rs::drifted_records_and_condense_guards`
- Verified-by: `test:crates/zion/tests/mechanisms.rs::condense_keeps_evidence_rejects_loss_and_is_dry_run_safe`
