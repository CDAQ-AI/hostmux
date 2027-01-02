<p align="center">
  <img src="assets/hostmux-banner.svg" width="100%" alt="hostmux. List the same GPUs on every marketplace you choose. The first paying renter gets the GPU. Nobody else can.">
</p>

<p align="center">
  <a href="https://github.com/CDAQ-AI/hostmux/actions/workflows/ci.yml"><img src="https://github.com/CDAQ-AI/hostmux/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/licence-GPL--3.0-2FE38A?labelColor=0B0C10" alt="Licence: GPL version 3"></a>
  <a href="#status"><img src="https://img.shields.io/badge/status-in%20development-FFB81C?labelColor=0B0C10" alt="Status: in development"></a>
  <a href="https://www.cdaq.ai"><img src="https://img.shields.io/badge/built%20by-CDAQ-FAFAF7?labelColor=0B0C10" alt="Built by CDAQ"></a>
</p>

# hostmux

hostmux lets one GPU machine earn on several rental marketplaces at once.

You list the same GPUs on every marketplace you choose. When a renter on one of them takes a GPU, hostmux blocks that GPU on the others, and frees it again when the renter is done. A GPU never serves two marketplaces' renters at the same time.

It is open source, it runs on your own machine, and your marketplace keys never leave it.

> [!IMPORTANT]
> **hostmux is in development and has no release yet.** This repository is being built in the open, one pull request at a time. Today it holds the coordinator, which keeps one holder per GPU, and the local interface through which a marketplace's agent asks it for GPUs. `check`, `setup` and `uninstall` prepare a machine, start the coordinator and undo both. `status` shows who has each GPU and what needs you, and `repair` puts back what somebody undid. A build made for it also connects Vast, the first marketplace that hostmux watches: it checks the key, makes or keeps your listing, or shows you what to enter in a build that cannot list, and `verify` says whether the machine can be rented. All of that is tested against a double of Vast, and an earlier build also ran against Vast itself, on [one real host with one GPU](docs/marketplaces/vast.md#what-was-seen-on-a-real-host): with a listing, blocks and renters from a second account of the host's own. Nothing sets CDAQ up yet, so there is no second marketplace, and no GPU is shared. [Status](#status) shows what works now and what comes next.

## Why

A GPU listed on one marketplace earns nothing while that marketplace has no renter for it. Listing it on a second marketplace by hand risks a double booking, and a double booking is charged to the host.

hostmux removes that risk. It keeps one answer to the question "who holds this GPU?" and acts on it everywhere, in seconds. Between two marketplaces that both rent without asking first, [those seconds stay](docs/how-it-works.md#who-holds-a-gpu), and setup says so before you choose them.

## How it works

```mermaid
flowchart LR
  subgraph machine["Your machine"]
    gpus["GPUs"] --- mux["hostmux<br/>one holder per GPU"]
  end
  mux -- "is asked before a rental starts" --- coop["A marketplace that cooperates<br/>(CDAQ)"]
  mux -- "sees a rental, blocks the others" --- watched["Marketplaces it watches"]
```

- **A coordinator on the machine** keeps one holder per GPU. It stores this on disk and rebuilds it from what it observes when it starts.
- **Marketplaces that know nothing about hostmux are watched.** hostmux sees a rental there and blocks the same GPU on every other marketplace, using each marketplace's own means.
- **Marketplaces that cooperate ask first.** Their agent asks hostmux for a GPU through a small local interface before it starts a renter. hostmux grants it only once every other marketplace is confirmed blocked. [The interface](docs/local-interface.md) is open so that any marketplace can use it.
- **First come, first served.** No marketplace is preferred. By default a running renter keeps the GPU until they finish.
- **If hostmux stops, nothing new starts.** Cooperating agents treat every GPU as taken. Running renters are not touched.

Setup is plan, then apply. `hostmux setup` reads the machine, shows every step it would take and every risk, with the marketplace's own words in quotation marks, and changes nothing until you type yes. Every change is recorded, and `hostmux uninstall` reverses them, but for software that setup installed: that needs a yes of its own, and `uninstall` says how you remove it.

More in [How it works](docs/how-it-works.md).

## Status

| Stage | What it brings | State |
| --- | --- | --- |
| Foundation | This repository, the command list, tests and checks | Done |
| Live-machine test | Blocking and releasing a GPU, measured on a real listed machine | Done for Vast, with one GPU |
| Coordinator | One holder per GPU, and the local interface for cooperating marketplaces | Done |
| First watched marketplace | Seeing a rental on [Vast](docs/marketplaces/vast.md) and blocking GPUs there | Built. An earlier build has blocked a GPU and seen renters on Vast itself, on [one real host with one GPU](docs/marketplaces/vast.md#what-was-seen-on-a-real-host). No renter was displaced there. In a build only if you ask for it |
| Setup | [`check`, `setup`](docs/setup.md) and [`uninstall`](docs/uninstall.md), with the plan and the record of changes | Done for the machine and for Vast, tested on a simulated machine. An earlier build has run on one real host with one GPU. CDAQ is next |
| Listing | [Listing](docs/listing.md) on each marketplace you choose, `verify`, and a rehearsal that proves sharing works | Listing on Vast, `verify` and the rehearsal are built. An earlier build has done all three on Vast itself, for one real host with one GPU. It had the call that lists, which a release leaves out |
| Running it | [`status`, `repair` and alerts](docs/status.md): who has each GPU, and what somebody undid on the machine | Done, tested on a simulated machine. An earlier build has run on one real host with one GPU, `status` also with a renter there |
| Changing it | [`list`, `add` and `remove`](docs/add-and-remove.md): one marketplace at a time, on a machine that is set up | Done, tested on a simulated machine. An earlier build has also run on one real host with one GPU: `list` with a renter there and without one, `add` and `remove` only while the machine was not listed |
| Who comes first | [`set priority` and `reserve`](docs/priority-and-reserve.md): whether a renter may take a GPU from another one, and GPUs that you keep for one marketplace | Done, tested on a simulated machine. An earlier build has run on one real host with one GPU, `reserve` also with a renter there. No renter was displaced |
| **First release** | Signed releases, an installer, and [`upgrade`](docs/upgrade.md) | Built, tested against a double of the releases page. An earlier build has run on one real host with a test key, `upgrade` also while a hold stood. No release has been made |
| Web page | [Setup, status and every later change in a browser](docs/web.md), served from your machine (`ui`) | Built, tested in a browser on a simulated machine |
| Usage | [Which marketplace rented your GPUs and when](docs/usage.md), with earnings where a marketplace reports them (`usage`) | Built for the terminal and the web page, tested on a simulated machine and against a double of Vast. Not in the first release. In a build only if you ask for it |
| Fresh machines | [Setup also installs](docs/installers.md) NVIDIA's driver, Docker, the container toolkit and Vast's own software where they are missing, and Clore.ai's in a build that connects it | Built, tested on a simulated machine with doubles of the installers. Not tried on a real fresh machine yet. CDAQ's software is not part of it |
| A second watched marketplace | [Clore.ai](docs/marketplaces/clore.md): seeing rentals, hiding the server, listing and an estimate of earnings | Built from Clore.ai's documents and tested against a double of it alone. It has never run on Clore.ai itself. Not in the first release. In a build only if you ask for it |
| A third watched marketplace | [Lium](docs/marketplaces/lium.md): seeing rentals, pausing the node, its price and the earnings that Lium reports | Built from Lium's documents and tested against a double of it alone. It has never run on Lium itself. Sharing one system breaks [Lium's rule on who may use the GPUs](docs/marketplaces/lium.md#liums-rule-on-who-may-use-the-gpus) as it is written. Not in the first release. In a build only if you ask for it |
| More marketplaces | Each one after its own test on a real machine | Planned |
| Windows | hostmux on Windows hosts | Planned |

## Marketplaces

| Marketplace | How hostmux works with it | State |
| --- | --- | --- |
| [CDAQ](https://www.cdaq.ai) | Cooperates: CDAQ's agent asks hostmux before it starts a renter | In the first release |
| [Vast](docs/marketplaces/vast.md) | Watched: hostmux sees its rentals and blocks it from outside | In the first release |
| [Clore.ai](docs/marketplaces/clore.md) | Watched: hostmux sees its rentals and hides the whole server there | Coming soon. Built, tested against a double alone, and never tried on Clore.ai itself |
| [Lium](docs/marketplaces/lium.md) | Watched: hostmux sees its rentals and pauses the whole node there | Coming soon. Built, tested against a double alone, and never tried on Lium itself |
| Four more | Each must first pass a test on a real machine that shows it can share one | Coming soon |

A marketplace is named here once support for it is being built. To ask for one, open a [marketplace request](https://github.com/CDAQ-AI/hostmux/issues/new?template=marketplace.yml).

Some marketplaces have rules about what else may run on a listed machine, and sharing may cost you standing there. hostmux does not hide anything from a marketplace or work around its checks. It shows you each risk, with the marketplace's own words in quotation marks, and asks for a typed yes for each one before it changes anything. The choice is yours.

hostmux is not affiliated with or endorsed by any marketplace other than CDAQ.

## Get it

There is no release to install yet. To try the current build you need [Rust](https://rustup.rs):

```sh
git clone https://github.com/CDAQ-AI/hostmux.git
cd hostmux
cargo build --release --locked
./target/release/hostmux commands
```

Built like this, hostmux uses your system's C library, which is glibc on Ubuntu. Older builds of that kind have a fault that can end the coordinator or confuse it. If you have one, build it again, and [put the new program in place and restart the service](docs/setup.md#a-newer-program): until then the old one runs on.

`hostmux check` reads the machine and changes nothing. To have `setup` prepare it, put the program where the service starts it, and run it from there:

```sh
sudo install -o root -g root -m 755 target/release/hostmux /usr/local/bin/hostmux
sudo hostmux check
sudo hostmux setup
```

To answer setup's questions in a browser instead, run [`sudo hostmux ui`](docs/web.md). Afterwards the same page shows who has each GPU, and does what the other commands do. If the machine's `sshd` refuses the `ssh` line that leads a browser on another computer there, [these are the ways on](docs/web.md#if-the-machines-sshd-refuses-the-ssh-line). The terminal always works.

This build prepares the machine and connects no marketplace. One with Vast in it needs a C compiler, and is made with `cargo build --release --locked --features vast,vast-listing`. Without `vast-listing` it never lists, and shows you the values instead. It needs Ubuntu 22.04 or 24.04. [Setup](docs/setup.md) says what it changes, [What setup installs](docs/installers.md) what it does on a machine without a driver or Docker, and [Uninstalling](docs/uninstall.md) how to undo it.

From the first release, hostmux will be one binary for Linux with a signed installer, and the path will be:

1. Install the binary. The installer verifies the release's signature first.
2. `hostmux check` reads the machine and changes nothing.
3. `hostmux setup` asks which marketplaces, shows the plan, and applies it after your yes.
4. `hostmux status` shows who holds each GPU.

## Set it up with an AI agent

hostmux is being built to be driven by an agent as easily as by a person. Every command that changes something shows a plan first, setup can run from a file of answers with no prompts, and the tool says for itself, in JSON, which commands a build has.

Paste this into Claude Code, Codex, Cursor or any agent that has a shell on the host machine:

```text
Set up hostmux on this machine. Follow the guide at
https://raw.githubusercontent.com/CDAQ-AI/hostmux/main/docs/agent-setup.md
exactly. Show me every plan before you apply it, never ask me to paste a key
into this chat, and stop if a step in the guide is not available in this build.
```

The guide is [docs/agent-setup.md](docs/agent-setup.md). It tells the agent what to check, what to ask you, what it must never do, and how to tell what the installed build can run.

## Commands

<!-- commands:start -->
| Command | What it does | Changes anything | In this build |
| --- | --- | --- | --- |
| `check` | Read the machine and show what setup would change | No | Yes |
| `setup` | Choose marketplaces, read the plan, confirm and apply it | After you confirm | Yes |
| `status` | Show each marketplace's state and who holds each GPU | No | Yes |
| `verify` | Ask each marketplace whether the machine can be rented | No | Yes |
| `repair` | Re-apply a setup step that no longer holds | After you confirm | Yes |
| `release` | Clear a hold whose renter has gone | After you confirm | Yes |
| `list` | Create or change a listing, or show what to enter for it | After you confirm | Yes |
| `add` | Add a marketplace to a machine that is set up | After you confirm | Yes |
| `remove` | Stop sharing with one marketplace | After you confirm | Yes |
| `set` | Change the priority between kinds of renter | After you confirm | Yes |
| `reserve` | Keep some GPUs for one marketplace | After you confirm | Yes |
| `usage` | Show which marketplace rented the GPUs and when | No | Not yet |
| `ui` | Serve setup and status as a page in your own browser | After you confirm | Yes |
| `upgrade` | Fetch a signed release and apply its new steps | After you confirm | Yes |
| `uninstall` | Reverse every recorded change and say what is left | After you confirm | Yes |
| `commands` | List every command and whether this build has it | No | Yes |
| `help` | Show help for hostmux or for one command | No | Yes |
<!-- commands:end -->

`verify --rehearse` is the exception: it takes one free GPU, shows that sharing works, and gives the GPU back. Nobody can rent that GPU meanwhile, and on Vast none of the machine's free GPUs, because Vast can only be blocked on all of them at once.

`usage` is only in a build made with `--features usage`. There, `usage clear` and `usage earnings` change something, each after you confirm.

A test keeps this table equal to what the tool itself reports, so it cannot drift.

The coordinator is a service, not a command for you to run. The system runs it as `hostmux run`, and setup installs it.

## What hostmux will and will not do

- **Your keys stay on your machine.** A key is read at a prompt that does not echo, or from a file you name. It is never accepted on the command line, never logged, and never sent anywhere but the marketplace it belongs to.
- **No telemetry.** hostmux sends nothing about you or your machine to anyone.
- **It contacts a marketplace only if you chose it.** That includes CDAQ.
- **It never changes a listing, a price or an end date without showing you first** and getting your yes.
- **It never displaces a running renter** unless you turn that on, and never an on-demand renter.
- **It never updates itself.** It asks GitHub for a release only when you run `hostmux upgrade`, and for the newest version only if you let `status` do that.

## CDAQ's part

[CDAQ](https://www.cdaq.ai) builds hostmux and pays for its development. CDAQ runs a GPU marketplace, and its interest is plain: hostmux makes it safe for a host who already sells elsewhere to sell on CDAQ too.

CDAQ is first in the list of marketplaces that setup shows, it is labelled as the tool's sponsor, and it is marked at first: setup chooses it unless you unmark it. It has no other advantage. The tool shares GPUs first come, first served, works without a CDAQ account, and is licensed so that nobody, CDAQ included, can close it.

If you host GPUs, [cdaq.ai/host](https://www.cdaq.ai/host) says what selling on CDAQ looks like.

## Documentation

- [How it works](docs/how-it-works.md): the parts, who holds a GPU, setup, keys and what is stored
- [Setup](docs/setup.md): what it changes, the answers file, and what to do when a run stops
- [Listing](docs/listing.md): what hostmux sends for your listing, and whether the machine can be rented
- [Status, repair and alerts](docs/status.md): what needs you, how it is put right, and a command of your own that is told
- [Adding and removing a marketplace](docs/add-and-remove.md): what `list`, `add` and `remove` do, and when they refuse
- [Who comes first](docs/priority-and-reserve.md): the priority between renters, and GPUs that you keep for one marketplace
- [hostmux in your browser](docs/web.md): `hostmux ui`, setup and status there, and who can open its page
- [Upgrading](docs/upgrade.md): how another version takes the place of the one you have
- [Usage and earnings](docs/usage.md): who had your GPUs and what that earned, in a build that has it
- [Many machines](docs/fleet.md): one file of answers, over SSH or with Ansible
- [Uninstalling](docs/uninstall.md): what is undone and what is left
- [Risks](docs/risks.md): what sharing can cost you on each marketplace
- [Vast](docs/marketplaces/vast.md): what hostmux does on your Vast account, the key it needs and the risks
- [Clore.ai](docs/marketplaces/clore.md): the same for Clore.ai, and what its documents leave open
- [Lium](docs/marketplaces/lium.md): the same for Lium, with its rule on who may use the GPUs
- [The local interface](docs/local-interface.md): how a marketplace's own agent asks for GPUs
- [Guide for AI agents](docs/agent-setup.md): setting hostmux up on a host's behalf
- [Contributing](CONTRIBUTING.md): building, testing and sending a change
- [Changelog](CHANGELOG.md): what changed for a host
- [Requests from marketplaces](docs/marketplace-requests.md): asking for one to be added, corrected or removed
- [Security](SECURITY.md): reporting a vulnerability
- [AGENTS.md](AGENTS.md): for AI agents working on this code

## Licence

hostmux is licensed under the [GNU General Public License, version 3](LICENSE). You can run it and change it freely. If you distribute it or a version built from it, you publish that version's source under the same licence.

The CDAQ name and logo are CDAQ's marks and are not covered by that licence. See [NOTICE](NOTICE).

<p align="center">
  <a href="https://www.cdaq.ai">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="assets/cdaq/cdaq-logo-horizontal-paper.svg">
      <img src="assets/cdaq/cdaq-logo-horizontal-ink.svg" alt="CDAQ" height="36">
    </picture>
  </a>
</p>
