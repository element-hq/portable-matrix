//! portable-bridge: Matrix federation on one side, an XMPP component on the
//! other, relaying boson's to-device traffic and key material between
//! `@alice:xmpp.localhost` on Prosody and `@bob:matrix.localhost` on a
//! homeserver. See `portable-matrix/BRIDGE.md`.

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
    pub xmpp: xmpp::Outbound,
    /// The peer's verify keys, fetched on the first request and on a failed one.
    pub peer_keys: tokio::sync::Mutex<PublicKeyMap>,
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
    let bridge = Arc::new(Bridge {
        server_name: args.server_name.parse().expect("server name"),
        peer_name: args.peer_name.parse().expect("peer name"),
        peer_url: args.peer_url.trim_end_matches('/').to_owned(),
        key: signing_key(&args.data.join("signing.der")),
        http: reqwest::Client::builder()
            .danger_accept_invalid_certs(true)
            .build()
            .expect("http client"),
        xmpp: outbound,
        peer_keys: Default::default(),
    });
    info!(server = %bridge.server_name, peer = %bridge.peer_name, "portable-bridge");

    tokio::spawn(xmpp::run(
        bridge.clone(),
        rx,
        args.xmpp_addr,
        args.peer_name.clone(),
        args.component_secret,
    ));
    matrix::serve(bridge, args.listen).await;
}
