# Every gate a change must pass before it is done.
check: fmt-check typos lint deny shear test

fmt:
    cargo fmt

fmt-check:
    cargo fmt --check

# Spelling in code, comments and documents (typos-cli; words allowed in typos.toml).
typos:
    typos

lint:
    CARGO_BUILD_WARNINGS=deny cargo clippy --all-targets --locked

deny:
    cargo deny --locked check

shear:
    cargo shear

# Optimized: the reader works through real bundles.
test:
    cargo nextest run --config-file nextest.toml --release --locked

# Writes what is read now into tests/fixtures/cases.jsonl. Read the difference.
bless:
    JSGLEAN_BLESS=1 cargo test --release --locked --test conformance

# Cut a release (maintainers): asks for the version, and before pushing.
release:
    scripts/release.sh
