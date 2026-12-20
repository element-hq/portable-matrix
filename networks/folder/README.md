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

With Matrix, through the bridge's folder side (it keeps each Matrix
device's folder stocked with KeyPackages and forwards what is left in a
Matrix user's inbox):

```sh
../matrix/up.sh
(cd ../../bridge && cargo run -- --no-xmpp --folder /tmp/shared)
PORTABLE_FOLDER=/tmp/shared PORTABLE_MATRIX_HS=http://localhost:8028 \
  cargo test -p matrix-sdk-portable-fs --test folder test_a_matrix
```

The SDK's FFI has `photon_connect_folder`.
