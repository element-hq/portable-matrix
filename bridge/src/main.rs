//! portable-bridge: Matrix federation on one side, an XMPP component on the
//! other, relaying boson's to-device traffic and key material between
//! `@alice:xmpp.localhost` on Prosody and `@bob:matrix.localhost` on a
//! homeserver. See `portable-matrix/BRIDGE.md`.

mod email;
mod folder;
mod keys;
mod matrix;
mod xmpp;

use std::{net::SocketAddr, path::PathBuf, sync::Arc};

use clap::Parser;
use ruma::{OwnedServerName, signatures::{Ed25519KeyPair, PublicKeyMap}};
use tracing::info;

#[derive(Parser, Debug)]
#[command(about = "Boson to-device traffic and keys, relayed between a homeserver and an XMPP server")]
struct Args {
    /// The Matrix name of the XMPP domain: the server this bridge is.
    #[arg(long, env = "PM_SERVER_NAME", default_value = "xmpp.localhost")]
    server_name: String,
    /// The homeserver's name; also the XMPP component's domain.
    #[arg(long, env = "PM_PEER_NAME", default_value = "matrix.localhost")]
    peer_name: String,
    /// Where the homeserver's federation API is reached (its certificate is not checked).
    #[arg(long, env = "PM_PEER_URL", default_value = "https://127.0.0.1:8449")]
    peer_url: String,
    /// Federation listener (self-signed TLS).
    #[arg(long, env = "PM_LISTEN", default_value = "0.0.0.0:8448")]
    listen: SocketAddr,
    /// Prosody's component port.
    #[arg(long, env = "PM_XMPP_ADDR", default_value = "127.0.0.1:5347")]
    xmpp_addr: String,
    /// Bridge to a shared folder (FS.md) instead of an XMPP server.
    #[arg(long, env = "PM_FOLDER")]
    folder: Option<PathBuf>,
    /// Bridge to a mail server (EMAIL.md) instead: the IMAP server,
    /// `host:port`, whose `--mail-login` mailbox is the catch-all for the
    /// homeserver's domain.
    #[arg(long, env = "PM_IMAP")]
    imap: Option<String>,
    #[arg(long, env = "PM_SMTP", default_value = "127.0.0.1:1587")]
    smtp: String,
    #[arg(long, env = "PM_MAIL_LOGIN", default_value = "bridge")]
    mail_login: String,
    #[arg(long, env = "PM_MAIL_PASSWORD", default_value = "secret")]
    mail_password: String,
    #[arg(long, env = "PM_COMPONENT_SECRET", default_value = "secret")]
    component_secret: String,
    /// Holds the signing key across runs (the homeserver caches it).
    #[arg(long, env = "PM_DATA", default_value = "data")]
    data: PathBuf,
}

/// Everything both sides share.
pub struct Bridge {
    pub server_name: OwnedServerName,
    pub peer_name: OwnedServerName,
    pub peer_url: String,
    pub key: Ed25519KeyPair,
    pub http: reqwest::Client,
    pub side: Side,
    /// The peer's verify keys, fetched on the first request and on a failed one.
    pub peer_keys: tokio::sync::Mutex<PublicKeyMap>,
}

/// The other side: what the homeserver's users are bridged to.
pub enum Side {
    Xmpp(xmpp::Outbound),
    Folder(folder::Folder),
    Email(email::Email),
}

impl Bridge {
    /// The XMPP side (only called from the XMPP component's own tasks).
    pub fn xmpp(&self) -> &xmpp::Outbound {
        match &self.side {
            Side::Xmpp(x) => x,
            Side::Folder(_) | Side::Email(_) => unreachable!("xmpp task without an xmpp side"),
        }
    }
}

impl Side {
    pub async fn directory(&self, bridge: &Bridge, user: &str) -> Result<keys::Directory, Error> {
        match self {
            Side::Xmpp(x) => x.directory(bridge, user).await,
            Side::Folder(f) => Ok(f.directory(user)),
            Side::Email(e) => e.directory(bridge, user).await,
        }
    }

    /// One key of `algorithm` for a user's device, as `/keys/claim` answers.
    pub async fn claim(
        &self,
        bridge: &Bridge,
        user: &str,
        device: &str,
        algorithm: &str,
    ) -> Result<Option<(String, serde_json::Value)>, Error> {
        match self {
            Side::Xmpp(x) => Ok(x
                .key_pool(bridge, user, device)
                .await?
                .claim(algorithm)
                .map(|(id, key)| (id.clone(), key.clone()))),
            Side::Folder(f) => Ok(f.claim(user, device, algorithm)),
            Side::Email(e) => e.claim(bridge, user, device, algorithm).await,
        }
    }

    pub async fn deliver(
        &self,
        bridge: &Bridge,
        sender: &str,
        ev_type: &str,
        message_id: &str,
        messages: &serde_json::Map<String, serde_json::Value>,
    ) {
        match self {
            Side::Xmpp(x) => x.deliver(bridge, sender, ev_type, message_id, messages).await,
            Side::Folder(f) => f.deliver(bridge, sender, ev_type, messages),
            Side::Email(e) => e.deliver(bridge, sender, ev_type, messages).await,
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

    let (outbound, rx) = xmpp::Outbound::new();
    let side = match (&args.folder, &args.imap) {
        (Some(root), _) => Side::Folder(folder::Folder::new(root.clone(), &args.data)),
        (None, Some(imap)) => Side::Email(email::Email::new(
            imap.clone(),
            &args.smtp,
            args.mail_login.clone(),
            args.mail_password.clone(),
        )),
        (None, None) => Side::Xmpp(outbound),
    };
    let bridge = Arc::new(Bridge {
        server_name: args.server_name.parse().expect("server name"),
        peer_name: args.peer_name.parse().expect("peer name"),
        peer_url: args.peer_url.trim_end_matches('/').to_owned(),
        key: signing_key(&args.data.join("signing.der")),
        http: reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .expect("http client"),
        side,
        peer_keys: Default::default(),
    });
    info!(server = %bridge.server_name, peer = %bridge.peer_name, "portable-bridge");

    match bridge.side {
        Side::Folder(_) => {
            tokio::spawn(folder::run(bridge.clone()));
        }
        Side::Email(_) => {
            tokio::spawn(email::run(bridge.clone()));
        }
        Side::Xmpp(_) => {
            tokio::spawn(xmpp::run(
                bridge.clone(),
                rx,
                args.xmpp_addr,
                args.peer_name.clone(),
                args.component_secret,
            ));
        }
    }
    matrix::serve(bridge, args.listen).await;
}
