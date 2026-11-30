//! Switching from any computer, not just the one on screen.
//!
//! 1. If the target is asleep and its MAC is known, wake it and wait until
//!    it answers discovery (so the monitor doesn't land on "no signal").
//! 2. If this computer is on screen, switch over DDC/CI directly.
//! 3. Otherwise ask the computer that is on screen to do it.

use std::time::{Duration, Instant};

use anyhow::{bail, Result};

use crate::net::{self, Key, Peer};
use crate::peers::Peers;
use crate::{Config, NotOnScreen, SwitchOutcome};

const PROBE: Duration = Duration::from_millis(700);
const WAKE_TIMEOUT: Duration = Duration::from_secs(40);

#[derive(Debug, Clone)]
pub enum Progress {
    Waking(String),
    Awake(String, Duration),
    Relaying(String),
}

#[derive(Debug, Clone)]
pub enum Route {
    Local(Vec<SwitchOutcome>),
    Relayed { via: String },
}

pub fn switch_anywhere(cfg: &Config, target: &str, progress: &dyn Fn(Progress)) -> Result<Route> {
    if cfg.device(target).is_none() {
        bail!("unknown device {target:?}");
    }
    let networked = Key::from_config(cfg).is_some();
    let mut peers: Option<Vec<Peer>> = None;

    if networked && target != cfg.this_device {
        let found = net::discover(cfg, PROBE).unwrap_or_default();
        let online = found.iter().any(|p| p.device == target);
        peers = Some(found);
        if !online && cfg.network.wake {
            if let Some(mac) = Peers::load().mac(target).map(str::to_string) {
                progress(Progress::Waking(target.to_string()));
                let started = Instant::now();
                if let Some(found) = wake_and_wait(cfg, target, &mac)? {
                    progress(Progress::Awake(target.to_string(), started.elapsed()));
                    peers = Some(found);
                }
            }
        }
    }

    match crate::switch(cfg, target) {
        Ok(out) => return Ok(Route::Local(out)),
        Err(e) if e.downcast_ref::<NotOnScreen>().is_some() && networked => {}
        Err(e) => return Err(e),
    }

    let peers = match peers {
        Some(p) => p,
        None => net::discover(cfg, PROBE)?,
    };
    // The one that says it's on screen first, then anyone else (an older
    // answer may be stale).
    let mut order: Vec<&Peer> = peers.iter().filter(|p| p.on_screen).collect();
    order.extend(peers.iter().filter(|p| !p.on_screen));
    if order.is_empty() {
        bail!("这台电脑不在屏幕上，局域网里也没有找到其他在线的 BatonSwitch");
    }
    let mut last = None;
    for p in order {
        progress(Progress::Relaying(p.device.clone()));
        match net::switch_request(cfg, p.addr, target) {
            Ok(r) if r.ok => {
                return Ok(Route::Relayed {
                    via: p.device.clone(),
                })
            }
            Ok(r) if r.code.as_deref() == Some("cancelled") => bail!("{} 上取消了切换", p.device),
            Ok(r) => last = Some(r.message.unwrap_or_else(|| "refused".into())),
            Err(e) => last = Some(format!("{e:#}")),
        }
    }
    bail!("没有一台电脑能切换屏幕：{}", last.unwrap_or_default())
}

/// Send magic packets until the target answers discovery, or give up.
fn wake_and_wait(cfg: &Config, target: &str, mac: &str) -> Result<Option<Vec<Peer>>> {
    let deadline = Instant::now() + WAKE_TIMEOUT;
    let mut last_packet = Instant::now() - Duration::from_secs(60);
    while Instant::now() < deadline {
        if last_packet.elapsed() >= Duration::from_secs(4) {
            net::wake(mac)?;
            last_packet = Instant::now();
        }
        let found = net::discover(cfg, Duration::from_millis(900)).unwrap_or_default();
        if found.iter().any(|p| p.device == target) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}
