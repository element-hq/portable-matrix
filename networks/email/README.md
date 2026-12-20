# Boson over email

> **Stale for hadron.** Written for boson (November 2026) and not kept up since. There is no hadron transport for email: the SDK code is on the boson branch `matthew/portable-matrix/4-email` only, and the bridge's mail side has not been run against hadron clients.

SMTP out, IMAP in, a mailbox standing in for the homeserver. Store and forward with a forty year head start, and the transport that Delta Chat already proved a messenger can live on.

## 1. Keys, the Autocrypt way

Email has no key server, and Autocrypt's answer is to not need one: every mail carries its sender's public key in a header, and a reader remembers the keys of everyone who has ever written. Delta Chat lives on exactly that. The same shape carries boson:

- Every boson mail carries its sender's device directory item (device keys and cross-signing keys, the same item the XMPP transport publishes to PEP and the folder transport writes to `directory.json`) in its body. A reader keeps, per sender and sending device, the last item it saw and merges them for `/keys/query`. A change in what a mail carries is a device-list change.
- Autocrypt can wait for the first mail before encrypting; boson cannot, because an invite is encrypted to a user who has never written. So a first contact is a `keys-request` mail, answered by a `keys` mail, which, like every mail, carries the directory. Delta Chat's "securejoin" handshakes are mails like this.
- Autocrypt has long-term keys and no one-time keys. Boson's Olm needs a key claimed per session, so `/keys/claim` is a `claim-request` mail naming the device and algorithm, answered by a `claim` mail with one of the device's one-time keys, which the device then forgets. Keys claimed by mail are therefore genuinely one-time, which the XMPP transport (where nothing can consume someone else's PEP item) cannot manage; the fallback key answers when the one-time keys have run out.

The cost of request and reply is that the peer must be online to be invited: a `keys-request` to a closed laptop times out (`WAIT`, 15s), the crypto stack treats the query as failed, and the inviter retries later. The same is true of the bridge: Synapse's keys query to the bridge waits for the email user's reply.

## 2. Mail

`@alice:mail.localhost` is `alice@mail.localhost`. A boson mail has the subject `boson` and a JSON body, the `Envelope` in `photon/portable/email.rs`:

```
{ "type": "to-device" | "keys-request" | "keys" | "claim-request" | "claim",
  "device": "<sending device>",
  "directory": { <the sender's directory item> },
  "request": "<id>",   on a request; the answer echoes it as "reply"
  "letter": { "sender", "type", "device": "A,B" or "*", "content" },   on a to-device
  "claim": { "device", "algorithm" }  or  { "id", "key" } }
```

| Homeserver endpoint | Mail |
|---|---|
| `/keys/upload`, `/keys/signatures/upload`, cross-signing keys | our directory item rides on every mail; one-time and fallback keys stay with us (`<session>/email/email.json`) until claimed |
| `/keys/query` | what the user's mails told us; a `keys-request` when we have nothing |
| `/keys/claim` | a `claim-request`, answered with one one-time key or the fallback key |
| `/sendToDevice` | a `to-device` mail per distinct content |
| `/sync` | the unread mail of our inbox in UID order, marked seen once processed; device-list changes from directories that differ from what we knew |

Marking mail seen is the cursor, so a restart picks up where it left off, and a mailbox is one device's: two devices reading one inbox would race for its mail (Delta Chat's multi-device is one key copied between devices for the same reason). Nothing is deleted; the mailbox is the archive, as MAM is for XMPP and the inbox folder is for the folder transport.

## 3. Blocking

The reader keeps one IMAP session open and polls it every second (`POLL`): NOOP, because Stalwart moves a session's view of the mailbox on NOOP and not on its own, then `UID SEARCH UNSEEN`, then a fetch and a `\Seen` flag per message. IMAP IDLE would make that a push; a second of latency did not warrant it.

## 4. The mail server

Stalwart (`networks/email/up.sh`, the v0.13 image, which has the REST admin API and a `config.toml`) is both MTA and IMAP server: it hosts `mail.localhost` (alice, bob, carol, dave, password `secret`; alice is also the domain's catch-all, so a fresh `@alice-<anything>:mail.localhost` lands in her mailbox) and `matrix.localhost`, whose catch-all is the `bridge` account. Every delivery is local, so no relaying and no DNS. Clear-text submission on `localhost:1587` and IMAP on `localhost:1143`, both PLAIN-authenticated (`config.toml` allows it, and lets the bridge send as any address; never expose this server); the admin API is `http://localhost:18080` (admin/secret).

## 5. The bridge

`portable-bridge --imap 127.0.0.1:1143` (`PM_IMAP`) logs in as `bridge`, the catch-all for the other domains, so it reads every `bob@matrix.localhost` and sends as them (`bridge/README.md` has the Matrix side). It keeps, in memory, the directories email users' mails carried; Synapse's `/user/keys/query` for an unknown email user becomes a `keys-request` from `bridge@matrix.localhost`, and `/user/keys/claim` a `claim-request`, each waiting up to ten seconds for the reply. A `to-device` mail for `bob@` becomes an `m.direct_to_device` EDU with a fresh message id (Synapse takes a repeated id for a replay), and Synapse's EDUs for `@alice:mail.localhost` become mails from `bob@matrix.localhost`, carrying bob's directory as read from Synapse at most every fifteen seconds. Device-list EDUs are as dead here as for XMPP (`bridge/README.md` §2).

## 6. Running it

```
portable-matrix/networks/matrix/up.sh                       # matrix.localhost, resolves mail.localhost to the host
portable-matrix/networks/email/up.sh                      # mail.localhost and matrix.localhost mailboxes
cd portable-matrix/bridge && PM_IMAP=127.0.0.1:1143 cargo run    # plus XMPP by default; --no-xmpp without Prosody
cd sdk-portable && cargo build -p multiverse
sdk-portable/target/debug/multiverse --imap 127.0.0.1:1143 --user @alice:mail.localhost mail.localhost /tmp/alice
```

`--smtp` (default `127.0.0.1:1587`), `--mail-login` (default: the user's localpart) and `--mail-password` (default `secret`) fill in the rest. One bridge serves every side at once (`bridge/README.md` §8). Aurora (`npm run dev` in `aurora-portable`) logs bob in on http://localhost:8028; he invites `@alice:mail.localhost`, alice presses Enter on the invite.

Tests:

- `PORTABLE_IMAP=127.0.0.1:1143 cargo test -p matrix-sdk --features experimental-xmpp,testing,sqlite --test integration -- email::` runs two clients through Stalwart and, with `PORTABLE_MATRIX_HS=http://localhost:8028` and the bridge in email mode, a Synapse user and an email user through the bridge.
- `npx playwright test -c photon photon/email.spec.ts` in `aurora-testing-portable`: bob in aurora, alice in multiverse over IMAP, chatting both ways.

## 7. Status

2026-11-07: all of the above passes (the two-client test in 8s, the bridge test in 6s, the browser test in 11s). Found on the way: `async-imap`'s `Client::new` leaves the server greeting unread, so the first command hangs unless it is read first; Stalwart only refreshes a session's mailbox view on NOOP; and lettre adds no `Message-ID` on this build, so the bridge mints its own EDU ids. Not done: IMAP IDLE; TLS (the dev server is clear text); more than one device per mailbox; anything for a peer that is offline when invited.
