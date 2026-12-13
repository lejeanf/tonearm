# Local shortcuts for development. Rust lives in WSL on the maintainer's machine: run make
# there. CI runs the same commands (see .github/workflows/ci.yml).
MUSL := x86_64-unknown-linux-musl
UI_DIST := $(CURDIR)/crates/tonearm-ui/dist

.PHONY: help ui build musl test lint fmt deny licenses budgets release-dry-run checks clean

help: ## List available targets
	@grep -E '^[a-zA-Z_-]+:.*## ' $(MAKEFILE_LIST) | awk 'BEGIN {FS = ":.*## "} {printf "  %-16s %s\n", $$1, $$2}'

ui: ## Build the interface with trunk into crates/tonearm-ui/dist
	cd crates/tonearm-ui && trunk build --release

build: ui ## Build the release server (embeds the interface)
	TONEARM_UI_DIST=$(UI_DIST) cargo build --release --locked -p tonearm

musl: ui ## Build the static musl release binary
	TONEARM_UI_DIST=$(UI_DIST) cargo build --release --locked --target $(MUSL) -p tonearm

test: ui ## Run the tests of the server and the shared types
	TONEARM_UI_DIST=$(UI_DIST) cargo test --locked

lint: ui ## rustfmt, clippy (server and wasm interface), shellcheck
	cargo fmt --all -- --check
	TONEARM_UI_DIST=$(UI_DIST) cargo clippy --locked -p tonearm -p tonearm-proto --all-targets -- -D warnings
	cargo clippy --locked -p tonearm-ui --all-targets --target wasm32-unknown-unknown -- -D warnings
	shellcheck -x $$(git ls-files '*.sh' ':!:spikes/*')

fmt: ## Format Rust sources
	cargo fmt --all

deny: ## Licences, advisories, bans and sources (cargo-deny)
	cargo deny --locked check
	scripts/third-party-licenses.py --check

licenses: ## Rewrite THIRD-PARTY-LICENSES.txt (after changing dependencies)
	scripts/third-party-licenses.py

checks: ## Version and private-address checks, and the tests of the scripts
	scripts/check-version.sh
	scripts/test-semver.sh
	scripts/test-proxmox-plan.sh
	scripts/test-cuemix-url.sh
	scripts/test-check-private-ips.sh
	scripts/check-private-ips.sh
	scripts/test-ci-changes.sh
	scripts/check-tests-run.sh --prove
	scripts/check-tests-run.sh

budgets: musl ## Performance budgets against the musl binary (Playwright, needs e2e/)
	npm --prefix e2e ci --ignore-scripts
	npx --prefix e2e playwright install chromium
	cargo build --release --locked --target $(MUSL) -p tonearm --example fake_mpd
	TONEARM_BIN=$(CURDIR)/target/$(MUSL)/release/tonearm TONEARM_FAKE_MPD=$(CURDIR)/target/$(MUSL)/release/examples/fake_mpd npm --prefix e2e run budgets

release-dry-run: musl ## Package, sign with an ephemeral key, verify, tamper-test (needs minisign)
	scripts/release-dry-run.sh target/$(MUSL)/release/tonearm target/release-dry-run

clean: ## Remove build artifacts
	cargo clean
	rm -rf crates/tonearm-ui/dist e2e/node_modules e2e/test-results e2e/playwright-report
