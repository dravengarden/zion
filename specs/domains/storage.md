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
| `.zion/access.json`, `.zion/<provider>.json` | Grants and client configuration |
| `.zion/observations/`, `.zion/jobs/`, `.zion/clients/` | Raw evidence, queue and client capture state |
| `.zion/writer.lock`, `.zion/checkpoint.lock` | Instance serialization |
| `.zion/metrics/`, `.zion/reports/`, `.zion/feedback/` | Measurement and feedback |
| `.zion/consolidations/`, `.zion/consolidation.json`, `.zion/checkpoint*.json` | Maintenance state and receipts |

Initialize with storage schema 3 and API version 1; keep storage,
API, retrieval, extraction, and product release identities separate.
Never overwrite existing instance configuration on init. Exclude
`.zion/` plus `*.tmp` in new instance ignore files.
Do not put credentials or raw observations in checkpointed paths.
Restore provisions private grants separately.

- Verified-by: `test:crates/zion/src/cli.rs::initialize_uses_only_zion_private_state`

### req-h7r2m5: Require the current private directory

Use only `.zion/`. Refuse old or dual private paths, non-directories and
symlinked private/journal/memory directories. An opened store must refuse
new lock acquisitions if the private path becomes invalid. New private
directories/files are created with modes 0700/0600; bounded JSON instance
loads require regular nonsymlink files of at most 2 MiB. These are local
filesystem boundaries, not remote access grants.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::store_requires_current_private_directory`
- Verified-by: `test:crates/zion/tests/instance_migration.rs::migrate_historical_base_fixture_and_repeat`
- Verified-by: `test:crates/zion/src/cli.rs::initialize_uses_only_zion_private_state`

## Journal, revisions and replay

### req-c4t8y2: Persist the record contract

A schema-1 record stores ID, owner, scope object, stable topic, revision,
kind (fact, preference, procedure, decision or pitfall), title, Markdown
body, sources, state (active, candidate or forgotten), creation/update
timestamps, nullable expiry and write policy. Forgetting and merging add
their respective revocation or survivor metadata. Maintain revisions of
the same typed identity. Projection files wrap canonical
JSON metadata (without body) in `---` delimiters followed by the Markdown
body; they are not an alternate import or write interface.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`
- Verified-by: `check:blackbox`

### req-p6n9w3: One current journal entry format

Journal filenames use a zero-padded 12-digit sequence, hyphen, full
64-hex operation key and `.json`. Every schema-3 entry contains schema,
key, fingerprint, a `records` array of up to eight revisions, and receipt.
A direct put/forget carries one record and a receipt with ID, revision,
state and sequence. A scoped atomic merge carries a binding and a committed
receipt with operation, sequence and mutation refs. Imported historical
no-op receipts may have an empty records array with an empty scoped receipt.
Replay uses only this format; conversion of older schemas is offline.

- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_rewrites_many_ids_batches_and_private_references_without_losing_visibility`
- Verified-by: `check:blackbox`

### req-x2g7k4: Reject invalid journal replay

Load committed non-dot JSON files in filename order; skip temporary
dot-prefixed files. Validate filename shape, contiguous sequence, entry
schema, operation key agreement, batch bound, unique IDs per entry,
record schema, ID, body/state and consecutive revisions (start at 1).
Refuse repeated operation keys, old entry/manifest schemas and receipts
that do not match the records and sequence.
Validate an entire new batch before publishing any of its records.
Malformed or unsupported journal entries refuse replay, rather than
silently choosing a different authority.

- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_refuses_dirty_live_and_corrupt_instances`
- Verified-by: `check:blackbox`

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

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`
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

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::typed_memory_ids_update_read_reload_and_forget`
- Verified-by: `check:blackbox`

## Atomic merge and receipts

### req-y4n6h8: Commit bounded merges together

Validate the survivor and up to seven distinct members in the same scope
under the refreshed writer lock, including optimistic revisions and
evidence. Publish the entire set of revisions in one schema-3 entry and
project after the commit point. No guest execution or staged write API.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::operator_merge_refuses_candidate_members`
- Verified-by: `check:blackbox`

### req-t8k5q3: Refuse partial or stale mutations

Every mutation validates scope, revision, current evidence and applicable
state under the writer lock before appending. A refused merge leaves the
journal sequence and all records unchanged. Repeat an identical committed
operation by its fingerprint, not by replaying its writes.

- Verified-by: `test:crates/zion/src/service/transport/tests.rs::operator_merge_refuses_candidate_members`
- Verified-by: `check:blackbox`

### req-n6r4x8: Resolve scoped batch receipts

`/v1/receipt` accepts an operation identity and looks up the owner/provider
operation key. Return a committed scoped receipt only when its stored
binding equals the resolved binding. Otherwise return status unknown.
Migration preserves prior receipts as data, not a historical reader.

- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_rewrites_many_ids_batches_and_private_references_without_losing_visibility`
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

### req-q7m3v9: Offline migration and rollback

Stop all instance servers and workers and keep a verified pre-migration
Git checkpoint and private backup. `zion migrate-instance --instance <path>
[--dry-run]` requires a clean, committed instance and nonblocking writer
and maintenance locks. Dry-run creates no directories, locks, files or
Git changes. The migrator renames the old private directory and config
paths, upgrades schema 1/2 entries to schema 3, rewrites issued IDs,
references and ID-bearing file/directory names, repairs journal-derived
projections, and records a private
`.zion/migrations/legacy-id-map.json`. Preserve operation keys, fingerprints,
scope, revision history, state, expiry, credentials and retention timestamps.
Validate replay and before/after memory counts, revisions and visibility;
refuse any mismatch, unknown journal projection, or unrewritable private
state rather than discarding it. Stage replacements, preserve old bytes
until a local Git checkpoint succeeds, and roll back on an installation
failure. Never push. Remove retired manifest fields `execution_api`,
`execution_runtime`, `retrieval_program`, `mcp_draft_revision`,
`product_revision` and `product_sha256`; set `product_version` to the
running binary's version. Report removed and updated field names in
`manifest_changes`, including in dry-run. On schema 3, perform only the
manifest refresh using the same locks, staging and local checkpoint;
preserve journal, projections and the existing private ID map. A completed
migration is idempotent for the same binary version. Rollback across
schemas restores the old checkpoint and matching private backup and binary,
not the old binary against migrated bytes.

- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_cleans_schema_two_manifest`
- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_refreshes_current_manifest_without_rewriting_data`
- Verified-by: `test:crates/zion/tests/instance_migration.rs::migrate_historical_base_fixture_and_repeat`
- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_rewrites_many_ids_batches_and_private_references_without_losing_visibility`
- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_refuses_dirty_live_and_corrupt_instances`
- Verified-by: `test:crates/zion/tests/instance_migration.rs::migration_rolls_back_if_checkpoint_cannot_stage_new_projection`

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

- Verified-by: `test:crates/zion/src/cli.rs::initialize_uses_only_zion_private_state`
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

- Verified-by: `test:crates/zion/tests/mechanisms.rs::eval_archive_moves_expired_observations_with_original_mtime`
