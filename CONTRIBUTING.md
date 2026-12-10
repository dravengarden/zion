# Contributing

Use an isolated checkout based on the latest default branch. The repository
uses a pinned Nix shell for the Rust product, operator tooling and tests.
The sole TypeScript source is Vasco's required static configuration DSL.

```sh
nix develop -c just fmt
nix develop -c just verify
nix build .#zion
```

Add tests for changed behavior, especially persisted formats, authorized
scope, idempotency and forgetting. The black-box gate checks the frozen
current wire and storage contract;
migration tests protect previous instance data. Document breaking changes.
Use disposable instances and wholly synthetic data. Never commit private
configuration, credentials, real observations, memories, host identifiers
or private evaluation receipts.

Put new durable requirements and designs in [Living Specs](specs/README.md),
with decisions under `specs/decisions/`. Keep operational guidance in
`docs/` and link each new docs page from [the index](docs/INDEX.md).
Explain why a change is needed, what was verified, any compatibility impact,
and which checks were not run.
See [security](SECURITY.md) for handling sensitive reports.

The public-hygiene gate in `just verify` checks source, paths, symlinks and
the contents of the synthetic fixture archive. Public dependency pins and
reviewed synthetic digest/ID fixtures have narrow explicit allowances.
When changing a pin or fixture, review the new bytes and update its
specific allowance in `fixtures/public-hygiene-allowlist.json`; never add a
general exception for private content. The Rust Unicode generator must
reproduce the pinned table bytes (`just unicode-check`).
