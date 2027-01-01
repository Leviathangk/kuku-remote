# KuKu Remote `v0.1.9.068` (2027-01-01)

**Default mobile remote orientation to Smart Landscape with 4-mode selector including Lock Portrait (PR #141)**  
*移动端远控屏幕方向默认改为「智能横屏」并升级为 4 档设置（PR #141）*

### ✨ Improvements & Architecture
- **`mobile,settings`**: Merged community PR #141 (@star2000) and upgraded mobile remote orientation to a 4-option 2x2 selector: defaults to Smart Landscape (auto-landscape for desktop targets even when OS portrait lock is enabled, portrait for portrait targets), adds native Lock Portrait alongside Lock Landscape, and keeps Follow Device as an optional mode for backward compatibility.

### 📋 中文更新说明
- **[优化 · `mobile,settings`]** 合入社区 PR #141（@star2000）并将移动端远控屏幕方向升级为 4 档 2×2 网格选项：默认改为「智能横屏」（连横屏电脑自动横屏、连竖屏手机保持竖屏，不受系统竖屏方向锁定困扰），新增原生「锁定竖屏」与「锁定横屏」，同时保留「跟随手机方向」供习惯旧模式的用户自由切换与兼容已有配置。

### 🙏 Community Contributors & Acknowledgements / 社区贡献致谢

- **[@star2000](https://github.com/star2000)** ([#141](https://github.com/kukuvm/kuku-remote/pull/141)): Default mobile remote orientation to Smart Landscape and add Lock Portrait option · 默认移动端远控屏幕方向为智能横屏并新增「锁定竖屏」档位

### 📦 Official Build Artifacts & Verification

- **Split UI OTA (`UIBundle`)**: `ui-bundle-0.1.9.068.tar.gz`
- **Web Remote Controller (`web-remote.kukuvm.com`)**: `web-remote-dist-0.1.9.068.tar.gz`
- **Verification**: Every binary and Split OTA archive is accompanied by `.sha256`, `SHA256SUMS.txt`, and GitHub Build Provenance Attestation.
