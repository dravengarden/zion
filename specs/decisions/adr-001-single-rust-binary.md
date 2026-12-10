# ADR-001: Replace the Python service with a single Rust binary

Status: accepted.

## Context

The original service was implemented in Python. The memory service needs a
small, independently installable release with predictable resource use,
without requiring an agent's interpreter, environment or control plane.
Persistence and client compatibility have independent lifecycles.

## Decision

The product is the Rust crate and the `zion` executable, with a static
Linux release package from the pinned Nix toolchain. The Python service
was retired in 0.4.0. Development, evaluation and verification now use
Rust as well; `zion-tools` is a separate workspace maintenance executable.
Git checkpointing
and an explicitly configured extractor still use their external executables.

Preserve canonical digests and durable memory. As amended by
[ADR-007](adr-007-no-backward-compatibility.md), evolve the wire and storage
contract through an explicit instance migration, not runtime aliases.
Record a frozen synthetic Rust reference for deterministic replay.

## Consequences

- The service, CLI, stdio relay and worker share one Rust product release.
- The product gate replays a frozen current-Rust transcript in a disposable
  instance. Changes need explicit, reviewed synthetic fixture regeneration.
  Historical reference execution is no longer part of product verification.
- Keep storage, API, retrieval and extractor versions independent;
  product updates do not implicitly advance private instance pins.

See the [compatibility guide](../../docs/compatibility.md),
[package](../../flake.nix) and [black-box replay](../../crates/zion/tests/blackbox.rs).
