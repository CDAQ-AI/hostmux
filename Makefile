# The one entry point. `make check` is what CI runs on every pull request.

MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml).0

# The option to displace a renter can be left out of a build, so everything is
# checked without it and with it.
PRIORITY := --features priority

.PHONY: help check fmt lint test msrv deny vendor build

help: ## List the targets
	@awk -F':.*## ' '/^[a-z-]+:.*## /{printf "  %-8s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: ## Format check, compile, lint and test, as CI does
	cargo fmt --all -- --check
	cargo check --workspace --all-targets --locked
	cargo check --workspace --all-targets --locked $(PRIORITY)
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo clippy --workspace --all-targets --locked $(PRIORITY) -- -D warnings
	cargo test --workspace --locked
	cargo test --workspace --locked $(PRIORITY)

fmt: ## Format the code
	cargo fmt --all

lint: ## Clippy with warnings as errors
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo clippy --workspace --all-targets --locked $(PRIORITY) -- -D warnings

test: ## Run every test
	cargo test --workspace --locked
	cargo test --workspace --locked $(PRIORITY)

msrv: ## Test on the oldest supported Rust (rustup toolchain install $(MSRV))
	cargo +$(MSRV) test --workspace --locked
	cargo +$(MSRV) test --workspace --locked $(PRIORITY)

deny: ## Check dependencies: advisories, licences, sources (cargo install cargo-deny)
	cargo deny check

vendor: ## Copy the dependencies' source into vendor/ (needs the network)
	cargo vendor --locked vendor > /dev/null

build: ## Build the release binary
	cargo build --release --locked
