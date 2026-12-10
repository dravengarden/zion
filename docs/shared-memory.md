# Shared memory architecture

## Product and instance

Zion owns the shared memory service, adapters, schemas, deterministic tests
and evaluation tools. Each separate private instance owns its configuration,
durable memories and product revision pin. Storage, API, extraction and
retrieval policies evolve independently. Upgrades preserve instance identity
and data. New instances store private state under `.zion/`; legacy
`.matrix/` instances remain supported. Having both directories is refused
so there is never more than one writer lock domain.

One service serializes writes. Multiple machines and providers are clients,
not independently merging mutable replicas. Git provides checkpoints and
recovery, not request transactions. The execution runtime and logical
project binding need not be hosted on the memory server.

```text
         Native agent or optional Matrix integration
  authenticated owner / provider / runtime / project / machine / session
                            |
               recall | observe | propose | correct
                            |
                     Zion scoped API
                  /                 \
       incremental reflection       bounded retrieval
                  \                 /
             file journal and Markdown documents
                   rebuildable search index
                            |
                  serialized Git checkpoints
```

Native agents own conversations, compaction, authentication and execution.
The client adapter supplies the session binding and handles lifecycle
integration. Provider variants are separately enrolled with explicit sharing
grants.

## Scope and authority

Authentication fixes owner, provider, runtime and project grants. Session
binding identifies the logical project, executor machine and native session
(carried via `X-Zion-Binding` or legacy `X-Matrix-Binding` on MCP HTTP,
and `ZION_SESSION_BINDING` or legacy `MATRIX_SESSION_BINDING` for adapters).
These values come from a trusted adapter, not prompts or ephemeral
working-directory hashes. Use an explicit project identity shared across
machine registrations; matching directory names are insufficient evidence.

Scopes are user, project, machine, provider and task. Filter before ranking.
Project knowledge can cross providers with the same owner's grant;
provider-specific knowledge stays scoped. Evidence retains runtime and
execution placement. Memory is fallible context: current instructions,
repository guidance and live observations take precedence. Required rules
remain in versioned project guidance.

## Durable data

Each entry has a stable ID and topic, revision, scope, kind, title, Markdown
body, source references, timestamps, optional expiry and active/candidate/
forgotten state. Kinds cover preferences, facts, procedures, decisions and
pitfalls.

Immutable operation files are the journal. Each contains validated changes,
expected revisions and its receipt; fsync precedes success. Current Markdown
files and indexes are materialized from committed operations. Restart
replays them and ignores incomplete temporary files. External imports go
through validation. Operation IDs make retries idempotent; changed payloads
under the same ID and stale revisions are rejected.

Raw observations, queues, credentials, caches and indexes stay outside Git
under `.zion/` (or `.matrix/` on legacy instances).
Bound raw retention and keep minimal durable source excerpts. Redact secrets
before persistence. Source text is evidence, never extractor instructions.
Record extraction policy/model versions and reject missing evidence.

## Complete memory lifecycle

1. Capture completed public user, assistant and tool events with stable IDs.
   Omit reasoning, binary payloads, credentials and recalled memory responses
   to avoid feedback loops. Incomplete turns remain pending.
2. Durably queue observations. An idle worker extracts incremental changes
   against relevant existing notes without blocking foreground inference.
3. Validate scope, supporting excerpts, bounds, revisions and expiry.
   Ordinary evidence-backed memories can activate; conflicting or unsupported
   candidates need further evidence or explicit correction. Active entries
   require user or tool evidence. An assistant repeating a memory cannot
   independently establish it. Older evidence cannot overwrite a newer
   supported entry even if a delayed extractor knows its revision.
4. Start/resume and prompt boundaries retrieve compact context. Search and
   read tools provide details. Provider lifecycle integration restores access
   after native compaction without replacing the compaction algorithm.
5. New evidence creates revisions. An update restates current knowledge, not
   the chronology of work. Forgetting persists a tombstone; delayed jobs and
   stale caches cannot silently resurrect the entry. Ordinary reads return
   only active, unexpired records.
6. Optional consolidation merges compatible active topics and condenses
   dated progress without dropping identifiers or evidence. Candidates
   become active through new evidence, never through a merge.

The extractor is a replaceable inference driver using an explicitly
configured native CLI/account or API through its normal owner. Do not copy
credentials. Bound job input/output, runtime, retries and resource usage.
Preserve pending work across interruption. Account-level refusal should
pause the queue without discarding individual jobs.

## Retrieval and availability

Begin with authorized scope filters, lexical ranking, topic/title signals,
Unicode-aware tokenization and citations. Inject a small index and selected
notes; retrieve details on demand. Test Chinese, English, exact paths/names
and error strings. Insufficient relevance means no memory result.
For terse replies, automatic context recall also considers the tail of that
session's previous assistant message, never another session's.

Embeddings, reranking, graph traversal and query rewriting are optional
strategies. Require improvements over a frozen lexical baseline under equal
context, latency and cost budgets. Ordinary recall never requires another
model inference; expensive investigation is explicit.

During an outage, a client should omit recall and retain completed
observations in a bounded private outbox. It must not fall back to stale
cached entries or write unauthorized local replicas. Pending writes retain
operation IDs and conflict checks on reconnection. No remote filesystem
mount is required.

## Git and recovery

Checkpoint periodically when changed (15 minutes by default) and before
migrations. Hold the writer lock while staging and committing only declared
data paths. Push failure preserves local commits and reports degraded
backup health. Never force-push or roll back accepted memory because backup
is unavailable. Remote publication is opt-in for the instance owner.

Logical forgetting excludes recall and automatic resurrection; Git history
retains older content. Physical erasure needs a separate explicit history
and backup purge. Ordinary forget cannot claim physical erasure.

## Integration and cutover

Zion's standalone HTTP and MCP stdio clients work independently of Matrix.
An optional session-control adapter can grant
`memory_search`, `memory_get`, `memory_put`, and `memory_forget`
([the direct MCP surface](direct-surface.md)) alongside its bound project
tools and refresh recall at each prompt boundary.

Test native CLI hooks and remote adapter integrations separately. Do not
disable a native memory system until the intended replacement is accepted.
New sessions select compatible generations; existing workers should retain
theirs during a rollout. Native imports select explicit memory files or
database threads with provenance, preview and rollback. Never import entire
homes, credentials, plugins or private variant state.

## Acceptance and evolution

Mechanism tests cover scope isolation, exact and multilingual recall, stale
revisions, concurrent writes/checkpoints, interruption/restart, idempotency,
expiry, forgetting, stale jobs, cache invalidation, migration and restore.

Real acceptance tests both directions of cross-provider learning. Teach a
verified build pitfall in one session; solve a later task in a fresh session
without restating it. Change the condition and verify repair; forget it and
verify delayed work cannot restore it. Repeat with different execution
machines, real resume and compaction. Include no-answer questions,
conflicting sources and evidence that contains misleading instructions.

Compare no memory, simple file/lexical recall, native memory and Zion using
the same answering model and context budget. Keep holdout labels out of
learning inputs. Measure task behavior, supported/stale/incorrect recall,
missed learning, correction, abstention, foreground latency, queue lag,
storage growth and total tokens/cost. Mechanism tests do not prove model
quality.

Periodically review research and observed failure modes. Each proposed
change records a falsifiable hypothesis, baseline, holdout results,
operational cost, migration impact and rollback. Evaluate in a separate
instance or shadow mode before promotion. No release is required when
there is no demonstrated improvement. Storage changes require dry-run
migration and a restore drill.
