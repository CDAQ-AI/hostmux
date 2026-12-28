# Setup

How to prepare a machine with hostmux, what each step does, and what to do when one stops. [How to undo it](uninstall.md) and [what sharing risks](risks.md) have pages of their own.

**What this build can do.** It prepares the machine and starts the coordinator. It cannot connect a marketplace yet, neither CDAQ nor Vast. You can choose one, and setup says that nothing was done for it. No GPU is shared, and none is protected from a double booking, until a build can connect one.

## Before you start

- Ubuntu 22.04 or 24.04, with NVIDIA's driver and Docker installed. Docker has to run as the system's service, not from a snap and not without root.
- 1 GB free for hostmux's records.
- The program at `/usr/local/bin/hostmux`, owned by root. The coordinator is started from there, so nobody else may be able to change it.

A development build (`cargo build` without `--release`) can check a machine and cannot change one.

## The three steps

```sh
sudo hostmux check
sudo hostmux setup
sudo hostmux uninstall
```

`check` reads the machine, shows the plan and stops. It never changes anything. Without `sudo` it cannot read everything once the machine is set up, and says so.

`setup` asks which marketplaces, shows the plan, and asks for a typed `yes`: one for each risk, and one for the plan. Anything else is a no, and nothing is changed.

Each takes `--dry-run`, which shows what it would do and stops. `check --json`, and `setup --answers <file> --dry-run --json`, print the plan for a program.

| Exit status | Meaning |
| --- | --- |
| `0` | Done, or ready to be done |
| `1` | Something failed or could not be read |
| `2` | The options were not understood, or nobody is at a terminal to answer |
| `3` | This build cannot do it |
| `4` | Something has to be put right or decided first. The output says what |

## What it changes

| Step | What it does |
| --- | --- |
| `machine-system`, `machine-driver`, `machine-docker`, `machine-disk`, `machine-ports`, `machine-program` | Look whether the machine can be set up. They change nothing |
| `machine-runtime` | Adds the runtime `nvidia-stock`, which is NVIDIA's own, to `/etc/docker/daemon.json`, and has Docker read the file again. Containers keep running. Only the entry is added: the rest of the file keeps its content and its layout. Planned only for a marketplace that needs it, and none that this build can connect does |
| `machine-user` | Makes the system user `hostmux`, who cannot log in |
| `machine-service` | Writes `/etc/hostmux/coordinator.json` and `/etc/systemd/system/hostmux.service` |
| `machine-coordinator` | Starts the service `hostmux`, now and whenever the machine starts |

Every change is written to `/var/lib/hostmux-setup/changes.json` before it is made. Only root can read that file, because root undoes what it says. Keep it: without it, `uninstall` does not know what to undo.

Setup never replaces a file that it did not write, or that someone changed since. It stops and names it.

## When a run stops

- **A step failed.** What the step had done is undone, and what could not be undone is named. The steps before it stay, and are on record. Put right what the output says, and run `hostmux setup` again to go on, or `hostmux uninstall` to go back.
- **The machine changed after you saw the plan.** Each step looks again just before its turn. If something else is needed than the plan says, the run stops there and shows the new plan.
- **The run was interrupted,** by Ctrl-C or a loss of power for example. Run `hostmux setup` again. It goes on where it stopped.
- **Another run is at work.** Only one can change the machine at a time.

## Answers from a file

`hostmux setup --answers <file> --yes` asks nothing. The file is YAML:

```yaml
format: 1
marketplaces:            # those you choose, and no others
  cdaq:
    listing: later       # create, keep or later
    keys:
      setup_code:
        variable: CDAQ_SETUP_CODE
  vast:
    listing: create
    commitments:
      end_date: 2027-03-01
      minimum_bid: 0.10
    keys:
      coordinator:
        file: /root/vast-coordinator-key
      setup:
        file: /root/vast-setup-key
prices:                  # dollars for one on-demand GPU-hour, by GPU model
  NVIDIA GeForce RTX 4090: 0.42
priority: never_displace # or on_demand_first
rehearse: false
installer_may_report: false
look_for_newer_version: false
accept_risks:            # each by its id
  - vast-dedicated-machines
  - vast-reliability
```

| Field | Meaning |
| --- | --- |
| `format` | Always `1` |
| `marketplaces` | Each one that you choose, with its listing, what you commit to, and where its keys are |
| `prices` | What an on-demand renter pays for a GPU-hour, for each model. Needed only if hostmux makes a listing. It suggests none |
| `priority` | Whether an on-demand renter may take a GPU from another marketplace's interruptible renter. The default is `never_displace`. A build can lack the other one |
| `rehearse` | Whether setup proves at its end that sharing works |
| `installer_may_report` | Whether CDAQ's installer may report its steps to CDAQ |
| `look_for_newer_version` | Whether `status` may look for a newer version |
| `accept_risks` | The risks that you accept. A run that meets another one changes nothing and shows it |

**This build uses `marketplaces`, `priority` and `accept_risks`.** It reads and checks the rest, and nothing in it acts on them yet. Vast is known only to a build made with `--features vast`.

**The file holds no key.** It names the file, by its absolute path, or the variable of the environment that each key is read from. A key's file may be readable by its owner alone (`chmod 600`). Because `sudo` drops most variables, a file is the simpler way. A key is never an option of the command, and no message repeats what the answers file holds.
