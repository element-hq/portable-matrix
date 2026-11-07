# portable-matrix

Boson rooms (end-to-end encrypted Matrix rooms that no server holds, `../matrix-rust-sdk-private/docs/boson/`) carried over transports other than Matrix to-device traffic: XMPP first, then atproto, ActivityPub, SMTP, MIMI and git.

Nothing is built yet. [`DESIGN.md`](DESIGN.md) is the design note: what boson actually needs from a transport, the key-based identity that replaces mxids, the five primitives a transport profile has to supply, the XMPP profile in detail, and a verdict per other protocol.
