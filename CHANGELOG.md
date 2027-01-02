# Changelog

What changed for a host in each version of hostmux. The form is that of [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and the versions follow [Semantic Versioning](https://semver.org).

## [Unreleased]

There is no release yet. This is what the first one will have.

### Added

- A coordinator that keeps one holder for each GPU, writes every hold down before it counts, and grants nothing when it is in doubt.
- The local interface, through which a marketplace's own agent asks for a GPU before it starts a renter.
- `check` and `setup`: read the machine, show every change and every risk, and apply them after a yes, also from a file of answers.
- On a machine without NVIDIA's driver, Docker, NVIDIA's container toolkit or Vast's own software, `setup` offers to install each, after a yes for that step alone. It cannot undo that, and never starts the machine again. Not tried on a real fresh machine yet.
- Vast as a marketplace that hostmux watches: it sees rentals there, and blocks the machine while another marketplace's renter has a GPU.
- Clore.ai on the list of marketplaces, as coming soon. What watches it, hides the server there and lists it is built, and only in a build made with `--features clore`, which then asks for a `yes` of its own before it watches a second marketplace. It was tested against a double of Clore.ai alone, and never on Clore.ai itself.
- Lium on the list of marketplaces, as coming soon. What watches it, pauses the node there and changes its price is built, and only in a build made with `--features lium`. To share the GPUs of one system breaks Lium's rule as it is written, so it asks for a `yes` of its own to that, in Lium's words. It was tested against a double of Lium alone, and never on Lium itself.
- `list`, `add` and `remove` for one marketplace at a time on a machine that is set up.
- `verify`, which says whether each marketplace can rent the machine, and `verify --rehearse`, which shows that sharing works.
- `status` with alerts to a command of the host's, `repair` for what somebody undid, and `repair --lost-holds` for a file of holds that is gone.
- `reserve` and `release`: GPUs that are kept for one marketplace, and a hold that nobody ends.
- `upgrade` and `install.sh`: signed releases, checked before anything of them runs, with the way back to the old program.
- `ui`: setup as a page in your own browser, served by the machine itself to nobody else, with the same plan and the same yes. It notices if something else answers in hostmux's place, and names the ways on if the machine's `sshd` refuses the `ssh` line to it.
- The status on that page: who has each GPU on each marketplace, kept current by itself, with a word if it is not, what needs you, and every other command with its plan and its yes.
- `uninstall`, which undoes every change on record and says what is left.
