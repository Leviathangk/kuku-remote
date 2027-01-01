<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu Remote Logo" />
  </a>

  <h1>KuKu Remote</h1>

  <p>
    <strong>Open Source · Ende-zu-Ende-verschlüsselt · 144 Hz Cross-Platform Remote-Desktop, Terminal ohne SSH &amp; KI-MCP-Gateway</strong>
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
    <a href="https://remote.kukuvm.com"><strong>Website</strong></a> · <a href="https://yc.kukuvm.com"><strong>Spiegel China</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>Web-Controller</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>Self-Hosted Relay (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>Sicherheit</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.ja.md">日本語</a> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <strong>Deutsch</strong> · <a href="./README.fr.md">Français</a> · <a href="./README.es.md">Español</a> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/en/home.png" alt="KuKu Remote Desktop-Startseite (Bento-Workbench)" width="900" />
  <br />
  <sub>Alle Screenshots und Animationen in dieser README wurden mit fiktiven Demodaten erzeugt (keine echten Konten, Geräte oder IP-Adressen). Siehe <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">README-Grafiken neu erzeugen</a>.</sub>
</p>

**KuKu Remote** ist eine quelloffene, Ende-zu-Ende-verschlüsselte Remote-Desktop-Lösung für **Windows, macOS, Linux, Android, iOS/iPadOS und den Browser**, entwickelt in **Rust**. Sie überträgt Desktops mit bis zu **144 Hz**, steuert Smartphones ohne Root-Zugriff und öffnet ein **persistentes Fernterminal ohne SSH** — inklusive eines KI-Agenten-freundlichen **MCP-Gateways**. Die reine CPU-Variante **KuKu Remote Lite** bindet auch ältere Systeme (Windows 7, macOS 11, Linux mit glibc 2.28) zuverlässig ein.

> [!IMPORTANT]
> Jedes offizielle Installationspaket in den [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) wird direkt aus diesem Repository auf GitHub-gehosteten Runnern gebaut und trägt eine überprüfbare **GitHub Artifact Attestation**.

<p align="center">
  <sub><strong><a href="#editionen-im-überblick">Editionen im Überblick</a> · <a href="#demos">Demos</a> · <a href="#funktionsübersicht">Funktionsübersicht</a> · <a href="#kuku-remote-lite">KuKu Remote Lite</a> · <a href="#verbindung--self-hosting">Verbindung & Self-Hosting</a> · <a href="#sicherheitsmodell">Sicherheitsmodell</a> · <a href="#herunterladen--prüfen">Herunterladen & prüfen</a> · <a href="#updates">Updates</a> · <a href="#repository-struktur">Repository-Struktur</a> · <a href="#aus-dem-quellcode-bauen--mitwirken">Aus dem Quellcode bauen & mitwirken</a></strong></sub>
</p>

---

## Editionen im Überblick

| Edition | Läuft auf | Andere steuern | Gesteuert werden | Wann geeignet… |
|---|---|:---:|:---:|---|
| **KuKu Remote** (Vollversion, Tauri 2 + React) | Windows 10/11, macOS 12.3+, Linux x64/ARM64 | ✅ | ✅ | Wenn Sie alles möchten: Bento-Workbench, Bildschirmwand, Terminal, Dateiübertragung, Werkzeuge, kabelloser Zweitbildschirm |
| **KuKu Remote Lite** (reine CPU `cpui`, ohne WebView) | Windows 7 SP1–11, macOS 11+, Linux glibc ≥ 2.28 (UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+) | ✅ | ✅ | Ältere oder abgeschottete Rechner, kein WebView2/WebKitGTK, minimaler Ressourcenbedarf |
| **Android** (`full` / `controller` / `agent`) | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | Steuerung vom Smartphone zum PC oder Root-freies Phone-Hosting mit 10-Finger-Touch (kein Android ≤ 9 / 32-Bit `armeabi-v7a` / reine x86-Emulatoren) |
| **iOS / iPadOS** | iOS 14+ | ✅ | Nur Bildschirmfreigabe | iPhone/iPad-Controller mit Magic Keyboard, Split View & Widgets |
| **Web-Controller** | Jeder moderne Browser ([web-remote.kukuvm.com](https://web-remote.kukuvm.com)) | ✅ | — | Ohne Installation auf geliehenen oder verwalteten Computern |
| **`kuku-remote-agent` + `kuku` CLI** | Headless Linux x86_64/aarch64, macOS | per CLI | ✅ (Terminal / Dateien / MCP) | Server ohne Desktop, Skripte und KI-Agenten |
| **HarmonyOS NEXT** *(Vorschau)* | `src-ohos/` + `ohos/` | ✅ | Bildschirmfreigabe | Aus dem Quellcode bauen; noch kein Release-Paket |

---

## Demos

<div align="center">
<table>
  <tr>
    <th align="center">Remote-Desktop-Ansicht</th>
    <th align="center">Terminal ohne SSH</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="Remote-Desktop öffnen und Übertragungsqualität umschalten" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="Persistentes Fernterminal mit tmux und einer KI-CLI" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — verbinden, Qualität wechseln, Vollbild mit automatisch ausblendbarer Symbolleiste</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="KuKu Remote Lite Fernzugriff-Demo" width="720" /></td>
  </tr>
</table>
</div>

---

## Funktionsübersicht

### Startseite & Geräteverwaltung

<table>
  <tr>
    <th align="center">Bento-Workbench</th>
    <th align="center">Geräteverwaltung</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="Bento-Startseite" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="Geräteverwaltung" /></td>
  </tr>
</table>

- **Sechs Hauptansichten**: Startseite · Geräte · Fernverbindung · Dateiübertragung · Bildschirmwand · Werkzeuge.
- **Bento-Workbench** (oder **Klassisch kompakt**) als Startseite: Gerätekarte mit Betriebssystem, Auflösung, Bildwiederholrate und Verbindungsweg; Live-**Displayvorschauen**; ein 2×4-**Schnelltools**-Raster (Neustart, Herunterfahren, Bildschirm sperren, Terminal, Aufnehmen, Screenshot, Datei senden / empfangen); Live-**CPU- / RAM- / Datenträger- / Netzwerk**-Telemetrie; sowie Ihre **Favoriten**.
- **Geräteverwaltung**: Suche nach Name, Notiz oder IP; **Notizen**, **Favoriten ★**, **eigene Gruppen**, Zeitstempel wie „offline · vor 3 Std.“ sowie eigene Kennzeichnungen für Windows, macOS, Linux, Android, iOS/iPadOS, HarmonyOS, KuKuVM und Browser-Geräte (Chrome / Safari / Firefox / Edge). Notizen, Favoriten und Einstellungen werden in Echtzeit geräteübergreifend synchronisiert.
- **Virtuelle Geräte (KuKuVM)**: Android-VMs aus [KuKuVM](https://kukuvm.com) erscheinen direkt neben physischen Geräten, lassen sich aus der Ferne starten und unterstützen stille APK-Installationen.

### Überall verbinden

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="Fernverbindung" width="900" /></p>

- Verbindung per **9-stelliger Geräte-ID**, LAN-IP oder Hostname plus **5-Minuten-Sicherheitscode** oder **eigenem Passwort** — oder einfach anmelden: Geräte im selben Konto vertrauen einander ohne Rückfragen.
- **LAN-Erkennung**, **Favoriten**, **QR-Code-Anmeldung** (vertrauenswürdiges oder temporäres Gerät, das sich bei Inaktivität abmeldet), OAuth-Anmeldung und **Private Cloud (ohne Login)** mit eigenem Relay.
- Verbindungsrouten werden automatisch gegeneinander getestet: **LAN direkt → WAN P2P (KRP-UDP) → eigenes Self-Hosted Relay → offizielles Multi-Lane-Relay**, mit einem farbigen Badge für den aktiven Pfad. NAT-Typ-Erkennung, Port-Stride-Vorhersage und Birthday-Paradox-Hole-Punching halten P2P auch hinter den meisten Routern, Clash/TUN Fake-IP, Tailscale und EasyTier aktiv.
- Pro Gerät oder global **Relay erzwingen**, ein reiner TCP/WSS-Modus für Netze mit UDP-Drosselung, ein **fester P2P-Lauschport** mit optionalem UPnP / NAT-PMP / PCP-Mapping und DDNS sowie ein konfigurierbarer **Netzwerk-Proxy**.

### Remote-Desktop-Ansicht

<p align="center"><img src="./assets/readme/en/stage.png" alt="Remote-Desktop-Ansicht mit Kontrollzentrum" width="900" /></p>

- **Bis zu 144 fps** mit Hardware-Codierung (Windows DXGI → WGC → GDI-Aufnahme + Media Foundation H.264, macOS ScreenCaptureKit + VideoToolbox, Linux X11/Wayland) und HDR-Tone-Mapping.
- **Qualitätsprofile** (Smart Auto, Original, Ultra, HD, Flüssig, Niedrige Latenz, Datensparmodus) pro Gerät oder global als Standard; **Ansichtsskalierung** Einpassen / 1:1 / Strecken / Benutzerdefiniert (50–200 %) sowie entfernte **System-Skalierung**, Auflösungsmodi und eine Live-**Minimap** bei vergrößertem Bild.
- **Multi-Monitor**: Bildschirm-Tabs, Alle-Bildschirme-Ansicht, ein Fenster pro Bildschirm, bis zu 4 **virtuelle erweiterte Bildschirme** sowie ein **kabelloser Zweitbildschirm**, der ein Tablet, Smartphone oder Laptop als zusätzlichen Monitor nutzt.
- **Chrome-ähnliche Tabs**: Sitzungen per Drag-and-Drop in ein eigenes Fenster herauslösen und zum Zusammenführen wieder ablegen; Hauptfenster sichtbar lassen oder hinter der Sitzung verbergen.
- **Durchdachte Tastatursteuerung**: Mac ↔ Windows-Modifikator-Mapping (Smart Hybrid / Strikt / Tauschen), Abfangen von Systemkürzeln (Win, Alt+Tab, Cmd+Tab, Cmd+Leertaste…), F1–F12-Durchreichung, Trackpad-Gesten, Strg+Alt+Entf und Sperr-Tastenkürzel.
- **Fern-Audio**, **Smarte Zwischenablage** (Text, Bilder und Dateien, bidirektional per Kopieren/Einfügen und Drag-and-Drop), **Aufnahme und Screenshots** sowie Symbolleisten-Modi (Smart / Angeheftet / Auszieh-Lasche / Gesperrt mit schwebender Kugel).

### Bildschirmwand

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="Bildschirmwand" width="900" /></p>

Überwachen Sie viele Rechner gleichzeitig in Auto-, 2×2-, 3×3- oder 4×4-Rastern mit Einpassen oder Füllen, 1 s – 5 s Aktualisierungsintervall, Auto-Connect sowie alle abdunkeln / aufwecken. Headless-Server erscheinen als Terminal-Kacheln; ein Doppelklick öffnet eine eigene 60–144-Hz-Sitzung.

### Terminal ohne SSH, MCP-Gateway & CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="Terminal ohne SSH" width="900" /></p>

- Persistente Multi-Tab-**PTY-Sitzungen** (PowerShell, zsh, bash) mit geteilten Bereichen, die **Verbindungsabbrüche überleben** — kein offener SSH-Port nötig, funktioniert über jede oben genannte Route, inklusive Headless-Linux-Servern über den ~6 MB großen statischen `kuku-remote-agent`.
- Optimiert für **Claude Code, Codex, Gemini CLI und tmux**: Shift+Enter, Bracketed Paste, 0 ms Out-of-Band Ctrl+C, 256 KiB Flusskontrolle, mobile Symbolleiste und ein Loopback-**OAuth-Callback-Tunnel** für CLI-Anmeldungen auf Remote-Servern.
- **MCP-Gateway** (`127.0.0.1:17581` oder `kuku mcp stdio`) mit 41 `kuku_*`-Tools für Ansicht-, Hintergrund- und Bedienmodi, Bereichs-Schaltern auf dem Host, einer Human-in-the-Loop-**Pause-Taste** und einem Audit-Protokoll.
- **`kuku` CLI**: `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …` für Skripte und Automatisierung.

### Dateiübertragung & APK-Installation

<p align="center"><img src="./assets/readme/en/files.png" alt="Zweispaltige Dateiübertragung" width="900" /></p>

Zweispaltiger, Ende-zu-Ende-verschlüsselter Dateimanager mit Chunk-Übertragung und Drag-and-Drop zwischen beiden Bereichen. `.apk`- und Split-`.apks`-Pakete werden offline analysiert und direkt auf Android-Smartphones oder KuKuVM übertragen (stille Installation auf KuKuVM).

### Werkzeuge & Portweiterleitung

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="Werkzeuge" width="900" /></p>

Terminal, kabelloser Zweitbildschirm, Dateiübertragung, Bildschirmwand, APK-Installer sowie das **KI-MCP-Gateway & Sicherheitszentrum** an einem Ort. Die **Portweiterleitung** leitet TCP-Ports (`-L`) oder einen SOCKS5-Proxy (`-D`) durch die verschlüsselte Sitzung weiter — mit Cloud-Sync, JSON-Import/Export und Host-seitigen Richtlinien.

### Sicherheit & Datenschutz

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="Host-Sicherheitseinstellungen" width="900" /></p>

- Host-Verifizierung: dynamischer Sicherheitscode, eigenes Passwort, **manuelle Bestätigung**, optionale Verifizierung sogar für das eigene Konto sowie **gekoppelte vertrauenswürdige Controller**.
- **Host-Datenschutz-Blackout** (Strg+Alt+Umschalt+B) schaltet den physischen Bildschirm schwarz und blendet den Mauszeiger während Ihrer Sitzung aus; **standardmäßig aktivierbar** und mit **automatischer Host-Sperre bei Trennung**, jeweils pro Gerät gespeichert.
- **Host-Schutzbanner** mit Not-Aus, **Warnhinweis vor Betrug** vor Aktivierung des Hostings, **App-Sperre** (PIN / Muster / Biometrie) auf Mobilgeräten, eine **Boss-Taste** zum sofortigen Verbergen aller Fenster, Einschränkungen für Energiebefehle von Gästen und ein lokales Sicherheits-Audit-Protokoll.

### Personalisierung

<table>
  <tr>
    <th align="center">Darstellung &amp; Themes</th>
    <th align="center">In-App-Ankündigungen</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="Darstellungseinstellungen" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="Ankündigungsdialog" /></td>
  </tr>
</table>

Hell / Dunkel / System als Erscheinungsbild, Akzentpaletten mit eigenem Farbwähler, fünf Grundfarben, anpassbare Eckenradien, einfarbige oder Verlaufs-Schaltflächen sowie Bento- oder Klassik-Startseite — alles unter **Optionen → Allgemein**. Ankündigungen öffnen sich direkt über das Glocken-Symbol, und **Info → Änderungsprotokoll** wird live abgerufen.

### Mobiler Controller

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="Mobile Geräteliste" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="Mobile Fernsteuerungsansicht" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="Mobiles Profil" width="230" /></td>
  </tr>
</table>

- **Touchscreen**- oder **Mauszeiger**-Modus, eine 3-stufige **virtuelle Maus** mit Scroll-Joystick, Ein-Finger-Schwenken im Zoom, eine vollständige **PC-Tastatur** und eine zweizeilige Kurzbefehlsleiste im Termux-Stil.
- Automatische Ausrichtung / Quer- / Hochformat, **Bild-in-Bild** beim App-Wechsel sowie ein **Apps**-Tab, der Android-/KuKuVM-Apps aus der Ferne startet und als Verknüpfung anheftet (Desktop-`.lnk` / `.app` / `.desktop`, Android-Verknüpfungen, iOS-Widgets).
- **Android-Varianten**: `controller` (keine sensiblen Berechtigungen, per `aapt2` in der CI geprüft), `agent` (Root-freies Hosting mit 10-Finger-Bedienungshilfe-Gestensynthese, internem Audio, APK-Installer, AMOLED-Schwarzbild-Wachhaltefunktion) und `full` (beides).

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="KuKu Remote Lite Geräteliste" width="900" /></p>

**KuKu Remote Lite** ist eine native, reine CPU-Edition auf Basis des [`cpui`](https://github.com/DEEIX-AI/cpui)-Toolkits. Sie benötigt **weder WebView2 noch WebKitGTK oder GPU-Treiber**, wird als einzelne kompakte Binärdatei ausgeliefert und teilt sich dieselbe Rust-Engine (`kuku-remote-backend`), dasselbe Konto, Lesezeichen und Relays mit der Vollversion.

| Plattform | Mindestanforderung |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64 (auch Server 2008 R2+), ohne WebView2 |
| macOS | macOS 11 Big Sur+, Apple Silicon und Intel |
| Linux | x64 / ARM64 mit glibc ≥ 2.28 — UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+; ohne GTK / WebKitGTK |

<details>
  <summary><strong>📸 Alle 6 KuKu Remote Lite Screenshots anzeigen (Sitzung, Vollbild, Host, Relays, Dienst &amp; dunkles Design)</strong></summary>

<table>
  <tr>
    <th align="center">Fernsitzung mit Symbolleiste</th>
    <th align="center">Randloses Vollbild (Symbolleiste blendet aus)</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Lite Fernsitzung" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Lite Vollbild" /></td>
  </tr>
  <tr>
    <th align="center">Host — gesteuert werden</th>
    <th align="center">Relays & Private Cloud</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Lite Host-Tab" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Lite Relay-Tab" /></td>
  </tr>
  <tr>
    <th align="center">Dienst, Updates & Diagnose</th>
    <th align="center">Dunkles Design</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Lite Dienst-Tab" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Lite dunkles Design" /></td>
  </tr>
</table>
</details>

- **Remote**: Kontogeräte sind in **Online** und **Offline** gruppiert mit Ein-Klick-**Verbinden**, plus LAN-, Private-Cloud- und Direktadress-Verbindungen.
- **Viewer**: Einpassen / 1:1, Monitorwechsel, 30 / 60 fps, automatisch nach Route gewählte Qualitätsprofile (Original im LAN, Ultra bei P2P, Ausgewogen über Relay) und direkt in der Symbolleiste umschaltbar, Zwischenablage-Sync, Strg+Alt+Entf sowie **randloses Vollbild**, dessen Symbolleiste am oberen Rand erscheint und beim Wegbewegen verschwindet (oder sich anheften lässt).
- **Host**: Hosting starten / pausieren, Geräte-ID und dynamischer Code, Bestätigungsdialoge, vertrauenswürdige Controller und MCP-Schalter — der Host stellt Vollversions-Clients weiterhin Terminal, Dateien und MCP bereit.
- **Konto / Relay / Dienst**: Passwort- oder QR-Anmeldung, Self-Hosted Relays mit verschlüsselten Freigabecodes, Private Cloud, Netzwerk-Proxy, Nur-LAN- / Nur-Relay-Modi, Hintergrunddienst, Autostart, smarte Updates und Diagnose. Das Schließen des Fensters beendet sauber; der Tray-Modus ist optional.
- **Bewusst nicht in Lite enthalten**: Bento-Workbench, Bildschirmwand, grafische Dateiübertragung und Terminal-Workbench, Hot-UI-Updates und mobile Builds — nutzen Sie dafür die Vollversion.

---

## Verbindung & Self-Hosting

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="KuKu Remote 3-stufige Transport- und E2EE-Architektur" width="880" />
</p>

1. **Stufe 0 — LAN / WAN P2P (`KRP-UDP`)**: Happy-Eyeballs-Racing, UPnP / PCP / NAT-PMP, XOR-FEC mit NACK/TLP-Tail-Recovery; typische LAN-Latenz 3–15 ms.
2. **Stufe 1 — Eigenes Relay, kostenlos und uneingeschränkt**: [`kuku-relay`](https://github.com/kukuvm/kuku-relay) mit einem einzigen Befehl auf einem VPS, Router oder NAS bereitstellen (systemd / Docker / Compose; der Assistent in der App erzeugt die Befehle). Bis zu 16 parallele Lanes plus KRP-UDP-Weiterleitung und integriertem STUN für P2P ohne Anmeldung.
3. **Stufe 2 — Offizielles Cloud-Mesh**: anmelden, um NAT-Grenzen über Multi-Lane-Relays zu überwinden.

Relays werden über **verschlüsselte Freigabecodes** (`kuku-relay://enc1/…`) geteilt und können optional über Ihre Geräte synchronisiert werden (Ende-zu-Ende-verschlüsselt oder nur Metadaten). Ist Ihr eigenes Relay nicht erreichbar, **fragt KuKu Remote vorher**, bevor auf offizielle Relays ausgewichen wird.

---

## Sicherheitsmodell

- **Zwingende Ende-zu-Ende-Verschlüsselung** auf jedem Übertragungsweg: `X25519`-Schlüsselaustausch, `HKDF-SHA256`, `ChaCha20-Poly1305` sowie `Ed25519`-Host-Identitäts-Pinning. Relays sehen ausschließlich Geheimtext; ein geänderter Host-Schlüssel erfordert explizites erneutes Vertrauen.
- **Fail-Closed-Hosting**: Ein Host verweigert den Start ohne Kontobindung oder starkes Zugangsmerkmal; unverschlüsselte Sitzungen erhalten weder Eingabe noch Dateien, Zwischenablage oder Terminal.
- **Transparente Builds**: Installationspakete werden mit signierter Herkunftsnachweis-Kette aus diesem Repository erstellt; feste Signaturidentitäten bewahren Betriebssystem-Berechtigungen über Updates hinweg. Details und Fingerabdrücke: [`SECURITY.md`](./SECURITY.md).

---

## Herunterladen & prüfen

Laden Sie die neueste Version über **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** herunter (Spiegel für Festlandchina: **[yc.kukuvm.com](https://yc.kukuvm.com)**).

| Plattform | Datei | Hinweise |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | Vollversion, Pre-Login-Dienst und Unterstützung für den sicheren UAC-Desktop |
| macOS 12.3+ (Apple Silicon / Intel) | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | Per Drag-and-Drop in „Programme“; feste Signatur erhält Bildschirmaufnahme- & Bedienungshilfen-Rechte |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | Controller und Host (X11 / Wayland) |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | Controller und Host |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | Einzelne ausführbare Datei, ohne WebView2 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg` (+ `.tar.gz`) | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb` (+ `.tar.gz`) | glibc ≥ 2.28, UOS 20 / Kylin V10 SP1 |
| Headless-Agent | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | Statischer Daemon für Terminal, Dateien und MCP |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` und `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | Signatur-Fingerabdruck in [`SECURITY.md`](./SECURITY.md); Android ≤ 9, 32-Bit `armeabi-v7a` und reine x86-Emulatoren werden nicht unterstützt |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | Unsigniert, für Sideloading-Tools |

Linux-Einzeiler für Installation / Upgrade (erkennt automatisch Root- oder Rootless-Benutzerdienst):

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

Prüfen Sie, ob eine Datei aus diesem Repository erstellt wurde:

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## Updates

Offizielle Desktop-Builds aktualisieren sich auf drei Spuren: **UI-Pakete** in unter einer Sekunde (mit Anti-Brick-Boot-Watchdog), stille **Core-Patches** und vollständige Installer — sämtlich mit Ed25519 signiert und durch eine IPC-ABI-Prüfung abgesichert. Builds aus dem Quellcode setzen `KUKU_IS_COMMUNITY_BUILD=1`, wodurch Split-OTA deaktiviert wird, damit offizielle Updates Ihre Änderungen niemals überschreiben; mobile Quellcode-Builds erhalten den Bundle-ID-Suffix `.oss`.

---

## Repository-Struktur

```text
.
├── Cargo.toml        # Eigenständiger Rust-Workspace (AGPL-3.0-only)
├── VERSION           # Build-Version X.Y.Z.BBB
├── crate/            # KRP v1 Transport, KRP-UDP (FEC/NACK), X25519 E2EE, PTY- & MCP-Kern
├── backend/          # kuku-remote-backend: gemeinsame Engine für Vollversion und Lite (Aufnahme, Encodierung, Hosting, Vaults)
├── src/              # React 19 + TypeScript UI (Desktop, Mobilgeräte und Web-Controller)
├── src-tauri/        # Tauri-2-Shell: Befehle, Fenster, Tray, Boss-Taste, Tastatur-Hooks, mobiler Einstieg
├── src-lite/         # KuKu Remote Lite: reine CPU-Oberfläche mit cpui
├── web-wasm/         # Reines Rust-WASM-E2EE- & APK-Mikrokern-Modul für den Web-Controller
├── agent-cli/        # Headless-Daemon (kuku-remote-agent)
├── cli/              # kuku CLI (kuku remote …, kuku mcp stdio)
├── plugins/          # Native Kotlin- (Android, 3 Varianten) & Swift- (iOS) Plugins
├── src-ohos/, ohos/  # HarmonyOS NEXT Runtime (Vorschau)
├── assets/           # README-Grafiken und macOS-DMG-Artwork
└── scripts/          # Paketierung, Kompatibilitätsprüfungen und README-Demo-Aufnahme
```

## Verwandte Open-Source-Repositories von KuKu

| Repository | Zweck |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | Self-Hosted- und Community-Relay-Knoten |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | Zero-Allocation verlustfreier Bildschirm-Kachel-Codec, 4-Phasen-Dirty-Diff & SIMD/WASM-Mikrokern |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | `KRP v1`-Wire-Codecs und Mesh-DTOs |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | Multi-Touch-, Keymap-, Makro- und Eingabe-Domänenmodelle |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | Reiner Rust-Inspektor für APK / APKS / AXML / ARSC |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | Offizielle Plugins (Terminal, Bildschirmwand, Port-/Ordner-Mapping, MCP-Gateway, PIV, App-Starter, KuKuVM) |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | Abhängigkeitsfreies TypeScript- &amp; Rust-Plugin-SDK (`no_std` WASM + Sidecar), ABI v1.6.0 Schema &amp; CLI |

> **Abgrenzung**: Alle KuKu-Remote-Clients (Vollversion, Lite, Web, Mobilgeräte), `kuku-remote-agent`, die CLI, die Protokoll-/APK-Bibliotheken sowie `kuku-relay` sind Open Source. Die verwaltete Cloud-Steuerungsebene von KuKu und die macOS-Engine [KuKuVM](https://kukuvm.com) sind Closed Source.

---

## Aus dem Quellcode bauen & mitwirken

Siehe **[`CONTRIBUTING.md`](./CONTRIBUTING.md)** für Voraussetzungen sowie Builds der Vollversion, von Lite, des Agents und von Android.

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # Vollversion
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## Danksagungen

<!-- KUKU-CONTRIBUTORS:START -->
Vielen Dank an **[LINUX DO](https://linux.do/)** und alle Community-Mitwirkenden, die KuKu Remote mit Pull Requests, Fehlerberichten, Übersetzungen und selbst gehosteten Relay-Knoten weiter verbessern.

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

<p align="center"><strong><a href="https://remote.kukuvm.com/de/contributors/">Community-Mitwirkende ansehen →</a></strong></p>
<!-- KUKU-CONTRIBUTORS:END -->

---

## Star History

<div align="center">
<a href="https://www.star-history.com/?repos=kukuvm%2Fkuku-remote&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
   <img alt="Star-Verlauf" src="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
 </picture>
</a>
</div>

---

## Lizenz

Ausschließlich lizenziert unter **[`AGPL-3.0-only`](./LICENSE)** (kommerzielle OEM-Lizenzierung auf Anfrage; siehe [`NOTICE`](./NOTICE), [`TRADEMARKS.md`](./TRADEMARKS.md) und [`CLA.md`](./CLA.md)).
