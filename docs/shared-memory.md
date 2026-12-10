---
description: Navigation to Zion's architecture and domain contracts.
---

# Shared memory architecture

The canonical architecture and requirements now live in
[Living Specs](../specs/README.md). This page preserves the legacy navigation.

## Product and instance

[Architecture overview](../specs/architecture/overview.md) and
[architectural decisions](../specs/README.md#specsdecisions).

## Scope and authority

[Client grants and memory scope](../specs/domains/access.md).

## Durable data

[Durable storage and recovery](../specs/domains/storage.md) and
[agent-facing identifiers](../specs/domains/identifiers.md).

## Complete memory lifecycle

[Observation, evidence and incremental learning](../specs/domains/learning.md).

## Retrieval and availability

[Scoped retrieval and automatic context](../specs/domains/retrieval.md).

## Git and recovery

[Storage requirements](../specs/domains/storage.md#checkpoints-and-migrations)
and the [checkpoint and restore runbook](operations.md#checkpoint-and-restore).

## Integration and cutover

[HTTP and client transport](../specs/domains/http-api.md),
[direct MCP](../specs/domains/mcp-surface.md) and
[native rollout requirements](../specs/architecture/overview.md#integration-and-acceptance).

## Acceptance and evolution

[Integration and acceptance](../specs/architecture/overview.md#integration-and-acceptance),
[performance](performance.md) and [research evidence](research.md).
