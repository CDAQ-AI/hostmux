# Contributing to hostmux

hostmux is built in the open, and changes from outside CDAQ are welcome. This page says how to build it, test it and send a change.

## Build and test

You need [rustup](https://rustup.rs). The repository pins its Rust version in `rust-toolchain.toml`, and rustup installs it the first time you run a command here.

```sh
git clone https://github.com/CDAQ-AI/hostmux.git
cd hostmux
make check
```

`make check` runs the format check, Clippy with warnings as errors, and the tests, without and with the features of `Cargo.toml`. All but `priority` need a C compiler, because its cryptography library is partly written in C and assembly. CI runs the same on a pull request, each part in a job of its own. `make help` lists the other targets.

hostmux also builds and passes its tests on Rust 1.85, the oldest version it supports. `make msrv` checks that, after `rustup toolchain install 1.85.0`.

No GPU, Docker or marketplace account is needed for any test. Those of `hostmux upgrade` and `install.sh` need `openssl`, and make a throwaway key with it.

`make check` does not run the tests of the web page in a real browser, and lists them as ignored. After a change to `src/ui/` or `src/setup/page.rs`, run `make browser`. It needs Chrome or Chromium, downloads nothing, and fails if it finds none. CI runs it on every pull request.

## What makes a good change

- **Small and about one thing.** A pull request that does one thing gets reviewed quickly.
- **Tested.** New behaviour has a test. A fixed bug has a test that failed before the fix.
- **Documented in the same pull request.** If a command, an option or an exit status changes, so do the README, `docs/agent-setup.md` and the help text. Tests compare them.
- **Free of new dependencies, or clear about why not.** hostmux is kept small on purpose. If a change needs a crate, say in the pull request what the standard library cannot do, who maintains the crate, what it pulls in and what its licence is. The build uses the copies in `vendor/` and not the network. To add, change or remove a crate, edit `Cargo.toml` and run `make vendor`. To take a newer version of one that is there, run `make update CRATE=<name>`. `cargo add` and `cargo update` do not work here, because they cannot see the registry. Commit `Cargo.lock` and `vendor/` with the change. CI makes the copies again and compares.

[AGENTS.md](AGENTS.md) has the layout of the code and the rules a change must keep.

A change that a host notices gets a line under "Unreleased" in [CHANGELOG.md](CHANGELOG.md). [Making a release](docs/releasing.md) is for the project's owner, who alone has the signing key.

## Asking for a marketplace

Open an issue with the "Marketplace request" form. A marketplace is added in two steps: first a test on a real machine that shows it can share one, then its adapter. Until its adapter is released it is shown as coming soon.

If you run a marketplace and want its support in hostmux corrected or removed, see [Requests from marketplaces](docs/marketplace-requests.md).

## Sending a pull request

1. Branch from `main`.
2. Sign off every commit: `git commit -s`. The sign-off is the [Developer Certificate of Origin](https://developercertificate.org): it says you wrote the change or have the right to submit it under the project's licence. There is no other agreement to sign, and CDAQ takes no right to relicense your work.
3. Give the pull request a title in [Conventional Commits](https://www.conventionalcommits.org) form, at most 70 characters, such as `fix(cli): refuse a key passed as an argument`.
4. Fill in the description: what changed and why, and how you tested it.

CI checks all of this.

## Licence of contributions

By contributing you agree that your contribution is licensed under the [GNU General Public License, version 3](LICENSE), the same licence as the rest of hostmux.

## Conduct and security

Everyone taking part follows the [code of conduct](CODE_OF_CONDUCT.md). To report a vulnerability, see [SECURITY.md](SECURITY.md) and do not open a public issue.
