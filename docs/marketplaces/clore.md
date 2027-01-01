# Clore.ai

How hostmux works with [Clore.ai](https://clore.ai), what it does on your account, and what it can cost you there.

**What is built:** the adapter, which is the part of the coordinator that watches Clore.ai and hides your server there, and the steps of `setup`, `list`, `add`, `remove` and `verify` for it. It was built from [Clore.ai's documents](https://docs.clore.ai/for-hosts/api) as they were on 1 January 2027, and is tested against a double of its API and of its installer. **It has not yet run against Clore.ai itself, and no real installer was run.** [What Clore.ai does not say](#what-cloreai-does-not-say) lists what hostmux could not know, and what it does instead. All of it is left out of a build unless it is asked for, with `--features clore`. A release is made without it, and shows Clore.ai as coming soon.

hostmux is not affiliated with or endorsed by Clore.ai.

## What it does

Clore.ai knows nothing about hostmux. The coordinator watches it from your machine.

- **It sees renters** in Clore.ai's own description of your server, and in the containers that run on the machine. It looks every few seconds.
- **If only a part of the server is rented, your other GPUs go to nobody else.** Clore.ai says how many GPUs its renters have and not which, and hostmux does not guess. So no other marketplace gets a GPU of this machine until nobody rents any of it on Clore.ai, and `status`, `usage` and `reserve` count each GPU that nobody else has as Clore.ai's. Meanwhile only Clore.ai can rent the free ones out, and it cannot either while hostmux has the server hidden for another marketplace's renter. What `usage` says that an hour earned is then too little, because it counts the hours of the free GPUs too. If you do not want that, turn the rental of a part off on Clore.ai's page.
- **It blocks by hiding the server.** While another marketplace's renter has a GPU, your server cannot be rented on Clore.ai. Clore.ai hides a whole server and no single GPU, so its other GPUs are not on offer there meanwhile either. Clore.ai: marking a server unavailable ["does not stop rentals that are already running"](https://docs.clore.ai/changelog).
- **It proves the block before anyone gets a GPU.** Clore.ai does not say how soon a server is hidden. So the server counts as blocked only once it has shown as hidden for 12 seconds, and the renters are read once more after that. The same goes for a server that you hid, and for one that you made available and hid again while hostmux had it hidden, if hostmux saw it on offer in between. It looks every few seconds. A hold therefore takes some 15 seconds if the server is on offer, and a few if it is hidden already.
- **It sends your listing again each time,** because Clore.ai has no call that only hides a server. hostmux reads the listing, writes it down, sends the same one with the server hidden, and compares the prices and the longest rental afterwards. If it does not understand all of a listing, it sends nothing, and refuses holds: a currency or a price that it left out would be gone.
- **It shows the server again** when no other marketplace has a GPU any more, with the listing that the server has then. What you changed meanwhile stays changed, but for what you change in the seconds in which hostmux hides it. If it does not understand the listing any more, it sends nothing and tells you to make the server available.
- **It knows its own blocks** by `clore-block.json`, which it writes before it asks. A server that is hidden without that was hidden by you. hostmux never shows that one. **If you want the server off Clore.ai while hostmux has it hidden,** nothing tells the two apart, and hostmux shows it when the GPU is free: hide it again then, or stop sharing with Clore.ai. The same goes if you hide it within two minutes of a request of hostmux's to hide it that Clore.ai did not clearly answer: hostmux takes that for its own request, which came late.
- **It asks at most one request a second,** which is [all that Clore.ai takes](https://docs.clore.ai/for-hosts/api) of a key.

## What it never does

- It never sets a price of its own. What it sends when it hides or shows the server is what Clore.ai showed. **That can turn a currency on that you had turned off:** Clore.ai's answer names no currency as off, and its documents do not say whether such a one still shows its price. hostmux takes each currency that shows a price as one that you accept, and would not notice the mistake, because it compares the same prices afterwards. So clear the price of each currency that you do not take, before you connect Clore.ai and whenever you turn one off.
- It never displaces a renter. Clore.ai lets a higher bid take a server on the spot market, which costs money, and hostmux bids nothing.
- It never makes or cancels an order, and has no call for it.
- It does not read your wallet. What you [earned](#earnings) it estimates from what it sees anyway.
- **It leaves the background job alone.** Clore.ai can run a job of yours while nobody rents. hostmux neither sets, changes nor stops it. If it uses a GPU, a cooperating marketplace's request for that GPU is refused, because something runs there. Clore.ai does not say whether the job goes on while the server is hidden.

These are all the calls that hostmux makes to Clore.ai. A test compares this table with the code, and another one fails if an address is written anywhere but in the file that makes these requests and in the list of the marketplaces that hostmux can reach.

<!-- calls:start -->
| Call | What for |
| --- | --- |
| `GET /v1/my_servers` | The names of your servers, to find this one by its number |
| `GET /v1/server_config` | This server: whether it can be rented, its renters and its listing |
| `POST /v1/set_server_settings` | Hide this server or show it again, with its listing as it was read. In `hostmux setup`, `add` and `list` also to give it the prices that you typed |
<!-- calls:end -->

hostmux follows no redirect, because your key would go with it. What Clore.ai answers is not repeated in a message, but for its short name of an error: the answers can hold other tokens of yours.

## Connecting it

1. Put the server on Clore.ai as Clore.ai's page says, or have setup [run Clore.ai's installer](#the-installer).
2. Find the server's number in [My Servers](https://clore.ai/my-servers). Nothing on the machine says it, so setup asks you for it.
3. Make [the key](#the-key).
4. Run `sudo hostmux setup`, or `sudo hostmux add clore` on a machine that is set up.

| Step | What it does |
| --- | --- |
| `install-clore` | Runs [Clore.ai's own installer](#the-installer), if its software is not here. Only after a yes of its own |
| `clore-machine` | Looks whether Clore.ai's software is here, and which server you named. It changes nothing. It also stops a run that would leave the coordinator without Clore.ai, or with another number, while it may have that server hidden |
| `clore-key` | Asks Clore.ai for the server with the coordinator's key. It refuses a key that Clore.ai does not know, a server that the account does not have or that has another number of GPUs, and a listing that hostmux [could not send again](#what-it-can-cost-you). Then it writes the key to `/etc/hostmux/clore.key` |
| `clore-listing` | Makes, changes or keeps [your listing](#your-listing). It comes last, and cannot be undone |

If another marketplace is watched too, setup asks for [one more yes](../risks.md#two-watched). Two that do not ask hostmux first can both rent a GPU in the same seconds.

## The key

**The key can do everything that you can do through the API.** Clore.ai: ["it grants full access to your account via the API"](https://docs.clore.ai/help/faq). There is no narrower one. So the key that hides your server can also change its price, rent other servers with your balance, and read your wallets. hostmux has no code for anything but the three calls above, and that is the only thing in the way: whoever reads the key's file can do all of it.

You make the key on Clore.ai's page, in your account's settings, under **API**. It lives in `/etc/hostmux/clore.key`, a file that belongs to the coordinator's user, `hostmux`, and that nobody else can read. hostmux sends it to `api.clore.ai` and nowhere else. It is never logged.

Use one that no other program uses. Clore.ai counts one request a second for each key, so another program with the same key keeps hostmux waiting.

hostmux connects to Clore.ai directly. It cannot use a proxy.

## Your listing

`keep`, `create`, `change` and `later` mean what they mean [everywhere](../listing.md#your-choices). On Clore.ai a listing is a server that is available, so:

- `create` makes a hidden server available with your values, **in place of any prices that it has there**. It stops if the server is available already.
- `change` gives an available server your values. The old ones are lost.
- While hostmux hides the server for another marketplace, neither is done: new values would show it.

hostmux suggests no price. You give these:

| In the answers | What it is |
| --- | --- |
| `prices`, by GPU model | Your price for one on-demand GPU-hour, in dollars |
| `minimum_bid` | The least that a renter of the spot market pays for one GPU-hour, in dollars. They get the whole server, and keep it from every other marketplace |
| `longest_rental` | The hours that a rental lasts at the most, from 6 to 3000. You cannot shorten it for a renter who is there |

**Clore.ai's prices are for the whole server and a day.** hostmux sends your price times the number of GPUs times 24. With several models it adds them up, each at its own price. The plan shows every value that is sent:

| Value | What hostmux sends | Comes from |
| --- | --- | --- |
| `availability` | `true` | You |
| `mrl` | The hours of `longest_rental` | You |
| `CLORE-Blockchain_on_demand`, `CLORE-Blockchain_spot` | Dollars for a day, paid in CLORE. Clore.ai works out how much that is about every 10 minutes | You |
| `USD-Blockchain_on_demand`, `USD-Blockchain_spot` | `false`: the currency is turned off, unless you turn `enabled-USD-Blockchain` on | hostmux |
| `bitcoin_on_demand`, `bitcoin_spot` | `false`: the currency is turned off, unless you turn `enabled-bitcoin` on. Clore.ai's call wants a price for it even then, so 0.1 BTC goes with it, the most that it takes. It goes along too if the price follows the dollar, and does not count then | hostmux |

Of a renter who does not pay in CLORE, Clore.ai takes [15% more](https://docs.clore.ai/for-hosts/host-fees). So hostmux takes CLORE alone unless you want the others. Both switches are under `advanced`, and are `0` or `1`:

```yaml
  clore:
    listing: create
    machine: 1234
    commitments:
      longest_rental: 72
      minimum_bid: 0.10
    advanced:                     # only if you want them
      enabled-USD-Blockchain: 1
      enabled-bitcoin: 1
    keys:
      coordinator:
        file: /root/clore-key
```

Overclocking, a background job, whether a part of the server can be rented, and whether a rental may renew itself stay yours to set on Clore.ai's page. **A rental of a part is on by default there** for a server with several GPUs of one model.

**The same key lists.** There is no narrower one, so setup asks for no second key, and there is none to revoke.

If Clore.ai's answer does not say whether it took the listing, hostmux looks for it, and does not send it a second time by itself. It is done only once Clore.ai shows your values.

## The installer

If Clore.ai's software is not on the machine, setup offers to run [Clore.ai's installer](https://docs.clore.ai/for-hosts/installing-clore-hosting/installing-clore-hosting-ubuntu). [What setup installs](../installers.md#cloreais-software) says what it does to the machine.

1. In [My Servers](https://clore.ai/my-servers), add a server and choose the way that asks for its name first. Its page then shows a token.
2. Give setup the token, or the whole command that has it, as `init_token`.
3. Run setup again after that part. **Clore.ai's page ends with a restart of the machine.** hostmux never does that.
4. Look in My Servers whether the server is on offer, and for what. Clore.ai names ["default settings"](https://docs.clore.ai/for-hosts/installing-clore-hosting/installing-clore-hosting-ubuntu) with a price of its own for one of its ways.

**The token is an argument of the installer,** because Clore.ai documents no other way. So whoever is logged in on the machine can see it in the list of processes while the installer runs. hostmux writes it nowhere. Clore.ai keeps it in a file of its own.

## Earnings

In a build with the feature `usage`, `sudo hostmux usage earnings on clore` turns them on. **They are an estimate, and are marked `~` wherever they are shown.** Clore.ai has no call that says what a host earned. So hostmux counts what each renter who is there pays for a day, for the time that it saw them, less [the fee that Clore.ai publishes](https://docs.clore.ai/for-hosts/host-fees): 5% on demand, 1.25% on the spot market, and 15% more if it is not paid in CLORE.

What the estimate does not know:

- What holding or locking CLORE takes off your fee.
- What came while the coordinator did not run. A break of up to an hour is filled if the same renters are there before and after it.
- What Clore.ai paid in the end. Clore.ai pays a host in CLORE, also if the renter paid in something else, and you take it out of your wallet there.
- What becomes of a rental that ends within Clore.ai's 10-minute trial. Clore.ai settles [after the trial](https://docs.clore.ai/for-hosts/host-fees), and does not say whether a host is paid for one that ends in it. The estimate counts it.

**Only one currency is shown:** the one that was paid last. hostmux turns none into another and adds no two together. A day on which renters paid in another one has no figure, which is not zero, and `hostmux usage` says on how many days that was so and in which currency. The sums themselves stay in `paid-clore.json`.

## Taking it off again

`sudo hostmux remove clore` takes out the key and the settings. It changes nothing on Clore.ai: the server, its listing and its software stay.

**hostmux does not make a server available when it goes.** Nothing would watch it after that.

- If hostmux has the server hidden for another marketplace's renter, `remove` refuses, and you run it again once that renter has gone.
- Beside another marketplace it then refuses once more, because the server is on offer again and nobody would watch it. Hide the server on Clore.ai's page, and run `remove` again.
- `uninstall` goes on, tells you that the server stays hidden, and exits with `4`. Once no other marketplace's renter has a GPU here, make it available on Clore.ai's page.

Clore.ai documents no way to remove its software, only how to disable its services. Do that only once nobody rents the server.

## What it can cost you

- **The GPUs beside a renter of a part.** While anybody rents a part of the server on Clore.ai, its other GPUs earn nothing on any other marketplace.
- **A double booking that nobody can name.** Two marketplaces that are watched can both rent in the same seconds. If Clore.ai rented out only a part then, hostmux may not be able to say whether it is the same GPU. It tells you so, and calls it a double booking only if a container of Clore.ai's is on that GPU, if the whole server is rented, or if Clore.ai counts more rented GPUs than others have left.
- **A renter who extends.** Clore.ai: a rental that renews by itself is not renewed if the server is not available at the end of its term. So if another marketplace's renter has a GPU just then, a renter on Clore.ai who would have stayed has to go.
- **A change of yours in the same second.** Clore.ai's call takes the whole listing and no condition. What you change on its page between hostmux's look and its request, which is some two seconds, is lost.
- **Prices that hostmux cannot send again.** Clore.ai's older way to set a price by what mining would pay is not in its documented call. With such a price hostmux grants no hold, and says so. That way can also [hide and show your server by itself](https://docs.clore.ai/for-hosts/server-settings). Set a fixed price, or one that follows the dollar.
- **The seconds between two marketplaces.** A renter can take your server on Clore.ai right when hostmux hides it. Then the renter keeps it, and the other marketplace's request is refused.
- **A server that you hide yourself.** hostmux leaves it hidden and grants holds, as long as nobody rents it, and unless it had hidden the server before you did. If you hide it while a renter is there, no hold is granted until they have gone.
- **A server that stays hidden.** If the coordinator stops while it has the server hidden, the server is off Clore.ai until the coordinator runs again. If you remove hostmux by hand, make the server available on Clore.ai's page.

## If something is wrong

| The log or `status` says | What to do |
| --- | --- |
| The server is hidden, and not by hostmux | Make it available on Clore.ai's page if you want to rent it out there |
| hostmux cannot hide this server, because it cannot send the listing again | Save the listing on Clore.ai's page, with a price for each currency that you take |
| Clore.ai showed another listing after hostmux hid the server | Look at the listing on Clore.ai's page, and start the coordinator again once it is right. Until then hostmux hides the server for no new hold. It still does for a GPU that someone has |
| hostmux cannot tell whether a GPU is one of those that Clore.ai rented out | Look at what runs on that GPU. If two renters have it, you have to end one of the two. If not, there is nothing to do |
| Clore.ai counts another number of GPUs than the driver | Check `machine` in the settings. It is the number of another server, or a GPU is missing |
| Whether hostmux hid the server is not known | `clore-block.json` is damaged. Once nobody has a GPU of the machine, make the server available on Clore.ai's page |

## What Clore.ai does not say

hostmux takes the careful side of each of these. It has not been seen yet which is so.

| Not in the documents | What hostmux does |
| --- | --- |
| How late its answers can be, and how soon a server is hidden | Waits until the server has shown as hidden for 12 seconds, and then reads the renters again. A request without a clear answer is looked out for two minutes long |
| How a renter's container is named | Takes one whose name begins with `clore` for Clore.ai's. Its GPUs count as in use. It says nothing of any other GPU |
| Which GPUs a renter of a part has | Gives no GPU to anybody else until nobody rents any. Clore.ai's list of its market has a field for the free ones, but it is a copy that can be minutes old |
| Whether a price shows for a currency that is turned off | Takes a currency that shows a price as one that is accepted. [That can turn one on](#what-it-never-does), and hostmux cannot notice it |
| Whether the call changes what it has no field for, such as overclocking or whether a part can be rented | Nothing: it cannot see that. Look at your server's settings after the first hold |
| Whether the background job goes on while the server is hidden | Looks at what runs on the GPUs before each grant |
| Whether a hidden server loses rank or rating | Nothing |
| Whether its installer starts Docker again, or needs the restart before its service runs | Runs it beside no container. If the service does not run at the end, the step counts as begun, and setup says what to do |
| Whether the server is on offer right after the installation | Says so before your yes, and leaves the look to you |
| Whether its installer can be run a second time | Never runs it over what is there |
| What a renter's price stands for if they have a part of the server | Takes it as what that renter pays for all that they have, in the estimate of [earnings](#earnings) |

## The settings

Clore.ai is an entry of `watched` in `/etc/hostmux/coordinator.json`:

```json
{ "marketplace": "clore", "machine": 1234, "key_file": "/etc/hostmux/clore.key" }
```

`machine` is Clore.ai's number for this server. **Check it.** hostmux compares only the number of GPUs with this machine. With the number of another server of yours that has as many, it would hide that one and watch the wrong renters.
