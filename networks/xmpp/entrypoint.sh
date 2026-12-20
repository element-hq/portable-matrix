#!/bin/sh
# Create the dev users (PM_USERS="alice:secret bob:secret") then run prosody.
set -e
for up in ${PM_USERS:-}; do
    u="${up%%:*}"; p="${up#*:}"
    prosodyctl register "$u" xmpp.localhost "$p" 2>/dev/null || true
done
exec prosody
