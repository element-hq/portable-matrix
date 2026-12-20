//! The XMPP side: one external component on Prosody per foreign domain.
//! `bob@matrix.localhost` is `@bob:matrix.localhost`; stanzas for it are
//! relayed to the side owning its domain, and PEP reads of it are answered
//! from that side's keys.

use std::{
    collections::HashMap,
    str::FromStr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures::StreamExt;
use minidom::{Element, ElementBuilder, rxml::NcName};
use serde_json::{Map, Value};
use tokio::sync::{mpsc, oneshot};
use tokio_xmpp::{Component, connect::DnsConfig, xmlstream::Timeouts};
use tracing::{debug, info, warn};
use xmpp_parsers::{
    iq::Iq,
    jid::Jid,
    message::{Message, MessageType},
    stanza::Stanza,
    stanza_error::{DefinedCondition, ErrorType, StanzaError},
};

use crate::{
    Bridge, Error, domain_of,
    keys::{self, Directory, KeyPool, NODE_DIRECTORY, NODE_KEYS, NS},
    tap::{self, Dir, Proto},
};

const NS_PUBSUB: &str = "http://jabber.org/protocol/pubsub";
const NS_HINTS: &str = "urn:xmpp:hints";
const IQ_TIMEOUT: Duration = Duration::from_secs(20);

/// The components, by the foreign domain each one is; a stanza goes out
/// through the component its `from` belongs to.
pub struct Xmpp {
    components: HashMap<String, mpsc::UnboundedSender<Stanza>>,
    waiters: Mutex<HashMap<String, oneshot::Sender<Iq>>>,
    ids: AtomicU64,
}

impl Xmpp {
    pub fn new(foreign: &[String]) -> (Self, Vec<(String, mpsc::UnboundedReceiver<Stanza>)>) {
        let mut components = HashMap::new();
        let mut rxs = Vec::new();
        for domain in foreign {
            let (tx, rx) = mpsc::unbounded_channel();
            components.insert(domain.clone(), tx);
            rxs.push((domain.clone(), rx));
        }
        (Self { components, waiters: Mutex::new(HashMap::new()), ids: AtomicU64::new(1) }, rxs)
    }

    /// Send through the component for `from`'s domain.
    fn send(&self, from: &Jid, stanza: impl Into<Stanza>) -> Result<(), Error> {
        let domain = from.domain().to_string();
        let tx = self.components.get(&domain).ok_or_else(|| Error::Xmpp(format!("no component for {domain}")))?;
        tx.send(stanza.into()).map_err(|_| Error::Xmpp("component gone".into()))
    }

    /// Any component's domain, to ask Prosody from.
    fn some_domain(&self) -> &str {
        self.components.keys().next().map(String::as_str).unwrap_or_default()
    }

    /// Send an IQ get from a component's domain and await the answer.
    async fn iq_get(&self, from: &str, to: &str, payload: Element) -> Result<Iq, Error> {
        let id = format!("pb{}", self.ids.fetch_add(1, Ordering::Relaxed));
        let (tx, rx) = oneshot::channel();
        self.waiters.lock().unwrap().insert(id.clone(), tx);
        let from = jid(from)?;
        let iq = Iq::Get { from: Some(from.clone()), to: Some(jid(to)?), id: id.clone(), payload };
        if let Err(e) = self.send(&from, iq) {
            self.waiters.lock().unwrap().remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(IQ_TIMEOUT, rx).await {
            Ok(Ok(Iq::Error { error, .. })) => {
                Err(Error::Xmpp(format!("iq error: {:?}", error.defined_condition)))
            }
            Ok(Ok(iq)) => Ok(iq),
            _ => {
                self.waiters.lock().unwrap().remove(&id);
                Err(Error::Xmpp("iq unanswered".into()))
            }
        }
    }

    /// The JSON payloads of a PEP node's items (one, or all).
    async fn fetch_items(
        &self,
        user: &str,
        node: &str,
        item: Option<&str>,
    ) -> Result<Vec<Value>, Error> {
        let mut items = Element::builder("items", NS_PUBSUB).a("node", node);
        if let Some(item) = item {
            items = items.append(Element::builder("item", NS_PUBSUB).a("id", item).build());
        }
        let pubsub = Element::builder("pubsub", NS_PUBSUB).append(items.build()).build();
        let from = self.some_domain().to_owned();
        let to = jid_of(user).ok_or_else(|| Error::Other(format!("not a user id: {user}")))?;
        match self.iq_get(&from, &to, pubsub).await {
            Ok(Iq::Result { payload: Some(payload), .. }) => Ok(payload
                .get_child("items", NS_PUBSUB)
                .map(|items| {
                    items
                        .children()
                        .filter(|c| c.is("item", NS_PUBSUB))
                        .filter_map(item_payload)
                        .collect()
                })
                .unwrap_or_default()),
            Ok(_) => Ok(Vec::new()),
            Err(Error::Xmpp(e)) if e.contains("ItemNotFound") => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// An XMPP user's merged directory, for the other sides.
    pub async fn directory(&self, _bridge: &Bridge, user: &str) -> Result<Directory, Error> {
        let mut directory = Directory::default();
        for item in self.fetch_items(user, NODE_DIRECTORY, None).await? {
            if let Ok(other) = serde_json::from_value::<Directory>(item) {
                directory.merge(other);
            }
        }
        Ok(directory)
    }

    /// An XMPP device's key pool, for the other sides.
    pub async fn key_pool(&self, _bridge: &Bridge, user: &str, device: &str) -> Result<KeyPool, Error> {
        Ok(self
            .fetch_items(user, NODE_KEYS, Some(device))
            .await?
            .pop()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default())
    }

    /// Another side's to-device messages, as `<pm>` stanzas to the XMPP
    /// users; one stanza per device entry.
    pub fn deliver(&self, sender: &str, ev_type: &str, message_id: &str, messages: &Map<String, Value>) {
        let Some(from) = jid_of(sender) else { return };
        for (user, devices) in messages {
            let Some(to) = jid_of(user) else { continue };
            for (device, content) in devices.as_object().into_iter().flatten() {
                let pm = Element::builder("pm", NS)
                    .a("type", ev_type)
                    .a("device", device.as_str())
                    .append(content.to_string())
                    .build();
                let (Ok(from), Ok(to)) = (jid(&from), jid(&to)) else { continue };
                let mut message = Message::new_with_type(MessageType::Chat, Some(to));
                message.from = Some(from.clone());
                message.id = format!("{message_id}:{device}").parse().ok();
                message.payloads.push(pm);
                message.payloads.push(Element::builder("store", NS_HINTS).build());
                if let Err(e) = self.send(&from, message) {
                    warn!(%user, error = %e, "to-device not sent");
                }
            }
        }
    }
}

/// minidom's builder wants a validated name; ours are static literals.
trait Attr {
    fn a(self, name: &str, value: &str) -> Self;
}

impl Attr for ElementBuilder {
    fn a(self, name: &str, value: &str) -> Self {
        self.attr(NcName::try_from(name).expect("a static attribute name"), value)
    }
}

fn jid(s: &str) -> Result<Jid, Error> {
    Jid::from_str(s).map_err(|e| Error::Xmpp(format!("bad jid {s}: {e}")))
}

/// `@local:domain` as `local@domain`.
fn jid_of(user: &str) -> Option<String> {
    let (local, domain) = user.strip_prefix('@')?.split_once(':')?;
    Some(format!("{local}@{domain}"))
}

/// `local@domain[/resource]` as `@local:domain`.
fn user_of(jid: &Jid) -> Option<String> {
    Some(format!("@{}:{}", jid.node()?, jid.domain()))
}

fn iq_from(iq: &Iq) -> Option<Jid> {
    match iq {
        Iq::Get { from, .. } | Iq::Set { from, .. } | Iq::Result { from, .. } | Iq::Error { from, .. } => from.clone(),
    }
}

fn item_payload(item: &Element) -> Option<Value> {
    serde_json::from_str(&item.get_child("pm", NS)?.text()).ok()
}

fn error_iq(to: Option<Jid>, from: Option<Jid>, id: String, condition: DefinedCondition) -> Iq {
    Iq::Error {
        from,
        to,
        id,
        error: StanzaError::new(ErrorType::Cancel, condition, "en", ""),
        payload: None,
    }
}

/// Keep the component session for `domain` up and pump stanzas both ways.
pub async fn run(
    bridge: Arc<Bridge>,
    mut rx: mpsc::UnboundedReceiver<Stanza>,
    addr: String,
    host: String,
    domain: String,
    secret: String,
) {
    loop {
        let mut component =
            match Component::new_plaintext(&domain, &secret, DnsConfig::addr(&addr), Timeouts::default())
                .await
            {
                Ok(c) => c,
                Err(e) => {
                    warn!(error = %e, "component connect failed; retrying");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }
            };
        info!(%domain, "component connected");
        // Prosody sends nothing to an idle component; a ping keeps the
        // stream inside its read timeout.
        let mut keepalive = tokio::time::interval(Duration::from_secs(60));
        keepalive.tick().await;
        loop {
            tokio::select! {
                _ = keepalive.tick() => {
                    let ping = Iq::Get {
                        from: Some(jid(&domain).expect("component domain")),
                        to: Some(jid(&host).expect("xmpp host")),
                        id: format!("ping{}", keys::now_ms()),
                        payload: Element::builder("ping", "urn:xmpp:ping").build(),
                    };
                    if let Err(e) = component.send_stanza(ping.into()).await {
                        warn!(error = %e, "keepalive failed");
                        break;
                    }
                }
                stanza = component.next() => {
                    let Some(stanza) = stanza else { break };
                    let w = wire(&stanza);
                    // Keepalive answers would drown a tailed log.
                    if !w.contains("id='ping") {
                        tap::log(Proto::Xmpp, Dir::In, &format!("component {domain}"), &w);
                    }
                    let bridge = bridge.clone();
                    tokio::spawn(async move { handle(bridge, stanza).await });
                }
                out = rx.recv() => {
                    let Some(stanza) = out else { return };
                    tap::log(Proto::Xmpp, Dir::Out, &format!("component {domain}"), &wire(&stanza));
                    if let Err(e) = component.send_stanza(stanza).await {
                        warn!(error = %e, "send failed");
                        break;
                    }
                }
            }
        }
        warn!("component stream ended; reconnecting");
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

async fn handle(bridge: Arc<Bridge>, stanza: Stanza) {
    match stanza {
        Stanza::Iq(iq @ (Iq::Result { .. } | Iq::Error { .. })) => {
            if !bridge.xmpp().answer(iq) {
                debug!("unmatched iq answer");
            }
        }
        Stanza::Iq(iq) => handle_iq(bridge, iq).await,
        Stanza::Message(message) => handle_message(bridge, message).await,
        Stanza::Presence(_) => {}
    }
}

async fn handle_iq(bridge: Arc<Bridge>, iq: Iq) {
    match iq {
        Iq::Get { from, to, id, payload } => {
            let reply = pep_read(&bridge, to.as_ref(), payload).await;
            let iq = match reply {
                Ok(payload) => Iq::Result { from: to, to: from, id, payload: Some(payload) },
                Err(condition) => error_iq(from, to, id, condition),
            };
            let Some(ours) = iq_from(&iq) else { return };
            if let Err(e) = bridge.xmpp().send(&ours, iq) {
                warn!(error = %e, "iq reply not sent");
            }
        }
        Iq::Set { from, to, id, .. } => {
            let Some(ours) = to.clone() else { return };
            let _ = bridge.xmpp().send(&ours, error_iq(from, to, id, DefinedCondition::ServiceUnavailable));
        }
        _ => {}
    }
}

/// A stanza as sent.
fn wire(stanza: &Stanza) -> String {
    let mut out = Vec::new();
    let _ = Element::from(stanza).write_to(&mut out);
    String::from_utf8_lossy(&out).into_owned()
}

/// Answer a PEP read of a foreign user from the side that owns them.
async fn pep_read(bridge: &Bridge, to: Option<&Jid>, payload: Element) -> Result<Element, DefinedCondition> {
    let user = to.and_then(user_of).ok_or(DefinedCondition::ItemNotFound)?;
    let items = payload
        .get_child("items", NS_PUBSUB)
        .filter(|_| payload.is("pubsub", NS_PUBSUB))
        .ok_or(DefinedCondition::ServiceUnavailable)?;
    let node = items.attr("node").unwrap_or_default().to_owned();
    let wanted: Vec<String> = items
        .children()
        .filter(|c| c.is("item", NS_PUBSUB))
        .filter_map(|c| c.attr("id").map(ToOwned::to_owned))
        .collect();
    let answer = |id: &str, json: Value| {
        Element::builder("pubsub", NS_PUBSUB)
            .append(
                Element::builder("items", NS_PUBSUB)
                    .a("node", node.as_str())
                    .append(
                        Element::builder("item", NS_PUBSUB)
                            .a("id", id)
                            .append(Element::builder("pm", NS).append(json.to_string()).build())
                            .build(),
                    )
                    .build(),
            )
            .build()
    };
    match node.as_str() {
        NODE_DIRECTORY => {
            let directory = bridge.directory(&user).await.map_err(|e| {
                warn!(%user, error = %e, "keys query failed");
                DefinedCondition::InternalServerError
            })?;
            debug!(%user, devices = directory.device_keys.len(), "directory served");
            let json = serde_json::to_value(&directory).map_err(|_| DefinedCondition::InternalServerError)?;
            Ok(answer("server", json))
        }
        NODE_KEYS => {
            // Hadron claims one thing: a KeyPackage of the user's one leaf,
            // from a named device or (no item named) from whichever has
            // one. The other side gives them out by device.
            let devices: Vec<String> = match wanted.first() {
                Some(device) => vec![device.clone()],
                None => bridge
                    .directory(&user)
                    .await
                    .map(|d| d.device_keys.into_keys().collect())
                    .unwrap_or_default(),
            };
            for device in &devices {
                let claimed = bridge.claim(&user, device, KEY_PACKAGE).await.map_err(|e| {
                    warn!(%user, %device, error = %e, "keys claim failed");
                    DefinedCondition::InternalServerError
                })?;
                if let Some((id, key)) = claimed {
                    let pool = KeyPool::of_claimed(&id, &key);
                    let json = serde_json::to_value(&pool).map_err(|_| DefinedCondition::InternalServerError)?;
                    return Ok(answer(device, json));
                }
            }
            let empty = serde_json::to_value(KeyPool::default()).map_err(|_| DefinedCondition::InternalServerError)?;
            Ok(answer(devices.first().map_or("server", String::as_str), empty))
        }
        _ => Err(DefinedCondition::ItemNotFound),
    }
}

const KEY_PACKAGE: &str = "org.matrix.experimental.fermion.v1.key_package";

/// An XMPP user's `<pm>` for a foreign user: one to-device message, routed.
async fn handle_message(bridge: Arc<Bridge>, message: Message) {
    let (Some(from), Some(to)) = (message.from.as_ref(), message.to.as_ref()) else { return };
    let Some(pm) = message.payloads.iter().find(|p| p.is("pm", NS)) else { return };
    let (Some(sender), Some(recipient)) = (user_of(from), user_of(to)) else { return };
    let (Some(ev_type), Ok(content)) = (pm.attr("type"), serde_json::from_str::<Value>(&pm.text())) else {
        warn!("malformed pm");
        return;
    };
    let mut per_device = Map::new();
    for device in pm.attr("device").unwrap_or("*").split(',') {
        per_device.insert(device.to_owned(), content.clone());
    }
    let message_id =
        message.id.as_ref().map(|i| i.0.clone()).unwrap_or_else(|| keys::now_ms().to_string());
    let messages = Map::from_iter([(recipient.clone(), Value::Object(per_device))]);
    bridge.deliver(&sender, ev_type, &message_id, &messages).await;
    debug!(%sender, %recipient, ev_type, to = domain_of(&recipient), "to-device relayed");
}

impl Xmpp {
    /// Hand an inbound IQ answer to whoever asked.
    pub fn answer(&self, iq: Iq) -> bool {
        let id = match &iq {
            Iq::Result { id, .. } | Iq::Error { id, .. } => id.clone(),
            _ => return false,
        };
        match self.waiters.lock().unwrap().remove(&id) {
            Some(waiter) => {
                let _ = waiter.send(iq);
                true
            }
            None => false,
        }
    }
}
