# Boson over the Katzenpost mixnet (Pigeonhole)

An experiment: every other transport here is a pipe, this one is meant to hide metadata. A
katzenqt1 group on Katzenpost's Pigeonhole storage stands in for the homeserver. Background:
[Understanding Pigeonhole](https://katzenpost.network/docs/pigeonhole_explained/), the
[group chat spec](https://katzenpost.network/docs/specs/groupchat/).

## Shape

A katzenqt1 group is the shared folder of `FS.md` with the mixnet under it: each member writes a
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
portable-matrix/katzenpost/up.sh        # kpclientd against the public namenlos mixnet
cd sdk-portable
cargo test -p matrix-sdk --features experimental-pigeonhole,testing,sqlite --test integration pigeonhole::
PORTABLE_KP_DAEMON=$PWD/../portable-matrix/katzenpost/kp.sock cargo test ... pigeonhole::test_two -- --nocapture   # one test at a time: they share the daemon
```

Without `PORTABLE_KP_DAEMON` the test uses an in-memory Pigeonhole (26s). The daemon sends
cover traffic for as long as it runs: 1.5 packets/s, about 380 MiB a day each way. Stop it with
`kill $(cat katzenpost/kpclientd.pid)`.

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

`katzenpost/local.sh` runs a whole mixnet in docker, namenlos' shape cut to the least that still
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
| decoy traffic | yes | none |

```
portable-matrix/katzenpost/local.sh           # up: the client daemon on 127.0.0.1:33000
portable-matrix/katzenpost/local.sh wait      # until every node is in the consensus
portable-matrix/katzenpost/local.sh run-ping  # 10 Sphinx round trips
cd sdk-portable
PORTABLE_KP_DAEMON=127.0.0.1:33000 cargo test -p matrix-sdk \
  --features experimental-pigeonhole,testing,sqlite --test integration pigeonhole::test_two -- --nocapture
portable-matrix/katzenpost/local.sh stop
```

It hides nothing (one machine, one mix per layer, no decoys, 20ms of mixing): it is for running
the real protocol end to end at a bearable speed. The boson room test, 133s against 18 minutes:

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

## Without the mixnet (2026-11-19)

The same katzenqt1 group and BACAP boxes on a replica reached directly: `pigeonhole_rns`' Rust
replica behind a Reticulum TCP interface, which also pushes a box to a waiting reader. The
replica still cannot link boxes into streams by their ids, but it (and the network) sees which
address reads and writes what, and when: this is for comparing speeds, not a way to hide metadata.

```
portable-matrix/reticulum/up.sh         # the replica on 127.0.0.1:42450
cd sdk-portable
PORTABLE_PH_REPLICA=127.0.0.1:42450 cargo test -p matrix-sdk \
  --features experimental-pigeonhole-direct,testing,sqlite --test integration pigeonhole:: -- --nocapture
kill $(cat portable-matrix/reticulum/replica.pid)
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
