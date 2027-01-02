# What sharing risks

Some marketplaces have rules about what else may run on a listed machine. hostmux hides nothing from a marketplace and does not work around its checks. It shows each risk before it changes anything, and asks for a typed `yes` to each one. With an answers file, you name each one that you accept by its id.

This page has the same text that `hostmux check` and `hostmux setup` show. A marketplace's own words are in quotation marks. They can change: the link has what the marketplace says today.

A build that cannot connect a marketplace yet shows its risks and does not ask you to accept them.

On a machine without their software, setup can also run installers. What each does to the machine is no marketplace's rule, so it is not here: [What setup installs](installers.md) has it, and each needs a yes of its own too.

## More than one marketplace that does not ask

Asked once two of the marketplaces that you chose are ones that hostmux [watches](how-it-works.md#the-parts), whichever they are.

### `two-watched`

You chose more than one marketplace that rents out this machine without asking hostmux first. hostmux looks every few seconds who rents on each, and blocks the others once it has seen a renter. Until then somebody can rent there too, and a GPU then has two renters. hostmux cannot prevent that. It tells you at once, or that it cannot tell, if a marketplace does not say which GPUs it rented out. It ends neither rental, and lets nobody else in. You have to end one of the two, which can cost you a refund and your standing on that marketplace.

## CDAQ

None. CDAQ's agent asks hostmux before it starts a renter.

## Vast

What hostmux does there is on [its own page](marketplaces/vast.md).

### `vast-dedicated-machines`

Vast: "Dedicated machines only. Any personal workload, such as mining, gaming, running your own jobs, or using the machine as a desktop, will automatically fail verification." Another marketplace's renter may count as that, and this machine may lose its verified status on Vast. hostmux does not hide them from Vast.

Source: <https://docs.vast.ai/host/verification-stages>

### `vast-reliability`

Vast lowers a machine's reliability score when "there is a client instance that does not want to start". hostmux blocks GPUs there with rentals of your own, and one that pauses a renter by mistake may count.

Source: <https://docs.vast.ai/host/hosting-overview>

### `vast-paused-renters`

Only with the priority `on_demand_first`.

With this priority, hostmux makes an on-demand rental of your own machine on Vast when an on-demand renter of another marketplace wants a GPU that an interruptible renter on Vast has. Vast pauses an interruptible renter when an on-demand rental takes their GPU. Their work stops until the GPU is free again, and Vast may count an instance that does not start again against the machine. Whether Vast's rules allow such a rental for this purpose, hostmux does not know.

Source: <https://docs.vast.ai/host/hosting-overview>

## Clore.ai

What hostmux does there is on [its own page](marketplaces/clore.md).

### `clore-key`

Clore.ai says of its API keys that one "grants full access to your account via the API". There is none that can do less. So the key that the coordinator keeps on this machine, to hide the server, can also change your prices, and do whatever else the API does with your account. hostmux makes three calls with it, and its page on Clore.ai names them. Whoever gets root on this machine has the key.

Source: <https://docs.clore.ai/help/faq.md>

### `clore-whole-listing`

Clore.ai has no call that only hides a server. hostmux sends the whole listing each time, with your prices as it read them just before. It hides no server whose listing it does not understand, compares the prices afterwards, and alerts you if they are others. Clore.ai does not say whether a currency that you turned off still shows its price. If it does, hostmux turns that currency on with the first hold, at that price, and cannot notice it. Clear the price of each currency that you do not take before you say yes. What the call does to settings that it does not name, such as overclocking or the rental of single GPUs, Clore.ai does not say.

Source: <https://docs.clore.ai/for-hosts/api.md>

### `clore-part`

If a part of your server is rented on Clore.ai, Clore.ai says how many GPUs that is and not which. hostmux does not guess. So your other GPUs go to nobody else, on no marketplace, until nobody rents any of the server there. Meanwhile only Clore.ai can rent them out, and it cannot either while hostmux has the server hidden for another marketplace's renter. To avoid that, turn the rental of a part off on Clore.ai's page.

Source: <https://docs.clore.ai/for-hosts/api.md>

### `clore-renewals`

While the server is hidden for another marketplace's renter, a rental on Clore.ai that is to renew itself is not renewed, and ends with its term. Clore.ai names that "server_unlisted". The renter loses the server, and you lose the renter.

Source: <https://docs.clore.ai/for-hosts/api.md>

## Lium

What hostmux does there is on [its own page](marketplaces/lium.md).

### `lium-gpu-use`

Lium: "only Lium and its renters may use the node's GPUs. Anything else on the GPU fails the check, and a failing node is not paid." And: "On one operating system the node uses every GPU it shows, so the other platform's GPUs cannot stay on the same OS." To share the GPUs of one system between Lium and another marketplace breaks this rule as it is written. Lium's checks look for processes on the GPUs that are not its renters' and for memory in use that nobody accounts for, and their published code says that they look for other marketplaces. So another marketplace's renter can cost the node its score, its pay or its place on Lium. Lium does not say that a pause changes any of this. Lium's terms (https://lium.io/terms) say: "Documentation at docs.lium.io describes how the Service works and forms part of these Terms." And: "We may suspend or close an account, stop pods or remove nodes if you break these Terms". hostmux hides nothing from these checks and times nothing by them.

Source: <https://docs.lium.io/providers/nodes/quickstart#requirements>

### `lium-key`

Lium has no key that can only pause a node. The least that can has the scope price, which can also change the price of each of your nodes, and hostmux needs the scope read beside it, which shows your earnings and the addresses that Lium pays to. Whoever gets root on this machine has the key. It ends on the day that you chose, after 90 days if you chose none. From then on hostmux can pause nothing there and gives no GPU to anybody, on any marketplace, until you give it a new one. It tells you from 14 days before.

Source: <https://provider-api.lium.io/docs>

### `lium-paused`

While another marketplace's renter has a GPU, hostmux pauses new rentals of the whole node on Lium. Lium: "The node earns no idle pay while the pause is active, nor at the validator's first check after you resume it." The other way round, Lium's own Default Job uses the GPUs of an idle node, and hostmux gives a GPU in use to no marketplace that asks for it. To share an idle node with one you choose Lium's Miner Empty Job in its place, and then it "earns no unrented incentive". Also then such a marketplace gets no GPU for three hours after each pause, each rental and each start of hostmux, because hostmux cannot tell that job from one that has yet to begin.

Source: <https://docs.lium.io/providers/portal/managing-nodes#pausing-new-rentals>
