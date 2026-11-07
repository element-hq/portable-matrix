# Prosody 0.12 from Debian bookworm (the prosody/prosody image on Docker Hub is 0.11 and amd64-only).
FROM debian:bookworm-slim
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends prosody lua-sec ca-certificates >/dev/null && rm -rf /var/lib/apt/lists/*
COPY prosody.cfg.lua /etc/prosody/prosody.cfg.lua
COPY entrypoint.sh /entrypoint.sh
RUN chmod +x /entrypoint.sh && mkdir -p /var/lib/prosody /var/run/prosody && chown -R prosody:prosody /var/lib/prosody /var/run/prosody /etc/prosody
EXPOSE 5222 5280 5347
USER prosody
ENTRYPOINT ["/entrypoint.sh"]
