<p align="center">
  <img src="src-tauri/icons/128x128@2x.png" width="104" alt="BatonSwitch">
</p>

<h1 align="center">BatonSwitch</h1>

<p align="center">Switch your monitor's input with one click.</p>

<p align="center">
  <a href="https://github.com/locagdgz/BatonSwitch/releases/latest"><img src="https://img.shields.io/github/v/release/locagdgz/BatonSwitch?label=release&color=4ade80" alt="release"></a>
  <a href="https://github.com/locagdgz/BatonSwitch/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/locagdgz/BatonSwitch/ci.yml?label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/locagdgz/BatonSwitch?color=555" alt="MIT"></a>
</p>

<p align="center">English · <a href="README.zh-CN.md">简体中文</a></p>

<p align="center">
  <img src="assets/demo.gif" width="760" alt="Three computers on one monitor: clicking MacBook Pro on Ubuntu switches the screen to the Mac, then Windows, then back">
</p>

I have one monitor plugged into a Windows desktop, an Ubuntu desktop and a MacBook. Changing computers meant reaching behind the monitor and going through the OSD menu every time. BatonSwitch puts that in the tray: install it on each computer, click the one you want, and the monitor switches to it.

It runs on Windows, macOS and Linux. It's written in Rust with Tauri, uses the system's own web view for the panel, and doesn't need an account, the internet or any extra hardware.

## How it works

Monitors accept commands over the video cable through DDC/CI, the same channel brightness tools use. BatonSwitch sends VCP `0x60` (input source), which does exactly what the button on the monitor does. The picture never goes through BatonSwitch, so resolution, refresh rate and HDR are the same as with the cable alone. It is not remote desktop or streaming.

There is one catch. Most monitors only listen to the input they're currently showing, so once the screen has moved to another computer, the one you're sitting at can no longer switch it back. BatonSwitch handles this over your local network: it asks the computer that is on screen to do the switch. You can switch from any of them.

Keyboard and mouse aren't handled. Multi-device Bluetooth keyboards and mice, a USB switch, or the monitor's built-in KVM all work alongside it.

## Features

- Tray panel listing every computer and the port it's on, with the one on screen marked.
- Shortcuts `Ctrl` `Alt` `1` / `2` / `3` (`⌃` `⌥` on macOS).
- Switch from any computer. When the request goes through another machine, that machine shows a 2-second notice in the middle of its screen; `Esc` cancels it.
- Wake-on-LAN: if the target is asleep, it's woken first, so you don't land on "No signal".
- Brightness and volume sliders, also over DDC/CI.
- A command-line tool for scripts, Raycast, Stream Deck and the like.

## Size and resource use

| | |
| --- | --- |
| macOS `.dmg` | 1.6 MB |
| Windows installer | 1.3 MB |
| Linux `.deb` | 1.8 MB |
| `batonswitch` CLI | 0.95 MB |
| CPU when idle | about 0.03% |
| Memory when idle | about 30 MB (about 85 MB once the panel has been opened) |

The panel is created when you open it (about 0.25 s) and destroyed when you close it. Nothing polls the monitor in the background. Measured on Ubuntu.

## Install

Download from [Releases](https://github.com/locagdgz/BatonSwitch/releases/latest) and install it on every computer that shares the monitor.

| System | Package |
| --- | --- |
| Ubuntu / Debian | `.deb` |
| Fedora / openSUSE | `.rpm` |
| macOS (Apple Silicon) | `.dmg` |
| Windows 10 / 11 | `.exe` or `.msi` |

**Windows** may quarantine `nsis_tauri_utils.dll` while the `.exe` installer runs. That's a false positive on a helper the installer uses, common with unsigned Tauri installers. Use the `.msi` instead: it doesn't use that helper. If SmartScreen says the app is unrecognized, click More info, then Run anyway.

The command-line tool is in `batonswitch-cli-*.tar.gz` / `.zip`. Unpack it somewhere on your `PATH`.

**Linux** needs access to `/dev/i2c-*`. Installing `ddcutil` sets up the udev rule on most distributions. If it still doesn't work, add yourself to the `i2c` group and log in again:

```bash
sudo apt install ddcutil && sudo usermod -aG i2c $USER
```

**macOS:** the app isn't notarized, so the first launch is blocked. Allow it in System Settings → Privacy & Security, or run:

```bash
xattr -dr com.apple.quarantine /Applications/BatonSwitch.app
```

**The monitor:** some ship with DDC/CI turned off. Turn it on in the OSD menu.

## Setup

Open BatonSwitch on the computer the monitor is showing. It reads the monitor and sets itself up: each input becomes a device, and this computer is named after its system ("Ubuntu 电脑", "Mac", "Windows 电脑"). The app's text is in Chinese for now.

Then add the other computers. On the one that's set up, open the panel, click the devices button at the top right and "显示配对码" (show pairing code). Type the code into the panel on the other computer. It gets the same config and key, and its device takes its real name. If BatonSwitch can't tell which input that computer is on, it asks you to pick.

For Wake-on-LAN, the computer being woken needs it enabled in BIOS or system settings ("Wake for network access" on macOS) and a wired connection.

To rename devices or ports, edit `config.toml`: `~/.config/batonswitch/` on Linux, `~/Library/Application Support/batonswitch/` on macOS, `%APPDATA%\batonswitch\` on Windows. Monitors often report USB-C as a second DisplayPort, so trust what you see when you switch. [`config.example.toml`](config.example.toml) is a working example.

## Command line

| Command | |
| --- | --- |
| `batonswitch list` | Monitors, devices, and which one is on screen |
| `batonswitch switch mac` | Switch to `mac` (by id, name or shortcut digit) |
| `batonswitch brightness 70` | Set brightness; without a number, read it |
| `batonswitch volume 40` | Monitor speaker volume |
| `batonswitch peers` | Paired computers on the network, awake or asleep |
| `batonswitch wake win` | Send Wake-on-LAN |
| `batonswitch pair` / `batonswitch pair 482 913` | Show a pairing code / join with one |
| `batonswitch detect` | Raw DDC/CI info for each monitor |
| `batonswitch serve` | Run only the network relay, no UI (for headless machines) |

The CLI's help text is in Chinese for now.

GNOME on Wayland doesn't let apps register global shortcuts. Bind a custom shortcut in Settings → Keyboard to a command like `batonswitch-app switch win`; it's passed to the running app.

## Compatibility

Tested:

| Monitor | Computer | Result |
| --- | --- | --- |
| Redmi A27Q (DP `0x0F`, Type-C `0x10`, HDMI `0x11`) | Ubuntu 26.04, AMD iGPU, DP | Switching, brightness, volume and relay all work |

The macOS and Windows builds come from CI and haven't been run on real hardware yet. If you try it, please open an issue with your monitor model and how it went.

When switching does nothing, the usual reasons are DDC/CI being off in the monitor, a dock, some USB-C adapters or DisplayLink in between (they don't pass DDC through), or a laptop's built-in screen, which has no inputs to switch.

## Security

Only paired computers can switch your screen. Pairing uses a 6-digit code with SPAKE2, so someone listening on the network gets nothing they can brute-force offline; a code is valid for 2 minutes and allows 3 attempts. After that, every request is signed with HMAC-SHA256 using the shared key, with a timestamp and a nonce, and anything expired, replayed or wrongly signed is dropped. The key is stored in the config file with mode `600`.

Ports: TCP `47820` (requests and pairing) and UDP `47821` (discovery). They're meant for your LAN; don't forward them to the internet.

## Building

Rust stable. On Linux you also need:

```bash
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev libxdo-dev pkg-config libudev-dev
```

```bash
cargo build --release -p batonswitch-cli    # target/release/batonswitch
cargo build --release -p batonswitch-app    # target/release/batonswitch-app
```

Installers are built with the Tauri CLI: `cargo install tauri-cli --version "^2" && cargo tauri build`. Pushing a `v*` tag makes GitHub Actions build all three platforms plus the CLI and attach them to a draft release.

```
crates/core   DDC/CI, config, LAN relay, pairing
crates/cli    the batonswitch command
src-tauri     tray app (Tauri 2)
ui/           panel and handover notice (plain HTML/CSS/JS)
assets/       icon, demo animation source and recording scripts
```

The demo animation was made with [Stageshow](https://benji.org/stageshow); its source is in `assets/demo/`.

## License

[MIT](LICENSE)
