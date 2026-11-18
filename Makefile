CARGO ?= cargo

.PHONY: all check fmt fmt-check clippy test build clean

all: check

## check: the Foundation gates (fmt, clippy with warnings as errors, tests)
check: fmt-check clippy test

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

clean:
	$(CARGO) clean
