//! BatonSwitch core: config plus the operations the app and CLI share.

pub mod config;
pub mod ddc;
pub mod net;
pub mod pair;
pub mod peers;
pub mod relay;

use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use anyhow::{bail, Result};
use serde::Serialize;

pub use config::{Config, Device, MonitorConfig};
pub use ddc::{input_name, vcp, Monitor};

/// DDC/CI is a slow shared bus: one conversation at a time across the
/// panel, the relay server and shortcuts. The bus also caches the monitor
/// scan, which costs over a second (every I2C bus is probed for an EDID).
///
/// The cached monitors live on one dedicated thread and never leave it: on
/// Windows and macOS their handles (a physical-monitor HANDLE, an IOKit
/// service, NVAPI's reference-counted GPU) may not cross threads. Everyone
/// else sends that thread a job and waits for the answer.
pub struct Bus {
    scanned: Option<Instant>,
    monitors: Vec<Monitor>,
}

/// A scan with monitors stays good for a minute; an empty one (this
/// computer is off screen) is retried every couple of seconds so the
/// screen coming back is noticed quickly. Any DDC error forces a rescan.
const SCAN_TTL: Duration = Duration::from_secs(60);
const EMPTY_SCAN_TTL: Duration = Duration::from_secs(2);
/// Background checks (the relay's "am I on screen?") never pay for a scan
/// more often than this. Off screen, a scan costs over a second of kernel
/// time and finds nothing new, so retrying it every few seconds would keep
/// a core busy for no reason.
const BACKGROUND_SCAN_TTL: Duration = Duration::from_secs(30);

type Job = Box<dyn FnOnce(&mut Bus) + Send>;

fn worker() -> &'static Sender<Job> {
    static WORKER: OnceLock<Sender<Job>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("batonswitch-ddc".into())
            .spawn(move || {
                let mut bus = Bus {
                    scanned: None,
                    monitors: Vec::new(),
                };
                for job in rx {
                    job(&mut bus);
                }
            })
            .expect("spawn the DDC thread");
        tx
    })
}

/// Run `f` on the DDC thread with the bus, and wait for its result.
pub fn with_bus<T: Send + 'static>(f: impl FnOnce(&mut Bus) -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::sync_channel(1);
    worker()
        .send(Box::new(move |bus: &mut Bus| {
            let _ = tx.send(f(bus));
        }))
        .expect("the DDC thread is gone");
    rx.recv().expect("the DDC thread dropped a job")
}

impl Bus {
    /// Rescan if stale; returns true if it just scanned.
    /// Rescan if stale; returns true if it just scanned.
    fn ensure(&mut self, background: bool) -> bool {
        // A list that works is kept for background checks until a read
        // fails; only someone opening the panel refreshes it on a timer
        // (to notice a newly plugged monitor).
        let ttl = if background {
            if self.monitors.is_empty() {
                BACKGROUND_SCAN_TTL
            } else {
                Duration::MAX
            }
        } else if self.monitors.is_empty() {
            EMPTY_SCAN_TTL
        } else {
            SCAN_TTL
        };
        if self.scanned.is_some_and(|t| t.elapsed() < ttl) {
            return false;
        }
        self.monitors = Monitor::enumerate();
        self.scanned = Some(Instant::now());
        true
    }

    pub fn invalidate(&mut self) {
        self.scanned = None;
    }

    /// Run `op` on the cached monitors. If it hit a DDC error on a cached
    /// (not just scanned) list, rescan and run it once more. In the
    /// background, a failure only rescans when the last scan is old.
    fn run_as<T>(
        &mut self,
        background: bool,
        mut op: impl FnMut(&mut [Monitor]) -> (T, bool),
    ) -> T {
        let fresh = self.ensure(background);
        let (out, failed) = op(&mut self.monitors);
        let recent = self
            .scanned
            .is_some_and(|t| t.elapsed() < BACKGROUND_SCAN_TTL);
        if !failed || fresh || (background && recent) {
            return out;
        }
        self.invalidate();
        self.ensure(background);
        op(&mut self.monitors).0
    }

    fn run<T>(&mut self, op: impl FnMut(&mut [Monitor]) -> (T, bool)) -> T {
        self.run_as(false, op)
    }
}

fn config_for<'a>(cfg: &'a Config, m: &Monitor) -> Option<&'a MonitorConfig> {
    cfg.monitors.iter().find(|c| m.matches(&c.match_))
}

/// This computer can't reach any configured monitor over DDC/CI, which
/// means it isn't the one on screen. The relay asks a peer instead.
#[derive(Debug)]
pub struct NotOnScreen;

impl std::fmt::Display for NotOnScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "no configured monitor answered over DDC/CI from this computer \
             (it only works from the computer currently on screen)",
        )
    }
}

impl std::error::Error for NotOnScreen {}

/// One attached, DDC-reachable monitor, paired with its config entry if any.
pub struct Attached {
    pub monitor: Monitor,
    pub config: Option<MonitorConfig>,
}

impl Attached {
    pub fn name(&self) -> String {
        self.config
            .as_ref()
            .map(|c| c.name.clone())
            .unwrap_or_else(|| self.monitor.label())
    }
}

pub fn attached(cfg: Option<&Config>) -> Vec<Attached> {
    Monitor::enumerate()
        .into_iter()
        .map(|monitor| {
            let config = cfg.and_then(|c| {
                c.monitors
                    .iter()
                    .find(|m| monitor.matches(&m.match_))
                    .cloned()
            });
            Attached { monitor, config }
        })
        .collect()
}

#[derive(Debug, Clone, Serialize)]
pub struct MonitorStatus {
    pub name: String,
    pub backend_id: String,
    pub configured: bool,
    pub input: Option<u16>,
    /// Device id whose input is showing, when the code is mapped.
    pub showing: Option<String>,
    pub brightness: Option<u16>,
    pub volume: Option<u16>,
    pub error: Option<String>,
}

/// Read every reachable monitor. Errors are reported per monitor so one
/// sulking display doesn't hide the others.
pub fn status(cfg: &Config) -> Vec<MonitorStatus> {
    status_as(cfg, false)
}

/// The same read, without paying for a bus rescan (it backs off like the
/// background check): for drawing the panel the moment it opens.
pub fn status_cached(cfg: &Config) -> Vec<MonitorStatus> {
    status_as(cfg, true)
}

fn status_as(cfg: &Config, background: bool) -> Vec<MonitorStatus> {
    let cfg = cfg.clone();
    with_bus(move |bus| {
        bus.run_as(background, |monitors| {
            let cfg = &cfg;
            let mut failed = false;
            let out = monitors
                .iter_mut()
                .map(|m| {
                    let mc = config_for(cfg, m);
                    let input = m.input();
                    failed |= input.is_err() && mc.is_some();
                    let showing = match (&input, mc) {
                        (Ok(code), Some(mc)) => mc
                            .inputs
                            .iter()
                            .find(|(_, c)| **c == *code)
                            .map(|(id, _)| id.clone()),
                        _ => None,
                    };
                    let (brightness, volume) = if input.is_ok() {
                        (
                            m.get(vcp::BRIGHTNESS).ok().map(|v| v.0),
                            m.get(vcp::VOLUME).ok().map(|v| v.0),
                        )
                    } else {
                        (None, None)
                    };
                    MonitorStatus {
                        name: mc.map(|c| c.name.clone()).unwrap_or_else(|| m.label()),
                        backend_id: m.backend_id.clone(),
                        configured: mc.is_some(),
                        error: input.as_ref().err().map(|e| e.to_string()),
                        input: input.ok(),
                        showing,
                        brightness,
                        volume,
                    }
                })
                .collect();
            (out, failed)
        })
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct SwitchOutcome {
    pub monitor: String,
    pub code: u16,
    pub already: bool,
}

/// Point every configured monitor that has an input for `device_id` at it.
pub fn switch(cfg: &Config, device_id: &str) -> Result<Vec<SwitchOutcome>> {
    if cfg.device(device_id).is_none() {
        bail!("unknown device {device_id:?}");
    }
    let cfg = cfg.clone();
    let device_id = device_id.to_string();
    with_bus(move |b| {
        let (cfg, device_id) = (&cfg, device_id.as_str());
        let result = b.run(|monitors| {
            let mut out = Vec::new();
            let mut reachable = 0;
            for m in monitors.iter_mut() {
                let Some(mc) = config_for(cfg, m) else {
                    continue;
                };
                // Reading the input doubles as the "is this monitor talking to
                // us" check: off screen, the read fails.
                let Ok(current) = m.input() else { continue };
                reachable += 1;
                let Some(&code) = mc.inputs.get(device_id) else {
                    continue;
                };
                let already = current == code;
                if !already {
                    if let Err(e) = m.set_input(code) {
                        return (Err(e), true);
                    }
                }
                out.push(SwitchOutcome {
                    monitor: mc.name.clone(),
                    code,
                    already,
                });
            }
            if reachable == 0 {
                return (Err(NotOnScreen.into()), true);
            }
            if out.is_empty() {
                return (
                    Err(anyhow::anyhow!(
                        "no monitor has an input mapped for {device_id:?}"
                    )),
                    false,
                );
            }
            (Ok(out), false)
        });
        // A switch away means this computer is about to lose the bus.
        if result.as_ref().is_ok_and(|o| o.iter().any(|x| !x.already)) {
            b.invalidate();
        }
        result
    })
}

/// Set a continuous feature (brightness, volume) as a 0–100 percentage on
/// every configured monitor, scaled to each monitor's maximum.
pub fn set_percent(cfg: &Config, code: u8, percent: u16) -> Result<Vec<(String, u16)>> {
    let percent = percent.min(100);
    let cfg = cfg.clone();
    with_bus(move |bus| {
        bus.run(|monitors| {
            let cfg = &cfg;
            let mut out = Vec::new();
            for m in monitors.iter_mut() {
                let Some(mc) = config_for(cfg, m) else {
                    continue;
                };
                let max = match m.get(code) {
                    Ok((_, max)) => max,
                    Err(e) => return (Err(e), true),
                };
                let value = ((percent as u32 * max.max(1) as u32 + 50) / 100) as u16;
                if let Err(e) = m.set(code, value) {
                    return (Err(e), true);
                }
                out.push((mc.name.clone(), value));
            }
            if out.is_empty() {
                return (Err(NotOnScreen.into()), true);
            }
            (Ok(out), false)
        })
    })
}

/// Which device is on screen, as far as this computer can tell: `None`
/// when no configured monitor answers here.
pub fn showing_here(cfg: &Config) -> Option<String> {
    showing(cfg, false)
}

/// The same, for a periodic background check: reads only the input source
/// (one DDC transaction per monitor) and backs off when off screen.
pub fn showing_here_background(cfg: &Config) -> Option<String> {
    showing(cfg, true)
}

fn showing(cfg: &Config, background: bool) -> Option<String> {
    let cfg = cfg.clone();
    with_bus(move |bus| {
        bus.run_as(background, |monitors| {
            let mut failed = false;
            let mut found = None;
            for m in monitors.iter_mut() {
                let Some(mc) = config_for(&cfg, m) else {
                    continue;
                };
                match m.input() {
                    Ok(code) => {
                        if found.is_none() {
                            found = mc
                                .inputs
                                .iter()
                                .find(|(_, c)| **c == code)
                                .map(|(id, _)| id.clone());
                        }
                    }
                    Err(_) => failed = true,
                }
            }
            (found, failed)
        })
    })
}

/// MCCS input codes most monitors use, for when one won't list its own.
const COMMON_INPUTS: [u16; 4] = [0x0F, 0x10, 0x11, 0x12];

/// What detection saw, monitor by monitor, for the log when it finds
/// nothing usable.
pub fn detect_report() -> String {
    let all = attached(None);
    if all.is_empty() {
        return "no displays reachable over DDC/CI (built-in screens never are)".into();
    }
    all.into_iter()
        .map(|mut a| {
            let input = match a.monitor.input() {
                Ok(c) => format!("input {}", input_name(c)),
                Err(e) => format!("input unreadable ({e:#})"),
            };
            let caps = match a.monitor.capabilities() {
                Ok(c) => format!("inputs listed {:?}", ddc::parse_vcp_values(&c, vcp::INPUT_SOURCE)),
                Err(e) => format!("capabilities unreadable ({e:#})"),
            };
            format!("{} [{}]: {input}; {caps}", a.monitor.label(), a.monitor.backend_id)
        })
        .collect::<Vec<_>>()
        .join(" | ")
}

/// Build a starter config from the monitors attached right now: one device
/// per advertised input, named after the port, this computer on the active one.
pub fn detect_config() -> Result<Config> {
    let mut devices: Vec<Device> = Vec::new();
    let mut monitors = Vec::new();
    let mut this_device = None;

    for mut a in attached(None) {
        let current = a.monitor.input().ok();
        let mut codes = a.monitor.supported_inputs().unwrap_or_default();
        if codes.is_empty() {
            // The capabilities string is long and often fails to read (Apple
            // Silicon especially), or lists no inputs. If the monitor at
            // least says which input it's on, assume the usual ports.
            let Some(cur) = current else { continue };
            codes = COMMON_INPUTS.to_vec();
            if !codes.contains(&cur) {
                codes.push(cur);
            }
        }
        let mut inputs = std::collections::BTreeMap::new();
        for code in codes {
            let id = input_name(code).to_lowercase().replace(['-', ' '], "");
            if !devices.iter().any(|d| d.id == id) {
                devices.push(Device {
                    id: id.clone(),
                    name: config::auto_name(&input_name(code)),
                    icon: "tower".into(),
                    shortcut: Some((devices.len() + 1).to_string()),
                    port: Some(input_name(code)),
                });
            }
            if Some(code) == current && this_device.is_none() {
                this_device = Some(id.clone());
            }
            inputs.insert(id, code);
        }
        monitors.push(MonitorConfig {
            name: a.monitor.label(),
            match_: a
                .monitor
                .model
                .clone()
                .unwrap_or_else(|| a.monitor.backend_id.clone()),
            inputs,
        });
    }

    // The input being shown is this computer's: it's the one the monitor
    // answers. Name it after this computer.
    if let Some(d) = devices.iter_mut().find(|d| Some(&d.id) == this_device.as_ref()) {
        let (name, icon) = config::this_computer();
        d.name = name;
        d.icon = icon.into();
    }
    let Some(this_device) = this_device.or_else(|| devices.first().map(|d| d.id.clone())) else {
        bail!("no monitor with a switchable input answered over DDC/CI");
    };
    Ok(Config {
        this_device,
        devices,
        monitors,
        network: Default::default(),
    })
}
