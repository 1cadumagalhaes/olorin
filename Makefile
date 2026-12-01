CARGO ?= cargo

.PHONY: all check fmt fmt-check clippy test build release install clean llms-check install-check gate-check site site-check

all: check

## check: formatting, clippy with warnings as errors, full test suite, llms.txt, install script and gate hooks
check: fmt-check clippy test llms-check install-check gate-check

fmt:
	$(CARGO) fmt --all

fmt-check:
	$(CARGO) fmt --all -- --check

clippy:
	$(CARGO) clippy --workspace --all-targets -- -D warnings

test:
	$(CARGO) test --workspace

build:
	$(CARGO) build --workspace

release:
	$(CARGO) build --workspace --release

install:
	$(CARGO) install --path . --locked
	PATH="$${CARGO_HOME:-$$HOME/.cargo}/bin:$$PATH" olor migrate

## llms-check: fail when llms.txt drifts from `olor --help` or links to a missing file
llms-check: build
	sh scripts/check-llms.sh

## install-check: parse the installers and run the hermetic install.sh self-test
install-check:
	sh -n scripts/install.sh && sh -n scripts/test-install.sh && sh scripts/test-install.sh

## gate-check: prove the `olor gate` exit-code contract the Pi attachment reads
gate-check: build
	sh -n integrations/pi/selftest.sh && sh integrations/pi/selftest.sh

## site: build the Astro landing and docs site into site/dist
site:
	pnpm --dir site build

## site-check: build and verify static routes, links, unslop, per-page transfer and payload budgets
site-check: site
	node scripts/check-site.mjs

clean:
	$(CARGO) clean
