# portable-matrix

Rooms held by their members' devices (hadron, and boson before it:
`matrix-rust-sdk-private`, `docs/hadron/` and `docs/boson/`), carried over
networks other than Matrix. This repository holds the **bridge** between
those networks and the **rigs** (dev servers) for them. The transports
themselves are crates of the SDK, and each one's wire format is a proto-MSC
in the SDK's `docs/transports/`: those are the source of truth, and the
documents here are run notes and history.

| Network | Here | Specified in (SDK) | Hadron |
|---|---|---|---|
| Matrix | [`networks/matrix`](networks/matrix/README.md): Synapse | | current |
| atproto spaces | [`networks/atproto`](networks/atproto/README.md): run notes (the rig is social-app's mock network) | `MSC-atproto.md` | current, bridged |
| ActivityPub | [`networks/activitypub`](networks/activitypub/README.md): run notes (the rig is in `mastodon-portable-matrix`) | `MSC-activitypub.md` | current, bridged |
| XMPP | [`networks/xmpp`](networks/xmpp/README.md): Prosody | `MSC-xmpp.md` | current; the bridge's side last run with boson |
| Pigeonhole (Katzenpost) | [`networks/pigeonhole`](networks/pigeonhole/README.md): mixnet daemon, local mixnet, bare replica | none yet | current; not bridged |
| shared folder | [`networks/folder`](networks/folder/README.md): notes only | `MSC-folder.md` | current in the SDK; **the notes here are stale** |
| email | [`networks/email`](networks/email/README.md): Stalwart | | **stale: boson only** |

- [`bridge/`](bridge/README.md): the hub. To a Matrix homeserver it is the
  homeserver of every other network's domain; to each other network it is a
  component, an account or a mailbox. It relays to-device traffic and keys
  without reading them, so it carried hadron unchanged.
- [`DESIGN.md`](DESIGN.md), [`MEMBER-KEYS.md`](MEMBER-KEYS.md),
  [`DEMO.md`](DEMO.md): **stale**, the boson-era design note, member-key
  plan and three-network demo.

## History: boson, November 2026 (stale)

Boson rooms (end-to-end encrypted Matrix rooms that no server holds, `../matrix-rust-sdk-private/docs/boson/`) carried over transports other than Matrix to-device traffic. XMPP first; atproto, ActivityPub, SMTP, MIMI and git are designed in [`DESIGN.md`](DESIGN.md) and not built.

## What exists

- `DESIGN.md`: the design note. What boson needs from a transport, MSC4430 member keys as the neutral identity, the five primitives a transport profile supplies, the XMPP profile, a verdict per other protocol.
- `networks/xmpp/`: a dev Prosody 0.12 in Docker (`./up.sh`), websocket on `ws://localhost:5280/xmpp-websocket`, host `xmpp.localhost`, users `alice`, `bob`, `carol`, `dave` with password `secret`.
- SDK: branch `matthew/portable-matrix/1-xmpp` of matrix-rust-sdk-private (worktree `../sdk-portable`), feature `experimental-xmpp`: `crates/matrix-sdk/src/photon/portable/`. DMLS only, no arbiter; identity stays mxid-shaped (`alice@host` is `@alice:host`), Olm and cross-signing unchanged, keys and KeyPackages published to PEP, to-device as XMPP messages kept by MAM. Member keys, locators and HPKE from `DESIGN.md` §3 and §6 are a later step.
- Aurora: branch `matthew/portable-matrix-1` of aurora-priv (worktree `../aurora-portable`), wasm SDK worktree `rust_modules/matrix-rust-sdk` on `matthew/portable-matrix-wasm`. Type a websocket URL as the server and a bare JID as the username to log in over XMPP.
- Tests: `crates/matrix-sdk/tests/integration/xmpp.rs` (real clients against Prosody, and one mixed room through the bridge), and `photon/xmpp.spec.ts`, `photon/mixed.spec.ts` in aurora-testing (worktree `../aurora-testing-portable`, branch `matthew/portable-matrix-1`).
- Member keys (MSC4430, cut down): `MEMBER-KEYS.md`; SDK branch `matthew/portable-matrix/2-member-keys`.
- The bridge: `bridge/README.md`, code in `bridge/` (Rust; federation server and client for `xmpp.localhost`, Prosody component for `matrix.localhost`); dev Synapse in `networks/matrix/`.

## Run

```sh
# Prosody
networks/xmpp/up.sh

# SDK integration tests against it
cd ../sdk-portable
PORTABLE_XMPP_WS=ws://localhost:5280/xmpp-websocket \
  cargo test -p matrix-sdk --features experimental-xmpp,testing,sqlite --test integration xmpp::

# Aurora (bindings built by ./build-wasm-bindings-photon.sh)
cd ../aurora-portable && yarn dev

# Mixed rooms: the boson Synapse as matrix.localhost, then the bridge
networks/matrix/up.sh                       # http://localhost:8028, registration secret "secret"
(cd bridge && cargo run)              # federation on :8448, component on prosody:5347
PORTABLE_XMPP_WS=ws://localhost:5280/xmpp-websocket PORTABLE_MATRIX_HS=http://localhost:8028 \
  cargo test -p matrix-sdk --features experimental-xmpp,testing,sqlite --test integration xmpp::
cd ../aurora-testing-portable && npx playwright test -c photon photon/mixed.spec.ts

# Browser test: two aurora clients on Prosody
cd ../aurora-testing-portable && npx playwright test -c photon photon/xmpp.spec.ts
```

## Status (2026-11-07)

Both tests pass: the Rust pair (chat, and an offline invitee catching up from MAM) and the browser pair (two aurora instances on Prosody: create, invite, join, chat both ways).

Later the same day: member keys landed (`MEMBER-KEYS.md`), and the bridge put a Synapse user and a Prosody user in one room (`bridge/README.md`), in the Rust test first.

Known limits: key claims from XMPP take fallback keys only (nothing can consume a one-time key from another's PEP node; claims through the bridge do get fresh one-time keys from Synapse); stale PEP items from old devices are never retracted, so a fresh device of a known user creates a new cross-signing identity rather than recovering one (there is no secret storage); the member key is the master key, so no per-room pseudonymity yet; the bridge trusts the X-Matrix origin without verifying the signature and relays for one homeserver.

## Boson over a shared folder

Step 4 (2026-11-07): the SDK carries boson through a plain directory (`networks/folder/README.md`), multiverse (the rust-sdk TUI) is the folder client, and `portable-bridge --folder` bridges it to Synapse. Branch `matthew/portable-matrix/3-fs` of the SDK. `networks/folder/README.md` §5 has the run steps; `photon/folder.spec.ts` in aurora-testing is the browser-plus-TUI demo.

## Email, XMPP and Matrix in one room

Step 6 (2026-11-07): the bridge became a hub (`bridge/README.md` §8): the homeserver, Prosody and Stalwart are each a side owning a domain, and the bridge relays between any two. `DEMO.md` runs bob in aurora on Synapse, alice in aurora on Prosody and carol in multiverse over IMAP, in one room, with the bridge's wire logs tailed per protocol. The Rust test `trio::` covers the same.

## Boson over email

Step 5 (2026-11-07): the SDK carries boson by SMTP and IMAP (`networks/email/README.md`), with keys handled the Autocrypt way (every mail carries its sender's directory; first contact and one-time keys are request and reply mails). Stalwart is the dev mail server (`networks/email/up.sh`), multiverse takes `--imap`, and `portable-bridge --imap` bridges it to Synapse. Branch `matthew/portable-matrix/4-email` of the SDK. `networks/email/README.md` §6 has the run steps; `photon/email.spec.ts` in aurora-testing is the browser-plus-TUI demo.
