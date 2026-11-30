use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use batonswitch_core::net::{self, Server};
use batonswitch_core::peers::{now, Peers};
use batonswitch_core::relay::{self, Progress, Route};
use batonswitch_core::{self as core, input_name, pair, vcp, Config, Monitor};
const HELP: &str = "\
batonswitch: 一键切换显示器输入（DDC/CI）

用法: batonswitch <命令> [参数]

  list                    显示器、设备，以及现在显示的是哪台
  switch <设备>           切到这台（id、名字或快捷键数字）；不在屏幕上时经由正在显示的电脑
  brightness [0-100]      读取或设置亮度
  volume [0-100]          读取或设置显示器扬声器音量
  peers                   局域网里配对过的电脑
  wake <设备>             发送 Wake-on-LAN
  pair                    显示配对码，让另一台电脑加入
  pair <配对码> [--as <设备>]  用另一台显示的配对码加入
  detect                  打印每台显示器的 DDC/CI 原始信息
  init [--force|--print]  按检测结果写一份配置
  serve                   不开界面，只跑局域网中继

  -h, --help              显示这段说明
  -V, --version           显示版本
";

enum Cmd {
    List,
    Switch { device: String, remote: bool },
    Pair { code: Vec<String>, as_device: Option<String> },
    Peers,
    Wake { device: String },
    Serve,
    Brightness { value: Option<u16> },
    Volume { value: Option<u16> },
    Detect,
    Init { force: bool, print: bool },
}

struct Cli {
    cmd: Cmd,
}

/// The command set is small and fixed, so it is parsed by hand: clap would
/// be a tenth of the binary.
fn parse(args: Vec<String>) -> Result<Option<Cli>> {
    let mut it = args.into_iter();
    let Some(cmd) = it.next() else {
        print!("{HELP}");
        return Ok(None);
    };
    let rest: Vec<String> = it.collect();
    let flag = |name: &str| rest.iter().any(|a| a == name);
    let plain: Vec<&String> = rest.iter().filter(|a| !a.starts_with("--")).collect();
    let one = |what: &str| -> Result<String> {
        plain.first().map(|s| s.to_string()).with_context(|| format!("缺少参数：{what}（batonswitch --help 看用法）"))
    };
    let level = || -> Result<Option<u16>> {
        plain
            .first()
            .map(|v| v.parse::<u16>().ok().filter(|n| *n <= 100).with_context(|| format!("{v:?} 不是 0 到 100 的数字")))
            .transpose()
    };
    let cmd = match cmd.as_str() {
        "-h" | "--help" | "help" => {
            print!("{HELP}");
            return Ok(None);
        }
        "-V" | "--version" => {
            println!("batonswitch {}", env!("CARGO_PKG_VERSION"));
            return Ok(None);
        }
        "list" | "ls" => Cmd::List,
        "switch" | "sw" => Cmd::Switch { device: one("设备")?, remote: flag("--remote") },
        "pair" => {
            let mut code = Vec::new();
            let mut as_device = None;
            let mut i = rest.iter();
            while let Some(a) = i.next() {
                match a.as_str() {
                    "--as" => as_device = Some(i.next().context("--as 后面要跟设备 id")?.clone()),
                    other => code.push(other.to_string()),
                }
            }
            Cmd::Pair { code, as_device }
        }
        "peers" => Cmd::Peers,
        "wake" => Cmd::Wake { device: one("设备")? },
        "serve" => Cmd::Serve,
        "brightness" => Cmd::Brightness { value: level()? },
        "volume" => Cmd::Volume { value: level()? },
        "detect" => Cmd::Detect,
        "init" => Cmd::Init { force: flag("--force"), print: flag("--print") },
        other => bail!("没有 {other:?} 这个命令（batonswitch --help 看用法）"),
    };
    Ok(Some(Cli { cmd }))
}

fn main() {
    let result = parse(std::env::args().skip(1).collect()).and_then(|cli| match cli {
        Some(cli) => run(cli),
        None => Ok(()),
    });
    if let Err(e) = result {
        eprintln!("batonswitch: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::List => list(),
        Cmd::Switch { device, remote } => switch(&device, remote),
        Cmd::Pair { code, as_device } => {
            let code = code.concat();
            pair_cmd((!code.is_empty()).then_some(code.as_str()), as_device.as_deref())
        }
        Cmd::Peers => peers(),
        Cmd::Wake { device } => wake(&device),
        Cmd::Serve => serve(),
        Cmd::Brightness { value } => percent("亮度", vcp::BRIGHTNESS, value),
        Cmd::Volume { value } => percent("音量", vcp::VOLUME, value),
        Cmd::Detect => detect(),
        Cmd::Init { force, print } => init(force, print),
    }
}

fn list() -> Result<()> {
    let cfg = Config::load()?;
    let statuses = core::status(&cfg);
    if statuses.is_empty() {
        println!("没有显示器通过 DDC/CI 应答（只有当前正在显示的电脑能控制显示器）。");
    }
    for s in &statuses {
        let extra = match (s.brightness, s.input) {
            (Some(b), Some(i)) => format!("{} · 亮度 {b}", input_name(i)),
            (None, Some(i)) => input_name(i),
            _ => s.error.clone().unwrap_or_default(),
        };
        println!("{}  \x1b[2m{}\x1b[0m", s.name, extra);
    }
    let showing: Vec<_> = statuses.iter().filter_map(|s| s.showing.clone()).collect();
    for d in &cfg.devices {
        let port = d.port.clone().unwrap_or_else(|| {
            cfg.monitors
                .first()
                .and_then(|m| m.inputs.get(&d.id))
                .map(|c| input_name(*c))
                .unwrap_or_default()
        });
        let on = showing.contains(&d.id);
        let me = d.id == cfg.this_device;
        println!(
            "  {} {} {} {} {}{}",
            if on { "\x1b[32m●\x1b[0m" } else { " " },
            pad(&d.id, 8),
            pad(&d.name, 14),
            pad(&port, 8),
            if on { "\x1b[32m正在显示\x1b[0m" } else { "" },
            if me { "  (本机)" } else { "" },
        );
    }
    Ok(())
}

/// Pad to a terminal column width, counting CJK characters as two columns.
fn pad(s: &str, width: usize) -> String {
    let cols: usize = s.chars().map(|c| if (c as u32) >= 0x1100 { 2 } else { 1 }).sum();
    format!("{s}{}", " ".repeat(width.saturating_sub(cols)))
}

fn switch(query: &str, remote: bool) -> Result<()> {
    let cfg = Config::load()?;
    let Some(dev) = cfg.find_device(query) else {
        let ids: Vec<_> = cfg.devices.iter().map(|d| d.id.as_str()).collect();
        bail!("没有叫 {query:?} 的设备（可选：{}）", ids.join(", "));
    };
    let name = |id: &str| cfg.device(id).map(|d| d.name.clone()).unwrap_or_else(|| id.to_string());
    let progress = |p: Progress| match p {
        Progress::Waking(d) => println!("唤醒 {} …", name(&d)),
        Progress::Awake(d, t) => println!("{} 已在线（{:.1}s）", name(&d), t.as_secs_f32()),
        Progress::Relaying(d) => println!("经由 {} 切换 …", name(&d)),
    };

    if remote {
        let peers = net::discover(&cfg, Duration::from_millis(800))?;
        let p = peers.iter().find(|p| p.on_screen).or(peers.first()).context("局域网里没有找到其他 BatonSwitch")?;
        progress(Progress::Relaying(p.device.clone()));
        let r = net::switch_request(&cfg, p.addr, &dev.id)?;
        if !r.ok {
            bail!("{}: {}", r.code.unwrap_or_default(), r.message.unwrap_or_default());
        }
        println!("已切换到 {}", dev.name);
        return Ok(());
    }

    match relay::switch_anywhere(&cfg, &dev.id, &progress)? {
        Route::Local(outcomes) => {
            for o in outcomes {
                if o.already {
                    println!("{}: 已经在显示 {}", o.monitor, dev.name);
                } else {
                    println!("{}: 切换到 {}（{}）… 已发送", o.monitor, dev.name, input_name(o.code));
                }
            }
        }
        Route::Relayed { via } => println!("已由 {} 切换到 {}", name(&via), dev.name),
    }
    Ok(())
}

struct CliHost;

impl net::Host for CliHost {
    fn approve(&self, from: &str, target: &str) -> bool {
        println!("{from} 请求把屏幕切到 {target}");
        true
    }
}

fn pair_cmd(code: Option<&str>, as_device: Option<&str>) -> Result<()> {
    if let Some(code) = code {
        let port = Config::port();
        let cfg = match pair::join(code, as_device, port)? {
            pair::Joined::Done(cfg) => cfg,
            pair::Joined::Choose { choices, .. } => {
                let list: Vec<_> = choices.iter().map(|d| format!("{}（{}）", d.id, d.name)).collect();
                bail!(
                    "认不出这台是哪一台。重新显示配对码，用 --as 指定：{}",
                    list.join("、")
                );
            }
        };
        let me = cfg.device(&cfg.this_device).map(|d| d.name.clone()).unwrap_or_default();
        println!("配对成功：这台电脑是 {me}，共 {} 台设备。", cfg.devices.len());
        println!("配置已写入 {}", Config::path()?.display());
        return Ok(());
    }

    let server = Server::start(Arc::new(CliHost)).map_err(|e| {
        e.context("BatonSwitch 应用可能正在运行：请用托盘菜单里的「配对新设备」")
    })?;
    let code = server.start_pairing()?;
    println!("在另一台电脑上运行：\n\n    batonswitch pair {} {}\n", &code[..3], &code[3..]);
    println!("配对码 2 分钟内有效，最多尝试 3 次。按 Ctrl-C 结束。");
    while server.pairing_code().is_some() {
        std::thread::sleep(Duration::from_millis(500));
    }
    println!("配对码已失效。");
    Ok(())
}

fn peers() -> Result<()> {
    let cfg = Config::load()?;
    let found = net::discover(&cfg, Duration::from_millis(900))?;
    let cache = Peers::load();
    for d in cfg.devices.iter().filter(|d| d.id != cfg.this_device) {
        let line = match found.iter().find(|p| p.device == d.id) {
            Some(p) => format!(
                "\x1b[32m在线\x1b[0m  {}{}",
                p.addr.ip(),
                if p.on_screen { "  正在显示" } else { "" }
            ),
            None => match cache.peers.get(&d.id) {
                Some(r) => format!(
                    "\x1b[2m离线\x1b[0m  上次 {} 前{}",
                    ago(now().saturating_sub(r.last_seen)),
                    if r.mac.is_some() { " · 可网络唤醒" } else { "" }
                ),
                None => "\x1b[2m从未见过\x1b[0m".into(),
            },
        };
        println!("  {} {}", pad(&d.name, 14), line);
    }
    Ok(())
}

fn ago(secs: u64) -> String {
    match secs {
        0..=89 => format!("{secs} 秒"),
        90..=5399 => format!("{} 分钟", secs / 60),
        5400..=172_799 => format!("{} 小时", secs / 3600),
        _ => format!("{} 天", secs / 86_400),
    }
}

fn wake(query: &str) -> Result<()> {
    let cfg = Config::load()?;
    let dev = cfg.find_device(query).with_context(|| format!("没有叫 {query:?} 的设备"))?;
    let mac = Peers::load().mac(&dev.id).map(str::to_string).with_context(|| {
        format!("还不知道 {} 的网卡地址：让它开着 BatonSwitch 被发现一次", dev.name)
    })?;
    net::wake(&mac)?;
    println!("已向 {}（{mac}）发送唤醒包", dev.name);
    Ok(())
}

fn serve() -> Result<()> {
    let cfg = Config::load()?;
    Server::start(Arc::new(CliHost))?;
    println!("BatonSwitch 中继已启动：TCP {} / UDP {}。按 Ctrl-C 结束。", cfg.network.port, cfg.network.port + 1);
    loop {
        std::thread::park();
    }
}

fn percent(label: &str, code: u8, value: Option<u16>) -> Result<()> {
    let cfg = Config::load()?;
    match value {
        Some(v) => {
            for (name, raw) in core::set_percent(&cfg, code, v)? {
                println!("{name}: {label} → {raw}");
            }
        }
        None => {
            for mut a in core::attached(Some(&cfg)).into_iter().filter(|a| a.config.is_some()) {
                let (cur, max) = a.monitor.get(code)?;
                println!("{}: {label} {cur} / {max}", a.name());
            }
        }
    }
    Ok(())
}

fn detect() -> Result<()> {
    let monitors = Monitor::enumerate();
    if monitors.is_empty() {
        println!("没有找到支持 DDC/CI 的显示器。");
        println!("检查：显示器菜单里的 DDC/CI 是否打开；是否经过扩展坞或转接头。");
    }
    for mut m in monitors {
        println!("{}  [{}]", m.label(), m.backend_id);
        if let Some(s) = &m.serial {
            println!("  序列号   {s}");
        }
        match m.input() {
            Ok(c) => println!("  当前输入 0x{c:02X} {}", input_name(c)),
            Err(e) => println!("  当前输入 读取失败：{e}"),
        }
        match m.supported_inputs() {
            Ok(codes) if !codes.is_empty() => {
                let list: Vec<_> = codes.iter().map(|c| format!("0x{c:02X} {}", input_name(*c))).collect();
                println!("  可切换   {}", list.join(", "));
            }
            Ok(_) => println!("  可切换   （capabilities 里没有列出 VCP 0x60）"),
            Err(e) => println!("  可切换   读取失败：{e}"),
        }
        for (label, code) in [("亮度", vcp::BRIGHTNESS), ("音量", vcp::VOLUME)] {
            if let Ok((cur, max)) = m.get(code) {
                println!("  {label}     {cur} / {max}");
            }
        }
    }
    Ok(())
}

fn init(force: bool, print: bool) -> Result<()> {
    let path = Config::path()?;
    if path.exists() && !force && !print {
        bail!("{} 已存在（用 --force 覆盖，或 --print 只打印）", path.display());
    }
    let cfg = core::detect_config()?;
    if print {
        print!("{}", cfg.to_toml()?);
        return Ok(());
    }
    let path = cfg.save()?;
    println!("已写入 {}", path.display());
    println!("打开它，把设备名字改成你的电脑（比如 \"Windows 主机\"）。");
    Ok(())
}
