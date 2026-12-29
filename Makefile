# The one entry point. `make check` is what CI runs on every pull request.

MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml).0

# The option to displace a renter can be left out of a build, and so can the
# adapter for Vast, from that the call that lists, and `upgrade`. Clippy, which also
# compiles, sees all five builds. Every test runs in the smallest and in the largest, and in
# the others those that such a build changes. The one with the adapter alone is the one that
# must list nothing.
PRIORITY := --features priority
VAST := --features vast
UPGRADE := --features upgrade
FULL := --features priority,vast,vast-listing,upgrade

# The features of a released program, here and nowhere else. A release leaves out the
# listing on Vast and the option to displace a renter.
RELEASE := vast,upgrade

# Cargo builds from vendor/ and not from the registry (.cargo/config.toml), so
# whatever has to see the registry runs from outside the repository, with the
# toolchain that the repository pins.
TOOLCHAIN := $(shell sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
REGISTRY_CARGO := cd / && cargo +$(TOOLCHAIN)
MANIFEST := --manifest-path "$(CURDIR)/Cargo.toml"

# How many random histories `make model` plays. SEED=<number> plays one alone.
HISTORIES ?= 200000
VAST_HISTORIES ?= 4000
UPGRADES ?= 40000

.PHONY: help check fmt lint test model vast-model msrv deny vendor vendor-check update build release release-check

help: ## List the targets
	@awk -F':.*## ' '/^[a-z-]+:.*## /{printf "  %-14s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: ## Format check, lint and test, as CI does
	cargo fmt --all -- --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo clippy --workspace --all-targets --locked $(PRIORITY) -- -D warnings
	cargo clippy --workspace --all-targets --locked $(VAST) -- -D warnings
	cargo clippy --workspace --all-targets --locked $(UPGRADE) -- -D warnings
	cargo clippy --workspace --all-targets --locked $(FULL) -- -D warnings
	cargo test --workspace --locked
	cargo test --workspace --locked $(PRIORITY)
	cargo test --locked $(VAST) --lib --bins --test adapters --test service --test vast --test vast_model --test setup_vast --test one --test rehearsal --test rehearsal_cases --test docs
	cargo test --locked $(UPGRADE) --lib --bins --test upgrade --test docs --test destinations
	cargo test --workspace --locked $(FULL)

fmt: ## Format the code
	cargo fmt --all

lint: ## Clippy with warnings as errors
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo clippy --workspace --all-targets --locked $(PRIORITY) -- -D warnings
	cargo clippy --workspace --all-targets --locked $(VAST) -- -D warnings
	cargo clippy --workspace --all-targets --locked $(UPGRADE) -- -D warnings
	cargo clippy --workspace --all-targets --locked $(FULL) -- -D warnings

test: ## Run every test
	cargo test --workspace --locked
	cargo test --workspace --locked $(PRIORITY)
	cargo test --locked $(VAST) --lib --bins --test adapters --test service --test vast --test vast_model --test setup_vast --test one --test rehearsal --test rehearsal_cases --test docs
	cargo test --locked $(UPGRADE) --lib --bins --test upgrade --test docs --test destinations
	cargo test --workspace --locked $(FULL)

model: ## Play many random histories (HISTORIES=<number>), or one again with all that happens (SEED=<number>)
	HISTORIES=$(HISTORIES) SEED=$(SEED) cargo test --release --locked --test model -- --nocapture
	HISTORIES=$(HISTORIES) SEED=$(SEED) cargo test --release --locked $(PRIORITY) --test model -- --nocapture
	CASES=all cargo test --release --locked $(VAST) --test rehearsal_cases -- --nocapture
	CASES=all cargo test --release --locked $(UPGRADE) --test upgrade two_runs -- --nocapture
	UPGRADES=$(UPGRADES) SEED=$(SEED) cargo test --release --locked $(UPGRADE) --test upgrade no_history -- --nocapture

vast-model: ## Play many random histories of the adapter for Vast, or one with SEED=<number>
	HISTORIES=$(VAST_HISTORIES) SEED=$(SEED) cargo test --release --locked $(VAST) --test vast --test vast_model -- --nocapture
	HISTORIES=$(VAST_HISTORIES) SEED=$(SEED) cargo test --release --locked $(FULL) --test vast --test vast_model -- --nocapture

msrv: ## Test on the oldest supported Rust (rustup toolchain install $(MSRV))
	cargo +$(MSRV) test --workspace --locked
	cargo +$(MSRV) test --workspace --locked $(PRIORITY)
	cargo +$(MSRV) test --locked $(VAST) --lib --bins --test adapters --test service --test vast --test setup_vast --test one --test rehearsal --test rehearsal_cases --test docs
	cargo +$(MSRV) test --locked $(UPGRADE) --lib --bins --test upgrade --test docs --test destinations
	cargo +$(MSRV) test --workspace --locked $(FULL)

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

release: ## Build what a release has into target/dist, unsigned (docs/releasing.md)
	scripts/release/build.sh $(RELEASE)

release-check: export TAG := $(value TAG)
release-check: ## Check that TAG=<tag> agrees with the version and the changelog, and is on main
	scripts/release/check.sh "$$TAG"
