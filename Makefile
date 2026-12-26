# The one entry point. `make check` is what CI runs on every pull request.

MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml).0

.PHONY: help check fmt lint test msrv deny build

help: ## List the targets
	@awk -F':.*## ' '/^[a-z-]+:.*## /{printf "  %-8s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: ## Format check, compile, lint and test, as CI does
	cargo fmt --all -- --check
	cargo check --workspace --all-targets --locked
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo test --workspace --locked

fmt: ## Format the code
	cargo fmt --all

lint: ## Clippy with warnings as errors
	cargo clippy --workspace --all-targets --locked -- -D warnings

test: ## Run every test
	cargo test --workspace --locked

msrv: ## Test on the oldest supported Rust (rustup toolchain install $(MSRV))
	cargo +$(MSRV) test --workspace --locked

deny: ## Check dependencies: advisories, licences, sources (cargo install cargo-deny)
	cargo deny check

build: ## Build the release binary
	cargo build --release --locked
