# Demo: one boson room over Matrix, XMPP and email

> **Stale for hadron.** Written for boson (November 2026) and not kept up since. The three-network demo of boson; the hadron equivalents are in `networks/atproto/README.md` and `networks/activitypub/README.md`.

Bob in aurora on Synapse, alice in aurora on Prosody, carol in multiverse reading a mailbox; the bridge hub relays between every pair. Three wire logs show what crosses each protocol.

## 1. Bring it up

```sh
cd portable-matrix
networks/xmpp/up.sh                                   # xmpp.localhost; components for the other domains
networks/matrix/up.sh                                   # matrix.localhost on http://localhost:8028
networks/email/up.sh                                  # mail.localhost; the bridge's catch-all mailbox
(cd bridge && cargo run -- --imap 127.0.0.1:1143) # XMPP on by default; wire logs in bridge/traffic/
(cd ../aurora-portable && yarn dev)               # http://localhost:5173
(cd ../sdk-portable && cargo build -p multiverse)
```

Synapse needs bob: `docker exec portable-matrix-synapse register_new_matrix_user -c /data/homeserver.yaml -u bob -p secret --no-admin http://localhost:8008` (registration shared secret `secret`; the dev rig already has him).

## 2. Three clients

- **Matrix, aurora:** http://localhost:5173, server `http://localhost:8028`, `bob` / `secret`.
- **XMPP, aurora:** a second browser profile (or a private window) on http://localhost:5173, server `ws://localhost:5280/xmpp-websocket`, username `alice@xmpp.localhost`, password `secret`.
- **Email, multiverse:**

  ```sh
  ../sdk-portable/target/debug/multiverse --imap 127.0.0.1:1143 \
      --user @carol:mail.localhost mail.localhost /tmp/carol-mail
  ```

Bob creates a room and invites `@alice:xmpp.localhost` and `@carol:mail.localhost`. Alice accepts in aurora; carol presses Enter on the invite in multiverse. Everyone can then talk to everyone: alice's message to carol is a stanza into the bridge and a mail out of it, with no homeserver in the path.

## 3. The traffic

The bridge writes one wire log per protocol into `bridge/traffic/` (`--tap DIR`, `PM_TAP`), coloured, headed by time, direction and endpoint:

```sh
tail -f bridge/traffic/matrix.log   # federation requests Synapse makes and receives, JSON bodies
tail -f bridge/traffic/xmpp.log     # stanzas in and out of the components, XML
tail -f bridge/traffic/email.log    # mails fetched over IMAP and sent over SMTP, bodies decoded
```

One pane each for a recording, or `tail -f bridge/traffic/*.log` for all three interleaved. Bodies are cut at 3000 bytes (a Welcome is far longer). What to point at:

- A keys query from Synapse for carol becomes a `keys-request` mail and a `keys` reply (matrix.log, then email.log).
- Alice's PEP read of `carol@mail.localhost` is an `<iq>` to the `mail.localhost` component (xmpp.log) answered from the directory carol's mails carried.
- Every message is an `m.room.encrypted`-style to-device: one federation EDU in, one stanza and one mail out.

Clear the logs between takes: `rm bridge/traffic/*.log` (the bridge recreates them).

## 4. Proof

```sh
cd ../sdk-portable
PORTABLE_MATRIX_HS=http://localhost:8028 PORTABLE_XMPP_WS=ws://localhost:5280/xmpp-websocket PORTABLE_IMAP=127.0.0.1:1143 \
  cargo test -p matrix-sdk --features experimental-xmpp,testing,sqlite --test integration trio::
```

Bob invites alice and carol, both join, each of the three sends a line and all three read all three. Eight seconds.
