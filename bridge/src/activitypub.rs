//! The ActivityPub side (the SDK's `docs/transports/MSC-activitypub.md`):
//! the bridge is an account on a Mastodon server with the portable patch,
//! with a mailbox like any user's. An ActivityPub user reaches a user of
//! another network by sending the bridge a letter naming its `recipient`,
//! and asks the bridge for keys in letters too; the bridge answers each
//! with a letter back, and sends the other networks' letters on to
//! ActivityPub users from its own account.

use std::{path::PathBuf, time::Duration};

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

pub struct Activitypub {
    /// Our server, `https://example.social`, our handle there and a token.
    server: String,
    acct: String,
    token: String,
    /// The domain ActivityPub users have as Matrix users.
    domain: String,
    http: reqwest::Client,
    cursor_file: PathBuf,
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
            http: reqwest::Client::new(),
            cursor_file: data.join("activitypub.cursor"),
        }
    }

    /// `alice@example.social` of `@alice=example.social:activitypub.invalid`.
    fn acct_of(&self, user: &str) -> Result<String, Error> {
        user.strip_prefix('@')
            .and_then(|u| u.strip_suffix(&format!(":{}", self.domain)))
            .and_then(|local| local.split_once('='))
            .map(|(name, domain)| format!("{name}@{}", domain.replace('/', ":")))
            .ok_or_else(|| other(format!("{user} is not an ActivityPub user")))
    }

    fn user_of(&self, acct: &str) -> Option<String> {
        let (name, domain) = acct.trim_start_matches('@').split_once('@')?;
        Some(format!("@{name}={}:{}", domain.replace(':', "/"), self.domain).to_lowercase())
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
        format!("{}/api/v1/{path}", self.server)
    }

    /// Every device record of an ActivityPub user.
    async fn device_records(&self, user: &str) -> Result<Vec<(String, DeviceRecord)>, Error> {
        let acct = self.acct_of(user)?;
        let listed = self.api(self.http.get(self.url("portable/devices")).query(&[("acct", &acct)])).await?;
        Ok(listed
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| Some((r["id"].as_str()?.to_owned(), serde_json::from_str(r["body"].as_str()?).ok()?)))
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
        let body = json!({ "to": acct, "body": serde_json::to_string(letter)? });
        tap::log(Proto::Activitypub, Dir::Out, &format!("letter to {acct}"), &serde_json::to_string_pretty(letter).unwrap_or_default());
        self.api(self.http.post(self.url("portable/letters")).json(&body)).await?;
        Ok(())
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
                bridge.deliver(&letter.sender, ev_type, &format!("ap/{id}"), &messages).await;
            }
        }
    }

    /// The letters after `since`; with none, only the newest.
    async fn letters(&self, since: Option<&str>) -> Result<Vec<Value>, Error> {
        let query: Vec<_> = since.iter().map(|s| ("since_id", *s)).collect();
        match self.api(self.http.get(self.url("portable/letters")).query(&query)).await? {
            Value::Array(letters) => Ok(letters),
            _ => Err(other("letters: not a list")),
        }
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
    let (http, url, token) = (side.http.clone(), side.url("streaming/user"), side.token.clone());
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
                    if let (Some(id), Some(acct), Some(body)) =
                        (letter["id"].as_str(), letter["sender"].as_str(), letter["body"].as_str())
                    {
                        side.handle(&bridge, acct, id, body).await;
                    }
                }
                let last = letters.last().and_then(|l| l["id"].as_str()).map(str::to_owned);
                if let Some(last) = last.or_else(|| fresh.then(|| "0".to_owned())) {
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
