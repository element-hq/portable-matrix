# Boson over the Katzenpost mixnet (Pigeonhole)

> **Current for hadron.** Hadron runs over Pigeonhole on the SDK branches `matthew/transport/15-pigeonhole` to `19-pigeonhole-members` (crate `matrix-sdk-portable-pigeonhole`); there is no proto-MSC yet, so this file is the description. The rigs are `katzenpost/` (a thin-client daemon for the namenlos mixnet: `up.sh`; a local mixnet in docker: `local.sh`) and `reticulum/` (a replica with no mixnet in front: `up.sh`). Sections dated before 2026-12 were measured with boson.

An experiment: every other transport here is a pipe, this one is meant to hide metadata. A
katzenqt1 group on Katzenpost's Pigeonhole storage stands in for the homeserver. Background:
[Understanding Pigeonhole](https://katzenpost.network/docs/pigeonhole_explained/), the
[group chat spec](https://katzenpost.network/docs/specs/groupchat/).

## Shape

A katzenqt1 group is the shared folder of the folder transport (`FS.md` on the branch `boson`; the SDK's `MSC-folder.md`) with the mixnet under it: each member writes a
stream of its own and reads everyone else's. Every boson item is a file posted to the group
(`photon/portable/pigeonhole.rs`, feature `experimental-pigeonhole`, non-wasm):

| Homeserver endpoint | Post |
|---|---|
| key uploads, cross-signing keys, signatures | `keys`: the device's directory item and fallback keys, posted 2s after they last changed, and again when an unknown device appears |
| `/keys/query`, `/keys/claim` | answered locally from the `keys` posts read so far (a round trip would take minutes); claims get the fallback key |
| `/sendToDevice` | `to-device`: a letter and its recipient; everyone reads it, the recipient keeps it |
| `/sync` | the group's new lines |

Joining is katzenqt1's: the joiner mints a contact voucher, hands it over out of band, a member
invites it (`Photon::pigeonhole_voucher`, `pigeonhole_invite`, `pigeonhole_joined`).

## Deliberately simple

- One group carries every room of its members, so members see each other's ciphertext traffic.
  A group per room, its streams rotated on each MLS epoch that removes someone, is the design
  that makes MLS membership govern who can observe the room at all.
- Posts are plain JSON files. A box holds 1549 bytes and takes about half a minute, so
  compression or CBOR is the first speed-up.
- Never bridge these rooms: the hub would see everything the mixnet hides.
- The crate linked, `pigeonhole_protocols`, is AGPL-3.0-only, hence the separate feature.

## Running

```
portable-matrix/networks/pigeonhole/katzenpost/up.sh        # kpclientd against the public namenlos mixnet
cd sdk-portable
cargo test -p matrix-sdk --features experimental-pigeonhole,testing,sqlite --test integration pigeonhole::
PORTABLE_KP_DAEMON=$PWD/../portable-matrix/networks/pigeonhole/katzenpost/kp.sock cargo test ... pigeonhole::test_two -- --nocapture   # one test at a time: they share the daemon
```

Without `PORTABLE_KP_DAEMON` the test uses an in-memory Pigeonhole (26s). The daemon sends
cover traffic for as long as it runs: 1.5 packets/s, about 380 MiB a day each way. Stop it with
`kill $(cat networks/pigeonhole/katzenpost/kpclientd.pid)`.

## Measurements (namenlos, 2026-11-19)

Plain katzenqt1, two members through one daemon:

| Step | Time |
|---|---|
| joiner mints a voucher | 84s |
| invite until the joiner is in the group | 61s |
| a text, one way | 25s and 79s |
| until its sender sees it acknowledged | 86s and 160s |
| a 2 KB file | 124s |

A boson room, two clients through one daemon (the integration test, 18 minutes end to end):

| Step | Time | What crossed the mixnet |
|---|---|---|
| bob's voucher | 48s | |
| bob in the group | 58s | |
| alice has bob's keys | 192s | a 3.2 KB `keys` post |
| bob has alice's keys | 278s | alice's 3.2 KB repost |
| bob's invite | 200s | a 5 KB invite |
| bob's Welcome, and his join | 210s | an 8 KB letter |
| alice sees bob joined | 20s | a 1.4 KB letter |
| a message, each way | 46s and 52s | a 1.2 KB letter |

Setting a room up is dominated by the key posts and the invite (15 of the 18 minutes); once in,
a message takes under a minute. Bob's keys were posted a third time, to no one's benefit: the
repost rule answers every unknown device, and with two members each is the other's newcomer.

## A local mixnet (2026-11-20)

`networks/pigeonhole/katzenpost/local.sh` runs a whole mixnet in docker, namenlos' shape cut to the least that still
routes, votes and replicates, with every rate raised. It drives Katzenpost's own
`docker/Makefile` at the revision `up.sh` pins (the first run builds images and binaries, a few
minutes; then three more for the first consensus, which `local.sh wait` waits out).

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

```
portable-matrix/networks/pigeonhole/katzenpost/local.sh           # up: the client daemon on 127.0.0.1:33000
portable-matrix/networks/pigeonhole/katzenpost/local.sh wait      # until every node is in the consensus
portable-matrix/networks/pigeonhole/katzenpost/local.sh run-ping  # 10 Sphinx round trips
cd sdk-portable
PORTABLE_KP_DAEMON=127.0.0.1:33000 cargo test -p matrix-sdk \
  --features experimental-pigeonhole,testing,sqlite --test integration pigeonhole::test_two -- --nocapture
portable-matrix/networks/pigeonhole/katzenpost/local.sh stop
```

It is for running the real protocol end to end at a bearable speed, not for hiding anyone (one
machine, one client, one mix per layer). The boson room test with decoys off, 133s against 18
minutes:

| Step | namenlos | local |
|---|---|---|
| bob's voucher | 48s | 4s |
| bob in the group | 58s | 16s |
| alice has bob's keys | 192s | 20s |
| bob has alice's keys | 278s | 32s |
| bob's invite | 200s | 22s |
| bob's Welcome, and his join | 210s | 16s |
| alice sees bob joined | 20s | 8s |
| a message, each way | 46s and 52s | 6s and 8s |

The steps land on multiples of 2s: what is left is mostly our own polling and katzenqt1's
retries, not the mixnet (the direct replica below shows the floor). macOS needs nothing extra:
the script shims the one GNU `sed -i` the Makefile uses.

### Cover traffic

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

The room test took 165s and 193s with decoys on against 133s and 135s off. Messages are still
6-8s; the extra is in the set-up steps (the invite, 24s to 38s and 56s). No node logged a
dropped packet and I did not find the cause.

## Without the mixnet (2026-11-19)

The same katzenqt1 group and BACAP boxes on a replica reached directly: `pigeonhole_rns`' Rust
replica behind a Reticulum TCP interface, which also pushes a box to a waiting reader. The
replica still cannot link boxes into streams by their ids, but it (and the network) sees which
address reads and writes what, and when: this is for comparing speeds, not a way to hide metadata.

```
portable-matrix/networks/pigeonhole/reticulum/up.sh         # the replica on 127.0.0.1:42450
cd sdk-portable
PORTABLE_PH_REPLICA=127.0.0.1:42450 cargo test -p matrix-sdk \
  --features experimental-pigeonhole-direct,testing,sqlite --test integration pigeonhole:: -- --nocapture
kill $(cat portable-matrix/networks/pigeonhole/reticulum/replica.pid)
```

The same test, two clients and a replica on one machine (loopback, so no network latency):

| Step | Mixnet | Direct | What the direct time is |
|---|---|---|---|
| bob's voucher | 48s | 0.0s | |
| bob in the group | 58s | 5.2s | one katzenqt1 retry (`RETRY_MS`, 5s) |
| alice has bob's keys | 192s | 2.2s | our 2s `SETTLE` before posting keys |
| bob has alice's keys | 278s | 0.0s | |
| bob's invite | 200s | 0.1s | |
| bob's Welcome, and his join | 210s | 0.1s | |
| alice sees bob joined | 20s | 0.1s | |
| a message, each way | 46s and 52s | 0.1s | |
| end to end | 18 min | 9.0s | 7.4s of it the two timers above |

A run stores 27 boxes of 1549 bytes. The in-memory Pigeonhole takes 25s for the same test only
because it has no push, so every read waits out a 5s poll.

## Without DMLS: bare rooms (2026-11-19)

`PigeonholeConfig::bare` (sdk-portable branch `9-pigeonhole-bare`, test
`pigeonhole::test_bare`): the room keeps its DAG, auth rules and state resolution, but has no
MLS group and no Olm. Each event is posted as it is to the katzenqt1 group, whose BACAP streams
are then the room's only encryption; no keys are posted, there is no Welcome, and an invite is
the room's state in one post. A comparison point, not a design: events are unsigned, so a member
id is bound to the first stream that claims it (one device each); everyone in the group reads
every room in it (it wants a group per room); there is no post-compromise security, removing a
member means everyone else starting a new stream, and repair, typing and receipts are not carried.

| Step | DMLS, mixnet | Bare, mixnet | Bare, direct | What a bare room posts |
|---|---|---|---|---|
| bob's voucher | 48s | 24s | 0.0s | |
| bob in the group | 58s | 64s | 5.2s | |
| each has the other's keys | 470s | none | none | |
| bob's invite | 200s | 112s | 0.1s | the room's state (2.1 KB) and the invite event (0.4 KB) |
| bob's Welcome, and his join | 210s | 0s | 0.1s | |
| alice sees bob joined | 20s | 50s | 0.1s | a 0.4 KB event |
| a message, each way | 46s and 52s | 70s and 38s | 0.1s | a 0.35 KB event |
| end to end | 18 min | 6.0 min | 6.4s | 11 boxes, against 27 |

Two thirds of the 18 minutes was setting up Olm and the MLS group. A message is one box either
way, so it is no faster. One run each: tens of seconds between shared steps is noise.
