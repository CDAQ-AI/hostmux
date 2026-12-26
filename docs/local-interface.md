# The local interface

This page is for a marketplace that wants its agent to share machines safely. Through the local interface, your agent asks the machine's coordinator for a GPU before it starts a renter, and learns when another marketplace has one. Any marketplace can use it, and none needs CDAQ's leave.

The contract is one document: [api/local/openapi.yaml](../api/local/openapi.yaml). Write your client from it or generate one. The document is under the [Apache License 2.0](../api/local/LICENSE), not under hostmux's own licence, so your agent takes on neither hostmux's licence nor its language. A test holds the server to the document.

## Connecting

The interface is HTTP with JSON on a Unix socket, `/run/hostmux/hostmux.sock`. There is one request on each connection.

There is no key. The coordinator asks the system which user opened the connection, and the host's settings say which marketplace that user is. So your agent runs as a system user of its own, and that user is in the `hostmux` group, which may open the socket. Root is the host.

## Operations

| Operation | Request | What it does |
| --- | --- | --- |
| `getStatus` | `GET /v1/status` | Whether you can take holds now, and if not, what the host has to repair |
| `listGpus` | `GET /v1/gpus` | Every GPU, who holds it, and your own holds |
| `createHold` | `POST /v1/holds` | Ask for GPUs, all or none |
| `releaseHold` | `POST /v1/holds/{id}/release` | Give them back |
| `streamEvents` | `GET /v1/events` | Your whole view as one line of JSON, now and each time it changes |

## What your agent must do

1. **Ask first.** Before you start a renter, create a hold on its GPUs, with the disk it needs, whether it is on-demand or interruptible, and a reference of your own. Start nothing unless the answer is `201`.
2. **Treat silence as "taken".** If the coordinator cannot be reached, or answers with a status of 500 or more, start nothing new. Leave running renters alone.
3. **Release when the GPUs are clear.** Release the hold after your renter's work has gone from the GPUs, not before. A hold has no timer: it lasts until you release it.
4. **After a restart, compare.** `listGpus` shows your holds with your references. Release the ones whose renter has gone, and ask again for the ones that are running. Asking again with the same reference and terms gives you the same hold, so it is also what to do when an answer was lost.
5. **Watch your holds** for two fields, in `listGpus` or `streamEvents`:
   - `conflict_since`: another marketplace's renter was seen on your GPU. It should never happen. You decide what your renter gets.
   - `reclaim_by`: the host lets on-demand renters take GPUs from interruptible ones, and one elsewhere is waiting for yours. Stop your interruptible renter and release the hold before that time.

For example, as the agent's user:

```sh
curl --unix-socket /run/hostmux/hostmux.sock http://localhost/v1/holds \
  --data '{"gpus":["GPU-1f0c9d3e-5b1a-4c55-9d0e-3f1f6c1f2a10"],"disk_gb":100,"ref":"lease-42","class":"on_demand"}'
```

## When a hold is refused

An error has a `code`, which does not change, and a `message` for a person. The document lists every code. The ones to plan for:

| Code | What to do |
| --- | --- |
| `gpu_held`, `gpu_busy` | Someone else has it. The race was lost before your renter started. |
| `block_unconfirmed`, `marketplace_unavailable` | hostmux could not make sure that the GPU is blocked elsewhere. Try later. |
| `sharing_failed` | The host's last test of sharing failed. Wait until `getStatus` says you can take holds. |
| `idle_gpus_available` | You named a GPU that has a renter while others are idle. Ask for those. |
| `displacement_timed_out` | An interruptible renter did not clear within your `wait_s`. |

A grant takes as long as the other marketplaces take to confirm their blocks, and up to `wait_s` more when a renter has to be displaced. Give your client a timeout to match.

## What you learn about the others

`getStatus` gives you the names of the other marketplaces on the machine and nothing else about them. `listGpus` and `streamEvents` also say which marketplace holds a GPU, whether its renter is on-demand or interruptible, whether you may displace that renter, and since when. You never see another marketplace's references, disk, conflicts, keys or listings, and when one of them is the reason that holds are refused, you are not told which. They learn the same about you, and no more.

## What the host can do

Root can do two things here that an agent cannot. It can reserve GPUs for one marketplace with a **standing** hold: that marketplace's agent then asks for a hold inside it for each renter, and nobody else can have those GPUs. And it can take a **rehearsal** hold, which tests that blocks work. The host's commands for both are [still being built](../README.md#status).

## Trying it

The service is `hostmux run`. A host never runs it by hand, and setup will install it, but you can to test an agent. Give it a settings file:

```json
{
  "format": 1,
  "priority": "never_displace",
  "cooperating": [{ "marketplace": "cdaq", "uid": 998 }],
  "watched": [],
  "state_directory": "/tmp/hostmux/state",
  "socket": "/tmp/hostmux/hostmux.sock"
}
```

`uid` is the system user of the marketplace's agent. Then run `hostmux run --settings <file>`. It reads the GPUs with `nvidia-smi`. Without that it still answers `getStatus`, and refuses holds.
