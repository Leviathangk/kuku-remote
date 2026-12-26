# KuKu Remote `v0.1.9.045` (2026-12-26)

**Fix macOS capture start HOL & LAN Wi-Fi/TUN RTT jitter, iOS dual-monitor/viewport-clip/auto-unlock (#111), and Windows SM_SWAPBUTTON inversion**  
*修复 macOS 采集启停阻塞与局域网 Wi-Fi/TUN 延迟抖动、iOS 切屏/视口裁切/自动解锁及 Windows 左手鼠标反转*

### 🐛 Bug Fixes
- **`macos-ios-win-p2p`**: 1) Fix LAN 0-frame/RPC-timeout storms & green/orange/red RTT jitter (fb_0484dd58): move macOS ScreenCaptureKit start/stop off Tokio onto a serialized coalescing worker with generation cancellation, dispatch SetAutoClipboard/SetHostCursorHidden asynchronously, enforce BBR on single-TCP LAN streams (eliminating 2-6.7s send_dur stalls), preserve 10% proactive FEC & 12ms pacing for 6-9ms Wi-Fi giant IDRs, pin dual-NIC pinhole IP_BOUND_IF, guard Android+TUN udp_stream bind, fix duplicate round=2 demote, single-writer live_rtt_ms ownership, host-demote ping-pong, and signal-bar hysteresis. 2) Fix GitHub #111 iOS issues: allow auto-unlock over default DirectCipherMode::Weak (control RPCs always use 0x7F Full AEAD) & re-bind hostKey on toggle OFF->ON; scope manual landscape per host so dual-monitor switch does not snap back to portrait; sync WKWebView full-bleed frame/contentOffset/resize after programmatic rotations, cold launch, and foreground resume to fix persistent bottom viewport/toolbar clip. 3) Auto-compensate Windows left-handed mouse setting (SM_SWAPBUTTON) before SendInput (fb_91786e02).

### 📋 中文更新说明
- **[修复 · `macos-ios-win-p2p`]** 1) 根治局域网连接 0 帧/全套 RPC 超时与延迟绿橙红闪变 (fb_0484dd58)：macOS 采集启停改为单队列后台线程异步合并执行（带 generation 防竞态，绝不阻塞 Tokio 会话循环），SetAutoClipboard 与 SetHostCursorHidden 改为异步派发；修复单 TCP 推流未受 BBR 约束在 Wi-Fi 上狂灌 69-100Mbps 致 send_dur=2~6.7s 的问题，6-9ms Wi-Fi 局域网 2K/4K 大关键帧恢复 10% 主动 FEC 与 12ms 平滑发送，补齐双 192.168 网卡打洞 IP_BOUND_IF；修复 Android+TUN 下 udp_stream 物理绑定、重复 round=2 降级、live_rtt_ms 双写互踩、主机静默降级乒乓循环与信号格防闪变迟滞。2) 修复 GitHub #111 三项 iOS 问题：默认 LAN/P2P 弱媒体加密（控制通道已全 AEAD）不再拦截自动解锁并修复开关重开丢 hostKey；手动横屏按主机维度保持（双屏切屏不再回竖屏）；ios_bridge.m 补齐程序化旋转/前后台切换与冷启动后的 WKWebView full-bleed/contentOffset/resize 同步并优化 iOS CSS 100% 视口高度，根治底部栏与底部内容裁切。3) 修复 Windows 左手鼠标模式 (SM_SWAPBUTTON) 下远控左右键反转 (fb_91786e02)。

### 📦 Official Build Artifacts & Verification

- **Windows x64**: `KuKu-Remote-windows-x64-setup.exe`, `KuKu-Remote-windows-x64.msi`, `kuku-windows-x64.exe`, `kuku-remote-core-win-x64-0.1.9.045.exe.gz`
- **macOS Apple Silicon (`arm64`)**: `KuKu-Remote-0.1.9.045-arm64.dmg`, `KuKu-Remote-macos-arm64-0.1.9.045.app.tar.gz`, `kuku-darwin-arm64`, `kuku-remote-agent-darwin-arm64`
- **macOS Intel (`x86_64`)**: `KuKu-Remote-0.1.9.045-x64.dmg`, `KuKu-Remote-macos-x64-0.1.9.045.app.tar.gz`, `kuku-darwin-x64`, `kuku-remote-agent-darwin-x64`
- **Linux (`x86_64` & `aarch64`)**: `.deb`, `.AppImage`, `kuku-remote-core-linux-x64-0.1.9.045.gz`, static `kuku-remote-agent-*`, `kuku-linux-*`
- **Android (`arm64-v8a`, fixed release keystore SHA-256)**: `full`, `controller`, `agent` APKs
- **iOS / iPadOS 14+ (`arm64`)**: `KuKu-Remote-ios-arm64-unsigned.ipa`
- **Split UI OTA (`UIBundle`)**: `ui-bundle-0.1.9.045.tar.gz`
- **Verification**: Every binary and Split OTA archive is accompanied by `.sha256`, `SHA256SUMS.txt`, and GitHub Build Provenance Attestation.
