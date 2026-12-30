# Setup in your browser

`hostmux ui` serves [setup](setup.md) as a page: the same questions, the same plan and the same yes as at a terminal, in your own browser.

```sh
sudo hostmux ui
```

It prints a link. Open it, press "Open setup", and answer one question at a time. Beside the questions the page shows the plan as it grows. Nothing on the machine changes until you have read the whole plan, ticked each risk and typed `yes`.

A release makes and changes no [listing](listing.md). The page then shows the values to enter, and you enter them at the marketplace yourself.

To see how each marketplace and each GPU is doing afterwards, use [`hostmux status`](status.md). The page does not show that yet.

## If your browser is on another computer

Most GPU machines have no screen. `hostmux ui` also prints a line like this one:

```sh
ssh -N -o ExitOnForwardFailure=yes -L 127.0.0.1:40123:127.0.0.1:40123 you@your-machine
```

Run it on the computer with the browser, leave it running, and open the link there. The port is the same on both sides, because the page answers only to the address that is in its link, and not to `localhost`. If `ssh` ends at once and says that the address is already in use, something else on that computer has the port: stop hostmux and start it again, or choose another with `--port`. If `sudo` hides your user or the machine's address from hostmux, the line says `<your user>` or `<this machine>`, and you fill them in.

`--port <port>` chooses the port. Without it, hostmux takes one that is free.

## With root and without

| Started with | What the page does |
| --- | --- |
| `sudo hostmux ui` | Everything that `sudo hostmux setup` does |
| `hostmux ui` | Shows the questions and the plan, as far as they can be read, and changes nothing. A form that is sent all the same is refused |

## While setup runs

You can close the page. Setup goes on as long as `hostmux ui` runs in the terminal, and the page shows it again when you open it. If you end the command itself with Ctrl-C, or the connection that it runs in breaks off, setup stops where it is, as `hostmux setup` does.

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
- **The page knows its server.** Once hostmux has ended, anybody on the machine can listen on its port. So the browser compares each script and each style that a page loads with a digest in that page, and the typefaces and the drawings are in these or in the page itself. While the page is open, it has every answer proven, shows none that is not from the hostmux that made it, and sends no form before hostmux has shown that it is there. The form itself can be read by that hostmux alone. If something else answers, the page says so and clears the keys that were typed. If a script of the page did not arrive, it sends nothing. All of this needs scripts, and a page that is open already: [see below](#what-it-cannot-protect-you-from).
- **It ends by itself** 30 minutes after the last use, and never during a setup. "Stop this page" ends it at once.

**When the command has ended, close the page and end the `ssh` line.** Use the page while you need it, and stop it then. It is no service, and setup does not install it as one.

## What it cannot protect you from

- **Whoever has root** on the machine, or an extension of your browser that can read pages.
- **Whoever can listen to the machine's own traffic.** The page is not encrypted between hostmux and the browser, or the `ssh` line, on the same machine. Besides root, a container that shares the host's network can read it if it has `CAP_NET_RAW`, which Docker gives by default. It sees the page and the cookie, and with them what you type. If such a container runs and you do not trust it, use `sudo hostmux setup`, or `hostmux ui` while it is stopped.
- **Somebody who reads the link** in your terminal and is faster than you. If the link says that it does not work any more and you did not open it, press Ctrl-C and start again.
- **A page of somebody else on the same address.** A browser sends the cookie of `127.0.0.1` to every port there. If you open a page that another user of the machine serves on another port while `hostmux ui` runs, that user gets the cookie and can use your page as you do. Open no other page of `127.0.0.1` meanwhile.
- **A page that you load again after the end.** The check is in the page that is open. Your browser shows whatever is there now if you load the page again by hand, open one of its links in a new tab, type the address, or go Back as far as the link that hostmux printed. It does so too if it restores the tab by itself, for example after it was closed or the computer was started again. Close such a tab. The same goes for every page if scripts are switched off: type a key then only while you see that `hostmux ui` runs.
- **The first page, behind the link.** It has the button "Open setup" and no check yet. If hostmux ended before you press it, what comes next can be from somebody else. Press it while you see that `hostmux ui` runs, and type a key only then.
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
