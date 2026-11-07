# The bridge: Matrix federation on one side, an XMPP component on the other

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

## 3. Trust

Both directions carry real `X-Matrix` signatures. Inbound requests must name the one peer as origin and verify against a key from the peer's `/_matrix/key/v2/server` (itself checked against its own signature); the keys are fetched on the first request and refetched once when a signature fails, which covers rotation. A request that fails is answered `401 M_UNAUTHORIZED`. Nothing the bridge relays is readable to it: the payloads are Olm or MLS ciphertext, and the key material is public.

## 4. Rooms

A boson room created on the Matrix side normally names an arbiter on the creator's homeserver, which an XMPP member cannot reach. Aurora on this branch creates every room without one (`photonSetArbiterRooms(false)` at startup; the SDK default and boson's arbiter tests are untouched). Without an arbiter both sides resolve forks by the lowest epoch id (MSC §5.5).

## 5. Dev rig

`portable-matrix/prosody` gains the component listener; `portable-matrix/synapse` runs the boson Synapse image as `matrix.localhost` (client API on host port 8028, federation on 8449, sqlite, shared registration secret) with `xmpp.localhost` pointed at the host, where the bridge runs with `cargo run`. The browser spec `photon/mixed.spec.ts` logs alice in over XMPP and bob on Synapse and has them chat.

## 6. Status

2026-11-07: the Rust test `test_a_matrix_user_and_an_xmpp_user_share_a_room_over_the_bridge` passes against the dev rig: bob on Synapse invites alice on Prosody, alice joins from the Welcome, both read each other. The bridge is `cargo run` in `bridge/`.

2026-11-07, later: inbound signature verification is in; a forged signature gets 401 and the suite still passes. Device-list EDUs were investigated and dropped as a no-op (§2).

## 7. Not in v1

Inbound signature verification; device-list update EDUs; retransmission of failed transactions (Synapse retries its side; the bridge logs and drops on the XMPP → Matrix path); any room traffic other than boson's.
