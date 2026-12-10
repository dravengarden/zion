# Architecture overview

Zion provides shared, long-term memory for coding agents. The `zion` Rust
binary contains the HTTP service, MCP stdio relay, instance-management CLI
and optional background worker. It can be used directly or through an
optional agent-control integration. The release package on Linux is a
static executable; Python is used by development and evaluation tools.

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

### req-2q5g8w: One private state and writer-lock domain

Each instance must have one private state directory and writer-lock domain.
New instances use `.zion/`; existing `.matrix/` instances remain valid.
An instance with both directories must be refused. An opened store must
not silently switch private directories.

- Verified-by: `test:crates/zion/src/service.rs::store_refuses_dual_private_directories_without_switching_locks`

### req-j4y8tx: Public product, private instances

The product tree must remain public and independent of instance data,
credentials, raw observations, evaluation receipts and deployment identity.
Each private instance owns its configuration, data and release pin.
Public fixtures must be synthetic. The product verification gate must
check tracked and new nonignored files, including specifications, for
private content and instance-state paths.

- Verified-by: `test:tools/test_public_hygiene.py::HygieneTest::test_binary_private_paths_and_symlinks_fail_closed`
- Verified-by: `test:tools/test_public_hygiene.py::HygieneTest::test_specs_are_scanned_as_tracked_and_untracked_files`
- Verified-by: `check:verify`

## Domain orientation

The domains evolve independently: protocol surface, identifiers, storage,
access, learning and retrieval. During migration, their existing contracts
remain available through the [documentation index](../../docs/INDEX.md).
See [shared memory architecture](../../docs/shared-memory.md) for the
full lifecycle and [operations](../../docs/operations.md) for instance
management.
