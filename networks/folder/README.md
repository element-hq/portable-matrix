# A shared folder

> **Current for hadron.** The wire format is specified in the SDK's
> `docs/transports/MSC-folder.md` (crate `matrix-sdk-portable-fs`), which
> is the source of truth. The boson version is `FS.md` on the branch
> `boson`.

A directory that every participant can read and write (one disk, a network
share, a synced folder) stands in for the homeserver. There is no rig: any
directory will do.

```sh
cargo test -p matrix-sdk-portable-fs      # two users chat; a second device takes up its rooms
```

The SDK's FFI has `photon_connect_folder`. The bridge has a folder side
(`--folder <dir>`, `../../bridge/src/folder.rs`), last run with boson and
not yet tried with hadron clients.
