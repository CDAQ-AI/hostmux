# Upgrading

> [!NOTE]
> hostmux has no release yet, so there is nothing to upgrade to. A build from the source has no key to check a release with. There `hostmux upgrade` says so and does nothing.

`hostmux upgrade` puts another version of hostmux in the place of the one that is installed. hostmux never does this by itself. The [web page](web.md#what-an-upgrade-and-an-uninstall-do-to-the-page) can begin it too, and has to be started again after it.

```sh
sudo hostmux upgrade --dry-run        # fetch and check the newest release, and show the plan
sudo hostmux upgrade                  # the same, and do it after your yes
sudo hostmux upgrade --to 1.2.3       # that version
```

## What happens

1. **It fetches the release's list** from the project's page on GitHub, with its signature. The list has the version and the SHA-256 of each file. If it is not signed with a key that the installed hostmux has inside, nothing goes on.
2. **It fetches the program** and compares it with the list. Before that, nothing of the release is run or written.
3. **The new hostmux looks at your machine.** It runs from memory, so nothing is installed yet. If it would not come up with your settings, your keys and the file of holds, it says why, and the old one stays.
4. **It shows its plan.** That is its own program, whether the coordinator is started, which version comes back if it does not stay up, and each file of setup that it has otherwise, such as the service's. A risk that the installed one did not name is shown, and needs a yes of its own. `--yes` accepts no risk. If the new one was started by `install.sh` or [by hand](#by-hand), it is not told which risks the installed one names. So it asks for each one, also for those that you accepted before. `install.sh` takes no yes in advance: without a terminal it changes nothing, and names the `hostmux upgrade` that does the same with an [answers file](setup.md#answers-from-a-file).
5. **After your yes** it keeps the old program aside, takes its place, and has the coordinator start again. That keeps every hold, and no renter is touched. The coordinator grants no hold and sees no new rental until its first look has ended, which can take a minute.
6. **It waits until the coordinator answers,** two minutes at most. Then it brings setup's own files up to date, and looks once more if the coordinator had to start again for that. At the end the old program is removed. If the coordinator is seen to be down, the old one is put back and started, and the command exits with `1`. If it runs and does not answer, nothing is taken back: the new one stays, the old one is kept, and the command exits with `1`.

A coordinator that you stopped stays stopped. There is one exception: if it ran when an upgrade began that did not come to its end, the next run starts it, because that upgrade still owes it the start. The plan says so. On a machine that is not set up, only the program changes.

## When something goes wrong

| What | What happens | What you do |
| --- | --- | --- |
| There is no network, or a proxy or a login page answers | Nothing is changed. hostmux asks GitHub directly and uses no proxy | Run it again once `https://github.com` can be reached, or put the release in place [by hand](#by-hand) |
| The signature, the checksum or the version is not right | Nothing is run or changed | Run it again. If it stays so, [tell the project](../SECURITY.md) |
| The new one would not come up | Nothing is changed | Do what it names, and run it again |
| The new one does not stay up | The old one is put back. After an upgrade that did not come to its end, that is the version that was last seen to run. The plan names it, or says why none comes back | Stay with it, and open an issue |
| You go back with `--to` to the version that an unended upgrade kept, and it does not stay up | No other one is kept, so it stays in place. The plan says so before your yes | `journalctl -u hostmux` says why it ends. `sudo hostmux upgrade --to <version>` puts another release in place |
| The new one does not stay up, and the old one could not go on from what is there: the holds, setup's record, the service's file or the settings are not as it left them | The new one stays in place, and the old one is kept | `journalctl -u hostmux` says why it ends. `sudo hostmux upgrade` tries once more and goes on to a newer release if there is one, and `--to <version>` goes to that one |
| The new one runs and does not answer, or systemd does not say whether it runs | The new one stays, and the old one is kept | `sudo hostmux upgrade` looks again, without a new start if the new one was started already. `--to <version>` puts another release in place |
| The run is stopped on its way, or the machine goes down | One whole hostmux is in place, the old or the new one. `hostmux status` says that an upgrade was stopped | What `status` names: `sudo hostmux upgrade` shows what is left and goes on. If the old one is back in place already, `sudo hostmux upgrade --to` its version ends it |
| That upgrade had replaced nothing yet, or its coordinator was started already | The next run removes what it kept, leaves the coordinator alone, and says how the coordinator is. If nothing else is to be done, it exits with `0` only if the coordinator runs and answers: `4` if it does not run, and `1` if it does not answer, as `hostmux repair` does | What it names |
| `/usr/local/bin/hostmux` is a link | Nothing is changed, and the command exits with `4`. hostmux replaces only a program that is there itself. The same goes for `install.sh` | Put the program itself there with `sudo install -o root -g root -m 755 "$(readlink -f /usr/local/bin/hostmux)" /usr/local/bin/hostmux`, and run it again |
| Another run of hostmux changed the machine while the question was open | Nothing is changed, and the command exits with `4` | Run it again |

While it is on its way, the old program is at `/var/lib/hostmux-setup/hostmux.before`, and a note beside it, `upgrade.json`, says from which version to which. Both go at the end, and `hostmux uninstall` removes them too.

## An older version

`hostmux upgrade` never goes back by itself. If the newest release that it is offered is older than the installed one, it refuses: somebody could be offering you an old one with a known fault. You go back with `--to` and that version. The older hostmux then looks whether it can read what the newer one wrote, and refuses if it cannot.

## Whether there is a newer version

Setup asks once whether `hostmux status` may look for a newer version. The answer is no unless you say yes, and in an answers file it is `look_for_newer_version`. If you allow it, each `hostmux status` fetches the newest release's signed list from GitHub and names a newer version. GitHub then sees your machine's address and hostmux's version. It never installs anything, and never changes the exit status of `status`. A build that cannot fetch a release does not ask.

To change your answer, run `hostmux setup` with the other one, or remove `/etc/hostmux/look-for-newer-version`.

## By hand

This is for a machine that cannot reach GitHub. On any computer, fetch the four files of the release: the program, `install.sh`, `SHA256SUMS` and `SHA256SUMS.sig`. Then, in the directory with the four:

```sh
awk '/-----BEGIN PUBLIC KEY-----$/ { sub(/.*-----BEGIN/, "-----BEGIN"); n++; on = 1 }
     on && /-----END PUBLIC KEY-----/ { sub(/KEY-----.*/, "KEY-----"); print > ("key-" n ".pem"); on = 0 }
     on { print > ("key-" n ".pem") }' install.sh
for key in key-*.pem; do
    openssl dgst -sha256 -verify "$key" -signature SHA256SUMS.sig SHA256SUMS
done
head -n 2 SHA256SUMS
sha256sum --check --ignore-missing SHA256SUMS
```

The first command writes each of the project's public keys into a file of its own. There are two while the project changes its key. They are in `packaging/release-keys.pem` in the repository too: compare them if you can.

One of the keys has to give `Verified OK`, the list has to begin with `# hostmux release 1` and name the version that you want, and the last command has to say `OK` for the program. On the machine, copy the program to a directory that only root can write to, and let it take over from the version that is installed, here 1.2.3:

```sh
chmod +x hostmux-1.3.0-x86_64-unknown-linux-musl
sudo ./hostmux-1.3.0-x86_64-unknown-linux-musl upgrade --take-over 1.2.3
```

It does the same as from step 3 on. If the system may not run a file from memory (`vm.memfd_noexec` is 2), `hostmux upgrade` says so, and this or the release's `install.sh` is the way.

## If the project's key changes

A release that is still signed with the old key brings the new one, and its `install.sh` takes either. From then on a hostmux takes releases that are signed with either. If yours is older than that release, go to that one first, with `--to`. Its release notes name it.
