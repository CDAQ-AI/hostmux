# Status, repair and alerts

How to see what hostmux is doing, put right what no longer holds, and be told when something needs you.

## What needs you

```sh
sudo hostmux status
```

It changes nothing and asks no marketplace. It asks the coordinator, and shows:

- **each marketplace,** and what is wrong with it if something is;
- **each GPU,** who has it and since when;
- **each hold** with its age;
- **whether sharing works here,** as [How it works](how-it-works.md#whether-sharing-works-here) explains;
- **what needs repair:** the step of setup that no longer holds, the marketplaces that need it, and the command that puts it right;
- **what could not be looked at,** which is neither a yes nor a no;
- **the last alerts** since the coordinator started.

What needs you is said once more at the end, on the error stream, each with what to do.

| Exit status | Meaning |
| --- | --- |
| `0` | Nothing needs you. |
| `4` | Something needs you. The output says what. |
| `1` | The coordinator does not answer although it runs, or the settings or the holds could not be read. So nobody can tell. |

A single step that could not be looked at, or GPUs that could not be read, need you: that is `4`.

`hostmux status --json` prints the same for a program: `status` is `ready`, `needs_attention` or `failed`, as the exit status says, and `problems` has what needs you in sentences. `marketplaces`, `gpus`, `repairs`, `unclear`, `double_bookings` and `alerts` have the fields that `getReport` has in [the local interface's document](../api/local/openapi.yaml). `holds` lists every hold once, with `age_s`, its age in seconds.

**If the coordinator does not answer,** `status` says so, looks at the steps of setup by itself, and shows the holds that the coordinator wrote down last. `gpus` is then `null`, `since` is `null` in each of `repairs` and `unclear`, and what is wrong at a marketplace is not known. If a start would not succeed, because the holds cannot be read for example, it says that and does not send you to start it.

**Run as root, it also looks ahead.** A coordinator that runs has read its settings, its keys and its holds long ago. If it would not come up again with what is on the disk now, `status` says why and what to do, and so does `repair`. Only the hostmux in `/usr/local/bin` can tell: another copy says that it cannot. It says too if a setup was cut off before the coordinator had read what it wrote: `hostmux setup` goes on with it.

**If `holds.json` is gone or damaged while the coordinator runs, do not start the coordinator again.** Only the running one still knows who has a GPU. The next one would know of nobody, and could give a renter's GPU to somebody else. `status` still shows who has one. Wait until no marketplace has a renter on this machine, and only then stop it, move the file away if it is there, and start it.

**If the coordinator is stopped and `holds.json` is gone,** nobody on this machine knows any more who has a GPU, and `status` shows no holds. If the coordinator ever ran here, holds may be lost. `status` and `repair` say so. Make sure first that no marketplace has a renter on this machine, and only then start it. `hostmux setup` starts it too, and does not warn you.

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

`repair` looks at the same steps, shows what it would do, and does it after your yes. It takes nobody's word for what is wrong: it reads the machine itself.

- **Each step is repaired by itself.** If one fails, it is taken back, and the others are still repaired.
- **It names what it cannot do,** such as a key that is gone, with the command that does.
- **It never stops a coordinator that could not come back.** To put back the service starts the coordinator again, which keeps every hold. The plan says so. Before that, `repair` looks whether a start would succeed: the program, the service, the settings, the key and the holds. If not, or if it cannot tell, it leaves that step, the coordinator goes on, and you are told why. `hostmux setup` does the same.
- **It does not start the coordinator.** You may have stopped it on purpose. It says so if it does not run, and `systemctl start hostmux` starts it.
- **What it changes is on the record,** so `hostmux uninstall` undoes it.

Both need root. It exits with `0` if every step holds, or if the plan of a dry run would put all of it right, with `4` if there was no yes or something is left for you, and with `1` if a step could not be repaired or read.

**The coordinator never repairs.** If you want repairs without being asked, `hostmux repair --yes` is for a scheduler of your own. It says yes to whatever the plan is at that moment, which can be to change Docker's configuration again after somebody changed it on purpose.

## Alerts

The coordinator tells you when something begins and when it ends, once each. After it has started again, it tells once more of what is still wrong. An alert goes to `status`, to the service's log, `journalctl -u hostmux`, and to a command of yours if you name one.

### A command of your own

Put a file `/etc/hostmux/alerts.json` there, which belongs to root, which everybody can read and nobody else can write (`chmod 644`):

```json
{ "format": 1, "command": "/usr/local/sbin/tell-me" }
```

It counts from the next alert on. Nothing has to be started again. `hostmux status` says which command is used, or why none is.

The command is started once for each alert, with the alert as one line of JSON on its standard input:

```json
{"format":1,"at":"2027-01-31T09:05:00Z","kind":"repair_needed","marketplaces":["cdaq"],"gpu":null,"step":"machine-runtime","command":"hostmux repair","message":"..."}
```

| `kind` | When |
| --- | --- |
| `double_booking` | Renters of two marketplaces were seen on one GPU |
| `repair_needed` | A step of setup no longer holds. `step` and `command` say which and what to run |
| `repaired` | It holds again |
| `key_refused` | A marketplace refuses the key, or the key may not do what is needed |
| `marketplace_unreachable` | A marketplace does not answer |
| `marketplace_failed` | It answers, and something that it says or does is wrong |
| `marketplace_recovered` | All of that is over |
| `notice` | Something at a marketplace that you should know and that stops nothing |
| `machine_unreadable` | The GPUs cannot be read |
| `machine_recovered` | They can be read again |
| `gpu_gone` | A GPU that somebody has is gone from the machine |
| `storage_failed` | The coordinator cannot write to its disk |
| `still_blocked` | A marketplace still shows a block that was taken off |
| `not_watched` | A marketplace is named in the holds and not in the settings |

`message` is for a person and can change. Ignore a field or a `kind` that you do not know. No alert holds a key.

- **It runs as the user `hostmux`,** as the coordinator does, in the sandbox of its service: it can write nowhere but in the coordinator's own directory and in a `/tmp` of its own, and cannot see `/home` or `/root`. That user can do through Docker what root can, so the command must be a program that root alone can change, in directories that root alone can change, with no link in its path. The user `hostmux` has to be able to read it and run it, and to enter each directory above it, as with `chmod 755`. It cannot be in `/home`, `/root` or `/run/user`, which the service does not see. Any other is not run, and `status` says why.
- **It gets no arguments** and nothing of the service's environment: only `PATH`, `HOME` and `LC_ALL`. If it needs a secret of yours, have it read a file that the group `hostmux` can read.
- **It cannot delay a grant.** Alerts wait in line for it, 64 at most, and it runs once at a time. After 30 seconds it is stopped, with what it started in its own process group. What leaves that group goes on, and so does what a command leaves behind when it ends by itself, until the service stops. So start nothing in the background. What it prints is thrown away.
- **If it fails,** or if an alert was left out, the service's log says so. It is not tried again.

A test of it: `echo '{"format":1,"kind":"test","message":"test"}' | sudo -u hostmux /usr/local/sbin/tell-me`.

An uninstall leaves this file, because setup did not write it, and with it the directory `/etc/hostmux`.
