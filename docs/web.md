# hostmux in your browser

`hostmux ui` serves hostmux as a page in your own browser: [setup](setup.md), how the machine stands, and what the other commands do, with the same questions, the same plan and the same yes as at a terminal.

```sh
sudo hostmux ui
```

It prints a link. Open it and press "Open the page". On a machine that is set up you see [how it stands](#how-the-machine-stands). On another one, setup begins: answer one question at a time. Beside the questions the page shows the plan as it grows. Nothing on the machine changes until you have read the whole plan, ticked each risk and typed `yes`.

A release makes and changes no [listing](listing.md). The page then shows the values to enter, and you enter them at the marketplace yourself.

## How the machine stands

The status is a sentence and a grid: the GPUs across, the marketplaces down, and in each cell who has that GPU. Above it is what needs you, with a button for the command that puts it right. If something is in the way of that command first, the button is called "See what stops setup" or "See what stops the uninstall", and leads to where that is said. Below it are the holds, whether sharing was shown to work, and the last alerts.

It says what [`hostmux status`](status.md) says, from the same place: hostmux's own coordinator on your machine. While the page is open, hostmux looks every few seconds and tells the page. The page loads what is new, and marks for a moment what changed. No marketplace is asked for that, however many pages are open. "Blocked by hostmux" means that the marketplace itself showed the block at the coordinator's last look. Before that the cell says "Being blocked", and once nobody needs the block any more "Being unblocked". A marketplace that can only be blocked as a whole, as Vast, has the other GPUs blocked too while one is taken elsewhere. "Free" means that nobody has the GPU and hostmux blocks nothing there. Whether renters see your offer, only the marketplace knows, and "Ask the marketplaces" asks it.

Each status has the time that it is from, and the time at which the coordinator last looked. If the coordinator does not run, or cannot be asked, the page says that and not that all is well. The holds are then those that it wrote down last, and none can be cleared before it answers again. 

**A page that is not kept current says so.** If nothing comes from hostmux for 10 seconds, or what is new does not arrive in that time, because the connection broke, the computer slept or hostmux ended, the page says from when it is and that it is not kept current now. It tries again by itself, after 1 second at first and up to 30 seconds later on, and shows how things stand once it is connected again. At most 4 pages are kept current at a time, in all windows and tabs together. One more says that it is one too many, and goes on by itself once another one is closed. Without scripts the browser loads the status again every 10 seconds instead.

## Usage

In a build that has [`usage`](usage.md#on-the-web-page), which no release does yet, "Usage" beside "Now" leads to which marketplace had your GPUs and when, and what that earned.

## Everything else

| On the page | The command |
| --- | --- |
| Review the repair, or "Look for repairs" | [`repair`](status.md#repairing) |
| Price and listing, or in a release "What to enter for a listing" | [`list`](listing.md) |
| Add a marketplace, remove a marketplace | [`add`, `remove`](add-and-remove.md) |
| Priority, and keep GPUs for one marketplace | [`set priority`, `reserve`](priority-and-reserve.md) |
| Clear a hold, beside the hold | [`release`](status.md#clearing-a-hold) |
| Ask the marketplaces, rehearse sharing | [`verify`, `verify --rehearse`](how-it-works.md#whether-sharing-works-here) |
| Review a new file of holds, if it is gone | [`repair --lost-holds`](status.md#if-the-holds-are-lost) |
| Upgrade hostmux | [`upgrade`](upgrade.md) |
| Uninstall | [`uninstall`](uninstall.md) |
| See changes | [`status --changes`](status.md) |
| Clear the record, and turn earnings on or off, in a build that has `usage` | [`usage clear`, `usage earnings`](usage.md#on-the-web-page) |
| Set up again | [`setup`](setup.md) |

Each button begins the command that stands in the table, and the page shows its name and what it prints. Where the command asks you something at a terminal, the page asks it. It changes nothing before you typed `yes` to the plan that is on the page. A rehearsal has no plan to say yes to: the page says what it does, and a button begins it. "Leave it" ends a command that waits for your answer, and so does beginning another one, which cannot be done while one works, stopping the page, or 30 minutes without use. Nothing is changed then, and the command says so. An answer counts only for the question that you saw: if another tab went on meanwhile, the page shows how it is now and asks again.

## What an upgrade and an uninstall do to the page

**An upgrade** puts another hostmux in place, and the page goes on in the old one, which is still in memory. So after it the page shows the status but changes nothing more, and says so. Stop it and run `sudo hostmux ui` again. The same goes if hostmux was upgraded at a terminal while the page was open, also for a question that waited for your yes.

**An uninstall** leaves the program itself, so the page goes on until you stop it.

## If your browser is on another computer

Most GPU machines have no screen. `hostmux ui` also prints a line like this one:

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:40123:127.0.0.1:40123 you@your-machine
```

Run it on the computer with the browser, leave it running, and open the link there. The port is the same on both sides, because the page answers only to the address that is in its link, and not to `localhost`. If `ssh` ends at once and says that the address is already in use, something else on that computer has the port: stop hostmux and start it again, or choose another with `--port`. If `sudo` hides your user or the machine's address from hostmux, the line says `<your user>` or `<this machine>`, and you fill them in.

`--port <port>` chooses the port. Without it, hostmux takes one that is free.

### If the machine's `sshd` refuses the `ssh` line

Many GPU machines have `AllowTcpForwarding no` in the settings of `sshd`, often from a file that hardens the machine. The `ssh` line then starts, stays up and says nothing. Only when your browser connects does it fail:

- The browser says that the connection was reset.
- Where the `ssh` line runs, you read `open failed: administratively prohibited`. If you read `connect failed: Connection refused` instead, `sshd` allows it, and nothing listens on that port: the page has ended, or the port is another one.

`-o ExitOnForwardFailure=yes` does not notice this, because `ssh` learns of the refusal only with the first connection. You can do one of these, the simplest first:

1. **Do the same at the terminal.** `sudo hostmux setup`, `sudo hostmux status` and [all the others](#everything-else) need no page. They ask the same questions and show the same plan.
2. **Use a browser on the machine itself,** if it has a screen or a remote desktop. Open the link there. That needs no `ssh` line.
3. **Allow it for one user and one port,** if whoever runs the machine wants that. The setting may be there on purpose, so ask them first if it is not you.

For the third way, put the user of your `ssh` line in the place of `you`. This is for Ubuntu, whose `sshd` reads the files in `/etc/ssh/sshd_config.d`. Keep the connection that you type this in open until a new one works:

```sh
sudo tee /etc/ssh/sshd_config.d/hostmux-ui.conf <<'END'
Match User you
    AllowTcpForwarding local
    PermitOpen 127.0.0.1:40123
END
sudo sshd -t && sudo systemctl reload ssh
sudo sshd -T -C user=you,host=any,addr=127.0.0.1 | grep -iE 'forwarding|permitopen'
```

The last command has to show `allowtcpforwarding local`, `permitopen 127.0.0.1:40123` and `disableforwarding no`. If it does not, another setting comes first, and this file changes nothing: take it back. Otherwise start the page with `sudo hostmux ui --port 40123`, and run the `ssh` line anew.

**What this opens:** whoever can sign in as that user can reach port 40123 of the machine's own `127.0.0.1` from another computer, whatever listens there. Every other user, every other port and forwarding in the other direction stay as they were. Without the line `PermitOpen`, that user could reach through the machine whatever the machine itself can reach, so do not leave it out.

**To take it back,** once you have stopped the page and ended the `ssh` line. One that still runs keeps what it was allowed:

```sh
sudo rm /etc/ssh/sshd_config.d/hostmux-ui.conf
sudo sshd -t && sudo systemctl reload ssh
```

hostmux never changes the settings of `sshd`, and `hostmux uninstall` does not remove this file.

## With root and without

| Started with | What the page does |
| --- | --- |
| `sudo hostmux ui` | Everything that the commands do with `sudo` |
| `hostmux ui` | Changes nothing, and names the command that can. It shows setup's questions, and the plan as far as it can be read. A form that is sent all the same is refused |

**Without root, a machine that is set up shows almost nothing.** Who has each GPU, the holds, whether sharing works, the coordinator's settings and the record of changes are for root alone, for the page as for `hostmux status`. The page says so. To see them, use `sudo hostmux ui`.

## On a fresh machine

If NVIDIA's driver, Docker, NVIDIA's container toolkit or Vast's own software is missing, the first screen says what setup would [install](installers.md), and the plan has a box to tick for each step that installs. After such a part the page says what comes next. If you have to start the machine again, the page ends with it: run `sudo hostmux ui` again afterwards.

## While setup or a command runs

You can close the page. What runs goes on as long as `hostmux ui` runs in the terminal, and the page shows it again when you open it. If you end the command itself with Ctrl-C, or the connection that it runs in breaks off, setup or the command stops where it is, as at a terminal. If `hostmux ui` alone is killed while an upgrade works, the new program can go on to its end without it: look with `sudo hostmux status`.

A run that was stopped is not lost. `hostmux ui` goes on with what `hostmux setup` began, and the other way round, because both write the same record. Only one of them can run at a time.

If a step fails, the page says which one, why, and what to do. It never says that sharing works unless a [rehearsal](how-it-works.md#whether-sharing-works-here) showed it.

## Your keys

A key that you type goes into the memory of `hostmux ui`, from there to its own marketplace, and into the file that the plan names, if it names one. The page never shows it again, also not in part. It is in no log, no address and no error. hostmux forgets it when setup is done or the command ends.

Your browser may offer to save a key as a password. Say no.

## Who can open the page

- **It answers on `127.0.0.1` alone.** No option changes that, so it cannot be reached from the network. To have it on another computer takes the `ssh` line above.
- **The link works once, for 10 minutes.** The browser that opens it can use the page from then on. Nobody else can, and that includes other users of the machine. To let in another browser, stop the command and start it again.
- **Other websites cannot use it.** hostmux looks at every request: the name that it was sent to, the site that it came from, and whether it is one of the page's own forms.
- **The browser loads nothing from the internet.** The scripts, the styles, the typefaces and the drawings are in hostmux, and the browser is told to take nothing from anywhere else.
- **The page knows its server.** Once hostmux has ended, anybody on the machine can listen on its port. So the browser compares each script and each style that a page loads with a digest in that page, and the typefaces and the drawings are in these or in the page itself. While the page is open, it has every answer proven, and each piece of news about your GPUs too, shows none that is not from the hostmux that made it, and sends no form before hostmux has shown that it is there. The form itself can be read by that hostmux alone. If something else answers, the page says so and clears the keys that were typed. If a script of the page did not arrive, it sends nothing. All of this needs scripts, and a page that is open already: [see below](#what-it-cannot-protect-you-from).
- **It ends by itself** 30 minutes after the last use, and never while something runs. An open page that keeps itself current is a use, so it stays while you look and ends 30 minutes after you closed the last one. If the connection breaks off without a word, it can take up to 5 minutes longer until hostmux notices. A status that loads itself without scripts is no use: the server ends 30 minutes after you did something last. "Stop this page" ends it at once.

**When the command has ended, close the page and end the `ssh` line.** Use the page while you need it, and stop it then. It is no service, and setup does not install it as one.

## What it cannot protect you from

- **Whoever has root** on the machine, or an extension of your browser that can read pages.
- **Whoever can listen to the machine's own traffic.** The page is not encrypted between hostmux and the browser, or the `ssh` line, on the same machine. Besides root, a container that shares the host's network can read it if it has `CAP_NET_RAW`, which Docker gives by default. It sees the page and the cookie, and with them what you type. If such a container runs and you do not trust it, use `sudo hostmux setup`, or `hostmux ui` while it is stopped.
- **Somebody who reads the link** in your terminal and is faster than you. If the link says that it does not work any more and you did not open it, press Ctrl-C and start again.
- **A page of somebody else on the same address.** A browser sends the cookie of `127.0.0.1` to every port there. If you open a page that another user of the machine serves on another port while `hostmux ui` runs, that user gets the cookie and can use your page as you do. Open no other page of `127.0.0.1` meanwhile.
- **A page that you load again after the end.** The check is in the page that is open. Your browser shows whatever is there now if you load the page again by hand, open one of its links in a new tab, type the address, or go Back as far as the link that hostmux printed. It does so too if it restores the tab by itself, for example after it was closed or the computer was started again. Close such a tab. The same goes for every page if scripts are switched off: type a key then only while you see that `hostmux ui` runs.
- **The first page, behind the link.** It has the button "Open the page" and no check yet. If hostmux ended before you press it, what comes next can be from somebody else. Press it while you see that `hostmux ui` runs, and type a key only then.
- **The same port again and again.** Whoever had the port before you can leave something in your browser for it. Without `--port`, hostmux takes another one each time.
- **Somebody who wants to be in the way.** Any user of the machine can take up the 32 connections that the page has, so that it does not answer. They see and change nothing, and `sudo hostmux setup` works all the same.

## If you do not see the page well

It follows your system: light or dark, more contrast, larger text. It works at the width of a phone, with the keyboard alone and with a screen reader, and with scripts switched off. If something of it does not work for you, please [open an issue](https://github.com/CDAQ-AI/hostmux/issues).

## Exit status

| Status | Meaning |
| --- | --- |
| `0` | You stopped the page, or nobody used it any more |
| `4` | Nobody opened the link while it was good |
| `1` | The port could not be used |
| `2` | It was given an option that it does not know |

What a setup came to is on the page, and in `hostmux status`.
