//! The folder side: a shared directory laid out as the SDK's filesystem
//! transport expects (`FS.md`). Nothing listens on a folder, so this side
//! polls: it fills in the homeserver's users under their folders, keeps
//! their one-time-key files topped up from the homeserver, and forwards
//! letters left for them.

use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tracing::{debug, info, warn};

use crate::{
    Bridge,
    keys::{Directory, KeyPool},
};

/// The fallback poll; a watcher on the folder does the waking.
const POLL: Duration = Duration::from_secs(10);
const SETTLE: Duration = Duration::from_millis(50);
/// How often a homeserver user's directory is re-read from the homeserver.
const REFRESH: Duration = Duration::from_secs(15);
/// One-time key files kept ready per homeserver device.
const OTK_TARGET: usize = 3;

pub struct Folder {
    root: PathBuf,
    /// Last inbox file forwarded, per homeserver user; persisted.
    cursors: Mutex<HashMap<String, String>>,
    cursor_file: PathBuf,
    /// What we last wrote for a homeserver user, and when we last looked.
    published: Mutex<HashMap<String, (Instant, Value)>>,
}

/// A to-device message as it sits in an inbox (the SDK's `Letter`).
#[derive(Debug, Serialize, Deserialize)]
pub struct Letter {
    pub sender: String,
    #[serde(rename = "type")]
    pub event_type: String,
    /// Target device ids joined by commas, or `*`.
    pub device: String,
    pub content: Value,
}

#[derive(Serialize, Deserialize)]
struct OneTimeKey {
    id: String,
    key: Value,
}

/// `users/alice@fs.localhost` for `@alice:fs.localhost`.
fn user_dir(root: &Path, user: &str) -> Option<PathBuf> {
    let (local, domain) = user.strip_prefix('@')?.split_once(':')?;
    Some(root.join("users").join(format!("{local}@{domain}")))
}

/// `@alice:fs.localhost` for a folder named `alice@fs.localhost`.
fn user_of(folder: &str) -> Option<String> {
    let (local, domain) = folder.split_once('@')?;
    Some(format!("@{local}:{domain}"))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

/// Write the whole file, then rename it into place.
fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension(format!("tmp-{}", rand::random::<u32>()));
    fs::write(&tmp, serde_json::to_vec(value)?)?;
    fs::rename(tmp, path)
}

/// The names of `dir`'s `.json` files, sorted, skipping temporaries.
fn json_names(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new() };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".json") && !n.starts_with('.'))
        .collect();
    names.sort();
    names
}

fn now_ms() -> u128 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or_default()
}

impl Folder {
    pub fn new(root: PathBuf, data: &Path) -> Folder {
        let cursor_file = data.join("folder-cursors.json");
        let cursors = read_json(&cursor_file).unwrap_or_default();
        Folder { root, cursors: Mutex::new(cursors), cursor_file, published: Mutex::new(HashMap::new()) }
    }

    /// Every device's directory item of a folder user, merged.
    pub fn directory(&self, user: &str) -> Directory {
        let mut directory = Directory::default();
        let Some(dir) = user_dir(&self.root, user) else { return directory };
        for entry in fs::read_dir(dir.join("devices")).into_iter().flatten().flatten() {
            if let Some(item) = read_json::<Directory>(&entry.path().join("directory.json")) {
                directory.merge(item);
            }
        }
        directory
    }

    /// Take a one-time key file of `algorithm` (rename first, so a racing
    /// claimer gets the next one), else the fallback key.
    pub fn claim(&self, user: &str, device: &str, algorithm: &str) -> Option<(String, Value)> {
        let device_dir = user_dir(&self.root, user)?.join("devices").join(device);
        let otk = device_dir.join("otk");
        for name in json_names(&otk) {
            let claimed = otk.join(format!(".claim-{}-{name}", rand::random::<u32>()));
            if fs::rename(otk.join(&name), &claimed).is_err() {
                continue;
            }
            let key = read_json::<OneTimeKey>(&claimed);
            let _ = fs::remove_file(&claimed);
            if let Some(k) = key
                && k.id.split(':').next() == Some(algorithm)
            {
                return Some((k.id, k.key));
            }
        }
        let pool = read_json::<KeyPool>(&device_dir.join("fallback.json"))?;
        pool.claim(algorithm).map(|(id, key)| (id.clone(), key.clone()))
    }

    /// Leave a homeserver user's to-device message in each folder user's inbox.
    pub fn deliver(&self, bridge: &Bridge, sender: &str, ev_type: &str, messages: &Map<String, Value>) {
        for (user, devices) in messages {
            if !user.ends_with(&format!(":{}", bridge.server_name)) {
                continue;
            }
            let Some(inbox) = user_dir(&self.root, user).map(|d| d.join("inbox")) else { continue };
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
                let name = format!("{:013}-{:08x}.json", now_ms(), rand::random::<u32>());
                if let Err(e) = write_json(&inbox.join(name), &letter) {
                    warn!(%user, error = %e, "letter not written");
                }
            }
        }
    }

    /// The homeserver users the folder knows: every `users/*@<peer>` folder
    /// (the SDK creates one the first time it asks for a user's keys).
    fn peer_users(&self, bridge: &Bridge) -> Vec<String> {
        let suffix = format!("@{}", bridge.peer_name);
        fs::read_dir(self.root.join("users"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.ends_with(&suffix))
            .filter_map(|n| user_of(&n))
            .collect()
    }

    /// Write `user`'s directory from the homeserver as one item under a
    /// `server` device, when it changed; keep each device's one-time keys
    /// topped up.
    async fn publish(&self, bridge: &Bridge, user: &str) {
        let due = self
            .published
            .lock()
            .unwrap()
            .get(user)
            .is_none_or(|(at, _)| at.elapsed() >= REFRESH);
        let Some(dir) = user_dir(&self.root, user) else { return };
        if due {
            let directory = match bridge.directory_of(user).await {
                Ok(d) => d,
                Err(e) => {
                    warn!(%user, error = %e, "homeserver directory not read");
                    return;
                }
            };
            let compare = json!({
                "device_keys": directory.device_keys,
                "master_key": directory.master_key,
                "self_signing_key": directory.self_signing_key,
            });
            let changed = self
                .published
                .lock()
                .unwrap()
                .get(user)
                .is_none_or(|(_, last)| *last != compare);
            if changed {
                if let Err(e) = write_json(&dir.join("devices").join("server").join("directory.json"), &directory) {
                    warn!(%user, error = %e, "directory not written");
                }
                info!(%user, devices = directory.device_keys.len(), "directory published");
            }
            self.published.lock().unwrap().insert(user.to_owned(), (Instant::now(), compare));
        }
        let devices: Vec<String> = read_json::<Directory>(&dir.join("devices").join("server").join("directory.json"))
            .map(|d| d.device_keys.into_keys().collect())
            .unwrap_or_default();
        for device in devices {
            let otk = dir.join("devices").join(&device).join("otk");
            let _ = fs::create_dir_all(&otk);
            let mut have = json_names(&otk).len();
            while have < OTK_TARGET {
                let pool = match bridge.claim(user, &device).await {
                    Ok(pool) => pool,
                    Err(e) => {
                        warn!(%user, %device, error = %e, "claim failed");
                        break;
                    }
                };
                let Some((id, key)) = pool.fallback_keys.iter().next() else { break };
                let file = otk.join(format!("{:08x}.json", rand::random::<u32>()));
                if let Err(e) = write_json(&file, &OneTimeKey { id: id.clone(), key: key.clone() }) {
                    warn!(error = %e, "one-time key not written");
                    break;
                }
                have += 1;
            }
        }
    }

    /// Forward the letters left for `user` since the last poll.
    async fn forward(&self, bridge: &Bridge, user: &str) {
        let Some(inbox) = user_dir(&self.root, user).map(|d| d.join("inbox")) else { return };
        let names = json_names(&inbox);
        let known = self.cursors.lock().unwrap().get(user).cloned();
        // First sight of this user: history before now is not for us, and an
        // empty inbox is remembered as an empty cursor.
        let mut cursor = known.clone().unwrap_or_else(|| names.last().cloned().unwrap_or_default());
        let mut moved = known.is_none();
        for name in names {
            if name <= cursor {
                continue;
            }
            cursor = name.clone();
            moved = true;
            let Some(letter) = read_json::<Letter>(&inbox.join(&name)) else { continue };
            let mut devices = Map::new();
            for device in letter.device.split(',') {
                devices.insert(device.to_owned(), letter.content.clone());
            }
            let messages = json!({ user: devices });
            debug!(%user, from = %letter.sender, ev_type = %letter.event_type, "letter forwarded");
            if let Err(e) = bridge.send_to_device(&letter.sender, &letter.event_type, &name, messages).await {
                warn!(%user, error = %e, "letter not delivered to the homeserver");
            }
        }
        if moved {
            let snapshot = {
                let mut cursors = self.cursors.lock().unwrap();
                cursors.insert(user.to_owned(), cursor);
                cursors.clone()
            };
            if let Err(e) = write_json(&self.cursor_file, &snapshot) {
                warn!(error = %e, "cursors not saved");
            }
        }
    }
}

/// Poll the folder for as long as the bridge runs.
pub async fn run(bridge: Arc<Bridge>) {
    let crate::Side::Folder(folder) = &bridge.side else { return };
    let _ = fs::create_dir_all(folder.root.join("users"));
    let (wake, mut woken) = tokio::sync::mpsc::unbounded_channel::<()>();
    let _watcher = {
        use notify::{RecursiveMode, Watcher};
        let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok() {
                let _ = wake.send(());
            }
        })
        .expect("a filesystem watcher");
        watcher.watch(&folder.root, RecursiveMode::Recursive).expect("watch the folder");
        watcher
    };
    info!(root = %folder.root.display(), "folder side watching");
    loop {
        for user in folder.peer_users(&bridge) {
            folder.publish(&bridge, &user).await;
            folder.forward(&bridge, &user).await;
        }
        // A change, or the fallback poll; then let the burst settle.
        let _ = tokio::time::timeout(POLL, woken.recv()).await;
        tokio::time::sleep(SETTLE).await;
        while woken.try_recv().is_ok() {}
    }
}
