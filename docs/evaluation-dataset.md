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

Build the Rust workspace through the pinned shell:

```sh
nix develop -c cargo build --workspace --locked
```

The separate operator binary is `target/debug/zion-tools`. Select an
explicit release with `--zion` for comparisons; otherwise it uses the
sibling `zion` binary. It accepts current-format frozen data, not a live
migration or historical runtime alias.

## Frozen weeks

`zion-tools dataset` builds one complete ISO week into
`<dataset>/weeks/<week>/` with `cases.jsonl` and `manifest.json`.
Each case records:

- the project, machine, provider, session and observation IDs;
- the user prompt and up to 800 characters of the same resolved binding's
  previous assistant message, which automatic context recall considers;
- the last journal sequence committed before that turn, from which a
  disposable instance can be rebuilt.

Example using synthetic input:

```sh
nix develop -c target/debug/zion-tools dataset \
  --observations /path/to/observations --journal /path/to/journal \
  --out /path/to/private-dataset --week 2024-W20 --sample 60 \
  --exclude-prompt-prefix '[System notice]'
```

Duplicate observations must agree. Builder `eval-dataset-v3` samples by
deterministic SHA-256 ordering of builder, week and case identity, at most
three per resolved binding and 60 per week by default. Repeat
`--exclude-prompt-prefix` to omit known machine-generated notices. A week
is written once; repeating with identical inputs verifies both manifest
and case bytes. Use a new dataset root for older builder output or changed
filtering rules rather than overwrite labels.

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

## Paired extraction replay

```sh
nix develop -c target/debug/zion-tools replay-extraction \
  --zion target/debug/zion --instance-json /path/to/frozen/instance.json \
  --journal /path/to/frozen/journal --observations /path/to/observations \
  --jobs /path/to/jobs --from 2024-05-01T06:00:00Z \
  --to 2024-05-01T09:00:00Z --owner alice --runtime local \
  --out /path/to/new-private-arm --dry-run
```

Start with `--dry-run` and compare counts and the selected batch window.
The tool reconstructs a disposable instance at the journal prefix before
the window and replays archived lead/member batches through the actual
worker, preserving original observation clocks and identities. It skips
incomplete batches and refuses inconsistent bindings. Explicitly select
one project with `--project` or limit groups with `--limit`. Repeat
`--observations` and `--jobs` to combine retained and archived files.

By default replace only the source manifest's `infer-codex` executable with
the selected release; retain its configured model and owned environment.
Alternatively supply `--driver <private-argv.json>` or both
`--executable <native-cli>` and `--model <model>` for model comparisons.
Do not embed credentials in driver argv. Dry-run neither writes nor invokes
inference. Without the flag, use a fresh output directory per arm; the
summary contains the driver digest, group results and before/after state,
and the disposable instance copy excludes access grants and credentials.
A replay is not a time-traveling runtime: expiry and current policy still
apply. Keep the same evidence, model, budget and batch boundaries for
comparisons. Only invoke real inference when the dataset owner has
authorized that provider.

## Frozen retrieval probe

```sh
nix develop -c target/debug/zion-tools evaluate-retrieval \
  --zion target/debug/zion --corpus /path/to/private-corpus.json \
  --owner alice --runtime local --machine host-a --provider codex \
  --output /path/to/new-private-report.json
```

The corpus object contains a `records` map keyed by current typed memory
ID, journal `sequence`, and `queries` array. Each query has `project`,
`query`, `category` and a `gold` array of relevant IDs (empty denotes
no-answer). The selected release's read-only JSON-lines oracle returns
ranked hits and warm timings. Use identical corpus, bindings and budgets
for each arm. Compare hit rates, no-answer abstention and costs; the probe
does not run a model or establish independent labels. Keep the private
report outside product Git.

See [the evaluation contract](../specs/domains/evaluation.md) for the
tool invariants.
