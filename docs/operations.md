---
description: Instance setup, enrollment, worker maintenance, backup and release procedures.
---

# Instance operations

Run product commands inside the pinned development shell, or use the
immutable package built by `nix build .#zion`. Keep the instance in a
separate private directory and repository, not the product checkout.
The canonical contracts are in [Living Specs](../specs/README.md).

## Initialize and serve

```sh
zion init --instance "$HOME/zion-example" --owner alice \
  --project example --project example-acceptance --runtime local --machine host-a
zion serve --instance "$HOME/zion-example" --bind 127.0.0.1 --port 7331
```

Initialization refuses to overwrite an existing instance. It generates
separate Codex, Claude and operator credentials in mode 0600 files under
`.zion/` (excluded from instance Git).
The default runtime identity is `local`; the initial binding machine
defaults to that runtime. Choose stable identities through `--runtime`
and `--machine`, rather than deriving them from a worktree path.
Existing enrollments keep their configured runtime and machine.

Older instances must be migrated offline before opening with the current
release; see [migration](#migrate-an-instance).

Set each trusted client binding to its logical project, execution machine
and native session. Client adapters may use `ZION_SESSION_BINDING`.
An empty or unset override retains the configured binding. HTTP MCP uses
only `X-Zion-Binding`; conflicting duplicate headers are rejected. Scoped
HTTP API calls use the body binding. See [the HTTP and transport spec](../specs/domains/http-api.md).

Only granted projects can be selected. Codex, Claude, Grok, Antigravity,
DeepSeek Harness and the Claude/Codex DeepSeek variants can be separately
enrolled as client principals. Each needs its own `access.json` entry
and token. Provider scope is specific to it; same-owner clients with
matching bound scopes can share user, project and machine knowledge. Keep the operator
grant separate. See [client grants](../specs/domains/access.md).

## Observe, learn and recall

`zion call --config <private-client.json> <operation>` reads a JSON payload
on stdin. Operations include observe, context, search, get, put, forget,
query, read, list and receipt. The historical guest program endpoints are
retired; see [compatibility](compatibility.md).
`zion mcp --config <private-client.json>` relays the four scoped memory
tools via MCP stdio. Writes require supporting excerpts and optimistic
revisions.

`zion hook --config <private-client.json> --provider codex|claude` accepts
the native hook event on stdin. Start/resume/compact SessionStart and
UserPromptSubmit return bounded context; Stop/PreCompact/SessionEnd capture
public transcript events. Explicitly enroll the permitted transcript roots.
Unknown records, reasoning, nontext content and messages carrying the
Zion recall-context header are excluded. Remote adapters must
independently verify execution placement.

### Extraction and retention

The instance's `extractor` field is an argv array for a program that reads
a JSON job on stdin and returns an object containing a `memories` array.
An empty array is a valid no-learning outcome. Extraction is disabled
until an explicit extractor is configured. Zion bounds runtime and output,
persists the result before applying changes, verifies evidence and retains
failed jobs. Verified entries commit independently of refused siblings;
a job is rejected only when no entry is accepted.

`extraction_idle_seconds` (default 0, per-turn extraction) holds a session's
pending turns until it has been quiet that long, or until the oldest reaches
`extraction_max_wait_seconds` (default 3600). Batches group up to six
turns within a 120,000-byte event-text grouping bound (one large
observation may stand alone). Use the same batch
boundaries when comparing extractors.

Excerpts match verbatim or after folding whitespace, terminal colors, JSON
escapes and line-number gutters. A folded match stores the source's own span
and marks `source_match: normalized`. Paraphrases and excerpts joined across
events or fields never verify. If verified excerpts are a strict majority,
an entry retains them and records unverifiable ones as `dropped_sources`.

Driver timeouts and other transient failures retry up to five attempts with
exponential backoff and less event text on subsequent attempts. Account-level
native turn refusals (401, 403 or 429) are instead `extractor_unavailable`:
the job keeps its attempt count and full evidence while reflection pauses
for 600 seconds. Private `extractor-unavailable.json` records this
state until a job completes again. Do not repeatedly submit every job when
a shared account is unavailable.

The native driver allows 300 seconds per job by default (`infer-codex
--timeout` overrides it); the worker allows 320 seconds per driver process.
Input size, timeout and queue lag are measured. The included `zion infer-codex
--executable <exact-native-cli>` driver uses normal CLI authentication, with
native memory and unnecessary tools disabled. Its instructions replace the
base instructions. It does not copy authentication. Pin the executable and
its owned environment; do not inherit unrelated provider identities.
The optional `--model` and `--reasoning-effort` belong to the extractor
subprocess, not the answering agent. Record them in evaluation metadata.

```sh
zion reflect --instance "$HOME/zion-example"
zion work --instance "$HOME/zion-example"
zion status --instance "$HOME/zion-example"
```

The worker processes jobs and checkpoints at startup and every 15 minutes
by default. Completed/rejected raw observations expire after 14 days;
pending jobs survive. Evidence-only turn observations expire after two days.
The 16384-observation admission bound refuses further capture when retention
or the queue cannot free space. See [performance](performance.md) for
private report snapshots.

Set `evaluation_archive` in the instance manifest to an object with an
absolute `dir` and `days` (1–730) to move expired observations and jobs
into a private archive instead of deleting them. Their modification time
is retained for pruning. Keep the archive outside the instance's Git
backup. See [evaluation datasets](evaluation-dataset.md).

### Maintenance

Under `evidence-deltas-v4`, an update restates the current knowledge
instead of appending dated progress. Job metrics carry `appended_updates`
and `dated_updates`. Updates may repeat verified sources from the current
revision after their observations expire; new excerpts still require
retained evidence.

Operators can merge compatible records with the `merge` call: `into`
identifies the surviving ID and expected revision, `merged` lists one to
seven records of the same scope, and title, body and sources replace the
survivor's content. Sources may repeat excerpts already verified into those
records. One schema-3 journal batch revises the survivor and retires the
others as forgotten with `merged_into`. Unlike explicit forget, their
source events remain citable.

The worker consolidates when `consolidation_interval_seconds` is set (0
disables it), recording runs under the private `consolidations/` directory.
Only active records form automatic groups. Heuristic loss guards check
body retention and code identifiers; oversized groups are skipped. The
same run condenses up to eight active records with at least two work-date
matches (`condense-v1`), writing revisions with their own sources. A rewrite
needs fewer work-date matches and must satisfy byte, language and
identifier-loss guards. These are not a guarantee of semantic fidelity or
strict shortening. Condense outcomes are recorded separately; a record is
not repeatedly rewritten at one revision.
Use `zion consolidate --instance <instance> --dry-run` to preview, with
optional `--condense-limit` to size the pass. An operator put with
`"restore": true` can revive a merged or forgotten record citing excerpts
from earlier revisions. See [learning](../specs/domains/learning.md) for
the exact merge, loss and condensation contracts.

## Checkpoint and restore

```sh
zion checkpoint --instance "$HOME/zion-example"
```

Only journal JSON, current Markdown memories, `instance.json` and
`.gitignore` are staged. Unrelated staged content causes refusal. No force
push or automatic merge is performed. Failed publication preserves local
commits and data. Checkpoints commit as `Zion <zion@localhost>`.

Set an authorized private origin, then explicitly opt in to remote
checkpoint publication (`checkpoint --push` for one checkpoint, or
`push: true` in instance settings for the worker). Never put secrets in
`instance.json` or extractor command arguments. Verify publication from the
actual service environment and inspect its checkpoint receipt; an
interactive Git success alone is insufficient. Use a properly owned SSH
configuration, preserve host-key verification and do not copy credentials
from another runtime.

Restore by cloning the private instance repository, provisioning client
credentials through its owning deployment and starting the matching
release. The journal regenerates current files and indexes. Raw observations
and pending jobs are deliberately not in Git and require separate private
retention if needed. Keep the previous binary and matching data backup before migrations.

Forget is logical: it excludes recall and revokes supporting events so old
jobs cannot recreate the entry under another topic. Git history remains.
Physical erasure requires a separately authorized history and backup purge.

## Migrate an instance

Stop all instance servers, workers and client writers. Using the old release,
take a local checkpoint, verify restore, and make a separate private backup
(including its private directory, observations, queues, grants and reports).
The instance must be a committed Git repository with a clean index and
worktree; ignored private state is not tracked. Use the new release only to
migrate it, not to start services yet.

```sh
zion migrate-instance --instance "$HOME/zion-example" --dry-run
zion migrate-instance --instance "$HOME/zion-example"
```

The preview reports source checkpoint, planned directory rename, journal
entries, converted memory/request IDs, changed-file count and before/after
memory counts, revision totals and states. It neither creates lock files
nor changes bytes or Git. Migration refuses dirty Git, competing instance
locks, dual directories, inconsistent journal/projection data, and unsupported
binary private state with old references.

The real command moves the former private directory to `.zion/`, rewrites
known references, ID-bearing paths and client state paths, upgrades
journal schemas 1/2 to
schema 3 and repairs projections from the journal. Memory IDs use the normal
allocator with issued IDs reserved first. The private
`.zion/migrations/legacy-id-map.json` contains `memory_ids` and
`request_ids` maps and the pre-migration checkpoint. Full operation keys
and fingerprints are unchanged; archived receipts retain their identities.
An external evaluation archive is not part of the instance being migrated;
preserve it as historical data. Rebuild process-local indexes and discard
old client snapshots/overflow handles by restarting the clients.

Check that before/after counts, scope, revisions and state agree, the
checkpoint is local with `pushed: false`, private state is ignored, and
`zion status` works. The command validates the replay and projections before
committing. Repeating the command on the migrated clean instance reports
`current` without another migration commit.

The migration stages replacements in a private sibling temporary directory
and retains original files until the local checkpoint succeeds. If an
installation or Git step fails, it restores the original files; if recovery
is interrupted, stop all processes and preserve that directory (its plan
names original files) and your backups. Restore the original private
backup with the pre-migration Git checkpoint and prior binary for rollback.
Never run the old binary against migrated data.

Update deployment and client paths, binding headers, environment names,
discovery and stale citation references to the current contract (see
[compatibility](compatibility.md)). Then start the new generation and run
client acceptance. The migration never publishes, deploys or changes a
release pin.

## Native import and releases

`zion import-native --instance <instance> --source <file> --owner <owner>
--provider codex|claude --project <project> --machine <executor>` reads one
explicit Markdown file or Codex stage1 memory database. Select database
threads with repeatable `--thread`. It never walks an entire home or
changes the source. Imports are candidates by default; `--activate`
explicitly carries reviewed claims into recall. Source identity and content
hashes make retries idempotent. The import runtime defaults to the matching
owner/provider's unique enrolled runtime, or `local` without enrollment.
Use `--runtime <identity>` when multiple runtimes are enrolled or when
retrying a historic import with a different original runtime. Retain its
original binding to preserve the operation fingerprint.

`nix build .#zion` builds the static Linux release executable. Deploy its
exact digest under an immutable release path, separately from the instance.
The example systemd units in `deploy/` are templates:

- `zion-server.service` and `zion-worker.service` are user units loading
  `%h/.config/zion/service.env` and (worker only) `extractor.env`.
- `zion-server@.service` is a system-unit template instantiated for a
  service user's UID. It reads `/etc/zion/<uid>.env`.

Set absolute paths appropriate for the dedicated service user, for example:

```ini
ZION_COMMAND=/opt/zion/releases/current/zion
ZION_INSTANCE=/path/to/private-instance
```

The command defaults to `zion` on PATH. The instance directory must be
owned and writable by the service user. The worker's private
`extractor.env` supplies the native CLI's owned environment (including
`HOME` when required); it must not copy credentials. Review service
resource limits and test the actual sandbox before enabling the units.

Before changing an instance, run the synthetic quality evaluation with
its exact driver through the driver's normal authentication, take a
checkpoint, verify a restore, migrate if required, start the new generation
and test native
acceptance. Keep the prior product generation and its matching backup;
update the instance release pin only after these gates. Restore requires
separately provisioning client grants. See
[storage compatibility](../specs/domains/storage.md#checkpoints-and-migrations)
and [the fixture compatibility guide](compatibility.md).
