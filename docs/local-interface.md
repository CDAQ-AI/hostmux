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
| `getReport` | `GET /v1/report` | The host only: everything that `hostmux status` shows |
| `getUsage` | `GET /v1/usage` | The host only, and only in a build with the feature `usage`: [who had the GPUs](usage.md), and what that earned |
| `clearUsage` | `POST /v1/usage/clear` | The same: remove that record |

## What your agent must do

1. **Ask first.** Before you start a renter, create a hold on its GPUs, with the disk it needs, whether it is on-demand or interruptible, and a reference of your own. Start nothing unless the answer is `201`.
2. **Treat silence as "taken".** If the coordinator cannot be reached, or answers with a status of 500 or more, start nothing new. Leave running renters alone.
3. **Release when the GPUs are clear.** Release the hold after your renter's work has gone from the GPUs, not before. A hold has no timer: it lasts until you release it.
4. **After a restart, compare** before you start anything. The same goes for a lost answer, and for a coordinator that restarted after it answered `storage_failed`.
   1. Read `listGpus`. It shows your holds with your references.
   2. If one is `pending`, an earlier request of yours is still being worked on. Read again until it is `granted` or gone.
   3. Release each granted hold whose renter is not running.
   4. Ask again for each renter that is running. The same reference and terms give you the same hold.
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
| `gpu_held` | Someone else has it. The race was lost before your renter started. |
| `gpu_busy` | A process or a container still uses it. After a release that can last half a minute, until the last container has ended. Try again then. |
| `block_unconfirmed`, `marketplace_unavailable` | hostmux could not make sure that the GPU is blocked elsewhere. Try later. |
| `repair_needed` | Something that hostmux set up on the machine is undone. Wait until `getStatus` says you can take holds. |
| `sharing_failed` | The host's last test of sharing failed. Wait until `getStatus` says you can take holds. |
| `idle_gpus_available` | You named a GPU that has a renter while others are idle. Ask for those. |
| `displacement_timed_out` | An interruptible renter did not clear within your `wait_s`. |
| `hold_conflicted` | You asked again for a hold of yours, and another marketplace's renter was seen on its GPU. Start nothing on it. Release it once your own renter has gone. |

## How long to wait

A grant asks every marketplace, one after another, and waits its turn behind other requests. It takes seconds where a marketplace shows a block at once. Vast shows late whom a new block paused, so the first grant there takes 15 to 40 seconds. On Lium a pause has to show for 12 seconds, so the first grant beside it takes some 15 seconds. Set these timeouts:

| Operation | Timeout |
| --- | --- |
| `getStatus`, `listGpus`, `getReport`, `getUsage` | 10 seconds |
| `releaseHold` | 600 seconds |
| `createHold` | 600 seconds more than your `wait_s` |
| `streamEvents` | 45 seconds without a line, which is three heartbeats |

These are no upper bounds. With several marketplaces, slow answers and other requests before yours, it can take longer. A timeout is not a refusal: the hold may have been granted. Ask again with the same reference.

**Keep the connection fully open until the answer arrives.** If you close it, or only your sending side, the coordinator takes it that you have left and drops a request that is still waiting. A client that sends a request and then closes its sending side, as `nc -N` does, gets `caller_gone`. So does one that sends anything after its request, even an empty line.

`wait_s` is how long a renter who has to be displaced may take to clear, at most 900 seconds. Without it nobody is displaced, and you get `gpu_held`.

## As the interface grows

The path says the version of the contract, `/v1`. `interface` in `getStatus` says which version of the document this coordinator serves. Within `/v1` things are only added, so your agent must:

- ignore a field or an event type it does not know;
- take an error code it does not know by its HTTP status;
- take any `phase` but `granted` as not granted;
- take a `repair` it does not know as "holds cannot be taken".

Requests are strict: a field that the coordinator does not know is refused.

## What you learn about the others

`getStatus` gives you the names of the other marketplaces on the machine and nothing else about them. `listGpus` and `streamEvents` also say which marketplace holds a GPU, whether its renter is on-demand or interruptible, whether you may displace that renter, and since when. You never see another marketplace's references, disk, conflicts, keys or listings, and when one of them is the reason that holds are refused, you are not told which. They learn the same about you, and no more.

## What the host can do

Root can do four things here that an agent cannot. It can release any hold, which [`hostmux release`](status.md#clearing-a-hold) does for one that its agent forgot: that agent then gets `unknown_hold` for it. It can read the whole state with `getReport`, which [`hostmux status`](status.md) shows, and it alone learns from `getStatus` which settings file the coordinator read when it started: `settings_digest` is the file's SHA-256, and `null` for an agent. It can reserve GPUs for one marketplace with a **standing** hold: that marketplace's agent then asks for a hold inside it for each renter, and nobody else can have those GPUs. And it can take a **rehearsal** hold, which tests that blocks work. Released with the outcome `passed` or `failed`, it says so. Whether what left the offers comes back shows only after the release, so the outcome of the last one can also be given then, by one more release of the same hold. Without an outcome, as after a test that was cut off or could not tell, it never shows that sharing works. One that is refused shows nothing, also with `block_unconfirmed`. `hostmux verify --rehearse` makes one, and `hostmux setup` does if the host wants it. `hostmux reserve` makes and releases standing holds, [one for each GPU](priority-and-reserve.md#gpus-that-you-keep-for-one-marketplace), with a reference that begins with `reserve-`. It can keep a GPU that a renter of the same marketplace has already.

## Trying it

The service is `hostmux run`. A host never runs it by hand, and `hostmux setup` installs it, but you can to test an agent. Run it as your own user, not as root, and play the agent yourself. Put your own user id, which `id -u` prints, in a settings file:

```json
{
  "format": 1,
  "priority": "never_displace",
  "cooperating": [{ "marketplace": "cdaq", "uid": 1000 }],
  "watched": [],
  "state_directory": "/tmp/hostmux/state",
  "socket": "/tmp/hostmux/hostmux.sock"
}
```

No coordinator starts without its file of holds, because one that is missing was lost. Setup writes the first one. Here you do, with nobody in it:

```sh
mkdir -p /tmp/hostmux/state
echo '{"format":1,"sharing":{"state":"not_yet_proven","since":null},"counts":{},"holds":[],"rentals":[]}' \
  > /tmp/hostmux/state/holds.json
```

Then run `hostmux run --settings <file>`, and in another shell:

```sh
curl --unix-socket /tmp/hostmux/hostmux.sock http://localhost/v1/status
```

It reads the GPUs with `nvidia-smi`. Without that it still answers `getStatus`, and refuses holds.

To let in an agent that has a user of its own, put that user's id in `uid` and add the user to your own group, because the socket is open to its owner and their group only. The state directory is closed to everyone but you, so keep the socket outside it, as here.
