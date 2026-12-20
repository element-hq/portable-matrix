# Portable Matrix: boson rooms tunnelled over other protocols

> **Stale for hadron.** Written for boson (November 2026) and not kept up since. Hadron's model is in the SDK (`docs/hadron/DESIGN.md`, `docs/hadron/TRANSPORTS.md`); member keys as the identity (§3) were not carried into hadron.

Status: design note, 2026-11-07. Nothing built. Boson is as described in `../matrix-rust-sdk-private/docs/boson/DESIGN.md` and `MSC.md`; photon's wire (invite bundles, repair) in `../matrix-rust-sdk-private/docs/photon/MSC.md`.

## 1. The question

Boson already took the room off the server: events, state, membership and group keys live on members' devices, carried by one decentralised MLS (DMLS) group per room. What is left of the homeserver is a short list of services. If each of those can be supplied by some other protocol, a boson room can run over XMPP, email or a git forge, with the host protocol as a dumb store-and-forward pipe and nothing of Matrix's room model changing.

This is tunnelling, not integration. Over XMPP we do not use OMEMO; over MIMI we do not use the hub's MLS group as the room's group; over atproto or ActivityPub we ignore whatever end-to-end encryption they grow. The host carries opaque blobs. Where the host is itself encrypted (MIMI) the blobs are encrypted twice, which costs bytes and nothing else, and buys that the host's group, hub and membership never see a boson commit.

The short answer is yes, it makes sense, and the reason is boson's own design: because the group is fork-tolerant and the arbiter is trusted for ordering alone, the transport may be slow, lossy, multi-device- oblivious and offline for hours, and the room degrades to "resolve forks without an arbiter" rather than breaking. Vanilla MLS over the same pipes would not survive the latency. What has to be specified is exactly what the question guessed: identity, device lists, key packages, store-and-forward delivery, and the arbiter's log.

## 2. What boson needs from a transport

From DESIGN.md §2.1 and §3, the homeserver is used for:

| Need | Matrix today | Property that matters |
|---|---|---|
| Identity | mxid, `@user:server` | A name other members can authorise events against |
| Device directory | `/keys/query`: cross-signing keys, device keys | Signed by the user; fetchable by anyone who may invite or repair |
| KeyPackages | one-time keys, algorithm `…fermion.v1.key_package`, last-resort as fallback | Fetchable; ideally consumed once |
| Delivery | to-device messages, per device, stored until fetched | Store-and-forward to every device of a user; order and reliability not required |
| Pairwise channel | Olm, for Welcome, invite bundle, repair | Confidential to one device, sender-authenticated |
| Arbiter | report, ruling, latest; keys via federation key query | An always-on party that appends to a signed hash chain per room |
| Blob offload | media repo for large Welcomes | Optional |

Nothing in the list is a room. That is the whole reason this is tractable: every messaging protocol has some form of each, and the one piece that is novel (the arbiter) is a few hundred lines that can be a sidecar on any of them, or live on a different protocol from the delivery path.

## 3. Identity: member keys replace the mxid

### 3.1 MSC4430 as the base

MSC4430 (Member Keys, Hydra phase 2 alongside MSC4242, which boson already uses) makes a room member an Ed25519 key: `sender` and the member `state_key` are `@<unpadded urlsafe base64 pubkey>` with no domain, events are signed by that key under `signatures.sender`, and the member event carries *linkage* (`localpart`, `domain`) that a server co-signs and others verify or treat as unverified. The key is scoped per user per room and should not change across leave and rejoin.

It is a better fit than MSC4243 (`@account-key:domain`, one server-held key per user) for three reasons:

- **No domain in the identifier.** 4243 keeps a Matrix domain in the ID; 4430's ID is the key alone, and its auth-rule changes for a domainless sender (`m.federate` as a server ACL, restricted joins verified by a member-key signature) are already drafted. A portable room's `sender` needs exactly that.
- **Linkage lives in member content.** 4430's `{localpart, domain}` is the shape of our `locators` (§3.3): where this key says it can be reached, verified by something the host attests. Generalising it to other hosts is a list of `{scheme, id}` plus a per-scheme way of checking the link, with 4430's own "soft-fail while unverified" rule.
- **Per-room keys.** Two rooms a user shares with you cannot be linked by the key alone. Boson's DAG is encrypted, so the hosts never see `sender` anyway; what per-room keys buy here is pseudonymity between co-members, and they cost nothing once invites are solved (§3.4).

What 4430 leaves to its servers, portable rooms do on the client, which the MSC anticipates ("in the future they could be given to the client"): the key is client-held, and events are authored and signed client-side, which boson does already.

### 3.2 Keys, custody and devices

A user holds one **account seed** in secret storage (SSSS), shared by all their devices as the cross-signing keys are. The member key for a room is derived from it (HKDF over the seed and an index, §3.4), so a new device recovers every room's member key from the seed and the key does not change on rejoin, as 4430 asks, with nothing stored per room.

Devices stay as they are: the cross-signing master key and self-signing key sign device keys, and the device directory (§4) is published under the master key. The member event binds the two:

```json
{
  "type": "m.room.member",
  "state_key": "@l8Hft5qXKn1vfHrg3p4-W8gELQVo8N13JkluMfmn2sQ",
  "sender":    "@l8Hft5qXKn1vfHrg3p4-W8gELQVo8N13JkluMfmn2sQ",
  "content": {
    "membership": "join",
    "displayname": "Alice",
    "account_key": "<master key>",
    "locators": [
      {"scheme": "matrix", "id": "@alice:example.org"},
      {"scheme": "xmpp",   "id": "alice@example.org"}
    ],
    "account_signature": "<master key's signature over state_key>"
  },
  "signatures": {"sender": {"ed25519:1": "…"}}
}
```

The member key signs the event (so the claim "my account is this master key" comes from the member key) and the master key signs the member key (so the master key agrees). Both are inside the encrypted DAG; co-members learn which account a member key belongs to, hosts do not. Boson's device rule becomes: the wanted devices of member key K are the cross-signed devices in the directory of K's `account_key`, fetched at one of K's locators. The leaf credential is `{member_key, device_id, key, signatures}` and the sender-binding check (commit event sender = credential's user) is unchanged.

Event signatures are not needed for boson's security (the MLS leaf authenticates every event) but are kept as 4430 has them: they are cheap, they make events self-verifying if a portable room is ever mirrored into a server-visible one, and they keep the event format one format.

### 3.3 Locators and verified links

4430's link is `{localpart, domain}` co-signed by the domain's server key. Ours is a list of `{scheme, id}`, each verified by the host's own means, which is whatever proves that the address acknowledges the key:

| Scheme | Link is verified when |
|---|---|
| `matrix` | the member event carries the homeserver's co-signature (4430 verbatim), or `/keys/query` at that server returns the `account_key` |
| `xmpp` | the directory in the JID's PEP node (§8.1) is signed by `account_key` |
| `atproto` | the DID's repo holds the directory record signed by `account_key` |
| `activitypub` | the Actor document links a directory signed by `account_key` |
| `mailto` | WKD or an Autocrypt-style header from that address carries the directory |
| `git` | the repo at the URL holds the signed directory |

Fetch-based verification (everything but Matrix) is weaker than a co-signature only in that it is a point-in-time check; 4430 already requires periodic re-checking, and the directory's `ts` gives the re-check something to compare. A member whose links are all unverified is handled as 4430 says: its messages are soft-failed and its state events still count. In boson that follows anyway, since a member whose directory cannot be fetched has no wanted devices and gets no leaf.

The member key, not the locator, is who was invited and who holds power levels. A locator that later serves a different `account_key` is an unverified link, not a new user.

### 3.4 Invites: a pool of member keys

4430's chicken-and-egg (the inviter needs the invitee's member key for this room before the invitee knows the room exists) is solved there by a federation endpoint on which the invitee's server mints the key. No other host can mint keys for its users, and the invitee may be offline.

The client-side equivalent is a pool, like KeyPackages: the directory (§4) publishes a few unused member public keys, derived from the seed at increasing indices. An inviter takes one at random as the invite's `state_key`, and names it in the invite bundle. The invitee recognises any key within a window of indices from its seed, adopts that index for the room, and republishes the directory without it. Two inviters picking the same key for two rooms link those two rooms to each other and nothing else; the invitee keeps the key in both. Pre-emptive bans and promotions of someone not yet in the room take a pool key the same way.

### 3.5 Loss and rotation

4430 has no member-key rotation; a compromised key is dealt with by rotating the server signing key so the link goes unverified. Portable rooms have the same hole with a different patch: the `account_key`'s directory is what links a member key to devices, so a user who loses the seed publishes a new directory under the same master key without `account_signature`s for the old member keys, which makes them unverified everywhere, and re-joins each room under new keys. Losing the master key is losing the account, as today.

## 4. The device directory

One signed JSON document per account, the body of today's `/keys/query` response for one user, with the addresses it is served at:

```json
{
  "account_key": "<base64 ed25519>",
  "self_signing_key": {…, "signatures": {…}},
  "devices": {
    "DEVICEID": {
      "keys": {"ed25519:DEVICEID": "…", "curve25519:DEVICEID": "…"},
      "signatures": {"<account>": {"ed25519:<ssk>": "…"}}
    }
  },
  "member_keys": ["<unused member pubkey>", "…"],
  "locators": [...],
  "ts": 1760000000000,
  "signatures": {"<account>": {"ed25519:<account key>": "…"}}
}
```

Rules: the whole document is signed by the account key, so a host can withhold it or serve a stale one but not edit it; `ts` is monotonic and a fetcher keeps the newest it has seen; a device without a signature from the self-signing key is not wanted (boson's cross-signing rule). The `curve25519` device key doubles as the HPKE key for the pairwise channel (§6). `member_keys` is the invite pool of §3.4. The user-signing key and verification signatures are omitted: verification is a local matter and the directory is public.

Each transport profile says where the document is published and how it is fetched and change-notified. Change notification is what drives boson's reconcile; where the host has none, members poll at the transport's cadence and a stale directory costs a late reconcile, not correctness.

## 5. KeyPackages

An MLS KeyPackage is self-describing: it carries the leaf's credential, signature key and HPKE init key, and is signed by the leaf key. So the directory of KeyPackages needs no envelope, only a place to put them and a way to pick one. Boson needs two kinds: a pool of one-time packages and one last-resort package.

Most hosts have no atomic "claim": a reader cannot delete an item from a publisher's store. Where that is so, the profile degrades the pool to *pick at random, publisher replaces on use*: a device that receives a Welcome knows which package it consumed (its own stored bundle) and republishes without it. Two inviters racing on the same package both get a working Welcome; the second re-uses an init key once, the same forward-secrecy dent as the last-resort package, which boson accepts already. OMEMO has run on this convention for a decade. The pool should be small (eight or so) and rotated on a timer as well as on use.

## 6. Delivery and the pairwise channel

### 6.1 Envelopes

Everything boson sends is one of:

| Boson message | Confidentiality | Portable envelope |
|---|---|---|
| `…fermion.v1.encrypted` (events, ephemeral, commits) | MLS application message of an epoch | `{"v":0, "room": <routing tag>, "epoch": <epoch id>, "mls": <bytes>}` to every member's locator; the host delivers to all their devices |
| Welcome + commit + history | MLS Welcome (sealed to the KeyPackage) plus boson's history payload | `{"v":0, "room": …, "to": <device id>, "welcome": <bytes>, "sealed": <HPKE>}` |
| Invite bundle, repair (`sync`) | Olm today | `{"v":0, "room": …, "to": <device id>, "sealed": <HPKE>}` |

The pairwise channel is HPKE (RFC 9180, DHKEM X25519, HKDF-SHA256, ChaCha20-Poly1305) sealed to the recipient device's `curve25519` key from the directory, with the sender's device Ed25519 signature over the ciphertext and the plaintext's `sender` checked against it. That replaces Olm with something every host can carry and every language has a library for; what is lost is Olm's ratchet, which these one-shot exchanges never used. A device that is not addressed drops `to` ≠ self without trying to open it.

The `room` field is a **routing tag**, not the room id: `MLS-Exporter("portable-matrix routing", "", 16)` of the sender's current epoch, so hosts see an opaque label that changes every commit rather than a stable room identifier (DESIGN §8 item 8). A receiver that cannot map a tag tries its held epochs' tags, then parks the message as boson parks a message for an unheld epoch. The Welcome carries the tag in the clear so the joiner can start. For invite bundles and repair, which precede any epoch, the tag is a hash of the room id with a per-room salt sent in the bundle; a profile that already gives a per-conversation channel (a MUC, a thread) may leave it empty.

### 6.2 Multi-device

Matrix addresses devices; most hosts address users and let every device of the user see everything (carbons, IMAP, a repo). That is fine for boson: application messages are group-encrypted and a device that is not a leaf cannot open them, and pairwise messages name their device. What leaks is that an uncross-signed device of a member sees ciphertext and tags, which photon declined to send to `*` for. It is the cost of the host, noted per profile.

### 6.3 Timing

Boson's constants assume to-device latency: `commit_delay_ms` 10 s, partition retention one hour, skipped keys one hour. The profile sets them. A room's effective values are the maximum over the locators of its members, carried in the arbiter state event so every member uses the same: over SMTP a commit delay of minutes and retention of a day; over XMPP the defaults. The rank-times-delay election (§2.4) and the "wait one delay for a commit the arbiter named" rule (§3.2) are what make a slow pipe cost forks rather than correctness, and they only work if everyone agrees on the delay.

## 7. The arbiter

The arbiter's interface is already minimal: `report(room, base, epoch, resolves) → ruling`, `latest(room, since?) → rulings`, and in vanilla mode `append(room, base, blob) → ruling | tip` and `read(room, since) → rulings+blobs`. Rulings are signed JSON in a hash chain per room. Two things change for portability:

- **Location and key are pinned in the arbiter state event.** Today the event names a server and members fetch its keys through federation. Portable rooms name a locator and the arbiter's Ed25519 verification key: `{"arbiter": {"scheme": "xmpp", "id": "arbiter.example.org"}, "key": "<base64>", "timing": {…}}`. Fermion did this for the device arbiter and it removes the key-query dependency entirely; rotation is an admin's state event, as §3.7 already plans. The multi-arbiter electorate of §3.7 is a list of these.
- **The arbiter need not share a protocol with delivery.** A room on XMPP may have its arbiter on a git forge (§9.6), because members only ever send it names and read back signed JSON. Reports are relayed by the reporter's own server in Matrix to hide the reporter from a foreign server; over other hosts the reporter speaks to the arbiter directly, and the arbiter learns the reporter's locator. Metadata cost, same order as today's "which server reported".

In DMLS mode the arbiter stays optional in the strong sense of §3.5: a room whose host offers no sensible arbiter runs without one, resolving forks by lowest epoch id. Vanilla mode needs the log and is only offered where the host has an ordered, retained, appendable channel (MUC with MAM, a git branch, a MIMI room).

## 8. The XMPP profile

XMPP is the natural first target: it is unencrypted store-and-forward with a publish-subscribe directory per user, multi-device fan-out, and server-side archives, and every piece boson needs maps onto a deployed XEP.

### 8.1 Identity and directory

Locator: bare JID. The device directory (§4) is a PEP item (XEP-0163 personal eventing over XEP-0060 pubsub):

- node `urn:xmpp:portable-matrix:0:directory`, one item per device (item id = device id) carrying the device keys and cross-signing keys that device knows, readers merging the items as a homeserver merges uploads (device signatures additively, cross-signing keys from the newest item); payload `<directory xmlns="urn:xmpp:portable-matrix:0"><![CDATA[…json…]]></directory>` (or the JSON as a text node; PEP carries any XML);
- published with `pubsub#access_model` = `open` and `pubsub#persist_items` = true, as OMEMO 2 (XEP-0384) does for `urn:xmpp:omemo:2:devices`, so a non-contact (an inviter) can read it;
- fetched by a pubsub `items` IQ to the bare JID; change-notified to anyone advertising `urn:xmpp:portable-matrix:0:directory+notify` in their entity capabilities (XEP-0115), which is how OMEMO learns of new devices. For members who are not presence-subscribed to each other (most, in a group), the notification does not arrive and the client re-fetches on a timer and before any commit, as it asks the arbiter for `latest` today.

### 8.2 KeyPackages

Node `urn:xmpp:portable-matrix:0:keypackages`, one item per device, item id = device id, payload the device's current pool: a last-resort package and up to eight one-time packages, base64 TLS-serialised. Same access model. An inviter fetches the item, picks a one-time package at random, keeps nothing. The device republishes the item minus the used package when a Welcome consumes it, and refreshes the pool daily. This is the OMEMO 2 bundle layout (`urn:xmpp:omemo:2:bundles`, item per device) with KeyPackages in place of pre-keys, and the same race (§5).

### 8.3 Delivery

A `<message type="chat">` to each member's bare JID per envelope:

```xml
<message to="bob@example.org" type="chat" id="…">
  <pm xmlns="urn:xmpp:portable-matrix:0" room="…tag…" epoch="…">BASE64</pm>
  <store xmlns="urn:xmpp:hints"/>
  <no-copy xmlns="urn:xmpp:hints"/>  <!-- omitted: carbons wanted -->
</message>
```

- `<store/>` (XEP-0334) asks the server to archive it; message carbons (XEP-0280) deliver it to every online device. Catch-up is a MAM (XEP-0313) query from the last archive id each device processed, not XMPP's offline store: mod_offline queues per bare JID and hands the queue to whichever resource logs in first, so with two devices the second one's invites and Welcomes would be consumed by the first. MAM gives each device its own cursor, which is the per-device queue Matrix to-device provides. Stream management (XEP-0198) covers the live connection. Push (XEP-0357) works unchanged since it is a message to the bare JID.
- Pairwise envelopes (`to` a device) go the same way; the other devices drop them. A `<body>`-less message with an unknown payload is invisible to legacy clients.
- Stanza size is server-configured and often tens of KB; a Welcome with history, or an invite bundle, goes through HTTP File Upload (XEP-0363) with the URL and a content hash in the envelope, which is boson's media offload. The sealed payload is already ciphertext, so the upload service learns a size.
- A sender fans out N stanzas for N members; its server does the per-device work. A MUC (XEP-0045) as fan-out hub is an option (one stanza in, the service copies to occupants) at the cost of a server-side occupant list, which is the metadata boson got rid of; offered as an optimisation, not the default.

### 8.4 Arbiter

Two shapes:

- **DMLS mode: an external component** (XEP-0114) at `arbiter.example.org`, speaking an IQ protocol that is the REST one verbatim: `<report xmlns="urn:xmpp:portable-matrix:0:arbiter" room=… base=… epoch=…><resolves>…</resolves></report>` answered with the signed ruling JSON, and `<latest room=… since=…/>`. Any member sends the IQ directly. Its verification key is pinned in the arbiter event. This is the Synapse arbiter (`synapse-boson`) behind an XMPP front; the state it keeps is the same per-room chain.
- **Vanilla mode: a MUC with MAM as the encrypted log.** §3.8's log is "an ordered, retained list of blobs the server cannot read, served by index". A members-only MUC whose service assigns stable stanza ids (XEP-0359) and archives (XEP-0313) is that list; `read(since)` is a MAM query after an id, `append` is sending to the room. What is missing against §3.8 is the arbiter's *signature* on each ruling and the dangling-base check, so equivocation (the service showing two members two archives) is detected only when rulings cross by other means, and a stale-base commit is skipped by readers rather than refused at append. Workable for a trusted service; the component is the proper answer and can also sign MUC stanza ids after the fact.

### 8.5 Verdict

Everything needed exists as deployed XEPs; the only new things are two PEP node names, one message payload, and one IQ namespace for the component. The real costs: PEP `open` access must be allowed by the server (it is, on ejabberd and Prosody, and is what OMEMO relies on); the OTK race; stanza size pushing Welcomes through HTTP upload; and no change notification between non-contacts, so reconcile runs on a poll. The NLnet-funded "MLS for XMPP" XEP, when it lands, will be a different thing (MLS as XMPP's own encryption); this profile does not depend on it and would not use it.

## 9. Other hosts

The same five primitives, by how well the host supplies them, and what has to be added. "Pipe" throughout: the host's own encryption and membership, present or future, are not used.

### 9.1 MIMI (draft-ietf-mimi-protocol-06)

MIMI is a group messaging protocol: hub-ordered rooms, MLS groups, key material fetch, `mimi://` identifiers, mutual-TLS HTTPS between providers. Tunnelling boson through it means an **outer** MIMI room, with its own MLS group that the hub sequences and whose membership the hub enforces, carrying boson's **inner** DMLS group as application messages. Double encryption: the hub and the outer group see nothing of the inner commits, and the outer group's roster is "who may carry bytes for this room", which boson treats as the recipient set.

- Identity: `mimi://provider/u/user` and `/d/client` are locators; the account key rides in the inner member event.
- Directory and KeyPackages: MIMI's key material fetch serves *outer* KeyPackages. Inner KeyPackages and the directory are broadcast inside the outer room (a device posts its pool as an outer application message on joining the outer room, and replaces it on use), so the outer room is the directory. That works because the outer room already restricts who receives, and generalises: any host with a group primitive can use the group as the inner directory.
- Delivery: outer application messages, hub fan-out, store-and-forward per MIMI. Pairwise: HPKE as §6, carried as outer messages addressed by inner device id.
- Arbiter: the hub's sequencing of outer messages is a total order with no signature over it, so it is the MUC+MAM case of §8.4: fine for vanilla mode behind a trusted hub, with the DMLS component (or git) for a signed chain.
- Cost: two MLS groups per room, two reconciles (outer membership must be kept a superset of inner), two sets of KeyPackages, twice the ciphertext. Why do it at all: a Matrix room's state machine, power levels and history semantics, and an arbiter the hub is not, inside a MIMI deployment that offers none of them, while the hub is reduced from "reads every commit and enforces policy" to a pipe.

### 9.2 ActivityPub

- Identity: WebFinger `acct:` to an Actor; the Actor document is the natural place to link the directory (a `portableMatrix` property pointing at a JSON endpoint on the same origin, or inline). FEP-0806 (per-device `did:key`s on an actor) is the closest existing shape.
- KeyPackages: an actor-owned collection endpoint; no claim, so §5's pool. Mastodon's dormant 3.2 crypto API had device lists and a one-time-key claim, which shows the server side is small.
- Delivery: a `Create` of a `pm:Envelope` object POSTed server-to-server to each member's inbox with HTTP signatures; the inbox is the store-and-forward queue. The blocker is client-to-server: mainstream servers drop unknown object types and expose no raw inbox to clients, so this needs a server extension or a dedicated actor service per user. The Social Web Foundation's MLS-in-ActivityPub work (started December 2025) is building exactly the directory and delivery layer; boson would ride it as a pipe and never use its groups.
- Arbiter: a service Actor whose outbox is the chain; rulings are signed objects. A Group actor's ordered outbox is the vanilla log.
- Verdict: feasible, gated on server support that does not exist yet outside the SWF project. Second-best fit after XMPP once it does.

### 9.3 atproto

- Identity: a DID (did:plc, did:web) resolving to a DID document with service endpoints. The repo signing key is usually PDS-held, so it is not the account key; the account key is a client-held Ed25519 key published as a record. Strong fit otherwise: DIDs are portable identifiers already, and the DID document is the right place to declare a mailbox service (`#portable_matrix_mailbox`) and an arbiter.
- Directory and KeyPackages: records in the user's repo under lexicons (`org.matrix.portable.directory`, `org.matrix.portable.keyPackages`), public, content-addressed, replicated by relays: ideal for discovery, no claim (§5 pool), and relays may retain deleted records, which only matters for the metadata of how many devices one has.
- Delivery: atproto has no store-and-forward messaging in the repo model; Bluesky's chat is a separate service reached by proxying. So a **mailbox XRPC service** (`pm.sendEnvelope`, `pm.listEnvelopes`, named in the DID document) is new code, like a labeler is. The idiomatic alternative, envelopes as records in the sender's repo with recipients following the firehose, is a public, permanent ciphertext log with per-epoch tags: zero new services, maximal metadata. Germ Network ships MLS messaging on atproto today, with its own service, which is the precedent that the service route is how this gets done.
- Arbiter: a service with its key in its own DID document.
- Verdict: identity best-in-class, delivery needs one new service. Good second target if a mailbox service is acceptable.

### 9.4 SMTP

- Identity: an address. Directory: an `Autocrypt`-style header carrying the signed directory in every message a device sends, plus a fetch path for inviters who have never heard from the user: WKD (the OpenPGP Web Key Directory, a well-known HTTPS path keyed by the address) or DNS (RFC 7929 OPENPGPKEY-shaped record). KeyPackages: in the WKD document and attached to messages (a device that mails you hands you a fresh pool); no claim, §5 pool.
- Delivery: email is store-and-forward with multi-device for free via IMAP, size limits in megabytes so Welcomes need no offload, and latency of seconds to minutes. One message per member (not Bcc fan- out) keeps the recipient set out of headers. A MIME part `application/vnd.matrix.portable+json`; legacy clients see an attachment.
- Arbiter: a robot that answers `report` mails with signed rulings and `latest` mails with the chain; or none, resolving by §3.5. A mailing list archive is an ordered log but neither signed nor indexed in a way worth building on.
- Verdict: works *because* of DMLS. Commit delay of minutes, retention of a day, forks common and resolved late; chat latency is email latency. Vanilla mode is not offered. Useful as the lowest common denominator (a member reachable only by email in a room that is otherwise on XMPP) rather than as a primary transport.

### 9.5 git

- Identity and directory: a repo per account on any forge, with the directory and KeyPackage pool as files; the repo URL is the locator; forge accounts are not the identity, the signed document is. No claim, §5 pool. Change notification by polling (or forge webhooks).
- Delivery: poor. A sender appends envelopes to its own outbox repo and every member polls every member's outbox; or pushes to a shared room repo, which needs write access for all members and puts the recipient set in the commit log. No push notifications, polling intervals of minutes, public repos unless the forge ACLs them.
- Arbiter: **the best of any host.** A branch on a forge with fast-forward-only pushes is a hash chain with compare-and-swap append: `report` is a push of one commit naming the epoch and its base; `latest` is a fetch; the branch order is the arbiter's order; `prev` is the parent hash. The forge does not sign, but the chain is self-authenticating and a forge serving two histories for one branch is caught the moment two members compare, exactly boson's equivocation rule. Vanilla mode is §3.8 verbatim: one blob per commit on a linear branch, and git's non-fast-forward rejection is the `tip` refusal, with no retention window needed.
- Verdict: use git for the arbiter under rooms delivered elsewhere. Delivery over git is for air-gapped or asynchronous groups only.

### 9.6 Summary

| Host | Identity | Directory, KeyPackages | Delivery | Arbiter | New code needed |
|---|---|---|---|---|---|
| XMPP | JID → key doc | PEP nodes (OMEMO-shaped) | messages + carbons + MAM | component IQ; MUC+MAM for vanilla | component; client |
| MIMI | mimi:// URIs | outer MIMI room as directory | outer app messages | hub order (unsigned) or external | client, outer-room plumbing |
| ActivityPub | WebFinger → Actor | actor endpoints | S2S inbox POST | service actor | server extension (SWF work) |
| atproto | DID | repo records | mailbox XRPC service | DID-declared service | mailbox service |
| SMTP | address | Autocrypt header + WKD | email + IMAP | robot or none | client only |
| git | repo URL | files | outbox repos, polled | branch CAS, ideal | client only |

## 10. What this is, in one sentence

Boson with MSC4430 member keys as `sender`, member events carrying an account key and addresses, Olm replaced by HPKE to a published device key, and five transport primitives (directory, KeyPackages, send, pairwise, arbiter) each supplied by a profile; a room's members may sit on different hosts, the sender dispatches per recipient, and a relay between hosts (a courier) forwards sealed envelopes and learns tags and sizes.

## 11. What to spec, in order

1. **Portable identity and member event** (§3): MSC4430 member keys with client-held, seed-derived keys, `account_key` and `locators` in `m.room.member`, the invite pool, the leaf credential. This is the only change to boson's room model and should be an MSC that extends 4430 rather than a rival to it.
2. **Directory document and KeyPackage pool** (§4, §5): the signed JSON, the pool semantics without claim.
3. **Envelope and pairwise channel** (§6): the three envelope shapes, HPKE suite, routing tag, timing parameters in the arbiter event.
4. **Arbiter by locator with pinned key** (§7): the arbiter event change, and the arbiter protocol restated host-neutrally (report/latest/append/read over any request-response channel).
5. **The XMPP profile** (§8): node names, payload element, component IQs. Then atproto's mailbox lexicon, then whatever the SWF settles on for ActivityPub.

## 12. Open questions

- **Seed derivation and the invite window.** How wide the index window is, how a device that recovered the seed learns which indices are taken (scan the rooms it holds), and whether the pool should be per-locator so that a Matrix inviter and an XMPP inviter never collide.
- **Directory freshness between non-contacts.** Every host but Matrix lacks cheap change notification to strangers; boson's reconcile then runs late by one poll interval. Whether a stale directory can be exploited (a device removed from the directory but still a leaf until the poll) is bounded by the same window as a device-list lag today, and the kick is the remedy.
- **Routing tags and repair.** Pairwise repair messages predate any epoch a new device holds; the salted-hash tag is weaker than the exporter tag and reveals a stable per-room label to the host for those messages only.
- **Couriers.** A relay that forwards sealed envelopes between hosts is implied by multi-homed rooms but not designed: who runs it, how a member names it in `locators`, whether it may also be an arbiter.
- **The OTK race under adversarial hosts.** A host that keeps serving a consumed KeyPackage forces init-key reuse across Welcomes; the Welcome is still only openable by the device, so the loss is forward secrecy of that Welcome's secrets, as with the last-resort package. Worth stating as a known limit rather than solving.
