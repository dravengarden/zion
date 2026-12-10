set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

verify:
    just public-hygiene
    vasco spec check
    vasco check --only=index
    ruff format --check tools experiments
    ruff check tools experiments
    shopt -s globstar; rumdl check AGENTS.md README.md CONTRIBUTING.md SECURITY.md docs/*.md specs/**/*.md
    test "$(readlink CLAUDE.md)" = AGENTS.md
    cargo fmt --check
    cargo clippy --locked --all-targets -- -D warnings
    cargo test --locked
    cargo build --locked
    just consolidation-retry
    just extractor-unavailable
    just condense-check
    just recall-context
    just read-validity
    just eval-archive

public-hygiene:
    python tools/check_public_hygiene.py
    python -m unittest discover -s tools -p 'test_public_hygiene.py'

# Deterministic current-binary replay, with an immutable synthetic golden.
blackbox:
    cargo test --locked --test blackbox -- --nocapture

consolidation-retry:
    python tools/consolidation_retry.py --zion "$(cargo metadata --format-version 1 --no-deps | python -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/zion"

extractor-unavailable:
    python tools/extractor_unavailable.py --zion "$(cargo metadata --format-version 1 --no-deps | python -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/zion"

condense-check:
    python tools/condense_check.py --zion "$(cargo metadata --format-version 1 --no-deps | python -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/zion"

recall-context:
    python tools/recall_context.py --zion "$(cargo metadata --format-version 1 --no-deps | python -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/zion"

read-validity:
    python tools/read_validity.py --zion "$(cargo metadata --format-version 1 --no-deps | python -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/zion"

eval-archive:
    python tools/eval_archive.py --zion "$(cargo metadata --format-version 1 --no-deps | python -c 'import json,sys; print(json.load(sys.stdin)["target_directory"])')/debug/zion"

fmt:
    ruff format tools experiments
    cargo fmt

build:
    nix build .#zion
