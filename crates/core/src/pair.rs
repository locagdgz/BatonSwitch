//! Pairing with a 6-digit code.
//!
//! The host shows a code; the joiner types it. Both run SPAKE2 (a
//! password-authenticated key exchange) on the code, so a 6-digit code is
//! safe on the wire: an eavesdropper learns nothing to brute-force offline,
//! and the host allows 3 attempts per code, valid for 2 minutes. The host
//! then sends the network key plus its device and monitor lists, encrypted
//! with the SPAKE2 session key, so the joiner's config matches.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{ChaCha20Poly1305, Nonce};
use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use spake2::{Ed25519Group, Identity, Password, Spake2};

use crate::config::{self, is_auto_name, Device, MonitorConfig, Network};
use crate::net::{self, Server};
use crate::Config;

const IDENTITY: &[u8] = b"batonswitch-pair-v1";
const CODE_TTL: Duration = Duration::from_secs(120);
const MAX_ATTEMPTS: u32 = 3;

pub(crate) struct Offer {
    pub code: String,
    created: Instant,
    attempts: u32,
}

impl Offer {
    pub(crate) fn new() -> Offer {
        let code = format!("{:06}", rand::thread_rng().gen_range(0..1_000_000));
        Offer {
            code,
            created: Instant::now(),
            attempts: 0,
        }
    }

    pub(crate) fn expired(&self) -> bool {
        self.created.elapsed() > CODE_TTL || self.attempts >= MAX_ATTEMPTS
    }
}

#[derive(Serialize, Deserialize)]
struct Hello {
    t: String,
    /// Which device the joiner says it is, if it knows.
    #[serde(default)]
    device: String,
    msg: String,
    /// The joiner's own name and icon, for the host to replace an
    /// auto-generated "HDMI-1 上的电脑" with.
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    icon: Option<String>,
    /// The inputs the joiner knows it's on (monitor model, VCP code), from a
    /// config it detected itself while on screen.
    #[serde(default)]
    inputs: Vec<(String, u16)>,
}

#[derive(Serialize, Deserialize)]
struct HelloReply {
    ok: bool,
    #[serde(default)]
    msg: Option<String>,
    #[serde(default)]
    sealed: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Payload {
    key: String,
    port: u16,
    devices: Vec<Device>,
    monitors: Vec<MonitorConfig>,
    /// The host's own device id.
    #[serde(default)]
    host: Option<String>,
    /// Which device the host worked out the joiner is, if it could.
    #[serde(default)]
    you: Option<String>,
}

/// The outcome of joining: either done, or paired but this computer still
/// has to say which of `choices` it is (then call [`finish`]).
pub enum Joined {
    Done(Config),
    Choose { config: Config, choices: Vec<Device> },
}

pub(crate) fn is_pair_message(line: &str) -> bool {
    serde_json::from_str::<Hello>(line)
        .map(|h| h.t == "pair")
        .unwrap_or(false)
}

fn start(code: &str) -> (Spake2<Ed25519Group>, Vec<u8>) {
    Spake2::<Ed25519Group>::start_symmetric(
        &Password::new(code.as_bytes()),
        &Identity::new(IDENTITY),
    )
}

fn encrypt(key: &[u8], plain: &[u8]) -> Result<String> {
    let cipher = ChaCha20Poly1305::new_from_slice(key).map_err(|_| anyhow!("bad session key"))?;
    let mut n = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut n);
    let ct = cipher
        .encrypt(Nonce::from_slice(&n), plain)
        .map_err(|_| anyhow!("encrypt failed"))?;
    Ok(B64.encode([n.as_slice(), &ct].concat()))
}

fn decrypt(key: &[u8], sealed: &str) -> Result<Vec<u8>> {
    let raw = B64.decode(sealed)?;
    if raw.len() < 12 {
        bail!("short message");
    }
    let cipher = ChaCha20Poly1305::new_from_slice(key).map_err(|_| anyhow!("bad session key"))?;
    cipher
        .decrypt(Nonce::from_slice(&raw[..12]), &raw[12..])
        .map_err(|_| anyhow!("decrypt failed"))
}

/// Host side: answer one `pair` message from the TCP server.
pub(crate) fn host_handle(server: &Server, line: &str) -> String {
    let reply = host_reply(server, line).unwrap_or_else(|e| HelloReply {
        ok: false,
        msg: None,
        sealed: None,
        error: Some(format!("{e:#}")),
    });
    serde_json::to_string(&reply).unwrap_or_default()
}

fn host_reply(server: &Server, line: &str) -> Result<HelloReply> {
    let code = {
        let mut g = server.offer.lock().unwrap();
        let offer = g
            .as_mut()
            .context("this computer isn't offering a pairing code")?;
        if offer.expired() {
            *g = None;
            bail!("the pairing code expired; start pairing again");
        }
        offer.attempts += 1;
        offer.code.clone()
    };
    let hello: Hello = serde_json::from_str(line)?;
    let (state, out) = start(&code);
    let session = state
        .finish(&B64.decode(&hello.msg)?)
        .map_err(|e| anyhow!("key exchange failed: {e:?}"))?;

    let mut cfg = Config::load()?;
    let you = identify(&cfg, &hello);
    // Give an auto-named device the joiner's real name, here and in the
    // payload, so every computer calls it the same.
    if let (Some(id), Some(name)) = (&you, &hello.name) {
        if let Some(d) = cfg.devices.iter_mut().find(|d| &d.id == id && is_auto_name(&d.name)) {
            d.name = name.chars().take(40).collect();
            if let Some(icon) = hello.icon.as_deref().filter(|i| ["tower", "terminal", "laptop"].contains(i)) {
                d.icon = icon.into();
            }
            cfg.save()?;
        }
    }
    let payload = Payload {
        key: cfg.network.key.clone().context("no network key")?,
        port: cfg.network.port,
        devices: cfg.devices.clone(),
        monitors: cfg.monitors.clone(),
        host: Some(cfg.this_device.clone()),
        you,
    };
    let sealed = encrypt(&session, &serde_json::to_vec(&payload)?)?;
    Ok(HelloReply {
        ok: true,
        msg: Some(B64.encode(out)),
        sealed: Some(sealed),
        error: None,
    })
}

/// Host side: which of my devices is the joiner? By what it says, by the
/// input it knows it's on, or because it's the only one left.
fn identify(cfg: &Config, hello: &Hello) -> Option<String> {
    let known = |id: &str| id != cfg.this_device && cfg.devices.iter().any(|d| d.id == id);
    if known(&hello.device) {
        return Some(hello.device.clone());
    }
    if let Some(id) = cfg.device_on(&hello.inputs).filter(|id| known(id)) {
        return Some(id);
    }
    let mut others = cfg.devices.iter().filter(|d| d.id != cfg.this_device);
    match (others.next(), others.next()) {
        (Some(only), None) => Some(only.id.clone()),
        _ => None,
    }
}

/// Joiner side: find the computer showing a code, exchange keys, and write
/// the resulting config. `as_device` names this computer; without it, the
/// host works it out, or the caller asks the user (see [`Joined`]).
pub fn join(code: &str, as_device: Option<&str>, port: u16) -> Result<Joined> {
    let code: String = code.chars().filter(|c| c.is_ascii_digit()).collect();
    if code.len() != 6 {
        bail!("配对码是 6 位数字");
    }
    let host: SocketAddr = net::find_pairing_host(port, Duration::from_millis(1200))?
        .context("局域网里没有找到正在显示配对码的电脑")?;

    let existing = Config::load().ok();
    let (name, icon) = config::this_computer();
    let (state, out) = start(&code);
    let hello = Hello {
        t: "pair".into(),
        device: as_device.unwrap_or_default().to_string(),
        msg: B64.encode(out),
        name: Some(name),
        icon: Some(icon.into()),
        inputs: existing.as_ref().map(Config::own_inputs).unwrap_or_default(),
    };
    let line = net::send_line(
        host,
        &serde_json::to_string(&hello)?,
        Duration::from_secs(10),
    )?;
    let reply: HelloReply = serde_json::from_str(&line)?;
    if !reply.ok {
        bail!("{}", reply.error.unwrap_or_else(|| "配对被拒绝".into()));
    }
    let session = state
        .finish(&B64.decode(reply.msg.context("missing key exchange")?)?)
        .map_err(|e| anyhow!("key exchange failed: {e:?}"))?;
    let plain = decrypt(&session, &reply.sealed.context("missing payload")?)
        .map_err(|_| anyhow!("配对码不对"))?;
    let payload: Payload = serde_json::from_slice(&plain)?;

    let has = |id: &str| payload.devices.iter().any(|d| d.id == id);
    if let Some(id) = as_device.filter(|id| !has(id)) {
        let ids: Vec<_> = payload.devices.iter().map(|d| d.id.as_str()).collect();
        bail!("对方的配置里没有设备 {id:?}（可选：{}）", ids.join(", "));
    }
    let this_device = as_device
        .map(str::to_string)
        .or_else(|| payload.you.clone().filter(|id| has(id)))
        // An older host that doesn't identify: keep what this config says.
        .or_else(|| existing.as_ref().map(|c| c.this_device.clone()).filter(|id| has(id) && Some(id) != payload.host.as_ref()));
    let cfg = Config {
        this_device: this_device.clone().unwrap_or_default(),
        devices: payload.devices.clone(),
        monitors: payload.monitors,
        network: Network {
            key: Some(payload.key),
            port: payload.port,
            wake: existing.as_ref().map(|c| c.network.wake).unwrap_or(true),
        },
    };
    if this_device.is_none() {
        let choices = payload
            .devices
            .into_iter()
            .filter(|d| Some(&d.id) != payload.host.as_ref())
            .collect();
        return Ok(Joined::Choose { config: cfg, choices });
    }
    cfg.save()?;
    Ok(Joined::Done(cfg))
}

/// After [`Joined::Choose`]: this computer is `device`.
pub fn finish(mut cfg: Config, device: &str) -> Result<Config> {
    if !cfg.devices.iter().any(|d| d.id == device) {
        bail!("没有设备 {device:?}");
    }
    cfg.this_device = device.to_string();
    cfg.save()?;
    Ok(cfg)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_code_agrees_and_wrong_code_fails_to_decrypt() {
        let (a, ma) = start("482913");
        let (b, mb) = start("482913");
        let ka = a.finish(&mb).unwrap();
        let kb = b.finish(&ma).unwrap();
        let sealed = encrypt(&ka, b"secret").unwrap();
        assert_eq!(decrypt(&kb, &sealed).unwrap(), b"secret");

        let (c, mc) = start("482913");
        let (d, md) = start("000000");
        let kc = c.finish(&md).unwrap();
        let kd = d.finish(&mc).unwrap();
        let sealed = encrypt(&kc, b"secret").unwrap();
        assert!(decrypt(&kd, &sealed).is_err());
    }

    #[test]
    fn codes_are_six_digits() {
        for _ in 0..50 {
            let o = Offer::new();
            assert_eq!(o.code.len(), 6);
            assert!(o.code.chars().all(|c| c.is_ascii_digit()));
        }
    }
}
