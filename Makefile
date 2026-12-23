.PHONY: verify fmt-check lint test contracts no-deps bindings

verify: fmt-check lint test contracts no-deps bindings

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

# The wrappers, against the binary built from this tree.
bindings:
	cmp LICENSE bindings/python/LICENSE
	cmp LICENSE bindings/js/LICENSE
	cargo build --locked --offline -p chaperone-cli
	CHAPERONE_BIN="$(CURDIR)/target/debug/chaperone" PYTHONPATH=bindings/python python3 -B -m unittest discover -s bindings/python/tests
	CHAPERONE_BIN="$(CURDIR)/target/debug/chaperone" node --test bindings/js/test/index.test.js
