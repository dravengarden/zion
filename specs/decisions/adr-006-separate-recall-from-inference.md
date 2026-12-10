# ADR-006: Separate deterministic recall from asynchronous inference

Status: accepted.

## Context

Shared memory must serve the native agent's foreground context budget
while learning across turns and providers. Whole-store rewrites can drop
specific facts; expensive model-based retrieval adds latency and cost
even on prompts that need no memory. A retrieval strategy, extractor
or benchmark result is not durable evidence of the correctness of a
stored claim.

## Decision

Keep ordinary recall scoped, deterministic and lexical, with compact
initial context and bounded explicit reads for details. Learn incremental,
evidence-backed deltas asynchronously through a replaceable configured
driver. Consolidate and condense only through separately validated
maintenance operations; no inference output bypasses the writer.

Do not require a specific inference vendor, model or account tier.
Defer always-on reflection swarms, vector-only search, graph traversal,
per-prompt model reranking and autonomous requirement rewriting unless
controlled evaluation demonstrates a benefit without weakening the
evidence, storage or authority contracts. Project requirements belong
in versioned guidance, not autonomous memory edits.

## Consequences

- Recall remains usable without an extractor and has no dependency on
  its latency or account availability.
- Preserve explicit citations, revisions, language, code identifiers and
  conditions; loss guards help but do not replace semantic evaluation.
- Evolve retrieval, extraction and storage versions separately.
- Compare changed policies with a frozen baseline, matched inputs,
  answering model, budget and holdout labels withheld from learning.
  Measure foreground and background cost, failure attribution and
  native behavior; mechanism tests alone do not establish quality.

See [learning](../domains/learning.md), [retrieval](../domains/retrieval.md),
[research evidence](../../docs/research.md) and
[performance evaluation](../../docs/performance.md).
