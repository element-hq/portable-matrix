//! The notify relay (`ATPROTO.md`, "Push"). A space host pushes "this space
//! changed" to a syncing service's URL (`authorizeSpaceSync`'s `notify`), and
//! a client has no URL. So a client holds a long poll here instead, and names
//! this relay as its endpoint:
//!
//! 1. `POST /subscribe?space=at://…` mints a token for the space. The
//!    caller proves the space is theirs with a service auth JWT from their
//!    PDS (`getServiceAuth`, audience [`Relay::did`], method [`SUBSCRIBE`]).
//! 2. The client passes `{endpoint: <this relay>, token}` to
//!    `authorizeSpaceSync`; the host checks with us (`confirmRegistration`).
//! 3. `GET /wait?token=…&since=N` answers `{"seq": M}` once M > N, or after
//!    [`HOLD`] with whatever it is. Each `notifySpaceUpdate` adds one.
//!
//! Waiting needs only the token, which nobody else was given. The relay
//! learns which spaces change and when, never what was written.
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
    http::{
        HeaderMap, StatusCode,
        header::{ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_ORIGIN, AUTHORIZATION},
    },
    response::{IntoResponse, Response},
    routing::{get, post},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use p256::ecdsa::signature::Verifier as _;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::watch;
use tracing::{debug, info};

/// How long a wait is held open with nothing to say.
const HOLD: Duration = Duration::from_secs(25);
/// A token nobody has waited on for this long is forgotten (its registration
/// with the host lapses by itself, ten minutes after the last authorization).
const IDLE: Duration = Duration::from_secs(300);
const MAX_SUBSCRIPTIONS: usize = 10_000;
/// Live tokens per space (one per device, and a reloaded page leaves its
/// last behind until idle); past this the longest unwaited goes.
const MAX_PER_SPACE: usize = 16;
/// What a subscriber's service auth JWT must be for.
pub const SUBSCRIBE: &str = "io.element.portable.notify.subscribe";

struct Subscription {
    space: String,
    seq: watch::Sender<u64>,
    waited: Instant,
}

pub struct Relay {
    /// Who a subscriber's JWT must be addressed to: `did:web` of the URL
    /// clients know us by.
    did: String,
    plc: String,
    http: reqwest::Client,
    subscriptions: Mutex<HashMap<String, Subscription>>,
}

/// `did:web:host%3Aport` of `https://host:port`: what the relay at `url`
/// is called in a JWT's audience.
pub fn did_of_url(url: &str) -> String {
    let authority = url.split("://").last().unwrap_or_default().split('/').next().unwrap_or_default();
    format!("did:web:{}", authority.replace(':', "%3A"))
}

/// The issuer of a service auth JWT that is for `aud` and [`SUBSCRIBE`] and
/// has not expired. Whether the issuer signed it is [`signed_by`]'s to say.
fn issuer(jwt: &str, aud: &str, now: u64) -> Option<String> {
    let payload = URL_SAFE_NO_PAD.decode(jwt.split('.').nth(1)?).ok()?;
    let claims: Value = serde_json::from_slice(&payload).ok()?;
    (claims["aud"] == aud && claims["lxm"] == SUBSCRIBE && claims["exp"].as_u64()? > now)
        .then(|| claims["iss"].as_str().map(str::to_owned))?
}

/// Whether `jwt` is signed by `multikey`, a DID document's
/// `publicKeyMultibase` (secp256k1 or P-256, as atproto has them).
fn signed_by(jwt: &str, multikey: &str) -> bool {
    let Some((signed, signature)) = jwt.rsplit_once('.') else { return false };
    let (Ok(signature), Some(Ok(key))) = (
        URL_SAFE_NO_PAD.decode(signature),
        multikey.strip_prefix('z').map(|k| bs58::decode(k).into_vec()),
    ) else {
        return false;
    };
    // The multicodec prefix names the curve; the rest is the compressed point.
    match key.split_at_checked(2) {
        Some(([0xe7, 0x01], point)) => k256::ecdsa::VerifyingKey::from_sec1_bytes(point)
            .ok()
            .zip(k256::ecdsa::Signature::from_slice(&signature).ok())
            .is_some_and(|(key, signature)| key.verify(signed.as_bytes(), &signature).is_ok()),
        Some(([0x80, 0x24], point)) => p256::ecdsa::VerifyingKey::from_sec1_bytes(point)
            .ok()
            .zip(p256::ecdsa::Signature::from_slice(&signature).ok())
            .is_some_and(|(key, signature)| key.verify(signed.as_bytes(), &signature).is_ok()),
        _ => false,
    }
}

impl Relay {
    /// `url` is the relay as clients reach it.
    pub fn new(url: &str, plc: &str) -> Relay {
        Relay {
            did: did_of_url(url),
            plc: plc.trim_end_matches('/').to_owned(),
            http: reqwest::Client::new(),
            subscriptions: Default::default(),
        }
    }

    /// Whether `jwt` shows its bearer to be the account `space` belongs to.
    // ponytail: a JWT can be replayed until it expires (a minute); keep the
    // `jti`s seen if a subscription ever becomes worth stealing that way.
    async fn owns(&self, jwt: &str, space: &str) -> bool {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let Some(did) = issuer(jwt, &self.did, now) else { return false };
        // did:plc only, as everywhere here.
        if !did.starts_with("did:plc:")
            || space.strip_prefix("at://").and_then(|s| s.split('/').next()) != Some(did.as_str())
        {
            return false;
        }
        let Ok(response) = self.http.get(format!("{}/{did}", self.plc)).send().await else { return false };
        let Ok(doc) = response.json::<Value>().await else { return false };
        doc["verificationMethod"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| m["id"].as_str().is_some_and(|id| id.ends_with("#atproto")))
            .and_then(|m| m["publicKeyMultibase"].as_str())
            .is_some_and(|key| signed_by(jwt, key))
    }

    /// A token to register for `space`, and its update count. `None` when
    /// full.
    pub fn subscribe(&self, space: &str) -> Option<(String, watch::Receiver<u64>)> {
        let mut subscriptions = self.subscriptions.lock().unwrap();
        subscriptions.retain(|_, s| s.seq.receiver_count() > 0 || s.waited.elapsed() < IDLE);
        let mut same: Vec<_> =
            subscriptions.iter().filter(|(_, s)| s.space == space).map(|(t, s)| (s.waited, t.clone())).collect();
        if same.len() >= MAX_PER_SPACE {
            same.sort();
            subscriptions.remove(&same[0].1);
        }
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

/// Readable from a browser on any origin: no cookies are involved, and a
/// caller only ever gets a token of their own.
fn cors(response: impl IntoResponse) -> Response {
    ([(ACCESS_CONTROL_ALLOW_ORIGIN, "*"), (ACCESS_CONTROL_ALLOW_HEADERS, "authorization")], response)
        .into_response()
}

/// A browser asks before sending an `Authorization` header across origins.
async fn preflight() -> Response {
    cors(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
struct Subscribe {
    space: String,
}

async fn subscribe(
    State(relay): State<Arc<Relay>>,
    Query(q): Query<Subscribe>,
    headers: HeaderMap,
) -> Response {
    let jwt = headers.get(AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer "));
    if !relay.owns(jwt.unwrap_or_default(), &q.space).await {
        return cors(StatusCode::UNAUTHORIZED);
    }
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
        .route("/subscribe", post(subscribe).options(preflight))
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

    #[test]
    fn a_subscriber_is_who_their_jwt_says() {
        use p256::ecdsa::{Signature, SigningKey, signature::Signer as _};
        let key = SigningKey::from_slice(&[7; 32]).unwrap();
        let mut multikey = vec![0x80, 0x24];
        multikey.extend_from_slice(key.verifying_key().to_encoded_point(true).as_bytes());
        let multikey = format!("z{}", bs58::encode(multikey).into_string());
        let aud = did_of_url("http://localhost:8450/");
        assert_eq!(aud, "did:web:localhost%3A8450");
        let jwt = |claims: Value| {
            let signed = format!(
                "{}.{}",
                URL_SAFE_NO_PAD.encode(r#"{"alg":"ES256"}"#),
                URL_SAFE_NO_PAD.encode(claims.to_string())
            );
            let signature: Signature = key.sign(signed.as_bytes());
            format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature.to_bytes()))
        };
        let good = jwt(json!({ "iss": "did:plc:a", "aud": aud, "lxm": SUBSCRIBE, "exp": 100 }));
        assert_eq!(issuer(&good, &aud, 99).as_deref(), Some("did:plc:a"));
        assert!(signed_by(&good, &multikey));
        // Expired, for someone else, for something else.
        assert_eq!(issuer(&good, &aud, 100), None);
        assert_eq!(issuer(&good, "did:web:elsewhere", 99), None);
        let other = jwt(json!({ "iss": "did:plc:a", "aud": aud, "lxm": "com.example.other", "exp": 100 }));
        assert_eq!(issuer(&other, &aud, 99), None);
        // Claims swapped under a signature made for others.
        let forged = jwt(json!({ "iss": "did:plc:b", "aud": aud, "lxm": SUBSCRIBE, "exp": 100 }));
        let forged = format!("{}.{}", forged.rsplit_once('.').unwrap().0, good.rsplit_once('.').unwrap().1);
        assert!(!signed_by(&forged, &multikey));
        assert!(!signed_by(&good, "zQ3shXvQumxTmpPe2sZMGrPYKJCTP5y6rhSW3Z6UxYWFbodLT"));
    }

    #[tokio::test]
    async fn an_update_wakes_only_its_own_token_and_space() {
        let relay = Relay::new("http://localhost:8450", "http://localhost:3001");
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
