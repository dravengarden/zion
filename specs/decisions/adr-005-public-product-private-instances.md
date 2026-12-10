# ADR-005: Public product and private instances

Status: accepted.

## Context

The memory service is a reusable product. Instance configuration,
credentials, evidence, memories and evaluations are owned by the people
and contexts that supply them, not by the public product repository.
Redacted operational evidence is not automatically safe for publication.

## Decision

Keep code, contracts, tooling, generic templates and wholly synthetic
fixtures in the public product tree. Keep each instance's configuration,
durable data and product release pin in a separate private directory and
repository. The native provider account and credentials remain with
their owner. Private observations, pending jobs, grants, metrics and
evaluation reports are not product data.

The public-hygiene gate scans candidate product files, paths, symlinks
and the fixture archive. This includes the Living Specs and decisions.
Public dependency pins and synthetic digest fixtures have narrow,
reviewed allowances; they do not exempt other private content.

## Consequences

- Product changes do not deploy or alter instance release pins.
- Checkpoints contain only declared private instance data paths;
  restore provisions credentials separately.
- Deterministic mechanism tests use disposable synthetic instances.
  Real-model quality evidence and private evaluations require separate
  authorization and remain outside public Git.
- Document general behavior and reproducible evaluation methods, never
  actual deployment identities, private transcripts or evaluation receipts.

See the [architecture overview](../architecture/overview.md),
[evaluation datasets](../../docs/evaluation-dataset.md),
[contributing guidance](../../CONTRIBUTING.md) and
[Rust public-hygiene gate](../../crates/zion/tests/public_hygiene.rs).
