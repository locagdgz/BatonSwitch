//! What BatonSwitch has learned about the other computers: last address and MAC.
//!
//! A sleeping computer can't answer discovery, so its MAC (needed for
//! Wake-on-LAN) has to be remembered from when it was last awake. Stored
//! beside the config as `peers.toml`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::Config;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Peers {
    #[serde(default)]
    pub peers: BTreeMap<String, PeerRecord>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PeerRecord {
    pub addr: Option<String>,
    pub mac: Option<String>,
    /// Unix seconds.
    pub last_seen: u64,
}

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Peers {
    pub fn path() -> Result<PathBuf> {
        let cfg = Config::path()?;
        Ok(cfg.with_file_name("peers.toml"))
    }

    pub fn load() -> Peers {
        Self::path()
            .ok()
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path()?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    /// Record a sighting; returns true if anything changed worth saving.
    pub fn remember(&mut self, device: &str, addr: &str, mac: Option<&str>) -> bool {
        let rec = self.peers.entry(device.to_string()).or_default();
        let changed =
            rec.addr.as_deref() != Some(addr) || (mac.is_some() && rec.mac.as_deref() != mac);
        rec.addr = Some(addr.to_string());
        if let Some(m) = mac {
            rec.mac = Some(m.to_string());
        }
        rec.last_seen = now();
        changed
    }

    pub fn mac(&self, device: &str) -> Option<&str> {
        self.peers.get(device).and_then(|r| r.mac.as_deref())
    }
}
