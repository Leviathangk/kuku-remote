<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu 遠端 Logo" />
  </a>

  <h1>KuKu 遠端</h1>

  <p>
    <strong>開源 · 端對端加密 · 144 Hz 跨平台低延遲遠端桌面、免 SSH 持久終端機與 AI MCP 閘道</strong>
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
    <a href="https://remote.kukuvm.com"><strong>官方網站</strong></a> · <a href="https://yc.kukuvm.com"><strong>中國大陸鏡像</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>網頁版主控端</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>自建中繼 (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>安全性</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <strong>繁體中文</strong> · <a href="./README.ja.md">日本語</a> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <a href="./README.fr.md">Français</a> · <a href="./README.es.md">Español</a> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/en/home.png" alt="KuKu 遠端桌面版首頁（全景工作台）" width="900" />
  <br />
  <sub>本 README 中的所有螢幕截圖與動畫皆使用虛構的示範資料算繪（不包含真實帳號、裝置或 IP 位址）。詳情請見 <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">重新產生 README 圖片</a>。</sub>
</p>

**KuKu 遠端** 是一款以 **Rust** 撰寫的開源、端對端加密遠端桌面軟體，支援 **Windows、macOS、Linux、Android、iOS/iPadOS 與瀏覽器**。桌面串流最高支援 **144 Hz**，可在免 Root 條件下控制手機，並提供**無需 SSH 的持久遠端終端機**，以及適合 AI 代理使用的 **MCP 閘道**。另有純 CPU 算繪的 **KuKu 遠端 Lite 版**，讓 Windows 7、macOS 11、glibc 2.28 Linux 等舊型裝置也能持續加入機隊。

> [!IMPORTANT]
> [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) 中的每一份官方安裝程式均由本儲存庫在 GitHub 託管的 Runner 上建置，並附帶可供驗證的 **GitHub Artifact Attestation**（建置來源證明）。

<p align="center">
  <sub><strong><a href="#版本一覽">版本一覽</a> · <a href="#功能展示">功能展示</a> · <a href="#功能導覽">功能導覽</a> · <a href="#kuku-遠端-lite">KuKu 遠端 Lite</a> · <a href="#連線與自建部署">連線與自建部署</a> · <a href="#安全性模型">安全性模型</a> · <a href="#下載與驗證">下載與驗證</a> · <a href="#更新機制">更新機制</a> · <a href="#儲存庫結構">儲存庫結構</a> · <a href="#從原始碼建置與參與貢獻">從原始碼建置與參與貢獻</a></strong></sub>
</p>

---

## 版本一覽

| 版本 | 執行平台 | 控制他人 | 被他人控制 | 適用情境 |
|---|---|:---:|:---:|---|
| **KuKu 遠端**（完整版，Tauri 2 + React） | Windows 10/11、macOS 12.3+、Linux x64/ARM64 | ✅ | ✅ | 需要完整功能：全景工作台、螢幕牆、終端機、檔案傳輸、工具箱、無線副螢幕 |
| **KuKu 遠端 Lite**（純 CPU `cpui`，無 WebView） | Windows 7 SP1–11、macOS 11+、Linux glibc ≥ 2.28（UOS 20、Kylin V10 SP1、Debian 10+、Ubuntu 20.04+） | ✅ | ✅ | 舊型或受限裝置，無 WebView2/WebKitGTK，極低資源佔用 |
| **Android**（`full` / `controller` / `agent`） | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | 手機控電腦，或免 Root 手機被控並支援 10 指觸控（不支援 Android ≤ 9、32 位元 `armeabi-v7a` 或純 x86 模擬器） |
| **iOS / iPadOS** | iOS 14+ | ✅ | 僅限螢幕分享 | iPhone/iPad 主控端，支援巧控鍵盤、分割顯示與小工具 |
| **網頁版主控端** | 任何現代瀏覽器（[web-remote.kukuvm.com](https://web-remote.kukuvm.com)） | ✅ | — | 在借用或受管理的電腦上零安裝使用 |
| **`kuku-remote-agent` + `kuku` CLI** | 無桌面 Linux x86_64/aarch64、macOS | 透過 CLI | ✅（終端機 / 檔案 / MCP） | 無圖形介面伺服器、指令碼與 AI 代理 |
| **HarmonyOS NEXT** *（預覽版）* | `src-ohos/` + `ohos/` | ✅ | 螢幕分享 | 需從原始碼建置；目前尚未提供發行安裝套件 |

---

## 功能展示

<div align="center">
<table>
  <tr>
    <th align="center">遠端桌面舞台</th>
    <th align="center">免 SSH 遠端終端機</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="開啟遠端桌面並切換串流畫質" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="搭配 tmux 與 AI CLI 的持久遠端終端機" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu 遠端 Lite —— 連線、切換畫質、自動隱藏工具列的全螢幕模式</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="KuKu 遠端 Lite 遠端工作階段示範" width="720" /></td>
  </tr>
</table>
</div>

---

## 功能導覽

### 首頁與裝置管理

<table>
  <tr>
    <th align="center">全景工作台首頁</th>
    <th align="center">跨裝置同步管理</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="全景工作台首頁" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="裝置管理" /></td>
  </tr>
</table>

- **六大頂層檢視**：首頁 · 裝置 · 遠端連線 · 檔案傳輸 · 螢幕牆 · 工具箱。
- **全景工作台**（或**經典精簡**）首頁：顯示作業系統、解析度、更新率與連線路由的裝置卡片；即時**螢幕快照**；2×4 **快捷工具**格（重新啟動、關機、鎖定螢幕、終端機、錄影、截圖、傳送 / 接收檔案）；即時 **CPU / 記憶體 / 磁碟 / 網路**效能數據；以及你的**常用裝置**。
- **裝置管理**：依名稱、備註或 IP 搜尋；支援**備註**、**常用 ★**、**自訂分組**、「離線 · 3 小時前」時間戳記，並為 Windows、macOS、Linux、Android、iOS/iPadOS、HarmonyOS、KuKuVM 與瀏覽器（Chrome / Safari / Firefox / Edge）裝置提供專屬圖示。備註、常用與偏好設定會在你的裝置間即時同步。
- **虛擬裝置（KuKuVM）**：來自 [KuKuVM](https://kukuvm.com) 的 Android 虛擬機器會與實體裝置並列顯示，可遠端開機並進行靜默 APK 安裝。

### 隨時隨地連線

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="遠端連線" width="900" /></p>

- 使用 **9 位數裝置 ID**、區域網路 IP 或主機名稱，搭配 **5 分鐘動態安全碼**或**自訂密碼**即可連線；或是直接登入：同一帳號下的裝置彼此信任，無需額外提示。
- **區域網路探索**、**常用裝置**、**QR Code 登入**（信任裝置或閒置時自動登出的暫時裝置）、OAuth 登入，以及搭配自建中繼使用的**私有雲（免登入）**模式。
- 自動競速選擇最佳路由：**區域網路直連 → 網際網路 P2P（KRP-UDP）→ 自建中繼 → 官方多通道中繼**，並以彩色標籤顯示目前使用的連線方式。NAT 類型偵測、連接埠步長預測與生日悖論打洞技術，讓 P2P 在多數路由器、Clash/TUN fake-IP、Tailscale 與 EasyTier 環境下皆能穩定運作。
- 支援單一裝置或全域**強制中繼**、專為限制 UDP 網路設計的 TCP/WSS 專用模式、含選用 UPnP / NAT-PMP / PCP 對應與 DDNS 的**固定 P2P 監聽連接埠**，以及可設定的**網路代理伺服器**。

### 遠端桌面舞台

<p align="center"><img src="./assets/readme/en/stage.png" alt="附控制中心的遠端桌面舞台" width="900" /></p>

- 透過硬體編碼實現**最高 144 fps**（Windows DXGI → WGC → GDI 擷取 + Media Foundation H.264、macOS ScreenCaptureKit + VideoToolbox、Linux X11/Wayland），並支援 HDR 色調對應。
- **畫質預設**（智能自動、原畫、超清、高清、流暢、低延遲、省流），可依裝置或全域設定；**檢視縮放**支援適應 / 1:1 / 延展 / 自訂（50–200%），並提供遠端**系統顯示縮放**、解析度模式，以及畫面超出可視範圍時的即時**縮圖導覽**。
- **多螢幕**：顯示器分頁、所有顯示器檢視、單螢幕獨立視窗、最多 4 個**虛擬延伸螢幕**，以及可將平板、手機或筆電變成延伸螢幕的**無線副螢幕**。
- **Chrome 風格分頁**：將工作階段拖出成獨立視窗，或拖回合併；可選擇保留主視窗或將其隱藏於舞台後方。
- **完善的鍵盤支援**：Mac ↔ Windows 修飾鍵對應（智慧混合 / 嚴格直通 / 互換）、攔截系統快捷鍵（Win、Alt+Tab、Cmd+Tab、Cmd+Space…）、F1–F12 直通、觸控板手勢直通、Ctrl+Alt+Del 與鎖定快捷鍵。
- **遠端音訊**、**智慧剪貼簿**（文字、圖片與檔案雙向複製貼上及拖放）、**錄影與截圖**，以及工具列模式（智慧 / 固定 / 下拉條 / 鎖定並顯示懸浮球）。

### 螢幕牆

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="螢幕牆" width="900" /></p>

透過自動 / 2×2 / 3×3 / 4×4 格線同時監看多台裝置，支援適應或填滿、1 秒 – 5 秒更新頻率、自動連線與全部息屏 / 喚醒。無桌面伺服器會顯示為終端機圖塊；連按兩下任一圖塊即可開啟專屬的 60–144 Hz 遠端工作階段。

### 免 SSH 終端機、MCP 閘道與 CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="免 SSH 終端機" width="900" /></p>

- 支援分割窗格的多分頁持久 **PTY 工作階段**（PowerShell、zsh、bash），**斷線也不會遺失工作階段** —— 無需對外開放 SSH 連接埠，可透過上述所有路由運作，無桌面 Linux 伺服器僅需約 6 MB 的靜態 `kuku-remote-agent`。
- 針對 **Claude Code、Codex、Gemini CLI 與 tmux** 調校：Shift+Enter、括號貼上、0 ms 頻外 Ctrl+C、256 KiB 流量控制、行動裝置符號列，以及用於遠端伺服器 CLI 登入的本機迴路 **OAuth 回呼通道**。
- **MCP 閘道**（`127.0.0.1:17581` 或 `kuku mcp stdio`）提供 41 個 `kuku_*` 工具，涵蓋檢視 / 背景 / 操作模式、依範圍劃分的被控端開關、人機協作的**暫停熱鍵**與稽核記錄。
- **`kuku` CLI**：`kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …`，適合指令碼與自動化作業。

### 檔案傳輸與 APK 安裝

<p align="center"><img src="./assets/readme/en/files.png" alt="雙欄檔案傳輸" width="900" /></p>

雙欄、端對端加密的檔案管理員，支援分塊傳輸與兩欄間拖放。`.apk` 與分割 `.apks` 套件會先離線解析檢查，再推送到 Android 手機或 KuKuVM（KuKuVM 支援靜默安裝）。

### 工具箱與連接埠轉發

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="工具箱" width="900" /></p>

整合終端機、無線副螢幕、檔案傳輸、螢幕牆、APK 安裝器與 **AI MCP 閘道暨安全中心**。**連接埠轉發**可透過加密工作階段轉發 TCP 連接埠（`-L`）或建立 SOCKS5 代理伺服器（`-D`），並支援雲端同步、JSON 匯入 / 匯出與被控端原則設定。

### 安全性與隱私權

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="被控端安全設定" width="900" /></p>

- 被控端驗證：動態安全碼、自訂密碼、**手動核准**、同帳號亦可要求驗證，以及**已配對的受信任主控端**。
- **隱私防窺黑畫面**（Ctrl+Alt+Shift+B）會在操作期間關閉實體螢幕並隱藏滑鼠游標；可設定為**預設啟用**及**中斷連線時自動鎖定被控端**，並依裝置個別記憶。
- 含緊急停止按鈕的**被控端守護橫幅**、啟用被控前的**防詐騙警示**、行動端**應用程式鎖**（PIN / 圖形 / 生物辨識）、立即隱藏所有視窗的**老闆鍵**、訪客電源控制限制，以及本機安全稽核記錄。

### 個人化設定

<table>
  <tr>
    <th align="center">主題與個人化外觀</th>
    <th align="center">應用程式內公告</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="外觀設定" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="公告對話方塊" /></td>
  </tr>
</table>

淺色 / 深色 / 跟隨系統外觀、含自訂色盤的強調色、五種基底色、可調圓角、純色或漸層按鈕，以及全景 / 經典首頁版面 —— 全部集中於**設定 → 一般**。點擊鈴鐺圖示即可就地檢視公告，**關於 → 更新記錄**則會即時擷取。

### 行動端主控

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="行動端裝置清單" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="行動端遠端桌面舞台" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="行動端個人檔案" width="230" /></td>
  </tr>
</table>

- 支援**觸控直控**與**滑鼠指標**模式、附捲動搖桿的三態**虛擬滑鼠**、放大時的單指平移、完整 **PC 鍵盤**與 Termux 風格雙排快捷鍵列。
- 支援自動 / 橫向 / 直向螢幕方向、切換應用程式時的**子母畫面**，以及可遠端啟動 Android / KuKuVM 應用程式並釘選為桌面捷徑的**應用程式**分頁（桌面端 `.lnk` / `.app` / `.desktop`、Android 捷徑、iOS 小工具）。
- **Android 三種版本**：`controller`（零敏感權限，已在 CI 透過 `aapt2` 驗證）、`agent`（免 Root 被控，含 10 指無障礙手勢合成器、內部音訊擷取、APK 安裝器、AMOLED 黑畫面防休眠）與 `full`（兩者兼具）。

---

## KuKu 遠端 Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="KuKu 遠端 Lite 裝置清單" width="900" /></p>

**KuKu 遠端 Lite** 是以 [`cpui`](https://github.com/DEEIX-AI/cpui) 工具組建置的原生純 CPU 版本。它**不需要 WebView2、WebKitGTK 或顯示卡驅動程式**，以單一輕量執行檔發布，並與完整版共用同一套 Rust 引擎（`kuku-remote-backend`）、帳號、書籤與中繼設定。

| 平台 | 最低需求 |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64（含 Server 2008 R2+），無需 WebView2 |
| macOS | macOS 11 Big Sur 以上，支援 Apple Silicon 與 Intel |
| Linux | x64 / ARM64，glibc ≥ 2.28 —— UOS 20、Kylin V10 SP1、Debian 10+、Ubuntu 20.04+；無需 GTK / WebKitGTK |

<details>
  <summary><strong>📸 展開檢視 KuKu 遠端 Lite 全部 6 張介面截圖（遠端工作階段、無邊框全螢幕、被控、中繼、服務與深色主題）</strong></summary>

<table>
  <tr>
    <th align="center">附工具列的遠端工作階段</th>
    <th align="center">無邊框全螢幕（工具列自動隱藏）</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Lite 遠端工作階段" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Lite 全螢幕" /></td>
  </tr>
  <tr>
    <th align="center">被控 —— 讓他人連線本機</th>
    <th align="center">中繼與私有雲</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Lite 被控分頁" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Lite 中繼分頁" /></td>
  </tr>
  <tr>
    <th align="center">服務、更新與診斷</th>
    <th align="center">深色主題</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Lite 服務分頁" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Lite 深色主題" /></td>
  </tr>
</table>
</details>

- **遠端**：帳號裝置分為**線上**與**離線**群組，可一鍵**連線**，並支援區域網路、私有雲與直接位址連線。
- **檢視器**：適應 / 1:1、顯示器切換、30 / 60 fps、依路由自動選擇畫質預設（區域網路原畫、P2P 超清、中繼平衡）且可從工具列切換、剪貼簿同步、Ctrl+Alt+Del，以及滑鼠移至螢幕上緣才會顯示（或可固定）的**無邊框全螢幕**工具列。
- **被控**：啟動 / 暫停被控、裝置 ID 與動態安全碼、核准提示、受信任主控端與 MCP 開關 —— 作為被控端時仍可為完整版提供終端機、檔案與 MCP 服務。
- **帳號 / 中繼 / 服務**：密碼或 QR Code 登入、附加密分享碼的自建中繼、私有雲、網路代理伺服器、僅限區域網路 / 僅限中繼模式、背景服務、開機自動啟動、智慧更新與診斷資訊。關閉視窗即乾淨結束；常駐系統列為選用功能。
- **Lite 刻意未納入的功能**：全景工作台、螢幕牆、圖形化檔案傳輸與終端機工作台、介面熱更新與行動版建置 —— 如需上述功能請使用完整版。

---

## 連線與自建部署

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="KuKu 遠端三層傳輸與端對端加密架構" width="880" />
</p>

1. **Tier 0 — 區域網路 / 網際網路 P2P（`KRP-UDP`）**：Happy-Eyeballs 併發競速、UPnP / PCP / NAT-PMP、搭配 NACK/TLP 尾包修復的 XOR FEC；區域網路典型延遲僅 3–15 ms。
2. **Tier 1 — 自建中繼，免費且無限制**：透過單一指令在 VPS、路由器或 NAS 部署 [`kuku-relay`](https://github.com/kukuvm/kuku-relay)（systemd / Docker / compose；應用程式內建精靈可自動產生指令）。最多支援 16 條並行條帶通道、KRP-UDP 轉發，以及用於免登入 P2P 的內建 STUN。
3. **Tier 2 — 官方雲端網格**：登入帳號即可透過多通道中繼跨 NAT 連線。

中繼可透過**加密分享碼**（`kuku-relay://enc1/…`）分享，並可選擇在你的裝置間同步（端對端加密或僅同步中繼資料）。當自建中繼無法連線時，KuKu 遠端會**先詢問你**，再回退至官方中繼。

---

## 安全性模型

- **全路由強制端對端加密**：`X25519` 金鑰交換、`HKDF-SHA256`、`ChaCha20-Poly1305`，並以 `Ed25519` 釘選被控端身分。中繼節點只能看見密文；若被控端金鑰變更，必須明確重新信任。
- **預設拒絕（Fail-closed）被控**：若未綁定帳號或未設定高強度憑證，被控端將拒絕監聽；未加密的工作階段無法使用輸入控制、檔案、剪貼簿或終端機功能。
- **透明可信的建置**：安裝程式由本儲存庫建置並附帶簽章來源證明；固定簽章身分可確保跨版本更新時保留作業系統權限。詳細說明與指紋請參閱 [`SECURITY.md`](./SECURITY.md)。

---

## 下載與驗證

請至 **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** 下載最新版本（中國大陸鏡像：**[yc.kukuvm.com](https://yc.kukuvm.com)**）。

| 平台 | 發行檔案 | 說明 |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | 完整版，支援登入前服務與 UAC 安全桌面 |
| macOS 12.3+（Apple Silicon / Intel） | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | 拖曳至「應用程式」即可安裝；固定簽章可保留「螢幕錄製」與「輔助使用」權限 |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | 主控端與被控端（X11 / Wayland） |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | 主控端與被控端 |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | 單一執行檔，無需 WebView2 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg`（含 `.tar.gz`） | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb`（含 `.tar.gz`） | glibc ≥ 2.28，支援 UOS 20 / Kylin V10 SP1 |
| 無桌面代理程式 | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | 靜態常駐程式，提供終端機、檔案與 MCP |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` 與 `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | 簽章指紋請見 [`SECURITY.md`](./SECURITY.md)；不支援 Android ≤ 9、32 位元 `armeabi-v7a` 與純 x86 模擬器 |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | 未簽章，供側載工具使用 |

Linux 一行指令安裝 / 升級（自動偵測 root 系統服務或免 sudo 使用者模式）：

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

驗證檔案是否由本儲存庫建置：

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## 更新機制

官方桌面版採用三軌更新機制：一秒內完成的**介面套件更新**（附防變磚開機監控程式）、靜默**核心修補程式**與完整安裝程式 —— 全數以 Ed25519 簽章並通過 IPC ABI 檢查。從原始碼建置時會設定 `KUKU_IS_COMMUNITY_BUILD=1`，停用分軌熱更新以防官方更新覆蓋你的修改；從原始碼建置的行動版會加上 `.oss` 套件識別碼後綴。

---

## 儲存庫結構

```text
.
├── Cargo.toml        # 獨立 Rust 工作區（AGPL-3.0-only）
├── VERSION           # 建置版本 X.Y.Z.BBB
├── crate/            # KRP v1 傳輸、KRP-UDP（FEC/NACK）、X25519 端對端加密、PTY 與 MCP 核心
├── backend/          # kuku-remote-backend：完整版與 Lite 共用的引擎（擷取、編碼、被控、保險庫）
├── src/              # React 19 + TypeScript 介面（桌面版、行動版與網頁版主控端）
├── src-tauri/        # Tauri 2 外殼：指令、視窗、系統列、老闆鍵、鍵盤掛鉤、行動端進入點
├── src-lite/         # KuKu 遠端 Lite：純 CPU cpui 介面
├── web-wasm/         # 網頁版主控端專用的純 Rust WASM 端對端加密與 APK 微核心
├── agent-cli/        # 無桌面常駐程式（kuku-remote-agent）
├── cli/              # kuku CLI（kuku remote …、kuku mcp stdio）
├── plugins/          # 原生 Kotlin（Android 三種版本）與 Swift（iOS）外掛程式
├── src-ohos/, ohos/  # HarmonyOS NEXT 執行階段（預覽版）
├── assets/           # README 圖片與 macOS DMG 美術素材
└── scripts/          # 封裝、相容性檢查與 README 示範擷取指令碼
```

## 相關 KuKu 開源儲存庫

| 儲存庫 | 用途 |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | 自建與社群中繼節點 |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | 零配置無損螢幕圖塊編解碼器、4 相位髒區差分與 SIMD/WASM 微核心 |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | `KRP v1` 傳輸格式編解碼器與網格 DTO |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | 多點觸控、按鍵對應、巨集與輸入領域模型 |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | 純 Rust APK / APKS / AXML / ARSC 解析器 |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | 官方擴充外掛程式集（終端機、螢幕牆、連接埠/資料夾對應、MCP 閘道、PIV、應用程式啟動器、KuKuVM） |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | 零相依性 TypeScript / Rust（`no_std` WASM + Sidecar）外掛 SDK、ABI v1.6.0 結構描述與 CLI |

> **開源範圍**：所有 KuKu 遠端用戶端（完整版、Lite、網頁版、行動版）、`kuku-remote-agent`、CLI、協定 / APK 函式庫與 `kuku-relay` 皆已開源。受託管的 KuKu Cloud 控制平面與 macOS [KuKuVM](https://kukuvm.com) 引擎則為閉源。

---

## 從原始碼建置與參與貢獻

前置需求以及完整版、Lite、代理程式與 Android 的建置說明，請參閱 **[`CONTRIBUTING.md`](./CONTRIBUTING.md)**。

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # 完整版用戶端
cargo run -p kuku-remote-lite           # KuKu 遠端 Lite
cargo build --release -p kuku-remote-agent
```

---

## 致謝

<!-- KUKU-CONTRIBUTORS:START -->
感謝 **[LINUX DO](https://linux.do/)** 以及每一位透過程式碼 PR、問題回報、翻譯與自建中繼節點協助改進 KuKu Remote 的社群貢獻者。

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

<p align="center"><strong><a href="https://remote.kukuvm.com/zh-tw/contributors/">檢視社群貢獻者頁面 →</a></strong></p>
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

## 授權條款

本專案專屬採用 **[`AGPL-3.0-only`](./LICENSE)** 授權條款（提供商業 OEM 授權；請參閱 [`NOTICE`](./NOTICE)、[`TRADEMARKS.md`](./TRADEMARKS.md) 與 [`CLA.md`](./CLA.md)）。
