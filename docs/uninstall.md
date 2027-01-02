# Uninstalling

```sh
sudo hostmux uninstall --dry-run
sudo hostmux uninstall
```

The first shows what would be undone and stops. It also says what would stay and why, as far as it can see: a runtime that a container was made with, for example, or a directory with a file of yours in it. If something stays, the uninstall goes on with the rest and exits with `4`. What the dry run cannot tell, it names as that. If the uninstall cannot tell it either when its turn comes, it stops there and exits with `1`: that and what comes after it in the list are then as they were. The second asks for a typed `yes` and does it. `--yes` says it for you.

To stop with one marketplace and go on with the others, use [`hostmux remove`](add-and-remove.md#remove).

## What it does

It undoes each change in `/var/lib/hostmux-setup/changes.json`, in the order that it shows. It stops the service first, also if you started it again after an uninstall that was cut off, so the coordinator never goes on without its service's file. After that it removes the files that setup wrote, a key after the settings that name it, takes setup's entry out of Docker's configuration, and removes the user. Docker reads its configuration again for its part: containers keep running, and whatever else was changed in the file since Docker last read it takes effect too. A file that was there before is as it was, byte for byte, unless someone else changed it since. Then only setup's own part is taken out.

**It refuses while a marketplace holds a GPU,** and says which one. A GPU that you [keep for a marketplace](priority-and-reserve.md#gpus-that-you-keep-for-one-marketplace) counts too: it names the command that ends that. It also refuses if it cannot read who holds one, or if its record of holds is not there although setup started the coordinator: then [`hostmux repair --lost-holds`](status.md#if-the-holds-are-lost) comes first. If someone gets a GPU just before the service stops, the service is started again.

**It refuses while an installer that setup started still runs,** which can be if setup was ended meanwhile. It names the process: wait for its end.

**It refuses if the service's file is gone,** `/etc/systemd/system/hostmux.service`, while the service is still to start with the machine: systemd does not take it back then. The coordinator goes on running, and the command names what puts the file there again. If that is `hostmux repair` and it holds the file back, because the coordinator would not start again, stop the coordinator with `systemctl stop hostmux` once nobody has a GPU, and repair again.

**It refuses while an agent that asks hostmux is there,** because the agent would ask for GPUs and get no answer, if setup had prepared the machine for that marketplace. It says how you remove the agent. The same goes for a marketplace that the coordinator lets ask and that your build cannot connect: `uninstall` cannot tell whether that agent is still there, so it says how you take the marketplace out of the settings once the agent has stopped. If the settings are gone and the coordinator runs and does not answer, it refuses too, and says how you stop the coordinator first. It looks twice more, because such an agent can come meanwhile. The first time is right after your yes: it stops there, and nothing was changed. The second time is once the service has stopped: it starts the service again, and undoes nothing else. An agent that hostmux never had to do with is left alone. No build connects a marketplace with such an agent yet.

**It does not look at rentals between marketplaces that hostmux only watches.** A renter whom such a marketplace found is no hold, so `uninstall` does not refuse because of one. A block that hostmux made on another marketplace for that renter stays there afterwards, as the next part says.

**It removes no block, and names each one that Vast shows it.** A block on [Vast](marketplaces/vast.md#what-it-does) is a rental of your own. As long as it is there, Vast rents out no GPU that it has. `uninstall` looks for blocks when it shows what it would undo, and again once the service has stopped and can make no new one, before it removes the key that it looks with. It writes down what it found and when, so that a run that is stopped does not lose it. The next run looks again as long as the key is there, and otherwise repeats that with its date. That nothing was found counts for the next run only once the settings or the key have gone: until then the coordinator can have been started again, and if nobody can tell, `uninstall` says so and exits with `4`. It destroys none, because a block may be all that keeps a second renter from a GPU.

- If the dry run names one, you can wait: the coordinator removes its blocks by itself when no other marketplace has a GPU any more. Then uninstall.
- Or go on. The command gives you the number of each instance and where you destroy it, and exits with `4`. Do that once no other marketplace's renter has a GPU here.

**A node that hostmux paused on [Lium](marketplaces/lium.md#taking-it-off-again) stays paused,** in the same way.
- If the coordinator asked for a block and did not see what became of it, it says that too, and exits with `4`, also if the file that says so cannot be read. A block that shows only after `uninstall` has waited for it is not named: look at [your instances](https://cloud.vast.ai/instances/) once more a minute later.
- A key without `instance_read` sees no block at all, and Vast does not say that this is why. So when no block is found, `uninstall` reminds you of it.
- If `/etc/hostmux/coordinator.json` is gone, it looks by what setup had written there, says that this is not sure, and exits with `4`. If you edited the file so that it no longer names Vast or this machine, it looks by both.
- If a `hostmux remove` was stopped before it had ended its blocks, `uninstall` looks there too. If only the key is left and nothing says which machine it was for, it says that it cannot tell, and exits with `4`.
- If Vast cannot be asked, it says so, how to know a block by its label, and also exits with `4`. hostmux is uninstalled all the same.

**A server that hostmux hid on [Clore.ai](marketplaces/clore.md#taking-it-off-again) stays hidden.** `uninstall` names it and exits with `4`. Make it available on Clore.ai's page once no other marketplace's renter has a GPU here.

**It never ends a listing.** It names each listing that setup made, changed or kept, and where you end it. One that was sent without a clear answer may be there, and is named as such. End your listings, or stop renting out the machine on all marketplaces but one, before you uninstall. Without hostmux nothing prevents a double booking.

## What it leaves

- The program, `/usr/local/bin/hostmux`. What an [upgrade](upgrade.md) that was stopped had kept beside the record goes.
- `/var/lib/hostmux`, the coordinator's own records. If your build kept [a rental record](usage.md), it is in there too, with what marketplaces said that you earned: `sudo rm -r /var/lib/hostmux/usage` after the uninstall removes that alone. Remove it if you do not want to use hostmux again. A later setup goes on with it, or makes it anew. It belonged to the user `hostmux`, whose number is free once that user is gone. The next system user that is made on this machine can get the number, and could then read and change these files.
- In Docker's memory, the runtime `nvidia-stock`, if Docker's configuration names no other runtime. Docker keeps what it has when its file no longer speaks of runtimes. Nothing uses it, unless Docker had it as its `default-runtime`: then new containers still start with it. It goes when Docker starts the next time, and it is in no setup's way.
- Whatever was changed since setup made it. It is named, it stays in the record, and the command exits with `4`. Put it right and run the command again. Settings that you edited stay in this way, but a key that they name goes all the same.
- `/etc/hostmux/alerts.json`, if you made one to [have a command given the alerts](status.md#a-command-of-your-own), and with it the directory `/etc/hostmux`. The file is yours, so hostmux does not delete it. The command exits with `4` all the same: the directory is setup's, and stays in the record. If you do not need the file, remove it first. If you removed it afterwards, run the command again.
- The runtime `nvidia-stock`, as long as a container that was made with it is there, running or stopped. Docker looks the runtime up each time it starts a container, so without it that container would never start again, and it may be a renter's. `uninstall` names each one and exits with `4`. Run it again once they are gone. It does the same if Docker does not run, because nobody can tell then.
- The runtime `nvidia-stock`, if Docker's configuration names it as `default-runtime`. Docker refuses a file whose default runtime is missing. Name another one there first.
- NVIDIA's driver, Docker, NVIDIA's container toolkit, and Vast's and Clore.ai's software, also if setup installed them. It names each and says how you remove it. [What setup installs](installers.md#how-it-goes-away-again) has the same.
- A step that cannot be undone. The plan said so before you confirmed it, and `uninstall` says so again.

## If the record is lost

Without `changes.json`, `uninstall` changes nothing. It lists what it finds of hostmux on the machine and how to remove each part by hand. If the file is damaged, or was written by a newer hostmux, whose format this one does not know, it is left as it is and nothing is undone.

If a run is interrupted, run it again. It goes on where it stopped.
