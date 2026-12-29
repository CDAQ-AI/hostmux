# Who comes first

By default the rule is first come, first served, and a renter who is on a GPU keeps it. `hostmux set priority` changes who may take a GPU from whom, for the whole machine:

```sh
sudo hostmux set priority on_demand_first
sudo hostmux set priority never_displace
```

It shows its plan and asks for a typed `yes`. With `--dry-run` it shows the plan and stops. It was tested on a simulated machine, not on a real one.

## The priority

There is one setting for the machine. [How it works](how-it-works.md#priority-between-renters) says what each choice means for a renter.

- **`never_displace` is the default.** To go back to it always works, also with a build that lacks the other choice.
- **`on_demand_first` has risks of its own.** The command shows those of each marketplace that is connected, and asks for a `yes` to each, as setup does. [Risks](risks.md) has the same text. A build without the feature `priority` cannot do it and exits with `3`.
- **It applies to new requests only, and ends no rental.** A renter who is there stays until somebody asks for their GPU under the new setting.
- **The coordinator starts again,** because it reads its settings only when it starts. It keeps every hold. A request that it is still working on at that moment is refused, and the marketplace's agent asks again.
- **A coordinator that is stopped stays stopped.** The setting is written, the command says that it does not run, and exits with `4`.
- **`add`, `remove` and `list` keep the setting.** `setup` writes the one of its own answers: `never_displace` if an answers file does not say `priority`.

`--yes` accepts the plan as it is at that moment, and no risk. Without somebody at a terminal, the risks come from an [answers file](setup.md#answers-from-a-file), of which only `accept_risks` is used:

```sh
sudo hostmux set priority on_demand_first --answers <file> --yes
```

| Exit status | Meaning |
| --- | --- |
| `0` | It is set, or it was already |
| `4` | A risk was not accepted, there was no yes, something has to be put right first, or it is set and the coordinator does not run |
| `1` | A step failed, or something could not be read |
| `3` | This build cannot displace a renter |
