<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu Remote Logo" />
  </a>

  <h1>KuKu Remote</h1>

  <p>
    <strong>Código abierto · Cifrado de extremo a extremo · Escritorio remoto multiplataforma a 144 Hz, terminal sin SSH y pasarela MCP de IA</strong>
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
    <a href="https://remote.kukuvm.com"><strong>Sitio web</strong></a> · <a href="https://yc.kukuvm.com"><strong>Espejo en China</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>Controlador web</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>Relay autoalojado (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>Seguridad</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.ja.md">日本語</a> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <a href="./README.fr.md">Français</a> · <strong>Español</strong> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/en/home.png" alt="Inicio de escritorio de KuKu Remote (mesa de trabajo Bento)" width="900" />
  <br />
  <sub>Todas las capturas y animaciones de este README se generan a partir de datos ficticios de demostración (sin cuentas, dispositivos ni direcciones IP reales). Consulta <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">Regenerar imágenes del README</a>.</sub>
</p>

**KuKu Remote** es un escritorio remoto de código abierto con cifrado de extremo a extremo para **Windows, macOS, Linux, Android, iOS/iPadOS y el navegador**, escrito en **Rust**. Transmite escritorios hasta a **144 Hz**, controla teléfonos sin root y abre una **terminal remota persistente sin SSH**, incluida una **pasarela MCP** pensada para agentes de IA. La edición **KuKu Remote Lite**, renderizada solo por CPU, mantiene en la flota equipos antiguos (Windows 7, macOS 11, Linux con glibc 2.28).

> [!IMPORTANT]
> Cada instalador oficial en [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) se compila desde este repositorio en runners alojados por GitHub e incluye una **atestación de artefactos de GitHub (GitHub Artifact Attestation)** verificable.

<p align="center">
  <sub><strong><a href="#ediciones-de-un-vistazo">Ediciones de un vistazo</a> · <a href="#demostraciones">Demostraciones</a> · <a href="#recorrido-de-funciones">Recorrido de funciones</a> · <a href="#kuku-remote-lite">KuKu Remote Lite</a> · <a href="#conectividad-y-autoalojamiento">Conectividad y autoalojamiento</a> · <a href="#modelo-de-seguridad">Modelo de seguridad</a> · <a href="#descarga-y-verificación">Descarga y verificación</a> · <a href="#actualizaciones">Actualizaciones</a> · <a href="#estructura-del-repositorio">Estructura del repositorio</a> · <a href="#compilar-desde-el-código-fuente-y-contribuir">Compilar desde el código fuente y contribuir</a></strong></sub>
</p>

---

## Ediciones de un vistazo

| Edición | Se ejecuta en | Controlar otros | Ser controlado | Elígela cuando… |
|---|---|:---:|:---:|---|
| **KuKu Remote** (completa, Tauri 2 + React) | Windows 10/11, macOS 12.3+, Linux x64/ARM64 | ✅ | ✅ | Quieres todo: mesa de trabajo Bento, muro de pantallas, terminal, transferencia de archivos, útiles y segunda pantalla inalámbrica |
| **KuKu Remote Lite** (`cpui` solo CPU, sin WebView) | Windows 7 SP1–11, macOS 11+, Linux glibc ≥ 2.28 (UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+) | ✅ | ✅ | Equipos antiguos o restringidos, sin WebView2/WebKitGTK y con consumo mínimo |
| **Android** (`full` / `controller` / `agent`) | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | Control de teléfono a PC o anfitrión móvil sin root con toque de 10 dedos (no compatible con Android ≤ 9 / `armeabi-v7a` de 32 bits / emuladores solo x86) |
| **iOS / iPadOS** | iOS 14+ | ✅ | Solo compartir pantalla | Controlador para iPhone/iPad con Magic Keyboard, Split View y widgets |
| **Controlador web** | Cualquier navegador moderno ([web-remote.kukuvm.com](https://web-remote.kukuvm.com)) | ✅ | — | Sin instalación en un equipo prestado o gestionado |
| **`kuku-remote-agent` + CLI `kuku`** | Linux x86_64/aarch64 sin interfaz gráfica, macOS | mediante CLI | ✅ (terminal / archivos / MCP) | Servidores sin escritorio, scripts y agentes de IA |
| **HarmonyOS NEXT** *(vista previa)* | `src-ohos/` + `ohos/` | ✅ | Compartir pantalla | Compilación desde el código fuente; aún sin paquete publicado |

---

## Demostraciones

<div align="center">
<table>
  <tr>
    <th align="center">Escenario de escritorio remoto</th>
    <th align="center">Terminal sin SSH</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="Abrir un escritorio remoto y cambiar la calidad de transmisión" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="Terminal remota persistente con tmux y una CLI de IA" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — conectar, cambiar calidad y pantalla completa con barra ocultable</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="Demostración de sesión remota en KuKu Remote Lite" width="720" /></td>
  </tr>
</table>
</div>

---

## Recorrido de funciones

### Inicio y gestión de dispositivos

<table>
  <tr>
    <th align="center">Mesa de trabajo Bento</th>
    <th align="center">Gestor de dispositivos</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="Inicio Bento" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="Gestor de dispositivos" /></td>
  </tr>
</table>

- **Seis vistas principales**: Inicio · Dispositivos · Conexión remota · Transferencia de archivos · Muro de pantallas · Útiles.
- **Inicio en modo Bento** (o **Compacto clásico**): tarjeta de dispositivo con sistema operativo, resolución, frecuencia de refresco y ruta; **miniaturas de pantalla** en vivo; cuadrícula 2×4 de **Herramientas rápidas** (Reiniciar, Apagar, Bloquear pantalla, Terminal, Grabar, Captura, Enviar / Recibir archivo); telemetría en tiempo real de **CPU / RAM / disco / red**; y tus **dispositivos favoritos**.
- **Gestor de dispositivos**: búsqueda por nombre, nota o IP; **notas**, **favoritos ★**, **grupos personalizados**, marcas de tiempo tipo «desconectado · hace 3 h» e iconos diferenciados para Windows, macOS, Linux, Android, iOS/iPadOS, HarmonyOS, KuKuVM y navegadores (Chrome / Safari / Firefox / Edge). Notas, favoritos y preferencias se sincronizan entre tus dispositivos en tiempo real.
- **Dispositivos virtuales (KuKuVM)**: las máquinas virtuales Android de [KuKuVM](https://kukuvm.com) aparecen junto a los equipos físicos, se pueden iniciar de forma remota y admiten instalación silenciosa de APK.

### Conéctate desde cualquier lugar

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="Conexión remota" width="900" /></p>

- Conéctate con un **ID de dispositivo de 9 dígitos**, IP de red local o nombre de host más un **código de seguridad dinámico de 5 minutos** o una **contraseña personalizada** — o simplemente inicia sesión: los dispositivos de la misma cuenta confían entre sí sin pedir confirmación.
- **Descubrimiento en LAN**, **favoritos**, **inicio de sesión por código QR** (dispositivo de confianza o temporal que cierra sesión al quedar inactivo), inicio de sesión con OAuth y **nube privada (sin inicio de sesión)** con tu propio relay.
- Las rutas compiten automáticamente: **LAN directa → WAN P2P (KRP-UDP) → tu relay autoalojado → relay oficial multicarril**, con una etiqueta de color que indica qué ruta usas. La detección de tipo de NAT, la predicción de salto de puertos y la perforación por paradoja del cumpleaños mantienen el P2P funcionando detrás de la mayoría de los routers, Clash/TUN fake-IP, Tailscale y EasyTier.
- Opción global o por dispositivo de **Forzar relay**, modo solo TCP/WSS para redes que limitan UDP, **puerto de escucha P2P fijo** con mapeo UPnP / NAT-PMP / PCP opcional y DDNS, y **proxy de red** configurable.

### Escenario de escritorio remoto

<p align="center"><img src="./assets/readme/en/stage.png" alt="Escenario de escritorio remoto con centro de control" width="900" /></p>

- **Hasta 144 fps** con codificación por hardware (Windows: captura DXGI → WGC → GDI + Media Foundation H.264; macOS: ScreenCaptureKit + VideoToolbox; Linux: X11/Wayland) y mapeo tonal HDR.
- **Preajustes de calidad** (Automático inteligente, Original, Ultra, HD, Fluido, Baja latencia, Ahorro) por dispositivo o como valor global; **escala de vista** Ajustar / 1:1 / Estirar / Personalizada (50–200 %), además de **escala de pantalla del sistema** remota, modos de resolución y un **minimapa** en vivo cuando la imagen desborda.
- **Multimonitor**: pestañas de pantalla, vista de todas las pantallas, una ventana por pantalla, hasta 4 **pantallas virtuales extendidas** y **Segunda pantalla inalámbrica** que convierte una tablet, teléfono o portátil en un monitor adicional.
- **Pestañas al estilo Chrome**: arrastra una sesión fuera para abrirla en su propia ventana y suéltala de nuevo para fusionarla; mantén la ventana principal visible u ocúltala detrás del escenario.
- **Teclado bien resuelto**: mapeo de modificadores Mac ↔ Windows (Híbrido inteligente / Estricto / Intercambiar), captura de atajos del sistema (Win, Alt+Tab, Cmd+Tab, Cmd+Space…), paso directo de F1–F12, gestos de trackpad, Ctrl+Alt+Del y atajos de bloqueo.
- **Audio remoto**, **Portapapeles inteligente** (texto, imágenes y archivos, con copiar/pegar y arrastrar/soltar bidireccional), **grabación y capturas**, y modos de barra de herramientas (Inteligente / Fija / Pestaña desplegable / Bloqueada con botón flotante).

### Muro de pantallas

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="Muro de pantallas" width="900" /></p>

Supervisa varios equipos a la vez en cuadrículas Automática / 2×2 / 3×3 / 4×4 con modo Ajustar o Rellenar, refresco de 1 s a 5 s, autoconexión y atenuar / despertar todos. Los servidores sin entorno gráfico aparecen como mosaicos de terminal; haz doble clic en cualquier mosaico para abrir una sesión dedicada a 60–144 Hz.

### Terminal sin SSH, pasarela MCP y CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="Terminal sin SSH" width="900" /></p>

- **Sesiones PTY persistentes** multipestaña (PowerShell, zsh, bash) con paneles divididos que **sobreviven a desconexiones** — sin exponer ningún puerto SSH, funcionando por cualquiera de las rutas anteriores, incluidos servidores Linux sin escritorio mediante el binario estático `kuku-remote-agent` de ~6 MB.
- Optimizada para **Claude Code, Codex, Gemini CLI y tmux**: Shift+Enter, pegado entre corchetes (*bracketed paste*), Ctrl+C fuera de banda en 0 ms, control de flujo de 256 KiB, barra de símbolos móvil y un **túnel de callback OAuth** en loopback para iniciar sesión en CLIs desde servidores remotos.
- **Pasarela MCP** (`127.0.0.1:17581` o `kuku mcp stdio`) con 41 herramientas `kuku_*` para modos de vista / segundo plano / operación, interruptores por alcance en el anfitrión, un **atajo de pausa** con supervisión humana y registro de auditoría.
- **CLI `kuku`**: `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …` para scripts y automatización.

### Transferencia de archivos e instalación de APK

<p align="center"><img src="./assets/readme/en/files.png" alt="Transferencia de archivos de doble panel" width="900" /></p>

Gestor de archivos de doble panel con cifrado de extremo a extremo, transferencias por fragmentos y arrastrar y soltar entre paneles. Los paquetes `.apk` y `.apks` divididos se inspeccionan sin conexión y se envían a teléfonos Android o a KuKuVM (instalación silenciosa en KuKuVM).

### Útiles y mapeo de puertos

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="Útiles" width="900" /></p>

Terminal, Segunda pantalla inalámbrica, transferencia de archivos, muro de pantallas, instalador de APK y la **Pasarela MCP de IA y Centro de seguridad** en un solo lugar. **Mapeo de puertos** reenvía puertos TCP (`-L`) o un proxy SOCKS5 (`-D`) a través de la sesión cifrada, con sincronización en la nube, importación/exportación JSON y políticas en el anfitrión.

### Seguridad y privacidad

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="Ajustes de seguridad del anfitrión" width="900" /></p>

- Verificación del anfitrión: código de seguridad dinámico, contraseña personalizada, **aprobación manual**, verificación opcional incluso para tu propia cuenta y **controladores de confianza emparejados**.
- **Pantalla negra privada del anfitrión** (Ctrl+Alt+Shift+B) apaga la pantalla física y oculta el cursor mientras trabajas; puedes **activarla por defecto** y **bloquear el anfitrión automáticamente al desconectar**, recordado por dispositivo.
- **Banner de protección del anfitrión** con parada de emergencia, **advertencia antifraude** antes de habilitar el modo anfitrión, **Bloqueo de aplicación** (PIN / patrón / biometría) en móvil, una **Tecla jefe** (*Boss Key*) que oculta todas las ventanas al instante, restricciones de energía para invitados y registro local de auditoría de seguridad.

### Personalización

<table>
  <tr>
    <th align="center">Apariencia y temas</th>
    <th align="center">Anuncios integrados</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="Ajustes de apariencia" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="Diálogo de anuncios" /></td>
  </tr>
</table>

Apariencia Claro / Oscuro / Sistema, paletas de acento con selector de color personalizado, cinco colores base, radio de esquinas ajustable, botones sólidos o degradados y diseños de inicio Bento / Compacto — todo en **Ajustes → General**. Los anuncios se abren desde la campana y **Acerca de → Registro de cambios** se consulta en vivo.

### Controlador móvil

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="Lista de dispositivos en móvil" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="Escenario remoto en móvil" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="Perfil en móvil" width="230" /></td>
  </tr>
</table>

- Modos **Toque en pantalla** o **Puntero de ratón**, **ratón virtual** de 3 estados con joystick de desplazamiento, desplazamiento con un dedo al hacer zoom, **teclado PC** completo y barra de atajos de dos filas al estilo Termux.
- Orientación automática / horizontal / vertical, **Imagen en imagen (PiP)** al cambiar de app y una pestaña **Aplicaciones** que abre apps de Android / KuKuVM de forma remota y las fija como accesos directos en la pantalla de inicio (`.lnk` / `.app` / `.desktop` en escritorio, accesos directos en Android, widgets en iOS).
- **Variantes de Android**: `controller` (cero permisos sensibles, verificado con `aapt2` en CI), `agent` (anfitrión sin root con sintetizador de gestos de accesibilidad de 10 dedos, audio interno, instalador de APK y superposición negra AMOLED para mantener activo el equipo) y `full` (ambos).

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="Lista de dispositivos en KuKu Remote Lite" width="900" /></p>

**KuKu Remote Lite** es una edición nativa solo por CPU construida con el kit de herramientas [`cpui`](https://github.com/DEEIX-AI/cpui). No necesita **WebView2, WebKitGTK ni controlador de GPU**, se distribuye como un único binario pequeño y comparte el mismo motor Rust (`kuku-remote-backend`), cuenta, marcadores y relays que el cliente completo.

| Plataforma | Requisitos mínimos |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64 (también Server 2008 R2+), sin WebView2 |
| macOS | macOS 11 Big Sur+, Apple Silicon e Intel |
| Linux | x64 / ARM64 con glibc ≥ 2.28 — UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+; sin GTK / WebKitGTK |

<details>
  <summary><strong>📸 Ver las 6 capturas de pantalla de KuKu Remote Lite (sesión, pantalla completa, anfitrión, relays, servicio y tema oscuro)</strong></summary>

<table>
  <tr>
    <th align="center">Sesión remota con barra de herramientas</th>
    <th align="center">Pantalla completa de borde a borde (barra autoocultable)</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Sesión remota en Lite" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Pantalla completa en Lite" /></td>
  </tr>
  <tr>
    <th align="center">Anfitrión — ser controlado</th>
    <th align="center">Relays y nube privada</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Pestaña Anfitrión de Lite" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Pestaña Relay de Lite" /></td>
  </tr>
  <tr>
    <th align="center">Servicio, actualizaciones y diagnóstico</th>
    <th align="center">Tema oscuro</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Pestaña Servicio de Lite" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Tema oscuro en Lite" /></td>
  </tr>
</table>
</details>

- **Remoto**: los dispositivos de la cuenta se dividen en grupos **En línea** y **Desconectados** con botón **Conectar** en un clic, además de conexiones LAN, nube privada y dirección directa.
- **Visor**: Ajustar / 1:1, cambio de monitor, 30 / 60 fps, preajustes de calidad elegidos automáticamente según la ruta (Original en LAN, Ultra en P2P, Equilibrado en relay) y cambiables desde la barra, sincronización de portapapeles, Ctrl+Alt+Del y **pantalla completa de borde a borde** cuya barra aparece en el borde superior y se oculta al apartar el cursor (o puedes fijarla).
- **Anfitrión**: iniciar / pausar alojamiento, ID de dispositivo y código dinámico, solicitudes de aprobación, controladores de confianza e interruptores MCP — el anfitrión sigue ofreciendo terminal, archivos y MCP a los clientes completos.
- **Cuenta / Relay / Servicio**: inicio de sesión con contraseña o QR, relays autoalojados con códigos compartidos cifrados, nube privada, proxy de red, modos solo LAN / solo relay, servicio en segundo plano, inicio con el sistema, actualizaciones inteligentes y diagnóstico. Cerrar la ventana sale limpiamente; el modo bandeja es opcional.
- **Excluido intencionadamente de Lite**: mesa de trabajo Bento, muro de pantallas, transferencia de archivos y terminal gráficas, actualizaciones en caliente de la interfaz y compilaciones móviles — usa el cliente completo para eso.

---

## Conectividad y autoalojamiento

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="Arquitectura de transporte en 3 niveles y cifrado E2EE de KuKu Remote" width="880" />
</p>

1. **Nivel 0 — LAN / WAN P2P (`KRP-UDP`)**: carrera Happy-Eyeballs, UPnP / PCP / NAT-PMP, XOR FEC con recuperación de cola NACK/TLP; latencia LAN típica de 3–15 ms.
2. **Nivel 1 — Tu propio relay, gratuito y sin restricciones**: despliega [`kuku-relay`](https://github.com/kukuvm/kuku-relay) en un VPS, router o NAS con un solo comando (systemd / Docker / compose; el asistente de la app genera los comandos). Hasta 16 carriles paralelos más reenvío KRP-UDP y STUN integrado para P2P sin inicio de sesión.
3. **Nivel 2 — Malla oficial en la nube**: inicia sesión para conectar a través de NAT con relays multicarril.

Los relays se comparten con **códigos compartidos cifrados** (`kuku-relay://enc1/…`) y pueden sincronizarse opcionalmente entre tus dispositivos (cifrado de extremo a extremo o solo metadatos). Si tu relay no está disponible, KuKu Remote **pregunta antes** de recurrir a los relays oficiales.

---

## Modelo de seguridad

- **Cifrado de extremo a extremo obligatorio** en todas las rutas: intercambio de claves `X25519`, `HKDF-SHA256`, `ChaCha20-Poly1305` y fijación de identidad del anfitrión con `Ed25519`. Los relays solo ven texto cifrado; si cambia la clave de un anfitrión se requiere volver a confiar explícitamente.
- **Alojamiento *fail-closed***: el anfitrión se niega a escuchar sin vinculación de cuenta o credencial robusta; las sesiones sin cifrar no reciben entrada, archivos, portapapeles ni terminal.
- **Compilaciones transparentes**: los instaladores se compilan desde este repositorio con procedencia firmada; las identidades de firma fijas conservan los permisos del sistema operativo entre actualizaciones. Detalles y huellas digitales: [`SECURITY.md`](./SECURITY.md).

---

## Descarga y verificación

Obtén la última versión en **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** (espejo para China continental: **[yc.kukuvm.com](https://yc.kukuvm.com)**).

| Plataforma | Artefacto | Notas |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | Cliente completo, servicio previo al inicio de sesión y soporte de escritorio seguro UAC |
| macOS 12.3+ (Apple Silicon / Intel) | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | Instalador arrastrar a Aplicaciones; la firma fija conserva los permisos de Grabación de pantalla y Accesibilidad |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | Controlador y anfitrión (X11 / Wayland) |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | Controlador y anfitrión |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | Ejecutable único, sin WebView2 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg` (+ `.tar.gz`) | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb` (+ `.tar.gz`) | glibc ≥ 2.28, UOS 20 / Kylin V10 SP1 |
| Agente sin interfaz | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | Demonio estático para terminal, archivos y MCP |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` y `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | Huella de firma en [`SECURITY.md`](./SECURITY.md); no compatible con Android ≤ 9, `armeabi-v7a` de 32 bits ni emuladores solo x86 |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | Sin firmar, para herramientas de sideloading |

Instalación / actualización en Linux en una línea (detecta automáticamente root o modo usuario sin sudo):

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

Verifica que un archivo fue compilado desde este repositorio:

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## Actualizaciones

Las compilaciones oficiales de escritorio se actualizan por tres vías: **paquetes de UI** en menos de un segundo (con guardián de arranque anti-fallos), **parches del núcleo** silenciosos e instaladores completos — todo firmado con Ed25519 y protegido por una comprobación de ABI IPC. Las compilaciones desde el código fuente definen `KUKU_IS_COMMUNITY_BUILD=1`, lo que desactiva la OTA dividida para que las actualizaciones oficiales nunca sobrescriban tus cambios; las compilaciones móviles desde código fuente reciben el sufijo de bundle-id `.oss`.

---

## Estructura del repositorio

```text
.
├── Cargo.toml        # Workspace independiente de Rust (AGPL-3.0-only)
├── VERSION           # Versión de compilación X.Y.Z.BBB
├── crate/            # Transporte KRP v1, KRP-UDP (FEC/NACK), X25519 E2EE, núcleo PTY y MCP
├── backend/          # kuku-remote-backend: motor compartido para cliente completo y Lite (captura, codificación, hosting, bóvedas)
├── src/              # UI React 19 + TypeScript (escritorio, móvil y controlador web)
├── src-tauri/        # Shell Tauri 2: comandos, ventanas, bandeja, tecla jefe, hooks de teclado, entrada móvil
├── src-lite/         # KuKu Remote Lite: UI cpui solo por CPU
├── web-wasm/         # Microkernel WASM en Rust puro para E2EE y APK del controlador web
├── agent-cli/        # Demonio sin interfaz (kuku-remote-agent)
├── cli/              # CLI kuku (kuku remote …, kuku mcp stdio)
├── plugins/          # Plugins nativos Kotlin (3 variantes Android) y Swift (iOS)
├── src-ohos/, ohos/  # Runtime HarmonyOS NEXT (vista previa)
├── assets/           # Imágenes del README y arte del DMG de macOS
└── scripts/          # Empaquetado, comprobaciones de compatibilidad y captura de demos del README
```

## Repositorios de código abierto relacionados con KuKu

| Repositorio | Propósito |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | Nodo relay autoalojado y comunitario |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | Códec de mosaicos de pantalla sin pérdidas y sin asignaciones, diff sucio en 4 fases y microkernel SIMD/WASM |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | Códecs de cableado `KRP v1` y DTOs de la malla |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | Modelos de dominio de multitáctil, mapa de teclas, macros y entrada |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | Inspector APK / APKS / AXML / ARSC en Rust puro |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | Plugins oficiales (terminal, muro de pantallas, mapeo de puertos/carpetas, pasarela MCP, PIV, lanzador, KuKuVM) |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | SDK de plugins TypeScript y Rust sin dependencias (`no_std` WASM + Sidecar), esquema ABI v1.6.0 y CLI |

> **Alcance**: todos los clientes de KuKu Remote (completo, Lite, web, móvil), `kuku-remote-agent`, la CLI, las bibliotecas de protocolo/APK y `kuku-relay` son de código abierto. El plano de control gestionado KuKu Cloud y el motor macOS [KuKuVM](https://kukuvm.com) son de código cerrado.

---

## Compilar desde el código fuente y contribuir

Consulta **[`CONTRIBUTING.md`](./CONTRIBUTING.md)** para los requisitos previos y las compilaciones completa, Lite, agente y Android.

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # cliente completo
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## Agradecimientos

<!-- KUKU-CONTRIBUTORS:START -->
Gracias a **[LINUX DO](https://linux.do/)** y a cada colaborador de la comunidad que ayuda a mejorar KuKu Remote mediante pull requests, reportes de errores, traducciones y nodos relay autoalojados.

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

<p align="center"><strong><a href="https://remote.kukuvm.com/es/contributors/">Ver los colaboradores de la comunidad →</a></strong></p>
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

## Licencia

Licenciado exclusivamente bajo **[`AGPL-3.0-only`](./LICENSE)** (licenciamiento comercial OEM disponible; consulta [`NOTICE`](./NOTICE), [`TRADEMARKS.md`](./TRADEMARKS.md) y [`CLA.md`](./CLA.md)).
