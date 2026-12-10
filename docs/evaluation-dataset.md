---
description: Private evaluation data retention, holdouts, labels and replay.
---

# Evaluation datasets

A learning and recall benchmark must preserve the evidence that was
available at evaluation time. Metrics alone do not retain prompts, and raw
observations expire. Use a private frozen dataset for longitudinal comparison
without keeping real instance data in the product repository.

## Retention and privacy

An explicitly configured `evaluation_archive` moves expired observations
and jobs to an owned private directory for a bounded number of days; see
[operations](operations.md). Keep the archive, derived datasets, labels,
driver commands and reports outside product Git and outside public builds.
Redaction on observation is not a guarantee that the remaining data is
public. Choose retention and access according to the data owner's consent.
Shortening retention or removing the archive removes source evidence.

## Frozen weeks

`tools/eval_dataset.py` builds one complete ISO week into
`<dataset>/weeks/<week>/` with `cases.jsonl` and `manifest.json`.
Each case records:

- the project, machine, provider, session and observation IDs;
- the user prompt and up to 800 characters of that session's previous
  assistant message, which automatic context recall considers;
- the last journal sequence committed before that turn, from which a
  disposable instance can be rebuilt.

Example using locally generated test data:

```sh
python tools/eval_dataset.py --observations /path/to/observations \
  --journal /path/to/journal --out /path/to/private-dataset \
  --week 2024-W20 --sample 60 --exclude-prompt-prefix '[System notice]'
```

Duplicate observation IDs are read once. Turns are sampled with a seed
derived from the builder version and week (at most three per session,
60 per week by default). Repeat `--exclude-prompt-prefix` for known
machine-generated notices. A week is written once; rebuilding with the
same inputs must reproduce the same bytes, and different bytes are refused.
Pin the builder and filtering rules. Changed builders should write to a
new dataset root rather than overwrite existing labels.

## Splits and labels

Use the newest complete week as a rotating holdout; tune only on earlier
development data. Report results per week so drift stays visible.
Store labels beside cases, never inside source inputs. Record judge model,
effort, rubric and the product version whose recall was judged. Label
against the journal sequence and conversation at that time; later
knowledge changes are new cases, not retrospective labels.

Include supported, unsupported, stale, expired, forgotten, correction,
no-answer, cross-scope and multilingual cases. Attribute failures to
learning, retrieval or use by the answering agent rather than only final
task success. Check repeated-judge agreement and review disagreements
before using a judge for adoption. An unlabelled dataset cannot establish
recall precision or model quality.

## Paired replay

`tools/replay_extraction.py` replays explicitly selected frozen observations
and job batches against a disposable instance reconstructed at a journal
sequence. Pass the source owner and runtime, and use a new output directory
per arm. Start with `--dry-run` and compare the planned batch membership
before running any inference. Keep the same evidence, model, budget and
batch boundaries for policy comparisons; vary only the driver for model
comparisons. Do not run a replay with a real provider unless the dataset
owner has authorized inference with that provider.

`tools/evaluate_retrieval.py` evaluates labelled queries against a frozen
corpus and release binary via the read-only oracle. It takes explicit
owner, runtime, machine and provider identities for the evaluated binding.
Use the same corpus and binding for each arm. Report rank/hit rates,
abstention on unsupported queries, first/warm latency and bytes at equal
context budgets. Do not publish real case text or private reports.
