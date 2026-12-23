MUSL := x86_64-unknown-linux-musl
UI_DIST := $(CURDIR)/crates/tonearm-ui/dist

.PHONY: help ui build musl test lint fmt deny licenses budgets release-dry-run checks clean

help:
	@printf '  %-16s %s\n' \
	  help "List available targets" \
	  ui "Build the interface with trunk into crates/tonearm-ui/dist" \
	  build "Build the release server (embeds the interface)" \
	  musl "Build the static musl release binary" \
	  test "Run the tests of the server and the shared types" \
	  lint "rustfmt, clippy (server and wasm interface), shellcheck" \
	  fmt "Format Rust sources" \
	  deny "Licences, advisories, bans and sources (cargo-deny)" \
	  licenses "Rewrite THIRD-PARTY-LICENSES.txt (after changing dependencies)" \
	  checks "Version and private-address checks, and the tests of the scripts" \
	  budgets "Performance budgets against the musl binary (Playwright, needs e2e/)" \
	  release-dry-run "Package, sign with an ephemeral key, verify, tamper-test (needs minisign)" \
	  clean "Remove build artifacts"

ui:
	cd crates/tonearm-ui && trunk build --release

build: ui
	TONEARM_UI_DIST=$(UI_DIST) cargo build --release --locked -p tonearm

musl: ui
	TONEARM_UI_DIST=$(UI_DIST) cargo build --release --locked --target $(MUSL) -p tonearm

test: ui
	TONEARM_UI_DIST=$(UI_DIST) cargo test --locked

lint: ui
	cargo fmt --all -- --check
	TONEARM_UI_DIST=$(UI_DIST) cargo clippy --locked -p tonearm -p tonearm-proto --all-targets -- -D warnings
	cargo clippy --locked -p tonearm-ui --all-targets --target wasm32-unknown-unknown -- -D warnings
	shellcheck -x $$(git ls-files '*.sh')

fmt:
	cargo fmt --all

deny:
	cargo deny --locked check
	scripts/third-party-licenses.py --check

licenses:
	scripts/third-party-licenses.py

checks:
	scripts/check-version.sh
	for t in scripts/test-*.sh; do "$$t" || exit 1; done
	scripts/check-private-ips.sh
	scripts/check-no-comments.sh

budgets: musl
	npm --prefix e2e ci --ignore-scripts
	npx --prefix e2e playwright install chromium
	cargo build --release --locked --target $(MUSL) -p tonearm --features fake-mpd --example fake_mpd
	TONEARM_BIN=$(CURDIR)/target/$(MUSL)/release/tonearm TONEARM_FAKE_MPD=$(CURDIR)/target/$(MUSL)/release/examples/fake_mpd npm --prefix e2e run budgets

release-dry-run: musl
	scripts/release-dry-run.sh target/$(MUSL)/release/tonearm target/release-dry-run

clean:
	cargo clean
	rm -rf crates/tonearm-ui/dist e2e/node_modules e2e/test-results e2e/playwright-report
