# Lium

How hostmux works with [Lium](https://lium.io), what it does on your account, and what it can cost you there.

**What is built:** the adapter, which is the part of the coordinator that watches Lium and pauses your node there, and the steps of `setup`, `list`, `add`, `remove` and `verify` for it. It was built from [Lium's documents](https://docs.lium.io/providers/portal/provider-api) as they were on 1 January 2027, and is tested against a double of its API. **It has not yet run against Lium itself.** [What Lium does not say](#what-lium-does-not-say) lists what hostmux could not know, and what it does instead. All of it is left out of a build unless it is asked for, with `--features lium`. A release is made without it, and shows Lium as coming soon.

hostmux is not affiliated with or endorsed by Lium.

## Lium's rule on who may use the GPUs

Read this before anything else. Lium's [requirements for a node](https://docs.lium.io/providers/nodes/quickstart#requirements) say:

> **GPU use:** only Lium and its renters may use the node's GPUs. Anything else on the GPU fails the check, and a failing node is not paid.

> **Sharing a machine with another platform:** give Lium its own VM with its GPUs passed through, and keep the same GPUs on every VM restart. On one operating system the node uses every GPU it shows, so the other platform's GPUs cannot stay on the same OS.

**Sharing the GPUs of one system between Lium and another marketplace breaks this rule as it is written.** That is what hostmux does if you connect Lium beside another one. The rule makes no exception for a node that is paused, and Lium does not say whether one is meant.

- **What Lium's checks look for:** a process on a GPU that is not its renters', GPU memory in use that no process accounts for, and load on a GPU outside a rental. Lium [names them](https://docs.lium.io/providers/troubleshooting) `GPU_FOREIGN_PROCESS`, `GPU_VRAM_HELD`, `GPU_USAGE_OUTSIDE_TENANT` and `GPU_USAGE_HIGH`. The [published code](https://github.com/Datura-ai/lium-io/blob/46df7a305b3be27dff1339d086ecf1ec72b422b2/neurons/validators/src/services/task/checks/gpu_usage.py) of its checks says that it looks for other marketplaces.
- **What it can cost:** the node's score, which that code sets to 0 for a check that fails so, its pay, and its place on Lium.
- **hostmux never hides another rental, process, container or marketplace from Lium's checks, and never times anything to avoid one.** It renames nothing, stops nothing and delays nothing because of a check. What the checks look for, they find.

[Lium's terms](https://lium.io/terms), in force since 29 December 2026, have these two sentences:

> Documentation at docs.lium.io describes how the Service works and forms part of these Terms.

> We may suspend or close an account, stop pods or remove nodes if you break these Terms, if the law or a payment provider requires it, if we suspect fraud or abuse, or if we stop offering the Service.

Setup shows this risk and connects nothing without a typed `yes` to it. Whether you want to do this is for you to settle with Lium.

### The way that Lium allows

Lium allows another platform on the same machine if Lium has a virtual machine of its own, with GPUs passed through to it that stay the same. That splits the machine for good: some GPUs are always Lium's, and the others never are.

**hostmux has no part in that split.** It makes no virtual machine and moves no GPU into one. If you make one, hostmux on the host sees only the GPUs that are left to the host, and shares those between your other marketplaces. Do not connect Lium to hostmux then. There is nothing to share with it.

## What it does

Lium knows nothing about hostmux. The coordinator watches it from your machine.

- **It sees renters** in what Lium says of your node and in Lium's list of the rentals there, which name the GPUs. Everything that either one says counts. If the two do not agree, or name a GPU that this machine does not have, a renter can have any GPU, and no other marketplace gets one. A rental in any state counts, also a stopped one.
- **It never looks into a renter's container.** It reads the names of the containers on the machine and which GPUs they were given. A container of Lium's that no rental explains keeps its GPUs from everybody.
- **It asks every three minutes while nothing depends on it,** and else every 20 seconds: see [How often it asks](#how-often-it-asks).
- **It blocks by pausing new rentals.** While another marketplace's renter has a GPU, nobody new can rent your node. Lium pauses a whole node and no single GPU. ["The current rental keeps running"](https://docs.lium.io/providers/portal/managing-nodes#pausing-new-rentals), and a pause has no time limit.
- **It proves the pause before anyone gets a GPU.** Lium has to show the pause, and the node as off the market, for 12 seconds. Then hostmux reads the renters once more. A hold therefore takes some 15 seconds if the node is on offer.
- **It resumes the node** when no other marketplace has a GPU any more, and only from a pause of its own. Lium gives each pause an ID and says whether hostmux's request made it. hostmux writes that ID down in `lium-pause.json`, and asks Lium to lift that pause and no other. Lium refuses that for any other one. An answer that does not show the pause is not taken for its end, because it can be behind: hostmux keeps the ID until Lium has said of that very pause that it is over.
- **A pause that it lifted proves nothing any more.** hostmux keeps the IDs of the last 32, also over a restart. An answer that shows one of them again is an older one. Nobody gets a GPU on it, and you are not told that the pause is yours.
- **A pause of yours or of Lium's stays.** hostmux tells you once, and gives the GPUs to others meanwhile if nobody rents the node.

**If the answer to hostmux's own request is lost,** it cannot tell whether a pause that shows is its own or yours. It leaves it there and tells you to resume the node yourself. It says the same of a pause that comes later, until Lium has shown the node without one four minutes after that request.

### Do not click Resume while somebody has a GPU

**Do not click Resume New Rentals on Lium while another marketplace's renter has a GPU of this machine.** `hostmux status` says who has one. From your click on, anybody on Lium can rent the node, and so the GPU that the other renter uses. hostmux does not learn of the click until it asks Lium again, which can take 20 seconds, and then needs some more to pause the node anew. Whoever rented it in between stays, because hostmux ends nobody's rental, and then two renters have one GPU.

A pause that hostmux knows to be its own needs no click while hostmux runs: it resumes the node itself once nobody else has a GPU any more. For any other pause, wait until then too.

### How often it asks

Each time is two reads: the node, and the rentals on it. Lium calls its reads ["fine to poll every few minutes"](https://docs.lium.io/providers/portal/provider-api) and names no limit for these two.

| When | How often |
| --- | --- |
| The node is on offer, not paused and not rented, nobody needs it paused, and Lium is the only marketplace that hostmux watches | Every 3 minutes |
| Any other state: paused, rented, being checked, offline, a key that does not count, or another watched marketplace beside it | Every 20 seconds |
| Somebody asks hostmux for a GPU or gives one back, a pause begins or ends, or a container of Lium's comes or goes | At once, whatever was said before |

- **Every 20 seconds is more often than Lium's "every few minutes".** Beside another watched marketplace that is the time in which a renter on each can get the same GPU. While the node is paused, it is the time until hostmux sees that somebody lifted the pause, and [somebody else can get a GPU](#do-not-click-resume-while-somebody-has-a-gpu) in it.
- **For each hold Lium is asked anew** before the request is written down and again before the GPU is given, and for each release before the blocks go. With the pause and its proof, a hold on an idle node takes some five times, one more on a paused node three, a release three or four, and a request that is refused right away one. So whoever asks hostmux for a GPU again and again has it ask Lium as often. hostmux does not hold them up. It does wait if Lium answers 429, and gives nobody a GPU meanwhile, for two minutes at the most.
- **A hold that waits for somebody to go asks no more often than the table says,** and once more when they have gone. Only a build with the option to displace a renter has such holds.
- **An answer is kept only if Lium said the same twice,** 5 seconds apart or more. What is new is asked for again at the next look. So one answer that leaves a renter out gives their GPU to nobody, and no kept answer grants a hold.
- **In the 3 minutes,** `status` and the record of [usage](../usage.md) can show a renter late, if their container does not show on the machine. Whoever asks for the GPU meanwhile is refused all the same.
- **If Lium asks hostmux to wait,** it waits, two minutes at the most, and gives no GPU to anybody meanwhile.

### Lium's own job on an idle node

Lium runs [a Default Job](https://docs.lium.io/providers/portal/default-jobs) on a node that nobody rents, and that job uses the GPUs. This matters for sharing:

- **A marketplace that asks hostmux first is refused a GPU on which the job runs,** because something uses that GPU. hostmux does not pause the node for such a request, and ends no container of Lium's.
- **If a marketplace that is watched has a renter already,** hostmux pauses the node. The job then stops "within about five minutes", and until then it uses the GPU beside that renter.
- **To share an idle node with a marketplace that asks,** set the node's job to **Miner Empty Job** in the portal, under **Default Jobs**. It "runs a no-op container in place of Lium's idle jobs. The node stays rentable but earns no unrented incentive."
- **Even then the first three hours are refused.** Nothing in Lium's answers, and nothing in the container that hostmux reads, says which job it is. A Default Job can fetch a model first, for which Lium's page gives one of them 2 hours, and it computes only then. So hostmux takes a container of such a job for an empty one once it has been there for three hours and the GPUs are idle.
- **That begins anew each time,** because the job's container does: after each hold or other pause, after each rental, and after hostmux itself was started again. **So after each of them a marketplace that asks gets no GPU here for three hours,** while the node stays on offer on Lium. A job of your own that Lium runs counts the same.

## What it never does

- It never registers a node, moves or removes one, ends a rental, or sets a job.
- It never stakes, pays or withdraws anything, and does not read the addresses that Lium pays to.
- It never displaces a renter, also not one on a Spot node.
- It never stops or removes a container. Lium: "Do not stop or remove `pod_*` or `filler_*` containers yourself."
- It changes a price only in `setup`, `add` and `list`, to the one that you typed.

These are all the calls that hostmux makes to Lium. A test compares this table with the code, and another one fails if an address is written anywhere but in the file that makes these requests and in the list of the marketplaces that hostmux can reach.

<!-- calls:start -->
| Call | What for |
| --- | --- |
| `GET /executors/{node}` | This node: whether it is paused and by which pause, who rents it, its GPUs and its price |
| `GET /executors/{node}/pods` | The rentals on this node, with their GPUs |
| `POST /executors/{node}/new-rentals/pause` | Pause new rentals on this node |
| `DELETE /executors/{node}/new-rentals/pause?pause_id={pause}` | Lift that pause, and no other one |
| `POST /executors/{node}/update-price` | Only in `hostmux setup`, `add` and `list`: give this node the price that you typed |
| `GET https://lium.io/api/machines` | Only in `hostmux setup`, `add` and `list`, and without your key: the prices that Lium takes for each GPU model |
| `GET /provider-ledger/nodes/daily?from={day}&to={day}` | Only with `hostmux usage --earnings`: what each node earned on each day |
| `GET /provider-ledger/daily?from={day}&to={day}` | Only with `hostmux usage --earnings`: the payments to your account |
<!-- calls:end -->

Paths without an address are at `https://provider-api.lium.io`. hostmux follows no redirect, because your key would go with it. What Lium answers is not repeated in a message, but for its short name of an error.

## Connecting it

1. Put the machine on Lium as [Lium's page](https://docs.lium.io/providers/nodes/quickstart) says: in the portal, under **Nodes**, with **Add Node**. hostmux does not do it. Lium's installer registers the node in the same run and puts it on offer, and hostmux registers nothing.
2. Wait until Lium has checked the node. Only then does it name the GPUs, by which hostmux knows that it is this machine.
3. Find the node ID. It is at the end of the address of the node's own page in [the portal](https://provider.lium.io/nodes).
4. Make [the key](#the-key).
5. Run `sudo hostmux setup`, or `sudo hostmux add lium` on a machine that is set up.

| Step | What it does |
| --- | --- |
| `lium-machine` | Looks which node you named. It changes nothing. It also stops a run that would leave the coordinator without Lium, or with another node, while it may have that one paused |
| `lium-key` | Asks Lium for the node with the coordinator's key. It refuses a key that is not the node's owner's, and a node whose GPUs are not exactly the ones of this machine. Then it writes the key to `/etc/hostmux/lium.key` |
| `lium-listing` | Changes or keeps [your price](#your-price). It comes last, and cannot be undone |

If another marketplace is watched too, setup asks for [one more yes](../risks.md#two-watched). Two that do not ask hostmux first can both rent a GPU in the same seconds.

In the answers file:

```yaml
  lium:
    listing: keep
    machine: 0a1b2c3d-0000-4000-8000-000000000001
    keys:
      coordinator:
        file: /root/lium-key      # lpk_...@2027-03-31
```

## The key

Make it in the portal, under [Settings](https://provider.lium.io/settings), with the scopes `read` and `price` and no other.

**No key can only pause.** The scope `price` is the least that can, and it ["opens nothing else: no node changes, payouts or account settings"](https://docs.lium.io/providers/portal/provider-api). But it can change the price of each of your nodes. Lium also names the scope `node` for a pause. That one can add, move and remove nodes, so do not tick it. With the scope `read`, whoever has the key can read your earnings and the addresses that Lium pays to.

**It ends.** Lium ends a key after 90 days, or after as many as you choose under **Expires after**, 365 at most. In no answer that a key gets does it say when that is. So you give hostmux the last day with the key, as in `lpk_...@2027-03-31`. The day is kept in the key's file, and is counted in UTC. If you give one that has passed, hostmux says that the key has ended, and goes on for as long as Lium takes the key.

- hostmux tells you 14, 7, 3 and 1 days before, on the last day, and after it. `verify` says it all along from 14 days before.
- **From the end on, no GPU goes to anybody, on any marketplace,** because hostmux could not pause the node. It still reads who rents the node, which Lium shows to everybody, and keeps the others off that renter's GPUs. A node that it had paused stays paused.
- A new password or e-mail address, or **Log out everywhere**, ends the key too.

For a new key, remove `/etc/hostmux/lium.key` and run `hostmux setup` with the new one.

The file belongs to the coordinator's user, `hostmux`, and nobody else can read it. hostmux sends the key to `provider-api.lium.io` and nowhere else. It is never logged. hostmux connects to Lium directly and cannot use a proxy.

**hostmux cannot see which scopes a key has.** One without `price` is found out at the first pause, which Lium then refuses. No GPU goes to anybody until you give it another.

## Your price

`keep`, `create`, `change` and `later` mean what they mean [everywhere](../listing.md#your-choices). On Lium a node that you added is on offer already, with a price, so:

- `keep` leaves the price as it is.
- `change` gives the node your price. The old one is lost.
- `create` stops, because there is nothing that hostmux could make.

| In the answers | What it is |
| --- | --- |
| `prices`, by GPU model | Your price for one GPU-hour, in dollars. hostmux suggests none |

| Value | What hostmux sends | Comes from |
| --- | --- | --- |
| `price_per_gpu` | Your price | You |
| `apply_after_current_rental` | `true`: whoever rents now keeps their price until they leave | hostmux |

**Lium takes only prices within its limits for the GPU model.** hostmux reads them when it makes the plan, and refuses a price outside them, or a model for which there are none. A Spot node has another least price, 0.005 dollars. Above Lium's soft limit for the model an idle node earns no idle pay, and the plan says so.

hostmux changes no price while **Follow the market** is on, because Lium would replace it within the hour, and none while hostmux has the node paused, or cannot tell whether it has. Setup then says which of the two it is. The tier, the prices for Spot and for the first hours, GPU splitting and the job stay yours to set in the portal. If Lium does not show the new price, hostmux says so and does not send it again by itself.

## What a pause costs

In Lium's own words, from [its page on pausing](https://docs.lium.io/providers/portal/managing-nodes#pausing-new-rentals):

- "The node earns no idle pay while the pause is active, nor at the validator's first check after you resume it. It can be rented again as soon as you resume." Lium checks a node [about every 15 minutes](https://docs.lium.io/providers/portal/node-tier).
- "Lium's own Default Job stops on a paused node within about five minutes."
- "The time a paused node is online still counts in its favor."

What a pause comes to in money hostmux does not know, and does not estimate.

## Earnings

In a build with the feature `usage`, `sudo hostmux usage earnings on lium` turns them on. They are what Lium reports, in dollars: for each day the rentals of this node, adjustments, idle pay and what Lium adds for a rented node, in one sum, and Lium's payments to your account over the last 90 days. The coordinator's key is enough.

- **A day whose idle pay Lium does not know yet, or still settles, has no figure.** That is not zero. Lium settles it about a day later.
- **Lium gives the figures of single nodes only to accounts that were made with an e-mail address or Google.** For another account `usage` says that it got none.
- Of the payments hostmux keeps the day, the amount and the state, and no address or transaction.

## Taking it off again

`sudo hostmux remove lium` takes out the key and the settings. It changes nothing on Lium: the node, its price and its software stay. Revoke the key in the portal then.

**hostmux does not resume a node when it goes.** Nothing would watch it after that.

- If hostmux has the node paused for another marketplace's renter, `remove` refuses, and you run it again once that renter has gone.
- Beside another marketplace it then refuses once more, because the node is on offer again and nobody would watch it. Click **Pause New Rentals** on the node's page, and run `remove` again.
- `uninstall` goes on, tells you that the node stays paused, and exits with `4`. Once no other marketplace's renter has a GPU here, click **Resume New Rentals** on the node's page.

## If something is wrong

| The log or `status` says | What to do |
| --- | --- |
| New rentals are paused, and not by hostmux | Click **Resume New Rentals** on the node's page if you want to rent it out there, once no other marketplace's renter has a GPU |
| A pause is there, and whether it is hostmux's or your own cannot be told | The same |
| Lium does not answer as it does to the owner of the node | The key has ended, was revoked, lacks the scope `read` or is another account's. Make [a new one](#the-key) |
| The GPUs that Lium knows of the node are not the ones of this machine | Check `machine` in the settings. It is another node, or a GPU is missing |
| The file in which hostmux writes down whether it paused the node cannot be understood | `lium-pause.json` is damaged. Once nobody has a GPU of the machine, resume the node on its page. If a price is not changed because of it, remove the file then, and run setup again |
| Lium answered 403 when hostmux paused the node | The key lacks the scope `price` |

## What Lium does not say

hostmux takes the careful side of each of these. It has not been seen yet which is so.

| Not in the documents | What hostmux does |
| --- | --- |
| Whether a paused node loses score, pay or its place while another marketplace's renter uses its GPUs | Says so before your yes. It cannot know it |
| How late a request can still take effect after its answer was lost, and by how much an answer can be behind | Counts with two minutes for each |
| How late its answers can be after a pause | Waits until the pause has shown for 12 seconds, and then reads the renters again |
| How soon a new rental shows, and whether its container comes first | Takes whichever comes first |
| How the GPUs are written in its answers | Takes the driver's own identifiers, such as `GPU-...`. Anything else is no GPU of this machine, and then it connects nothing and gives no GPU to anybody |
| Whether a stopped rental can start again on a paused node | Counts a stopped rental as one that has its GPUs |
| Whether a rental that ended stays in the list | Counts all that is in it. One that stays would keep its GPUs from others |
| How often one node may be asked for | Asks every 3 minutes or every 20 seconds, [as it stands](#how-often-it-asks), and waits if Lium says so |
| Which job an idle node runs, and whether its container is there while it fetches its model | Takes a container for an empty one only after three hours without load |
| What a pause does to one that you asked for with "once the whole node is free" (`new_rentals_pause_when_free_at`) | Does not read it. hostmux's own pause could change it, so look at the node's page if you use it |
| Whether the owner is always told `idle_pay_state`, by which hostmux knows that the key counts | Takes an answer without it for a stranger's, and gives no GPU to anybody |
| What a new price does to a node that is paused | Changes none while hostmux has the node paused, or cannot tell whether it has |

## The settings

Lium is an entry of `watched` in `/etc/hostmux/coordinator.json`:

```json
{ "marketplace": "lium", "machine": "0a1b2c3d-0000-4000-8000-000000000001", "key_file": "/etc/hostmux/lium.key" }
```

`machine` is Lium's ID for this node.
