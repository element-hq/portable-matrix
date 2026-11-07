//! The key material formats both sides speak: the SDK's PEP items (one
//! directory item and one key-pool item per device, merged on read as
//! `matrix-sdk`'s XMPP transport does) and the federation JSON they map to.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// The SDK's payload namespace and PEP nodes.
pub const NS: &str = "urn:xmpp:portable-matrix:0";
pub const NODE_DIRECTORY: &str = "urn:xmpp:portable-matrix:0:directory";
pub const NODE_KEYS: &str = "urn:xmpp:portable-matrix:0:keys";

/// One device's published view of its user's keys; readers merge them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Directory {
    #[serde(default)]
    pub ts: u64,
    #[serde(default)]
    pub device_keys: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub master_key: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub self_signing_key: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_signing_key: Option<Value>,
}

impl Directory {
    /// Device keys additively (signatures unioned), cross-signing keys from
    /// the newest item.
    pub fn merge(&mut self, other: Directory) {
        for (device, keys) in other.device_keys {
            match self.device_keys.get_mut(&device) {
                Some(mine) => merge_signatures(mine, &keys),
                None => {
                    self.device_keys.insert(device, keys);
                }
            }
        }
        if other.ts >= self.ts && other.master_key.is_some() {
            self.ts = other.ts;
            self.master_key = other.master_key;
            self.self_signing_key = other.self_signing_key;
            self.user_signing_key = other.user_signing_key;
        }
    }

    /// From a federation `/user/keys/query` answer, for one user.
    pub fn from_query(user: &str, answer: &Value) -> Directory {
        let devices = answer["device_keys"][user].as_object().cloned().unwrap_or_default();
        Directory {
            ts: now_ms(),
            device_keys: devices.into_iter().collect(),
            master_key: answer["master_keys"].get(user).cloned(),
            self_signing_key: answer["self_signing_keys"].get(user).cloned(),
            user_signing_key: None,
        }
    }
}

/// Union `signed`'s `signatures` into `target`'s, keeping `target`'s keys.
fn merge_signatures(target: &mut Value, signed: &Value) {
    let Some(theirs) = signed.get("signatures").and_then(Value::as_object) else { return };
    let Some(target) = target.as_object_mut() else { return };
    let mine = target.entry("signatures").or_insert_with(|| Value::Object(Map::new()));
    let Some(mine) = mine.as_object_mut() else { return };
    for (user, by_key) in theirs {
        let slot = mine.entry(user.clone()).or_insert_with(|| Value::Object(Map::new()));
        if let (Some(slot), Some(by_key)) = (slot.as_object_mut(), by_key.as_object()) {
            for (k, v) in by_key {
                slot.entry(k.clone()).or_insert_with(|| v.clone());
            }
        }
    }
}

/// One device's one-time and fallback keys.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KeyPool {
    #[serde(default)]
    pub one_time_keys: BTreeMap<String, Value>,
    #[serde(default)]
    pub fallback_keys: BTreeMap<String, Value>,
}

impl KeyPool {
    /// What a claimer gets: the fallback key for the algorithm, else a
    /// one-time key (which nobody can consume, so claimers may share it).
    pub fn claim(&self, algorithm: &str) -> Option<(&String, &Value)> {
        self.fallback_keys
            .iter()
            .chain(self.one_time_keys.iter())
            .find(|(id, _)| id.split(':').next() == Some(algorithm))
    }

    /// A pool holding one key the homeserver handed out, as the fallback
    /// key so an unmodified client takes it.
    pub fn of_claimed(id: &str, key: &Value) -> KeyPool {
        KeyPool {
            one_time_keys: BTreeMap::new(),
            fallback_keys: BTreeMap::from([(id.to_owned(), key.clone())]),
        }
    }
}

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// A federation `/user/devices/{user}` body from a directory.
pub fn devices_response(user: &str, directory: &Directory) -> Value {
    let devices: Vec<Value> = directory
        .device_keys
        .iter()
        .map(|(id, keys)| json!({ "device_id": id, "keys": keys }))
        .collect();
    let mut out = json!({ "user_id": user, "stream_id": directory.ts, "devices": devices });
    if let Some(k) = &directory.master_key {
        out["master_key"] = k.clone();
    }
    if let Some(k) = &directory.self_signing_key {
        out["self_signing_key"] = k.clone();
    }
    out
}
