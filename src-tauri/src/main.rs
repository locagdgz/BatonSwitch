// No console window on Windows release builds.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::mpsc;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use batonswitch_core::net::{self, Key, Server};
use batonswitch_core::peers::Peers;
use batonswitch_core::relay::{self, Progress, Route};
use batonswitch_core::{self as core, pair, vcp, Config, MonitorStatus};
use serde::Serialize;
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow, WindowEvent};
#[cfg(target_os = "linux")]
use tauri_plugin_positioner::{Position, WindowExt};

/// How long the on-screen prompt waits before handing the screen over.
const HANDOVER_DELAY: Duration = Duration::from_secs(2);
/// The panel window's width, and its height until the page measures itself.
const PANEL_WIDTH: f64 = 332.0;
const PANEL_HEIGHT: f64 = 340.0;
/// Show the panel even if its page hasn't reported ready by then.
const PANEL_FALLBACK: Duration = Duration::from_millis(1500);
/// Focus lost this soon after the panel appears is the platform settling.
const FOCUS_GRACE: Duration = Duration::from_millis(400);

#[derive(Default)]
struct AppState {
    server: Mutex<Option<Arc<Server>>>,
    /// Set while the handover prompt is up; sending cancels it.
    pending: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    /// How the panel being built was opened, and when: placed and shown
    /// once its page reports it has drawn.
    opening: Mutex<Option<(bool, Instant)>>,
    /// When the panel was put on screen. Focus changes before that (Windows
    /// sends some while the hidden window is still being built) don't count.
    shown: Mutex<Option<Instant>>,
    /// Paired, but waiting for the user to say which computer this is.
    pending_join: Mutex<Option<Config>>,
    /// Where the tray icon is (physical pixels), from its last mouse event.
    tray: Mutex<Option<(tauri::PhysicalPosition<i32>, tauri::PhysicalSize<u32>)>>,
    /// The panel's bottom edge (physical y) when it sits on the taskbar:
    /// it grows upward from there instead of down off the screen.
    anchor: Mutex<Option<(i32, i32)>>,
    /// The height the page last asked for (logical px). A hidden window
    /// reports its size as 0, so placement uses this instead.
    panel_height: Mutex<Option<f64>>,
}

/// First run: if there's no config file yet, write one from what the
/// monitor reports, so nobody has to open a terminal. Does nothing when
/// this computer isn't on screen (it joins by pairing instead), and never
/// touches an existing file, even a broken one.
fn ensure_config(app: &AppHandle) -> bool {
    if Config::load().is_ok() {
        return true;
    }
    if Config::path().map_or(true, |p| p.exists()) {
        return false;
    }
    let cfg = match core::detect_config() {
        Ok(cfg) => cfg,
        Err(e) => {
            log(format!("setup: {e:#}; {}", core::detect_report()));
            return false;
        }
    };
    if let Err(e) = cfg.save() {
        log(format!("could not write the detected config: {e:#}"));
        return false;
    }
    refresh_menu(app);
    true
}

#[tauri::command]
async fn auto_setup(app: AppHandle) -> bool {
    tauri::async_runtime::spawn_blocking(move || ensure_config(&app)).await.unwrap_or(false)
}

/// Errors go to `batonswitch.log` beside the config as well as stderr: a
/// Windows or macOS tray app has no terminal to show them in.
fn log(msg: impl std::fmt::Display) {
    eprintln!("batonswitch: {msg}");
    let Ok(path) = Config::path().map(|p| p.with_file_name("batonswitch.log")) else { return };
    let _ = path.parent().map(std::fs::create_dir_all);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
        let _ = std::fs::remove_file(&path);
    }
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(f, "{secs} {msg}");
    }
}

// ------------------------------------------------------------ panel state

#[derive(Serialize)]
struct DeviceView {
    id: String,
    name: String,
    icon: String,
    port: Option<String>,
    keys: Vec<String>,
    /// `this`, `online`, `asleep` (offline, can be woken), `offline`,
    /// `pending` (discovery hasn't answered yet), or `local` when the
    /// network isn't set up.
    presence: &'static str,
}

#[derive(Serialize)]
struct PanelState {
    platform: &'static str,
    this_device: Option<String>,
    devices: Vec<DeviceView>,
    monitors: Vec<MonitorStatus>,
    /// Device on screen, from this computer's DDC or a peer's report.
    showing: Option<String>,
    on_screen: bool,
    networked: bool,
    online: usize,
    error: Option<String>,
    /// No config file yet: the panel offers first-run setup.
    setup: bool,
}

fn keys_for(digit: &str) -> Vec<String> {
    if cfg!(target_os = "macos") {
        vec!["⌃".into(), "⌥".into(), digit.into()]
    } else {
        vec!["Ctrl".into(), "Alt".into(), digit.into()]
    }
}

fn empty_state(error: String, setup: bool) -> PanelState {
    PanelState {
        platform: std::env::consts::OS,
        this_device: None,
        devices: vec![],
        monitors: vec![],
        showing: None,
        on_screen: false,
        networked: false,
        online: 0,
        error: Some(error),
        setup,
    }
}

/// What the panel draws the moment it opens: config, plus which computer is
/// on screen as the relay's background check last saw it (at most a few
/// seconds old). No DDC round trips, so the panel shows without waiting on
/// the monitor; brightness and volume follow from get_levels.
fn read_state(cached_showing: Option<Option<String>>) -> PanelState {
    let cfg = match Config::load() {
        Ok(c) => c,
        Err(e) => return empty_state(format!("{e:#}"), Config::path().is_ok_and(|p| !p.exists())),
    };
    let networked = Key::from_config(&cfg).is_some();
    let (monitors, showing) = match cached_showing {
        Some(showing) => {
            let monitors = cfg
                .monitors
                .iter()
                .map(|m| MonitorStatus {
                    name: m.name.clone(),
                    backend_id: String::new(),
                    configured: true,
                    input: showing.as_ref().and_then(|id| m.inputs.get(id).copied()),
                    showing: showing.clone(),
                    brightness: None,
                    volume: None,
                    error: None,
                })
                .collect::<Vec<_>>();
            (monitors, showing)
        }
        // No relay server (port taken): read the monitor directly.
        None => {
            let monitors = core::status_cached(&cfg);
            let showing = monitors.iter().find_map(|m| m.showing.clone());
            (monitors, showing)
        }
    };
    let on_screen = showing.is_some();
    let devices = cfg
        .devices
        .iter()
        .map(|d| DeviceView {
            id: d.id.clone(),
            name: d.name.clone(),
            icon: d.icon.clone(),
            port: d.port.clone(),
            keys: d.shortcut.as_deref().map(keys_for).unwrap_or_default(),
            presence: if d.id == cfg.this_device {
                "this"
            } else if networked {
                "pending"
            } else {
                "local"
            },
        })
        .collect();
    PanelState {
        platform: std::env::consts::OS,
        this_device: Some(cfg.this_device.clone()),
        devices,
        monitors,
        showing,
        on_screen,
        networked,
        online: 1,
        error: None,
        setup: false,
    }
}

#[tauri::command]
async fn get_state(state: State<'_, AppState>) -> Result<PanelState, ()> {
    let t = Instant::now();
    let cached = state.server.lock().unwrap().as_ref().map(|s| s.showing());
    let out = tauri::async_runtime::spawn_blocking(move || read_state(cached))
        .await
        .unwrap_or_else(|e| empty_state(e.to_string(), false));
    if std::env::var_os("BATONSWITCH_DEBUG").is_some() {
        eprintln!("batonswitch: get_state {} ms", t.elapsed().as_millis());
    }
    Ok(out)
}

/// The monitor's own answer: input, brightness and volume. Loaded after the
/// panel is on screen.
#[tauri::command]
async fn get_levels() -> Vec<MonitorStatus> {
    tauri::async_runtime::spawn_blocking(|| Config::load().map(|c| core::status_cached(&c)).unwrap_or_default())
        .await
        .unwrap_or_default()
}

#[derive(Serialize, Default)]
struct PeersView {
    presence: HashMap<String, &'static str>,
    /// Who a peer says is on screen (when this computer isn't).
    showing: Option<String>,
    online: usize,
}

fn read_peers() -> PeersView {
    let Ok(cfg) = Config::load() else { return PeersView::default() };
    if Key::from_config(&cfg).is_none() {
        return PeersView::default();
    }
    let peers = net::discover(&cfg, Duration::from_millis(700)).unwrap_or_default();
    let cache = Peers::load();
    let presence = cfg
        .devices
        .iter()
        .filter(|d| d.id != cfg.this_device)
        .map(|d| {
            let p = if peers.iter().any(|p| p.device == d.id) {
                "online"
            } else if cache.mac(&d.id).is_some() && cfg.network.wake {
                "asleep"
            } else {
                "offline"
            };
            (d.id.clone(), p)
        })
        .collect();
    PeersView {
        presence,
        showing: peers.iter().find(|p| p.on_screen).and_then(|p| p.showing.clone()),
        online: peers.len() + 1,
    }
}

#[tauri::command]
async fn get_peers() -> PeersView {
    tauri::async_runtime::spawn_blocking(read_peers).await.unwrap_or_default()
}

// --------------------------------------------------------------- switching

#[derive(Serialize, Clone)]
struct ProgressEvent {
    kind: &'static str,
    device: String,
}

#[derive(Serialize)]
struct SwitchResult {
    /// `local` (this computer switched) or `relayed`.
    route: &'static str,
    via: Option<String>,
}

fn do_switch(app: Option<&AppHandle>, device: &str) -> Result<SwitchResult, String> {
    let cfg = Config::load().map_err(|e| format!("{e:#}"))?;
    let emit = |kind: &'static str, device: String| {
        if let Some(app) = app {
            let _ = app.emit("switch-progress", ProgressEvent { kind, device });
        }
    };
    let progress = |p: Progress| match p {
        Progress::Waking(d) => emit("waking", d),
        Progress::Awake(d, _) => emit("awake", d),
        Progress::Relaying(d) => emit("relaying", d),
    };
    let route = relay::switch_anywhere(&cfg, device, &progress).map_err(|e| format!("{e:#}"))?;
    // Tell the relay what's on screen now, so it needn't read the monitor.
    if let Some(app) = app {
        if let Some(server) = app.state::<AppState>().server.lock().unwrap().as_ref() {
            server.note_screen((device == cfg.this_device).then(|| device.to_string()));
        }
    }
    match route {
        Route::Local(_) => Ok(SwitchResult { route: "local", via: None }),
        Route::Relayed { via } => Ok(SwitchResult { route: "relayed", via: Some(via) }),
    }
}

#[tauri::command]
async fn switch_to(app: AppHandle, device: String) -> Result<SwitchResult, String> {
    tauri::async_runtime::spawn_blocking(move || do_switch(Some(&app), &device))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn set_level(kind: String, value: u16) -> Result<(), String> {
    let code = match kind.as_str() {
        "brightness" => vcp::BRIGHTNESS,
        "volume" => vcp::VOLUME,
        other => return Err(format!("unknown level {other:?}")),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = Config::load().map_err(|e| format!("{e:#}"))?;
        core::set_percent(&cfg, code, value).map(|_| ()).map_err(|e| format!("{e:#}"))
    })
    .await
    .map_err(|e| e.to_string())?
}

// ----------------------------------------------------------------- pairing

#[derive(Serialize)]
struct PairingOffer {
    code: String,
    seconds: u64,
}

#[tauri::command]
fn start_pairing(state: State<'_, AppState>) -> Result<PairingOffer, String> {
    if Config::load().is_err() {
        return Err("这台电脑还没有配置。请在已经设置好的电脑上点「显示配对码」，在这里输入。".into());
    }
    let server = state.server.lock().unwrap().clone().ok_or("中继服务没有启动（端口可能被占用，详情见 batonswitch.log）")?;
    let code = server.start_pairing().map_err(|e| format!("{e:#}"))?;
    Ok(PairingOffer { code, seconds: 120 })
}

#[tauri::command]
fn pairing_active(state: State<'_, AppState>) -> bool {
    state.server.lock().unwrap().as_ref().and_then(|s| s.pairing_code()).is_some()
}

#[tauri::command]
fn stop_pairing(state: State<'_, AppState>) {
    if let Some(s) = state.server.lock().unwrap().as_ref() {
        s.stop_pairing();
    }
}

#[derive(Serialize)]
struct Choice {
    id: String,
    name: String,
    port: Option<String>,
}

#[derive(Serialize)]
struct JoinOutcome {
    /// This computer's name, when pairing is complete.
    name: Option<String>,
    /// Otherwise: which of these is this computer?
    choose: Vec<Choice>,
}

fn my_name(cfg: &Config) -> String {
    cfg.device(&cfg.this_device).map(|d| d.name.clone()).unwrap_or_default()
}

#[tauri::command]
async fn join_pairing(app: AppHandle, code: String) -> Result<JoinOutcome, String> {
    let joined = tauri::async_runtime::spawn_blocking(move || pair::join(&code, None, Config::port()))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))?;
    match joined {
        pair::Joined::Done(cfg) => {
            refresh_menu(&app);
            Ok(JoinOutcome { name: Some(my_name(&cfg)), choose: vec![] })
        }
        pair::Joined::Choose { config, choices } => {
            *app.state::<AppState>().pending_join.lock().unwrap() = Some(config);
            let choose = choices.into_iter().map(|d| Choice { id: d.id, name: d.name, port: d.port }).collect();
            Ok(JoinOutcome { name: None, choose })
        }
    }
}

#[tauri::command]
fn finish_join(app: AppHandle, state: State<'_, AppState>, device: String) -> Result<String, String> {
    let cfg = state.pending_join.lock().unwrap().take().ok_or("配对已经过期，请重新输入配对码")?;
    let cfg = pair::finish(cfg, &device).map_err(|e| format!("{e:#}"))?;
    refresh_menu(&app);
    Ok(my_name(&cfg))
}

// ------------------------------------------------------- handover prompt

/// The relay server's hooks: show the countdown prompt on this screen
/// before handing it to another computer.
struct AppHost {
    app: AppHandle,
    pending: Arc<Mutex<Option<mpsc::Sender<()>>>>,
}

#[derive(Serialize, Clone)]
struct HandoverEvent {
    from: String,
    target: String,
    port: Option<String>,
    millis: u64,
}

impl net::Host for AppHost {
    fn local(&self, args: Vec<String>) {
        let mut argv = vec![String::from("batonswitch-app")];
        argv.extend(args);
        handle_args(&self.app, &argv);
    }

    fn approve(&self, from: &str, target: &str) -> bool {
        let cfg = Config::load().ok();
        let name = |id: &str| {
            cfg.as_ref().and_then(|c| c.device(id)).map(|d| d.name.clone()).unwrap_or_else(|| id.to_string())
        };
        let port = cfg.as_ref().and_then(|c| c.device(target)).and_then(|d| d.port.clone());
        let (tx, rx) = mpsc::channel();
        *self.pending.lock().unwrap() = Some(tx);

        let ev = HandoverEvent { from: name(from), target: name(target), port, millis: HANDOVER_DELAY.as_millis() as u64 };
        let app = self.app.clone();
        // This runs on a relay connection thread, so building here is safe.
        show_hud(&app, ev);

        let cancelled = rx.recv_timeout(HANDOVER_DELAY + Duration::from_millis(150)).is_ok();
        *self.pending.lock().unwrap() = None;
        let app = self.app.clone();
        let _ = self.app.run_on_main_thread(move || close_hud(&app));
        !cancelled
    }
}

/// Percent-encode a value for the prompt's URL.
fn enc(v: &str) -> String {
    v.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Build the handover prompt now and show it centered. It is created only
/// when a request arrives and destroyed after: a hidden webview would keep a
/// browser process (tens of MB) alive for something rarely on screen.
/// Must run on the main thread.
/// Never call from the main thread (see `show_panel`).
fn show_hud(app: &AppHandle, ev: HandoverEvent) {
    close_hud(app);
    let url = format!(
        "hud.html?from={}&target={}&port={}&ms={}",
        enc(&ev.from),
        enc(&ev.target),
        enc(ev.port.as_deref().unwrap_or("")),
        ev.millis
    );
    let built = tauri::WebviewWindowBuilder::new(app, "hud", tauri::WebviewUrl::App(url.into()))
        .title("BatonSwitch")
        .inner_size(404.0, 84.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(true)
        .center()
        .build();
    let w = match built {
        Ok(w) => w,
        Err(e) => return log(format!("handover prompt not created: {e}")),
    };
    let _ = app.run_on_main_thread(move || {
        #[cfg(target_os = "macos")]
        let _ = window_vibrancy::apply_vibrancy(&w, window_vibrancy::NSVisualEffectMaterial::HudWindow, None, Some(16.0));
        #[cfg(target_os = "windows")]
        let _ = window_vibrancy::apply_acrylic(&w, Some((24, 25, 30, 150)));
        #[cfg(target_os = "linux")]
        linux_take_focus(&w);
        #[cfg(not(target_os = "linux"))]
        let _ = w.set_focus();
    });
}

fn close_hud(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("hud") {
        let _ = w.destroy();
    }
}

#[tauri::command]
fn cancel_handover(state: State<'_, AppState>) {
    if let Some(tx) = state.pending.lock().unwrap().take() {
        let _ = tx.send(());
    }
}

// ---------------------------------------------------------------- windows

#[tauri::command]
fn hide_panel(window: WebviewWindow) {
    close_panel(window.app_handle());
}

fn panel(app: &AppHandle) -> Option<WebviewWindow> {
    app.get_webview_window("panel")
}

/// Open the panel. It is built hidden each time and destroyed on close, so
/// no browser process stays resident while it's out of sight (about 80 MB
/// on Linux). `from_tray` means the positioner knows where the tray icon is.
///
/// Built on its own thread: on Windows, creating a webview from the main
/// thread's event handlers deadlocks (WebView2 needs that thread free).
fn show_panel(app: &AppHandle, from_tray: bool, view: &'static str) {
    let a = app.clone();
    std::thread::spawn(move || {
        if let Some(w) = panel(&a) {
            let _ = w.set_focus();
            return;
        }
        let state = a.state::<AppState>();
        let started = Instant::now();
        {
            let mut opening = state.opening.lock().unwrap();
            // A second click while the first panel is still being built.
            if opening.is_some_and(|(_, t)| t.elapsed() < PANEL_FALLBACK * 2) {
                return;
            }
            *opening = Some((from_tray, started));
        }
        *state.shown.lock().unwrap() = None;
        *state.anchor.lock().unwrap() = None;
        *state.panel_height.lock().unwrap() = None;
        let built = tauri::WebviewWindowBuilder::new(
            &a,
            "panel",
            tauri::WebviewUrl::App(format!("index.html?view={view}").into()),
        )
        .title("BatonSwitch")
        .inner_size(PANEL_WIDTH, PANEL_HEIGHT)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible(false)
        .build();
        let w = match built {
            Ok(w) => w,
            Err(e) => {
                *state.opening.lock().unwrap() = None;
                return log(format!("panel window not created: {e}"));
            }
        };
        let _ = a.run_on_main_thread(move || {
            #[cfg(target_os = "macos")]
            let _ = window_vibrancy::apply_vibrancy(&w, window_vibrancy::NSVisualEffectMaterial::HudWindow, None, Some(14.0));
            #[cfg(target_os = "windows")]
            let _ = window_vibrancy::apply_acrylic(&w, Some((24, 25, 30, 150)));
            let _ = &w;
        });

        // The page shows the panel when it has drawn. If it never says so
        // (a hidden webview can be throttled or stall), show it anyway.
        std::thread::sleep(PANEL_FALLBACK);
        let a2 = a.clone();
        let _ = a.run_on_main_thread(move || {
            let Some(w) = panel(&a2) else { return };
            let state = a2.state::<AppState>();
            let pending = state.opening.lock().unwrap().filter(|(_, t)| *t == started);
            if let Some((from_tray, _)) = pending {
                *state.opening.lock().unwrap() = None;
                log("panel page did not report ready; showing it anyway");
                present(&w, &state, from_tray, started);
            }
        });
    });
}

/// The page's height changed (rows, sliders and status fill in after it
/// opens). Resize, keeping the bottom edge put when it sits on the taskbar.
#[tauri::command]
fn fit_panel(window: WebviewWindow, state: State<'_, AppState>, height: f64) {
    *state.panel_height.lock().unwrap() = Some(height);
    let _ = window.set_size(tauri::LogicalSize::new(PANEL_WIDTH, height));
    let anchor = *state.anchor.lock().unwrap();
    if let (Some((x, bottom)), Ok(scale)) = (anchor, window.scale_factor()) {
        let h = (height * scale).round() as i32;
        let _ = window.set_position(tauri::PhysicalPosition::new(x, bottom - h));
    }
}

/// The page has drawn and sized itself: place it and show it.
#[tauri::command]
fn panel_ready(window: WebviewWindow, state: State<'_, AppState>) {
    // Already on screen (shown by the fallback, or a later re-fit): leave it.
    let Some((from_tray, started)) = state.opening.lock().unwrap().take() else { return };
    present(&window, &state, from_tray, started);
}

fn present(window: &WebviewWindow, state: &AppState, from_tray: bool, started: Instant) {
    place(window, state, from_tray);
    let _ = window.show();
    let _ = window.set_focus();
    *state.shown.lock().unwrap() = Some(Instant::now());
    #[cfg(target_os = "linux")]
    linux_take_focus(window);
    if std::env::var_os("BATONSWITCH_DEBUG").is_some() {
        eprintln!("batonswitch: panel open in {} ms", started.elapsed().as_millis());
    }
}

/// Put the panel next to the tray icon, on the side away from the taskbar
/// or menu bar, inside the monitor's work area. Without a tray position
/// (opened by shortcut or menu), the corner where the tray usually is.
fn place(window: &WebviewWindow, state: &AppState, from_tray: bool) {
    #[cfg(target_os = "linux")]
    {
        // GNOME puts it under the top bar itself.
        let _ = (state, from_tray);
        let _ = window.move_window(Position::TopRight);
    }
    #[cfg(not(target_os = "linux"))]
    {
        let tray = if from_tray { *state.tray.lock().unwrap() } else { None };
        let monitor = tray
            .and_then(|(p, s)| {
                let (cx, cy) = (p.x as f64 + s.width as f64 / 2.0, p.y as f64 + s.height as f64 / 2.0);
                window.monitor_from_point(cx, cy).ok().flatten()
            })
            .or_else(|| window.primary_monitor().ok().flatten());
        let Some(m) = monitor else { return };
        let wa = m.work_area();
        let margin = (10.0 * m.scale_factor()).round() as i32;
        let scale = m.scale_factor();
        let height = state.panel_height.lock().unwrap().unwrap_or(PANEL_HEIGHT);
        let (w, h) = ((PANEL_WIDTH * scale).round() as i32, (height * scale).round() as i32);
        let (left, top) = (wa.position.x, wa.position.y);
        let (right, bottom) = (left + wa.size.width as i32, top + wa.size.height as i32);
        let (x, y) = match tray {
            Some((p, s)) => {
                let below_middle = p.y > m.position().y + m.size().height as i32 / 2;
                let y = if below_middle { bottom - h - margin } else { top + margin };
                (p.x + s.width as i32 / 2 - w / 2, y)
            }
            None if cfg!(target_os = "windows") => (right - w - margin, bottom - h - margin),
            None => (right - w - margin, top + margin),
        };
        let x = x.clamp(left + margin, (right - w - margin).max(left + margin));
        let y = y.clamp(top, (bottom - h).max(top));
        let on_bottom = y + h > m.position().y + m.size().height as i32 / 2;
        *state.anchor.lock().unwrap() = on_bottom.then_some((x, y + h));
        let _ = window.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

fn close_panel(app: &AppHandle) {
    *app.state::<AppState>().opening.lock().unwrap() = None;
    let a = app.clone();
    // Deferred: this is often called from the window's own event handler.
    let _ = app.run_on_main_thread(move || {
        if let Some(w) = panel(&a) {
            let _ = w.destroy();
        }
    });
    release_memory();
}

/// After a webview goes away, hand the freed heap back to the OS instead of
/// keeping it for a panel that may not open again for hours (glibc only).
fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    std::thread::spawn(|| {
        extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        std::thread::sleep(Duration::from_millis(1500));
        // SAFETY: malloc_trim only returns free heap pages to the kernel.
        unsafe {
            malloc_trim(0);
        }
    });
}

/// GNOME's focus-stealing prevention refuses focus to a window that wasn't
/// opened by a click in that same app (a tray menu belongs to the shell),
/// so the panel never sees Esc or loses focus to close. Presenting with the
/// X server's current time reads as a fresh user action, which Mutter
/// accepts; drop-down terminals like Guake do the same.
#[cfg(target_os = "linux")]
fn linux_take_focus(w: &WebviewWindow) {
    use gtk::prelude::*;
    let Ok(gw) = w.gtk_window() else { return };
    let time = gw
        .window()
        .and_then(|gdk_win| gdk_win.downcast::<gdkx11::X11Window>().ok())
        .map(|x11| gdkx11::x11_get_server_time(&x11));
    match time {
        Some(t) => gw.present_with_time(t),
        None => gw.present(),
    }
}

fn toggle_panel(app: &AppHandle, from_tray: bool) {
    if panel(app).is_some() {
        close_panel(app);
    } else {
        show_panel(app, from_tray, "main");
    }
}

/// Arguments from a second launch (or the first): `--toggle` opens the
/// panel, `switch <device>` switches without showing anything. Pointing a
/// desktop shortcut at `batonswitch-app switch mac` reaches the running app.
fn handle_args(app: &AppHandle, argv: &[String]) {
    let args: Vec<&str> = argv.iter().skip(1).map(String::as_str).collect();
    match args.as_slice() {
        ["--toggle", ..] | ["--show", ..] => toggle_panel(app, false),
        ["--pair", ..] => show_panel(app, false, "pair"),
        // Show the handover prompt for a few seconds without switching
        // anything: for checking how it looks.
        ["--preview-hud", ..] => {
            let ev = HandoverEvent { from: "Windows 主机".into(), target: "MacBook Pro".into(), port: Some("Type-C".into()), millis: 3000 };
            let app = app.clone();
            std::thread::spawn(move || {
                show_hud(&app, ev);
                std::thread::sleep(Duration::from_millis(3400));
                let a = app.clone();
                let _ = app.run_on_main_thread(move || close_hud(&a));
            });
        }
        ["switch", device, ..] => {
            let device = device.to_string();
            let app = app.clone();
            std::thread::spawn(move || {
                if let Err(e) = do_switch(Some(&app), &device) {
                    log(e);
                }
            });
        }
        _ => {}
    }
}

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    if let Ok(cfg) = Config::load() {
        for d in cfg.devices.iter().filter(|d| d.id != cfg.this_device) {
            let item = MenuItem::with_id(app, format!("switch:{}", d.id), format!("切换到 {}", d.name), true, None::<&str>)?;
            menu.append(&item)?;
        }
        menu.append(&PredefinedMenuItem::separator(app)?)?;
    }
    menu.append(&MenuItem::with_id(app, "open", "打开面板", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "pair", "配对新设备…", true, None::<&str>)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "quit", "退出 BatonSwitch", true, None::<&str>)?)?;
    Ok(menu)
}

fn refresh_menu(app: &AppHandle) {
    if let (Some(tray), Ok(menu)) = (app.tray_by_id("batonswitch"), build_menu(app)) {
        let _ = tray.set_menu(Some(menu));
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn register_shortcuts(app: &AppHandle) -> anyhow::Result<()> {
    use std::collections::HashMap;
    use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};

    let cfg = Config::load()?;
    let mut map: HashMap<u32, String> = HashMap::new();
    let mut shortcuts = Vec::new();
    for d in &cfg.devices {
        let code = match d.shortcut.as_deref() {
            Some("0") => Code::Digit0,
            Some("1") => Code::Digit1,
            Some("2") => Code::Digit2,
            Some("3") => Code::Digit3,
            Some("4") => Code::Digit4,
            Some("5") => Code::Digit5,
            Some("6") => Code::Digit6,
            Some("7") => Code::Digit7,
            Some("8") => Code::Digit8,
            Some("9") => Code::Digit9,
            _ => continue,
        };
        let sc = Shortcut::new(Some(Modifiers::CONTROL | Modifiers::ALT), code);
        map.insert(sc.id(), d.id.clone());
        shortcuts.push(sc);
    }
    app.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(move |app, sc, event| {
                if event.state() == ShortcutState::Pressed {
                    if let Some(device) = map.get(&sc.id()).cloned() {
                        let app = app.clone();
                        std::thread::spawn(move || {
                            let _ = do_switch(Some(&app), &device);
                        });
                    }
                }
            })
            .build(),
    )?;
    for sc in shortcuts {
        app.global_shortcut().register(sc)?;
    }
    Ok(())
}

fn main() {
    // One BatonSwitch per computer: a second launch (a desktop shortcut running
    // `batonswitch-app switch mac`, or `--show`) hands its arguments to the
    // running app and exits.
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = Config::port();
    if net::hand_to_running(port, &args) {
        return;
    }

    // Wayland doesn't let a window choose its own position; the panel has
    // to sit under the top bar, so run through XWayland.
    #[cfg(target_os = "linux")]
    if std::env::var_os("GDK_BACKEND").is_none() {
        std::env::set_var("GDK_BACKEND", "x11");
    }

    tauri::Builder::default()
        .plugin(tauri_plugin_positioner::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_peers,
            get_levels,
            panel_ready,
            fit_panel,
            switch_to,
            set_level,
            hide_panel,
            start_pairing,
            pairing_active,
            stop_pairing,
            join_pairing,
            finish_join,
            auto_setup,
            cancel_handover
        ])
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);

            // The relay server: lets other computers ask this one to switch
            // while it's on screen, and offers pairing codes.
            let state = app.state::<AppState>();
            let host = AppHost { app: app.handle().clone(), pending: state.pending.clone() };
            match Server::start(Arc::new(host)) {
                Ok(server) => *state.server.lock().unwrap() = Some(server),
                Err(e) => log(format!("relay server not started: {e:#}")),
            }

            // No config yet: try writing one from the monitor right away.
            if Config::load().is_err() {
                let handle = app.handle().clone();
                std::thread::spawn(move || {
                    ensure_config(&handle);
                });
            }

            let menu = build_menu(app.handle())?;
            TrayIconBuilder::with_id("batonswitch")
                // Raw 44x44 RGBA (assets/make_icon.py), so no PNG decoder ships.
                .icon_templated(Image::new(include_bytes!("../icons/tray.rgba"), 44, 44))
                .tooltip("BatonSwitch")
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_panel(app, false, "main"),
                    "pair" => show_panel(app, false, "pair"),
                    "quit" => app.exit(0),
                    id => {
                        if let Some(device) = id.strip_prefix("switch:") {
                            let device = device.to_string();
                            let app = app.clone();
                            std::thread::spawn(move || {
                                let _ = do_switch(Some(&app), &device);
                            });
                        }
                    }
                })
                .on_tray_icon_event(|tray, event| {
                    tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
                    if let TrayIconEvent::Click { rect, .. } | TrayIconEvent::Enter { rect, .. } | TrayIconEvent::Move { rect, .. } = &event {
                        *tray.app_handle().state::<AppState>().tray.lock().unwrap() =
                            Some((rect.position.to_physical(1.0), rect.size.to_physical(1.0)));
                    }
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        toggle_panel(tray.app_handle(), true);
                    }
                })
                .build(app)?;

            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if let Err(e) = register_shortcuts(app.handle()) {
                log(format!("shortcuts not registered: {e:#}"));
            }

            let argv: Vec<String> = std::env::args().collect();
            handle_args(app.handle(), &argv);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Only the panel closes on blur; the handover prompt must stay
            // up for its countdown even if focus wanders.
            if window.label() == "panel" {
                if let WindowEvent::Focused(false) = event {
                    // Ignore focus noise while it's built and just shown;
                    // a real click elsewhere comes later than this.
                    let shown = *window.state::<AppState>().shown.lock().unwrap();
                    if shown.is_some_and(|t| t.elapsed() > FOCUS_GRACE) {
                        close_panel(window.app_handle());
                    }
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building BatonSwitch")
        .run(|_app, event| {
            // A tray app lives without windows: the panel is destroyed on
            // every close. Only an explicit exit (the tray's 退出) ends it.
            if let tauri::RunEvent::ExitRequested { api, code: None, .. } = event {
                api.prevent_exit();
            }
        });
}
