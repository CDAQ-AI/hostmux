# Uninstalling

```sh
sudo hostmux uninstall --dry-run
sudo hostmux uninstall
```

The first shows what would be undone and stops. The second asks for a typed `yes` and does it. `--yes` says it for you.

## What it does

It undoes each change in `/var/lib/hostmux-setup/changes.json`, in the order that it shows. It stops the service first. After that it removes the files that setup wrote, a key after the settings that name it, takes setup's entry out of Docker's configuration, and removes the user. Docker reads its configuration again for its part: containers keep running, and whatever else was changed in the file since Docker last read it takes effect too. A file that was there before is as it was, byte for byte, unless someone else changed it since. Then only setup's own part is taken out.

**It refuses while a marketplace holds a GPU,** and says which one. It also refuses if it cannot read who holds one, or if the coordinator runs, or is about to be started again, and its record of holds is not there. If someone gets a GPU just before the service stops, the service is started again.

**It does not look at rentals between marketplaces that hostmux only watches.** A renter whom such a marketplace found is no hold, so `uninstall` does not refuse because of one. A block that hostmux made on another marketplace for that renter stays there afterwards, and you remove it yourself. This build connects no marketplace, so it has made none.

**It never ends a listing.** It names each listing that setup made or kept, and where you end it. End your listings, or stop renting out the machine on all marketplaces but one, before you uninstall. Without hostmux nothing prevents a double booking.

## What it leaves

- The program, `/usr/local/bin/hostmux`.
- `/var/lib/hostmux`, the coordinator's own records. Remove it if you do not want to use hostmux again. It belonged to the user `hostmux`, whose number is free once that user is gone. The next system user that is made on this machine can get the number, and could then read and change these files.
- In Docker's memory, the runtime `nvidia-stock`, if Docker's configuration names no other runtime. Docker keeps what it has when its file no longer speaks of runtimes. Nothing uses it, unless Docker had it as its `default-runtime`: then new containers still start with it. It goes when Docker starts the next time, and it is in no setup's way.
- Whatever was changed since setup made it. It is named, it stays in the record, and the command exits with `4`. Put it right and run the command again. Settings that you edited stay in this way, but a key that they name goes all the same.
- The runtime `nvidia-stock`, if Docker's configuration names it as `default-runtime`. Docker refuses a file whose default runtime is missing. Name another one there first.
- A step that cannot be undone. The plan said so before you confirmed it, and `uninstall` says so again.

## If the record is lost

Without `changes.json`, `uninstall` changes nothing. It lists what it finds of hostmux on the machine and how to remove each part by hand. If the file is damaged, or was written by a newer hostmux, it is left as it is and nothing is undone.

If a run is interrupted, run it again. It goes on where it stopped.
