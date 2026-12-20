# Tachyon over Katzenpost (Pigeonhole)

> **Current.** Both kinds of Tachyon room run here: rooms the transport carries with no MLS
> (photon-style) and hadron rooms tunnelled. The transport is the SDK crate `matrix-sdk-portable-pigeonhole`
> (branches `matthew/transport/15-pigeonhole` to `19-pigeonhole-members`). Its design is in the
> SDK's `docs/hadron/TRANSPORTS.md` §2.4 and the crate's `README.md`, which also has the
> per-step timings and box counts; there is no proto-MSC yet. This file is the rigs and what
> was measured on them. The boson version (and its comparisons with a bare replica and with
> rooms without DMLS) is `PIGEONHOLE.md` on the branch `boson`.

Every other transport here is a pipe; this one is meant to hide metadata. Katzenpost's
Pigeonhole storage, reached through the mixnet, stands in for the homeserver: users meet in
katzenqt1 groups, where each device writes a stream of its own and reads every other.
Background: [Understanding Pigeonhole](https://katzenpost.network/docs/pigeonhole_explained/),
the [group chat spec](https://katzenpost.network/docs/specs/groupchat/).

The crate works two ways:

- **Rooms the transport carries** (photon-style, no MLS): the mixnet hides who talks to whom and a group is
  encrypted to its members, so a room is its signed event graph posted to a group. Two users
  become contacts by a voucher one hands the other out of band; keys, invites and a room of
  two pass in the contact's group, and a larger room has a group of its own. This is what
  maser uses.
- **Hadron tunnelled**: hadron as on a homeserver, MLS and all, with one group standing in
  for the homeserver.

Never bridge these rooms: the hub would see everything the mixnet hides. The crate links
`pigeonhole_protocols`, which is AGPL-3.0-only.

## Rigs

```sh
katzenpost/up.sh            # a client daemon (kpclientd) for the public namenlos mixnet: socket katzenpost/kp.sock
katzenpost/local.sh         # a whole mixnet in docker; its client daemon on 127.0.0.1:33000
katzenpost/local.sh wait    # until every node is in the consensus (about three minutes after the first start)
katzenpost/local.sh run-ping
katzenpost/local.sh stop
kill $(cat katzenpost/kpclientd.pid)    # stop the namenlos daemon
```

The namenlos daemon sends cover traffic for as long as it runs: 1.5 packets/s, about 380 MiB
a day each way. A socket path must stay under 104 bytes, which is why the daemon's socket is
a file beside the script.

```sh
# SDK tests (in memory without PORTABLE_KP_DAEMON, about half a minute)
PORTABLE_KP_DAEMON=127.0.0.1:33000 PORTABLE_WAIT_SECS=3600 \
  cargo test -p matrix-sdk-portable-pigeonhole --test pigeonhole -- --nocapture --test-threads=1
PORTABLE_KP_DAEMON=$PWD/katzenpost/kp.sock ...     # the same over namenlos; one test at a time, they share the daemon
```

`local.sh` drives Katzenpost's own `docker/Makefile` at the revision `up.sh` pins: namenlos'
shape cut to the least that still routes, votes and replicates, with every rate raised. It is
for running the real protocol end to end at a bearable speed, not for hiding anyone (one
machine, one client, one mix per layer). macOS needs nothing extra.

| | namenlos' parameters | local |
|---|---|---|
| directory authorities | 6 (Katzenpost's stock testnet) | 3 |
| mixes | 7 over 3 layers (stock) | 3, one a layer |
| gateways, service nodes, replicas | 5, 4, 4 (stock) | 1, 1, 3 |
| mean delay per hop (`mu`) | 1s (0.001/ms) | 20ms (0.05/ms) |
| client send rate (`lP`, and `lL`, `lM`, `lR`) | 1 packet/s | 20 packets/s |
| epoch | 20 minutes | 2 minutes |
| client loops (`lL`) | 0.5/s | 10/s |
| mix loops (`lM`) | 0.5/s | 20/s |
| courier and replica links (`lR`) | 20/s | 20/s |
| decoy traffic | yes | yes (the Makefile's default is none) |

## How long it takes over namenlos

### Two people in maser (2026-12-20)

Two maser instances through one client daemon, rooms the transport carries (no MLS), one run.
Messages were sent one at a time and seen by polling the room list every second.

| Step | Time |
|---|---|
| **Contact**: Bob mints his code | 63 s |
| Alice adds it | at once |
| Alice can invite Bob (his keys have reached her) | 5 min 52 s after adding; 7 min 01 s after Bob began |
| **Room**: Alice creates it | at once (local) |
| The invite reaches Bob | 2 min 24 s |
| Bob's join reaches Alice | 3 min 23 s more (5 min 48 s from invite to join seen) |

| **A message** | Samples | Median |
|---|---|---|
| Alice to Bob | 34, 20, 69, 47 s (and a first one at 256 s, probably an old backlog draining) | 41 s |
| Bob to Alice | 29, 35, 34, 30, 40 s | 34 s |

So about seven minutes to make a contact, six more to share a room, and then roughly half a
minute a message: a message is one box, and a box takes about 30 s to write and to read on
namenlos.

Those message times are after a fix. As first measured (SDK branch 18) they were far worse:

| A message, before | Samples (n=6) | Median |
|---|---|---|
| Alice to Bob | 86, 47, 148, 254, 132, 169 s | 140 s |
| Bob to Alice | 102, 261, 424, 384, 223, 371 s | 316 s |

Every key upload re-posted the same `keys` box, and maser resyncs every minute, so each
message queued behind several key boxes on both the write and the read side (185 of 202
posts in Alice's contact group were keys, 13 were messages). Keys are now posted again only
when an upload changes them (SDK `1c6c2dfc9`, on branch 19). The contact and room times above
were measured before the fix and have not been measured since. Also seen and not looked into:
the daemon logged 77 ARQ resends for about 42 box operations.

### The SDK's tests, hadron tunnelled (2026-12-19)

Both users' devices share one client daemon. Step by step, with the local mixnet beside it,
in the crate's `README.md`.

| Test | Boxes posted | namenlos | local mixnet |
|---|---|---|---|
| two users: group, keys, room, invite, join, a message each way | 26 to 28 | 1127 s (19 min) | 104 s |
| the same, then one user's second device takes the room up | 90 to 92 | 4467 s (74 min) | 472 s |

Within the two-user test, each message took 126 s (with the room set-up before it) and 168 s.
Rooms with no MLS have not been run through the SDK's tests on namenlos; on the local mixnet
that test takes 64 s against 219 s tunnelled, and writes 12 boxes against 36.

## Cover traffic on the local mixnet (2026-11-20)

Measured while the boson room test ran; the mixnet's side of it does not depend on what the
clients carry.

With decoys on, what each node carries, idle (bytes on its interface over 60-90s; a Sphinx
packet is 3082 bytes):

| Node | In | Out | CPU |
|---|---|---|---|
| client daemon | 99 kB/s (0.8 Mbit/s, 8.5 GB/day) | 190 kB/s (1.5 Mbit/s, 16.5 GB/day) | 13% of a core |
| gateway | 370 kB/s | 280 kB/s | 19% |
| each mix | 660 kB/s (5.3 Mbit/s, about 215 packets/s) | the same | 22% |
| service node | 605 kB/s | the same | 24% |
| each replica | 207 kB/s (1.7 Mbit/s) | the same | 4% |

About 3.7 MB/s (29 Mbit/s) in all, against nothing when idle with decoys off. The namenlos
daemon's cover is some 380 MiB/day each way: the cost scales with the rates, so 20 times the
speed is about 20 to 40 times the traffic.

Does it shield? The room test's real traffic is 3 packets/s from the client on average and 6.4
in its busiest 5s, against 20 `lP` slots a second, so it always fits in slots that would
otherwise carry a loop. Measured in 5s windows, idle (29 windows) against the test running (27):

| Node, packets/s in | Idle | Test running | Decoys off, test running |
|---|---|---|---|
| mix1 | 218.5 (sd 17.0) | 215.2 (sd 17.7) | 5.2, from 0 |
| gateway | 121.9 (sd 11.6) | 121.7 (sd 10.0) | 7.8, from 0.1 |
| replica1 | 68.1 (sd 6.5) | 68.5 (sd 6.0) | 1.0, from 0 |

So the volume on every link is the same whether or not anyone is talking. (The client daemon's
own interface also carries the app's thin-client connection, so it is not a clean reading of the
client's link: 62.0 idle, 63.6 running.) What a 20ms hold cannot give is depth of mixing: a mix
holds throughput times delay, here 215/s x 20ms = 4.3 packets, so a packet crosses a given mix
with no other packet in it about 0.3% of the time (e^-4.3 / 5.3). On namenlos' 1s hold the same
4.3 takes 4.3 packets/s. To hold 10 at 20ms a mix needs 500 packets/s (1.5 MB/s), which here
means `lM` near 0.08. What the levels have to satisfy:

- `lP` above the client's busiest real rate, or real packets queue (latency, not a leak). 0.01
  would cover this test; untested.
- `lR` above the courier's query rate to each replica (1/s here): 0.02 is 20 times that, and is
  kept because the replicas also jitter each reply by up to 1/`lR`.
- `lM` and the gateway's rate (derived: `lP`+`lL` when a layer has one mix) set how full the
  mixes are when clients are few. All of the 4.3 here is the network's own loops plus one client.

The (boson) room test took 165s and 193s with decoys on against 133s and 135s off. Messages are still
6-8s; the extra is in the set-up steps (the invite, 24s to 38s and 56s). No node logged a
dropped packet and I did not find the cause.
