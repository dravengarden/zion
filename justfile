set shell := ["bash", "-euo", "pipefail", "-c"]

default:
    @just --list

verify:
    just public-hygiene
    vasco spec check
    vasco check --only=index
    shopt -s globstar; rumdl check AGENTS.md README.md CONTRIBUTING.md SECURITY.md docs/*.md specs/**/*.md
    test "$(readlink CLAUDE.md)" = AGENTS.md
    cargo fmt --check
    cargo clippy --workspace --locked --all-targets -- -D warnings
    cargo build --workspace --locked
    cargo test --workspace --locked
    just unicode-check

public-hygiene:
    cargo test --locked -p zion-memory --test public_hygiene -- --nocapture

# Inspect the exact bytes in a committed Git tree using current review rules.
hygiene-ref ref:
    ZION_HYGIENE_REF={{quote(ref)}} cargo test --locked -p zion-memory --test public_hygiene public_hygiene_gate -- --nocapture

blackbox:
    cargo test --locked -p zion-memory --test blackbox -- --nocapture

consolidation-retry:
    cargo test --locked -p zion-memory --test mechanisms consolidation_retry_preserves_identifiers_or_declines

extractor-unavailable:
    cargo test --locked -p zion-memory --test mechanisms extractor_unavailable_preserves_attempts_and_pauses_queue

condense-check:
    cargo test --locked -p zion-memory --test mechanisms condense_keeps_evidence_rejects_loss_and_is_dry_run_safe

recall-context:
    cargo test --locked -p zion-memory --test mechanisms recall_context_uses_only_same_session_assistant_tail

read-validity:
    cargo test --locked -p zion-memory --test mechanisms read_validity_matches_recall_after_expiry_and_forget

eval-archive:
    cargo test --locked -p zion-memory --test mechanisms eval_archive_moves_expired_observations_with_original_mtime

unicode-check:
    cargo run --locked -p zion-tools -- gen-unicode --check --output crates/zion/src/unicode_tables.rs

fmt:
    cargo fmt

build:
    nix build .#zion
