//! The ActivityPub side (the SDK's `docs/transports/MSC-activitypub.md`):
//! the bridge is an account on a Mastodon server with the portable patch,
//! with a mailbox like any user's, which it uses as a client does: it
//! POSTs activities to its actor's outbox, reads its actor's `messages`
//! (from where it was, by `seekItem`), and reads other actors' devices
//! through `endpoints.proxyUrl`. An ActivityPub user reaches a user of
//! another network by sending the bridge a letter naming its `recipient`,
//! and asks the bridge for keys in letters too; the bridge answers each
//! with a letter back, and sends the other networks' letters on to
//! ActivityPub users from its own account.

use std::{collections::HashMap, path::PathBuf, sync::Mutex, time::Duration};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tracing::{debug, info, warn};

use crate::{
    Bridge, Error,
    folder::Letter,
    keys::{Directory, KeyPool},
    tap::{self, Dir, Proto},
};

/// Letters to the bridge that are for the bridge itself, and its answers.
const KEYS_REQUEST: &str = "io.element.portable.keys_request";
const CLAIM_REQUEST: &str = "io.element.portable.claim_request";
const KEYS: &str = "io.element.portable.keys";
const CLAIM: &str = "io.element.portable.claim";
/// How often the mailbox is read while the streaming API cannot be reached.
const POLL: Duration = Duration::from_secs(5);
const ACTIVITY_JSON: &str = "application/activity+json";

/// Our actor, and what it names.
struct Me {
    /// Where our server's documents say they are.
    origin: String,
    outbox: String,
    proxy: String,
    /// The first page of `messages`, and its `seekItem` endpoint.
    first: String,
    seek: String,
}

pub struct Activitypub {
    /// Our server, `https://example.social`, our handle there and a token.
    server: String,
    acct: String,
    token: String,
    /// The domain ActivityPub users have as Matrix users.
    domain: String,
    http: reqwest::Client,
    cursor_file: PathBuf,
    me: tokio::sync::OnceCell<Me>,
    /// Accounts our server has resolved, by handle and by actor id: the
    /// handle and the actor id.
    accounts: Mutex<HashMap<String, (String, String)>>,
}

/// What a device publishes of itself (and the bridge of a foreign user).
#[derive(Default, Serialize, Deserialize)]
struct DeviceRecord {
    directory: Directory,
    keys: KeyPool,
}

fn other(e: impl std::fmt::Display) -> Error {
    Error::Other(format!("activitypub: {e}"))
}

impl Activitypub {
    pub fn new(server: &str, acct: String, token: String, domain: String, data: &std::path::Path) -> Activitypub {
        Activitypub {
            server: server.trim_end_matches('/').to_owned(),
            acct,
            token,
            domain,
            // Redirects are followed by hand (`get_from`).
            http: reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).build().unwrap_or_default(),
            cursor_file: data.join("activitypub.cursor"),
            me: tokio::sync::OnceCell::new(),
            accounts: Mutex::new(HashMap::new()),
        }
    }

    /// `alice@example.social` of `@alice.example.social:activitypub.invalid`
    /// (the first dot ends the name, as in the SDK).
    fn acct_of(&self, user: &str) -> Result<String, Error> {
        user.strip_prefix('@')
            .and_then(|u| u.strip_suffix(&format!(":{}", self.domain)))
            .and_then(|local| local.split_once('.'))
            // (Anything else is no handle: fail here, not in a lookup.)
            .filter(|(name, _)| !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'))
            .map(|(name, domain)| format!("{name}@{}", domain.replace('/', ":")))
            .ok_or_else(|| other(format!("{user} is not an ActivityPub user")))
    }

    fn user_of(&self, acct: &str) -> Option<String> {
        let (name, domain) = acct.trim_start_matches('@').split_once('@')?;
        Some(format!("@{name}.{}:{}", domain.replace(':', "/"), self.domain).to_lowercase())
    }

    async fn api(&self, request: reqwest::RequestBuilder) -> Result<Value, Error> {
        let response = request.bearer_auth(&self.token).send().await?;
        let status = response.status();
        let text = response.text().await?;
        if !status.is_success() {
            return Err(other(format!("{status} {text}")));
        }
        Ok(serde_json::from_str(&text).unwrap_or(Value::Null))
    }

    fn url(&self, path: &str) -> String {
        format!("{}/api/{path}", self.server)
    }

    /// A document of our own server (which may be reached at another
    /// address than its documents name: a rig's, behind a proxy), as us.
    async fn get_from(&self, origin: &str, url: &str) -> Result<Value, Error> {
        let mut url = url.to_owned();
        for _ in 0..4 {
            let at = match url.strip_prefix(origin) {
                Some(rest) => format!("{}{rest}", self.server),
                None => url.clone(),
            };
            let response = self.http.get(at).header("accept", ACTIVITY_JSON).bearer_auth(&self.token).send().await?;
            let status = response.status();
            if let Some(to) = response.headers().get("location").and_then(|l| l.to_str().ok()).filter(|_| status.is_redirection()) {
                url = to.to_owned();
                continue;
            }
            let text = response.text().await?;
            if !status.is_success() {
                return Err(other(format!("{url}: {status} {text}")));
            }
            return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
        }
        Err(other(format!("{url}: too many redirects")))
    }

    async fn me(&self) -> Result<&Me, Error> {
        self.me
            .get_or_try_init(|| async {
                let account = self.api(self.http.get(self.url("v1/accounts/verify_credentials"))).await?;
                let id = account["uri"].as_str().ok_or_else(|| other("our account has no actor"))?;
                let origin = reqwest::Url::parse(id).map_err(other)?.origin().ascii_serialization();
                let actor = self.get_from(&origin, id).await?;
                let named = |v: &Value, what: &str| v.as_str().map(str::to_owned).ok_or_else(|| other(format!("our server has no {what}")));
                let messages = self.get_from(&origin, &named(&actor["messages"], "messages")?).await?;
                Ok(Me {
                    outbox: named(&actor["outbox"], "outbox")?,
                    proxy: named(&actor["endpoints"]["proxyUrl"], "proxyUrl")?,
                    first: named(&messages["first"], "messages")?,
                    seek: named(&messages["seekItem"], "seekItem")?,
                    origin,
                })
            })
            .await
    }

    async fn get(&self, url: &str) -> Result<Value, Error> {
        self.get_from(&self.me().await?.origin, url).await
    }

    /// Any actor or collection: our server's directly, another's through
    /// our server (`proxyUrl`), which signs the request.
    async fn fetch(&self, url: &str) -> Result<Value, Error> {
        let me = self.me().await?;
        if url.starts_with(&me.origin) {
            return self.get(url).await;
        }
        let proxy = me.proxy.replacen(&me.origin, &self.server, 1);
        self.api(self.http.post(proxy).form(&[("id", url)])).await
    }

    /// POST an activity to our outbox.
    async fn post(&self, activity: Value) -> Result<(), Error> {
        let me = self.me().await?;
        let outbox = me.outbox.replacen(&me.origin, &self.server, 1);
        self.api(self.http.post(outbox).header("content-type", ACTIVITY_JSON).body(activity.to_string())).await?;
        Ok(())
    }

    /// The account our server knows by `q`, a handle or an actor's id: its
    /// handle and its actor's id, on our server's word.
    async fn account(&self, q: &str) -> Result<(String, String), Error> {
        if let Some(known) = self.accounts.lock().unwrap().get(q) {
            return Ok(known.clone());
        }
        let found = if q.starts_with(&self.me().await?.origin) {
            // Mastodon's search does not find its own actors by id.
            let actor = self.get(q).await?;
            json!({ "acct": actor["preferredUsername"], "uri": actor["id"] })
        } else {
            let query = [("q", q), ("resolve", "true"), ("type", "accounts"), ("limit", "1")];
            self.api(self.http.get(self.url("v2/search")).query(&query)).await?["accounts"][0].take()
        };
        let (Some(acct), Some(uri)) = (found["acct"].as_str(), found["uri"].as_str()) else {
            return Err(other(format!("no account {q}")));
        };
        let domain = self.acct.rsplit('@').next().unwrap_or_default();
        let acct = if acct.contains('@') { acct.to_owned() } else { format!("{acct}@{domain}") };
        if !acct.eq_ignore_ascii_case(q) && uri != q {
            return Err(other(format!("no account {q}")));
        }
        let account = (acct, uri.to_owned());
        let mut accounts = self.accounts.lock().unwrap();
        accounts.insert(account.0.clone(), account.clone());
        accounts.insert(account.1.clone(), account.clone());
        Ok(account)
    }

    /// Every device record of an ActivityPub user.
    async fn device_records(&self, user: &str) -> Result<Vec<(String, DeviceRecord)>, Error> {
        let (_, actor) = self.account(&self.acct_of(user)?).await?;
        let actor = self.fetch(&actor).await?;
        let Some(devices) = actor["portableDevices"].as_str() else { return Ok(Vec::new()) };
        let listed = self.fetch(devices).await?;
        Ok(listed["items"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| Some((r["deviceId"].as_str()?.to_owned(), serde_json::from_str(r["content"].as_str()?).ok()?)))
            .collect())
    }

    pub async fn directory(&self, user: &str) -> Result<Directory, Error> {
        let mut directory = Directory::default();
        for (_, record) in self.device_records(user).await? {
            directory.merge(record.directory);
        }
        Ok(directory)
    }

    /// The device's fallback key (any device's for `*`): nothing can take a
    /// key out of someone else's collection.
    pub async fn claim(&self, user: &str, device: &str, algorithm: &str) -> Result<Option<(String, Value)>, Error> {
        Ok(self
            .device_records(user)
            .await?
            .into_iter()
            .filter(|(d, _)| device == "*" || d == device)
            .find_map(|(_, r)| r.keys.claim(algorithm).map(|(id, key)| (id.clone(), key.clone()))))
    }

    async fn send(&self, acct: &str, letter: &Letter) -> Result<(), Error> {
        let (_, actor) = self.account(acct).await?;
        let object = json!({ "type": ["Object", "Letter"], "mediaType": "application/json", "content": serde_json::to_string(letter)? });
        tap::log(Proto::Activitypub, Dir::Out, &format!("letter to {acct}"), &serde_json::to_string_pretty(letter).unwrap_or_default());
        self.post(json!({ "type": "Create", "to": [actor], "object": object })).await
    }

    /// Send a foreign user's to-device messages to each ActivityPub user,
    /// from our account.
    pub async fn deliver(&self, sender: &str, ev_type: &str, messages: &Map<String, Value>) {
        for (user, devices) in messages {
            let Ok(acct) = self.acct_of(user) else { continue };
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
                if let Err(e) = self.send(&acct, &letter).await {
                    warn!(%user, error = %e, "letter not sent");
                }
            }
        }
    }

    /// An answer to a request of `acct`'s, which it matches by `nonce`.
    async fn answer(&self, acct: &str, ev_type: &str, content: Value) {
        let letter = Letter {
            sender: self.user_of(&self.acct).unwrap_or_default(),
            event_type: ev_type.to_owned(),
            device: "*".to_owned(),
            content,
        };
        if let Err(e) = self.send(acct, &letter).await {
            warn!(acct, error = %e, "request not answered");
        }
    }

    /// One letter from our mailbox, which our server says `acct` sent.
    async fn handle(&self, bridge: &Bridge, acct: &str, id: &str, body: &str) {
        let Ok(value) = serde_json::from_str::<Value>(body) else { return };
        let Ok(letter) = serde_json::from_value::<Letter>(value.clone()) else { return };
        if self.user_of(acct).as_deref() != Some(letter.sender.as_str()) {
            warn!(acct, sender = %letter.sender, "letter from an account that is not its sender's");
            return;
        }
        tap::log(Proto::Activitypub, Dir::In, &format!("letter from {acct}"), &serde_json::to_string_pretty(&value).unwrap_or_default());
        let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
        let c = &letter.content;
        match letter.event_type.as_str() {
            KEYS_REQUEST => {
                let user = text(&c["user"]);
                let record = match bridge.directory(&user).await {
                    Ok(directory) => json!(DeviceRecord { directory, keys: KeyPool::default() }),
                    Err(e) => {
                        warn!(%user, error = %e, "no keys for a request");
                        Value::Null
                    }
                };
                self.answer(acct, KEYS, json!({ "nonce": c["nonce"], "record": record })).await;
            }
            CLAIM_REQUEST => {
                let (user, device) = (text(&c["user"]), text(&c["device"]));
                let key = match bridge.claim(&user, &device, &text(&c["algorithm"])).await {
                    Ok(Some((key_id, key))) => json!({ key_id: key }),
                    Ok(None) => Value::Null,
                    Err(e) => {
                        warn!(%user, %device, error = %e, "claim failed");
                        Value::Null
                    }
                };
                self.answer(acct, CLAIM, json!({ "nonce": c["nonce"], "key": key })).await;
            }
            ev_type => {
                let Some(recipient) = value["recipient"].as_str() else { return };
                let devices: Map<String, Value> =
                    letter.device.split(',').map(|d| (d.to_owned(), letter.content.clone())).collect();
                let messages = Map::from_iter([(recipient.to_owned(), Value::Object(devices))]);
                debug!(from = %letter.sender, to = recipient, ev_type, "letter forwarded");
                // A transaction id of the other networks: the tail of the
                // activity's id, less what a path cannot hold.
                let id: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
                let id = &id[id.len().saturating_sub(48)..];
                bridge.deliver(&letter.sender, ev_type, &format!("ap/{id}"), &messages).await;
            }
        }
    }

    /// A page of the activities in our `messages` after the one `cursor`
    /// names, oldest first (`seekItem` leads to the page that holds it and
    /// what came next); with no cursor, or one our server no longer has,
    /// the latest page.
    async fn letters(&self, cursor: Option<&str>) -> Result<Vec<Value>, Error> {
        let me = self.me().await?;
        let mut page = None;
        if let Some(item) = cursor.filter(|c| !c.is_empty()) {
            let seek = reqwest::Url::parse_with_params(&me.seek, [("item", item)]).map_err(other)?;
            match self.get(seek.as_str()).await {
                Ok(found) => page = Some(found),
                Err(e) if e.to_string().contains(" 404 ") => {}
                Err(e) => return Err(e),
            }
        }
        let page = match page {
            Some(page) => page,
            None => self.get(&me.first).await?,
        };
        let mut items = page["orderedItems"].as_array().cloned().unwrap_or_default();
        items.reverse();
        if let Some(at) = cursor.and_then(|c| items.iter().position(|i| i["id"] == c)) {
            items.drain(..=at);
        }
        Ok(items)
    }

    /// The handle of the actor our server saw deliver a `Create` of a
    /// `Letter`, and the letter.
    async fn letter_of<'a>(&self, activity: &'a Value) -> Option<(String, &'a str)> {
        let kind = &activity["object"]["type"];
        let is_letter = kind == "Letter" || kind.as_array().is_some_and(|k| k.contains(&json!("Letter")));
        let body = activity["object"]["content"].as_str().filter(|_| is_letter)?;
        let (acct, _) = self.account(activity["actor"].as_str()?).await.ok()?;
        Some((acct, body))
    }
}

/// Read our mailbox whenever our server's stream stirs, for as long as the
/// bridge runs.
pub async fn run(bridge: std::sync::Arc<Bridge>, domain: String) {
    let Some(crate::Side::Activitypub(side)) = bridge.sides.iter().find(|(d, _)| *d == domain).map(|(_, s)| s) else {
        return;
    };
    info!(acct = %side.acct, server = %side.server, "activitypub side up; clients name this handle as their bridge");
    // Anything on the stream (an event, or its heartbeat) means: look.
    let (stir, mut stirred) = tokio::sync::mpsc::channel::<()>(1);
    let (http, url, token) = (side.http.clone(), side.url("v1/streaming/user"), side.token.clone());
    tokio::spawn(async move {
        loop {
            if let Ok(mut response) = http.get(&url).bearer_auth(&token).send().await
                && response.status().is_success()
            {
                while let Ok(Some(_)) = response.chunk().await {
                    let _ = stir.try_send(());
                }
            }
            tokio::time::sleep(POLL).await;
            let _ = stir.try_send(());
        }
    });

    // What was sent before the bridge first ran is not for it.
    let mut cursor = std::fs::read_to_string(&side.cursor_file).ok();
    loop {
        match side.letters(cursor.as_deref()).await {
            Ok(letters) => {
                let fresh = cursor.is_none();
                for letter in letters.iter().filter(|_| !fresh) {
                    if let (Some(id), Some((acct, body))) = (letter["id"].as_str(), side.letter_of(letter).await) {
                        side.handle(&bridge, &acct, id, body).await;
                    }
                }
                let last = letters.last().and_then(|l| l["id"].as_str()).map(str::to_owned);
                if let Some(last) = last.or_else(|| fresh.then(String::new)) {
                    let _ = std::fs::write(&side.cursor_file, &last);
                    cursor = Some(last);
                }
                // A full page may have another behind it.
                if !fresh && !letters.is_empty() {
                    continue;
                }
            }
            Err(e) => warn!(error = %e, "reading the mailbox failed"),
        }
        let _ = stirred.recv().await;
    }
}
