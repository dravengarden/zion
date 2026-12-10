# Storage compatibility bridge

Matrix 0.2.3 (the historical predecessor to Zion) retains the 0.2.2 API,
runtime and retrieval policy and reads both storage schemas 1 and 2. It is the
rollback floor for the CodeAct schema-2 migration.
It can restore atomic batch journal entries, preserve their operation receipts,
continue legacy single-record writes, and repair projections before Git
checkpoints. It does not execute TS/JS or append new batch operations.

For a historical upgrade from schema 1, verify a schema-2-compatible
reader before enabling new writes. Keep a compatible pinned artifact for
rollback. Once a batch is committed, do not use a schema-1-only reader
or lower the manifest's schema. The current Rust implementation reads both
schemas; the historical bridge release is not bundled with it.

The migration must stop Zion's server and worker, checkpoint all committed
data, verify a restore with this reader, and atomically update the schema with
an expected journal sequence. Instance data, private configuration and product
release pins have independent lifecycles.
