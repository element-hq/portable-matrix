//! The email side: a mailbox on the mail server that is the catch-all for
//! the homeserver's domain, so `bob@matrix.localhost` is read and written
//! by the bridge (`EMAIL.md`). Keys travel the Autocrypt way, as the SDK's
//! email transport expects: every mail carries its sender's directory, and
//! keys and claims are request mails answered by reply mails.

use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use futures::StreamExt;
use lettre::{
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    transport::smtp::authentication::Credentials,
};
use mail_parser::MessageParser;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

use crate::{Bridge, Error, folder::Letter, keys::Directory};

const POLL: Duration = Duration::from_secs(1);
/// How long a request waits for its reply (the mail user must be online).
const WAIT: Duration = Duration::from_secs(10);
const RECONNECT: Duration = Duration::from_secs(3);
/// How often a homeserver user's directory is re-read from the homeserver.
const REFRESH: Duration = Duration::from_secs(15);
const SUBJECT: &str = "boson";
/// The device the bridge speaks as for a homeserver user.
const DEVICE: &str = "server";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    ToDevice,
    KeysRequest,
    Keys,
    ClaimRequest,
    Claim,
}

/// The body of a boson mail (the SDK's `Envelope`).
#[derive(Debug, Serialize, Deserialize)]
struct Envelope {
    #[serde(rename = "type")]
    kind: Kind,
    device: String,
    directory: Directory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    letter: Option<Letter>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claim: Option<Value>,
}

pub struct Email {
    imap: String,
    login: String,
    password: String,
    smtp: AsyncSmtpTransport<Tokio1Executor>,
    /// Mail users' directory items, by user and sending device.
    known: Mutex<HashMap<String, BTreeMap<String, Directory>>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Envelope>>>,
    /// Homeserver users' directories, as last read.
    published: Mutex<HashMap<String, (Instant, Directory)>>,
}

/// `alice@mail.localhost` for `@alice:mail.localhost`.
fn address(user: &str) -> Option<String> {
    let (local, domain) = user.strip_prefix('@')?.split_once(':')?;
    Some(format!("{local}@{domain}"))
}

fn user_of(address: &str) -> Option<String> {
    let (local, domain) = address.split_once('@')?;
    Some(format!("@{local}:{domain}"))
}

struct Plain(String, String);

impl async_imap::Authenticator for Plain {
    type Response = String;
    fn process(&mut self, _: &[u8]) -> String {
        format!("\0{}\0{}", self.0, self.1)
    }
}

impl Email {
    pub fn new(imap: String, smtp: &str, login: String, password: String) -> Email {
        let (host, port) = smtp.rsplit_once(':').expect("smtp is host:port");
        let smtp = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(host)
            .port(port.parse().expect("smtp port"))
            .credentials(Credentials::new(login.clone(), password.clone()))
            .build();
        Email {
            imap,
            login,
            password,
            smtp,
            known: Mutex::new(HashMap::new()),
            pending: Mutex::new(HashMap::new()),
            published: Mutex::new(HashMap::new()),
        }
    }

    /// A homeserver user's directory, from the homeserver at most every
    /// [`REFRESH`]; it rides on every mail sent as them.
    async fn homeserver_directory(&self, bridge: &Bridge, user: &str) -> Directory {
        if let Some((at, directory)) = self.published.lock().unwrap().get(user)
            && at.elapsed() < REFRESH
        {
            return directory.clone();
        }
        match bridge.directory_of(user).await {
            Ok(directory) => {
                self.published.lock().unwrap().insert(user.to_owned(), (Instant::now(), directory.clone()));
                directory
            }
            Err(e) => {
                warn!(%user, error = %e, "homeserver directory not read");
                Directory::default()
            }
        }
    }

    async fn send(&self, from: &str, to: &str, envelope: &Envelope) -> Result<(), Error> {
        let e = |e: &dyn std::fmt::Display| Error::Other(format!("email: {e}"));
        let (Some(from), Some(to)) = (address(from), address(to)) else {
            return Err(Error::Other(format!("not a user id: {from} or {to}")));
        };
        let mail = Message::builder()
            .from(from.parse().map_err(|x| e(&x))?)
            .to(to.parse().map_err(|x| e(&x))?)
            .subject(SUBJECT)
            .body(serde_json::to_string(envelope)?)
            .map_err(|x| e(&x))?;
        if let Err(first) = self.smtp.send(mail.clone()).await {
            debug!(error = %first, "send failed, retrying");
            self.smtp.send(mail).await.map_err(|x| e(&x))?;
        }
        debug!(%from, %to, kind = ?envelope.kind, "mail sent");
        Ok(())
    }

    /// A request from `bridge@<peer>` to a mail user, and its reply.
    async fn ask(&self, bridge: &Bridge, to: &str, kind: Kind, claim: Option<Value>) -> Result<Envelope, Error> {
        let id = format!("{:x}", rand::random::<u64>());
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id.clone(), tx);
        let envelope = Envelope {
            kind,
            device: DEVICE.to_owned(),
            directory: Directory::default(),
            request: Some(id.clone()),
            reply: None,
            letter: None,
            claim,
        };
        let from = format!("@bridge:{}", bridge.peer_name);
        let reply = match self.send(&from, to, &envelope).await {
            Ok(()) => tokio::time::timeout(WAIT, rx).await.ok().and_then(Result::ok),
            Err(e) => {
                self.pending.lock().unwrap().remove(&id);
                return Err(e);
            }
        };
        self.pending.lock().unwrap().remove(&id);
        reply.ok_or_else(|| Error::Other(format!("no reply from {to} to a {kind:?}")))
    }

    fn known(&self, user: &str) -> Directory {
        let known = self.known.lock().unwrap();
        let mut directory = Directory::default();
        for item in known.get(user).into_iter().flat_map(|d| d.values()) {
            directory.merge(item.clone());
        }
        directory
    }

    /// A mail user's directory: what their mails said, else ask them.
    pub async fn directory(&self, bridge: &Bridge, user: &str) -> Result<Directory, Error> {
        let known = self.known(user);
        if !known.device_keys.is_empty() {
            return Ok(known);
        }
        self.ask(bridge, user, Kind::KeysRequest, None).await?;
        Ok(self.known(user))
    }

    pub async fn claim(
        &self,
        bridge: &Bridge,
        user: &str,
        device: &str,
        algorithm: &str,
    ) -> Result<Option<(String, Value)>, Error> {
        let claim = json!({ "device": device, "algorithm": algorithm });
        let reply = self.ask(bridge, user, Kind::ClaimRequest, Some(claim)).await?;
        Ok(reply
            .claim
            .and_then(|k| Some((k.get("id")?.as_str()?.to_owned(), k.get("key")?.clone()))))
    }

    /// Mail a homeserver user's to-device message to each mail user.
    pub async fn deliver(&self, bridge: &Bridge, sender: &str, ev_type: &str, messages: &Map<String, Value>) {
        for (user, devices) in messages {
            if !user.ends_with(&format!(":{}", bridge.server_name)) {
                continue;
            }
            let mut groups: Vec<(Vec<String>, &Value)> = Vec::new();
            for (device, content) in devices.as_object().into_iter().flatten() {
                match groups.iter_mut().find(|(_, c)| *c == content) {
                    Some((names, _)) => names.push(device.clone()),
                    None => groups.push((vec![device.clone()], content)),
                }
            }
            for (names, content) in groups {
                let envelope = Envelope {
                    kind: Kind::ToDevice,
                    device: DEVICE.to_owned(),
                    directory: self.homeserver_directory(bridge, sender).await,
                    request: None,
                    reply: None,
                    letter: Some(Letter {
                        sender: sender.to_owned(),
                        event_type: ev_type.to_owned(),
                        device: names.join(","),
                        content: content.clone(),
                    }),
                    claim: None,
                };
                if let Err(e) = self.send(sender, user, &envelope).await {
                    warn!(%user, error = %e, "letter not mailed");
                }
            }
        }
    }

    /// One mail from the bridge's inbox.
    async fn handle(&self, bridge: &Bridge, raw: &[u8]) {
        let Some(mail) = MessageParser::default().parse(raw) else { return };
        if mail.subject() != Some(SUBJECT) {
            return;
        }
        let first = |a: Option<&mail_parser::Address<'_>>| {
            a.and_then(|a| a.first()).and_then(|a| a.address()).and_then(user_of)
        };
        let (Some(sender), Some(to)) = (first(mail.from()), first(mail.to())) else { return };
        let Some(body) = mail.body_text(0) else { return };
        let envelope: Envelope = match serde_json::from_str(&body) {
            Ok(e) => e,
            Err(e) => {
                debug!(%sender, error = %e, "not a boson mail");
                return;
            }
        };
        debug!(%sender, %to, kind = ?envelope.kind, "mail received");
        self.known
            .lock()
            .unwrap()
            .entry(sender.clone())
            .or_default()
            .insert(envelope.device.clone(), envelope.directory.clone());
        match envelope.kind {
            Kind::ToDevice => {
                let Some(letter) = envelope.letter else { return };
                let mut devices = Map::new();
                for device in letter.device.split(',') {
                    devices.insert(device.to_owned(), letter.content.clone());
                }
                let messages = json!({ &to: devices });
                // Not the mail's Message-ID: the homeserver takes a repeated
                // id for a replay, and not every path adds one.
                let id = format!("{}-{:08x}", crate::keys::now_ms(), rand::random::<u32>());
                if let Err(e) = bridge.send_to_device(&letter.sender, &letter.event_type, &id, messages).await {
                    warn!(%to, error = %e, "letter not delivered to the homeserver");
                }
            }
            Kind::KeysRequest => {
                let reply = Envelope {
                    kind: Kind::Keys,
                    device: DEVICE.to_owned(),
                    directory: self.homeserver_directory(bridge, &to).await,
                    request: None,
                    reply: envelope.request,
                    letter: None,
                    claim: None,
                };
                if let Err(e) = self.send(&to, &sender, &reply).await {
                    warn!(%sender, error = %e, "keys not sent");
                }
            }
            Kind::ClaimRequest => {
                let wanted = envelope.claim.unwrap_or_default();
                let device = wanted.get("device").and_then(Value::as_str).unwrap_or_default();
                let claim = match bridge.claim(&to, device).await {
                    Ok(pool) => pool.fallback_keys.iter().next().map(|(id, key)| json!({ "id": id, "key": key })),
                    Err(e) => {
                        warn!(%to, %device, error = %e, "claim failed");
                        None
                    }
                };
                let reply = Envelope {
                    kind: Kind::Claim,
                    device: DEVICE.to_owned(),
                    directory: self.homeserver_directory(bridge, &to).await,
                    request: None,
                    reply: envelope.request,
                    letter: None,
                    claim,
                };
                if let Err(e) = self.send(&to, &sender, &reply).await {
                    warn!(%sender, error = %e, "claim not answered");
                }
            }
            Kind::Keys | Kind::Claim => {
                let tx = envelope.reply.as_ref().and_then(|id| self.pending.lock().unwrap().remove(id));
                if let Some(tx) = tx {
                    let _ = tx.send(envelope);
                }
            }
        }
    }

    async fn mailbox(&self, bridge: &Bridge) -> Result<(), String> {
        let stream = tokio::net::TcpStream::connect(&self.imap).await.map_err(|e| e.to_string())?;
        let mut client = async_imap::Client::new(stream);
        // The greeting, which `Client::new` leaves unread.
        client.read_response().await.ok_or("no greeting")?.map_err(|e| e.to_string())?;
        let auth = Plain(self.login.clone(), self.password.clone());
        let mut session = client.authenticate("PLAIN", auth).await.map_err(|(e, _)| e.to_string())?;
        session.select("INBOX").await.map_err(|e| e.to_string())?;
        info!(imap = %self.imap, login = %self.login, "email side reading");
        loop {
            // A session's view of the mailbox moves on NOOP, not on its own.
            session.noop().await.map_err(|e| e.to_string())?;
            let mut uids: Vec<u32> =
                session.uid_search("UNSEEN").await.map_err(|e| e.to_string())?.into_iter().collect();
            uids.sort_unstable();
            for uid in uids {
                let raw = {
                    let mut fetched =
                        session.uid_fetch(uid.to_string(), "BODY.PEEK[]").await.map_err(|e| e.to_string())?;
                    let mut raw = None;
                    while let Some(item) = fetched.next().await {
                        if let Ok(item) = item {
                            raw = item.body().map(<[u8]>::to_vec);
                        }
                    }
                    raw
                };
                if let Some(raw) = raw {
                    self.handle(bridge, &raw).await;
                }
                let mut stored =
                    session.uid_store(uid.to_string(), "+FLAGS (\\Seen)").await.map_err(|e| e.to_string())?;
                while stored.next().await.is_some() {}
            }
            tokio::time::sleep(POLL).await;
        }
    }
}

/// Read the bridge's mailbox for as long as the bridge runs.
pub async fn run(bridge: Arc<Bridge>) {
    let crate::Side::Email(email) = &bridge.side else { return };
    loop {
        if let Err(e) = email.mailbox(&bridge).await {
            warn!(error = %e, "imap session ended");
            tokio::time::sleep(RECONNECT).await;
        }
    }
}
