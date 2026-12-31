# Usage and earnings

Which marketplace had your GPUs and when, and what that earned.

**This is not in a release yet.** `hostmux help usage` says whether your build has it. One that you make yourself has it with the feature `usage`:

```sh
cargo build --release --locked --features vast,usage
```

A coordinator of such a build begins to record as soon as it starts. Nothing is known of the time before.

## Looking

```sh
sudo hostmux usage
```

It shows the last 30 days, and changes nothing:

```text
2026-01-01 to 2026-01-30, in days of UTC

Marketplace  GPU hours  Share  Rentals      Median     Earned  Per rented hour
CDAQ             412.0  28.6%        9  1 d 21 h          -                -
Vast             655.3  45.5%       31  8 h 12 min  231.20 USD         0.35 USD
Idle             372.7  25.9%
```

| Option | What it does |
| --- | --- |
| `--days <number>` | The last days up to today, 400 at the most |
| `--from <day>`, `--to <day>` | From and up to a day, both counted, as in `2026-01-31`, 400 days at the most |
| `--by-day` | A row for each day |
| `--rentals` | A row for each rental, with its GPUs and its times |
| `--json` | All of it for a program, as `getUsage` in [the local interface's document](../api/local/openapi.yaml), with `format` and `hostmux` added |
| `--csv` | The same table for a spreadsheet, with lengths in seconds. `(kept)`, `(tested)` and `(idle)` stand where a marketplace's name does. By day, `not_recorded_s` says how much of the day is missing |
| `--follow` | Stays open and shows each change as the coordinator records it. Only `--json` goes with it, for one JSON object on each line |

| Exit status | Meaning |
| --- | --- |
| `0` | It is shown, set or removed. |
| `4` | Something needs you, such as a coordinator that does not run, or there was no yes. |
| `1` | The coordinator did not answer or cannot read its record, or something could not be written. |
| `3` | This build cannot read that marketplace's earnings. |

`sudo hostmux status` also says for how long each free GPU has been idle.

## What each figure is

| Figure | What it counts |
| --- | --- |
| **GPU hours** | The hours in which renters of that marketplace had a GPU, added for every GPU. Two GPUs for half an hour are one. |
| **Share** | Those hours as a part of all recorded hours of all GPUs, so the shares and what is idle, kept or tested are 100% together. |
| **Rentals** | How many there were in the period, also those that began before it or go on after it. |
| **Median** | How long the rental in the middle lasted, of those that ended in the period. One that began earlier counts with its whole length. |
| **Kept, no renter** | GPUs that you [keep for one marketplace](priority-and-reserve.md#gpus-that-you-keep-for-one-marketplace) while it had no renter on them. |
| **Tested by hostmux** | A [rehearsal](how-it-works.md#whether-sharing-works-here). |
| **Idle** | Nobody had them. |
| **Not recorded** | The coordinator did not run, could not write, or had a wrong clock. Who had the GPUs then is not known. That time is in no hour, in no share, and is not idle. |
| **Earned** | What the marketplace says, or an estimate that is marked `~`. |
| **Per rented hour** | What was earned on the days that were recorded whole and have a figure, divided by the hours rented on the same days. |

What to know about them:

- **Days are in UTC,** as marketplaces count them. Earnings of a day that is not over still grow.
- **On a watched marketplace, each GPU counts as one rental.** hostmux sees there which GPUs have a renter, and not which of them belong together. The hours are not affected.
- **A renter on a watched marketplace counts from when hostmux saw them,** a few seconds after they came, until the first look that did not find them. If the next look finds them again, they never left.
- **Up to a minute is missing at each start of the coordinator.** While nothing changes it writes once a minute that it still runs, so the time from the last such note to the next start is not recorded. Each change is written at once.
- **Nothing is recorded before the coordinator's first look after a start.** A hold that begins and ends before it never appears.
- **If the machine's clock is behind the record by up to an hour, time stands still** in the record until the clock has caught up. Who comes and goes is written, that time is in no hour, and `status` does not say so.
- **If it is behind by more, nothing is recorded at first,** and `status` says so. Usually the clock is wrong for a moment after a start, and the record goes on once it is right. If it is still behind after an hour, hostmux takes it for right. What lies ahead of the clock is then in no figure any more, also if the clock turns out to have been wrong. It is not deleted: a file with all of it is set aside, and `usage` names the month and the reason.
- **A hold can wait for the record for a moment.** At a start of the coordinator, after a jump of the clock, and when a file is set aside, the coordinator reads the month's file, and may copy it. A hold that is asked for just then waits until that is done. Usually the file is small.
- **If two marketplaces had a renter on one GPU,** which hostmux is there to prevent, the hours count for the one who came first.

## Earnings

**They are off until you turn them on,** for each marketplace on its own:

```sh
sudo hostmux usage earnings on vast
```

It shows its plan first, with the permission that the key needs, and changes nothing without your yes. `--dry-run` stops after the plan. The coordinator starts again to read the setting, and keeps every hold. `off` ends it.

| Marketplace | Where the figure comes from | What the key needs |
| --- | --- | --- |
| Vast | Vast reports it for each day, split into GPUs, storage and traffic, with what it owes your account. [Nothing is estimated.](marketplaces/vast.md#earnings) | `billing_read` |

hostmux cannot read what was earned on any other marketplace yet.

- **The coordinator asks at most once an hour,** with one request, and less often while the marketplace refuses or fails. If it starts again after the machine's clock was put right, it can ask once more within the hour. The question names this machine and the days, and nothing else. No figure ever leaves the machine.
- **If a marketplace fails,** `usage` shows the last figures with the time at which they were read, and says why there are no newer ones. The hours come from the record alone and do not change.
- **If the key lacks the permission,** `usage` says that earnings are not turned on for it. Holds and blocks go on as before.
- **An estimate is always marked `~`,** and `usage` says so in words. There is none for a marketplace that reports.
- **hostmux never asks for a payout** and never adds two currencies.
- **Turn earnings off before you go back to a build without `usage`.** Such a build does not know the setting, and its coordinator would not start. `hostmux upgrade` sees that beforehand and stops.

## What is kept, and where

Everything is in `/var/lib/hostmux/usage`, which only the coordinator's own user and root can enter:

| File | What it holds |
| --- | --- |
| `2026-01.jsonl` | The changes of one month: which GPUs, which marketplace, the kind of renter, and when. One JSON object on each line. No name, address or key of a renter, because hostmux knows none |
| `running.json` | Until when the coordinator last ran |
| `earnings-vast.json` | What the marketplace last said, day by day, and when |
| `….aside-<number>` | A file that could not be read. hostmux keeps it and goes on with a new one, and `usage` says from when |
| `….aside-<number>-clock` | A month's file with times that were ahead of the machine's clock, as it was before they were taken out |

What is older than 400 days is removed, two to four months later. hostmux does not go by the clock alone, because one that is years ahead for a while would remove everything. It counts the 400 days back from the first of the last three months, and only if something was recorded in all three. So after a longer pause nothing is removed until the third month, and **on a machine that is never on in three months in a row, nothing is ever removed.** A clock that is far ahead for about a month, or for several spells in three months in a row, can still remove what is not that old. `sudo hostmux usage clear` removes all of it at any time. The figures of a marketplace that is not asked any more go in the same way, 400 days after the last question. Nothing is sent anywhere. Only root is shown any of it: no marketplace's agent learns what another one had or earned.

**The record decides nothing.** Who has a GPU is in `holds.json` and never here. If the record cannot be written, because the disk is full for example, holds are granted and released as before as long as `holds.json` can be. You get [an alert](status.md#a-command-of-your-own-that-is-told), `status` says so, and what happened meanwhile is written once that works again.

To remove all of it:

```sh
sudo hostmux usage clear
```

It asks for a typed `yes`, cannot be undone, and touches no hold. A new record begins at once. If earnings are on, the marketplace is asked for them again within the hour, so turn them off first if you do not want that. A coordinator that starts again after a clear asks at once. `hostmux uninstall` [leaves the directory](uninstall.md#what-it-leaves).
