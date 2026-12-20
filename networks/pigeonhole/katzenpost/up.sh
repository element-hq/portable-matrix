#!/usr/bin/env bash
# Build and run kpclientd, the Katzenpost client daemon, against the public namenlos mixnet.
# Thin clients dial the socket networks/pigeonhole/katzenpost/kp.sock (a path: macOS has no abstract sockets, and a
# socket path must stay under 104 bytes). Log in networks/pigeonhole/katzenpost/kpclientd.log. Idempotent.
set -euo pipefail
cd "$(dirname "$0")"
# The revisions katzenqt pins for namenlos.
KATZENPOST_REV=6f6b13d4524ec2da68ca3ba18fefe4a181af8a04
KATZENQT_REV=bf321db0d9039ddf096ed212e37cf22b1a97eb76
if [ ! -x kpclientd ]; then
  [ -d src ] || git clone -q https://github.com/katzenpost/katzenpost src
  git -C src fetch -q origin "$KATZENPOST_REV" && git -C src checkout -q "$KATZENPOST_REV"
  (cd src/cmd/kpclientd && go build -o ../../../kpclientd .)   # about 3 minutes
fi
[ -f client.toml ] || curl -fsSL "https://raw.githubusercontent.com/katzenpost/katzenqt/$KATZENQT_REV/src/katzenqt/data/client.toml" \
  | sed "s|\"@katzenpost\"|\"$PWD/kp.sock\"|" > client.toml
[ -f kpclientd.pid ] && kill "$(cat kpclientd.pid)" 2>/dev/null || true
rm -f kp.sock
nohup ./kpclientd -c client.toml > kpclientd.log 2>&1 &
echo $! > kpclientd.pid
for _ in $(seq 1 30); do
  [ -S kp.sock ] && { echo "kpclientd up: $PWD/kp.sock"; exit 0; }
  sleep 1
done
tail -20 kpclientd.log; exit 1
