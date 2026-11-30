//! The user's setup: which computers exist, which one this is, and which
//! input code each computer uses on each monitor.
//!
//! Stored as TOML at `~/.config/batonswitch/config.toml` (platform equivalent on
//! macOS and Windows). Example:
//!
//! ```toml
//! this_device = "ubuntu"
//!
//! [[devices]]
//! id = "win"
//! name = "Windows 主机"
//! icon = "tower"
//! shortcut = "1"
//!
//! [[monitors]]
//! name = "Redmi A27Q"
//! match = "P27QBB-RA"
//! inputs = { ubuntu = 0x0F, mac = 0x10, win = 0x11 }
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Id of the device this copy of BatonSwitch runs on.
    pub this_device: String,
    #[serde(default)]
    pub devices: Vec<Device>,
    #[serde(default)]
    pub monitors: Vec<MonitorConfig>,
    #[serde(default)]
    pub network: Network,
}

/// LAN relay settings. Without a key, BatonSwitch only switches locally.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Network {
    /// Shared secret (base64, 32 bytes) every paired device holds; set by
    /// `batonswitch pair`. Requests not signed with it are ignored.
    #[serde(default)]
    pub key: Option<String>,
    /// TCP port for relay requests; discovery uses `port + 1` over UDP.
    #[serde(default = "default_port")]
    pub port: u16,
    /// Send Wake-on-LAN to a sleeping computer before switching to it.
    #[serde(default = "default_true")]
    pub wake: bool,
}

impl Default for Network {
    fn default() -> Self {
        Network {
            key: None,
            port: default_port(),
            wake: true,
        }
    }
}

pub const DEFAULT_PORT: u16 = 47820;

fn default_port() -> u16 {
    DEFAULT_PORT
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// One of `tower`, `terminal`, `laptop`; picks the icon in the panel.
    #[serde(default = "default_icon")]
    pub icon: String,
    /// Digit used in the Ctrl+Alt+<digit> shortcut.
    #[serde(default)]
    pub shortcut: Option<String>,
    /// Port label shown beside the name ("HDMI", "Type-C"). Monitors often
    /// report USB-C as a second DisplayPort, so this is the user's word.
    #[serde(default)]
    pub port: Option<String>,
}

fn default_icon() -> String {
    "tower".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorConfig {
    /// Display name shown in the panel.
    pub name: String,
    /// Matched (case-insensitively, as a substring) against the monitor's
    /// EDID model name, serial number or backend id.
    #[serde(rename = "match")]
    pub match_: String,
    /// Device id -> VCP 0x60 input code.
    pub inputs: BTreeMap<String, u16>,
}

impl Config {
    /// `$BATONSWITCH_CONFIG` if set (handy for running two "computers" on one
    /// machine), else the platform config dir.
    pub fn path() -> Result<PathBuf> {
        if let Some(p) = std::env::var_os("BATONSWITCH_CONFIG") {
            return Ok(PathBuf::from(p));
        }
        let base = dirs::config_dir().context("no config directory on this system")?;
        let dir = base.join("batonswitch");
        // Early builds used a folder called `baton`. Move it once so the
        // config, pairing key and known peers carry over.
        let old = base.join("baton");
        if !dir.exists() && old.join("config.toml").is_file() && fs::rename(&old, &dir).is_err() {
            return Ok(old.join("config.toml"));
        }
        Ok(dir.join("config.toml"))
    }

    /// The relay port, also on a computer that has no config yet.
    pub fn port() -> u16 {
        Self::load().map(|c| c.network.port).unwrap_or(DEFAULT_PORT)
    }

    pub fn load() -> Result<Self> {
        let path = Self::path()?;
        let text = fs::read_to_string(&path).with_context(|| {
            format!(
                "cannot read {} (run `batonswitch init` to create it)",
                path.display()
            )
        })?;
        let cfg: Config = toml::from_str(&text)
            .with_context(|| format!("invalid config in {}", path.display()))?;
        cfg.validate()?;
        Ok(cfg)
    }

    pub fn save(&self) -> Result<PathBuf> {
        self.validate()?;
        let path = Self::path()?;
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&path, self.to_toml()?)?;
        #[cfg(unix)]
        {
            // The file holds the network key.
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(path)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn validate(&self) -> Result<()> {
        if self.device(&self.this_device).is_none() {
            bail!(
                "this_device = {:?} is not listed under [[devices]]",
                self.this_device
            );
        }
        for m in &self.monitors {
            for id in m.inputs.keys() {
                if self.device(id).is_none() {
                    bail!(
                        "monitor {:?} maps input for unknown device {:?}",
                        m.name,
                        id
                    );
                }
            }
        }
        Ok(())
    }

    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }

    /// Resolve what the user typed (id, name, or shortcut digit) to a device.
    pub fn find_device(&self, query: &str) -> Option<&Device> {
        let q = query.to_lowercase();
        self.devices
            .iter()
            .find(|d| d.id.to_lowercase() == q)
            .or_else(|| {
                self.devices
                    .iter()
                    .find(|d| d.shortcut.as_deref() == Some(query))
            })
            .or_else(|| self.devices.iter().find(|d| d.name.to_lowercase() == q))
            .or_else(|| {
                self.devices
                    .iter()
                    .find(|d| d.name.to_lowercase().contains(&q))
            })
    }
}
