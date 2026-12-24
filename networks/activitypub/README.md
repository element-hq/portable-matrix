# ActivityPub (Mastodon)

> **Current for hadron.** The wire format is specified in the SDK's
> `docs/transports/MSC-activitypub.md` (crate
> `matrix-sdk-portable-activitypub`), which is the source of truth. There is
> no rig here: it is two federating Mastodon servers with the portable patch,
> in [mastodon-portable-matrix](https://github.com/element-hq/mastodon-portable-matrix) (branch
> `matthew/portable-hadron-1`, `PORTABLE.md` and `portable/up.sh` there),
> whose web client has the "Encrypted" column. There never was a boson
> version.

## A room across atproto, ActivityPub and Matrix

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

