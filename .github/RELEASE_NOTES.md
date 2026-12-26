# KuKu Remote `v0.1.9.046` (2026-12-27)

**Fix P2P pre-frame0 demotion & single-TCP bloat and remote host OTA channel propagation, Fix prflx punched socket drop, 90s UDP preflight poison, relay media-lane blackout, and single-TCP relay stutter, Fix Fedora KDE Wayland screen recording portal authorization & host/controller state desync (#112) & 4 More Updates**  
*修复 P2P 首帧误降级与单 TCP 拥塞及远端更新通道透传、修复跨网 VPN 打洞成功却丢弃套接字、90 秒预检负缓存、中继 0 帧黑屏与单 TCP 低帧率卡顿、修复 Fedora KDE Wayland 无法弹出屏幕录制授权与主被控状态不一致 (#112)等 7 项更新*

### 🐛 Bug Fixes
- **`net`**: Fix pre-Frame-0 UDP loss-hint false demotion before first UDP packet, circular rx_confirmed recovery deadlock after host-initiated UDP demotion, and LanDirect single-TCP bypassing in-flight frame/byte windows (preventing VPN TUN RTT bloat), plus diagnostic logging for silent demotions
- **`ota`**: Respect host ui_preferences.update_channel in remote_check_host_self_update, remote_trigger_host_self_update, background UI OTA prefetch, and /v1/releases/latest fallbacks; auto-check host updates once on opening MobileControlCenter/DesktopStageBar host OTA UI
- **`p2p`**: Fix prflx=true winning punched sockets skipped by tried.insert; fix punch signaling timeout inversion and multi-origin failover; reduce UDP preflight negative cache TTL from 90s to 3s; raise DifferentWan VPN STUN budget; probe steady Ping RTT before rejecting silent P2P upgrade on cold handshake latency
- **`relay`**: Align relay Frame-0 TCP bootstrap with client UDP guards; split TCP->UDP IDR switch from tcp_demoted; disable striped_tcp_mode on single-lane relay; add 4s write timeout, Ping/Pong watchdog & non-blocking primary WS fallback on __media lane; tune healthy OfficialRelay single-TCP window/QP; add host relay UDP OS/TUN route fallback and relay_after_p2p_err winner logging
- **`linux`**: Fix Fedora KDE Wayland interactive portal authorization failures (#112): raise interactive D-Bus probe timeouts (3000ms/2500ms) and avoid bailing before CreateSession on property probe timeout; add KDE Plasma 6 SelectDevices/SelectSources option fallback retries and automatic CombinedRemoteDesktop -> ScreenCast-only fallback for non-user-cancel errors (working with existing linux_uinput); expand multiarch libpipewire-0.3 paths with dlerror capture and surface concrete portal failure reasons in UI permission_hint and diagnostic logs
- **`ui`**: Fix host/controller state desync when Linux host lacks screen capture permission (#112): disconnect freshly opened orphaned KRP sessions on unavailable desktop display (preserving active terminal/transfer/port-mapping sessions), mark initial ungranted desktop connections as terminal_only, wire Tauri re-auth button to 'all' with an in-flight busy guard, and restore toast feedback on KuKu Remote Lite Host tab
- **`host`**: Fix Windows 10/11 LogonUI XAML PasswordBox/PIN auto-unlock (Unicode SendInput fallback on WinSta0\Winlogon when ValuePattern::SetValue is unsupported, VK_SPACE lock-curtain dismissal with 2s slide-up wait, Windows Hello PIN box support, and automatic hostKey backfill/race fix for <=0.1.9.044 entries); auto-reexec Linux AppImage with host core system libraries when bundled Ubuntu 22.04 libs block dlopen of host libpipewire-0.3.so.0 / libei.so.1 / libgbm.so.1 on Fedora 40-43
- **`android`**: Latch per-session safety notice acknowledgement in Android KukuAccessibilityService and deduplicate repeated PunchHoleOffer safety notices in agent_host (resetting on full disconnect and still allowing warning -> critical escalation); add serde alias="message" on SessionSafetyNotice.body so warning details render properly

### ✨ Improvements & Architecture
- **`remote`**: Repatriate dual-pane file transfer, touch keymap, hotkeys & Boss Key, codec/QoS & GPU selection, host connection TOTP, gamepad passthrough, mic uplink, remote power/WoL, and hybrid graphics into out-of-the-box core features (#110), consolidate the 4-tab Settings Center & global search, and seamlessly migrate legacy plugin settings
- **`android`**: Support cross-session 'Do not remind for this frequent device' on Android safety notice overlay: once a controller-to-mobile edge exceeds 3 sessions and 3 days between first and latest use, cloud sets allowDontRemind + peerKey and Android persists per-peer suppression locally while preserving full warnings for new/unfamiliar controllers
- **`ui`**: Add fluid spatial comfort and micro-motions across desktop workbench and mobile UI, keep Route Strategy spec tile single-line at 1024px, fix sliding-tab sync, token contrast & a11y attributes, and mock keep-awake state in demo runtime

### 📋 中文更新说明
- **[修复 · `net`]** 修复首帧尚未发出 UDP 视频包前提前附带丢包标记导致误降级单 TCP、主机降级后 rx_confirmed 互等无法恢复 UDP，以及同局域网单 TCP 绕过在途帧数/字节窗口导致 VPN TUN 下 RTT 膨胀卡顿的问题，并补齐静默降级与 TCP 接管诊断日志
- **[修复 · `ota`]** 修复被控端远程检查与触发更新接口硬编码 stable 通道未读取被控端 dev 通道配置，以及 /v1/releases/latest 兜底查询漏传 channel 参数导致主控端看不到预览版更新按钮的问题；并在移动端与桌面端打开远程更新面板时自动触发一次检测
- **[修复 · `p2p`]** 修复 NAT 打洞收到对端包（prflx=true）却被首轮 tried 集合过滤丢弃导致困在中继的问题；修复打洞信令外层超时倒挂（1300ms < 内部 1700/2200ms）与直连信令未切换健康备用域、UDP 预检失败 90 秒负缓存缩短至 3 秒、放宽跨网 VPN 下 STUN 预算，并在静默升直连前补充稳态 Ping RTT 探测避免冷握手耗时误拒健康 P2P
- **[修复 · `relay`]** 修复中继首帧走 TCP 引导误清 udp_active 及误触发 pre-first-frame UDP blackhole、TCP→UDP 切换误写 qos.tcp_demoted=true、单通道中继误开 160ms 条带乱序等待的问题；为被控端 __media 媒体通道补齐 4s 写超时、心跳探活与非阻塞主通道回落根治 0 帧假死，放宽健康中继单 TCP 在途窗口与 2K HEVC QP 上限，并补齐被控端中继 UDP 物理网卡失败回落 OS/TUN 路由与胜出日志
- **[修复 · `linux`]** 修复 Fedora KDE Wayland 场景下点击「屏幕录制权限 / 重新弹窗授权 Wayland Portal」无法弹出授权窗的问题：延长交互式 D-Bus 探测超时（3000ms/2500ms）并不再因属性探测超时直接跳过弹窗，为 KDE Plasma 6 补齐 SelectDevices/SelectSources 参数降级重试及非用户取消失败自动回退 ScreenCast-only（与已授权的 linux_uinput 配合工作），扩展 libpipewire-0.3 多架构查找路径并采集 dlerror 与真实 Portal 错误直显到界面提示及诊断日志（#112）
- **[修复 · `ui`]** 修复 Linux 被控端缺少录屏权限时主控端桌面连接失败但被控端仍显示「已连接正在被控」的脱节问题：桌面不可用中止进入时自动断开孤立的 KRP 会话（保留已有终端/文件/端口映射会话），无录屏权限接入初始状态标记为 terminal_only，同时为 Tauri「重新弹窗授权 Wayland Portal」接入 all 权限与防重入锁、为 Lite 宿主页补齐授权结果 toast 反馈（#112）
- **[修复 · `host`]** 修复 Windows 10/11 XAML 锁屏界面（LogonUI.exe）不支持 ValuePattern::SetValue、Shift 键无法推开锁屏壁纸遮罩、Windows Hello PIN 输入框被拒及从 <=0.1.9.044 升级后缺少 hostKey 绑定导致自动解锁不生效的问题；修复 Linux AppImage 内置旧版系统库（libsystemd/libselinux/libudev 等）在 Fedora 40-43 KDE Wayland 等新版发行版上导致 libpipewire-0.3.so.0 动态加载失败无法弹出录屏授权窗的问题
- **[优化 · `remote`]** 将双栏文件传输、触控虚拟键位、快捷键与老板键、编解码/QoS 与显卡选择、本机离线连接 TOTP、手柄透传、麦克风上行、远程电源/WoL 及混合图形引擎回归为开箱标配核心功能（#110），整合 4 分区设置中心大纲与全局搜索，并无感迁移存量配置
- **[修复 · `android`]** 修复 Android 被控端高风险远控安全提醒悬浮窗（KukuAccessibilityService）点击「我已确认安全，继续」后未锁存本会话已确认状态、中继期间每 5 分钟静默 P2P 探测触发反复弹窗，以及 SessionSafetyNotice.body 缺少 alias="message" 导致正文空白的问题（现同会话按风险等级去重锁存，仅允许 warning → critical 升级重弹，断开后复位）
- **[优化 · `android`]** 新增高风险远控安全提醒的常用熟设备跨会话「此常用设备不再提醒」选项：当同一主控端与该手机的历史连接次数超过 3 次且首次至最近使用时间跨度超过 3 天时，由云端下发 allowDontRemind 与 peerKey，Android 悬浮窗展示「此常用设备不再提醒」按钮并按主控端精确持久化，后续跨会话不再打扰该常用设备（新设备或陌生主控端仍保留完整提醒）
- **[优化 · `ui`]** 升级桌面端分栏工作台与移动端空间舒适度及微动效反馈，修复 1024px 宽度下路由策略指标卡折行、滑动标签焦点同步、语义色对比度与无障碍属性，并补齐演示运行时防休眠状态模拟

### 📦 Official Build Artifacts & Verification

- **Windows x64**: `KuKu-Remote-windows-x64-setup.exe`, `KuKu-Remote-windows-x64.msi`, `kuku-windows-x64.exe`
- **macOS Apple Silicon (`arm64`)**: `KuKu-Remote-0.1.9.046-arm64.dmg`, `kuku-darwin-arm64`, `kuku-remote-agent-darwin-arm64`
- **macOS Intel (`x86_64`)**: `KuKu-Remote-0.1.9.046-x64.dmg`, `kuku-darwin-x64`, `kuku-remote-agent-darwin-x64`
- **Linux (`x86_64` & `aarch64`)**: `.deb`, `.AppImage`, static `kuku-remote-agent-*`, `kuku-linux-*`
- **Android (`arm64-v8a`, fixed release keystore SHA-256)**: `full`, `controller`, `agent` APKs
- **iOS / iPadOS 14+ (`arm64`)**: `KuKu-Remote-ios-arm64-unsigned.ipa`
- **Verification**: Every binary and Split OTA archive is accompanied by `.sha256`, `SHA256SUMS.txt`, and GitHub Build Provenance Attestation.
