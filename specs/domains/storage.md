# Durable storage and recovery

The instance filesystem is the authority, not the public product tree or
another client's cache. See [ADR-002](../decisions/adr-002-filesystem-git-memory.md),
[identifiers](identifiers.md) and [instance operations](../../docs/operations.md).
Git is a checkpoint and recovery layer, not the request commit mechanism.

## Instance layout

### req-v3k8n2: Separate durable and private paths

The private instance root contains:

| Path | Purpose |
| --- | --- |
| `instance.json` | Manifest, storage/API versions and worker settings |
| `journal/*.json` | Immutable, authoritative operation entries |
| `memories/*.md` | Current record projections keyed by issued memory ID |
| `.gitignore` | Private state exclusions |
| `<private>/access.json`, `<private>/<provider>.json` | Grants and client configuration |
| `<private>/observations/`, `<private>/jobs/`, `<private>/clients/` | Raw evidence, queue and client capture state |
| `<private>/writer.lock`, `<private>/checkpoint.lock` | Instance serialization |
| `<private>/metrics/`, `<private>/reports/`, `<private>/feedback/` | Measurement and feedback |
| `<private>/consolidations/`, `<private>/consolidation.json`, `<private>/checkpoint*.json` | Maintenance state and receipts |

Initialize with storage schema 2 and API version 1; keep storage,
API, retrieval, extraction, and product release identities separate.
Never overwrite existing instance configuration on init. Exclude both
`.zion/` and `.matrix/` plus `*.tmp` in new instance ignore files.
Do not put credentials or raw observations in checkpointed paths.
Restore provisions private grants separately.

- Verified-by: `test:crates/zion/src/cli.rs::initialize_uses_zion_by_default_and_excludes_both_private_paths`

### req-h7r2m5: Select one private state directory

Use the existing `.matrix/` directory in legacy instances; otherwise use
`.zion/`. Do not automatically move private files or rewrite the legacy
ignore file on open. Refuse dual directories, non-directory private paths
and symlinked private/journal/memory directories. An opened store must
refuse new lock acquisitions if the selected private path changes.
New private directories/files are created with modes 0700/0600;
bounded JSON instance loads require regular nonsymlink files of at most
2 MiB. These are local filesystem boundaries, not remote access grants.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::store_refuses_dual_private_directories_without_switching_locks`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `test:crates/zion/src/cli.rs::initialize_uses_zion_by_default_and_excludes_both_private_paths`

## Journal, revisions and replay

### req-c4t8y2: Persist the record contract

A schema-1 record stores ID, owner, scope object, stable topic, revision,
kind (fact, preference, procedure, decision or pitfall), title, Markdown
body, sources, state (active, candidate or forgotten), creation/update
timestamps, nullable expiry and write policy. Forgetting and merging add
their respective revocation or survivor metadata. Maintain revisions of
the same identity, including legacy IDs. Projection files wrap canonical
JSON metadata (without body) in `---` delimiters followed by the Markdown
body; they are not an alternate import or write interface.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `check:blackbox`

### req-p6n9w3: Retain both journal entry formats

Journal filenames use a zero-padded 12-digit sequence, hyphen, full
64-hex operation key and `.json`. Each entry contains schema, key,
fingerprint and receipt. Schema 1 carries one `record`; its receipt
contains ID, revision, state and sequence. Schema 2 carries binding and
up to eight `records`; its committed receipt contains operation, sequence
and mutation ID/revision/state refs. Direct put/forget use schema 1 even
in schema-2 instances; batch writes (including merge) require schema 2.
Read both formats in sequence without rewriting older entries.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`

### req-x2g7k4: Reject invalid journal replay

Load committed non-dot JSON files in filename order; skip temporary
dot-prefixed files. Validate filename shape, contiguous sequence, entry
schema, operation key agreement, batch bound, unique IDs per entry,
record schema, ID, body/state and consecutive revisions (start at 1).
Refuse repeated operation keys and a batch under a schema-1 manifest.
Validate an entire new batch before publishing any of its records.
Malformed or unsupported journal entries refuse replay, rather than
silently choosing a different authority.

### req-r5w8c2: Serialize and durably commit operations

All committed memory mutations use the in-process state mutex and the
instance's exclusive writer flock, refreshing the journal before checks.
Atomic replacement writes a sibling private temporary file, syncs its
contents, renames it and syncs the parent directory. Persist the journal
before success and before projecting records. An error after the commit
point (including projection failure) does not undo the journal entry.
Repair projections from committed records on opening and checkpointing;
write unchanged projections only when necessary. The in-memory
revision-keyed search index is disposable. A restart reconstructs it
from journal records, not manually edited Markdown.

### req-m8v3p6: Check operation identity and optimistic revisions

Operation keys hash canonical `[owner, provider, operation]`; ordinary
write fingerprints hash `[resolved binding, request]`. Check a repeated
operation before revision/evidence validation: the same fingerprint returns
its original receipt, a different one returns `operation_conflict` (409).
A new topic requires expected revision zero; existing topics require
their current revision (otherwise `revision_conflict`, 409).
Preserve the nonmanual stale-candidate recovery exception in the
[MCP write contract](mcp-surface.md). The journal records resulting
revisions, not a separate expected-revision field.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `check:blackbox`

### req-g9c2t7: Forget with a durable tombstone

Logical forget increments revision, clears body/sources, and retains the
sorted, deduplicated set of supporting event refs in `blocked_events`.
Keep the ID, topic and old journal revisions. Ordinary writes must not
revive a forgotten topic or use revoked evidence, including across other
scopes of the same owner. Explicit operator restore requires the correct
revision and may cite sources from earlier journaled revisions.
Merge uses a separate `merged_into` retirement without revoking its
sources. Prior Git history remains; physical erasure requires a separately
authorized history and backup purge.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `check:blackbox`

## Historical staged transactions

The retained transaction layer is a storage-compatibility mechanism, not
a public program-execution endpoint (see
[ADR-003](../decisions/adr-003-retire-codeact.md)).

### req-y4n6h8: Stage bounded mutations on scoped snapshots

A transaction shares immutable record revisions from a refreshed journal
sequence; it does not copy the complete corpus. Include visible records and
same-owner forgotten records for internal source-revocation checks. Retain
only hidden short IDs for writable collision probing. Staged puts/forgets
use the common validation, expose pending refs, and change the local
snapshot stage. Allow at most eight mutations, at most one per record.
A successful schema-2 finalization writes a single batch receipt.

- Verified-by: `test:crates/zion/src/transaction.rs::snapshot_shares_records_past_the_former_bounds`
- Verified-by: `test:crates/zion/src/transaction.rs::snapshot_keeps_visible_and_forgotten_records`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::short_id_collisions_probe_past_visible_and_hidden_records_in_staged_writes`
- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`

### req-t8k5q3: Revalidate before finalization

No commit from a failed, closed or cancelled transaction. Read-only views
cannot stage mutations. On finalization refresh under the writer lock;
resolve a matching prior receipt first for writable transactions, then
refuse if the initial journal sequence changed. Recheck disclosed
references for scope, revision and current recall eligibility, including
expiry and forgetting even for read-only snapshots. Reapply staged
requests under the lock so retention/evidence changes cannot invalidate
an unchecked commit. A refusal must not publish a partial batch.

### req-n6r4x8: Resolve historical batch receipts

`/v1/receipt` accepts an operation identity and looks up the owner/provider
operation key. Return the committed schema-2 receipt only when its stored
binding equals the resolved binding. Otherwise return status unknown,
including for schema-1 entries. Preserve receipts after reopening.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::mixed_memory_ids_update_read_reload_and_forget_without_renaming`
- Verified-by: `check:blackbox`

## Checkpoints and migrations

### req-w3y8g5: Checkpoint the local journal and projections

Repair current projections while holding the writer lock, initialize an
instance Git repository if needed, and stage only the declared paths:
non-dot journal JSON and memory Markdown files, `instance.json` and
`.gitignore`. Refuse unrelated staged paths (`git_index`, 409). Commit
only when the index changed, with the captured sequence in the message.
Checkpoint receipts record revision, sequence, changed, pushed and time.
A continuous worker attempts maintenance at startup and periodically
(default 900 seconds); a pre-migration checkpoint is operator-managed.

- Verified-by: `check:blackbox`

### req-k5h9p2: Isolate optional backup publication

Publication is opt-in. Hold the separate checkpoint flock across the
operation but release the writer lock before pushing the captured revision.
Skip publication of an unchanged, already published revision. Do not
force-push or merge automatically. A failed push preserves local commits
and accepted memory. Report a generic failure to callers and keep private
checkpoint/attempt receipts and metrics. Git subprocesses have a
45-second deadline; recorded failure stderr is bounded and redacted.

- Verified-by: `test:crates/zion/src/store/journal.rs::git_failure_keeps_the_reason_without_credentials`

### req-q7m3v9: Protect schema upgrades and rollback

The historical Matrix 0.2.3 bridge kept 0.2.2 API, runtime and retrieval
behavior while reading schemas 1 and 2, restoring batch receipts and
repairing projections. It could not execute guest programs or append new
batches. It was the rollback floor for that historical migration, not a
compatible artifact shipped today. Current rollback also requires a reader
that accepts issued short IDs.

For an upgrade, stop all instance servers/workers, checkpoint and verify
restore with a compatible reader, and retain a compatible rollback pin.
`upgrade-storage` refreshes under the writer lock and atomically sets the
manifest's `storage_schema` to 2 only if the expected journal sequence
matches (otherwise `revision_conflict`, 409). Do not lower the manifest or
roll back to a schema-1-only reader after a batch is committed. Stopping
services and validating restore are operator prerequisites, not automatic
actions of this command.

- Verified-by: `check:blackbox`

### req-f8p2w6: Explicit, read-only native import

Import only an explicitly selected regular nonsymlink Markdown file (at
most 4 MiB) or Codex stage1 SQLite database (read-only; at most 2,048
selected threads). Never walk a provider home or import credentials.
Redact and chunk text into at most 3,000-character fragments in the
selected project scope. Import as candidate facts by default; activation
is an explicit operator choice. Identity and operation derive from source
identity/content; provenance is recorded in the operator excerpt.
Keep the original binding on retry, selecting an unambiguous enrolled
runtime or specifying it explicitly. Preview the source and checkpoint
before importing; the command does not implement a dry-run or automatic
rollback.

- Verified-by: `test:crates/zion/src/cli.rs::initialize_uses_zion_by_default_and_excludes_both_private_paths`
- Verified-by: `check:blackbox`

### req-d6x9k3: Retain raw input privately

Retain pending jobs even past the raw retention window. Completed/rejected
observations and jobs expire after the configured 1–365 days (worker default
14); observations with no job use the shorter of that window and two days.
The optional private evaluation archive has an absolute directory outside
the instance and an independent 1–730 day retention window. Move expired
input there preserving modification time, prune by its own window;
otherwise delete expired input. Durable memory excerpts survive raw
retention. See [evaluation datasets](../../docs/evaluation-dataset.md).

- Verified-by: `check:eval-archive`
