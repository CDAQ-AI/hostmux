# The one entry point. `make check` is what CI runs on every pull request.

MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml).0

# The option to displace a renter can be left out of a build, so everything is
# checked without it and with it.
PRIORITY := --features priority

# Cargo builds from vendor/ and not from the registry (.cargo/config.toml), so
# whatever has to see the registry runs from outside the repository, with the
# toolchain that the repository pins.
TOOLCHAIN := $(shell sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
REGISTRY_CARGO := cd / && cargo +$(TOOLCHAIN)
MANIFEST := --manifest-path "$(CURDIR)/Cargo.toml"

# How many random histories `make model` plays. SEED=<number> plays one alone.
HISTORIES ?= 200000

.PHONY: help check fmt lint test model msrv deny vendor vendor-check update build

help: ## List the targets
	@awk -F':.*## ' '/^[a-z-]+:.*## /{printf "  %-12s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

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

model: ## Play many random histories (HISTORIES=<number>), or one again with all that happens (SEED=<number>)
	HISTORIES=$(HISTORIES) SEED=$(SEED) cargo test --release --locked --test model -- --nocapture
	HISTORIES=$(HISTORIES) SEED=$(SEED) cargo test --release --locked $(PRIORITY) --test model -- --nocapture

msrv: ## Test on the oldest supported Rust (rustup toolchain install $(MSRV))
	cargo +$(MSRV) test --workspace --locked
	cargo +$(MSRV) test --workspace --locked $(PRIORITY)

# Without the registry's index, cargo-deny only warns that it cannot tell which
# crates were withdrawn. `vendor-check` fetches the index, and the option makes
# a missing one an error.
deny: vendor-check ## Check dependencies: advisories, licences, sources (needs the network and cargo-deny)
	cargo deny check -D index-failure

vendor: ## After a change to Cargo.toml: update Cargo.lock and vendor/ (needs the network)
	$(REGISTRY_CARGO) vendor $(MANIFEST) "$(CURDIR)/vendor" > /dev/null

vendor-check: ## Compare vendor/ with what the registry has (needs the network)
	rm -rf target/vendor-check
	mkdir -p target
	$(REGISTRY_CARGO) vendor --locked $(MANIFEST) "$(CURDIR)/target/vendor-check" > /dev/null
	diff -r vendor target/vendor-check

update: ## Update every dependency, or one with CRATE=<name>, and vendor/ (needs the network)
	$(REGISTRY_CARGO) update $(MANIFEST) $(CRATE)
	$(MAKE) vendor

build: ## Build the release binary
	cargo build --release --locked
