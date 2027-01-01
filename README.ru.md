# KuKu Remote (`kuku-remote`)

[![CI](https://github.com/kukuvm/kuku-remote/actions/workflows/ci.yml/badge.svg)](https://github.com/kukuvm/kuku-remote/actions/workflows/ci.yml)
[![Release](https://github.com/kukuvm/kuku-remote/actions/workflows/release.yml/badge.svg)](https://github.com/kukuvm/kuku-remote/actions/workflows/release.yml)
[![GitHub Release](https://img.shields.io/github/v/release/kukuvm/kuku-remote)](https://github.com/kukuvm/kuku-remote/releases/latest)
[![License: AGPL-3.0-only](https://img.shields.io/badge/License-AGPL--3.0--only-blue.svg)](./LICENSE)

[English](./README.md) | [简体中文](./README.zh-CN.md) | [繁體中文](./README.zh-TW.md) | [日本語](./README.ja.md) | [한국어](./README.ko.md) | **Русский** | [Deutsch](./README.de.md) | [Français](./README.fr.md) | [Español](./README.es.md) | [Português (Brasil)](./README.pt-BR.md)

[Сайт](https://remote.kukuvm.com) | [Зеркало для Китая](https://yc.kukuvm.com) | [Веб-контроллер](https://web-remote.kukuvm.com) | [Собственный ретранслятор (`kuku-relay`)](https://github.com/kukuvm/kuku-relay) | [Безопасность](./SECURITY.md)

**KuKu Remote** — это удалённый рабочий стол с открытым исходным кодом и сквозным шифрованием для **Windows, macOS, Linux, Android, iOS/iPadOS и браузера**, написанный на **Rust**. Он транслирует рабочие столы с частотой до **144 Гц**, управляет телефонами без root-доступа и открывает **постоянный удалённый терминал без SSH**, включая удобный для ИИ-агентов **MCP-шлюз**. Редакция **KuKu Remote Lite**, работающая только на CPU, позволяет не списывать устаревшие машины (Windows 7, macOS 11, Linux с glibc 2.28).

Каждый официальный установщик из [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) собирается из этого репозитория на раннерах GitHub и сопровождается аттестацией **GitHub Artifact Attestation**, которую можно проверить.

<p align="center">
  <img src="./assets/readme/en/home.png" alt="Главный экран KuKu Remote для десктопа (рабочее пространство Bento)" width="900" />
</p>

> Все скриншоты и анимации в этом README созданы на вымышленных демонстрационных данных (без реальных аккаунтов, устройств и IP-адресов). См. [Пересоздание изображений README](./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs).

---

## Содержание

- [Редакции в сравнении](#редакции-в-сравнении)
- [Демо](#демо)
- [Обзор возможностей](#обзор-возможностей)
- [KuKu Remote Lite](#kuku-remote-lite)
- [Подключение и самостоятельный хостинг](#подключение-и-самостоятельный-хостинг)
- [Модель безопасности](#модель-безопасности)
- [Загрузка и проверка](#загрузка-и-проверка)
- [Обновления](#обновления)
- [Структура репозитория](#структура-репозитория)
- [Сборка из исходников и участие в разработке](#сборка-из-исходников-и-участие-в-разработке)

---

## Редакции в сравнении

| Редакция | Платформы | Управлять другими | Принимать управление | Выбирайте, если… |
|---|---|:---:|:---:|---|
| **KuKu Remote** (полная, Tauri 2 + React) | Windows 10/11, macOS 12.3+, Linux x64/ARM64 | ✅ | ✅ | Вам нужно всё: рабочее пространство Bento, стена экранов, терминал, передача файлов, набор инструментов, беспроводной второй дисплей |
| **KuKu Remote Lite** (только CPU, `cpui`, без WebView) | Windows 7 SP1–11, macOS 11+, Linux glibc ≥ 2.28 (UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+) | ✅ | ✅ | Старые или жёстко ограниченные машины, нет WebView2/WebKitGTK, минимальные требования к ресурсам |
| **Android** (`full` / `controller` / `agent`) | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | Управление ПК с телефона или хостинг телефона без root с 10-пальцевым касанием (без Android ≤ 9, 32-битной `armeabi-v7a` и эмуляторов только для x86) |
| **iOS / iPadOS** | iOS 14+ | ✅ | Только трансляция экрана | Контроллер на iPhone/iPad с Magic Keyboard, Split View и виджетами |
| **Web Controller** | Любой современный браузер ([web-remote.kukuvm.com](https://web-remote.kukuvm.com)) | ✅ | — | Без установки на чужом или управляемом компьютере |
| **`kuku-remote-agent` + CLI `kuku`** | Linux x86_64/aarch64 без графического окружения, macOS | через CLI | ✅ (терминал / файлы / MCP) | Серверы без рабочего стола, скрипты и ИИ-агенты |
| **HarmonyOS NEXT** *(предварительная версия)* | `src-ohos/` + `ohos/` | ✅ | Трансляция экрана | Сборка из исходников; готового релизного пакета пока нет |

---

## Демо

<table>
  <tr>
    <th align="center">Сцена удалённого рабочего стола</th>
    <th align="center">Терминал без SSH</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="Открытие удалённого рабочего стола и переключение качества потока" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="Постоянный удалённый терминал с tmux и ИИ-CLI" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — подключение, переключение качества, полноэкранный режим с автоскрывающейся панелью инструментов</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="Демонстрация удалённого сеанса KuKu Remote Lite" width="720" /></td>
  </tr>
</table>

---

## Обзор возможностей

### Главная страница и управление устройствами

<table>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="Главная в стиле Bento" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="Менеджер устройств" /></td>
  </tr>
</table>

- **Шесть основных разделов**: Главная · Устройства · Удалённое подключение · Передача файлов · Стена экранов · Инструменты.
- Главная в режиме **Bento Workbench** (или **Classic Compact**): карточка устройства с ОС, разрешением, частотой обновления и маршрутом; живые **снимки экранов**; сетка **быстрых инструментов** 2×4 (перезагрузка, выключение, блокировка экрана, терминал, запись, снимок экрана, отправка / получение файла); телеметрия **CPU / RAM / диска / сети** в реальном времени и ваши **избранные устройства**.
- **Менеджер устройств**: поиск по имени, заметке или IP; **заметки**, **избранное ★**, **пользовательские группы**, метки «не в сети · 3 ч назад» и отдельные значки для устройств на Windows, macOS, Linux, Android, iOS/iPadOS, HarmonyOS, KuKuVM и в браузерах (Chrome / Safari / Firefox / Edge). Заметки, избранное и настройки синхронизируются между вашими устройствами в реальном времени.
- **Виртуальные устройства (KuKuVM)**: виртуальные машины Android из [KuKuVM](https://kukuvm.com) отображаются рядом с физическими устройствами, могут запускаться удалённо и поддерживают фоновую установку APK.

### Подключение откуда угодно

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="Удалённое подключение" width="900" /></p>

- Подключайтесь по **9-значному ID устройства**, IP-адресу в локальной сети или имени хоста с **динамическим кодом безопасности на 5 минут** или **собственным паролем** — либо просто войдите в аккаунт: устройства одного аккаунта доверяют друг другу без запросов.
- **Обнаружение в локальной сети**, **избранное**, **вход по QR-коду** (доверенное или временное устройство, которое выходит из аккаунта при простое), вход через OAuth и **Private Cloud (без входа)** с вашим собственным ретранслятором.
- Маршруты проверяются автоматически: **прямое подключение по LAN → WAN P2P (KRP-UDP) → ваш собственный ретранслятор → официальный многоканальный ретранслятор**; цветная метка показывает, какой маршрут используется. Определение типа NAT, предсказание шага портов и пробивание NAT на основе парадокса дней рождения обеспечивают работу P2P за большинством роутеров, а также при Clash/TUN fake-IP, Tailscale и EasyTier.
- **Принудительная ретрансляция** для отдельного устройства или глобально, режим только TCP/WSS для сетей, ограничивающих UDP, **закреплённый порт прослушивания P2P** с необязательным пробросом UPnP / NAT-PMP / PCP и DDNS, а также настраиваемый **сетевой прокси**.

### Сцена удалённого рабочего стола

<p align="center"><img src="./assets/readme/en/stage.png" alt="Сцена удалённого рабочего стола с центром управления" width="900" /></p>

- **До 144 кадров/с** с аппаратным кодированием (Windows: захват DXGI → WGC → GDI и Media Foundation H.264; macOS: ScreenCaptureKit + VideoToolbox; Linux: X11/Wayland) и тон-маппингом HDR.
- **Пресеты качества** (Smart Auto, Original, Ultra, HD, Smooth, Low-latency, Saver) для отдельного устройства или по умолчанию для всех; **масштаб области просмотра**: По размеру / 1:1 / Растянуть / Другой (50–200 %), а также удалённое **масштабирование дисплея в системе**, режимы разрешения и живая **миникарта**, когда изображение не помещается.
- **Несколько мониторов**: вкладки дисплеев, просмотр всех дисплеев, отдельное окно для каждого дисплея, до 4 **виртуальных расширенных дисплеев** и **беспроводной второй дисплей**, который превращает планшет, телефон или ноутбук в дополнительный монитор.
- **Вкладки как в Chrome**: перетащите сеанс в отдельное окно и верните обратно, чтобы объединить; оставьте главное окно или скройте его за сценой.
- **Правильная работа клавиатуры**: сопоставление модификаторов Mac ↔ Windows (Smart Hybrid / Strict / Swap), перехват системных сочетаний (Win, Alt+Tab, Cmd+Tab, Cmd+Space…), проброс F1–F12, проброс жестов трекпада, Ctrl+Alt+Del и сочетания для блокировки.
- **Удалённый звук**, **умный буфер обмена** (текст, изображения и файлы, копирование/вставка и перетаскивание в обе стороны), **запись и снимки экрана**, а также режимы панели инструментов (Smart / Pinned / Pull-tab / Locked с плавающим шариком).

### Стена экранов

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="Стена экранов" width="900" /></p>

Наблюдайте за множеством машин одновременно в сетках Auto / 2×2 / 3×3 / 4×4 с режимами «По размеру» или «Заполнить», обновлением от 1 до 5 с, автоподключением и функцией затемнения / пробуждения всех экранов. Серверы без монитора отображаются как плитки терминала; дважды щёлкните любую плитку, чтобы открыть отдельный сеанс с частотой 60–144 Гц.

### Терминал без SSH, MCP-шлюз и CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="Терминал без SSH" width="900" /></p>

- Постоянные **сеансы PTY** (PowerShell, zsh, bash) с вкладками и разделением на панели, которые **переживают разрывы соединения**: SSH-порт не открывается, всё работает по любому из перечисленных выше маршрутов, включая Linux-серверы без монитора — с помощью статического `kuku-remote-agent` размером около 6 МБ.
- Оптимизирован для **Claude Code, Codex, Gemini CLI и tmux**: Shift+Enter, bracketed paste, внеполосный Ctrl+C с задержкой 0 мс, управление потоком 256 КиБ, панель символов для мобильных устройств и **туннель OAuth-колбэка** через loopback для входа в CLI на удалённых серверах.
- **MCP-шлюз** (`127.0.0.1:17581` или `kuku mcp stdio`) с 41 инструментом `kuku_*` для режимов просмотра / фона / управления, переключателями хоста по областям, **горячей клавишей паузы** для контроля человеком и журналом аудита.
- **CLI `kuku`**: `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …` для скриптов и автоматизации.

### Передача файлов и установка APK

<p align="center"><img src="./assets/readme/en/files.png" alt="Двухпанельная передача файлов" width="900" /></p>

Двухпанельный файловый менеджер со сквозным шифрованием, передачей по частям и перетаскиванием между панелями. Файлы `.apk` и составные пакеты `.apks` анализируются офлайн и отправляются на телефоны Android или в KuKuVM (в KuKuVM — с фоновой установкой).

### Инструменты и проброс портов

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="Инструменты" width="900" /></p>

Терминал, беспроводной второй дисплей, передача файлов, стена экранов, установщик APK и **ИИ MCP-шлюз и центр безопасности** — всё в одном месте. **Проброс портов** пересылает TCP-порты (`-L`) или прокси SOCKS5 (`-D`) через зашифрованный сеанс, с облачной синхронизацией, импортом/экспортом JSON и политикой на стороне хоста.

### Безопасность и конфиденциальность

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="Настройки безопасности хоста" width="900" /></p>

- Проверка хоста: динамический код безопасности, собственный пароль, **ручное подтверждение**, необязательная проверка даже для вашего собственного аккаунта и **сопряжённые доверенные контроллеры**.
- **Приватное затемнение экрана хоста** (Ctrl+Alt+Shift+B) гасит физический экран и скрывает курсор на время вашей работы; можно **включить по умолчанию** и **автоматически блокировать хост при отключении** — настройки запоминаются для каждого устройства.
- **Баннер защиты хоста** с экстренной остановкой, **предупреждение о мошенничестве** перед включением хостинга, **блокировка приложения** (PIN / графический ключ / биометрия) на мобильных устройствах, **«Босс-клавиша»**, мгновенно скрывающая все окна, ограничения управления питанием для гостей и локальный журнал аудита безопасности.

### Персонализация

<table>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="Настройки внешнего вида" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="Диалог объявлений" /></td>
  </tr>
</table>

Светлая / тёмная / системная тема, акцентные палитры с выбором произвольного цвета, пять базовых цветов, настраиваемый радиус скругления, сплошные или градиентные кнопки и макеты главной Bento / Classic — всё в разделе **Настройки → Общие**. Объявления открываются на месте по значку колокольчика, а **О программе → Список изменений** загружается в реальном времени.

### Мобильный контроллер

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="Список устройств на мобильном" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="Сцена удалённого управления на мобильном" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="Профиль на мобильном" width="230" /></td>
  </tr>
</table>

- Режимы **«Касание экрана»** или **«Указатель мыши»**, **виртуальная мышь** с тремя состояниями и джойстиком прокрутки, панорамирование одним пальцем при увеличении, полноценная **клавиатура ПК** и двухрядная панель сочетаний в стиле Termux.
- Автоматическая / альбомная / портретная ориентация, **«картинка в картинке»** при переключении приложений и вкладка **«Приложения»**, которая удалённо запускает приложения Android / KuKuVM и закрепляет их как ярлыки на главном экране (`.lnk` / `.app` / `.desktop` на ПК, ярлыки Android, виджеты iOS).
- **Варианты сборки для Android**: `controller` (без чувствительных разрешений, проверяется с помощью `aapt2` в CI), `agent` (хостинг без root с синтезатором жестов специальных возможностей на 10 пальцев, внутренним звуком, установщиком APK и удержанием экрана включённым через чёрный оверлей для AMOLED) и `full` (оба).

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="Список устройств KuKu Remote Lite" width="900" /></p>

**KuKu Remote Lite** — это нативная версия, работающая только на CPU и созданная с помощью набора инструментов [`cpui`](https://github.com/DEEIX-AI/cpui). Ей **не нужны WebView2, WebKitGTK и драйвер GPU**, она поставляется как один небольшой бинарный файл и использует тот же движок на Rust (`kuku-remote-backend`), тот же аккаунт, закладки и ретрансляторы, что и полный клиент.

| Платформа | Минимальные требования |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64 (также Server 2008 R2+), без WebView2 |
| macOS | macOS 11 Big Sur+, Apple Silicon и Intel |
| Linux | x64 / ARM64 с glibc ≥ 2.28 — UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+; без GTK / WebKitGTK |

<table>
  <tr>
    <th align="center">Удалённый сеанс с панелью инструментов</th>
    <th align="center">Полноэкранный режим без рамок (панель инструментов скрывается автоматически)</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Удалённый сеанс в Lite" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Полноэкранный режим в Lite" /></td>
  </tr>
  <tr>
    <th align="center">Хост — режим управляемого устройства</th>
    <th align="center">Ретрансляторы и частное облако</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Вкладка хоста в Lite" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Вкладка ретрансляторов в Lite" /></td>
  </tr>
  <tr>
    <th align="center">Служба, обновления и диагностика</th>
    <th align="center">Тёмная тема</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Вкладка службы в Lite" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Тёмная тема в Lite" /></td>
  </tr>
</table>

- **Удалённое управление**: устройства аккаунта разделены на группы **В сети** и **Не в сети** с подключением в один клик (**Подключиться**), также доступны подключения по LAN, к частному облаку и по прямому адресу.
- **Просмотр**: «По размеру» / 1:1, переключение мониторов, 30 / 60 кадров/с, пресеты качества, автоматически выбираемые по маршруту (Original в LAN, Ultra в P2P, Balanced через ретранслятор) и переключаемые с панели инструментов, синхронизация буфера обмена, Ctrl+Alt+Del и **полноэкранный режим без рамок**: панель инструментов появляется у верхнего края и скрывается, когда вы отводите курсор (или закрепите её).
- **Хост**: запуск / приостановка хостинга, ID устройства и динамический код, запросы на подтверждение, доверенные контроллеры и переключатели MCP — хост по-прежнему предоставляет терминал, файлы и MCP полным клиентам.
- **Аккаунт / Ретранслятор / Служба**: вход по паролю или QR-коду, собственные ретрансляторы с зашифрованными кодами для обмена, частное облако, сетевой прокси, режимы «только LAN» / «только ретранслятор», фоновая служба, запуск при входе в систему, умные обновления и диагностика. Закрытие окна корректно завершает работу; режим трея необязателен.
- **Намеренно отсутствует в Lite**: рабочее пространство Bento, стена экранов, графический интерфейс передачи файлов и терминала, горячие обновления интерфейса и мобильные сборки — для них используйте полный клиент.

---

## Подключение и самостоятельный хостинг

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="Трёхуровневая архитектура транспорта и сквозного шифрования KuKu Remote" width="880" />
</p>

1. **Уровень 0 — P2P в LAN / WAN (`KRP-UDP`)**: гонка соединений по алгоритму Happy Eyeballs, UPnP / PCP / NAT-PMP, XOR FEC с восстановлением хвоста пакетов через NACK/TLP; типичная задержка в LAN — 3–15 мс.
2. **Уровень 1 — собственный ретранслятор, бесплатно и без ограничений**: разверните [`kuku-relay`](https://github.com/kukuvm/kuku-relay) на VPS, роутере или NAS одной командой (systemd / Docker / compose; мастер в приложении сам генерирует команды). До 16 параллельных потоков (striped lanes), пересылка KRP-UDP и встроенный STUN для P2P без входа в аккаунт.
3. **Уровень 2 — официальная облачная сеть (mesh)**: войдите в аккаунт, чтобы подключаться через NAT с помощью многопоточных ретрансляторов.

Ретрансляторами можно делиться с помощью **зашифрованных кодов доступа** (`kuku-relay://enc1/…`), а также при желании синхронизировать их между своими устройствами (со сквозным шифрованием или только метаданные). Если ваш собственный ретранслятор недоступен, KuKu Remote **спросит разрешения**, прежде чем переключиться на официальные ретрансляторы.

---

## Модель безопасности

- **Обязательное сквозное шифрование** на любом маршруте: обмен ключами `X25519`, `HKDF-SHA256`, `ChaCha20-Poly1305`, закрепление идентичности хоста через `Ed25519`. Ретрансляторы видят только шифротекст; смена ключа хоста требует явного повторного подтверждения доверия.
- **Хостинг по принципу fail-closed**: хост отказывается принимать подключения без привязки к аккаунту или надёжных учётных данных; незашифрованные сеансы не получают доступ к вводу, файлам, буферу обмена и терминалу.
- **Прозрачные сборки**: установщики собираются из этого репозитория с подписанным подтверждением происхождения (provenance); закреплённые подписи сохраняют разрешения ОС при обновлениях. Подробности и отпечатки: [`SECURITY.md`](./SECURITY.md).

---

## Загрузка и проверка

Последний релиз доступен на **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** (зеркало для материкового Китая: **[yc.kukuvm.com](https://yc.kukuvm.com)**).

| Платформа | Файл | Примечания |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | Полный клиент, служба до входа в систему и поддержка защищённого рабочего стола UAC |
| macOS 12.3+ (Apple Silicon / Intel) | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | Установщик с перетаскиванием в «Программы»; закреплённая подпись сохраняет разрешения на запись экрана и универсальный доступ |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | Контроллер и хост (X11 / Wayland) |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | Контроллер и хост |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | Один исполняемый файл, без WebView2 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg` (+ `.tar.gz`) | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb` (+ `.tar.gz`) | glibc ≥ 2.28, UOS 20 / Kylin V10 SP1 |
| Headless-агент | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | Статический демон для терминала, файлов и MCP |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` и `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | Отпечаток подписи — в [`SECURITY.md`](./SECURITY.md); Android ≤ 9, 32-битная `armeabi-v7a` и эмуляторы только на x86 не поддерживаются |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | Без подписи, для инструментов сайдлоадинга |

Проверьте, что файл собран из этого репозитория:

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## Обновления

Официальные настольные сборки обновляются по трём каналам: **UI-бандлы** — менее чем за секунду (с защитным watchdog при загрузке против «окирпичивания»), тихие **патчи ядра** и полные установщики. Всё подписано Ed25519 и проходит проверку совместимости IPC ABI. Сборки из исходников задают `KUKU_IS_COMMUNITY_BUILD=1`, что отключает раздельные OTA-обновления, чтобы официальные обновления не перезаписывали ваши изменения; у мобильных сборок из исходников к идентификатору бандла добавляется суффикс `.oss`.

---

## Структура репозитория

```text
.
├── Cargo.toml        # Автономный workspace Rust (AGPL-3.0-only)
├── VERSION           # Номер версии сборки X.Y.Z.BBB
├── crate/            # Транспорт KRP v1, KRP-UDP (FEC/NACK), сквозное шифрование X25519, ядро PTY и MCP
├── backend/          # kuku-remote-backend: общий движок для полной версии и Lite (захват, кодирование, хостинг, хранилища)
├── src/              # Интерфейс React 19 + TypeScript (десктоп, мобильные устройства и веб-контроллер)
├── src-tauri/        # Оболочка Tauri 2: команды, окна, трей, «босс-клавиша», перехват клавиатуры, мобильная точка входа
├── src-lite/         # KuKu Remote Lite: интерфейс cpui только на CPU
├── web-wasm/         # Микроядро WASM на чистом Rust (E2EE и APK) для веб-контроллера
├── agent-cli/        # Демон без графического интерфейса (kuku-remote-agent)
├── cli/              # CLI kuku (kuku remote …, kuku mcp stdio)
├── plugins/          # Нативные плагины Kotlin (3 варианта Android) и Swift (iOS)
├── src-ohos/, ohos/  # Среда выполнения HarmonyOS NEXT (предварительная версия)
├── assets/           # Изображения для README и оформление macOS DMG
└── scripts/          # Сборка пакетов, проверки совместимости и захват демо для README
```

## Другие открытые репозитории KuKu

| Репозиторий | Назначение |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | Самостоятельно размещаемый и общественный узел-ретранслятор |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | Кодек плиток экрана без потерь и без аллокаций, 4-фазное вычисление изменённых областей и микроядро SIMD/WASM |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | Кодеки протокола `KRP v1` и DTO для mesh-сети |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | Доменные модели мультитача, раскладок клавиш, макросов и ввода |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | Инспектор APK / APKS / AXML / ARSC на чистом Rust |

> **Область открытости**: все клиенты KuKu Remote (полный, Lite, веб, мобильные), `kuku-remote-agent`, CLI, библиотеки протокола и APK, а также `kuku-relay` имеют открытый исходный код. Облачный сервис управления KuKu Cloud и движок [KuKuVM](https://kukuvm.com) для macOS имеют закрытый исходный код.

---

## Сборка из исходников и участие в разработке

Требования и инструкции по сборке полной версии, Lite, агента и Android см. в **[`CONTRIBUTING.md`](./CONTRIBUTING.md)**.

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # полный клиент
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## Благодарности

<!-- KUKU-CONTRIBUTORS:START -->
Спасибо **[LINUX DO](https://linux.do/)** и всем участникам сообщества, которые помогают улучшать KuKu Remote с помощью pull request, отчётов об ошибках, переводов и самостоятельных релейных узлов.

<p>
  <a href="https://github.com/WilliamWang1721" title="@WilliamWang1721"><img src="https://avatars.githubusercontent.com/u/140129782?v=4&amp;s=96" width="44" height="44" alt="@WilliamWang1721" /></a>
  <a href="https://github.com/taogl88" title="@taogl88"><img src="https://avatars.githubusercontent.com/u/190446906?v=4&amp;s=96" width="44" height="44" alt="@taogl88" /></a>
  <a href="https://github.com/Ryan119911" title="@Ryan119911"><img src="https://avatars.githubusercontent.com/u/94781150?v=4&amp;s=96" width="44" height="44" alt="@Ryan119911" /></a>
  <a href="https://github.com/Sunakier" title="@Sunakier"><img src="https://avatars.githubusercontent.com/u/128236579?v=4&amp;s=96" width="44" height="44" alt="@Sunakier" /></a>
  <a href="https://github.com/ArtichoKaleyard" title="@ArtichoKaleyard"><img src="https://avatars.githubusercontent.com/u/148449486?v=4&amp;s=96" width="44" height="44" alt="@ArtichoKaleyard" /></a>
  <a href="https://github.com/CyrilPeng" title="@CyrilPeng"><img src="https://avatars.githubusercontent.com/u/48341401?v=4&amp;s=96" width="44" height="44" alt="@CyrilPeng" /></a>
  <a href="https://github.com/star2000" title="@star2000"><img src="https://avatars.githubusercontent.com/u/42126168?v=4&amp;s=96" width="44" height="44" alt="@star2000" /></a>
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

[@WilliamWang1721](https://github.com/WilliamWang1721) · [@taogl88](https://github.com/taogl88) · [@Ryan119911](https://github.com/Ryan119911) · [@Sunakier](https://github.com/Sunakier) · [@ArtichoKaleyard](https://github.com/ArtichoKaleyard) · [@CyrilPeng](https://github.com/CyrilPeng) · [@star2000](https://github.com/star2000) · [@stevessr](https://github.com/stevessr) · [@ra9fael](https://github.com/ra9fael) · [@MonteNegroX](https://github.com/MonteNegroX) · [@r0n9](https://github.com/r0n9) · [@yixing233](https://github.com/yixing233) · [@Azincc](https://github.com/Azincc) · [@YozoraTempest](https://github.com/YozoraTempest) · [@jtao1395](https://github.com/jtao1395) · [@ultraypy](https://github.com/ultraypy)

[Страница участников сообщества →](https://remote.kukuvm.com/ru/contributors/)
<!-- KUKU-CONTRIBUTORS:END -->

---

## История звёзд

<a href="https://www.star-history.com/?repos=kukuvm%2Fkuku-remote&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
   <img alt="График истории звёзд" src="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
 </picture>
</a>

---

## Лицензия

Распространяется исключительно по лицензии **[`AGPL-3.0-only`](./LICENSE)** (доступно коммерческое OEM-лицензирование; см. [`NOTICE`](./NOTICE), [`TRADEMARKS.md`](./TRADEMARKS.md) и [`CLA.md`](./CLA.md)).
