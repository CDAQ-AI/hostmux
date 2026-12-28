# Listing

How setup handles your listing on a marketplace, what it sends, and what `hostmux verify` tells you afterwards. Today that is [Vast](marketplaces/vast.md) alone.

**This was tested against a double of Vast, not against Vast itself.** Look at the listing in Vast's console after hostmux made one.

## Your choices

| Answer | What happens |
| --- | --- |
| `keep` | The listing that is there stays as it is. Setup stops if there is none |
| `create` | hostmux makes one with your values. Setup stops if there is one already with other values, and shows it |
| `change` | The listing that is there gets your values, and the old ones are lost. Setup stops if there is none. This answer is the only one that lets hostmux touch a listing that is there |
| `later` | You list the machine yourself, whenever you want. hostmux sends nothing |

At a terminal, setup reads first whether there is a listing, shows it, and asks only what fits. For `change` it asks for a typed `yes` that names the listing, besides the one to the plan.

## What you decide

There is no default for any of these, and hostmux suggests none. It does not read other hosts' offers and does not compare yours with them.

| In the answers | What it is |
| --- | --- |
| `prices`, by GPU model | What you are paid for one GPU-hour on demand, in dollars. What Vast asks a renter for it is Vast's to set |
| `end_date` | The offer ends as this day begins, at 00:00 UTC. Vast: ["Make sure to set an offer end date **before** listing your machine, or the offer will remain open indefinitely."](https://docs.vast.ai/host/hosting-overview) hostmux makes no listing without one |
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

1. The listing comes last, when the coordinator runs. It is not made while another marketplace's renter has a GPU here.
2. hostmux looks at the machine on Vast once more. If the listing is not the one in the plan any more, it sends nothing.
3. It sends the listing once.
4. It says that the listing is there only when Vast shows its price, minimum bid and end date as you gave them. The other values are not shown by Vast in a way that hostmux knows, so it cannot check them.

If no clear answer comes and Vast does not show the listing within 30 seconds, setup says so, exits with `1`, and does not send it again. Look in Vast's console, and run setup again: it looks first what is there, and sends the listing only if it is missing.

## The two keys

The coordinator's key [cannot list or price](marketplaces/vast.md#the-key), and the coordinator refuses one that can. So a listing needs a second key, `setup`, with `machine_write` and nothing else:

```json
{ "api": { "machine_write": {} } }
```

hostmux keeps it in memory for the one run and never writes it down. Revoke it afterwards, [in Vast's console under Keys](https://cloud.vast.ai/manage-keys/), and delete the file that you put it in. Setup reminds you, also when it fails. For `keep` and `later` it does not ask for this key.

## A build that lists nowhere

`--features vast` alone makes a build without the call that lists. With `create` or `change` it shows every value and where you enter it, asks for no `setup` key, and connects Vast as usual. `--features vast,vast-listing` makes one that lists. `hostmux check --json` says it: `lists` is `true` or `false` for each marketplace.

## Whether it can be rented

```sh
sudo hostmux verify
```

It asks each marketplace that setup connected, and changes nothing. Setup prints the same at its end.

| Exit status | Meaning |
| --- | --- |
| `0` | A renter can rent the machine on each of them, or all of its GPUs are taken: by renters there, or by a block for one elsewhere |
| `4` | Something is waited for. The output says what, and whose move it is: yours or the marketplace's. Also if no marketplace is connected, or the coordinator does not run |
| `1` | A marketplace could not be asked, or its answer does not say |
| `3` | This build cannot ask one of them |

With several of these at once, the exit status is `3` before `1`, and `1` before `4`.

`hostmux verify --json` prints one line: `status`, `problem`, `coordinator_runs`, and `marketplaces[]` with `state` (`ready`, `needs_attention`, `failed` or `not_in_this_build`), `says`, `listed`, `terms`, `waits[]` (`what` and `who`) and `notes`.

A new listing can take a while to be on offer. Then the move is Vast's, and you run `verify` again later. Whether Vast [verifies](https://docs.vast.ai/host/understanding-verification) the machine is Vast's own decision. `verify` repeats what Vast shows and does not wait for it.

## How it ends

hostmux never ends a listing and has no call for it. You end it [in Vast's console, under Machines](https://cloud.vast.ai/host/machines/). [Uninstalling](uninstall.md) names each listing that setup made, changed or kept.

## What this rests on

What Vast documents and what was only seen, on one machine with one GPU, is not the same. hostmux takes nothing for granted that is in neither column: it says that it cannot tell.

| What hostmux takes for true | Vast says it | Seen |
| --- | --- | --- |
| One call makes a listing and gives it new values, and needs `machine_write` | [Yes](https://docs.vast.ai/api-reference/machines/list-machine) | Making one |
| It answers with `success`, and with `extended` for the contracts that it extended | [Yes](https://docs.vast.ai/api-reference/machines/list-machine) | `success` |
| The price, the minimum bid and the end date show in the machine's own data | No | Yes |
| A listing that ended or was taken down shows no price and no end date | No | Yes, taken down |
| An error that Vast found shows in the machine's own data | [In the console](https://docs.vast.ai/host/hosting-overview) | No |
| Vast's software keeps the machine's number in `machine_num_id` | No | Yes |
