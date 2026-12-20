# The bridge: Matrix federation on one side, an XMPP component (or a folder, or a mailbox) on the other

> **The text below is stale** (it describes boson, November 2026), but every side has been run with hadron clients (2026-12-20): each of XMPP, a folder, email, atproto and ActivityPub shares rooms with a Matrix user in the SDK's tests (`networks/*/README.md` has the commands). The bridge relays hadron as it did boson, never looking inside; what changed is key claims (a KeyPackage of the user's one leaf, from whichever device has one) and that transactions to the homeserver go one at a time. The atproto and ActivityPub sides' protocols are in the SDK's `docs/transports/MSC-atproto.md` §10 and `MSC-activitypub.md` §8.

Mixed rooms: `@bob:matrix.localhost` on a homeserver and `alice@xmpp.localhost` on Prosody in one boson room. With member keys in the DAG the room itself needs nothing from the bridge; what crosses it is to-device traffic and key material, both opaque. The bridge is a domain-specific server-to-server relay, not an appservice and not a general XMPP bridge.

## 1. Shape

One Rust binary, `portable-bridge`, in `portable-matrix/bridge`.

Towards Matrix it is the homeserver for `xmpp.localhost`: it serves the server-server API a homeserver needs for to-device and keys, signs its requests with an ed25519 server key, and publishes that key at `/_matrix/key/v2/server`. Synapse discovers it by name (docker `--add-host xmpp.localhost`, port 8448, self-signed TLS, `federation_verify_certificates: false`). Request signing, the key response and verification use ruma's `signatures` (neutrino-event could not be a path dependency: it pins a sha2 release candidate that xmpp-parsers cannot share).

Towards XMPP it is Prosody's external component (XEP-0114, `tokio-xmpp` with the `component` feature) for the domain `matrix.localhost`. Every Matrix user is a JID under it: `@bob:matrix.localhost` is `bob@matrix.localhost`, which is exactly the SDK's existing JID mapping, so neither transport changes.

## 2. What it relays

| XMPP side (Prosody → component) | Matrix side (bridge → Synapse) |
|---|---|
| `<message to="bob@matrix.localhost"><pm type=… device=…>json</pm>` from `alice@xmpp.localhost` | `PUT /_matrix/federation/v1/send/{txn}` with an `m.direct_to_device` EDU, sender `@alice:xmpp.localhost`, messages `{@bob: {device: content}}` |
| `<iq type="get" to="bob@matrix.localhost"><pubsub><items node=…directory/></pubsub></iq>` | `POST /user/keys/query {device_keys: {@bob: []}}`, answered as one directory item (`ts` now, every device's keys, the cross-signing keys) |
| `<iq type="get" to="bob@matrix.localhost"><pubsub><items node=…keys><item id="DEVICE"/></pubsub></iq>` | `POST /user/keys/claim` for that device; the claimed key is returned as the item's `fallback_keys` entry, so an unmodified client takes it; every fetch claims afresh |

| Matrix side (Synapse → bridge) | XMPP side (component → Prosody) |
|---|---|
| `m.direct_to_device` EDU in `/send` for `@alice:xmpp.localhost` | `<message from="bob@matrix.localhost" to="alice@xmpp.localhost" type="chat"><pm type=… device=…>json</pm><store/></message>`, archived by MAM for offline devices |
| `POST /user/keys/query {device_keys: {@alice: [...]}}` | fetch every item of alice's directory node, merge as the SDK does (newest `ts` wins for cross-signing keys), answer `device_keys`, `master_keys`, `self_signing_keys` |
| `POST /user/keys/claim` | fetch the device's keys item, answer its fallback key (or a one-time key: nothing can consume it, as in the SDK) |
| `GET /user/devices/{userId}` | the same directory read, as a device list with `stream_id` = the newest `ts` |

Synapse shares no server-side room with an XMPP user, so it does not cache their device list and proxies every keys query to the bridge. `m.device_list_update` EDUs are dead across this bridge, both ways: Synapse drops inbound ones for users it shares no room with (`incoming_device_list_update`, "but don't share a room"), only sends outbound ones to hosts in the user's rooms, and only puts users into sync's `device_lists.changed` by room membership. Boson rooms are never server-side rooms, so none of that fires. Device changes reach both sides through photon's own device-hash check on every message, which triggers a fresh keys query that Synapse proxies live.

### 2a. One exchange, end to end

Bob (`@bob:matrix.localhost`, a Matrix client on Synapse) sends alice (`alice@xmpp.localhost`, an XMPP client on Prosody) an encrypted to-device message, and alice answers. Matrix on the left, XMPP on the right, the bridge in the middle. Every hop is a dumb pipe: only the two clients can read the payloads.

```mermaid
sequenceDiagram
    participant B as bob's client
    participant S as Synapse<br/>matrix.localhost
    participant G as bridge<br/>(xmpp.localhost to Synapse,<br/>matrix.localhost to Prosody)
    participant P as Prosody<br/>xmpp.localhost
    participant A as alice's client

    Note over B,A: Matrix to XMPP: bob needs alice's keys, then sends
    B->>S: POST /keys/query {@alice:xmpp.localhost}
    S->>G: POST /_matrix/federation/v1/user/keys/query (X-Matrix signed)
    G->>G: verify signature against Synapse's published key (cached)
    G->>P: iq get, to alice@xmpp.localhost, pubsub items node ...:directory
    P-->>G: one item per device {ts, device_keys, master_key, self_signing_key}
    G-->>S: merged device_keys, master_keys, self_signing_keys
    S-->>B: keys
    B->>S: POST /keys/claim {@alice: {DEVICE: signed_curve25519}}
    S->>G: POST .../user/keys/claim (X-Matrix signed)
    G->>P: iq get, pubsub items node ...:keys, item id DEVICE
    P-->>G: {one_time_keys, fallback_keys}
    G-->>S: the fallback key for the algorithm
    S-->>B: claimed key
    B->>S: PUT /sendToDevice/{type}/{txn} {@alice: {DEVICE: olm/mls ciphertext}}
    S->>G: PUT /_matrix/federation/v1/send/{txn}, EDU m.direct_to_device
    G->>G: verify signature
    G->>P: message type=chat from bob@matrix.localhost to alice@xmpp.localhost<br/><pm type=... device=DEVICE>json</pm><store/>
    P->>P: MAM archives it (alice may be offline)
    P->>A: message (now, or from MAM on alice's next login)

    Note over B,A: XMPP to Matrix: alice needs bob's keys, then answers
    A->>P: iq get, to bob@matrix.localhost, pubsub items node ...:directory
    P->>G: routed to the matrix.localhost component
    G->>S: POST /_matrix/federation/v1/user/keys/query {@bob: []} (X-Matrix signed)
    S-->>G: device_keys, master_keys, self_signing_keys
    G-->>P: iq result, one item id="server"
    P-->>A: directory item
    A->>P: iq get, pubsub items node ...:keys, item id DEVICE
    P->>G: routed to the component
    G->>S: POST .../user/keys/claim {@bob: {DEVICE: signed_curve25519}}
    S-->>G: one claimed one-time key
    G-->>P: iq result, the key as the item's fallback_keys entry
    P-->>A: keys item
    A->>P: message type=chat to bob@matrix.localhost<br/><pm type=... device=DEVICE>ciphertext</pm>
    P->>G: routed to the component
    G->>S: PUT /_matrix/federation/v1/send/{txn}, EDU m.direct_to_device<br/>sender @alice:xmpp.localhost (X-Matrix signed by the bridge)
    S->>S: queued for bob's device
    S-->>B: /sync to_device
```

Alice's first fetch of bob's directory and keys is live against Synapse each time (nothing is cached on the bridge); bob's fetches of alice's are proxied by Synapse every time because it shares no room with her (§2). Both clients re-check the other's device hash on every message, so a device change on either side causes exactly this key exchange again.

## 3. Trust

Both directions carry real `X-Matrix` signatures. Inbound requests must name the one peer as origin and verify against a key from the peer's `/_matrix/key/v2/server` (itself checked against its own signature); the keys are fetched on the first request and refetched once when a signature fails, which covers rotation. A request that fails is answered `401 M_UNAUTHORIZED`. Nothing the bridge relays is readable to it: the payloads are Olm or MLS ciphertext, and the key material is public.

## 4. Rooms

A boson room created on the Matrix side normally names an arbiter on the creator's homeserver, which an XMPP member cannot reach. Aurora on this branch creates every room without one (`photonSetArbiterRooms(false)` at startup; the SDK default and boson's arbiter tests are untouched). Without an arbiter both sides resolve forks by the lowest epoch id (MSC §5.5).

## 5. Dev rig

`portable-matrix/networks/xmpp` gains the component listener; `portable-matrix/networks/matrix` runs the boson Synapse image as `matrix.localhost` (client API on host port 8028, federation on 8449, sqlite, shared registration secret) with `xmpp.localhost` pointed at the host, where the bridge runs with `cargo run`. The browser spec `photon/mixed.spec.ts` logs alice in over XMPP and bob on Synapse and has them chat.

## 6. Status

2026-11-07: the Rust test `test_a_matrix_user_and_an_xmpp_user_share_a_room_over_the_bridge` passes against the dev rig: bob on Synapse invites alice on Prosody, alice joins from the Welcome, both read each other. The bridge is `cargo run` in `bridge/`.

2026-11-07, later: inbound signature verification is in; a forged signature gets 401 and the suite still passes. Device-list EDUs were investigated and dropped as a no-op (§2).

## 8. The hub (2026-11-07)

The bridge is now a hub: every side owns a domain, and traffic for `@x:domain` goes to the side that owns `domain`, whichever side it came from. The homeserver is a side like the others (`Side::Matrix`), so `@alice:xmpp.localhost`, `@bob:matrix.localhost` and `@carol:mail.localhost` can share one room, with the bridge relaying every pair. What changed per side:

- Matrix: the bridge is the homeserver for every non-Matrix domain at once, on the one :8448. One key pair is published under whichever name Synapse asks for (the `Host` header of `/_matrix/key/v2/server`), and requests to Synapse go out signed as the sender's domain, which Synapse requires of a to-device EDU's origin.
- XMPP: one external component per foreign domain (`matrix.localhost`, `mail.localhost`, `fs.localhost` in `prosody.cfg.lua`), so Prosody routes `carol@mail.localhost` to the bridge; a stanza goes out through the component its `from` belongs to.
- Email: the `bridge` mailbox is the catch-all for every foreign domain, and a mail from the bridge carries the directory of its sender's real side (a PEP read for an XMPP sender, a keys query for a Matrix one).
- Folder: the bridge materialises the users of every other domain.
- Atproto (2026-11-18, `networks/atproto/README.md`): the bridge is an account on a PDS; it writes other domains' letters into atproto users' inbox spaces, reads its own inbox for theirs, and publishes other domains' users as records of its repo. `--atproto-pds URL` adds the side (domain `plc.atproto.invalid`); only the Matrix pairing is tested (a Prosody component for the domain is configured; the mail catch-all is not).

Flags: `--xmpp-domain` (on unless `--no-xmpp`), `--folder DIR` and `--imap HOST:PORT` add sides; `PM_SERVER_NAME` is gone. `--tap DIR` (default `traffic/`) writes one wire log per protocol (`matrix.log`, `xmpp.log`, `email.log`: the federation JSON, the stanza XML, the mails with their bodies decoded) for `tail -f` during a demo. The Rust test `trio::test_matrix_xmpp_and_email_users_share_one_room` runs all three.

## 7. Not in v1

Inbound signature verification; device-list update EDUs; retransmission of failed transactions (Synapse retries its side; the bridge logs and drops on the XMPP → Matrix path); any room traffic other than boson's.
