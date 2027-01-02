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
| `--by-day` | A row for each day of the period up to today. A day of which nothing was recorded has `-` for the hours, and "Not recorded" says how long it was, that it was before the record began, or "nothing yet" in the first minute of a day |
| `--rentals` | A row for each rental, with its GPUs and its times |
| `--json` | All of it for a program, as `getUsage` in [the local interface's document](../api/local/openapi.yaml), with `format` and `hostmux` added |
| `--csv` | The same table for a spreadsheet, with lengths in seconds. `(kept)`, `(tested)` and `(idle)` stand where a marketplace's name does. `not_recorded_s` says how much of the day, or of the period, is missing. If that is all of it, `gpu_s` is empty, not 0. For a period that has not begun `not_recorded_s` is empty too |
| `--follow` | Stays open and shows each change as the coordinator records it. Only `--json` goes with it, for one JSON object on each line |

| Exit status | Meaning |
| --- | --- |
| `0` | It is shown, set or removed. |
| `4` | Something needs you, such as a coordinator that does not run, or there was no yes. |
| `1` | The coordinator did not answer or cannot read its record, or something could not be written. |
| `3` | This build cannot read that marketplace's earnings. |

`sudo hostmux status` also says for how long each free GPU has been idle.

## On the web page

`sudo hostmux ui` has the same figures. On a machine that is set up, "Usage" stands beside "Now" over the status, in a build that has `usage`. A sentence says which marketplace came first. Below it are two totals, the hours that were rented and what was earned. Choose one, and the charts show that. You choose the period too: 7 days, 14 days, or since setup, which is 400 days at the most and begins anew once you clear the record.

**The card beside the totals is live.** It says who has each GPU now, and counts for how long it has been rented or idle. hostmux tells the page every few seconds how it is, and the page counts the seconds between. When something changes, the page loads its charts and tables again by itself, today's hours at least once a minute, and marks for a moment what is new. The card begins with one of these:

| The card says | What it means |
| --- | --- |
| "Live. Updated" and a time | hostmux said so at that time, a few seconds ago at the most |
| "As of" and a time | The page was made then, and does not count before it hears something |
| "This is how it was at" and a time | The page is not kept current: the connection broke, the computer slept, the coordinator does not answer, or what is new did not arrive within 10 seconds. It counts no further, and the figures are those of that time. [It tries again by itself](web.md#how-the-machine-stands) |
| "Since when is not known" beside a GPU | hostmux does not know since when it is so. That is not the same as no time at all. Beside a double booking, or a renter who came during a rehearsal, the card leaves the time out, because it cannot say whose time it would be |

**Earnings are never live.** They are as new as the last time that hostmux asked the marketplace, which is once an hour at the most. The card has none, and the page loads them once they were read.

| View | What it shows |
| --- | --- |
| **Marketplaces** | A row for each: its hours and share, what it earned, its rentals, and a small chart of its days. All the small charts have one scale |
| **Days** | A column for each day, up to a line for all GPUs all day. More than 62 days are shown as weeks, which begin on Monday |
| **Trend** | Each marketplace's part of the whole, and its running total |
| **Timeline** | A strip for each GPU with a block for each rental. The strips show time in both measures |
| **Calendar** | A month, with one day of it opened |
| **Payouts** | What each marketplace owes you, the payouts that it lists, and how it pays, as far as it says so |

- **Every figure is one that `usage` has.** The page asks the coordinator as the command does, once in a few seconds at the most for each period and each day, however many pages are open. It asks no marketplace. The days are those of UTC here too.
- **"Download as CSV"** gives the table of `--csv` for the period: with `--by-day` for Days, Trend and Calendar, and with `--rentals` for Timeline.
- **An estimate is hatched in its marketplace's colour** in every chart, and beside its amount the page says that it is one. A total with one in it says how much of it that is.
- **What was not recorded has a pattern of its own,** thin grey hatching, and is never shown as idle or as zero. In the small charts and in Trend the hatching is as high as the part of the day or week that was not recorded. A day of which nothing was recorded has no hours at all, in no chart, hint or table. If only a part is missing, a zero reads "0.0 h recorded", and the Calendar says "partly known". A line of Trend goes on flat there, because nothing is known to add. Time before the record began is shown like that too, and there a line of hours has not begun. While the machine did not have a GPU, its strip is empty.
- **A day without a figure is not a day without earnings.** The charts of earnings hatch it in the same grey from the top to the bottom, as wide as the part of the marketplaces or days that has none, so that it cannot be taken for an amount. In the Calendar the whole bar is hatched behind the amounts. The page says "no figure" there, and a zero of which a part is missing reads "partly known". For a week it says how many days have none. The average in Trend is that of the days with a figure. The sentence at the top begins with "As far as is known" if a marketplace or a day with a renter has no figure.
- **An amount can be below zero,** if a marketplace takes something back. Columns then go down from the line of zero, a line of Trend runs under it, and in the Calendar the bar goes to the left. Every scale has room for it. A marketplace whose sum is below zero has no part of the whole, and the page says so. In Payouts, an amount below zero is one that you owe.
- **Charts of earnings are in dollars.** What a marketplace pays in something else stands beside them in its own unit, in no chart and in no sum. A marketplace without a figure shows none, which is not the same as zero.
- **No amount stands on a single rental or GPU,** because no marketplace says what one earned.
- **Many short rentals are one block** in the Timeline if they are too close to be told apart. It has the name and the colour of the longest, and says how many more there are and whose. A renter is never drawn as a part of a GPU that was kept. The table under it has the latest 200, and the CSV up to 5000.
- **Changing the view, the period or the measure moves the charts once.** Nothing moves by itself, and nothing moves at all if your system is set to reduce motion.
- **To clear the record, or to turn earnings on or off,** use the buttons under "Earnings and the record". Each begins the command of that name, with the same plan and the same question.

Each mark says what it is if you point at it. With the keyboard, go to a chart with Tab, and from mark to mark with the arrow keys. Every chart's figures are also in a table.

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
| **Not recorded** | The coordinator did not run, could not write, or had a wrong clock. Who had the GPUs then is not known. That time is in no hour, in no share, and is not idle. While the record cannot be written, the time since then counts as this too, until it is written after all. A period can also begin before the record does. That time is missing in the tables, on the page and in `not_recorded_s` too, and the page says how much of it that is. |
| **Earned** | What the marketplace says, or an estimate that is marked `~`. It has two decimals, or more if it would read as zero and is not. Below it stands how many days have no figure. A day that has not come is not one of them. |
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
| Clore.ai | Clore.ai does not report it. The coordinator [estimates it](marketplaces/clore.md#earnings): what each renter pays for a day, for the time that they were there, less the published fee. Always marked `~`. [In one currency](marketplaces/clore.md#earnings): the days on which renters paid in another have no figure, and `usage` says how many they are | Nothing more: the coordinator's key is enough |
| Lium | [Each day's rentals, adjustments and idle pay](marketplaces/lium.md#earnings) of this node in one sum, in dollars, and the payments to your account. A day whose idle pay Lium does not know yet has no figure | Nothing more: the coordinator's key is enough. Lium gives the figures only to accounts that were made with an e-mail address or Google |

hostmux cannot read what was earned on any other marketplace yet. Its hours are counted all the same, and `usage` and the page say that no earnings are read there.

- **For a marketplace that reports, the coordinator asks at most once an hour,** with one request, and less often while the marketplace refuses or fails. If it starts again after the machine's clock was put right, it can ask once more within the hour. The question names this machine and the days, and nothing else. No figure ever leaves the machine.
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
| `paid-clore.json` | What renters on Clore.ai paid by hostmux's count, for each day and currency, less the fee, and when it last looked |
| `….aside-<number>` | A file that could not be read. hostmux keeps it and goes on with a new one, and `usage` says from when |
| `….aside-<number>-clock` | A month's file with times that were ahead of the machine's clock, as it was before they were taken out |

What is older than 400 days is removed, two to four months later. hostmux does not go by the clock alone, because one that is years ahead for a while would remove everything. It counts the 400 days back from the first of the last three months, and only if something was recorded in all three. So after a longer pause nothing is removed until the third month, and **on a machine that is never on in three months in a row, nothing is ever removed.** A clock that is far ahead for about a month, or for several spells in three months in a row, can still remove what is not that old. `sudo hostmux usage clear` removes all of it at any time. The figures of a marketplace that is not asked any more go in the same way, 400 days after the last question. Nothing is sent anywhere. Only root is shown any of it: no marketplace's agent learns what another one had or earned.

**The record decides nothing.** Who has a GPU is in `holds.json` and never here. If the record cannot be written, because the disk is full for example, holds are granted and released as before as long as `holds.json` can be. You get [an alert](status.md#a-command-of-your-own-that-is-told), `status` says so, and what happened meanwhile is written once that works again.

To remove all of it:

```sh
sudo hostmux usage clear
```

It asks for a typed `yes`, cannot be undone, and touches no hold. A new record begins at once. If earnings are on, the marketplace is asked for them again within the hour, so turn them off first if you do not want that. A coordinator that starts again after a clear asks at once. `hostmux uninstall` [leaves the directory](uninstall.md#what-it-leaves).
