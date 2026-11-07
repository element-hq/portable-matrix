# portable-matrix

Boson rooms (end-to-end encrypted Matrix rooms that no server holds, `../matrix-rust-sdk-private/docs/boson/`) carried over transports other than Matrix to-device traffic. XMPP first; atproto, ActivityPub, SMTP, MIMI and git are designed in [`DESIGN.md`](DESIGN.md) and not built.

## What exists

- `DESIGN.md`: the design note. What boson needs from a transport, MSC4430 member keys as the neutral identity, the five primitives a transport profile supplies, the XMPP profile, a verdict per other protocol.
- `prosody/`: a dev Prosody 0.12 in Docker (`./up.sh`), websocket on `ws://localhost:5280/xmpp-websocket`, host `xmpp.localhost`, users `alice`, `bob`, `carol`, `dave` with password `secret`.
- SDK: branch `matthew/portable-matrix/1-xmpp` of matrix-rust-sdk-private (worktree `../sdk-portable`), feature `experimental-xmpp`: `crates/matrix-sdk/src/photon/portable/`. DMLS only, no arbiter; identity stays mxid-shaped (`alice@host` is `@alice:host`), Olm and cross-signing unchanged, keys and KeyPackages published to PEP, to-device as XMPP messages kept by MAM. Member keys, locators and HPKE from `DESIGN.md` §3 and §6 are a later step.
- Aurora: branch `matthew/portable-matrix-1` of aurora-priv (worktree `../aurora-portable`), wasm SDK worktree `rust_modules/matrix-rust-sdk` on `matthew/portable-matrix-wasm`. Type a websocket URL as the server and a bare JID as the username to log in over XMPP.
- Tests: `crates/matrix-sdk/tests/integration/xmpp.rs` (two real clients against Prosody), and `photon/xmpp.spec.ts` in aurora-testing (worktree `../aurora-testing-portable`, branch `matthew/portable-matrix-1`).

## Run

```sh
# Prosody
./prosody/up.sh

# SDK integration tests against it
cd ../sdk-portable
PORTABLE_XMPP_WS=ws://localhost:5280/xmpp-websocket \
  cargo test -p matrix-sdk --features experimental-xmpp,testing,sqlite --test integration xmpp::

# Aurora (bindings built by ./build-wasm-bindings-photon.sh)
cd ../aurora-portable && yarn dev

# Browser test: two aurora clients on Prosody
cd ../aurora-testing-portable && npx playwright test -c photon photon/xmpp.spec.ts
```
