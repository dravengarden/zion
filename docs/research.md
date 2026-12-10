---
description: Research evidence, native contract observations and evaluation rationale.
---

# Research decisions

External results are hypotheses, not Zion measurements.
Model, split, evidence access, context budget, latency, and judge differences
make vendor leaderboard scores incomparable without a shared protocol.
Canonical requirements are in [learning](../specs/domains/learning.md) and
[retrieval](../specs/domains/retrieval.md);
[ADR-006](../specs/decisions/adr-006-separate-recall-from-inference.md) records
the architectural decision. This page retains research rationale and limits.

## Native contracts

[Codex memories](https://learn.chatgpt.com/docs/customization/memories) separate
background generation/consolidation and use, with local generated state.
[Hooks](https://learn.chatgpt.com/docs/hooks) provide lifecycle context but warn
that transcript formats are unstable and non-managed hooks require trust.
[Claude memory](https://code.claude.com/docs/en/memory) supports disabling
auto-memory and configuring its directory; [hooks](https://code.claude.com/docs/en/hooks)
provide start/resume/compact and prompt events. Neither documented configuration
declares a drop-in external memory backend. Exact adapters need pinned fixtures.

## Decisions from research and practice

| Source | Applicable finding | Decision and limitation |
| --- | --- | --- |
| [ACE](https://arxiv.org/html/2510.04618v1) | Whole-context rewrites can erase detail. | Incremental revisions; reflector quality limits learning and reported domain gains do not establish deployment performance. |
| [LongMemEval-V2](https://arxiv.org/html/2605.12493v1) | Tests changing state, workflows, gotchas, and false premises; agent retrieval adds latency. | Test these on coding tasks; reserve expensive investigation for explicit recall. Its web-agent domain differs from coding-agent memory. |
| [EvalMem](https://arxiv.org/html/2609.22231v1) | Separates failure to store, retrieve, or use evidence; dynamic tests expose stale state. | Observe each stage. LLM-judge attribution and its cost stay out of foreground execution. |
| [Filesystem-Based Memory](https://arxiv.org/html/2607.26637v1) | Studies organization/search/evolution around files. | Test growth, conflicts, repeated updates, and source loss; files alone do not guarantee quality. |
| [Letta context repositories](https://www.letta.com/blog/context-repositories/) | Files, progressive disclosure, and Git support persistent context. | Separate product/instance and checkpoint data. Git merges do not resolve semantic conflicts automatically. |
| [Letta production evaluation](https://www.letta.com/blog/evaluating-memory-in-production-agents/) | Separates memory use, generation, and hygiene. | Score learning and repair separately; its private partly synthetic benchmark is not independent Zion evidence. |
| [Anthropic context engineering](https://www.anthropic.com/engineering/effective-context-engineering-for-ai-agents) | Bounded context, persistent notes, and just-in-time retrieval. | Small initial context plus explicit reads; measure all tokens including background learning. |

Defer always-on reflection swarms, full knowledge graphs, vector-only search,
per-prompt model reranking, and autonomous requirement rewriting until controlled
evaluation shows benefits. Keep strategies replaceable without changing durable
memory semantics. Supplement instance-specific tests with reproducible public benchmarks;
do not tune on holdout labels or claim unmatched leaderboard improvements.

## Evaluation-driven decisions

The baseline is scoped lexical retrieval with exact identifier and title/topic
signals, Unicode tokenization, bounded output and explicit citations.
Terse follow-up prompts can be ambiguous; including the same session's
previous assistant tail improves the available query evidence without
another inference call. Cross-session context does not participate.
Do not adopt fixed score thresholds, confidence gates, embeddings or graph
expansion on the strength of a single prompt sample. Require independently
labelled positives and negatives, including stale facts, no-answer queries
and exact code identifiers, under equal byte budgets.

Learning quality depends on the evidence contract and the extractor.
Require exact or explicitly normalized source spans; preserve verified
siblings when some entries are refused. Compare drivers on the same frozen
observations, journal sequence and batch boundaries. Distinguish model
quality from queue behavior, input formatting, retry policy and
authentication failures. Count both foreground and background cost; select
a model only after a paired quality and cost evaluation. No particular
model or account tier is required by the product.

Consolidation is not summarization at any cost. Loss of source citations,
scope, revisions, critical code identifiers or conditions is a quality
failure. The implementation's automatic grouping excludes candidates and
its quantitative loss guards approximate preservation; they cannot prove
that a particular critical detail survives. A retry can receive the
declined identifiers, but repeated refusal should preserve the original
records. Condensation aims to preserve current knowledge and its citations
while removing progress-log drift.

See [performance](performance.md) and [evaluation datasets](evaluation-dataset.md)
for reproducible comparisons and private holdout data.
