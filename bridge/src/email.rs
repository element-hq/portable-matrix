//! The email side: a mailbox on the mail server that is the catch-all for
//! the foreign domains, so `bob@matrix.localhost` and `alice@xmpp.localhost`
//! are read and written by the bridge (`networks/email/README.md`; the mails are the SDK's
//! `docs/transports/MSC-email.md`). Keys travel the Autocrypt way: every mail carries its sender's directory, and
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

use crate::{
    Bridge, Error,
    folder::Letter,
    keys::Directory,
    tap::{self, Dir, Proto},
};

const POLL: Duration = Duration::from_secs(1);
/// How long a request waits for its reply (the mail user must be online).
const WAIT: Duration = Duration::from_secs(10);
const RECONNECT: Duration = Duration::from_secs(3);
/// How often a foreign user's directory is re-read from their side.
const REFRESH: Duration = Duration::from_secs(15);
const SUBJECT: &str = "hadron";
/// How often a mail is offered to the SMTP server: more than the
/// connections the pool keeps, since a server takes only so many mails on
/// one connection and the pool drops one that failed.
const SEND_TRIES: usize = 12;
/// The device the bridge speaks as for a foreign user.
const DEVICE: &str = "server";

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Kind {
    ToDevice,
    KeysRequest,
    Keys,
    ClaimRequest,
    Claim,
    /// What a mail user sends themselves: never ours to act on.
    AccountData,
}

/// The body of a mail (the SDK's `Envelope`).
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
    /// Foreign users' directories, as last read.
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

    /// A foreign user's directory, from their side at most every
    /// [`REFRESH`]; it rides on every mail sent as them.
    async fn foreign_directory(&self, bridge: &Bridge, user: &str) -> Directory {
        if let Some((at, directory)) = self.published.lock().unwrap().get(user)
            && at.elapsed() < REFRESH
        {
            return directory.clone();
        }
        match bridge.directory(user).await {
            Ok(directory) => {
                self.published.lock().unwrap().insert(user.to_owned(), (Instant::now(), directory.clone()));
                directory
            }
            Err(e) => {
                warn!(%user, error = %e, "foreign directory not read");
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
        tap::log(Proto::Email, Dir::Out, &format!("SMTP {from} -> {to}"), &readable(&mail.formatted()));
        let mut tries = 0;
        while let Err(failed) = self.smtp.send(mail.clone()).await {
            tries += 1;
            if tries == SEND_TRIES {
                return Err(e(&failed));
            }
            debug!(error = %failed, "send failed, retrying");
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

    /// Mail a foreign user's to-device message to each mail user.
    pub async fn deliver(&self, bridge: &Bridge, sender: &str, ev_type: &str, messages: &Map<String, Value>) {
        for (user, devices) in messages {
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
                    directory: self.foreign_directory(bridge, sender).await,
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
                debug!(%sender, error = %e, "not a hadron mail");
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
                let messages = Map::from_iter([(to, Value::Object(devices))]);
                // Not the mail's Message-ID: the homeserver takes a repeated
                // id for a replay, and not every path adds one.
                let id = format!("{}-{:08x}", crate::keys::now_ms(), rand::random::<u32>());
                bridge.deliver(&letter.sender, &letter.event_type, &id, &messages).await;
            }
            Kind::KeysRequest => {
                let reply = Envelope {
                    kind: Kind::Keys,
                    device: DEVICE.to_owned(),
                    directory: self.foreign_directory(bridge, &to).await,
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
                let algorithm = wanted.get("algorithm").and_then(Value::as_str).unwrap_or("signed_curve25519");
                let claim = match bridge.claim(&to, device, algorithm).await {
                    Ok(key) => key.map(|(id, key)| json!({ "id": id, "key": key })),
                    Err(e) => {
                        warn!(%to, %device, error = %e, "claim failed");
                        None
                    }
                };
                let reply = Envelope {
                    kind: Kind::Claim,
                    device: DEVICE.to_owned(),
                    directory: self.foreign_directory(bridge, &to).await,
                    request: None,
                    reply: envelope.request,
                    letter: None,
                    claim,
                };
                if let Err(e) = self.send(&to, &sender, &reply).await {
                    warn!(%sender, error = %e, "claim not answered");
                }
            }
            Kind::AccountData => {}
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
                    tap::log(Proto::Email, Dir::In, &format!("IMAP {} uid {uid}", self.login), &readable(&raw));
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

/// A mail for the wire log: the headers that matter and the body decoded
/// (lettre sends it quoted-printable) and pretty-printed.
fn readable(raw: &[u8]) -> String {
    let Some(mail) = MessageParser::default().parse(raw) else { return String::from_utf8_lossy(raw).into_owned() };
    let text = String::from_utf8_lossy(raw);
    let mut out: String = text
        .lines()
        .take_while(|l| !l.is_empty())
        .filter(|l| ["From:", "To:", "Subject:", "Date:", "Content-Transfer-Encoding:"].iter().any(|h| l.starts_with(h)))
        .map(|l| format!("{l}\n"))
        .collect();
    out.push('\n');
    let body = mail.body_text(0).unwrap_or_default();
    out.push_str(
        &serde_json::from_str::<Value>(&body)
            .and_then(|v| serde_json::to_string_pretty(&v))
            .unwrap_or_else(|_| body.into_owned()),
    );
    out
}

/// Read the bridge's mailbox for as long as the bridge runs.
pub async fn run(bridge: Arc<Bridge>, domain: String) {
    let Some(crate::Side::Email(email)) = bridge.sides.iter().find(|(d, _)| *d == domain).map(|(_, s)| s) else {
        return;
    };
    loop {
        if let Err(e) = email.mailbox(&bridge).await {
            warn!(error = %e, "imap session ended");
            tokio::time::sleep(RECONNECT).await;
        }
    }
}
