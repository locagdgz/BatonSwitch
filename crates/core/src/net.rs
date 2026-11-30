//! LAN relay: discovery, signed requests, the relay server and Wake-on-LAN.
//!
//! Every paired computer holds the same 32-byte key. Requests and discovery
//! answers are HMAC-SHA256 signed with it, carry a timestamp and a nonce,
//! and are dropped if the signature, the clock window or the nonce is off,
//! so nothing else on the network can move your screen.
//!
//! Wire format: one JSON object per line. TCP on `network.port` for
//! requests and pairing; UDP on `network.port + 1` for discovery.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine;
use hmac::{Hmac, Mac};
use rand::RngCore;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::Sha256;

use crate::peers::{now, Peers};
use crate::{pair, Config};

type HmacSha256 = Hmac<Sha256>;

/// Requests older or newer than this are refused (clock skew allowance).
const MAX_SKEW_SECS: u64 = 30;
const MAX_LINE: usize = 64 * 1024;
/// A probe answered within this long of the last read reuses it (a single
/// discovery sends several copies: broadcast, each LAN, loopback).
const SCREEN_FRESH: Duration = Duration::from_secs(3);
const SCREEN_SAFETY_NET: Duration = Duration::from_secs(60);

// ---------------------------------------------------------------- keys

#[derive(Clone)]
pub struct Key(pub [u8; 32]);

impl Key {
    pub fn generate() -> Key {
        let mut k = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut k);
        Key(k)
    }

    pub fn from_config(cfg: &Config) -> Option<Key> {
        let text = cfg.network.key.as_deref()?;
        let bytes = B64.decode(text.trim()).ok()?;
        Some(Key(bytes.try_into().ok()?))
    }

    pub fn to_base64(&self) -> String {
        B64.encode(self.0)
    }

    fn sign(&self, body: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(&self.0).expect("any key length");
        mac.update(body.as_bytes());
        hex(&mac.finalize().into_bytes())
    }

    fn verify(&self, body: &str, sig: &str) -> bool {
        let Some(sig) = unhex(sig) else { return false };
        let mut mac = HmacSha256::new_from_slice(&self.0).expect("any key length");
        mac.update(body.as_bytes());
        mac.verify_slice(&sig).is_ok()
    }
}

pub fn nonce() -> String {
    let mut n = [0u8; 12];
    rand::thread_rng().fill_bytes(&mut n);
    hex(&n)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Decode hex from untrusted input. Works on bytes, never string slices:
/// slicing a str at a non-character boundary panics, and with
/// panic = "abort" a panic would take the whole app down.
fn unhex(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    if b.len() % 2 != 0 {
        return None;
    }
    let nib = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    b.chunks(2).map(|p| Some(nib(p[0])? << 4 | nib(p[1])?)).collect()
}

/// A signed message: the body is kept as the exact string that was signed.
#[derive(Serialize, Deserialize)]
struct Signed {
    body: String,
    sig: String,
}

fn seal<T: Serialize>(key: &Key, msg: &T) -> Result<String> {
    let body = serde_json::to_string(msg)?;
    let sig = key.sign(&body);
    Ok(serde_json::to_string(&Signed { body, sig })?)
}

fn open<T: DeserializeOwned>(key: &Key, text: &str) -> Result<T> {
    let s: Signed = serde_json::from_str(text).context("not a signed message")?;
    if !key.verify(&s.body, &s.sig) {
        bail!("bad signature (is this computer paired?)");
    }
    Ok(serde_json::from_str(&s.body)?)
}

// ------------------------------------------------------------ messages

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum Request {
    /// "Point the monitors at `target`." Only the computer on screen can.
    Switch {
        from: String,
        target: String,
        ts: u64,
        nonce: String,
    },
}

impl Request {
    fn stamp(&self) -> (u64, &str) {
        match self {
            Request::Switch { ts, nonce, .. } => (*ts, nonce),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub device: String,
    /// Machine-readable failure: `not_on_screen`, `cancelled`, `error`.
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Plain (unsigned) UDP probe.
#[derive(Serialize, Deserialize)]
struct Probe {
    t: String,
    nonce: String,
}

/// UDP answer. `signed` is a sealed [`Announce`]; a computer offering a
/// pairing code also says so in the clear so an unpaired one can find it.
#[derive(Serialize, Deserialize)]
struct Answer {
    t: String,
    port: u16,
    #[serde(default)]
    pairing: bool,
    #[serde(default)]
    signed: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Announce {
    device: String,
    port: u16,
    mac: Option<String>,
    on_screen: bool,
    showing: Option<String>,
    /// Echo of the probe's nonce, so an old answer can't be replayed.
    nonce: String,
}

/// A computer that answered discovery.
#[derive(Debug, Clone, Serialize)]
pub struct Peer {
    pub device: String,
    pub addr: SocketAddr,
    pub mac: Option<String>,
    pub on_screen: bool,
    pub showing: Option<String>,
}

// ----------------------------------------------------------- discovery

fn discovery_port(cfg: &Config) -> u16 {
    cfg.network.port.wrapping_add(1)
}

/// Broadcast a probe and collect signed answers for `wait`. Learned
/// addresses and MACs are saved to the peer cache.
pub fn discover(cfg: &Config, wait: Duration) -> Result<Vec<Peer>> {
    let key = Key::from_config(cfg).context("not paired yet (run `batonswitch pair`)")?;
    let (answers, _) = probe(cfg, wait)?;
    let mut peers = Vec::new();
    let mut cache = Peers::load();
    let mut dirty = false;
    for (from, ans, nonce) in answers {
        let Some(signed) = ans.signed else { continue };
        let Ok(a) = open::<Announce>(&key, &signed) else {
            continue;
        };
        if a.nonce != nonce || a.device == cfg.this_device {
            continue;
        }
        let addr = SocketAddr::new(from.ip(), a.port);
        let peer = Peer {
            device: a.device,
            addr,
            mac: a.mac,
            on_screen: a.on_screen,
            showing: a.showing,
        };
        match peers
            .iter_mut()
            .find(|p: &&mut Peer| p.device == peer.device)
        {
            Some(existing) if addr_rank(&peer.addr) < addr_rank(&existing.addr) => {
                let mac = existing.mac.take();
                *existing = Peer {
                    mac: peer.mac.clone().or(mac),
                    ..peer
                };
            }
            Some(existing) => {
                if existing.mac.is_none() {
                    existing.mac = peer.mac;
                }
            }
            None => peers.push(peer),
        }
    }
    for p in &peers {
        // Loopback only means "same host" (testing); never cache it over a LAN address.
        if !p.addr.ip().is_loopback()
            || cache
                .peers
                .get(&p.device)
                .and_then(|r| r.addr.as_ref())
                .is_none()
        {
            dirty |= cache.remember(&p.device, &p.addr.to_string(), p.mac.as_deref());
        }
    }
    if dirty {
        let _ = cache.save();
    }
    Ok(peers)
}

/// Find a computer that is offering a pairing code right now.
pub fn find_pairing_host(cfg_port: u16, wait: Duration) -> Result<Option<SocketAddr>> {
    let probe_cfg = Config {
        this_device: String::new(),
        devices: vec![],
        monitors: vec![],
        network: crate::config::Network {
            key: None,
            port: cfg_port,
            wake: false,
        },
    };
    let (answers, _) = probe(&probe_cfg, wait)?;
    Ok(answers
        .into_iter()
        .find(|(_, a, _)| a.pairing)
        .map(|(from, a, _)| SocketAddr::new(from.ip(), a.port)))
}

#[allow(clippy::type_complexity)]
fn probe(cfg: &Config, wait: Duration) -> Result<(Vec<(SocketAddr, Answer, String)>, String)> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_broadcast(true)?;
    let n = nonce();
    let msg = serde_json::to_vec(&Probe {
        t: "discover".into(),
        nonce: n.clone(),
    })?;
    let port = discovery_port(cfg);
    // Each LAN's own broadcast address as well as the generic one: a proxy
    // in TUN mode (Clash/Mihomo) can route 255.255.255.255 into its tunnel.
    // Loopback reaches a second instance on this host.
    for ip in broadcast_targets() {
        let _ = sock.send_to(&msg, (ip, port));
    }
    let _ = sock.send_to(&msg, (Ipv4Addr::LOCALHOST, port));

    let deadline = Instant::now() + wait;
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            break;
        }
        sock.set_read_timeout(Some(left))?;
        match sock.recv_from(&mut buf) {
            Ok((len, from)) => {
                if let Ok(a) = serde_json::from_slice::<Answer>(&buf[..len]) {
                    if a.t == "here" {
                        out.push((from, a, n.clone()));
                    }
                }
            }
            Err(_) => break,
        }
    }
    Ok((out, n))
}

// -------------------------------------------------------------- client

pub fn request(cfg: &Config, addr: SocketAddr, req: &Request) -> Result<Reply> {
    let key = Key::from_config(cfg).context("not paired yet (run `batonswitch pair`)")?;
    let line = send_line(addr, &seal(&key, req)?, Duration::from_secs(15))?;
    open(&key, &line)
}

pub fn switch_request(cfg: &Config, addr: SocketAddr, target: &str) -> Result<Reply> {
    request(
        cfg,
        addr,
        &Request::Switch {
            from: cfg.this_device.clone(),
            target: target.to_string(),
            ts: now(),
            nonce: nonce(),
        },
    )
}

/// Send one line, read one line back.
pub(crate) fn send_line(addr: SocketAddr, line: &str, read_timeout: Duration) -> Result<String> {
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_millis(1500))
        .with_context(|| format!("cannot reach {addr}"))?;
    s.set_read_timeout(Some(read_timeout))?;
    s.write_all(line.as_bytes())?;
    s.write_all(b"\n")?;
    let mut reply = String::new();
    BufReader::new(s.take(MAX_LINE as u64)).read_line(&mut reply)?;
    if reply.trim().is_empty() {
        bail!("{addr} closed the connection without answering");
    }
    Ok(reply)
}

// -------------------------------------------------------------- server

/// What the embedding program decides; the app shows a HUD here.
pub trait Host: Send + Sync + 'static {
    /// Called on the on-screen computer before it hands the screen over.
    /// Return false to refuse (the user cancelled).
    fn approve(&self, from: &str, target: &str) -> bool;
    /// A pairing finished on this computer (the host side).
    fn paired(&self, _device: &str) {}
    /// A second launch of the app on this computer handed over its
    /// arguments (`--show`, `switch mac`) instead of starting another copy.
    fn local(&self, _args: Vec<String>) {}
}

pub struct Server {
    host: Arc<dyn Host>,
    seen: Mutex<HashMap<String, u64>>,
    pub(crate) offer: Mutex<Option<pair::Offer>>,
    /// What's on screen from here, and when that was last read. Refreshed
    /// when someone asks (a discovery probe) and once a minute as a safety
    /// net, so an idle computer makes almost no DDC traffic.
    screen: Mutex<(Option<Instant>, Option<String>)>,
}

impl Server {
    /// Start the TCP and UDP listeners on background threads.
    /// Starts with or without a config: a fresh install needs the server
    /// to join by pairing, and every request reads the config anew.
    pub fn start(host: Arc<dyn Host>) -> Result<Arc<Server>> {
        let port = Config::port();
        let server = Arc::new(Server {
            host,
            seen: Mutex::new(HashMap::new()),
            offer: Mutex::new(None),
            screen: Mutex::new((None, None)),
        });

        // Safety net for changes nobody told us about (the monitor's own
        // buttons): one input read a minute.
        let s = server.clone();
        thread::spawn(move || loop {
            s.refresh_screen();
            thread::sleep(SCREEN_SAFETY_NET);
        });

        let tcp = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port))
            .with_context(|| format!("cannot listen on TCP {port}"))?;
        let s = server.clone();
        thread::spawn(move || {
            for conn in tcp.incoming().flatten() {
                let s = s.clone();
                thread::spawn(move || {
                    let _ = s.serve_conn(conn);
                });
            }
        });

        let udp = bind_reusable_udp(port.wrapping_add(1))?;
        let s = server.clone();
        thread::spawn(move || s.serve_udp(udp));
        Ok(server)
    }

    /// Offer a pairing code for two minutes. Creates the network key if this
    /// is the first computer being paired.
    pub fn start_pairing(&self) -> Result<String> {
        let mut cfg = Config::load()?;
        if Key::from_config(&cfg).is_none() {
            cfg.network.key = Some(Key::generate().to_base64());
            cfg.save()?;
        }
        let offer = pair::Offer::new();
        let code = offer.code.clone();
        *self.offer.lock().unwrap() = Some(offer);
        Ok(code)
    }

    pub fn stop_pairing(&self) {
        *self.offer.lock().unwrap() = None;
    }

    pub fn pairing_code(&self) -> Option<String> {
        let mut g = self.offer.lock().unwrap();
        if g.as_ref().is_some_and(|o| o.expired()) {
            *g = None;
        }
        g.as_ref().map(|o| o.code.clone())
    }

    fn serve_conn(&self, conn: TcpStream) -> Result<()> {
        conn.set_read_timeout(Some(Duration::from_secs(5)))?;
        let mut reader = BufReader::new(conn.try_clone()?.take(MAX_LINE as u64));
        let mut line = String::new();
        reader.read_line(&mut line)?;
        let mut out = conn;

        if let Ok(msg) = serde_json::from_str::<LocalMsg>(&line) {
            // Only from this machine, and only with the token from a file
            // only this user can read.
            let ok = msg.t == "local"
                && out.peer_addr().is_ok_and(|a| a.ip().is_loopback())
                && local_token().is_ok_and(|t| constant_eq(t.as_bytes(), msg.token.as_bytes()));
            if ok {
                self.host.local(msg.args);
            }
            out.write_all(if ok { b"{\"ok\":true}\n" } else { b"{\"ok\":false}\n" })?;
            return Ok(());
        }

        if pair::is_pair_message(&line) {
            let reply = pair::host_handle(self, &line);
            out.write_all(reply.as_bytes())?;
            out.write_all(b"\n")?;
            return Ok(());
        }

        let cfg = Config::load()?;
        let key = Key::from_config(&cfg).ok_or_else(|| anyhow!("not paired"))?;
        let reply = match open::<Request>(&key, &line) {
            Ok(req) => self.handle(&cfg, req),
            // Unsigned or wrong key: say nothing useful.
            Err(_) => return Ok(()),
        };
        out.write_all(seal(&key, &reply)?.as_bytes())?;
        out.write_all(b"\n")?;
        Ok(())
    }

    fn fresh(&self, ts: u64, nonce: &str) -> bool {
        let t = now();
        if ts + MAX_SKEW_SECS < t || ts > t + MAX_SKEW_SECS {
            return false;
        }
        let mut seen = self.seen.lock().unwrap();
        seen.retain(|_, at| *at + 2 * MAX_SKEW_SECS >= t);
        seen.insert(nonce.to_string(), t).is_none()
    }

    fn handle(&self, cfg: &Config, req: Request) -> Reply {
        let me = cfg.this_device.clone();
        let fail = |code: &str, msg: String| Reply {
            ok: false,
            device: me.clone(),
            code: Some(code.into()),
            message: Some(msg),
        };
        let (ts, nonce) = req.stamp();
        if !self.fresh(ts, nonce) {
            return fail(
                "error",
                "stale or replayed request (check the clocks)".into(),
            );
        }
        match req {
            Request::Switch { from, target, .. } => {
                if cfg.device(&target).is_none() {
                    return fail("error", format!("unknown device {target:?}"));
                }
                match crate::showing_here(cfg) {
                    None => return fail("not_on_screen", format!("{me} is not on screen")),
                    // Already there: nothing to hand over, no prompt.
                    Some(showing) if showing == target => {
                        return Reply {
                            ok: true,
                            device: me,
                            code: None,
                            message: None,
                        }
                    }
                    Some(_) => {}
                }
                if !self.host.approve(&from, &target) {
                    return fail("cancelled", "cancelled on screen".into());
                }
                match crate::switch(cfg, &target) {
                    Ok(_) => {
                        // Handed over: this computer is no longer on screen.
                        self.note_screen(None);
                        Reply {
                            ok: true,
                            device: me,
                            code: None,
                            message: None,
                        }
                    }
                    Err(e) if e.downcast_ref::<crate::NotOnScreen>().is_some() => {
                        fail("not_on_screen", e.to_string())
                    }
                    Err(e) => fail("error", format!("{e:#}")),
                }
            }
        }
    }

    /// The last known answer, however old (None before the first read).
    pub fn showing(&self) -> Option<String> {
        self.screen.lock().unwrap().1.clone()
    }

    /// Record what's on screen after a switch made here, so the next
    /// question doesn't need a DDC read.
    pub fn note_screen(&self, showing: Option<String>) {
        *self.screen.lock().unwrap() = (Some(Instant::now()), showing);
    }

    fn refresh_screen(&self) -> Option<String> {
        let showing = Config::load()
            .ok()
            .and_then(|cfg| crate::showing_here_background(&cfg));
        self.note_screen(showing.clone());
        showing
    }

    /// The answer for a discovery probe: cached if recent, else read now.
    /// One input read is about 80 ms, well inside a probe's wait.
    fn showing_for_probe(&self) -> Option<String> {
        let (at, showing) = self.screen.lock().unwrap().clone();
        if at.is_some_and(|t| t.elapsed() < SCREEN_FRESH) {
            return showing;
        }
        self.refresh_screen()
    }

    fn serve_udp(&self, sock: UdpSocket) {
        let mut buf = [0u8; 2048];
        loop {
            let Ok((len, from)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let Ok(probe) = serde_json::from_slice::<Probe>(&buf[..len]) else {
                continue;
            };
            if probe.t != "discover" {
                continue;
            }
            let Ok(cfg) = Config::load() else { continue };
            let pairing = self.pairing_code().is_some();
            let signed = Key::from_config(&cfg).and_then(|key| {
                let showing = self.showing_for_probe();
                let a = Announce {
                    device: cfg.this_device.clone(),
                    port: cfg.network.port,
                    mac: mac_toward(from.ip()),
                    on_screen: showing.is_some(),
                    showing,
                    nonce: probe.nonce.clone(),
                };
                seal(&key, &a).ok()
            });
            if signed.is_none() && !pairing {
                continue;
            }
            let ans = Answer {
                t: "here".into(),
                port: cfg.network.port,
                pairing,
                signed,
            };
            if let Ok(bytes) = serde_json::to_vec(&ans) {
                let _ = sock.send_to(&bytes, from);
            }
        }
    }
}

fn bind_reusable_udp(port: u16) -> Result<UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    s.set_broadcast(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())
        .with_context(|| format!("cannot listen on UDP {port}"))?;
    Ok(s.into())
}

// ------------------------------------------------------ local handoff

/// A second launch of the app hands its arguments to the running one over
/// loopback TCP instead of D-Bus (the single-instance plugin's way, which
/// pulled in a whole D-Bus stack).
#[derive(Serialize, Deserialize)]
struct LocalMsg {
    t: String,
    token: String,
    args: Vec<String>,
}

/// A random token in a file beside the config, readable only by this user,
/// proving a loopback caller is this user's own process.
pub fn local_token() -> Result<String> {
    let path = Config::path()?.with_file_name("local.token");
    if let Ok(t) = std::fs::read_to_string(&path) {
        if t.trim().len() == 32 {
            return Ok(t.trim().to_string());
        }
    }
    let mut b = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut b);
    let token = hex(&b);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&path)?;
        f.write_all(token.as_bytes())?;
    }
    #[cfg(not(unix))]
    std::fs::write(&path, &token)?;
    Ok(token)
}

fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Try to hand `args` to an app already running on this computer. Returns
/// true if one took them, in which case this launch should just exit.
pub fn hand_to_running(port: u16, args: &[String]) -> bool {
    let Ok(token) = local_token() else { return false };
    let msg = LocalMsg { t: "local".into(), token, args: args.to_vec() };
    let Ok(line) = serde_json::to_string(&msg) else { return false };
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    match send_line(addr, &line, Duration::from_secs(3)) {
        Ok(reply) => reply.contains("\"ok\":true"),
        Err(_) => false,
    }
}

// ------------------------------------------------------- Wake-on-LAN

/// Lower is better: a LAN address beats loopback, which beats anything
/// else (a VPN or proxy tunnel answering on our behalf).
fn addr_rank(a: &SocketAddr) -> u8 {
    match a.ip() {
        IpAddr::V4(v4) if v4.is_private() => 0,
        IpAddr::V4(v4) if v4.is_loopback() => 1,
        _ => 2,
    }
}

fn ipv4_interfaces() -> Vec<(String, if_addrs::Ifv4Addr)> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.addr {
            if_addrs::IfAddr::V4(v4) if !v4.ip.is_loopback() => Some((i.name, v4)),
            _ => None,
        })
        .collect()
}

/// 255.255.255.255 plus each interface's directed broadcast address.
fn broadcast_targets() -> Vec<Ipv4Addr> {
    let mut out = vec![Ipv4Addr::BROADCAST];
    for (_, v4) in ipv4_interfaces() {
        if let Some(b) = v4.broadcast {
            if !out.contains(&b) {
                out.push(b);
            }
        }
    }
    out
}

/// MAC of the network card that faces `peer`: the interface whose subnet
/// contains it, so the answer names the LAN card and not a Docker bridge
/// or a proxy tunnel. For a loopback peer (testing), the first private LAN.
fn mac_toward(peer: IpAddr) -> Option<String> {
    let IpAddr::V4(peer) = peer else { return None };
    let ifaces = ipv4_interfaces();
    let same_subnet = |(_, v4): &&(String, if_addrs::Ifv4Addr)| {
        let m = u32::from(v4.netmask);
        u32::from(v4.ip) & m == u32::from(peer) & m
    };
    let iface = if peer.is_loopback() {
        ifaces.iter().find(|(name, v4)| {
            v4.ip.is_private() && !name.starts_with("docker") && !name.starts_with("br-")
        })
    } else {
        ifaces.iter().find(same_subnet)
    }?;
    let mac = mac_address::mac_address_by_name(&iface.0).ok()??;
    Some(mac.to_string().to_lowercase())
}

/// Send a Wake-on-LAN magic packet (broadcast, UDP 9 and 7).
pub fn wake(mac: &str) -> Result<()> {
    let bytes: Vec<u8> = mac
        .split(|c| c == ':' || c == '-')
        .map(|h| u8::from_str_radix(h, 16))
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| anyhow!("bad MAC address {mac:?}"))?;
    if bytes.len() != 6 {
        bail!("bad MAC address {mac:?}");
    }
    let mut packet = vec![0xFFu8; 6];
    for _ in 0..16 {
        packet.extend_from_slice(&bytes);
    }
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_broadcast(true)?;
    let mut sent = 0;
    for ip in broadcast_targets() {
        for port in [9, 7] {
            if sock.send_to(&packet, (ip, port)).is_ok() {
                sent += 1;
            }
        }
    }
    if sent == 0 {
        bail!("could not send the wake packet on any network");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sealed_messages_round_trip_and_reject_tampering() {
        let k = Key::generate();
        let req = Request::Switch {
            from: "win".into(),
            target: "mac".into(),
            ts: 1,
            nonce: "n".into(),
        };
        let line = seal(&k, &req).unwrap();
        assert!(open::<Request>(&k, &line).is_ok());
        assert!(open::<Request>(&Key::generate(), &line).is_err());
        let tampered = line.replace("mac", "win");
        assert!(open::<Request>(&k, &tampered).is_err());
    }

    #[test]
    fn hex_round_trip() {
        assert_eq!(
            unhex(&hex(&[0, 1, 0xab, 0xff])),
            Some(vec![0, 1, 0xab, 0xff])
        );
        assert_eq!(unhex("abc"), None);
    }

    #[test]
    fn hostile_signatures_are_rejected_not_panicked_on() {
        // Multi-byte characters where hex digits should be: a byte-index
        // slice of these would panic, and with panic = "abort" take the
        // whole app down.
        assert_eq!(unhex("é1"), None);
        assert_eq!(unhex("中文"), None);
        assert_eq!(unhex("zz"), None);
        let k = Key::generate();
        let forged = serde_json::to_string(&Signed { body: "{}".into(), sig: "中".repeat(32) }).unwrap();
        assert!(open::<Request>(&k, &forged).is_err());
    }
}
