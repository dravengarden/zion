---
description: Reproducible mechanism measurements and paired quality evaluation methods.
---

# Performance and evaluation

Compare complete, equal-result workloads rather than isolated engine speed.
Separate foreground recall, background learning, consolidation, persistence
and checkpoint activity. Measure resident memory, first-use and warm latency,
queue lag, throughput, request/response bytes, refused operations and total
tokens/cost. A bytes-only measurement is not a model or billing measurement.

## Reproducible mechanism checks

The product gate is model-independent:

```sh
nix develop -c just verify
nix develop -c cargo build --locked
```

The synthetic black-box fixture, extraction/forgetting tests and scope
checks protect correctness before comparing speed. The Rust port can also
compare its pure functions with an independently supplied historical Python
reference via `tools/differential.py`; it reads an explicitly selected
instance and never writes it. A public comparison should use a wholly
synthetic instance.

For MCP transport/catalog and retrieval measurements:

```sh
nix develop -c cargo build --locked
nix develop -c target/debug/zion surface
nix develop -c python tools/benchmark_retrieval.py \
  --zion target/debug/zion --output /tmp/zion-benchmark.json
```

The benchmark initializes a disposable 128-note synthetic corpus and
requires identical selected IDs and body excerpts across its 21 measured
iterations. It reports first-task and warm timings, all request and response
JSON bytes and tool round trips. Include text/structured response duplication
in byte counts. No model or tokenizer participates.

Keep toolchain and dependency pins, input shape, policy version, hardware
class, warmup, concurrency and budget equal when comparing releases.
Measure cache construction and restarts separately. Repeat runs rather
than promoting a change from one sample. Observe both resident and peak
memory; allocator retention and repeated JSON copies can make idle memory
misleading. Prefer immutable shared record snapshots over copies while
preserving scope and writer-lock boundaries.

## Private operational feedback

The instance's private `metrics/YYYY-MM-DD.jsonl` files record bounded
operation outcomes and elapsed times, hit counts, input/output and context
bytes, queue age, mutation results, extraction rejections and native token
usage if supplied by its driver. Recording failures must not affect durable
memory success. MCP telemetry uses closed-vocabulary labels and timing;
it does not store tool arguments, raw query/content, resource URIs,
bearer credentials or trace carrier contents.

Lock-wait, refresh and search timing breakdowns distinguish contention
from ranking costs. Capacity refusal reasons identify the applicable byte,
page or count bound. Use synthetic project names ending in `-acceptance`
(or exactly `acceptance`) to classify acceptance traffic separately from
normal use; operator calls remain their own cohort. These labels affect
reports only, never access or retrieval. The worker periodically writes
private report snapshots. Retain only the required private feedback history.

## Quality comparisons

Use `tools/evaluate.py --driver <private-argv.json> --report <new-report.json>`
for the synthetic cross-provider learning, isolation, correction,
forgetting, restart and multilingual quality checks. An extractor driver
must be intentionally configured. The deterministic product gate never
invokes a real model; native quality and actual agent acceptance remain
separate checks.

For a paired evaluation, freeze the journal and observations, use a
separate instance per arm, and vary one factor (model, input rendering,
batching or ranking). Use comparable answering models, evidence access and
context budgets. Measure evidence acceptance and correct/stale/unsupported
recall along with token cost and latency. A faster but lossy merge or
unverified memory is not an improvement.

See [evaluation datasets](evaluation-dataset.md) for retention, holdouts
and replay. Keep all private reports and experimental receipts outside the
product repository; only reproducible synthetic tools and methods belong here.
