<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu Remote Logo" />
  </a>

  <h1>KuKu Remote</h1>

  <p>
    <strong>Código aberto · Criptografia ponta a ponta · Acesso remoto multiplataforma a 144 Hz, terminal sem SSH e gateway MCP de IA</strong>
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
    <a href="https://remote.kukuvm.com"><strong>Site oficial</strong></a> · <a href="https://yc.kukuvm.com"><strong>Espelho na China</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>Controlador web</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>Relay auto-hospedado (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>Segurança</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.ja.md">日本語</a> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <a href="./README.fr.md">Français</a> · <a href="./README.es.md">Español</a> · <strong>Português (Brasil)</strong></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/en/home.png" alt="Tela inicial desktop do KuKu Remote (Bancada Bento)" width="900" />
  <br />
  <sub>Todas as capturas de tela e animações neste README são geradas a partir de dados fictícios de demonstração (sem contas, dispositivos ou endereços IP reais). Consulte <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">Regenerando imagens do README</a>.</sub>
</p>

**KuKu Remote** é um acesso remoto de código aberto com criptografia ponta a ponta para **Windows, macOS, Linux, Android, iOS/iPadOS e navegador**, escrito em **Rust**. Ele transmite áreas de trabalho em até **144 Hz**, controla celulares sem root e abre um **terminal remoto persistente sem SSH** — incluindo um **gateway MCP** amigável para agentes de IA. A edição **KuKu Remote Lite**, renderizada exclusivamente em CPU, mantém máquinas antigas (Windows 7, macOS 11, Linux com glibc 2.28) na sua frota.

> [!IMPORTANT]
> Todo instalador oficial em [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) é compilado a partir deste repositório em runners hospedados pelo GitHub e inclui uma **atestação de artefato do GitHub (GitHub Artifact Attestation)** que você pode verificar.

<p align="center">
  <sub><strong><a href="#edições-em-resumo">Edições em resumo</a> · <a href="#demonstrações">Demonstrações</a> · <a href="#tour-pelos-recursos">Tour pelos recursos</a> · <a href="#kuku-remote-lite">KuKu Remote Lite</a> · <a href="#conectividade-e-auto-hospedagem">Conectividade e auto-hospedagem</a> · <a href="#modelo-de-segurança">Modelo de segurança</a> · <a href="#download-e-verificação">Download e verificação</a> · <a href="#atualizações">Atualizações</a> · <a href="#estrutura-do-repositório">Estrutura do repositório</a> · <a href="#compilar-do-código-fonte-e-contribuir">Compilar do código-fonte e contribuir</a></strong></sub>
</p>

---

## Edições em resumo

| Edição | Roda em | Controlar outros | Ser controlado | Escolha quando… |
|---|---|:---:|:---:|---|
| **KuKu Remote** (completo, Tauri 2 + React) | Windows 10/11, macOS 12.3+, Linux x64/ARM64 | ✅ | ✅ | Você quer tudo: Bancada Bento, mural de telas, terminal, transferência de arquivos, ferramentas e segunda tela sem fio |
| **KuKu Remote Lite** (`cpui` só CPU, sem WebView) | Windows 7 SP1–11, macOS 11+, Linux glibc ≥ 2.28 (UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+) | ✅ | ✅ | Máquinas antigas ou bloqueadas, sem WebView2/WebKitGTK e com consumo mínimo |
| **Android** (`full` / `controller` / `agent`) | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | Controle celular → PC ou hospedagem no celular sem root com toque de 10 dedos (não suporta Android ≤ 9 / `armeabi-v7a` de 32 bits / emuladores apenas x86) |
| **iOS / iPadOS** | iOS 14+ | ✅ | Apenas compartilhamento de tela | Controlador para iPhone/iPad com Magic Keyboard, Split View e widgets |
| **Controlador web** | Qualquer navegador moderno ([web-remote.kukuvm.com](https://web-remote.kukuvm.com)) | ✅ | — | Zero instalação em computadores emprestados ou gerenciados |
| **`kuku-remote-agent` + CLI `kuku`** | Linux x86_64/aarch64 sem interface gráfica, macOS | via CLI | ✅ (terminal / arquivos / MCP) | Servidores sem desktop, scripts e agentes de IA |
| **HarmonyOS NEXT** *(prévia)* | `src-ohos/` + `ohos/` | ✅ | Compartilhamento de tela | Compilar do código-fonte; ainda sem pacote de lançamento |

---

## Demonstrações

<div align="center">
<table>
  <tr>
    <th align="center">Palco de área de trabalho remota</th>
    <th align="center">Terminal sem SSH</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="Abrindo uma área de trabalho remota e alternando a qualidade de transmissão" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="Terminal remoto persistente com tmux e uma CLI de IA" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — conectar, alternar qualidade e tela cheia com barra auto-ocultável</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="Demonstração de sessão remota no KuKu Remote Lite" width="720" /></td>
  </tr>
</table>
</div>

---

## Tour pelos recursos

### Início e gerenciamento de dispositivos

<table>
  <tr>
    <th align="center">Bancada Bento</th>
    <th align="center">Gerenciador de dispositivos</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="Início Bento" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="Gerenciador de dispositivos" /></td>
  </tr>
</table>

- **Seis visualizações principais**: Início · Dispositivos · Conexão remota · Transferência de arquivos · Mural de telas · Ferramentas.
- **Bancada Bento** (ou **Compacto clássico**) na tela inicial: cartão do dispositivo com sistema operacional, resolução, taxa de atualização e rota; **miniaturas de tela** ao vivo; grade 2×4 de **Ferramentas rápidas** (Reiniciar, Desligar, Bloquear tela, Terminal, Gravar, Captura, Enviar / Receber arquivo); telemetria ao vivo de **CPU / RAM / disco / rede**; e seus **dispositivos favoritos**.
- **Gerenciador de dispositivos**: busca por nome, observação ou IP; **observações**, **favoritos ★**, **grupos personalizados**, carimbos de tempo do tipo "offline · há 3 h" e marcadores distintos para dispositivos Windows, macOS, Linux, Android, iOS/iPadOS, HarmonyOS, KuKuVM e navegadores (Chrome / Safari / Firefox / Edge). Observações, favoritos e preferências sincronizam entre seus dispositivos em tempo real.
- **Dispositivos virtuais (KuKuVM)**: VMs Android do [KuKuVM](https://kukuvm.com) aparecem ao lado dos dispositivos físicos, podem ser iniciadas remotamente e recebem instalação silenciosa de APK.

### Conecte-se de qualquer lugar

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="Conexão remota" width="900" /></p>

- Conecte-se com um **ID de dispositivo de 9 dígitos**, IP da LAN ou hostname mais um **código de segurança dinâmico de 5 minutos** ou uma **senha personalizada** — ou simplesmente faça login: dispositivos na mesma conta confiam uns nos outros sem solicitações.
- **Descoberta na LAN**, **favoritos**, **login por QR Code** (dispositivo confiável ou temporário que faz logout quando ocioso), login OAuth e **nuvem privada (sem login)** com seu próprio relay.
- As rotas disputam automaticamente: **LAN direta → WAN P2P (KRP-UDP) → seu relay auto-hospedado → relay oficial multi-faixa**, com uma etiqueta colorida mostrando qual está em uso. Detecção de tipo de NAT, previsão de passo de porta e *hole punching* por paradoxo do aniversário mantêm o P2P funcionando atrás da maioria dos roteadores, Clash/TUN fake-IP, Tailscale e EasyTier.
- Opção por dispositivo ou global de **Forçar relay**, modo apenas TCP/WSS para redes que limitam UDP, **porta de escuta P2P fixa** com mapeamento UPnP / NAT-PMP / PCP opcional e DDNS, e **proxy de rede** configurável.

### Palco de área de trabalho remota

<p align="center"><img src="./assets/readme/en/stage.png" alt="Palco de área de trabalho remota com central de controle" width="900" /></p>

- **Até 144 fps** com codificação por hardware (Windows: captura DXGI → WGC → GDI + Media Foundation H.264; macOS: ScreenCaptureKit + VideoToolbox; Linux: X11/Wayland) e mapeamento de tom HDR.
- **Predefinições de qualidade** (Automático inteligente, Original, Ultra, HD, Fluido, Baixa latência, Economia) por dispositivo ou como padrão global; **escala de visualização** Ajustar / 1:1 / Esticar / Personalizada (50–200 %), além de **escala de tela do sistema** remota, modos de resolução e um **minimapa** ao vivo quando a imagem excede a janela.
- **Múltiplos monitores**: abas de tela, visão de todas as telas, uma janela por monitor, até 4 **telas virtuais estendidas** e **Segunda tela sem fio** que transforma um tablet, celular ou notebook em um monitor extra.
- **Abas no estilo Chrome**: arraste uma sessão para fora para abrir em sua própria janela e solte de volta para mesclar; mantenha a janela principal visível ou oculte-a atrás do palco.
- **Teclado sem dor de cabeça**: mapeamento de modificadores Mac ↔ Windows (Híbrido inteligente / Estrito / Inverter), captura de atalhos do sistema (Win, Alt+Tab, Cmd+Tab, Cmd+Space…), passagem de F1–F12, gestos de trackpad, Ctrl+Alt+Del e atalhos de bloqueio.
- **Áudio remoto**, **Área de transferência inteligente** (texto, imagens e arquivos, com copiar/colar e arrastar e soltar bidirecional), **gravação e capturas de tela**, e modos de barra de ferramentas (Inteligente / Fixa / Aba retrátil / Bloqueada com botão flutuante).

### Mural de telas

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="Mural de telas" width="900" /></p>

Acompanhe várias máquinas ao mesmo tempo em grades Automática / 2×2 / 3×3 / 4×4 com modos Ajustar ou Preencher, atualização de 1 s a 5 s, conexão automática e escurecer / acordar todos. Servidores sem interface gráfica aparecem como blocos de terminal; dê duplo clique em qualquer bloco para abrir uma sessão dedicada de 60–144 Hz.

### Terminal sem SSH, gateway MCP e CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="Terminal sem SSH" width="900" /></p>

- **Sessões PTY persistentes** em múltiplas abas (PowerShell, zsh, bash) com painéis divididos que **sobrevivem a desconexões** — sem porta SSH exposta, funcionando em todas as rotas acima, inclusive em servidores Linux sem desktop por meio do binário estático `kuku-remote-agent` de ~6 MB.
- Ajustado para **Claude Code, Codex, Gemini CLI e tmux**: Shift+Enter, colagem delimitada (*bracketed paste*), Ctrl+C fora de banda em 0 ms, controle de fluxo de 256 KiB, barra de símbolos móvel e um **túnel de callback OAuth** em loopback para logins de CLI em servidores remotos.
- **Gateway MCP** (`127.0.0.1:17581` ou `kuku mcp stdio`) com 41 ferramentas `kuku_*` para modos visualização / segundo plano / operação, chaves por escopo no host, um **atalho de pausa** com intervenção humana e log de auditoria.
- **CLI `kuku`**: `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …` para scripts e automação.

### Transferência de arquivos e instalação de APK

<p align="center"><img src="./assets/readme/en/files.png" alt="Transferência de arquivos em painel duplo" width="900" /></p>

Gerenciador de arquivos em painel duplo com criptografia ponta a ponta, transferências em blocos e arrastar e soltar entre painéis. Pacotes `.apk` e `.apks` divididos são inspecionados offline e enviados para celulares Android ou KuKuVM (instalação silenciosa no KuKuVM).

### Ferramentas e mapeamento de portas

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="Ferramentas" width="900" /></p>

Terminal, Segunda tela sem fio, transferência de arquivos, mural de telas, instalador de APK e o **Gateway MCP de IA e Central de segurança** em um só lugar. **Mapeamento de portas** encaminha portas TCP (`-L`) ou um proxy SOCKS5 (`-D`) pela sessão criptografada, com sincronização na nuvem, importação/exportação JSON e políticas no lado do host.

### Segurança e privacidade

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="Configurações de segurança do host" width="900" /></p>

- Verificação do host: código de segurança dinâmico, senha personalizada, **aprovação manual**, verificação opcional mesmo para a própria conta e **controladores confiáveis pareados**.
- **Tela preta privada do host** (Ctrl+Alt+Shift+B) apaga a tela física e oculta o cursor enquanto você trabalha; é possível **ativá-la por padrão** e **bloquear o host automaticamente ao desconectar**, salvo por dispositivo.
- **Banner de proteção do host** com parada de emergência, **aviso antifraude** antes de ativar a hospedagem, **Bloqueio de app** (PIN / padrão / biometria) no celular, **Tecla chefe** (*Boss Key*) que oculta todas as janelas instantaneamente, restrições de controle de energia para convidados e log local de auditoria de segurança.

### Personalização

<table>
  <tr>
    <th align="center">Aparência e temas</th>
    <th align="center">Anúncios no aplicativo</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="Configurações de aparência" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="Janela de anúncios" /></td>
  </tr>
</table>

Aparência Claro / Escuro / Sistema, paletas de destaque com seletor de cor personalizado, cinco cores base, raio de borda ajustável, botões sólidos ou com gradiente e layouts iniciais Bento / Compacto clássico — tudo em **Configurações → Geral**. Anúncios abrem no próprio app pelo ícone de sino e **Sobre → Histórico de alterações** é carregado ao vivo.

### Controlador móvel

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="Lista de dispositivos no celular" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="Palco remoto no celular" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="Perfil no celular" width="230" /></td>
  </tr>
</table>

- Modos **Toque na tela** ou **Ponteiro do mouse**, **mouse virtual** de 3 estados com joystick de rolagem, panorâmica com um dedo ao aplicar zoom, **teclado de PC** completo e barra de atalhos de duas linhas no estilo Termux.
- Orientação automática / paisagem / retrato, **Picture-in-Picture** ao alternar de aplicativo e uma aba **Apps** que inicia aplicativos do Android / KuKuVM remotamente e os fixa como atalhos na tela inicial (`.lnk` / `.app` / `.desktop` no desktop, atalhos no Android, widgets no iOS).
- **Variantes Android**: `controller` (zero permissões sensíveis, verificado com `aapt2` no CI), `agent` (hospedagem sem root com sintetizador de gestos de acessibilidade de 10 dedos, áudio interno, instalador de APK e sobreposição preta AMOLED para manter a tela ativa) e `full` (ambos).

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="Lista de dispositivos do KuKu Remote Lite" width="900" /></p>

**KuKu Remote Lite** é uma edição nativa, puramente em CPU, construída com o toolkit [`cpui`](https://github.com/DEEIX-AI/cpui). Ela não precisa de **WebView2, WebKitGTK nem driver de GPU**, é distribuída como um único binário pequeno e compartilha o mesmo motor Rust (`kuku-remote-backend`), conta, favoritos e relays do cliente completo.

| Plataforma | Requisito base |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64 (também Server 2008 R2+), sem WebView2 |
| macOS | macOS 11 Big Sur+, Apple Silicon e Intel |
| Linux | x64 / ARM64 com glibc ≥ 2.28 — UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+; sem GTK / WebKitGTK |

<details>
  <summary><strong>📸 Ver todas as 6 capturas de tela do KuKu Remote Lite (sessão, tela cheia, host, relays, serviço e tema escuro)</strong></summary>

<table>
  <tr>
    <th align="center">Sessão remota com barra de ferramentas</th>
    <th align="center">Tela cheia ponta a ponta (barra auto-ocultável)</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Sessão remota no Lite" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Tela cheia no Lite" /></td>
  </tr>
  <tr>
    <th align="center">Host — ser controlado</th>
    <th align="center">Relays e nuvem privada</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Aba Host do Lite" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Aba Relay do Lite" /></td>
  </tr>
  <tr>
    <th align="center">Serviço, atualizações e diagnósticos</th>
    <th align="center">Tema escuro</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Aba Serviço do Lite" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Tema escuro do Lite" /></td>
  </tr>
</table>
</details>

- **Remoto**: os dispositivos da conta são divididos nos grupos **Online** e **Offline** com botão **Conectar** em um clique, além de conexões LAN, nuvem privada e endereço direto.
- **Visualizador**: Ajustar / 1:1, troca de monitor, 30 / 60 fps, predefinições de qualidade escolhidas automaticamente conforme a rota (Original na LAN, Ultra no P2P, Equilibrado no relay) e alternáveis na barra, sincronização da área de transferência, Ctrl+Alt+Del e **tela cheia ponta a ponta** cuja barra aparece na borda superior e se oculta ao afastar o cursor (ou pode ser fixada).
- **Host**: iniciar / pausar hospedagem, ID do dispositivo e código dinâmico, pedidos de aprovação, controladores confiáveis e chaves MCP — o host continua servindo terminal, arquivos e MCP aos clientes completos.
- **Conta / Relay / Serviço**: login por senha ou QR Code, relays auto-hospedados com códigos de compartilhamento criptografados, nuvem privada, proxy de rede, modos apenas LAN / apenas relay, serviço em segundo plano, iniciar com o sistema, atualizações inteligentes e diagnósticos. Fechar a janela encerra de forma limpa; o modo bandeja é opcional.
- **Intencionalmente ausente no Lite**: Bancada Bento, mural de telas, interface gráfica de transferência de arquivos e terminal, atualizações rápidas de UI e builds móveis — use o cliente completo para esses recursos.

---

## Conectividade e auto-hospedagem

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="Arquitetura de transporte em 3 camadas e E2EE do KuKu Remote" width="880" />
</p>

1. **Camada 0 — LAN / WAN P2P (`KRP-UDP`)**: corrida Happy-Eyeballs, UPnP / PCP / NAT-PMP, XOR FEC com recuperação de cauda NACK/TLP; latência LAN típica de 3–15 ms.
2. **Camada 1 — Seu próprio relay, grátis e sem restrições**: implante o [`kuku-relay`](https://github.com/kukuvm/kuku-relay) em uma VPS, roteador ou NAS com um único comando (systemd / Docker / compose; o assistente no app gera os comandos). Até 16 faixas paralelas, encaminhamento KRP-UDP e STUN integrado para P2P sem login.
3. **Camada 2 — Malha oficial na nuvem**: faça login para conectar através de NATs com relays multi-faixa.

Os relays são compartilhados com **códigos criptografados** (`kuku-relay://enc1/…`) e podem ser sincronizados opcionalmente entre seus dispositivos (criptografia ponta a ponta ou apenas metadados). Se o seu relay estiver inacessível, o KuKu Remote **pergunta antes** de recorrer aos relays oficiais.

---

## Modelo de segurança

- **Criptografia ponta a ponta obrigatória** em todas as rotas: troca de chaves `X25519`, `HKDF-SHA256`, `ChaCha20-Poly1305` e fixação de identidade do host com `Ed25519`. Os relays veem apenas texto cifrado; a alteração da chave de um host exige nova confiança explícita.
- **Hospedagem *fail-closed***: um host se recusa a escutar sem vínculo de conta ou credencial forte; sessões não criptografadas não recebem entrada, arquivos, área de transferência nem terminal.
- **Builds transparentes**: os instaladores são compilados a partir deste repositório com proveniência assinada; identidades de assinatura fixas mantêm as permissões do SO entre atualizações. Detalhes e impressões digitais: [`SECURITY.md`](./SECURITY.md).

---

## Download e verificação

Baixe a versão mais recente em **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** (espelho na China continental: **[yc.kukuvm.com](https://yc.kukuvm.com)**).

| Plataforma | Arquivo | Observações |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | Cliente completo, serviço pré-login e suporte à área de trabalho segura do UAC |
| macOS 12.3+ (Apple Silicon / Intel) | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | Instalador arrastar para Aplicativos; assinatura fixa preserva permissões de Gravação de Tela e Acessibilidade |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | Controlador e host (X11 / Wayland) |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | Controlador e host |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | Executável único, sem WebView2 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg` (+ `.tar.gz`) | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb` (+ `.tar.gz`) | glibc ≥ 2.28, UOS 20 / Kylin V10 SP1 |
| Agente sem interface | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | Daemon estático para terminal, arquivos e MCP |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` e `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | Impressão digital de assinatura em [`SECURITY.md`](./SECURITY.md); Android ≤ 9, `armeabi-v7a` de 32 bits e emuladores apenas x86 não são suportados |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | Não assinado, para ferramentas de sideloading |

Instalação / atualização no Linux em uma linha (detecta automaticamente root ou serviço de usuário sem sudo):

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

Verifique se um arquivo foi compilado a partir deste repositório:

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## Atualizações

As builds oficiais de desktop atualizam em três trilhas: **pacotes de UI** em menos de um segundo (com watchdog de boot anti-falhas), **patches silenciosos do núcleo** e instaladores completos — tudo assinado com Ed25519 e protegido por verificação de ABI IPC. Builds feitas a partir do código-fonte definem `KUKU_IS_COMMUNITY_BUILD=1`, desativando a OTA dividida para que atualizações oficiais nunca sobrescrevam suas alterações; builds móveis do código-fonte recebem o sufixo de bundle-id `.oss`.

---

## Estrutura do repositório

```text
.
├── Cargo.toml        # Workspace Rust independente (AGPL-3.0-only)
├── VERSION           # Versão de build X.Y.Z.BBB
├── crate/            # Transporte KRP v1, KRP-UDP (FEC/NACK), X25519 E2EE, núcleo PTY e MCP
├── backend/          # kuku-remote-backend: motor compartilhado do cliente completo e Lite (captura, codificação, host, cofres)
├── src/              # UI React 19 + TypeScript (desktop, mobile e controlador web)
├── src-tauri/        # Shell Tauri 2: comandos, janelas, bandeja, tecla chefe, hooks de teclado, entrada mobile
├── src-lite/         # KuKu Remote Lite: UI cpui puramente em CPU
├── web-wasm/         # Microkernel WASM em Rust puro para E2EE e APK do controlador web
├── agent-cli/        # Daemon sem interface (kuku-remote-agent)
├── cli/              # CLI kuku (kuku remote …, kuku mcp stdio)
├── plugins/          # Plugins nativos Kotlin (3 variantes Android) e Swift (iOS)
├── src-ohos/, ohos/  # Runtime HarmonyOS NEXT (prévia)
├── assets/           # Imagens do README e arte do DMG do macOS
└── scripts/          # Empacotamento, verificações de compatibilidade e captura das demos do README
```

## Repositórios KuKu de código aberto relacionados

| Repositório | Finalidade |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | Nó relay auto-hospedado e comunitário |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | Codec de tiles de tela sem perdas e sem alocações, diff sujo em 4 fases e microkernel SIMD/WASM |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | Codecs de protocolo `KRP v1` e DTOs da malha |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | Modelos de domínio de multitoque, mapeamento de teclas, macros e entrada |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | Inspetor APK / APKS / AXML / ARSC em Rust puro |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | Plugins oficiais (terminal, mural de telas, mapeamento de portas/pastas, gateway MCP, PIV, inicializador, KuKuVM) |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | SDK de plugins TypeScript e Rust sem dependências (`no_std` WASM + Sidecar), esquema ABI v1.6.0 e CLI |

> **Escopo**: todos os clientes do KuKu Remote (completo, Lite, web, mobile), `kuku-remote-agent`, a CLI, as bibliotecas de protocolo/APK e o `kuku-relay` são de código aberto. O plano de controle gerenciado KuKu Cloud e o motor macOS [KuKuVM](https://kukuvm.com) são de código fechado.

---

## Compilar do código-fonte e contribuir

Consulte **[`CONTRIBUTING.md`](./CONTRIBUTING.md)** para os pré-requisitos e builds completo, Lite, agente e Android.

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # cliente completo
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## Agradecimentos

<!-- KUKU-CONTRIBUTORS:START -->
Obrigado à comunidade **[LINUX DO](https://linux.do/)** e a todos os contribuidores que ajudam a melhorar o KuKu Remote com pull requests, relatos de problemas, traduções e nós relay auto-hospedados.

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

<p align="center"><strong><a href="https://remote.kukuvm.com/pt-br/contributors/">Ver os contribuidores da comunidade →</a></strong></p>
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

## Licença

Licenciado exclusivamente sob **[`AGPL-3.0-only`](./LICENSE)** (licenciamento comercial OEM disponível; consulte [`NOTICE`](./NOTICE), [`TRADEMARKS.md`](./TRADEMARKS.md) e [`CLA.md`](./CLA.md)).
