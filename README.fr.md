<div align="center">
  <a href="https://remote.kukuvm.com">
    <img src="./assets/logo.svg" width="88" height="88" alt="KuKu Remote Logo" />
  </a>

  <h1>KuKu Remote</h1>

  <p>
    <strong>Open Source · Chiffré de bout en bout · Bureau à distance 144 Hz multi-plateforme, terminal sans SSH &amp; passerelle MCP IA</strong>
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
    <a href="https://remote.kukuvm.com"><strong>Site web</strong></a> · <a href="https://yc.kukuvm.com"><strong>Miroir Chine</strong></a> · <a href="https://web-remote.kukuvm.com"><strong>Contrôleur Web</strong></a> · <a href="https://github.com/kukuvm/kuku-relay"><strong>Relais auto-hébergé (kuku-relay)</strong></a> · <a href="./SECURITY.md"><strong>Sécurité</strong></a>
  </p>

  <p>
    <sub><a href="./README.md">English</a> · <a href="./README.zh-CN.md">简体中文</a> · <a href="./README.zh-TW.md">繁體中文</a> · <a href="./README.ja.md">日本語</a> · <a href="./README.ko.md">한국어</a> · <a href="./README.ru.md">Русский</a> · <a href="./README.de.md">Deutsch</a> · <strong>Français</strong> · <a href="./README.es.md">Español</a> · <a href="./README.pt-BR.md">Português (Brasil)</a></sub>
  </p>
</div>

<p align="center">
  <img src="./assets/readme/en/home.png" alt="Accueil bureau KuKu Remote (tableau Bento)" width="900" />
  <br />
  <sub>Toutes les captures d’écran et animations de ce README sont générées à partir de données de démonstration fictives (aucun compte, appareil ni adresse IP réels). Voir <a href="./CONTRIBUTING.md#6-regenerating-readme-screenshots--gifs">Régénérer les images du README</a>.</sub>
</p>

**KuKu Remote** est un logiciel open source de bureau à distance chiffré de bout en bout pour **Windows, macOS, Linux, Android, iOS/iPadOS et le navigateur**, écrit en **Rust**. Il diffuse l’écran jusqu’à **144 Hz**, contrôle les téléphones sans root et ouvre un **terminal distant persistant sans SSH** — incluant une **passerelle MCP** pensée pour les agents IA. L’édition **KuKu Remote Lite** (100 % CPU) permet de garder les machines anciennes (Windows 7, macOS 11, Linux glibc 2.28) dans votre parc.

> [!IMPORTANT]
> Chaque installateur officiel publié dans [GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest) est compilé depuis ce dépôt sur des runners hébergés par GitHub et dispose d’une **GitHub Artifact Attestation** vérifiable.

<p align="center">
  <sub><strong><a href="#aperçu-des-éditions">Aperçu des éditions</a> · <a href="#démonstrations">Démonstrations</a> · <a href="#tour-des-fonctionnalités">Tour des fonctionnalités</a> · <a href="#kuku-remote-lite">KuKu Remote Lite</a> · <a href="#connectivité--auto-hébergement">Connectivité & auto-hébergement</a> · <a href="#modèle-de-sécurité">Modèle de sécurité</a> · <a href="#télécharger--vérifier">Télécharger & vérifier</a> · <a href="#mises-à-jour">Mises à jour</a> · <a href="#organisation-du-dépôt">Organisation du dépôt</a> · <a href="#compiler-depuis-les-sources--contribuer">Compiler depuis les sources & contribuer</a></strong></sub>
</p>

---

## Aperçu des éditions

| Édition | Fonctionne sur | Contrôler | Être contrôlé | Quand la choisir… |
|---|---|:---:|:---:|---|
| **KuKu Remote** (complète, Tauri 2 + React) | Windows 10/11, macOS 12.3+, Linux x64/ARM64 | ✅ | ✅ | Vous voulez tout : tableau Bento, mur d’écrans, terminal, transfert de fichiers, boîte à outils, second écran sans fil |
| **KuKu Remote Lite** (100 % CPU `cpui`, sans WebView) | Windows 7 SP1–11, macOS 11+, Linux glibc ≥ 2.28 (UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+) | ✅ | ✅ | Machines anciennes ou verrouillées, sans WebView2/WebKitGTK, empreinte minimale |
| **Android** (`full` / `controller` / `agent`) | Android 10+ (API 29+) · arm64-v8a | ✅ | ✅ | Contrôle du PC depuis le téléphone, ou hébergement mobile sans root avec tactile 10 doigts (hors Android ≤ 9 / `armeabi-v7a` 32 bits / émulateurs x86 uniquement) |
| **iOS / iPadOS** | iOS 14+ | ✅ | Partage d’écran seul | Contrôleur iPhone/iPad avec Magic Keyboard, Split View et widgets |
| **Contrôleur Web** | Tout navigateur moderne ([web-remote.kukuvm.com](https://web-remote.kukuvm.com)) | ✅ | — | Sans installation sur un ordinateur prêté ou administré |
| **`kuku-remote-agent` + CLI `kuku`** | Linux x86_64/aarch64 sans interface, macOS | via CLI | ✅ (terminal / fichiers / MCP) | Serveurs sans bureau, scripts et agents IA |
| **HarmonyOS NEXT** *(aperçu)* | `src-ohos/` + `ohos/` | ✅ | Partage d’écran | Compiler depuis les sources ; pas encore de paquet officiel |

---

## Démonstrations

<div align="center">
<table>
  <tr>
    <th align="center">Vue bureau à distance</th>
    <th align="center">Terminal sans SSH</th>
  </tr>
  <tr>
    <td align="center"><img src="./assets/readme/en/demo-stage.gif" alt="Ouverture d’un bureau à distance et changement de qualité vidéo" width="440" /></td>
    <td align="center"><img src="./assets/readme/en/demo-terminal.gif" alt="Terminal distant persistant avec tmux et une CLI IA" width="440" /></td>
  </tr>
  <tr>
    <th align="center" colspan="2">KuKu Remote Lite — connexion, changement de qualité, plein écran avec barre d’outils auto-masquée</th>
  </tr>
  <tr>
    <td align="center" colspan="2"><img src="./assets/readme/en/demo-lite.gif" alt="Démonstration de session distante KuKu Remote Lite" width="720" /></td>
  </tr>
</table>
</div>

---

## Tour des fonctionnalités

### Accueil & gestion des appareils

<table>
  <tr>
    <th align="center">Tableau Bento</th>
    <th align="center">Gestionnaire d’appareils</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/home.png" alt="Accueil Bento" /></td>
    <td width="50%"><img src="./assets/readme/en/devices.png" alt="Gestionnaire d’appareils" /></td>
  </tr>
</table>

- **Six vues principales** : Accueil · Appareils · Connexion distante · Transfert de fichiers · Mur d’écrans · Boîte à outils.
- Accueil **Tableau Bento** (ou **Classique compact**) : carte de l’appareil avec OS, résolution, taux de rafraîchissement et route ; **aperçus d’écran** en direct ; grille 2×4 d’**Outils rapides** (Redémarrer, Éteindre, Verrouiller, Terminal, Enregistrer, Capture, Envoyer / Recevoir un fichier) ; télémétrie **CPU / RAM / disque / réseau** en direct ; et vos **appareils favoris**.
- **Gestionnaire d’appareils** : recherche par nom, remarque ou IP ; **remarques**, **favoris ★**, **groupes personnalisés**, horodatages « hors ligne · il y a 3 h » et indicateurs distincts pour Windows, macOS, Linux, Android, iOS/iPadOS, HarmonyOS, KuKuVM et les navigateurs (Chrome / Safari / Firefox / Edge). Les remarques, favoris et préférences se synchronisent en temps réel entre vos appareils.
- **Appareils virtuels (KuKuVM)** : les VM Android de [KuKuVM](https://kukuvm.com) s’affichent à côté des appareils physiques, peuvent être démarrées à distance et acceptent l’installation silencieuse d’APK.

### Se connecter partout

<p align="center"><img src="./assets/readme/en/remote-connect.png" alt="Connexion distante" width="900" /></p>

- Connexion par **ID à 9 chiffres**, IP locale ou nom d’hôte avec un **code de sécurité dynamique valable 5 minutes** ou un **mot de passe personnalisé** — ou connectez-vous simplement : les appareils d’un même compte se font confiance sans confirmation.
- **Découverte LAN**, **favoris**, **connexion par QR code** (appareil de confiance ou temporaire qui se déconnecte en cas d’inactivité), connexion OAuth et **Cloud privé (sans connexion)** avec votre propre relais.
- Les routes sont testées automatiquement en parallèle : **LAN direct → WAN P2P (KRP-UDP) → votre relais auto-hébergé → relais officiel multi-voies**, avec un badge coloré indiquant celle utilisée. La détection du type de NAT, la prédiction de pas de port et le hole punching « paradoxe des anniversaires » maintiennent le P2P derrière la plupart des routeurs, Clash/TUN fake-IP, Tailscale et EasyTier.
- **Forcer le relais** par appareil ou globalement, un mode TCP/WSS seul pour les réseaux qui brident l’UDP, un **port d’écoute P2P fixe** avec mappage UPnP / NAT-PMP / PCP et DDNS en option, ainsi qu’un **proxy réseau** configurable.

### Vue bureau à distance

<p align="center"><img src="./assets/readme/en/stage.png" alt="Vue bureau à distance avec centre de contrôle" width="900" /></p>

- **Jusqu’à 144 ips** avec encodage matériel (capture Windows DXGI → WGC → GDI + Media Foundation H.264, macOS ScreenCaptureKit + VideoToolbox, Linux X11/Wayland) et tone mapping HDR.
- **Préréglages de qualité** (Auto intelligent, Original, Ultra, HD, Fluide, Faible latence, Économie) par appareil ou par défaut ; **échelle d’affichage** Ajuster / 1:1 / Étirer / Personnalisé (50–200 %), plus **mise à l’échelle système** distante, modes de résolution et **mini-carte** en direct lorsque l’image dépasse.
- **Multi-écran** : onglets d’écrans, vue de tous les écrans, une fenêtre par écran, jusqu’à 4 **écrans étendus virtuels** et **Second écran sans fil** pour transformer une tablette, un téléphone ou un ordinateur portable en moniteur supplémentaire.
- **Onglets façon Chrome** : glissez une session hors de la fenêtre pour l’isoler, puis redéposez-la pour la fusionner ; gardez la fenêtre principale visible ou masquez-la derrière la session.
- **Clavier irréprochable** : correspondance des modificateurs Mac ↔ Windows (Hybride intelligent / Strict / Inversé), capture des raccourcis système (Win, Alt+Tab, Cmd+Tab, Cmd+Espace…), relais F1–F12, gestes du trackpad, Ctrl+Alt+Suppr et raccourcis de verrouillage.
- **Audio distant**, **Presse-papiers intelligent** (texte, images et fichiers, copier/coller et glisser-déposer bidirectionnels), **enregistrement et captures**, et modes de barre d’outils (Intelligent / Épinglé / Onglet rétractable / Verrouillé avec bulle flottante).

### Mur d’écrans

<p align="center"><img src="./assets/readme/en/screen-wall.png" alt="Mur d’écrans" width="900" /></p>

Surveillez plusieurs machines en même temps en grille Auto / 2×2 / 3×3 / 4×4 (Ajuster ou Remplir), rafraîchissement de 1 s à 5 s, connexion automatique et mise en veille / réveil global. Les serveurs sans interface apparaissent sous forme de tuiles terminal ; un double-clic ouvre une session dédiée à 60–144 Hz.

### Terminal sans SSH, passerelle MCP & CLI

<p align="center"><img src="./assets/readme/en/terminal.png" alt="Terminal sans SSH" width="900" /></p>

- Sessions **PTY persistantes** multi-onglets (PowerShell, zsh, bash) avec volets partagés qui **survivent aux déconnexions** — aucun port SSH exposé, fonctionne sur toutes les routes ci-dessus, y compris sur les serveurs Linux sans interface via le binaire statique `kuku-remote-agent` (~6 Mo).
- Optimisé pour **Claude Code, Codex, Gemini CLI et tmux** : Shift+Enter, bracketed paste, Ctrl+C hors bande à 0 ms, contrôle de flux 256 Kio, barre de symboles mobile et **tunnel de rappel OAuth** local pour les connexions CLI sur les serveurs distants.
- **Passerelle MCP** (`127.0.0.1:17581` ou `kuku mcp stdio`) avec 41 outils `kuku_*` pour les modes vue / arrière-plan / opération, des interrupteurs par portée côté hôte, un **raccourci de pause** humain-dans-la-boucle et un journal d’audit.
- **CLI `kuku`** : `kuku remote devices | connect | exec | cp | ls | snap | forward | tunnel …` pour les scripts et l’automatisation.

### Transfert de fichiers & installation d’APK

<p align="center"><img src="./assets/readme/en/files.png" alt="Transfert de fichiers double panneau" width="900" /></p>

Gestionnaire de fichiers à double panneau, chiffré de bout en bout, avec transferts par blocs et glisser-déposer entre panneaux. Les paquets `.apk` et `.apks` fractionnés sont inspectés hors ligne et envoyés vers les téléphones Android ou KuKuVM (installation silencieuse sur KuKuVM).

### Boîte à outils & redirection de ports

<p align="center"><img src="./assets/readme/en/toolbox.png" alt="Boîte à outils" width="900" /></p>

Terminal, Second écran sans fil, transfert de fichiers, mur d’écrans, installateur APK et **Passerelle MCP IA & Centre de sécurité** réunis au même endroit. La **Redirection de ports** transfère des ports TCP (`-L`) ou un proxy SOCKS5 (`-D`) à travers la session chiffrée, avec synchronisation cloud, import/export JSON et politiques côté hôte.

### Sécurité & confidentialité

<p align="center"><img src="./assets/readme/en/settings-security.png" alt="Réglages de sécurité de l’hôte" width="900" /></p>

- Vérification de l’hôte : code de sécurité dynamique, mot de passe personnalisé, **approbation manuelle**, vérification optionnelle même pour votre propre compte et **contrôleurs de confiance appairés**.
- **Écran noir de confidentialité** (Ctrl+Alt+Maj+B) éteint l’écran physique de l’hôte et masque son curseur pendant votre intervention ; **activable par défaut** avec **verrouillage automatique de l’hôte à la déconnexion**, mémorisés par appareil.
- **Bannière de garde hôte** avec arrêt d’urgence, **avertissement anti-fraude** avant l’activation de l’hébergement, **verrouillage de l’app** (PIN / schéma / biométrie) sur mobile, **touche Patron** masquant instantanément toutes les fenêtres, restrictions d’alimentation pour les invités et journal d’audit local.

### Personnalisation

<table>
  <tr>
    <th align="center">Apparence &amp; thèmes</th>
    <th align="center">Annonces intégrées</th>
  </tr>
  <tr>
    <td width="50%"><img src="./assets/readme/en/settings-appearance.png" alt="Réglages d’apparence" /></td>
    <td width="50%"><img src="./assets/readme/en/announcements.png" alt="Fenêtre des annonces" /></td>
  </tr>
</table>

Apparence Clair / Sombre / Système, palettes d’accent avec sélecteur personnalisé, cinq couleurs de base, rayon d’arrondi réglable, boutons pleins ou dégradés et accueil Bento / Classique — tout dans **Réglages → Général**. Les annonces s’ouvrent directement depuis la cloche et **À propos → Journal des modifications** est récupéré en direct.

### Contrôleur mobile

<table>
  <tr>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-devices.png" alt="Liste d’appareils mobile" width="230" /></td>
    <td align="center" width="50%"><img src="./assets/readme/en/mobile-stage.png" alt="Vue distante mobile" width="460" /></td>
    <td align="center" width="25%"><img src="./assets/readme/en/mobile-profile.png" alt="Profil mobile" width="230" /></td>
  </tr>
</table>

- Modes **Tactile** ou **Pointeur souris**, **souris virtuelle** à 3 états avec joystick de défilement, panoramique à un doigt en zoom, **clavier PC** complet et barre de raccourcis à deux lignes façon Termux.
- Orientation auto / paysage / portrait, **Image dans l’image** lorsque vous changez d’app, et un onglet **Apps** pour lancer des apps Android / KuKuVM à distance et les épingler sur l’écran d’accueil (raccourcis bureau `.lnk` / `.app` / `.desktop`, raccourcis Android, widgets iOS).
- **Variantes Android** : `controller` (zéro permission sensible, vérifié via `aapt2` en CI), `agent` (hébergement sans root avec synthèse gestuelle d’accessibilité 10 doigts, audio interne, installateur APK, maintien éveillé sur fond noir AMOLED) et `full` (les deux).

---

## KuKu Remote Lite

<p align="center"><img src="./assets/readme/en/lite-remote.png" alt="Liste d’appareils KuKu Remote Lite" width="900" /></p>

**KuKu Remote Lite** est une édition native 100 % CPU bâtie avec la boîte à outils [`cpui`](https://github.com/DEEIX-AI/cpui). Elle ne requiert **ni WebView2, ni WebKitGTK, ni pilote GPU**, est livrée en un seul petit binaire et partage le même moteur Rust (`kuku-remote-backend`), le même compte, les mêmes favoris et les mêmes relais que le client complet.

| Plateforme | Prérequis |
|---|---|
| Windows | Windows 7 SP1 – Windows 11 x64 (également Server 2008 R2+), sans WebView2 |
| macOS | macOS 11 Big Sur+, Apple Silicon et Intel |
| Linux | x64 / ARM64 avec glibc ≥ 2.28 — UOS 20, Kylin V10 SP1, Debian 10+, Ubuntu 20.04+ ; sans GTK / WebKitGTK |

<details>
  <summary><strong>📸 Afficher les 6 captures d’écran de KuKu Remote Lite (session, plein écran, hôte, relais, service &amp; thème sombre)</strong></summary>

<table>
  <tr>
    <th align="center">Session distante avec barre d’outils</th>
    <th align="center">Plein écran bord à bord (barre auto-masquée)</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-stage.png" alt="Session distante Lite" /></td>
    <td><img src="./assets/readme/en/lite-stage-fullscreen.png" alt="Plein écran Lite" /></td>
  </tr>
  <tr>
    <th align="center">Hôte — être contrôlé</th>
    <th align="center">Relais & Cloud privé</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-host.png" alt="Onglet hôte Lite" /></td>
    <td><img src="./assets/readme/en/lite-relay.png" alt="Onglet relais Lite" /></td>
  </tr>
  <tr>
    <th align="center">Service, mises à jour & diagnostic</th>
    <th align="center">Thème sombre</th>
  </tr>
  <tr>
    <td><img src="./assets/readme/en/lite-service.png" alt="Onglet service Lite" /></td>
    <td><img src="./assets/readme/en/lite-remote-dark.png" alt="Thème sombre Lite" /></td>
  </tr>
</table>
</details>

- **Distant** : les appareils du compte sont classés en **En ligne** et **Hors ligne** avec un bouton **Connecter** en un clic, plus les connexions LAN, cloud privé et adresse directe.
- **Visionneuse** : Ajuster / 1:1, changement de moniteur, 30 / 60 ips, préréglages de qualité choisis automatiquement selon la route (Original en LAN, Ultra en P2P, Équilibré via relais) et modifiables depuis la barre d’outils, synchro du presse-papiers, Ctrl+Alt+Suppr et **plein écran bord à bord** dont la barre apparaît au bord supérieur puis se masque dès que vous vous éloignez (ou s’épingle).
- **Hôte** : démarrer / suspendre l’hébergement, ID de l’appareil et code dynamique, demandes d’approbation, contrôleurs de confiance et interrupteurs MCP — l’hôte continue de fournir terminal, fichiers et MCP aux clients complets.
- **Compte / Relais / Service** : connexion par mot de passe ou QR code, relais auto-hébergés avec codes de partage chiffrés, cloud privé, proxy réseau, modes LAN seul / relais seul, service en arrière-plan, lancement à l’ouverture de session, mises à jour intelligentes et diagnostic. Fermer la fenêtre quitte proprement ; le mode barre d’état est optionnel.
- **Volontairement absent de Lite** : tableau Bento, mur d’écrans, interfaces graphiques de transfert de fichiers et de terminal, mises à jour UI à chaud et versions mobiles — utilisez le client complet pour ces fonctions.

---

## Connectivité & auto-hébergement

<p align="center">
  <img src="./assets/krp-architecture.svg" alt="Architecture de transport à 3 niveaux et E2EE de KuKu Remote" width="880" />
</p>

1. **Niveau 0 — LAN / WAN P2P (`KRP-UDP`)** : course Happy-Eyeballs, UPnP / PCP / NAT-PMP, FEC XOR avec récupération de fin par NACK/TLP ; latence LAN typique de 3–15 ms.
2. **Niveau 1 — Votre propre relais, gratuit et illimité** : déployez [`kuku-relay`](https://github.com/kukuvm/kuku-relay) sur un VPS, un routeur ou un NAS en une commande (systemd / Docker / compose ; l’assistant intégré génère les commandes). Jusqu’à 16 voies entrelacées, relais KRP-UDP et STUN intégré pour du P2P sans connexion.
3. **Niveau 2 — Maillage cloud officiel** : connectez-vous pour traverser les NAT grâce aux relais multi-voies.

Les relais se partagent via des **codes chiffrés** (`kuku-relay://enc1/…`) et peuvent se synchroniser en option entre vos appareils (chiffré de bout en bout ou métadonnées seules). Si votre relais personnel est injoignable, KuKu Remote **vous demande avant** de basculer sur les relais officiels.

---

## Modèle de sécurité

- **Chiffrement de bout en bout obligatoire** sur chaque route : échange de clés `X25519`, `HKDF-SHA256`, `ChaCha20-Poly1305` et épinglage d’identité d’hôte `Ed25519`. Les relais ne voient que du texte chiffré ; tout changement de clé hôte exige une nouvelle validation explicite.
- **Hébergement « fail-closed »** : un hôte refuse d’écouter sans liaison de compte ni identifiant fort ; une session non chiffrée n’a accès ni aux entrées, ni aux fichiers, ni au presse-papiers, ni au terminal.
- **Compilations transparentes** : les installateurs sont générés depuis ce dépôt avec provenance signée ; des identités de signature fixes préservent les autorisations système lors des mises à jour. Détails et empreintes : [`SECURITY.md`](./SECURITY.md).

---

## Télécharger & vérifier

Téléchargez la dernière version depuis **[GitHub Releases](https://github.com/kukuvm/kuku-remote/releases/latest)** (miroir Chine continentale : **[yc.kukuvm.com](https://yc.kukuvm.com)**).

| Plateforme | Fichier | Notes |
|---|---|---|
| Windows 10/11 x64 | `KuKu-Remote-windows-x64-setup.exe` / `KuKu-Remote-windows-x64.msi` | Client complet, service pré-connexion et prise en charge du bureau sécurisé UAC |
| macOS 12.3+ (Apple Silicon / Intel) | `KuKu-Remote-<ver>-arm64.dmg` / `KuKu-Remote-<ver>-x64.dmg` | Installateur à glisser dans Applications ; la signature fixe conserve les droits Enregistrement d’écran et Accessibilité |
| Linux x64 | `KuKu-Remote-linux-x86_64.AppImage` / `KuKu-Remote-linux-amd64.deb` | Contrôleur et hôte (X11 / Wayland) |
| Linux ARM64 | `KuKu-Remote-linux-aarch64.AppImage` / `KuKu-Remote-linux-arm64.deb` | Contrôleur et hôte |
| **Lite** — Windows 7 SP1+ x64 | `KuKu-Remote-Lite-windows-x64.exe` | Exécutable unique, sans WebView2 |
| **Lite** — macOS 11+ | `KuKu-Remote-Lite-<ver>-arm64.dmg` / `KuKu-Remote-Lite-<ver>-x64.dmg` (+ `.tar.gz`) | Apple Silicon / Intel |
| **Lite** — Linux x64 / ARM64 | `KuKu-Remote-Lite-linux-amd64.deb` / `KuKu-Remote-Lite-linux-arm64.deb` (+ `.tar.gz`) | glibc ≥ 2.28, UOS 20 / Kylin V10 SP1 |
| Agent sans interface | `kuku-remote-agent-linux-{x86_64,aarch64}` / `kuku-remote-agent-darwin-{arm64,x64}` | Démon statique pour terminal, fichiers et MCP |
| CLI | `kuku-linux-{x86_64,aarch64}` / `kuku-darwin-{arm64,x64}` / `kuku-windows-x64.exe` | `kuku remote …` et `kuku mcp stdio` |
| Android 10+ (API 29+) · arm64-v8a | `kuku-remote-{full,controller,agent}-android-arm64.apk` | Empreinte de signature dans [`SECURITY.md`](./SECURITY.md) ; Android ≤ 9, `armeabi-v7a` 32 bits et les émulateurs x86 seuls ne sont pas pris en charge |
| iOS / iPadOS 14+ | `KuKu-Remote-ios-arm64-unsigned.ipa` | Non signé, pour les outils de sideloading |

Installation / mise à jour Linux en une commande (détection automatique root ou utilisateur sans sudo) :

```bash
curl -fsSL https://remote.kukuvm.com/install.sh | bash
```

Vérifiez qu’un fichier provient bien de ce dépôt :

```bash
gh attestation verify <downloaded-file> --repo kukuvm/kuku-remote
```

---

## Mises à jour

Les builds de bureau officiels se mettent à jour sur trois pistes : **paquets UI** en moins d’une seconde (avec chien de garde de démarrage anti-brique), **correctifs cœur** silencieux et installateurs complets — tous signés en Ed25519 et protégés par une vérification d’ABI IPC. Les compilations depuis les sources définissent `KUKU_IS_COMMUNITY_BUILD=1`, ce qui désactive l’OTA fractionné afin que les mises à jour officielles n’écrasent jamais vos modifications ; les builds mobiles compilés depuis les sources reçoivent le suffixe d’identifiant `.oss`.

---

## Organisation du dépôt

```text
.
├── Cargo.toml        # Workspace Rust autonome (AGPL-3.0-only)
├── VERSION           # Version de build X.Y.Z.BBB
├── crate/            # Transport KRP v1, KRP-UDP (FEC/NACK), X25519 E2EE, cœur PTY & MCP
├── backend/          # kuku-remote-backend : moteur partagé entre le client complet et Lite (capture, encodage, hébergement, coffres)
├── src/              # Interface React 19 + TypeScript (bureau, mobile et contrôleur web)
├── src-tauri/        # Coque Tauri 2 : commandes, fenêtres, zone de notification, touche Patron, hooks clavier, entrée mobile
├── src-lite/         # KuKu Remote Lite : interface cpui 100 % CPU
├── web-wasm/         # Micro-noyau WASM pur Rust pour E2EE et APK du Contrôleur Web
├── agent-cli/        # Démon sans interface (kuku-remote-agent)
├── cli/              # CLI kuku (kuku remote …, kuku mcp stdio)
├── plugins/          # Plugins natifs Kotlin (Android 3 variantes) & Swift (iOS)
├── src-ohos/, ohos/  # Runtime HarmonyOS NEXT (aperçu)
├── assets/           # Images du README et habillage DMG macOS
└── scripts/          # Empaquetage, vérifications de compatibilité et capture des démos du README
```

## Dépôts open source KuKu associés

| Dépôt | Rôle |
|---|---|
| [`kukuvm/kuku-relay`](https://github.com/kukuvm/kuku-relay) | Nœud relais auto-hébergé et communautaire |
| [`kukuvm/kuku-gfx`](https://github.com/kukuvm/kuku-gfx) | Codec de tuiles d’écran sans perte sans allocation, diff sale en 4 phases et micro-noyau SIMD/WASM |
| [`kukuvm/kuku-proto`](https://github.com/kukuvm/kuku-proto) | Codecs réseau `KRP v1` et DTO de maillage |
| [`kukuvm/kuku-core`](https://github.com/kukuvm/kuku-core) | Modèles métier multi-touch, keymap, macros et entrées |
| [`kukuvm/kuku-apk`](https://github.com/kukuvm/kuku-apk) | Inspecteur APK / APKS / AXML / ARSC en pur Rust |
| [`kukuvm/kuku-plugins`](https://github.com/kukuvm/kuku-plugins) | Plugins officiels (terminal, mur d’écrans, ports/dossiers, passerelle MCP, PIV, lanceur d’apps, KuKuVM) |
| [`kukuvm/kuku-plugin-sdk`](https://github.com/kukuvm/kuku-plugin-sdk) | SDK de plugins TypeScript &amp; Rust sans dépendance (`no_std` WASM + Sidecar), schéma ABI v1.6.0 &amp; CLI |

> **Périmètre** : tous les clients KuKu Remote (complet, Lite, web, mobile), `kuku-remote-agent`, la CLI, les bibliothèques protocole/APK et `kuku-relay` sont open source. Le plan de contrôle managé KuKu Cloud et le moteur macOS [KuKuVM](https://kukuvm.com) sont propriétaires.

---

## Compiler depuis les sources & contribuer

Voir **[`CONTRIBUTING.md`](./CONTRIBUTING.md)** pour les prérequis et la compilation du client complet, de Lite, de l’agent et d’Android.

```bash
pnpm install --frozen-lockfile
pnpm tauri dev                          # client complet
cargo run -p kuku-remote-lite           # KuKu Remote Lite
cargo build --release -p kuku-remote-agent
```

---

## Remerciements

<!-- KUKU-CONTRIBUTORS:START -->
Merci à **[LINUX DO](https://linux.do/)** et à tous les contributeurs communautaires qui améliorent KuKu Remote par leurs pull requests, signalements, traductions et nœuds relais auto-hébergés.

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

<p align="center"><strong><a href="https://remote.kukuvm.com/fr/contributors/">Voir les contributeurs communautaires →</a></strong></p>
<!-- KUKU-CONTRIBUTORS:END -->

---

## Star History

<div align="center">
<a href="https://www.star-history.com/?repos=kukuvm%2Fkuku-remote&type=date&legend=bottom-right">
 <picture>
   <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&theme=dark&legend=bottom-right" />
   <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
   <img alt="Historique des étoiles GitHub" src="https://api.star-history.com/chart?repos=kukuvm/kuku-remote&type=date&legend=bottom-right" />
 </picture>
</a>
</div>

---

## Licence

Distribué exclusivement sous licence **[`AGPL-3.0-only`](./LICENSE)** (licence OEM commerciale disponible ; voir [`NOTICE`](./NOTICE), [`TRADEMARKS.md`](./TRADEMARKS.md) et [`CLA.md`](./CLA.md)).
