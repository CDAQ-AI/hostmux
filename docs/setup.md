# Setup

How to prepare a machine with hostmux, what each step does, and what to do when one stops. [How to undo it](uninstall.md) and [what sharing risks](risks.md) have pages of their own.

**What a build can do.** Every build prepares the machine and starts the coordinator. One made with `--features vast` also connects [Vast](marketplaces/vast.md), and with `--features vast,vast-listing` it can make your [listing](listing.md) there. No build can connect CDAQ yet: you can choose it, and setup says that nothing was done for it. So no GPU is shared with CDAQ yet. One made with `--features clore` connects [Clore.ai](marketplaces/clore.md) and can make your listing there. That is tested against a double of Clore.ai alone, and was never tried on Clore.ai itself. One made with `--features lium` does the same for [Lium](marketplaces/lium.md), where it can change your price, and that was never tried on Lium itself either. A release is made without both, and shows them as coming soon. Connecting Vast is tested against a double of Vast. An earlier build also connected Vast itself on one real host with one GPU, and [blocked the GPU and saw renters there](marketplaces/vast.md#what-was-seen-on-a-real-host).

## Before you start

- Ubuntu 22.04 or 24.04. If NVIDIA's driver, Docker, NVIDIA's container toolkit or Vast's own software is missing, setup [offers to install it](#a-fresh-machine), and Clore.ai's in a build that connects it. If Docker is there, it has to run as the system's service, not from a snap and not without root.
- 1 GB free for hostmux's records.
- The program at `/usr/local/bin/hostmux`, owned by root. The coordinator is started from there, so nobody else may be able to change it, or any directory that it is in.

A development build (`cargo build` without `--release`) can check a machine and cannot change one.

## The three steps

```sh
sudo hostmux check
sudo hostmux setup
sudo hostmux uninstall
```

`check` reads the machine, shows the plan and stops. It never changes anything. Without `sudo` it cannot read everything once the machine is set up, and says so.

`setup` asks which marketplaces, shows the plan, and asks for a typed `yes`: one for each risk, one for each step that installs something, and one for the plan. Anything else is a no, and nothing is changed.

Each takes `--dry-run`, which shows what it would do and stops. Run that with `sudo` too, so that it can read everything. `check --json`, and `setup --answers <file> --dry-run --json`, print the plan for a program. They print JSON for a failure as well: `status` is `failed`, `needs_attention` or `not_in_this_build`, and `problem` says why. Only options that are not understood give no JSON.

| Exit status | Meaning |
| --- | --- |
| `0` | Done, or ready to be done |
| `1` | Something failed or could not be read |
| `2` | The options were not understood, or nobody is at a terminal to answer |
| `3` | This build cannot do it: it is a development build, or it was made without a marketplace or a priority that was chosen |
| `4` | Something has to be put right or decided first. The output says what |

## A fresh machine

If something is missing that the rest needs, setup first does a part that only installs it. [What setup installs](installers.md) says what each installer does to the machine. **This was not tried on a real fresh machine yet,** and hostmux cannot undo it.

| Step | What it does |
| --- | --- |
| `install-driver` | Installs NVIDIA's driver from NVIDIA's package source. **You start the machine again after it.** hostmux never does |
| `install-docker` | Installs Docker from Docker's package source |
| `install-toolkit` | Installs NVIDIA's container toolkit from NVIDIA's package source |
| `install-vast` | Runs Vast's own installer, with the command that Vast's console gives you, if you chose Vast. It changes Docker's storage and your disks, and Vast's self-test [lists the machine](installers.md#vasts-self-test-lists-your-machine) for a time after it |
| `install-clore` | Runs [Clore.ai's own installer](installers.md#cloreais-software), with the token of a new server, if you chose Clore.ai in a build that connects it. It comes in a part of its own, after Vast's |

Each needs a `yes` of its own. Such a part ends with the exit status `4`, because something is left: run the same command again, with the same answers, for the next part. It asks for a price, a listing and the marketplace's other keys only once the machine is that far.

If you would rather install it yourself, do that, and run setup then, also after a step of its own that failed. It takes a driver, a Docker or a toolkit of yours that works. If a step of its own was cut, it goes on with that only if nothing points to an installation of yours, and stops if both are there. If you finish by hand with the same packages as hostmux's, install all that its step names. [What setup installs](installers.md#the-rules-it-keeps) has the rules.

## What it changes

| Step | What it does |
| --- | --- |
| `machine-system`, `machine-driver`, `machine-docker`, `machine-disk`, `machine-ports`, `machine-program` | Look whether the machine can be set up. They change nothing |
| `machine-watched` | Looks whether the coordinator knows a marketplace that this build cannot connect, and stops if so. New settings would drop it. The blocks on one that it watches would stay, and the agent of one that asks hostmux could ask for nothing any more. It looks in the settings, asks the coordinator that runs, and looks who has a GPU. If the settings are gone and the coordinator runs and does not answer, nobody can tell, and setup stops too. If the settings are gone and the coordinator is stopped, setup goes on, because no coordinator starts without settings and only one that runs can end a hold. The plan then says whose hold stays and which `hostmux release` ends it. That is also the way if the coordinator would not come up with what is there, because a key is gone for example: setup says what is missing and how you put it there without setup, a key too, which keeps that marketplace. Or you stop the coordinator, move the settings away and run setup again; no GPU is protected from a double booking meanwhile. Setup does not name that second way if somebody edited the settings and they have a marketplace watched, or another number of this machine there, that setup did not write, because setup would forget it. Nor does it if a marketplace's own check stops setup It changes nothing |
| `machine-runtime` | Adds the runtime `nvidia-stock`, which is NVIDIA's own, to `/etc/docker/daemon.json`, and has Docker read the file again. Containers keep running. Only the entry is added: the rest of the file keeps its content and its layout. **Docker reads the whole file,** so whatever else was changed in it since Docker last read it takes effect too. Planned only for a marketplace that needs it, and none that a build can connect today does: Vast does not. The program and the directories that it is in have to be root's alone, because Docker starts it as root |
| `machine-user` | Makes the system user `hostmux`, who cannot log in |
| `machine-service` | Makes `/etc/hostmux`, writes `/etc/systemd/system/hostmux.service`, and has systemd read its files again |
| `machine-holds` | Makes `/var/lib/hostmux` and writes `holds.json` there, in which the coordinator keeps who has each GPU, with nobody in it. Only the first time. If the settings or setup's record say that there was one, and it is gone or damaged, setup stops and names [the way back](status.md#if-the-holds-are-lost), because it cannot know who had a GPU |
| `machine-settings` | Writes `/etc/hostmux/coordinator.json`, after the keys that it names. It also names the steps that the coordinator [looks at again](status.md#what-the-coordinator-looks-at). For this file and for the one before, a coordinator that runs already starts again, keeps every hold, and has to stay up. If it does not, the old file is put back, and setup says so if it does not run with that either. Before each new start setup looks whether it would succeed, with the program, the service, the settings, the keys and the holds that are there. If something is missing that a later step writes, the start waits for that step. If setup is cut off before a start that is due, the next setup makes it. If it is something that setup does not write, setup names it and changes nothing |
| `machine-coordinator` | Starts the service `hostmux`, now and whenever the machine starts |
| `vast-machine` | Looks whether Vast's software is here, and which number Vast gave this machine. It changes nothing. It also stops a run that would leave the coordinator without Vast, or with another number, while its blocks may still be there: `hostmux uninstall` comes first then |
| `vast-self-test` | Looks whether Vast's self-test runs, which Vast's installer starts. It [lists the machine and ends the listing again](installers.md#vasts-self-test-lists-your-machine), so setup stops until it has ended. It changes nothing |
| `vast-key` | Asks Vast what the coordinator's key can do, and refuses one that can list or price, or that cannot block. Then writes it to `/etc/hostmux/vast.key`, which only `hostmux` can read. A run that finds the key there checks it again. To give the coordinator another key, remove that file and run setup. Setup asks you to if Vast refuses the key, if it can do too much or too little, or if the file belongs to another user or others may read it |
| `vast-listing` | Makes, changes or keeps your listing. A build that cannot list shows what to enter instead. [Listing](listing.md) has every value. It comes last, when the coordinator runs, and cannot be undone |

The steps for Clore.ai are on [its own page](marketplaces/clore.md#connecting-it), and so are [those for Lium](marketplaces/lium.md#connecting-it).

At its end, setup says for each marketplace whether the machine can be rented there now, as `hostmux verify` does. Then comes the rehearsal, if you asked for one. A rehearsal that fails or cannot tell gives setup's exit status, `4` or `1`. What was set up stays.

**The service's user can do what root can.** The coordinator runs as `hostmux` in the group `docker`, because it reads from Docker which containers run. Docker lets everyone in that group start a container with the whole machine in it. So whoever gets control of the coordinator has the machine.

**If nothing is missing, setup still has to know that the coordinator goes by the settings.** If it runs and does not answer, setup says so and exits with `1`, and so does `check`. One that has just started may need a minute. If it answers and does not say it, as an older one, they name the restart and exit with `4`.

Every change is written to `/var/lib/hostmux-setup/changes.json` before it is made. Only root can read that file, because root undoes what it says. Keep it: without it, `uninstall` does not know what to undo.

Setup never replaces a file that it did not write, or that someone changed since. It stops and names it.

## A newer program

**Setup does not notice a new program by itself.** [`hostmux upgrade`](upgrade.md) puts one in place and starts the coordinator with it, once there is a release. By hand it is yours to do: after you put a newer `hostmux` in the place of the old one, the coordinator goes on with the old one until it starts again. Run `sudo hostmux status` first: it says if the coordinator would not come up again, or would lose its holds. If it names nothing of that kind, `sudo systemctl restart hostmux` keeps every hold.

**A setup that writes new settings or a new file for systemd starts the new program too,** because the coordinator starts again. If that fails, setup puts the old files back and not the old program. So keep a copy of the old program until the new one runs, and put it back yourself if setup says that the coordinator is down.

## When a run stops

- **A step failed.** What this run had done of the step is undone, and what could not be undone is named. What an earlier run had set up stays as it was: a repair that fails does not switch the coordinator off. If the coordinator ran before and does not stay up with the old files either, setup says so: put that right first, because no new rental is blocked elsewhere meanwhile. The steps before it stay, and are on record. Put right what the output says, and run `hostmux setup` again to go on, or `hostmux uninstall` to go back.
- **The machine changed after you saw the plan.** Each step looks again just before its turn. If something else is needed than the plan says, the run stops there and shows the new plan, with its digest if the answers came from a file and nothing is in the way.
- **The run was interrupted,** by Ctrl-C or a loss of power for example. Run `hostmux setup` again. It goes on where it stopped. If it was stopped in the moment in which it made the user, setup says that the user is not as it should be: run `hostmux uninstall` first, which knows about it.
- **Another run is at work.** Only one can change the machine at a time.

## Answers from a file

A run with a file of answers asks nothing. Look at the plan first, and then say yes to that plan:

```sh
sudo hostmux setup --answers <file> --dry-run
sudo hostmux setup --answers <file> --yes --plan <digest>
```

The dry run prints the digest of its plan. It covers the steps and every change in them, the risks with their texts, and the answers with where each key is read from. Accepting a risk or an installation in the file does not change it. For Vast's installer it covers the SHA-256 of the file that was fetched. If the plan is another one by the time of the second command, nothing is done: it prints the plan as it is now, with a digest of its own, and exits with `4`. That is also what the same command does once it has succeeded, because nothing is left to do then, and after a step that failed, if the ones before it were done. Run the dry run again to go on.

**The digest does not cover everything.** It stays the same if one of these changes:

- what is in the file or the variable that a key is read from;
- other changes in Docker's configuration that Docker has not read yet, and which take effect with setup's;
- the program, if another build has the same version;
- which version of a package is the newest one when apt installs it, and what Vast's installer fetches itself.

**Without `--plan`, `--yes` accepts the plan as it is at that moment,** which can be another one than you saw.

The file may belong to root or to you, and nobody else may be able to write it. Ubuntu usually makes a new file that its group can write too, and setup refuses it until you run `chmod go-w <file>`. It is YAML:

```yaml
format: 1
marketplaces:            # those you choose, and no others
  cdaq:
    listing: later       # create, change, keep or later
    keys:
      setup_code:
        variable: CDAQ_SETUP_CODE
  vast:
    listing: create
    ports: 40000-40200   # only for Vast's installer
    commitments:
      end_date: 2027-03-01
      minimum_bid: 0.10
    keys:
      coordinator:
        file: /root/vast-coordinator-key
      setup:
        file: /root/vast-setup-key
      install_command:   # only for Vast's installer
        file: /root/vast-install-command
prices:                  # dollars for one on-demand GPU-hour, by GPU model
  NVIDIA GeForce RTX 4090: 0.42
priority: never_displace # or on_demand_first
rehearse: false
installer_may_report: false
look_for_newer_version: false
accept_risks:            # each by its id
  - vast-dedicated-machines
  - vast-reliability
accept_installs:         # each step that installs, by its name
  - install-driver
  - install-vast
```

| Field | Meaning |
| --- | --- |
| `format` | Always `1` |
| `marketplaces` | Each one that you choose, with its [listing](listing.md), what you commit to, the values under [`advanced`](listing.md#simple-or-advanced) if you want others than the usual ones, and where its keys are. With `listing: keep` neither `commitments` nor `advanced` may be there, because the listing stays as it is. `machine` is the marketplace's number or ID for this machine, only for when setup says that it cannot find it. `ports` is the range that [Vast's installer](installers.md#vasts-software) is given, and is not used after it |
| `prices` | Your price for one on-demand GPU-hour, for each model. Needed only for `listing: create` and `listing: change`. It suggests none |
| `priority` | Whether an on-demand renter may take a GPU from another marketplace's interruptible renter. The default is `never_displace`. A build can lack the other one. [`hostmux set priority`](priority-and-reserve.md) changes it later |
| `rehearse` | Whether setup shows at its end that sharing works, by a [rehearsal](how-it-works.md#whether-sharing-works-here). Not again on a machine on which one has passed. After a hold that ended well it is still offered |
| `installer_may_report` | Whether CDAQ's installer may report its steps to CDAQ |
| `look_for_newer_version` | Whether `status` may [ask GitHub for a newer version](upgrade.md#whether-there-is-a-newer-version). Without `true` it does not |
| `accept_risks` | The risks that you accept, `two-watched` too if you choose two marketplaces that do not ask. A run that meets another one changes nothing and shows it |
| `accept_installs` | The steps that may [install something](#a-fresh-machine). A run that needs another one changes nothing and shows it. A step that is not needed may be there |

**No build uses `installer_may_report` yet.** It is read and checked, and nothing acts on it. `look_for_newer_version` does something only in a build that can fetch a release. Vast is known only to a build made with `--features vast`, and Clore.ai only to one made with `--features clore`, and Lium only to one made with `--features lium`.

**The keys are read before the plan,** also in a dry run and in `check --answers`, because Vast has to say what a key can do and what is listed. That takes some seconds. Nothing is written to Vast by it.

**The file holds no key.** It names the file, by its absolute path, or the variable of the environment that each key is read from. A key's file may be readable by its owner alone (`chmod 600`). If others could read it, revoke that key and make another. Because `sudo` drops most variables, a file is the simpler way. A key is never an option of the command, and no message repeats what the answers file holds.
