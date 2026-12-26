import { AlertDialog, AlertDialogCancel, AlertDialogContent, AlertDialogDescription, AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { ChevronDown, Ellipsis, LoaderCircle, Lock, Power, RefreshCw, RotateCcw, Search, SearchX, SquareTerminal, Unplug, Webhook, X } from "lucide-react";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuLabel,
  DropdownMenuRadioGroup, DropdownMenuRadioItem, DropdownMenuSeparator, DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import { Empty, EmptyHeader, EmptyMedia, EmptyTitle } from "@/components/ui/empty";
import { Input } from "@/components/ui/input";
import { useEffect, useMemo, useState } from "react";
import { copyTextSafe, remoteApi, triggerHapticSafe } from "../api/remote";
import { CLOUD_COMPILED_IN } from "../config/cloudFeature";
import {
  dedupeBookmarks,
  extractBookmarkPeerCode,
  formatBookmarkAddressLabel,
  supportsCaptureExcludedPrivacyBlackout,
} from "../types/remote";
import type {
  AccountSessionView,
  AgentHostStatusView,
  ConnectedHostView,
  DeviceSshFallbackSummary,
  DiscoveredPeer,
  MeshNodeSummary,
  PrivateCloudStatusView,
  RemoteNodeKind,
  RemoteTargetSummary,
  SavedHostBookmark,
  SavedHostEndpoint,
  SavedHostEndpointScope,
  TransportPathKind,
} from "../types/remote";
import { DeviceGroupManagerModal } from "./DeviceGroupManagerModal";
import { BatchHostOtaModal } from "./BatchHostOtaModal";
import {
  useCustomDeviceGroups,
  useDeviceLocalMeta,
  type AssignableDeviceSummary,
} from "../utils/deviceGroups";
import {
  partitionOnlineOffline,
  sortDevicesByPriority,
  type DeviceSortMeta,
} from "../utils/deviceGrouping";
import type { DeviceUserMetaMap } from "../utils/deviceMetadata";
import {
  inferEndpointScope,
  isHostOnLan,
  isLanEndpointAddr,
  isOverlayMeshAddr,
  normalizeManualEndpointInput,
  resolveHostTransportSummary,
} from "../utils/lanTransport";
import {
  isTerminalOnlyConnected,
  shouldShowDesktopThumbnail,
  type HostSessionScopeMap,
} from "../utils/hostSessionScope";
import { DeviceGlyph } from "./DeviceGlyph";
import {
  deviceMarker,
  markerCaption,
  markerForDevice,
} from "../utils/deviceMarker";
import {
  dispatchWakeOnLanWithFeedback,
  type WakeOnLanInlineFeedback,
} from "./BentoDeviceWorkbench";
import { PowerWebhookModal } from "./PowerWebhookModal";
import { usePluginsSnapshot } from "../plugins/pluginRegistry";
import { PluginActionSlot } from "../plugins/PluginActionSlot";
import {
  isEmulatorHostEnabled,
  isKnownEmulatorHost,
  useEmulatorSupportEnabled,
} from "../plugins/emulatorProviders";
import {
  DEVICE_POWER_WEBHOOK_EVENT,
  hasActiveDevicePowerWebhook,
} from "../utils/devicePowerWebhook";
import {
  canShowWakeButtonForCloudNode,
  isNodeWolConfigured,
} from "../utils/wolVisibility";
import { localizeRemoteError } from "../utils/errorLocalizer";
import {
  resolveBookmarkConnectAction,
  resolveDiscoveredPeerConnectAction,
  hasSmartConnectRelayOrCloud,
  type BookmarkConnectAction,
} from "../utils/bookmarkConnectRouting";
import {
  collectDeviceEndpointCandidates,
  formatEndpointDisplayAddr,
} from "../utils/deviceEndpoints";
import {
  getDevicePreferredEndpoint,
  getDeviceRouteModeOverride,
  setDevicePreferredEndpoint,
  setDeviceRouteModeOverride,
} from "../utils/deviceRouteOverride";
import { EndpointSwitchPopover, type EndpointSelectionPayload } from "./EndpointSwitchPopover";
import { SwipeableDeviceRow } from "./SwipeableDeviceRow";
import {
  GroupFolderIcon,
  KukuLogo,
  OfflineScreenArt,
  RemoteAssistPlusIcon,
  SearchIcon,
  WirelessSecondDisplayIcon,
} from "./Icons";
import { isDesktopTargetSecondDisplayEligible, isMeshNodeSecondDisplayEligible } from "../utils/secondDisplayEligibility";

export type DeviceFilterKind = "all" | "vm" | "desktop" | "phone" | "history" | string;

interface DeviceDashboardProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  isMobile: boolean;
  cloudEnabled?: boolean;
  account: AccountSessionView | null;
  privateCloud: PrivateCloudStatusView | null;
  hosts: ConnectedHostView[];
  cloudNodes: MeshNodeSummary[];
  discovered: DiscoveredPeer[];
  bookmarks: SavedHostBookmark[];
  thumbnails: Record<string, string>;
  hostSessionScopes?: HostSessionScopeMap;
  agentHostStatus: AgentHostStatusView | null;
  deviceFilter: DeviceFilterKind;
  setDeviceFilter: (f: DeviceFilterKind) => void;
  searchQuery: string;
  setSearchQuery: (q: string) => void;
  collapsedGroups: Record<string, boolean>;
  toggleGroupCollapse: (groupId: string, defaultCollapsed?: boolean) => void;
  scanning: boolean;
  connecting: boolean;
  activeHostId: string | null;
  activeTargetId: string | null;
  onScanLan: () => void;
  onRefreshSync: () => void;
  onOpenAddModal: () => void;
  onOpenAuthModal: (mode: "qr" | "login" | "register") => void;
  onOpenRelaySettings?: () => void;
  onOpenAgentSettings: () => void;
  onEnterVmControl: (hostId: string, target: RemoteTargetSummary, viewOnly?: boolean) => void;
  onEnterCloudTarget: (
    node: MeshNodeSummary,
    targetId: string,
    dest: "window" | "transfer" | "terminal",
    viewOnly?: boolean
  ) => void;
  onSelectConnectedTarget: (
    host: ConnectedHostView,
    target: RemoteTargetSummary,
    dest: "stage" | "transfer" | "terminal",
    viewOnly?: boolean
  ) => void;
  onConnectCloudNode: (node: MeshNodeSummary, targetId?: string, viewOnly?: boolean) => void;
  onConnectAddr: (label: string, addr: string, requiresPin: boolean, savedPin?: string | null) => void;
  onConnectPeerId?: (peerCode: string, savedPin?: string | null) => void;
  onPromptPasswordConnect?: (params: {
    label: string;
    meshNode?: MeshNodeSummary;
    addr?: string;
  }) => void;
  onControlTarget: (
    hostId: string,
    targetId: string,
    action: "start" | "stop" | "clone" | "blackout_on" | "blackout_off"
  ) => void;
  onRefreshHostTargets: (hostId: string) => void;
  onDisconnectHost: (hostId: string) => void;
  onHostPowerActionSent?: (hostId: string, action: "reboot" | "shutdown") => void;
  outgoingConnectedCount?: number;
  onDisconnectAllHosts?: () => void;
  onRemoveCloudDevice?: (deviceId: string, lanAddrs: string[], displayName: string) => void;
  onRemoveBookmark?: (hostId: string, addr: string, label: string) => void;
  onUpdateHostEndpoints?: (
    hostId: string,
    addAddr?: string | null,
    removeAddr?: string | null,
    hostName?: string | null
  ) => Promise<void> | void;
  onReconnectWithEndpoint?: (deviceId: string, payload: EndpointSelectionPayload) => void;
  onShowToast?: (msg: string) => void;
  deviceMetaMap?: DeviceUserMetaMap;
  onSetDeviceRemark?: (deviceId: string, remark: string) => void;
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
  onWakeSuccess?: (nodeId: string) => void;
  backHandlerRef?: { current: (() => boolean) | null };
  agentOnlyModeEnabled?: boolean;
  onOpenSecuritySettings?: () => void;
}

function PortMappingIcon({ size = 14 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.9"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <polyline points="17 2 21 6 17 10" />
      <path d="M3 6h18" />
      <polyline points="7 14 3 18 7 22" />
      <path d="M21 18H3" />
    </svg>
  );
}

function renderPortMappingBadge(count: number) {
  if (count <= 0) return null;
  return (
    <span
      style={{
        display: "inline-flex",
        alignItems: "center",
        justifyContent: "center",
        minWidth: 16,
        height: 16,
        padding: "0 4px",
        borderRadius: 999,
        fontSize: 10.5,
        fontWeight: 700,
        lineHeight: 1,
        background: "var(--online-soft)",
        color: "var(--online-text)",
        border: "1px solid var(--online-border)",
      }}
    >
      {count}
    </span>
  );
}

function isDesktopHostNode(
  targets: RemoteTargetSummary[],
  nodeKind?: string | null
): boolean {
  if (
    nodeKind === "windows_desktop" ||
    nodeKind === "mac_os_desktop" ||
    nodeKind === "linux_desktop" ||
    nodeKind === "linux_server" ||
    nodeKind === "harmony_os_desktop"
  ) {
    return true;
  }
  return targets.some(
    (tg) =>
      Boolean(tg.capabilities.desktop) ||
      tg.capabilities.node_kind === "windows_desktop" ||
      tg.capabilities.node_kind === "mac_os_desktop" ||
      tg.capabilities.node_kind === "linux_desktop" ||
      tg.capabilities.node_kind === "linux_server" ||
      tg.capabilities.node_kind === "harmony_os_desktop"
  );
}

function isVmHostNode(
  targets: RemoteTargetSummary[],
  osPlatform: string,
  nodeKind?: string | null
): boolean {
  if (isDesktopHostNode(targets, nodeKind)) return false;
  if (nodeKind === "kuku_vm_instance") return true;
  if (targets.some((tg) => tg.capabilities.node_kind === "kuku_vm_instance")) return true;
  if (targets.some((tg) => tg.capabilities.android?.supports_vm_lifecycle)) return true;
  return targets.length === 0 && osPlatform.toLowerCase().includes("mac");
}

function isDesktopPeerPlatform(osPlatform: string): boolean {
  const p = osPlatform.toLowerCase();
  return (
    p.includes("mac") ||
    p.includes("darwin") ||
    p.includes("windows") ||
    p.includes("win32") ||
    p.includes("win64") ||
    p.includes("linux") ||
    p.includes("ubuntu") ||
    p.includes("debian") ||
    p.includes("fedora")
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

function transportBadgeText(
  t: (k: string) => string,
  kind: TransportPathKind,
  rttMs: number,
  onlyRtt = false,
  isLan = false,
  isOverlay = false
): string {
  const ms = Math.max(1, rttMs);
  if (onlyRtt) {
    return `${ms}ms`;
  }
  const lbl =
    kind === "self_hosted_relay"
      ? t("hosts.pathSelfHosted")
      : kind === "official_relay"
      ? t("hosts.pathOfficialRelay")
      : isLan
      ? t("hosts.pathLanDirect")
      : isOverlay
      ? t("hosts.badgeOverlayShort")
      : t("hosts.pathDirectP2p");
  return `${lbl} · ${ms}ms`;
}

export function DeviceDashboard(props: DeviceDashboardProps) {
  const {
    t,
    isMobile,
    cloudEnabled,
    account,
    privateCloud,
    hosts,
    cloudNodes,
    discovered,
    bookmarks,
    thumbnails,
    hostSessionScopes = {},
    agentHostStatus,
    deviceFilter,
    setDeviceFilter,
    searchQuery,
    setSearchQuery,
    collapsedGroups,
    toggleGroupCollapse,
    scanning: _scanning,
    connecting,
    activeHostId,
    activeTargetId,
    onScanLan: _onScanLan,
    onRefreshSync,
    onOpenAddModal,
    onOpenAuthModal,
    onOpenRelaySettings,
    onOpenAgentSettings,
    onEnterVmControl,
    onEnterCloudTarget,
    onSelectConnectedTarget,
    onConnectCloudNode,
    onConnectAddr,
    onConnectPeerId,
    onPromptPasswordConnect,
    onControlTarget,
    onRefreshHostTargets,
    onDisconnectHost,
    onHostPowerActionSent,
    outgoingConnectedCount,
    onDisconnectAllHosts,
    onRemoveCloudDevice,
    onRemoveBookmark,
    onUpdateHostEndpoints,
    onReconnectWithEndpoint,
    onShowToast,
    deviceMetaMap,
    onSetDeviceRemark,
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
    onWakeSuccess,
    backHandlerRef,
    agentOnlyModeEnabled = false,
    onOpenSecuritySettings,
  } = props;
  const effectiveCloudEnabled = CLOUD_COMPILED_IN && (cloudEnabled ?? true);
  const pluginSnap = usePluginsSnapshot();
  const emulatorSupportEnabled = useEmulatorSupportEnabled();

  type MobileDeviceSheetTarget =
    | { kind: "connected"; host: ConnectedHostView; target: RemoteTargetSummary; isDesktop: boolean }
    | { kind: "cloud"; node: MeshNodeSummary; isDesktop: boolean }
    | { kind: "discovered"; peer: DiscoveredPeer; isDesktop: boolean }
    | { kind: "bookmark"; bookmark: SavedHostBookmark };

  const [mobileDetail, setMobileDetail] = useState<MobileDeviceSheetTarget | null>(null);
  const [sheetDeleteConfirm, setSheetDeleteConfirm] = useState(false);
  const [aliasDraft, setAliasDraft] = useState("");
  const [endpointDraft, setEndpointDraft] = useState("");
  const [endpointBusy, setEndpointBusy] = useState(false);
  const [swipedRowKey, setSwipedRowKey] = useState<string | null>(null);
  const [deletingRowKey, setDeletingRowKey] = useState<string | null>(null);
  const [groupModalOpen, setGroupModalOpen] = useState(false);
  const [batchOtaOpen, setBatchOtaOpen] = useState(false);
  const [wakingDeviceId, setWakingDeviceId] = useState<string | null>(null);
  const [wakeFeedbackByDeviceId, setWakeFeedbackByDeviceId] = useState<
    Record<string, WakeOnLanInlineFeedback>
  >({});
  const [wolNowMs, setWolNowMs] = useState<number>(() => Date.now());
  const [, setWebhookRefreshTick] = useState(0);
  const [webhookModalTarget, setWebhookModalTarget] = useState<{
    deviceId: string;
    displayName: string;
  } | null>(null);
  const [powerConfirmAction, setPowerConfirmAction] = useState<{
    action: "reboot" | "shutdown";
    hostId?: string;
    targetId?: string;
    node?: MeshNodeSummary;
    displayName: string;
  } | null>(null);
  const [powerBusy, setPowerBusy] = useState(false);

  useEffect(() => {
    const handler = () => setWebhookRefreshTick((n) => n + 1);
    window.addEventListener(DEVICE_POWER_WEBHOOK_EVENT, handler);
    return () => window.removeEventListener(DEVICE_POWER_WEBHOOK_EVENT, handler);
  }, []);

  useEffect(() => {
    const now = Date.now();
    const pendingDelays = Object.values(wakeFeedbackByDeviceId)
      .filter((entry) => entry.status === "sent" && now - entry.sentAtMs < 12_500)
      .map((entry) => Math.max(0, 12_500 - (now - entry.sentAtMs)));
    if (pendingDelays.length === 0) return;
    const minDelay = Math.min(...pendingDelays);
    const id = window.setTimeout(() => {
      setWolNowMs(Date.now());
    }, minDelay);
    return () => window.clearTimeout(id);
  }, [wakeFeedbackByDeviceId, wolNowMs]);

  useEffect(() => {
    if (!backHandlerRef) return;
    backHandlerRef.current = () => {
      if (powerConfirmAction) {
        if (!powerBusy) {
          setPowerConfirmAction(null);
        }
        return true;
      }
      if (webhookModalTarget) {
        setWebhookModalTarget(null);
        return true;
      }
      if (groupModalOpen) {
        setGroupModalOpen(false);
        return true;
      }
      if (mobileDetail) {
        if (sheetDeleteConfirm) {
          setSheetDeleteConfirm(false);
        } else {
          setMobileDetail(null);
        }
        return true;
      }
      return false;
    };
    return () => {
      backHandlerRef.current = null;
    };
  }, [
    backHandlerRef,
    groupModalOpen,
    mobileDetail,
    powerBusy,
    powerConfirmAction,
    sheetDeleteConfirm,
    webhookModalTarget,
  ]);
  const {
    groups: customGroups,
    createGroup,
    renameGroup,
    deleteGroup,
    toggleDeviceInGroup,
    isDeviceInGroup,
  } = useCustomDeviceGroups();
  const {
    aliases: deviceAliases,
    hiddenKeys: hiddenDeviceKeys,
    setAlias: saveAlias,
    hideDevice: hideLanDevice,
    clearHiddenDevices,
  } = useDeviceLocalMeta();

  const resolveDisplayName = (key: string, original: string) => {
    const cloudRemark = deviceMetaMap?.[key]?.remark?.trim();
    if (cloudRemark) return cloudRemark;
    const aliased = deviceAliases[key]?.trim();
    return aliased || original;
  };

  const openManageSheet = (target: MobileDeviceSheetTarget, promptDelete = false) => {
    const devKey =
      target.kind === "connected"
        ? target.host.host_id
        : target.kind === "cloud"
        ? target.node.device_id
        : target.kind === "discovered"
        ? target.peer.beacon.host_id
        : target.bookmark.host_id;
    setAliasDraft(deviceMetaMap?.[devKey]?.remark ?? deviceAliases[devKey] ?? "");
    setEndpointDraft("");
    setEndpointBusy(false);
    setSheetDeleteConfirm(promptDelete);
    setMobileDetail(target);
  };

  const executeAnimatedDelete = (target: MobileDeviceSheetTarget) => {
    const rowKey =
      target.kind === "connected"
        ? `conn:${target.host.host_id}`
        : target.kind === "cloud"
        ? `cloud:${target.node.device_id}`
        : target.kind === "discovered"
        ? `lan:${target.peer.beacon.host_id}`
        : `bm:${target.bookmark.host_id}`;
    setMobileDetail(null);
    setSheetDeleteConfirm(false);
    setDeletingRowKey(rowKey);
    window.setTimeout(() => {
      setDeletingRowKey((cur) => (cur === rowKey ? null : cur));
      if (target.kind === "connected") {
        onDisconnectHost(target.host.host_id);
      } else if (target.kind === "cloud") {
        onRemoveCloudDevice?.(
          target.node.device_id,
          target.node.lan_addrs ?? [],
          resolveDisplayName(target.node.device_id, target.node.display_name)
        );
      } else if (target.kind === "discovered") {
        hideLanDevice(target.peer.beacon.host_id);
        onShowToast?.(
          t("hosts.deviceRemovedToast", {
            name: resolveDisplayName(target.peer.beacon.host_id, target.peer.beacon.host_name),
          })
        );
      } else {
        onRemoveBookmark?.(
          target.bookmark.host_id,
          target.bookmark.addr,
          resolveDisplayName(target.bookmark.host_id, target.bookmark.host_name)
        );
      }
    }, 220);
  };

  const selfDeviceId =
    agentHostStatus?.host_id || account?.device_id || privateCloud?.device_id || "";
  const q = searchQuery.trim().toLowerCase();
  const liveHosts = hosts.filter(
    (h) => h.connected && (!selfDeviceId || h.host_id !== selfDeviceId)
  );
  const activeOutgoingCount = outgoingConnectedCount ?? liveHosts.length;
  const connectedIds = new Set(liveHosts.map((h) => h.host_id));
  const cloudNodeIds = new Set(
    cloudNodes.map((n) => n.device_id)
  );
  const discoveredById = new Map<string, DiscoveredPeer>();
  for (const peer of discovered) {
    const hid = peer.beacon.host_id?.trim();
    if (!hid) continue;
    const existing = discoveredById.get(hid);
    if (!existing || (existing.beacon.krp_port <= 0 && peer.beacon.krp_port > 0)) {
      discoveredById.set(hid, peer);
    }
  }
  const dedupedBookmarks = dedupeBookmarks(bookmarks);
  const bookmarksById = new Map(dedupedBookmarks.map((b) => [b.host_id, b]));

  const promoteCloudNodeWithDiscovered = (n: MeshNodeSummary): MeshNodeSummary => {
    const lanPeer = discoveredById.get(n.device_id);
    const lanPeerAddr = lanPeer?.addr.trim() ?? "";
    const lanReachable = Boolean(!n.online && lanPeer && lanPeer.beacon.krp_port > 0);
    if (lanReachable && lanPeer) {
      return {
        ...n,
        online: true,
        krp_port: n.krp_port > 0 ? n.krp_port : lanPeer.beacon.krp_port,
        lan_addrs: lanPeerAddr
          ? [lanPeerAddr, ...n.lan_addrs.filter((a) => a !== lanPeerAddr)]
          : n.lan_addrs,
      };
    }
    return n;
  };

  const isOverlayReachableForCloudNode = (node: MeshNodeSummary): boolean => {
    if (!node.online) return false;
    const peer = discoveredById.get(node.device_id);
    if (peer) {
      return isOverlayMeshAddr(peer.addr);
    }
    return (
      node.lan_addrs.some(isOverlayMeshAddr) &&
      !node.lan_addrs.some(isLanEndpointAddr)
    );
  };

  // Merge connected hosts + unconnected Cloud Mesh nodes cleanly without duplicates
  type HostBucket = "vm" | "desktop" | "phone";
  type UnifiedHostGroup =
    | { kind: "connected"; host: ConnectedHostView; bucket: HostBucket }
    | { kind: "cloud"; node: MeshNodeSummary; bucket: HostBucket };

  const canWakeCloudNode = (node: MeshNodeSummary): boolean => {
    const marker = markerForDevice({ kind: "cloud", node });
    return canShowWakeButtonForCloudNode(node, marker, {
      hasActiveWebhook: hasActiveDevicePowerWebhook(node.device_id),
    });
  };

  const triggerWolForNode = async (node: MeshNodeSummary) => {
    if (wakingDeviceId) return;
    const configuredMacs = isNodeWolConfigured(node) ? node.wol_macs ?? [] : [];
    const configuredBcasts = isNodeWolConfigured(node) ? node.wol_broadcast_addrs ?? [] : [];
    if (configuredMacs.length === 0 && !hasActiveDevicePowerWebhook(node.device_id)) {
      onShowToast?.(t("hostWol.hostNotConfiguredToast"));
      return;
    }
    const startedAt = Date.now();
    setWakingDeviceId(node.device_id);
    setWolNowMs(startedAt);
    setWakeFeedbackByDeviceId((prev) => ({
      ...prev,
      [node.device_id]: { status: "sending", sentAtMs: startedAt },
    }));
    try {
      await dispatchWakeOnLanWithFeedback({
        t,
        deviceId: node.device_id,
        macs: configuredMacs,
        broadcastAddrs: configuredBcasts,
        onShowToast: (msg) => onShowToast?.(msg),
        onWakeSuccess,
        onFeedback: (fb) => {
          setWolNowMs(fb.sentAtMs);
          setWakeFeedbackByDeviceId((prev) => ({
            ...prev,
            [node.device_id]: fb,
          }));
        },
      });
    } catch (e) {
      const msg = localizeRemoteError(e, t);
      const finishedAt = Date.now();
      setWolNowMs(finishedAt);
      setWakeFeedbackByDeviceId((prev) => ({
        ...prev,
        [node.device_id]: {
          status: "failed",
          sentAtMs: finishedAt,
          errorMessage: msg,
        },
      }));
      onShowToast?.(msg);
    } finally {
      setWakingDeviceId(null);
    }
  };

  const handleConfirmPowerControl = async () => {
    if (!powerConfirmAction || powerBusy) return;
    setPowerBusy(true);
    try {
      let hostId = powerConfirmAction.hostId;
      let targetId = powerConfirmAction.targetId;
      if (!hostId && powerConfirmAction.node) {
        const savedBookmarks = await remoteApi.listSavedBookmarks().catch(() => []);
        const savedPin =
          savedBookmarks.find((b) => b.host_id === powerConfirmAction.node?.device_id)
            ?.security_pin ?? null;
        const connected = await remoteApi.smartConnectMeshNode(
          powerConfirmAction.node,
          savedPin
        );
        hostId = connected.host_id;
        targetId =
          connected.targets[0]?.id ??
          powerConfirmAction.node.targets[0]?.id ??
          "display-0";
      }
      if (!hostId) {
        onShowToast?.(t("bento.deviceOfflineHint"));
        return;
      }
      const msg = await remoteApi.hostPowerControl(
        hostId,
        targetId || "display-0",
        powerConfirmAction.action
      );
      onHostPowerActionSent?.(hostId, powerConfirmAction.action);
      onShowToast?.(msg || t("bento.powerCommandSentToast"));
      setPowerConfirmAction(null);
      setMobileDetail(null);
    } catch (e) {
      onShowToast?.(localizeRemoteError(e, t));
    } finally {
      setPowerBusy(false);
    }
  };

  const classifyBucket = (
    targets: RemoteTargetSummary[],
    osPlatform: string,
    nodeKind?: string | null,
    wolReady?: boolean
  ): HostBucket => {
    if (isDesktopHostNode(targets, nodeKind)) return "desktop";
    if (
      nodeKind === "kuku_vm_instance" ||
      targets.some(
        (tg) =>
          tg.capabilities.node_kind === "kuku_vm_instance" ||
          Boolean(tg.capabilities.android?.supports_vm_lifecycle)
      )
    ) {
      return "vm";
    }
    if (nodeKind === "android_device" || nodeKind === "harmony_os_mobile") {
      return "phone";
    }
    const marker = deviceMarker(osPlatform, (nodeKind as RemoteNodeKind) ?? undefined);
    if (
      marker === "windows" ||
      marker === "macos" ||
      marker === "linux" ||
      marker === "server" ||
      marker === "harmonyDesktop"
    ) {
      return "desktop";
    }
    if (isDesktopPeerPlatform(osPlatform) || wolReady) {
      return "desktop";
    }
    if (isVmHostNode(targets, osPlatform, nodeKind)) return "vm";
    return "phone";
  };

  const allHostEntries: UnifiedHostGroup[] = ([
    ...liveHosts.map((host) => ({
      kind: "connected" as const,
      host,
      bucket: classifyBucket(host.targets, host.host_platform, host.targets[0]?.capabilities.node_kind),
    })),
    ...cloudNodes
      .filter(
        (n) =>
          !connectedIds.has(n.device_id) &&
          (!selfDeviceId || n.device_id !== selfDeviceId) &&
          n.device_id !== account?.device_id
      )
      .map(promoteCloudNodeWithDiscovered)
      .filter(
        (n) =>
          n.krp_port > 0 ||
          isDesktopHostNode(n.targets, n.node_kind) ||
          isDesktopPeerPlatform(n.os_platform) ||
          isNodeWolConfigured(n)
      )
      .map((node) => ({
        kind: "cloud" as const,
        node,
        bucket: classifyBucket(node.targets, node.os_platform, node.node_kind, isNodeWolConfigured(node)),
      })),
  ] as UnifiedHostGroup[]).filter((entry) => {
    const matchInput =
      entry.kind === "connected"
        ? {
            targets: entry.host.targets,
            osPlatform: entry.host.host_platform,
            nodeKind: entry.host.targets[0]?.capabilities.node_kind,
            hostName: entry.host.host_name,
          }
        : {
            targets: entry.node.targets,
            osPlatform: entry.node.os_platform,
            nodeKind: entry.node.node_kind,
            hostName: entry.node.display_name,
          };
    if (isKnownEmulatorHost(matchInput)) {
      return isEmulatorHostEnabled(matchInput, pluginSnap);
    }
    return true;
  });

  const vmHostEntries = allHostEntries.filter((e) => e.bucket === "vm");
  const desktopHostEntries = allHostEntries.filter((e) => e.bucket === "desktop");
  const phoneHostEntries = allHostEntries.filter((e) => e.bucket === "phone");

  const unifiedHostSortMeta = (entry: UnifiedHostGroup): DeviceSortMeta => {
    if (entry.kind === "connected") {
      return {
        online: true,
        connected: true,
        title: resolveDisplayName(entry.host.host_id, entry.host.host_name),
      };
    }
    return {
      online: entry.node.online,
      hostDisabled: entry.node.online && entry.node.krp_port <= 0 && entry.bucket !== "vm",
      connected: false,
      lastSeenMs: entry.node.last_seen_ms,
      title: resolveDisplayName(entry.node.device_id, entry.node.display_name),
    };
  };

  const hiddenKeySet = useMemo(() => new Set(hiddenDeviceKeys), [hiddenDeviceKeys]);
  const unconnectedDiscovered = discovered.filter(
    (p) =>
      (!selfDeviceId || p.beacon.host_id !== selfDeviceId) &&
      !connectedIds.has(p.beacon.host_id) &&
      !cloudNodeIds.has(p.beacon.host_id) &&
      !hiddenKeySet.has(p.beacon.host_id)
  );
  const unconnectedBookmarks = dedupedBookmarks
    .filter(
      (bm) =>
        (!selfDeviceId || bm.host_id !== selfDeviceId) &&
        !connectedIds.has(bm.host_id) &&
        !cloudNodeIds.has(bm.host_id)
    )
    .sort((a, b) => (b.updated_at_ms ?? 0) - (a.updated_at_ms ?? 0));
  const unconnectedDiscoveredIds = new Set(unconnectedDiscovered.map((p) => p.beacon.host_id));
  const onlineBookmarkCount = unconnectedBookmarks.filter((bm) => {
    if (unconnectedDiscoveredIds.has(bm.host_id)) return false;
    const p = discoveredById.get(bm.host_id);
    return Boolean(p && p.beacon.krp_port > 0);
  }).length;

  const totalVms = vmHostEntries.reduce(
    (acc, e) => acc + (e.kind === "connected" ? e.host.targets.length : e.node.targets.length),
    0
  );
  const totalDesktops = desktopHostEntries.length;
  const totalPhones =
    phoneHostEntries.length +
    unconnectedDiscovered.filter((d) => !isDesktopPeerPlatform(d.beacon.platform)).length;
  const totalDevices =
    totalVms +
    totalDesktops +
    phoneHostEntries.length +
    unconnectedDiscovered.length +
    unconnectedBookmarks.length;
  const onlineDevices =
    vmHostEntries.reduce((acc, e) => {
      if (e.kind === "connected") {
        return acc + e.host.targets.filter((tg) => tg.status === "running" || tg.status === "online").length;
      }
      return acc + (e.node.online ? Math.max(e.node.targets.length, 1) : 0);
    }, 0) +
    desktopHostEntries.filter((e) => e.kind === "connected" || e.node.online).length +
    phoneHostEntries.filter((e) => e.kind === "connected" || e.node.online).length +
    unconnectedDiscovered.length +
    onlineBookmarkCount;

  const matchesQuery = (text: string) => !q || text.toLowerCase().includes(q);

  const isCustomGroupFilter =
    deviceFilter.startsWith("grp_") && customGroups.some((g) => g.id === deviceFilter);
  const effectiveFilter =
    deviceFilter.startsWith("grp_") && !isCustomGroupFilter ? "all" : deviceFilter;

  const matchesGroupFilter = (deviceId: string) =>
    !isCustomGroupFilter || isDeviceInGroup(deviceId, effectiveFilter);

  const assignableDevices = useMemo<AssignableDeviceSummary[]>(() => {
    const seen = new Set<string>();
    const list: AssignableDeviceSummary[] = [];
    for (const entry of allHostEntries) {
      const id = entry.kind === "connected" ? entry.host.host_id : entry.node.device_id;
      const name = entry.kind === "connected" ? entry.host.host_name : entry.node.display_name;
      const sub = entry.kind === "connected" ? entry.host.host_platform : entry.node.os_platform;
      if (!seen.has(id)) {
        seen.add(id);
        list.push({ id, name, subtitle: sub });
      }
    }
    for (const p of unconnectedDiscovered) {
      if (!seen.has(p.beacon.host_id)) {
        seen.add(p.beacon.host_id);
        list.push({ id: p.beacon.host_id, name: p.beacon.host_name, subtitle: p.addr });
      }
    }
    for (const bm of unconnectedBookmarks) {
      if (!seen.has(bm.host_id)) {
        seen.add(bm.host_id);
        list.push({
          id: bm.host_id,
          name: bm.host_name,
          subtitle: formatBookmarkAddressLabel(bm),
        });
      }
    }
    return list;
  }, [allHostEntries, unconnectedDiscovered, unconnectedBookmarks]);

  const showVmSection =
    emulatorSupportEnabled &&
    (effectiveFilter === "all" || effectiveFilter === "vm" || isCustomGroupFilter);
  const showDesktopSection =
    effectiveFilter === "all" || effectiveFilter === "desktop" || isCustomGroupFilter;
  const showPhoneSection =
    effectiveFilter === "all" || effectiveFilter === "phone" || isCustomGroupFilter;
  const showHistorySection =
    effectiveFilter === "all" || effectiveFilter === "history" || isCustomGroupFilter;

  const smartConnectAvailable = hasSmartConnectRelayOrCloud({
    privateCloudEnabled: privateCloud?.enabled,
    privateCloudWsUrl: privateCloud?.ws_url,
    accountSignedIn: account?.signed_in,
    lanOnlyMode: agentHostStatus?.lan_only_mode,
  });

  const dispatchConnectAction = (label: string, action: BookmarkConnectAction) => {
    if (action.mode === "peer") {
      if (onConnectPeerId) {
        onConnectPeerId(action.peerId, action.pin);
        return;
      }
      onConnectAddr(label, `peer:${action.peerId}`, false, action.pin);
      return;
    }
    onConnectAddr(label, action.addr, action.requiresPin, action.pin);
  };

  const connectSavedBookmark = (bm: SavedHostBookmark, displayBmName: string) => {
    const lanPeer = discoveredById.get(bm.host_id);
    const lanPeerAddr = lanPeer && lanPeer.beacon.krp_port > 0 ? lanPeer.addr.trim() : "";
    const action = resolveBookmarkConnectAction({
      bookmark: bm,
      lanPeerAddr,
      lanRequiresPin: lanPeer?.beacon.requires_pin ?? false,
      peerCode: extractBookmarkPeerCode(bm),
      smartConnectAvailable,
    });
    dispatchConnectAction(displayBmName, action);
  };

  const connectDiscoveredPeer = (p: DiscoveredPeer, displayLanName: string) => {
    const matchedBm = dedupedBookmarks.find((b) => b.host_id === p.beacon.host_id);
    const action = resolveDiscoveredPeerConnectAction({
      hostId: p.beacon.host_id,
      lanAddr: p.addr,
      requiresPin: p.beacon.requires_pin,
      matchedBookmark: matchedBm,
      peerCode: matchedBm ? extractBookmarkPeerCode(matchedBm) : null,
      smartConnectAvailable,
    });
    dispatchConnectAction(displayLanName, action);
  };

  const filteredUnconnectedBookmarks = unconnectedBookmarks.filter(
    (bm) =>
      matchesGroupFilter(bm.host_id) &&
      (matchesQuery(resolveDisplayName(bm.host_id, bm.host_name)) ||
        matchesQuery(bm.host_name) ||
        matchesQuery(bm.addr) ||
        matchesQuery(bm.peer_code ?? "") ||
        matchesQuery(formatBookmarkAddressLabel(bm)))
  );

  const mobileFilters = isMobile ? [
    { id: "all", name: t("mobile.filterAll"), count: totalDevices },
    ...customGroups.map(group => ({
      id: group.id, name: group.name,
      count: assignableDevices.filter(device => isDeviceInGroup(device.id, group.id)).length,
    })),
    ...(emulatorSupportEnabled
      ? [{ id: "vm", name: t("mobile.filterVm"), count: vmHostEntries.length }]
      : []),
    { id: "desktop", name: t("mobile.filterDesktop"), count: totalDesktops },
    { id: "phone", name: t("mobile.filterPhone"), count: totalPhones },
    { id: "history", name: t("mobile.filterHistory"), count: unconnectedDiscovered.length + unconnectedBookmarks.length },
  ] : [];
  const currentFilter = mobileFilters.find(filter => filter.id === effectiveFilter);

  if (agentOnlyModeEnabled) {
    return (
      <div className="kr-devices-layout">
        <section className={"kr-dashboard kr-scroll" + (isMobile ? " ku-mobile-dashboard" : "")}>
          <div className="mx-auto flex w-full max-w-xl flex-col gap-4 py-8">
            <Card className="p-6 shadow-none" style={{ display: "flex", flexDirection: "column", gap: 16 }}>
              <div style={{ display: "flex", alignItems: "flex-start", gap: 12 }}>
                <div
                  style={{
                    width: 42,
                    height: 42,
                    borderRadius: 11,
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
                  <div style={{ fontSize: 16, fontWeight: 700, color: "var(--text-strong)" }}>
                    {t("kuku.agentOnlyHomeTitle")}
                  </div>
                  <p style={{ marginTop: 6, fontSize: 13, color: "var(--text-secondary)", lineHeight: 1.55 }}>
                    {t("kuku.agentOnlyHomeDesc")}
                  </p>
                </div>
              </div>

              <div
                style={{
                  borderRadius: 10,
                  padding: "12px 14px",
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--border-subtle)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 6,
                  fontSize: 12,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                  <span style={{ fontWeight: 700, color: "var(--text-strong)" }}>
                    {t("kuku.agentOnlyHomeLocalInfoTitle")}
                  </span>
                  <span className={`kr-status-pill ${agentHostStatus?.listening ? "online" : "offline"}`}>
                    {agentHostStatus?.listening
                      ? t("kuku.agentOnlyHomeHostingReady", { port: agentHostStatus.krp_port })
                      : t("kuku.agentOnlyHomeHostingPaused")}
                  </span>
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: "4px 12px", color: "var(--text-secondary)" }}>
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

              <div style={{ display: "flex", justifyContent: "flex-end" }}>
                <Button
                  type="button"
                  onClick={() => {
                    if (onOpenSecuritySettings) {
                      onOpenSecuritySettings();
                    } else {
                      onOpenAgentSettings();
                    }
                  }}
                >
                  {t("kuku.agentOnlyHomeUnlockBtn")}
                </Button>
              </div>
            </Card>
          </div>
        </section>
      </div>
    );
  }

  return (
    <div className="kr-devices-layout">
      {/* Desktop Middle Filter Column (matches Desktop prototype) */}
      <aside className="kr-filter-col">
        <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "0 6px 8px" }}>
            <span style={{ fontSize: 16, fontWeight: 700, color: "var(--text-strong)" }}>
              {t("mobile.filterTitle")}
            </span>
            <Button variant="outline" size="sm"
              type="button"
              className="kr-btn"
              style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11.5 }}
              onClick={() => setGroupModalOpen(true)}
            >
              <GroupFolderIcon size={13} />
              <span>{t("mobile.groupEditBtn")}</span>
            </Button>
          </div>

          <Button variant="ghost" size="sm"
            className={`kr-filter-btn ${effectiveFilter === "all" ? "active" : ""}`}
            onClick={() => setDeviceFilter("all")}
          >
            <span style={{ fontSize: 13.5, fontWeight: 600 }}>{t("mobile.filterAll")}</span>
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
              {t("mobile.filterAllSub", { total: totalDevices, online: onlineDevices })}
            </span>
          </Button>

          {customGroups.map((grp) => {
            const grpCount = assignableDevices.filter((d) => isDeviceInGroup(d.id, grp.id)).length;
            return (
              <Button variant="ghost" size="sm"
                key={grp.id}
                className={`kr-filter-btn ${effectiveFilter === grp.id ? "active" : ""}`}
                onClick={() => setDeviceFilter(grp.id)}
              >
                <span style={{ fontSize: 13.5, fontWeight: 600 }}>{grp.name}</span>
                <span style={{ fontSize: 11, color: "var(--text-muted)" }}>({grpCount})</span>
              </Button>
            );
          })}

          {emulatorSupportEnabled && (
          <Button variant="ghost" size="sm"
            className={`kr-filter-btn ${effectiveFilter === "vm" ? "active" : ""}`}
            onClick={() => setDeviceFilter("vm")}
          >
            <span style={{ fontSize: 13.5, fontWeight: 600 }}>{t("mobile.filterVm")}</span>
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
              {t("mobile.filterVmSub", { hosts: vmHostEntries.length, vms: totalVms })}
            </span>
          </Button>
          )}

          <Button variant="ghost" size="sm"
            className={`kr-filter-btn ${effectiveFilter === "desktop" ? "active" : ""}`}
            onClick={() => setDeviceFilter("desktop")}
          >
            <span style={{ fontSize: 13.5, fontWeight: 600 }}>{t("mobile.filterDesktop")}</span>
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
              {t("mobile.filterDesktopSub", { pcs: totalDesktops })}
            </span>
          </Button>

          <Button variant="ghost" size="sm"
            className={`kr-filter-btn ${effectiveFilter === "phone" ? "active" : ""}`}
            onClick={() => setDeviceFilter("phone")}
          >
            <span style={{ fontSize: 13.5, fontWeight: 600 }}>{t("mobile.filterPhone")}</span>
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
              {t("mobile.filterPhoneSub", { phones: totalPhones })}
            </span>
          </Button>

          <Button variant="ghost" size="sm"
            className={`kr-filter-btn ${effectiveFilter === "history" ? "active" : ""}`}
            onClick={() => setDeviceFilter("history")}
          >
            <span style={{ fontSize: 13.5, fontWeight: 600 }}>{t("mobile.filterHistory")}</span>
            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
              {t("mobile.filterHistorySub", {
                nodes: unconnectedDiscovered.length + unconnectedBookmarks.length,
              })}
            </span>
          </Button>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <Button variant="default" size="sm" className="kr-btn primary" style={{ width: "100%", height: 38 }} onClick={onOpenAddModal}>
            + {t("mobile.addDeviceBtn")}
          </Button>
          {activeOutgoingCount > 0 && onDisconnectAllHosts && (
            <Button
              variant="outline"
              size="sm"
              type="button"
              className="kr-btn text-destructive border-[var(--destructive-border)] hover:bg-[var(--destructive-soft)] hover:text-destructive"
              style={{ width: "100%", height: 34 }}
              onClick={onDisconnectAllHosts}
            >
              <Unplug className="size-3.5 shrink-0" aria-hidden="true" />
              <span className="truncate">{t("desk.disconnectAllCount", { count: activeOutgoingCount })}</span>
            </Button>
          )}
        </div>
      </aside>

      {/* Main Content Area (Desktop & Mobile unified cards) */}
      <section className={"kr-dashboard kr-scroll" + (isMobile ? " ku-mobile-dashboard" : "")}>
        {/* Mobile Horizontal Filter Chips (matches Mobile prototype top pill strip) */}
        {isMobile ? (
          <div className="ku-mobile-device-bar">
            <div className="flex min-w-0 items-center gap-2">
              <div className="relative min-w-0 flex-1">
                <Search className="pointer-events-none absolute left-3 top-3 size-4 text-muted-foreground" aria-hidden="true" />
                <Input type="search" className="h-10 pl-9" value={searchQuery}
                  onChange={event => setSearchQuery(event.target.value)}
                  placeholder={t("desk.mobileSearch")} aria-label={t("mobile.searchPlaceholder")} />
              </div>
              <Button type="button" className="h-10 gap-1" aria-label={t("mobile.addDeviceBtn")} onClick={onOpenAddModal}>
                <RemoteAssistPlusIcon size={16} />
                {t("mobile.addDeviceShortBtn")}
              </Button>
              <DropdownMenu>
                <DropdownMenuTrigger asChild>
                  <Button type="button" variant="outline" size="icon" className="size-10"
                    data-device-actions aria-label={t("desk.deviceActions")}>
                    <Ellipsis aria-hidden="true" />{onOpenPortMapping && renderPortMappingBadge(portMappingTotalActiveCount)}
                  </Button>
                </DropdownMenuTrigger>
                <DropdownMenuContent align="end" className="ku-mobile-popover min-w-48">
                  <DropdownMenuItem onSelect={() => onRefreshSync()}>
                    <RefreshCw />{t("desk.mobileRefresh")}
                  </DropdownMenuItem>
                  <DropdownMenuItem onSelect={() => setGroupModalOpen(true)}>
                    <GroupFolderIcon size={16} />{t("mobile.groupEditBtn")}
                  </DropdownMenuItem>
                  {(hasWirelessSecondDisplayTarget && onOpenWirelessSecondDisplay || onOpenPortMapping) &&
                    <DropdownMenuSeparator />}
                  {hasWirelessSecondDisplayTarget && onOpenWirelessSecondDisplay && (
                    <DropdownMenuItem onSelect={() => onOpenWirelessSecondDisplay(undefined)}>
                      <WirelessSecondDisplayIcon size={16} />{t("secondDisplay.title")}
                    </DropdownMenuItem>
                  )}
                  {onOpenPortMapping && (
                    <DropdownMenuItem onSelect={() => onOpenPortMapping(undefined)}>
                      <PortMappingIcon size={16} />{t("portMapping.panelTitle")}
                      {renderPortMappingBadge(portMappingTotalActiveCount)}
                    </DropdownMenuItem>
                  )}
                  {activeOutgoingCount > 0 && onDisconnectAllHosts && (
                    <>
                      <DropdownMenuSeparator />
                      <DropdownMenuItem
                        variant="destructive"
                        onSelect={() => {
                          triggerHapticSafe("medium");
                          onDisconnectAllHosts();
                        }}
                      >
                        <Unplug />
                        <span>{t("desk.disconnectAllCount", { count: activeOutgoingCount })}</span>
                      </DropdownMenuItem>
                    </>
                  )}
                </DropdownMenuContent>
              </DropdownMenu>
            </div>
            <div className="flex min-w-0 flex-wrap items-center justify-between gap-x-2 gap-y-1">
              <div className="flex min-w-0 items-center gap-1.5">
                <DropdownMenu>
                  <DropdownMenuTrigger asChild>
                    <Button type="button" variant="ghost" data-device-filter
                      className="h-10 min-w-0 max-w-[min(100%,11.5rem)] gap-1.5 px-1.5 text-sm"
                      aria-label={t("desk.filterMobile") + ": " + currentFilter?.name}>
                      <span className="truncate">{currentFilter?.name}</span>
                      <span className="shrink-0 tabular-nums text-muted-foreground">{currentFilter?.count}</span>
                      <ChevronDown className="shrink-0" aria-hidden="true" />
                    </Button>
                  </DropdownMenuTrigger>
                  <DropdownMenuContent align="start" className="ku-mobile-popover min-w-60">
                    <DropdownMenuLabel>{t("desk.filterMobile")}</DropdownMenuLabel>
                    <DropdownMenuRadioGroup value={effectiveFilter} onValueChange={setDeviceFilter}>
                      {mobileFilters.map(({id, name, count}) => (
                        <DropdownMenuRadioItem key={id} value={id}>
                          <span className="min-w-0 flex-1 break-words">{name}</span>
                          <span className="tabular-nums text-muted-foreground">{count}</span>
                        </DropdownMenuRadioItem>
                      ))}
                    </DropdownMenuRadioGroup>
                    <DropdownMenuSeparator />
                    <DropdownMenuItem onSelect={() => setGroupModalOpen(true)}>
                      <GroupFolderIcon size={15} />
                      {t("desk.groups")}
                    </DropdownMenuItem>
                  </DropdownMenuContent>
                </DropdownMenu>
                <Button
                  type="button"
                  variant="outline"
                  size="sm"
                  data-device-groups
                  className="h-8 shrink-0 gap-1 rounded-full px-2.5 text-xs font-medium"
                  aria-label={t("mobile.groupEditBtn")}
                  onClick={() => setGroupModalOpen(true)}
                >
                  <GroupFolderIcon size={14} />
                  <span className="whitespace-nowrap">{t("mobile.groupEditBtn")}</span>
                </Button>
              </div>
              {agentHostStatus?.supported && (
                <Button type="button" variant="ghost" size="sm" data-host-privacy
                  title={t("mobile.agentQuickManage")} className="ml-auto h-auto min-h-10 max-w-full gap-1.5 whitespace-nowrap px-1 text-xs font-normal text-muted-foreground"
                  onClick={onOpenAgentSettings}>
                  <span className={"size-2 shrink-0 rounded-full " + (agentHostStatus.listening ? "bg-emerald-600" : "bg-muted-foreground/60")} />
                  {agentHostStatus.listening
                    ? t("mobile.agentQuickReady", { port: agentHostStatus.krp_port })
                    : t("mobile.agentQuickPaused")}
                  <span aria-hidden="true">›</span>
                </Button>
              )}
            </div>
          </div>
        ) : (
          <div className="kr-toolbar" style={{ flexWrap: "wrap" }}>
            <div style={{ flex: "1 1 160px", minWidth: 140, position: "relative", display: "flex", alignItems: "center" }}>
              <span style={{ position: "absolute", left: 11, color: "var(--text-muted)", pointerEvents: "none", display: "flex" }}>
                <SearchIcon size={15} />
              </span>
              <Input
                className="kr-input"
                style={{ paddingLeft: 34 }}
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder={t("mobile.searchPlaceholder")}
              />
            </div>
            <Button variant="default" size="sm"
              type="button"
              className="kr-btn primary"
              title={t("mobile.addDeviceBtn")}
              aria-label={t("mobile.addDeviceBtn")}
              onClick={onOpenAddModal}
              style={{ height: 36, padding: "0 10px", gap: 4, flexShrink: 0 }}
            >
              <RemoteAssistPlusIcon size={14} />
              <span>{t("mobile.addDeviceShortBtn")}</span>
            </Button>
            {hasWirelessSecondDisplayTarget && onOpenWirelessSecondDisplay && (
              <Button variant="outline" size="sm"
                type="button"
                className="kr-btn"
                title={t("secondDisplay.title")}
                aria-label={t("secondDisplay.title")}
                onClick={() => onOpenWirelessSecondDisplay(undefined)}
                style={{ height: 36, padding: "0 10px", gap: 5, flexShrink: 0 }}
              >
                <WirelessSecondDisplayIcon size={15} />
                <span className="kr-hide-mobile">{t("secondDisplay.shortBtn")}</span>
              </Button>
            )}
            {onOpenPortMapping && (
              <Button variant="outline" size="sm"
                type="button"
                className="kr-btn"
                title={t("portMapping.panelTitle")}
                aria-label={t("portMapping.panelTitle")}
                onClick={() => onOpenPortMapping(undefined)}
                style={{ height: 36, padding: "0 10px", gap: 5, flexShrink: 0 }}
              >
                <PortMappingIcon size={14} />
                <span>{t("portMapping.entryBtn")}</span>
                {renderPortMappingBadge(portMappingTotalActiveCount)}
              </Button>
            )}
            <Button variant="outline" size="sm"
              type="button"
              className="kr-btn"
              onClick={() => setGroupModalOpen(true)}
              style={{ height: 36, padding: "0 10px", gap: 5, flexShrink: 0 }}
            >
              <GroupFolderIcon size={14} />
              <span>{t("mobile.groupEditBtn")}</span>
            </Button>
            <Button variant="outline" size="sm"
              type="button"
              className="kr-btn"
              onClick={() => setBatchOtaOpen(true)}
              style={{ height: 36, padding: "0 10px", gap: 5, flexShrink: 0 }}
            >
              <span>{t("batchOta.entryBtn")}</span>
            </Button>
            <Button variant="outline" size="sm" type="button" className="kr-btn" onClick={onRefreshSync} style={{ height: 36, padding: "0 10px", flexShrink: 0 }}>
              {t("mobile.batchControlsBtn")}
            </Button>
          </div>
        )}

        {/* Cloud Auto-Discovery Hero Banner if neither signed in nor Private Cloud configured */}
        {effectiveCloudEnabled && !account?.signed_in && !privateCloud?.enabled && (
          <Card className="gap-4 p-4">
            <div>
              <h3 className="text-sm font-semibold">{t(isMobile ? "desk.guestDevices" : "hosts.signInPromptTitle")}</h3>
              <p className="mt-1 text-sm leading-5 text-muted-foreground">{t(isMobile ? "desk.guestOptions" : "hosts.signInPromptDesc")}</p>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {!isMobile && (
                <Button type="button" onClick={() => onOpenAuthModal("qr")}>{t("kuku.modeQrTab")}</Button>
              )}
              <Button type="button" variant={isMobile ? "default" : "outline"} onClick={() => onOpenAuthModal("login")}>
                {t("app.modeLogin")}
              </Button>
              <Button type="button" variant="outline" onClick={() => onOpenAuthModal("register")}>
                {t("app.modeRegister")}
              </Button>
              <Button
                type="button"
                variant="ghost"
                onClick={() => (onOpenRelaySettings ? onOpenRelaySettings() : onOpenAgentSettings())}
              >
                {t("app.configureSelfHostedRelayBtn")}
              </Button>
            </div>
          </Card>
        )}

        {/* Section 1: Grouped KuKuVM Emulator Hosts */}
        {showVmSection && (() => {
          const filteredVmEntries = vmHostEntries.filter((entry) => {
            const id = entry.kind === "connected" ? entry.host.host_id : entry.node.device_id;
            if (!matchesGroupFilter(id)) return false;
            const name = entry.kind === "connected" ? entry.host.host_name : entry.node.display_name;
            const targets = entry.kind === "connected" ? entry.host.targets : entry.node.targets;
            return matchesQuery(name) || targets.some((tg) => matchesQuery(tg.name));
          });
          if (filteredVmEntries.length === 0) return null;
          const { online: onlineVmHosts, offline: offlineVmHosts } = partitionOnlineOffline(
            filteredVmEntries,
            unifiedHostSortMeta
          );
          const renderVmHostGroup = (entry: UnifiedHostGroup) => {
              const groupId = entry.kind === "connected" ? entry.host.host_id : entry.node.device_id;
              const hostName = entry.kind === "connected" ? entry.host.host_name : entry.node.display_name;
              const subLine =
                entry.kind === "connected"
                  ? transportBadgeText(
                      t,
                      entry.host.transport_kind,
                      entry.host.rtt_ms,
                      isMobile,
                      isHostOnLan(entry.host),
                      entry.host.direct_network === "overlay" || isOverlayMeshAddr(entry.host.addr)
                    )
                  : entry.node.online
                  ? t("hosts.targetsCount", { count: entry.node.targets.length })
                  : t("hosts.nodeOffline");
              const targets = sortDevicesByPriority(
                entry.kind === "connected" ? entry.host.targets : entry.node.targets,
                (tg) => ({
                  online: tg.status === "running" || tg.status === "online",
                  connected: entry.kind === "connected",
                  title: tg.name,
                })
              );
              const onlineCount = targets.filter((tg) => tg.status === "running" || tg.status === "online").length;
              const isHostOffline = entry.kind === "cloud" && !entry.node.online;
              const isCollapsed = collapsedGroups[groupId] ?? isHostOffline;

              return (
                <div key={groupId} className="kr-host-group">
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 10,
                      cursor: "pointer",
                    }}
                    onClick={() => toggleGroupCollapse(groupId, isHostOffline)}
                  >
                    <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
                      <KukuLogo size={32} />
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 14, fontWeight: 700, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {hostName}
                        </div>
                        <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>{subLine}</div>
                      </div>
                    </div>
                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexShrink: 0 }}>
                      {discoveredById.has(groupId) && (
                        isOverlayMeshAddr(discoveredById.get(groupId)?.addr) ? (
                          <span className="kr-pro-transport-chip p2p">{t("hosts.badgeOverlayShort")}</span>
                        ) : (
                          <span className="kr-status-pill online">{t("hosts.lanReadyBadge")}</span>
                        )
                      )}
                      <span className={`kr-status-pill ${onlineCount > 0 ? "online" : "offline"}`}>
                        {t("mobile.hostGroupOnline", { online: onlineCount, total: targets.length })}
                      </span>
                      <span style={{ fontSize: 13, color: "var(--text-secondary)" }}>{isCollapsed ? "▸" : "▾"}</span>
                    </div>
                  </div>

                  {!isCollapsed && (
                    <>
                      <div className="kr-vm-grid">
                        {targets
                          .filter((tg) => matchesQuery(hostName) || matchesQuery(tg.name))
                          .map((tg) => {
                            const isLive = tg.status === "running" || tg.status === "online";
                            const thumb =
                              entry.kind === "connected" &&
                              shouldShowDesktopThumbnail(entry.host.host_id, hostSessionScopes)
                                ? thumbnails[`${entry.host.host_id}:${tg.id}`]
                                : undefined;
                            const openTargetFromCard = () => {
                              if (entry.kind === "connected") {
                                onEnterVmControl(entry.host.host_id, tg);
                              } else if (entry.node.online) {
                                onEnterCloudTarget(entry.node, tg.id, "window");
                              } else {
                                triggerHapticSafe("light");
                                onShowToast?.(t("hosts.offlineTapManageHint"));
                                openManageSheet({ kind: "cloud", node: entry.node, isDesktop: false });
                              }
                            };

                            const vmRowKey =
                              entry.kind === "connected"
                                ? `vm:${entry.host.host_id}:${tg.id}`
                                : `vmcloud:${entry.node.device_id}:${tg.id}`;
                            return (
                              <SwipeableDeviceRow
                                key={tg.id}
                                rowKey={vmRowKey}
                                openKey={swipedRowKey}
                                onOpenKeyChange={setSwipedRowKey}
                                deleting={deletingRowKey === vmRowKey}
                                manageLabel={t("hosts.manageAction")}
                                deleteLabel={
                                  entry.kind === "connected"
                                    ? t("hosts.disconnectBtn")
                                    : t("hosts.deleteAction")
                                }
                                onManage={() => {
                                  if (entry.kind === "connected") {
                                    openManageSheet({
                                      kind: "connected",
                                      host: entry.host,
                                      target: tg,
                                      isDesktop: false,
                                    });
                                  } else {
                                    openManageSheet({
                                      kind: "cloud",
                                      node: entry.node,
                                      isDesktop: false,
                                    });
                                  }
                                }}
                                onDelete={() => {
                                  if (entry.kind === "connected") {
                                    onDisconnectHost(entry.host.host_id);
                                  } else {
                                    openManageSheet(
                                      {
                                        kind: "cloud",
                                        node: entry.node,
                                        isDesktop: false,
                                      },
                                      true
                                    );
                                  }
                                }}
                                onTap={openTargetFromCard}
                              >
                              <div className="kr-vm-card kr-mobile-direct-card">
                                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                                  <div style={{ display: "flex", alignItems: "center", gap: 9, minWidth: 0 }}>
                                    <span className="kr-show-mobile" style={{ flexShrink: 0 }}>
                                      <KukuLogo size={26} />
                                    </span>
                                    <div style={{ minWidth: 0 }}>
                                      <div style={{ fontSize: 13.5, fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                                        {tg.name}
                                      </div>
                                      <div className="kr-show-mobile" style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                        {tg.resolution[0]}×{tg.resolution[1]} · {tg.refresh_rate}Hz
                                      </div>
                                    </div>
                                  </div>
                                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                                    <span className={`kr-status-pill ${isLive ? "online" : "offline"}`}>
                                      {isLive ? t("hosts.onlineLabel") : t("hosts.nodeOffline")}
                                    </span>
                                    <span className="kr-show-mobile" style={{ fontSize: 14, color: "var(--text-muted)" }}>
                                      ›
                                    </span>
                                  </div>
                                </div>

                                <div
                                  role="button"
                                  tabIndex={0}
                                  onClick={(e) => {
                                    e.stopPropagation();
                                    openTargetFromCard();
                                  }}
                                  onKeyDown={(e) => {
                                    if (e.key === "Enter" || e.key === " ") {
                                      e.preventDefault();
                                      openTargetFromCard();
                                    }
                                  }}
                                  className={`kr-vm-preview kr-hide-mobile ${isLive && thumb ? "has-thumb" : isLive ? "" : "offline"}`}
                                  style={{ cursor: "pointer" }}
                                >
                                  {isLive && thumb ? (
                                    <img src={thumb} alt={tg.name} className="kr-vm-thumb-img" />
                                  ) : isLive ? (
                                    <div
                                      style={{
                                        width: "100%",
                                        height: "100%",
                                        display: "flex",
                                        alignItems: "center",
                                        justifyContent: "center",
                                      }}
                                    >
                                      <KukuLogo size={38} />
                                    </div>
                                  ) : (
                                    <div
                                      style={{
                                        width: "100%",
                                        height: "100%",
                                        display: "flex",
                                        alignItems: "center",
                                        justifyContent: "center",
                                      }}
                                    >
                                      <OfflineScreenArt size={42} />
                                    </div>
                                  )}
                                </div>

                                {/* Desktop Only: Remote Control + Outer Boot/Stop Buttons (hidden on mobile per UX spec) */}
                                <div className="kr-hide-mobile" style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                                  {entry.kind === "connected" ? (
                                    <>
                                      <Button variant="default" size="sm"
                                        className="kr-btn primary"
                                        style={{ flex: 1 }}
                                        onClick={() => onEnterVmControl(entry.host.host_id, tg)}
                                      >
                                        {t("hosts.watchStream")}
                                      </Button>
                                      {tg.capabilities.android?.supports_vm_lifecycle && (
                                        <Button variant="outline" size="sm"
                                          className="kr-btn"
                                          onClick={() =>
                                            onControlTarget(entry.host.host_id, tg.id, isLive ? "stop" : "start")
                                          }
                                        >
                                          {isLive ? t("hosts.stopTarget") : t("hosts.startTarget")}
                                        </Button>
                                      )}
                                    </>
                                  ) : (
                                    <Button variant="default" size="sm"
                                      className="kr-btn primary"
                                      style={{ width: "100%" }}
                                      disabled={!entry.node.online || connecting}
                                      onClick={() => onEnterCloudTarget(entry.node, tg.id, "window")}
                                    >
                                      {t("hosts.watchStream")}
                                    </Button>
                                  )}
                                </div>
                              </div>
                              </SwipeableDeviceRow>
                            );
                          })}
                      </div>

                      {entry.kind === "connected" && (
                        <div style={{ display: "flex", justifyContent: "flex-end", gap: 10, fontSize: 11.5 }}>
                          <Button variant="outline" size="sm" className="kr-btn" onClick={() => onRefreshHostTargets(entry.host.host_id)}>
                            {t("hosts.refreshBtn")}
                          </Button>
                          <Button variant="destructive" size="sm" className="kr-btn danger" onClick={() => onDisconnectHost(entry.host.host_id)}>
                            {t("hosts.disconnectBtn")}
                          </Button>
                        </div>
                      )}
                    </>
                  )}
                </div>
              );
          };
          return (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {onlineVmHosts.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                  <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                    <span className="size-2 rounded-full bg-emerald-600 dark:bg-emerald-400" />
                    <span>{t("hosts.subgroupOnline", { count: onlineVmHosts.length })}</span>
                  </div>
                  {onlineVmHosts.map(renderVmHostGroup)}
                </div>
              )}
              {offlineVmHosts.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 8, opacity: 0.85 }}>
                  <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                    <span className="size-2 rounded-full bg-muted-foreground/65" />
                    <span>{t("hosts.subgroupOffline", { count: offlineVmHosts.length })}</span>
                  </div>
                  {offlineVmHosts.map(renderVmHostGroup)}
                </div>
              )}
            </div>
          );
        })()}

        {/* Section 1.5: Windows & macOS Controlled Desktop PCs */}
        {showDesktopSection && (() => {
          const filteredDesktops = desktopHostEntries.filter((entry) => {
            const id = entry.kind === "connected" ? entry.host.host_id : entry.node.device_id;
            if (!matchesGroupFilter(id)) return false;
            const lbl = entry.kind === "connected" ? entry.host.host_name : entry.node.display_name;
            return matchesQuery(lbl);
          });
          if (filteredDesktops.length === 0) return null;
          const { online: onlineDesktops, offline: offlineDesktops } = partitionOnlineOffline(
            filteredDesktops,
            unifiedHostSortMeta
          );
          const renderDesktopCard = (entry: UnifiedHostGroup) => {
                if (entry.kind === "connected") {
                  const targets = entry.host.targets;
                  const primaryTarget = targets[0];
                  const isTerminalOnly = isTerminalOnlyConnected(
                    entry.host.host_id,
                    hostSessionScopes
                  );
                  const thumb =
                    primaryTarget &&
                    shouldShowDesktopThumbnail(entry.host.host_id, hostSessionScopes)
                      ? thumbnails[`${entry.host.host_id}:${primaryTarget.id}`]
                      : undefined;
                  const connRowKey = `conn:${entry.host.host_id}`;
                  const displayHostName = resolveDisplayName(entry.host.host_id, entry.host.host_name);
                  return (
                    <SwipeableDeviceRow
                      key={entry.host.host_id}
                      rowKey={connRowKey}
                      openKey={swipedRowKey}
                      onOpenKeyChange={setSwipedRowKey}
                      deleting={deletingRowKey === connRowKey}
                      manageLabel={t("hosts.manageAction")}
                      deleteLabel={t("hosts.disconnectBtn")}
                      onManage={() => {
                        if (primaryTarget) {
                          openManageSheet({
                            kind: "connected",
                            host: entry.host,
                            target: primaryTarget,
                            isDesktop: true,
                          });
                        }
                      }}
                      onDelete={() => {
                        onDisconnectHost(entry.host.host_id);
                      }}
                      onTap={() => {
                        if (primaryTarget) onEnterVmControl(entry.host.host_id, primaryTarget);
                      }}
                    >
                    <div className="kr-phone-card kr-mobile-direct-card">
                      <div
                        className="kr-phone-thumb kr-hide-mobile"
                        style={{ overflow: "hidden", cursor: primaryTarget ? "pointer" : "default" }}
                        onClick={() => {
                          if (primaryTarget) {
                            if (isTerminalOnly) {
                              onSelectConnectedTarget(entry.host, primaryTarget, "terminal");
                            } else {
                              onEnterVmControl(entry.host.host_id, primaryTarget);
                            }
                          }
                        }}
                      >
                        {thumb ? (
                          <img
                            src={thumb}
                            alt={displayHostName}
                            style={{ width: "100%", height: "100%", objectFit: "cover", display: "block" }}
                          />
                        ) : isTerminalOnly ? (
                          <SquareTerminal size={24} />
                        ) : (
                          <DeviceGlyph marker={markerForDevice(entry)} size={26} />
                        )}
                      </div>
                      <span className="kr-mobile-device-badge kr-show-mobile">
                        <DeviceGlyph marker={markerForDevice(entry)} size={20} />
                      </span>
                      <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 6 }}>
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6, minWidth: 0 }}>
                          <span style={{ flex: "1 1 auto", minWidth: 0, fontSize: 13.5, fontWeight: 700, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {displayHostName}
                          </span>
                          <div style={{ display: "flex", alignItems: "center", gap: 5, flexShrink: 0 }}>
                            {(() => {
                              const chip = resolveHostTransportSummary(t, entry.host, {
                                compact: true,
                                includeRtt: true,
                              });
                              return (
                                <span className={`kr-pro-transport-chip ${chip.tone}`}>
                                  {chip.label}
                                </span>
                              );
                            })()}
                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-show-mobile ku-row-more" aria-label={t("desk.mobileManage")}
                              onClick={(e) => {
                                e.stopPropagation();
                                if (primaryTarget) {
                                  openManageSheet({
                                    kind: "connected",
                                    host: entry.host,
                                    target: primaryTarget,
                                    isDesktop: true,
                                  });
                                }
                              }}
                            >
                              <Ellipsis aria-hidden="true" />
                            </Button>
                          </div>
                        </div>
                        <div className="kr-show-mobile" style={{ fontSize: 11.5, color: "var(--text-secondary)", alignItems: "center", justifyContent: "space-between" }}>
                          <span>{t("hosts.bgKeepaliveHint")}</span>
                          <span style={{ color: "var(--accent-text)", fontWeight: 600 }}>{t("hosts.tapToControl")} ›</span>
                        </div>
                        <div className="kr-hide-mobile" style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                          {targets.map((tg) => (
                            <Button variant="default" size="sm"
                              key={tg.id}
                              className="kr-btn primary"
                              onClick={() => onEnterVmControl(entry.host.host_id, tg)}
                            >
                              {targets.length > 1 ? tg.name : t("hosts.watchStream")}
                            </Button>
                          ))}
                          {primaryTarget &&
                            isDesktopTargetSecondDisplayEligible(primaryTarget) &&
                            onOpenWirelessSecondDisplay && (
                              <Button
                                variant="outline"
                                size="sm"
                                className="kr-btn"
                                onClick={() => onOpenWirelessSecondDisplay(entry.host.host_id)}
                              >
                                <WirelessSecondDisplayIcon size={14} />
                                {t("secondDisplay.shortBtn")}
                              </Button>
                            )}
                          {primaryTarget && (
                            <>
                              <Button
                                variant="outline"
                                size="sm"
                                type="button"
                                className="kr-btn"
                                onClick={() =>
                                  onSelectConnectedTarget(entry.host, primaryTarget, "transfer")
                                }
                              >
                                {t("mobile.tabTools")}
                              </Button>
                              <PluginActionSlot
                                slot="device.row.desktop"
                                variant="dashboard-row"
                                ctx={{
                                  t,
                                  deviceId: entry.host.host_id,
                                  online: true,
                                  connected: true,
                                  isDesktop: true,
                                  supportsSecondDisplay: isDesktopTargetSecondDisplayEligible(primaryTarget),
                                  portMappingCount: portMappingActiveCountByDevice?.[entry.host.host_id] ?? 0,
                                  onOpenSecondDisplay: onOpenWirelessSecondDisplay
                                    ? () => onOpenWirelessSecondDisplay(entry.host.host_id)
                                    : undefined,
                                  onOpenPortMapping: onOpenPortMapping
                                    ? () =>
                                        onOpenPortMapping(entry.host.host_id, {
                                          autoConnectIfOnline: true,
                                        })
                                    : undefined,
                                  onOpenTerminal: () =>
                                    onSelectConnectedTarget(entry.host, primaryTarget, "terminal"),
                                  onOpenTransfer: () =>
                                    onSelectConnectedTarget(entry.host, primaryTarget, "transfer"),
                                }}
                              />
                            </>
                          )}
                          <Button variant="destructive" size="sm" className="kr-btn danger" onClick={() => onDisconnectHost(entry.host.host_id)}>
                            {t("hosts.disconnectBtn")}
                          </Button>
                        </div>
                      </div>
                    </div>
                    </SwipeableDeviceRow>
                  );
                }

                const n = entry.node;
                const canStreamDesktop = n.online && n.krp_port > 0;
                const cloudRowKey = `cloud:${n.device_id}`;
                const displayNodeName = resolveDisplayName(n.device_id, n.display_name);
                return (
                  <SwipeableDeviceRow
                    key={n.device_id}
                    rowKey={cloudRowKey}
                    openKey={swipedRowKey}
                    onOpenKeyChange={setSwipedRowKey}
                    deleting={deletingRowKey === cloudRowKey}
                    manageLabel={t("hosts.manageAction")}
                    deleteLabel={t("hosts.deleteAction")}
                    onManage={() => openManageSheet({ kind: "cloud", node: n, isDesktop: true })}
                    onDelete={() => openManageSheet({ kind: "cloud", node: n, isDesktop: true }, true)}
                    onTap={() => {
                      if (canStreamDesktop) {
                        onConnectCloudNode(n, n.targets[0]?.id);
                      } else {
                        triggerHapticSafe("light");
                        onShowToast?.(
                          n.online ? t("hosts.hostPausedTapHint") : t("hosts.offlineTapManageHint")
                        );
                        openManageSheet({ kind: "cloud", node: n, isDesktop: true });
                      }
                    }}
                  >
                  <div className="kr-phone-card kr-mobile-direct-card">
                    <div className="kr-phone-thumb kr-hide-mobile">
                      {n.online ? <DeviceGlyph marker={markerForDevice(entry)} size={26} /> : <OfflineScreenArt size={26} />}
                    </div>
                    <span className="kr-mobile-device-badge kr-show-mobile">
                      <DeviceGlyph marker={markerForDevice(entry)} size={20} />
                    </span>
                    <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 6 }}>
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                        <span className="grid min-w-0 gap-0.5">
<span style={{ fontSize: 13.5, fontWeight: 700, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {displayNodeName}
                        </span>
                            <span className="kr-show-mobile truncate text-xs text-muted-foreground">{markerCaption(markerForDevice(entry), n.os_platform)}</span>
                          </span>
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                          {isOverlayReachableForCloudNode(n) && (
                            <span className="kr-pro-transport-chip p2p">{t("hosts.badgeOverlayShort")}</span>
                          )}
                          <span className={`kr-status-pill ${n.online ? "online" : "offline"}`}>
                            {n.online ? t("hosts.onlineLabel") : t("hosts.nodeOffline")}
                          </span>
                          <Button variant="ghost" size="sm"
                            type="button"
                            className="kr-show-mobile ku-row-more" aria-label={t("desk.mobileManage")}
                            onClick={(e) => {
                              e.stopPropagation();
                              openManageSheet({
                                kind: "cloud",
                                node: n,
                                isDesktop: true,
                              });
                            }}
                          >
                            <Ellipsis aria-hidden="true" />
                          </Button>
                        </div>
                      </div>
                      {n.online && n.krp_port <= 0 && (
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                          {t("kuku.desktopSignedInNoHost")}
                        </div>
                      )}
                      <div className="kr-hide-mobile" style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                        {canWakeCloudNode(n) ? (
                          <Button
                            type="button"
                            variant="default"
                            size="sm"
                            className="kr-btn primary"
                            disabled={wakingDeviceId === n.device_id}
                            onClick={() => void triggerWolForNode(n)}
                          >
                            {wakingDeviceId === n.device_id ? (
                              <LoaderCircle className="size-3.5 animate-spin" aria-hidden="true" />
                            ) : (
                              <Power className="size-3.5" aria-hidden="true" />
                            )}
                            <span>
                              {wakingDeviceId === n.device_id
                                ? t("bento.wolWakingBtn")
                                : t("bento.wolWakeBtn")}
                            </span>
                          </Button>
                        ) : (
                          <Button variant="default" size="sm"
                            className="kr-btn primary"
                            disabled={!canStreamDesktop || connecting}
                            onClick={() => onConnectCloudNode(n, n.targets[0]?.id)}
                          >
                            {t("hosts.watchStream")}
                          </Button>
                        )}
                        {canStreamDesktop &&
                          isMeshNodeSecondDisplayEligible(n) &&
                          onOpenWirelessSecondDisplay && (
                            <Button variant="outline" size="sm"
                              className="kr-btn"
                              disabled={connecting}
                              onClick={() => onOpenWirelessSecondDisplay(n.device_id)}
                            >
                              {t("secondDisplay.shortBtn")}
                            </Button>
                          )}
                        {onOpenPortMapping && (
                          <Button variant="outline" size="sm"
                            type="button"
                            className="kr-btn"
                            disabled={connecting}
                            style={{ gap: 5 }}
                            onClick={() =>
                              onOpenPortMapping(n.device_id, { autoConnectIfOnline: true })
                            }
                          >
                            <span>{t("portMapping.entryBtn")}</span>
                            {renderPortMappingBadge(
                              portMappingActiveCountByDevice?.[n.device_id] ?? 0
                            )}
                          </Button>
                        )}
                      </div>
                    </div>
                  </div>
                  </SwipeableDeviceRow>
                );
          };
          return (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {onlineDesktops.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                    <span className="size-2 rounded-full bg-emerald-600 dark:bg-emerald-400" />
                    <span>{t("hosts.subgroupOnline", { count: onlineDesktops.length })}</span>
                  </div>
                  <div className="kr-phone-grid">{onlineDesktops.map(renderDesktopCard)}</div>
                </div>
              )}
              {offlineDesktops.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                    <span className="size-2 rounded-full bg-muted-foreground/65" />
                    <span>{t("hosts.subgroupOffline", { count: offlineDesktops.length })}</span>
                  </div>
                  <div className="kr-phone-grid" style={{ opacity: 0.85 }}>{offlineDesktops.map(renderDesktopCard)}</div>
                </div>
              )}
            </div>
          );
        })()}

        {/* Section 2: Physical Android Phones & Tablets + LAN / Saved Peers */}
        {(showPhoneSection || showHistorySection) && (() => {
          const filteredPhones = showPhoneSection
            ? phoneHostEntries.filter((entry) => {
                const id = entry.kind === "connected" ? entry.host.host_id : entry.node.device_id;
                if (!matchesGroupFilter(id)) return false;
                const lbl = entry.kind === "connected" ? entry.host.host_name : entry.node.display_name;
                return matchesQuery(lbl);
              })
            : [];
          const { online: onlinePhones, offline: offlinePhones } = partitionOnlineOffline(
            filteredPhones,
            unifiedHostSortMeta
          );
          const filteredDiscovered = showHistorySection
            ? unconnectedDiscovered.filter(
                (p) =>
                  matchesGroupFilter(p.beacon.host_id) &&
                  (matchesQuery(resolveDisplayName(p.beacon.host_id, p.beacon.host_name)) ||
                    matchesQuery(p.beacon.host_name) ||
                    matchesQuery(p.addr))
              )
            : [];
          const onlineCount = onlinePhones.length + filteredDiscovered.length;
          if (onlineCount === 0 && offlinePhones.length === 0) return null;

          const renderPhoneCard = (entry: UnifiedHostGroup) => {
                  if (entry.kind === "connected") {
                    const tg = entry.host.targets[0];
                    const isActive = activeHostId === entry.host.host_id && activeTargetId === tg?.id;
                    const canBlackout = supportsCaptureExcludedPrivacyBlackout(tg, entry.host);
                    const phoneThumb =
                      tg && shouldShowDesktopThumbnail(entry.host.host_id, hostSessionScopes)
                        ? thumbnails[`${entry.host.host_id}:${tg.id}`]
                        : undefined;

                    const connPhoneRowKey = `conn:${entry.host.host_id}`;
                    const displayPhoneHost = resolveDisplayName(entry.host.host_id, entry.host.host_name);
                    return (
                      <SwipeableDeviceRow
                        key={entry.host.host_id}
                        rowKey={connPhoneRowKey}
                        openKey={swipedRowKey}
                        onOpenKeyChange={setSwipedRowKey}
                        deleting={deletingRowKey === connPhoneRowKey}
                        manageLabel={t("hosts.manageAction")}
                        deleteLabel={t("hosts.disconnectBtn")}
                        onManage={() => {
                          if (tg) {
                            openManageSheet({
                              kind: "connected",
                              host: entry.host,
                              target: tg,
                              isDesktop: false,
                            });
                          }
                        }}
                        onDelete={() => {
                          onDisconnectHost(entry.host.host_id);
                        }}
                        onTap={() => {
                          if (tg) onSelectConnectedTarget(entry.host, tg, "stage");
                        }}
                      >
                      <div className="kr-phone-card kr-mobile-direct-card">
                        <div className="kr-phone-thumb kr-hide-mobile" style={{ overflow: "hidden" }}>
                          {phoneThumb ? (
                            <img
                              src={phoneThumb}
                              alt={displayPhoneHost}
                              style={{ width: "100%", height: "100%", objectFit: "cover", display: "block" }}
                            />
                          ) : (
                            <DeviceGlyph marker={markerForDevice(entry)} size={24} />
                          )}
                        </div>
                        <span className="kr-mobile-device-badge kr-show-mobile">
                          <DeviceGlyph marker={markerForDevice(entry)} size={20} />
                        </span>
                        <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 6 }}>
                          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                            <span style={{ fontSize: 13.5, fontWeight: 700, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                              {displayPhoneHost}
                            </span>
                            <div style={{ display: "flex", alignItems: "center", gap: 5, flexShrink: 0 }}>
                              {(() => {
                                const chip = resolveHostTransportSummary(t, entry.host, {
                                  compact: true,
                                  includeRtt: true,
                                });
                                return (
                                  <span className={`kr-pro-transport-chip ${chip.tone}`}>
                                    {chip.label}
                                  </span>
                                );
                              })()}
                              <Button variant="ghost" size="sm"
                                type="button"
                                className="kr-show-mobile ku-row-more" aria-label={t("desk.mobileManage")}
                                onClick={(e) => {
                                  e.stopPropagation();
                                  if (tg) {
                                    openManageSheet({
                                      kind: "connected",
                                      host: entry.host,
                                      target: tg,
                                      isDesktop: false,
                                    });
                                  }
                                }}
                              >
                                <Ellipsis aria-hidden="true" />
                              </Button>
                            </div>
                          </div>
                          <div className="kr-show-mobile" style={{ fontSize: 11.5, color: "var(--text-secondary)", alignItems: "center", justifyContent: "space-between" }}>
                            <span>{t("hosts.bgKeepaliveHint")}</span>
                            <span style={{ color: "var(--accent-text)", fontWeight: 600 }}>{t("hosts.tapToControl")} ›</span>
                          </div>
                          <div className="kr-hide-mobile" style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                            {tg && (
                              <>
                                <Button variant="outline" size="sm"
                                  className={`kr-btn ${isActive ? "active" : "primary"}`}
                                  onClick={() => onSelectConnectedTarget(entry.host, tg, "stage")}
                                >
                                  {isActive ? t("hosts.watching") : t("hosts.watchStream")}
                                </Button>
                                <Button
                                  variant="outline"
                                  size="sm"
                                  type="button"
                                  className="kr-btn"
                                  onClick={() =>
                                    onSelectConnectedTarget(entry.host, tg, "transfer")
                                  }
                                >
                                  {t("mobile.tabTools")}
                                </Button>
                                <PluginActionSlot
                                  slot="device.row.mobile"
                                  variant="dashboard-row"
                                  ctx={{
                                    t,
                                    deviceId: entry.host.host_id,
                                    online: true,
                                    connected: true,
                                    onOpenTransfer: () =>
                                      onSelectConnectedTarget(entry.host, tg, "transfer"),
                                  }}
                                />
                              </>
                            )}
                            {canBlackout && tg && (
                              <Button variant="outline" size="sm"
                                className="kr-btn"
                                onClick={() => onControlTarget(entry.host.host_id, tg.id, "blackout_on")}
                              >
                                {t("hosts.blackoutOn")}
                              </Button>
                            )}
                            <Button variant="destructive" size="sm" className="kr-btn danger" onClick={() => onDisconnectHost(entry.host.host_id)}>
                              {t("hosts.disconnectBtn")}
                            </Button>
                          </div>
                        </div>
                      </div>
                      </SwipeableDeviceRow>
                    );
                  }

                  const n = entry.node;
                  const cloudPhoneRowKey = `cloud:${n.device_id}`;
                  const displayPhoneNode = resolveDisplayName(n.device_id, n.display_name);
                  return (
                    <SwipeableDeviceRow
                      key={n.device_id}
                      rowKey={cloudPhoneRowKey}
                      openKey={swipedRowKey}
                      onOpenKeyChange={setSwipedRowKey}
                      deleting={deletingRowKey === cloudPhoneRowKey}
                      manageLabel={t("hosts.manageAction")}
                      deleteLabel={t("hosts.deleteAction")}
                      onManage={() => openManageSheet({ kind: "cloud", node: n, isDesktop: false })}
                      onDelete={() => openManageSheet({ kind: "cloud", node: n, isDesktop: false }, true)}
                      onTap={() => {
                        if (n.online) {
                          onConnectCloudNode(n);
                        } else {
                          triggerHapticSafe("light");
                          onShowToast?.(t("hosts.offlineTapManageHint"));
                          openManageSheet({ kind: "cloud", node: n, isDesktop: false });
                        }
                      }}
                    >
                    <div className="kr-phone-card kr-mobile-direct-card">
                      <div className="kr-phone-thumb kr-hide-mobile">
                        {n.online ? <DeviceGlyph marker={markerForDevice(entry)} size={24} /> : <OfflineScreenArt size={26} />}
                      </div>
                      <span className="kr-mobile-device-badge kr-show-mobile">
                        <DeviceGlyph marker={markerForDevice(entry)} size={20} />
                      </span>
                      <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 6 }}>
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                          <span className="grid min-w-0 gap-0.5">
<span style={{ fontSize: 13.5, fontWeight: 700, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {displayPhoneNode}
                          </span>
                            <span className="kr-show-mobile truncate text-xs text-muted-foreground">{markerCaption(markerForDevice(entry), n.os_platform)}</span>
                          </span>
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            {isOverlayReachableForCloudNode(n) && (
                              <span className="kr-pro-transport-chip p2p">{t("hosts.badgeOverlayShort")}</span>
                            )}
                            <span className={`kr-status-pill ${n.online ? "online" : "offline"}`}>
                              {n.online ? t("hosts.onlineLabel") : t("hosts.nodeOffline")}
                            </span>
                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-show-mobile ku-row-more" aria-label={t("desk.mobileManage")}
                              onClick={(e) => {
                                e.stopPropagation();
                                openManageSheet({
                                  kind: "cloud",
                                  node: n,
                                  isDesktop: false,
                                });
                              }}
                            >
                              <Ellipsis aria-hidden="true" />
                            </Button>
                          </div>
                        </div>
                        <div className="kr-hide-mobile" style={{ display: "flex", gap: 6 }}>
                          <Button variant="default" size="sm"
                            className="kr-btn primary"
                            disabled={!n.online || connecting}
                            onClick={() => onConnectCloudNode(n)}
                          >
                            {t("hosts.watchStream")}
                          </Button>
                        </div>
                      </div>
                    </div>
                    </SwipeableDeviceRow>
                  );
          };

          const renderDiscoveredCard = (p: DiscoveredPeer) => {
                  const lanRowKey = `lan:${p.beacon.host_id}`;
                  const isDesk = isDesktopPeerPlatform(p.beacon.platform);
                  const displayLanName = resolveDisplayName(p.beacon.host_id, p.beacon.host_name);
                  return (
                  <SwipeableDeviceRow
                    key={p.beacon.host_id}
                    rowKey={lanRowKey}
                    openKey={swipedRowKey}
                    onOpenKeyChange={setSwipedRowKey}
                    deleting={deletingRowKey === lanRowKey}
                    manageLabel={t("hosts.manageAction")}
                    deleteLabel={t("hosts.deleteAction")}
                    onManage={() => openManageSheet({ kind: "discovered", peer: p, isDesktop: isDesk })}
                    onDelete={() => openManageSheet({ kind: "discovered", peer: p, isDesktop: isDesk }, true)}
                    onTap={() => connectDiscoveredPeer(p, displayLanName)}
                  >
                  <div className="kr-phone-card kr-mobile-direct-card">
                    <div className="kr-phone-thumb kr-hide-mobile">
                      <DeviceGlyph marker={deviceMarker(p.beacon.platform, undefined, p.beacon.host_name)} size={26} />
                    </div>
                    <span className="kr-mobile-device-badge kr-show-mobile">
                      <DeviceGlyph marker={deviceMarker(p.beacon.platform, undefined, p.beacon.host_name)} size={20} />
                    </span>
                    <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 6 }}>
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                        <span style={{ fontSize: 13.5, fontWeight: 700, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {displayLanName}
                        </span>
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          {isOverlayMeshAddr(p.addr) && (
                            <span className="kr-pro-transport-chip p2p">{t("hosts.badgeOverlayShort")}</span>
                          )}
                          <span className="kr-status-pill online">{t("hosts.discoveredLabel")}</span>
                          <Button variant="ghost" size="sm"
                            type="button"
                            className="kr-show-mobile ku-row-more" aria-label={t("desk.mobileManage")}
                            onClick={(e) => {
                              e.stopPropagation();
                              openManageSheet({ kind: "discovered", peer: p, isDesktop: isDesk });
                            }}
                          >
                            <Ellipsis aria-hidden="true" />
                          </Button>
                        </div>
                      </div>
                      <div style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                        {p.addr} · {p.beacon.running_count}/{p.beacon.target_count}
                        {p.beacon.requires_pin ? ` · ${t("hosts.pinNeededBadge")}` : ""}
                      </div>
                      <div className="kr-hide-mobile" style={{ display: "flex", gap: 6 }}>
                        <Button variant="default" size="sm"
                          className="kr-btn primary"
                          disabled={connecting}
                          onClick={() => connectDiscoveredPeer(p, displayLanName)}
                        >
                          {t("hosts.connectBtn")}
                        </Button>
                      </div>
                    </div>
                  </div>
                  </SwipeableDeviceRow>
                  );
          };

          return (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {onlineCount > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                    <span className="size-2 rounded-full bg-emerald-600 dark:bg-emerald-400" />
                    <span>{t("hosts.subgroupOnline", { count: onlineCount })}</span>
                  </div>
                  <div className="kr-phone-grid">
                    {onlinePhones.map(renderPhoneCard)}
                    {filteredDiscovered.map(renderDiscoveredCard)}
                  </div>
                </div>
              )}
              {offlinePhones.length > 0 && (
                <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                  <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                    <span className="size-2 rounded-full bg-muted-foreground/65" />
                    <span>{t("hosts.subgroupOffline", { count: offlinePhones.length })}</span>
                  </div>
                  <div className="kr-phone-grid" style={{ opacity: 0.85 }}>
                    {offlinePhones.map(renderPhoneCard)}
                  </div>
                </div>
              )}
            </div>
          );
        })()}

        {/* Section 3: Recent / Saved Bookmarks (including Peer-ID connections) */}
        {showHistorySection && filteredUnconnectedBookmarks.length > 0 && (() => {
          const { online: onlineBookmarks, offline: offlineBookmarks } = partitionOnlineOffline(
            filteredUnconnectedBookmarks,
            (bm) => {
              const lanPeer = discoveredById.get(bm.host_id);
              const isBmOnline = Boolean(lanPeer && lanPeer.beacon.krp_port > 0);
              return {
                online: isBmOnline,
                lastSeenMs: bm.updated_at_ms,
                title: resolveDisplayName(bm.host_id, bm.host_name),
              };
            }
          );
          const renderBookmarkCard = (bm: SavedHostBookmark) => {
                const bmRowKey = `bm:${bm.host_id}`;
                const displayBmName = resolveDisplayName(bm.host_id, bm.host_name);
                const lanPeer = discoveredById.get(bm.host_id);
                const lanPeerAddr = lanPeer && lanPeer.beacon.krp_port > 0 ? lanPeer.addr.trim() : "";
                const isBmOnline = Boolean(lanPeerAddr);
                const isBmOverlay = isBmOnline
                  ? isOverlayMeshAddr(lanPeerAddr)
                  : isOverlayMeshAddr(bm.addr) ||
                    Boolean(bm.endpoints?.some((ep) => ep.scope === "overlay_mesh" || isOverlayMeshAddr(ep.addr)));
                const addrLabel = lanPeerAddr || formatBookmarkAddressLabel(bm);
                const bmMarker = lanPeer
                  ? deviceMarker(lanPeer.beacon.platform, undefined, lanPeer.beacon.host_name)
                  : "unknown";
                return (
                  <SwipeableDeviceRow
                    key={bm.host_id}
                    rowKey={bmRowKey}
                    openKey={swipedRowKey}
                    onOpenKeyChange={setSwipedRowKey}
                    deleting={deletingRowKey === bmRowKey}
                    manageLabel={t("hosts.manageAction")}
                    deleteLabel={t("hosts.deleteAction")}
                    onManage={() => openManageSheet({ kind: "bookmark", bookmark: bm })}
                    onDelete={() => openManageSheet({ kind: "bookmark", bookmark: bm }, true)}
                    onTap={() => connectSavedBookmark(bm, displayBmName)}
                  >
                  <div className="kr-phone-card kr-mobile-direct-card">
                    <div className="kr-phone-thumb kr-hide-mobile">
                      <DeviceGlyph marker={bmMarker} size={26} />
                    </div>
                    <span className="kr-mobile-device-badge kr-show-mobile">
                      <DeviceGlyph marker={bmMarker} size={20} />
                    </span>
                    <div style={{ flex: 1, minWidth: 0, display: "flex", flexDirection: "column", gap: 6 }}>
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
                        <span style={{ fontSize: 13.5, fontWeight: 700, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {displayBmName}
                        </span>
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          {isBmOverlay && (
                            <span className="kr-pro-transport-chip p2p">{t("hosts.badgeOverlayShort")}</span>
                          )}
                          <span className={`kr-status-pill ${isBmOnline ? "online" : "offline"}`}>
                            {isBmOnline ? t("hosts.onlineLabel") : t("hosts.bookmarksLabel")}
                          </span>
                          <Button variant="ghost" size="sm"
                            type="button"
                            className="kr-show-mobile ku-row-more" aria-label={t("desk.mobileManage")}
                            onClick={(e) => {
                              e.stopPropagation();
                              openManageSheet({ kind: "bookmark", bookmark: bm });
                            }}
                          >
                            <Ellipsis aria-hidden="true" />
                          </Button>
                        </div>
                      </div>
                      <div style={{ fontSize: 11.5, color: "var(--text-secondary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        {addrLabel}{bm.security_pin ? ` · ${t("proHome.assistFavHasPin")}` : ""}
                      </div>
                      <div className="kr-hide-mobile" style={{ display: "flex", gap: 6 }}>
                        <Button variant={isBmOnline ? "default" : "outline"} size="sm"
                          className={`kr-btn${isBmOnline ? " primary" : ""}`}
                          disabled={connecting}
                          onClick={() => connectSavedBookmark(bm, displayBmName)}
                        >
                          {t("hosts.connectBtn")}
                        </Button>
                      </div>
                    </div>
                  </div>
                  </SwipeableDeviceRow>
                );
          };
          return (
          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "2px 2px 0" }}>
              <span style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-secondary)" }}>
                {t("hosts.recentSavedTitle")} ({filteredUnconnectedBookmarks.length})
              </span>
            </div>
            {onlineBookmarks.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                  <span className="size-2 rounded-full bg-emerald-600 dark:bg-emerald-400" />
                  <span>{t("hosts.subgroupOnline", { count: onlineBookmarks.length })}</span>
                </div>
                <div className="kr-phone-grid">{onlineBookmarks.map(renderBookmarkCard)}</div>
              </div>
            )}
            {offlineBookmarks.length > 0 && (
              <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                <div className="flex items-center gap-1.5 px-0.5 text-xs font-semibold text-muted-foreground">
                  <span className="size-2 rounded-full bg-muted-foreground/65" />
                  <span>{t("hosts.subgroupOffline", { count: offlineBookmarks.length })}</span>
                </div>
                <div className="kr-phone-grid" style={{ opacity: 0.85 }}>{offlineBookmarks.map(renderBookmarkCard)}</div>
              </div>
            )}
          </div>
          );
        })()}

        {isMobile && totalDevices > 0 && (q || effectiveFilter !== "all") && (
          <Empty className="ku-device-no-results border-none py-8">
            <EmptyHeader>
              <EmptyMedia variant="icon"><SearchX aria-hidden="true" /></EmptyMedia>
              <EmptyTitle>{t("desk.noFilter")}</EmptyTitle>
            </EmptyHeader>
            <Button type="button" variant="outline" onClick={() => { setDeviceFilter("all"); setSearchQuery(""); }}>
              {t("desk.clearFilter")}
            </Button>
          </Empty>
        )}

        {effectiveCloudEnabled && totalDevices === 0 && account?.signed_in && (
          <div className="kr-card" style={{ fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.6 }}>
            {t("hosts.cloudEmptyOnline")}
          </div>
        )}

        {hiddenDeviceKeys.length > 0 && (
          <div style={{ display: "flex", justifyContent: "center", paddingTop: 4 }}>
            <Button variant="outline" size="sm"
              type="button"
              className="kr-btn"
              style={{ height: 30, fontSize: 12, borderRadius: 999 }}
              onClick={() => {
                clearHiddenDevices();
                onShowToast?.(t("hosts.hiddenRestoredToast"));
              }}
            >
              {t("hosts.restoreHiddenBtn", { count: hiddenDeviceKeys.length })}
            </Button>
          </div>
        )}

        {/* Unified Device Management & Delete Bottom Sheet */}
        {mobileDetail && (() => {
          const d = mobileDetail;
          const rawLiveNode =
            d.kind === "cloud"
              ? cloudNodes.find((n) => n.device_id === d.node.device_id) ?? d.node
              : null;
          const liveNode = rawLiveNode ? promoteCloudNodeWithDiscovered(rawLiveNode) : null;
          const liveConnectedForCloud =
            d.kind === "cloud"
              ? liveHosts.find((h) => h.host_id === d.node.device_id) ?? null
              : null;
          const devId =
            d.kind === "connected"
              ? d.host.host_id
              : d.kind === "cloud"
              ? d.node.device_id
              : d.kind === "discovered"
              ? d.peer.beacon.host_id
              : d.bookmark.host_id;
          const bookmarkLanPeer = d.kind === "bookmark" ? discoveredById.get(d.bookmark.host_id) : undefined;
          const bookmarkLanAddr =
            bookmarkLanPeer && bookmarkLanPeer.beacon.krp_port > 0
              ? bookmarkLanPeer.addr.trim()
              : "";
          const matchedBookmark =
            bookmarksById.get(devId) ?? (d.kind === "bookmark" ? d.bookmark : undefined);
          const resolvedEndpoints: SavedHostEndpoint[] =
            matchedBookmark?.endpoints && matchedBookmark.endpoints.length > 0
              ? matchedBookmark.endpoints
              : matchedBookmark?.addr?.trim() && !matchedBookmark.addr.trim().startsWith("peer:")
              ? [{ addr: matchedBookmark.addr.trim(), scope: inferEndpointScope(matchedBookmark.addr) }]
              : [];
          const originalName =
            d.kind === "connected"
              ? d.host.host_name
              : d.kind === "cloud"
              ? (liveNode ?? d.node).display_name
              : d.kind === "discovered"
              ? d.peer.beacon.host_name
              : d.bookmark.host_name;
          const displayTitle = resolveDisplayName(devId, originalName);
          const isDesktop = d.kind === "bookmark" ? true : d.isDesktop;
          const isVmDevice =
            markerForDevice(d) === "vm" ||
            (d.kind === "connected" &&
              (d.target.capabilities.node_kind === "kuku_vm_instance" ||
                Boolean(d.target.capabilities.android?.supports_vm_lifecycle) ||
                isVmHostNode([d.target], d.host.host_platform, d.target.capabilities.node_kind))) ||
            (d.kind === "cloud" &&
              (d.node.node_kind === "kuku_vm_instance" ||
                isVmHostNode(d.node.targets, d.node.os_platform, d.node.node_kind)));
          const isOnline =
            d.kind === "connected"
              ? true
              : d.kind === "cloud"
              ? Boolean(liveConnectedForCloud?.connected || liveNode?.online)
              : d.kind === "discovered"
              ? true
              : Boolean(bookmarkLanAddr);
          const canControl =
            d.kind === "connected"
              ? true
              : d.kind === "cloud"
              ? Boolean(
                  liveConnectedForCloud?.connected ||
                    (liveNode?.online && (!d.isDesktop || liveNode.krp_port > 0))
                )
              : true;
          const wakeFeedback = d.kind === "cloud" ? wakeFeedbackByDeviceId[devId] : undefined;
          const showWolVpnBlockedHint = Boolean(
            wakeFeedback &&
              !isOnline &&
              wakeFeedback.status !== "sending" &&
              !wakeFeedback.webhookOnly &&
              wakeFeedback.tunActive &&
              (wakeFeedback.localPacketsSent ?? 0) === 0
          );
          const showWolTroubleshootingTip = Boolean(
            wakeFeedback &&
              !isOnline &&
              ((wakeFeedback.status === "sent" &&
                !wakeFeedback.webhookOnly &&
                ((wakeFeedback.peerForwardedCount ?? 0) === 0 ||
                  wolNowMs - wakeFeedback.sentAtMs >= 12_000)) ||
                (wakeFeedback.status === "failed" && !wakeFeedback.webhookOnly))
          );
          const subline =
            d.kind === "connected"
              ? `${d.target.resolution[0]}×${d.target.resolution[1]} · ${d.target.refresh_rate}Hz`
              : d.kind === "cloud"
              ? (liveNode ?? d.node).os_platform
              : d.kind === "discovered"
              ? `${d.peer.addr} · ${d.peer.beacon.platform}`
              : bookmarkLanAddr || formatBookmarkAddressLabel(d.bookmark);

          const closeDetail = () => {
            setMobileDetail(null);
            setSheetDeleteConfirm(false);
          };

          return (
            <Dialog open onOpenChange={open => { if (!open) closeDetail(); }}>
              <DialogContent
                className="ku-device-sheet"
                showCloseButton={false}
                onOpenAutoFocus={event => {
                  event.preventDefault();
                  (event.target as HTMLElement).querySelector<HTMLButtonElement>("[data-sheet-close]")?.focus();
                }}
              >
                <div className="ku-sheet-handle" aria-hidden="true" />
                <header className="flex min-w-0 items-center gap-3 border-b px-5 py-4">
                  <span className="grid size-10 shrink-0 place-items-center rounded-lg bg-muted" aria-hidden="true">
                    <DeviceGlyph marker={markerForDevice(d)} size={20} />
                  </span>
                  <div className="grid min-w-0 flex-1 gap-1">
                    <DialogTitle className="truncate text-base" title={displayTitle}>{displayTitle}</DialogTitle>
                    <DialogDescription className="flex flex-wrap items-center gap-x-2 text-xs">
                      <span className={isOnline ? "text-emerald-700 dark:text-emerald-400" : undefined}>
                        {isOnline ? t("hosts.onlineLabel") : t("hosts.nodeOffline")}
                      </span>
                      <span className="min-w-0 break-all">{subline}</span>
                      {d.kind === "connected" && (() => {
                        const chip = resolveHostTransportSummary(t, d.host, {
                          compact: false,
                          includeRtt: true,
                        });
                        return (
                          <span className={`kr-pro-transport-chip ${chip.tone}`}>
                            {chip.label}
                          </span>
                        );
                      })()}
                    </DialogDescription>
                  </div>
                  <Button type="button" variant="ghost" size="icon" data-sheet-close
                    aria-label={t("stage.mobileCloseSheet")} onClick={closeDetail}>
                    <X aria-hidden="true" />
                  </Button>
                </header>
                <div className="ku-device-sheet-body min-h-0 overflow-y-auto p-5">
                  {sheetDeleteConfirm ? (
                    <section role="alert" className="grid gap-4">
                      <p className="break-words text-sm leading-6">
                        {d.kind === "connected"
                          ? t("hosts.confirmDisconnectHint", { name: displayTitle })
                          : t("hosts.confirmDeleteDeviceHint", { name: displayTitle })}
                      </p>
                      <div className="grid grid-cols-2 gap-2">
                        <Button variant="outline" autoFocus size="default"
                          type="button"
                          onClick={() => setSheetDeleteConfirm(false)}
                        >
                          {t("common.cancel")}
                        </Button>
                        <Button variant="destructive" size="default"
                          type="button"
                          onClick={() => executeAnimatedDelete(d)}
                        >
                          {d.kind === "connected"
                            ? t("hosts.confirmDisconnectBtn")
                            : t("hosts.confirmDeleteBtn")}
                        </Button>
                      </div>
                    </section>
                  ) : (
                    <div className="grid grid-cols-1 gap-3">
                      {d.kind === "cloud" && liveNode && canWakeCloudNode(liveNode) ? (
                        <div className="grid gap-2.5 rounded-lg border bg-muted/40 p-3">
                          <Button
                            type="button"
                            variant="default"
                            size="default"
                            disabled={wakingDeviceId === liveNode.device_id}
                            onClick={() => void triggerWolForNode(liveNode)}
                          >
                            {wakingDeviceId === liveNode.device_id ? (
                              <LoaderCircle className="animate-spin" aria-hidden="true" />
                            ) : (
                              <Power aria-hidden="true" />
                            )}
                            {wakingDeviceId === liveNode.device_id
                              ? t("bento.wolWakingBtn")
                              : t("bento.wolWakeBtn")}
                          </Button>
                          {wakeFeedback && (
                            <div
                              role="status"
                              className="grid gap-1.5 rounded-md border bg-background/70 px-2.5 py-2 text-xs leading-relaxed"
                            >
                              {wakeFeedback.status === "sending" ? (
                                <p className="text-muted-foreground">
                                  {t("bento.wolInlineSending")}
                                </p>
                              ) : wakeFeedback.status === "sent" ? (
                                <p className="font-medium text-foreground">
                                  {wakeFeedback.webhookOnly
                                    ? t("bento.wolInlineWebhookWaiting", {
                                        status: wakeFeedback.webhookStatus ?? 200,
                                      })
                                    : t("bento.wolInlineSentWaiting", {
                                        local: wakeFeedback.localPacketsSent ?? 0,
                                        peers: wakeFeedback.peerForwardedCount ?? 0,
                                      })}
                                </p>
                              ) : (
                                <p className="font-medium text-destructive">
                                  {wakeFeedback.errorMessage || t("hostWol.hostNotConfiguredToast")}
                                </p>
                              )}
                              {showWolVpnBlockedHint && (
                                <p className="font-medium text-amber-600 dark:text-amber-400">
                                  {t("bento.wolInlineVpnBlockedHint")}
                                </p>
                              )}
                              {showWolTroubleshootingTip && (
                                <p className="text-amber-600 dark:text-amber-400">
                                  {t("bento.wolInlineTroubleshootingTip")}
                                </p>
                              )}
                            </div>
                          )}
                        </div>
                      ) : d.kind === "cloud" && isOnline && wakeFeedback?.status === "sent" ? (
                        <div
                          role="status"
                          className="rounded-lg border border-emerald-500/35 bg-emerald-500/10 px-3 py-2 text-xs font-medium text-emerald-700 dark:text-emerald-300"
                        >
                          {t("bento.wolInlineHostOnline")}
                        </div>
                      ) : null}
                      {canControl && (
                        <Button variant="default" size="default"
                          type="button"
                          onClick={() => {
                            setMobileDetail(null);
                            setSheetDeleteConfirm(false);
                            if (d.kind === "connected") {
                              if (d.isDesktop) {
                                onEnterVmControl(d.host.host_id, d.target, false);
                              } else {
                                onSelectConnectedTarget(d.host, d.target, "stage", false);
                              }
                            } else if (d.kind === "cloud") {
                              const targetNode = liveNode ?? d.node;
                              onConnectCloudNode(targetNode, targetNode.targets[0]?.id, false);
                            } else if (d.kind === "discovered") {
                              connectDiscoveredPeer(d.peer, displayTitle);
                            } else {
                              connectSavedBookmark(d.bookmark, displayTitle);
                            }
                          }}
                        >
                          {isDesktop ? t("proHome.enterDesktopBtn") : t("proHome.enterPhoneBtn")}
                        </Button>
                      )}
                      {(() => {
                        const requestMobilePowerAction = (action: "reboot" | "shutdown") => {
                          if (d.kind !== "connected" && d.kind !== "cloud") return;
                          triggerHapticSafe("medium");
                          if (
                            d.kind === "connected" &&
                            !d.target.capabilities.desktop?.supports_power_control
                          ) {
                            onShowToast?.(t("bento.powerUpgradeHostHint"));
                            return;
                          }
                          if (
                            d.kind === "cloud" &&
                            liveConnectedForCloud?.targets[0] &&
                            !liveConnectedForCloud.targets[0].capabilities.desktop
                              ?.supports_power_control
                          ) {
                            onShowToast?.(t("bento.powerUpgradeHostHint"));
                            return;
                          }
                          setMobileDetail(null);
                          setSheetDeleteConfirm(false);
                          setPowerConfirmAction({
                            action,
                            hostId:
                              d.kind === "connected"
                                ? d.host.host_id
                                : liveConnectedForCloud?.host_id,
                            targetId:
                              d.kind === "connected"
                                ? d.target.id
                                : liveConnectedForCloud?.targets[0]?.id ??
                                  (liveNode ?? d.node).targets[0]?.id ??
                                  "display-0",
                            node:
                              d.kind === "cloud" && !liveConnectedForCloud?.connected
                                ? (liveNode ?? d.node)
                                : undefined,
                            displayName: displayTitle,
                          });
                        };
                        const canPowerHost =
                          isOnline &&
                          isDesktop &&
                          canControl &&
                          !isVmDevice &&
                          (d.kind === "connected" || d.kind === "cloud");
                        const mobileSheetActionCtx = {
                          t,
                          deviceId: devId,
                          deviceName: displayTitle,
                          online: isOnline,
                          connected: d.kind === "connected",
                          canControl,
                          isDesktop,
                          isVm: isVmDevice,
                          supportsSecondDisplay:
                            isDesktop &&
                            (d.kind === "connected"
                              ? isDesktopTargetSecondDisplayEligible(d.target)
                              : d.kind === "cloud" && canControl
                              ? isMeshNodeSecondDisplayEligible(d.node)
                              : false),
                          portMappingCount: portMappingActiveCountByDevice?.[devId] ?? 0,
                          folderMappingCount: folderMappingRuleCountByDevice?.[devId] ?? 0,
                          sshFallbackEnabled: Boolean(devId && sshFallbackByDevice?.[devId]?.enabled),
                          hasPowerWebhook: Boolean(devId && hasActiveDevicePowerWebhook(devId)),
                          onOpenTransfer:
                            d.kind === "connected" || (d.kind === "cloud" && canControl)
                              ? () => {
                                  setMobileDetail(null);
                                  setSheetDeleteConfirm(false);
                                  if (d.kind === "connected") {
                                    onSelectConnectedTarget(d.host, d.target, "transfer");
                                  } else {
                                    onEnterCloudTarget(
                                      d.node,
                                      d.node.targets[0]?.id ?? "primary",
                                      "transfer"
                                    );
                                  }
                                }
                              : undefined,
                          onRequestReboot: canPowerHost
                            ? () => requestMobilePowerAction("reboot")
                            : undefined,
                          onRequestShutdown: canPowerHost
                            ? () => requestMobilePowerAction("shutdown")
                            : undefined,
                          onOpenPowerWebhook: devId
                            ? () => {
                                setMobileDetail(null);
                                setSheetDeleteConfirm(false);
                                setWebhookModalTarget({
                                  deviceId: devId,
                                  displayName: displayTitle,
                                });
                              }
                            : undefined,
                          onOpenSecondDisplay:
                            (d.kind === "connected" || (d.kind === "cloud" && canControl)) &&
                            onOpenWirelessSecondDisplay
                              ? () => {
                                  setMobileDetail(null);
                                  setSheetDeleteConfirm(false);
                                  onOpenWirelessSecondDisplay(
                                    d.kind === "connected" ? d.host.host_id : d.node.device_id
                                  );
                                }
                              : undefined,
                          onOpenPortMapping:
                            (d.kind === "connected" || d.kind === "cloud") && onOpenPortMapping
                              ? () => {
                                  setMobileDetail(null);
                                  setSheetDeleteConfirm(false);
                                  onOpenPortMapping(devId, { autoConnectIfOnline: true });
                                }
                              : undefined,
                          onOpenFolderMapping:
                            (d.kind === "connected" || d.kind === "cloud") && onOpenFolderMapping
                              ? () => {
                                  setMobileDetail(null);
                                  setSheetDeleteConfirm(false);
                                  onOpenFolderMapping(devId);
                                }
                              : undefined,
                          onOpenTerminal:
                            d.kind === "connected" || (d.kind === "cloud" && canControl)
                              ? () => {
                                  setMobileDetail(null);
                                  setSheetDeleteConfirm(false);
                                  if (d.kind === "connected") {
                                    onSelectConnectedTarget(d.host, d.target, "terminal");
                                  } else {
                                    onEnterCloudTarget(
                                      d.node,
                                      d.node.targets[0]?.id ?? "primary",
                                      "terminal"
                                    );
                                  }
                                }
                              : undefined,
                          onOpenSshFallbackTerminal:
                            devId && onOpenSshFallbackTerminal
                              ? () => {
                                  setMobileDetail(null);
                                  setSheetDeleteConfirm(false);
                                  onOpenSshFallbackTerminal({
                                    deviceId: devId,
                                    displayName: displayTitle,
                                    osPlatform:
                                      d.kind === "connected"
                                        ? d.host.host_platform
                                        : d.kind === "cloud"
                                        ? d.node.os_platform
                                        : "linux",
                                  });
                                }
                              : undefined,
                          onOpenSshFallbackConfig:
                            devId && onOpenSshFallbackConfig
                              ? () => {
                                  setMobileDetail(null);
                                  setSheetDeleteConfirm(false);
                                  onOpenSshFallbackConfig({
                                    deviceId: devId,
                                    displayName: displayTitle,
                                    defaultHostHint:
                                      d.kind === "connected"
                                        ? d.host.addr
                                        : d.kind === "cloud"
                                        ? d.node.lan_addrs?.[0] || d.node.wan_addrs?.[0] || ""
                                        : d.kind === "discovered"
                                        ? d.peer.addr
                                        : d.kind === "bookmark"
                                        ? d.bookmark.addr
                                        : "",
                                  });
                                }
                              : undefined,
                        };
                        return (
                          <>
                            {(d.kind === "connected" || (d.kind === "cloud" && canControl)) && (
                              <>
                                <div
                                  style={{
                                    display: "grid",
                                    gridTemplateColumns: mobileSheetActionCtx.onOpenTransfer
                                      ? "1fr 1fr"
                                      : "1fr",
                                    gap: 8,
                                  }}
                                >
                                  <Button
                                    variant="outline"
                                    size="default"
                                    type="button"
                                    onClick={() => {
                                      setMobileDetail(null);
                                      setSheetDeleteConfirm(false);
                                      if (d.kind === "connected") {
                                        if (d.isDesktop) {
                                          onEnterVmControl(d.host.host_id, d.target, true);
                                        } else {
                                          onSelectConnectedTarget(d.host, d.target, "stage", true);
                                        }
                                      } else {
                                        onConnectCloudNode(d.node, d.node.targets[0]?.id, true);
                                      }
                                    }}
                                  >
                                    {t("proHome.toolViewMode")}
                                  </Button>
                                  {mobileSheetActionCtx.onOpenTransfer && (
                                    <Button
                                      variant="outline"
                                      size="default"
                                      type="button"
                                      onClick={() => mobileSheetActionCtx.onOpenTransfer?.()}
                                    >
                                      {t("proHome.toolFileTransfer")}
                                    </Button>
                                  )}
                                </div>
                                <PluginActionSlot
                                  slot="device.mobile_sheet.quick"
                                  variant="mobile-sheet-quick"
                                  ctx={mobileSheetActionCtx}
                                />
                              </>
                            )}
                            {Boolean(
                              mobileSheetActionCtx.online &&
                                mobileSheetActionCtx.isDesktop &&
                                mobileSheetActionCtx.canControl &&
                                !mobileSheetActionCtx.isVm
                            ) && (
                              <div
                                style={{
                                  display: "grid",
                                  gridTemplateColumns: "1fr 1fr",
                                  gap: 8,
                                }}
                              >
                                {mobileSheetActionCtx.onRequestReboot && (
                                  <Button
                                    variant="outline"
                                    size="default"
                                    type="button"
                                    className="border-[var(--destructive-border)] text-destructive hover:bg-[var(--destructive-soft)] hover:text-destructive"
                                    onClick={() => mobileSheetActionCtx.onRequestReboot?.()}
                                  >
                                    <RotateCcw aria-hidden="true" />
                                    <span>{t("bento.toolReboot")}</span>
                                  </Button>
                                )}
                                {mobileSheetActionCtx.onRequestShutdown && (
                                  <Button
                                    variant="outline"
                                    size="default"
                                    type="button"
                                    className="border-[var(--destructive-border)] text-destructive hover:bg-[var(--destructive-soft)] hover:text-destructive"
                                    onClick={() => mobileSheetActionCtx.onRequestShutdown?.()}
                                  >
                                    <Power aria-hidden="true" />
                                    <span>{t("bento.toolShutdown")}</span>
                                  </Button>
                                )}
                              </div>
                            )}
                            {Boolean(
                              !mobileSheetActionCtx.isVm &&
                                mobileSheetActionCtx.deviceId &&
                                mobileSheetActionCtx.onOpenPowerWebhook
                            ) && (
                              <Button
                                variant="outline"
                                size="default"
                                type="button"
                                onClick={() => mobileSheetActionCtx.onOpenPowerWebhook?.()}
                              >
                                <Webhook aria-hidden="true" />
                                <span>{t("powerWebhook.entryBtn")}</span>
                                {mobileSheetActionCtx.hasPowerWebhook && (
                                  <Badge
                                    variant="secondary"
                                    className="ml-auto px-1.5 py-0 text-[10px]"
                                  >
                                    {t("powerWebhook.enabledBadge")}
                                  </Badge>
                                )}
                              </Button>
                            )}
                            <PluginActionSlot
                              slot="device.mobile_sheet.power"
                              variant="mobile-sheet-power"
                              ctx={mobileSheetActionCtx}
                            />
                            <Collapsible className="border-t pt-2">
                              <CollapsibleTrigger asChild>
                                <Button type="button" variant="ghost" className="group w-full justify-between px-1">
                                  {t("desk.mobileTools")}
                                  <ChevronDown className="group-data-[state=open]:rotate-180" aria-hidden="true" />
                                </Button>
                              </CollapsibleTrigger>
                              <CollapsibleContent className="grid grid-cols-1 gap-2 py-2">
                                {canControl && d.kind !== "connected" && onPromptPasswordConnect && (
                                  <Button variant="outline" size="default"
                                    type="button"
                                    onClick={() => {
                                      setMobileDetail(null);
                                      setSheetDeleteConfirm(false);
                                      if (d.kind === "cloud") {
                                        onPromptPasswordConnect({ label: displayTitle, meshNode: d.node });
                                      } else if (d.kind === "discovered") {
                                        onPromptPasswordConnect({ label: displayTitle, addr: d.peer.addr });
                                      } else if (d.kind === "bookmark") {
                                        const peerCode = extractBookmarkPeerCode(d.bookmark);
                                        onPromptPasswordConnect({
                                          label: displayTitle,
                                          addr:
                                            d.bookmark.addr ||
                                            (peerCode ? `peer:${peerCode}` : ""),
                                        });
                                      }
                                    }}
                                  >
                                    {t("hosts.connectWithPasswordAction")}
                                  </Button>
                                )}
                                {mobileSheetActionCtx.supportsSecondDisplay &&
                                  mobileSheetActionCtx.onOpenSecondDisplay && (
                                    <Button
                                      variant="outline"
                                      size="default"
                                      type="button"
                                      onClick={() => mobileSheetActionCtx.onOpenSecondDisplay?.()}
                                    >
                                      <WirelessSecondDisplayIcon size={15} />
                                      {t("secondDisplay.shortBtn")}
                                    </Button>
                                  )}
                                <PluginActionSlot
                                  slot="device.mobile_sheet.tool"
                                  variant="mobile-sheet-tool"
                                  ctx={mobileSheetActionCtx}
                                />
                                <div style={{ display: "flex", gap: 8 }}>
                                  <Button variant="outline" size="default"
                                    type="button"
                                    onClick={() => {
                                      void copyTextSafe(devId).then((ok) => {
                                        if (ok) onShowToast?.(t("hosts.deviceIdCopiedToast"));
                                      });
                                    }}
                                  >
                                    {t("hosts.copyDeviceIdBtn")}
                                  </Button>
                                  {d.kind === "connected" && (
                                    <Button variant="outline" size="default"
                                      type="button"
                                      onClick={() => {
                                        onRefreshHostTargets(d.host.host_id);
                                        setMobileDetail(null);
                                      }}
                                    >
                                      {t("proHome.toolRefresh")}
                                    </Button>
                                  )}
                                </div>
                              </CollapsibleContent>
                            </Collapsible>
                          </>
                        );
                      })()}
                      {onUpdateHostEndpoints && Boolean(devId) && (
                        <Collapsible className="border-t pt-2" defaultOpen={d.kind === "bookmark" || !isOnline}>
                          <CollapsibleTrigger asChild>
                            <Button type="button" variant="ghost" className="group w-full justify-between px-1">
                              <span>{t("hosts.endpointsTitle")} ({resolvedEndpoints.length})</span>
                              <ChevronDown className="group-data-[state=open]:rotate-180" aria-hidden="true" />
                            </Button>
                          </CollapsibleTrigger>
                          <CollapsibleContent className="grid gap-2 py-2">
                            {Boolean(devId) && (() => {
                              const curNode =
                                d.kind === "cloud"
                                  ? liveNode ?? d.node
                                  : cloudNodes.find((n) => n.device_id === devId) ?? null;
                              const curHost =
                                d.kind === "connected"
                                  ? d.host
                                  : liveHosts.find((h) => h.host_id === devId) ?? null;
                              const curPinned = getDevicePreferredEndpoint(devId);
                              const curRoute = getDeviceRouteModeOverride(devId);
                              const mobileCandidates = collectDeviceEndpointCandidates({
                                node: curNode,
                                connectedHost: curHost,
                                bookmark: matchedBookmark ?? null,
                                discoveredPeers: discovered,
                                pinnedAddr: curPinned,
                              });
                              const mobileDefaultPort = curNode?.krp_port || 17582;
                              return (
                                <div className="flex items-center justify-between gap-2 rounded-md border bg-muted/20 px-2.5 py-2">
                                  <span className="text-xs font-medium text-muted-foreground">
                                    {t("endpointSwitch.label")}
                                  </span>
                                  <EndpointSwitchPopover
                                    t={t}
                                    candidates={mobileCandidates}
                                    defaultPort={mobileDefaultPort}
                                    selectedAddr={curPinned}
                                    isForceRelay={curRoute === "force_relay"}
                                    align="end"
                                    showAddCustom={Boolean(onUpdateHostEndpoints)}
                                    onShowToast={onShowToast}
                                    onAddCustomEndpoint={
                                      onUpdateHostEndpoints
                                        ? async (addr) => {
                                            await onUpdateHostEndpoints(devId, addr, null, originalName);
                                          }
                                        : undefined
                                    }
                                    onSelect={(payload) => {
                                      if (curHost?.connected && onReconnectWithEndpoint) {
                                        onReconnectWithEndpoint(devId, { ...payload, persist: true });
                                        setMobileDetail(null);
                                      } else {
                                        if (payload.forceRelay) {
                                          setDeviceRouteModeOverride(devId, "force_relay");
                                        } else {
                                          setDevicePreferredEndpoint(devId, payload.addr);
                                        }
                                        onShowToast?.(
                                          payload.forceRelay
                                            ? t("bento.routeModeSavedToast")
                                            : payload.addr
                                            ? t("endpointSwitch.pinnedSavedToast", {
                                                addr: formatEndpointDisplayAddr(
                                                  payload.addr,
                                                  mobileDefaultPort
                                                ),
                                              })
                                            : t("endpointSwitch.resetAutoToast")
                                        );
                                      }
                                    }}
                                  />
                                </div>
                              );
                            })()}
                            {resolvedEndpoints.length === 0 ? (
                              <p className="text-xs text-muted-foreground">{t("hosts.endpointsEmpty")}</p>
                            ) : (
                              <div className="grid gap-1.5">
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
                                      variant="ghost"
                                      size="icon-sm"
                                      disabled={endpointBusy}
                                      aria-label={`${t("hosts.endpointRemoveBtn")} ${ep.addr}`}
                                      onClick={() => {
                                        if (endpointBusy) return;
                                        setEndpointBusy(true);
                                        Promise.resolve(onUpdateHostEndpoints(devId, null, ep.addr))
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
                            <form
                              className="flex gap-2"
                              onSubmit={(e) => {
                                e.preventDefault();
                                if (endpointBusy) return;
                                const parsed = normalizeManualEndpointInput(endpointDraft);
                                if (!parsed.ok) {
                                  if (parsed.reason === "invalid") {
                                    onShowToast?.(t("hosts.endpointInvalid"));
                                  }
                                  return;
                                }
                                if (
                                  resolvedEndpoints.some(
                                    (ep) => ep.addr.toLowerCase() === parsed.value.toLowerCase()
                                  )
                                ) {
                                  onShowToast?.(t("hosts.endpointDuplicate"));
                                  return;
                                }
                                setEndpointBusy(true);
                                Promise.resolve(
                                  onUpdateHostEndpoints(devId, parsed.value, null, originalName)
                                )
                                  .then(() => setEndpointDraft(""))
                                  .catch(() => {})
                                  .finally(() => setEndpointBusy(false));
                              }}
                            >
                              <Input
                                className="h-9 min-w-0 flex-1 font-mono text-xs"
                                value={endpointDraft}
                                disabled={endpointBusy}
                                placeholder={t("hosts.endpointInputPlaceholder")}
                                aria-label={t("hosts.endpointsTitle")}
                                onChange={(e) => setEndpointDraft(e.target.value)}
                              />
                              <Button
                                type="submit"
                                variant="outline"
                                size="sm"
                                className="h-9 shrink-0"
                                disabled={endpointBusy || !endpointDraft.trim()}
                              >
                                {t("hosts.endpointAddBtn")}
                              </Button>
                            </form>
                          </CollapsibleContent>
                        </Collapsible>
                      )}
                      <Collapsible className="border-t pt-2" defaultOpen={!canControl}>
                        <CollapsibleTrigger asChild>
                          <Button type="button" variant="ghost" className="group w-full justify-between px-1">
                            {customGroups.length ? t("desk.mobileDetails") : t("desk.mobileDetailsSingle")}
                            <ChevronDown className="group-data-[state=open]:rotate-180" aria-hidden="true" />
                          </Button>
                        </CollapsibleTrigger>
                        <CollapsibleContent className="grid gap-2 py-2">
                          <label className="text-xs text-muted-foreground" htmlFor="ku-device-alias">
                            {t("hosts.deviceAliasLabel")}
                          </label>
                          <div style={{ display: "flex", gap: 8 }}>
                            <Input
                              id="ku-device-alias" className="h-10 min-w-0 flex-1"
                              value={aliasDraft}
                              maxLength={40}
                              placeholder={originalName}
                              onChange={(e) => setAliasDraft(e.target.value)}
                            />
                            <Button variant="outline" size="default"
                              type="button"
                              onClick={() => {
                                saveAlias(devId, aliasDraft);
                                onSetDeviceRemark?.(devId, aliasDraft);
                                triggerHapticSafe("light");
                                onShowToast?.(t("hosts.deviceAliasSavedToast"));
                              }}
                            >
                              {t("hosts.saveAliasBtn")}
                            </Button>
                          </div>
                          {customGroups.length > 0 && (
                            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                              <span style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-secondary)" }}>
                                {t("mobile.groupAssignLabel")}
                              </span>
                              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                                {customGroups.map((grp) => {
                                  const inGrp = isDeviceInGroup(devId, grp.id);
                                  return (
                                    <Button variant="ghost" size="default"
                                      key={grp.id}
                                      type="button"
                                      aria-pressed={inGrp}
                                      className={`kr-chip-pill ${inGrp ? "active" : ""}`}
                                      onClick={() => toggleDeviceInGroup(devId, grp.id)}
                                    >
                                      {inGrp ? `✓ ${grp.name}` : `+ ${grp.name}`}
                                    </Button>
                                  );
                                })}
                              </div>
                            </div>
                          )}
                        </CollapsibleContent>
                      </Collapsible>
                      <Button variant="ghost" data-removal-request className="text-destructive hover:bg-[var(--destructive-soft)] hover:text-destructive" size="default"
                        type="button"
                        onClick={() => {
                          triggerHapticSafe("medium");
                          if (d.kind === "connected") {
                            setMobileDetail(null);
                            setSheetDeleteConfirm(false);
                            onDisconnectHost(d.host.host_id);
                            return;
                          }
                          setSheetDeleteConfirm(true);
                        }}
                      >
                        {d.kind === "connected"
                          ? t("hosts.disconnectBtn")
                          : t("hosts.deleteDeviceBtn")}
                      </Button>
                    </div>
                  )}
                </div>
              </DialogContent>
            </Dialog>
          );
        })()}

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
        <PowerWebhookModal
          open={Boolean(webhookModalTarget)}
          onOpenChange={(open) => {
            if (!open) setWebhookModalTarget(null);
          }}
          deviceId={webhookModalTarget?.deviceId ?? ""}
          deviceName={webhookModalTarget?.displayName ?? ""}
          onShowToast={onShowToast}
          onSaved={() => setWebhookRefreshTick((n) => n + 1)}
          t={t}
        />
        <AlertDialog
          open={Boolean(powerConfirmAction)}
          onOpenChange={(open) => {
            if (!open && !powerBusy) setPowerConfirmAction(null);
          }}
        >
          <AlertDialogContent>
            <AlertDialogHeader>
              <AlertDialogTitle>
                {powerConfirmAction?.action === "reboot"
                  ? t("bento.confirmRebootTitle")
                  : t("bento.confirmShutdownTitle")}
              </AlertDialogTitle>
              <AlertDialogDescription>
                {powerConfirmAction?.action === "reboot"
                  ? t("bento.confirmRebootDesc", {
                      name: powerConfirmAction?.displayName ?? "",
                    })
                  : t("bento.confirmShutdownDesc", {
                      name: powerConfirmAction?.displayName ?? "",
                    })}
              </AlertDialogDescription>
            </AlertDialogHeader>
            <AlertDialogFooter>
              <AlertDialogCancel disabled={powerBusy}>
                {t("bento.cancelBtn")}
              </AlertDialogCancel>
              <Button
                variant="destructive"
                disabled={powerBusy}
                onClick={() => void handleConfirmPowerControl()}
              >
                {powerBusy
                  ? "…"
                  : powerConfirmAction?.action === "reboot"
                  ? t("bento.toolReboot")
                  : t("bento.toolShutdown")}
              </Button>
            </AlertDialogFooter>
          </AlertDialogContent>
        </AlertDialog>
        <BatchHostOtaModal
          open={batchOtaOpen}
          onClose={() => setBatchOtaOpen(false)}
          t={t}
          connectedHosts={hosts}
          cloudNodes={cloudNodes}
          bookmarks={bookmarks}
          localDeviceId={agentHostStatus?.host_id || account?.device_id || privateCloud?.device_id || ""}
          onShowToast={onShowToast}
        />
      </section>
    </div>
  );
}
