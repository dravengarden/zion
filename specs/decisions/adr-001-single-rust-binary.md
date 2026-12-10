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
was retired in 0.4.0. Python remains useful for development, differential
checks and evaluations; it is not a service runtime. Git checkpointing
and an explicitly configured extractor still use their external executables.

Preserve the existing durable formats, canonical digests and non-execution
API unless an intentional compatibility change is recorded and tested.
Use the synthetic frozen reference from Python 0.3.16 as independent
evidence, not as another implementation shipped with the product.

## Consequences

- The service, CLI, stdio relay and worker share one Rust product release.
- The product gate replays the reference in a disposable instance,
  with explicit wire replacements and named intentional differences.
  Do not regenerate expectations from the implementation under test.
- Historical reference execution is optional and needs a separately
  supplied artifact. Fixture recording must use synthetic, sanitized data.
- Keep storage, API, retrieval and extractor versions independent;
  product updates do not implicitly advance private instance pins.

See the [compatibility guide](../../docs/compatibility.md),
[package](../../flake.nix) and [black-box harness](../../tools/blackbox.py).
