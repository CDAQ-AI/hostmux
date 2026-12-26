# Requests from marketplaces

This page is for a company that runs a GPU marketplace. It says how to ask for your marketplace to be added to hostmux, corrected in it or removed from it, and what happens then.

## Who can ask for what

| Request | Who can ask | Where |
| --- | --- | --- |
| Add a marketplace | Anyone | The [marketplace request form](https://github.com/CDAQ-AI/hostmux/issues/new?template=marketplace.yml) |
| Correct what hostmux says about a marketplace, or how it works with it | Anyone can point out a mistake. A change to how hostmux works with a marketplace, made because the marketplace asks for it, needs its representative | The [marketplace change form](https://github.com/CDAQ-AI/hostmux/issues/new?template=marketplace-change.yml) |
| Remove a marketplace | A representative of that marketplace | The [marketplace change form](https://github.com/CDAQ-AI/hostmux/issues/new?template=marketplace-change.yml) |

Both forms open a public issue. To write privately instead, use CDAQ's [contact page](https://www.cdaq.ai/contact) and say that it concerns hostmux. Send legal notices there too.

For a security problem, see [SECURITY.md](../SECURITY.md).

## How we check who is asking

Before we act for a marketplace, we confirm the request through a contact that the marketplace publishes on its own website. A GitHub account's name is not enough. Until the request is confirmed, nothing changes in hostmux.

Never send a password, a key or an identity document.

## Adding a marketplace

1. We read how a host takes a GPU off the market there, and the marketplace's rules about shared machines.
2. We test on a real machine whether it can share one safely.
3. If it can, its adapter is built and released. Until then it is shown as coming soon.

Nobody can pay to be added, or to be added sooner. If a marketplace cannot be added, the issue says why.

A marketplace can also cooperate directly: its agent asks hostmux for a GPU before it starts a renter. [How it works](how-it-works.md) explains the difference.

## Removing a marketplace

We honour a confirmed removal request by default. We may decline one, and if we do, we publish the reason.

When we honour one:

- Work on that marketplace's adapter stops.
- The next release leaves out support for it, and the documents no longer list it as supported or coming soon.
- That release still lets a host who used it remove what hostmux set up there, including any block hostmux placed.

What a removal cannot do:

- **It does not reach copies that hosts already run.** hostmux never updates itself and reports nothing to CDAQ, so nobody can switch those copies off or tell who has them. Releases already published do not change.
- **It does not bind other people's versions.** hostmux is under the [GNU General Public License](../LICENSE), so anyone may keep and publish a version of their own.

A marketplace that was removed can ask to be added again.

## What is public

Every confirmed request and its outcome is recorded in an issue with the [`marketplace` label](https://github.com/CDAQ-AI/hostmux/issues?q=label%3Amarketplace), including one that reached us privately. The record names the marketplace, what it asked for, what we decided and, if we declined, why. We do not publish private messages or the names of the people who wrote them.
