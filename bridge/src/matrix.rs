//! The Matrix side: the server-server API a homeserver needs from the
//! bridge's domains (served, one key pair under every name), and the same
//! API on the homeserver (called, as whichever domain the sender is on).

use std::{net::SocketAddr, sync::Arc};

use axum::{
    Json, Router,
    extract::{OriginalUri, Path, State},
    http::{HeaderMap, Method, StatusCode, Uri, header::AUTHORIZATION},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use ruma::{
    CanonicalJsonObject, CanonicalJsonValue,
    serde::Base64,
    signatures::{PublicKeyMap, PublicKeySet, sign_json, verify_json},
};
use serde_json::{Map, Value, json};
use tracing::{debug, info, warn};

use crate::{
    Bridge, Error, domain_of, keys,
    tap::{self, Dir, Proto},
};

const KEY_ID: &str = "ed25519:1";

pub async fn serve(bridge: Arc<Bridge>, listen: SocketAddr) {
    let app = Router::new()
        .route("/_matrix/key/v2/server", get(server_keys))
        .route("/_matrix/key/v2/server/{key}", get(server_keys))
        .route("/_matrix/federation/v1/version", get(version))
        .route("/_matrix/federation/v1/send/{txn}", put(send))
        .route("/_matrix/federation/v1/user/keys/query", post(keys_query))
        .route("/_matrix/federation/v1/user/keys/claim", post(keys_claim))
        .route("/_matrix/federation/v1/user/devices/{user}", get(devices))
        .with_state(bridge.clone());
    let cert = rcgen::generate_simple_self_signed(bridge.our_domains().map(str::to_owned).collect::<Vec<String>>())
        .expect("self-signed certificate");
    let tls = axum_server::tls_rustls::RustlsConfig::from_der(
        vec![cert.cert.der().to_vec()],
        cert.key_pair.serialize_der(),
    )
    .await
    .expect("tls config");
    info!(%listen, "federation listening");
    axum_server::bind_rustls(listen, tls)
        .serve(app.into_make_service())
        .await
        .expect("federation listener");
}

/// A Matrix error body with its status.
struct Fail(StatusCode, &'static str, String);

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "errcode": self.1, "error": self.2 }))).into_response()
    }
}

impl From<Error> for Fail {
    fn from(e: Error) -> Self {
        Fail(StatusCode::BAD_GATEWAY, "M_UNKNOWN", e.to_string())
    }
}

fn unauthorized(why: String) -> Fail {
    Fail(StatusCode::UNAUTHORIZED, "M_UNAUTHORIZED", why)
}

/// Check the request's `X-Matrix` header: the origin is our one peer and the
/// signature verifies against a key the peer publishes (BRIDGE.md §3).
async fn authenticate(
    bridge: &Bridge,
    headers: &HeaderMap,
    method: &Method,
    uri: &Uri,
    body: Option<&Value>,
) -> Result<(), Fail> {
    let value = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("X-Matrix "))
        .ok_or_else(|| unauthorized("no X-Matrix".into()))?;
    let param = |name: &str| {
        value
            .split(',')
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| k.trim() == name)
            .map(|(_, v)| v.trim().trim_matches('"').to_owned())
    };
    let origin = param("origin").unwrap_or_default();
    if origin != bridge.peer_name.as_str() {
        return Err(unauthorized(format!("origin {origin:?} is not {}", bridge.peer_name)));
    }
    let (key, sig) = (
        param("key").ok_or_else(|| unauthorized("no key".into()))?,
        param("sig").ok_or_else(|| unauthorized("no sig".into()))?,
    );

    let mut signed = CanonicalJsonObject::new();
    signed.insert("method".into(), CanonicalJsonValue::String(method.as_str().into()));
    signed.insert(
        "uri".into(),
        CanonicalJsonValue::String(uri.path_and_query().map(|p| p.as_str()).unwrap_or("/").into()),
    );
    signed.insert("origin".into(), CanonicalJsonValue::String(origin.clone()));
    if let Some(destination) = param("destination") {
        signed.insert("destination".into(), CanonicalJsonValue::String(destination));
    }
    tap::log(
        Proto::Matrix,
        Dir::In,
        &format!("{method} {uri}  (from {origin})"),
        &body.map(|b| serde_json::to_string_pretty(b).unwrap_or_default()).unwrap_or_default(),
    );
    if let Some(body) = body {
        let content = CanonicalJsonValue::try_from(body.clone())
            .map_err(|e| unauthorized(format!("body is not canonical json: {e}")))?;
        signed.insert("content".into(), content);
    }
    let mut by_key = CanonicalJsonObject::new();
    by_key.insert(key.clone(), CanonicalJsonValue::String(sig));
    let mut signatures = CanonicalJsonObject::new();
    signatures.insert(origin, CanonicalJsonValue::Object(by_key));
    signed.insert("signatures".into(), CanonicalJsonValue::Object(signatures));

    // The peer may have rotated keys since we fetched: on failure, fetch once more.
    let mut keys = bridge.peer_keys.lock().await;
    let fresh = |keys: &PublicKeyMap| {
        keys.get(bridge.peer_name.as_str()).is_some_and(|set| set.contains_key(&key))
            && verify_json(keys, &signed).is_ok()
    };
    if !fresh(&keys) {
        *keys = bridge.fetch_peer_keys().await?;
        verify_json(&keys, &signed).map_err(|e| unauthorized(format!("bad signature: {e}")))?;
    }
    Ok(())
}

fn public_key(bridge: &Bridge) -> String {
    Base64::<ruma::serde::base64::Standard>::new(bridge.key.public_key().to_vec()).encode()
}

/// Our keys under the name the homeserver asked for (its `Host` header):
/// one key pair serves every domain the bridge is.
async fn server_keys(State(bridge): State<Arc<Bridge>>, headers: HeaderMap) -> Json<Value> {
    let host = headers.get("host").and_then(|h| h.to_str().ok()).unwrap_or_default();
    let name = host.rsplit_once(':').map(|(h, _)| h).unwrap_or(host);
    let name = bridge.our_domains().find(|d| *d == name).unwrap_or_else(|| bridge.our_domains().next().unwrap_or("")).to_owned();
    tap::log(Proto::Matrix, Dir::In, &format!("GET /_matrix/key/v2/server  (as {name})"), "");
    let mut obj: CanonicalJsonObject = CanonicalJsonObject::new();
    obj.insert("server_name".into(), CanonicalJsonValue::String(name.clone()));
    obj.insert(
        "valid_until_ts".into(),
        CanonicalJsonValue::Integer((keys::now_ms() + 24 * 3600 * 1000).try_into().unwrap_or_default()),
    );
    let mut verify = CanonicalJsonObject::new();
    let mut key = CanonicalJsonObject::new();
    key.insert("key".into(), CanonicalJsonValue::String(public_key(&bridge)));
    verify.insert(KEY_ID.into(), CanonicalJsonValue::Object(key));
    obj.insert("verify_keys".into(), CanonicalJsonValue::Object(verify));
    obj.insert("old_verify_keys".into(), CanonicalJsonValue::Object(CanonicalJsonObject::new()));
    sign_json(&name, &bridge.key, &mut obj).expect("signable");
    Json(serde_json::to_value(CanonicalJsonValue::Object(obj)).expect("json"))
}

async fn version() -> Json<Value> {
    Json(json!({ "server": { "name": "portable-bridge", "version": env!("CARGO_PKG_VERSION") } }))
}

/// A transaction from the homeserver: only `m.direct_to_device` EDUs matter.
async fn send(
    State(bridge): State<Arc<Bridge>>,
    Path(txn): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Fail> {
    authenticate(&bridge, &headers, &Method::PUT, &uri, Some(&body)).await?;
    let edus = body["edus"].as_array().cloned().unwrap_or_default();
    debug!(%txn, edus = edus.len(), "transaction");
    for edu in edus {
        if edu["edu_type"] != "m.direct_to_device" {
            continue;
        }
        let content = &edu["content"];
        let (Some(sender), Some(ev_type), Some(messages)) = (
            content["sender"].as_str(),
            content["type"].as_str(),
            content["messages"].as_object(),
        ) else {
            warn!("malformed m.direct_to_device");
            continue;
        };
        let message_id = content["message_id"].as_str().unwrap_or(&txn);
        bridge.deliver(sender, ev_type, message_id, messages).await;
    }
    Ok(Json(json!({ "pdus": {} })))
}

async fn keys_query(
    State(bridge): State<Arc<Bridge>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Fail> {
    authenticate(&bridge, &headers, &Method::POST, &uri, Some(&body)).await?;
    let mut device_keys = Map::new();
    let mut master = Map::new();
    let mut self_signing = Map::new();
    for user in body["device_keys"].as_object().map(|m| m.keys()).into_iter().flatten() {
        let directory = bridge.directory(user).await?;
        device_keys.insert(user.clone(), Value::Object(directory.device_keys.into_iter().collect()));
        if let Some(k) = directory.master_key {
            master.insert(user.clone(), k);
        }
        if let Some(k) = directory.self_signing_key {
            self_signing.insert(user.clone(), k);
        }
    }
    Ok(Json(json!({
        "device_keys": device_keys,
        "master_keys": master,
        "self_signing_keys": self_signing,
    })))
}

async fn keys_claim(
    State(bridge): State<Arc<Bridge>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, Fail> {
    authenticate(&bridge, &headers, &Method::POST, &uri, Some(&body)).await?;
    let mut claimed = Map::new();
    for (user, devices) in body["one_time_keys"].as_object().into_iter().flatten() {
        let mut per_device = Map::new();
        for (device, algorithm) in devices.as_object().into_iter().flatten() {
            let algorithm = algorithm.as_str().unwrap_or("signed_curve25519");
            if let Some((id, key)) = bridge.claim(user, device, algorithm).await? {
                per_device.insert(device.clone(), json!({ id: key }));
            }
        }
        claimed.insert(user.clone(), Value::Object(per_device));
    }
    Ok(Json(json!({ "one_time_keys": claimed })))
}

async fn devices(
    State(bridge): State<Arc<Bridge>>,
    Path(user): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Json<Value>, Fail> {
    authenticate(&bridge, &headers, &Method::GET, &uri, None).await?;
    let directory = bridge.directory(&user).await?;
    Ok(Json(keys::devices_response(&user, &directory)))
}

// ---- the homeserver, called ----------------------------------------------

impl Bridge {
    /// The peer's verify keys from its `/_matrix/key/v2/server`, checked
    /// against its own signature.
    pub async fn fetch_peer_keys(&self) -> Result<PublicKeyMap, Error> {
        let url = format!("{}/_matrix/key/v2/server", self.peer_url);
        let answer: Value = self.http.get(&url).send().await?.error_for_status()?.json().await?;
        if answer["server_name"] != self.peer_name.as_str() {
            return Err(Error::Other(format!("key response names {}", answer["server_name"])));
        }
        let mut set = PublicKeySet::new();
        for (id, key) in answer["verify_keys"].as_object().into_iter().flatten() {
            if let Some(k) = key["key"].as_str() {
                set.insert(id.clone(), Base64::parse(k).map_err(|e| Error::Other(e.to_string()))?);
            }
        }
        let keys = PublicKeyMap::from([(self.peer_name.to_string(), set)]);
        let object = CanonicalJsonValue::try_from(answer).map_err(|e| Error::Other(e.to_string()))?;
        let CanonicalJsonValue::Object(object) = object else {
            return Err(Error::Other("key response is not an object".into()));
        };
        verify_json(&keys, &object).map_err(|e| Error::Other(format!("key response: {e}")))?;
        info!(keys = keys[self.peer_name.as_str()].len(), "fetched peer keys");
        Ok(keys)
    }

    /// A signed federation request to the homeserver, as `origin` (one of
    /// our domains).
    async fn federation(&self, origin: &str, method: &str, path: &str, body: Option<Value>) -> Result<Value, Error> {
        let mut to_sign = CanonicalJsonObject::new();
        to_sign.insert("method".into(), CanonicalJsonValue::String(method.into()));
        to_sign.insert("uri".into(), CanonicalJsonValue::String(path.into()));
        to_sign.insert("origin".into(), CanonicalJsonValue::String(origin.into()));
        to_sign.insert("destination".into(), CanonicalJsonValue::String(self.peer_name.to_string()));
        if let Some(body) = &body {
            let content = CanonicalJsonValue::try_from(body.clone())
                .map_err(|e| Error::Other(format!("body is not canonical json: {e}")))?;
            to_sign.insert("content".into(), content);
        }
        sign_json(origin, &self.key, &mut to_sign).map_err(|e| Error::Other(e.to_string()))?;
        let sig = to_sign
            .get("signatures")
            .and_then(|s| s.as_object())
            .and_then(|s| s.get(origin))
            .and_then(|s| s.as_object())
            .and_then(|s| s.get(KEY_ID))
            .and_then(|s| s.as_str())
            .ok_or_else(|| Error::Other("no signature produced".into()))?
            .to_owned();
        let auth = format!(
            "X-Matrix origin=\"{origin}\",destination=\"{}\",key=\"{KEY_ID}\",sig=\"{sig}\"",
            self.peer_name
        );
        tap::log(
            Proto::Matrix,
            Dir::Out,
            &format!("{method} {path}  (as {origin})"),
            &body.as_ref().map(|b| serde_json::to_string_pretty(b).unwrap_or_default()).unwrap_or_default(),
        );
        let url = format!("{}{path}", self.peer_url);
        let mut request = match method {
            "PUT" => self.http.put(&url),
            "POST" => self.http.post(&url),
            _ => self.http.get(&url),
        }
        .header(AUTHORIZATION, auth);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await?;
        let status = response.status();
        let text = response.text().await?;
        tap::log(Proto::Matrix, Dir::In, &format!("{status} for {method} {path}"), &pretty(&text));
        if !status.is_success() {
            return Err(Error::Peer { status: status.as_u16(), body: text });
        }
        Ok(serde_json::from_str(&text)?)
    }

    /// The domain federation requests about `user` go out as: any of ours.
    fn origin_for(&self, user: &str) -> String {
        let domain = domain_of(user);
        self.our_domains().find(|d| *d == domain).or_else(|| self.our_domains().next()).unwrap_or("").to_owned()
    }

    /// One `m.direct_to_device` EDU in a transaction of its own, from the
    /// sender's domain.
    pub async fn send_to_device(
        &self,
        sender: &str,
        ev_type: &str,
        message_id: &str,
        messages: Value,
    ) -> Result<(), Error> {
        let txn = format!("{}-{}", keys::now_ms(), rand::random::<u32>());
        let origin = self.origin_for(sender);
        let body = json!({
            "origin": origin,
            "origin_server_ts": keys::now_ms(),
            "pdus": [],
            "edus": [{
                "edu_type": "m.direct_to_device",
                "content": {
                    "sender": sender,
                    "type": ev_type,
                    "message_id": message_id,
                    "messages": messages,
                },
            }],
        });
        // A homeserver takes one transaction at a time from an origin and
        // answers 429 to a second (Synapse: "Too many concurrent
        // transactions"); sides that relay as they receive would send several.
        // ponytail: one lock for every origin; a lock per origin if the
        // homeserver ever becomes the bottleneck.
        static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one_at_a_time = SENDING.lock().await;
        self.federation(&origin, "PUT", &format!("/_matrix/federation/v1/send/{txn}"), Some(body)).await?;
        Ok(())
    }

    /// A homeserver user's directory: every device's keys and the
    /// cross-signing keys, from one keys query.
    pub async fn directory_of(&self, user: &str) -> Result<keys::Directory, Error> {
        let answer = self
            .federation(
                &self.origin_for(user),
                "POST",
                "/_matrix/federation/v1/user/keys/query",
                Some(json!({ "device_keys": { user: [] } })),
            )
            .await?;
        Ok(keys::Directory::from_query(user, &answer))
    }

    /// Claim one key of `algorithm` (an Olm one-time key, an MLS key
    /// package) for a homeserver user's device.
    pub async fn claim_of(&self, user: &str, device: &str, algorithm: &str) -> Result<Option<(String, Value)>, Error> {
        let answer = self
            .federation(
                &self.origin_for(user),
                "POST",
                "/_matrix/federation/v1/user/keys/claim",
                Some(json!({ "one_time_keys": { user: { device: algorithm } } })),
            )
            .await?;
        let claimed = answer["one_time_keys"][user][device].as_object().cloned().unwrap_or_default();
        Ok(claimed.iter().next().map(|(id, key)| (id.clone(), key.clone())))
    }
}

fn pretty(text: &str) -> String {
    serde_json::from_str::<Value>(text).and_then(|v| serde_json::to_string_pretty(&v)).unwrap_or_else(|_| text.to_owned())
}
