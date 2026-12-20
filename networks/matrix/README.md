# Matrix (Synapse)

> **Current for hadron.** The homeserver every bridged test and demo uses.

`./up.sh` runs a dev Synapse in docker as `matrix.localhost`: client API on
`http://localhost:8028`, federation on 8449, registration secret `secret`.
Its container resolves the bridge's domains (`xmpp.localhost`,
`plc.atproto.invalid`, `activitypub.invalid`, ...) to the host, where the
bridge (`../../bridge`) answers as their homeserver on 8448.
