#!/usr/bin/env bash
# Build and run a Pigeonhole replica with no mixnet in front of it: pigeonhole_rns' Rust replica,
# reached directly over a Reticulum TCP interface on 127.0.0.1:42450. Same BACAP boxes as the
# mixnet's replicas store. Log in networks/pigeonhole/reticulum/replica.log. Idempotent; the store is wiped each run.
set -euo pipefail
cd "$(dirname "$0")"
REV=8414a6ee8e3a08a227e2b9f8f840bfe064121fcd
PORT=${PORT:-42450}
if [ ! -x src/rust/target/release/replica_rns-rs ]; then
  [ -d src ] || git clone -q https://github.com/katzenpost/pigeonhole_rns src
  git -C src fetch -q origin "$REV" && git -C src checkout -q "$REV"
  (cd src/rust && cargo build --release)
fi
mkdir -p rns
cat > rns/config <<CONF
[reticulum]
  enable_transport = Yes
  share_instance = No
[interfaces]
  [[Tcp]]
    type = TCPServerInterface
    enabled = yes
    listen_ip = 127.0.0.1
    listen_port = $PORT
CONF
[ -f replica.pid ] && kill "$(cat replica.pid)" 2>/dev/null || true
rm -rf store
# --box-size 0: any size, so the SDK can also try boxes larger than the mixnet's 1549 bytes.
nohup src/rust/target/release/replica_rns-rs --config rns --box-size 0 -v replica --storage store \
  --announce-interval 3 > replica.log 2>&1 &
echo $! > replica.pid
for _ in $(seq 1 30); do
  nc -z 127.0.0.1 "$PORT" 2>/dev/null && { echo "replica up: 127.0.0.1:$PORT"; exit 0; }
  sleep 1
done
tail -20 replica.log; exit 1
