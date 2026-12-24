# portable-matrix

Rooms held by their members' devices (hadron, and boson before it: see
`docs/hadron/` and `docs/boson/` of the SDK,
[matrix-rust-sdk-tachyon](https://github.com/element-hq/matrix-rust-sdk-tachyon)), carried over
networks other than Matrix. This repository holds the **bridge** between
those networks and the **rigs** (dev servers) for them. The transports
themselves are crates of the SDK, and each one's wire format is a proto-MSC
in the SDK's `docs/transports/`: those are the source of truth, and the
documents here are run notes and history.

| Network | Here | Specified in (SDK) | Hadron |
|---|---|---|---|
| Matrix | [`networks/matrix`](networks/matrix/README.md): Synapse | | current |
| atproto spaces | [`networks/atproto`](networks/atproto/README.md): run notes (the rig is the mock network of [social-app-portable-matrix](https://github.com/element-hq/social-app-portable-matrix), our fork of Bluesky's social-app) | `MSC-atproto.md` | current, bridged |
| ActivityPub | [`networks/activitypub`](networks/activitypub/README.md): run notes (the rig is in [mastodon-portable-matrix](https://github.com/element-hq/mastodon-portable-matrix)) | `MSC-activitypub.md` | current, bridged |
| XMPP | [`networks/xmpp`](networks/xmpp/README.md): Prosody | `MSC-xmpp.md` | current, bridged |
| Katzenpost (Pigeonhole) | [`networks/pigeonhole`](networks/pigeonhole/README.md): a client daemon for the public mixnet, a local mixnet, and what was measured on them | `MSC-pigeonhole.md` | current: both photon-style rooms (no MLS) and hadron rooms; never bridged |
| shared folder | [`networks/folder`](networks/folder/README.md): notes (no rig: any directory) | `MSC-folder.md` | current, bridged |
| email | [`networks/email`](networks/email/README.md): Stalwart | `MSC-email.md` | current, bridged |
| iroh (a direct route) | no rig | `MSC-iroh.md` | current |

- [`bridge/`](bridge/README.md): the hub. To a Matrix homeserver it is the
  homeserver of every other network's domain; to each other network it is a
  component, an account or a mailbox. It relays to-device traffic and keys
  without reading them, so it carried hadron unchanged.

## Boson

Everything written for boson (November 2026) and not carried into hadron is
on the branch `boson`, in the layout the repository had then: the design
note (`DESIGN.md`), member keys (`MEMBER-KEYS.md`), the boson email
transport (`EMAIL.md`), the three-network demo
(`DEMO.md`), and the boson notes for the folder (`FS.md`), atproto
(`ATPROTO.md`) and Pigeonhole (`PIGEONHOLE.md`, with the bare replica rig
`reticulum/`) transports.

## Licence

[AGPL-3.0-only](LICENSE).
