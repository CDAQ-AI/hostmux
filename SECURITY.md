# Security

hostmux runs on machines that hold marketplace keys, and setup runs with root. A flaw in it matters, and reports are welcome.

## Reporting a vulnerability

Report it privately through GitHub: [open a security advisory](https://github.com/CDAQ-AI/hostmux/security/advisories/new). You can also write to security@cdaq.ai, the address CDAQ publishes in its [security.txt](https://www.cdaq.ai/.well-known/security.txt). Please do not open a public issue or pull request for it.

Say what you found, how to reproduce it, and what an attacker could do with it. You will get a reply as soon as the report has been read, and credit in the fix's release notes unless you would rather not be named.

## What counts

- A way for a marketplace key, a setup code or any other secret to leave the machine, or to reach a log, a plan, a record or an error message.
- A way to make hostmux change a machine or a listing without the host's confirmation.
- A way for another user or another web page on the host's machine to drive hostmux.
- A way to make a GPU serve two marketplaces' renters at once.
- A flaw in how a release is signed or how its signature is checked.

## Supported versions

hostmux has no release yet. Once it has, fixes go to the latest release.
