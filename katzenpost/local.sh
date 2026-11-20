#!/usr/bin/env bash
# A local Katzenpost mixnet in docker: namenlos' shape, cut down and tuned for latency.
#   katzenpost/local.sh          # up; thin clients dial 127.0.0.1:33000 (PORTABLE_KP_DAEMON)
#   katzenpost/local.sh stop
# Drives katzenpost's own docker/Makefile at the revision up.sh pins. The first run builds the
# images and binaries (several minutes). State lives in src/docker/fastnet.
set -euo pipefail
cd "$(dirname "$0")"
KATZENPOST_REV=6f6b13d4524ec2da68ca3ba18fefe4a181af8a04
[ -d src ] || git clone -q https://github.com/katzenpost/katzenpost src
git -C src fetch -q origin "$KATZENPOST_REV" 2>/dev/null || true
git -C src checkout -q "$KATZENPOST_REV"

# The Makefile wants GNU `sed -i` and `readlink -f`; macOS has neither spelling.
shim=$PWD/src/docker/.shim
mkdir -p "$shim"
cat > "$shim/sed" <<'EOF'
#!/bin/sh
[ "$1" = -i ] && { shift; exec /usr/bin/sed -i '' "$@"; }
exec /usr/bin/sed "$@"
EOF
chmod +x "$shim/sed"
export PATH="$shim:$PATH"

# namenlos: 3 authorities' worth of mixes per layer, mu=0.001 (1s mean per hop), clients
# sending 1 packet/s, 20 minute epochs. Here: one mix per layer (the least a 3-layer route
# can use), one gateway, one service node (the courier), 3 replicas and 3 authorities (the
# least that still vote and replicate), and every rate (per ms) raised: 20ms mean per hop,
# clients sending 20 packets/s. No decoys from mixes or gateways.
make -C src/docker docker=docker net_name=fastnet base_port=31000 \
  auths=3 mixes=3 layers=3 gateways=1 serviceNodes=1 storageNodes=3 \
  mu=0.05 lP=0.02 lL=0.02 lM=0.02 lR=0.02 epoch_duration=2m \
  "${1:-start}"
