# Email (SMTP and IMAP)

> **Current for hadron.** The wire format is specified in the SDK's
> `docs/transports/MSC-email.md` (crate `matrix-sdk-portable-email`, branch
> `matthew/transport/24-email`), which is the source of truth. The boson
> version is `EMAIL.md` on the branch `boson`.

A mailbox stands in for the homeserver, on an unmodified mail server. Keys
go the Autocrypt way (every mail carries its sender's directory; a first
contact and every key claim are a request mail and its reply), and what a
user mails their own address is their account data and device list, so
several devices can share the mailbox.

## The rig

`./up.sh` runs Stalwart v0.13 in docker as both MTA and IMAP server, clear
text and PLAIN-authenticated (never expose it): SMTP submission on
`localhost:1587`, IMAP on `localhost:1143`, the admin API on
`http://localhost:18080` (admin/secret). It hosts `mail.localhost` (alice,
bob, carol, dave, password `secret`) and, for the bridge, the domains
`matrix.localhost`, `xmpp.localhost` and `fs.localhost`, whose catch-all
is the `bridge` mailbox. The script turns off Stalwart's default rate
limits (25 mails an hour from a domain to an address), which a chat
exceeds at once. Data in `./data`.

## Running it

```sh
./up.sh
# SDK: two users chat; a second device takes up its rooms (each test makes
# mailboxes of its own through the admin API)
PORTABLE_IMAP=127.0.0.1:1143 cargo test -p matrix-sdk-portable-email -- --test-threads=1

# with Matrix: the bridge reads the mailbox that catches matrix.localhost
../matrix/up.sh
(cd ../../bridge && cargo run -- --no-xmpp --imap 127.0.0.1:1143)
PORTABLE_IMAP=127.0.0.1:1143 PORTABLE_MATRIX_HS=http://localhost:8028 \
  cargo test -p matrix-sdk-portable-email --test email test_a_matrix
```

Measured on 2026-12-20: the two-user and second-device tests take 47 s
together, the bridged one (a room made from each side) 13 s.

No client has the transport wired in yet (boson's multiverse had `--imap`),
and nothing speaks TLS.
