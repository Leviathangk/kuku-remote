<div align="center">
  <a href="https://yc.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu 远程 Logo" />
  </a>

  <h1>KuKu 远程</h1>

  <p>
    <strong>开源 · 全链路端到端加密 · 144 Hz 全平台低延迟远程桌面、免 SSH 持久终端与 AI MCP 网关</strong>
  </p>

  <p>
    <a href="https://github.com/kukuvm/kuku-remote/actions/workflows/ci.yml"><img src="https://github.com/kukuvm/kuku-remote/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
    <a href="https://github.com/kukuvm/kuku-remote/actions/workflows/release.yml"><img src="https://github.com/kukuvm/kuku-remote/actions/workflows/release.yml/badge.svg" alt="Release" /></a>
    <a href="https://github.com/kukuvm/kuku-remote/releases/latest"><img src="https://img.shields.io/github/v/release/kukuvm/kuku-remote?color=6366f1&amp;label=release" alt="GitHub Release" /></a>
    <a href="./LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0--only-0ea5e9.svg" alt="License: AGPL-3.0-only" /></a>
    <img src="https://img.shields.io/badge/built_with-Rust-f97316.svg?logo=rust&amp;logoColor=white" alt="Built with Rust" />
    <img src="https://img.shields.io/badge/platforms-Win%20%7C%20macOS%20%7C%20Linux%20%7C%20Android%20%7C%20iOS%20%7C%20Web-22c55e.svg" alt="Platforms" />
  </p>

  <p>
    <a href="https://yc.kukuvm.com"><strong>国内官网 (yc.kukuvm.com)</strong></a> · <a href="https://remote.kukuvm.com"><strong>国际官网</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>网页版主控</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>开源自建中继 (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>安全架构与签名验真</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <strong>简体中文</strong> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.ja.md">日本語</a> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <a href="./README.fr.md">Français</a> · <a href="./README.es.md">Español</a> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/zh/home.png" alt="KuKu 远程桌面端首页（全景工作台）" width="900" />
  <br />
  <sub>本文所有截图与动图均由虚构演示数据渲染生成，不包含任何真实账号、设备或 IP。生成方式见 <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">重新生成 README 截图</a>。</sub>
</p>

**KuKu 远程** 是基于 **Rust** 构建的开源远程桌面，覆盖 **Windows、macOS、Linux、Android、iOS / iPadOS 与浏览器**：桌面画面最高 **144 Hz**，手机免 Root 远控，并提供**无需 SSH 的不断连远程终端**与面向 AI Agent 的 **MCP 网关**。另有纯 CPU 渲染的 **KuKu 远程 Lite 版**，让 Windows 7、macOS 11、glibc 2.28 的老旧 Linux（含统信 UOS 20 / 银河麒麟 V10 SP1）也能接入。

> [!IMPORTANT]
> **为什么开源客户端？** 远控软件需要录屏、无障碍触控、系统服务与终端等最高级别权限，“敢不敢装”取决于透明度。我们将**全平台客户端**、底层协议库与 **[`kuku-relay` 中继服务端](https://github.com/kukuvm/kuku-relay)** 完整开源，所有官方安装包都由本仓库通过 GitHub Actions 从公开源码编译，并附带可校验的 **GitHub 构建溯源证明（Artifact Attestation）**。

<p align="center">
  <sub><strong><a href="#版本一览">版本一览</a> · <a href="#动态演示">动态演示</a> · <a href="#功能导览">功能导览</a> · <a href="#kuku-远程-lite-版">KuKu 远程 Lite 版</a> · <a href="#连接方式与私有化部署">连接方式与私有化部署</a> · <a href="#安全模型">安全模型</a> · <a href="#下载与验真">下载与验真</a> · <a href="#版本更新">版本更新</a> · <a href="#仓库结构">仓库结构</a> · <a href="#从源码编译与参与贡献">从源码编译与参与贡献</a></strong></sub>
</p>

---

## 版本一览

| 版本 | 运行平台 | 控制别人 | 被别人控制 | 适合场景 |
|---|---|:---:|:---:|---|
| **KuKu 远程**（完整版，Tauri 2 + React） | Windows 10/11、macOS 12.3+、Linux x64 / ARM64 | ✅ | ✅ | 想要全部能力：全景工作台、屏幕墙、终端、文件传输、工具箱、无线副屏 |
| **KuKu 远程 Lite**（纯 CPU `cpui`，无 WebView） | Windows 7 SP1–11、macOS 11+、Linux glibc ≥ 2.28（统信 UOS 20、麒麟 V10 SP1、Debian 10+、Ubuntu 20.04+） | ✅ | ✅ | 老旧或受限电脑，无 WebView2 / WebKitGTK，资源占用极小 |
| **Android**（`full` / `controller` / `agent`） | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | 手机控电脑，或免 Root 让手机被控（10 指不断触；不支持 Android 9 及以下、32 位 `armeabi-v7a` 或仅 x86 模拟器） |
| **iOS / iPadOS** | iOS 14+ | ✅ | 仅屏幕共享 | iPhone / iPad 主控，支持妙控键盘、分屏与桌面小组件 |
| **网页版主控** | 现代浏览器（[web-remote.kukuvm.com](https://web-remote.kukuvm.com)） | ✅ | — | 借用或受管电脑上零安装使用 |
| **`kuku-remote-agent` + `kuku` 命令行** | 无桌面 Linux x86_64 / aarch64、macOS | 通过 CLI | ✅（终端 / 文件 / MCP） | 服务器、脚本与 AI Agent |
| **HarmonyOS NEXT**（预览） | `src-ohos/` + `ohos/` | ✅ | 屏幕共享 | 需自行编译，暂未提供发布包 |

---

## 动态演示

<div align="center">
<table>
  <tr>
    <th align="center">远程桌面舞台</th>
    <th align="center">免 SSH 远程终端</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/zh/demo-stage.gif" alt="进入远程桌面并切换画质" width="440" /></td>
    <td align="center"><img src="./assets/readme/zh/demo-terminal.gif" alt="tmux 与 AI CLI 持久终端" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu 远程 Lite —— 一键连接、切换画质、全屏自动隐藏顶栏</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/zh/demo-lite.gif" alt="KuKu 远程 Lite 远控演示" width="720" /></td>
  </tr>
</table>
</div>

---

## 功能导览

### 首页与设备管理

<table>
  <tr>
    <th align="center">全景工作台首页</th>
    <th align="center">多端同步设备管理</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/zh/home.png" alt="全景工作台首页" /></td>
    <td width="50%"><img src="./assets/readme/zh/devices.png" alt="设备管理" /></td>
  </tr>
</table>

- **六大一级视图**：首页 · 设备管理 · 远程连接 · 文件传输 · 屏幕墙 · 工具箱。
- **全景工作台**（也可切回**经典精简**）：设备主卡展示系统、分辨率、刷新率与当前链路；实时**显示屏快照**；2×4 **快捷工具**（远程重启、关机、锁屏、终端、录屏、截屏、发送 / 接收文件）；实时 **CPU / 内存 / 磁盘 / 网速**；以及**常用设备**。
- **设备管理**：按名称、备注或 IP 搜索；支持**备注**、**星标常用**、**自定义分组**、“离线 · 3 小时前”时间提示，并区分 Windows、macOS、Linux、Android、iOS / iPadOS、鸿蒙、KuKuVM 与浏览器（Chrome / Safari / Firefox / Edge）设备图标。备注、常用与偏好在你的设备之间实时同步。
- **虚拟设备（KuKuVM）**：[KuKuVM](https://kukuvm.com) 安卓虚拟机与实体设备并列显示，可远程开机，APK 静默安装。

### 随时随地连接

<p align="center"><img src="./assets/readme/zh/remote-connect.png" alt="远程连接" width="900" /></p>

- 输入 **9 位设备码**、局域网 IP 或主机名，配合 **5 分钟动态安全码**或**自定义连接密码**即可连接；登录同一账号的设备之间免确认直连。
- 支持**局域网自动发现**、**常用设备**、**扫码登录**（信任设备 / 临时设备，闲置自动退出）、第三方 OAuth 登录，以及配合自建中继的**私有云（免登录）**模式。
- 自动并发竞速选路：**局域网直连 → 公网 P2P（KRP-UDP）→ 自建中继 → 官方多通道中继**，并以彩色标签显示当前链路。NAT 类型识别、端口步长预测与生日悖论打洞，让 P2P 在大多数路由器、Clash / TUN Fake-IP、Tailscale、EasyTier 环境下依然可用。
- 支持全局或单设备**强制中继**、UDP 被限速网络的纯 TCP / WSS 模式、**固定 P2P 监听端口**（可选 UPnP / NAT-PMP / PCP 自动映射与 DDNS），以及可配置的**网络代理**。

### 远程桌面舞台

<p align="center"><img src="./assets/readme/zh/stage.png" alt="远控舞台与控制中心" width="900" /></p>

- 硬件编码**最高 144 fps**（Windows DXGI → WGC → GDI 采集 + Media Foundation H.264，macOS ScreenCaptureKit + VideoToolbox，Linux X11 / Wayland），并支持 HDR 色调映射。
- **画质档位**（智能自动、原画、超清、高清、流畅、极速、省流）可按设备或全局设置；**画面缩放**支持自适应 / 1:1 / 拉伸 / 自定义（50–200%），并可调节被控端**系统缩放倍率**、分辨率模式，画面溢出时显示**实时小地图**。
- **多显示器**：显示器标签切换、全部显示器视图、每屏独立窗口、最多 4 块**虚拟扩展屏**，以及把平板、手机或笔记本变成扩展屏的**无线副屏**。
- **Chrome 式多标签**：把会话拖出成为独立窗口、再拖回合并；可保留主窗口，也可让主窗口自动收起。
- **键盘体验**：Mac ↔ Windows 修饰键映射（智能混合 / 严格直通 / 全互换）、拦截系统快捷键（Win、Alt+Tab、Cmd+Tab、Cmd+Space…）、F1–F12 透传、触控板手势透传、Ctrl+Alt+Del 与锁屏快捷键。
- **远端声音**、**智能剪贴板**（文本、图片与文件，双向复制粘贴与拖放）、**录屏与截屏**，以及多种顶栏模式（智能 / 固定 / 下拉条 / 锁定隐藏 + 悬浮球）。

### 屏幕墙

<p align="center"><img src="./assets/readme/zh/screen-wall.png" alt="屏幕墙" width="900" /></p>

以自动 / 2×2 / 3×3 / 4×4 宫格同时监看多台设备，支持适应 / 填充、1–5 秒刷新、自动连接与一键全部息屏 / 唤醒。无桌面服务器显示为终端卡片；双击任意卡片即可打开独立的 60–144 Hz 远控窗口。

### 免 SSH 终端、MCP 网关与命令行

<p align="center"><img src="./assets/readme/zh/terminal.png" alt="免 SSH 远程终端" width="900" /></p>

- 多标签持久 **PTY 终端**（PowerShell、zsh、bash），支持分屏，**断线不丢会话**；无需暴露 SSH 端口，可走上述所有链路，无桌面 Linux 服务器只需约 6 MB 的静态 `kuku-remote-agent`。
- 专为 **Claude Code、Codex、Gemini CLI 与 tmux** 优化：Shift+Enter、括号粘贴、0 ms 带外 Ctrl+C、256 KiB 流控、手机快捷符号栏，以及远程服务器 CLI 登录用的本地 **OAuth 回调隧道**。
- **MCP 网关**（`127.0.0.1:17581` 或 `kuku mcp stdio`）提供 41 个 `kuku_*` 工具，支持观察 / 后台 / 操作三种模式、被控端分项开关、人工**一键暂停**热键与审计日志。
- **`kuku` 命令行**：`kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …`，方便脚本与自动化。

### 文件传输与 APK 安装

<p align="center"><img src="./assets/readme/zh/files.png" alt="双栏文件传输" width="900" /></p>

双栏端到端加密文件管理器，分块传输，可在两栏之间直接拖拽。`.apk` 与 `.apks` 分包会先离线解析校验，再推送到安卓手机或 KuKuVM（KuKuVM 静默安装）。

### 工具箱与端口映射

<p align="center"><img src="./assets/readme/zh/toolbox.png" alt="工具箱" width="900" /></p>

终端、无线副屏、文件传输、屏幕墙、APK 安装与 **AI MCP 网关与安全中心**集中在一处。**端口映射**可通过加密会话转发 TCP 端口（`-L`）或 SOCKS5 代理（`-D`），支持云同步、JSON 导入导出与被控端策略。

### 安全与隐私

<p align="center"><img src="./assets/readme/zh/settings-security.png" alt="被控安全设置" width="900" /></p>

- 被控验证：动态安全码、自定义密码、**手动确认**、同账号也可要求验证，以及**已配对信任主控**。
- **隐私防窥黑屏**（Ctrl+Alt+Shift+B）在远控时关闭被控端物理屏幕并隐藏鼠标；可在设置中**默认开启**，并支持**断开远控后自动锁屏**，均按设备记忆。
- 被控端**连接提示条**（含紧急断开）、开启被控前的**防诈骗提醒**、移动端**应用锁**（PIN / 手势 / 生物识别）、一键隐藏全部窗口的**老板键**、访客关机重启限制，以及本地安全审计日志。

### 个性化

<table>
  <tr>
    <th align="center">主题与个性化外观</th>
    <th align="center">应用内官方公告</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/zh/settings-appearance.png" alt="外观设置" /></td>
    <td width="50%"><img src="./assets/readme/zh/announcements.png" alt="官方公告弹窗" /></td>
  </tr>
</table>

浅色 / 深色 / 跟随系统、多款强调色与自定义取色、五种基础色、可调圆角、纯色或渐变按钮、全景 / 经典首页布局，统一在**设置 → 通用**中调整。点击铃铛即可就地查看官方公告，**关于 → 版本更新记录**实时拉取。

### 移动端主控

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/zh/mobile-devices.png" alt="移动端设备列表" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/zh/mobile-stage.png" alt="移动端远控画面" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/zh/mobile-profile.png" alt="移动端我的" width="230" /></td>
  </tr>
</table>

- **触屏直控**或**鼠标指针**两种模式，三态**虚拟鼠标**与滚动摇杆，放大后单指平移，完整 **PC 键盘**与 Termux 风格双排快捷键栏。
- 自动 / 横屏 / 竖屏方向，切到其他应用时自动**画中画**；**应用**页可远程启动安卓 / KuKuVM 应用，并固定为桌面快捷方式（电脑 `.lnk` / `.app` / `.desktop`、安卓快捷方式、iOS 小组件）。
- **安卓三版本**：`controller`（纯主控，CI 经 `aapt2` 校验零敏感权限）、`agent`（免 Root 被控，10 指无障碍手势合成、应用内录音、APK 安装、AMOLED 伪息屏挂机）与 `full`（二合一）。

---

## KuKu 远程 Lite 版

<p align="center"><img src="./assets/readme/zh/lite-remote.png" alt="KuKu 远程 Lite 设备列表" width="900" /></p>

**KuKu 远程 Lite** 是基于 [`cpui`](https://github.com/DEEIX-AI/cpui) 构建的原生纯 CPU 渲染版本：**不依赖 WebView2、WebKitGTK 或显卡驱动**，单文件体积小，并与完整版共用同一套 Rust 引擎（`kuku-remote-backend`）、账号、书签与中继配置。

| 平台 | 最低要求 |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64（含 Server 2008 R2+），无需 WebView2 |
| macOS | macOS 11 Big Sur 及以上，Apple 芯片与 Intel |
| Linux | x64 / ARM64，glibc ≥ 2.28 —— 统信 UOS 20、银河麒麟 V10 SP1、Debian 10+、Ubuntu 20.04+；无需 GTK / WebKitGTK |

<details>
  <summary><strong>📸 展开查看 KuKu 远程 Lite 全部 6 张界面截图（远控顶栏、无边框全屏、被控、中继、服务与深色主题）</strong></summary>

<table>
  <tr>
    <th align="center">远控画面与控制顶栏</th>
    <th align="center">无边框全屏（顶栏自动隐藏）</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/zh/lite-stage.png" alt="Lite 远控画面" /></td>
    <td><img src="./assets/readme/zh/lite-stage-fullscreen.png" alt="Lite 全屏" /></td>
  </tr>
  <tr>
    <th align="center">被控 —— 让别人控制我</th>
    <th align="center">中继与私有云</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/zh/lite-host.png" alt="Lite 被控页" /></td>
    <td><img src="./assets/readme/zh/lite-relay.png" alt="Lite 中继页" /></td>
  </tr>
  <tr>
    <th align="center">服务、更新与诊断</th>
    <th align="center">深色主题</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/zh/lite-service.png" alt="Lite 服务页" /></td>
    <td><img src="./assets/readme/zh/lite-remote-dark.png" alt="Lite 深色主题" /></td>
  </tr>
</table>
</details>

- **远控**：账号设备按**在线 / 离线**分组，一键**连接**；同时支持局域网、私有云与直接地址连接。
- **远控画面**：自适应 / 1:1、多显示器切换、30 / 60 fps，画质按链路自动选择（局域网原画、P2P 超清、中继均衡）并可在顶栏随时切换，剪贴板同步、Ctrl+Alt+Del，以及**无边框全屏**：鼠标贴近屏幕顶部时呼出顶栏，移开自动收起（也可固定顶栏）。
- **被控**：开启 / 暂停被控、设备码与动态安全码、连接确认、信任主控与 MCP 开关；作为被控端时依然可为完整版提供终端、文件与 MCP 服务。
- **账号 / 中继 / 服务**：密码或扫码登录、自建中继与加密分享码、私有云、网络代理、仅局域网 / 仅中继模式、后台服务、开机自启、智能更新与诊断日志。关闭窗口即干净退出，托盘驻留为可选项。
- **Lite 刻意不包含**：全景工作台、屏幕墙、图形化文件传输与终端工作台、界面热更新与移动端 —— 这些请使用完整版。

---

## 连接方式与私有化部署

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="KuKu 远程三级智能传输与端到端加密架构图" width="880" />
</p>

1. **Tier 0 局域网 / 公网 P2P（`KRP-UDP`，永久免费不限速）**：并发竞速、UPnP / PCP / NAT-PMP、XOR 前向纠错与 NACK / TLP 尾包重传，局域网延迟通常 3–15 ms。
2. **Tier 1 私有自建中继（永久免费不限速）**：一行命令在 VPS、软路由或 NAS 部署 [`kuku-relay`](https://github.com/kukuvm/kuku-relay)（systemd / Docker / compose，客户端内置部署向导自动生成命令），最多 16 条并行条带通道 + KRP-UDP 转发，内置 STUN 支持免登录 P2P 打洞。
3. **Tier 2 官方设备网格**：登录账号即可跨网自动穿透，并由多通道中继兜底（闲置 VPS 也可接入控制中心成为社区贡献节点）。

自建中继可通过**加密分享码**（`kuku-relay://enc1/…`）一键导入，并可选在你的设备间同步（端到端加密或仅元数据）。当自建中继不可达时，客户端会**先征得你的同意**再回落到官方中继。

---

## 安全模型

- **全链路强制端到端加密**：`X25519` 密钥交换 + `HKDF-SHA256` + `ChaCha20-Poly1305`，并以 `Ed25519` 钉扎被控端身份；中继只能看到密文，被控端身份变更必须显式重新信任。
- **默认拒绝**：未绑定账号且未设置强凭据时被控端拒绝监听；未加密会话一律拒绝输入、文件、剪贴板与终端指令。
- **透明构建**：安装包由本仓库编译并附带签名溯源，固定签名身份保证升级后系统权限不丢失。详细说明与签名指纹见 [`SECURITY.md`](./SECURITY.md)。

---

## 下载与验真

前往 **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** 下载（国内推荐高速镜像 **[yc.kukuvm.com](https://yc.kukuvm.com)**）：

| 平台 | 安装包 | 说明 |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | 完整版，含登录前服务与 UAC 安全桌面支持 |
| macOS 12.3+（Apple 芯片 / Intel） | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | 拖入“应用程序”即可安装；固定签名，升级不丢录屏与辅助功能权限 |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | 主控 + 被控（X11 / Wayland） |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | 主控 + 被控 |
| **Lite** —— Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | 单文件，无需 WebView2 |
| **Lite** —— macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg`（另有 `.tar.gz`） | Apple 芯片 / Intel |
| **Lite** —— Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb`（另有 `.tar.gz`） | glibc ≥ 2.28，支持统信 UOS 20 / 麒麟 V10 SP1 |
| 无桌面守护端 | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | 单文件免安装，提供终端、文件与 MCP |
| 命令行 | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` 与 `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | 签名指纹见 [`SECURITY.md`](./SECURITY.md)；不支持 Android 9 及以下、32 位 `armeabi-v7a` 或仅 x86 模拟器 |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | 未签名，适用于自签工具安装 |

Linux 一行命令安装 / 升级（自动识别 root 系统服务或免 sudo 用户态守护进程）：

```bash
curl -fsSL https://yc.kukuvm.com/install.sh | bash
```

使用 GitHub 官方 CLI 校验安装包确由本仓库源码编译生成：

```bash
gh attestation verify <下载的安装包路径> --repo kukuvm/kuku-remote
```

---

## 版本更新

官方桌面版采用三轨更新：秒级 **界面热更新**（带启动防变砖看门狗）、静默 **核心补丁** 与完整安装包，全部使用 Ed25519 签名并通过 IPC ABI 兼容校验。从源码自行编译时会自动设置 `KUKU_IS_COMMUNITY_BUILD=1` 关闭分轨热更新，官方更新不会覆盖你的修改；移动端自编译包会自动追加 `.oss` 包名后缀，可与官方版共存。

---

## 仓库结构

```text
.
├── Cargo.toml        # 独立 Rust 工作区（AGPL-3.0-only）
├── VERSION           # 构建版本号 X.Y.Z.BBB
├── crate/            # KRP v1 传输、KRP-UDP（FEC/NACK）、X25519 端到端加密、PTY 与 MCP 核心
├── backend/          # kuku-remote-backend：完整版与 Lite 共用引擎（采集、编码、被控、凭据保险箱）
├── src/              # React 19 + TypeScript 界面（桌面、移动端与网页版主控）
├── src-tauri/        # Tauri 2 外壳：命令、窗口、托盘、老板键、键盘钩子与移动端入口
├── src-lite/         # KuKu 远程 Lite：纯 CPU cpui 界面
├── web-wasm/         # 网页版主控的纯 Rust WASM 加密与 APK 微内核
├── agent-cli/        # 无桌面守护进程（kuku-remote-agent）
├── cli/              # kuku 命令行（kuku remote …、kuku mcp stdio）
├── plugins/          # 原生 Kotlin（安卓三版本）与 Swift（iOS）插件
├── src-ohos/, ohos/  # HarmonyOS NEXT 运行时（预览）
├── assets/           # README 截图与 macOS DMG 安装背景
└── scripts/          # 打包、兼容性校验与 README 演示截图脚本
```

## KuKu 开源仓库矩阵

| 仓库 | 职责 |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | 私有自建与社区贡献中继服务端 |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | 零堆分配无损屏幕图块编解码、4 相位旋转脏区差分与 SIMD/WASM 微内核 |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | `KRP v1` 二进制帧编解码与协议契约库 |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | 多点触控、键位映射、宏与输入领域模型库 |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | 纯 Rust APK / APKS / AXML / ARSC 解析库 |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | 官方扩展插件集（远程终端、屏幕墙、端口/目录映射、MCP 网关、PIV 硬件鉴权、应用启动器、KuKuVM） |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | 零运行时依赖 TypeScript / Rust（`no_std` WASM + Sidecar）插件开发 SDK、ABI v1.6.0 规范与 CLI |

> **开源边界**：KuKu 远程全部客户端（完整版、Lite、网页版、移动端）、`kuku-remote-agent`、命令行、协议 / APK 底层库与 `kuku-relay` 均已开源；官方托管的 KuKu Cloud 控制面与 macOS [KuKuVM](https://kukuvm.com) 虚拟化引擎为闭源。

---

## 从源码编译与参与贡献

各平台依赖及完整版、Lite、守护端与安卓编译说明见 **[`CONTRIBUTING.md`](./CONTRIBUTING.md)**：

```bash
pnpm install --frozen-lockfile
pnpm run i18n:check
pnpm tauri dev                          # 完整版
cargo run -p kuku-remote-lite           # KuKu 远程 Lite
cargo build --release -p kuku-remote-agent
```

---

## 社区致谢

<!-- KUKU-CONTRIBUTORS:START -->
感谢 **[LINUX DO](https://linux.do/)** 以及每一位通过代码 PR、问题反馈、翻译与自建中继节点帮助改进 KuKu Remote 的社区贡献者。

<p align="center">
  <a href="https://github.com/WilliamWang1721" title="@WilliamWang1721"><img src="https://avatars.githubusercontent.com/u/140129782?v=4&amp;s=96" width="44" height="44" alt="@WilliamWang1721" /></a>
  <a href="https://github.com/taogl88" title="@taogl88"><img src="https://avatars.githubusercontent.com/u/190446906?v=4&amp;s=96" width="44" height="44" alt="@taogl88" /></a>
  <a href="https://github.com/Ryan119911" title="@Ryan119911"><img src="https://avatars.githubusercontent.com/u/94781150?v=4&amp;s=96" width="44" height="44" alt="@Ryan119911" /></a>
  <a href="https://github.com/star2000" title="@star2000"><img src="https://avatars.githubusercontent.com/u/42126168?v=4&amp;s=96" width="44" height="44" alt="@star2000" /></a>
  <a href="https://github.com/Sunakier" title="@Sunakier"><img src="https://avatars.githubusercontent.com/u/128236579?v=4&amp;s=96" width="44" height="44" alt="@Sunakier" /></a>
  <a href="https://github.com/ArtichoKaleyard" title="@ArtichoKaleyard"><img src="https://avatars.githubusercontent.com/u/148449486?v=4&amp;s=96" width="44" height="44" alt="@ArtichoKaleyard" /></a>
  <a href="https://github.com/CyrilPeng" title="@CyrilPeng"><img src="https://avatars.githubusercontent.com/u/48341401?v=4&amp;s=96" width="44" height="44" alt="@CyrilPeng" /></a>
  <a href="https://github.com/stevessr" title="@stevessr"><img src="https://avatars.githubusercontent.com/u/89645372?v=4&amp;s=96" width="44" height="44" alt="@stevessr" /></a>
  <a href="https://github.com/ra9fael" title="@ra9fael"><img src="https://avatars.githubusercontent.com/u/42881610?v=4&amp;s=96" width="44" height="44" alt="@ra9fael" /></a>
  <a href="https://github.com/MonteNegroX" title="@MonteNegroX"><img src="https://avatars.githubusercontent.com/u/133212006?v=4&amp;s=96" width="44" height="44" alt="@MonteNegroX" /></a>
  <a href="https://github.com/r0n9" title="@r0n9"><img src="https://avatars.githubusercontent.com/u/11883963?v=4&amp;s=96" width="44" height="44" alt="@r0n9" /></a>
  <a href="https://github.com/yixing233" title="@yixing233"><img src="https://avatars.githubusercontent.com/u/66261780?v=4&amp;s=96" width="44" height="44" alt="@yixing233" /></a>
  <a href="https://github.com/Azincc" title="@Azincc"><img src="https://avatars.githubusercontent.com/u/25275727?v=4&amp;s=96" width="44" height="44" alt="@Azincc" /></a>
  <a href="https://github.com/YozoraTempest" title="@YozoraTempest"><img src="https://avatars.githubusercontent.com/u/54313560?v=4&amp;s=96" width="44" height="44" alt="@YozoraTempest" /></a>
  <a href="https://github.com/jtao1395" title="@jtao1395"><img src="https://avatars.githubusercontent.com/u/315632410?v=4&amp;s=96" width="44" height="44" alt="@jtao1395" /></a>
  <a href="https://github.com/ultraypy" title="@ultraypy"><img src="https://avatars.githubusercontent.com/u/56919476?v=4&amp;s=96" width="44" height="44" alt="@ultraypy" /></a>
</p>

<p align="center"><sub><a href="https://github.com/WilliamWang1721">@WilliamWang1721</a> · <a href="https://github.com/taogl88">@taogl88</a> · <a href="https://github.com/Ryan119911">@Ryan119911</a> · <a href="https://github.com/star2000">@star2000</a> · <a href="https://github.com/Sunakier">@Sunakier</a> · <a href="https://github.com/ArtichoKaleyard">@ArtichoKaleyard</a> · <a href="https://github.com/CyrilPeng">@CyrilPeng</a> · <a href="https://github.com/stevessr">@stevessr</a> · <a href="https://github.com/ra9fael">@ra9fael</a> · <a href="https://github.com/MonteNegroX">@MonteNegroX</a> · <a href="https://github.com/r0n9">@r0n9</a> · <a href="https://github.com/yixing233">@yixing233</a> · <a href="https://github.com/Azincc">@Azincc</a> · <a href="https://github.com/YozoraTempest">@YozoraTempest</a> · <a href="https://github.com/jtao1395">@jtao1395</a> · <a href="https://github.com/ultraypy">@ultraypy</a></sub></p>

<p align="center"><strong><a href="https://yc.kukuvm.com/zh-cn/contributors/">查看社区贡献者页面 →</a></strong></p>
<!-- KUKU-CONTRIBUTORS:END -->

---

## Star History

<div align="center">
<a href="https://www.star-history.com/?repos=kukuvm%2Fkuku-remote&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
   <img alt="Star History Chart" src="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
 </picture>
</a>
</div>

---

## 开源许可与品牌声明

本仓库遵循单一 **[`AGPL-3.0-only`](./LICENSE)** 协议（个人与企业内部使用免费；任何修改、网页部署或换皮分发版本必须按 AGPLv3 完整开源对应源码，闭源 OEM 商业合作请联系官方；参见 [`NOTICE`](./NOTICE)、[`TRADEMARKS.md`](./TRADEMARKS.md) 与 [`CLA.md`](./CLA.md)）。
