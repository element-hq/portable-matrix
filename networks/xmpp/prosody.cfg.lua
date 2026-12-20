-- Prosody for portable-matrix smoke runs: one virtual host, plaintext
-- WebSocket on 5280, PEP with open access, MAM and carbons. Dev only.
daemonize = false
admins = { }
pidfile = "/var/run/prosody/prosody.pid"
log = { { levels = { min = os.getenv("PM_LOG") or "info" }, to = "console" } }

modules_enabled = {
    "roster"; "saslauth"; "disco"; "carbons"; "pep"; "mam";
    "ping"; "time"; "version"; "register"; "http"; "websocket"; "smacks";
}

authentication = "internal_hashed"
-- Dev: plaintext c2s and PLAIN over an unencrypted websocket.
c2s_require_encryption = false
allow_unencrypted_plain_auth = true
consider_websocket_secure = true
http_ports = { 5280 }
http_interfaces = { "*", "::" }
http_cors_override = { websocket = { enabled = true } }
cross_domain_websocket = true
-- Archive every message (default is only for users who ask), keep a month.
default_archive_policy = true
archive_expires_after = "1m"
-- Apps may need to fetch many stanzas at once; we also lift bandwidth limits.
limits = { }
max_archive_query_results = 200
-- PEP: nodes are created on first publish; publish-options set access_model open.
pep_max_items = 256
-- Welcomes with history can be large.
c2s_stanza_size_limit = 16 * 1024 * 1024
websocket_frame_buffer_limit = 16 * 1024 * 1024
websocket_frame_fragment_limit = 256
-- No mod_offline: MAM is the single store-and-forward path (see DESIGN.md §8.3).

-- The bridge (portable-matrix/bridge) is the external component for every
-- foreign domain: bob@matrix.localhost is @bob:matrix.localhost,
-- carol@mail.localhost is @carol:mail.localhost.
component_ports = { 5347 }
component_interfaces = { "*", "::" }

VirtualHost "xmpp.localhost"

Component "matrix.localhost"
    component_secret = os.getenv("PM_COMPONENT_SECRET") or "secret"
Component "mail.localhost"
    component_secret = os.getenv("PM_COMPONENT_SECRET") or "secret"
Component "fs.localhost"
    component_secret = os.getenv("PM_COMPONENT_SECRET") or "secret"
Component "plc.atproto.invalid"
    component_secret = os.getenv("PM_COMPONENT_SECRET") or "secret"
Component "activitypub.invalid"
    component_secret = os.getenv("PM_COMPONENT_SECRET") or "secret"
