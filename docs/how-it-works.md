# How hostmux works

This page describes hostmux as it is designed. The [status table](../README.md#status) says how much of it is built.

## The problem

A host who lists one machine on two marketplaces can be rented twice at the same moment. Neither marketplace knows about the other, and the host pays for the double booking. hostmux is the one place on the machine that knows who holds each GPU, and it acts on that everywhere.

## The parts

| Part | What it does |
| --- | --- |
| Coordinator | A small service on the machine. It tracks who holds each GPU, watches for rentals, and blocks and releases GPUs on each marketplace. |
| Adapters | One per marketplace that hostmux watches from outside. An adapter detects that marketplace's rentals and blocks or releases GPUs there. |
| [Local interface](local-interface.md) | A socket on the machine through which a marketplace's own agent asks for GPUs and learns when they are taken. |
| Setup engine | Detects the machine, builds a plan, applies it after a yes, and records every change so that it can be reversed. |

A marketplace takes part in one of two ways:

- A **watched** marketplace knows nothing about hostmux. An adapter observes it and blocks it from outside.
- A **cooperating** marketplace's agent uses the local interface and asks before it starts a renter. CDAQ's agent is the first.

## Who holds a GPU

Each GPU has one holder or none.

**When a watched marketplace rents first,** the rental is already real when the coordinator sees it. The coordinator marks the GPU held, blocks it on every other watched marketplace, and tells the cooperating ones. It looks every few seconds. The blocks come off again once the renter has not been found for one whole interval between two looks, so that an answer that is wrong for a moment frees nothing.

**When a cooperating marketplace asks first,** the coordinator:

1. refuses if any requested GPU is held, already runs a process from elsewhere, or still has the container of a renter who has left;
2. blocks the GPUs on every watched marketplace;
3. reads again what those marketplaces report and what is running on the GPUs;
4. grants the hold only if every block is confirmed and nothing appeared. Otherwise it undoes the blocks and refuses.

A block is confirmed when the marketplace accepted it, with the disk that the hold needs, and a later look shows it. It must have been accepted since the coordinator last took back a block of those GPUs. A block that is there although nobody asked for it, such as one left over from an earlier try, does not count: the coordinator asks for it and looks again.

Each step is written to disk before it is taken: the request before the first block, and the grant before the marketplace hears of it. If the coordinator stops in the middle, the next start finds a request that was never granted, and undoes it.

At each look, the coordinator compares what every marketplace reports as blocked with what should be. It makes a missing block again and takes one back that nobody needs.

A marketplace's agent that leaves before its request is granted gets nothing, because nobody would know of the hold.

**On release,** the coordinator removes the blocks and the GPUs are free everywhere. A block that another holder still needs stays, even where a renter got in behind it.

**A hold has no timer.** It lasts until its marketplace releases it, because a renter's work outlives a restart of an agent. A forgotten hold costs you exposure on the other marketplaces, not a double booking.

**Some marketplaces can be blocked only as a whole machine.** One of those is blocked while any GPU is held by another marketplace, and free again when none is.

**A machine that a marketplace does not offer needs no block there,** as long as no renter has a contract on it, running or stored. Once it is on offer again, the next look blocks it. A rehearsal proves nothing about such a marketplace.

**You can keep some GPUs for one marketplace.** Until you say otherwise, they are blocked on every other one, and only that marketplace's renters get them. [`hostmux reserve`](priority-and-reserve.md#gpus-that-you-keep-for-one-marketplace) does it. A marketplace that can be blocked only as a whole machine then rents out none of the free GPUs, unless they are kept for that one.

The rule is first come, first served. A watched marketplace wins a tie only because its rental cannot be undone.

Two watched marketplaces can both rent in the seconds before the coordinator blocks the second, because neither asks first. hostmux cannot remove that window. It keeps it short, tells you at once if it happens, ends neither rental, and lets no third renter in. When you choose two watched marketplaces, setup and `add` say so and ask for a [`yes` to that alone](risks.md#two-watched). The lasting fix is for marketplaces to cooperate through the local interface, which is why the interface is open.

## Priority between renters

One setting per machine:

| Setting | What happens |
| --- | --- |
| Never displace (the default) | A running renter keeps the GPU until they finish, on every marketplace. |
| On-demand over interruptible | An on-demand renter on one marketplace may take a GPU from an interruptible renter on another. hostmux uses the losing marketplace's own mechanism for this. |

An on-demand renter is never displaced under either setting. Idle GPUs are always used first. A new setting applies to new requests only. Nobody is asked to make way before every other block is confirmed, so that no renter goes for a hold that is then refused because of another block. Whether the renter's own marketplace does as it is asked shows only when it is asked, each time anew. If that marketplace fails each time, its renter may be paused and resumed at each request that is then refused. The new renter gets the GPU once the old one has gone from it. If that takes too long, the request is refused and the old renter keeps the GPU. A request that does not say how long it will wait displaces nobody. The second setting can be left out of a build altogether. Setup states what the second setting risks on each marketplace before you can turn it on, and so does [`hostmux set priority`](priority-and-reserve.md), which changes it later.

## Whether sharing works here

A machine is in one of three states:

| State | When | What the coordinator does |
| --- | --- | --- |
| Not yet proven | Nothing has shown it yet | Grants holds. Each one confirms its own blocks before it is granted. |
| Proven | A rehearsal passed, its GPU's return included, or a hold was granted and released, stayed blocked everywhere else meanwhile and had no other renter seen on it, nor one on a part of the machine of whom nobody says which GPUs they have. `status` says which of the two | Grants holds. |
| Failed | A rehearsal ran and a block did nothing, was lost meanwhile, did not come off, or let a renter in | Refuses holds until a rehearsal passes, those that were already waiting for a renter to clear included. |

A **rehearsal** takes one free GPU, looks that each marketplace that hostmux watches offers nothing of the machine meanwhile, gives the GPU back, and looks that everything is offered again. It says how long each took. Nobody can rent that GPU meanwhile. A marketplace that can only be blocked on every free GPU at once, as Vast, rents out none of the machine's free GPUs meanwhile. That is some seconds, and can be some minutes. Only you can start one: `sudo hostmux verify --rehearse`, or `rehearse` in setup. Setup offers it until one has passed, also after a hold that ended well: such a hold shows that the blocks came and went, and nobody looked whether a marketplace stopped offering the GPU. No hold is refused because there was no rehearsal.

It ends in one of four ways:

| It ends as | When | Sharing is then |
| --- | --- | --- |
| Passed | Each of those marketplaces offered something of the machine, nothing for more than 15 seconds while its block was there, and just the same as at first after that | Proven |
| Failed | A marketplace shows the block and still offers GPUs after a minute and a half, or has an on-demand renter on a GPU that is blocked. Or the coordinator saw by itself that a block which the marketplace had shown was lost, let a renter in or did not come off | Failed |
| Deferred | It was not begun, because it could not tell anything now. It says what stands in the way | What it was |
| Cannot be told | Anything else | What it was |

**It needs a quiet moment.** What is offered also changes when a renter comes, goes or changes from one kind to the other, when another marketplace takes or returns a GPU, when you start or end something of your own there, when you change the listing, and when a marketplace counts another number of GPUs. If anything of that happens from the first look to the last, it cannot be told, even if the GPU was already seen to leave. Start it again later.

**It is deferred** while one of these is so:

- no GPU is free;
- another marketplace has a GPU or asks for one, because the free ones are blocked already then;
- a marketplace has interruptible renters on the machine: Vast goes on offering their GPUs to on-demand renters, so it never offers nothing;
- an instance of your own is there on Vast, because nothing can be blocked beside it;
- a marketplace counts another number of GPUs than the machine has;
- Vast has too little disk left on the machine. A search names 10 GB, and it is not known whether Vast leaves out an offer with less. If it does, a block that does nothing for the GPUs would take the offer away with its disk. So there has to be room for the blocks and for the search: 20 GB with one free GPU, 40 with two, 110 with four and 370 with eight;
- a marketplace offers nothing of the machine, does not list it any more, or offers no single GPU. If your listing's least is two, one GPU that a block left open would not show. With hostmux's own listing it is one.

On a machine that always has interruptible renters, a rehearsal therefore never passes. That stops no hold, as long as none has failed: each confirms its own blocks, and the first one that ends well proves sharing too. After a failure, holds stay refused until a rehearsal passes, so it has to wait for a moment without such renters.

**What it cannot see:** a listing whose least number of GPUs you raise during the rehearsal and lower again before its end, or a marketplace that by mistake offers nothing for just that time. Either would look like a block that works.

**If a rehearsal is cut off,** the GPU stays held, and blocked, until someone ends it, and so does every free GPU of the machine on a marketplace such as Vast. It says so before it takes the GPU. Run `sudo hostmux verify --rehearse` again: it ends what an earlier one left before it begins. `verify` and `uninstall` tell you if there is such a hold.

A rehearsal answers for its own GPU alone. One whose hold is refused shows nothing, also if that is because its block was not made: a renter can have taken the GPU at that moment, and a marketplace shows them some seconds later. Nor does one whose end cannot be seen because a marketplace does not answer. The state stays what it was, and you start it again later. If a marketplace never takes a block, every hold is refused, because each needs its own blocks. `verify --rehearse` tells the coordinator that one passed only after the GPU's return, and a tool of your own can do the same through the [local interface](local-interface.md#what-the-host-can-do). If it says that one failed, it has failed. A marketplace may block more than it is asked to while anything is blocked there. So if it still shows the GPU as blocked beside another hold or renter, the coordinator cannot tell whether it came back, and what it is told decides. The same goes for a GPU that must stay blocked there for someone else, one that has gone from the machine, and any GPU while the machine's GPUs cannot be read. If it is told nothing, it never counts as passed: that a block came and went is not that it did something. What hostmux saw go wrong by itself counts all the same, on each marketplace that took the block and showed it. On one that did not, there was no block that could have failed. That is so if you unlist the machine right before the rehearsal takes its GPU: a renter who came just before that can be shown some seconds later, on a GPU that nothing blocked.

## When something fails

Each failure has a chosen direction, and the direction is always away from a double booking.

| Failure | What hostmux does |
| --- | --- |
| The coordinator is down | Cooperating agents treat every GPU as taken and start nothing new. Running renters are untouched. |
| A watched marketplace cannot be reached when a hold is requested | The hold is refused. An unconfirmed block is no block. |
| A watched marketplace cannot be reached at release | The coordinator retries until it succeeds. The GPUs stay blocked there meanwhile. |
| A marketplace accepts a block and does not show it | The coordinator asks at the look that finds it missing and at the next three, and then less often. Each GPU has its own turn, so one whose block is lost is asked for at once whatever the others do. After two looks the service's log says so, and holds are refused until the block is there. A new request has it asked for once more, so the first one after the marketplace works again is served. No renter is displaced meanwhile. |
| A request is refused because a marketplace refuses its block or does not show it | The service's log says so once. This alone stops no other request. The marketplace counts as well again once it takes a block, if it refused one, and shows the one that was missing or serves a later request. |
| A marketplace does not make a block, or does not take one off | The other of the two is still tried. The coordinator repeats what failed at every look, and holds are refused until it works. |
| A GPU that someone has goes from the machine | The service's log says so, and the GPU stays listed as held. If a marketplace no longer shows it as blocked meanwhile, every new request is refused until its holder gives it up, and the log says that too. When the GPU comes back, its blocks are asked for at once. |
| A renter appears on a GPU that another marketplace holds | It should not happen. The holder's agent and the service's log are told at the next look, with the time it was first seen. The block there stays, so that no second renter follows. |
| Somebody rents a part of the machine on a marketplace that does not say which GPUs | No GPU is given to anybody else until nobody rents there, and the others are told to rent out none. If a hold was there already, the service's log says that nobody can tell whether its GPU was rented twice. It says double booking only if that is known. |
| The machine's GPUs cannot be read, or the driver does not answer in time | Holds are refused, the service's log says so, and cooperating agents treat every GPU as taken. |
| The coordinator cannot write to its disk | Nothing is granted or released, and agents are told that no holds can be taken. If the disk may have kept a grant that was refused, its block stays until the disk works again. |
| Whether hostmux hid the server on Clore.ai is not known, because `clore-block.json` is damaged | The server is left as it is, no new hold is granted, and the service's log says so. [Its page](marketplaces/clore.md#if-something-is-wrong) says what you do. |
| The key for Lium has ended, or whether hostmux paused the node there is not known, because `lium-pause.json` is damaged | The node is left as it is, no new hold is granted, and the service's log says so. [Its page](marketplaces/lium.md#if-something-is-wrong) says what you do. |
| What is known of the blocks on Vast is lost or damaged | The coordinator starts. If the file was there and could not be used, the service's log says so. Each block is looked at anew and none that a held GPU may rest on is removed. If one may have paused a renter, no new hold is granted until that is settled, and the service's log names the renter. |
| The record of holds is gone or damaged | The coordinator does not start, and leaves every block as it is. Starting without it could free a GPU that has a renter. Setup writes the first one, so one that is missing was lost, whatever else went with it. [`repair --lost-holds`](status.md#if-the-holds-are-lost) shows what is still known, and begins with a new one after your yes. |
| The rental record of a build with the feature `usage` cannot be written or read | Holds go on, because the record decides nothing. The service's log and `status` say so. What happened meanwhile is written once that works again, and a file that cannot be read is set aside. |
| A block is taken away by someone else while a GPU is held | The GPU is on offer there until it is blocked again. That comes before anything else that is open at that marketplace. |
| A marketplace shows something that is wrong and can still be read | No new hold is granted and the service's log says why. Its renters are still seen, and keep their GPUs on every other marketplace. |
| A marketplace fails in several ways, one after the other | The service's log tells you once when it starts and once when all of it is over. If it stopped no hold at first and then does, it tells you that too. |
| A key is revoked or lacks a permission | That marketplace is marked unhealthy, holds are refused, and [`status`](status.md) says how to fix it. |
| A setup step no longer holds | The coordinator looks every three minutes, and twice before it says so. `status` names the step, new holds that depend on it are refused, and `repair` re-applies it after your yes. Running renters are untouched, and an agent that does not need the step goes on. |
| Whether a setup step holds cannot be told | `status` says so. What was known of the step before still counts. |
| Your own command for alerts fails or hangs | The service's log says so. No grant waits for it. |

## When something on the machine is undone

Setup makes the machine fit to be shared: a user, a service, sometimes a runtime in Docker's configuration, the key of a marketplace. Other software can undo that later. The coordinator looks at each of those steps again and again. It reads the machine alone, without root, and asks no marketplace.

It never repairs, because putting something back changes the machine, and that needs your yes. [Status, repair and alerts](status.md) has the steps, what each one stops, and how you are told.

## Setup: plan, then apply

Each marketplace, and the machine itself, has a **recipe**: a list of steps. A step can probe (read whether it is needed, without changing anything), apply (make the change and record it) and revert (undo the record).

`check` builds the plan and stops. `setup` builds it, asks, and applies it. `repair` re-applies the steps that marketplaces need and that no longer hold. `list`, `add` and `remove` do the same for [one marketplace](add-and-remove.md). `uninstall` runs the recorded steps' reverts in reverse order.

- **Only what was shown is applied.** Each step is probed again just before it runs. If the machine has changed, the run stops and shows the new plan. A dry run prints a digest of the plan, and `setup --plan <digest>` does that plan and no other.
- **Every applied step is recorded** before the next one starts, with enough to undo it.
- **A step that fails is taken back,** to how the machine was before that run. What an earlier run had set up stays. If the coordinator ran before and does not run any more, the output says so. One thing is not taken back: if the coordinator was started, and it cannot be told whether it stays up or whether the step did what it was to do, what was done stays and the output says so. The coordinator is looked at a second time before that, and if it is down then, the step is taken back after all. That coordinator may work and have given somebody a GPU, so it is not stopped on a guess. The next run goes on from there.
- **A key is there before the settings that name it,** and goes after them, so that the coordinator can start again at any moment. Settings that you edited are the exception at an uninstall: they stay, the key goes, and the service has stopped by then.
- **A run can be continued.** Each change is written down before it is made. After a failure or a reboot, running `setup` again picks up where it stopped.
- **A file that setup did not write is never replaced.** In Docker's configuration, one entry is added as text and the rest is left as it is.
- **What cannot be read is not guessed.** The step says so, and nothing is changed.
- **A step that cannot be undone says so in the plan.**
- **No marketplace gets a special case.** CDAQ's recipe is one recipe among the others. In the list, CDAQ is first, labelled as the sponsor, and marked at first until you unmark it. It has no other advantage.

## Keys

| Key | What it can do | Where it lives |
| --- | --- | --- |
| A watched marketplace's coordinator key | Read the machine and its rentals, and block and release. It cannot list, unlist or price. **Clore.ai has no such key:** [the one there](marketplaces/clore.md#the-key) can do everything that the API can, and setup asks for a yes to that. **Lium's can set prices,** because [no key there can only pause](marketplaces/lium.md#the-key), and setup asks for a yes to that too. | A file that only the coordinator's user or root can read. |
| A watched marketplace's setup key, only if you want hostmux to create or change a [listing](listing.md), in a build that can | Create or change the listing. | In memory until that run of `setup`, `add` or `list` ends. Never written to disk. Setup tells you to revoke it afterwards. |

A key is typed at a prompt that does not echo or into the [web page](web.md#your-keys), or read from a file or environment variable you name. It is never accepted as a command-line argument, because arguments are visible to other users and kept in the shell's history.

## What is stored, and where

hostmux has no database. It keeps plain files on the machine, under `/var/lib/hostmux`, which only its own user can enter: the current holds with the renters last seen and the steps of setup that no longer hold (`holds.json`), what is known of the blocks on Vast (`vast-blocks.json`), that hostmux hid the server on Clore.ai, with its listing as it was (`clore-block.json`), which pause on Lium is hostmux's (`lium-pause.json`), and, in a build with the feature `usage`, one small file per month of who held each GPU and when, with what a marketplace says that it earned if you turn that on ([Usage and earnings](usage.md)). Nothing is sent anywhere.

The record of setup's changes is apart from them, in `/var/lib/hostmux-setup/changes.json`, which only root can read or write. Root undoes what it says, so the coordinator's user may not be able to change it.

## How it is built

- **Rust, kept small.** One static binary, synchronous code, few dependencies, each one justified. Their source is in `vendor/`, so everything a release contains can be read in one place.
- **The coordinator is a service,** `hostmux run`, which the system starts and starts again if it stops. It runs as a user of its own, `hostmux`, who cannot log in. That user is in the group `docker`, because Docker is how the coordinator sees containers, and whoever is in that group can do on the machine what root can. So a fault in the coordinator is as serious as one in a program of root's. Its settings are in `/etc/hostmux/coordinator.json`, which setup writes. It tells you of trouble in the service's log, in `status`, and [through a command of yours](status.md#alerts) if you name one.
- **[The web page](web.md) is served by the tool itself,** on the machine's loopback address and nowhere else. The pages are made on the server from the same questions and the same plan as at a terminal, and the plan is applied by the same code. After setup, each command that the page begins is the command itself: the page shows what it prints and hands it your answers. What the browser needs is in the program: [htmx](https://htmx.org), one file that nobody edits, and a few lines of hostmux's own. Every form works without them. There is no build step for the front end.
- **Everything is tested without hardware.** Each adapter has a double that plays its marketplace's API, and a simulated machine plays Docker and the GPUs, so the whole hold-and-release cycle runs in CI. Real machines are used to measure a marketplace before its adapter is written, and to check a release.
- **A marketplace can be left out.** The adapters for [Vast](marketplaces/vast.md), [Clore.ai](marketplaces/clore.md) and [Lium](marketplaces/lium.md) and the network client they use are in a build only if they are asked for. Without them, and without [`upgrade`](upgrade.md), hostmux has no code that opens a connection to another machine.
