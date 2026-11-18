//! The notify relay (`ATPROTO.md`, "Push"). A space host pushes "this space
//! changed" to a syncing service's URL (`authorizeSpaceSync`'s `notify`), and
//! a client has no URL. So a client holds a long poll here instead, and names
//! this relay as its endpoint:
//!
//! 1. `POST /subscribe?space=at://…` mints a token for the space.
//! 2. The client passes `{endpoint: <this relay>, token}` to
//!    `authorizeSpaceSync`; the host checks with us (`confirmRegistration`).
//! 3. `GET /wait?token=…&since=N` answers `{"seq": M}` once M > N, or after
//!    [`HOLD`] with whatever it is. Each `notifySpaceUpdate` adds one.
//!
//! The relay learns which spaces change and when, never what was written.
//! The bridge's own inbox subscribes in process ([`Relay::subscribe`]).

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Json, Router,
    extract::{Query, State},
    http::{StatusCode, header::ACCESS_CONTROL_ALLOW_ORIGIN},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::watch;
use tracing::{debug, info};

/// How long a wait is held open with nothing to say.
const HOLD: Duration = Duration::from_secs(25);
/// A token nobody has waited on for this long is forgotten (its registration
/// with the host lapses by itself, ten minutes after the last authorization).
const IDLE: Duration = Duration::from_secs(300);
// ponytail: anyone may subscribe, so only the count is bounded; per-address
// limits (or asking for a delegation token) if this ever faces the internet.
const MAX_SUBSCRIPTIONS: usize = 10_000;

struct Subscription {
    space: String,
    seq: watch::Sender<u64>,
    waited: Instant,
}

#[derive(Default)]
pub struct Relay {
    subscriptions: Mutex<HashMap<String, Subscription>>,
}

impl Relay {
    /// A token to register for `space`, and its update count. `None` when
    /// full.
    pub fn subscribe(&self, space: &str) -> Option<(String, watch::Receiver<u64>)> {
        let mut subscriptions = self.subscriptions.lock().unwrap();
        subscriptions.retain(|_, s| s.seq.receiver_count() > 0 || s.waited.elapsed() < IDLE);
        if subscriptions.len() >= MAX_SUBSCRIPTIONS || space.len() > 512 {
            return None;
        }
        let token: String = rand::random::<[u8; 16]>().iter().map(|b| format!("{b:02x}")).collect();
        let (seq, rx) = watch::channel(0);
        subscriptions
            .insert(token.clone(), Subscription { space: space.to_owned(), seq, waited: Instant::now() });
        Some((token, rx))
    }

    /// Whether we issued `token` for `space`.
    fn issued(&self, token: &str, space: &str) -> bool {
        self.subscriptions.lock().unwrap().get(token).is_some_and(|s| s.space == space)
    }

    fn updated(&self, token: &str, space: &str) {
        if let Some(s) = self.subscriptions.lock().unwrap().get(token).filter(|s| s.space == space) {
            s.seq.send_modify(|seq| *seq += 1);
        }
    }
}

/// Readable from a browser on any origin: a token is all there is to steal,
/// and it is the caller's own.
fn cors(response: impl IntoResponse) -> Response {
    ([(ACCESS_CONTROL_ALLOW_ORIGIN, "*")], response).into_response()
}

#[derive(Deserialize)]
struct Subscribe {
    space: String,
}

async fn subscribe(State(relay): State<Arc<Relay>>, Query(q): Query<Subscribe>) -> Response {
    match relay.subscribe(&q.space) {
        Some((token, _)) => cors(Json(json!({ "token": token }))),
        None => cors(StatusCode::SERVICE_UNAVAILABLE),
    }
}

#[derive(Deserialize)]
struct Wait {
    token: String,
    #[serde(default)]
    since: u64,
}

async fn wait(State(relay): State<Arc<Relay>>, Query(q): Query<Wait>) -> Response {
    let mut rx = {
        let mut subscriptions = relay.subscriptions.lock().unwrap();
        let Some(subscription) = subscriptions.get_mut(&q.token) else {
            // Forgotten (or we restarted): subscribe again.
            return cors(StatusCode::NOT_FOUND);
        };
        subscription.waited = Instant::now();
        subscription.seq.subscribe()
    };
    let _ = tokio::time::timeout(HOLD, rx.wait_for(|seq| *seq > q.since)).await;
    let seq = *rx.borrow();
    cors(Json(json!({ "seq": seq })))
}

/// What the space host sends us; an update's own contents are not needed.
#[derive(Deserialize)]
struct FromHost {
    space: String,
    token: String,
    challenge: Option<String>,
}

/// `com.atproto.space.confirmRegistration`: the host checks that we asked
/// to be registered.
async fn confirm(State(relay): State<Arc<Relay>>, Json(body): Json<FromHost>) -> Response {
    match body.challenge {
        Some(challenge) if relay.issued(&body.token, &body.space) => {
            debug!(space = %body.space, "notify registration confirmed");
            Json(json!({ "challenge": challenge })).into_response()
        }
        _ => (StatusCode::BAD_REQUEST, Json(json!({ "error": "InvalidRequest", "message": "unknown token" })))
            .into_response(),
    }
}

/// `com.atproto.space.notifySpaceUpdate`. A token we no longer know is
/// answered like any other: the host retries failures for days.
async fn update(State(relay): State<Arc<Relay>>, Json(body): Json<FromHost>) -> StatusCode {
    debug!(space = %body.space, "space updated");
    relay.updated(&body.token, &body.space);
    StatusCode::OK
}

pub async fn serve(relay: Arc<Relay>, listen: SocketAddr) {
    let app = Router::new()
        .route("/subscribe", post(subscribe))
        .route("/wait", get(wait))
        .route("/xrpc/com.atproto.space.confirmRegistration", post(confirm))
        .route("/xrpc/com.atproto.space.notifySpaceUpdate", post(update))
        .with_state(relay);
    info!(%listen, "notify relay listening");
    let listener = tokio::net::TcpListener::bind(listen).await.expect("notify listener");
    axum::serve(listener, app).await.expect("notify relay");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_update_wakes_only_its_own_token_and_space() {
        let relay = Relay::default();
        let (a, mut a_rx) = relay.subscribe("at://did:plc:a/space/x/self").unwrap();
        let (_b, b_rx) = relay.subscribe("at://did:plc:b/space/x/self").unwrap();
        assert!(relay.issued(&a, "at://did:plc:a/space/x/self"));
        assert!(!relay.issued(&a, "at://did:plc:b/space/x/self"));
        relay.updated(&a, "at://did:plc:b/space/x/self");
        assert_eq!(*a_rx.borrow(), 0);
        relay.updated(&a, "at://did:plc:a/space/x/self");
        a_rx.changed().await.unwrap();
        assert_eq!((*a_rx.borrow(), *b_rx.borrow()), (1, 0));
    }
}
