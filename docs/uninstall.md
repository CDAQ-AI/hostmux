# Uninstalling

```sh
sudo hostmux uninstall --dry-run
sudo hostmux uninstall
```

The first shows what would be undone and stops. The second asks for a typed `yes` and does it. `--yes` says it for you.

## What it does

It undoes each change in `/var/lib/hostmux-setup/changes.json`, the newest first: it stops the service, removes the files that setup wrote, takes its entry out of Docker's configuration, and removes the user. A file that was there before is as it was, byte for byte, unless someone else changed it since. Then only setup's own part is taken out.

**It refuses while a marketplace holds a GPU,** and says which one. It also refuses if it cannot read who holds one. If someone gets a GPU just before the service stops, the service is started again.

**It never ends a listing.** It names each listing that setup made or kept, and where you end it. End your listings, or stop renting out the machine on all marketplaces but one, before you uninstall. Without hostmux nothing prevents a double booking.

## What it leaves

- The program, `/usr/local/bin/hostmux`.
- `/var/lib/hostmux`, the coordinator's own records. Remove it if you do not want to use hostmux again.
- Whatever was changed since setup made it. It is named, it stays in the record, and the command exits with `4`. Put it right and run the command again.
- A step that cannot be undone. The plan said so before you confirmed it, and `uninstall` says so again.

## If the record is lost

Without `changes.json`, `uninstall` changes nothing. It lists what it finds of hostmux on the machine and how to remove each part by hand. If the file is damaged, or was written by a newer hostmux, it is left as it is and nothing is undone.

If a run is interrupted, run it again. It goes on where it stopped.
