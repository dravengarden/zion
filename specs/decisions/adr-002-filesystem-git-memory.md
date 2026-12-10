# ADR-002: Filesystem memory authority and Git checkpoints

Status: accepted.

## Context

Providers and execution machines need shared durable memory, not a set of
independently mutable corpora. Git history is useful for recovery, but
merging files cannot safely resolve conflicting semantic updates.

## Decision

Use a filesystem journal of validated operations as the durable authority.
Serialize writes through the instance writer lock, check evidence, operation
identity and expected revisions, and atomically persist the journal before
acknowledging commitment. Current Markdown records and search indexes are
derived, rebuildable views. Retain schema-1 single-record and schema-2 batch
replay and receipts; storage evolution requires compatible readers.

Git is a recovery/checkpoint mechanism, not the request transaction system.
Under the writer lock, repair projections and commit only journal JSON,
current Markdown memories, the instance manifest and its ignore file.
Refuse unrelated staged paths. Optional remote publication uses the
committed snapshot outside the writer lock, serialized by the checkpoint
lock. Publication failure must not roll back accepted memory.

## Consequences

- Clients share one authority; do not use last-write-wins or independent
  replica merges for semantic conflicts.
- A restart or restore can rebuild projections and indexes from the
  journal. A compatible reader and verified restore are migration gates.
- Credentials, raw observations, queues, logs and indexes remain private,
  outside tracked instance data.
- Forgetting creates a durable logical tombstone. Git history may still
  hold older content; physical erasure is a separately authorized process.

See [shared memory architecture](../../docs/shared-memory.md),
[storage bridge](../../docs/storage-bridge.md),
[store](../../crates/zion/src/store.rs) and
[operations](../../docs/operations.md).
