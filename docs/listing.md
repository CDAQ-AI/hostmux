# Listing

How setup handles your listing on a marketplace, what it sends, and what `hostmux verify` tells you afterwards. Today that is [Vast](marketplaces/vast.md) alone.

**This was tested against a double of Vast, not against Vast itself.** Look at the listing in Vast's console after hostmux made one.

## Your choices

| Answer | What happens |
| --- | --- |
| `keep` | The listing that is there stays as it is. Setup stops if there is none |
| `create` | hostmux makes one with your values. Setup stops if there is one already with other values, or with one that Vast does not show, and shows it |
| `change` | The listing that is there gets your values, and the old ones are lost. Setup stops if there is none. This answer is the only one that lets hostmux touch a listing that is there |
| `later` | You list the machine yourself, whenever you want. hostmux sends nothing |

At a terminal, setup reads first whether there is a listing, shows it, and asks only what fits. For `change` it asks for a typed `yes` that names the listing, besides the one to the plan.

**A listing without an end date is no obstacle.** One that was made in Vast's console may lack an end date or a minimum bid. Setup says that Vast does not show it, and you can keep or change the listing.

**With `create` or `change`, hostmux compares three values:** the price, the minimum bid and the end date. If Vast shows all three as you gave them, nothing is sent and hostmux asks for no `setup` key. The other six values stay as they are then, and hostmux cannot see what they are. Setup says so.

**Set `change` to `keep` in your answers file once it is done.** A file that still says `change` puts its values back at the next run, over whatever you changed in Vast's console since.

## What you decide

There is no default for any of these, and hostmux suggests none. It does not read other hosts' offers and does not compare yours with them.

| In the answers | What it is |
| --- | --- |
| `prices`, by GPU model | What you are paid for one GPU-hour on demand, in dollars. What Vast asks a renter for it is Vast's to set |
| `end_date` | The offer ends as this day begins, at 00:00 UTC. Vast: ["Make sure to set an offer end date **before** listing your machine, or the offer will remain open indefinitely."](https://docs.vast.ai/host/hosting-overview) hostmux makes none without one, and gives none new values without one |
| `minimum_bid` | The least that an interruptible renter bids for one GPU-hour, in dollars |

A listing on Vast has one price for all of the machine's GPUs. So hostmux makes none for a machine with several models. List it yourself and answer `keep`.

## What is sent

The plan shows every value under Vast's own name for it, with where it comes from. Nothing else is sent.

| Value | On Vast | Comes from |
| --- | --- | --- |
| `price_gpu` | Dollars for one GPU-hour on demand | You |
| `price_min_bid` | The least bid for one GPU-hour | You |
| `end_date` | When the offer ends, in seconds of Unix time | You |
| `price_disk` = 0.1 | Dollars for a GB of disk in a month | [Vast's default](https://docs.vast.ai/host/cli/list-machine) |
| `price_inetu` = 0, `price_inetd` = 0 | Dollars for a GB that a renter sends or receives | hostmux: nothing is charged beyond your price |
| `min_chunk` = 1 | The fewest GPUs that a renter can take | [Vast's default](https://docs.vast.ai/api-reference/machines/list-machine) |
| `credit_discount_max` = 0 | The largest discount for a renter who pays in advance | hostmux: your price stays what you gave. [Vast's default is 0.4](https://docs.vast.ai/host/cli/list-machine) |
| `vol_size` = 0 | GB of disk that are offered by themselves | hostmux: none. [Vast's default is half of the free disk](https://docs.vast.ai/host/cli/list-machine) |

You cannot give the last six another value here. If one does not suit you, list the machine in Vast's console and answer `keep`.

**If you `change` a listing, these six are sent too,** and Vast does not show hostmux what they were before. The plan shows the price, the minimum bid and the end date that are there now.

**New values can reach renters who are there.** Vast: ["To extend the current rental contracts for all clients on a given machine, change the offer end date to a later time with the same or lower pricing."](https://docs.vast.ai/host/hosting-overview) So a later end date can keep them, at their price, until then. Setup shows that sentence before a change. Afterwards it says how many contracts Vast extended.

## How it is sent

1. The listing comes last, when the coordinator runs.
2. hostmux looks at the machine on Vast once more. If the price, the minimum bid or the end date is not the one in the plan any more, it sends nothing.
3. It looks who holds a GPU here. While another marketplace's renter has one, it sends nothing: neither a new listing nor new values, which can open one that had ended. Someone can still get a GPU between this look and the request. Then the new listing offers it on Vast until the coordinator has blocked it there, after its next look.
4. It sends the listing once.
5. It says that the listing is there only when Vast shows its price, minimum bid and end date as you gave them. The other values are not shown by Vast in a way that hostmux knows, so it cannot check them.

If no clear answer comes and Vast does not show the listing within 30 seconds, setup says so, exits with `1`, and does not send it again. Look in Vast's console, and run setup again: it looks first what is there, and sends the listing only if Vast does not show it as you want it. If the first one shows only after that, the same values were sent twice, which gives the listing nothing new.

**What changes on Vast in the last moment is overwritten.** A moment lies between hostmux's last look and its request, and Vast's call takes no condition, so a change that you make in the console just then is lost.

**A machine number that you give decides which machine is listed.** Setup reads the number from Vast's software. If that is not here and you give `machine` yourself, hostmux can compare only the number of GPUs. Look at the number in the plan before you say yes.

## The two keys

The coordinator's key [cannot list or price](marketplaces/vast.md#the-key), and the coordinator refuses one that can. So a listing needs a second key, `setup`, with [`machine_write`](https://docs.vast.ai/api-reference/permissions) and nothing else:

```json
{ "api": { "machine_write": {} } }
```

hostmux keeps it in memory for the one run and never writes it down. Revoke it afterwards, [in Vast's console under Keys](https://cloud.vast.ai/manage-keys/), and delete the file that you put it in. Setup reminds you, also when it fails. As long as its record has a listing that it sent, a later run and `uninstall` remind you again, because they cannot know whether you did. For `keep` and `later` it does not ask for this key.

**Others could read the key's file?** Then hostmux does not take the key. Revoke it and make another one: closing the file does not undo that someone may have read it.

**hostmux does not notice what else the `setup` key can do.** It checks only that the key can list. Vast can [narrow a key](https://docs.vast.ai/api-reference/permissions) to one endpoint or to certain values, and such a key is made with [`vastai create api-key`](https://docs.vast.ai/cli/reference/create-api-key) or the API. hostmux was not tested with one: it may take a narrowed key for one that cannot list.

## A build that lists nowhere

`--features vast` alone makes a build without the call that lists. With `create` or `change` it shows every value and where you enter it, stops at a listing that is in the way, asks for no `setup` key, and connects Vast as usual. `--features vast,vast-listing` makes one that lists. `hostmux check --json` says it: `lists` is `true` or `false` for each marketplace.

## Whether it can be rented

```sh
sudo hostmux verify
```

It asks each marketplace that setup connected, and changes nothing. With `--rehearse` it first takes one free GPU and gives it back, to show [that sharing works](how-it-works.md#whether-sharing-works-here). Setup prints the same at its end.

| Exit status | Meaning |
| --- | --- |
| `0` | A renter can rent the machine on each of them, or all of its GPUs are taken: by renters there, or by a block for one elsewhere |
| `4` | Something is waited for. The output says what, and whose move it is: yours or the marketplace's. Also if no marketplace is connected, the coordinator does not run, the last rehearsal failed, or none could be made |
| `1` | A marketplace could not be asked, its answer does not say, or how the rehearsal went cannot be told |
| `3` | This build cannot ask one of them |

With several of these at once, the exit status is `3` before `1`, and `1` before `4`.

`hostmux verify --json` prints one line: `status`, `problem`, `coordinator_runs`, and `marketplaces[]` with `state` (`ready`, `needs_attention`, `failed` or `not_in_this_build`), `says`, `listed`, `terms`, `waits[]` (`what` and `who`) and `notes`. `sharing` has the `state` (`not_yet_proven`, `proven` or `failed`), `since` and, once it is proven, `shown_by` (`hold` or `rehearsal`), and `rehearsal_left_a_hold` says whether one that was cut off still holds a GPU. After `--rehearse`, `rehearsal` has its `state` (`passed`, `deferred`, `failed` or `unclear`), `says`, and `marketplaces[]` with `listed`, `gone_after_s` and `back_after_s`. What it does meanwhile goes to the error stream.

It needs your attention too if Vast counts another number of GPUs than the driver here, or none, and if your own instances on the machine have every GPU that is left.

**Do not run `verify` in a loop.** It asks Vast for the same lists and searches as the coordinator, whose blocks need them. Vast refuses requests that come too soon after one another, and then the coordinator may have to wait as well.

A new listing can take a while to be on offer. Then the move is Vast's, and you run `verify` again later. Whether Vast [verifies](https://docs.vast.ai/host/understanding-verification) the machine is Vast's own decision. `verify` repeats what Vast shows and does not wait for it.

## How it ends

hostmux never ends a listing and has no call for it. You end it [in Vast's console, under Machines](https://cloud.vast.ai/host/machines/). [Uninstalling](uninstall.md) names each listing that setup made, changed or kept.

## What this rests on

What Vast documents and what was only seen, on one machine with one GPU, is not the same. hostmux takes nothing for granted that is in neither column: it says that it cannot tell.

| What hostmux takes for true | Vast says it | Seen |
| --- | --- | --- |
| One call makes a listing and gives it new values | [Yes](https://docs.vast.ai/api-reference/machines/list-machine) | Making one |
| That call needs `machine_write` | [Yes](https://docs.vast.ai/api-reference/permissions) | It is enough to make one |
| It answers with `success`, and with `extended` for the contracts that it extended | [Yes](https://docs.vast.ai/api-reference/machines/list-machine) | `success` |
| The price, the minimum bid and the end date show in the machine's own data | No | Yes |
| A listing that was taken down shows no price and no end date | No | Yes |
| A listing whose end date has passed takes no new renter | [Yes](https://docs.vast.ai/host/hosting-overview) | No |
| Whether it still counts as listed then: hostmux takes both | Its pages disagree. One says that the machine [is unlisted on that day](https://docs.vast.ai/host/cli/list-machine), and [another](https://docs.vast.ai/host/hosting-overview) reads as if it stayed listed | No |
| A listing can be without an end date, and stays open then | [Yes](https://docs.vast.ai/host/hosting-overview) | No. hostmux says that Vast shows none |
| An error that Vast found shows in the machine's own data | [In the console](https://docs.vast.ai/host/hosting-overview) | No |
| Vast's software keeps the machine's number in `machine_num_id` | No | Yes |
