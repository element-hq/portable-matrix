#!/usr/bin/env bash
# The Matrix side of a mixed room: the boson Synapse image as matrix.localhost.
# Client API on http://localhost:8028, federation (self-signed TLS) on
# https://localhost:8449; xmpp.localhost resolves to the host, where the
# bridge serves federation on 8448 (so do fs.localhost and mail.localhost). Registration shared secret "secret".
# Idempotent; data in ./data.
set -euo pipefail
cd "$(dirname "$0")"
IMAGE="${PM_SYNAPSE_IMAGE:-boson-synapse:latest}"
NAME=portable-matrix-synapse
DATA="$PWD/data"
mkdir -p "$DATA"
if [ ! -f "$DATA/tls.crt" ]; then
  openssl req -x509 -newkey rsa:2048 -nodes -days 365 -subj "/CN=matrix.localhost" \
    -keyout "$DATA/tls.key" -out "$DATA/tls.crt" 2>/dev/null
fi
sed "s/@@MACAROON@@/$(openssl rand -hex 32)/; s/@@FORM@@/$(openssl rand -hex 32)/" homeserver.yaml.tmpl > "$DATA/homeserver.yaml"
cp log.yaml "$DATA/log.yaml"
if [ ! -f "$DATA/signing.key" ]; then
  docker run --rm -v "$DATA:/data" --entrypoint python "$IMAGE" \
    -m synapse.app.homeserver -c /data/homeserver.yaml --generate-keys >/dev/null
fi
docker rm -f $NAME >/dev/null 2>&1 || true
docker run -d --name $NAME -p 8028:8008 -p 8449:8448 \
  --add-host xmpp.localhost:host-gateway --add-host fs.localhost:host-gateway --add-host mail.localhost:host-gateway --add-host plc.atproto.invalid:host-gateway --add-host activitypub.invalid:host-gateway \
  -v "$DATA:/data" "$IMAGE" >/dev/null
for _ in $(seq 1 60); do
  curl -s -o /dev/null http://localhost:8028/_matrix/client/versions 2>/dev/null && { echo "synapse up: http://localhost:8028 (matrix.localhost)"; exit 0; }
  sleep 1
done
docker logs $NAME | tail -20; exit 1
