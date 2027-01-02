# Adding and removing a marketplace

`hostmux setup` prepares the machine and connects what you choose. These three commands change one marketplace on a machine that is set up, and leave the others as they are:

```sh
sudo hostmux add <marketplace>
sudo hostmux list <marketplace>
sudo hostmux remove <marketplace>
```

Each shows its plan and asks for a typed `yes`. With `--dry-run` it shows the plan and stops. Each needs a coordinator that runs, and starts none that is stopped: `sudo hostmux status` says why it is. If something else that setup made is missing, run `sudo hostmux repair` first.

They are tested on a simulated machine and against a double of Vast. An earlier build also ran on one real host with one GPU: `add` and `remove` while the machine was not listed and had no renter, and `list` to make a listing and to change it, also while a renter had the GPU. For `list` it was a build with the call that lists, which a release leaves out.

## Add

`add` asks what setup asks, about this marketplace alone: its key, its listing, whether to rehearse, and a `yes` for each of its risks. If it is the second marketplace that rents without asking hostmux, that is [one more risk](risks.md#two-watched). Then it does the marketplace's steps, as [Setup](setup.md) describes them. The coordinator starts again with its new settings and keeps every hold.

- **It changes no listing that is there.** `keep` leaves it, `create` makes one where there is none, and for new values there is `hostmux list`. A build that cannot list, as a release, shows what to enter instead, for both.
- **While another marketplace's renter has a GPU, or one is kept, it makes no listing.** Answer `later`, and make the listing with `hostmux list` once they have gone.
- The priority between renters stays the one that you have. [`hostmux set priority`](priority-and-reserve.md) changes it.
- A run that was stopped goes on when you run it again.
- If a `remove` of the same marketplace did not come to its end, or you took it out of the settings yourself, and this is another machine there, `add` and `setup` refuse. Run `hostmux remove` first, because blocks may be left under the old number. That stays so if another command wrote the settings meanwhile, if an `add` failed and was taken back, and if the key's file has gone. If nothing says any more which number the old one was, they refuse every number: `remove` says what to look for then, and needs a `yes` at a terminal if another marketplace is connected and the key is still there. Once `remove` has taken the key away, any number goes on. A wrong number that you only correct after a first `add` that failed is not held up.
- If you put settings back that name an earlier machine there, and setup wrote another one last, `add` and `setup` refuse as well. Run `hostmux uninstall` first, which looks at both, and then `hostmux setup`.
- If you changed the settings by hand, these commands can refuse to go on from them, and say so. Move the file away, and `hostmux setup` writes it anew.
- **`add` and `remove` start the coordinator again if it goes by other settings than those in the file,** also if nothing else is missing for them, and it keeps every hold. `remove` of a marketplace that is not connected only says it, and exits with `4`. `list` refuses then and names `add`, because it goes on only once the coordinator has read what is there. [Status](status.md#what-needs-you) says how that is told. If the coordinator runs and does not answer, `add` does what is missing. If nothing is, it exits with `1`.
- If you changed the priority in the file and `add` or `remove` has the file read, the plan names that priority with its risks. It asks for no `yes` of its own.

## List

`list` shows the listing that is there beside the one that would be sent, and makes or changes it by [the rules of setup](listing.md). It needs the marketplace's `setup` key again, which is not kept. It never ends a listing.

**A release cannot list.** There `list` sends nothing and asks for no `setup` key: it shows [the values and where you enter them](listing.md#a-build-that-lists-nowhere).

## Remove

`remove` does this, in this order:

1. It takes the marketplace out of the coordinator's settings. The coordinator starts again and keeps every hold. Setup's record keeps what the coordinator was told of the marketplace, as long as its key is there.
2. It ends the blocks that hostmux has there on this machine, also those that do not run. It looks again once a block that was asked for last would show, and ends that one too.
3. It deletes the key from this machine, and says that you can revoke it. If a block is still there, the key stays, because only the key can end it: the command exits with `1`, and you run it again.

The marketplace's own software stays, and so does your listing: `remove` says where you end it.

**Without hostmux watching it, a marketplace can rent out a GPU that another one's renter has.** So as long as another marketplace stays connected, `remove` refuses while this one

- lists the machine: end the listing first;
- has a contract of a renter for this machine, also one that is stopped, because it can start again;
- has instances of your own running here.

It also refuses while a renter whom the marketplace's own agent brought has a GPU, while a rehearsal has one, and while you [keep a GPU](priority-and-reserve.md#gpus-that-you-keep-for-one-marketplace) for this marketplace: `hostmux reserve <marketplace> 0` ends that.

**If nobody can tell who is there,** because the key is refused or the marketplace does not answer, it says so. Only a second `yes`, typed at a terminal, goes on then. `--yes` does not say it, and the command exits with `1`. Look in the marketplace's console first. If the marketplace answers again by the time that the blocks are to be ended, what it says then counts: the key stays while it lists the machine or has someone on it. If it still does not answer, the key goes, and the command says which instances to look for.

It also says so if the key is there and nothing says any more which machine it was for, for example after you edited the settings. It never takes that for "nothing is there".

**The last marketplace can go while it is listed,** because nothing is left that could rent out the same GPU. It goes on renting the machine out, and hostmux watches nobody any more. The plan says so before you confirm. Put the machine on no other marketplace then without `hostmux add` first. When you connect another one later, `setup` and `add` remind you before you confirm, if this one listed the machine when it was removed, if somebody was on it there, or if that could not be told. A renter's contract that has stopped can start again although the listing has ended. If hostmux still blocks a GPU there, `remove` waits for the coordinator to end that block by itself: it refuses, and you run it again later.

**On Lium a block is your node, paused.** hostmux [does not resume it](marketplaces/lium.md#taking-it-off-again) when it is removed, and `remove` refuses in the same way.

**A marketplace whose own agent asks hostmux for each GPU** goes after its agent, because the agent would get no answer. hostmux does not remove that agent. It names the command, and refuses until the agent is gone, whoever installed it. No build connects a marketplace with such an agent yet.

**If a run is stopped, run it again.** The key stays until no block is left. Until then `setup`, `add`, `set priority`, `repair` and `status` say that the marketplace is not connected and that its key is still there. An `add` that was stopped between the key and the settings looks the same: `remove` takes the key away, and `add` connects the marketplace. `repair` and `status` exit with `4` for it. They also do if the key's file has gone and blocks may be left. If only the key had gone, the next run cannot look at the marketplace any more: it finishes, says which instances to look for, and exits with `4`.

**If somebody changed who can read the key's file or whose it is,** hostmux does not delete it. `remove` ends the blocks, names the file and exits with `4`. Delete that file yourself then. Until you do, `repair` and `status` name it. If `remove` could not see whether blocks are left, it asks you to run it once more after that. Until then `add` and `setup` do not connect the marketplace as another machine.

**If the coordinator's settings are gone,** `remove` does nothing and says what writes them again. If they did not name the marketplace any more and something may be left there, that is `hostmux setup` without it, and then `remove`. `hostmux uninstall` works as well, and takes all of hostmux away.

**On Clore.ai a block is your server, hidden.** hostmux [does not make it available](marketplaces/clore.md#taking-it-off-again) when it is removed. While it has the server hidden for another marketplace, `remove` refuses, and you run it again later.

The runtime `nvidia-stock`, which setup adds to Docker for some marketplaces, stays until [`hostmux uninstall`](uninstall.md). A key without `instance_read` shows hostmux no block on Vast, and Vast does not say so. `remove` reminds you of it.

## From a file

`add` and `list` take the [answers file](setup.md#answers-from-a-file) of setup, with the same options:

```sh
sudo hostmux add <marketplace> --answers <file> --dry-run
sudo hostmux add <marketplace> --answers <file> --yes --plan <digest>
```

They read only this marketplace's part of it, `prices` and `accept_risks`, and `add` also `rehearse`. `priority` in the file changes nothing here. `list` needs `listing: create` or `listing: change`, and `add` refuses `change`. `--dry-run --json` prints the plan for a program. In that, `notes[]` has what an earlier `remove` left. The digest is for this command: one that `setup` printed does not fit.

`remove` takes no file and has no digest. `--yes` accepts the plan as it is at that moment.

| Exit status | Meaning |
| --- | --- |
| `0` | It is done, or there was nothing to do |
| `4` | Something has to be put right, ended or accepted first, or something is left for you to look at. The output says what, and what was changed if anything was |
| `1` | A step failed, or something could not be read |
| `3` | This build cannot connect that marketplace |
