use crate::identity::{hex_encode, parse_hex_32};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const TRUST_FILE: &str = "trusted_peers.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub fingerprint: String,
    pub name: String,
    pub added_unix: u64,
}

#[derive(Clone)]
pub struct TrustStore {
    path: PathBuf,
    peers: Arc<Mutex<BTreeMap<String, TrustedPeer>>>,
}

impl TrustStore {
    pub fn load(config_dir: &Path) -> Result<Self> {
        let path = config_dir.join(TRUST_FILE);
        let peers = if path.exists() {
            let raw = fs::read(&path).with_context(|| format!("read {}", path.display()))?;
            serde_json::from_slice(&raw).with_context(|| format!("parse {}", path.display()))?
        } else {
            BTreeMap::new()
        };
        Ok(Self {
            path,
            peers: Arc::new(Mutex::new(peers)),
        })
    }

    pub fn is_trusted(&self, fp: &[u8; 32]) -> bool {
        let key = hex_encode(fp);
        self.peers.lock().unwrap().contains_key(&key)
    }

    pub fn trust(&self, fp_hex: &str, name: &str) -> Result<TrustedPeer> {
        let normalized = hex_encode(&parse_hex_32(fp_hex)?);
        let entry = TrustedPeer {
            fingerprint: normalized.clone(),
            name: name.to_string(),
            added_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
        };
        let mut map = self.peers.lock().unwrap();
        map.insert(normalized, entry.clone());
        self.save_locked(&map)?;
        Ok(entry)
    }

    pub fn untrust(&self, fp_hex: &str) -> Result<bool> {
        let normalized = hex_encode(&parse_hex_32(fp_hex)?);
        let mut map = self.peers.lock().unwrap();
        let removed = map.remove(&normalized).is_some();
        if removed {
            self.save_locked(&map)?;
        }
        Ok(removed)
    }

    pub fn list(&self) -> Vec<TrustedPeer> {
        self.peers.lock().unwrap().values().cloned().collect()
    }

    fn save_locked(&self, map: &BTreeMap<String, TrustedPeer>) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let data = serde_json::to_vec_pretty(map)?;
        fs::write(&tmp, data).with_context(|| format!("write {}", tmp.display()))?;
        if self.path.exists() {
            let _ = fs::remove_file(&self.path);
        }
        fs::rename(&tmp, &self.path).with_context(|| format!("rename {}", self.path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_store_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rlsend-trust-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let fp = [0x42u8; 32];
        let fp_hex = hex_encode(&fp);

        let store = TrustStore::load(&dir).unwrap();
        assert!(!store.is_trusted(&fp));
        store.trust(&fp_hex.to_uppercase(), "laptop").unwrap();
        assert!(store.is_trusted(&fp));

        let reloaded = TrustStore::load(&dir).unwrap();
        assert!(reloaded.is_trusted(&fp));
        assert_eq!(reloaded.list()[0].name, "laptop");
        assert!(reloaded.untrust(&fp_hex).unwrap());
        assert!(!reloaded.is_trusted(&fp));

        let _ = fs::remove_dir_all(&dir);
    }
}
