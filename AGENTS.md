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
| `src/<module>/tests.rs` | Unit tests, beside the module they test | Tests that run the binary |
| `tests/` | Tests of the built binary and guards over the documents | Unit tests |
| `docs/` | What a host, an agent or a contributor reads | Design drafts, run notes, screenshots |
| `assets/` | The graphics the README shows | Anything a build needs |
| `scripts/ci/` | Checks that CI runs on a pull request | |

## Commands

| To | Run |
| --- | --- |
| Run every check CI runs | `make check` |
| Format | `make fmt` |
| Test on the oldest supported Rust | `make msrv` |
| Check dependencies | `make deny` |

## Rules

1. **A probe never changes anything.** Code that reads the machine or a marketplace to decide what to do must not write. Code that writes shows its plan first and records what it did.
2. **A secret is never logged, printed, written to a plan or accepted as a command-line argument.**
3. **No new dependency without the reason in the pull request:** what the standard library cannot do, who maintains the crate, what it pulls in, and its licence. Its licence must be compatible with GPL version 3 and is added to `deny.toml` in the same change.
4. **`unsafe` is forbidden** unless the pull request says why the standard library cannot do the job, in a narrow block with a `// SAFETY:` comment.
5. **Documents change with the code.** The README's command and status tables, `docs/agent-setup.md` and `hostmux help` say the same thing as the code. Tests in `tests/docs.rs` hold them to it.

## Done means

- `make check` passes, and `make msrv` passes for anything beyond a document change.
- New behaviour has a test. A fixed bug has a test that failed before the fix.
- A new command, option or exit status is in `src/commands/`, in `hostmux help`, in the README and in `docs/agent-setup.md`.
- Every commit is signed off (`git commit -s`) and the pull request follows [CONTRIBUTING.md](CONTRIBUTING.md).
