<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu Remote Logo" />
  </a>

  <h1>KuKu Remote</h1>

  <p>
    <strong>오픈 소스 · 종단간 암호화(E2EE) · 144 Hz 크로스 플랫폼 원격 데스크톱, 무-SSH 영구 터미널 &amp; AI MCP 게이트웨이</strong>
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
    <a href="https://remote.kukuvm.com"><strong>공식 웹사이트</strong></a> · <a href="https://yc.kukuvm.com"><strong>중국 미러</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>웹 컨트롤러</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>자체 호스팅 릴레이 (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>보안</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.ja.md">日本語</a> · <strong>한국어</strong> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <a href="./README.fr.md">Français</a> · <a href="./README.es.md">Español</a> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/en/home.png" alt="KuKu Remote 데스크톱 홈 (벤토 워크벤치)" width="900" />
  <br />
  <sub>이 README의 모든 스크린샷과 애니메이션은 가상의 데모 데이터로 렌더링되었습니다(실제 계정, 기기 또는 IP 주소 없음). 다시 생성하는 방법은 <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">README 이미지 다시 생성</a>을 참고하세요.</sub>
</p>

**KuKu Remote**는 **Rust**로 작성된 오픈 소스 종단간 암호화 원격 데스크톱으로, **Windows, macOS, Linux, Android, iOS/iPadOS 및 브라우저**를 지원합니다. 최대 **144 Hz** 데스크톱 스트리밍, 루팅 없는 휴대폰 제어, 그리고 AI 에이전트 친화적인 **MCP 게이트웨이**를 포함한 **SSH 없는 영구 원격 터미널**을 제공합니다. 순수 CPU 렌더링 기반의 **KuKu Remote Lite** 에디션을 사용하면 구형 기기(Windows 7, macOS 11, glibc 2.28 Linux)도 계속 연결할 수 있습니다.

> [!IMPORTANT]
> [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)의 모든 공식 설치 파일은 GitHub 호스티드 러너에서 이 저장소로부터 직접 빌드되며, 검증 가능한 **GitHub Artifact Attestation**을 포함합니다.

<p align="center">
  <sub><strong><a href="#에디션-한눈에-보기">에디션 한눈에 보기</a> · <a href="#데모">데모</a> · <a href="#기능-둘러보기">기능 둘러보기</a> · <a href="#kuku-remote-lite">KuKu Remote Lite</a> · <a href="#연결-및-자체-호스팅">연결 및 자체 호스팅</a> · <a href="#보안-모델">보안 모델</a> · <a href="#다운로드-및-검증">다운로드 및 검증</a> · <a href="#업데이트">업데이트</a> · <a href="#저장소-구조">저장소 구조</a> · <a href="#소스에서-빌드-및-기여">소스에서 빌드 및 기여</a></strong></sub>
</p>

---

## 에디션 한눈에 보기

| 에디션 | 실행 환경 | 다른 기기 제어 | 원격 제어 받기 | 추천 상황 |
|---|---|:---:|:---:|---|
| **KuKu Remote** (전체 버전, Tauri 2 + React) | Windows 10/11, macOS 12.3+, Linux x64/ARM64 | ✅ | ✅ | 모든 기능 필요: 벤토 워크벤치, 스크린 월, 터미널, 파일 전송, 도구 상자, 무선 보조 디스플레이 |
| **KuKu Remote Lite** (순수 CPU `cpui`, WebView 불필요) | Windows 7 SP1–11, macOS 11+, Linux glibc ≥ 2.28 (UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+) | ✅ | ✅ | 구형 또는 제한된 기기, WebView2/WebKitGTK 미설치 환경, 최소 리소스 사용 |
| **Android** (`full` / `controller` / `agent`) | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | 휴대폰으로 PC 제어 또는 10손가락 터치·무루팅 휴대폰 호스팅 (Android ≤ 9 / 32비트 `armeabi-v7a` / x86 전용 에뮬레이터 미지원) |
| **iOS / iPadOS** | iOS 14+ | ✅ | 화면 공유 전용 | Magic Keyboard, Split View 및 위젯을 지원하는 iPhone/iPad 컨트롤러 |
| **웹 컨트롤러** | 모든 최신 브라우저 ([web-remote.kukuvm.com](https://web-remote.kukuvm.com)) | ✅ | — | 공용 또는 관리형 PC에서 설치 없이 사용 |
| **`kuku-remote-agent` + `kuku` CLI** | 헤드리스 Linux x86_64/aarch64, macOS | CLI 이용 | ✅ (터미널 / 파일 / MCP) | 데스크톱이 없는 서버, 스크립트 및 AI 에이전트 |
| **HarmonyOS NEXT** *(프리뷰)* | `src-ohos/` + `ohos/` | ✅ | 화면 공유 | 소스에서 직접 빌드; 릴리스 패키지 미제공 |

---

## 데모

<div align="center">
<table>
  <tr>
    <th align="center">원격 데스크톱 스테이지</th>
    <th align="center">SSH 없는 터미널</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="원격 데스크톱을 열고 스트림 화질을 전환하는 데모" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="tmux 및 AI CLI가 포함된 영구 원격 터미널" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — 연결, 화질 전환, 자동 숨김 도구 모음 전체 화면</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="KuKu Remote Lite 원격 세션 데모" width="720" /></td>
  </tr>
</table>
</div>

---

## 기능 둘러보기

### 홈 및 기기 관리

<table>
  <tr>
    <th align="center">벤토 워크벤치</th>
    <th align="center">기기 관리자</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="벤토 홈" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="기기 관리자" /></td>
  </tr>
</table>

- **6개의 최상위 뷰**: 홈 · 기기 · 원격 연결 · 파일 전송 · 스크린 월 · 도구 상자.
- **벤토 워크벤치** (또는 **클래식 컴팩트**) 홈: OS, 해상도, 주사율, 경로를 표시하는 기기 카드, 실시간 **디스플레이 스냅샷**, 2×4 **빠른 도구** 그리드(재부팅, 종료, 화면 잠금, 터미널, 녹화, 스크린샷, 파일 보내기 / 받기), 실시간 **CPU / RAM / 디스크 / 네트워크** 성능 지표, 그리고 **즐겨찾기 기기**.
- **기기 관리자**: 이름, 메모 또는 IP로 검색; **메모**, **즐겨찾기 ★**, **사용자 지정 그룹**, "오프라인 · 3시간 전" 타임스탬프, Windows, macOS, Linux, Android, iOS/iPadOS, HarmonyOS, KuKuVM 및 브라우저(Chrome / Safari / Firefox / Edge) 기기별 구분 아이콘 제공. 메모, 즐겨찾기 및 환경 설정은 모든 기기에서 실시간으로 동기화됩니다.
- **가상 기기(KuKuVM)**: [KuKuVM](https://kukuvm.com)의 Android 가상 머신이 물리적 기기와 나란히 표시되며 원격 부팅과 무음 APK 설치를 지원합니다.

### 어디서나 연결

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="원격 연결" width="900" /></p>

- **9자리 기기 ID**, LAN IP 또는 호스트 이름과 **5분 동적 보안 코드** 또는 **사용자 지정 비밀번호**로 연결할 수 있으며, 로그인하면 동일 계정의 기기끼리 확인 창 없이 신뢰됩니다.
- **LAN 검색**, **즐겨찾기**, **QR 코드 로그인**(신뢰된 기기 또는 유휴 시 자동 로그아웃되는 임시 기기), OAuth 로그인, 자체 릴레이를 활용한 **프라이빗 클라우드(무로그인)**를 지원합니다.
- 경로는 자동으로 경합 선택됩니다: **LAN 직접 연결 → WAN P2P(KRP-UDP) → 자체 호스팅 릴레이 → 공식 멀티 레인 릴레이**. 현재 경로는 색상 칩으로 표시됩니다. NAT 유형 감지, 포트 스트라이드 예측 및 생일 역설 홀 펀칭을 통해 대부분의 공유기, Clash/TUN fake-IP, Tailscale 및 EasyTier 환경에서도 P2P 연결이 유지됩니다.
- 기기별 또는 전역 **릴레이 강제**, UDP가 제한되는 네트워크를 위한 TCP/WSS 전용 모드, UPnP / NAT-PMP / PCP 매핑 및 DDNS(선택)를 지원하는 **고정 P2P 수신 포트**, 구성 가능한 **네트워크 프록시**를 제공합니다.

### 원격 데스크톱 스테이지

<p align="center"><img src="./assets/readme/en/stage.png" alt="제어 센터가 포함된 원격 데스크톱 스테이지" width="900" /></p>

- 하드웨어 인코딩 기반 **최대 144 fps** (Windows DXGI → WGC → GDI 캡처 + Media Foundation H.264, macOS ScreenCaptureKit + VideoToolbox, Linux X11/Wayland) 및 HDR 톤 매핑 지원.
- 기기별 또는 전역 기본 **화질 프리셋**(스마트 자동, 원본, 초고화질, HD, 부드러움, 저지연, 데이터 절약); **화면 배율** 맞춤 / 1:1 / 늘리기 / 사용자 지정(50–200%), 원격 **시스템 디스플레이 배율**, 해상도 모드, 화면이 넘칠 때 표시되는 실시간 **미니맵**.
- **다중 모니터**: 디스플레이 탭, 전체 디스플레이 보기, 디스플레이별 개별 창, 최대 4개의 **가상 확장 디스플레이**, 태블릿·휴대폰·노트북을 보조 모니터로 활용하는 **무선 보조 디스플레이**.
- **Chrome 스타일 탭**: 세션을 드래그해 별도 창으로 분리하고 다시 드롭해 병합할 수 있으며, 기본 창을 유지하거나 스테이지 뒤로 숨길 수 있습니다.
- **완벽한 키보드 지원**: Mac ↔ Windows 보조 키 매핑(스마트 하이브리드 / 엄격 / 맞바꾸기), 시스템 단축키 캡처(Win, Alt+Tab, Cmd+Tab, Cmd+Space…), F1–F12 패스스루, 트랙패드 제스처 패스스루, Ctrl+Alt+Del 및 잠금 단축키.
- **원격 오디오**, **스마트 클립보드**(텍스트, 이미지, 파일 양방향 복사/붙여넣기 및 드래그 앤 드롭), **녹화 및 스크린샷**, 도구 모음 모드(스마트 / 고정 / 풀탭 / 플로팅 볼이 있는 잠금 모드).

### 스크린 월

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="스크린 월" width="900" /></p>

자동 / 2×2 / 3×3 / 4×4 격자로 여러 기기를 한 번에 모니터링할 수 있습니다(맞춤/채우기, 1초 – 5초 새로 고침, 자동 연결, 전체 어둡게/깨우기). 헤드리스 서버는 터미널 타일로 표시되며, 아무 타일이나 더블 클릭하면 전용 60–144 Hz 세션이 열립니다.

### SSH 없는 터미널, MCP 게이트웨이 및 CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="SSH 없는 터미널" width="900" /></p>

- 창 분할을 지원하는 다중 탭 영구 **PTY 세션**(PowerShell, zsh, bash)으로 **연결이 끊겨도 세션이 유지**됩니다. SSH 포트를 열 필요가 없고 위의 모든 경로에서 동작하며, 헤드리스 Linux 서버에는 약 6 MB 정적 `kuku-remote-agent`만 있으면 됩니다.
- **Claude Code, Codex, Gemini CLI 및 tmux** 최적화: Shift+Enter, 브래킷 붙여넣기, 0 ms 대역 외 Ctrl+C, 256 KiB 흐름 제어, 모바일 기호 막대, 원격 서버 CLI 로그인을 위한 루프백 **OAuth 콜백 터널**.
- **MCP 게이트웨이**(`127.0.0.1:17581` 또는 `kuku mcp stdio`): 보기 / 백그라운드 / 조작 모드용 `kuku_*` 도구 41개, 범위별 호스트 스위치, 사용자 개입 **일시 정지 단축키**, 감사 로그 제공.
- **`kuku` CLI**: 스크립트 및 자동화를 위한 `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …`.

### 파일 전송 및 APK 설치

<p align="center"><img src="./assets/readme/en/files.png" alt="이중 창 파일 전송" width="900" /></p>

청크 전송 및 창 간 드래그 앤 드롭을 지원하는 이중 창 종단간 암호화 파일 관리자입니다. `.apk` 및 분할 `.apks` 번들은 오프라인으로 검사한 뒤 Android 휴대폰이나 KuKuVM으로 전송합니다(KuKuVM에서는 무음 설치).

### 도구 상자 및 포트 포워딩

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="도구 상자" width="900" /></p>

터미널, 무선 보조 디스플레이, 파일 전송, 스크린 월, APK 설치 프로그램 및 **AI MCP 게이트웨이 & 보안 센터**를 한곳에 모았습니다. **포트 포워딩**은 암호화된 세션을 통해 TCP 포트(`-L`) 또는 SOCKS5 프록시(`-D`)를 전달하며, 클라우드 동기화, JSON 가져오기/내보내기 및 호스트 측 정책을 지원합니다.

### 보안 및 개인정보

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="호스트 보안 설정" width="900" /></p>

- 호스트 인증: 동적 보안 코드, 사용자 지정 비밀번호, **수동 승인**, 본인 계정이라도 확인을 요구하는 옵션, **페어링된 신뢰된 컨트롤러**.
- **프라이버시 블랙아웃**(Ctrl+Alt+Shift+B)은 작업하는 동안 물리적 화면을 끄고 커서를 숨깁니다. **기본 활성화** 및 **연결 종료 시 호스트 자동 잠금**은 기기별로 기억됩니다.
- 긴급 중지 버튼이 있는 **호스트 보호 배너**, 호스팅 활성화 전 **사기 방지 경고**, 모바일 **앱 잠금**(PIN / 패턴 / 생체 인증), 모든 창을 즉시 숨기는 **보스 키**, 게스트 전원 제어 제한, 로컬 보안 감사 로그를 제공합니다.

### 개인화

<table>
  <tr>
    <th align="center">외관 및 테마 설정</th>
    <th align="center">앱 내 공지사항</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="외관 설정" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="공지사항 대화 상자" /></td>
  </tr>
</table>

라이트 / 다크 / 시스템 테마, 사용자 지정 색상 선택기가 있는 강조 색상 팔레트, 5가지 기본 색상, 조절 가능한 모서리 반경, 단색/그라데이션 버튼, 벤토 / 클래식 홈 레이아웃을 모두 **설정 → 일반**에서 바꿀 수 있습니다. 종 아이콘에서 공지사항을 바로 열 수 있으며, **정보 → 변경 기록**은 실시간으로 불러옵니다.

### 모바일 컨트롤러

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="모바일 기기 목록" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="모바일 원격 스테이지" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="모바일 프로필" width="230" /></td>
  </tr>
</table>

- **화면 터치** 또는 **마우스 포인터** 모드, 스크롤 조이스틱이 달린 3상태 **가상 마우스**, 확대 시 한 손가락 이동, 풀 **PC 키보드** 및 Termux 스타일 2줄 단축키 바.
- 자동 / 가로 / 세로 화면 방향, 앱 전환 시 **화면 속 화면(PiP)**, Android / KuKuVM 앱을 원격 실행하고 홈 화면 바로 가기로 고정하는 **앱** 탭(데스크톱 `.lnk` / `.app` / `.desktop`, Android 바로 가기, iOS 위젯).
- **Android 에디션**: `controller`(민감 권한 0개, CI에서 `aapt2`로 검증), `agent`(10손가락 접근성 제스처 합성기, 내부 오디오, APK 설치 프로그램, AMOLED 검은 화면 절전 방지를 갖춘 무루팅 호스팅), `full`(모두 포함).

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="KuKu Remote Lite 기기 목록" width="900" /></p>

**KuKu Remote Lite**는 [`cpui`](https://github.com/DEEIX-AI/cpui) 툴킷으로 제작된 네이티브 순수 CPU 에디션입니다. **WebView2, WebKitGTK 또는 GPU 드라이버가 필요하지 않으며**, 작은 단일 바이너리로 배포되고 전체 버전과 동일한 Rust 엔진(`kuku-remote-backend`), 계정, 북마크 및 릴레이를 공유합니다.

| 플랫폼 | 최소 사양 |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64 (Server 2008 R2+ 포함), WebView2 불필요 |
| macOS | macOS 11 Big Sur 이상, Apple Silicon 및 Intel |
| Linux | glibc ≥ 2.28 x64 / ARM64 — UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+; GTK / WebKitGTK 불필요 |

<details>
  <summary><strong>📸 KuKu Remote Lite 6종 스크린샷 펼쳐보기 (원격 세션, 전체 화면, 호스트, 릴레이, 서비스 및 다크 테마)</strong></summary>

<table>
  <tr>
    <th align="center">도구 모음이 있는 원격 세션</th>
    <th align="center">전체 화면 (도구 모음 자동 숨김)</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Lite 원격 세션" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Lite 전체 화면" /></td>
  </tr>
  <tr>
    <th align="center">호스트 — 원격 제어 받기</th>
    <th align="center">릴레이 및 프라이빗 클라우드</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Lite 호스트 탭" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Lite 릴레이 탭" /></td>
  </tr>
  <tr>
    <th align="center">서비스, 업데이트 및 진단</th>
    <th align="center">다크 테마</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Lite 서비스 탭" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Lite 다크 테마" /></td>
  </tr>
</table>
</details>

- **원격**: 계정 기기를 **온라인** 및 **오프라인** 그룹으로 나누어 원클릭 **연결**을 제공하며, LAN, 프라이빗 클라우드 및 직접 주소 연결을 지원합니다.
- **뷰어**: 맞춤 / 1:1, 모니터 전환, 30 / 60 fps, 경로에 따라 자동 선택되며 도구 모음에서 전환 가능한 화질 프리셋(LAN 원본, P2P 초고화질, 릴레이 균형), 클립보드 동기화, Ctrl+Alt+Del, 상단 가장자리에 마우스를 올리면 나타나고 벗어나면 숨겨지는(고정 가능) **전체 화면** 도구 모음.
- **호스트**: 호스팅 시작 / 일시 정지, 기기 ID 및 동적 코드, 승인 프롬프트, 신뢰된 컨트롤러 및 MCP 스위치 — 호스트는 전체 버전 클라이언트에 터미널, 파일 및 MCP를 계속 제공합니다.
- **계정 / 릴레이 / 서비스**: 비밀번호 또는 QR 로그인, 암호화된 공유 코드가 있는 자체 호스팅 릴레이, 프라이빗 클라우드, 네트워크 프록시, LAN 전용 / 릴레이 전용 모드, 백그라운드 서비스, 로그인 시 자동 실행, 스마트 업데이트 및 진단. 창을 닫으면 깔끔하게 종료되며 트레이 모드는 선택 사항입니다.
- **Lite에서 의도적으로 제외된 기능**: 벤토 워크벤치, 스크린 월, GUI 파일 전송 및 터미널 워크벤치, UI 핫 업데이트, 모바일 빌드 — 이러한 기능은 전체 버전을 사용하세요.

---

## 연결 및 자체 호스팅

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="KuKu Remote 3계층 전송 및 E2EE 아키텍처" width="880" />
</p>

1. **Tier 0 — LAN / WAN P2P (`KRP-UDP`)**: Happy-Eyeballs 경합, UPnP / PCP / NAT-PMP, NACK/TLP 테일 복구를 갖춘 XOR FEC; 일반적인 LAN 지연 시간은 3–15 ms입니다.
2. **Tier 1 — 무료·무제한 자체 호스팅 릴레이**: 명령어 한 줄로 VPS, 공유기 또는 NAS에 [`kuku-relay`](https://github.com/kukuvm/kuku-relay)를 배포할 수 있습니다(systemd / Docker / compose; 앱 내 마법사가 명령어를 생성). 최대 16개의 스트라이프 레인과 KRP-UDP 포워딩, 무로그인 P2P용 내장 STUN을 제공합니다.
3. **Tier 2 — 공식 클라우드 메시**: 로그인하면 멀티 레인 릴레이를 통해 NAT 너머로 연결됩니다.

릴레이는 **암호화된 공유 코드**(`kuku-relay://enc1/…`)로 공유하며 선택적으로 기기 간에 동기화(종단간 암호화 또는 메타데이터 전용)할 수 있습니다. 자체 릴레이에 연결할 수 없는 경우 KuKu Remote는 공식 릴레이로 폴백하기 **전에 먼저 확인**합니다.

---

## 보안 모델

- **모든 경로에서 종단간 암호화 필수**: `X25519` 키 교환, `HKDF-SHA256`, `ChaCha20-Poly1305` 및 `Ed25519` 호스트 신원 고정. 릴레이는 암호문만 볼 수 있으며, 호스트 키가 변경되면 명시적인 재신뢰가 필요합니다.
- **Fail-closed 호스팅**: 계정 바인딩이나 강력한 자격 증명이 없으면 호스트는 수신을 거부합니다. 암호화되지 않은 세션에서는 입력, 파일, 클립보드 또는 터미널이 허용되지 않습니다.
- **투명한 빌드**: 설치 파일은 서명된 출처 증명과 함께 이 저장소에서 빌드되며, 고정된 서명 신원을 통해 업데이트 후에도 OS 권한이 유지됩니다. 세부 정보와 지문은 [`SECURITY.md`](./SECURITY.md)를 참고하세요.

---

## 다운로드 및 검증

**[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)**에서 최신 릴리스를 받으세요(중국 본토 미러: **[yc.kukuvm.com](https://yc.kukuvm.com)**).

| 플랫폼 | 파일 | 비고 |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | 전체 버전, 로그인 전 서비스 및 UAC 보안 데스크톱 지원 |
| macOS 12.3+ (Apple Silicon / Intel) | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | 응용 프로그램 폴더로 드래그해 설치; 고정 서명으로 화면 기록 및 손쉬운 사용 권한 유지 |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | 컨트롤러 및 호스트 (X11 / Wayland) |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | 컨트롤러 및 호스트 |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | 단일 실행 파일, WebView2 불필요 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg` (`.tar.gz` 포함) | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb` (`.tar.gz` 포함) | glibc ≥ 2.28, UOS 20 / Kylin V10 SP1 |
| 헤드리스 에이전트 | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | 터미널, 파일 및 MCP용 정적 데몬 |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` 및 `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | 서명 지문은 [`SECURITY.md`](./SECURITY.md) 참고; Android ≤ 9, 32비트 `armeabi-v7a`, x86 전용 에뮬레이터 미지원 |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | 미서명, 사이드로딩 도구용 |

Linux 한 줄 설치 / 업데이트 (root 또는 비-root 사용자 서비스 자동 감지):

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

파일이 이 저장소에서 빌드되었는지 검증하려면:

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## 업데이트

공식 데스크톱 빌드는 3가지 트랙으로 업데이트됩니다: 1초 미만의 **UI 번들**(벽돌 방지 부팅 워치독 포함), 무음 **코어 패치**, 전체 설치 파일 — 모두 Ed25519로 서명되며 IPC ABI 검사를 거칩니다. 소스에서 빌드하면 `KUKU_IS_COMMUNITY_BUILD=1`이 설정되어 분할 OTA가 비활성화되므로 공식 업데이트가 변경 사항을 덮어쓰지 않습니다. 소스에서 빌드한 모바일 버전에는 `.oss` 번들 ID 접미사가 붙습니다.

---

## 저장소 구조

```text
.
├── Cargo.toml        # 독립 Rust 워크스페이스 (AGPL-3.0-only)
├── VERSION           # 빌드 버전 X.Y.Z.BBB
├── crate/            # KRP v1 전송, KRP-UDP (FEC/NACK), X25519 E2EE, PTY 및 MCP 코어
├── backend/          # kuku-remote-backend: 전체 버전과 Lite 공용 엔진 (캡처, 인코딩, 호스팅, 볼트)
├── src/              # React 19 + TypeScript UI (데스크톱, 모바일 및 웹 컨트롤러)
├── src-tauri/        # Tauri 2 셸: 커맨드, 창, 트레이, 보스 키, 키보드 훅, 모바일 진입점
├── src-lite/         # KuKu Remote Lite: 순수 CPU cpui UI
├── web-wasm/         # 웹 컨트롤러용 순수 Rust WASM E2EE 및 APK 마이크로커널
├── agent-cli/        # 헤드리스 데몬 (kuku-remote-agent)
├── cli/              # kuku CLI (kuku remote …, kuku mcp stdio)
├── plugins/          # 네이티브 Kotlin (Android 3종) 및 Swift (iOS) 플러그인
├── src-ohos/, ohos/  # HarmonyOS NEXT 런타임 (프리뷰)
├── assets/           # README 이미지 및 macOS DMG 아트워크
└── scripts/          # 패키징, 호환성 검사 및 README 데모 캡처 스크립트
```

## 관련 KuKu 오픈 소스 저장소

| 저장소 | 용도 |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | 자체 호스팅 및 커뮤니티 릴레이 노드 |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | 제로 할당 무손실 화면 타일 코덱, 4단계 변경 영역 디프 및 SIMD/WASM 마이크로커널 |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | `KRP v1` 와이어 코덱 및 메시 DTO |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | 멀티터치, 키맵, 매크로 및 입력 도메인 모델 |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | 순수 Rust APK / APKS / AXML / ARSC 검사기 |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | 공식 플러그인 모음 (터미널, 스크린 월, 포트/폴더 매핑, MCP 게이트웨이, PIV, 앱 런처, KuKuVM) |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | 무의존성 TypeScript / Rust (`no_std` WASM + Sidecar) 플러그인 SDK, ABI v1.6.0 스키마 및 CLI |

> **공개 범위**: 모든 KuKu Remote 클라이언트(전체 버전, Lite, 웹, 모바일), `kuku-remote-agent`, CLI, 프로토콜/APK 라이브러리 및 `kuku-relay`는 오픈 소스입니다. 관리형 KuKu Cloud 컨트롤 플레인과 macOS [KuKuVM](https://kukuvm.com) 엔진은 비공개 소스입니다.

---

## 소스에서 빌드 및 기여

사전 요구 사항과 전체 버전, Lite, 에이전트 및 Android 빌드 방법은 **[`CONTRIBUTING.md`](./CONTRIBUTING.md)**를 참고하세요.

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # 전체 버전 클라이언트
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## 감사의 말

<!-- KUKU-CONTRIBUTORS:START -->
**[LINUX DO](https://linux.do/)**와 코드 PR, 이슈 제보, 번역, 자체 호스팅 릴레이 노드를 통해 KuKu Remote를 함께 개선해 주시는 모든 커뮤니티 기여자분들께 감사드립니다.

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

<p align="center"><strong><a href="https://remote.kukuvm.com/ko/contributors/">커뮤니티 기여자 페이지 보기 →</a></strong></p>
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

## 라이선스

**[`AGPL-3.0-only`](./LICENSE)** 라이선스로만 배포됩니다(상용 OEM 라이선스 이용 가능; [`NOTICE`](./NOTICE), [`TRADEMARKS.md`](./TRADEMARKS.md) 및 [`CLA.md`](./CLA.md) 참고).
