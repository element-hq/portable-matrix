# Member keys in boson: implementation plan

> **Stale for hadron.** Written for boson (November 2026) and not kept up since. Hadron does not use member keys.

Companion to DESIGN.md §3. This is the cut that gets implemented first; DESIGN.md §3 stays the destination.

## 1. The rule

A room member is a key, not an address. Inside the DAG every `sender`, member `state_key`, power-level entry and creator is a member id. Addresses (mxid, JID) appear only in member event content, as locators, and are used only at the edges: to find devices, to route to-device traffic, and to show something readable in the UI.

## 2. The id

MSC4430 writes `@<unpadded urlsafe base64 ed25519 pubkey>` with no domain. Ruma's `UserId` needs a colon, so inside the SDK the id is `@<key>:key.invalid`. The `.invalid` TLD is reserved by RFC 2606, so it can never be a server, and the MSC's domainless form is a one-line rewrite if a room is ever mirrored to a server. Uppercase is fine: ruma accepts historical localparts.

The key in v1 is the user's cross-signing master key. It is already published, signed, chosen by the existing "newest identity wins" rule, and known to anyone who can query the user's keys, so invites need no new publication and no pool. What this gives up against DESIGN.md §3.4 is per-room pseudonymity; the upgrade is a seed-derived per-room key with a published pool, and it changes no event format (`account_key` stays the master key, the member id changes).

A client with no cross-signing identity has no member key and is identified by its mxid, as today. An mxid-shaped member id's locator is itself. That keeps every existing room and test working unchanged: member keys are an extension of the current id space, not a replacement.

## 3. Member content

```json
{
  "membership": "join",
  "displayname": "Alice",
  "account_key": "<master key, base64>",
  "locators": [{"scheme": "matrix", "id": "@alice:example.org"}, {"scheme": "xmpp", "id": "alice@example.org"}]
}
```

`account_key` equals the key in the id in v1 and is kept so the format does not change when they diverge. `account_signature` and `signatures.sender` are not needed while the id is the account key and are deferred; MLS authenticates every event already (DESIGN.md §3.2).

A locator's crypto user id is the id the SDK keys device lists on: `@alice:example.org` for matrix, `@alice:example.org` for the JID `alice@example.org` (the XMPP transport's mapping, unchanged).

## 4. The four edges

Authoring: `build_event` uses `Photon::member_id()` as sender instead of `client.user_id()`. `create_room` writes our own member event with our locators.

API input: `invite(user)`, kick, ban and power-level changes take an address from the UI. For a current member the member id is looked up in room state by locator. For an invite the invitee's member id comes from their identity (`request_user_identity` → master key); the invite content carries the locator we reached them by.

Recipients and devices: `members(dag)` yields member ids; `accept_built`'s recipients, `wanted_devices`, resync peers and invite fan-out map each to its locators' crypto user ids before touching the crypto layer. The MLS leaf credential keeps binding `(user, device)` where `user` is the crypto user id, and the commit-sender check compares the committer's member id with the credential's user through the same mapping.

Presentation: `inject` rewrites member ids to their first locator's crypto user id in `sender`, member `state_key`, `m.room.power_levels.users` and `m.room.create.creator` before the events reach matrix-sdk-base. The base store and aurora keep seeing mxids; own-membership detection, member lists and timelines are untouched. The DAG stays canonical.

## 4a. What implementing it added

The DAG store rebuilds events from the event cache, which holds the aliased form. `alias_event` therefore keeps the originals of whatever it changed under `unsigned.photon_canonical`, and the store's `rebuild` restores them, so event ids still match.

A membership change written by someone else (kick, ban, unban) copies the target's `account_key` and `locators` from their current member event. Without that the leave event cannot be aliased or routed, and the kicked member's own client never sees itself leave.

A commit's MLS signer and a Welcome's signer are compared with the committer's locators, not its id. An event from a member key for a room we do not hold yet is not parked, since its binding cannot be checked without the room's state; the room request and repair bring it back.

Members are addresses everywhere outside the DAG: `members()` already returns crypto users, so recipients, wanted devices, resync peers and repair needed no change. Only authoring, the own-id checks, the signer checks and injection touched member ids.

## 5. Order of work

1. `photon::identity`: `member_id()`, `locators_of(room, member)`, `member_of(room, locator)`, `crypto_user(locator)`, member content helpers. Unit tests.
2. Authoring and create: sender and own member content. Existing tests still pass because test clients without cross-signing stay mxid-shaped.
3. Recipients, wanted devices, resync, invite fan-out through `locators_of`.
4. Inject rewrite.
5. Invite by address resolving to the invitee's member id; kick, ban, power levels.
6. Turn it on: clients with cross-signing use member ids. Run the photon, fermion and XMPP suites and the aurora specs. (Done 2026-11-07: SDK branch `matthew/portable-matrix/2-member-keys`; the fermion join test and both XMPP tests run with member keys.)
7. Aurora: nothing for the UI; the invite box already takes an address.

## 6. Then the bridge

Mixed rooms follow as a federation-to-federation bridge, not an appservice: on the Matrix side it speaks the server-server API for the XMPP domain (to-device EDUs, keys query and claim, device lists, server keys); on the XMPP side it is the component or S2S peer for the Matrix domain. With member ids in the DAG the bridge only maps locators and relays opaque to-device payloads and key material. Its design is the next document.
