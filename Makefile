.PHONY: social verify fmt-check lint test contracts revolut-importer no-deps bindings bindings-elsewhere

verify: fmt-check lint test contracts revolut-importer social no-deps bindings bindings-elsewhere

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
	python3 -IB contracts/verify_vectors.py

revolut-importer:
	python3 -B -m unittest discover -s packs/chaperone-pack-revolut

social:
	python3 -B -m unittest discover -s packs/chaperone-pack-social

# The only packages in the lockfile are the three workspace crates.
no-deps:
	test "$$(grep -c '^name = ' Cargo.lock)" -eq 3

# The wrappers, against the binary this cargo invocation reports it built,
# wherever the target directory is.
bindings:
	cmp LICENSE bindings/python/LICENSE
	cmp LICENSE bindings/js/LICENSE
	cmp LICENSE cards/LICENSE
	node --test cards/test/index.test.js
	bin="$$(cargo build --locked --offline -p chaperone-cli --message-format=json-render-diagnostics | python3 -I -c 'import json, sys; print(next((m["executable"] for m in map(json.loads, sys.stdin) if m.get("executable")), ""))')" \
	&& test -x "$$bin" \
	&& CHAPERONE_BIN="$$bin" PYTHONPATH=bindings/python python3 -B -m unittest discover -s bindings/python/tests \
	&& CHAPERONE_BIN="$$bin" python3 -B -m unittest discover -s packs/chaperone-pack-social \
	&& CHAPERONE_BIN="$$bin" node --test bindings/js/test/index.test.js \
	&& CHAPERONE_BIN="$$bin" python3 -B -m unittest discover -s packs/chaperone-sink-dostoevsky \
	&& CHAPERONE_BIN="$$bin" python3 -B -m unittest discover -s packs/chaperone-pack-studio-media

# The same again with the target directory somewhere else.
bindings-elsewhere:
	CARGO_TARGET_DIR="$(CURDIR)/target/elsewhere" $(MAKE) bindings
