CARGO ?= cargo

.PHONY: all check fmt fmt-check clippy test build release install clean llms-check

all: check

## check: formatting, clippy with warnings as errors, full test suite, llms.txt gate
check: fmt-check clippy test llms-check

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

clean:
	$(CARGO) clean
