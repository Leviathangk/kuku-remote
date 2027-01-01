<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu Remote Logo" />
  </a>

  <h1>KuKu Remote</h1>

  <p>
    <strong>オープンソース · E2EE 暗号化 · 最大 144 Hz クロスプラットフォーム対応リモートデスクトップ、SSH 不要ターミナル &amp; AI MCP ゲートウェイ</strong>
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
    <a href="https://remote.kukuvm.com"><strong>公式サイト</strong></a> · <a href="https://yc.kukuvm.com"><strong>中国ミラー</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>Web コントローラー</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>セルフホスト中継 (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>セキュリティ</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <strong>日本語</strong> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <a href="./README.fr.md">Français</a> · <a href="./README.es.md">Español</a> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/en/home.png" alt="KuKu Remote デスクトップ版ホーム（Bento ワークベンチ）" width="900" />
  <br />
  <sub>この README に掲載されているスクリーンショットおよびアニメーションはすべて架空のデモデータから生成されています（実在のアカウント、端末、IP アドレスは含まれていません）。再生成手順は <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">README 画像の再生成</a> をご覧ください。</sub>
</p>

**KuKu Remote** は、**Rust** で書かれたオープンソースのエンドツーエンド暗号化リモートデスクトップです。**Windows、macOS、Linux、Android、iOS/iPadOS、およびブラウザ**に対応しています。最大 **144 Hz** でのデスクトップストリーミング、root 権限不要のスマートフォン操作、さらに **SSH 不要の永続リモートターミナル**（AI エージェント向けの **MCP ゲートウェイ**を含む）を提供します。純粋な CPU 描画による **KuKu Remote Lite** 版により、古いマシン（Windows 7、macOS 11、glibc 2.28 Linux）も引き続き運用できます。

> [!IMPORTANT]
> [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) の公式インストーラーはすべて本リポジトリから GitHub ホステッドランナー上でビルドされており、検証可能な **GitHub Artifact Attestation** が付与されています。

<p align="center">
  <sub><strong><a href="#エディション一覧">エディション一覧</a> · <a href="#デモ">デモ</a> · <a href="#機能ツアー">機能ツアー</a> · <a href="#kuku-remote-lite">KuKu Remote Lite</a> · <a href="#接続とセルフホスティング">接続とセルフホスティング</a> · <a href="#セキュリティモデル">セキュリティモデル</a> · <a href="#ダウンロードと検証">ダウンロードと検証</a> · <a href="#アップデート">アップデート</a> · <a href="#リポジトリ構成">リポジトリ構成</a> · <a href="#ソースからのビルドと貢献">ソースからのビルドと貢献</a></strong></sub>
</p>

---

## エディション一覧

| エディション | 対応環境 | 操作側 | 被操作側 | こんな場合に最適 |
|---|---|:---:|:---:|---|
| **KuKu Remote**（フル版、Tauri 2 + React） | Windows 10/11、macOS 12.3+、Linux x64/ARM64 | ✅ | ✅ | すべての機能が必要な場合：Bento ワークベンチ、スクリーンウォール、ターミナル、ファイル転送、ツールボックス、ワイヤレス拡張ディスプレイ |
| **KuKu Remote Lite**（純 CPU `cpui`、WebView 不要） | Windows 7 SP1–11、macOS 11+、Linux glibc ≥ 2.28（UOS 20、Kylin V10 SP1、Debian 10+、Ubuntu 20.04+） | ✅ | ✅ | 古い・制限付きの環境、WebView2/WebKitGTK なし、最小フットプリント |
| **Android**（`full` / `controller` / `agent`） | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | スマホから PC の操作、または 10 本指タッチ対応・root 不要のスマホ被操作（Android ≤ 9 / 32 ビット `armeabi-v7a` / x86 専用エミュレーターは非対応） |
| **iOS / iPadOS** | iOS 14+ | ✅ | 画面共有のみ | Magic Keyboard、Split View、ウィジェット対応の iPhone/iPad コントローラー |
| **Web コントローラー** | あらゆるモダンブラウザ（[web-remote.kukuvm.com](https://web-remote.kukuvm.com)） | ✅ | — | 借りた PC や管理対象 PC でのインストール不要な利用 |
| **`kuku-remote-agent` + `kuku` CLI** | ヘッドレス Linux x86_64/aarch64、macOS | CLI 経由 | ✅（ターミナル / ファイル / MCP） | デスクトップのないサーバー、スクリプト、AI エージェント |
| **HarmonyOS NEXT** *（プレビュー）* | `src-ohos/` + `ohos/` | ✅ | 画面共有 | ソースからのビルドのみ。リリースパッケージは未提供 |

---

## デモ

<div align="center">
<table>
  <tr>
    <th align="center">リモートデスクトップステージ</th>
    <th align="center">SSH 不要のターミナル</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="リモートデスクトップを開いて画質を切り替えるデモ" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="tmux と AI CLI を備えた永続リモートターミナル" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — 接続、画質切替、ツールバー自動非表示の全画面表示</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="KuKu Remote Lite リモートセッションのデモ" width="720" /></td>
  </tr>
</table>
</div>

---

## 機能ツアー

### ホームと端末管理

<table>
  <tr>
    <th align="center">Bento ワークベンチ</th>
    <th align="center">端末マネージャー</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="Bento ホーム" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="端末マネージャー" /></td>
  </tr>
</table>

- **6 つのトップレベルビュー**：ホーム · 端末 · リモート接続 · ファイル転送 · スクリーンウォール · ツールボックス。
- **Bento ワークベンチ**（または**クラシックコンパクト**）ホーム：OS、解像度、リフレッシュレート、経路を表示する端末カード、ライブの**画面スナップショット**、2×4 の**クイックツール**（再起動、シャットダウン、画面ロック、ターミナル、録画、スクリーンショット、ファイル送信 / 受信）、リアルタイムの **CPU / メモリ / ディスク / ネットワーク**テレメトリ、そして**お気に入り端末**。
- **端末マネージャー**：名前、メモ、IP で検索可能。**メモ**、**お気に入り ★**、**カスタムグループ**、「オフライン · 3 時間前」のタイムスタンプ、Windows・macOS・Linux・Android・iOS/iPadOS・HarmonyOS・KuKuVM・ブラウザ（Chrome / Safari / Firefox / Edge）ごとの識別アイコンを備えています。メモ・お気に入り・設定は端末間でリアルタイムに同期されます。
- **仮想端末（KuKuVM）**：[KuKuVM](https://kukuvm.com) の Android 仮想マシンが物理端末と並んで表示され、リモート起動やサイレント APK インストールが可能です。

### どこからでも接続

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="リモート接続" width="900" /></p>

- **9 桁の端末 ID**、LAN IP、またはホスト名と、**5 分間有効な動的セキュリティコード**または**カスタムパスワード**で接続できます。同じアカウントにサインインした端末同士は、確認プロンプトなしで相互に信頼されます。
- **LAN 検出**、**お気に入り**、**QR コードログイン**（信頼済み端末、またはアイドル時に自動サインアウトする一時端末）、OAuth サインイン、そして独自中継サーバーを使った**プライベートクラウド（ログイン不要）**に対応しています。
- 経路は自動的に競合選択されます：**LAN ダイレクト → WAN P2P（KRP-UDP）→ 自社セルフホスト中継 → 公式マルチレーン中継**。現在の経路はカラーチップで表示されます。NAT タイプ検出、ポートステップ予測、バースデーパラドックスによるホールパンチングにより、ほとんどのルーター、Clash/TUN fake-IP、Tailscale、EasyTier 配下でも P2P が機能します。
- 端末ごと・グローバルでの**中継強制**、UDP が制限されるネットワーク向けの TCP/WSS 専用モード、UPnP / NAT-PMP / PCP マッピングおよび DDNS（任意）付きの**固定 P2P 待受ポート**、そして設定可能な**ネットワークプロキシ**を備えています。

### リモートデスクトップステージ

<p align="center"><img src="./assets/readme/en/stage.png" alt="コントロールセンター付きリモートデスクトップステージ" width="900" /></p>

- ハードウェアエンコードにより**最大 144 fps**（Windows DXGI → WGC → GDI キャプチャ + Media Foundation H.264、macOS ScreenCaptureKit + VideoToolbox、Linux X11/Wayland）および HDR トーンマッピングに対応。
- 端末別またはグローバル既定の**画質プリセット**（スマート自動、原画、超高画質、HD、滑らか、低遅延、省データ）。**表示倍率**は フィット / 1:1 / 引き伸ばし / カスタム（50–200%）から選択でき、リモートの**システムスケーリング**、解像度モード、はみ出し時のライブ**ミニマップ**も利用できます。
- **マルチモニター**：ディスプレイタブ、全ディスプレイ表示、ディスプレイごとの個別ウィンドウ、最大 4 枚の**仮想拡張ディスプレイ**、タブレットやスマホ、ノート PC をサブモニター化する**ワイヤレス拡張ディスプレイ**に対応。
- **Chrome 風タブ**：セッションをドラッグして独立ウィンドウに切り離し、ドロップして再び結合できます。メインウィンドウを表示したままにするか、ステージの背後に隠すかを選べます。
- **快適なキーボード操作**：Mac ↔ Windows 修飾キーマッピング（スマートハイブリッド / 厳密 / 入れ替え）、システムショートカット（Win、Alt+Tab、Cmd+Tab、Cmd+Space…）のキャプチャ、F1–F12 パススルー、トラックパッドジェスチャパススルー、Ctrl+Alt+Del およびロックショートカットに対応。
- **リモート音声**、**スマートクリップボード**（テキスト・画像・ファイルの双方向コピー＆ペーストとドラッグ＆ドロップ）、**録画・スクリーンショット**、およびツールバーモード（スマート / 固定 / プルタブ / ロック＋フローティングボール）。

### スクリーンウォール

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="スクリーンウォール" width="900" /></p>

自動 / 2×2 / 3×3 / 4×4 グリッドで多数のマシンを同時監視できます（フィット / フィル、1 秒〜5 秒更新、自動接続、一括消灯 / 復帰）。ヘッドレスサーバーはターミナルタイルとして表示され、任意のタイルをダブルクリックすると専用の 60–144 Hz セッションが開きます。

### SSH 不要のターミナル、MCP ゲートウェイ、CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="SSH 不要のターミナル" width="900" /></p>

- ペイン分割対応・複数タブの永続 **PTY セッション**（PowerShell、zsh、bash）は**切断しても維持**されます。SSH ポートを公開する必要はなく、上記のすべての経路で利用可能です。ヘッドレス Linux サーバーでは約 6 MB の静的 `kuku-remote-agent` だけで動作します。
- **Claude Code、Codex、Gemini CLI、tmux** 向けに最適化：Shift+Enter、ブラケットペースト、0 ms 帯域外 Ctrl+C、256 KiB フロー制御、モバイル用記号バー、リモートサーバーの CLI ログインに使えるループバック **OAuth コールバックトンネル**を搭載。
- **MCP ゲートウェイ**（`127.0.0.1:17581` または `kuku mcp stdio`）は 41 個の `kuku_*` ツールを提供し、閲覧 / バックグラウンド / 操作モード、スコープ別のホスト側スイッチ、人間が介入する**一時停止ホットキー**、監査ログを備えています。
- **`kuku` CLI**：スクリプトや自動化向けの `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …`。

### ファイル転送と APK インストール

<p align="center"><img src="./assets/readme/en/files.png" alt="2ペインのファイル転送" width="900" /></p>

チャンク転送およびペイン間のドラッグ＆ドロップに対応した、2 ペインのエンドツーエンド暗号化ファイルマネージャーです。`.apk` および分割 `.apks` バンドルはオフラインで検査されたうえで Android 端末や KuKuVM へ送信されます（KuKuVM ではサイレントインストール）。

### ツールボックスとポートフォワーディング

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="ツールボックス" width="900" /></p>

ターミナル、ワイヤレス拡張ディスプレイ、ファイル転送、スクリーンウォール、APK インストーラー、および **AI MCP ゲートウェイとセキュリティセンター**を一か所に集約。**ポートフォワーディング**は暗号化セッション経由で TCP ポート（`-L`）や SOCKS5 プロキシ（`-D`）を転送でき、クラウド同期、JSON インポート/エクスポート、ホスト側ポリシーに対応しています。

### セキュリティとプライバシー

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="ホストセキュリティ設定" width="900" /></p>

- ホスト認証：動的セキュリティコード、カスタムパスワード、**手動承認**、同一アカウントであっても確認を求めるオプション、**ペアリング済み信頼済みコントローラー**。
- **プライバシー黒画面**（Ctrl+Alt+Shift+B）により、操作中は物理画面を黒くしてカーソルを隠せます。**既定で有効化**や**切断時のホスト自動ロック**も端末ごとに記憶できます。
- 緊急停止付きの**ホスト保護バナー**、ホスト有効化前の**詐欺防止警告**、モバイル向け**アプリロック**（PIN / パターン / 生体認証）、全ウィンドウを即座に隠す**ボスキー**、ゲストの電源操作制限、ローカルセキュリティ監査ログを備えています。

### パーソナライズ

<table>
  <tr>
    <th align="center">外観・テーマ設定</th>
    <th align="center">アプリ内お知らせ</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="外観設定" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="お知らせダイアログ" /></td>
  </tr>
</table>

ライト / ダーク / システム追従テーマ、カスタムカラーピッカー付きアクセントパレット、5 種類のベースカラー、角丸サイズ調整、単色 / グラデーションボタン、Bento / クラシックホームレイアウトは、すべて**設定 → 一般**から調整できます。ベルアイコンからお知らせをその場で確認でき、**このアプリについて → 更新履歴**はリアルタイムで取得されます。

### モバイルコントローラー

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="モバイル端末一覧" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="モバイルリモートステージ" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="モバイルマイページ" width="230" /></td>
  </tr>
</table>

- **画面タッチ**と**マウスポインター**モード、スクロールジョイスティック付きの 3 ステート**仮想マウス**、拡大時の 1 本指パン、フル **PC キーボード**、Termux 風の 2 行ショートカットバーを搭載。
- 自動 / 横画面 / 縦画面の回転、他アプリ切替時の**ピクチャ・イン・ピクチャ**、Android / KuKuVM アプリをリモート起動してホーム画面ショートカットとして固定できる**アプリ**タブ（デスクトップの `.lnk` / `.app` / `.desktop`、Android ショートカット、iOS ウィジェット）。
- **Android エディション**：`controller`（機密権限ゼロ、CI の `aapt2` で検証済み）、`agent`（10 本指アクセシビリティジェスチャ合成・内部音声・APK インストーラー・AMOLED 黒画面常時点灯を備えた root 不要ホスト）、および `full`（両方）。

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="KuKu Remote Lite 端末一覧" width="900" /></p>

**KuKu Remote Lite** は [`cpui`](https://github.com/DEEIX-AI/cpui) ツールキットで構築されたネイティブな純 CPU 版です。**WebView2、WebKitGTK、GPU ドライバーを必要とせず**、小さな単一バイナリとして配布され、フル版と同じ Rust エンジン（`kuku-remote-backend`）、アカウント、ブックマーク、中継設定を共有します。

| プラットフォーム | 動作基準 |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64（Server 2008 R2+ 含む）、WebView2 不要 |
| macOS | macOS 11 Big Sur 以上、Apple Silicon および Intel |
| Linux | glibc ≥ 2.28 の x64 / ARM64 — UOS 20、Kylin V10 SP1、Debian 10+、Ubuntu 20.04+；GTK / WebKitGTK 不要 |

<details>
  <summary><strong>📸 KuKu Remote Lite の全 6 画面スクリーンショットを展開（セッション、全画面表示、ホスト、中継、サービス、ダークテーマ）</strong></summary>

<table>
  <tr>
    <th align="center">ツールバー付きリモートセッション</th>
    <th align="center">全画面表示（ツールバー自動非表示）</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Lite リモートセッション" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Lite 全画面表示" /></td>
  </tr>
  <tr>
    <th align="center">ホスト — 被操作側</th>
    <th align="center">中継とプライベートクラウド</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Lite ホストタブ" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Lite 中継タブ" /></td>
  </tr>
  <tr>
    <th align="center">サービス、更新、診断</th>
    <th align="center">ダークテーマ</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Lite サービスタブ" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Lite ダークテーマ" /></td>
  </tr>
</table>
</details>

- **リモート**：アカウント端末を**オンライン**と**オフライン**に分けて表示し、ワンクリックで**接続**可能。LAN、プライベートクラウド、直接アドレス接続にも対応。
- **ビューアー**：フィット / 1:1、モニター切替、30 / 60 fps、経路に応じて自動選択されツールバーから切替可能な画質プリセット（LAN 原画、P2P 超高画質、中継バランス）、クリップボード同期、Ctrl+Alt+Del、さらに画面上端にカーソルを当てると現れ離れると隠れる（固定も可）**エッジトゥエッジ全画面**ツールバー。
- **ホスト**：ホストの開始 / 一時停止、端末 ID と動的コード、承認プロンプト、信頼済みコントローラーと MCP スイッチ。ホスト側はフル版クライアントに対してターミナル・ファイル・MCP を引き続き提供できます。
- **アカウント / 中継 / サービス**：パスワードまたは QR ログイン、暗号化共有コード付きセルフホスト中継、プライベートクラウド、ネットワークプロキシ、LAN 専用 / 中継専用モード、バックグラウンドサービス、ログイン時起動、スマート更新、診断情報。ウィンドウを閉じるとクリーンに終了し、トレイ常駐は任意です。
- **Lite にあえて含まれないもの**：Bento ワークベンチ、スクリーンウォール、GUI ファイル転送 / ターミナルワークベンチ、UI ホットアップデート、モバイル版 — これらが必要な場合はフル版をご利用ください。

---

## 接続とセルフホスティング

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="KuKu Remote 3層トランスポートおよび E2EE アーキテクチャ" width="880" />
</p>

1. **Tier 0 — LAN / WAN P2P（`KRP-UDP`）**：Happy-Eyeballs レース、UPnP / PCP / NAT-PMP、NACK/TLP テール回復付き XOR FEC。一般的な LAN レイテンシは 3–15 ms。
2. **Tier 1 — 自社セルフホスト中継（無料・無制限）**：1 コマンドで VPS、ルーター、NAS に [`kuku-relay`](https://github.com/kukuvm/kuku-relay) をデプロイ（systemd / Docker / compose。アプリ内ウィザードがコマンドを生成）。最大 16 本のストライプドレーンに加え、KRP-UDP 転送とログイン不要 P2P 向け内蔵 STUN を備えます。
3. **Tier 2 — 公式クラウドメッシュ**：サインインすることで、マルチレーン中継により NAT 越えで接続できます。

中継サーバーは**暗号化共有コード**（`kuku-relay://enc1/…`）で共有でき、任意で端末間同期（エンドツーエンド暗号化、またはメタデータのみ）が可能です。セルフホスト中継に到達できない場合、KuKu Remote は公式中継へフォールバックする**前に必ず確認**します。

---

## セキュリティモデル

- **全経路でエンドツーエンド暗号化を必須化**：`X25519` 鍵交換、`HKDF-SHA256`、`ChaCha20-Poly1305`、および `Ed25519` によるホスト ID ピン留め。中継サーバーが見られるのは暗号文だけで、ホスト鍵が変更された場合は明示的な再信頼が必要です。
- **フェイルクローズなホスト動作**：アカウント連携または強固な認証情報がない場合、ホストは待受を拒否します。未暗号化セッションでは入力・ファイル・クリップボード・ターミナルは一切許可されません。
- **透明性の高いビルド**：インストーラーは本リポジトリから署名付き来歴情報付きでビルドされ、固定署名 ID により更新後も OS 権限を維持します。詳細とフィンガープリントは [`SECURITY.md`](./SECURITY.md) をご覧ください。

---

## ダウンロードと検証

最新リリースは **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** から入手できます（中国本土ミラー：**[yc.kukuvm.com](https://yc.kukuvm.com)**）。

| プラットフォーム | アセット | 備考 |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | フル版、ログイン前サービスおよび UAC セキュアデスクトップ対応 |
| macOS 12.3+（Apple Silicon / Intel） | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | 「アプリケーション」にドラッグしてインストール。固定署名により画面収録・アクセシビリティ権限を保持 |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | 操作側および被操作側（X11 / Wayland） |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | 操作側および被操作側 |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | 単一実行ファイル、WebView2 不要 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg`（`.tar.gz` あり） | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb`（`.tar.gz` あり） | glibc ≥ 2.28、UOS 20 / Kylin V10 SP1 |
| ヘッドレスエージェント | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | ターミナル・ファイル・MCP 用の静的デーモン |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` および `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | 署名フィンガープリントは [`SECURITY.md`](./SECURITY.md) を参照。Android ≤ 9、32 ビット `armeabi-v7a`、x86 専用エミュレーターは非対応 |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | 未署名、サイドローディングツール向け |

Linux ワンライナーインストール / 更新（root または root 不要ユーザーサービスを自動判別）：

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

ファイルが本リポジトリからビルドされたことを検証するには：

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## アップデート

公式デスクトップ版は 3 トラックで更新されます：1 秒未満の **UI バンドル更新**（文鎮化防止ブートウォッチドッグ付き）、サイレントな**コアパッチ**、およびフルインストーラーです。すべて Ed25519 で署名され、IPC ABI チェックで保護されます。ソースからのビルドでは `KUKU_IS_COMMUNITY_BUILD=1` が設定され、分割 OTA が無効になるため、公式アップデートで独自の変更が上書きされることはありません。ソースからビルドしたモバイル版には `.oss` のバンドル ID サフィックスが付与されます。

---

## リポジトリ構成

```text
.
├── Cargo.toml        # 独立した Rust ワークスペース（AGPL-3.0-only）
├── VERSION           # ビルドバージョン X.Y.Z.BBB
├── crate/            # KRP v1 トランスポート、KRP-UDP（FEC/NACK）、X25519 E2EE、PTY および MCP コア
├── backend/          # kuku-remote-backend：フル版と Lite の共通エンジン（キャプチャ、エンコード、ホスト、保管庫）
├── src/              # React 19 + TypeScript UI（デスクトップ・モバイル・Web コントローラー）
├── src-tauri/        # Tauri 2 シェル：コマンド、ウィンドウ、トレイ、ボスキー、キーボードフック、モバイル入口
├── src-lite/         # KuKu Remote Lite：純 CPU cpui UI
├── web-wasm/         # Web コントローラー向けの純 Rust WASM E2EE・APK マイクロカーネル
├── agent-cli/        # ヘッドレスデーモン（kuku-remote-agent）
├── cli/              # kuku CLI（kuku remote …、kuku mcp stdio）
├── plugins/          # ネイティブ Kotlin（Android 3 種）および Swift（iOS）プラグイン
├── src-ohos/, ohos/  # HarmonyOS NEXT ランタイム（プレビュー）
├── assets/           # README 画像と macOS DMG アートワーク
└── scripts/          # パッケージング、互換性チェック、README デモ撮影スクリプト
```

## 関連する KuKu オープンソースリポジトリ

| リポジトリ | 用途 |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | セルフホストおよびコミュニティ中継ノード |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | ゼロアロケーション可逆スクリーンタイルコーデック、4 フェーズ差分検出、SIMD/WASM マイクロカーネル |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | `KRP v1` ワイヤーコーデックとメッシュ DTO |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | マルチタッチ、キーマップ、マクロ、入力ドメインモデル |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | 純 Rust APK / APKS / AXML / ARSC インスペクター |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | 公式プラグイン集（ターミナル、スクリーンウォール、ポート/フォルダ転送、MCP、PIV、ランチャー、KuKuVM） |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | 依存ゼロの TypeScript / Rust（`no_std` WASM + Sidecar）プラグイン SDK、ABI v1.6.0 スキーマ &amp; CLI |

> **公開範囲**：すべての KuKu Remote クライアント（フル版、Lite、Web、モバイル）、`kuku-remote-agent`、CLI、プロトコル / APK ライブラリ、および `kuku-relay` はオープンソースです。マネージド版 KuKu Cloud コントロールプレーンと macOS [KuKuVM](https://kukuvm.com) エンジンはクローズドソースです。

---

## ソースからのビルドと貢献

前提条件およびフル版・Lite・エージェント・Android のビルド手順については **[`CONTRIBUTING.md`](./CONTRIBUTING.md)** をご覧ください。

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # フル版クライアント
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## 謝辞

<!-- KUKU-CONTRIBUTORS:START -->
**[LINUX DO](https://linux.do/)** および、コードの PR、不具合報告、翻訳、セルフホスト中継ノードの提供を通じて KuKu Remote の改善に貢献してくださるすべてのコミュニティ貢献者の皆さまに感謝いたします。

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

<p align="center"><strong><a href="https://remote.kukuvm.com/ja/contributors/">コミュニティ貢献者ページを見る →</a></strong></p>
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

## ライセンス

**[`AGPL-3.0-only`](./LICENSE)** のもとでのみライセンスされています（商用 OEM ライセンスも利用可能です。[`NOTICE`](./NOTICE)、[`TRADEMARKS.md`](./TRADEMARKS.md)、[`CLA.md`](./CLA.md) をご覧ください）。
