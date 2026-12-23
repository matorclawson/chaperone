.PHONY: verify fmt-check lint test contracts no-deps

verify: fmt-check lint test contracts no-deps

fmt-check:
	cargo fmt --all --check

lint:
	cargo clippy --workspace --all-targets --locked --offline -- -D warnings

test:
	cargo test --workspace --locked --offline

contracts:
	cd contracts/zeocore-v1 && if command -v shasum >/dev/null; then shasum -a 256 -c SHA256SUMS; else sha256sum -c SHA256SUMS; fi
	python3 -I contracts/chaperone-v1/verify_fixture.py
	python3 -I contracts/chaperone-v2/verify_fixtures.py
	python3 -I contracts/verify_vectors.py

# The only packages in the lockfile are the three workspace crates.
no-deps:
	test "$$(grep -c '^name = ' Cargo.lock)" -eq 3
