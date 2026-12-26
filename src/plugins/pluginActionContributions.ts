import { useMemo } from "react";
import { usePluginsSnapshot } from "./pluginRegistry.ts";
import type { OfficialPluginId, PluginsStateDocument } from "./pluginTypes.ts";

export type HostActionSlotId =
  | "device.mobile_sheet.quick"
  | "device.mobile_sheet.power"
  | "device.mobile_sheet.tool"
  | "device.row.desktop"
  | "device.row.mobile"
  | "device.toolbar"
  | "device.action"
  | "device.tools_tab"
  | "device.tools_tab.power"
  | "device.row.menu"
  | "wall.tile.action"
  | "nav.workspace.rail"
  | "nav.workspace.mobile_tab"
  | "nav.workspace.toolbox";

export type PluginActionIconName =
  | "folder-open"
  | "folder-sync"
  | "files"
  | "upload"
  | "download"
  | "package-plus"
  | "terminal"
  | "terminal-config"
  | "network"
  | "layout-grid"
  | "grid-2x2"
  | "monitor-up"
  | "power"
  | "rotate-ccw"
  | "webhook"
  | "puzzle";

export type PluginActionTone = "default" | "outline" | "ghost" | "destructive";

export interface HostPluginActionContext {
  t: (key: string, params?: Record<string, string | number>) => string;
  deviceId?: string | null;
  deviceName?: string | null;
  online?: boolean;
  connected?: boolean;
  connecting?: boolean;
  canControl?: boolean;
  isDesktop?: boolean;
  isHeadless?: boolean;
  isAndroidOrVm?: boolean;
  isVm?: boolean;
  isBookmark?: boolean;
  hostDisabled?: boolean;
  supportsTerminal?: boolean;
  supportsSecondDisplay?: boolean;
  supportsPowerControl?: boolean;
  emulatorSupportEnabled?: boolean;
  sendDisabled?: boolean;
  shutdownDisabled?: boolean;
  apkInstalling?: boolean;
  apkReady?: boolean;
  onWall?: boolean;
  wallCount?: number;
  hostsCount?: number;
  portMappingCount?: number;
  portMappingTotalCount?: number;
  folderMappingCount?: number;
  sshFallbackEnabled?: boolean;
  hasPowerWebhook?: boolean;
  hasSecondDisplay?: boolean;
  activeSection?: string | null;
  onOpenTransfer?: () => void;
  onQuickSendFile?: () => void;
  onInstallApk?: () => void;
  onOpenTerminal?: () => void;
  onOpenSshFallbackTerminal?: () => void;
  onOpenSshFallbackConfig?: () => void;
  onOpenPortMapping?: () => void;
  onOpenFolderMapping?: () => void;
  onOpenSecondDisplay?: () => void;
  onToggleWallPin?: () => void;
  onRequestReboot?: () => void;
  onRequestShutdown?: () => void;
  onOpenPowerWebhook?: () => void;
  onOpenWorkspaceSection?: (section: "apps" | "transfer" | "wall") => void;
}

export interface PluginActionContribution {
  id: string;
  /** Contribution renders when ANY listed plugin is installed, enabled, and not quarantined. */
  pluginIds: readonly (OfficialPluginId | string)[];
  slot: HostActionSlotId;
  order: number;
  /** Optional placement/grouping tag (e.g. toolbox group or mobile tab position). */
  group?: string;
  /** Optional `data-page` / `data-tool` attribute value for navigation & styling hooks. */
  dataKey?: string;
  icon: PluginActionIconName;
  tone?: PluginActionTone;
  /** When true, always allow even if the plugin is disabled (e.g. headless Linux server rescue). */
  allowWhenPluginDisabled?: (ctx: HostPluginActionContext) => boolean;
  when?: (ctx: HostPluginActionContext) => boolean;
  disabled?: (ctx: HostPluginActionContext) => boolean;
  active?: (ctx: HostPluginActionContext) => boolean;
  label: (ctx: HostPluginActionContext) => string;
  description?: (ctx: HostPluginActionContext) => string;
  tooltip?: (ctx: HostPluginActionContext) => string;
  badge?: (ctx: HostPluginActionContext) => string | number | null;
  dot?: (ctx: HostPluginActionContext) => boolean;
  onInvoke: (ctx: HostPluginActionContext) => void;
}

export interface ResolvedPluginAction {
  id: string;
  pluginId: string;
  slot: HostActionSlotId;
  order: number;
  group?: string;
  dataKey?: string;
  icon: PluginActionIconName;
  tone: PluginActionTone;
  label: string;
  description?: string;
  tooltip?: string;
  badge: string | number | null;
  dot: boolean;
  active: boolean;
  disabled: boolean;
  onInvoke: () => void;
}

const REGISTERED_CONTRIBUTIONS: PluginActionContribution[] = [];

export function registerPluginActionContribution(
  contribution: PluginActionContribution
): () => void {
  const idx = REGISTERED_CONTRIBUTIONS.findIndex(
    (item) => item.id === contribution.id && item.slot === contribution.slot
  );
  if (idx >= 0) {
    REGISTERED_CONTRIBUTIONS[idx] = contribution;
  } else {
    REGISTERED_CONTRIBUTIONS.push(contribution);
  }
  return () => {
    const rmIdx = REGISTERED_CONTRIBUTIONS.findIndex(
      (item) => item.id === contribution.id && item.slot === contribution.slot
    );
    if (rmIdx >= 0) {
      REGISTERED_CONTRIBUTIONS.splice(rmIdx, 1);
    }
  };
}

export function registerPluginActionContributions(
  contributions: readonly PluginActionContribution[]
): () => void {
  const disposers = contributions.map((c) => registerPluginActionContribution(c));
  return () => {
    for (const dispose of disposers) {
      dispose();
    }
  };
}

function isContributionPluginEnabled(
  contribution: PluginActionContribution,
  snapshot: PluginsStateDocument,
  ctx: HostPluginActionContext
): string | null {
  for (const pid of contribution.pluginIds) {
    const st = snapshot.plugins[pid];
    if (st && st.installed && st.enabled && !st.quarantined) {
      return pid;
    }
  }
  if (contribution.allowWhenPluginDisabled?.(ctx)) {
    return contribution.pluginIds[0] ?? "core";
  }
  return null;
}

export function resolvePluginActionContributions(
  slot: HostActionSlotId,
  ctx: HostPluginActionContext,
  snapshot: PluginsStateDocument,
  options?: { group?: string }
): ResolvedPluginAction[] {
  const resolved: ResolvedPluginAction[] = [];
  for (const contrib of REGISTERED_CONTRIBUTIONS) {
    if (contrib.slot !== slot) continue;
    if (options?.group !== undefined && contrib.group !== options.group) continue;
    const activePluginId = isContributionPluginEnabled(contrib, snapshot, ctx);
    if (!activePluginId) continue;
    if (contrib.when && !contrib.when(ctx)) continue;
    const rawBadge = contrib.badge ? contrib.badge(ctx) : null;
    const badge =
      rawBadge === null || rawBadge === undefined || rawBadge === "" || rawBadge === 0
        ? null
        : rawBadge;
    resolved.push({
      id: contrib.id,
      pluginId: activePluginId,
      slot: contrib.slot,
      order: contrib.order,
      group: contrib.group,
      dataKey: contrib.dataKey,
      icon: contrib.icon,
      tone: contrib.tone ?? "outline",
      label: contrib.label(ctx),
      description: contrib.description?.(ctx),
      tooltip: contrib.tooltip?.(ctx),
      badge,
      dot: Boolean(contrib.dot?.(ctx)),
      active: Boolean(contrib.active?.(ctx)),
      disabled: Boolean(contrib.disabled?.(ctx)),
      onInvoke: () => contrib.onInvoke(ctx),
    });
  }
  resolved.sort((a, b) => a.order - b.order || a.id.localeCompare(b.id));
  return resolved;
}

export function usePluginActionContributions(
  slot: HostActionSlotId,
  ctx: HostPluginActionContext,
  options?: { group?: string }
): ResolvedPluginAction[] {
  const snapshot = usePluginsSnapshot();
  const group = options?.group;
  return useMemo(
    () => resolvePluginActionContributions(slot, ctx, snapshot, { group }),
    [slot, ctx, snapshot, group]
  );
}

// ---------------------------------------------------------------------------
// Official Plugin Slot Contributions (Self-registered per plugin module)
// ---------------------------------------------------------------------------

const APP_LAUNCHER_CONTRIBUTIONS: readonly PluginActionContribution[] = [
  {
    id: "kuku.app-launcher:toolbox-apk",
    pluginIds: ["kuku.app-launcher"],
    slot: "nav.workspace.toolbox",
    group: "device",
    order: 110,
    dataKey: "apk",
    icon: "package-plus",
    when: (ctx) => Boolean(ctx.onInstallApk),
    disabled: (ctx) => !ctx.apkReady,
    label: (ctx) => ctx.t("proHome.toolInstallApk"),
    description: (ctx) => (ctx.apkReady ? ctx.t("desk.apkIntro") : ctx.t("desk.apkSupport")),
    onInvoke: (ctx) => ctx.onInstallApk?.(),
  },
  {
    id: "kuku.app-launcher:toolbar-apk",
    pluginIds: ["kuku.app-launcher"],
    slot: "device.toolbar",
    order: 600,
    icon: "package-plus",
    tone: "ghost",
    when: (ctx) => Boolean(ctx.isAndroidOrVm && ctx.onInstallApk),
    disabled: (ctx) => !ctx.connected || Boolean(ctx.apkInstalling),
    label: (ctx) => ctx.t("proHome.toolInstallApk"),
    onInvoke: (ctx) => ctx.onInstallApk?.(),
  },
  {
    id: "kuku.app-launcher:bento-action-apk",
    pluginIds: ["kuku.app-launcher"],
    slot: "device.action",
    order: 500,
    icon: "package-plus",
    tone: "ghost",
    when: (ctx) => Boolean(ctx.isAndroidOrVm && ctx.onInstallApk),
    disabled: (ctx) => !ctx.connected || Boolean(ctx.apkInstalling),
    label: (ctx) => ctx.t("proHome.toolInstallApk"),
    onInvoke: (ctx) => ctx.onInstallApk?.(),
  },
  {
    id: "kuku.app-launcher:nav-rail",
    pluginIds: ["kuku.app-launcher"],
    slot: "nav.workspace.rail",
    order: 100,
    dataKey: "apps",
    icon: "grid-2x2",
    when: (ctx) => Boolean(ctx.onOpenWorkspaceSection),
    active: (ctx) => ctx.activeSection === "apps",
    label: (ctx) => ctx.t("mobile.tabApps"),
    onInvoke: (ctx) => ctx.onOpenWorkspaceSection?.("apps"),
  },
  {
    id: "kuku.app-launcher:nav-mobile-tab",
    pluginIds: ["kuku.app-launcher"],
    slot: "nav.workspace.mobile_tab",
    group: "before_assist",
    order: 100,
    dataKey: "apps",
    icon: "grid-2x2",
    when: (ctx) => Boolean(ctx.onOpenWorkspaceSection),
    active: (ctx) => ctx.activeSection === "apps",
    dot: (ctx) => (ctx.hostsCount ?? 0) > 0,
    label: (ctx) => ctx.t("mobile.tabApps"),
    onInvoke: (ctx) => ctx.onOpenWorkspaceSection?.("apps"),
  },
];

const TERMINAL_CONTRIBUTIONS: readonly PluginActionContribution[] = [
  {
    id: "kuku.terminal:mobile-sheet-terminal",
    pluginIds: ["kuku.terminal"],
    slot: "device.mobile_sheet.tool",
    order: 300,
    icon: "terminal",
    tone: "outline",
    when: (ctx) => Boolean(ctx.isDesktop && ctx.canControl && ctx.onOpenTerminal),
    label: (ctx) => ctx.t("terminal.toolRemoteTerminal"),
    onInvoke: (ctx) => ctx.onOpenTerminal?.(),
  },
  {
    id: "kuku.terminal:mobile-sheet-ssh-open",
    pluginIds: ["kuku.terminal"],
    slot: "device.mobile_sheet.tool",
    order: 310,
    icon: "terminal",
    tone: "outline",
    when: (ctx) =>
      Boolean(
        ctx.isDesktop && ctx.deviceId && ctx.sshFallbackEnabled && ctx.onOpenSshFallbackTerminal
      ),
    label: (ctx) => ctx.t("sshFallback.openTerminalBtn"),
    onInvoke: (ctx) => ctx.onOpenSshFallbackTerminal?.(),
  },
  {
    id: "kuku.terminal:mobile-sheet-ssh-config",
    pluginIds: ["kuku.terminal"],
    slot: "device.mobile_sheet.tool",
    order: 320,
    icon: "terminal-config",
    tone: "outline",
    when: (ctx) => Boolean(ctx.isDesktop && ctx.deviceId && ctx.onOpenSshFallbackConfig),
    label: (ctx) => ctx.t("sshFallback.configBtn"),
    badge: (ctx) => (ctx.sshFallbackEnabled ? ctx.t("powerWebhook.enabledBadge") : null),
    onInvoke: (ctx) => ctx.onOpenSshFallbackConfig?.(),
  },
  {
    id: "kuku.terminal:row-desktop-terminal",
    pluginIds: ["kuku.terminal"],
    slot: "device.row.desktop",
    order: 300,
    icon: "terminal",
    tone: "outline",
    when: (ctx) => Boolean(ctx.onOpenTerminal),
    label: (ctx) => ctx.t("terminal.toolRemoteTerminal"),
    onInvoke: (ctx) => ctx.onOpenTerminal?.(),
  },
  {
    id: "kuku.terminal:toolbar-terminal",
    pluginIds: ["kuku.terminal"],
    slot: "device.toolbar",
    order: 100,
    icon: "terminal",
    tone: "ghost",
    when: (ctx) => Boolean((ctx.isDesktop || ctx.supportsTerminal) && ctx.onOpenTerminal),
    disabled: (ctx) => {
      const canOfflineSsh =
        (!ctx.online || Boolean(ctx.hostDisabled)) &&
        Boolean(ctx.sshFallbackEnabled && ctx.onOpenSshFallbackTerminal);
      if (canOfflineSsh) return false;
      return Boolean(ctx.connecting) || !ctx.online || Boolean(ctx.hostDisabled);
    },
    label: (ctx) => {
      const canOfflineSsh =
        (!ctx.online || Boolean(ctx.hostDisabled)) &&
        Boolean(ctx.sshFallbackEnabled && ctx.onOpenSshFallbackTerminal);
      return canOfflineSsh
        ? ctx.t("sshFallback.openTerminalBtn")
        : ctx.t("terminal.toolRemoteTerminal");
    },
    onInvoke: (ctx) => {
      const canOfflineSsh =
        (!ctx.online || Boolean(ctx.hostDisabled)) &&
        Boolean(ctx.sshFallbackEnabled && ctx.onOpenSshFallbackTerminal);
      if (canOfflineSsh) {
        ctx.onOpenSshFallbackTerminal?.();
      } else {
        ctx.onOpenTerminal?.();
      }
    },
  },
  {
    id: "kuku.terminal:toolbar-ssh-config",
    pluginIds: ["kuku.terminal"],
    slot: "device.toolbar",
    order: 110,
    icon: "terminal-config",
    tone: "ghost",
    when: (ctx) => Boolean((ctx.isDesktop || ctx.supportsTerminal) && ctx.onOpenSshFallbackConfig),
    active: (ctx) => Boolean(ctx.sshFallbackEnabled),
    label: (ctx) =>
      ctx.sshFallbackEnabled
        ? `${ctx.t("sshFallback.configShortBtn")} · ✓`
        : ctx.t("sshFallback.configShortBtn"),
    onInvoke: (ctx) => ctx.onOpenSshFallbackConfig?.(),
  },
  {
    id: "kuku.terminal:bento-action-terminal",
    pluginIds: ["kuku.terminal"],
    slot: "device.action",
    order: 200,
    icon: "terminal",
    tone: "ghost",
    when: (ctx) => Boolean(ctx.supportsTerminal && !ctx.isHeadless && ctx.onOpenTerminal),
    disabled: (ctx) => !ctx.online || Boolean(ctx.connecting),
    label: (ctx) => ctx.t("bento.toolOpenTerminal"),
    onInvoke: (ctx) => ctx.onOpenTerminal?.(),
  },
  {
    id: "kuku.terminal:bento-tools-headless-terminal",
    pluginIds: ["kuku.terminal"],
    slot: "device.tools_tab",
    order: 100,
    icon: "terminal",
    tone: "outline",
    when: (ctx) => Boolean(ctx.isHeadless && ctx.onOpenTerminal),
    disabled: (ctx) => !ctx.online || Boolean(ctx.connecting),
    label: (ctx) => ctx.t("bento.toolOpenTerminal"),
    onInvoke: (ctx) => ctx.onOpenTerminal?.(),
  },
  {
    id: "kuku.terminal:wall-tile-terminal",
    pluginIds: ["kuku.terminal"],
    slot: "wall.tile.action",
    order: 100,
    icon: "terminal",
    tone: "ghost",
    allowWhenPluginDisabled: (ctx) => Boolean(ctx.isHeadless),
    when: (ctx) => Boolean(ctx.supportsTerminal && ctx.onOpenTerminal),
    disabled: (ctx) => !ctx.online || !ctx.connected,
    label: (ctx) => ctx.t("wall.openTerminalBtn"),
    tooltip: (ctx) => ctx.t("wall.openTerminalBtn"),
    onInvoke: (ctx) => ctx.onOpenTerminal?.(),
  },
  {
    id: "kuku.terminal:toolbox-terminal",
    pluginIds: ["kuku.terminal"],
    slot: "nav.workspace.toolbox",
    group: "device",
    order: 200,
    dataKey: "terminal",
    icon: "terminal",
    when: (ctx) => Boolean(ctx.onOpenTerminal),
    disabled: (ctx) => !ctx.online,
    label: (ctx) => ctx.t("terminal.toolRemoteTerminal"),
    description: (ctx) =>
      ctx.online ? ctx.t("desk.terminalIntro") : ctx.t("desk.needOnline"),
    onInvoke: (ctx) => ctx.onOpenTerminal?.(),
  },
];

const PORT_MAPPING_CONTRIBUTIONS: readonly PluginActionContribution[] = [
  {
    id: "kuku.port-mapping:mobile-sheet-port",
    pluginIds: ["kuku.port-mapping"],
    slot: "device.mobile_sheet.tool",
    order: 200,
    icon: "network",
    tone: "outline",
    when: (ctx) => Boolean(ctx.onOpenPortMapping),
    label: (ctx) => ctx.t("portMapping.entryBtn"),
    badge: (ctx) => ctx.portMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenPortMapping?.(),
  },
  {
    id: "kuku.port-mapping:row-desktop-port",
    pluginIds: ["kuku.port-mapping"],
    slot: "device.row.desktop",
    order: 200,
    icon: "network",
    tone: "outline",
    when: (ctx) => Boolean(ctx.onOpenPortMapping),
    label: (ctx) => ctx.t("portMapping.entryBtn"),
    badge: (ctx) => ctx.portMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenPortMapping?.(),
  },
  {
    id: "kuku.port-mapping:toolbar-port",
    pluginIds: ["kuku.port-mapping"],
    slot: "device.toolbar",
    order: 300,
    icon: "network",
    tone: "outline",
    when: (ctx) => Boolean(ctx.onOpenPortMapping),
    active: (ctx) => (ctx.portMappingCount ?? 0) > 0,
    label: (ctx) => ctx.t("portMapping.entryBtn"),
    badge: (ctx) =>
      (ctx.portMappingCount ?? 0) > 0
        ? ctx.portMappingCount ?? 0
        : ctx.portMappingTotalCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenPortMapping?.(),
  },
  {
    id: "kuku.port-mapping:bento-action-port",
    pluginIds: ["kuku.port-mapping"],
    slot: "device.action",
    order: 300,
    icon: "network",
    tone: "ghost",
    when: (ctx) => Boolean(ctx.onOpenPortMapping),
    label: (ctx) => ctx.t("portMapping.entryBtn"),
    badge: (ctx) => ctx.portMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenPortMapping?.(),
  },
  {
    id: "kuku.port-mapping:bento-tools-port",
    pluginIds: ["kuku.port-mapping"],
    slot: "device.tools_tab",
    order: 400,
    icon: "network",
    tone: "outline",
    when: (ctx) => Boolean(ctx.onOpenPortMapping),
    label: (ctx) => ctx.t("portMapping.entryBtn"),
    badge: (ctx) => ctx.portMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenPortMapping?.(),
  },
  {
    id: "kuku.port-mapping:bento-row-menu-port",
    pluginIds: ["kuku.port-mapping"],
    slot: "device.row.menu",
    order: 200,
    icon: "network",
    when: (ctx) => Boolean(ctx.deviceId && ctx.onOpenPortMapping),
    label: (ctx) => ctx.t("portMapping.entryBtn"),
    badge: (ctx) => ctx.portMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenPortMapping?.(),
  },
  {
    id: "kuku.port-mapping:toolbox-port",
    pluginIds: ["kuku.port-mapping"],
    slot: "nav.workspace.toolbox",
    group: "more",
    order: 200,
    dataKey: "ports",
    icon: "network",
    when: (ctx) => Boolean(ctx.onOpenPortMapping),
    label: (ctx) => ctx.t("portMapping.entryBtn"),
    description: (ctx) => ctx.t("desk.mapPorts"),
    badge: (ctx) =>
      (ctx.portMappingTotalCount ?? 0) > 0
        ? ctx.t("desk.activeMaps", { count: ctx.portMappingTotalCount ?? 0 })
        : null,
    onInvoke: (ctx) => ctx.onOpenPortMapping?.(),
  },
];

const FOLDER_MAPPING_CONTRIBUTIONS: readonly PluginActionContribution[] = [
  {
    id: "kuku.folder-mapping:mobile-sheet-folder",
    pluginIds: ["kuku.folder-mapping"],
    slot: "device.mobile_sheet.tool",
    order: 250,
    icon: "folder-sync",
    tone: "outline",
    when: (ctx) => Boolean(ctx.onOpenFolderMapping),
    label: (ctx) => ctx.t("folderMapping.entryBtn"),
    badge: (ctx) => ctx.folderMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenFolderMapping?.(),
  },
  {
    id: "kuku.folder-mapping:bento-action-folder",
    pluginIds: ["kuku.folder-mapping"],
    slot: "device.action",
    order: 400,
    icon: "folder-sync",
    tone: "ghost",
    when: (ctx) => Boolean(ctx.onOpenFolderMapping),
    label: (ctx) => ctx.t("folderMapping.entryBtn"),
    badge: (ctx) => ctx.folderMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenFolderMapping?.(),
  },
  {
    id: "kuku.folder-mapping:bento-tools-folder",
    pluginIds: ["kuku.folder-mapping"],
    slot: "device.tools_tab",
    order: 450,
    icon: "folder-sync",
    tone: "outline",
    when: (ctx) => Boolean(ctx.onOpenFolderMapping),
    label: (ctx) => ctx.t("folderMapping.entryBtn"),
    badge: (ctx) => ctx.folderMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenFolderMapping?.(),
  },
  {
    id: "kuku.folder-mapping:bento-row-menu-folder",
    pluginIds: ["kuku.folder-mapping"],
    slot: "device.row.menu",
    order: 250,
    icon: "folder-sync",
    when: (ctx) => Boolean(ctx.deviceId && !ctx.isBookmark && ctx.onOpenFolderMapping),
    label: (ctx) => ctx.t("folderMapping.entryBtn"),
    badge: (ctx) => ctx.folderMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenFolderMapping?.(),
  },
  {
    id: "kuku.folder-mapping:toolbox-folder",
    pluginIds: ["kuku.folder-mapping"],
    slot: "nav.workspace.toolbox",
    group: "device",
    order: 250,
    dataKey: "folder-mapping",
    icon: "folder-sync",
    when: (ctx) => Boolean(ctx.onOpenFolderMapping),
    label: (ctx) => ctx.t("folderMapping.entryBtn"),
    description: (ctx) => ctx.t("pluginCatalog.folderMapping.desc"),
    badge: (ctx) => ctx.folderMappingCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenFolderMapping?.(),
  },
];

const SCREEN_WALL_CONTRIBUTIONS: readonly PluginActionContribution[] = [
  {
    id: "kuku.screen-wall:toolbar-pin",
    pluginIds: ["kuku.screen-wall"],
    slot: "device.toolbar",
    order: 500,
    icon: "layout-grid",
    tone: "ghost",
    when: (ctx) => Boolean(ctx.onToggleWallPin),
    active: (ctx) => Boolean(ctx.onWall),
    label: (ctx) =>
      ctx.onWall ? ctx.t("proHome.toolOnScreenWall") : ctx.t("proHome.toolMultiScreen"),
    onInvoke: (ctx) => ctx.onToggleWallPin?.(),
  },
  {
    id: "kuku.screen-wall:bento-action-pin",
    pluginIds: ["kuku.screen-wall"],
    slot: "device.action",
    order: 600,
    icon: "layout-grid",
    tone: "ghost",
    when: (ctx) => Boolean(!ctx.isHeadless && ctx.onToggleWallPin),
    active: (ctx) => Boolean(ctx.onWall),
    label: (ctx) => (ctx.onWall ? ctx.t("desk.removeWall") : ctx.t("proHome.toolMultiScreen")),
    onInvoke: (ctx) => ctx.onToggleWallPin?.(),
  },
  {
    id: "kuku.screen-wall:nav-rail",
    pluginIds: ["kuku.screen-wall"],
    slot: "nav.workspace.rail",
    order: 300,
    dataKey: "wall",
    icon: "layout-grid",
    when: (ctx) => Boolean(ctx.onOpenWorkspaceSection),
    active: (ctx) => ctx.activeSection === "wall",
    label: (ctx) => ctx.t("proHome.toolbarWall"),
    badge: (ctx) => ctx.wallCount ?? 0,
    onInvoke: (ctx) => ctx.onOpenWorkspaceSection?.("wall"),
  },
  {
    id: "kuku.screen-wall:toolbox-wall",
    pluginIds: ["kuku.screen-wall"],
    slot: "nav.workspace.toolbox",
    group: "display",
    order: 100,
    dataKey: "wall",
    icon: "layout-grid",
    when: (ctx) => Boolean(ctx.onOpenWorkspaceSection),
    label: (ctx) => ctx.t("proHome.toolbarWall"),
    description: (ctx) => ctx.t("desk.viewWall"),
    onInvoke: (ctx) => ctx.onOpenWorkspaceSection?.("wall"),
  },
];

registerPluginActionContributions([
  ...APP_LAUNCHER_CONTRIBUTIONS,
  ...TERMINAL_CONTRIBUTIONS,
  ...PORT_MAPPING_CONTRIBUTIONS,
  ...FOLDER_MAPPING_CONTRIBUTIONS,
  ...SCREEN_WALL_CONTRIBUTIONS,
]);
