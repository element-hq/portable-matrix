# Boson over atproto spaces

Step 7: a user's PDS stands in for the homeserver, so any Bluesky account can
hold end-to-end encrypted rooms with no Matrix server anywhere. Spaces
(permissioned data, [proposal 0016](https://github.com/bluesky-social/proposals/tree/main/0016-permissioned-data),
public beta 2026-12-01) are access-controlled but "not end-to-end encrypted";
boson's Olm and DMLS are the encryption, and the space is a dumb pipe like
the XMPP server, the folder and the mailbox before it.

Code: SDK `crates/matrix-sdk/src/photon/portable/atproto.rs` (branch
`matthew/portable-matrix/5-atproto`), FFI `atproto_connect` /
`atproto_set_token`, and the "Encrypted" tab of `../social-app` (branch
`matthew/portable-matrix-1`).

## Mapping

`did:plc:abc` is `@abc:plc.atproto.invalid`.

| Homeserver | atproto |
|---|---|
| device keys, cross-signing keys, signatures, fallback keys | a **public** record `io.element.portable.device/<DEVICE>` in the user's ordinary repo |
| `/keys/query`, `/keys/claim` | unauthenticated `com.atproto.repo.listRecords` on the user's PDS (found through PLC) |
| `/sendToDevice` | a record `io.element.portable.letter` in the **sender's** repo of the **recipient's** inbox space `at://<recipient>/space/io.element.portable.inbox/self` |
| `/sync` | `com.atproto.space.listWriters` on our own inbox, then `listRepoOps` on each writer's PDS |
| `/sync`'s long poll | a long poll of a notify relay, which the PDS tells of each write to the inbox (see "Push") |
| global account data (secret storage) | a record `io.element.portable.accountData/<event type>` in a personal space of the user's own, `at://<user>/space/io.element.portable.account/self` |

A user's devices share one cross-signing identity, as on Matrix: the first
device makes it and puts its private keys in secret storage (encrypted under
the recovery key, in the personal space); another device takes it on with the
recovery key rather than making its own. Every device reads the one inbox
(letters name the devices they are for), and devices watch their own
account's device records, so the devices already in a room add a new one.

Every user owns one inbox space: a `com.atproto.memberspace.policy` with
`publicWrite: true` and no members, so anyone may write and only the owner
reads. That choice removes the two hard parts of spaces for messaging:

- **Discovery.** A member of someone else's space is never told it exists
  (`listSpaces` shows only spaces you own or have written to). The authority
  of a space, though, learns of every writer. So we only ever read a space we
  own.
- **Credentials.** Only the reader needs one (`getDelegationToken`, then
  `authorizeSpaceSync`, then requests signed per RFC 9421 with a P-256 key the
  credential is bound to). A sender needs nothing but `createRecord` with its
  session.

Record bodies are JSON strings in a one-field record (`{"body": "..."}`): the
atproto data model has no floats and gives `$type`/`$bytes` meaning.

## Bridging to Matrix and the rest

The bridge (`bridge/`, `BRIDGE.md`) has an atproto side: an account on a PDS
(`bridge.test` on the dev network, made on first run) with an inbox space
like any user's. Atproto users are `@<id>:plc.atproto.invalid` to the other
networks, and the bridge is that domain's homeserver towards Synapse.

| Direction | How |
|---|---|
| others to an atproto user | the bridge writes the letter into the user's inbox from **its** repo; a client takes letters with a foreign sender from its configured bridge's repo only |
| an atproto user to others | a letter in the **bridge's** inbox with a `recipient` field |
| an atproto user's keys, for others | the bridge reads the user's public device records |
| others' keys, for an atproto user | a letter `io.element.portable.keys_request` to the bridge, answered by a public record `io.element.portable.foreign/<user id less @>` in the bridge's repo (kept fresh from then on) |
| claims (Olm one-time keys, MLS key packages) | a letter `io.element.portable.claim_request` with a nonce, answered by a public record `io.element.portable.claim/<nonce>` |

Requests are letters and answers are public records because that is what a
client already knows how to write and to poll, and none of it is secret.

## Push

Spaces have no subscription for clients (the alpha's only websocket lexicons
are `sync.subscribeRepos` and `label.subscribeLabels`). What they have is a
webhook between servers: `authorizeSpaceSync` takes `notify: {endpoint,
token}`, the host confirms it (`confirmRegistration`, a challenge the endpoint
echoes) and then POSTs `notifySpaceUpdate` there on every write, until the
registration lapses with the credential (ten minutes; each authorization
renews it). A client has no URL to be notified at, so the bridge runs a relay
(`bridge/src/notify.rs`, plain HTTP on `--notify-listen`, default `:8450`;
`--notify-url` is how the PDS reaches it):

| | |
|---|---|
| `POST /subscribe?space=at://...` | `{"token"}`, minted for that space; needs `Authorization: Bearer <service auth JWT>` |
| `GET /wait?token=&since=N` | `{"seq": M}` once M > N, or after 25s with whatever it is; 404 for a token it has forgotten |
| `POST /xrpc/com.atproto.space.confirmRegistration` | from the host: echoes the challenge if the token is ours for that space |
| `POST /xrpc/com.atproto.space.notifySpaceUpdate` | from the host: adds one to the token's `seq` |

A client (`AtprotoConfig.notify`, the relay's URL) subscribes, registers the
token with its next credential, and reads its inbox each time `/wait`
answers; the 25s of silence is the fallback for a notification the host lost
(it sends them best-effort). With no relay, or when the PDS answers
`RegistrationNotConfirmed` (it cannot reach the relay), the inbox is polled
every second as before, and each new credential tries to register again. The
bridge's own inbox subscribes to the relay in process.

Subscribing is authenticated the way atproto services are: the client asks
its PDS for a service auth JWT (`com.atproto.server.getServiceAuth`, audience
`did:web:<the relay's host, %3A port>`, method
`io.element.portable.notify.subscribe`), which the account's signing key
signs. The relay checks audience, method and expiry, that the issuer is the
DID the space belongs to (so only your own spaces), and the signature against
the `#atproto` key of the issuer's DID document from PLC (secp256k1 or
P-256). Waiting needs only the token, which nobody else was given; the host's
two calls carry it too. A space keeps at most 16 live tokens.

The audience comes from `--notify-url`, so clients must know the relay by
that same host. The relay sees which inbox changed and when, and the address
that waits on it; it holds no credentials.

## What a PDS sees

Ciphertext, plus who wrote to whose inbox and when (as a homeserver sees for
to-device traffic). Device keys are public by design: "can I message this
account?" is one unauthenticated read, and they are what a verification UI
would check. `social-app/matrix-sdk/e2e.mjs` asserts the stored letters are
`m.room.encrypted` and do not contain the plaintext.

## Found along the way

- Session tokens (`createSession`) work for every space write and for
  `getDelegationToken`; app passwords are refused; OAuth is only needed for
  scoped access. social-app's existing session is enough.
- Reading another account's repo needs a space credential even on the same
  PDS, and `listRepoOps` insists the reader asks for a response MAC
  (`Accept-Signature`). We ask (any P-256 key satisfies it) and do not verify:
  Olm and the DAG's signatures authenticate letters.
- Neither the space type nor the collections need published lexicons for
  session-token callers.

## Deferred (each marked `ponytail:` in the code)

- Device records are still polled (10s), as are a bridge's answers to keys
  and claim requests (500ms, while one is awaited): they are public records,
  so Jetstream filtered on the collection would cover them. A client's long
  poll has no timeout of its own. The relay does not remember JWT ids, so one
  can be replayed for its minute; an OAuth session would need the `rpc` scope
  for the relay's audience (the app uses a password session).
- Letters are never deleted from the sender's repo.
- did:plc only. One-time keys cannot be consumed from someone else's repo, so
  claims use fallback keys (as over XMPP).
- Devices are linked by recovery key only (no verify-from-another-device
  flow), and the app keeps the key in localStorage to show it again. A device
  joins the account's rooms from then on; it gets no earlier history.
- Anyone can write to an inbox: no spam control (a `managedspace` policy
  whose app checks follows or a request list is the upgrade).
- Web only in social-app (wasm); native needs the uniffi bindings as a
  module. The store is unencrypted IndexedDB.
- The bridge is trusted as any relay here is: it cannot read or forge
  messages (Olm and MLS), but it serves the other networks' keys, so an
  atproto user verifies a bridged contact as they would anyone. A client
  names one bridge, by DID, in its config; user ids with characters a record
  key cannot hold are not escaped; bridged users get fallback-style claims
  answered one request at a time (a public record per claim, never deleted).

## Running it

```sh
# 1. the network: PDS :3000, PLC :3001, appview, on the spaces alpha packages
cd social-app && pnpm e2e:mock-server          # needs docker
curl -X POST 'localhost:1986/?users&follows&posts'   # alice/bob/carla .test, hunter2

# 2. the transport
#    (polled; pushed with PORTABLE_ATPROTO_NOTIFY=http://localhost:8450 and
#    the bridge below running)
cd sdk-portable && PORTABLE_ATPROTO_PDS=http://localhost:3000 \
  cargo test -p matrix-sdk --features experimental-xmpp,testing,sqlite --test integration atproto::

# 3. the app: bindings (after merging the SDK branch into aurora-portable's
#    wasm worktree), the core bundle, the web app
cd aurora-portable && ./build-wasm-bindings-photon.sh
cd social-app && ./matrix-sdk/build.sh
# the proxy DID is the mock appview's (dev-env/constants.ts); without it the
# app asks the PDS to proxy to the real api.bsky.app, which answers
# "identity unknown"
EXPO_PUBLIC_ENV=e2e EXPO_PUBLIC_PLC_URL=http://localhost:3001 \
  EXPO_PUBLIC_BLUESKY_PROXY_DID=did:plc:bw7ad3erl7btq6qwf66yqiov pnpm web   # :8081
PLAYWRIGHT=../aurora-testing-portable/node_modules/playwright node matrix-sdk/e2e.mjs
```

Mixed rooms with Matrix (aurora on the dev Synapse):

```sh
portable-matrix/synapse/up.sh                  # resolves plc.atproto.invalid to the host
cd portable-matrix/bridge && cargo run -- --no-xmpp --atproto-pds http://localhost:3000
# its log names the bridge's DID; give it to the clients:
#   SDK test:   PORTABLE_MATRIX_HS=http://localhost:8028 PORTABLE_ATPROTO_BRIDGE=did:plc:... (atproto::test_a_matrix_user_and_an_atproto_user_share_rooms)
#   social-app: EXPO_PUBLIC_MATRIX_BRIDGE_DID=did:plc:... pnpm web
# and for push (the relay is up whenever the atproto side is):
#   SDK tests:  PORTABLE_ATPROTO_NOTIFY=http://localhost:8450
#   social-app: EXPO_PUBLIC_MATRIX_NOTIFY_URL=http://localhost:8450
#   browsers:   cd aurora-portable && yarn dev; cd aurora-testing-portable && npx playwright test -c photon photon/atproto.spec.ts
```

### With hadron (Tachyon)

The same room with the hadron SDK in every client (2026-12-20): Bluesky's
social-app, maser and Element X iOS (Tachyon) in one room. The bridge is
unchanged; it never looked inside what it carries. All three clients must
be built for the same ciphersuite (X-Wing here).

```sh
portable-matrix/synapse/up.sh
cd social-app && pnpm e2e:mock-server && curl -X POST 'localhost:1986/?users&follows&posts'
cd portable-matrix/bridge && cargo run -- --no-xmpp --atproto-pds http://localhost:3000   # logs its DID

# SDK: ~/workspace-hadron/sdk-transport, branch matthew/transport/20-atproto-bridge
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

### With ActivityPub too

The bridge also has an ActivityPub side (`bridge/src/activitypub.rs`): an
account on a Mastodon server with the portable patch (the mastodon
checkout's `PORTABLE.md`). Alice on atproto (Bluesky's app), Bob on
ActivityPub (Mastodon's web client, on the rig's other server) and Charlie
on Matrix (maser) shared one room on 2026-12-20.

```sh
mastodon/portable/up.sh && mastodon/portable/new-account.sh a bridge    # the bridge's token
docker exec portable-matrix-synapse sh -c 'grep host-gateway /etc/hosts'  # a Synapse started before this needs activitypub.invalid added beside plc.atproto.invalid
cd portable-matrix/bridge && cargo run -- --no-xmpp --atproto-pds http://localhost:3000 \
  --ap-server http://localhost:3080 --ap-acct bridge@a.masto.localhost --ap-token <token>
# SDK test, a room made from each network: the atproto test's variables plus
PORTABLE_AP_NEW_ACCOUNT=.../mastodon/portable/new-account.sh PORTABLE_AP_BRIDGE=bridge@a.masto.localhost \
  cargo test -p matrix-sdk-portable-atproto --test atproto -- test_atproto_activitypub
# the applications: Bob waits to be invited, Alice invites him and then Charlie
(cd mastodon && node matrix-sdk/interop.mjs)       # prints Bob's handle
(cd social-app && PEERS=@bob@b.masto.localhost,@charlie:matrix.localhost node matrix-sdk/interop.mjs)
```

In aurora, invite `@<the id of did:plc:id>:plc.atproto.invalid`; in the
Encrypted tab, type a Matrix ID (`@bob:matrix.localhost`) where a handle goes.

By hand: sign in as `alice.test` and (in another browser profile) `bob.test`
with hosting provider `http://localhost:3000`, open the lock icon in the left
nav, and start a chat with the other's handle. Both must have opened the tab
once (that publishes their keys and makes their inbox).
