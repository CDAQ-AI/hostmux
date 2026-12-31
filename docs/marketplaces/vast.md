# Vast

How hostmux works with [Vast](https://vast.ai), what it does on your account, and what it can cost you there.

**What is built:** the adapter, the part of the coordinator that watches Vast and blocks GPUs there. It is tested against a double of Vast's API, and what it assumes about Vast was measured on a real listed machine with one GPU. `hostmux setup` connects it, `hostmux verify` says whether the machine can be rented, and setup can make your [listing](../listing.md) in a build that can list. An earlier build also [ran against Vast itself](#what-was-seen-on-a-real-host), on one real host. All of it is left out of a build unless it is asked for, with `--features vast`, and the call that lists with `--features vast,vast-listing`.

hostmux is not affiliated with or endorsed by Vast.

## What it does

Vast knows nothing about hostmux. The coordinator watches it from your machine.

- **It sees renters** in the list of contracts that Vast keeps for your machine, a few seconds after they rent. It also looks at which of Vast's containers still run. A GPU whose renter has left is given to nobody before their container has ended, which takes some 20 seconds.
- **It blocks GPUs by renting them to you.** Vast lets a host rent their own machine, and says that this is [not billed](https://docs.vast.ai/host/using-your-own-machine). While another marketplace's renter has a GPU, hostmux keeps such a rental on every GPU of the machine that nobody rents on Vast. Vast chooses which GPUs a rental gets, so blocking a single one is not possible.
- **It proves each block before anyone gets a GPU.** Vast shows only after some seconds whom a new rental paused. So a block counts for nothing until two looks, both at least 12 seconds later, show that it paused nobody whom it was to leave alone. The blocks and the renters who run must also have exactly the machine's GPUs, so that Vast has none left. The first hold therefore takes 15 to 40 seconds, and one under a block that is there already takes a few. What is known of a block is written to `vast-blocks.json` before it is asked for, and again before it counts.
- **It looks at the renters once more right before it makes a block.** One who had stopped and runs again by then is seen, and hostmux starts over with what that look shows. If the look fails, no block is made, unless a GPU that someone has is on offer.
- **It covers a GPU that someone has before anything else.** If such a GPU is on offer, because its block was taken away for example, hostmux blocks it first, even while something about another block is still open, and with less disk than was asked for if there is no more. Until it is covered, a block that landed on a renter's GPU stays too, because Vast could otherwise put the next one there again. Then the wrong one goes.
- **It takes a wrong block back.** If a renter may have been paused by mistake, the block is destroyed, and Vast resumes the renter. If Vast refuses that or does not answer, hostmux tries again until it is done, also after a restart. Nothing is granted on such a block. A renter with several GPUs may stand still because of two blocks, or because of a block and another renter. When one of the two has gone and they still do not run, hostmux holds the block that is left to it as well. If the renter does run again, hostmux makes no block beside an interruptible renter for ten minutes.
- **It never takes a block away on a suspicion while someone may have one of its GPUs.** Two renters on one GPU are worse than one who is paused. If hostmux has lost what it knew of a block, and a renter has stopped whom the block may have paused, the block stays, no new hold is granted, and the service's log and `status` name the contract. That ends by itself when the block's GPUs are free, when the renter runs again, or when Docker shows that they were never on the same GPU. A renter whom Vast's list leaves out for a while is not forgotten, and a new start of hostmux forgets nobody either.
- **It counts both where Docker and Vast disagree.** If Docker leaves out a GPU that Vast names for a renter, all that either of them names count as rented, no new hold is granted, and the log and `status` name the contract. All other renters are still seen. GPUs that Docker names on top of Vast's are not counted, because many images ask Docker for every GPU of the machine.
- **It does not take one odd answer for the truth.** A block that is missing from Vast's list, or shown as stopped, is looked at again for 12 seconds before anything follows from it. Only `stopped` says that a block has no GPU. In any other state, such as `offline`, it stays while someone may have one of its GPUs, and the log and `status` say so.
- **It does not keep trying in vain.** If a block cannot be made, the next try waits 10 seconds, then longer, up to two minutes, unless something changes on Vast.
- **It removes the block** when no other marketplace has a GPU any more. After a crash, the next start removes blocks that nothing needs. [`hostmux remove vast`](../add-and-remove.md#remove) removes them too, only while Vast does not list the machine.

A block is an instance in your Vast account with the label `hostmux-` and your machine's number. It runs `sleep` in a small public image and keeps the disk that the other marketplace's renter was promised. Do not stop or destroy it yourself: the GPUs would be on offer again until hostmux notices.

If Vast's own software is missing, setup can [run Vast's installer](../installers.md#vasts-software), after a yes for that alone. After it Vast's self-test [lists the machine for a time and ends the listing](../installers.md#vasts-self-test-lists-your-machine), which is not hostmux's doing.

## What it never does

- The coordinator never lists, unlists or prices a machine, and grants nothing with a key that could. Only `setup`, `add` and `list` can list, with another key, and only [what its plan showed](../listing.md).
- Nothing in hostmux takes a listing down.
- It never touches an instance without its label, or another machine of your account. It destroys only what Vast lists on this machine with that label at that moment. A number in hostmux's own file is not enough.
- It never displaces an on-demand renter. It displaces an interruptible one only if you turn on [that priority](../how-it-works.md#priority-between-renters), and only by an on-demand rental of your own, which makes Vast pause the interruptible one.
- It never makes an interruptible bid, and never rents a machine that is not yours.

These are all the calls that the coordinator, setup, `verify`, `list`, `add`, `remove` and `uninstall` make, but for the listing's own and the one for earnings below. A test compares this table with the code. Another one looks for addresses in all of the source, and fails if one is written anywhere but in the file that makes these requests and in the list of the marketplaces that hostmux can reach. That catches a slip, and not someone who hides an address on purpose.

<!-- calls:start -->
| Call | What for |
| --- | --- |
| `GET /api/v0/machines/{machine}/` | Whether this machine is listed, and how many GPUs Vast counts on it |
| `GET /api/v0/machines/{machine}/contracts/` | Its renters, running and stored, and the GPUs of each |
| `GET /api/v1/instances/` | Your own instances, to find hostmux's blocks |
| `POST /api/v0/bundles/` | The offers of this machine, to make a block from |
| `PUT /api/v0/asks/{offer}/` | Make a block: rent this machine to yourself, unbilled |
| `DELETE /api/v0/instances/{instance}/` | Remove a block |
| `PUT /api/v0/machines/0/minbid/` | Check that the key cannot list or price |
| `DELETE /api/v0/instances/0/` | Check that the key can make and remove a block |
<!-- calls:end -->

Vast answers the first two with a redirect unless they end in a slash. hostmux follows no redirect, because your key would go with it. If Vast moves an address, hostmux says so and that it needs a newer version.

`setup`, `add` and `list` make one more, in a build that can list, with the [setup key](../listing.md#the-two-keys) and after your yes. The call that sets a price for machine 0 is sent with that key too, to see that it can list.

<!-- listing-calls:start -->
| Call | What for |
| --- | --- |
| `PUT /api/v0/machines/create_asks/` | Make this machine's listing, or give it new values |
<!-- listing-calls:end -->

A build with the feature `usage` can make one more, and does only once you have [turned earnings on](#earnings):

<!-- earnings-calls:start -->
| Call | What for |
| --- | --- |
| `GET /api/v0/users/me/machine-earnings` | What this machine earned on each day, and the account's balance |
<!-- earnings-calls:end -->

Setup, and `check` with answers, also fetch Vast's installer if Vast's software is missing, or its installer did not end well. That is no call of the API, and no key goes with it:

<!-- installer:start -->
| Address | What for |
| --- | --- |
| `https://console.vast.ai/install` | Vast's installer, which Vast sends on to its store |
| `https://s3.amazonaws.com/public.vast.ai/` | That store. hostmux follows no other redirect |
<!-- installer:end -->

**Two of the first table's, the price for machine 0 and the removal of instance 0, are writes that are meant to find nothing to change.** Vast does not show what a key may do, but it says so when it refuses. So the coordinator sends each of these once when it starts, and does not send it again until the next start. A run of `setup`, or of `check` with answers or a key that setup wrote, sends each once as well. There is one exception. If Vast answers that the request came too soon (429), it did not look at it, and hostmux sends it again after the wait that Vast names, four times in all at the most:

1. `PUT /api/v0/machines/0/minbid/` is the call that sets a price, for machine 0, which Vast does not have. Its body is `{}`, so it names no price either. A key without `machine_write` is refused for that reason (401), and that is the answer hostmux wants. Vast tells a key that has it that there is no such machine (422).
2. `DELETE /api/v0/instances/0/` destroys instance 0, which does not exist either. A key with `instance_write` is told so (404), and one without it is refused (401). The call is left out if the first answer already rules the key out.

Any other answer, or none, does not say what the key may do. Then hostmux does not take the key, and says so: start the coordinator again, which asks once more, or make a new key as below. Until then it grants nothing. It still sees Vast's renters, and nobody else gets their GPUs. It still looks after the blocks that are there, so a renter whom one of them paused is resumed. It also still makes blocks for GPUs that someone already has, with a key that can price as well, because the GPU would be rented twice otherwise.

Vast wants a pause between two requests of one kind. hostmux keeps the pause that a refusal (429) names, in either of the forms that Vast uses, and goes back to its usual pace after ten minutes. If Vast names a long wait, hostmux sends nothing of that kind until it is over, up to an hour. What needs such a request is refused meanwhile. If that keeps hostmux from blocking a GPU that someone has, the GPU stays on offer until the wait is over, and a second renter can get it. If the wait is for searches or for making blocks, the service's log names the GPU and the wait. If it is for a list of renters or instances, the log says only that there is no time to ask Vast. A request to make or remove a block that came too soon is never just sent again: hostmux looks at the renters and the blocks once more before it.

## The key

The coordinator needs a key of its own, with these permissions and no others:

```json
{ "api": { "machine_read": {}, "instance_read": {}, "instance_write": {}, "misc": {} } }
```

Without `machine_write` it cannot list, unlist or price. Vast's web page [only creates keys with full access](https://docs.vast.ai/cli/permissions), so a key like this is made with Vast's command-line tool.

hostmux checks the key when it starts. If `machine_read` or `instance_write` is missing, or `machine_write` is there, it grants no holds and says so until it is started again with another key. It notices no other permission that is too many. It was not tested with a key that is [narrowed](https://docs.vast.ai/api-reference/permissions) to one endpoint or to certain values, and may take such a key for one that cannot price. Vast does not refuse a key that lacks `instance_read` or `misc`, but shows it less, so a missing one of those is noticed only when a block cannot be confirmed.

The key can still rent machines and destroy instances on your account, because Vast has no narrower permission for blocks, and it can read your account's page. Treat it like a password. It lives in a file that belongs to the user that the coordinator runs as, `hostmux`, and that nobody else can read (`chmod 600`). hostmux sends it to `console.vast.ai` and nowhere else. It is never logged.

hostmux connects to Vast directly. It cannot use a proxy, so a host that reaches the internet only through one cannot use this adapter.

## Earnings

[`hostmux usage`](../usage.md) can show what this machine earned on Vast. A release does not have it yet. It is off until you run `sudo hostmux usage earnings on vast`, and the key needs one more permission for it, `billing_read`. Vast describes it as ["Viewing invoices and earnings"](https://docs.vast.ai/api-reference/permissions), so with it the key can read your invoices too. A key without it goes on working for everything else.

```json
{ "api": { "machine_read": {}, "instance_read": {}, "instance_write": {}, "misc": {}, "billing_read": {} } }
```

A key cannot be changed in place here: remove `/etc/hostmux/vast.key` and run `sudo hostmux setup` again with the new one.

- hostmux asks [Vast's own report](https://docs.vast.ai/api-reference/billing/show-earnings) for this machine's days, at most once an hour. Nothing is estimated.
- The same answer has your account's name, address and tax details. hostmux does not read them out of it, so they are neither kept nor shown nor logged.
- An answer that is about another machine too, or whose days do not add up to what it says of this machine to within a cent for each day, is not used.
- Vast's documents do not say whether its fee is taken off these figures, so `usage` says that it is not known. The balance is the whole account's, and not this machine's alone.
- Payouts are only in Vast's console. Vast's page on [payment](https://docs.vast.ai/host/payment) says how it pays: it makes an invoice each Friday once your account has at least 20 USD, and pays it on the Friday after that through Wise, PayPal or Stripe. What is less waits for the next Friday.
- This was built from Vast's documents and tested against a double of Vast. It has not yet asked Vast itself.

## What it can cost you

Read these before you share a machine that is listed on Vast. Setup shows them, and asks for a yes to each that has an id. [Risks](../risks.md) has their ids.

- **Verification.** Vast says: ["Dedicated machines only. Any personal workload, such as mining, gaming, running your own jobs, or using the machine as a desktop, will automatically fail verification."](https://docs.vast.ai/host/verification-stages) Another marketplace's renter may count as that. hostmux does not hide them from Vast.
- **Reliability.** Vast lowers a machine's score [when "there is a client instance that does not want to start"](https://docs.vast.ai/host/hosting-overview).
- **Your own work there.** Vast does not say which GPUs your own instances have. While one that is not hostmux's runs on this machine, a [default job](https://docs.vast.ai/host/using-your-own-machine) included, hostmux grants no hold that needs a block.
- **Disk.** Vast cannot add disk to a rental that is there. The first block takes the disk of its hold once for each free GPU, if there is that much, and leaves 10 GB for each GPU that it did not get. A later hold that needs more is refused until the block is gone.
- **A machine that you unlist.** With no renter's contract left on it, running or stored, Vast can rent nothing there, and hostmux grants holds without a block. While a renter still has one, no hold is granted, because no block can be made.
- **A block that is made in vain.** For the seconds until a wrong block is undone, the interruptible renter it paused stands still.
- **Large accounts.** Vast lists 25 instances at a time and wants a pause between requests. With some hundred instances in the account, their list may take too long. Then no block is made and the hold is refused, with that reason.
- **A renter who is paused late.** hostmux takes it that Vast shows a pause within 12 seconds of the block that caused it. If Vast ever takes longer, the block may have been found good by then. Then the renter stays paused until the hold behind it ends, and hostmux does not notice. The GPU that was granted may also still be on offer at Vast, because the block is on the renter's GPU instead. hostmux blocks it at the look that shows the pause, and until then someone on Vast can rent it.
- **A renter who starts again at the last moment.** Someone who had stopped their interruptible rental can start it again between hostmux's last look and the block. The block then pauses them, and to hostmux it looks as if they had never started. Nobody is told, and they wait until the block goes. The same can happen if they start again and another renter pauses them, both between two looks. The last look comes right before the block, so this takes a start within that moment, or one that Vast does not show yet.
- **Many small offers.** Where Vast offers the free GPUs in several parts, each needs a rental of its own. If Vast answers so slowly that they cannot all be made and proved in one go, none is made, and the request is refused with that reason. While a hold stands, the parts are made over several looks instead.
- **A renter who stops and starts.** hostmux cannot tell a renter who stops their own interruptible rental from one whom a block paused, until some seconds later. One who does so again and again can keep new holds refused for as long as they go on. Nothing that is held is lost by it.
- **A renter who stopped just before another one took their GPU.** hostmux knows that a renter stopped by themselves if it saw them stand still for 12 seconds with their GPUs idle and no block on the machine, and no list has shown them running since. Otherwise it cannot tell, once that other renter leaves, whether its block is what keeps the first one from running. If the block may have a GPU that someone has, new holds are refused until that GPU is free or the first renter runs again or leaves.
- **A renter who presses start while someone else has their GPU.** Vast can go on showing them as stopped, and hostmux cannot see that they want to run. If they had stopped by themselves before, a block may then keep them from running once the other renter leaves. Nobody is told, and they wait until the block goes. The same can happen to a renter whom a block paused, if Vast takes longer than 12 seconds to start them again and another renter gets their GPU first.
- **Requests for a block that Vast does not answer.** After two of them within some minutes, hostmux can no longer tell whom a new block paused. It then refuses new holds for some minutes after Vast answers again. If a renter stands still at that time, that can last until the hold that has the block ends, or that renter runs again or leaves. Nothing that is held is lost by it.
- **A renter whom Vast's list did not show in time.** If no list showed an interruptible renter as running before a block, or the lists left them out for more than ten minutes, hostmux does not know that they ran. The block may then pause them without anybody being told, and they wait until it goes.
- **A block whose label you change as it goes.** Before hostmux destroys a block it looks at the list. For the second and later ones of several that go at once, that look can be some seconds older if Vast wants long pauses. If you take the label off in those seconds, the block may be destroyed all the same.
- **A block that Vast does not list.** If Vast makes a block and never shows it, hostmux cannot tell that the number is its own and does not destroy it. The service's log names the instance. Open **Instances** in Vast's console, look for that number, and destroy it there if its label begins with `hostmux-`. Also check that the key has `instance_read`. New holds are refused meanwhile. After five minutes and ten lists without it, hostmux gives the block up and says so in the log, unless its container runs on this machine. If a renter stands still whom the block may have paused, the log names their contract, and hostmux does nothing more for them. If the block is there after all, they wait until you destroy it. If a GPU that someone has is on offer, hostmux does not wait that long and makes another block after some seconds. After three in a row that were never listed it makes no more until it gives one of them up. The log says so, because the GPU stays on offer until then and a second renter can get it.
- **A lost or old `vast-blocks.json`.** If it is lost, damaged or about another machine, every block is looked at anew. The service's log says so once if there was a file and it could not be used. If hostmux is also started again before Vast lists a block that it just made, a renter whom that block paused may look as if they had stopped before. They would then wait, without anybody being told, until the block goes. Do not put an old copy back. hostmux never opens a GPU that someone has because of one, but an old copy can say of a renter that they had stopped before a block that in fact paused them. They would then wait until the block goes. The same can happen if the file can be neither written nor removed while a GPU that someone has is being covered, and hostmux is started again.
- **Blocks that someone else takes away.** If you or a tool of yours destroys a block, its GPU is on offer until the next look has blocked it again, which takes some seconds, and longer if Vast is slow or puts the new block on a renter's GPU first.
- **The seconds between two marketplaces.** A renter can take a GPU on Vast at the moment hostmux asks for the block. Then the renter keeps it, and the hold is refused.

## What was seen on a real host

The tests of this repository run against a double of Vast. An earlier build also ran against Vast itself, on one real host with one GPU. The renters came from a second account of the host's own. While the machine was listed it was a build with the call that lists, which a release leaves out.

What was seen there:

- `hostmux list` made a listing, sent nothing for the same values again, changed the price for disk while a renter had the GPU, and gave the listing a later end date while nobody was there. It changed no price for the GPU and no minimum bid.
- A rehearsal blocked the GPU, saw it leave Vast's offers, ended the block and saw the GPU come back.
- A hold and its block stayed the same through the kill of the rehearsal that had asked for them, through an upgrade of hostmux and through a crash of the coordinator. The next rehearsal ended both.
- An interruptible renter and an on-demand renter were each seen as what they were, and were seen to leave. A rehearsal was put off while a renter had the GPU.
- A renter whose contract ended later than the listing stayed past the listing's end. hostmux went on seeing them, and `verify` said that the offer had ended.

What was not seen there:

- A machine with several GPUs.
- A second marketplace. Every hold was one of hostmux's own rehearsals.
- A renter who is displaced, or whom a block pauses.
- A restart of the machine.

## The settings

Setup writes these. They are here so that you can read them. Vast is an entry of `watched` in `/etc/hostmux/coordinator.json`:

```json
{ "marketplace": "vast", "machine": 1234, "key_file": "/etc/hostmux/vast.key" }
```

`machine` is Vast's number for this machine. Setup reads it from the file in which Vast's software keeps it, and asks you if there is none. **Check it if you give it yourself.** With the number of another machine of your account, hostmux would block GPUs there and watch the wrong renters. It says so when the GPU counts differ, or when a block's container has not come to this machine after five minutes, but by then it has rented on the other one. While a container is missing, no new hold is granted, and the renters are still watched. After you correct the number, blocks may be left on the other machine. hostmux does not remove them, because they are not on this one. The service's log says so: in Vast's console, under **Instances**, destroy those whose label is `hostmux-` and the old number. `key_file` is the absolute path of the file with the key, and that file holds nothing else. If you put the key itself there by mistake, hostmux does not start, and does not repeat what is there. It also names only the field, and not the path, if `state_directory` or `socket` cannot be used.
