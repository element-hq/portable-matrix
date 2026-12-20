//! The atproto side (`ATPROTO.md`): the bridge is an account on a PDS, with
//! an inbox space like any user's. An atproto user reaches a user of another
//! network by writing to the bridge's inbox (a letter naming its
//! `recipient`), and asks the bridge there for keys; the bridge answers in
//! public records of its own repo, and writes the other networks' letters
//! into atproto users' inboxes from its own repo.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use p256::ecdsa::{Signature, SigningKey, signature::Signer as _};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tracing::{debug, info, warn};

use crate::{
    Bridge, Error,
    folder::Letter,
    keys::{Directory, KeyPool},
    notify::Relay,
    tap::{self, Dir, Proto},
};

/// The SDK's names (`matrix-sdk`'s `photon/portable/atproto.rs`).
const INBOX_TYPE: &str = "io.element.portable.inbox";
const LETTER: &str = "io.element.portable.letter";
const DEVICE: &str = "io.element.portable.device";
const FOREIGN: &str = "io.element.portable.foreign";
const CLAIM: &str = "io.element.portable.claim";
const KEYS_REQUEST: &str = "io.element.portable.keys_request";
const CLAIM_REQUEST: &str = "io.element.portable.claim_request";

/// How often the inbox is read while the host is not notifying us.
const POLL: Duration = Duration::from_secs(1);
/// How often the foreign users whose keys changed are republished; also how
/// long a notification can go missing (the host sends them best-effort)
/// before the inbox is read anyway.
const REFRESH: Duration = Duration::from_secs(15);
/// Space credentials live for ten minutes.
const CREDENTIAL_AGE: Duration = Duration::from_secs(480);
// ponytail: sign in again rather than refresh; the session outlives this.
const SESSION_AGE: Duration = Duration::from_secs(1800);

pub struct Atproto {
    pds: String,
    plc: String,
    handle: String,
    password: String,
    /// The domain atproto users have as Matrix users.
    domain: String,
    http: reqwest::Client,
    /// Our DID and session token.
    session: tokio::sync::Mutex<Option<(String, String, Instant)>>,
    /// The key our space credentials are bound to.
    key: SigningKey,
    key_did: String,
    credential: tokio::sync::Mutex<Option<(String, Instant)>>,
    /// DID to PDS.
    hosts: Mutex<HashMap<String, String>>,
    cursor_file: PathBuf,
    /// Where the PDS reaches our notify relay, and our inbox's token there.
    notify_url: String,
    notify_token: OnceLock<String>,
    /// Whether the host took our last registration: if not, we poll.
    notified: AtomicBool,
}

/// What a device publishes of itself (and the bridge of a foreign user).
#[derive(Default, Serialize, Deserialize)]
struct DeviceRecord {
    directory: Directory,
    #[serde(default)]
    keys: KeyPool,
}

/// How far the inbox has been read: the writer set's revision, and each
/// writer's.
#[derive(Default, Serialize, Deserialize)]
struct Cursor {
    space_rev: Option<String>,
    repos: HashMap<String, String>,
}

fn other(e: impl std::fmt::Display) -> Error {
    Error::Other(format!("atproto: {e}"))
}

fn inbox(did: &str) -> String {
    format!("at://{did}/space/{INBOX_TYPE}/self")
}

impl Atproto {
    pub fn new(pds: &str, plc: &str, handle: String, password: String, domain: String, data: &std::path::Path, notify_url: String) -> Atproto {
        let key = loop {
            if let Ok(key) = SigningKey::from_slice(&rand::random::<[u8; 32]>()) {
                break key;
            }
        };
        // did:key of a P-256 key: multicodec 0x1200, then the compressed point.
        let mut multikey = vec![0x80, 0x24];
        multikey.extend_from_slice(key.verifying_key().to_encoded_point(true).as_bytes());
        Atproto {
            pds: pds.trim_end_matches('/').to_owned(),
            plc: plc.trim_end_matches('/').to_owned(),
            handle,
            password,
            domain,
            http: reqwest::Client::new(),
            session: Default::default(),
            key_did: format!("did:key:z{}", bs58::encode(multikey).into_string()),
            key,
            credential: Default::default(),
            hosts: Default::default(),
            cursor_file: data.join("atproto-cursor.json"),
            notify_url,
            notify_token: OnceLock::new(),
            notified: AtomicBool::new(false),
        }
    }

    /// `did:plc:abc` of `@abc:<domain>`.
    fn did_of(&self, user: &str) -> Result<String, Error> {
        user.strip_prefix('@')
            .and_then(|u| u.strip_suffix(self.domain.as_str()))
            .and_then(|u| u.strip_suffix(':'))
            .map(|local| format!("did:plc:{local}"))
            .ok_or_else(|| other(format!("{user} is not an atproto user")))
    }

    fn user_of(&self, did: &str) -> Option<String> {
        Some(format!("@{}:{}", did.strip_prefix("did:plc:")?, self.domain))
    }

    // ---- XRPC ----------------------------------------------------------

    async fn finish(&self, nsid: &str, request: reqwest::RequestBuilder) -> Result<Value, Error> {
        let response = request.send().await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            return Err(other(format!("{nsid}: {status} {text}")));
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn url(host: &str, nsid: &str) -> String {
        format!("{host}/xrpc/{nsid}")
    }

    /// Our DID and a session token, signing in (the first time, up) as needed.
    async fn session(&self) -> Result<(String, String), Error> {
        let mut session = self.session.lock().await;
        if let Some((did, jwt, since)) = &*session
            && since.elapsed() < SESSION_AGE
        {
            return Ok((did.clone(), jwt.clone()));
        }
        let login = json!({ "identifier": self.handle, "password": self.password });
        let nsid = "com.atproto.server.createSession";
        let opened = match self.finish(nsid, self.http.post(Self::url(&self.pds, nsid)).json(&login)).await {
            Ok(opened) => opened,
            Err(_) => {
                let nsid = "com.atproto.server.createAccount";
                let account = json!({
                    "handle": self.handle,
                    "email": format!("{}@bridge.invalid", self.handle),
                    "password": self.password,
                });
                self.finish(nsid, self.http.post(Self::url(&self.pds, nsid)).json(&account)).await?
            }
        };
        let (Some(did), Some(jwt)) = (opened["did"].as_str(), opened["accessJwt"].as_str()) else {
            return Err(other("no session"));
        };
        *session = Some((did.to_owned(), jwt.to_owned(), Instant::now()));
        Ok((did.to_owned(), jwt.to_owned()))
    }

    /// Our DID: what an atproto client is configured with to use this bridge.
    pub async fn did(&self) -> Result<String, Error> {
        Ok(self.session().await?.0)
    }

    /// A procedure on our PDS, as us.
    async fn post(&self, nsid: &str, body: Value) -> Result<Value, Error> {
        let (_, jwt) = self.session().await?;
        tap::log(Proto::Atproto, Dir::Out, nsid, &serde_json::to_string_pretty(&body).unwrap_or_default());
        self.finish(nsid, self.http.post(Self::url(&self.pds, nsid)).bearer_auth(jwt).json(&body)).await
    }

    /// The PDS of `did`, from its DID document.
    async fn host(&self, did: &str) -> Result<String, Error> {
        if let Some(host) = self.hosts.lock().unwrap().get(did) {
            return Ok(host.clone());
        }
        let doc = self.finish("plc", self.http.get(format!("{}/{did}", self.plc))).await?;
        let host = doc["service"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["id"].as_str().is_some_and(|id| id.ends_with("#atproto_pds")))
            .and_then(|s| s["serviceEndpoint"].as_str())
            .ok_or_else(|| other(format!("{did} has no PDS")))?
            .trim_end_matches('/')
            .to_owned();
        self.hosts.lock().unwrap().insert(did.to_owned(), host.clone());
        Ok(host)
    }

    /// A credential for our own inbox space.
    async fn credential(&self) -> Result<String, Error> {
        let mut cached = self.credential.lock().await;
        if let Some((credential, since)) = &*cached
            && since.elapsed() < CREDENTIAL_AGE
        {
            return Ok(credential.clone());
        }
        let (did, jwt) = self.session().await?;
        let space = inbox(&did);
        let nsid = "com.atproto.space.getDelegationToken";
        let request = self.http.get(Self::url(&self.pds, nsid)).query(&[("space", &space)]).bearer_auth(jwt);
        let token = self.finish(nsid, request).await?;
        let nsid = "com.atproto.space.authorizeSpaceSync";
        let mut body = json!({ "space": space, "credentialKey": self.key_did, "delegationToken": token["token"] });
        // Each authorization renews the registration, which otherwise lapses
        // with the credential.
        if let Some(token) = self.notify_token.get() {
            body["notify"] = json!({ "endpoint": self.notify_url, "token": token });
        }
        let authorize = |body: &Value| self.finish(nsid, self.http.post(Self::url(&self.pds, nsid)).json(body));
        let granted = match authorize(&body).await {
            Err(e) if e.to_string().contains("RegistrationNotConfirmed") => {
                warn!(url = %self.notify_url, "the PDS cannot reach our notify relay (--notify-url): polling");
                self.notified.store(false, Ordering::SeqCst);
                body.as_object_mut().map(|b| b.remove("notify"));
                authorize(&body).await?
            }
            granted => {
                self.notified.store(body.get("notify").is_some(), Ordering::SeqCst);
                granted?
            }
        };
        let credential = granted["credential"].as_str().ok_or_else(|| other("no credential"))?.to_owned();
        *cached = Some((credential.clone(), Instant::now()));
        Ok(credential)
    }

    /// A query on `host` with our space credential, the request signed by
    /// the key the credential is bound to (RFC 9421).
    async fn signed_get(&self, host: &str, nsid: &str, query: &[(&str, &str)], audience: &str) -> Result<Value, Error> {
        let authorization = format!("Atproto-Space-Credential {}", self.credential().await?);
        let params = r#"("authorization" "atproto-space-audience");tag="atproto-space-credential""#;
        let base = format!(
            "\"authorization\": {authorization}\n\"atproto-space-audience\": {audience}\n\"@signature-params\": {params}"
        );
        let signature: Signature = self.key.sign(base.as_bytes());
        // The host insists we ask for a MAC over the commit; like the SDK,
        // we do not check it (Olm binds a letter to its sender).
        let mac = format!(r#"mac=("atproto-space-commit";sf);keyid="{}";tag="atproto-space-commit""#, self.key_did);
        let request = self
            .http
            .get(Self::url(host, nsid))
            .query(query)
            .header("authorization", authorization)
            .header("atproto-space-audience", audience)
            .header("signature-input", format!("sig={params}"))
            .header("signature", format!("sig=:{}:", STANDARD.encode(signature.to_bytes())))
            .header("accept-signature", mac);
        let result = self.finish(nsid, request).await;
        if result.as_ref().is_err_and(|e| e.to_string().contains(" 401 ")) {
            *self.credential.lock().await = None;
        }
        result
    }

    // ---- what the hub asks of this side --------------------------------

    /// Every device record of an atproto user.
    async fn device_records(&self, user: &str) -> Result<Vec<(String, DeviceRecord)>, Error> {
        let did = self.did_of(user)?;
        let nsid = "com.atproto.repo.listRecords";
        let query = [("repo", did.as_str()), ("collection", DEVICE), ("limit", "100")];
        let listed = self.finish(nsid, self.http.get(Self::url(&self.host(&did).await?, nsid)).query(&query)).await?;
        Ok(listed["records"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let device = r["uri"].as_str()?.rsplit('/').next()?.to_owned();
                Some((device, serde_json::from_str(r["value"]["body"].as_str()?).ok()?))
            })
            .collect())
    }

    pub async fn directory(&self, user: &str) -> Result<Directory, Error> {
        let mut directory = Directory::default();
        for (_, record) in self.device_records(user).await? {
            directory.merge(record.directory);
        }
        Ok(directory)
    }

    /// The device's fallback key: nobody can take a key out of someone
    /// else's repo.
    pub async fn claim(&self, user: &str, device: &str, algorithm: &str) -> Result<Option<(String, Value)>, Error> {
        Ok(self
            .device_records(user)
            .await?
            .into_iter()
            .find(|(d, _)| d == device)
            .and_then(|(_, r)| r.keys.claim(algorithm).map(|(id, key)| (id.clone(), key.clone()))))
    }

    /// Write a foreign user's to-device messages into each atproto user's
    /// inbox space, from our repo.
    pub async fn deliver(&self, sender: &str, ev_type: &str, messages: &Map<String, Value>) {
        for (user, devices) in messages {
            // One letter per distinct content, naming every device it is for.
            let mut groups: Vec<(Vec<String>, &Value)> = Vec::new();
            for (device, content) in devices.as_object().into_iter().flatten() {
                match groups.iter_mut().find(|(_, c)| *c == content) {
                    Some((names, _)) => names.push(device.clone()),
                    None => groups.push((vec![device.clone()], content)),
                }
            }
            for (names, content) in groups {
                let letter = Letter {
                    sender: sender.to_owned(),
                    event_type: ev_type.to_owned(),
                    device: names.join(","),
                    content: content.clone(),
                };
                if let Err(e) = self.write_letter(user, &letter).await {
                    warn!(%user, error = %e, "letter not written");
                }
            }
        }
    }

    async fn write_letter(&self, user: &str, letter: &Letter) -> Result<(), Error> {
        let (did, _) = self.session().await?;
        let body = json!({
            "space": inbox(&self.did_of(user)?),
            "repo": did,
            "collection": LETTER,
            "record": { "$type": LETTER, "body": serde_json::to_string(letter)? },
        });
        self.post("com.atproto.space.createRecord", body).await?;
        Ok(())
    }

    // ---- our inbox -----------------------------------------------------

    /// A public record in our repo, its body a JSON string.
    async fn put(&self, collection: &str, rkey: &str, body: &impl Serialize) -> Result<(), Error> {
        let (did, _) = self.session().await?;
        let record = json!({
            "repo": did,
            "collection": collection,
            "rkey": rkey,
            "record": { "$type": collection, "body": serde_json::to_string(body)? },
        });
        self.post("com.atproto.repo.putRecord", record).await?;
        Ok(())
    }

    /// Publish a foreign user's keys as a record of ours, if `last` is not
    /// what they are now; returns what they are now.
    async fn publish(&self, bridge: &Bridge, user: &str, last: Option<&str>) -> Result<String, Error> {
        let record = DeviceRecord { directory: bridge.directory(user).await?, keys: KeyPool::default() };
        let compare = json!({
            "device_keys": record.directory.device_keys,
            "master_key": record.directory.master_key,
            "self_signing_key": record.directory.self_signing_key,
        })
        .to_string();
        if last != Some(compare.as_str()) {
            // A record key cannot hold `=`, `/` or `+`, which a user id
            // can; `~` is in no user id. The SDK does the same.
            let rkey = user[1..].replace('=', "~e").replace('/', "~s").replace('+', "~p");
            self.put(FOREIGN, &rkey, &record).await?;
            info!(%user, devices = record.directory.device_keys.len(), "directory published");
        }
        Ok(compare)
    }

    /// One letter from our inbox, written by `repo`.
    async fn handle(&self, bridge: &Bridge, published: &mut HashMap<String, String>, repo: &str, id: &str, body: &str) {
        let Ok(value) = serde_json::from_str::<Value>(body) else { return };
        let Ok(letter) = serde_json::from_value::<Letter>(value.clone()) else { return };
        // The PDS vouches for whose repo this is.
        if self.user_of(repo).as_deref() != Some(letter.sender.as_str()) {
            warn!(repo, sender = %letter.sender, "letter from a repo that is not its sender's");
            return;
        }
        tap::log(Proto::Atproto, Dir::In, &format!("letter from {repo}"), &serde_json::to_string_pretty(&value).unwrap_or_default());
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        match letter.event_type.as_str() {
            KEYS_REQUEST => {
                let user = text(&letter.content["user"]);
                match self.publish(bridge, &user, None).await {
                    Ok(now) => {
                        published.insert(user, now);
                    }
                    Err(e) => warn!(%user, error = %e, "keys request not answered"),
                }
            }
            CLAIM_REQUEST => {
                let c = &letter.content;
                let (user, device, nonce) = (text(&c["user"]), text(&c["device"]), text(&c["nonce"]));
                match bridge.claim(&user, &device, &text(&c["algorithm"])).await {
                    Ok(Some((key_id, key))) => {
                        if let Err(e) = self.put(CLAIM, &nonce, &json!({ key_id: key })).await {
                            warn!(%user, error = %e, "claim not answered");
                        }
                    }
                    Ok(None) => debug!(%user, %device, "no key to claim"),
                    Err(e) => warn!(%user, %device, error = %e, "claim failed"),
                }
            }
            ev_type => {
                let Some(recipient) = value["recipient"].as_str() else { return };
                let devices: Map<String, Value> =
                    letter.device.split(',').map(|d| (d.to_owned(), letter.content.clone())).collect();
                let messages = Map::from_iter([(recipient.to_owned(), Value::Object(devices))]);
                debug!(from = %letter.sender, to = recipient, ev_type, "letter forwarded");
                bridge.deliver(&letter.sender, ev_type, id, &messages).await;
            }
        }
    }

    /// Read what was written to our inbox since `cursor`; true if it moved.
    async fn read_inbox(
        &self,
        bridge: &Bridge,
        cursor: &mut Cursor,
        fresh: bool,
        published: &mut HashMap<String, String>,
    ) -> Result<bool, Error> {
        let (did, _) = self.session().await?;
        let space = inbox(&did);
        let mut query = vec![("space", space.as_str()), ("limit", "1000")];
        let since = cursor.space_rev.clone();
        if let Some(since) = &since {
            query.push(("cursor", since));
        }
        let writers = self.signed_get(&self.pds, "com.atproto.space.listWriters", &query, &did).await?;
        let mut moved = false;
        for writer in writers["repos"].as_array().into_iter().flatten() {
            let (Some(repo), Some(space_rev)) = (writer["repo"].as_str(), writer["spaceRev"].as_str()) else {
                continue;
            };
            moved = true;
            cursor.space_rev = Some(space_rev.to_owned());
            let Some(repo_rev) = writer["repoRev"].as_str() else { continue };
            // What was written before the bridge first ran is not for it.
            if fresh {
                cursor.repos.insert(repo.to_owned(), repo_rev.to_owned());
                continue;
            }
            let host = match self.host(repo).await {
                Ok(host) => host,
                Err(e) => {
                    warn!(repo, error = %e, "writer not found");
                    continue;
                }
            };
            let mut page: Option<String> = None;
            loop {
                let mut query = vec![("space", space.as_str()), ("repo", repo), ("limit", "1000")];
                let since = cursor.repos.get(repo).cloned();
                if let Some(since) = &since {
                    query.push(("since", since));
                }
                if let Some(page) = &page {
                    query.push(("cursor", page));
                }
                let ops = match self.signed_get(&host, "com.atproto.space.listRepoOps", &query, repo).await {
                    Ok(ops) => ops,
                    Err(e) => {
                        warn!(repo, error = %e, "reading a writer failed");
                        break;
                    }
                };
                for op in ops["ops"].as_array().into_iter().flatten() {
                    if op["collection"] == LETTER
                        && let Some(body) = op["value"]["body"].as_str()
                    {
                        let id = format!("{repo}/{}", op["rkey"].as_str().unwrap_or_default());
                        self.handle(bridge, published, repo, &id, body).await;
                    }
                }
                page = ops["cursor"].as_str().map(str::to_owned);
                if page.is_none() {
                    if let Some(rev) = ops["commit"]["rev"].as_str() {
                        cursor.repos.insert(repo.to_owned(), rev.to_owned());
                    }
                    break;
                }
            }
        }
        Ok(moved)
    }

    /// The foreign users we publish: the records of our own repo.
    async fn published_users(&self) -> Result<Vec<String>, Error> {
        let (did, _) = self.session().await?;
        let nsid = "com.atproto.repo.listRecords";
        let query = [("repo", did.as_str()), ("collection", FOREIGN), ("limit", "100")];
        let listed = self.finish(nsid, self.http.get(Self::url(&self.pds, nsid)).query(&query)).await?;
        Ok(listed["records"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| {
                let rkey = r["uri"].as_str()?.rsplit('/').next()?;
                Some(format!("@{}", rkey.replace("~e", "=").replace("~s", "/").replace("~p", "+")))
            })
            .collect())
    }
}

/// Read our inbox whenever the host says it changed, for as long as the
/// bridge runs.
pub async fn run(bridge: Arc<Bridge>, domain: String, relay: Arc<Relay>) {
    let Some(crate::Side::Atproto(side)) = bridge.sides.iter().find(|(d, _)| *d == domain).map(|(_, s)| s) else {
        return;
    };
    let did = loop {
        match side.did().await {
            Ok(did) => break did,
            Err(e) => {
                warn!(error = %e, "atproto side: no session yet");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
        }
    };
    // Our inbox: anyone may write to it, nobody else reads it.
    let created = side
        .post(
            "com.atproto.space.createSpace",
            json!({
                "spaceType": INBOX_TYPE,
                "skey": "self",
                "policy": { "$type": "com.atproto.memberspace.policy", "publicWrite": true },
            }),
        )
        .await;
    if let Err(e) = created
        && !e.to_string().contains("SpaceAlreadyExists")
    {
        warn!(error = %e, "atproto side: no inbox space");
    }
    info!(%did, pds = %side.pds, "atproto side up; clients name this DID as their bridge");
    let mut updates = relay.subscribe(&inbox(&did)).map(|(token, updates)| {
        let _ = side.notify_token.set(token);
        updates
    });

    let stored: Option<Cursor> = std::fs::read(&side.cursor_file).ok().and_then(|b| serde_json::from_slice(&b).ok());
    let mut fresh = stored.is_none();
    let mut cursor = stored.unwrap_or_default();
    // What we last published of each foreign user.
    let mut published: HashMap<String, String> = HashMap::new();
    let mut refreshed = Instant::now();
    loop {
        match side.read_inbox(&bridge, &mut cursor, fresh, &mut published).await {
            Ok(moved) => {
                if (moved || fresh)
                    && let Ok(bytes) = serde_json::to_vec(&cursor)
                {
                    let _ = std::fs::write(&side.cursor_file, bytes);
                }
                fresh = false;
            }
            Err(e) => warn!(error = %e, "reading the inbox failed"),
        }
        if refreshed.elapsed() >= REFRESH {
            refreshed = Instant::now();
            for user in side.published_users().await.unwrap_or_default() {
                match side.publish(&bridge, &user, published.get(&user).map(String::as_str)).await {
                    Ok(now) => {
                        published.insert(user, now);
                    }
                    Err(e) => debug!(%user, error = %e, "foreign directory not refreshed"),
                }
            }
        }
        match &mut updates {
            // An update that came while we were reading counts as unseen.
            Some(updates) if side.notified.load(Ordering::SeqCst) => {
                let _ = tokio::time::timeout(REFRESH, updates.changed()).await;
            }
            _ => tokio::time::sleep(POLL).await,
        }
    }
}
