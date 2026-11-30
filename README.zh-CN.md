<p align="center">
  <img src="src-tauri/icons/128x128@2x.png" width="104" alt="BatonSwitch">
</p>

<h1 align="center">BatonSwitch</h1>

<p align="center">一键切换显示器输入。</p>

<p align="center">
  <a href="https://github.com/locagdgz/BatonSwitch/releases/latest"><img src="https://img.shields.io/github/v/release/locagdgz/BatonSwitch?label=release&color=4ade80" alt="release"></a>
  <a href="https://github.com/locagdgz/BatonSwitch/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/locagdgz/BatonSwitch/ci.yml?label=CI" alt="CI"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/locagdgz/BatonSwitch?color=555" alt="MIT"></a>
</p>

<p align="center"><a href="README.md">English</a> · 简体中文</p>

<p align="center">
  <img src="assets/demo.gif" width="760" alt="三台电脑共用一台显示器：在 Ubuntu 上点 MacBook Pro，屏幕切到 Mac，再切到 Windows，最后切回来">
</p>

我的显示器接了一台 Windows、一台 Ubuntu 和一台 MacBook，每次换电脑都得伸手到显示器背后按键、翻菜单找输入源。BatonSwitch 把这件事放进了托盘：每台电脑装一个，点哪台，显示器就切到哪台。

支持 Windows、macOS 和 Linux。用 Rust 和 Tauri 写，面板用系统自带的网页引擎，不用注册账号，不连外网，也不需要额外的硬件。

## 原理

显示器可以通过视频线里的 DDC/CI 通道接收命令，调亮度的软件用的也是它。BatonSwitch 发送 VCP `0x60`（输入源）命令，效果和按显示器上的按键一样。画面不经过 BatonSwitch，分辨率、刷新率、HDR 都和直接插线一样。它不是远程桌面，也不是串流。

有一个限制：大多数显示器只听当前正在显示的那路输入。屏幕切走以后，你面前这台电脑就没法再把它切回来了。BatonSwitch 的做法是在局域网里找到正在显示的那台电脑，让它来切。所以在哪台电脑上都能切。

键盘鼠标不归它管。多通道蓝牙键鼠、USB 切换器、显示器自带的 KVM，都可以和它一起用。

## 功能

- 托盘面板列出每台电脑和它接的口，正在显示的那台有标记。
- 快捷键 `Ctrl` `Alt` `1` / `2` / `3`（macOS 上是 `⌃` `⌥`）。
- 在任意一台电脑上切换。请求经过别的电脑转发时，那台电脑屏幕中间会弹出 2 秒提示，按 `Esc` 可以取消。
- 网络唤醒：目标电脑在睡眠的话会先唤醒它，不会切到“无信号”。
- 亮度、音量滑块，同样走 DDC/CI。
- 命令行工具，方便接到脚本、Raycast、Stream Deck 上。

## 体积和占用

| | |
| --- | --- |
| macOS `.dmg` | 1.6 MB |
| Windows 安装程序 | 1.3 MB |
| Linux `.deb` | 1.8 MB |
| 命令行 `batonswitch` | 0.95 MB |
| 空闲时 CPU | 约 0.03% |
| 空闲时内存 | 约 30 MB（打开过面板后约 85 MB） |

面板打开时才创建（约 0.25 秒），关掉就销毁；后台不轮询显示器。数据在 Ubuntu 上实测。

## 安装

从 [Releases](https://github.com/locagdgz/BatonSwitch/releases/latest) 下载，共用显示器的每台电脑都要装。

| 系统 | 安装包 |
| --- | --- |
| Ubuntu / Debian | `.deb` |
| Fedora / openSUSE | `.rpm` |
| macOS（Apple Silicon） | `.dmg` |
| Windows 10 / 11 | `.exe` 或 `.msi` |

**Windows** 上运行 `.exe` 安装程序时，杀毒软件可能会把 `nsis_tauri_utils.dll` 隔离。这是误报：它是安装程序自带的辅助文件，没签名的 Tauri 安装包经常遇到。改用 `.msi` 安装就行，它不用这个文件。如果 SmartScreen 提示无法识别，点「更多信息」再点「仍要运行」。

命令行工具在 `batonswitch-cli-*.tar.gz` / `.zip` 里，解压后放进 `PATH`。

**Linux** 需要读写 `/dev/i2c-*` 的权限。大多数发行版上装了 `ddcutil` 就会带上 udev 规则。还不行的话，把自己加进 `i2c` 组，重新登录：

```bash
sudo apt install ddcutil && sudo usermod -aG i2c $USER
```

**macOS：** 安装包没有经过 Apple 公证，第一次打开会被拦。到「系统设置 → 隐私与安全性」里允许，或者运行：

```bash
xattr -dr com.apple.quarantine /Applications/BatonSwitch.app
```

**显示器：** 有些型号默认关着 DDC/CI，在 OSD 菜单里打开。

## 设置

在显示器正在显示的那台电脑上打开 BatonSwitch。它会读取显示器，自己完成设置：每个输入口对应一台设备，这台电脑按系统命名（“Ubuntu 电脑”“Mac”“Windows 电脑”）。

然后加入其他电脑：在已经设置好的那台打开面板，点右上角的设备按钮，再点「显示配对码」，在另一台电脑的面板里输入。它会拿到同一份配置和密钥，对应的设备也会换成它自己的名字。如果认不出那台接在哪个口上，会让你选一下。

要用网络唤醒，被唤醒的电脑需要在 BIOS 或系统设置里打开 Wake-on-LAN（macOS 叫「唤醒以供网络访问」），并且接网线。

想改设备名或接口名，编辑 `config.toml`：Linux 在 `~/.config/batonswitch/`，macOS 在 `~/Library/Application Support/batonswitch/`，Windows 在 `%APPDATA%\batonswitch\`。显示器经常把 USB-C 报成第二个 DisplayPort，以实际切过去的结果为准。可以参考 [`config.example.toml`](config.example.toml)。

## 命令行

| 命令 | |
| --- | --- |
| `batonswitch list` | 显示器、设备，以及现在显示的是哪台 |
| `batonswitch switch mac` | 切到 `mac`（也可以用名字或快捷键数字） |
| `batonswitch brightness 70` | 设置亮度；不带数字就是读取 |
| `batonswitch volume 40` | 显示器扬声器音量 |
| `batonswitch peers` | 局域网里配对过的电脑，在线还是睡眠 |
| `batonswitch wake win` | 发送网络唤醒 |
| `batonswitch pair` / `batonswitch pair 482 913` | 显示配对码 / 用配对码加入 |
| `batonswitch detect` | 每台显示器的 DDC/CI 原始信息 |
| `batonswitch serve` | 只跑局域网中继，不开界面（给没有桌面的机器） |

GNOME 在 Wayland 下不允许应用注册全局快捷键。可以在「设置 → 键盘 → 自定义快捷键」里绑定 `batonswitch-app switch win` 这样的命令，它会交给正在运行的 BatonSwitch 执行。

## 兼容性

测过的组合：

| 显示器 | 电脑 | 结果 |
| --- | --- | --- |
| Redmi A27Q（DP `0x0F`、Type-C `0x10`、HDMI `0x11`） | Ubuntu 26.04，AMD 核显，DP | 切换、亮度、音量、局域网中继都正常 |

macOS 和 Windows 版本由 CI 构建，还没在真机上跑过。如果你试了，欢迎开 issue 说一下显示器型号和结果。

切不动的常见原因：显示器关了 DDC/CI；中间接了扩展坞、部分 USB-C 转接头或 DisplayLink（它们不转发 DDC）；笔记本自带的屏幕（本来就没有输入源可切）。

## 安全

只有配对过的电脑能切换你的屏幕。配对用 6 位码加 SPAKE2，局域网里旁听的人拿不到能离线暴力破解的数据；配对码 2 分钟内有效，最多试 3 次。之后每个请求都用共享密钥做 HMAC-SHA256 签名，带时间戳和随机数，过期、重放或签名不对的请求直接丢弃。密钥存在配置文件里，权限是 `600`。

端口：TCP `47820`（请求和配对），UDP `47821`（发现）。只在局域网里用，不要映射到公网。

## 从源码构建

需要 Rust stable。Linux 上还要：

```bash
sudo apt install libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev libxdo-dev pkg-config libudev-dev
```

```bash
cargo build --release -p batonswitch-cli    # target/release/batonswitch
cargo build --release -p batonswitch-app    # target/release/batonswitch-app
```

安装包用 Tauri CLI 打：`cargo install tauri-cli --version "^2" && cargo tauri build`。推一个 `v*` 标签，GitHub Actions 会构建三个平台的安装包和命令行，放到一个草稿 Release 里。

```
crates/core   DDC/CI、配置、局域网中继、配对
crates/cli    batonswitch 命令行
src-tauri     托盘应用（Tauri 2）
ui/           面板和交接提示（纯 HTML/CSS/JS）
assets/       图标、演示动画源文件和录制脚本
```

演示动画用 [Stageshow](https://benji.org/stageshow) 制作，源文件在 `assets/demo/`。

## License

[MIT](LICENSE)
