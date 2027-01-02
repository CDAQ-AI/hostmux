# The one entry point. `make check` is what CI runs on every pull request, there with each part
# in a job of its own.

MSRV := $(shell sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml).0

# The option to displace a renter can be left out of a build, and so can the
# adapters for Vast, Clore.ai and Lium, from Vast's the call that lists, `upgrade` and `usage`. Clippy,
# which also compiles, sees all eight builds. Every test runs in the smallest and in the largest,
# and in the others those that such a build changes. The one with Vast's adapter alone is the one
# that must list nothing.
PRIORITY := --features priority
VAST := --features vast
CLORE := --features clore
LIUM := --features lium
UPGRADE := --features upgrade
USAGE := --features usage
FULL := --features priority,vast,vast-listing,clore,lium,upgrade,usage

# The eight builds, and the tests that run in each. `.github/workflows/ci.yml` names the same.
SETS := none priority vast clore lium upgrade usage full
FEATURES_none :=
FEATURES_priority := $(PRIORITY)
FEATURES_vast := $(VAST)
FEATURES_clore := $(CLORE)
FEATURES_lium := $(LIUM)
FEATURES_upgrade := $(UPGRADE)
FEATURES_usage := $(USAGE)
FEATURES_full := $(FULL)
TESTS_none := --workspace
TESTS_priority := --workspace
TESTS_vast := --lib --bins --test adapters --test service --test vast --test vast_model --test setup_vast --test one --test rehearsal --test rehearsal_cases --test docs
TESTS_clore := --lib --bins --test adapters --test clore --test setup_clore --test service --test docs --test destinations
TESTS_lium := --lib --bins --test adapters --test lium --test lium_answers --test lium_histories --test setup_lium --test service --test docs --test destinations
TESTS_upgrade := --lib --bins --test upgrade --test docs --test destinations
TESTS_usage := --lib --bins --test usage --test usage_page --test ui --test desk --test local_interface --test destinations --test docs
TESTS_full := --workspace

# The features of a released program, here and nowhere else. A release leaves out the
# listing on Vast, the option to displace a renter, and `usage`.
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

.PHONY: help check fmt format lint test $(SETS:%=lint-%) $(SETS:%=test-%) $(SETS:%=msrv-%) browser model vast-model msrv musl deny vendor vendor-check update build release release-check

help: ## List the targets
	@awk -F':.*## ' '/^[a-z-]+:.*## /{printf "  %-14s %s\n", $$1, $$2}' $(MAKEFILE_LIST)

check: format lint test ## Format check, lint and test, as CI does

fmt: ## Format the code
	cargo fmt --all

format: ## See whether the code is formatted
	cargo fmt --all -- --check

lint: $(SETS:%=lint-%) ## Clippy with warnings as errors, for each set of features

$(SETS:%=lint-%): lint-%:
	cargo clippy --workspace --all-targets --locked $(FEATURES_$*) -- -D warnings

# On Linux this fails if a program detaches a thread: src/threads.rs and the script say why.
test: $(SETS:%=test-%) ## Run every test, or those of one set of features with test-<set>

$(SETS:%=test-%): test-%:
	scripts/ci/no-detach.sh cargo test --locked $(FEATURES_$*) $(TESTS_$*)

# The page in a real browser. `make check` needs none, and lists these tests as ignored. Here a
# browser that is not found is a failure.
browser: ## Test the page of `ui` in Chrome or Chromium (CHROME=<path>; SCREENSHOTS=<directory> keeps pictures)
	cargo test --locked --test browser -- --ignored
	cargo test --locked $(USAGE) --test usage_browser -- --ignored
	cargo test --locked $(VAST) --test setup_vast -- --ignored

model: ## Play many random histories (HISTORIES=<number>), or one again with all that happens (SEED=<number>)
	HISTORIES=$(HISTORIES) SEED=$(SEED) cargo test --release --locked --test model -- --nocapture
	HISTORIES=$(HISTORIES) SEED=$(SEED) cargo test --release --locked $(PRIORITY) --test model -- --nocapture
	CASES=all cargo test --release --locked $(VAST) --test rehearsal_cases -- --nocapture
	CASES=all cargo test --release --locked $(UPGRADE) --test upgrade two_runs -- --nocapture
	UPGRADES=$(UPGRADES) SEED=$(SEED) cargo test --release --locked $(UPGRADE) --test upgrade no_history -- --nocapture

vast-model: ## Play many random histories of the adapter for Vast, or one with SEED=<number>
	HISTORIES=$(VAST_HISTORIES) SEED=$(SEED) cargo test --release --locked $(VAST) --test vast --test vast_model -- --nocapture
	HISTORIES=$(VAST_HISTORIES) SEED=$(SEED) cargo test --release --locked $(FULL) --test vast --test vast_model -- --nocapture

msrv: $(SETS:%=msrv-%) ## Test on the oldest supported Rust (rustup toolchain install $(MSRV))

$(SETS:%=msrv-%): msrv-%:
	cargo +$(MSRV) test --locked $(FEATURES_$*) $(TESTS_$*)

# What ships is linked with musl, and `make check` runs with the system's C library. The C of
# `ring` is compiled as scripts/release/build.sh does it.
musl: export CC_x86_64_unknown_linux_musl := gcc
musl: export CFLAGS_x86_64_unknown_linux_musl := -U_FORTIFY_SOURCE
musl: ## Run the tests of what a release has with musl, on Linux (rustup target add x86_64-unknown-linux-musl)
	cargo test --locked --target x86_64-unknown-linux-musl --features $(RELEASE) --workspace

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
