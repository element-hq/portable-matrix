# Boson over a shared folder

> **Stale for hadron.** Written for boson (November 2026) and not kept up since. The hadron folder transport is specified in the SDK's `docs/transports/MSC-folder.md` (crate `matrix-sdk-portable-fs`), which is the source of truth; what follows describes the boson version, and its layout and run commands differ.

The dumbest store and forward there is: a directory two machines can see (Dropbox, iCloud Drive, Syncthing, a network share, or one disk) stands in for the homeserver. Nothing listens. Readers poll. If boson runs over this, it runs over anything.

## 1. Layout

`@alice:fs.localhost` lives in `users/alice@fs.localhost` under the root (the XMPP transport's local-at-domain spelling, since colons make bad file names). Everything is JSON.

| Homeserver endpoint | File |
|---|---|
| `/keys/upload` device keys, `/keys/signatures/upload`, cross-signing keys | `devices/<DEVICE>/directory.json`: the same per-device item the XMPP transport publishes to PEP; readers merge every device's item, newest `ts` wins for cross-signing keys |
| `/keys/upload` fallback key | `devices/<DEVICE>/fallback.json`: a key pool holding the fallback keys |
| `/keys/upload` one-time keys | `devices/<DEVICE>/otk/<n>.json`, one key per file (`{id, key}`) |
| `/keys/query` | read every `directory.json` of the user |
| `/keys/claim` | rename one `otk` file to a private name (the atomic step), read it, delete it; else the fallback key |
| `/sendToDevice` | `inbox/<ms>-<id>.json` in the recipient's folder: `{sender, type, device: "A,B" or "*", content}` |
| `/sync` to-device | every inbox file newer than the one last read; a new device starts at the end |
| `/sync` device-list changes | the modification times of everyone's `directory.json` |

Claim by rename makes one-time keys genuinely one-time, which the XMPP transport cannot do (nothing can consume an item from someone else's PEP node). It is atomic on one filesystem only: two replicas of a synced folder can both win, and the loser's Olm session fails at the recipient, which recovers by unwedging. Fine for a demo.

Files are written whole and renamed into place, so a reader or a folder syncer never sees half a file. Nothing is ever deleted: the inbox is the archive, as MAM is for XMPP.

Nothing authenticates a writer. As over XMPP, Olm and the DAG's signatures bind a message to its sender; the folder is a pipe.

## 2. Blocking

A reader watches the root recursively with the `notify` crate (FSEvents on macOS, inotify on Linux) and scans its inbox and the directories on every change, after a 50ms settle so a burst of files is one scan. A ten second poll (`POLL` in `photon/portable/fs.rs`) remains as the safety net, since a folder synced from elsewhere can change under a watcher that misses it; on wasm, where there is no watcher, the poll runs every second. The bridge's folder side watches the same way. A key read of a folder that is still empty waits up to five seconds for files to appear (`WAIT`), because a bridge fills a homeserver user's folder in on its next wake and a synced folder may be a moment behind. That is the whole answer to "how does a client block on a folder": the kernel tells it when something changed, and it looks again anyway now and then.

## 3. Clients

The SDK's filesystem transport is `crates/matrix-sdk/src/photon/portable/fs.rs` on branch `matthew/portable-matrix/3-fs`; `Photon::connect_fs(root)` instead of `connect_xmpp`. The portable transport became an enum (`portable::Transport`), so the two share the interception point.

Multiverse, the rust-sdk TUI in `labs/multiverse`, gained `--folder DIR --user @alice:fs.localhost`: no login, a session of its own making, rooms created through photon, invites accepted with Enter (and again if the Welcome has not arrived). It still takes its two positionals, the (unused) server name and the session directory: `multiverse --folder ~/Dropbox/boson --user @alice:fs.localhost fs.localhost ./session`.

## 4. The bridge

`portable-bridge --folder DIR` (`PM_FOLDER`) swaps the XMPP component for a folder side; the Matrix side is unchanged (`bridge/README.md`). With a folder there is nothing to answer a read, so the bridge materialises the homeserver's users:

- A folder `users/bob@matrix.localhost` appearing (the SDK creates it the first time it asks for bob's keys) means bob is wanted. The bridge writes his directory from `/user/keys/query` as one item under a `server` device, re-read every 15 seconds and rewritten only when it changed (so readers see a device-list change only when there is one).
- For each of bob's devices it keeps three one-time-key files ready, claiming from Synapse as they are consumed. Synapse hands out one-time keys until they run out, so a folder user's claim is a real Synapse claim one hop removed.
- Letters left in bob's inbox become `m.direct_to_device` EDUs to Synapse. Cursors are persisted in the bridge's data directory; a user first seen with an empty inbox is remembered as such, so the first letter is never mistaken for history.
- Synapse's to-device EDUs for `@alice:fs.localhost` become letters in alice's inbox.

Device-list EDUs are as dead here as for XMPP (`bridge/README.md` §2).

## 5. Running it

```
portable-matrix/networks/matrix/up.sh                       # matrix.localhost, resolves fs.localhost to the host
cd portable-matrix/bridge && PM_FOLDER=$PWD/../folder cargo run    # plus XMPP by default; --no-xmpp without Prosody
cd sdk-portable && cargo build -p multiverse
sdk-portable/target/debug/multiverse --folder portable-matrix/folder --user @alice:fs.localhost fs.localhost /tmp/alice
```

Only one bridge can be the host's :8448, so the XMPP bridge and the folder bridge take turns. Aurora (`npm run dev` in `aurora-portable`) logs bob in on http://localhost:8028; he invites `@alice:fs.localhost`, alice presses Enter on the invite.

Tests:

- `cargo test -p matrix-sdk --features experimental-xmpp,testing,sqlite --test integration -- fs::` runs two clients through a tempdir (no rig needed) and, with `PORTABLE_MATRIX_HS=http://localhost:8028 PORTABLE_FOLDER=<the bridge's folder>`, a Synapse user and a folder user through the bridge.
- `npx playwright test -c photon photon/folder.spec.ts` in `aurora-testing-portable`: bob in aurora, alice in multiverse (run in a pty, its screen read through headless xterm), chatting both ways.

## 6. Status

2026-11-07: all of the above passes. Found on the way: a folder user reading a homeserver user's keys before the bridge's next tick saw an empty folder and dropped the invite as "sender device not trusted", hence the five second wait; and the bridge's first sight of a user with an empty inbox left no cursor, so the first letter was taken for history.

Later the same day: the one second poll gave way to a `notify` watcher on both sides (the folder tests went from 4.3s to 2.4s). Not done: cleaning up inboxes and stale device folders; anything for synced-folder replicas racing on one-time keys; a wasm compile check of the SDK branch (needs the aurora wasm build's getrandom setup, so it happens on the merge into the wasm worktree).
