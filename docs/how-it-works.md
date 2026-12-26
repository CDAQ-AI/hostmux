# How hostmux works

This page describes hostmux as it is designed. The [status table](../README.md#status) says how much of it is built.

## The problem

A host who lists one machine on two marketplaces can be rented twice at the same moment. Neither marketplace knows about the other, and the host pays for the double booking. hostmux is the one place on the machine that knows who holds each GPU, and it acts on that everywhere.

## The parts

| Part | What it does |
| --- | --- |
| Coordinator | A small service on the machine. It tracks who holds each GPU, watches for rentals, and blocks and releases GPUs on each marketplace. |
| Adapters | One per marketplace that hostmux watches from outside. An adapter detects that marketplace's rentals and blocks or releases GPUs there. |
| Local interface | A socket on the machine through which a marketplace's own agent asks for GPUs and learns when they are taken. |
| Setup engine | Detects the machine, builds a plan, applies it after a yes, and records every change so that it can be reversed. |

A marketplace takes part in one of two ways:

- A **watched** marketplace knows nothing about hostmux. An adapter observes it and blocks it from outside.
- A **cooperating** marketplace's agent uses the local interface and asks before it starts a renter. CDAQ's agent is the first.

## Who holds a GPU

Each GPU has one holder or none.

**When a watched marketplace rents first,** the rental is already real when the coordinator sees it. The coordinator marks the GPU held, blocks it on every other watched marketplace, and tells the cooperating ones.

**When a cooperating marketplace asks first,** the coordinator:

1. refuses if any requested GPU is held, or already runs a process from elsewhere;
2. blocks the GPUs on every watched marketplace;
3. reads again what those marketplaces report and what is running on the GPUs;
4. grants the hold only if every block is confirmed and nothing appeared. Otherwise it undoes the blocks and refuses.

**On release,** the coordinator removes the blocks and the GPUs are free everywhere.

The rule is first come, first served. A watched marketplace wins a tie only because its rental cannot be undone.

Two watched marketplaces can both rent in the seconds before the coordinator blocks the second, because neither asks first. hostmux cannot remove that window. It keeps it short, tells you at once if it happens, and says so plainly when you choose two watched marketplaces. The lasting fix is for marketplaces to cooperate through the local interface, which is why the interface is open.

## Priority between renters

One setting per machine:

| Setting | What happens |
| --- | --- |
| Never displace (the default) | A running renter keeps the GPU until they finish, on every marketplace. |
| On-demand over interruptible | An on-demand renter on one marketplace may take a GPU from an interruptible renter on another. hostmux uses the losing marketplace's own mechanism for this. |

An on-demand renter is never displaced under either setting. Idle GPUs are always used first. Setup states what the second setting risks on each marketplace before you can turn it on.

## When something fails

Each failure has a chosen direction, and the direction is always away from a double booking.

| Failure | What hostmux does |
| --- | --- |
| The coordinator is down | Cooperating agents treat every GPU as taken and start nothing new. Running renters are untouched. |
| A watched marketplace cannot be reached when a hold is requested | The hold is refused. An unconfirmed block is no block. |
| A watched marketplace cannot be reached at release | The coordinator retries until it succeeds. The GPUs stay blocked there meanwhile. |
| A key is revoked or lacks a permission | That marketplace is marked unhealthy, holds are refused, and `status` says how to fix it. |
| A setup step no longer holds | `status` names it, new holds that depend on it are refused, and `repair` re-applies it after your yes. |

## Setup: plan, then apply

Each marketplace, and the machine itself, has a **recipe**: a list of steps. A step can probe (read whether it is needed, without changing anything), apply (make the change and record it) and revert (undo the record).

`check` builds the plan and stops. `setup` builds it, asks, and applies it. `repair` re-applies recorded steps that no longer hold. `uninstall` runs the recorded steps' reverts in reverse order.

- **Only what was shown is applied.** Each step is probed again just before it runs. If the machine has changed, the run stops and shows the new plan.
- **Every applied step is recorded** before the next one starts, with enough to undo it.
- **A run can be continued.** After a failure or a reboot, running `setup` again picks up where it stopped.
- **A step that cannot be undone says so in the plan.**
- **No marketplace gets a special case.** CDAQ's recipe is one recipe among the others. Its only privilege is first place in the list.

## Keys

| Key | What it can do | Where it lives |
| --- | --- | --- |
| A watched marketplace's coordinator key | Read the machine and its rentals, and block and release. It cannot list, unlist or price. | A file only the coordinator can read. |
| A watched marketplace's setup key, only if you want hostmux to create a listing | Create the listing. | In memory until the listing step ends. Never written to disk. Setup tells you to revoke it afterwards. |

A key is typed at a prompt that does not echo, or read from a file or environment variable you name. It is never accepted as a command-line argument, because arguments are visible to other users and kept in the shell's history.

## What is stored, and where

hostmux has no database. It keeps plain files on the machine: the record of setup's changes, the current holds, and, once usage is built, one small file per month of who held each GPU and when. Nothing is sent anywhere.

## How it is built

- **Rust, kept small.** One static binary, synchronous code, few dependencies, each one justified.
- **The web page is served by the tool itself,** from the machine's loopback address, with the pages rendered on the server and no build step for the front end.
- **Everything is tested without hardware.** Each adapter has a double that plays its marketplace's API, and a simulated machine plays Docker and the GPUs, so the whole hold-and-release cycle runs in CI. Real machines are used to measure a marketplace before its adapter is written, and to check a release.
