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
