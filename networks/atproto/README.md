# atproto spaces

> **Current for hadron.** The wire format is specified in the SDK's
> `docs/transports/MSC-atproto.md` (crate `matrix-sdk-portable-atproto`),
> which is the source of truth. This file is how to run it. There is no rig
> here: the network is the mock PDS, PLC and appview of Bluesky's social-app
> (`pnpm e2e:mock-server`), and the client is its "Encrypted" tab
> (`element-hq/social-app-portable-matrix`, branch
> `matthew/portable-hadron-1`).

## Running it with hadron (Tachyon)

The same room with the hadron SDK in every client (2026-12-20): Bluesky's
social-app, maser and Element X iOS (Tachyon) in one room. The bridge is
unchanged; it never looked inside what it carries. All three clients must
be built for the same ciphersuite (X-Wing here).

```sh
portable-matrix/networks/matrix/up.sh
cd social-app && pnpm e2e:mock-server && curl -X POST 'localhost:1986/?users&follows&posts'
cd portable-matrix/bridge && cargo run -- --no-xmpp --atproto-pds http://localhost:3000   # logs its DID

# SDK: ~/workspace-hadron/sdk-transport, branch matthew/transport/23-activitypub-draft (or any from 20-atproto-bridge on)
PORTABLE_ATPROTO_PDS=http://localhost:3000 PORTABLE_ATPROTO_NOTIFY=http://localhost:8450 \
  PORTABLE_MATRIX_HS=http://localhost:8028 PORTABLE_ATPROTO_BRIDGE=did:plc:... \
  cargo test -p matrix-sdk-portable-atproto --test atproto -- test_an_atproto_user_and_two

# social-app (branch matthew/portable-hadron-1): bindings from aurora-tachyon, whose
# rust_modules/matrix-rust-sdk is the SDK branch plus the browser build shim
# (matthew/transport/20-atproto-bridge-wasm)
cd aurora-tachyon && ./build-wasm-bindings-photon.sh
cd social-app && ./matrix-sdk/build.sh
EXPO_PUBLIC_ENV=e2e EXPO_PUBLIC_PLC_URL=http://localhost:3001 \
  EXPO_PUBLIC_BLUESKY_PROXY_DID=did:plc:bw7ad3erl7btq6qwf66yqiov \
  EXPO_PUBLIC_MATRIX_BRIDGE_DID=did:plc:... EXPO_PUBLIC_MATRIX_NOTIFY_URL=http://localhost:8450 pnpm web
# a new account starts a chat with the first Matrix id and adds the rest as each speaks
PEERS=@maser:matrix.localhost,@exi:matrix.localhost HEADED=1 KEEP=1 \
  PLAYWRIGHT=../aurora-testing-portable/node_modules/playwright node matrix-sdk/interop.mjs
```

The Matrix clients sign in to the dev Synapse (`http://localhost:8028`): maser
built with its `pq` feature, Tachyon in a simulator with the rig's flows
(`~/workspace-hadron/tachyon-rig`). Leave a moment between someone joining
and the next invite (hadron's KNOWN_ISSUES §3: an invite racing a join).

## Boson

The boson version of these notes (what was learnt about spaces, the notify
relay's endpoints, the aurora run commands) is `ATPROTO.md` on the branch
`boson`. Where it and the MSC differ, the MSC is right.
