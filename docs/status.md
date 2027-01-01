# Status, repair and alerts

How to see what hostmux is doing, put right what no longer holds, and be told when something needs you.

## What needs you

```sh
sudo hostmux status
```

It changes nothing and asks no marketplace. If you said in setup that it may, it asks GitHub [whether there is a newer version](upgrade.md#whether-there-is-a-newer-version). It asks the coordinator, and shows:

- **each marketplace,** and what is wrong with it if something is. Of one whose own agent asks, hostmux knows only that it answers that agent, not whether the agent runs;
- **each GPU,** who has it and since when, and in a build that keeps [a record](usage.md), for how long a free one has been idle;
- **each hold** with its age;
- **whether sharing works here,** as [How it works](how-it-works.md#whether-sharing-works-here) explains;
- **what needs repair:** the step of setup that no longer holds, the marketplaces that need it, and the command that puts it right;
- **what could not be looked at,** which is neither a yes nor a no;
- **the last alerts** since the coordinator started.

What needs you is said once more at the end, on the error stream, each with what to do.

| Exit status | Meaning |
| --- | --- |
| `0` | Nothing needs you. |
| `4` | Something needs you, such as a coordinator that does not run, or a file of holds that is gone or damaged. The output says what. |
| `1` | The coordinator does not answer although it runs, or the settings or the holds could not be looked at. So nobody can tell. |

To see the same in a browser, kept current by itself, use [`hostmux ui`](web.md#how-the-machine-stands).

A single step that could not be looked at, or GPUs that could not be read, need you: that is `4`.

`hostmux status --json` prints the same for a program: `status` is `ready`, `needs_attention` or `failed`, as the exit status says, and `problems` has what needs you in sentences. `notes` has what is good to know and needs nothing. `marketplaces`, `gpus`, `repairs`, `unclear`, `double_bookings`, `too_many_rented` and `alerts` have the fields that `getReport` has in [the local interface's document](../api/local/openapi.yaml). A coordinator that keeps [a record](usage.md) adds `idle_since` to a free GPU. `holds` lists every hold once, with `age_s`, its age in seconds.

**If the coordinator does not answer,** `status` says so, looks at the steps of setup by itself, and shows the holds that the coordinator wrote down last. `gpus` is then `null`, `since` is `null` in each of `repairs` and `unclear`, and what is wrong at a marketplace is not known. If a start would not succeed, because the holds cannot be read for example, it says that and does not send you to start it.

**After a crash systemd starts the coordinator again by itself,** two seconds later. In between no GPU is protected from a double booking, so `status` exits with `4`. It says that systemd is starting it again, and to look again in a moment. If it stays so, `journalctl -u hostmux` says why it ends.

**Run as root, it also looks ahead.** A coordinator that runs has read its settings, its keys and its holds long ago. If it would not come up again with what is on the disk now, `status` says why and what to do, and so does `repair`. Only the hostmux in `/usr/local/bin` can tell: another copy says that it cannot. It says too if a setup was cut off before the coordinator had read what it wrote: `hostmux setup` goes on with it.

**It compares the coordinator's settings with two others,** and so does `repair`, as root only: with those that setup wrote last, and with those that the coordinator read when it started. The coordinator reads them only then, and tells the host the SHA-256 of what it read. So if you changed the file, or put an earlier one back, both commands know whether it goes by it:

| The file is | The coordinator goes by it | It goes by others |
| --- | --- | --- |
| What setup wrote last | Nothing is said. | Exit status `4`. `sudo systemctl restart hostmux` has it read the file, and keeps every hold. |
| Changed by you or put back | It is told as a fact, and needs nothing: `0`. | Exit status `4`. If the file is to stay as it is, the same command has it read. If not, go on as below. |
| Changed, with another number for this machine on a marketplace | Exit status `4`. Run `hostmux uninstall` first, which looks for blocks under both numbers, and then `hostmux setup`. | The same. |

If the coordinator would not come up again with the file, the restart is not named: put right first what `status` says is in its way.

To have settings that you changed as setup writes them:

- If setup can go on from what is there, `hostmux setup` goes on with your answers, and `hostmux add` with a marketplace keeps what the file says.
- If it cannot, move the file away, and `hostmux setup` writes it anew.
- If the file names a marketplace in `cooperating` that your build cannot connect, leave it where it is. Setup would write settings without that marketplace, and its agent could ask for nothing any more. So `status` and `repair` do not send you there, and `setup` refuses. Change in the file what has to change, and `sudo systemctl restart hostmux` has it read.

A coordinator does not always say what it read:

| The coordinator | The file is what setup wrote last | The file was changed |
| --- | --- | --- |
| Is stopped, or is between two starts | It reads the file when it starts, so nothing is said of the file. That it does not run is `4`. | `4`, with how to go on. |
| Runs and gives no answer | Nobody can tell: `1`. | `1`. |
| Answers and does not say it, as an older one that goes on after you put a newer hostmux in its place | `4`. `sudo systemctl restart hostmux` has the file read. | `4`, with how to go on. |

**A coordinator that has just started answers only after its first look at the machine and the marketplaces,** which can take a minute. Ask again then. If it still gives no answer, `sudo hostmux status` names the restart. `setup`, `add` and `set priority` say the same, with the same exit status, where nothing else is left to do. What is missing, they do all the same.

If setup's record is gone, only the coordinator can be compared with.

If the settings themselves are gone, `status` still shows the holds that the coordinator wrote down last. New settings end none of them.

**If `holds.json` is gone or damaged while the coordinator runs, leave the coordinator running.** It has every hold in memory, and writes the file again when a hold begins or ends. `status` still shows who has a GPU. A new start would fail: no coordinator starts without that file, because it would know of nobody, and could give a renter's GPU to somebody else. If the whole directory is gone, the coordinator that runs cannot write there and takes no new hold. Wait until no marketplace has a renter on this machine, stop it with `sudo systemctl stop hostmux`, and go on as below.

**If the coordinator is stopped and `holds.json` is gone or damaged,** it does not start, also not with the machine, and no GPU is protected from a double booking meanwhile. `status`, `repair` and `setup` say so, and none of them writes a new file. [`hostmux repair --lost-holds`](#if-the-holds-are-lost) does.

`hostmux status --changes` lists what setup changed on this machine, from its record, and nothing else. `hostmux uninstall` undoes just that.

It shows what the coordinator saw at its last look, a few seconds ago. Whether a renter can rent the machine now is a question for the marketplaces: `hostmux verify` asks them.

## What the coordinator looks at

Other software on the machine can undo what setup did: an update that writes Docker's configuration anew, or an installer that runs again. The coordinator looks at these steps every three minutes:

| Step | What it looks for | What puts it right |
| --- | --- | --- |
| `machine-user` | The user `hostmux` is there | `hostmux repair` |
| `machine-service` | The coordinator's service is as setup installed it | `hostmux repair` |
| `machine-runtime` | Docker still has the runtime that a marketplace's agent needs. Only with such a marketplace | `hostmux repair` |
| `vast-key` | The file with Vast's key is there, belongs to the coordinator, and nobody else can read it | `hostmux setup`, which needs the key |

It reads the machine only. It asks no marketplace for this, does not need root, and changes nothing.

- **Two looks have to find it,** at least 30 seconds apart, because a file can be missing for a moment while it is replaced.
- **New holds that need the step are refused** from then on. A hold needs the steps of its own marketplace, and those of each marketplace that hostmux watches, because its GPUs are blocked there. A step that only one agent needs stops that agent alone.
- **Whoever has a GPU keeps it,** and its blocks stay.
- **A look that finds an error is no answer.** If a file cannot be read or Docker does not answer, `status` says that it cannot be told, and what was known before still counts.
- **It ends by itself** once the step holds again, whoever put it right. The coordinator looks every 30 seconds while something is wrong.

The steps are named in `checks` in the coordinator's settings, which setup writes. A machine that was set up by an older build has none there until you run `hostmux setup` again.

It does not see everything. It looks at files, users and Docker's list of runtimes. It does not notice that the service no longer starts with the machine, after a `systemctl disable hostmux`: `hostmux setup` puts that right.

## Repairing

```sh
sudo hostmux repair --dry-run
sudo hostmux repair
```

`repair` looks at the same steps, shows what it would do, and does it after your yes. It takes nobody's word for what is wrong: it reads the machine itself. It asks the coordinator only which settings it read, and tells you if they are others than those in the file.

- **Each step is repaired by itself.** If one fails, it is taken back, and the others are still repaired. If systemd does not answer whether the coordinator stays up afterwards, the step stays as it is and `repair` ends with `1`.
- **It names what it cannot do,** such as a key that is gone, with the command that does.
- **It never stops a coordinator that could not come back.** To put back the service starts the coordinator again, which keeps every hold. The plan says so. Before that, `repair` looks whether a start would succeed: the program, the service, the settings, the key and the holds. If not, or if it cannot tell, it leaves that step, the coordinator goes on, and you are told why. `hostmux setup` does the same.
- **It does not start the coordinator.** You may have stopped it on purpose. It says so if it does not run, and `systemctl start hostmux` starts it. After a crash systemd does that by itself, and `repair` says so.
- **It does not write the coordinator's settings, and does not have them read.** If they are not those that setup wrote last, or the coordinator goes by others, it says so and [what goes on from there](#what-needs-you).
- **What it changes is on the record,** so `hostmux uninstall` undoes it.

Both need root. It exits with `0` if every step holds, or if the plan of a dry run would put all of it right. It exits with `4` if there was no yes or something is left for you, also if every step holds: a coordinator that does not run, settings that the coordinator has not read, or that it may not have read, or a marketplace that is [not connected and whose key is still there, or on which blocks may be left](add-and-remove.md#remove). It exits with `1` if a step could not be repaired or read, or if the coordinator runs and does not answer, unless this repair has just started it again.

### If the holds are lost

`/var/lib/hostmux/holds.json` says who has each GPU. For a marketplace whose agent asks hostmux, nothing else on the machine says it. Setup writes the first one, before anything else that the coordinator needs. So if the settings or setup's record are there and the file is not, it was lost, also if the whole directory or all of `/var` is gone.

```sh
sudo hostmux repair --lost-holds --dry-run
sudo hostmux repair --lost-holds
```

It shows, and changes nothing until you type `yes`:

- **what the damaged file still says.** A hold that can be read whole stays. One that can be read in part, or that `hostmux release` could not end by its name, is named, and is lost. One that was still being made is named and dropped: its agent was never told that it had the GPUs;
- **what else is lost:** whether sharing works here, which renters the coordinator last saw, and which steps of setup no longer hold, each only if the file does not say it any more;
- **what runs on each GPU now:** processes that compute, and containers that were given it;
- **what each marketplace says that hostmux can ask.** The coordinator finds those renters again by itself;
- **which marketplaces it cannot ask.** Look there yourself whether you have a renter now.

**The risk is a double booking.** The coordinator then gives out every GPU whose renter it does not know, and takes its blocks for them away. If a renter is still there, somebody else can get the same GPU. If you are not sure, wait until no marketplace has a renter on this machine.

**GPUs that you [keep for a marketplace](priority-and-reserve.md#gpus-that-you-keep-for-one-marketplace) are in the same file.** If it is gone, they are not kept any more. Run `hostmux reserve` again once the coordinator runs.

**A rehearsal that failed can be forgotten.** After one, every hold is refused until a rehearsal passes. If the file is gone, or that part of it cannot be read, the new file does not know it, and holds are given again. So run `sudo hostmux verify --rehearse` once the coordinator runs. If the damaged file still says that sharing failed, that stays, and the output says so.

**If the file cannot be read at all,** because the disk fails or the file is larger than 1 MiB, that is not taken for damage: the file may hold everything. `repair --lost-holds` changes nothing then and exits with `4`. While the coordinator runs, leave it running. Try again and look at the disk. If it stays so and the coordinator does not run, move the file to another place, keep it, and run `repair --lost-holds` again. It then goes on as if the file was gone.

After your yes the damaged file is kept beside the new one, as `holds.json.damaged-` and some letters, and the coordinator is started. If it does not start or stay up, the file and the service are put back as they were, and the output says so if one of them could not be. If systemd does not answer whether it stays up, both are left, because the coordinator may work. If something else has the name of the copy, nothing is changed. If something else is missing too, such as the settings, it is not started, and you are told so before the yes and what puts that right.

There is no `--yes` for it, so no scheduler can do it. It refuses while the coordinator runs, or if systemd does not answer whether it does, and where nothing is lost. If the file changes before the service has stopped, it writes nothing. It also refuses if the machine's clock is before 2026, because new holds are numbered by it. It exits with `0` once the coordinator runs, or if a dry run shows what it would do, with `4` if something is left for you, and with `1` if it failed.

**The coordinator never repairs.** If you want repairs without being asked, `hostmux repair --yes` is for a scheduler of your own. It says yes to whatever the plan is at that moment, which can be to change Docker's configuration again after somebody changed it on purpose.

## Clearing a hold

```sh
sudo hostmux release <hold>
```

A hold ends when the marketplace's agent releases it. If the agent forgot it, or was removed, the hold stays, and nobody else gets its GPUs. `hostmux status` shows each hold with its name, such as `cdaq-12`, and its age.

`release` shows the hold, who has it and since when, and asks for a typed `yes`. **Clearing it frees the GPUs on every marketplace, and a renter still running there would then be double-booked.** So look at the marketplace first. After the yes hostmux looks at the machine. If a process computes on one of the GPUs, or a running container was given one, or that cannot be read, it says so and asks for a second `yes`. A machine that shows nothing is no proof that the renter has gone: one whose container is stopped can start it again. A hold that only [keeps a GPU for a marketplace](priority-and-reserve.md#gpus-that-you-keep-for-one-marketplace) has no renter of its own, so one `yes` is enough there.

It needs root and somebody at a terminal, and has no `--yes`. It clears the hold through the coordinator, so the coordinator has to run. A rehearsal that was cut off is better ended by `hostmux verify --rehearse`, which then makes a new one.

## Alerts

The coordinator tells you when something begins and when it ends, once each. After it has started again, it tells once more of what is still wrong. An alert goes to `status`, to the service's log, `journalctl -u hostmux`, and to a command of yours if you name one.

### A command of your own

Put a file `/etc/hostmux/alerts.json` there, which belongs to root, which everybody can read and nobody else can write (`chmod 644`):

```json
{ "format": 1, "command": "/usr/local/sbin/tell-me" }
```

The file is yours: `hostmux uninstall` does not remove it, and [says so](uninstall.md#what-it-leaves). It counts from the next alert on. Nothing has to be started again. `hostmux status` says which command is used, or why none is.

The command is started once for each alert, with the alert as one line of JSON on its standard input:

```json
{"format":1,"at":"2027-01-31T09:05:00Z","kind":"repair_needed","marketplaces":["cdaq"],"gpu":null,"step":"machine-runtime","command":"hostmux repair","message":"..."}
```

| `kind` | When |
| --- | --- |
| `double_booking` | Renters of two marketplaces were seen on one GPU. Or a marketplace rented out more GPUs than others have left, and does not say which: then `gpu` is null, and `marketplaces` has that one alone |
| `repair_needed` | A step of setup no longer holds. `step` and `command` say which and what to run |
| `repaired` | It holds again |
| `key_refused` | A marketplace refuses the key, or the key may not do what is needed |
| `marketplace_unreachable` | A marketplace does not answer |
| `marketplace_failed` | It answers, and something that it says or does is wrong |
| `marketplace_recovered` | All of that is over |
| `notice` | Something at a marketplace that you should know and that stops nothing, such as a renter on a GPU that is kept for another marketplace |
| `machine_unreadable` | The GPUs cannot be read |
| `machine_recovered` | They can be read again |
| `gpu_gone` | A GPU that somebody has is gone from the machine |
| `storage_failed` | The coordinator cannot write to its disk |
| `usage_not_recorded` | The [rental record](usage.md) cannot be written. Holds go on. Only from a build with the feature `usage` |
| `still_blocked` | A marketplace still shows a block that was taken off |
| `not_watched` | A marketplace is named in the holds and not in the settings |

`message` is for a person and can change. Ignore a field or a `kind` that you do not know. No alert holds a key.

- **It runs as the user `hostmux`,** as the coordinator does, in the sandbox of its service: it can write nowhere but in the coordinator's own directory and in a `/tmp` of its own, and cannot see `/home` or `/root`. That user can do through Docker what root can, so the command must be a program that root alone can change, in directories that root alone can change, with no link in its path. The user `hostmux` has to be able to read it and run it, and to enter each directory above it, as with `chmod 755`. It cannot be in `/home`, `/root` or `/run/user`, which the service does not see. Any other is not run, and `status` says why.
- **It gets no arguments** and nothing of the service's environment: only `PATH`, `HOME` and `LC_ALL`. If it needs a secret of yours, have it read a file that the group `hostmux` can read.
- **It cannot delay a grant.** Alerts wait in line for it, 64 at most, and it runs once at a time. After 30 seconds it is stopped, with what it started in its own process group. What leaves that group goes on, and so does what a command leaves behind when it ends by itself, until the service stops. So start nothing in the background. What it prints is thrown away.
- **If it fails,** or if an alert was left out, the service's log says so. It is not tried again.

A test of it: `echo '{"format":1,"kind":"test","message":"test"}' | sudo -u hostmux /usr/local/sbin/tell-me`.

An uninstall leaves this file, because setup did not write it, and with it the directory `/etc/hostmux`.
