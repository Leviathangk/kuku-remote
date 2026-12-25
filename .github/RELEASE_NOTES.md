# KuKu Remote `v0.1.9.044` (2026-12-26)

**Fix SameLan blackhole lockout, ListDisplayModes HOL, Android TUN LAN classification & Windows multi-monitor capture stall (PR #109)**  
*修复局域网黑洞冷却/列表队头阻塞/Android TUN 误判与 Windows 多屏采集阻塞 (PR #109)*

### 🐛 Bug Fixes
- **`p2p-media-capture`**: Fix premature zero-frame reconnect relay failover before 3.6s UDP-to-TCP demote and 180s SameLan blackhole lockout (5s guard, 20s LAN cooldown cleared on manual reconnect); dispatch ListDisplayModes asynchronously on the host so slow OS display enumeration never head-of-line blocks SubscribeStream; fix verified SameLan connections forwarded through local Android VPN TUN being mislabeled as RoutedLan, smooth elevated-RTT LAN UDP burst pacing, and enrich winner/disconnect media diagnostics; port community PR #109 (thanks @ArtichoKaleyard) preventing idle/rotated/HDR secondary Windows displays from stalling shared NVENC capture.

### 📋 中文更新说明
- **[修复 · `p2p-media-capture`]** 修复 0 帧重连在 3.6 秒 UDP 降级前提前触发中继并将同局域网锁入 180 秒黑洞冷却的问题（新增 5 秒门禁、同局域网冷却缩短至 20 秒且手动重连即时清除）；将服务端 ListDisplayModes 改为异步派发消除 macOS 枚举显示器阻塞 SubscribeStream 队头问题；修复 Android VPN TUN 转发同局域网直连被误标为「跨子网」并平滑高 RTT 局域网 UDP 突发发送与补齐断连媒体摘要日志；合入社区 PR #109（感谢 @ArtichoKaleyard），修复 Windows 多屏缩略图唤醒空闲副屏及旋转/HDR 副屏占用共享 NVENC 设备导致的降帧阻塞。

### 📦 Official Build Artifacts & Verification

- **Windows x64**: `KuKu-Remote-windows-x64-setup.exe`, `KuKu-Remote-windows-x64.msi`, `kuku-windows-x64.exe`, `kuku-remote-core-win-x64-0.1.9.044.exe.gz`
- **macOS Apple Silicon (`arm64`)**: `KuKu-Remote-0.1.9.044-arm64.dmg`, `KuKu-Remote-macos-arm64-0.1.9.044.app.tar.gz`, `kuku-darwin-arm64`, `kuku-remote-agent-darwin-arm64`
- **macOS Intel (`x86_64`)**: `KuKu-Remote-0.1.9.044-x64.dmg`, `KuKu-Remote-macos-x64-0.1.9.044.app.tar.gz`, `kuku-darwin-x64`, `kuku-remote-agent-darwin-x64`
- **Linux (`x86_64` & `aarch64`)**: `.deb`, `.AppImage`, `kuku-remote-core-linux-x64-0.1.9.044.gz`, static `kuku-remote-agent-*`, `kuku-linux-*`
- **Android (`arm64-v8a`, fixed release keystore SHA-256)**: `full`, `controller`, `agent` APKs
- **iOS / iPadOS 14+ (`arm64`)**: `KuKu-Remote-ios-arm64-unsigned.ipa`
- **Split UI OTA (`UIBundle`)**: `ui-bundle-0.1.9.044.tar.gz`
- **Verification**: Every binary and Split OTA archive is accompanied by `.sha256`, `SHA256SUMS.txt`, and GitHub Build Provenance Attestation.
