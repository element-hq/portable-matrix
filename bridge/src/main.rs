//! portable-bridge: a hub for boson's to-device traffic and key material.
//! Each side owns a domain: the homeserver (Matrix federation, served and
//! called), an XMPP server (one external component per foreign domain), a
//! mail server (a catch-all mailbox for the foreign domains) and a shared
//! folder. Traffic for `@x:domain` goes to the side that owns `domain`, so
//! `@alice:xmpp.localhost`, `@bob:matrix.localhost` and
//! `@carol:mail.localhost` share a room. See `portable-matrix/BRIDGE.md`.

mod activitypub;
mod atproto;
mod email;
mod folder;
mod keys;
mod matrix;
mod notify;
mod tap;
mod xmpp;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use clap::Parser;
use ruma::{OwnedServerName, signatures::{Ed25519KeyPair, PublicKeyMap}};
use serde_json::{Map, Value};
use tracing::info;

#[derive(Parser, Debug)]
#[command(about = "Boson to-device traffic and keys, relayed between a homeserver, an XMPP server, a mail server and a folder")]
struct Args {
    /// The homeserver's name.
    #[arg(long, env = "PM_PEER_NAME", default_value = "matrix.localhost")]
    peer_name: String,
    /// Where the homeserver's federation API is reached (its certificate is not checked).
    #[arg(long, env = "PM_PEER_URL", default_value = "https://127.0.0.1:8449")]
    peer_url: String,
    /// Federation listener (self-signed TLS), serving every non-Matrix domain.
    #[arg(long, env = "PM_LISTEN", default_value = "0.0.0.0:8448")]
    listen: SocketAddr,
    /// The XMPP server's domain; omit with `--no-xmpp` to run without one.
    #[arg(long, env = "PM_XMPP_DOMAIN", default_value = "xmpp.localhost")]
    xmpp_domain: String,
    #[arg(long, env = "PM_NO_XMPP")]
    no_xmpp: bool,
    /// Prosody's component port.
    #[arg(long, env = "PM_XMPP_ADDR", default_value = "127.0.0.1:5347")]
    xmpp_addr: String,
    #[arg(long, env = "PM_COMPONENT_SECRET", default_value = "secret")]
    component_secret: String,
    /// Bridge a shared folder (FS.md) too.
    #[arg(long, env = "PM_FOLDER")]
    folder: Option<PathBuf>,
    #[arg(long, env = "PM_FOLDER_DOMAIN", default_value = "fs.localhost")]
    folder_domain: String,
    /// Bridge a mail server (EMAIL.md) too: the IMAP server, `host:port`,
    /// whose `--mail-login` mailbox is the catch-all for the other domains.
    #[arg(long, env = "PM_IMAP")]
    imap: Option<String>,
    #[arg(long, env = "PM_MAIL_DOMAIN", default_value = "mail.localhost")]
    mail_domain: String,
    #[arg(long, env = "PM_SMTP", default_value = "127.0.0.1:1587")]
    smtp: String,
    #[arg(long, env = "PM_MAIL_LOGIN", default_value = "bridge")]
    mail_login: String,
    #[arg(long, env = "PM_MAIL_PASSWORD", default_value = "secret")]
    mail_password: String,
    /// Bridge atproto (ATPROTO.md) too: the PDS the bridge has an account on.
    #[arg(long, env = "PM_ATPROTO_PDS")]
    atproto_pds: Option<String>,
    #[arg(long, env = "PM_ATPROTO_PLC", default_value = "http://localhost:3001")]
    atproto_plc: String,
    /// The bridge's account, created on first use.
    #[arg(long, env = "PM_ATPROTO_HANDLE", default_value = "bridge.test")]
    atproto_handle: String,
    #[arg(long, env = "PM_ATPROTO_PASSWORD", default_value = "hunter2")]
    atproto_password: String,
    #[arg(long, env = "PM_ATPROTO_DOMAIN", default_value = "plc.atproto.invalid")]
    atproto_domain: String,
    /// The notify relay (plain HTTP): where the PDS pushes space updates and
    /// atproto clients long-poll for them. Runs with the atproto side.
    #[arg(long, env = "PM_NOTIFY_LISTEN", default_value = "0.0.0.0:8450")]
    notify_listen: SocketAddr,
    /// The relay as the PDS and the clients reach it; a client's proof of
    /// who it is must be addressed to `did:web` of this host.
    #[arg(long, env = "PM_NOTIFY_URL", default_value = "http://localhost:8450")]
    notify_url: String,
    /// Bridge ActivityPub too: the Mastodon server (with the portable
    /// patch) the bridge has an account on, as that server's API is reached.
    #[arg(long, env = "PM_AP_SERVER")]
    ap_server: Option<String>,
    /// The bridge's handle there, `bridge@example.social`.
    #[arg(long, env = "PM_AP_ACCT", default_value = "")]
    ap_acct: String,
    /// An OAuth token of that account (`read write`).
    #[arg(long, env = "PM_AP_TOKEN", default_value = "")]
    ap_token: String,
    #[arg(long, env = "PM_AP_DOMAIN", default_value = "activitypub.invalid")]
    ap_domain: String,
    /// Holds the signing key across runs (the homeserver caches it).
    #[arg(long, env = "PM_DATA", default_value = "data")]
    data: PathBuf,
    /// Where the wire logs go (`matrix.log`, `xmpp.log`, `email.log`), for tailing.
    #[arg(long, env = "PM_TAP", default_value = "traffic")]
    tap: PathBuf,
}

/// Everything the sides share.
pub struct Bridge {
    pub peer_name: OwnedServerName,
    pub peer_url: String,
    pub key: Ed25519KeyPair,
    pub http: reqwest::Client,
    /// The sides, each with the domain it owns; the homeserver is one of them.
    pub sides: Vec<(String, Side)>,
    /// The peer's verify keys, fetched on the first request and on a failed one.
    pub peer_keys: tokio::sync::Mutex<PublicKeyMap>,
}

pub enum Side {
    Matrix,
    Xmpp(xmpp::Xmpp),
    Folder(folder::Folder),
    Email(email::Email),
    Atproto(atproto::Atproto),
    Activitypub(activitypub::Activitypub),
}

/// `example.org` of `@alice:example.org`.
pub fn domain_of(user: &str) -> &str {
    user.split_once(':').map(|(_, d)| d).unwrap_or_default()
}

impl Bridge {
    /// The domains the bridge speaks for towards the homeserver.
    pub fn our_domains(&self) -> impl Iterator<Item = &str> {
        self.sides.iter().filter(|(_, s)| !matches!(s, Side::Matrix)).map(|(d, _)| d.as_str())
    }

    /// The domains foreign to `side`'s own.
    pub fn domains_except<'a>(&'a self, own: &'a str) -> impl Iterator<Item = &'a str> {
        self.sides.iter().map(|(d, _)| d.as_str()).filter(move |d| *d != own)
    }

    pub fn xmpp(&self) -> &xmpp::Xmpp {
        self.sides
            .iter()
            .find_map(|(_, s)| if let Side::Xmpp(x) = s { Some(x) } else { None })
            .expect("xmpp task without an xmpp side")
    }

    fn side(&self, user: &str) -> Result<&Side, Error> {
        let domain = domain_of(user);
        self.sides
            .iter()
            .find(|(d, _)| d == domain)
            .map(|(_, s)| s)
            .ok_or_else(|| Error::Other(format!("no side for {user}")))
    }

    /// A user's directory, from whichever side owns them.
    pub async fn directory(&self, user: &str) -> Result<keys::Directory, Error> {
        match self.side(user)? {
            Side::Matrix => self.directory_of(user).await,
            Side::Xmpp(x) => x.directory(self, user).await,
            Side::Folder(f) => Ok(f.directory(user)),
            Side::Email(e) => e.directory(self, user).await,
            Side::Atproto(a) => a.directory(user).await,
            Side::Activitypub(a) => a.directory(user).await,
        }
    }

    /// One key of `algorithm` for a user's device, as `/keys/claim` answers.
    pub async fn claim(
        &self,
        user: &str,
        device: &str,
        algorithm: &str,
    ) -> Result<Option<(String, Value)>, Error> {
        match self.side(user)? {
            Side::Matrix => self.claim_of(user, device, algorithm).await,
            Side::Xmpp(x) => Ok(x
                .key_pool(self, user, device)
                .await?
                .claim(algorithm)
                .map(|(id, key)| (id.clone(), key.clone()))),
            Side::Folder(f) => Ok(f.claim(user, device, algorithm)),
            Side::Email(e) => e.claim(self, user, device, algorithm).await,
            Side::Atproto(a) => a.claim(user, device, algorithm).await,
            Side::Activitypub(a) => a.claim(user, device, algorithm).await,
        }
    }

    /// Hand each recipient's messages to the side that owns them.
    pub async fn deliver(&self, sender: &str, ev_type: &str, message_id: &str, messages: &Map<String, Value>) {
        for (domain, side) in &self.sides {
            let mine: Map<String, Value> = messages
                .iter()
                .filter(|(user, _)| domain_of(user) == domain)
                .map(|(u, v)| (u.clone(), v.clone()))
                .collect();
            if mine.is_empty() {
                continue;
            }
            match side {
                Side::Matrix => {
                    if let Err(e) = self.send_to_device(sender, ev_type, message_id, Value::Object(mine)).await {
                        tracing::warn!(%sender, error = %e, "to-device not relayed to the homeserver");
                    }
                }
                Side::Xmpp(x) => x.deliver(sender, ev_type, message_id, &mine),
                Side::Folder(f) => f.deliver(sender, ev_type, &mine),
                Side::Email(e) => e.deliver(self, sender, ev_type, &mine).await,
                Side::Atproto(a) => a.deliver(sender, ev_type, &mine).await,
                Side::Activitypub(a) => a.deliver(sender, ev_type, &mine).await,
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Http(#[from] reqwest::Error),
    #[error("{0}")]
    Json(#[from] serde_json::Error),
    #[error("xmpp: {0}")]
    Xmpp(String),
    #[error("homeserver answered {status}: {body}")]
    Peer { status: u16, body: String },
    #[error("{0}")]
    Other(String),
}

fn signing_key(path: &std::path::Path) -> Ed25519KeyPair {
    let der = match std::fs::read(path) {
        Ok(der) => der,
        Err(_) => {
            let der = Ed25519KeyPair::generate();
            std::fs::create_dir_all(path.parent().unwrap_or(std::path::Path::new("."))).ok();
            std::fs::write(path, &*der).expect("write signing key");
            der.to_vec()
        }
    };
    Ed25519KeyPair::from_der(&der, "1".to_owned()).expect("stored signing key parses")
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "portable_bridge=debug,info".into()),
        )
        .init();
    let args = Args::parse();
    rustls::crypto::ring::default_provider().install_default().ok();
    tap::init(&args.tap);

    let mut sides = vec![(args.peer_name.clone(), Side::Matrix)];
    let mut components = Vec::new();
    if !args.no_xmpp {
        // One component per foreign domain: Prosody routes
        // `carol@mail.localhost` to the `mail.localhost` component.
        let mut foreign = vec![args.peer_name.clone()];
        foreign.extend(args.folder.is_some().then(|| args.folder_domain.clone()));
        foreign.extend(args.imap.is_some().then(|| args.mail_domain.clone()));
        foreign.extend(args.atproto_pds.is_some().then(|| args.atproto_domain.clone()));
        foreign.extend(args.ap_server.is_some().then(|| args.ap_domain.clone()));
        let (xmpp, rxs) = xmpp::Xmpp::new(&foreign);
        components = rxs;
        sides.push((args.xmpp_domain.clone(), Side::Xmpp(xmpp)));
    }
    if let Some(root) = &args.folder {
        sides.push((args.folder_domain.clone(), Side::Folder(folder::Folder::new(root.clone(), &args.data))));
    }
    if let Some(imap) = &args.imap {
        let email = email::Email::new(imap.clone(), &args.smtp, args.mail_login.clone(), args.mail_password.clone());
        sides.push((args.mail_domain.clone(), Side::Email(email)));
    }
    if let Some(pds) = &args.atproto_pds {
        let side = atproto::Atproto::new(
            pds,
            &args.atproto_plc,
            args.atproto_handle.clone(),
            args.atproto_password.clone(),
            args.atproto_domain.clone(),
            &args.data,
            args.notify_url.trim_end_matches('/').to_owned(),
        );
        sides.push((args.atproto_domain.clone(), Side::Atproto(side)));
    }
    if let Some(server) = &args.ap_server {
        let side =
            activitypub::Activitypub::new(server, args.ap_acct.clone(), args.ap_token.clone(), args.ap_domain.clone(), &args.data);
        sides.push((args.ap_domain.clone(), Side::Activitypub(side)));
    }
    let bridge = Arc::new(Bridge {
        peer_name: args.peer_name.parse().expect("peer name"),
        peer_url: args.peer_url.trim_end_matches('/').to_owned(),
        key: signing_key(&args.data.join("signing.der")),
        http: reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .expect("http client"),
        sides,
        peer_keys: Default::default(),
    });
    let domains: Vec<&str> = bridge.sides.iter().map(|(d, _)| d.as_str()).collect();
    info!(peer = %bridge.peer_name, sides = ?domains, "portable-bridge");

    for (domain, side) in &bridge.sides {
        match side {
            Side::Matrix => {}
            Side::Folder(_) => {
                tokio::spawn(folder::run(bridge.clone(), domain.clone()));
            }
            Side::Email(_) => {
                tokio::spawn(email::run(bridge.clone(), domain.clone()));
            }
            Side::Atproto(_) => {
                let relay = Arc::new(notify::Relay::new(&args.notify_url, &args.atproto_plc));
                tokio::spawn(notify::serve(relay.clone(), args.notify_listen));
                tokio::spawn(atproto::run(bridge.clone(), domain.clone(), relay));
            }
            Side::Activitypub(_) => {
                tokio::spawn(activitypub::run(bridge.clone(), domain.clone()));
            }
            Side::Xmpp(_) => {
                for (foreign, rx) in std::mem::take(&mut components) {
                    tokio::spawn(xmpp::run(
                        bridge.clone(),
                        rx,
                        args.xmpp_addr.clone(),
                        domain.clone(),
                        foreign,
                        args.component_secret.clone(),
                    ));
                }
            }
        }
    }
    matrix::serve(bridge, args.listen).await;
}
