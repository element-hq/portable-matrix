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

- Polling (1s inbox, 10s device records). Push: `authorizeSpaceSync.notify`
  needs a server; Jetstream would cover the public device records.
- Letters are never deleted from the sender's repo.
- did:plc only. One-time keys cannot be consumed from someone else's repo, so
  claims use fallback keys (as over XMPP).
- Devices are linked by recovery key only (no verify-from-another-device
  flow), and the app keeps the key in localStorage to show it again. A device
  joins the account's rooms from then on; it gets no earlier history.
- Anyone can write to an inbox: no spam control (a `managedspace` policy
  whose app checks follows or a request list is the upgrade).
- Web only in social-app (wasm); native needs the uniffi bindings as a
  module. The store is unencrypted IndexedDB. No bridge side yet, so no mixed
  rooms with Matrix/XMPP/email users.

## Running it

```sh
# 1. the network: PDS :3000, PLC :3001, appview, on the spaces alpha packages
cd social-app && pnpm e2e:mock-server          # needs docker
curl -X POST 'localhost:1986/?users&follows&posts'   # alice/bob/carla .test, hunter2

# 2. the transport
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

By hand: sign in as `alice.test` and (in another browser profile) `bob.test`
with hosting provider `http://localhost:3000`, open the lock icon in the left
nav, and start a chat with the other's handle. Both must have opened the tab
once (that publishes their keys and makes their inbox).
