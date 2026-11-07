#!/usr/bin/env bash
# Build and run the dev Prosody: ws://localhost:5280/xmpp-websocket, host xmpp.localhost.
# Users alice, bob, carol, dave (password "secret"); component matrix.localhost on 5347 (secret "secret"). Idempotent.
set -euo pipefail
cd "$(dirname "$0")"
docker build -q -t portable-matrix-prosody . >/dev/null
docker rm -f portable-matrix-prosody >/dev/null 2>&1 || true
docker run -d --name portable-matrix-prosody -p 5222:5222 -p 5280:5280 -p 5347:5347 \
  -e PM_LOG="${PM_LOG:-info}" -e PM_USERS="${PM_USERS:-alice:secret bob:secret carol:secret dave:secret}" \
  portable-matrix-prosody >/dev/null
for _ in $(seq 1 30); do
  curl -s -o /dev/null http://localhost:5280/xmpp-websocket 2>/dev/null && { echo "prosody up: ws://localhost:5280/xmpp-websocket"; exit 0; }
  sleep 1
done
docker logs portable-matrix-prosody | tail -20; exit 1
