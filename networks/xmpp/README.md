# XMPP (Prosody)

> **Current for hadron.** The wire format is specified in the SDK's
> `docs/transports/MSC-xmpp.md` (crate `matrix-sdk-portable-xmpp`), which is
> the source of truth. The boson version is described in `README.md` and
> `DESIGN.md` on the branch `boson`.

`./up.sh` runs a dev Prosody 0.12 in docker: websocket on
`ws://localhost:5280/xmpp-websocket`, host `xmpp.localhost`, users `alice`,
`bob`, `carol`, `dave` with password `secret`, and a component port (5347)
for the bridge.

```sh
./up.sh
# SDK: two users chat; a second device takes up its rooms (accounts are made
# with prosodyctl in the container)
PORTABLE_XMPP_WS=ws://localhost:5280/xmpp-websocket cargo test -p matrix-sdk-portable-xmpp

# with Matrix: the bridge is Prosody's component for every other domain
../matrix/up.sh
(cd ../../bridge && cargo run)
PORTABLE_XMPP_WS=ws://localhost:5280/xmpp-websocket PORTABLE_MATRIX_HS=http://localhost:8028 \
  cargo test -p matrix-sdk-portable-xmpp --test xmpp test_a_matrix
```

Prosody must name a component for each domain the bridge speaks for
(`prosody.cfg.lua`), or the bridge's login for that domain is refused.
