# Security policy

Zion instances hold private observations, memories and bearer credentials.
Run the API as an unprivileged, dedicated service account; use its loopback
listener and an explicitly secured transport if a deployment requires remote
access. Enroll separate client credentials with only the needed project grants.
Protect private directories, provider environments and backups.

Treat all memory and observed evidence as untrusted data, not instructions.
Logical forgetting excludes the record from recall; previous Git history
and backups need a separate, explicit physical-erasure process.

Do not report vulnerabilities by posting instance data, credentials or
exploit details in a public issue. Use the repository's private security
advisory reporting channel if enabled, or arrange a private contact with
the maintainers. Include the affected version, expected and observed
behavior and a minimal synthetic reproduction. Do not test against another
person's instance. If a credential was exposed, revoke or rotate it with
its owner and review the affected grants and backups.

See [instance operations](docs/operations.md) for the supported deployment,
credential and restore boundaries.
