import type { OfficialPluginDescriptor } from "../plugins/pluginTypes.ts";

export type CleanSettingsMenuSection =
  | "general"
  | "display"
  | "security"
  | "account"
  | "extensions";

export type SettingsOutlineMenuSection =
  | CleanSettingsMenuSection
  | "shortcuts"
  | "private_net"
  | "permissions"
  | "about";

export type SettingsOutlineIcon =
  | "palette"
  | "sliders"
  | "keyboard"
  | "eye-off"
  | "activity"
  | "database"
  | "cloud"
  | "route"
  | "network"
  | "lock"
  | "shield"
  | "folder"
  | "key"
  | "terminal"
  | "server"
  | "cpu"
  | "refresh"
  | "info"
  | "history"
  | "user"
  | "monitor"
  | "power";

export interface SettingsOutlineItem {
  id: string;
  labelKey: string;
  icon: SettingsOutlineIcon;
  disclosureId?: string;
  badgeTone?: "online" | "active" | "warning";
  indent?: boolean;
  pluginId?: string;
}

export interface SettingsOutlineFlags {
  isNativeMobilePlatform: boolean;
  isWebRuntime: boolean;
  privateCloudEnabled: boolean;
  agentSupported: boolean;
  hostListening: boolean;
  hasTerminalAndMcp: boolean;
  hasMcpGateway: boolean;
  mcpGatewayRunning: boolean;
  remotePowerActive: boolean;
  signedIn: boolean;
  cloudEnabled?: boolean;
  isMobileUi?: boolean;
  hasVirtualDisplay?: boolean;
  virtualDisplayActive?: boolean;
  hasPreloginService?: boolean;
  keepAwakeSupported?: boolean;
  keepAwakeActive?: boolean;
  appLockEnabled?: boolean;
  hostTotpEnabled?: boolean;
  agentOnlyEnabled?: boolean;
  dataSaverEnabled?: boolean;
  isStoreChannel?: boolean;
  enabledPlugins?: readonly OfficialPluginDescriptor[];
}

export interface SettingsSearchCatalogEntry {
  id: string;
  menu: CleanSettingsMenuSection;
  labelKey: string;
  keywordsKey: string;
  disclosureId?: string;
  icon: SettingsOutlineIcon;
  keywords: string;
  pluginId?: string;
}

export interface SettingsSearchResult extends SettingsSearchCatalogEntry {
  title: string;
  menuLabel: string;
  score: number;
}

export const CLEAN_CORE_SETTINGS_MENUS: readonly CleanSettingsMenuSection[] = [
  "general",
  "display",
  "security",
  "account",
];

/**
 * Normalizes legacy 8-tab section deep-links into the 4 clean-core tabs (plus dynamic `extensions`).
 */
export function normalizeCleanSettingsMenu(
  raw?: string | null,
  hasEnabledPlugins = false
): CleanSettingsMenuSection {
  switch (raw) {
    case "general":
      return "general";
    case "display":
    case "private_net":
      return "display";
    case "security":
    case "permissions":
      return "security";
    case "account":
    case "about":
      return "account";
    case "extensions":
      return hasEnabledPlugins ? "extensions" : "general";
    case "shortcuts":
      return "general";
    default:
      return "general";
  }
}

/**
 * Returns the ordered clean-core disclosure IDs rendered in the Display & Network tab.
 */
export function getPrivateNetDisclosureIds(
  _flags: Pick<SettingsOutlineFlags, "isWebRuntime" | "agentSupported">
): string[] {
  return ["sec-net-connection"];
}

function pluginOutlineIcon(plugin: OfficialPluginDescriptor): SettingsOutlineIcon {
  switch (plugin.id) {
    case "kuku.terminal":
      return "terminal";
    case "kuku.port-mapping":
      return "network";
    case "kuku.mcp-gateway":
      return "cpu";
    case "kuku.screen-wall":
      return "monitor";
    case "kuku.folder-mapping":
      return "folder";
    case "kuku.piv-security":
      return "key";
    default:
      return "sliders";
  }
}

/**
 * Returns the ordered right-side outline sections for the active 4-tab settings center.
 */
export function buildDesktopSettingsOutline(
  menu: SettingsOutlineMenuSection,
  flags: SettingsOutlineFlags
): SettingsOutlineItem[] {
  const hasExtensions = Boolean(flags.enabledPlugins && flags.enabledPlugins.length > 0);
  const resolved = normalizeCleanSettingsMenu(menu, hasExtensions);
  const showVirtualDisplay =
    flags.hasVirtualDisplay ??
    (!flags.isWebRuntime && !flags.isNativeMobilePlatform && flags.agentSupported);

  switch (resolved) {
    case "general": {
      const items: SettingsOutlineItem[] = [
        {
          id: "sec-general-appearance",
          labelKey: "desk.secGeneralAppearance",
          icon: "palette",
        },
      ];
      if (!flags.isWebRuntime && !flags.isNativeMobilePlatform && flags.agentSupported) {
        items.push({
          id: "sec-host-startup",
          labelKey: "desk.secHostStartup",
          icon: "server",
        });
      } else if (flags.isWebRuntime) {
        items.push({
          id: "sec-general-web-state",
          labelKey: "desk.secWebLocalState",
          icon: "database",
        });
      }
      if (!flags.isNativeMobilePlatform) {
        items.push(
          {
            id: "sec-shortcuts-custom",
            labelKey: "desk.secShortcutsCustom",
            icon: "keyboard",
          },
          {
            id: "sec-general-shortcuts",
            labelKey: "desk.secGeneralShortcuts",
            icon: "keyboard",
          }
        );
        if (!flags.isWebRuntime) {
          items.push({
            id: "sec-general-bosskey",
            labelKey: "desk.secGeneralBossKey",
            icon: "eye-off",
          });
        }
      }
      return items;
    }

    case "display": {
      const items: SettingsOutlineItem[] = [];
      if (showVirtualDisplay) {
        items.push({
          id: "sec-display-virtual",
          labelKey: "desk.secDisplayVirtual",
          icon: "monitor",
          badgeTone: flags.virtualDisplayActive ? "online" : undefined,
        });
      }
      items.push(
        {
          id: "sec-display-stage",
          labelKey: "desk.secDisplayStage",
          icon: "sliders",
          badgeTone: flags.dataSaverEnabled ? "online" : undefined,
        },
        {
          id: "sec-display-clipboard-audio",
          labelKey: "desk.secDisplayClipboardAudio",
          icon: "sliders",
        },
        {
          id: "sec-display-codec",
          labelKey: "desk.secDisplayCodec",
          icon: "cpu",
        },
        {
          id: "sec-general-network-profile",
          labelKey: "desk.secGeneralNetProfile",
          icon: "activity",
        },
        {
          id: "sec-general-labs",
          labelKey: "desk.secDisplayLabs",
          icon: "sliders",
          disclosureId: "sec-general-labs",
        },
        {
          id: "sec-net-connection",
          labelKey: "plugins.coreNetConnectionCardTitle",
          icon: "network",
          disclosureId: "sec-net-connection",
          badgeTone: flags.privateCloudEnabled ? "online" : undefined,
        }
      );
      return items;
    }

    case "security": {
      const items: SettingsOutlineItem[] = [
        {
          id: "sec-perm-system",
          labelKey: "desk.secPermSystem",
          icon: "shield",
        },
        {
          id: "sec-sec-host-access",
          labelKey: "plugins.coreHostAccessCardTitle",
          icon: "key",
          badgeTone: flags.hostListening ? "online" : undefined,
        },
      ];
      if (!flags.isWebRuntime && flags.agentSupported) {
        items.push({
          id: "sec-sec-host-totp",
          labelKey: "desk.secSecHostTotp",
          icon: "shield",
          badgeTone: flags.hostTotpEnabled ? "online" : undefined,
        });
      }
      if (flags.agentSupported) {
        items.push({
          id: "sec-sec-file-scope",
          labelKey: "desk.secPermFileScope",
          icon: "folder",
        });
      }
      if (!flags.isWebRuntime) {
        items.push({
          id: "sec-sec-remote-power",
          labelKey: "desk.secRemotePower",
          icon: "power",
          badgeTone: flags.remotePowerActive ? "online" : undefined,
        });
      }
      items.push({
        id: "sec-sec-app-lock",
        labelKey: "kuku.appLockCardTitle",
        icon: "lock",
        badgeTone: flags.appLockEnabled ? "online" : undefined,
      });
      return items;
    }

    case "account": {
      const cloudEnabled = flags.cloudEnabled !== false;
      const items: SettingsOutlineItem[] = [];
      if (cloudEnabled) {
        items.push({
          id: "sec-account-profile",
          labelKey: "desk.secAccountProfile",
          icon: "user",
        });
      }
      items.push({
        id: "sec-about-app",
        labelKey: flags.isStoreChannel ? "desk.secAboutApp" : "desk.secAboutUpdate",
        icon: flags.isStoreChannel ? "info" : "refresh",
      });
      return items;
    }

    case "extensions": {
      const enabled = flags.enabledPlugins ?? [];
      return enabled.map((plugin) => ({
        id: `sec-ext-${plugin.id}`,
        labelKey: plugin.titleKey,
        icon: pluginOutlineIcon(plugin),
        pluginId: plugin.id,
      }));
    }
  }
}

/**
 * Picks the active outline anchor based on current scroll position inside the
 * settings main scroll container.
 */
export function resolveActiveOutlineSection(
  sections: Array<{ id: string; top: number }>,
  scrollTop: number,
  clientHeight: number,
  scrollHeight: number,
  thresholdPx = 96
): string | null {
  if (sections.length === 0) return null;
  if (scrollHeight > clientHeight && scrollTop + clientHeight >= scrollHeight - 24) {
    return sections[sections.length - 1].id;
  }
  const cutoff = scrollTop + thresholdPx;
  let active = sections[0].id;
  for (const sec of sections) {
    if (sec.top <= cutoff) {
      active = sec.id;
    } else {
      break;
    }
  }
  return active;
}

const MENU_LABEL_KEYS: Record<CleanSettingsMenuSection, string> = {
  general: "desk.gen",
  display: "plugins.coreTabDisplayNet",
  security: "plugins.coreTabSecurityPerm",
  account: "plugins.coreTabAccountAbout",
  extensions: "plugins.coreTabExtensions",
};

/**
 * Builds the visibility-filtered settings search catalog across the 4 clean-core tabs
 * plus any currently enabled plugins projected under `extensions`.
 */
export function buildVisibleSettingsSearchCatalog(
  flags: SettingsOutlineFlags
): SettingsSearchCatalogEntry[] {
  const cloudEnabled = flags.cloudEnabled !== false;
  const showVirtualDisplay =
    flags.hasVirtualDisplay ??
    (!flags.isWebRuntime && !flags.isNativeMobilePlatform && flags.agentSupported);
  const entries: SettingsSearchCatalogEntry[] = [
    {
      id: "sec-general-appearance",
      menu: "general",
      labelKey: "desk.secGeneralAppearance",
      keywordsKey: "desk.searchKwGeneralAppearance",
      icon: "palette",
      keywords:
        "appearance theme dark light palette accent color language locale layout device name",
    },
  ];

  if (!flags.isWebRuntime && !flags.isNativeMobilePlatform && flags.agentSupported) {
    entries.push({
      id: "sec-host-startup",
      menu: "general",
      labelKey: "desk.secHostStartup",
      keywordsKey: "desk.searchKwHostStartup",
      icon: "server",
      keywords:
        "startup autostart launch at login tray dock silent remember host prelogin login screen lockscreen service keep awake sleep lid unattended",
    });
  } else if (flags.isWebRuntime) {
    entries.push({
      id: "sec-general-web-state",
      menu: "general",
      labelKey: "desk.secWebLocalState",
      keywordsKey: "desk.searchKwGeneralWebState",
      icon: "database",
      keywords: "web local state cache storage wipe reset",
    });
  }

  if (!flags.isNativeMobilePlatform) {
    entries.push(
      {
        id: "sec-shortcuts-custom",
        menu: "general",
        labelKey: "desk.secShortcutsCustom",
        keywordsKey: "desk.searchKwShortcutsCustom",
        icon: "keyboard",
        keywords:
          "shortcuts hotkeys stage hotkey fullscreen topbar monitor switch mouse lock exit stage f11",
      },
      {
        id: "sec-general-shortcuts",
        menu: "general",
        labelKey: "desk.secGeneralShortcuts",
        keywordsKey: "desk.searchKwGeneralShortcuts",
        icon: "keyboard",
        keywords:
          "keymap modifier macWinKeymapMode command ctrl win alt option trackpad gesture double tap ctrl esc hand pan",
      }
    );
    if (!flags.isWebRuntime) {
      entries.push({
        id: "sec-general-bosskey",
        menu: "general",
        labelKey: "desk.secGeneralBossKey",
        keywordsKey: "desk.searchKwGeneralBosskey",
        icon: "eye-off",
        keywords: "boss key hide window panic hotkey mute audio hide tray",
      });
    }
  }

  if (showVirtualDisplay) {
    entries.push({
      id: "sec-display-virtual",
      menu: "display",
      labelKey: "desk.secDisplayVirtual",
      keywordsKey: "desk.searchKwDisplayVirtual",
      icon: "monitor",
      keywords:
        "virtual display headless second screen extend monitor vdd hidpi",
    });
  }

  entries.push(
    {
      id: "sec-display-stage",
      menu: "display",
      labelKey: "desk.secDisplayStage",
      keywordsKey: "desk.searchKwDisplayStage",
      icon: "sliders",
      keywords:
        "display stage quality preset data saver fit window topbar floating ball orientation pip",
    },
    {
      id: "sec-display-clipboard-audio",
      menu: "display",
      labelKey: "desk.secDisplayClipboardAudio",
      keywordsKey: "desk.searchKwDisplayClipboardAudio",
      icon: "sliders",
      keywords:
        "smart clipboard file sync clipboardFileSyncEnabled audio sound microphone mic echo suppression gamepad vigem xbox ds4 rumble",
    },
    {
      id: "sec-display-codec",
      menu: "display",
      labelKey: "desk.secDisplayCodec",
      keywordsKey: "desk.searchKwDisplayCodec",
      icon: "cpu",
      keywords:
        "video codec h264 hevc h265 av1 vp9 hardware software decoder encoder nvenc mft gpu adapter d3d11",
    },
    {
      id: "sec-general-network-profile",
      menu: "display",
      labelKey: "desk.secGeneralNetProfile",
      keywordsKey: "desk.searchKwGeneralNetProfile",
      icon: "activity",
      keywords:
        "dynamic balance qos bitrate ceiling lan wan relay mbps bandwidth",
    },
    {
      id: "sec-general-labs",
      menu: "display",
      labelKey: "desk.secDisplayLabs",
      keywordsKey: "desk.searchKwDisplayLabs",
      disclosureId: "sec-general-labs",
      icon: "sliders",
      keywords:
        "kuku-gfx hybrid lossless tile text sharpening crisp labs experimental",
    },
    {
      id: "sec-net-connection",
      menu: "display",
      labelKey: "plugins.coreNetConnectionCardTitle",
      keywordsKey: "desk.searchKwNetRelay",
      disclosureId: "sec-net-connection",
      icon: "network",
      keywords:
        "network connection relay private cloud self hosted proxy socks p2p route",
    },
    {
      id: "sec-perm-system",
      menu: "security",
      labelKey: "desk.secPermSystem",
      keywordsKey: "desk.searchKwPermSystem",
      icon: "shield",
      keywords: "permissions capture accessibility firewall admin autostart tcc",
    },
    {
      id: "sec-sec-host-access",
      menu: "security",
      labelKey: "plugins.coreHostAccessCardTitle",
      keywordsKey: "desk.searchKwSecAuthPolicy",
      icon: "key",
      keywords:
        "host shield listening password pin dynamic code privacy blackout lock on exit trusted controller",
    }
  );

  if (!flags.isWebRuntime && flags.agentSupported) {
    entries.push({
      id: "sec-sec-host-totp",
      menu: "security",
      labelKey: "desk.secSecHostTotp",
      keywordsKey: "desk.searchKwSecHostTotp",
      icon: "shield",
      keywords:
        "host totp offline authenticator 2fa otp recovery code connection verification",
    });
  }

  if (flags.agentSupported) {
    entries.push({
      id: "sec-sec-file-scope",
      menu: "security",
      labelKey: "desk.secPermFileScope",
      keywordsKey: "desk.searchKwPermFileScope",
      icon: "folder",
      keywords:
        "filesystem scope file access sandbox directory allowed paths mcp file read write",
    });
  }

  if (!flags.isWebRuntime) {
    entries.push({
      id: "sec-sec-remote-power",
      menu: "security",
      labelKey: "desk.secRemotePower",
      keywordsKey: "desk.searchKwSecRemotePower",
      icon: "power",
      keywords:
        "remote power wake on lan wol magic packet nic mac broadcast power webhook reboot shutdown",
    });
  }

  entries.push({
    id: "sec-sec-app-lock",
    menu: "security",
    labelKey: "kuku.appLockCardTitle",
    keywordsKey: "desk.searchKwSecAppLock",
    icon: "lock",
    keywords: "app lock client lock pin password gesture biometric",
  });

  if (cloudEnabled) {
    entries.push({
      id: "sec-account-profile",
      menu: "account",
      labelKey: "desk.secAccountProfile",
      keywordsKey: "desk.searchKwAccountProfile",
      icon: "user",
      keywords:
        "account profile avatar email login sign out 2fa totp oauth devices cloud sync",
    });
  }

  entries.push({
    id: "sec-about-app",
    menu: "account",
    labelKey: flags.isStoreChannel ? "desk.secAboutApp" : "desk.secAboutUpdate",
    keywordsKey: flags.isStoreChannel
      ? "desk.searchKwAboutApp"
      : "desk.searchKwAboutUpdate",
    icon: flags.isStoreChannel ? "info" : "refresh",
    keywords: flags.isStoreChannel
      ? "about version feedback issue bug report changelog release notes"
      : "about update upgrade rollback version feedback issue bug report changelog release notes",
  });

  // Dynamically project ONLY currently enabled plugins into search
  for (const plugin of flags.enabledPlugins ?? []) {
    entries.push({
      id: `sec-ext-${plugin.id}`,
      menu: "extensions",
      labelKey: plugin.titleKey,
      keywordsKey: plugin.keywordsKey,
      icon: pluginOutlineIcon(plugin),
      keywords: `${plugin.id} ${plugin.keywords}`,
      pluginId: plugin.id,
    });
  }

  return entries;
}

/**
 * Searches visible clean-core settings entries plus enabled plugin projections.
 */
export function searchSettingsCatalog(
  query: string,
  flags: SettingsOutlineFlags,
  t: (key: string) => string
): SettingsSearchResult[] {
  const normQuery = query.trim().toLowerCase();
  if (!normQuery) return [];
  const compactQuery = normQuery.replace(/[\s\-_]+/g, "");
  const tokens = normQuery.split(/\s+/).filter(Boolean);
  const catalog = buildVisibleSettingsSearchCatalog(flags);
  const results: SettingsSearchResult[] = [];

  for (const entry of catalog) {
    const title = t(entry.labelKey);
    const menuLabel = t(MENU_LABEL_KEYS[entry.menu]);
    const localizedKeywords = t(entry.keywordsKey);
    const cleanLocalizedKw =
      localizedKeywords === entry.keywordsKey ? "" : localizedKeywords;
    const titleLower = title.toLowerCase();
    const menuLower = menuLabel.toLowerCase();
    const kwLower = `${entry.keywords} ${cleanLocalizedKw}`.toLowerCase();
    const combined = `${titleLower} ${menuLower} ${kwLower}`;
    const compactCombined = combined.replace(/[\s\-_]+/g, "");

    const allTokensMatch =
      tokens.every((tok) => combined.includes(tok)) ||
      (compactQuery.length > 0 && compactCombined.includes(compactQuery));
    if (!allTokensMatch) continue;

    let score = 0;
    if (titleLower === normQuery) score += 200;
    else if (titleLower.startsWith(normQuery)) score += 140;
    else if (titleLower.includes(normQuery)) score += 100;

    if (kwLower.includes(normQuery)) score += 70;
    else if (compactQuery.length > 0 && compactCombined.includes(compactQuery)) score += 50;

    if (menuLower.includes(normQuery)) score += 30;

    for (const tok of tokens) {
      if (titleLower.includes(tok)) score += 35;
      else if (kwLower.includes(tok)) score += 20;
      else if (menuLower.includes(tok)) score += 10;
    }

    results.push({
      ...entry,
      title,
      menuLabel,
      score,
    });
  }

  results.sort((a, b) => b.score - a.score);
  return results;
}
