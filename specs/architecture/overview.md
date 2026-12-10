# Architecture overview

Zion provides shared, long-term memory for coding agents. The `zion` Rust
binary contains the HTTP service, MCP stdio relay, instance-management CLI
and optional background worker. It can be used directly or through an
optional agent-control integration. The release package on Linux is a
static executable; development, evaluation and verification use Rust.

The service owns scoped reads, journaled writes and evidence validation.
The journal is authoritative; Markdown projections and search indexes are
derived from committed records. Git checkpoints provide recovery, not the
request transaction mechanism.

## System boundaries

### req-nt6k3h: Memory is evidence, not authority

Zion must not replace the native agent's conversation, compaction,
authentication or execution runtime. Trusted client adapters establish
logical session bindings. Memory context is historical evidence; current
user instructions, repository policy and live facts take precedence.
Required rules remain in versioned project guidance; a client binding need
not share the memory server's machine or execution runtime.

### req-2q5g8w: One private state and writer-lock domain

Each instance must have one private state directory and writer-lock domain.
Only `.zion/` is supported. Refuse an instance with the former private
directory, dual directories, or a symlink. The offline migrator is the
sole previous-format reader. An opened store must not silently switch
private directories.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::store_requires_current_private_directory`

### req-j4y8tx: Public product, private instances

The product tree must remain public and independent of instance data,
credentials, raw observations, evaluation receipts and deployment identity.
Each private instance owns its configuration, data and release pin.
Public fixtures must be synthetic. The product verification gate must
check tracked and new nonignored files, including specifications, for
private content and instance-state paths. Inspect the synthetic archive
without extracting it. Reviewed pins limit exact public dependencies and
fixtures; they never exempt private names or credential scans.

- Verified-by: `test:crates/zion/tests/public_hygiene.rs::binary_private_paths_and_symlinks_fail_closed`
- Verified-by: `test:crates/zion/tests/public_hygiene.rs::specs_are_scanned_as_tracked_and_untracked_files`
- Verified-by: `check:public-hygiene`

### req-r7k2v4: Rust product and maintenance toolchain

The repository's implementation, deterministic checks, fixture drivers
and operator tools are Rust. The sole TypeScript source is Vasco's
required static spec configuration DSL. Retired execution and interpreter
tooling lives in Git history. The Linux release packages only the `zion`
service binary; workspace `zion-tools` is explicit operator tooling, not
part of the service runtime. Instance manifests record the product version,
not obsolete interpreter identities or release artifact hashes; product
distribution and instance release pins remain operator-owned. The pinned
shell verifies current synthetic mechanisms, public-tree hygiene, and
byte-exact Unicode regeneration.

- Verified-by: `test:crates/zion/tests/public_hygiene.rs::language_gate_allows_only_vasco_typescript`
- Verified-by: `check:public-hygiene`
- Verified-by: `check:unicode-check`

## Integration and acceptance

### req-f7m2k9: Preserve native lifecycle ownership during rollout

Standalone HTTP and MCP work without a session-control service. An
optional control adapter can add the same bound memory tools and refresh
context at prompt boundaries. Test native CLI hooks and remote adapters
separately with pinned client fixtures. Do not disable native memory
before replacement acceptance. Zion owns the current wire contract; clients
follow it rather than negotiate obsolete Zion aliases. Change the instance
release pin only after stopping the prior generation, migration and restore
checks, and refreshing client discovery. See [ADR-007](../decisions/adr-007-no-backward-compatibility.md).

### req-v5c8r3: Require evidence beyond deterministic mechanism tests

Mechanism acceptance covers scope and exact/multilingual retrieval,
stale revisions and evidence, concurrency/checkpoints, interruption and
restart, idempotency, expiry, forgetting, invalidation, migration and
restore. It is a coverage target, not a claim that all cases have a
test. Real native acceptance additionally requires cross-provider
learning in both directions across machines and fresh sessions: teach a
verified build pitfall, solve a later task without restating it, correct
changed conditions and forget it with delayed work still pending.
Exercise actual resume and compaction.
Include no-answer queries, conflicting evidence and misleading source
instructions. Record failures and untested cases instead of inferring
native-memory replacement quality from a synthetic replay.

### req-p9n3y6: Gate policy and format changes on matched evaluation

Compare no-memory, simple lexical/file recall, native memory and Zion
under the same answering model and context budget. Keep holdouts out of
learning inputs. Evaluate missed learning, supported/stale/incorrect
recall, repair, abstention, actual task behavior, queue lag, storage,
latency and total tokens/cost. Each proposed policy change needs a
falsifiable hypothesis, baseline, holdout results, cost, migration and
rollback assessment; use a separate instance or shadow evaluation.
Promote only demonstrated improvements. Storage changes require a
dry-run migration and restore drill before instance rollout.

See [evaluation tools](../domains/evaluation.md),
[performance](../../docs/performance.md) and
[evaluation datasets](../../docs/evaluation-dataset.md) for methods,
not guarantees that a particular provider integration has passed.

## Domain orientation

The domains evolve independently:

- [HTTP API and client transport](../domains/http-api.md) and
  [MCP tools, discovery and resources](../domains/mcp-surface.md).
- [Identifiers](../domains/identifiers.md) and
  [durable storage and recovery](../domains/storage.md).
- [Client grants and scope](../domains/access.md),
  [learning](../domains/learning.md) and [retrieval](../domains/retrieval.md).

See [ADR-006](../decisions/adr-006-separate-recall-from-inference.md) for
the lifecycle decision and [operations](../../docs/operations.md) for
instance management.
