import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { AlertDialog, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { CLOUD_COMPILED_IN } from "../config/cloudFeature";
import { markerForDevice } from "../utils/deviceMarker";
import { DeviceBadge, DeviceGlyph } from "./DeviceGlyph";
import { ConnectionPanel } from "./ConnectionPanel";
import { remoteApi } from "../api/remote";
import { FirstConnection, HostForm, WorkspaceHeader, WorkspaceRail } from "./WorkspaceChrome";
import {
  isAppleShortcutPlatform,
  isEditableKeyboardTarget,
  loadWorkspaceRailCollapsed,
  pickPreferredVmTarget,
  saveWorkspaceRailCollapsed,
  selectCollapsedRailQuickDevices,
  shouldToggleWorkspaceRailOnKeydown,
} from "../utils/workspaceSidebarState";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Popover, PopoverContent, PopoverTrigger } from "@/components/ui/popover";
import { Skeleton } from "@/components/ui/skeleton";
import { Separator } from "@/components/ui/separator";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { ChevronRight, FolderOpen, Lock, MonitorUp, Plus, Search, ShieldAlert, Star, Trash2, X } from "lucide-react";
import {
  dedupeBookmarks,
  extractBookmarkPeerCode,
  formatBookmarkAddressLabel,
} from "../types/remote";
import type {
  AccountSessionView,
  AgentHostStatusView,
  ConnectedHostView,
  DesktopPermissionStatus,
  DeviceSshFallbackSummary,
  DiscoveredPeer,
  MeshNodeSummary,
  PrivateCloudStatusView,
  RemoteAppEntry,
  RemoteNodeKind,
  RemoteTargetSummary,
  SavedHostBookmark,
  SavedHostEndpoint,
  SavedHostEndpointScope,
} from "../types/remote";
import {
  isDeviceOnScreenWall,
  type PersistedWallItem,
} from "../utils/screenWallEngine";
import { DeviceGroupManagerModal } from "./DeviceGroupManagerModal";
import { BatchHostOtaModal } from "./BatchHostOtaModal";
import {
  partitionOnlineOffline,
  partitionSidebarCustomGroups,
  sortDevicesByPriority,
  type DeviceSortMeta,
} from "../utils/deviceGrouping";
import {
  useCustomDeviceGroups,
  type AssignableDeviceSummary,
} from "../utils/deviceGroups";
import { GroupFolderIcon, KukuLogo, KukuVmLogo } from "./Icons";
import {
  inferEndpointScope,
  isLanEndpointAddr,
  isOverlayMeshAddr,
  normalizeManualEndpointInput,
  resolveHostTransportSummary,
  resolveIncomingControllerTransport,
} from "../utils/lanTransport";
import { isDesktopTargetSecondDisplayEligible, isMeshNodeSecondDisplayEligible } from "../utils/secondDisplayEligibility";
import {
  BentoDeviceHomeView,
  WorkbenchDeviceManagerView,
  WorkbenchToolboxView,
  dispatchWakeOnLanWithFeedback,
  type ActiveWorkbenchDeviceItem,
  type WorkbenchDeviceItem,
  type WorkbenchPlatformKind,
} from "./BentoDeviceWorkbench";
import { hasActiveDevicePowerWebhook } from "../utils/devicePowerWebhook";
import { usePluginsSnapshot } from "../plugins/pluginRegistry";
import { PluginActionSlot } from "../plugins/PluginActionSlot";
import {
  isEmulatorHostEnabled,
  isKnownEmulatorHost,
  useEmulatorSupportEnabled,
} from "../plugins/emulatorProviders";
import { isNodeWolConfigured } from "../utils/wolVisibility";
import { localizeRemoteError } from "../utils/errorLocalizer";
import type { DeviceRouteModeOverride } from "../utils/deviceRouteOverride";
import type { EndpointSelectionPayload } from "./EndpointSwitchPopover";
import type { ThemePreferencesV2 } from "../theme/themeEngine";
import {
  formatRelativeOfflineAgo,
  type DeviceUserMetaMap,
} from "../utils/deviceMetadata";
import type { SettingsMenuSection } from "./SettingsCenterView";
import {
  isHeadlessTarget,
  isTerminalOnlyConnected,
  isTransferOnlyConnected,
  resolveConnectedHostResumeDest,
  shouldShowDesktopThumbnail,
  type HostSessionScopeMap,
} from "../utils/hostSessionScope";
import {
  hasSmartConnectRelayOrCloud,
  resolveBookmarkConnectAction,
} from "../utils/bookmarkConnectRouting";
import { pickDefaultTransferTargetId } from "../utils/batchFilePush";

export interface DesktopSplitHomeProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  language?: string;
  theme: "dark" | "light";
  onToggleTheme: () => void;
  themePrefs: ThemePreferencesV2;
  deviceMetaMap: DeviceUserMetaMap;
  onSetDeviceRemark: (deviceId: string, remark: string) => void;
  onRenameMeshDevice?: (deviceId: string, displayName: string) => Promise<void> | void;
  onToggleDeviceFavorite: (deviceId: string) => void;
  onOpenChangelog?: () => void;
  announcementsButton: ReactNode;
  onStartControlWithRecording?: (hostId: string, target: RemoteTargetSummary) => void;
  displayVersion: string;
  activeSection:
    | "devices"
    | "wall"
    | "stage"
    | "apps"
    | "transfer"
    | "settings"
    | "plugins"
    | "terminal"
    | "assist";
  onChangeSection: (
    sec: "devices" | "wall" | "stage" | "apps" | "transfer" | "terminal" | "plugins"
  ) => void;
  transferSubView?: ReactNode;
  cloudEnabled?: boolean;
  account: AccountSessionView | null;
  privateCloud: PrivateCloudStatusView | null;
  hosts: ConnectedHostView[];
  cloudNodes: MeshNodeSummary[];
  cloudNodesLoading?: boolean;
  discovered: DiscoveredPeer[];
  bookmarks: SavedHostBookmark[];
  thumbnails: Record<string, string>;
  hostSessionScopes?: HostSessionScopeMap;
  agentHostStatus: AgentHostStatusView | null;
  desktopPermissions?: DesktopPermissionStatus | null;
  onRequestCapturePerm?: () => void;
  onOpenA11yWizard?: () => void;
  onRequestWindowsAdmin?: () => void;
  onRefreshAgentHostStatus?: () => void;
  onResetMacosTcc?: () => void;
  onRelaunchApp?: () => void;
  wallCount: number;
  wallPinnedItems: PersistedWallItem[];
  searchQuery: string;
  setSearchQuery: (q: string) => void;
  scanning: boolean;
  connecting: boolean;
  onScanLan: () => void;
  onRefreshSync: () => void;
  onOpenAddModal: () => void;
  onOpenAuthModal: (mode: "qr" | "login" | "register") => void;
  onOpenSettings: (
    section?: SettingsMenuSection | "announcements",
    opts?: { toggleIfActive?: boolean }
  ) => void;
  onOpenFeedback: () => void;
  onSaveDeviceName?: (deviceName: string | null) => void;
  onSignOut?: () => void;
  onEnterVmControl: (hostId: string, target: RemoteTargetSummary, viewOnly?: boolean) => void;
  onEnterCloudTarget: (
    node: MeshNodeSummary,
    targetId: string,
    dest: "window" | "transfer" | "terminal",
    viewOnly?: boolean
  ) => void;
  onToggleWallPin: (item: {
    hostId: string;
    targetId: string;
    label: string;
    platform: string;
    nodeKind?: RemoteNodeKind;
    savedAddr?: string | null;
  }) => void;
  onOpenTransferForTarget: (hostId: string, targetId: string) => void;
  onOpenTerminalForTarget: (hostId: string, targetId: string) => void;
  onConnectCloudNode: (node: MeshNodeSummary, targetId?: string, viewOnly?: boolean) => void;
  onConnectAddr: (
    label: string,
    addr: string,
    requiresPin: boolean,
    savedPin?: string | null,
    dest?: "window" | "transfer"
  ) => void;
  onConnectAssistInput: (
    partnerIdOrAddr: string,
    verifyCode: string,
    dest?: "window" | "transfer"
  ) => void;
  onControlTarget: (
    hostId: string,
    targetId: string,
    action: "start" | "stop" | "clone" | "blackout_on" | "blackout_off"
  ) => void;
  onRefreshHostTargets: (hostId: string) => void;
  onDisconnectHost: (hostId: string) => void;
  onHostPowerActionSent?: (hostId: string, action: "reboot" | "shutdown") => void;
  onToggleLocalHosting: (enable: boolean) => void;
  wallFullscreen?: boolean;
  onDisconnectAllControllers: () => void;
  onUpdateHostPreferences?: (opts: {
    rememberHostingState?: boolean;
    launchAtLogin?: boolean;
    closeToTray?: boolean;
    silentAutostart?: boolean;
    lanOnlyMode?: boolean;
    lanAllowOverlayMesh?: boolean;
    guardBannerMode?: string;
    mobileGuardOverlayMode?: string;
  }) => void;
  onShowToast: (msg: string) => void;
  pendingConnect?: {
    label: string;
    subtitle?: string;
    hostId?: string;
    dest: "window" | "wall" | "transfer" | "terminal" | "none";
  } | null;
  onCancelPendingConnect?: () => void;
  onOpenEndpointSwitchForPending?: () => void;
  onRemoveBookmark?: (hostId: string, addr: string, label: string) => void;
  onRemoveCloudDevice?: (deviceId: string, lanAddrs: string[], displayName: string) => void;
  onUpdateHostEndpoints?: (
    hostId: string,
    addAddr?: string | null,
    removeAddr?: string | null,
    hostName?: string | null
  ) => Promise<void> | void;
  localAvatar?: string;
  onOpenAvatarPicker?: () => void;
  hasWirelessSecondDisplayTarget?: boolean;
  onOpenWirelessSecondDisplay?: (preferredHostId?: string) => void;
  onOpenPortMapping?: (
    deviceId?: string,
    options?: { autoConnectIfOnline?: boolean }
  ) => void;
  portMappingActiveCountByDevice?: Record<string, number>;
  portMappingTotalActiveCount?: number;
  onOpenFolderMapping?: (deviceId?: string) => void;
  folderMappingRuleCountByDevice?: Record<string, number>;
  sshFallbackByDevice?: Record<string, DeviceSshFallbackSummary>;
  onOpenSshFallbackConfig?: (device: {
    deviceId: string;
    displayName: string;
    defaultHostHint?: string;
  }) => void;
  onOpenSshFallbackTerminal?: (device: {
    deviceId: string;
    displayName: string;
    osPlatform: string;
  }) => void;
  effectiveSelfHostedRelayId?: string | null;
  selectedOfficialNodeId?: string | null;
  onWakeSuccess?: (deviceId: string) => void;
  onReconnectWithRouteMode?: (deviceId: string, nextMode: DeviceRouteModeOverride) => void;
  onReconnectWithEndpoint?: (deviceId: string, payload: EndpointSelectionPayload) => void;
  /** Host currently shown in the inline terminal section (highlights its sidebar device cell). */
  terminalHostId?: string | null;
  terminalTargetId?: string | null;
  agentOnlyModeEnabled?: boolean;
  onOpenSecuritySettings?: () => void;
  appLockEnabled?: boolean;
  onLockNow?: () => void;
  onOpenAppLockSetup?: () => void;
}

type SidebarItem = ActiveWorkbenchDeviceItem;
type BookmarkWorkbenchItem = Extract<WorkbenchDeviceItem, { kind: "bookmark" }>;

function detectPlatformKind(
  osPlatform: string,
  nodeKind?: string | null,
  isVm = false,
  displayName = ""
): WorkbenchPlatformKind {
  if (isVm || nodeKind === "kuku_vm_instance") return "vm";
  const p = `${osPlatform} ${displayName}`.toLowerCase();
  if (p.includes("kuku web") || p.includes("(edge)") || p.includes("(chrome)") || p.includes("(safari)")) {
    return "web";
  }
  if (p.includes("iphone") || p.includes("ipad") || p.includes("ios")) {
    return "ios";
  }
  if (
    nodeKind === "harmony_os_mobile" ||
    nodeKind === "harmony_os_desktop" ||
    p.includes("harmony") ||
    p.includes("ohos")
  ) {
    return "harmony";
  }
  if (nodeKind === "windows_desktop" || p.includes("win")) return "windows";
  if (nodeKind === "mac_os_desktop" || p.includes("mac") || p.includes("darwin")) return "macos";
  if (nodeKind === "linux_desktop" || nodeKind === "linux_server" || p.includes("linux"))
    return "linux";
  return "android";
}

function isVmEntry(targets: RemoteTargetSummary[], nodeKind?: string | null): boolean {
  if (nodeKind === "kuku_vm_instance") return true;
  return targets.some(
    (tg) =>
      tg.capabilities.node_kind === "kuku_vm_instance" ||
      Boolean(tg.capabilities.android?.supports_vm_lifecycle)
  );
}

function endpointScopeLabel(
  t: (key: string) => string,
  scope: SavedHostEndpointScope
): string {
  if (scope === "local_lan") return t("hosts.endpointScopeLan");
  if (scope === "overlay_mesh") return t("hosts.endpointScopeOverlay");
  return t("hosts.endpointScopeCustom");
}

function formatDurationShort(connectedAtMs: number, nowMs: number): string {
  const secs = Math.max(0, Math.floor((nowMs - connectedAtMs) / 1000));
  const mm = String(Math.floor(secs / 60)).padStart(2, "0");
  const ss = String(secs % 60).padStart(2, "0");
  return `${mm}:${ss}`;
}

export function findCachedDirectLanOrOverlayAddr(
  lanAddrs: string[] | undefined
): string | null {
  if (!lanAddrs || lanAddrs.length === 0) return null;
  for (const raw of lanAddrs) {
    const trimmed = (raw ?? "").trim();
    if (!trimmed) continue;
    const lower = trimmed.toLowerCase();
    if (
      lower.startsWith("ws://") ||
      lower.startsWith("wss://") ||
      lower.startsWith("relay://") ||
      lower.startsWith("peer:") ||
      lower === "relay" ||
      lower === "cloud-relay" ||
      lower === "self-hosted-relay" ||
      lower.includes("/v1/relay") ||
      lower.includes("/v1/self-relay")
    ) {
      continue;
    }
    const withoutScheme = lower
      .replace(/^udp:\/\//, "")
      .replace(/^tcp:\/\//, "")
      .replace(/^https?:\/\//, "");
    const authority = (withoutScheme.split(/[/?]/)[0] ?? "").trim();
    if (!authority) continue;
    let host = authority;
    if (host.startsWith("[")) {
      const end = host.indexOf("]");
      if (end > 1) {
        host = host.slice(1, end);
      }
    } else {
      const lastColon = host.lastIndexOf(":");
      if (lastColon > 0 && host.indexOf(":") === lastColon) {
        host = host.slice(0, lastColon);
      }
    }
    if (host.startsWith("::ffff:")) {
      host = host.slice("::ffff:".length);
    }
    if (!host || host.startsWith("198.18.") || host.startsWith("198.19.")) {
      continue;
    }
    return trimmed;
  }
  return null;
}

export function DesktopSplitHome(props: DesktopSplitHomeProps) {
  const {
    t,
    language = "en",
    themePrefs,
    deviceMetaMap,
    onSetDeviceRemark,
    onRenameMeshDevice,
    onToggleDeviceFavorite,
    onOpenChangelog,
    onStartControlWithRecording,
    displayVersion,
    activeSection,
    onChangeSection,
    transferSubView,
    account,
    privateCloud,
    hosts,
    cloudNodes,
    cloudNodesLoading = false,
    discovered,
    bookmarks,
    thumbnails,
    hostSessionScopes = {},
    agentHostStatus,
    desktopPermissions = null,
    onRequestCapturePerm,
    onOpenA11yWizard,
    onRequestWindowsAdmin,
    wallPinnedItems,
    wallFullscreen = false,
    searchQuery,
    setSearchQuery,
    connecting,
    onRefreshSync,
    onOpenAddModal,
    onOpenAuthModal,
    onOpenSettings,
    onOpenFeedback,
    onEnterVmControl,
    onEnterCloudTarget,
    onToggleWallPin,
    onOpenTransferForTarget,
    onOpenTerminalForTarget,
    onConnectCloudNode,
    onConnectAddr,
    onConnectAssistInput,
    onControlTarget,
    onRefreshHostTargets,
    onDisconnectHost,
    onHostPowerActionSent,
    onDisconnectAllControllers,
    onShowToast,
    pendingConnect = null,
    onCancelPendingConnect,
    onOpenEndpointSwitchForPending,
    onRemoveCloudDevice,
    onUpdateHostEndpoints,
    hasWirelessSecondDisplayTarget = false,
    onOpenWirelessSecondDisplay,
    onOpenPortMapping,
    portMappingActiveCountByDevice,
    portMappingTotalActiveCount = 0,
    onOpenFolderMapping,
    folderMappingRuleCountByDevice,
    sshFallbackByDevice,
    onOpenSshFallbackConfig,
    onOpenSshFallbackTerminal,
    effectiveSelfHostedRelayId = null,
    selectedOfficialNodeId = null,
    onWakeSuccess,
    onReconnectWithRouteMode,
    onReconnectWithEndpoint,
    terminalHostId = null,
    terminalTargetId = null,
    agentOnlyModeEnabled = false,
    onOpenSecuritySettings,
    onResetMacosTcc,
    onRelaunchApp,
  } = props;
  const pluginSnap = usePluginsSnapshot();
  const emulatorSupportEnabled = useEmulatorSupportEnabled();

  const [paneMode, setPaneMode] = useState<"device" | "manager" | "assist" | "toolbox">("device");
  const [selectedVmTargetByHost, setSelectedVmTargetByHost] = useState<Record<string, string>>({});
  const handleSelectVmTarget = useCallback((hostId: string, targetId: string) => {
    setSelectedVmTargetByHost((prev) =>
      prev[hostId] === targetId ? prev : { ...prev, [hostId]: targetId }
    );
  }, []);
  const [mgrRemarkModal, setMgrRemarkModal] = useState<{
    deviceId: string;
    rawTitle: string;
    draft: string;
  } | null>(null);
  const [mgrGlobalNameDraft, setMgrGlobalNameDraft] = useState("");
  const [mgrRenameBusy, setMgrRenameBusy] = useState(false);
  const [endpointDraft, setEndpointDraft] = useState("");
  const [endpointBusy, setEndpointBusy] = useState(false);
  const [deleteConfirmTarget, setDeleteConfirmTarget] = useState<{
    deviceId: string;
    lanAddrs: string[];
    displayName: string;
    isBookmark?: boolean;
    bookmarkAddr?: string;
  } | null>(null);
  const [deviceLayout, setDeviceLayout] = useState<"list" | "cards">("list");
  const [connectionSide, setConnectionSide] = useState("send");
  const [selectedItemKey, setSelectedItemKey] = useState<string | null>(null);
  const [collapsedSec, setCollapsedSec] = useState<Record<string, boolean>>({});
  const [groupModalOpen, setGroupModalOpen] = useState(false);
  const [batchOtaOpen, setBatchOtaOpen] = useState(false);
  const {
    groups: customGroups,
    createGroup,
    renameGroup,
    deleteGroup,
    toggleDeviceInGroup,
    isDeviceInGroup,
  } = useCustomDeviceGroups();
  const [moreMenuOpen, setMoreMenuOpen] = useState(false);
  const [macPermDismissed, setMacPermDismissed] = useState(false);
  const [winAdminBannerDismissed, setWinAdminBannerDismissed] = useState(false);
  const [partnerIdInput, setPartnerIdInput] = useState("");
  const [partnerCodeInput, setPartnerCodeInput] = useState("");
  const [remoteApps, setRemoteApps] = useState<RemoteAppEntry[]>([]);
  const [loadingApps, setLoadingApps] = useState(false);
  const [apkInstalling, setApkInstalling] = useState(false);
  const [wakingDeviceId, setWakingDeviceId] = useState<string | null>(null);
  const apkPickerRef = useRef<HTMLInputElement | null>(null);
  const moreMenuRef = useRef<HTMLDivElement | null>(null);
  const [nowTickMs, setNowTickMs] = useState(() => Date.now());
  const [pendingSlowHint, setPendingSlowHint] = useState(false);
  const [pendingElapsedSec, setPendingElapsedSec] = useState(0);

  useEffect(() => {
    if (!pendingConnect || pendingConnect.dest !== "window") {
      setPendingSlowHint(false);
      setPendingElapsedSec(0);
      return;
    }
    setPendingSlowHint(false);
    setPendingElapsedSec(0);
    const startedAt = Date.now();
    const slowTimer = window.setTimeout(() => {
      setPendingSlowHint(true);
    }, 3200);
    const tickTimer = window.setInterval(() => {
      setPendingElapsedSec(Math.max(1, Math.floor((Date.now() - startedAt) / 1000)));
    }, 1000);
    return () => {
      window.clearTimeout(slowTimer);
      window.clearInterval(tickTimer);
    };
  }, [pendingConnect?.dest, pendingConnect?.hostId, pendingConnect?.label]);

  useEffect(() => {
    setEndpointDraft("");
    setEndpointBusy(false);
    setMgrGlobalNameDraft(mgrRemarkModal?.rawTitle ?? "");
    setMgrRenameBusy(false);
  }, [mgrRemarkModal?.deviceId, mgrRemarkModal?.rawTitle]);

  useEffect(() => {
    if (!moreMenuOpen) return;
    const onPointerDown = (ev: PointerEvent) => {
      const target = ev.target as Node | null;
      if (moreMenuOpen && moreMenuRef.current && target && !moreMenuRef.current.contains(target)) {
        setMoreMenuOpen(false);
      }
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    return () => window.removeEventListener("pointerdown", onPointerDown, true);
  }, [moreMenuOpen]);

  useEffect(() => {
    const intervalMs = (agentHostStatus?.active_controllers?.length ?? 0) > 0 ? 1000 : 30_000;
    const id = window.setInterval(() => setNowTickMs(Date.now()), intervalMs);
    return () => window.clearInterval(id);
  }, [agentHostStatus?.active_controllers?.length]);

  const selfDeviceId =
    agentHostStatus?.host_id || account?.device_id || privateCloud?.device_id || "";
  const q = searchQuery.trim().toLowerCase();

  const cloudNodeMap = useMemo(
    () => new Map(cloudNodes.map((n) => [n.device_id, n])),
    [cloudNodes]
  );

  const discoveredById = useMemo(() => {
    const map = new Map<string, DiscoveredPeer>();
    for (const peer of discovered) {
      const hid = peer.beacon.host_id?.trim();
      if (!hid) continue;
      const existing = map.get(hid);
      if (!existing || (existing.beacon.krp_port <= 0 && peer.beacon.krp_port > 0)) {
        map.set(hid, peer);
      }
    }
    return map;
  }, [discovered]);

  const bookmarksById = useMemo(
    () => new Map(dedupeBookmarks(bookmarks).map((b) => [b.host_id, b])),
    [bookmarks]
  );

  const resolveCustomDirectEndpoint = useCallback(
    (deviceId: string): { addr: string; pin: string | null; requiresPin: boolean } | null => {
      const bm = bookmarksById.get(deviceId);
      if (!bm) return null;
      const isDialableDirect = (raw: string | undefined | null) => {
        const trimmed = (raw ?? "").trim();
        return trimmed.length > 0 && !trimmed.toLowerCase().startsWith("peer:");
      };
      const candidate =
        (bm.endpoints ?? []).find((ep) => isDialableDirect(ep.addr))?.addr.trim() ||
        (isDialableDirect(bm.addr) ? bm.addr.trim() : "");
      if (!candidate) return null;
      return {
        addr: candidate,
        pin: bm.security_pin ?? null,
        requiresPin: Boolean(bm.security_pin?.trim()),
      };
    },
    [bookmarksById]
  );

  const resolveRemovableDevice = useCallback(
    (
      item: WorkbenchDeviceItem
    ): {
      deviceId: string;
      lanAddrs: string[];
      displayName: string;
      isBookmark?: boolean;
      bookmarkAddr?: string;
    } | null => {
      if (item.kind === "bookmark") {
        if (!props.onRemoveBookmark) return null;
        return {
          deviceId: item.bookmark.host_id,
          lanAddrs: item.bookmark.addr ? [item.bookmark.addr] : [],
          displayName: item.displayTitle,
          isBookmark: true,
          bookmarkAddr: item.bookmark.addr,
        };
      }
      if (!onRemoveCloudDevice) return null;
      if (item.kind === "cloud") {
        return {
          deviceId: item.node.device_id,
          lanAddrs: item.node.lan_addrs ?? [],
          displayName: item.platformKind === "vm" ? item.node.display_name : item.displayTitle,
        };
      }
      const matched = cloudNodeMap.get(item.host.host_id);
      if (matched) {
        return {
          deviceId: item.host.host_id,
          lanAddrs: matched.lan_addrs?.length ? matched.lan_addrs : [item.host.addr],
          displayName: item.platformKind === "vm" ? item.host.host_name : item.displayTitle,
        };
      }
      return null;
    },
    [cloudNodeMap, onRemoveCloudDevice, props.onRemoveBookmark]
  );

  const sidebarItems = useMemo<SidebarItem[]>(() => {
    const out: SidebarItem[] = [];
    const liveHosts = hosts.filter(
      (h) => h.connected && (!selfDeviceId || h.host_id !== selfDeviceId)
    );
    const connectedIds = new Set(liveHosts.map((h) => h.host_id));

    for (const h of liveHosts) {
      const vmHost = isVmEntry(h.targets);
      if (
        isKnownEmulatorHost({
          targets: h.targets,
          osPlatform: h.host_platform,
          nodeKind: h.targets[0]?.capabilities.node_kind,
          hostName: h.host_name,
        }) &&
        !isEmulatorHostEnabled(
          {
            targets: h.targets,
            osPlatform: h.host_platform,
            nodeKind: h.targets[0]?.capabilities.node_kind,
            hostName: h.host_name,
          },
          pluginSnap
        )
      ) {
        continue;
      }
      if (vmHost) {
        const chosenVm: RemoteTargetSummary =
          pickPreferredVmTarget(h.targets, selectedVmTargetByHost[h.host_id]) ?? {
            id: "vm-0",
            name: h.host_name,
            status: "stopped",
            resolution: [1080, 2400] as [number, number],
            refresh_rate: 120,
            android_api: null,
            capabilities: {
              node_kind: "kuku_vm_instance",
              media: {
                codecs: ["h264"],
                supports_yuv444: false,
                supports_audio_capture: false,
                max_refresh_rate: 120,
              },
              input: {
                multitouch_slots: 10,
                hid_keyboard: true,
                gamepad: true,
                relative_mouse: false,
                cursor_shape_sync: false,
              },
              transfer: {
                clipboard_sync: true,
                chunked_file_transfer: true,
              },
              android: {
                silent_apk_install: true,
                split_apks_install: true,
                launch_package: true,
                supports_root_su: false,
                supports_vm_lifecycle: true,
                supports_vm_hardware_ctl: true,
                supports_amoled_blackout_keepawake: false,
              },
              desktop: null,
            },
          };
        const meta = deviceMetaMap[h.host_id];
        out.push({
          key: `dev:${h.host_id}:primary`,
          deviceId: h.host_id,
          group: "vm",
          kind: "connected",
          host: h,
          target: chosenVm,
          platformKind: "vm",
          rawTitle: h.host_name,
          displayTitle: meta?.remark || h.host_name,
          remark: meta?.remark,
          favorite: Boolean(meta?.favorite),
          online: true,
          controlledBySelf: true,
        });
      } else {
        const primary: RemoteTargetSummary = h.targets[0] ?? {
          id: "display-0",
          name: h.host_name,
          status: "online",
          resolution: [1920, 1080] as [number, number],
          refresh_rate: 60,
          android_api: null,
          capabilities: {
            node_kind: "windows_desktop",
            media: {
              codecs: ["h264"],
              supports_yuv444: false,
              supports_audio_capture: false,
              max_refresh_rate: 60,
            },
            input: {
              multitouch_slots: 0,
              hid_keyboard: true,
              gamepad: true,
              relative_mouse: true,
              cursor_shape_sync: true,
            },
            transfer: {
              clipboard_sync: true,
              chunked_file_transfer: true,
            },
            android: null,
            desktop: {
              monitor_count: 1,
              supports_session_lock: true,
              supports_uac_elevation: false,
            },
          },
        };
        const meta = deviceMetaMap[h.host_id];
        out.push({
          key: `dev:${h.host_id}:primary`,
          deviceId: h.host_id,
          group: "my",
          kind: "connected",
          host: h,
          target: primary,
          platformKind: detectPlatformKind(
            h.host_platform,
            primary.capabilities.node_kind,
            false,
            h.host_name
          ),
          rawTitle: h.host_name,
          displayTitle: meta?.remark || h.host_name,
          remark: meta?.remark,
          favorite: Boolean(meta?.favorite),
          online: true,
          controlledBySelf: true,
        });
      }
    }

    for (const n of cloudNodes) {
      if (
        connectedIds.has(n.device_id) ||
        (selfDeviceId && n.device_id === selfDeviceId) ||
        n.device_id === account?.device_id
      ) {
        continue;
      }
      const lanPeer = discoveredById.get(n.device_id);
      const lanPeerAddr = lanPeer?.addr.trim() ?? "";
      const lanReachable = Boolean(!n.online && lanPeer && lanPeer.beacon.krp_port > 0);
      const effectiveNode: MeshNodeSummary =
        lanReachable && lanPeer
          ? {
              ...n,
              online: true,
              krp_port: n.krp_port > 0 ? n.krp_port : lanPeer.beacon.krp_port,
              lan_addrs: lanPeerAddr
                ? [lanPeerAddr, ...n.lan_addrs.filter((a) => a !== lanPeerAddr)]
                : n.lan_addrs,
            }
          : n;
      const vmHost = isVmEntry(effectiveNode.targets, effectiveNode.node_kind);
      if (
        isKnownEmulatorHost({
          targets: effectiveNode.targets,
          osPlatform: effectiveNode.os_platform,
          nodeKind: effectiveNode.node_kind,
          hostName: effectiveNode.display_name,
        }) &&
        !isEmulatorHostEnabled(
          {
            targets: effectiveNode.targets,
            osPlatform: effectiveNode.os_platform,
            nodeKind: effectiveNode.node_kind,
            hostName: effectiveNode.display_name,
          },
          pluginSnap
        )
      ) {
        continue;
      }
      const pKind = detectPlatformKind(
        effectiveNode.os_platform,
        effectiveNode.node_kind,
        vmHost,
        effectiveNode.display_name
      );
      const meta = deviceMetaMap[effectiveNode.device_id];
      const primaryTarget = vmHost
        ? pickPreferredVmTarget(
            effectiveNode.targets,
            selectedVmTargetByHost[effectiveNode.device_id]
          )
        : (effectiveNode.targets[0] ?? null);
      out.push({
        key: `dev:${effectiveNode.device_id}:primary`,
        deviceId: effectiveNode.device_id,
        group: vmHost ? "vm" : "my",
        kind: "cloud",
        node: effectiveNode,
        target: primaryTarget,
        platformKind: pKind,
        rawTitle: effectiveNode.display_name,
        displayTitle: meta?.remark || effectiveNode.display_name,
        remark: meta?.remark,
        favorite: Boolean(meta?.favorite),
        online: effectiveNode.online,
        hostDisabled: effectiveNode.online && effectiveNode.krp_port <= 0 && pKind !== "vm",
        lastSeenMs: effectiveNode.last_seen_ms,
      });
    }

    return sortDevicesByPriority(out, (item) => ({
      online: item.online,
      hostDisabled: item.kind === "cloud" ? item.hostDisabled : false,
      connected: item.kind === "connected",
      favorite: item.favorite,
      lastSeenMs: item.kind === "cloud" ? item.lastSeenMs : undefined,
      title: item.displayTitle,
    }));
  }, [
    hosts,
    cloudNodes,
    discoveredById,
    selfDeviceId,
    account?.device_id,
    deviceMetaMap,
    pluginSnap,
    selectedVmTargetByHost,
  ]);

  const filteredItems = useMemo(
    () =>
      sidebarItems.filter((item) => {
        if (!q) return true;
        const ipTxt =
          item.kind === "connected"
            ? item.host.addr
            : item.node.lan_addrs.join(" ");
        const targets = item.kind === "connected" ? item.host.targets : item.node.targets;
        return (
          item.displayTitle.toLowerCase().includes(q) ||
          item.rawTitle.toLowerCase().includes(q) ||
          ipTxt.toLowerCase().includes(q) ||
          targets.some((tg) => tg.name.toLowerCase().includes(q))
        );
      }),
    [sidebarItems, q]
  );

  const myDevices = filteredItems.filter((i) => i.group === "my");
  const vmDevices = filteredItems.filter((i) => i.group === "vm");

  const unconnectedBookmarks = useMemo(() => {
    const connIds = new Set(hosts.filter((h) => h.connected).map((h) => h.host_id));
    const cloudIds = new Set(cloudNodes.map((n) => n.device_id));
    return dedupeBookmarks(bookmarks)
      .filter(
        (bm) =>
          (!selfDeviceId || bm.host_id !== selfDeviceId) &&
          !connIds.has(bm.host_id) &&
          !cloudIds.has(bm.host_id)
      )
      .sort((a, b) => (b.updated_at_ms ?? 0) - (a.updated_at_ms ?? 0));
  }, [bookmarks, hosts, cloudNodes, selfDeviceId]);

  const bookmarkItems = useMemo<BookmarkWorkbenchItem[]>(() => {
    return unconnectedBookmarks.map((bm) => {
      const lanPeerRaw = discoveredById.get(bm.host_id);
      const lanPeer = lanPeerRaw && lanPeerRaw.beacon.krp_port > 0 ? lanPeerRaw : undefined;
      const lanPeerAddr = lanPeer ? lanPeer.addr.trim() : "";
      const peerCode = extractBookmarkPeerCode(bm);
      const selfHostedRelay = Boolean(
        peerCode && privateCloud?.enabled && privateCloud.connection_state !== "degraded"
      );
      const canCloudPeer = Boolean(
        peerCode && account?.signed_in && account?.cloud_online !== false
      );
      const overlayMesh = lanPeer
        ? isOverlayMeshAddr(lanPeerAddr)
        : isOverlayMeshAddr(bm.addr) ||
          Boolean(
            bm.endpoints?.some(
              (ep) => ep.scope === "overlay_mesh" || isOverlayMeshAddr(ep.addr)
            )
          );
      const hasRemoteDirect = Boolean(
        (bm.addr.trim() && !bm.addr.trim().startsWith("peer:") && !isLanEndpointAddr(bm.addr)) ||
          bm.endpoints?.some(
            (ep) =>
              ep.scope === "custom" ||
              (!isLanEndpointAddr(ep.addr) && !isOverlayMeshAddr(ep.addr))
          )
      );
      const online =
        Boolean(lanPeer) || selfHostedRelay || canCloudPeer || overlayMesh || hasRemoteDirect;
      const addressLabel = lanPeerAddr || formatBookmarkAddressLabel(bm);
      const meta = deviceMetaMap[bm.host_id];
      const displayTitle = meta?.remark?.trim() || bm.host_name;
      return {
        key: `bm:${bm.host_id}:${bm.addr}`,
        deviceId: bm.host_id,
        group: "my",
        kind: "bookmark",
        bookmark: bm,
        lanPeer,
        addressLabel,
        selfHostedRelay,
        overlayMesh,
        platformKind: lanPeer
          ? detectPlatformKind(lanPeer.beacon.platform, undefined, false, lanPeer.beacon.host_name)
          : "android",
        rawTitle: bm.host_name,
        displayTitle,
        remark: meta?.remark,
        favorite: Boolean(meta?.favorite),
        online,
        lastSeenMs: bm.updated_at_ms,
      };
    });
  }, [
    unconnectedBookmarks,
    discoveredById,
    privateCloud?.enabled,
    privateCloud?.connection_state,
    account?.signed_in,
    account?.cloud_online,
    deviceMetaMap,
  ]);

  const filteredBookmarkItems = useMemo(
    () =>
      bookmarkItems.filter((item) => {
        if (!q) return true;
        return (
          item.displayTitle.toLowerCase().includes(q) ||
          item.rawTitle.toLowerCase().includes(q) ||
          item.bookmark.addr.toLowerCase().includes(q) ||
          (item.bookmark.peer_code ?? "").toLowerCase().includes(q) ||
          item.addressLabel.toLowerCase().includes(q)
        );
      }),
    [bookmarkItems, q]
  );

  const filteredManagerItems = useMemo<WorkbenchDeviceItem[]>(() => {
    const visibleFiltered = emulatorSupportEnabled
      ? filteredItems
      : filteredItems.filter((item) => item.group !== "vm");
    return [...visibleFiltered, ...filteredBookmarkItems];
  }, [emulatorSupportEnabled, filteredItems, filteredBookmarkItems]);

  const sidebarGroupPartition = useMemo(
    () =>
      partitionSidebarCustomGroups({
        customGroups,
        myDevices,
        vmDevices,
        bookmarkItems: filteredBookmarkItems,
        managerItems: filteredManagerItems,
        getDeviceId: (item) =>
          item.kind === "connected"
            ? item.host.host_id
            : item.kind === "cloud"
            ? item.node.device_id
            : item.deviceId,
        isDeviceInGroup,
        hasSearchQuery: Boolean(q),
      }),
    [
      customGroups,
      myDevices,
      vmDevices,
      filteredBookmarkItems,
      filteredManagerItems,
      isDeviceInGroup,
      q,
    ]
  );

  const assignableDevices = useMemo<AssignableDeviceSummary[]>(() => {
    const seen = new Set<string>();
    const list: AssignableDeviceSummary[] = [];
    for (const item of sidebarItems) {
      const id = item.kind === "connected" ? item.host.host_id : item.node.device_id;
      if (!seen.has(id)) {
        seen.add(id);
        list.push({ id, name: item.displayTitle });
      }
    }
    for (const item of bookmarkItems) {
      if (!seen.has(item.deviceId)) {
        seen.add(item.deviceId);
        list.push({
          id: item.deviceId,
          name: item.displayTitle,
          subtitle: item.addressLabel,
        });
      }
    }
    return list;
  }, [sidebarItems, bookmarkItems]);

  // Auto-select first available device so NowDevice is immediately populated,
  // while keeping the same device selected when its key transitions across connect/disconnect.
  useEffect(() => {
    if (sidebarItems.length === 0) {
      setSelectedItemKey(null);
      return;
    }
    if (selectedItemKey && sidebarItems.some((i) => i.key === selectedItemKey)) {
      return;
    }
    if (selectedItemKey?.startsWith("dev:")) {
      const rest = selectedItemKey.slice(4);
      const sepIdx = rest.lastIndexOf(":");
      const devId = sepIdx > 0 ? rest.slice(0, sepIdx) : rest;
      const sameDev = sidebarItems.find((i) => i.key.startsWith(`dev:${devId}:`));
      if (sameDev) {
        setSelectedItemKey(sameDev.key);
        return;
      }
    }
    const preferred =
      sidebarItems.find((i) => i.group === "my" && i.online) ??
      sidebarItems.find((i) => i.online) ??
      sidebarItems.find((i) => i.group === "my") ??
      sidebarItems[0];
    setSelectedItemKey(preferred.key);
  }, [sidebarItems, selectedItemKey]);

  const selectedItem = useMemo(
    () => sidebarItems.find((i) => i.key === selectedItemKey) ?? sidebarItems[0] ?? null,
    [sidebarItems, selectedItemKey]
  );

  // In the inline terminal section, highlight the device whose shell is open instead of a rail link.
  const isTerminalFocus = (item: SidebarItem): boolean => {
    if (activeSection !== "terminal" || !terminalHostId) return false;
    if (item.platformKind === "vm" && item.deviceId.includes(":")) {
      return item.deviceId === `${terminalHostId}:${terminalTargetId ?? ""}`;
    }
    return item.deviceId === terminalHostId;
  };

  const selectedAndroidCapable = Boolean(
    selectedItem &&
      (selectedItem.platformKind === "vm" || selectedItem.platformKind === "android")
  );

  // Load Quick Launch apps automatically when a connected Android / KuKuVM target is selected
  useEffect(() => {
    const isSelectedTargetRunning =
      selectedItem?.kind === "connected" &&
      (selectedItem.platformKind !== "vm" ||
        selectedItem.target.status === "running" ||
        selectedItem.target.status === "online");
    if (
      !selectedItem ||
      selectedItem.kind !== "connected" ||
      !selectedAndroidCapable ||
      !selectedItem.online ||
      !isSelectedTargetRunning
    ) {
      setRemoteApps([]);
      return;
    }
    let cancelled = false;
    setLoadingApps(true);
    void remoteApi
      .listRemoteApps(selectedItem.host.host_id, selectedItem.target.id)
      .then((list) => {
        if (!cancelled) setRemoteApps(list.slice(0, 16));
      })
      .catch(() => {
        if (!cancelled) setRemoteApps([]);
      })
      .finally(() => {
        if (!cancelled) setLoadingApps(false);
      });
    return () => {
      cancelled = true;
    };
  }, [
    selectedItem?.key,
    selectedItem?.kind,
    selectedItem?.online,
    selectedItem?.kind === "connected" ? selectedItem.target.id : "",
    selectedItem?.kind === "connected" ? selectedItem.target.status : "",
    selectedAndroidCapable,
  ]);

  const unconnectedDiscovered = useMemo(() => {
    const connIds = new Set(hosts.filter((h) => h.connected).map((h) => h.host_id));
    return discovered.filter(
      (p) => (!selfDeviceId || p.beacon.host_id !== selfDeviceId) && !connIds.has(p.beacon.host_id)
    );
  }, [discovered, hosts, selfDeviceId]);

  // (bookmarkItems & filteredBookmarkItems computed above alongside assignableDevices)

  const smartConnectAvailable = hasSmartConnectRelayOrCloud({
    privateCloudEnabled: privateCloud?.enabled,
    privateCloudWsUrl: privateCloud?.ws_url,
    accountSignedIn: account?.signed_in,
    lanOnlyMode: agentHostStatus?.lan_only_mode,
  });

  const connectSavedBookmark = useCallback(
    (bm: SavedHostBookmark, dest: "window" | "transfer" = "window") => {
      const displayName = deviceMetaMap[bm.host_id]?.remark?.trim() || bm.host_name;
      const lanPeer = discoveredById.get(bm.host_id);
      const lanPeerAddr = lanPeer && lanPeer.beacon.krp_port > 0 ? lanPeer.addr.trim() : "";
      const action = resolveBookmarkConnectAction({
        bookmark: bm,
        lanPeerAddr,
        lanRequiresPin: lanPeer?.beacon.requires_pin ?? false,
        peerCode: extractBookmarkPeerCode(bm),
        smartConnectAvailable,
      });
      if (action.mode === "peer") {
        onConnectAssistInput(action.peerId, action.pin ?? "", dest);
        return;
      }
      onConnectAddr(displayName, action.addr, action.requiresPin, action.pin, dest);
    },
    [deviceMetaMap, discoveredById, onConnectAssistInput, onConnectAddr, smartConnectAvailable]
  );

  const openDeviceTransfer = (item: WorkbenchDeviceItem | null) => {
    if (item?.kind === "bookmark") {
      connectSavedBookmark(item.bookmark, "transfer");
    } else if (item?.kind === "connected" && item.online) {
      onOpenTransferForTarget(item.host.host_id, item.target.id);
    } else if (item?.kind === "cloud" && item.online && !item.hostDisabled) {
      onEnterCloudTarget(item.node, item.target?.id ?? "display-0", "transfer");
    } else {
      onChangeSection("transfer");
    }
  };

  const openNearbyTransfer = (deviceId: string) => {
    const host = hosts.find((h) => h.connected && h.host_id === deviceId);
    if (host) {
      onOpenTransferForTarget(deviceId, pickDefaultTransferTargetId(host, null));
      return;
    }
    const bookmark = bookmarksById.get(deviceId);
    if (bookmark) {
      connectSavedBookmark(bookmark, "transfer");
      return;
    }
    const peer = discoveredById.get(deviceId);
    if (peer) {
      const label = deviceMetaMap[deviceId]?.remark?.trim() || peer.beacon.host_name;
      onConnectAddr(label, peer.addr, peer.beacon.requires_pin, null, "transfer");
    }
  };

  const handlePrimaryEnter = (
    item: SidebarItem,
    viewOnly = false,
    preferredTarget?: RemoteTargetSummary,
    resumeActiveChannel = false
  ) => {
    if (item.kind === "connected") {
      const chosenTarget = preferredTarget ?? item.target;
      const isChosenVmStopped =
        item.platformKind === "vm" &&
        chosenTarget.status !== "running" &&
        chosenTarget.status !== "online";
      if (
        isChosenVmStopped &&
        chosenTarget.capabilities.android?.supports_vm_lifecycle
      ) {
        onControlTarget(item.host.host_id, chosenTarget.id, "start");
        return;
      }
      if (isHeadlessTarget(chosenTarget)) {
        onOpenTerminalForTarget(item.host.host_id, chosenTarget.id);
        return;
      }
      if (resumeActiveChannel && !viewOnly) {
        const resumeDest = resolveConnectedHostResumeDest(
          item.host.host_id,
          chosenTarget,
          hostSessionScopes
        );
        if (resumeDest === "terminal") {
          onOpenTerminalForTarget(item.host.host_id, chosenTarget.id);
          return;
        }
        if (resumeDest === "transfer") {
          onOpenTransferForTarget(item.host.host_id, chosenTarget.id);
          return;
        }
      }
      onEnterVmControl(item.host.host_id, chosenTarget, viewOnly);
      return;
    }
    if (!item.online) {
      if (item.hostDisabled || connecting) return;
      const manualCustomEp = resolveCustomDirectEndpoint(item.deviceId);
      if (manualCustomEp) {
        onConnectAddr(
          item.displayTitle || item.rawTitle,
          manualCustomEp.addr,
          manualCustomEp.requiresPin,
          manualCustomEp.pin
        );
        return;
      }
      if (findCachedDirectLanOrOverlayAddr(item.node.lan_addrs)) {
        const isHeadlessServer = item.node.node_kind === "linux_server";
        onEnterCloudTarget(
          item.node,
          preferredTarget?.id ??
            item.target?.id ??
            item.node.targets[0]?.id ??
            (isHeadlessServer ? "primary" : "display-0"),
          isHeadlessServer ? "terminal" : "window",
          isHeadlessServer ? false : viewOnly
        );
      }
      return;
    }
    if (item.hostDisabled || connecting) return;
    if (item.node.node_kind === "linux_server") {
      onEnterCloudTarget(
        item.node,
        preferredTarget?.id ?? item.target?.id ?? "primary",
        "terminal",
        false
      );
      return;
    }
    const cloudTargetId = preferredTarget?.id ?? item.target?.id;
    if (cloudTargetId) {
      onEnterCloudTarget(item.node, cloudTargetId, "window", viewOnly);
    } else {
      onConnectCloudNode(item.node, undefined, viewOnly);
    }
  };

  const handleInstallApkQuick = () => {
    if (!selectedItem || selectedItem.kind !== "connected" || apkInstalling) return;
    apkPickerRef.current?.click();
  };

  const handlePickedApkFile = async (file: File) => {
    if (!selectedItem || selectedItem.kind !== "connected" || apkInstalling) return;
    try {
      setApkInstalling(true);
      const staged = await remoteApi.stageLocalPackageFile(file);
      const outcome = await remoteApi.installLocalPackageToRemote(
        selectedItem.host.host_id,
        selectedItem.target.id,
        staged,
        true
      );
      onShowToast(
        outcome.instant_dedup_hit
          ? t("drawer.installDedupHit", { pkg: outcome.package_name ?? "APK" })
          : t("drawer.installSuccess", {
              pkg: outcome.package_name ?? "APK",
              detail: outcome.detail,
            })
      );
      const list = await remoteApi
        .listRemoteApps(selectedItem.host.host_id, selectedItem.target.id)
        .catch(() => []);
      setRemoteApps(list.slice(0, 16));
    } catch (e) {
      onShowToast(String(e));
    } finally {
      setApkInstalling(false);
    }
  };

  const userTitle = account?.signed_in
    ? account.display_name || account.email || "KuKu"
    : privateCloud?.enabled
    ? (privateCloud.node_name || t("hosts.privateCloudHeaderLabel"))
    : t("app.signInBtn");

  const connectForm = <HostForm t={t} peerId={partnerIdInput} changeId={setPartnerIdInput}
    code={partnerCodeInput} changeCode={setPartnerCodeInput} busy={connecting} connect={onConnectAssistInput} />;

  const renderDeviceStatusSub = (item: (typeof myDevices)[number], isControlledSelf: boolean) => {
    const offlineAgo = !item.online
      ? formatRelativeOfflineAgo(item.lastSeenMs, nowTickMs, t)
      : "";
    return (
      <div className="kr-pro-dev-cell-sub">
        <span
          className={`kr-pro-state-dot ${
            isControlledSelf
              ? "controlled"
              : item.online
              ? "online"
              : "offline"
          }`}
        />
        <span>
          {isControlledSelf
            ? `${t("proHome.statusOnline")} · ${
                item.kind === "connected" &&
                isTerminalOnlyConnected(item.host.host_id, hostSessionScopes)
                  ? t("bento.terminalConnectedTag")
                  : item.kind === "connected" &&
                    isTransferOnlyConnected(item.host.host_id, hostSessionScopes)
                  ? t("bento.transferConnectedTag")
                  : t("bento.deviceConnectedTag")
              }`
            : item.kind === "cloud" && item.hostDisabled
            ? t("proHome.statusNoHost")
            : item.online
            ? t("proHome.statusOnline")
            : offlineAgo
            ? `${t("proHome.statusOffline")} · ${offlineAgo}`
            : t("proHome.statusOffline")}
        </span>
        {item.kind === "connected" ? (() => {
          const chip = resolveHostTransportSummary(t, item.host, {
            compact: true,
          });
          return (
            <span
              className={`kr-pro-transport-chip ${chip.tone}`}
              style={{ height: 16, fontSize: 10, padding: "0 5px", marginLeft: 4 }}
            >
              {chip.shortLabel}
            </span>
          );
        })() : item.kind === "cloud" && item.online && (() => {
          const peer = discoveredById.get(item.node.device_id);
          const hasOverlay = peer
            ? isOverlayMeshAddr(peer.addr)
            : item.node.lan_addrs.length > 0 && item.node.lan_addrs.every((a) => isOverlayMeshAddr(a));
          if (!hasOverlay) return null;
          return (
            <span
              className="kr-pro-transport-chip p2p"
              style={{ height: 16, fontSize: 10, padding: "0 5px", marginLeft: 4 }}
            >
              {t("hosts.badgeOverlayShort")}
            </span>
          );
        })()}
      </div>
    );
  };

  const sidebarItemSortMeta = (item: WorkbenchDeviceItem): DeviceSortMeta => ({
    online: item.online,
    hostDisabled: item.kind === "cloud" ? item.hostDisabled : false,
    connected: item.kind === "connected",
    favorite: item.favorite,
    lastSeenMs: item.kind === "connected" ? undefined : item.lastSeenMs,
    title: item.displayTitle,
  });

  const renderBookmarkSidebarRow = (
    item: BookmarkWorkbenchItem,
    keyPrefix: string,
    badgeSize: number,
    isOffline: boolean
  ) => (
    <Button
      variant="ghost"
      key={`${keyPrefix}${item.key}`}
      type="button"
      style={isOffline ? { opacity: 0.72 } : undefined}
      className="kr-pro-dev-cell"
      disabled={connecting}
      onClick={() => selectWorkbenchItemFromRail(item)}
      onContextMenu={(e) => {
        e.preventDefault();
        setMgrRemarkModal({
          deviceId: item.deviceId,
          rawTitle: item.rawTitle,
          draft: item.remark ?? "",
        });
      }}
    >
      <DeviceBadge
        marker={item.lanPeer ? markerForDevice({ kind: "discovered", peer: item.lanPeer }) : "unknown"}
        size={badgeSize}
      />
      <div className="kr-pro-dev-cell-meta">
        <div
          className="kr-pro-dev-cell-name"
          style={{ display: "flex", alignItems: "center", gap: 4 }}
        >
          <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
            {item.displayTitle}
          </span>
          {item.favorite && (
            <span style={{ color: "#f59e0b", fontSize: 11, flexShrink: 0 }}>★</span>
          )}
        </div>
        <div className="kr-pro-dev-cell-sub">
          <span className={`kr-pro-state-dot ${item.online ? "online" : "offline"}`} />
          <span className="truncate">
            {item.lanPeer
              ? item.addressLabel
              : item.online
              ? `${t("desk.deviceReady")} · ${item.addressLabel}`
              : `${t("desk.offline")} · ${item.addressLabel}`}
          </span>
          {!item.lanPeer && item.selfHostedRelay && (
            <span
              className="kr-pro-transport-chip p2p"
              style={{ height: 16, fontSize: 10, padding: "0 5px", marginLeft: 4 }}
            >
              {t("hosts.badgeSelfRelayShort")}
            </span>
          )}
          {item.overlayMesh && (
            <span
              className="kr-pro-transport-chip p2p"
              style={{ height: 16, fontSize: 10, padding: "0 5px", marginLeft: 4 }}
            >
              {t("hosts.badgeOverlayShort")}
            </span>
          )}
        </div>
      </div>
    </Button>
  );

  const renderSidebarSubgroups = <T,>(
    groupItems: readonly T[],
    getMeta: (item: T) => DeviceSortMeta,
    renderRow: (item: T, isOffline: boolean) => ReactNode
  ) => {
    const { online, offline } = partitionOnlineOffline(groupItems, getMeta);
    return (
      <>
        {online.length > 0 && (
          <>
            <div className="flex items-center gap-1.5 px-2.5 pt-1 pb-0.5 text-[11px] font-semibold text-muted-foreground">
              <span className="kr-pro-state-dot online" />
              <span>{t("proHome.subgroupOnline", { count: online.length })}</span>
            </div>
            {online.map((item) => renderRow(item, false))}
          </>
        )}
        {offline.length > 0 && (
          <>
            <div className="flex items-center gap-1.5 px-2.5 pt-1.5 pb-0.5 text-[11px] font-semibold text-muted-foreground">
              <span className="kr-pro-state-dot offline" />
              <span>{t("proHome.subgroupOffline", { count: offline.length })}</span>
            </div>
            {offline.map((item) => renderRow(item, true))}
          </>
        )}
      </>
    );
  };

  const renderMySidebarRow = (
    item: SidebarItem,
    keyPrefix: string,
    badgeSize: number,
    isOffline: boolean
  ) => {
    const selected =
      (activeSection === "devices" &&
        paneMode === "device" &&
        selectedItem?.key === item.key) ||
      isTerminalFocus(item);
    const isControlledSelf = item.kind === "connected" && item.controlledBySelf;
    return (
      <Button
        variant="ghost"
        key={`${keyPrefix}${item.key}`}
        type="button"
        aria-current={selected ? "true" : undefined}
        style={isOffline ? { opacity: 0.72 } : undefined}
        className={`kr-pro-dev-cell${selected ? " selected" : ""}${
          isControlledSelf ? " controlled" : ""
        }`}
        onClick={() => {
          onChangeSection("devices");
          setPaneMode("device");
          setSelectedItemKey(item.key);
        }}
        onContextMenu={(e) => {
          e.preventDefault();
          setMgrRemarkModal({
            deviceId: item.deviceId,
            rawTitle: item.rawTitle,
            draft: item.remark ?? "",
          });
        }}
        onDoubleClick={() => handlePrimaryEnter(item, false, undefined, true)}
      >
        <DeviceBadge marker={markerForDevice(item)} size={badgeSize} />
        <div className="kr-pro-dev-cell-meta">
          <div
            className="kr-pro-dev-cell-name"
            style={{ display: "flex", alignItems: "center", gap: 4 }}
          >
            <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
              {item.displayTitle}
            </span>
            {item.favorite && (
              <span style={{ color: "#f59e0b", fontSize: 11, flexShrink: 0 }}>★</span>
            )}
          </div>
          {renderDeviceStatusSub(item, isControlledSelf)}
        </div>
      </Button>
    );
  };

  const [railCollapsed, setRailCollapsed] = useState<boolean>(() =>
    loadWorkspaceRailCollapsed()
  );
  const [railFlyoutOpen, setRailFlyoutOpen] = useState(false);
  const toggleRailCollapsed = useCallback(() => {
    setRailFlyoutOpen(false);
    setRailCollapsed((prev) => {
      const next = !prev;
      saveWorkspaceRailCollapsed(next);
      return next;
    });
  }, []);
  const effectiveWallFullscreen = Boolean(wallFullscreen && activeSection === "wall");

  useEffect(() => {
    const isMac = isAppleShortcutPlatform();
    const onKeyDown = (e: KeyboardEvent) => {
      const hasOpenDialog = Boolean(
        document.querySelector('[role="dialog"], [role="alertdialog"]')
      );
      if (
        !shouldToggleWorkspaceRailOnKeydown({
          key: e.key,
          metaKey: e.metaKey,
          ctrlKey: e.ctrlKey,
          altKey: e.altKey,
          shiftKey: e.shiftKey,
          repeat: e.repeat,
          defaultPrevented: e.defaultPrevented,
          isComposing: e.isComposing,
          isMac,
          wallFullscreen: effectiveWallFullscreen,
          hasOpenDialog,
          isEditableTarget: isEditableKeyboardTarget(e.target),
        })
      ) {
        return;
      }
      e.preventDefault();
      toggleRailCollapsed();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [effectiveWallFullscreen, toggleRailCollapsed]);

  const prioritizedCollapsedDevices = useMemo(() => {
    const visibleActive = emulatorSupportEnabled
      ? sidebarItems
      : sidebarItems.filter((item) => item.group !== "vm");
    return sortDevicesByPriority(
      [...visibleActive, ...bookmarkItems],
      sidebarItemSortMeta
    );
  }, [emulatorSupportEnabled, sidebarItems, bookmarkItems]);

  const {
    pinned: collapsedPinnedDevices,
    totalCount: collapsedTotalDevices,
  } = useMemo(
    () => selectCollapsedRailQuickDevices(prioritizedCollapsedDevices),
    [prioritizedCollapsedDevices]
  );

  const flyoutFilteredDevices = useMemo(() => {
    const visibleFiltered = emulatorSupportEnabled
      ? filteredItems
      : filteredItems.filter((item) => item.group !== "vm");
    return sortDevicesByPriority(
      [...visibleFiltered, ...filteredBookmarkItems],
      sidebarItemSortMeta
    );
  }, [emulatorSupportEnabled, filteredItems, filteredBookmarkItems]);

  const resolveWorkbenchItemMarker = (item: WorkbenchDeviceItem) =>
    item.kind === "bookmark"
      ? item.lanPeer
        ? markerForDevice({ kind: "discovered", peer: item.lanPeer })
        : "unknown"
      : item.platformKind === "vm"
      ? "vm"
      : markerForDevice(item);

  const selectWorkbenchItemFromRail = (item: WorkbenchDeviceItem) => {
    setRailFlyoutOpen(false);
    if (item.kind === "bookmark") {
      if (activeSection === "transfer") {
        openDeviceTransfer(item);
        return;
      }
      onChangeSection("devices");
      connectSavedBookmark(item.bookmark);
      return;
    }
    onChangeSection("devices");
    setPaneMode("device");
    setSelectedItemKey(item.key);
  };

  const collapsedDevicesSlot = !agentOnlyModeEnabled ? (
    <div className="ku-rail-mini-wrap">
      <div className="mx-2.5 my-1.5 w-[calc(100%-20px)]">
        <Separator />
      </div>
      <div className="ku-mini-dev-stack">
        {cloudNodesLoading && collapsedTotalDevices === 0 ? (
          <>
            <Skeleton className="size-[38px] rounded-[10px]" />
            <Skeleton className="size-[38px] rounded-[10px]" />
          </>
        ) : collapsedTotalDevices === 0 ? (
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                aria-label={t("mobile.addDeviceBtn")}
                className="ku-mini-dev-cell ku-mini-dev-empty"
                onClick={onOpenAddModal}
              >
                <Plus className="size-4 text-muted-foreground" />
              </button>
            </TooltipTrigger>
            <TooltipContent side="right" sideOffset={10}>
              {t("mobile.addDeviceBtn")}
            </TooltipContent>
          </Tooltip>
        ) : (
          <>
            {collapsedPinnedDevices.map((item) => {
              const isSelected =
                item.kind !== "bookmark" &&
                ((activeSection === "devices" &&
                  paneMode === "device" &&
                  selectedItem?.key === item.key) ||
                  isTerminalFocus(item));
              const isControlledSelf =
                item.kind === "connected" && Boolean(item.controlledBySelf);
              const marker = resolveWorkbenchItemMarker(item);
              const statusLabel = isControlledSelf
                ? t("proHome.statusOnline")
                : item.kind === "cloud" && item.hostDisabled
                ? t("proHome.statusNoHost")
                : item.online
                ? t("proHome.statusOnline")
                : t("proHome.statusOffline");
              const tipLabel = `${item.displayTitle} · ${statusLabel}`;
              const disabled = item.kind === "bookmark" && connecting;
              return (
                <Tooltip key={`mini-${item.key}`}>
                  <TooltipTrigger asChild>
                    <button
                      type="button"
                      disabled={disabled}
                      data-rail-mini-dev={item.deviceId}
                      aria-label={tipLabel}
                      aria-current={isSelected ? "true" : undefined}
                      className={`ku-mini-dev-cell${isSelected ? " is-selected" : ""}${
                        !item.online ? " is-offline" : ""
                      }`}
                      onClick={() => selectWorkbenchItemFromRail(item)}
                      onDoubleClick={() => {
                        if (item.kind !== "bookmark") {
                          handlePrimaryEnter(item, false, undefined, true);
                        }
                      }}
                      onContextMenu={(e) => {
                        e.preventDefault();
                        setMgrRemarkModal({
                          deviceId: item.deviceId,
                          rawTitle: item.rawTitle,
                          draft: item.remark ?? "",
                        });
                      }}
                    >
                      <DeviceGlyph marker={marker} size={18} />
                      {item.favorite && (
                        <span className="ku-mini-fav-dot" aria-hidden="true">
                          <Star className="size-2.5 fill-current" />
                        </span>
                      )}
                      <span
                        className={`ku-mini-status-dot ${
                          isControlledSelf
                            ? "controlled"
                            : item.online
                            ? "online"
                            : "offline"
                        }`}
                        aria-hidden="true"
                      />
                    </button>
                  </TooltipTrigger>
                  <TooltipContent side="right" sideOffset={10}>
                    {tipLabel}
                  </TooltipContent>
                </Tooltip>
              );
            })}
            <Popover open={railFlyoutOpen} onOpenChange={setRailFlyoutOpen}>
              <Tooltip>
                <TooltipTrigger asChild>
                  <PopoverTrigger asChild>
                    <button
                      type="button"
                      data-rail-flyout-trigger=""
                      aria-label={t("desk.openDeviceFlyout", {
                        count: collapsedTotalDevices,
                      })}
                      aria-expanded={railFlyoutOpen}
                      className={`ku-mini-dev-cell ku-mini-dev-more${
                        railFlyoutOpen ? " is-selected" : ""
                      }`}
                    >
                      <Search className="size-4" />
                      <span className="ku-rail-count-dot" aria-hidden="true">
                        {collapsedTotalDevices}
                      </span>
                    </button>
                  </PopoverTrigger>
                </TooltipTrigger>
                <TooltipContent side="right" sideOffset={10}>
                  {t("desk.openDeviceFlyout", { count: collapsedTotalDevices })}
                </TooltipContent>
              </Tooltip>
              <PopoverContent
                side="right"
                align="start"
                sideOffset={10}
                className="ku-dev-flyout w-64 p-2.5"
              >
                <div className="flex items-center justify-between gap-2 px-1 pb-1">
                  <span className="truncate text-xs font-semibold text-foreground">
                    {t("proHome.sectionMyDevices")} ({collapsedTotalDevices})
                  </span>
                  <div className="flex items-center gap-0.5">
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      title={t("mobile.addDeviceBtn")}
                      aria-label={t("mobile.addDeviceBtn")}
                      onClick={() => {
                        setRailFlyoutOpen(false);
                        onOpenAddModal();
                      }}
                    >
                      <Plus className="size-3.5" />
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="icon-xs"
                      aria-label={t("common.close")}
                      onClick={() => setRailFlyoutOpen(false)}
                    >
                      <X className="size-3.5" />
                    </Button>
                  </div>
                </div>
                <div className="relative">
                  <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
                  <Input
                    type="text"
                    role="searchbox"
                    className="h-8 bg-background pr-7 pl-8 text-xs md:text-xs"
                    value={searchQuery}
                    onChange={(e) => setSearchQuery(e.target.value)}
                    aria-label={t("proHome.sidebarSearch")}
                    placeholder={t("proHome.sidebarSearch")}
                  />
                  {searchQuery && (
                    <button
                      type="button"
                      aria-label={t("common.close")}
                      className="absolute top-1/2 right-1.5 inline-flex size-5 -translate-y-1/2 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                      onClick={() => setSearchQuery("")}
                    >
                      <X className="size-3" />
                    </button>
                  )}
                </div>
                <div className="kr-scroll mt-1.5 flex max-h-72 flex-col gap-0.5 overflow-y-auto pr-0.5">
                  {flyoutFilteredDevices.length === 0 ? (
                    <p
                      role="status"
                      className="px-2 py-4 text-center text-xs text-muted-foreground"
                    >
                      {t("desk.noMatches")}
                    </p>
                  ) : (
                    flyoutFilteredDevices.map((item) => {
                      const isSelected =
                        item.kind !== "bookmark" &&
                        ((activeSection === "devices" &&
                          paneMode === "device" &&
                          selectedItem?.key === item.key) ||
                          isTerminalFocus(item));
                      const marker = resolveWorkbenchItemMarker(item);
                      return (
                        <button
                          key={`flyout-${item.key}`}
                          type="button"
                          disabled={item.kind === "bookmark" && connecting}
                          aria-current={isSelected ? "true" : undefined}
                          className={`ku-flyout-dev-row${isSelected ? " is-selected" : ""}${
                            !item.online ? " opacity-75" : ""
                          }`}
                          onClick={() => selectWorkbenchItemFromRail(item)}
                          onDoubleClick={() => {
                            if (item.kind !== "bookmark") {
                              setRailFlyoutOpen(false);
                              handlePrimaryEnter(item, false, undefined, true);
                            }
                          }}
                        >
                          <DeviceBadge marker={marker} size={28} />
                          <span className="min-w-0 flex-1 text-left">
                            <span className="flex items-center gap-1 truncate text-xs font-medium text-foreground">
                              <span className="truncate">{item.displayTitle}</span>
                              {item.favorite && (
                                <span className="ku-fav-star shrink-0 text-[10px]" aria-hidden="true">★</span>
                              )}
                            </span>
                            <span className="flex items-center gap-1.5 truncate text-[11px] text-muted-foreground">
                              <span
                                className={`kr-pro-state-dot ${
                                  item.online ? "online" : "offline"
                                }`}
                              />
                              <span className="truncate">
                                {item.kind === "bookmark"
                                  ? item.addressLabel
                                  : item.online
                                  ? t("proHome.statusOnline")
                                  : t("proHome.statusOffline")}
                              </span>
                            </span>
                          </span>
                        </button>
                      );
                    })
                  )}
                </div>
              </PopoverContent>
            </Popover>
          </>
        )}
      </div>
    </div>
  ) : null;

  return (
    <div
      className="ku-workspace"
      data-rail-collapsed={railCollapsed ? "true" : undefined}
      data-wall-fullscreen={effectiveWallFullscreen ? "true" : undefined}
    >
      <input
        ref={apkPickerRef}
        type="file"
        accept=".apk,.apks"
        style={{ display: "none" }}
        onChange={(e) => {
          const f = e.target.files?.[0];
          e.target.value = "";
          if (f) void handlePickedApkFile(f);
        }}
      />
      <WorkspaceRail
        model={props}
        pane={paneMode}
        setPane={setPaneMode}
        userTitle={userTitle}
        collapsed={railCollapsed}
        wallFullscreen={effectiveWallFullscreen}
        collapsedDevicesSlot={collapsedDevicesSlot}
        onJumpToReceive={() => {
          onChangeSection("devices");
          setConnectionSide("receive");
          setPaneMode("assist");
        }}
      >
        {!agentOnlyModeEnabled && !(activeSection === "devices" && paneMode === "manager") && (sidebarItems.length > 0 || customGroups.length > 0 || unconnectedBookmarks.length > 0) && <>
          <div className="mx-4 my-1"><Separator /></div>
          <div className="relative mx-4 mt-4 mb-2">
            <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" />
            <Input type="text" role="searchbox" className="h-8 bg-background pl-8 text-[13px] md:text-[13px]" value={searchQuery}
              onChange={e => setSearchQuery(e.target.value)} aria-label={t("proHome.sidebarSearch")}
              placeholder={t("proHome.sidebarSearch")} />
          </div>
          {q && !filteredItems.length && !filteredBookmarkItems.length && <p role="status" className="px-5 py-3 text-sm text-muted-foreground">{t("desk.noMatches")}</p>}
          <div className="kr-pro-sidebar-list">
            {/* Group 1: My Devices */}
            <div className="kr-pro-sec">
              <div className="kr-pro-sec-header">
                <Button variant="ghost"
                  type="button"
                  className="kr-pro-sec-toggle"
                  aria-expanded={!collapsedSec.my}
                  onClick={() =>
                    setCollapsedSec((p) => ({ ...p, my: !p.my }))
                  }
                >
                  <ChevronRight className={`ku-sec-chevron size-3.5 shrink-0${collapsedSec.my ? "" : " is-open"}`} />
                  <span>
                    {t("proHome.sectionMyDevices")} ({sidebarGroupPartition.mySectionDeviceCount})
                  </span>
                </Button>
                <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                  <Button variant="ghost"
                    type="button"
                    className="kr-pro-sec-plus"
                    title={t("mobile.groupModalTitle")}
                    onClick={() => setGroupModalOpen(true)}
                  >
                    <GroupFolderIcon size={13} />
                  </Button>
                  <Button variant="ghost"
                    type="button"
                    className="kr-pro-sec-plus"
                    title={t("mobile.addDeviceBtn")}
                    onClick={onOpenAddModal}
                  >
                    <Plus className="size-3.5" />
                  </Button>
                </div>
              </div>

              <div
                className="ku-sec-accordion"
                data-open={!collapsedSec.my ? "true" : "false"}
                aria-hidden={collapsedSec.my || undefined}
                inert={collapsedSec.my || undefined}
              >
                <div className="ku-sec-accordion-inner">
                  {cloudNodesLoading &&
                    sidebarGroupPartition.mySectionDeviceCount === 0 && (
                      <div
                        style={{
                          padding: "10px 12px",
                          fontSize: 12,
                          color: "var(--text-secondary)",
                        }}
                      >
                        {t("drawer.loadingApps")}
                      </div>
                    )}

                  {sidebarGroupPartition.customGroupBuckets.map(({ group: grp, items: grpItems }) => {
                    const secKey = `custom_${grp.id}`;
                    return (
                      <div key={grp.id} className="mb-1 pl-2">
                        <Button variant="ghost"
                          type="button"
                          className="kr-pro-sec-toggle"
                          style={{ padding: "4px 6px", width: "100%" }}
                          aria-expanded={!collapsedSec[secKey]}
                          onClick={() => setCollapsedSec((p) => ({ ...p, [secKey]: !p[secKey] }))}
                        >
                          <ChevronRight className={`ku-sec-chevron size-3.5 shrink-0${collapsedSec[secKey] ? "" : " is-open"}`} />
                          <span className="truncate">
                            {grp.name} ({grpItems.length})
                          </span>
                        </Button>
                        <div
                          className="ku-sec-accordion"
                          data-open={!collapsedSec[secKey] ? "true" : "false"}
                          aria-hidden={collapsedSec[secKey] || undefined}
                          inert={collapsedSec[secKey] || undefined}
                        >
                          <div className="ku-sec-accordion-inner">
                            {renderSidebarSubgroups(grpItems, sidebarItemSortMeta, (item, isOffline) =>
                              item.kind === "bookmark"
                                ? renderBookmarkSidebarRow(item, `${grp.id}:`, 30, isOffline)
                                : renderMySidebarRow(item, `${grp.id}:`, 30, isOffline)
                            )}
                          </div>
                        </div>
                      </div>
                    );
                  })}

                  {sidebarGroupPartition.showUngroupedSubfolder ? (
                    <div className="mb-1 pl-2">
                      <Button variant="ghost"
                        type="button"
                        className="kr-pro-sec-toggle"
                        style={{ padding: "4px 6px", width: "100%" }}
                        aria-expanded={!collapsedSec.my_ungrouped}
                        onClick={() =>
                          setCollapsedSec((p) => ({ ...p, my_ungrouped: !p.my_ungrouped }))
                        }
                      >
                        <ChevronRight className={`ku-sec-chevron size-3.5 shrink-0${collapsedSec.my_ungrouped ? "" : " is-open"}`} />
                        <span className="truncate">
                          {t("proHome.subgroupUngrouped")} ({sidebarGroupPartition.ungroupedMyDevices.length})
                        </span>
                      </Button>
                      <div
                        className="ku-sec-accordion"
                        data-open={!collapsedSec.my_ungrouped ? "true" : "false"}
                        aria-hidden={collapsedSec.my_ungrouped || undefined}
                        inert={collapsedSec.my_ungrouped || undefined}
                      >
                        <div className="ku-sec-accordion-inner">
                          {renderSidebarSubgroups(
                            sidebarGroupPartition.ungroupedMyDevices,
                            sidebarItemSortMeta,
                            (item, isOffline) => renderMySidebarRow(item, "", 30, isOffline)
                          )}
                        </div>
                      </div>
                    </div>
                  ) : (
                    renderSidebarSubgroups(
                      sidebarGroupPartition.ungroupedMyDevices,
                      sidebarItemSortMeta,
                      (item, isOffline) => renderMySidebarRow(item, "", 32, isOffline)
                    )
                  )}
                </div>
              </div>
            </div>

            {/* Group 2: Virtual Devices (KuKuVM) */}
            {emulatorSupportEnabled && sidebarGroupPartition.ungroupedVmDevices.length > 0 && (
              <div className="kr-pro-sec">
                <div className="kr-pro-sec-header">
                  <Button variant="ghost"
                    type="button"
                    className="kr-pro-sec-toggle"
                    aria-expanded={!collapsedSec.vm}
                    onClick={() =>
                      setCollapsedSec((p) => ({ ...p, vm: !p.vm }))
                    }
                  >
                    <ChevronRight className={`ku-sec-chevron size-3.5 shrink-0${collapsedSec.vm ? "" : " is-open"}`} />
                    <span>
                      {t("proHome.sectionVmDevices")} ({sidebarGroupPartition.ungroupedVmDevices.length})
                    </span>
                  </Button>
                </div>

                <div
                  className="ku-sec-accordion"
                  data-open={!collapsedSec.vm ? "true" : "false"}
                  aria-hidden={collapsedSec.vm || undefined}
                  inert={collapsedSec.vm || undefined}
                >
                  <div className="ku-sec-accordion-inner">
                    {renderSidebarSubgroups(sidebarGroupPartition.ungroupedVmDevices, sidebarItemSortMeta, (item, isOffline) => {
                      const selected =
                        (activeSection === "devices" &&
                          paneMode === "device" &&
                          selectedItem?.key === item.key) ||
                        isTerminalFocus(item);
                      return (
                        <Button variant="ghost"
                          key={item.key}
                          type="button"
                          aria-current={selected ? "true" : undefined}
                          style={isOffline ? { opacity: 0.72 } : undefined}
                          className={`kr-pro-dev-cell${selected ? " selected" : ""}`}
                          onClick={() => {
                            onChangeSection("devices");
                            setPaneMode("device");
                            setSelectedItemKey(item.key);
                          }}
                          onContextMenu={(e) => {
                            e.preventDefault();
                            setMgrRemarkModal({
                              deviceId: item.deviceId,
                              rawTitle: item.rawTitle,
                              draft: item.remark ?? "",
                            });
                          }}
                          onDoubleClick={() => handlePrimaryEnter(item, false, undefined, true)}
                        >
                          <DeviceBadge marker="vm" size={32} />
                          <div className="kr-pro-dev-cell-meta">
                            <div className="kr-pro-dev-cell-name">{item.displayTitle}</div>
                            <div className="kr-pro-dev-cell-sub">
                              <span
                                className={`kr-pro-state-dot ${item.online ? "online" : "offline"}`}
                              />
                              <span>
                                {item.online
                                  ? t("proHome.statusOnline")
                                  : t("proHome.statusOffline")}
                              </span>
                              {(() => {
                                const vmTargets =
                                  item.kind === "connected" ? item.host.targets : item.node.targets;
                                if (vmTargets.length === 0) return null;
                                const runningVms = vmTargets.filter(
                                  (tg) => tg.status === "running" || tg.status === "online"
                                ).length;
                                return (
                                  <span style={{ opacity: 0.8 }}>
                                    · {item.online ? `${runningVms}/${vmTargets.length}` : vmTargets.length}
                                  </span>
                                );
                              })()}
                              {item.kind === "connected" && (() => {
                                const chip = resolveHostTransportSummary(t, item.host, {
                                  compact: true,
                                });
                                return (
                                  <span
                                    className={`kr-pro-transport-chip ${chip.tone}`}
                                    style={{ height: 16, fontSize: 10, padding: "0 5px", marginLeft: 4 }}
                                  >
                                    {chip.shortLabel}
                                  </span>
                                );
                              })()}
                            </div>
                          </div>
                        </Button>
                      );
                    })}
                  </div>
                </div>
              </div>
            )}

            {/* Group 3: Recent / Saved Bookmarks (Peer ID & direct saved hosts not in cloudNodes) */}
            {sidebarGroupPartition.ungroupedBookmarkItems.length > 0 && (
              <div className="kr-pro-sec">
                <div className="kr-pro-sec-header">
                  <Button variant="ghost"
                    type="button"
                    className="kr-pro-sec-toggle"
                    aria-expanded={!collapsedSec.saved}
                    onClick={() =>
                      setCollapsedSec((p) => ({ ...p, saved: !p.saved }))
                    }
                  >
                    <ChevronRight className={`ku-sec-chevron size-3.5 shrink-0${collapsedSec.saved ? "" : " is-open"}`} />
                    <span>
                      {t("hosts.recentSavedTitle")} ({sidebarGroupPartition.ungroupedBookmarkItems.length})
                    </span>
                  </Button>
                </div>

                <div
                  className="ku-sec-accordion"
                  data-open={!collapsedSec.saved ? "true" : "false"}
                  aria-hidden={collapsedSec.saved || undefined}
                  inert={collapsedSec.saved || undefined}
                >
                  <div className="ku-sec-accordion-inner">
                    {renderSidebarSubgroups(
                      sidebarGroupPartition.ungroupedBookmarkItems,
                      sidebarItemSortMeta,
                      (item, isOffline) => renderBookmarkSidebarRow(item, "", 32, isOffline)
                    )}
                  </div>
                </div>
              </div>
            )}

          </div>
        </>}
      </WorkspaceRail>
      <div className="ku-canvas">
        <WorkspaceHeader model={props} pane={paneMode}
          railCollapsed={railCollapsed}
          onToggleRail={toggleRailCollapsed}
          showAdd={!agentOnlyModeEnabled && activeSection === "devices" && paneMode === "device"}
          showRefresh={!agentOnlyModeEnabled && activeSection === "devices" && (paneMode === "device" || paneMode === "manager")} />
        <div className="kr-pro-split-body">
          {(activeSection === "settings" ||
            activeSection === "plugins" ||
            (!agentOnlyModeEnabled &&
              (activeSection === "wall" ||
                activeSection === "transfer" ||
                activeSection === "apps"))) &&
          transferSubView ? (
            transferSubView
          ) :
        <main className="kr-pro-content kr-scroll">
          {(() => {
            const macScreenGranted = Boolean(
              desktopPermissions?.screen_capture_granted ||
                agentHostStatus?.screen_capture_granted
            );
            const macInputGranted = Boolean(
              desktopPermissions?.input_control_granted ||
                agentHostStatus?.input_control_granted
            );
            if (
              desktopPermissions?.platform !== "macos" ||
              !desktopPermissions.supported ||
              (macScreenGranted && macInputGranted) ||
              macPermDismissed ||
              activeSection === "transfer" ||
              activeSection === "apps" ||
              activeSection === "terminal" ||
              (paneMode === "assist" && connectionSide === "receive")
            ) {
              return null;
            }
            const macPerm = desktopPermissions as typeof desktopPermissions & {
              macos_bundle_path?: string | null;
              macos_app_translocated?: boolean;
              macos_outside_applications?: boolean;
            };
            const macOutsideApps = Boolean(
              macPerm.macos_app_translocated || macPerm.macos_outside_applications
            );
            const titleKey =
              !macScreenGranted && !macInputGranted
                ? "macosPerm.homeBannerBothTitle"
                : !macScreenGranted
                ? "macosPerm.homeBannerScreenTitle"
                : "macosPerm.homeBannerA11yTitle";
            const descKey =
              !macScreenGranted && !macInputGranted
                ? "macosPerm.homeBannerBothDesc"
                : !macScreenGranted
                ? "macosPerm.homeBannerScreenDesc"
                : "macosPerm.homeBannerA11yDesc";
            return (
              <div
                role="alert"
                className="mx-6 mt-3 rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-3"
              >
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex min-w-0 flex-1 items-start gap-2.5">
                    <ShieldAlert className="mt-0.5 size-4 shrink-0 text-amber-500" />
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="text-[13px] font-semibold">
                        {t(macOutsideApps ? "macosPerm.outsideAppsWarnTitle" : titleKey)}
                      </div>
                      <p className="text-xs leading-relaxed text-muted-foreground">
                        {macOutsideApps
                          ? t("macosPerm.outsideAppsWarnDesc", {
                              path: macPerm.macos_bundle_path || "",
                            })
                          : t(descKey)}
                      </p>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    {!macInputGranted && onOpenA11yWizard && (
                      <Button type="button" size="sm" onClick={onOpenA11yWizard}>
                        {t("macosPerm.openA11yBtn")}
                      </Button>
                    )}
                    {!macScreenGranted && onRequestCapturePerm && (
                      <Button
                        type="button"
                        variant={macInputGranted ? "default" : "outline"}
                        size="sm"
                        onClick={onRequestCapturePerm}
                      >
                        {t("macosPerm.openScreenBtn")}
                      </Button>
                    )}
                    {onResetMacosTcc && (
                      <Button type="button" variant="outline" size="sm" onClick={onResetMacosTcc}>
                        {t("macosPerm.resetTccBtn")}
                      </Button>
                    )}
                    {onRelaunchApp && (
                      <Button type="button" variant="outline" size="sm" onClick={onRelaunchApp}>
                        {t("macosPerm.relaunchBtn")}
                      </Button>
                    )}
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={() => setMacPermDismissed(true)}
                    >
                      {t("macosPerm.laterBtn")}
                    </Button>
                  </div>
                </div>
              </div>
            );
          })()}
          {desktopPermissions?.platform === "windows" &&
            desktopPermissions.supported &&
            !desktopPermissions.is_elevated &&
            !desktopPermissions.service_bridge_ready &&
            Boolean(agentHostStatus?.listening) &&
            !winAdminBannerDismissed &&
            activeSection !== "transfer" &&
            activeSection !== "apps" &&
            activeSection !== "terminal" &&
            !(paneMode === "assist" && connectionSide === "receive") && (
              <div
                role="alert"
                className="mx-6 mt-3 rounded-xl border border-amber-500/40 bg-amber-500/10 px-4 py-3"
              >
                <div className="flex flex-wrap items-center justify-between gap-3">
                  <div className="flex min-w-0 flex-1 items-start gap-2.5">
                    <ShieldAlert className="mt-0.5 size-4 shrink-0 text-amber-500" />
                    <div className="min-w-0 flex-1 space-y-1">
                      <div className="text-[13px] font-semibold">{t("kuku.winAdminBannerTitle")}</div>
                      <p className="text-xs leading-relaxed text-muted-foreground">{t("kuku.winAdminBannerDesc")}</p>
                    </div>
                  </div>
                  <div className="flex flex-wrap items-center gap-2">
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => {
                        if (onRequestWindowsAdmin) onRequestWindowsAdmin();
                        else onOpenSettings("security");
                      }}
                    >
                      {t("kuku.winAdminBtn")}
                    </Button>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      onClick={() => setWinAdminBannerDismissed(true)}
                    >
                      {t("macosPerm.laterBtn")}
                    </Button>
                  </div>
                </div>
              </div>
            )}
          {agentOnlyModeEnabled ? (
            <div className="mx-auto flex w-full max-w-xl flex-col gap-5 px-6 py-12">
              {(agentHostStatus?.active_controllers?.length ?? 0) > 0 && (
                <div className="kr-pro-controlling-card" style={{ width: "100%" }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <span className="kr-pro-state-dot controlled" />
                      <span style={{ fontSize: 13.5, fontWeight: 700, color: "var(--text-strong)" }}>
                        {t("proHome.controllingBadge")} ·{" "}
                        {t("proHome.controllingCountDesc", {
                          count: agentHostStatus!.active_controllers!.length,
                        })}
                      </span>
                    </div>
                    <Button
                      variant="destructive"
                      size="sm"
                      type="button"
                      className="kr-btn danger"
                      style={{ height: 30, fontSize: 12 }}
                      onClick={onDisconnectAllControllers}
                    >
                      {t("proHome.controllingDisconnectAll")}
                    </Button>
                  </div>
                </div>
              )}

              <div
                style={{
                  borderRadius: 16,
                  padding: "28px 24px",
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 18,
                }}
              >
                <div style={{ display: "flex", alignItems: "flex-start", gap: 14 }}>
                  <div
                    style={{
                      width: 44,
                      height: 44,
                      borderRadius: 12,
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "center",
                      flexShrink: 0,
                      background: "rgba(245, 158, 11, 0.14)",
                      border: "1px solid rgba(245, 158, 11, 0.35)",
                      color: "#f59e0b",
                    }}
                  >
                    <Lock className="size-5" aria-hidden="true" />
                  </div>
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div style={{ fontSize: 17, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("kuku.agentOnlyHomeTitle")}
                    </div>
                    <p style={{ marginTop: 6, fontSize: 13, color: "var(--text-secondary)", lineHeight: 1.6 }}>
                      {t("kuku.agentOnlyHomeDesc")}
                    </p>
                  </div>
                </div>

                <div
                  style={{
                    borderRadius: 12,
                    padding: "14px 16px",
                    background: "var(--bg-surface, var(--bg-base))",
                    border: "1px solid var(--border-subtle)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                    fontSize: 12.5,
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                    <span style={{ fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("kuku.agentOnlyHomeLocalInfoTitle")}
                    </span>
                    <span className={`kr-badge ${agentHostStatus?.listening ? "online" : ""}`} style={{ fontSize: 11 }}>
                      {agentHostStatus?.listening
                        ? t("kuku.agentOnlyHomeHostingReady", { port: agentHostStatus.krp_port })
                        : t("kuku.agentOnlyHomeHostingPaused")}
                    </span>
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: "6px 14px", color: "var(--text-secondary)" }}>
                    <span>{agentHostStatus?.host_name || account?.display_name || "—"}</span>
                    {privateCloud?.peer_code && (
                      <span style={{ fontFamily: "ui-monospace, SFMono-Regular, monospace", color: "var(--text-strong)" }}>
                        {t("desk.peerId")}: {privateCloud.peer_code.replace(/(\d{3})(?=\d)/g, "$1 ")}
                      </span>
                    )}
                    {agentHostStatus?.dynamic_token_enabled && agentHostStatus?.dynamic_token && (
                      <span style={{ fontFamily: "ui-monospace, SFMono-Regular, monospace", color: "var(--accent-text)" }}>
                        {t("proHome.assistDynCodeLabel")}: {agentHostStatus.dynamic_token}
                      </span>
                    )}
                    {agentHostStatus?.has_custom_password && (
                      <span>· {t("kuku.agentOnlyHomePwdProtected")}</span>
                    )}
                  </div>
                </div>

                <div style={{ display: "flex", alignItems: "center", justifyContent: "flex-end", gap: 10, flexWrap: "wrap" }}>
                  {agentHostStatus?.supported && (
                    <Button
                      type="button"
                      variant={agentHostStatus.listening ? "outline" : "default"}
                      size="default"
                      onClick={() => props.onToggleLocalHosting(!agentHostStatus.listening)}
                    >
                      {agentHostStatus.listening
                        ? t("desk.stopReceiving")
                        : t("proHome.assistAllowBtn")}
                    </Button>
                  )}
                  <Button
                    type="button"
                    size="default"
                    variant={agentHostStatus?.supported && !agentHostStatus.listening ? "outline" : "default"}
                    onClick={() => {
                      if (onOpenSecuritySettings) {
                        onOpenSecuritySettings();
                      } else {
                        onOpenSettings("security");
                      }
                    }}
                  >
                    {t("kuku.agentOnlyHomeUnlockBtn")}
                  </Button>
                </div>
              </div>
            </div>
          ) : (activeSection === "transfer" ||
            activeSection === "apps" ||
            activeSection === "terminal") &&
          transferSubView ? (
            transferSubView
          ) : paneMode === "manager" ? (
            <WorkbenchDeviceManagerView
              layout={deviceLayout} setLayout={setDeviceLayout}
              t={t}
              items={filteredManagerItems}
              discoveredPeers={discovered}
              connecting={connecting}
              searchQuery={searchQuery} setSearchQuery={setSearchQuery} loading={cloudNodesLoading}
              nowMs={nowTickMs}
              customGroups={customGroups}
              isDeviceInGroup={isDeviceInGroup}
              onToggleDeviceInGroup={toggleDeviceInGroup}
              onSelectAndGoHome={(key) => {
                setSelectedItemKey(key);
                setPaneMode("device");
              }}
              onPrimaryEnter={(item) => {
                if (item.kind === "bookmark") {
                  connectSavedBookmark(item.bookmark);
                  return;
                }
                handlePrimaryEnter(item, false);
              }}
              onOpenTransfer={openDeviceTransfer}
              onOpenAddModal={onOpenAddModal}
              onOpenGroupModal={() => setGroupModalOpen(true)}
              onOpenBatchOta={() => setBatchOtaOpen(true)}
              onToggleFavorite={onToggleDeviceFavorite}
              onSetRemark={(deviceId, currentRemark, rawTitle) =>
                setMgrRemarkModal({ deviceId, rawTitle, draft: currentRemark })
              }
              onOpenPortMapping={onOpenPortMapping}
              portMappingActiveCountByDevice={portMappingActiveCountByDevice}
              onOpenFolderMapping={onOpenFolderMapping}
              folderMappingRuleCountByDevice={folderMappingRuleCountByDevice}
              canDeleteDevice={(item) => Boolean(resolveRemovableDevice(item))}
              onRequestDeleteDevice={(item) => {
                const target = resolveRemovableDevice(item);
                if (target) setDeleteConfirmTarget(target);
              }}
              wakingDeviceId={wakingDeviceId}
              onWakeDevice={(item) => {
                if (item.kind !== "cloud" || wakingDeviceId) return;
                const wolReady = isNodeWolConfigured(item.node);
                const macs = wolReady ? item.node.wol_macs ?? [] : [];
                if (!wolReady && !hasActiveDevicePowerWebhook(item.node.device_id)) {
                  onShowToast(t("hostWol.hostNotConfiguredToast"));
                  return;
                }
                setWakingDeviceId(item.deviceId);
                void dispatchWakeOnLanWithFeedback({
                  t,
                  deviceId: item.node.device_id,
                  macs,
                  broadcastAddrs: item.node.wol_broadcast_addrs ?? [],
                  onShowToast,
                  onWakeSuccess,
                })
                  .catch((e) => onShowToast(localizeRemoteError(e, t)))
                  .finally(() => setWakingDeviceId(null));
              }}
            />
          ) : paneMode === "toolbox" ? (
            <WorkbenchToolboxView
              t={t}
              selectedItem={selectedItem}
              hasSecondDisplay={hasWirelessSecondDisplayTarget}
              onOpenTerminal={() => {
                if (!selectedItem) return;
                if (selectedItem.kind === "connected") {
                  onOpenTerminalForTarget(selectedItem.host.host_id, selectedItem.target.id);
                } else if (selectedItem.online && !selectedItem.hostDisabled) {
                  onEnterCloudTarget(
                    selectedItem.node,
                    selectedItem.target?.id ?? "primary",
                    "terminal"
                  );
                }
              }}
              onOpenTransfer={() => openDeviceTransfer(selectedItem)}
              onOpenWall={() => onChangeSection("wall")}
              onOpenPlugins={() => onChangeSection("plugins")}
              onOpenSecondDisplay={() => onOpenWirelessSecondDisplay?.(selectedItem?.deviceId)}
              onInstallApk={() => void handleInstallApkQuick()}
              onOpenSettings={() => onOpenSettings("security")}
              onOpenPortMapping={onOpenPortMapping}
              portMappingTotalActiveCount={portMappingTotalActiveCount}
              portMappingActiveCountByDevice={portMappingActiveCountByDevice}
              onOpenFolderMapping={onOpenFolderMapping}
              folderMappingRuleCountByDevice={folderMappingRuleCountByDevice}
            />
          ) : paneMode === "assist" ? (
            <ConnectionPanel model={props} peers={unconnectedDiscovered} form={connectForm}
              onOpenTransfer={openNearbyTransfer}
              side={connectionSide} changeSide={setConnectionSide} editRemark={setMgrRemarkModal} />
          ) : selectedItem ? (
            /* KuKu Pro Selected Device Detail Page (`NowDevice`: Wallpaper + Hero Card + Toolbar + Quick Launch + Controlling Card) */
            (() => {
              const thumbUrl =
                selectedItem.kind === "connected" &&
                shouldShowDesktopThumbnail(selectedItem.host.host_id, hostSessionScopes)
                  ? thumbnails[`${selectedItem.host.host_id}:${selectedItem.target.id}`]
                  : undefined;
              const resTuple =
                selectedItem.kind === "connected"
                  ? selectedItem.target.resolution
                  : selectedItem.target?.resolution ?? [1920, 1080];
              const fpsVal =
                selectedItem.kind === "connected"
                  ? selectedItem.target.refresh_rate
                  : selectedItem.target?.refresh_rate ?? 60;
              const osLabel =
                selectedItem.kind === "connected"
                  ? selectedItem.host.host_platform
                  : selectedItem.node.os_platform;
              const isVm = selectedItem.platformKind === "vm";
              const isDesktop =
                selectedItem.platformKind === "windows" ||
                selectedItem.platformKind === "macos" ||
                selectedItem.platformKind === "linux";
              const onWall =
                selectedItem.kind === "connected"
                  ? isDeviceOnScreenWall(
                      wallPinnedItems,
                      selectedItem.host.host_id,
                      selectedItem.target.id
                    )
                  : isDeviceOnScreenWall(
                      wallPinnedItems,
                      selectedItem.node.device_id,
                      selectedItem.target?.id ?? "primary"
                    );

              const toggleSelectedWallPin = () => {
                if (selectedItem.kind === "connected") {
                  onToggleWallPin({
                    hostId: selectedItem.host.host_id,
                    targetId: selectedItem.target.id,
                    label: selectedItem.displayTitle,
                    platform: selectedItem.host.host_platform,
                    nodeKind: selectedItem.target.capabilities.node_kind,
                    savedAddr: selectedItem.host.addr || null,
                  });
                } else {
                  onToggleWallPin({
                    hostId: selectedItem.node.device_id,
                    targetId: selectedItem.target?.id ?? "primary",
                    label: selectedItem.displayTitle,
                    platform: selectedItem.node.os_platform,
                    nodeKind: selectedItem.node.node_kind,
                    savedAddr: selectedItem.node.lan_addrs[0]
                      ? `${selectedItem.node.lan_addrs[0]}:${selectedItem.node.krp_port}`
                      : null,
                  });
                }
              };

              const selectedManualCustomEndpoint =
                selectedItem.kind === "cloud" && !selectedItem.online && !selectedItem.hostDisabled
                  ? resolveCustomDirectEndpoint(selectedItem.deviceId)
                  : null;
              const selectedCachedLanOrOverlayAddr =
                selectedItem.kind === "cloud" &&
                !selectedItem.online &&
                !selectedItem.hostDisabled &&
                !selectedManualCustomEndpoint
                  ? findCachedDirectLanOrOverlayAddr(selectedItem.node.lan_addrs)
                  : null;
              const selectedOfflineDirectAddr =
                selectedManualCustomEndpoint?.addr ?? selectedCachedLanOrOverlayAddr;

              if (themePrefs.homeLayout !== "classic") {
                return (
                  <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
                    {(agentHostStatus?.active_controllers?.length ?? 0) > 0 && (
                      <div
                        style={{
                          padding: "0 24px 20px",
                          width: "100%",
                          maxWidth: 1340,
                          margin: "0 auto",
                        }}
                      >
                        <div className="kr-pro-controlling-card" style={{ width: "100%" }}>
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                              <span className="kr-pro-state-dot controlled" />
                              <span style={{ fontSize: 13.5, fontWeight: 700, color: "var(--text-strong)" }}>
                                {t("proHome.controllingBadge")} ·{" "}
                                {t("proHome.controllingCountDesc", {
                                  count: agentHostStatus!.active_controllers!.length,
                                })}
                              </span>
                              {(() => {
                                const primaryCtrl = agentHostStatus!.active_controllers![0];
                                if (!primaryCtrl) return null;
                                const chip = resolveIncomingControllerTransport(t, primaryCtrl);
                                return (
                                  <span className={`kr-pro-transport-chip ${chip.tone}`}>
                                    {chip.label}
                                  </span>
                                );
                              })()}
                            </div>
                            <Button variant="destructive" size="sm"
                              type="button"
                              className="kr-btn danger"
                              style={{ height: 30, fontSize: 12 }}
                              onClick={onDisconnectAllControllers}
                            >
                              {t("proHome.controllingDisconnectAll")}
                            </Button>
                          </div>
                        </div>
                      </div>
                    )}
                    <BentoDeviceHomeView
                      t={t}
                      language={language}
                      displayVersion={displayVersion}
                      selectedItem={selectedItem}
                      allItems={sidebarItems}
                      deviceMetaMap={deviceMetaMap}
                      thumbnails={thumbnails}
                      hostSessionScopes={hostSessionScopes}
                      effectiveSelfHostedRelayId={effectiveSelfHostedRelayId}
                      selectedOfficialNodeId={selectedOfficialNodeId}
                      onWall={onWall}
                      connecting={connecting}
                      nowMs={nowTickMs}
                      remoteApps={remoteApps}
                      loadingApps={loadingApps}
                      apkInstalling={apkInstalling}
                      onSelectDevice={(key) => setSelectedItemKey(key)}
                      onSelectVmTarget={handleSelectVmTarget}
                      onJumpToDeviceManager={() => setPaneMode("manager")}
                      onPrimaryEnter={(item, viewOnly, preferredTarget) =>
                        handlePrimaryEnter(item, viewOnly, preferredTarget)
                      }
                      customDirectAddr={selectedOfflineDirectAddr}
                      onForceDirectConnect={(addr) => {
                        if (
                          selectedItem.kind === "cloud" &&
                          !selectedItem.online &&
                          !selectedItem.hostDisabled &&
                          !selectedManualCustomEndpoint
                        ) {
                          handlePrimaryEnter(selectedItem, false);
                          return;
                        }
                        const bm = bookmarksById.get(selectedItem.deviceId);
                        onConnectAddr(
                          selectedItem.displayTitle || selectedItem.rawTitle,
                          addr,
                          Boolean(bm?.security_pin?.trim()),
                          bm?.security_pin ?? null
                        );
                      }}
                      onEnterDisplayTarget={(item, disp, viewOnly) => {
                        const vo = viewOnly ?? false;
                        if (item.kind === "connected") {
                          if (disp.capabilities.node_kind === "linux_server") {
                            onOpenTerminalForTarget(item.host.host_id, disp.id);
                            return;
                          }
                          onEnterVmControl(item.host.host_id, disp, vo);
                        } else if (item.online && !item.hostDisabled) {
                          if (item.node.node_kind === "linux_server") {
                            onEnterCloudTarget(item.node, disp.id, "terminal", false);
                            return;
                          }
                          onEnterCloudTarget(item.node, disp.id, "window", vo);
                        }
                      }}
                      onToggleWallPin={toggleSelectedWallPin}
                      onOpenTransfer={openDeviceTransfer}
                      onOpenTerminal={(item) => {
                        if (item.kind === "connected") {
                          onOpenTerminalForTarget(item.host.host_id, item.target.id);
                        } else if (item.online && !item.hostDisabled) {
                          onEnterCloudTarget(
                            item.node,
                            item.target?.id ?? "primary",
                            "terminal"
                          );
                        }
                      }}
                      onRefreshDevice={(item) => {
                        if (item.kind === "connected") {
                          onRefreshHostTargets(item.host.host_id);
                        } else {
                          onRefreshSync();
                        }
                      }}
                      onDisconnectHost={onDisconnectHost}
                      onHostPowerActionSent={onHostPowerActionSent}
                      onControlTarget={onControlTarget}
                      onInstallApkQuick={() => void handleInstallApkQuick()}
                      onLaunchAndroidApp={(hostId, target, pkg) => {
                        void remoteApi
                          .launchRemoteApp(hostId, target.id, pkg, true, null)
                          .then(() => onEnterVmControl(hostId, target, false))
                          .catch((e) => onShowToast(String(e)));
                      }}
                      onOpenWirelessSecondDisplay={onOpenWirelessSecondDisplay}
                      onOpenPortMapping={onOpenPortMapping}
                      portMappingActiveCountByDevice={portMappingActiveCountByDevice}
                      onOpenFolderMapping={onOpenFolderMapping}
                      folderMappingRuleCountByDevice={folderMappingRuleCountByDevice}
                      onSetDeviceRemark={onSetDeviceRemark}
                      onRenameMeshDevice={onRenameMeshDevice}
                      onToggleDeviceFavorite={onToggleDeviceFavorite}
                      onOpenChangelogModal={() => {
                        if (onOpenChangelog) {
                          onOpenChangelog();
                        } else {
                          onOpenFeedback();
                        }
                      }}
                      onOpenFaqFeedbackModal={onOpenFeedback}
                      onShowToast={onShowToast}
                      onStartControlWithRecording={
                        onStartControlWithRecording
                          ? (item, preferredTarget) => {
                              if (item.kind === "connected") {
                                onStartControlWithRecording(
                                  item.host.host_id,
                                  preferredTarget ?? item.target
                                );
                              } else {
                                handlePrimaryEnter(item, false, preferredTarget);
                              }
                            }
                          : undefined
                      }
                      canDeleteDevice={(item) => Boolean(resolveRemovableDevice(item))}
                      onRequestDeleteDevice={(item) => {
                        const target = resolveRemovableDevice(item);
                        if (target) setDeleteConfirmTarget(target);
                      }}
                      matchedCloudNode={
                        selectedItem.kind === "connected"
                          ? cloudNodeMap.get(selectedItem.host.host_id) ?? null
                          : selectedItem.node
                      }
                      bookmarks={bookmarks}
                      discoveredPeers={discovered}
                      onWakeSuccess={onWakeSuccess}
                      onReconnectWithRouteMode={onReconnectWithRouteMode}
                      onReconnectWithEndpoint={onReconnectWithEndpoint}
                      onUpdateHostEndpoints={onUpdateHostEndpoints}
                    />

                  </div>
                );
              }

              return (
                <div className="kr-pro-nowdevice ku-classic">
                  {/* Wallpaper Surface + Hero Device Card (`NowDeviceDesktopView`) */}
                  <div className="kr-pro-wallpaper-stage">
                    {thumbUrl && (
                      <div className="kr-pro-wallpaper-bg" aria-hidden="true">
                        <img
                          src={thumbUrl}
                          alt=""
                          aria-hidden="true"
                          className="kr-pro-wallpaper-blur"
                        />
                      </div>
                    )}
                    <div className="kr-pro-hero-card">
                      <div style={{ display: "flex", alignItems: "center", gap: 14, minWidth: 0 }}>
                        <DeviceBadge marker={markerForDevice(selectedItem)} size={44} />
                        <div style={{ minWidth: 0 }}>
                          <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                            <span className="kr-pro-hero-title">{selectedItem.displayTitle}</span>
                            {selectedItem.remark && selectedItem.remark !== selectedItem.rawTitle && (
                              <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                                ({selectedItem.rawTitle})
                              </span>
                            )}
                            <Button variant="outline" size="sm"
                              type="button"
                              className="ku-classic-aux"
                              title={t("bento.remarkModalTitle")}
                              aria-label={t("bento.remarkBtn")}
                              style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11.5, gap: 4 }}
                              onClick={() =>
                                setMgrRemarkModal({
                                  deviceId: selectedItem.deviceId,
                                  rawTitle: selectedItem.rawTitle,
                                  draft: selectedItem.remark ?? "",
                                })
                              }
                            >
                              <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                                <path d="M12 20h9" />
                                <path d="M16.5 3.5a2.121 2.121 0 0 1 3 3L7 19l-4 1 1-4L16.5 3.5z" />
                              </svg>
                              <span>{t("bento.remarkBtn")}</span>
                            </Button>
                            <span
                              className={`kr-pro-hero-pill ${
                                selectedItem.online ? "online" : "offline"
                              }`}
                            >
                              {selectedItem.online
                                ? t("proHome.statusOnline")
                                : t("proHome.statusOffline")}
                            </span>
                          </div>
                          <div className="kr-pro-hero-specs">
                            <span>{osLabel}</span>
                            <span>·</span>
                            <span>
                              {resTuple[0]}×{resTuple[1]} · {fpsVal}Hz
                            </span>
                            {selectedItem.kind === "connected" && (() => {
                              const chip = resolveHostTransportSummary(t, selectedItem.host, {
                                compact: false,
                                includeRtt: true,
                              });
                              return (
                                <>
                                  <span>·</span>
                                  <span className={`kr-pro-transport-chip ${chip.tone}`}>
                                    {chip.label}
                                  </span>
                                </>
                              );
                            })()}
                          </div>
                        </div>
                      </div>

                      <div style={{ display: "flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
                        {(() => {
                          const isClassicSelectedVmStopped =
                            isVm &&
                            selectedItem.kind === "connected" &&
                            selectedItem.target.status !== "running" &&
                            selectedItem.target.status !== "online";
                          return (
                            <Button variant="default" size="sm"
                              type="button"
                              className="ku-classic-primary"
                              style={{ height: 38, padding: "0 20px", fontSize: 13.5 }}
                              disabled={
                                (!selectedItem.online && !selectedOfflineDirectAddr) ||
                                (selectedItem.kind === "cloud" && selectedItem.hostDisabled) ||
                                connecting
                              }
                              title={
                                !selectedItem.online && !isVm && selectedOfflineDirectAddr
                                  ? t("proHome.forceDirectConnectHint", {
                                      addr: selectedOfflineDirectAddr,
                                    })
                                  : undefined
                              }
                              onClick={() => handlePrimaryEnter(selectedItem, false)}
                            >
                              {isClassicSelectedVmStopped
                                ? t("proHome.bootVmBtn")
                                : !selectedItem.online && selectedOfflineDirectAddr
                                ? t("proHome.forceDirectConnectBtn")
                                : (selectedItem.kind === "connected" &&
                                    (selectedItem.target.capabilities.node_kind === "linux_server" ||
                                      selectedItem.target.resolution[0] === 0)) ||
                                  (selectedItem.kind === "cloud" &&
                                    selectedItem.node.node_kind === "linux_server")
                                ? t("terminal.enterTerminalBtn")
                                : isDesktop
                                ? t("proHome.enterDesktopBtn")
                                : t("proHome.enterPhoneBtn")}
                            </Button>
                          );
                        })()}
                      </div>
                    </div>

                    {/* Horizontal Tool Bar (`NowDeviceToolBarView`) */}
                    <div className="kr-pro-device-toolbar">
                      {isDesktop &&
                        (selectedItem.kind === "connected"
                          ? isDesktopTargetSecondDisplayEligible(selectedItem.target)
                          : isMeshNodeSecondDisplayEligible(selectedItem.node)) &&
                        onOpenWirelessSecondDisplay && (
                          <Button
                            type="button"
                            variant="ghost"
                            size="sm"
                            className="kr-pro-tool-btn"
                            disabled={
                              !selectedItem.online ||
                              (selectedItem.kind === "cloud" && selectedItem.hostDisabled)
                            }
                            onClick={() => onOpenWirelessSecondDisplay(selectedItem.deviceId)}
                          >
                            <MonitorUp className="size-3.5" />
                            <span>{t("secondDisplay.shortBtn")}</span>
                          </Button>
                        )}
                      <Button
                        variant="ghost"
                        size="xs"
                        type="button"
                        disabled={
                          connecting || !selectedItem.online ||
                          (selectedItem.kind === "cloud" && selectedItem.hostDisabled)
                        }
                        className="kr-pro-tool-btn"
                        onClick={() => openDeviceTransfer(selectedItem)}
                      >
                        <FolderOpen className="size-4 shrink-0" aria-hidden="true" />
                        <span>{t("proHome.toolFileTransfer")}</span>
                      </Button>
                      <PluginActionSlot
                        slot="device.toolbar"
                        variant="pro-toolbar"
                        ctx={{
                          t,
                          deviceId: selectedItem.deviceId,
                          deviceName: selectedItem.displayTitle,
                          online: selectedItem.online,
                          connected: selectedItem.kind === "connected",
                          connecting,
                          isDesktop,
                          isAndroidOrVm: selectedAndroidCapable,
                          hostDisabled:
                            selectedItem.kind === "cloud" && selectedItem.hostDisabled,
                          supportsTerminal:
                            selectedItem.kind === "connected" &&
                            Boolean(selectedItem.target.capabilities.terminal),
                          supportsSecondDisplay:
                            selectedItem.kind === "connected"
                              ? isDesktopTargetSecondDisplayEligible(selectedItem.target)
                              : isMeshNodeSecondDisplayEligible(selectedItem.node),
                          apkInstalling,
                          onWall,
                          portMappingCount:
                            portMappingActiveCountByDevice?.[selectedItem.deviceId] ?? 0,
                          portMappingTotalCount: portMappingTotalActiveCount,
                          sshFallbackEnabled: Boolean(
                            sshFallbackByDevice?.[selectedItem.deviceId]?.enabled
                          ),
                          onOpenTerminal: () => {
                            if (selectedItem.kind === "connected") {
                              onOpenTerminalForTarget(
                                selectedItem.host.host_id,
                                selectedItem.target.id
                              );
                            } else if (selectedItem.online && !selectedItem.hostDisabled) {
                              onEnterCloudTarget(
                                selectedItem.node,
                                selectedItem.target?.id ?? "primary",
                                "terminal"
                              );
                            }
                          },
                          onOpenSshFallbackTerminal: onOpenSshFallbackTerminal
                            ? () =>
                                onOpenSshFallbackTerminal({
                                  deviceId: selectedItem.deviceId,
                                  displayName: selectedItem.displayTitle,
                                  osPlatform: osLabel,
                                })
                            : undefined,
                          onOpenSshFallbackConfig: onOpenSshFallbackConfig
                            ? () =>
                                onOpenSshFallbackConfig({
                                  deviceId: selectedItem.deviceId,
                                  displayName: selectedItem.displayTitle,
                                  defaultHostHint:
                                    selectedItem.kind === "connected"
                                      ? selectedItem.host.addr
                                      : selectedItem.node.lan_addrs?.[0] ||
                                        selectedItem.node.wan_addrs?.[0] ||
                                        "",
                                })
                            : undefined,
                          onOpenSecondDisplay: onOpenWirelessSecondDisplay
                            ? () =>
                                onOpenWirelessSecondDisplay(
                                  selectedItem.kind === "connected"
                                    ? selectedItem.host.host_id
                                    : selectedItem.node.device_id
                                )
                            : undefined,
                          onOpenPortMapping: onOpenPortMapping
                            ? () =>
                                onOpenPortMapping(selectedItem.deviceId, {
                                  autoConnectIfOnline: true,
                                })
                            : undefined,
                          onOpenTransfer: () => openDeviceTransfer(selectedItem),
                          onToggleWallPin: toggleSelectedWallPin,
                          onInstallApk: () => void handleInstallApkQuick(),
                        }}
                      />

                      <Button variant="ghost" size="xs"
                        type="button"
                        className="kr-pro-tool-btn"
                        disabled={
                          !selectedItem.online ||
                          (selectedItem.kind === "cloud" && selectedItem.hostDisabled)
                        }
                        onClick={() => handlePrimaryEnter(selectedItem, true)}
                      >
                        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.85" strokeLinecap="round" strokeLinejoin="round">
                          <path d="M1 12s4-7 11-7 11 7 11 7-4 7-11 7-11-7-11-7z" />
                          <circle cx="12" cy="12" r="3" />
                        </svg>
                        <span>{t("proHome.toolViewMode")}</span>
                      </Button>

                      {isVm &&
                        selectedItem.kind === "connected" &&
                        selectedItem.target.capabilities.android?.supports_vm_lifecycle && (() => {
                          const isClassicVmRunning =
                            selectedItem.target.status === "running" ||
                            selectedItem.target.status === "online";
                          return (
                            <Button variant="ghost" size="xs"
                              type="button"
                              className="kr-pro-tool-btn"
                              onClick={() =>
                                onControlTarget(
                                  selectedItem.host.host_id,
                                  selectedItem.target.id,
                                  isClassicVmRunning ? "stop" : "start"
                                )
                              }
                            >
                              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.85" strokeLinecap="round" strokeLinejoin="round">
                                <path d="M18.36 6.64a9 9 0 1 1-12.73 0" />
                                <line x1="12" y1="2" x2="12" y2="12" />
                              </svg>
                              <span>
                                {isClassicVmRunning
                                  ? t("proHome.stopVmBtn")
                                  : t("proHome.bootVmBtn")}
                              </span>
                            </Button>
                          );
                        })()}

                      <Button variant="ghost" size="xs"
                        type="button"
                        className="kr-pro-tool-btn"
                        onClick={() => {
                          if (selectedItem.kind === "connected") {
                            onRefreshHostTargets(selectedItem.host.host_id);
                          } else {
                            onRefreshSync();
                          }
                        }}
                      >
                        <svg width="15" height="15" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                          <path d="M21 12a9 9 0 1 1-2.64-6.36" />
                          <polyline points="21 3 21 9 15 9" />
                        </svg>
                        <span>{t("proHome.toolRefresh")}</span>
                      </Button>

                      {(() => {
                        const removableSelected = resolveRemovableDevice(selectedItem);
                        if (
                          selectedItem.kind !== "connected" &&
                          !removableSelected &&
                          !onUpdateHostEndpoints
                        ) {
                          return null;
                        }
                        return (
                          <div ref={moreMenuRef} style={{ position: "relative", zIndex: 32 }}>
                            <Button variant="ghost" size="xs"
                              type="button"
                              className={`kr-pro-tool-btn${moreMenuOpen ? " selected" : ""}`}
                              aria-expanded={moreMenuOpen}
                              onClick={() => setMoreMenuOpen((v) => !v)}
                            >
                              <span>⋯ {t("proHome.toolMore")}</span>
                            </Button>

                            {moreMenuOpen && (
                              <div
                                className="kr-pro-dropdown"
                                style={{ right: 0, top: 40, minWidth: 176, zIndex: 50 }}
                              >
                                {onUpdateHostEndpoints && (
                                  <Button variant="ghost" size="xs"
                                    type="button"
                                    className="kr-pro-dropdown-item"
                                    onClick={() => {
                                      setMoreMenuOpen(false);
                                      setMgrRemarkModal({
                                        deviceId: selectedItem.deviceId,
                                        rawTitle: selectedItem.rawTitle,
                                        draft: selectedItem.remark ?? "",
                                      });
                                    }}
                                  >
                                    {t("hosts.endpointsManageBtn")}
                                  </Button>
                                )}
                                {selectedItem.kind === "connected" && (
                                  <>
                                    <Button variant="ghost" size="xs"
                                      type="button"
                                      className="kr-pro-dropdown-item"
                                      onClick={() => {
                                        setMoreMenuOpen(false);
                                        handlePrimaryEnter(selectedItem, false);
                                      }}
                                    >
                                      {t("proHome.moreEnterDesktop")}
                                    </Button>
                                    <Button variant="destructive" size="xs"
                                      type="button"
                                      className="kr-pro-dropdown-item danger"
                                      onClick={() => {
                                        setMoreMenuOpen(false);
                                        onDisconnectHost(selectedItem.host.host_id);
                                      }}
                                    >
                                      {t("proHome.moreDisconnect")}
                                    </Button>
                                  </>
                                )}
                                {removableSelected && (
                                  <Button variant="destructive" size="xs"
                                    type="button"
                                    className="kr-pro-dropdown-item danger"
                                    onClick={() => {
                                      setMoreMenuOpen(false);
                                      setDeleteConfirmTarget(removableSelected);
                                    }}
                                  >
                                    {t("hosts.deleteDeviceBtn")}
                                  </Button>
                                )}
                              </div>
                            )}
                          </div>
                        );
                      })()}
                    </div>
                  </div>

                  {/* Quick Launch Section (`NowDeviceAppListView`) */}
                  <div className="kr-pro-section-block">
                    <div className="kr-pro-section-head">
                      <span>
                        {selectedAndroidCapable
                          ? t("proHome.quickLaunchTitle")
                          : t("proHome.quickLaunchDisplaysTitle")}
                      </span>
                      {selectedAndroidCapable && selectedItem.kind === "connected" && (
                        <div style={{ display: "flex", gap: 8 }}>
                          <Button variant="outline" size="sm"
                            type="button"
                            className="ku-classic-aux"
                            style={{ height: 28, fontSize: 12 }}
                            disabled={loadingApps}
                            onClick={() => {
                              setLoadingApps(true);
                              void remoteApi
                                .listRemoteApps(
                                  selectedItem.host.host_id,
                                  selectedItem.target.id
                                )
                                .then((l) => setRemoteApps(l.slice(0, 16)))
                                .finally(() => setLoadingApps(false));
                            }}
                          >
                            {t("proHome.quickLaunchRefresh")}
                          </Button>
                          <Button variant="outline" size="sm"
                            type="button"
                            className="ku-classic-aux"
                            style={{ height: 28, fontSize: 12 }}
                            disabled={apkInstalling}
                            onClick={() => void handleInstallApkQuick()}
                          >
                            + {t("proHome.quickLaunchAddApk")}
                          </Button>
                        </div>
                      )}
                    </div>

                    {isVm && (() => {
                      const vmList =
                        selectedItem.kind === "connected"
                          ? selectedItem.host.targets
                          : selectedItem.node.targets;
                      if (vmList.length <= 1) return null;
                      const hostId =
                        selectedItem.kind === "connected"
                          ? selectedItem.host.host_id
                          : selectedItem.node.device_id;
                      const activeTid = selectedItem.target?.id ?? vmList[0]?.id;
                      return (
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 8, marginBottom: 12 }}>
                          {vmList.map((vm) => {
                            const vmOn = vm.status === "running" || vm.status === "online";
                            const active = vm.id === activeTid;
                            return (
                              <Button
                                key={vm.id}
                                type="button"
                                variant={active ? "default" : "outline"}
                                size="sm"
                                style={{ height: 30, fontSize: 12, gap: 6 }}
                                onClick={() => handleSelectVmTarget(hostId, vm.id)}
                              >
                                <span className={`kr-pro-state-dot ${vmOn ? "online" : "offline"}`} />
                                <span>{vm.name}</span>
                              </Button>
                            );
                          })}
                        </div>
                      );
                    })()}

                    {selectedAndroidCapable ? (
                      selectedItem.kind === "connected" && remoteApps.length > 0 ? (
                        <div className="kr-pro-app-grid">
                          {remoteApps.map((app) => (
                            <Button type="button" variant="outline"
                              key={app.package_name}
                              className="kr-pro-app-tile"
                              onClick={() => {
                                void remoteApi
                                  .launchRemoteApp(
                                    selectedItem.host.host_id,
                                    selectedItem.target.id,
                                    app.package_name,
                                    true,
                                    null
                                  )
                                  .then(() =>
                                    onEnterVmControl(
                                      selectedItem.host.host_id,
                                      selectedItem.target,
                                      false
                                    )
                                  )
                                  .catch((e) => onShowToast(String(e)));
                              }}
                            >
                              {app.icon_data_url ? (
                                <img
                                  src={app.icon_data_url}
                                  alt={app.label}
                                  style={{ width: 38, height: 38, borderRadius: 9 }}
                                />
                              ) : selectedItem.platformKind === "vm" ? (
                                <KukuVmLogo size={38} />
                              ) : (
                                <KukuLogo size={38} />
                              )}
                              <span className="kr-pro-app-name">{app.label}</span>
                            </Button>
                          ))}
                          <Button variant="ghost" size="xs"
                            type="button"
                            className="kr-pro-app-tile add"
                            onClick={() => void handleInstallApkQuick()}
                          >
                            <span style={{ fontSize: 22, lineHeight: 1 }}>+</span>
                            <span className="kr-pro-app-name">
                              {t("proHome.quickLaunchAddApk")}
                            </span>
                          </Button>
                        </div>
                      ) : (
                        <div className="kr-pro-empty-inline">
                          {loadingApps ? t("drawer.loadingApps") : t("proHome.quickLaunchEmpty")}
                        </div>
                      )
                    ) : (
                      /* Desktop Displays Grid (`显示屏 1`, `显示屏 2`, etc.) */
                      <div className="kr-pro-display-grid">
                        {(selectedItem.kind === "connected"
                          ? selectedItem.host.targets
                          : selectedItem.node.targets.length > 0
                          ? selectedItem.node.targets
                          : ([
                              {
                                id: "display-0",
                                name: selectedItem.displayTitle,
                                status: selectedItem.online ? "online" : "stopped",
                                resolution: [1920, 1080] as [number, number],
                                refresh_rate: 60,
                                android_api: null,
                                capabilities: {
                                  node_kind: "windows_desktop",
                                  media: {
                                    codecs: ["h264"],
                                    supports_yuv444: false,
                                    supports_audio_capture: false,
                                    max_refresh_rate: 60,
                                  },
                                  input: {
                                    multitouch_slots: 0,
                                    hid_keyboard: true,
                                    gamepad: true,
                                    relative_mouse: true,
                                    cursor_shape_sync: true,
                                  },
                                  transfer: {
                                    clipboard_sync: true,
                                    chunked_file_transfer: true,
                                  },
                                  android: null,
                                  desktop: null,
                                },
                              },
                            ] as RemoteTargetSummary[])
                        ).map((disp, idx) => (
                          <Button type="button" variant="outline"
                            key={disp.id}
                            className="kr-pro-display-card"
                            disabled={selectedItem.kind !== "connected" && (!selectedItem.online || selectedItem.hostDisabled)}
                            onClick={() => {
                              if (selectedItem.kind === "connected") {
                                onEnterVmControl(selectedItem.host.host_id, disp, false);
                              } else if (selectedItem.online && !selectedItem.hostDisabled) {
                                onEnterCloudTarget(selectedItem.node, disp.id, "window", false);
                              }
                            }}
                          >
                            <DeviceBadge marker={markerForDevice(selectedItem)} size={34} />
                            <div style={{ flex: 1, minWidth: 0 }}>
                              <div style={{ fontSize: 13, fontWeight: 600, color: "var(--text-strong)" }}>
                                {disp.id === "desktop-all"
                                  ? `${t("stage.allDisplaysTab")} · ${selectedItem.displayTitle}`
                                  : t("stage.proDisplayTabLabel", {
                                      index: idx + 1,
                                      host: selectedItem.displayTitle,
                                    })}
                              </div>
                              <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                                {disp.resolution[0]}×{disp.resolution[1]} · {disp.refresh_rate}Hz
                              </div>
                            </div>
                            <span style={{ fontSize: 12, color: "var(--accent)", fontWeight: 600 }}>
                              {t("proHome.enterDesktopBtn")} ›
                            </span>
                          </Button>
                        ))}
                      </div>
                    )}
                  </div>

                  {/* Being-Controlled Status Card (`NowDeviceControllingListView`, §4.4) */}
                  {(agentHostStatus?.active_controllers?.length ?? 0) > 0 && (
                    <div className="kr-pro-controlling-card">
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <span className="kr-pro-state-dot controlled" />
                          <span style={{ fontSize: 13.5, fontWeight: 700, color: "var(--text-strong)" }}>
                            {t("proHome.controllingBadge")} ·{" "}
                            {t("proHome.controllingCountDesc", {
                              count: agentHostStatus!.active_controllers!.length,
                            })}
                          </span>
                        </div>
                        <Button variant="destructive" size="sm"
                          type="button"
                          className="kr-btn danger"
                          style={{ height: 30, fontSize: 12 }}
                          onClick={onDisconnectAllControllers}
                        >
                          {t("proHome.controllingDisconnectAll")}
                        </Button>
                      </div>

                      <div style={{ display: "flex", flexDirection: "column", gap: 6, marginTop: 10 }}>
                        {agentHostStatus!.active_controllers!.map((ctrl) => {
                          const ctrlChip = resolveIncomingControllerTransport(t, ctrl);
                          return (
                            <div key={ctrl.session_id} className="kr-pro-ctrl-row">
                              <span style={{ display: "inline-flex", alignItems: "center", gap: 6, fontWeight: 600, color: "var(--text-strong)" }}>
                                <span>{ctrl.client_name} ({ctrl.client_platform})</span>
                                <span className={`kr-pro-transport-chip ${ctrlChip.tone}`}>
                                  {ctrlChip.label}
                                </span>
                              </span>
                              <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                                {account?.signed_in
                                  ? t("proHome.controllingSameAccount")
                                  : t("proHome.controllingExternal")}
                                {" · "}
                                {t("proHome.controllingDuration", {
                                  time: formatDurationShort(ctrl.connected_at_ms, nowTickMs),
                                })}
                              </span>
                            </div>
                          );
                        })}
                      </div>
                    </div>
                  )}
                </div>
              );
            })()
          ) : (
            /* KuKu Pro Clean Empty State (`DeviceEmptyViewController`) */
            <div className="kr-pro-empty-state">
              {(agentHostStatus?.active_controllers?.length ?? 0) > 0 && (
                <div className="kr-pro-controlling-card" style={{ width: "100%", maxWidth: 620, marginBottom: 18 }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                      <span className="kr-pro-state-dot controlled" />
                      <span style={{ fontSize: 13.5, fontWeight: 700, color: "var(--text-strong)" }}>
                        {t("proHome.controllingBadge")} ·{" "}
                        {t("proHome.controllingCountDesc", {
                          count: agentHostStatus!.active_controllers!.length,
                        })}
                      </span>
                    </div>
                    <Button variant="destructive" size="sm"
                      type="button"
                      className="kr-btn danger"
                      style={{ height: 30, fontSize: 12 }}
                      onClick={onDisconnectAllControllers}
                    >
                      {t("proHome.controllingDisconnectAll")}
                    </Button>
                  </div>
                </div>
              )}
              {cloudNodesLoading ? (
                <div role="status" className="mx-auto grid w-full max-w-md gap-5 py-20">
                  <Skeleton className="mx-auto h-16 w-36" />
                  <p className="text-center text-sm text-muted-foreground">{t("desk.loading")}</p>
                  <Skeleton className="h-10" /><Skeleton className="h-10" />
                </div>
              ) : (
                <>
                  <FirstConnection t={t} form={connectForm}
                    login={CLOUD_COMPILED_IN && (props.cloudEnabled ?? true) && !account?.signed_in ? () => onOpenAuthModal("qr") : undefined}
                    receive={() => { setConnectionSide("receive"); setPaneMode("assist"); }} />
                  {bookmarkItems.length > 0 && (
                    <section className="mx-auto mt-6 w-full max-w-lg rounded-xl border bg-card/60 p-4">
                      <div className="mb-2 flex items-center justify-between">
                        <h3 className="text-xs font-semibold text-muted-foreground">
                          {t("hosts.recentSavedTitle")} ({bookmarkItems.length})
                        </h3>
                      </div>
                      <div className="divide-y">
                        {bookmarkItems.map((item) => {
                          const bm = item.bookmark;
                          return (
                            <div
                              key={`empty-${item.key}`}
                              className="flex items-center gap-3 py-2.5 first:pt-1 last:pb-1"
                            >
                              <DeviceBadge
                                marker={item.lanPeer ? markerForDevice({ kind: "discovered", peer: item.lanPeer }) : "unknown"}
                                size={28}
                              />
                              <div className="min-w-0 flex-1">
                                <div className="flex items-center gap-1.5">
                                  <span className={`kr-pro-state-dot ${item.online ? "online" : "offline"}`} />
                                  <span className="truncate text-sm font-medium">{item.displayTitle}</span>
                                  {!item.lanPeer && item.selfHostedRelay && (
                                    <span className="kr-pro-transport-chip p2p">
                                      {t("hosts.badgeSelfRelayShort")}
                                    </span>
                                  )}
                                  {item.overlayMesh && (
                                    <span className="kr-pro-transport-chip p2p">
                                      {t("hosts.badgeOverlayShort")}
                                    </span>
                                  )}
                                </div>
                                <div className="truncate text-xs text-muted-foreground">
                                  {!item.lanPeer && item.online ? `${t("desk.deviceReady")} · ` : ""}
                                  {item.addressLabel}
                                  {bm.security_pin ? ` · ${t("proHome.assistFavHasPin")}` : ""}
                                </div>
                              </div>
                              <Button
                                type="button"
                                size="sm"
                                variant={item.online ? "default" : "outline"}
                                disabled={connecting}
                                onClick={() => connectSavedBookmark(bm)}
                              >
                                {t("desk.connectNow")}
                              </Button>
                              <Button
                                type="button"
                                size="icon-sm"
                                variant="outline"
                                title={t("proHome.toolFileTransfer")}
                                aria-label={t("proHome.toolFileTransfer") + " · " + item.displayTitle}
                                disabled={connecting}
                                onClick={() => openDeviceTransfer(item)}
                              >
                                <FolderOpen />
                              </Button>
                              {sshFallbackByDevice?.[bm.host_id]?.enabled &&
                                onOpenSshFallbackTerminal && (
                                  <Button
                                    type="button"
                                    size="sm"
                                    variant="secondary"
                                    onClick={() =>
                                      onOpenSshFallbackTerminal({
                                        deviceId: bm.host_id,
                                        displayName: item.displayTitle,
                                        osPlatform: item.lanPeer?.beacon.platform || "linux",
                                      })
                                    }
                                  >
                                    {t("sshFallback.openTerminalBtn")}
                                  </Button>
                                )}
                              {onOpenSshFallbackConfig && (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="ghost"
                                  onClick={() =>
                                    onOpenSshFallbackConfig({
                                      deviceId: bm.host_id,
                                      displayName: item.displayTitle,
                                      defaultHostHint: bm.addr || item.lanPeer?.addr || "",
                                    })
                                  }
                                >
                                  {sshFallbackByDevice?.[bm.host_id]?.enabled
                                    ? `${t("sshFallback.configShortBtn")} · ✓`
                                    : t("sshFallback.configShortBtn")}
                                </Button>
                              )}
                              {onUpdateHostEndpoints && (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="ghost"
                                  onClick={() =>
                                    setMgrRemarkModal({
                                      deviceId: bm.host_id,
                                      rawTitle: bm.host_name,
                                      draft: item.remark ?? "",
                                    })
                                  }
                                >
                                  {t("hosts.manageAction")}
                                </Button>
                              )}
                              {props.onRemoveBookmark && (
                                <Button
                                  type="button"
                                  size="icon-sm"
                                  variant="ghost"
                                  aria-label={t("hosts.deleteAction")}
                                  onClick={() =>
                                    props.onRemoveBookmark?.(bm.host_id, bm.addr, item.displayTitle)
                                  }
                                >
                                  <Trash2 className="size-3.5 text-muted-foreground" />
                                </Button>
                              )}
                            </div>
                          );
                        })}
                      </div>
                    </section>
                  )}
                </>
              )}
            </div>
          )}
        </main>}
        </div>
      </div>
      {pendingConnect && pendingConnect.dest === "window" && (
        <div
          style={{
            position: "fixed",
            bottom: 20,
            right: 20,
            zIndex: 80,
            width: 340,
            padding: "14px 16px",
            borderRadius: 14,
            background: "var(--bg-elevated)",
            border: "1px solid var(--border-strong)",
            boxShadow: "var(--shadow-lg)",
            display: "flex",
            flexDirection: "column",
            gap: 10,
          }}
        >
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
            <div style={{ minWidth: 0 }}>
              <div
                style={{
                  fontSize: 13.5,
                  fontWeight: 700,
                  color: "var(--text-strong)",
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                {pendingConnect.label}
              </div>
              <div style={{ fontSize: 11.5, color: "var(--text-secondary)", marginTop: 2 }}>
                {t("stage.fastConnectingHint")}
                {pendingElapsedSec > 0 && (
                  <span className="tabular-nums" style={{ marginLeft: 6, opacity: 0.8 }}>
                    {pendingElapsedSec}s
                  </span>
                )}
              </div>
            </div>
            {onCancelPendingConnect && (
              <Button variant="outline" size="sm"
                type="button"
                className="kr-btn"
                style={{ height: 28, padding: "0 10px", fontSize: 11.5, flexShrink: 0 }}
                onClick={onCancelPendingConnect}
              >
                {t("stage.cancelConnectBtn")}
              </Button>
            )}
          </div>
          {pendingSlowHint && pendingConnect.hostId && onOpenEndpointSwitchForPending && (
            <div style={{ display: "flex", justifyContent: "flex-end" }}>
              <Button
                variant="secondary"
                size="sm"
                type="button"
                className="kr-btn"
                style={{ height: 28, padding: "0 10px", fontSize: 11.5 }}
                onClick={onOpenEndpointSwitchForPending}
              >
                {t("endpointSwitch.slowConnectSwitchBtn")}
              </Button>
            </div>
          )}
          <div className="kr-stage-progress-track" style={{ width: "100%" }}>
            <div className="kr-stage-progress-fill" />
          </div>
        </div>
      )}

      {mgrRemarkModal && (() => {
        const matchedItem = sidebarItems.find((i) => i.deviceId === mgrRemarkModal.deviceId);
        const endpointHostId = matchedItem
          ? matchedItem.kind === "connected"
            ? matchedItem.host.host_id
            : matchedItem.node.device_id
          : mgrRemarkModal.deviceId;
        const matchedBookmark = bookmarksById.get(endpointHostId);
        const resolvedEndpoints: SavedHostEndpoint[] =
          matchedBookmark?.endpoints && matchedBookmark.endpoints.length > 0
            ? matchedBookmark.endpoints
            : matchedBookmark?.addr?.trim() && !matchedBookmark.addr.trim().startsWith("peer:")
            ? [{ addr: matchedBookmark.addr.trim(), scope: inferEndpointScope(matchedBookmark.addr) }]
            : [];
        const endpointHostName = matchedItem?.rawTitle || mgrRemarkModal.rawTitle;
        const submitAddEndpoint = () => {
          if (!onUpdateHostEndpoints || endpointBusy) return;
          const parsed = normalizeManualEndpointInput(endpointDraft);
          if (!parsed.ok) {
            if (parsed.reason === "invalid") {
              onShowToast(t("hosts.endpointInvalid"));
            }
            return;
          }
          if (resolvedEndpoints.some((ep) => ep.addr.toLowerCase() === parsed.value.toLowerCase())) {
            onShowToast(t("hosts.endpointDuplicate"));
            return;
          }
          setEndpointBusy(true);
          Promise.resolve(
            onUpdateHostEndpoints(endpointHostId, parsed.value, null, endpointHostName)
          )
            .then(() => setEndpointDraft(""))
            .catch(() => {})
            .finally(() => setEndpointBusy(false));
        };
        const isCloudModalDevice = Boolean(
          account?.signed_in && cloudNodes.some((n) => n.device_id === endpointHostId)
        );
        const isSelfModalDevice = Boolean(
          (account?.device_id && endpointHostId === account.device_id) ||
            (agentHostStatus?.host_id && endpointHostId === agentHostStatus.host_id)
        );
        const canGlobalRename = Boolean(
          onRenameMeshDevice && (isCloudModalDevice || isSelfModalDevice)
        );
        const currentSavedRemark = (deviceMetaMap[mgrRemarkModal.deviceId]?.remark ?? "").trim();
        const submitModalChanges = async () => {
          if (mgrRenameBusy) return;
          const nextGlobalName = mgrGlobalNameDraft.trim();
          const globalChanged =
            canGlobalRename && Boolean(nextGlobalName) && nextGlobalName !== endpointHostName.trim();
          const remarkChanged = mgrRemarkModal.draft.trim() !== currentSavedRemark;
          if (globalChanged && onRenameMeshDevice) {
            setMgrRenameBusy(true);
            try {
              await onRenameMeshDevice(endpointHostId, nextGlobalName);
            } catch {
              setMgrRenameBusy(false);
              return;
            }
            setMgrRenameBusy(false);
          }
          if (remarkChanged) {
            onSetDeviceRemark(mgrRemarkModal.deviceId, mgrRemarkModal.draft);
          }
          setMgrRemarkModal(null);
        };
        return (
          <Dialog open onOpenChange={open=>{if(!open && !mgrRenameBusy)setMgrRemarkModal(null)}}>
            <DialogContent showCloseButton={false}>
              <DialogHeader>
                <DialogTitle>
                  {canGlobalRename ? t("bento.deviceRenameModalTitle") : t("bento.remarkModalTitle")}
                </DialogTitle>
                <DialogDescription>{endpointHostName}</DialogDescription>
              </DialogHeader>
              <form
                className="grid gap-4"
                onSubmit={(e) => {
                  e.preventDefault();
                  void submitModalChanges();
                }}
              >
                {canGlobalRename && (
                  <div className="grid gap-1.5">
                    <div className="flex items-center justify-between gap-2">
                      <label className="text-xs font-semibold text-foreground" htmlFor="ku-mgr-global-name">
                        {t("hosts.deviceGlobalNameLabel")}
                      </label>
                      <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                        {t("hosts.deviceGlobalNameSyncBadge")}
                      </Badge>
                    </div>
                    <Input
                      id="ku-mgr-global-name"
                      maxLength={48}
                      autoFocus
                      disabled={mgrRenameBusy}
                      value={mgrGlobalNameDraft}
                      aria-label={t("hosts.deviceGlobalNameLabel")}
                      placeholder={t("hosts.deviceGlobalNamePlaceholder")}
                      onChange={(e) => setMgrGlobalNameDraft(e.target.value)}
                    />
                    <p className="text-[11px] leading-relaxed text-muted-foreground">
                      {t("hosts.deviceGlobalNameHint")}
                    </p>
                  </div>
                )}
                <div className="grid gap-1.5">
                  <label className="text-xs font-semibold text-muted-foreground" htmlFor="ku-mgr-local-remark">
                    {canGlobalRename ? t("bento.remarkOptionalLabel") : t("bento.remarkModalTitle")}
                  </label>
                  <Input
                    id="ku-mgr-local-remark"
                    maxLength={48}
                    autoFocus={!canGlobalRename}
                    disabled={mgrRenameBusy}
                    value={mgrRemarkModal.draft}
                    aria-label={t("bento.remarkModalTitle")}
                    placeholder={t("bento.remarkPlaceholder")}
                    onChange={(e) => setMgrRemarkModal({ ...mgrRemarkModal, draft: e.target.value })}
                  />
                  {canGlobalRename && (mgrRemarkModal.draft.trim() || currentSavedRemark) && (
                    <p className="text-[11px] leading-relaxed text-muted-foreground">
                      {t("bento.remarkOverridesGlobalHint")}
                    </p>
                  )}
                </div>
                {onUpdateHostEndpoints && Boolean(endpointHostId) && (
                  <div className="grid gap-2 border-t pt-3">
                    <div className="text-xs font-semibold text-muted-foreground">
                      {t("hosts.endpointsTitle")} ({resolvedEndpoints.length})
                    </div>
                    {resolvedEndpoints.length === 0 ? (
                      <p className="text-xs text-muted-foreground">{t("hosts.endpointsEmpty")}</p>
                    ) : (
                      <div className="grid max-h-36 gap-1.5 overflow-y-auto">
                        {resolvedEndpoints.map((ep) => (
                          <div
                            key={ep.addr}
                            className="flex items-center justify-between gap-2 rounded-md border bg-muted/30 px-2.5 py-1.5"
                          >
                            <div className="flex min-w-0 flex-1 items-center gap-2">
                              <span className="truncate font-mono text-xs">{ep.addr}</span>
                              <Badge variant="secondary" className="shrink-0 px-1.5 py-0 text-[10px]">
                                {endpointScopeLabel(t, ep.scope)}
                              </Badge>
                            </div>
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              className="h-6 shrink-0 px-2 text-[11px]"
                              title={t("proHome.forceDirectConnectBtn")}
                              onClick={() => {
                                const bm = bookmarksById.get(endpointHostId);
                                onConnectAddr(
                                  mgrRemarkModal.rawTitle,
                                  ep.addr,
                                  Boolean(bm?.security_pin?.trim()),
                                  bm?.security_pin ?? null
                                );
                                setMgrRemarkModal(null);
                              }}
                            >
                              {t("desk.connectNow")}
                            </Button>
                            <Button
                              type="button"
                              variant="ghost"
                              size="icon-sm"
                              disabled={endpointBusy}
                              aria-label={`${t("hosts.endpointRemoveBtn")} ${ep.addr}`}
                              onClick={() => {
                                if (endpointBusy) return;
                                setEndpointBusy(true);
                                Promise.resolve(onUpdateHostEndpoints(endpointHostId, null, ep.addr))
                                  .catch(() => {})
                                  .finally(() => setEndpointBusy(false));
                              }}
                            >
                              <X className="size-3.5" aria-hidden="true" />
                            </Button>
                          </div>
                        ))}
                      </div>
                    )}
                    <div className="flex gap-2">
                      <Input
                        className="h-9 min-w-0 flex-1 font-mono text-xs"
                        value={endpointDraft}
                        disabled={endpointBusy}
                        placeholder={t("hosts.endpointInputPlaceholder")}
                        aria-label={t("hosts.endpointsTitle")}
                        onChange={(e) => setEndpointDraft(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") {
                            e.preventDefault();
                            submitAddEndpoint();
                          }
                        }}
                      />
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        className="h-9 shrink-0"
                        disabled={endpointBusy || !endpointDraft.trim()}
                        onClick={submitAddEndpoint}
                      >
                        {t("hosts.endpointAddBtn")}
                      </Button>
                    </div>
                  </div>
                )}
                <DialogFooter>
                  {(mgrRemarkModal.draft.trim() || deviceMetaMap[mgrRemarkModal.deviceId]?.remark) && <Button
                    type="button" variant="ghost" className="mr-auto"
                    onClick={()=>{ onSetDeviceRemark(mgrRemarkModal.deviceId,""); setMgrRemarkModal(null) }}>
                    {t("bento.remarkClearBtn")}</Button>}
                  {onOpenSshFallbackConfig && Boolean(endpointHostId) && (
                    <Button
                      type="button"
                      variant="outline"
                      onClick={() => {
                        const hint =
                          matchedBookmark?.addr ||
                          (matchedItem?.kind === "connected"
                            ? matchedItem.host.addr
                            : matchedItem?.node.lan_addrs?.[0] ||
                              matchedItem?.node.wan_addrs?.[0] ||
                              "");
                        setMgrRemarkModal(null);
                        onOpenSshFallbackConfig({
                          deviceId: endpointHostId,
                          displayName: endpointHostName,
                          defaultHostHint: hint,
                        });
                      }}
                    >
                      {sshFallbackByDevice?.[endpointHostId]?.enabled
                        ? `${t("sshFallback.configShortBtn")} · ✓`
                        : t("sshFallback.configShortBtn")}
                    </Button>
                  )}
                  <Button type="button" variant="outline" disabled={mgrRenameBusy} onClick={()=>setMgrRemarkModal(null)}>{t("bento.cancelBtn")}</Button>
                  <Button type="submit" disabled={mgrRenameBusy}>{mgrRenameBusy ? "…" : t("bento.saveBtn")}</Button>
                </DialogFooter>
              </form>
            </DialogContent>
          </Dialog>
        );
      })()}
      {deleteConfirmTarget && <AlertDialog open onOpenChange={open=>{if(!open)setDeleteConfirmTarget(null)}}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{t("hosts.deleteDeviceBtn")}</AlertDialogTitle>
            <AlertDialogDescription>{t("hosts.confirmDeleteDeviceHint", {name:deleteConfirmTarget.displayName})}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel>{t("common.cancel")}</AlertDialogCancel>
            <Button variant="destructive" onClick={()=>{
              const target=deleteConfirmTarget;
              setDeleteConfirmTarget(null);
              if (target.isBookmark) {
                props.onRemoveBookmark?.(target.deviceId, target.bookmarkAddr ?? "", target.displayName);
              } else {
                onRemoveCloudDevice?.(target.deviceId,target.lanAddrs,target.displayName);
              }
            }}>{t("hosts.confirmDeleteBtn")}</Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>}
      <DeviceGroupManagerModal
        open={groupModalOpen}
        onClose={() => setGroupModalOpen(false)}
        t={t}
        groups={customGroups}
        devices={assignableDevices}
        isDeviceInGroup={isDeviceInGroup}
        onCreateGroup={createGroup}
        onRenameGroup={renameGroup}
        onDeleteGroup={deleteGroup}
        onToggleDeviceInGroup={toggleDeviceInGroup}
      />
      <BatchHostOtaModal
        open={batchOtaOpen}
        onClose={() => setBatchOtaOpen(false)}
        t={t}
        connectedHosts={hosts}
        cloudNodes={cloudNodes}
        bookmarks={bookmarks}
        localDeviceId={selfDeviceId}
        onShowToast={onShowToast}
      />
    </div>
  );
}
