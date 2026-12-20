# XMPP (Prosody)

> **Current for hadron.** The wire format is specified in the SDK's
> `docs/transports/MSC-xmpp.md` (crate `matrix-sdk-portable-xmpp`), which is
> the source of truth. The boson version is described in `../../README.md`
> (history) and `../../DESIGN.md`. The bridge's XMPP side was last run with
> boson.

`./up.sh` runs a dev Prosody 0.12 in docker: websocket on
`ws://localhost:5280/xmpp-websocket`, host `xmpp.localhost`, users `alice`,
`bob`, `carol`, `dave` with password `secret`, and a component port (5347)
for the bridge.
