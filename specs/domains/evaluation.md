# Private evaluation and operator tooling

The operator tools are a separate Rust workspace binary. They never require
a live private instance for the deterministic product gate. Real-model
evaluation is explicitly invoked by its owner. See
[architecture](../architecture/overview.md), [performance](../../docs/performance.md)
and [evaluation datasets](../../docs/evaluation-dataset.md).

## Evaluation contracts

### req-e4v7k2: Explicit inputs and private outputs

Operate on synthetic instances or explicitly selected frozen source files
and a selected current Zion release. Do not read provider credentials,
discover provider homes, copy access grants or write source observations,
jobs or journal. Reports and derived data use new-only private outputs;
never overwrite labelled datasets or previous evaluation receipts. Report
what is and is not checked; synthetic successes are not native acceptance.

- Verified-by: `test:crates/zion-tools/tests/operators.rs::dataset_and_replay_keep_sources_private_and_frozen`

### req-b8q4n6: Equal-result mechanism benchmark

The retrieval benchmark seeds 128 synthetic records in a disposable
instance, computes equal-result references by scoped search, then restarts
the server. Execute 21 tasks, each three sequential MCP search/get pairs.
Require equality of selected IDs and body excerpts; report first and warm
p50/p95 times, JSON request/response bytes and tool call counts separately.
No model, token cost, WAN or concurrent performance claim.

- Verified-by: `test:crates/zion-tools/tests/operators.rs::benchmark_and_quality_use_disposable_current_binary`

### req-k3v9r5: Synthetic quality evaluation

An explicit extractor argv drives the release's normal worker in a new
instance. Check cross-provider and cross-machine learning, scope isolation,
no-answer recall, correction of an existing topic, forgetting, restart,
checkpoint and multilingual retrieval. Preserve refusal receipts, timings
and driver identity in a private report. Do not invoke a real model inside
the deterministic gate. The operator must separately evaluate actual native
answering behavior and matched baselines.

- Verified-by: `test:crates/zion-tools/tests/operators.rs::benchmark_and_quality_use_disposable_current_binary`

### req-w6p2m8: Immutable sampled weeks

Build a complete ISO week from deduplicated immutable observations and
journal timestamps. For each real user prompt, retain its binding, source
observation IDs, preceding same-binding assistant tail (at most 800
characters), and prior journal sequence. Exclude explicitly named prompt
prefixes. Select at most three turns per binding by versioned deterministic
digest order, then sort chronologically. Verify manifest and case bytes
before accepting a repeated build; refuse changed bytes for an existing
week. Use a new dataset root when changing the builder version.

- Verified-by: `test:crates/zion-tools/src/dataset.rs::iso_weeks_and_sampling_are_deterministic`
- Verified-by: `test:crates/zion-tools/src/dataset.rs::previous_assistant_never_crosses_resolved_binding`
- Verified-by: `test:crates/zion-tools/tests/operators.rs::dataset_and_replay_keep_sources_private_and_frozen`

### req-f2r8v6: Preserve frozen extraction batches

Select a time window, owner, runtime and optional project; reconstruct the
journal prefix before the window in a fresh instance. Plan using archived
lead jobs and exact member observations, including members outside the
window. Skip incomplete groups with counts, refuse inconsistent binding
or duplicate selected members. Dry-run writes nothing and runs no
inference. Execute through the current worker with explicit frozen
membership, preserving observation identity, clock and evidence. Keep
one private result directory per arm, excluding credentials; report
skipped/failed groups and stop after an unfinished batch.

- Verified-by: `test:crates/zion-tools/src/replay.rs::replay_preserves_exact_members_and_rejects_mixed_binding`
- Verified-by: `test:crates/zion-tools/tests/operators.rs::dataset_and_replay_keep_sources_private_and_frozen`

### req-t5n8k2: Frozen-corpus retrieval probe

Use the selected release's read-only oracle, current typed memory IDs,
explicit owner/runtime/machine/provider bindings and labelled queries.
Report corpus hash, journal sequence, policy, category hit rates,
no-answer abstention, per-case hashed ranks and warm timings. Private
reports are not production telemetry or proof of independently labelled
native task quality.

- Verified-by: `test:crates/zion-tools/tests/operators.rs::retrieval_probe_checks_hits_and_abstention`
