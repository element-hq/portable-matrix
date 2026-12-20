#!/usr/bin/env bash
# The mail network (README.md): Stalwart as both MTA and IMAP
# server, hosting mail.localhost (the mail users) and the foreign domains
# matrix.localhost, xmpp.localhost and fs.localhost (catch-all into the
# `bridge` mailbox). Clear-text ports:
# SMTP submission 1587, IMAP 1143, admin http://localhost:18080 (admin/secret).
# Accounts alice/bob/carol/dave:secret on mail.localhost (alice is also the
# domain's catch-all, so @alice-<anything>:mail.localhost lands with her).
# Idempotent; data in ./data.
set -euo pipefail
cd "$(dirname "$0")"
NAME=portable-matrix-stalwart
mkdir -p data/etc
cp config.toml data/etc/config.toml
docker rm -f $NAME >/dev/null 2>&1 || true
docker run -d --name $NAME -p 1025:25 -p 1587:587 -p 1143:143 -p 18080:8080 \
  -v "$PWD/data:/opt/stalwart" stalwartlabs/stalwart:v0.13 >/dev/null
for _ in $(seq 1 30); do
  curl -s -o /dev/null -u admin:secret http://localhost:18080/api/principal 2>/dev/null && break
  sleep 1
done
# Stalwart's default limits (25 mails an hour from one domain to one address,
# 5 a second from one IP) are far below what a chat sends.
curl -s -u admin:secret -X POST http://localhost:18080/api/settings -H 'content-type: application/json' \
  -d '[{"type":"insert","prefix":"queue.limiter.inbound","values":[["sender.enable","false"],["ip.enable","false"]],"assert_empty":false}]' >/dev/null
curl -s -u admin:secret http://localhost:18080/api/reload >/dev/null
api() { curl -s -u admin:secret -X POST http://localhost:18080/api/principal -H 'content-type: application/json' -d "$1" >/dev/null; }
api '{"type":"domain","name":"mail.localhost"}'
for d in matrix.localhost xmpp.localhost fs.localhost; do api "{\"type\":\"domain\",\"name\":\"$d\"}"; done
api '{"type":"individual","name":"alice","secrets":["secret"],"emails":["alice@mail.localhost","@mail.localhost"],"roles":["user"]}'
for u in bob carol dave; do
  api "{\"type\":\"individual\",\"name\":\"$u\",\"secrets\":[\"secret\"],\"emails\":[\"$u@mail.localhost\"],\"roles\":[\"user\"]}"
done
api '{"type":"individual","name":"bridge","secrets":["secret"],"emails":["bridge@matrix.localhost","@matrix.localhost","@xmpp.localhost","@fs.localhost"],"roles":["user"]}'
echo "stalwart up: smtp localhost:1587, imap localhost:1143, admin http://localhost:18080"
