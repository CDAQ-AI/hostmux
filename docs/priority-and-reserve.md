# Who comes first

By default the rule is first come, first served, and a renter who is on a GPU keeps it. Two commands change that: `hostmux set priority` says who may take a GPU from whom, for the whole machine, and `hostmux reserve` keeps a number of GPUs for one marketplace.

```sh
sudo hostmux set priority on_demand_first
sudo hostmux set priority never_displace
sudo hostmux reserve <marketplace> <number>
```

Each shows its plan and asks for a typed `yes`. With `--dry-run` it shows the plan and stops. They are tested on a simulated machine, and an earlier build ran them on one real host with one GPU: `reserve` also while a renter of Vast's had it, who stayed, and `set priority` only without a renter. No renter was displaced there.

## The priority

There is one setting for the machine. [How it works](how-it-works.md#priority-between-renters) says what each choice means for a renter.

- **`never_displace` is the default.** To go back to it always works, also with a build that lacks the other choice.
- **`on_demand_first` has risks of its own.** The command shows those of each marketplace that is connected, and asks for a `yes` to each, as setup does. [Risks](risks.md) has the same text. A build without the feature `priority` cannot do it and exits with `3`.
- **It applies to new requests only, and ends no rental.** A renter who is there stays until somebody asks for their GPU under the new setting.
- **The coordinator starts again,** because it reads its settings only when it starts. It keeps every hold. A request that it is still working on at that moment is refused, and the marketplace's agent asks again.
- **A coordinator that is stopped stays stopped.** The setting is written, the command says that it does not run, and exits with `4`.
- **It connects and removes nobody.** If a marketplace is not connected and its key is still there, the command says so with what to do about it, and goes on.
- **`add`, `remove` and `list` keep the setting.** `setup` writes the one of its own answers: `never_displace` if an answers file does not say `priority`.

`--yes` accepts the plan as it is at that moment, and no risk. Without somebody at a terminal, the risks come from an [answers file](setup.md#answers-from-a-file), of which only `accept_risks` is used:

```sh
sudo hostmux set priority on_demand_first --answers <file> --yes
```

| Exit status | Meaning |
| --- | --- |
| `0` | It is set, or it was already |
| `4` | A risk was not accepted, there was no yes, something has to be put right first, or it is set and the coordinator does not run or may not have read it |
| `1` | A step failed, something could not be read, or it is set already and the coordinator runs and does not answer |
| `3` | This build cannot displace a renter |

**A renter on Clore.ai never makes way.** There only a higher bid takes a server from a renter of the spot market, and hostmux bids nothing. So with `on_demand_first` too, a request for their GPU is refused at once. **Nor does one on Lium.**

## GPUs that you keep for one marketplace

`sudo hostmux reserve <marketplace> 2` keeps two GPUs for that marketplace until you say otherwise. Only its renters get them, also after the machine starts again. This is how you make a fixed split: one `reserve` for each marketplace.

- **The number is how many are to be kept, not how many more.** A larger one keeps more, a smaller one gives some back, and `0` ends it.
- **hostmux picks the GPUs, and the plan names them.** First come those that a renter of this marketplace has already, then free ones. When you make the number smaller, one that another marketplace's renter has goes first, then a free one, and one that a renter of this marketplace has goes last.
- **Nobody is made to go, and no rental ends.** If there are not enough GPUs that can be kept, the command says who has the others and keeps none. Run it again once they have gone.
- **A kept GPU without a renter earns nothing.** `status` shows it as kept.
- **It is the coordinator that keeps them,** so it has to run. The command starts none that is stopped.
- **While a GPU is kept, some commands wait.** `remove` for that marketplace and `uninstall` refuse, and name the command that ends it. `add` and `list` make no new listing. A rehearsal is deferred if the GPU is kept for another marketplace than the one that it tests.
- If `setup` leaves the marketplace out, `setup`, `repair` and `status` say that GPUs are kept for one that is not connected. `hostmux reserve <marketplace> 0` still ends it then.
- If a kept GPU goes from the machine, the next `reserve` ends what was kept there and picks another one. If there is none to pick, it refuses and changes nothing: it names the GPU that has gone and the command that ends what is kept there. Until then the coordinator can refuse every new request because of it.

**Vast can only be blocked as a whole.** hostmux cannot tell Vast which GPU a block should take. The plan says what follows from it before you say yes:

- **One GPU that is kept for another marketplace takes all of the machine's free GPUs off Vast,** also those that are not kept. Vast's renters who are on the machine stay.
- **GPUs that are kept for Vast are not always on offer there.** While another marketplace has a GPU, or one is kept for it, Vast rents out no free one. No other marketplace gets the kept ones either.

**Clore.ai can only be blocked as a whole too,** so the same two follow there. And while a part of the server is rented on Clore.ai, no other marketplace gets a GPU, [also not one that is kept for it](marketplaces/clore.md#what-it-does). **Lium can only be paused as a whole as well.** It names the GPUs of a renter, so the others stay free for the other marketplaces.

So a fixed split between Vast and another marketplace leaves Vast the renters whom it has, and brings it no new one until the other marketplace has nothing and nothing is kept for it.

If a renter of another marketplace gets on a kept GPU all the same, they are alone there. That is no double booking. hostmux tells you once, and `status` shows it at the hold.

`--yes` accepts the plan as it is at that moment. If a run is stopped, or the coordinator refuses a GPU on the way, what was done stays, and the same command goes on with it.

| Exit status | Meaning |
| --- | --- |
| `0` | As many are kept as you asked for |
| `4` | There are not that many to keep, there was no yes, the marketplace is not connected, the coordinator does not run, or it refused a GPU |
| `1` | Something could not be read, or the coordinator did not answer |
| `3` | This build cannot connect that marketplace |
