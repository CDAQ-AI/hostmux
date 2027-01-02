# What setup installs

On a machine that lacks NVIDIA's driver, Docker, NVIDIA's container toolkit or Vast's own software, `hostmux setup` offers to install what is missing. A build made with `--features clore`, which a release is not, does the same for Clore.ai's. This page says what that is, what each installer does to the machine, in its publisher's words, and how it goes away again. **For Lium setup installs nothing:** Lium's installer puts the node on offer in the same run, so [you run it](marketplaces/lium.md#connecting-it).

> [!WARNING]
> **None of this has run on a real fresh machine yet.** It is tested on a simulated machine, with doubles of the installers and the package sources. It changes a machine more than anything else that hostmux does, and hostmux cannot undo it. Do not try it first on a machine that you need.

## The rules it keeps

- **You say yes to each by itself.** At a terminal you type `yes` for each step that installs, and then for the plan. With [an answers file](setup.md#answers-from-a-file) you name each step in `accept_installs`. Without that nothing is installed, and `--yes` alone does not say it.
- **You see it first.** The plan has every command that hostmux runs, each file that it writes, each key by its fingerprint, and what becomes of the machine.
- **What is there stays as it is.** hostmux never replaces, upgrades or removes a driver, a Docker or a toolkit that it finds. If only a part of one is there, or one in another form, it stops and says so.
- **That a step was begun is no licence.** If a step fails and you install the driver, Docker, the toolkit or Vast's software yourself, setup takes what works, also from a `.run` file, from Ubuntu's packages or from an archive. It goes on with an installation of its own that was cut only if dpkg has some of its packages and nothing points to somebody else's. If it finds both, it cannot tell which one is in use, so it installs nothing and names what it found. It names your ways on too, unless [a package is there only in part or the program is gone](#in-which-order).
- **It looks at Docker's containers and at no others.** It does not see those of Kubernetes in containerd, of Podman, or of a Docker that a user runs without root. If a service `containerd` runs that is not from Docker's package, `install-docker` stops. It does not stop beside `containerd.io` without Docker, and does not look for containers in it.
- **It decides nothing from half an answer.** If apt says more than hostmux reads, or something is a link that hostmux would have to follow, it stops and says so.
- **It never starts the machine again.** After the driver it stops and tells you to.
- **Nothing goes from the network into a shell.** Packages are checked by apt against their publisher's key, which is built into hostmux. A marketplace's installer is written to a file, its SHA-256 is in the plan, and any other file is not run.
- **Only Ubuntu 22.04 and 24.04 on x86-64.** On anything else setup stops before it changes anything.

## In which order

What comes later needs what comes first, so setup goes in parts. Each part has its own plan, does nothing but install, and exits with `4`, because something is left: you run the same command again.

1. The driver, and Docker with the toolkit. If Vast's or Clore.ai's software is missing too, only the driver: their installers bring the rest.
2. **You start the machine again** if a driver was installed. Until then setup changes nothing and says so.
3. Vast's software, if you chose Vast.
4. Clore.ai's software, if you chose Clore.ai. **One marketplace's installer runs at a time,** each in a part of its own. Clore.ai's waits until [Vast's self-test](#vasts-self-test-lists-your-machine) has ended.
5. [Setup as it is on any machine](setup.md#what-it-changes).

If a part is cut off, or a step fails, run setup again. It looks at what is there now, and goes on or takes what you installed since. A package that was left half installed is named, with the command that finishes it.

**If something speaks for a second driver, Docker or toolkit beside such a package,** hostmux cannot know which one your machine uses. This happens, for example, if the module of `install-driver` could not be built and you ran NVIDIA's `.run` file after that. Setup then installs nothing, does not offer Vast's installer either, and names what it found and no command. To finish the packages can put them over the other one, and to take them away can take the only one. Decide with the instructions of whoever made them, once no renter is on the machine, and run setup again.

If all that speaks for a second driver is that another version is in use, it is most often an installation or an upgrade that waits for a restart. Start the machine again once no renter is on it, and run setup, which says what is next.

## NVIDIA's driver, Docker and the toolkit

| Step | Packages | From | Key |
| --- | --- | --- | --- |
| `install-driver` | `nvidia-open`, and Ubuntu's `linux-headers-` for the kernel that runs | [NVIDIA's CUDA repository](https://docs.nvidia.com/datacenter/tesla/driver-installation-guide/ubuntu.html) | `EB693B3035CD5710E231E123A4B469963BF863CC` |
| `install-docker` | `docker-ce`, `docker-ce-cli`, `containerd.io`, `docker-buildx-plugin`, `docker-compose-plugin` | [Docker's repository](https://docs.docker.com/engine/install/ubuntu/) | `9DC858229FC7DD38854AE2D88D81803C0EBFCD88` |
| `install-toolkit` | `nvidia-container-toolkit`, `nvidia-container-toolkit-base`, `libnvidia-container-tools`, `libnvidia-container1` | [NVIDIA's container toolkit repository](https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html) | `C95B321B61E88C1809C4F759DDCAE044F796ECB0` |

For each, hostmux does this as root, with `DEBIAN_FRONTEND=noninteractive NEEDRESTART_SUSPEND=1`, so that no package asks a question or starts services of others again:

1. It writes the publisher's key and a file with the source. The key is trusted for that source alone, and for nothing else on the machine.
2. `apt-get update` for that source alone. If its list is not signed with that key, it stops and takes both files away again.
3. `apt-get update` for all of your sources, because the packages need others of Ubuntu's.
4. `apt-cache madison`, which says what the newest version in that source is.
5. `apt-get install --simulate`, which says what apt would do. If it would remove, replace or upgrade one package that is there, hostmux stops and takes both files away again.
6. `apt-get install` with exactly those versions.

**Links stop it.** hostmux follows no link among apt's settings, lists of sources and keys that count for every source: `/etc/apt` and the directories `apt.conf.d`, `preferences.d`, `sources.list.d` and `trusted.gpg.d` in it. It names the link, and you put a plain file in its place. An Ubuntu as it comes has none there. In `/etc/apt/keyrings` and `/usr/share/keyrings` a link that belongs to root is in nobody's way.

If another program has apt's lock, as Ubuntu's own upgrades do, hostmux tries again for five minutes. The publishers' pages do not print the fingerprints. The keys are the files that the pages above tell you to fetch, as they were on 2026-12-31, and `gpg --show-keys <file>` shows the fingerprint of one.

**After your yes, apt asks these servers and those of your own sources for their packages.** They see the machine's address, as with every `apt-get update`.

Good to know before you say yes:

- **The driver** has NVIDIA's open kernel modules, which need a GPU of the Turing generation or newer. An older one, a machine with NVSwitch, and one with Secure Boot on are not for this step: setup says so and leaves the driver to you. The module is built on the machine, which takes some minutes.
- **The driver's source stays,** so a later `apt-get upgrade` can bring a newer driver while a renter is there. Vast: ["Please never update the NVIDIA driver automatically."](https://docs.vast.ai/host/upgrade-nvidia-driver) `sudo apt-mark hold nvidia-open` keeps it from that. hostmux does not do it for you.
- **Docker and your firewall:** Docker says that ["when you expose container ports using Docker, these ports bypass your firewall rules"](https://docs.docker.com/engine/install/ubuntu/).
- **A machine with your data on it:** Docker keeps images and containers in `/var/lib/docker` and `/var/lib/containerd`.

## Vast's software

The step `install-vast` runs Vast's own installer. hostmux keeps no copy of it and does not change it.

**What Vast says it does:** ["The installer will install Docker, nvidia-ctk, and other related packages automatically."](https://cloud.vast.ai/host/setup/) And of your disks: ["If there is no empty partition or not enough free space, the installer will create a loopback (emulated) XFS partition as a fallback."](https://docs.vast.ai/host/hosting-overview)

**What its text does,** as hostmux's authors read it on 2026-12-31. It can be another one today:

- **It changes your disks.** It stops Docker, moves `/var/lib/docker`, and puts it on an XFS area of its own: a partition that it makes in free space of a disk, or a large file. By default it takes most of the free space. It writes that into `/etc/fstab`.
- It adds Docker's package source and installs Docker, NVIDIA's toolkit and more, and it writes the settings of Docker, containerd and apt. It gives apt Docker's key for every source, and not for Docker's alone. A toolkit that is there from no package, such as one that you built, can be installed over.
- It makes the user `vastai_kaalia`, who may do everything that root can, and the service `vastai`, and it registers the machine with your account.
- It fetches more programs from Vast and runs them. The SHA-256 in the plan covers only the first one.
- It starts a test of the machine that goes on after it has ended, and that has your key as an argument. [It lists the machine for rent](#vasts-self-test-lists-your-machine).
- It registers the machine first and does the rest after that. After most failures it ends as if all had gone well.
- If it fails, it sends logs of the machine to Vast.

**What you need for it:**

1. **Its command, from [Vast's console](https://cloud.vast.ai/host/setup/).** Copy it with the button there. Vast: "The installation command contains your account identity and is valid for one hour only." After that hour, load the page again for a new one.
2. **A range of ports** that are open to the internet for TCP and UDP, also in your router: at least five for each GPU, and Vast recommends 100. Vast: ["You can still list a machine without open ports, but it is unlikely to get rentals."](https://docs.vast.ai/host/hosting-overview)
3. No containers on the machine, and password logins off in `sshd`. Vast's installer looks at that before it changes anything, and stops if they are on. hostmux leaves that to it and shows you what it says.
4. No Docker that is a snap, running or not, also beside another Docker: hostmux does not work with it, and Vast's installer brings a Docker of its own. Setup stops and tells you how to remove the snap.

**What hostmux takes of that command is the key in it, and nothing else.** It accepts only the two forms that Vast's console gives for a new machine, the guided one and the standard one, word for word. The form with `--no-docker` it refuses, because that is for a machine whose Docker you set up by hand. It runs no text of yours. What it runs is always this, with your key and your ports:

```text
DEBIAN_FRONTEND=noninteractive python3 install <your install_command> --ports <first> <last>
```

**The command is a secret.** Setup asks for it without showing it, or reads it from the file or the variable that the answers file names. It is no option of `hostmux`, and hostmux writes it nowhere: not into the plan, the record or a message. While Vast's installer runs, the key is in the machine's list of processes, as it is with Vast's own command, and whoever is logged in can see it there. **It stays there after the installer's end,** for as long as the test that it starts goes on. If the installer fails, hostmux shows the last lines that it wrote and the end of its log, without the key and without any other long word that looks like one. Then it deletes both.

hostmux fetches the installer from `console.vast.ai` when it makes the plan, and on the page of `hostmux ui` again for each new plan, so also for `check` and `--dry-run` with answers that choose Vast. Vast sends that on to its store at `s3.amazonaws.com/public.vast.ai`, and hostmux goes nowhere else. Your key is not sent with it. Vast does not sign the file. So hostmux can tell where it came from and that it is the one in the plan, and not that it is harmless.

It may take 90 minutes. Then hostmux asks it to end, and with it the programs that it started, as long as they are still in its process group. Those of them that are left after 30 seconds it ends. A program that left that group, as one that stays in the background can, is neither asked nor ended: it goes on.

**Its status does not say whether it worked,** so hostmux says so only if all of this is true: it ended with status 0, it said `finish` as its last step, Vast gave the machine a number, `docker` is there, and the services `docker` and `vastai` run, for which hostmux waits up to a minute. If something of that is missing, hostmux says what, and the step counts as begun and not as done. Setup then offers Vast's installer again, with a new yes. **It never does so where Vast's software runs or has reached Vast before:**

- If the machine has its number and Docker and both services run, but something was missing at the end, setup looks at the log of Vast's service, as below.
- If Vast's service runs, or its log says that it has reached Vast, and something else is missing, setup names it and stops. `systemctl status vastai docker` says why a service does not run, and `sudo systemctl start docker vastai` starts both.
- While [Vast's self-test](#vasts-self-test-lists-your-machine) runs, the installer is neither offered nor run.

With all of it running:

- If Vast's service says in the first or the last megabyte of its log that it sends, which is the installer's own last test, the step is done.
- If not, hostmux says that it cannot tell, and names your ways on. Wait some minutes and run setup again. Or, if Vast's console shows the machine as one that works, run `sudo hostmux uninstall`, which forgets that the installer began, and then setup. Or, if nobody rents it, run Vast's command yourself.

**Never remove a renter's container.** Vast names them `C.` and a number. Vast's installer is not run beside any container of Docker's, running or not, and setup says so. That is no reason to take one away: wait until the renters have gone. [Other containers](#the-rules-it-keeps) hostmux does not see, and Vast's installer changes the settings of containerd too: do not choose Vast on a machine that has some.

- Vast's installer moves what Docker had to `/var/lib/docker-temporarily-renamed` for a while. If a run that failed left it there, setup stops and asks you to look at it first.
- If you go on without Vast after that, setup reminds you of those files. Images, containers and volumes in them are not in Docker any more.

### Vast's self-test lists your machine

What follows is what the text of Vast's `start_self_test.sh` does, as it was on 2026-12-31. The installer starts it at its end, and it goes on by itself:

1. It waits ten minutes. If the machine is listed on Vast by then, it ends.
2. If not, **it lists the machine for rent under your account,** with an end three hours later. The price is high, 96 dollars an hour for all GPUs together, but it is a real offer that anybody can take.
3. It runs Vast's test and tells Vast whether the machine has passed.
4. **It ends the listing,** whether the machine has passed or not, and also if the listing is one that you made meanwhile.

So do not list the machine before it has ended. Setup and `hostmux list` wait for it too: while that script runs, they stop with the number of its process and change nothing. Only a shell that runs as root on the machine itself counts, so neither a renter in a container nor another user can hold you up. `hostmux check` without `sudo` cannot see it. Run it again after that. Vast's log of it is `/var/lib/vastai_kaalia/self_test.log`. If the machine starts again meanwhile, nothing ends the listing before its three hours are over: look in Vast's console.

**You can always do it yourself.** Run Vast's command as its console says, and then `hostmux setup`: it finds Vast's software and goes on after it.

## Clore.ai's software

The step `install-clore` runs Clore.ai's own installer. hostmux keeps no copy of it and does not change it. **It was tested with a double, and no real one was run.**

**What Clore.ai says of it,** on [its page](https://docs.clore.ai/for-hosts/installing-clore-hosting/installing-clore-hosting-ubuntu) as it was on 2027-01-01: it is for Ubuntu 22.04 or newer on x86-64, NVIDIA's driver has to work first, and it installs Docker and NVIDIA's container toolkit. It fetches from Docker, NVIDIA, GitHub, GitLab, Docker Hub and Clore.ai.

**What Clore.ai does not say:** what it changes in the settings of a Docker that is there, whether it starts Docker again, whether it can be run twice, and whether the server is on offer right after it. So:

- **Take the machine off every other marketplace before you say yes,** and wait until nobody rents it. hostmux does not run the installer beside any container of Docker's. A renter who comes while it runs could lose their work.
- **Have no Docker that is a snap,** running or not, also beside another Docker. hostmux does not work with it, and Clore.ai's installer brings a Docker of its own. Setup stops and tells you how to remove the snap.
- **Look in [My Servers](https://clore.ai/my-servers) right after it.** For one of its ways Clore.ai names "default settings (max rental length 300 hours, USD autopricing at $5 per server per day for on-demand and spot)".

What it runs is always this, with your token:

```text
bash install --init-token <your init_token>
```

**The token is a secret, and others on the machine can see it.** Clore.ai documents no way to give it but as an argument. So while the installer runs, whoever is logged in can read it in the list of processes, as with Clore.ai's own command. hostmux writes it nowhere, and takes it out of the last lines that it shows if the installer fails. Of a whole command that you give, it takes the token and nothing else. It refuses Clore.ai's command for many machines at once, because that holds more than one server's token.

hostmux fetches the installer from `gitlab.com/cloreai-public/hosting-agent-installer`, where Clore.ai's own command gets it, and follows no redirect. Its SHA-256 is in the plan. Clore.ai does not sign the file, and it fetches more programs, which the SHA-256 does not cover.

It may take 90 minutes. Then hostmux ends it as it ends [Vast's](#vasts-software), with those of the programs that it started that are still in its process group. **Its status does not say whether it worked,** so the step is done only if it ended with status 0, `/opt/clore-hosting/client/auth` is there, `docker` is there, and the services `docker` and `clore-hosting` run.

**It is never run over what is there.** If `/opt/clore-hosting` exists:

- If all of that is true, or you put the software there yourself and the machine is registered, setup goes on.
- If hostmux's own run was not seen to end well, setup names what is missing. Clore.ai's page ends with a restart of the machine, so that comes first, once nobody rents it here or elsewhere. Then run setup again.
- If the software is there and the machine is not registered, you finish it as Clore.ai's page says.

**You can always do it yourself.** Follow Clore.ai's page, and then run `hostmux setup`.

## CDAQ's software

Setup does not install it. No build can connect CDAQ yet.

## How it goes away again

**`hostmux uninstall` removes none of this,** because containers, renters or you may need it by then. It names each and says how you remove it:

| What | How |
| --- | --- |
| The driver | `sudo apt-get purge nvidia-open`, `sudo apt-get autoremove --purge` and `sudo rm /etc/apt/sources.list.d/nvidia-cuda.list /usr/share/keyrings/cuda-archive-keyring.gpg`, and start the machine again |
| Docker | `sudo apt-get purge docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin docker-ce-rootless-extras` and `sudo rm /etc/apt/sources.list.d/docker.list /etc/apt/keyrings/docker.asc`. Images and containers stay until you delete `/var/lib/docker` and `/var/lib/containerd` |
| The toolkit | `sudo apt-get purge nvidia-container-toolkit nvidia-container-toolkit-base libnvidia-container-tools libnvidia-container1` and `sudo rm /etc/apt/sources.list.d/nvidia-container-toolkit.list /usr/share/keyrings/nvidia-container-toolkit-keyring.asc` |
| Vast's software | [Vast's own script](https://docs.vast.ai/host/hosting-overview), under "Uninstalling". **Never run it while a renter is on the machine:** wait until Vast's console shows that nobody rents it. What became of the disks and of `/etc/fstab` is yours to put back |
| Clore.ai's software | Clore.ai documents no removal, only [how to disable its services](https://docs.clore.ai/for-hosts/installing-clore-hosting/installing-clore-hosting-ubuntu) and Docker's. Its own is `clore-hosting.service`, and it is off after `sudo systemctl disable clore-hosting.service` and a restart. **Never do that while a renter is on the machine:** wait until My Servers shows that nobody rents it |
