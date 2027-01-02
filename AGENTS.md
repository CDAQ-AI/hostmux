# hostmux: instructions for AI agents and contributors

hostmux shares one GPU host across several rental marketplaces, with one renter per GPU. It is one Rust package that builds one binary.

**Setting hostmux up on a machine for its owner?** That is a different job. Read [docs/agent-setup.md](docs/agent-setup.md) instead.

## Before you change anything

1. Read [docs/how-it-works.md](docs/how-it-works.md). It says what the tool promises a host, and a change that breaks a promise is wrong however well it works.
2. Run `make check`. It must pass before and after your change.

## Where things live

| Path | What it holds | What does not belong there |
| --- | --- | --- |
| `src/main.rs` | Startup, arguments, the exit status | Behaviour |
| `src/lib.rs` | The library's public surface | |
| `src/cli/` | What each argument does and what it exits with | Anything that touches a machine or a marketplace |
| `src/commands/` | The list of commands and whether this build has each | The commands' own code |
| `src/coordinator/` | Who holds each GPU: the grant, its undo, the release, what is kept on disk, what a caller may see, and the checks of setup's steps in `drift.rs` | A marketplace's name or API |
| `src/adapter/` | What a watched marketplace must be able to do, and a double of one for tests. Every adapter passes `tests/support/contract.rs`. | |
| `src/adapter/vast/` | The adapter for Vast. `client.rs` has every call it can make, and `docs/marketplaces/vast.md` lists them. `listing.rs` makes a listing, only with the feature `vast-listing`. | A call that is not in that list |
| `src/adapter/clore/` | The adapter for Clore.ai. `client.rs` has every call it can make, and `docs/marketplaces/clore.md` lists them. `terms.rs` reads a listing and sends it again, `note.rs` keeps who hid the server, and `earnings.rs`, only with the feature `usage`, estimates what was paid | A call that is not in that list. A price that Clore.ai or the host did not give |
| `src/adapter/lium/` | The adapter for Lium. `client.rs` has every call it can make, and `docs/marketplaces/lium.md` lists them. `note.rs` keeps which pause is hostmux's, `pass.rs` the key with the day on which it ends, and `earnings.rs`, only with the feature `usage`, reads what Lium says was earned | A call that is not in that list. Anything that hides another marketplace from Lium's checks or is timed by them |
| `src/machine/` | Reading the GPUs and containers, running a command, in `long.rs` one that takes minutes, and a simulated machine for tests | Anything that changes the machine |
| `src/engine/` | Setup's engine: steps, the plan, every change and its undo, the record, and a simulated machine for tests. `change.rs` is the one place that changes a machine. | A marketplace's name. A probe that is given more than `Look` |
| `src/engine/packages.rs`, `src/engine/installer.rs`, `src/engine/work.rs` | The two changes that install: packages from their publisher's own source, and a run of a marketplace's own installer. The keys of the sources are in `packaging/apt-keys/` | A copy of an installer. A command that is made from a host's text |
| `src/recipe/base.rs`, `src/recipe/vast/install.rs`, `src/recipe/clore/install.rs` | What setup offers to install, and what is in the way of it. `docs/installers.md` tells the host | |
| `src/recipe/` | The machine's own steps, what a marketplace's recipe is, and those of Vast, Clore.ai and Lium. What the watched ones share is in `watched.rs`. Reads `marketplaces.yaml`. | Anything that changes the machine. A marketplace's name or address in another one's recipe |
| `src/release/` | A release's version, its signed list, how one is fetched, and how its program is run from memory | A decision about the machine. A key that is not in `packaging/release-keys.pem` |
| `src/web.rs` | The HTTPS client that each marketplace's own client is made from, and how it looks up a name | An address |
| `src/threads.rs` | How a thread is started that nobody waits for | |
| `src/setup/` | What each of the host's commands, from `check` to `uninstall`, asks, shows and does, and the answers file | A key in any message |
| `src/usage/` | Who had each GPU and when, kept by month, what is worked out from it, and what marketplaces say that was earned. Only with the feature `usage` | A decision about a hold. A marketplace's name |
| `src/yaml/`, `src/secret.rs`, `src/digest.rs`, `src/text.rs` | Reading YAML with its lines, a key that cannot be printed, SHA-256 for the digest of a plan, and text from outside made fit to be shown | |
| `marketplaces.yaml` | The list that setup shows, with each risk. `docs/risks.md` has the same text. | A marketplace that may not be named yet |
| `src/setup/page.rs` | Setup as the web page asks it: the answers in memory, the plan, and the run through setup's own code | HTML. A second way to change a machine |
| `src/setup/desk.rs`, `src/setup/glance.rs` | The other commands as the web page begins them, each one the command itself with the page as the person at the terminal, and `status` as a sentence and a grid | HTML. A second way to change a machine. A judgement that `status` does not make |
| `src/ui/` | `hostmux ui`: the web server on loopback, who is let in (`gate.rs`), how a page knows its server (`proof.rs`), what an open page is told as it happens (`live.rs`), and the pages: setup in `pages.rs`, the rest in `status.rs` | A marketplace's name. A question, a risk or a check that `setup` does not have |
| `src/setup/known.rs` | How an amount of hours or money is said when none or only a part of it is known, for `hostmux usage` and its page. Only with the feature `usage` | A second place that decides it |
| `src/setup/figures.rs`, `src/ui/usage.rs`, `src/ui/charts.rs` | The page on usage: the coordinator's answer put together for it, its six views, and their drawings as SVG. Only with the feature `usage` | A figure that `hostmux usage` does not have. A chart library |
| `src/ui/files/` | What the browser loads. Its `README.md` has the source, the licence and the checksum of each file by others. CDAQ's colours are in `cdaq/`, which a fork replaces | A change to a file by others. An address on the internet |
| `src/http.rs` | The little of HTTP that both servers need | |
| `src/local/` | The local interface's server | Decisions about holds |
| `src/file.rs` | Writing a file that has to survive a loss of power | |
| `src/service/` | The service's settings and start, and the host's own command for alerts | |
| `api/local/` | The local interface's document, under its own Apache-2.0 licence | |
| `packaging/` | The systemd unit that setup installs, the public keys of the releases, and those of the package sources that setup adds | A private key |
| `install.sh` | The installer of a release. `tests/install.rs` runs it | A way to install a file that is not signed |
| `vendor/` | The dependencies' source, made by `make vendor` | Any edit by hand |
| `vendor-stubs/` | An empty stand-in for a large crate that only Windows builds need | Code |
| `src/<module>/tests.rs` | Unit tests, beside the module they test | Tests that run the binary |
| `tests/` | Tests of the built binary and guards over the documents | Unit tests |
| `tools/vastdouble/` | A double of Vast's API, which the tests include | A real machine's or account's numbers |
| `tools/cloredouble/` | A double of Clore.ai's API, which the tests include | A real server's or account's numbers |
| `tools/liumdouble/` | A double of Lium's API, which the tests include | A real node's or account's numbers, and Lium's real prices |
| `tools/releasedouble/` | A double of the page with the releases, and a throwaway key made with `openssl` | A key that is kept |
| `tools/hangup.rs` | How the doubles end a connection, so that the tests do not use up a computer's ports | |
| `docs/` | What a host, an agent or a contributor reads | Design drafts, run notes, screenshots |
| `assets/` | The graphics of the README and of the web page. CDAQ's marks are in `assets/cdaq/`, which a fork replaces | |
| `scripts/ci/` | Checks that CI runs on a pull request | |
| `scripts/release/` | The build of a release, and the check of its tag. [docs/releasing.md](docs/releasing.md) says who does what | Signing or publishing |
| `CHANGELOG.md` | What changed for a host, by version | |

## Commands

| To | Run |
| --- | --- |
| Run the format check, Clippy and every test, for each set of features. CI runs the same, each part in a job of its own | `make check` |
| Format | `make fmt` |
| Play many random histories against the coordinator, or one again, and every case of a rehearsal and of an upgrade that is cut twice, and random histories of upgrades | `make model`, with `HISTORIES=<number>`, `UPGRADES=<number>` or `SEED=<number>` |
| The same for the adapter for Vast against its double | `make vast-model`, for a change to that adapter, with `VAST_HISTORIES=<number>` or `SEED=<number>` |
| Build what a release has, unsigned | `make release`, on Linux with Rust's `x86_64-unknown-linux-musl` target |
| Test the web page in a real browser, for a change to it | `make browser`, with Chrome or Chromium. `make check` lists these tests as ignored |
| Test on the oldest supported Rust | `make msrv` |
| Run the tests with musl, the C library that a release has | `make musl`, on Linux with the same target as `make release` |
| Check dependencies | `make deny` |
| Update `Cargo.lock` and `vendor/` after changing `Cargo.toml` | `make vendor` |
| Take a newer version of a dependency | `make update CRATE=<name>` |

## Rules

1. **A probe never changes anything.** Code that reads the machine or a marketplace to decide what to do must not write. Code that writes shows its plan first and records what it did.
2. **A secret is never logged, printed, written to a plan or accepted as a command-line argument.**
3. **No new dependency without the reason in the pull request:** what the standard library cannot do, who maintains the crate, what it pulls in, and its licence. Its licence must be compatible with GPL version 3 and is added to `deny.toml` in the same change.
4. **Written before done.** The coordinator writes a hold down before it blocks for it, a grant before it answers, and a release before it unblocks. When in doubt, it refuses. A change to `src/coordinator/` keeps both, with a test for each new way to fail, and passes `make model`.
5. **No test can change the machine it runs on.** Only `src/main.rs` reaches the real machine, and only a build without debug assertions can change it. `tests/safety.rs` holds this. A new kind of change is a variant of `Change` with its undo, and `tests/setup.rs` breaks it at every call.
6. **`unsafe` is forbidden** unless the pull request says why the standard library cannot do the job, in a narrow block with a `// SAFETY:` comment.
7. **No thread is detached,** because glibc can give the stack of a detached thread to another one while the first still ends, and then both write to it. To drop a `JoinHandle` detaches: join it, or start the thread with `threads::start`. On Linux `make check` fails if a test program detaches one, and says where, by `scripts/ci/no-detach.sh`.
8. **Documents change with the code.** The README's command and status tables, `docs/agent-setup.md` and `hostmux help` say the same thing as the code, and `api/local/openapi.yaml` and `docs/local-interface.md` the same as the server. Tests in `tests/docs.rs` hold them to it.

## Done means

- `make check` passes, and `make msrv` passes for anything beyond a document change.
- New behaviour has a test. A fixed bug has a test that failed before the fix.
- A new command, option or exit status is in `src/commands/`, in `hostmux help`, in the README and in `docs/agent-setup.md`.
- Every commit is signed off (`git commit -s`) and the pull request follows [CONTRIBUTING.md](CONTRIBUTING.md).
