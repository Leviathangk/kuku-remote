import { Item, ItemActions, ItemContent, ItemDescription, ItemGroup, ItemMedia, ItemTitle } from "@/components/ui/item";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { ArrowUpCircle, ArrowUpRight, Download, Folder, FolderCog, FolderOpen, List, Plus, Search, Upload } from "lucide-react";
import { Table, TableBody, TableCell, TableHeader, TableHead, TableRow } from "@/components/ui/table";
import { Skeleton } from "@/components/ui/skeleton";
import { Empty, EmptyHeader, EmptyMedia, EmptyTitle, EmptyDescription } from "@/components/ui/empty";
import { useEffect, useMemo, useRef, useState } from "react";
import { copyTextSafe, isWebControllerRuntime, remoteApi } from "../api/remote";
import { useCopiedFlag } from "../utils/useCopiedFlag";
import { CLOUD_COMPILED_IN } from "../config/cloudFeature";
import {
  BookOpen, Camera, Check, ChevronRight, CircleHelp, Copy, Ellipsis, Eye, EyeOff,
  History, Info, LayoutGrid, LoaderCircle, Lock, Monitor, MonitorOff,
  MonitorUp, ShieldCheck, Pencil, Power, RefreshCw, RotateCcw,
  SquareTerminal, Star, Trash2, Unplug, Video, Webhook,
} from "lucide-react";
import { DevicePicture } from "./DevicePicture";
import { DeviceBadge, DeviceGlyph } from "./DeviceGlyph";
import { PowerWebhookModal } from "./PowerWebhookModal";
import { markerForDevice, markerCaption, isBrowserMarker, isHandheldMarker, type DeviceMarker } from "../utils/deviceMarker";
import { Alert, AlertDescription } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Input } from "@/components/ui/input";
import { Progress } from "@/components/ui/progress";
import { Separator } from "@/components/ui/separator";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { DropdownMenu, DropdownMenuCheckboxItem, DropdownMenuContent, DropdownMenuItem,
  DropdownMenuSeparator, DropdownMenuSub, DropdownMenuSubContent, DropdownMenuSubTrigger,
  DropdownMenuTrigger } from "@/components/ui/dropdown-menu";
import { Dialog, DialogContent, DialogDescription, DialogFooter, DialogHeader,
  DialogTitle } from "@/components/ui/dialog";
import { AlertDialog, AlertDialogCancel, AlertDialogContent, AlertDialogDescription,
  AlertDialogFooter, AlertDialogHeader, AlertDialogTitle } from "@/components/ui/alert-dialog";
import { supportsCaptureExcludedPrivacyBlackout } from "../types/remote";
import type {
  ConnectedHostView,
  DiscoveredPeer,
  MeshNodeSummary,
  PublicChangelogEntry,
  RemoteAppEntry,
  RemoteNodeKind,
  RemoteSystemTelemetry,
  RemoteTargetSummary,
  SavedHostBookmark,
  WakeRemoteDeviceResult,
} from "../types/remote";
import {
  formatBytesHuman,
  formatRateBytesPerSec,
  formatRelativeOfflineAgo,
  type DeviceUserMetaMap,
} from "../utils/deviceMetadata";
import { KukuLogo, KukuVmLogo } from "./Icons";
import { PluginSlotMount } from "../plugins/PluginSlotMount";
import { PluginActionSlot } from "../plugins/PluginActionSlot";
import { usePluginActionContributions } from "../plugins/pluginActionContributions";
import {
  formatCleanPeerAddr,
  isHostOnLan,
  isLanEndpointAddr,
  isOverlayMeshAddr,
  resolveHostTransportSummary,
} from "../utils/lanTransport";
import { localizeRemoteError } from "../utils/errorLocalizer";
import {
  DEVICE_ROUTE_OVERRIDE_EVENT,
  getDevicePreferredEndpoint,
  getDeviceRouteModeOverride,
  setDevicePreferredEndpoint,
  setDeviceRouteModeOverride,
  subscribeDevicePreferredEndpoints,
  type DeviceRouteModeOverride,
} from "../utils/deviceRouteOverride";
import {
  collectDeviceEndpointCandidates,
  formatEndpointDisplayAddr,
} from "../utils/deviceEndpoints";
import { EndpointSwitchPopover, type EndpointSelectionPayload } from "./EndpointSwitchPopover";
import {
  DEVICE_POWER_WEBHOOK_EVENT,
  getDevicePowerWebhook,
  hasActiveDevicePowerWebhook,
  validateDevicePowerWebhook,
} from "../utils/devicePowerWebhook";
import {
  canShowWakeButtonForCloudNode,
  isNodeWolConfigured,
} from "../utils/wolVisibility";
import {
  isDesktopTargetSecondDisplayEligible,
  isMeshNodeSecondDisplayEligible,
} from "../utils/secondDisplayEligibility";
import {
  isTerminalOnlyConnected,
  isTransferOnlyConnected,
  shouldShowDesktopThumbnail,
  type HostSessionScopeMap,
} from "../utils/hostSessionScope";
import {
  partitionOnlineOffline,
  sortDevicesByPriority,
  type DeviceSortMeta,
} from "../utils/deviceGrouping";
import type { CustomDeviceGroup } from "../utils/deviceGroups";

export type WorkbenchPlatformKind =
  | "windows"
  | "macos"
  | "linux"
  | "android"
  | "ios"
  | "harmony"
  | "web"
  | "vm";

export type WorkbenchDeviceItem =
  | {
      key: string;
      deviceId: string;
      group: "my" | "vm";
      kind: "connected";
      host: ConnectedHostView;
      target: RemoteTargetSummary;
      platformKind: WorkbenchPlatformKind;
      rawTitle: string;
      displayTitle: string;
      remark?: string;
      favorite: boolean;
      online: boolean;
      controlledBySelf: boolean;
      lastSeenMs?: number;
    }
  | {
      key: string;
      deviceId: string;
      group: "my" | "vm";
      kind: "cloud";
      node: MeshNodeSummary;
      target: RemoteTargetSummary | null;
      platformKind: WorkbenchPlatformKind;
      rawTitle: string;
      displayTitle: string;
      remark?: string;
      favorite: boolean;
      online: boolean;
      hostDisabled: boolean;
      lastSeenMs?: number;
    }
  | {
      key: string;
      deviceId: string;
      group: "my";
      kind: "bookmark";
      bookmark: SavedHostBookmark;
      lanPeer?: DiscoveredPeer;
      addressLabel: string;
      selfHostedRelay: boolean;
      overlayMesh: boolean;
      platformKind: WorkbenchPlatformKind;
      rawTitle: string;
      displayTitle: string;
      remark?: string;
      favorite: boolean;
      online: boolean;
      lastSeenMs?: number;
    };

export type ActiveWorkbenchDeviceItem = Exclude<WorkbenchDeviceItem, { kind: "bookmark" }>;

function markerForWorkbenchItem(item: WorkbenchDeviceItem): DeviceMarker {
  if (item.kind === "bookmark") {
    return item.lanPeer
      ? markerForDevice({ kind: "discovered", peer: item.lanPeer })
      : markerForDevice({ kind: "bookmark" });
  }
  return markerForDevice(item);
}

function resolveGroupDeviceId(item: WorkbenchDeviceItem): string {
  if (item.kind === "connected") return item.host.host_id;
  if (item.kind === "cloud") return item.node.device_id;
  return item.deviceId;
}

/**
 * Safely saves a `data:image/png;base64,...` screenshot to local disk without 0-byte WebKit/Firefox
 * revocation races (`blob-download-anchor-revoke` standard: append to `document.body` -> click -> 2s delayed revoke).
 */
function downloadDataUrlScreenshot(dataUrl: string, fileName: string): boolean {
  if (typeof document === "undefined" || !dataUrl.startsWith("data:image/")) return false;
  try {
    const commaIdx = dataUrl.indexOf(",");
    if (commaIdx < 0) return false;
    const b64 = dataUrl.slice(commaIdx + 1);
    const bin = window.atob(b64);
    if (bin.length === 0) return false;
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) {
      bytes[i] = bin.charCodeAt(i);
    }
    const blob = new Blob([bytes], { type: "image/png" });
    const blobUrl = URL.createObjectURL(blob);
    const anchor = document.createElement("a");
    anchor.href = blobUrl;
    anchor.download = fileName;
    anchor.style.display = "none";
    document.body.appendChild(anchor);
    anchor.click();
    window.setTimeout(() => {
      anchor.remove();
      URL.revokeObjectURL(blobUrl);
    }, 2000);
    return true;
  } catch {
    return false;
  }
}

const WOL_MAC_REGEX = /^([0-9A-Fa-f]{2}[:-]?){5}[0-9A-Fa-f]{2}$/;

export function parseAndNormalizeWolMacInput(raw: string): { valid: string[]; invalid: string[] } {
  const tokens = raw
    .split(/[\s,;]+/)
    .map((s) => s.trim())
    .filter(Boolean);
  const valid: string[] = [];
  const invalid: string[] = [];
  const seen = new Set<string>();
  for (const tok of tokens) {
    if (!WOL_MAC_REGEX.test(tok)) {
      invalid.push(tok);
      continue;
    }
    const hex = tok.replace(/[:-]/g, "").toUpperCase();
    const formatted = hex.match(/.{2}/g)?.join(":") ?? "";
    if (
      formatted.length !== 17 ||
      formatted === "00:00:00:00:00:00" ||
      formatted === "FF:FF:FF:FF:FF:FF"
    ) {
      invalid.push(tok);
      continue;
    }
    if (!seen.has(formatted)) {
      seen.add(formatted);
      valid.push(formatted);
    }
  }
  return { valid, invalid };
}

export interface WakeOnLanInlineFeedback {
  status: "sending" | "sent" | "failed";
  sentAtMs: number;
  localPacketsSent?: number;
  peerForwardedCount?: number;
  tunActive?: boolean;
  webhookStatus?: number;
  webhookOnly?: boolean;
  errorMessage?: string;
}

export async function dispatchWakeOnLanWithFeedback(params: {
  t: (key: string, params?: Record<string, string | number>) => string;
  deviceId: string;
  macs?: string[];
  broadcastAddrs?: string[];
  onShowToast: (msg: string) => void;
  onWakeSuccess?: (deviceId: string) => void;
  onFeedback?: (feedback: WakeOnLanInlineFeedback) => void;
}): Promise<boolean> {
  const { t, deviceId, macs, broadcastAddrs, onShowToast, onWakeSuccess, onFeedback } = params;
  const rawWebhook = getDevicePowerWebhook(deviceId);
  const validatedWebhook = rawWebhook?.enabled ? validateDevicePowerWebhook(rawWebhook) : null;
  const activeWebhook = validatedWebhook?.ok ? validatedWebhook.payload : null;

  if (activeWebhook?.triggerMode === "webhook_only") {
    try {
      const whRes = await remoteApi.triggerCustomPowerWebhook({
        url: activeWebhook.url,
        method: activeWebhook.method,
        headers: activeWebhook.headers,
        body: activeWebhook.body,
        timeoutMs: 10_000,
      });
      if (whRes.ok) {
        onShowToast(t("bento.wolWebhookSentToast", { status: whRes.status }));
        onFeedback?.({
          status: "sent",
          sentAtMs: Date.now(),
          webhookStatus: whRes.status,
          webhookOnly: true,
        });
        onWakeSuccess?.(deviceId);
        return true;
      }
      const errMsg = t("bento.wolWebhookFailedToast", {
        err: `HTTP ${whRes.status}${whRes.responsePreview ? ` · ${whRes.responsePreview}` : ""}`,
      });
      onShowToast(errMsg);
      onFeedback?.({
        status: "failed",
        sentAtMs: Date.now(),
        webhookOnly: true,
        errorMessage: errMsg,
      });
      return false;
    } catch (err) {
      const errMsg = t("bento.wolWebhookFailedToast", {
        err: localizeRemoteError(err, t),
      });
      onShowToast(errMsg);
      onFeedback?.({
        status: "failed",
        sentAtMs: Date.now(),
        webhookOnly: true,
        errorMessage: errMsg,
      });
      return false;
    }
  }

  if (!activeWebhook) {
    const res = await remoteApi.wakeRemoteDevice(deviceId, {
      macs: macs?.length ? macs : undefined,
      broadcastAddrs: broadcastAddrs?.length ? broadcastAddrs : undefined,
    });
    const tunActive = Boolean(
      (res as WakeRemoteDeviceResult & { tun_active?: boolean }).tun_active
    );
    const wokenMacs = res.normalized_macs.length > 0 ? res.normalized_macs : (macs ?? []);
    const macsText = wokenMacs.join(", ");
    if (wokenMacs.length === 0) {
      const errMsg = t("bento.wolMissingMacToast");
      onShowToast(errMsg);
      onFeedback?.({
        status: "failed",
        sentAtMs: Date.now(),
        localPacketsSent: 0,
        peerForwardedCount: 0,
        tunActive,
        errorMessage: errMsg,
      });
      return false;
    }
    if (res.local_packets_sent === 0 && res.peer_forwarded_count === 0) {
      const errSuffix = res.cloud_error ? ` (${res.cloud_error})` : "";
      const errMsg = tunActive
        ? t("bento.wolNoRelayPeerVpnToast", { macs: macsText, err: errSuffix })
        : t("bento.wolNoRelayPeerToast", { macs: macsText, err: errSuffix });
      onShowToast(errMsg);
      onFeedback?.({
        status: "failed",
        sentAtMs: Date.now(),
        localPacketsSent: 0,
        peerForwardedCount: 0,
        tunActive,
        errorMessage: errMsg,
      });
      return false;
    }
    if (tunActive && res.local_packets_sent === 0) {
      onShowToast(
        t("bento.wolSentVpnWarnToast", {
          macs: macsText,
          peers: res.peer_forwarded_count,
        })
      );
    } else {
      onShowToast(
        t("bento.wolSentSummaryToast", {
          macs: macsText,
          local: res.local_packets_sent,
          peers: res.peer_forwarded_count,
        })
      );
    }
    onFeedback?.({
      status: "sent",
      sentAtMs: Date.now(),
      localPacketsSent: res.local_packets_sent,
      peerForwardedCount: res.peer_forwarded_count,
      tunActive,
    });
    onWakeSuccess?.(deviceId);
    return true;
  }

  const hasMacs = Boolean(macs && macs.length > 0);
  const [wolSettled, whSettled] = await Promise.allSettled([
    hasMacs
      ? remoteApi.wakeRemoteDevice(deviceId, {
          macs,
          broadcastAddrs: broadcastAddrs?.length ? broadcastAddrs : undefined,
        })
      : Promise.resolve(null),
    remoteApi.triggerCustomPowerWebhook({
      url: activeWebhook.url,
      method: activeWebhook.method,
      headers: activeWebhook.headers,
      body: activeWebhook.body,
      timeoutMs: 10_000,
    }),
  ]);

  const wolRes = wolSettled.status === "fulfilled" ? wolSettled.value : null;
  const tunActive = Boolean(
    (wolRes as (WakeRemoteDeviceResult & { tun_active?: boolean }) | null)?.tun_active
  );
  const wolSucceeded = Boolean(
    wolRes && (wolRes.local_packets_sent > 0 || wolRes.peer_forwarded_count > 0)
  );
  const wokenMacs = wolRes
    ? wolRes.normalized_macs.length > 0
      ? wolRes.normalized_macs
      : (macs ?? [])
    : (macs ?? []);
  const macsText = wokenMacs.join(", ");

  let webhookSucceeded = false;
  let webhookStatus = 0;
  let webhookErr = "";
  if (whSettled.status === "fulfilled") {
    webhookStatus = whSettled.value.status;
    if (whSettled.value.ok) {
      webhookSucceeded = true;
    } else {
      webhookErr = `HTTP ${whSettled.value.status}${
        whSettled.value.responsePreview ? ` · ${whSettled.value.responsePreview}` : ""
      }`;
    }
  } else {
    webhookErr = localizeRemoteError(whSettled.reason, t);
  }

  if (wolSucceeded && webhookSucceeded) {
    onShowToast(
      t("bento.wolAndWebhookSentToast", {
        macs: macsText,
        local: wolRes?.local_packets_sent ?? 0,
        peers: wolRes?.peer_forwarded_count ?? 0,
        status: webhookStatus,
      })
    );
    onFeedback?.({
      status: "sent",
      sentAtMs: Date.now(),
      localPacketsSent: wolRes?.local_packets_sent ?? 0,
      peerForwardedCount: wolRes?.peer_forwarded_count ?? 0,
      tunActive,
      webhookStatus,
    });
    onWakeSuccess?.(deviceId);
    return true;
  }
  if (webhookSucceeded) {
    onShowToast(t("bento.wolWebhookSentToast", { status: webhookStatus }));
    onFeedback?.({
      status: "sent",
      sentAtMs: Date.now(),
      localPacketsSent: wolRes?.local_packets_sent ?? 0,
      peerForwardedCount: wolRes?.peer_forwarded_count ?? 0,
      tunActive,
      webhookStatus,
      webhookOnly: !hasMacs,
    });
    onWakeSuccess?.(deviceId);
    return true;
  }
  if (wolSucceeded && wolRes) {
    onShowToast(
      t("bento.wolOkWebhookFailedToast", {
        macs: macsText,
        local: wolRes.local_packets_sent,
        peers: wolRes.peer_forwarded_count,
        err: webhookErr,
      })
    );
    onFeedback?.({
      status: "sent",
      sentAtMs: Date.now(),
      localPacketsSent: wolRes.local_packets_sent,
      peerForwardedCount: wolRes.peer_forwarded_count,
      tunActive,
    });
    onWakeSuccess?.(deviceId);
    return true;
  }

  const wolErr =
    wolSettled.status === "rejected"
      ? localizeRemoteError(wolSettled.reason, t)
      : wolRes?.cloud_error || "";
  const errMsg = t("bento.wolWebhookFailedToast", {
    err: wolErr ? `${webhookErr}; WoL: ${wolErr}` : webhookErr,
  });
  onShowToast(errMsg);
  onFeedback?.({
    status: "failed",
    sentAtMs: Date.now(),
    localPacketsSent: wolRes?.local_packets_sent ?? 0,
    peerForwardedCount: wolRes?.peer_forwarded_count ?? 0,
    tunActive,
    errorMessage: errMsg,
  });
  return false;
}

const telemetryMemoryCache = new Map<string, RemoteSystemTelemetry>();

export interface BentoDeviceHomeViewProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  language: string;
  displayVersion: string;
  selectedItem: ActiveWorkbenchDeviceItem;
  allItems: ActiveWorkbenchDeviceItem[];
  deviceMetaMap: DeviceUserMetaMap;
  thumbnails: Record<string, string>;
  hostSessionScopes?: HostSessionScopeMap;
  onWall: boolean;
  connecting: boolean;
  nowMs: number;
  remoteApps: RemoteAppEntry[];
  loadingApps: boolean;
  apkInstalling: boolean;
  onSelectDevice: (itemKey: string) => void;
  onSelectVmTarget?: (hostId: string, targetId: string) => void;
  onJumpToDeviceManager: () => void;
  onPrimaryEnter: (
    item: ActiveWorkbenchDeviceItem,
    viewOnly?: boolean,
    preferredTarget?: RemoteTargetSummary
  ) => void;
  onEnterDisplayTarget: (
    item: ActiveWorkbenchDeviceItem,
    target: RemoteTargetSummary,
    viewOnly?: boolean
  ) => void;
  customDirectAddr?: string | null;
  onForceDirectConnect?: (addr: string) => void;
  onToggleWallPin: () => void;
  onOpenTransfer: (item: ActiveWorkbenchDeviceItem) => void;
  onOpenTerminal: (item: ActiveWorkbenchDeviceItem) => void;
  onRefreshDevice: (item: ActiveWorkbenchDeviceItem) => void;
  onDisconnectHost: (hostId: string) => void;
  onHostPowerActionSent?: (hostId: string, action: "reboot" | "shutdown") => void;
  onControlTarget: (
    hostId: string,
    targetId: string,
    action: "start" | "stop" | "clone" | "blackout_on" | "blackout_off"
  ) => void;
  onInstallApkQuick: () => void;
  onLaunchAndroidApp: (hostId: string, target: RemoteTargetSummary, pkg: string) => void;
  onOpenWirelessSecondDisplay?: (preferredHostId?: string) => void;
  onOpenPortMapping?: (
    deviceId?: string,
    options?: { autoConnectIfOnline?: boolean }
  ) => void;
  portMappingActiveCountByDevice?: Record<string, number>;
  onOpenFolderMapping?: (deviceId?: string) => void;
  folderMappingRuleCountByDevice?: Record<string, number>;
  onSetDeviceRemark: (deviceId: string, remark: string) => void;
  onRenameMeshDevice?: (deviceId: string, displayName: string) => Promise<void> | void;
  onToggleDeviceFavorite: (deviceId: string) => void;
  onOpenChangelogModal: () => void;
  onOpenFaqFeedbackModal: () => void;
  onShowToast: (msg: string) => void;
  onStartControlWithRecording?: (
    item: ActiveWorkbenchDeviceItem,
    preferredTarget?: RemoteTargetSummary
  ) => void;
  canDeleteDevice?: (item: ActiveWorkbenchDeviceItem) => boolean;
  onRequestDeleteDevice?: (item: ActiveWorkbenchDeviceItem) => void;
  matchedCloudNode?: MeshNodeSummary | null;
  bookmarks?: SavedHostBookmark[];
  discoveredPeers?: DiscoveredPeer[];
  onWakeSuccess?: (deviceId: string) => void;
  onReconnectWithRouteMode?: (deviceId: string, nextMode: DeviceRouteModeOverride) => void;
  onReconnectWithEndpoint?: (deviceId: string, payload: EndpointSelectionPayload) => void;
  onUpdateHostEndpoints?: (
    hostId: string,
    addAddr?: string | null,
    removeAddr?: string | null,
    hostName?: string | null
  ) => Promise<void> | void;
  effectiveSelfHostedRelayId?: string | null;
  selectedOfficialNodeId?: string | null;
}

export function BentoDeviceHomeView(props: BentoDeviceHomeViewProps) {
  const {
    t,
    language,
    displayVersion,
    selectedItem,
    allItems,
    thumbnails,
    hostSessionScopes = {},
    onWall,
    connecting,
    nowMs,
    remoteApps,
    loadingApps,
    apkInstalling,
    onSelectDevice,
    onSelectVmTarget,
    onJumpToDeviceManager,
    onPrimaryEnter,
    onEnterDisplayTarget,
    customDirectAddr = null,
    onForceDirectConnect,
    onToggleWallPin,
    onOpenTransfer,
    onOpenTerminal,
    onRefreshDevice,
    onDisconnectHost,
    onHostPowerActionSent,
    onControlTarget,
    onInstallApkQuick,
    onLaunchAndroidApp,
    onOpenWirelessSecondDisplay,
    onOpenPortMapping,
    portMappingActiveCountByDevice,
    onOpenFolderMapping,
    folderMappingRuleCountByDevice,
    onSetDeviceRemark,
    onRenameMeshDevice,
    onToggleDeviceFavorite,
    onOpenChangelogModal,
    onOpenFaqFeedbackModal,
    onShowToast,
    onStartControlWithRecording,
    canDeleteDevice,
    onRequestDeleteDevice,
    matchedCloudNode = null,
    bookmarks = [],
    discoveredPeers = [],
    onWakeSuccess,
    onReconnectWithRouteMode,
    onReconnectWithEndpoint,
    onUpdateHostEndpoints,
    effectiveSelfHostedRelayId = null,
    selectedOfficialNodeId = null,
  } = props;

  const appLauncherEnabled = usePluginEnabled("kuku.app-launcher");
  const emulatorSupportEnabled = useEmulatorSupportEnabled();

  const routeDeviceId =
    selectedItem.kind === "connected"
      ? selectedItem.host.host_id
      : selectedItem.node.device_id;
  const [telemetry, setTelemetry] = useState<RemoteSystemTelemetry | null>(
    () => telemetryMemoryCache.get(selectedItem.deviceId) ?? null
  );
  const [telemetryLoading, setTelemetryLoading] = useState(false);
  const [offlineRefreshSpin, setOfflineRefreshSpin] = useState(false);
  const [routeModeOverride, setRouteModeOverride] = useState<DeviceRouteModeOverride>(() =>
    getDeviceRouteModeOverride(routeDeviceId)
  );
  const [preferredEndpoint, setPreferredEndpoint] = useState<string | null>(() =>
    getDevicePreferredEndpoint(routeDeviceId)
  );

  useEffect(() => {
    setRouteModeOverride(getDeviceRouteModeOverride(routeDeviceId));
    setPreferredEndpoint(getDevicePreferredEndpoint(routeDeviceId));
    const handler = (ev: Event) => {
      const detail = (ev as CustomEvent<{ deviceId?: string; mode?: DeviceRouteModeOverride }>)
        .detail;
      if (detail?.deviceId === routeDeviceId && detail.mode) {
        setRouteModeOverride(detail.mode);
      }
    };
    window.addEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, handler);
    const unsubEp = subscribeDevicePreferredEndpoints(() => {
      setPreferredEndpoint(getDevicePreferredEndpoint(routeDeviceId));
      setRouteModeOverride(getDeviceRouteModeOverride(routeDeviceId));
    });
    return () => {
      window.removeEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, handler);
      unsubEp();
    };
  }, [routeDeviceId]);

  const matchedBookmark = useMemo(
    () => bookmarks.find((b) => b.host_id === routeDeviceId) ?? null,
    [bookmarks, routeDeviceId]
  );
  const endpointCandidates = useMemo(
    () =>
      collectDeviceEndpointCandidates({
        node: selectedItem.kind === "cloud" ? selectedItem.node : matchedCloudNode,
        connectedHost: selectedItem.kind === "connected" ? selectedItem.host : null,
        bookmark: matchedBookmark,
        discoveredPeers,
        pinnedAddr: preferredEndpoint,
      }),
    [selectedItem, matchedCloudNode, matchedBookmark, discoveredPeers, preferredEndpoint]
  );
  const endpointDefaultPort =
    (selectedItem.kind === "cloud" ? selectedItem.node.krp_port : matchedCloudNode?.krp_port) ||
    17582;
  const [selectedMonitorIdx, setSelectedMonitorIdx] = useState(0);
  const [remarkModalOpen, setRemarkModalOpen] = useState(false);
  const [remarkDraft, setRemarkDraft] = useState(selectedItem.remark ?? "");
  const [globalNameDraft, setGlobalNameDraft] = useState(selectedItem.rawTitle);
  const [globalRenameBusy, setGlobalRenameBusy] = useState(false);
  const [powerConfirmAction, setPowerConfirmAction] = useState<"reboot" | "shutdown" | null>(null);
  const [powerBusy, setPowerBusy] = useState(false);
  const [quickBusyLabel, setQuickBusyLabel] = useState<string | null>(null);
  const [guideModalOpen, setGuideModalOpen] = useState(false);
  const [maskIp, setMaskIp] = useState(false);
  const [wolBusy, setWolBusy] = useState(false);
  const [wakeFeedbackByDeviceId, setWakeFeedbackByDeviceId] = useState<
    Record<string, WakeOnLanInlineFeedback>
  >({});
  const [wolNowMs, setWolNowMs] = useState<number>(() => Date.now());
  const [webhookActive, setWebhookActive] = useState(() => hasActiveDevicePowerWebhook(routeDeviceId));
  const [, setWebhookRev] = useState(0);
  const [webhookModalTarget, setWebhookModalTarget] = useState<{
    deviceId: string;
    displayName: string;
  } | null>(null);

  useEffect(() => {
    setWebhookActive(hasActiveDevicePowerWebhook(routeDeviceId));
    const handler = (ev: Event) => {
      setWebhookRev((n) => n + 1);
      const detail = (ev as CustomEvent<{ deviceId?: string }>).detail;
      if (!detail?.deviceId || detail.deviceId === routeDeviceId) {
        setWebhookActive(hasActiveDevicePowerWebhook(routeDeviceId));
      }
    };
    window.addEventListener(DEVICE_POWER_WEBHOOK_EVENT, handler);
    return () => window.removeEventListener(DEVICE_POWER_WEBHOOK_EVENT, handler);
  }, [routeDeviceId]);
  const [latestChangelog, setLatestChangelog] = useState<PublicChangelogEntry | null>(null);
  const quickSendFileRef = useRef<HTMLInputElement | null>(null);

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
    setSelectedMonitorIdx(0);
    setTelemetry(telemetryMemoryCache.get(selectedItem.deviceId) ?? null);
    setRemarkDraft(selectedItem.remark ?? "");
  }, [selectedItem.deviceId, selectedItem.remark]);

  useEffect(() => {
    if (!CLOUD_COMPILED_IN) return;
    let cancelled = false;
    void remoteApi
      .fetchAppChangelogs()
      .then((list) => {
        if (!cancelled && Array.isArray(list) && list.length > 0) {
          setLatestChangelog(list[0]);
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, []);


  // Low-overhead 3s on-demand telemetry polling ONLY while connected & visible on Home
  useEffect(() => {
    if (selectedItem.kind !== "connected" || !selectedItem.online) {
      return;
    }
    const hostId = selectedItem.host.host_id;
    const targetId = selectedItem.target.id;
    const devId = selectedItem.deviceId;
    let cancelled = false;

    const sampleOnce = async (isPeriodic = false) => {
      if (
        typeof document !== "undefined" &&
        (document.hidden ||
          document.visibilityState === "hidden" ||
          (isPeriodic && !document.hasFocus()))
      ) {
        return;
      }
      try {
        const res = await remoteApi.getRemoteSystemTelemetry(hostId, targetId);
        if (!cancelled && res) {
          telemetryMemoryCache.set(devId, res);
          setTelemetry(res);
        }
      } catch {
        // Legacy/mobile host without system telemetry: silently keep null
      }
    };

    void sampleOnce(false);
    const timer = window.setInterval(() => {
      void sampleOnce(true);
    }, 3000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [
    selectedItem.deviceId,
    selectedItem.kind,
    selectedItem.online,
    selectedItem.kind === "connected" ? selectedItem.host.host_id : "",
    selectedItem.kind === "connected" ? selectedItem.target.id : "",
  ]);

  const displays = useMemo<RemoteTargetSummary[]>(() => {
    if (selectedItem.kind === "connected") {
      return selectedItem.host.targets.length > 0
        ? selectedItem.host.targets
        : [selectedItem.target];
    }
    if (selectedItem.node.targets.length > 0) {
      return selectedItem.node.targets;
    }
    const fallbackKind: RemoteNodeKind = selectedItem.node.node_kind || "windows_desktop";
    return [
      {
        id: "display-0",
        name: selectedItem.displayTitle,
        status: selectedItem.online ? "online" : "stopped",
        resolution: [1920, 1080],
        refresh_rate: 60,
        android_api: null,
        capabilities: {
          node_kind: fallbackKind,
          media: {
            codecs: ["h264"],
            supports_yuv444: false,
            supports_audio_capture: false,
            max_refresh_rate: 60,
          },
          input: {
            multitouch_slots: 0,
            hid_keyboard: true,
            gamepad: false,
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
    ];
  }, [selectedItem]);

  useEffect(() => {
    if (selectedMonitorIdx >= displays.length) {
      setSelectedMonitorIdx(Math.max(0, displays.length - 1));
    }
  }, [displays.length, selectedMonitorIdx]);

  const isVm = selectedItem.platformKind === "vm";
  const hasRealVmTargets =
    isVm &&
    (selectedItem.kind === "connected"
      ? selectedItem.host.targets.length > 0
      : selectedItem.node.targets.length > 0);
  const matchedVmIdx =
    isVm && selectedItem.target
      ? displays.findIndex((d) => d.id === selectedItem.target?.id)
      : -1;
  const effectiveMonitorIdx =
    isVm && matchedVmIdx >= 0
      ? matchedVmIdx
      : selectedMonitorIdx >= 0 && selectedMonitorIdx < displays.length
      ? selectedMonitorIdx
      : 0;
  const activeDisplay = displays[effectiveMonitorIdx] ?? displays[0];
  const resTuple = activeDisplay?.resolution ?? [1920, 1080];
  const fpsVal = activeDisplay?.refresh_rate ?? 60;
  const isHeadless =
    (selectedItem.kind === "connected" &&
      (selectedItem.target.capabilities.node_kind === "linux_server" ||
        (resTuple[0] === 0 && selectedItem.target.capabilities.media.codecs.length === 0))) ||
    (selectedItem.kind === "cloud" && selectedItem.node.node_kind === "linux_server");
  const isAndroidOrVm =
    selectedItem.platformKind === "android" || selectedItem.platformKind === "vm";
  const isDesktop =
    selectedItem.platformKind === "windows" ||
    selectedItem.platformKind === "macos" ||
    selectedItem.platformKind === "linux" ||
    selectedItem.platformKind === "harmony";

  const activeVmRunning =
    !isVm ||
    Boolean(
      selectedItem.online &&
        activeDisplay &&
        (activeDisplay.status === "running" || activeDisplay.status === "online")
    );
  const isSelectedVmStopped = Boolean(
    isVm &&
      selectedItem.online &&
      !(selectedItem.kind === "cloud" && selectedItem.hostDisabled) &&
      activeDisplay &&
      !activeVmRunning &&
      activeDisplay.capabilities.android?.supports_vm_lifecycle
  );

  const preferredMonitorTarget =
    !isHeadless && (isVm || (!isAndroidOrVm && effectiveMonitorIdx > 0))
      ? activeDisplay
      : undefined;

  const handleHeroEnter = (viewOnly = false) => {
    if (isSelectedVmStopped && selectedItem.kind === "connected" && activeDisplay) {
      onControlTarget(selectedItem.host.host_id, activeDisplay.id, "start");
      return;
    }
    if (preferredMonitorTarget) {
      onEnterDisplayTarget(selectedItem, preferredMonitorTarget, viewOnly);
      return;
    }
    onPrimaryEnter(selectedItem, viewOnly);
  };

  const marker = markerForDevice(selectedItem);
  const wolSourceNode =
    selectedItem.kind === "cloud" ? selectedItem.node : matchedCloudNode;
  const hasConfiguredWol = isNodeWolConfigured(wolSourceNode);
  const canWakeOnLan =
    selectedItem.kind === "cloud" &&
    canShowWakeButtonForCloudNode(selectedItem.node, marker, {
      hasActiveWebhook: webhookActive,
    });
  const knownWolMacs = hasConfiguredWol ? wolSourceNode?.wol_macs ?? [] : [];
  const knownWolBroadcasts = hasConfiguredWol
    ? wolSourceNode?.wol_broadcast_addrs ?? []
    : [];

  const triggerWolSend = async () => {
    if (wolBusy || selectedItem.kind !== "cloud") return;
    if (knownWolMacs.length === 0 && !hasActiveDevicePowerWebhook(selectedItem.node.device_id)) {
      onShowToast(t("hostWol.hostNotConfiguredToast"));
      return;
    }
    const devId = selectedItem.node.device_id;
    const startedAt = Date.now();
    setWolBusy(true);
    setWolNowMs(startedAt);
    setWakeFeedbackByDeviceId((prev) => ({
      ...prev,
      [devId]: { status: "sending", sentAtMs: startedAt },
    }));
    try {
      await dispatchWakeOnLanWithFeedback({
        t,
        deviceId: devId,
        macs: knownWolMacs,
        broadcastAddrs: knownWolBroadcasts,
        onShowToast,
        onWakeSuccess,
        onFeedback: (fb) => {
          setWolNowMs(fb.sentAtMs);
          setWakeFeedbackByDeviceId((prev) => ({
            ...prev,
            [devId]: fb,
          }));
        },
      });
    } catch (e) {
      const msg = localizeRemoteError(e, t);
      const finishedAt = Date.now();
      setWolNowMs(finishedAt);
      setWakeFeedbackByDeviceId((prev) => ({
        ...prev,
        [devId]: {
          status: "failed",
          sentAtMs: finishedAt,
          errorMessage: msg,
        },
      }));
      onShowToast(msg);
    } finally {
      setWolBusy(false);
    }
  };

  const osBaseLabel = telemetry?.os_name || markerCaption(
    marker,
    selectedItem.kind === "connected" ? selectedItem.host.host_platform : selectedItem.node.os_platform,
  );

  const networkAddressEntries = useMemo(() => {
    const stripHostOnly = (raw: string): string => {
      const clean = formatCleanPeerAddr(raw);
      if (!clean) return "";
      if (clean.startsWith("[")) {
        const end = clean.indexOf("]");
        return end > 1 ? clean.slice(1, end) : clean;
      }
      const firstColon = clean.indexOf(":");
      const lastColon = clean.lastIndexOf(":");
      if (firstColon > 0 && firstColon === lastColon) {
        return clean.slice(0, firstColon);
      }
      return clean;
    };

    const entries: Array<{ addr: string; kind: "active" | "lan" | "overlay" | "wan" }> = [];
    const seen = new Set<string>();
    const pushEntry = (
      raw: string | null | undefined,
      kind: "active" | "lan" | "overlay" | "wan"
    ) => {
      if (!raw) return;
      const addr = stripHostOnly(raw);
      if (!addr) return;
      const key = addr.toLowerCase();
      if (seen.has(key)) return;
      seen.add(key);
      entries.push({ addr, kind });
    };

    if (selectedItem.kind === "connected") {
      const rawAddr = selectedItem.host.addr || "";
      const clean = formatCleanPeerAddr(rawAddr);
      if (
        clean &&
        !rawAddr.toLowerCase().includes("/v1/relay") &&
        !rawAddr.toLowerCase().includes("/v1/self-relay") &&
        !clean.includes("kukuvm.com") &&
        !clean.startsWith("relay")
      ) {
        pushEntry(clean, "active");
      }
    }

    const addrSourceNode =
      selectedItem.kind === "cloud" ? selectedItem.node : matchedCloudNode;
    if (addrSourceNode) {
      const lanList: string[] = [];
      const overlayList: string[] = [];
      for (const raw of addrSourceNode.lan_addrs ?? []) {
        if (isOverlayMeshAddr(raw)) {
          overlayList.push(raw);
        } else {
          lanList.push(raw);
        }
      }
      for (const raw of lanList) pushEntry(raw, "lan");
      for (const raw of overlayList) pushEntry(raw, "overlay");
      for (const raw of addrSourceNode.wan_addrs ?? []) pushEntry(raw, "wan");
    }

    return entries;
  }, [selectedItem, matchedCloudNode]);

  const rawIpAddr = useMemo(() => {
    if (networkAddressEntries.length > 0) {
      return networkAddressEntries[0].addr;
    }
    if (selectedItem.kind === "connected") {
      return selectedItem.host.transport_kind === "direct_p2p"
        ? isHostOnLan(selectedItem.host)
          ? t("hosts.pathLanDirect")
          : t("hosts.pathDirectP2p")
        : selectedItem.host.transport_kind === "self_hosted_relay"
        ? t("hosts.pathSelfHosted")
        : t("hosts.pathOfficialRelay");
    }
    return "Self-Hosted Mesh";
  }, [networkAddressEntries, selectedItem, t]);

  const formatMaskedIpAddr = (addr: string): string => {
    if (!maskIp) return addr;
    if (/^\d+\.\d+\.\d+\.\d+$/.test(addr)) {
      const parts = addr.split(".");
      return `${parts[0]}.${parts[1]}.*.*`;
    }
    return "•••.•••.•••";
  };

  const displayIpAddr = useMemo(
    () => formatMaskedIpAddr(rawIpAddr),
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [maskIp, rawIpAddr]
  );

  const isTerminalOnly =
    selectedItem.kind === "connected" &&
    isTerminalOnlyConnected(selectedItem.host.host_id, hostSessionScopes);
  const isTransferOnly =
    selectedItem.kind === "connected" &&
    isTransferOnlyConnected(selectedItem.host.host_id, hostSessionScopes);
  const allowDesktopPreview =
    selectedItem.kind === "connected" &&
    shouldShowDesktopThumbnail(selectedItem.host.host_id, hostSessionScopes);

  const thumbUrl =
    selectedItem.kind === "connected" && allowDesktopPreview
      ? thumbnails[`${selectedItem.host.host_id}:${activeDisplay.id}`] ??
        thumbnails[`${selectedItem.host.host_id}:${selectedItem.target.id}`]
      : undefined;

  const offlineAgoText = !selectedItem.online
    ? formatRelativeOfflineAgo(selectedItem.lastSeenMs, nowMs, t)
    : "";

  const supportsTerminal =
    isDesktop ||
    isHeadless ||
    (selectedItem.kind === "connected" && Boolean(selectedItem.target.capabilities.terminal));

  const supportsSecondDisplay =
    isDesktop &&
    Boolean(onOpenWirelessSecondDisplay) &&
    (selectedItem.kind === "connected"
      ? isDesktopTargetSecondDisplayEligible(selectedItem.target)
      : isMeshNodeSecondDisplayEligible(selectedItem.node));

  const isDeviceConnected =
    selectedItem.kind === "connected" && Boolean(selectedItem.host.connected);

  const supportsPowerControl =
    selectedItem.kind === "connected"
      ? Boolean(selectedItem.target.capabilities.desktop?.supports_power_control)
      : isDesktop;

  // Favorite & Recently Used Devices (Top 3 excluding currently selected if >1 device exists)
  const favoriteCards = useMemo(() => {
    const others = allItems.filter((i) => i.key !== selectedItem.key);
    const pool = others.length > 0 ? others : allItems;
    const starred = pool.filter((i) => i.favorite);
    if (starred.length >= 3) return starred.slice(0, 3);
    const unstarred = pool
      .filter((i) => !i.favorite)
      .sort((a, b) => Number(b.online) - Number(a.online));
    return [...starred, ...unstarred].slice(0, 3);
  }, [allItems, selectedItem.key]);

  // Helper: ensure connected host (auto-connects mesh node on demand via Smart Connect!)
  const ensureConnectedHostAndTarget = async (): Promise<{
    hostId: string;
    targetId: string;
  } | null> => {
    if (selectedItem.kind === "connected") {
      return {
        hostId: selectedItem.host.host_id,
        targetId: activeDisplay?.id ?? selectedItem.target.id,
      };
    }
    if (!selectedItem.online || selectedItem.hostDisabled) {
      onShowToast(
        selectedItem.online && selectedItem.hostDisabled
          ? t("kuku.targetHostingDisabledToast")
          : t("bento.deviceOfflineHint")
      );
      return null;
    }
    try {
      setTelemetryLoading(true);
      const savedBookmarks = await remoteApi.listSavedBookmarks().catch(() => []);
      const savedPin =
        savedBookmarks.find((b) => b.host_id === selectedItem.node.device_id)?.security_pin ??
        null;
      const connected = await remoteApi.smartConnectMeshNode(
        selectedItem.node,
        savedPin,
        effectiveSelfHostedRelayId ?? null,
        selectedOfficialNodeId || null
      );
      onRefreshDevice(selectedItem);
      const firstTg = connected.targets[0]?.id ?? activeDisplay?.id ?? "display-0";
      return { hostId: connected.host_id, targetId: firstTg };
    } catch (e) {
      onShowToast(localizeRemoteError(e, t));
      return null;
    } finally {
      setTelemetryLoading(false);
    }
  };

  const handleQuickScreenshot = async () => {
    if (quickBusyLabel) return;
    setQuickBusyLabel("screenshot");
    try {
      const conn = await ensureConnectedHostAndTarget();
      if (!conn) return;
      const pngDataUrl = await remoteApi.captureTargetThumbnail(conn.hostId, conn.targetId, 1920);
      const safeName = selectedItem.displayTitle.replace(/[^a-zA-Z0-9\u4e00-\u9fa5_-]+/g, "_");
      const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
      const saved = downloadDataUrlScreenshot(pngDataUrl, `KuKu_${safeName}_${stamp}.png`);
      if (saved) {
        onShowToast(t("bento.screenshotSavedToast"));
      } else {
        onShowToast(t("bento.screenshotFailedToast"));
      }
    } catch (e) {
      onShowToast(localizeRemoteError(e, t));
    } finally {
      setQuickBusyLabel(null);
    }
  };

  const handleQuickLockScreen = async () => {
    if (quickBusyLabel) return;
    setQuickBusyLabel("lock");
    try {
      const conn = await ensureConnectedHostAndTarget();
      if (!conn) return;
      await remoteApi.sendRemoteKeyCombo(conn.hostId, conn.targetId, "lock_screen");
      onShowToast(t("bento.lockScreenSentToast"));
    } catch (e) {
      onShowToast(localizeRemoteError(e, t));
    } finally {
      setQuickBusyLabel(null);
    }
  };

  const handleQuickSendFilePicked = async (file: File) => {
    setQuickBusyLabel("send_file");
    try {
      const conn = await ensureConnectedHostAndTarget();
      if (!conn) return;
      onShowToast(t("bento.sendingFileToast", { name: file.name }));
      const stagedPath = await remoteApi.stageLocalPackageFile(file);
      const outcome = await remoteApi.pushLocalFileToRemote(
        conn.hostId,
        conn.targetId,
        stagedPath,
        null
      );
      onShowToast(
        t("bento.sentFileDoneToast", {
          name: file.name,
          detail: outcome.detail || "",
        })
      );
    } catch (e) {
      onShowToast(localizeRemoteError(e, t));
    } finally {
      setQuickBusyLabel(null);
    }
  };

  const handleConfirmPowerControl = async () => {
    if (!powerConfirmAction || powerBusy) return;
    setPowerBusy(true);
    try {
      if (isVm && selectedItem.kind === "connected") {
        const hostId = selectedItem.host.host_id;
        const targetId = activeDisplay?.id ?? selectedItem.target.id;
        if (powerConfirmAction === "reboot") {
          onControlTarget(hostId, targetId, "stop");
          window.setTimeout(
            () => onControlTarget(hostId, targetId, "start"),
            1200
          );
        } else {
          onControlTarget(hostId, targetId, "stop");
        }
        setPowerConfirmAction(null);
        return;
      }
      const conn = await ensureConnectedHostAndTarget();
      if (!conn) return;
      const msg = await remoteApi.hostPowerControl(
        conn.hostId,
        conn.targetId,
        powerConfirmAction
      );
      onHostPowerActionSent?.(conn.hostId, powerConfirmAction);
      onShowToast(msg || t("bento.powerCommandSentToast"));
      setPowerConfirmAction(null);
    } catch (e) {
      onShowToast(localizeRemoteError(e, t));
    } finally {
      setPowerBusy(false);
    }
  };

  const handleProbeTelemetryNow = async () => {
    if (telemetryLoading) return;
    const conn = await ensureConnectedHostAndTarget();
    if (!conn) return;
    setTelemetryLoading(true);
    try {
      const snap = await remoteApi.getRemoteSystemTelemetry(conn.hostId, conn.targetId);
      telemetryMemoryCache.set(selectedItem.deviceId, snap);
      setTelemetry(snap);
    } catch (e) {
      onShowToast(localizeRemoteError(e, t));
    } finally {
      setTelemetryLoading(false);
    }
  };

  const cpuPct = telemetry ? Math.round(Math.max(0, Math.min(100, telemetry.cpu_usage_pct))) : null;
  const memPct =
    telemetry && telemetry.mem_total_bytes > 0
      ? Math.round(
          Math.max(0, Math.min(100, (telemetry.mem_used_bytes / telemetry.mem_total_bytes) * 100))
        )
      : null;
  const diskUsedBytes =
    telemetry && telemetry.disk_total_bytes > 0
      ? Math.max(0, telemetry.disk_total_bytes - telemetry.disk_free_bytes)
      : 0;
  const diskPct =
    telemetry && telemetry.disk_total_bytes > 0
      ? Math.round(Math.max(0, Math.min(100, (diskUsedBytes / telemetry.disk_total_bytes) * 100)))
      : null;

  const changelogSubText = latestChangelog
    ? `v${latestChangelog.version} ${
        language.startsWith("zh")
          ? latestChangelog.title_zh || latestChangelog.title_en
          : latestChangelog.title_en || latestChangelog.title_zh
      }`
    : `v${displayVersion} ${t("bento.changelogDefaultSub")}`;

  const requestReboot = () => {
    if (isVm && selectedItem.kind === "connected") {
      setPowerConfirmAction("reboot");
      return;
    }
    if (selectedItem.kind === "connected" && !supportsPowerControl) {
      onShowToast(t("bento.powerUpgradeHostHint"));
      return;
    }
    setPowerConfirmAction("reboot");
  };
  const requestShutdown = () => {
    if (isVm && selectedItem.kind === "connected") {
      if (!activeVmRunning) {
        onControlTarget(
          selectedItem.host.host_id,
          activeDisplay?.id ?? selectedItem.target.id,
          "start"
        );
        return;
      }
      setPowerConfirmAction("shutdown");
      return;
    }
    if (selectedItem.kind === "connected" && !supportsPowerControl) {
      onShowToast(t("bento.powerUpgradeHostHint"));
      return;
    }
    setPowerConfirmAction("shutdown");
  };
  const paused = selectedItem.kind === "cloud" && selectedItem.hostDisabled;
  const canForceDirect = Boolean(
    !selectedItem.online && !paused && customDirectAddr && onForceDirectConnect
  );
  const unavailable = !selectedItem.online || paused;
  const disabled = (!selectedItem.online && !canForceDirect) || paused || connecting;
  const hasAddress = selectedItem.kind === "connected" ||
    Boolean(selectedItem.node.lan_addrs.length || selectedItem.node.wan_addrs?.length);
  const transport = selectedItem.kind === "connected"
    ? resolveHostTransportSummary(t,selectedItem.host,{compact:false,includeRtt:false}).label : null;
  const morePorts = portMappingActiveCountByDevice?.[selectedItem.deviceId] ?? 0;
  const favoriteLabel = selectedItem.favorite ? t("desk.unstar") : t("bento.setFavoriteBtn");
  const title = isSelectedVmStopped ? t("proHome.bootVmBtn") : canForceDirect
    ? t("proHome.forceDirectConnectBtn") : isHeadless
    ? t("terminal.enterTerminalBtn") : isHandheldMarker(marker) ? t("proHome.enterPhoneBtn")
    : isBrowserMarker(marker) || marker === "unknown" || marker === "harmony"
    ? t("desk.connectNow") : t("proHome.enterDesktopBtn");
  const canGlobalRenameSelected = Boolean(
    onRenameMeshDevice && (selectedItem.kind === "cloud" || Boolean(matchedCloudNode))
  );
  const editRemark = () => {
    setGlobalNameDraft(selectedItem.rawTitle);
    setGlobalRenameBusy(false);
    setRemarkDraft(selectedItem.remark || "");
    setRemarkModalOpen(true);
  };
  const saveRemark = (value: string) => {
    onSetDeviceRemark(selectedItem.deviceId, value);
    setRemarkModalOpen(false);
  };
  const submitRenameAndRemark = async () => {
    if (globalRenameBusy) return;
    const nextGlobal = globalNameDraft.trim();
    const globalChanged =
      canGlobalRenameSelected && Boolean(nextGlobal) && nextGlobal !== selectedItem.rawTitle.trim();
    const remarkChanged = remarkDraft.trim() !== (selectedItem.remark ?? "").trim();
    if (globalChanged && onRenameMeshDevice) {
      setGlobalRenameBusy(true);
      try {
        await onRenameMeshDevice(routeDeviceId, nextGlobal);
      } catch {
        setGlobalRenameBusy(false);
        return;
      }
      setGlobalRenameBusy(false);
    }
    if (remarkChanged) {
      onSetDeviceRemark(selectedItem.deviceId, remarkDraft);
    }
    setRemarkModalOpen(false);
  };
  const status = paused ? t("desk.hostPaused") : !selectedItem.online ? t("proHome.statusOffline") :
    isDeviceConnected ? (isTerminalOnly ? t("bento.terminalConnectedTag") : isTransferOnly ? t("bento.transferConnectedTag") : t("bento.deviceConnectedTag")) : t("proHome.statusOnline");
  const showTerminalPreview = isHeadless || isTerminalOnly;
  const wallpaperLabel = t("desk.display", {index:effectiveMonitorIdx+1});
  const wakeFeedback =
    selectedItem.kind === "cloud" ? wakeFeedbackByDeviceId[selectedItem.deviceId] : undefined;
  const showWolTroubleshootingTip = Boolean(
    wakeFeedback &&
      !selectedItem.online &&
      ((wakeFeedback.status === "sent" &&
        !wakeFeedback.webhookOnly &&
        ((wakeFeedback.peerForwardedCount ?? 0) === 0 ||
          wolNowMs - wakeFeedback.sentAtMs >= 12_000)) ||
        (wakeFeedback.status === "failed" && !wakeFeedback.webhookOnly))
  );
  const showWolVpnBlockedHint = Boolean(
    wakeFeedback &&
      !selectedItem.online &&
      wakeFeedback.status !== "sending" &&
      !wakeFeedback.webhookOnly &&
      wakeFeedback.tunActive &&
      (wakeFeedback.localPacketsSent ?? 0) === 0
  );
  const sendDisabled = !selectedItem.online || Boolean(quickBusyLabel);
  const { copiedKey: copiedAddrKey, markCopied: markAddrCopied } = useCopiedFlag(1800);
  const [starPop, setStarPop] = useState(false);
  const starPopTimerRef = useRef<number | null>(null);

  useEffect(() => {
    return () => {
      if (starPopTimerRef.current !== null) window.clearTimeout(starPopTimerRef.current);
    };
  }, []);

  const copyAddrWithMorph = (addrKey: string, addrValue: string) => {
    void copyTextSafe(addrValue).then(
      (ok) => {
        if (ok) markAddrCopied(addrKey);
        onShowToast(ok ? t("desk.copied") : t("desk.copyFailed"));
      },
      () => onShowToast(t("desk.copyFailed"))
    );
  };

  return (
    <div className="ku-device ku-page">
      <input
        ref={quickSendFileRef}
        type="file"
        hidden
        onChange={(e) => {
          const f = e.target.files?.[0];
          e.target.value = "";
          if (f) void handleQuickSendFilePicked(f);
        }}
      />
      <header className="ku-device-title">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1">
          <h2 className="truncate" title={selectedItem.displayTitle}>{selectedItem.displayTitle}</h2>
          <span role="status" className="ku-status">
            <span
              className={
                unavailable
                  ? "bg-muted-foreground/65"
                  : isDeviceConnected
                  ? "ku-live-dot bg-emerald-600 dark:bg-emerald-400"
                  : "bg-emerald-600 dark:bg-emerald-400"
              }
            />
            {status}{!selectedItem.online && offlineAgoText && " · " + offlineAgoText}
          </span>
        </div>
        <div className="flex items-center gap-1">
          <Button
            variant="ghost"
            size="icon-sm"
            className={`ku-star-btn${selectedItem.favorite ? " is-starred" : ""}${starPop ? " is-pop" : ""}`}
            title={favoriteLabel}
            aria-label={favoriteLabel}
            aria-pressed={selectedItem.favorite}
            onClick={() => {
              setStarPop(false);
              window.requestAnimationFrame(() => setStarPop(true));
              if (starPopTimerRef.current !== null) window.clearTimeout(starPopTimerRef.current);
              starPopTimerRef.current = window.setTimeout(() => {
                starPopTimerRef.current = null;
                setStarPop(false);
              }, 420);
              onToggleDeviceFavorite(selectedItem.deviceId);
            }}
          >
            <Star fill={selectedItem.favorite ? "currentColor" : "none"} />
          </Button>
          <DropdownMenu>
            <DropdownMenuTrigger asChild>
              <Button variant="ghost" size="icon-sm" aria-label={t("desk.more")} title={t("desk.more")}><Ellipsis /></Button>
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" className="w-56">
              <DropdownMenuItem onSelect={editRemark}><Pencil />{t("bento.remarkBtn")}</DropdownMenuItem>
              <DropdownMenuItem onSelect={() => onRefreshDevice(selectedItem)}><RefreshCw />{t("desk.refresh")}</DropdownMenuItem>
              {hasAddress && <DropdownMenuItem onSelect={() => {
                void copyTextSafe(rawIpAddr).then(
                  (ok) => onShowToast(ok ? t("desk.copied") : t("desk.copyFailed")),
                  () => onShowToast(t("desk.copyFailed"))
                );
              }}><Copy />{t("bento.copyDeviceAddr")}</DropdownMenuItem>}
              {!isVm && Boolean(selectedItem.deviceId) && (
                <DropdownMenuItem
                  onSelect={() =>
                    setWebhookModalTarget({
                      deviceId: selectedItem.deviceId,
                      displayName: selectedItem.displayTitle,
                    })
                  }
                >
                  <Webhook />
                  <span className="flex-1 truncate">{t("powerWebhook.entryBtn")}</span>
                  {(webhookActive || hasActiveDevicePowerWebhook(selectedItem.deviceId)) && (
                    <Badge variant="secondary" className="ml-auto px-1.5 py-0 text-[10px]">
                      {t("powerWebhook.enabledBadge")}
                    </Badge>
                  )}
                </DropdownMenuItem>
              )}
              <DropdownMenuSeparator />
              <DropdownMenuItem onSelect={() => setGuideModalOpen(true)}><BookOpen />{t("desk.helpFirst")}</DropdownMenuItem>
              <DropdownMenuItem title={changelogSubText} onSelect={onOpenChangelogModal}><History />{t("bento.changelogCardTitle")}</DropdownMenuItem>
              <DropdownMenuItem onSelect={onOpenFaqFeedbackModal}><CircleHelp />{t("bento.faqCardTitle")}</DropdownMenuItem>
              {supportsSecondDisplay && onOpenWirelessSecondDisplay && (
                <DropdownMenuItem onSelect={() => onOpenWirelessSecondDisplay(selectedItem.deviceId)}>
                  <MonitorUp />{t("secondDisplay.shortBtn")}
                </DropdownMenuItem>
              )}
              {!unavailable && isDesktop && (
                <>
                  <DropdownMenuSeparator />
                  <DropdownMenuItem
                    onSelect={requestReboot}
                    title={!supportsPowerControl ? t("bento.powerUpgradeHostHint") : undefined}
                  >
                    <RotateCcw />{t("bento.toolReboot")}
                  </DropdownMenuItem>
                  <DropdownMenuItem
                    variant="destructive"
                    onSelect={requestShutdown}
                    title={!supportsPowerControl ? t("bento.powerUpgradeHostHint") : undefined}
                  >
                    <Power />{t("bento.toolShutdown")}
                  </DropdownMenuItem>
                </>
              )}
              {!unavailable && isVm && selectedItem.kind === "connected" && Boolean(activeDisplay?.capabilities.android?.supports_vm_lifecycle) && (
                <>
                  <DropdownMenuSeparator />
                  {activeVmRunning ? (
                    <>
                      <DropdownMenuItem onSelect={requestReboot}>
                        <RotateCcw />{t("bento.toolReboot")}
                      </DropdownMenuItem>
                      <DropdownMenuItem variant="destructive" onSelect={requestShutdown}>
                        <Power />{t("proHome.stopVmBtn")}
                      </DropdownMenuItem>
                    </>
                  ) : (
                    <DropdownMenuItem onSelect={requestShutdown}>
                      <Power />{t("proHome.bootVmBtn")}
                    </DropdownMenuItem>
                  )}
                </>
              )}
              {selectedItem.kind === "connected" && (
                <DropdownMenuItem variant="destructive" onSelect={() => onDisconnectHost(selectedItem.host.host_id)}>
                  <Unplug />{t("proHome.moreDisconnect")}
                </DropdownMenuItem>
              )}
              {onRequestDeleteDevice && (!canDeleteDevice || canDeleteDevice(selectedItem)) && <>
                <DropdownMenuSeparator />
                <DropdownMenuItem variant="destructive" onSelect={() => onRequestDeleteDevice(selectedItem)}>
                  <Trash2 />{t("desk.removeDevice")}
                </DropdownMenuItem>
              </>}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>
      </header>
      {unavailable && <Alert>
        <Info/><AlertDescription className="flex flex-col gap-2.5">
          <div className="flex flex-row flex-wrap items-center justify-between gap-3">
            <span>{paused?t("desk.pausedHint"):t("desk.offlineHint")}</span>
            <div className="flex flex-wrap items-center gap-2">
              {canWakeOnLan && (
                <Button size="sm" variant="default" disabled={wolBusy} onClick={() => void triggerWolSend()}>
                  {wolBusy ? <LoaderCircle className="animate-spin" /> : <Power />}
                  {wolBusy ? t("bento.wolWakingBtn") : t("bento.wolWakeBtn")}
                </Button>
              )}
              <Button
                size="sm"
                variant="outline"
                onClick={() => {
                  setOfflineRefreshSpin(true);
                  window.setTimeout(() => setOfflineRefreshSpin(false), 560);
                  onRefreshDevice(selectedItem);
                }}
              >
                <RefreshCw className={offlineRefreshSpin ? "ku-spin-once" : undefined} />
                {t("desk.refresh")}
              </Button>
            </div>
          </div>
          {wakeFeedback && (
            <div role="status" className="grid gap-1 rounded-md border bg-background/70 px-3 py-2 text-xs leading-relaxed">
              {wakeFeedback.status === "sending" ? (
                <p className="text-muted-foreground">{t("bento.wolInlineSending")}</p>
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
        </AlertDescription>
      </Alert>}
      {selectedItem.online && selectedItem.kind === "cloud" && wakeFeedback?.status === "sent" && (
        <Alert className="border-emerald-500/35 bg-emerald-500/10 text-emerald-700 dark:text-emerald-300">
          <Power />
          <AlertDescription>{t("bento.wolInlineHostOnline")}</AlertDescription>
        </Alert>
      )}
      <Card className="ku-device-card">
        <div className="ku-screen">
          <Button className="ku-preview-action" variant="ghost"
            aria-label={showTerminalPreview ? t("terminal.enterTerminalBtn") : title} disabled={disabled}
            onClick={() => {
              if (isTerminalOnly) {
                onOpenTerminal(selectedItem);
                return;
              }
              handleHeroEnter(false);
            }}>
            <DevicePicture image={thumbUrl} marker={marker} terminal={showTerminalPreview}
              label={thumbUrl ? (isVm && activeDisplay ? activeDisplay.name : wallpaperLabel) : isTerminalOnly ? t("bento.terminalPreviewLabel") : t("desk.preview")} />
          </Button>
          {isTerminalOnly && (
            <Badge
              variant="secondary"
              className="pointer-events-none absolute bottom-4 left-4 gap-1.5 border bg-background/90 px-2.5 py-1 text-xs font-normal shadow-xs"
            >
              <SquareTerminal className="size-3.5" />
              {t("bento.terminalOnlyPreviewBadge")}
            </Badge>
          )}
          {displays.length > 1 && !isAndroidOrVm && !showTerminalPreview && (
            <Select value={String(effectiveMonitorIdx)} onValueChange={(val)=>setSelectedMonitorIdx(Number(val))}>
              <SelectTrigger className="absolute bottom-4 left-4 bg-background" size="sm" aria-label={t("desk.displayInfo")}>
                <SelectValue />
              </SelectTrigger>
              <SelectContent>{displays.map((d,idx) =>
                <SelectItem key={d.id} value={String(idx)}>{t("desk.display", {index:idx+1})}</SelectItem>)}</SelectContent>
            </Select>
          )}
          {isVm && hasRealVmTargets && !showTerminalPreview && (
            displays.length > 1 ? (
              <Select
                value={String(effectiveMonitorIdx)}
                onValueChange={(val) => {
                  const nextIdx = Number(val);
                  setSelectedMonitorIdx(nextIdx);
                  const chosen = displays[nextIdx];
                  if (chosen) {
                    onSelectVmTarget?.(routeDeviceId, chosen.id);
                  }
                }}
              >
                <SelectTrigger
                  className="absolute bottom-4 left-4 max-w-[min(20rem,calc(100%-2rem))] bg-background"
                  size="sm"
                  aria-label={t("proHome.sectionVmDevices")}
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  {displays.map((d, idx) => {
                    const vmOn = selectedItem.online && (d.status === "running" || d.status === "online");
                    return (
                      <SelectItem key={d.id} value={String(idx)}>
                        {d.name} · {vmOn ? t("proHome.statusOnline") : t("proHome.statusOffline")}
                      </SelectItem>
                    );
                  })}
                </SelectContent>
              </Select>
            ) : activeDisplay ? (
              <Badge
                variant="secondary"
                className="pointer-events-none absolute bottom-4 left-4 max-w-[min(20rem,calc(100%-2rem))] gap-1.5 truncate border bg-background/90 px-2.5 py-1 text-xs font-normal shadow-xs"
              >
                <span className={`size-1.5 shrink-0 rounded-full ${activeVmRunning ? "bg-emerald-600 dark:bg-emerald-400" : "bg-muted-foreground/65"}`} />
                <span className="truncate">{activeDisplay.name}</span>
              </Badge>
            ) : null
          )}
        </div>
        <div className="ku-device-actions">
          <Button
            className="ku-cta-primary h-11 w-full"
            size="lg"
            disabled={disabled}
            title={
              canForceDirect && customDirectAddr
                ? t("proHome.forceDirectConnectHint", { addr: customDirectAddr })
                : undefined
            }
            onClick={() => {
              if (canForceDirect && customDirectAddr && onForceDirectConnect) {
                onForceDirectConnect(customDirectAddr);
              } else {
                handleHeroEnter(false);
              }
            }}
          >
            {connecting ? <LoaderCircle className="animate-spin" /> : isHeadless ? <SquareTerminal /> : <DeviceGlyph marker={marker} size={16}/>}
            {connecting?t("desk.connecting"):title}
          </Button>
          {canForceDirect && customDirectAddr && (
            <p
              className="text-[11px] leading-snug text-muted-foreground text-center truncate px-1"
              title={customDirectAddr}
            >
              {t("proHome.forceDirectConnectHint", { addr: customDirectAddr })}
            </p>
          )}
          {!canForceDirect && preferredEndpoint && routeModeOverride !== "force_relay" && (
            <p className="flex items-center justify-center gap-1.5 text-[11px] leading-snug text-muted-foreground px-1">
              <span className="truncate font-mono">
                {t("endpointSwitch.pinnedHintShort", {
                  addr: formatEndpointDisplayAddr(preferredEndpoint, endpointDefaultPort),
                })}
              </span>
              <button
                type="button"
                className="shrink-0 text-primary hover:underline cursor-pointer"
                onClick={() => {
                  if (selectedItem.kind === "connected" && onReconnectWithEndpoint) {
                    onReconnectWithEndpoint(routeDeviceId, {
                      addr: null,
                      forceRelay: false,
                      persist: true,
                    });
                  } else {
                    setDevicePreferredEndpoint(routeDeviceId, null);
                    setPreferredEndpoint(null);
                    onShowToast(t("endpointSwitch.resetAutoToast"));
                  }
                }}
              >
                {t("endpointSwitch.resetAutoLink")}
              </button>
            </p>
          )}
          {canWakeOnLan && (
            <Button className="w-full" variant="default" disabled={wolBusy} onClick={() => void triggerWolSend()}>
              {wolBusy ? <LoaderCircle className="animate-spin" /> : <Power />}
              {wolBusy ? t("bento.wolWakingBtn") : t("bento.wolWakeBtn")}
            </Button>
          )}
          {selectedItem.kind === "connected" && <Button variant="destructive" disabled={!isDeviceConnected}
            onClick={()=>onDisconnectHost(selectedItem.host.host_id)}><Unplug />{t("kuku.disconnectNow")}</Button>}
          <Separator className="my-2.5" />
          {!isHeadless && <Button variant="ghost" disabled={unavailable || connecting || (isVm && selectedItem.kind === "connected" && !activeVmRunning)} onClick={() => handleHeroEnter(true)}>
            <Eye />{t("desk.homeView")}<ChevronRight />
          </Button>}
          <Button
            variant="ghost"
            disabled={unavailable || connecting || (isVm && selectedItem.kind === "connected" && !activeVmRunning)}
            onClick={() => onOpenTransfer(selectedItem)}
          >
            <FolderOpen />
            {t("proHome.toolbarTransfer")}
            <ChevronRight />
          </Button>
          <PluginActionSlot
            slot="device.action"
            variant="bento-action"
            ctx={{
              t,
              deviceId: selectedItem.deviceId,
              deviceName: selectedItem.displayTitle,
              online: selectedItem.online,
              connected: selectedItem.kind === "connected",
              connecting,
              isHeadless,
              isAndroidOrVm,
              supportsTerminal,
              apkInstalling,
              onWall,
              portMappingCount: morePorts,
              folderMappingCount: folderMappingRuleCountByDevice?.[selectedItem.deviceId] ?? 0,
              onOpenTransfer: () => onOpenTransfer(selectedItem),
              onOpenTerminal: () => onOpenTerminal(selectedItem),
              onOpenPortMapping: onOpenPortMapping
                ? () => onOpenPortMapping(selectedItem.deviceId, { autoConnectIfOnline: true })
                : undefined,
              onOpenFolderMapping: onOpenFolderMapping
                ? () => onOpenFolderMapping(selectedItem.deviceId)
                : undefined,
              onInstallApk: onInstallApkQuick,
              onToggleWallPin,
            }}
          />
          <PluginSlotMount
            slotId="device.action"
            variant="device-action"
            t={t}
            platform={isWebControllerRuntime() ? "web" : "desktop"}
            connected={selectedItem.online}
            deviceId={selectedItem.deviceId}
            hostId={selectedItem.kind === "connected" ? selectedItem.host.host_id : selectedItem.node.device_id}
            hostOs={selectedItem.platformKind}
          />
        </div>
      </Card>
      {appLauncherEnabled && isAndroidOrVm && (loadingApps || (selectedItem.kind==="connected" && remoteApps.length>0)) && <>
        <h3 className="font-medium">{t("desk.moreApps")}</h3>
        <div className="flex flex-wrap gap-3">
          {loadingApps && <span role="status">{t("drawer.loadingApps")}</span>}
          {selectedItem.kind === "connected" && remoteApps.slice(0,8).map(app =>
            <Button key={app.package_name} variant="outline" className="max-w-48"
              onClick={()=>onLaunchAndroidApp(selectedItem.host.host_id, activeDisplay ?? selectedItem.target, app.package_name)}>
              {app.icon_data_url ? <img src={app.icon_data_url} alt="" className="size-5"/> : marker === "vm" ? <KukuVmLogo size={21}/> : <KukuLogo size={21}/>}
              <span className="truncate">{app.label}</span>
            </Button>)}
        </div>
      </>}
      <Tabs defaultValue="info" className="ku-device-tabs">
        <TabsList sliding className="ku-tabbar ku-segmented-tabbar">
          <TabsTrigger value="info">{t("bento.deviceInfoTitle")}</TabsTrigger>
          <TabsTrigger value="tools">{t("desk.tools")}</TabsTrigger>
          <TabsTrigger value="stats">{t("desk.readerStatus")}</TabsTrigger>
          <TabsTrigger value="favorites">{t("bento.favoriteDevicesTitle")}</TabsTrigger>
        </TabsList>
        <TabsContent value="info">
          <dl className="ku-specs">
            <div><dt>{t("desk.os")}</dt><dd>{osBaseLabel || "—"}</dd></div>
            {selectedItem.remark && <div><dt>{t("kuku.deviceNameLabel")}</dt><dd>{selectedItem.rawTitle}</dd></div>}
            {isHeadless ? <div><dt>{t("desk.displayInfo")}</dt><dd>{t("bento.headlessPty")}</dd></div> : <>
              <div><dt>{t("bento.specResolution")}</dt><dd>{activeDisplay && selectedItem.target
                ? resTuple[0]+" × "+resTuple[1] : "—"}</dd></div>
              <div><dt>{t("bento.specRefreshRate")}</dt><dd>{activeDisplay && selectedItem.target && fpsVal ? fpsVal+" Hz" : "—"}</dd></div>
            </>}
            {hasAddress ? <div><dt>{t("bento.specNetworkAddr")}</dt><dd>
              {networkAddressEntries.length >= 2 ? (
                <div className="flex flex-wrap items-center gap-1.5">
                  {networkAddressEntries.map((entry) => {
                    const entryKey = `${entry.kind}:${entry.addr}`;
                    const isCopied = copiedAddrKey === entryKey;
                    const routeLabel =
                      entry.kind === "overlay"
                        ? "Overlay"
                        : entry.kind === "wan"
                        ? "WAN"
                        : entry.kind === "lan"
                        ? "LAN"
                        : isOverlayMeshAddr(entry.addr)
                        ? "Overlay"
                        : isLanEndpointAddr(entry.addr)
                        ? "LAN"
                        : "WAN";
                    return (
                      <Button
                        key={entryKey}
                        type="button"
                        variant="outline"
                        size="sm"
                        data-copied={isCopied ? "true" : undefined}
                        className="ku-ip-chip h-6 px-2 text-xs font-normal gap-1.5"
                        title={t("bento.copyDeviceAddr")}
                        onClick={() => copyAddrWithMorph(entryKey, entry.addr)}
                      >
                        <span className="text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
                          {routeLabel}
                        </span>
                        <span className="tabular-nums">{formatMaskedIpAddr(entry.addr)}</span>
                        {isCopied ? (
                          <Check className="ku-copy-check size-3 text-emerald-600 dark:text-emerald-400" />
                        ) : (
                          <Copy className="size-3 opacity-60" />
                        )}
                      </Button>
                    );
                  })}
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    className="size-6"
                    title={t("bento.toggleIpMaskTitle")}
                    aria-label={t("bento.toggleIpMaskTitle")}
                    aria-pressed={maskIp}
                    onClick={() => setMaskIp((v) => !v)}
                  >
                    {maskIp ? <Eye /> : <EyeOff />}
                  </Button>
                </div>
              ) : (
                <div className="inline-flex items-center gap-1">
                  <Button
                    type="button"
                    variant="outline"
                    size="sm"
                    data-copied={copiedAddrKey === "single" ? "true" : undefined}
                    className="ku-ip-chip h-6 px-2 text-xs font-normal gap-1.5"
                    title={t("bento.copyDeviceAddr")}
                    onClick={() => copyAddrWithMorph("single", rawIpAddr)}
                  >
                    <span className="tabular-nums">{displayIpAddr}</span>
                    {copiedAddrKey === "single" ? (
                      <Check className="ku-copy-check size-3 text-emerald-600 dark:text-emerald-400" />
                    ) : (
                      <Copy className="size-3 opacity-60" />
                    )}
                  </Button>
                  <Button
                    type="button"
                    variant="ghost"
                    size="icon-sm"
                    className="size-6"
                    title={t("bento.toggleIpMaskTitle")}
                    aria-label={t("bento.toggleIpMaskTitle")}
                    aria-pressed={maskIp}
                    onClick={() => setMaskIp((v) => !v)}
                  >
                    {maskIp ? <Eye /> : <EyeOff />}
                  </Button>
                </div>
              )}
            </dd></div> : <div><dt>{t("desk.currentConnection")}</dt><dd>{t("desk.cloud")}</dd></div>}
            {transport && <div><dt>{t("desk.currentConnection")}</dt><dd>{transport}
              {selectedItem.kind==="connected" && selectedItem.host.rtt_ms>0 && " · "+selectedItem.host.rtt_ms+" ms"}</dd></div>}
            <div className="ku-spec-route">
              <dt>{t("bento.routeModeLabel")}</dt>
              <dd>
                <div className="ku-route-chips inline-flex flex-wrap items-center justify-end gap-1">
                  {(
                    [
                      { mode: "inherit" as DeviceRouteModeOverride, label: t("bento.routeModeInherit") },
                      { mode: "p2p_first" as DeviceRouteModeOverride, label: t("bento.routeModeP2p") },
                      { mode: "force_relay" as DeviceRouteModeOverride, label: t("bento.routeModeForceRelay") },
                    ] as const
                  ).map((opt) => (
                    <Button
                      key={opt.mode}
                      type="button"
                      size="sm"
                      variant={routeModeOverride === opt.mode ? "default" : "outline"}
                      className="h-6 px-2 text-xs"
                      aria-pressed={routeModeOverride === opt.mode}
                      onClick={() => {
                        if (selectedItem.kind === "connected" && onReconnectWithRouteMode) {
                          onReconnectWithRouteMode(routeDeviceId, opt.mode);
                        } else {
                          setDeviceRouteModeOverride(routeDeviceId, opt.mode);
                          setRouteModeOverride(opt.mode);
                          if (opt.mode === "force_relay") {
                            setPreferredEndpoint(null);
                          }
                          onShowToast(
                            selectedItem.kind === "connected"
                              ? t("bento.routeModeSavedReconnectToast")
                              : t("bento.routeModeSavedToast")
                          );
                        }
                      }}
                    >
                      {opt.label}
                    </Button>
                  ))}
                </div>
              </dd>
            </div>
            <div>
              <dt>{t("endpointSwitch.label")}</dt>
              <dd>
                <EndpointSwitchPopover
                  t={t}
                  candidates={endpointCandidates}
                  defaultPort={endpointDefaultPort}
                  selectedAddr={preferredEndpoint}
                  isForceRelay={routeModeOverride === "force_relay"}
                  align="end"
                  showAddCustom={Boolean(onUpdateHostEndpoints)}
                  onShowToast={onShowToast}
                  onAddCustomEndpoint={
                    onUpdateHostEndpoints
                      ? async (addr) => {
                          await onUpdateHostEndpoints(
                            routeDeviceId,
                            addr,
                            null,
                            selectedItem.rawTitle
                          );
                        }
                      : undefined
                  }
                  onSelect={(payload) => {
                    if (selectedItem.kind === "connected" && onReconnectWithEndpoint) {
                      onReconnectWithEndpoint(routeDeviceId, { ...payload, persist: true });
                    } else {
                      if (payload.forceRelay) {
                        setDeviceRouteModeOverride(routeDeviceId, "force_relay");
                        setRouteModeOverride("force_relay");
                        setPreferredEndpoint(null);
                      } else {
                        setDevicePreferredEndpoint(routeDeviceId, payload.addr);
                        setPreferredEndpoint(payload.addr);
                        if (routeModeOverride === "force_relay") {
                          setRouteModeOverride("inherit");
                        }
                      }
                      onShowToast(
                        payload.forceRelay
                          ? t("bento.routeModeSavedToast")
                          : payload.addr
                          ? t("endpointSwitch.pinnedSavedToast", {
                              addr: formatEndpointDisplayAddr(payload.addr, endpointDefaultPort),
                            })
                          : t("endpointSwitch.resetAutoToast")
                      );
                    }
                  }}
                />
              </dd>
            </div>
          </dl>
        </TabsContent>
        <TabsContent value="tools">
          <div className="ku-tool-actions">
            {supportsSecondDisplay && onOpenWirelessSecondDisplay && (
              <Button
                type="button"
                variant="outline"
                size="sm"
                disabled={!selectedItem.online}
                onClick={() => onOpenWirelessSecondDisplay(selectedItem.deviceId)}
              >
                <MonitorUp className="size-3.5" />
                {t("secondDisplay.shortBtn")}
              </Button>
            )}
            <Button
              type="button"
              variant="outline"
              disabled={Boolean(sendDisabled)}
              onClick={() => quickSendFileRef.current?.click()}
            >
              <Upload />
              {t("bento.toolSendFile")}
            </Button>
            <Button
              type="button"
              variant="outline"
              disabled={unavailable || connecting}
              onClick={() => onOpenTransfer(selectedItem)}
            >
              <Download />
              {t("bento.toolReceiveFile")}
            </Button>
            <PluginActionSlot
              slot="device.tools_tab"
              variant="bento-tool"
              ctx={{
                t,
                deviceId: selectedItem.deviceId,
                online: selectedItem.online,
                connected: selectedItem.kind === "connected",
                connecting,
                isHeadless,
                supportsSecondDisplay,
                sendDisabled,
                portMappingCount: morePorts,
                folderMappingCount: folderMappingRuleCountByDevice?.[selectedItem.deviceId] ?? 0,
                onOpenTerminal: () => onOpenTerminal(selectedItem),
                onQuickSendFile: () => quickSendFileRef.current?.click(),
                onOpenTransfer: () => onOpenTransfer(selectedItem),
                onOpenSecondDisplay: onOpenWirelessSecondDisplay
                  ? () => onOpenWirelessSecondDisplay(selectedItem.deviceId)
                  : undefined,
                onOpenPortMapping: onOpenPortMapping
                  ? () => onOpenPortMapping(selectedItem.deviceId, { autoConnectIfOnline: true })
                  : undefined,
                onOpenFolderMapping: onOpenFolderMapping
                  ? () => onOpenFolderMapping(selectedItem.deviceId)
                  : undefined,
              }}
            />
            {!isHeadless && <>
              <Button variant="outline" disabled={sendDisabled} onClick={() => void handleQuickScreenshot()}>
                <Camera />{quickBusyLabel==="screenshot"?"…":t("bento.toolScreenshot")}</Button>
              <Button variant="outline" disabled={!selectedItem.online || connecting}
                onClick={() => onStartControlWithRecording ? onStartControlWithRecording(selectedItem,preferredMonitorTarget) : handleHeroEnter(false)}>
                <Video />{t("bento.toolRecordScreen")}</Button>
            </>}
          </div>
          <Separator className="my-4" />
          <div className="ku-tool-actions">
            {canWakeOnLan && (
              <Button variant="default" disabled={wolBusy} onClick={() => void triggerWolSend()}>
                {wolBusy ? <LoaderCircle className="animate-spin" /> : <Power />}
                {wolBusy ? t("bento.wolWakingBtn") : t("bento.wolWakeBtn")}
              </Button>
            )}
            {!isHeadless && <Button variant="outline" disabled={sendDisabled} onClick={() => void handleQuickLockScreen()}>
              <Lock />{t("bento.toolLockScreen")}</Button>}
            {selectedItem.platformKind==="android" ? (
              supportsCaptureExcludedPrivacyBlackout(
                selectedItem.target,
                selectedItem.kind === "connected" ? selectedItem.host : null
              ) ? (
                <Button variant="outline" disabled={selectedItem.kind!=="connected" || !selectedItem.online}
                  onClick={() => {if (selectedItem.kind==="connected") onControlTarget(selectedItem.host.host_id,selectedItem.target.id,"blackout_on");}}>
                  <MonitorOff />{t("bento.toolBlackout")}</Button>
              ) : null
            ) : (
              <>
                {(!isVm || emulatorSupportEnabled) && (
                  <>
                    <Button
                      variant="destructive"
                      disabled={Boolean(sendDisabled)}
                      title={
                        !supportsPowerControl && !isVm
                          ? t("bento.powerUpgradeHostHint")
                          : t("bento.toolReboot")
                      }
                      onClick={requestReboot}
                    >
                      <RotateCcw />
                      {t("bento.toolReboot")}
                    </Button>
                    <Button
                      variant="destructive"
                      disabled={(!selectedItem.online && !isVm) || Boolean(quickBusyLabel)}
                      onClick={requestShutdown}
                    >
                      <Power />
                      {t("bento.toolShutdown")}
                    </Button>
                  </>
                )}
                <PluginActionSlot
                  slot="device.tools_tab.power"
                  variant="bento-tool"
                  ctx={{
                    t,
                    deviceId: selectedItem.deviceId,
                    online: selectedItem.online,
                    isVm,
                    supportsPowerControl,
                    emulatorSupportEnabled,
                    sendDisabled,
                    shutdownDisabled: (!selectedItem.online && !isVm) || Boolean(quickBusyLabel),
                    onRequestReboot: requestReboot,
                    onRequestShutdown: requestShutdown,
                  }}
                />
              </>
            )}
          </div>
        </TabsContent>
        <TabsContent value="stats">
          {telemetry ? <div className="grid gap-5 md:grid-cols-2">
            {[
              {label:"CPU",pct:cpuPct,detail:""},
              {label:t("bento.metricMemory"),pct:memPct,detail:formatBytesHuman(telemetry.mem_used_bytes)+" / "+formatBytesHuman(telemetry.mem_total_bytes)},
              {label:t("bento.metricDisk")+" "+(telemetry.disk_label||""),pct:diskPct,detail:formatBytesHuman(diskUsedBytes)+" / "+formatBytesHuman(telemetry.disk_total_bytes)},
            ].map(m=><div key={m.label} className="grid gap-1.5">
              <div className="flex items-center justify-between text-sm"><span>{m.label}</span><span className="text-muted-foreground">
                {m.detail} {m.pct===null?"—":m.pct+"%"}</span></div>
              <Progress value={m.pct??0} aria-label={m.label} />
            </div>)}
            <div className="flex justify-between text-sm"><span>{t("bento.metricNetwork")}</span>
              <span>↑ {formatRateBytesPerSec(telemetry.net_tx_bps)}　↓ {formatRateBytesPerSec(telemetry.net_rx_bps)}</span></div>
          </div> : <p className="text-sm text-muted-foreground" role="status">
            {telemetryLoading ? t("desk.loading") : isDeviceConnected ? t("desk.noTelemetry") : t("desk.telemetryHint")}
          </p>}
          {selectedItem.online && selectedItem.kind==="cloud" && <Button className="mt-4" size="sm" variant="outline"
            disabled={telemetryLoading} onClick={() => void handleProbeTelemetryNow()}>
            <RefreshCw className={telemetryLoading?"animate-spin":""}/>{t("desk.statusCheck")}</Button>}
        </TabsContent>
        <TabsContent value="favorites">
          <div className="flex flex-wrap gap-3">
            {!favoriteCards.length && <p className="self-center text-muted-foreground">{t("bento.favoriteEmptyHint")}</p>}
            {favoriteCards.map(fav=><div key={fav.key} className="inline-flex max-w-full items-center rounded-lg border">
              <Button variant="ghost" className="min-w-0" onClick={() => onSelectDevice(fav.key)}
                onDoubleClick={() => onPrimaryEnter(fav, false)}>
                <span className={fav.online ? "size-1.5 rounded-full bg-emerald-600" : "size-1.5 rounded-full bg-muted-foreground"}
                  role="img" aria-label={fav.online ? t("proHome.statusOnline") : t("desk.offline")} />
                <DeviceBadge marker={markerForDevice(fav)} size={22} /><span className="truncate">{fav.displayTitle}</span></Button>
              <Button variant="ghost" size="icon-sm" aria-pressed={fav.favorite} aria-label={fav.favorite?t("desk.unstar"):t("bento.setFavoriteBtn")}
                onClick={() => onToggleDeviceFavorite(fav.deviceId)}><Star fill={fav.favorite?"currentColor":"none"} /></Button>
            </div>)}
            <Button variant="link" onClick={onJumpToDeviceManager}>{t("bento.viewMoreBtn")}<ChevronRight/></Button>
          </div>
        </TabsContent>
      </Tabs>
      <Dialog open={remarkModalOpen} onOpenChange={(open) => { if (!globalRenameBusy) setRemarkModalOpen(open); }}>
        <DialogContent showCloseButton={false}>
          <DialogHeader>
            <DialogTitle>
              {canGlobalRenameSelected ? t("bento.deviceRenameModalTitle") : t("bento.remarkModalTitle")}
            </DialogTitle>
            <DialogDescription>{selectedItem.rawTitle}</DialogDescription>
          </DialogHeader>
          <form onSubmit={(e) => { e.preventDefault(); void submitRenameAndRemark(); }} className="grid gap-4">
            {canGlobalRenameSelected && (
              <div className="grid gap-1.5">
                <div className="flex items-center justify-between gap-2">
                  <label className="text-xs font-semibold text-foreground" htmlFor="ku-bento-global-name">
                    {t("hosts.deviceGlobalNameLabel")}
                  </label>
                  <Badge variant="secondary" className="px-1.5 py-0 text-[10px]">
                    {t("hosts.deviceGlobalNameSyncBadge")}
                  </Badge>
                </div>
                <Input
                  id="ku-bento-global-name"
                  autoFocus
                  maxLength={48}
                  disabled={globalRenameBusy}
                  value={globalNameDraft}
                  aria-label={t("hosts.deviceGlobalNameLabel")}
                  placeholder={t("hosts.deviceGlobalNamePlaceholder")}
                  onChange={(e) => setGlobalNameDraft(e.target.value)}
                />
                <p className="text-[11px] leading-relaxed text-muted-foreground">
                  {t("hosts.deviceGlobalNameHint")}
                </p>
              </div>
            )}
            <div className="grid gap-1.5">
              <label className="text-xs font-semibold text-muted-foreground" htmlFor="ku-bento-local-remark">
                {canGlobalRenameSelected ? t("bento.remarkOptionalLabel") : t("bento.remarkModalTitle")}
              </label>
              <Input
                id="ku-bento-local-remark"
                autoFocus={!canGlobalRenameSelected}
                maxLength={48}
                disabled={globalRenameBusy}
                value={remarkDraft}
                aria-label={t("bento.remarkModalTitle")}
                placeholder={t("bento.remarkPlaceholder")}
                onChange={(e) => setRemarkDraft(e.target.value)}
              />
              {canGlobalRenameSelected && (remarkDraft.trim() || selectedItem.remark) && (
                <p className="text-[11px] leading-relaxed text-muted-foreground">
                  {t("bento.remarkOverridesGlobalHint")}
                </p>
              )}
            </div>
            <DialogFooter>
              {(remarkDraft.trim() || selectedItem.remark) && (
                <Button type="button" variant="ghost" className="mr-auto" disabled={globalRenameBusy} onClick={() => saveRemark("")}>
                  {t("bento.remarkClearBtn")}
                </Button>
              )}
              <Button type="button" variant="outline" disabled={globalRenameBusy} onClick={() => setRemarkModalOpen(false)}>
                {t("bento.cancelBtn")}
              </Button>
              <Button type="submit" disabled={globalRenameBusy}>
                {globalRenameBusy ? "…" : t("bento.saveBtn")}
              </Button>
            </DialogFooter>
          </form>
        </DialogContent>
      </Dialog>
      <AlertDialog open={Boolean(powerConfirmAction)} onOpenChange={v=>{if (!v && !powerBusy) setPowerConfirmAction(null)}}>
        <AlertDialogContent>
          <AlertDialogHeader>
            <AlertDialogTitle>{powerConfirmAction==="reboot"?t("bento.confirmRebootTitle"):t("bento.confirmShutdownTitle")}</AlertDialogTitle>
            <AlertDialogDescription>{powerConfirmAction==="reboot"
              ? t("bento.confirmRebootDesc",{name:selectedItem.displayTitle})
              : t("bento.confirmShutdownDesc",{name:selectedItem.displayTitle})}</AlertDialogDescription>
          </AlertDialogHeader>
          <AlertDialogFooter>
            <AlertDialogCancel disabled={powerBusy}>{t("bento.cancelBtn")}</AlertDialogCancel>
            <Button variant="destructive" disabled={powerBusy} onClick={()=>void handleConfirmPowerControl()}>
              {powerBusy?"…":powerConfirmAction==="reboot"?t("bento.toolReboot"):t("bento.toolShutdown")}
            </Button>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>
      <Dialog open={guideModalOpen} onOpenChange={setGuideModalOpen}>
        <DialogContent showCloseButton={false}>
          <DialogHeader><DialogTitle>{t("bento.guideModalTitle")}</DialogTitle>
            <DialogDescription asChild>
              <ol className="grid list-decimal gap-3 pl-4">
                <li>{t("bento.guideStep1")}</li><li>{t("bento.guideStep2")}</li><li>{t("bento.guideStep3")}</li>
              </ol>
            </DialogDescription>
          </DialogHeader>
          <DialogFooter><Button onClick={()=>setGuideModalOpen(false)}>{t("bento.gotItBtn")}</Button></DialogFooter>
        </DialogContent>
      </Dialog>
      <PowerWebhookModal
        open={Boolean(webhookModalTarget)}
        onOpenChange={(open) => {
          if (!open) setWebhookModalTarget(null);
        }}
        deviceId={webhookModalTarget?.deviceId ?? ""}
        deviceName={webhookModalTarget?.displayName ?? ""}
        onShowToast={onShowToast}
        onSaved={() => {
          setWebhookActive(hasActiveDevicePowerWebhook(routeDeviceId));
          setWebhookRev((n) => n + 1);
        }}
        t={t}
      />
    </div>
  );
}

export function WorkbenchDeviceManagerView({
  t,
  items,
  discoveredPeers = [],
  connecting,
  layout, setLayout,
  searchQuery, setSearchQuery, loading,
  nowMs,
  onSelectAndGoHome,
  onPrimaryEnter,
  onOpenTransfer,
  onOpenAddModal,
  onOpenGroupModal,
  onOpenBatchOta,
  onToggleFavorite,
  onSetRemark,
  onOpenPortMapping,
  portMappingActiveCountByDevice,
  onOpenFolderMapping,
  folderMappingRuleCountByDevice,
  canDeleteDevice,
  onRequestDeleteDevice,
  onWakeDevice,
  wakingDeviceId = null,
  onShowToast,
  customGroups = [],
  isDeviceInGroup,
  onToggleDeviceInGroup,
}: {
  t: (key: string, params?: Record<string, string | number>) => string;
  items: WorkbenchDeviceItem[];
  discoveredPeers?: DiscoveredPeer[];
  connecting: boolean;
  layout: "list" | "cards"; setLayout: (layout: "list" | "cards") => void;
  searchQuery: string; setSearchQuery:(value:string)=>void; loading:boolean;
  nowMs: number;
  onSelectAndGoHome: (key: string) => void;
  onPrimaryEnter: (item: WorkbenchDeviceItem) => void;
  onOpenTransfer: (item: WorkbenchDeviceItem) => void;
  onOpenAddModal: () => void;
  onOpenGroupModal: () => void;
  onOpenBatchOta?: () => void;
  onToggleFavorite: (deviceId: string) => void;
  onSetRemark: (deviceId: string, currentRemark: string, rawTitle: string) => void;
  onOpenPortMapping?: (
    deviceId?: string,
    options?: { autoConnectIfOnline?: boolean }
  ) => void;
  portMappingActiveCountByDevice?: Record<string, number>;
  onOpenFolderMapping?: (deviceId?: string) => void;
  folderMappingRuleCountByDevice?: Record<string, number>;
  canDeleteDevice?: (item: WorkbenchDeviceItem) => boolean;
  onRequestDeleteDevice?: (item: WorkbenchDeviceItem) => void;
  onWakeDevice?: (item: WorkbenchDeviceItem) => void;
  wakingDeviceId?: string | null;
  onShowToast?: (msg: string) => void;
  effectiveSelfHostedRelayId?: string | null;
  selectedOfficialNodeId?: string | null;
  customGroups?: CustomDeviceGroup[];
  isDeviceInGroup?: (deviceId: string, groupId: string) => boolean;
  onToggleDeviceInGroup?: (deviceId: string, groupId: string) => void;
}) {
  const [filter, setFilter] = useState("all");
  const [, setWebhookTick] = useState(0);
  const [webhookModalTarget, setWebhookModalTarget] = useState<{
    deviceId: string;
    displayName: string;
  } | null>(null);
  useEffect(() => {
    const handler = () => setWebhookTick((v) => v + 1);
    window.addEventListener(DEVICE_POWER_WEBHOOK_EVENT, handler);
    return () => window.removeEventListener(DEVICE_POWER_WEBHOOK_EVENT, handler);
  }, []);
  const effectiveFilter =
    filter.startsWith("grp_") && !customGroups.some((g) => g.id === filter)
      ? "all"
      : filter;
  const isCustomGroupFilter =
    effectiveFilter.startsWith("grp_") &&
    customGroups.some((g) => g.id === effectiveFilter);
  const itemSortMeta = (item: WorkbenchDeviceItem): DeviceSortMeta => ({
    online: item.online,
    hostDisabled: item.kind === "cloud" ? item.hostDisabled : false,
    connected: item.kind === "connected",
    favorite: item.favorite,
    lastSeenMs: item.kind === "connected" ? undefined : item.lastSeenMs,
    title: item.displayTitle,
  });
  const filteredVisible = items.filter((item) =>
    effectiveFilter === "online"
      ? item.online
      : effectiveFilter === "offline"
        ? !item.online
        : effectiveFilter === "fav"
          ? item.favorite
          : isCustomGroupFilter
            ? Boolean(isDeviceInGroup?.(resolveGroupDeviceId(item), effectiveFilter))
            : true
  );
  const visible = sortDevicesByPriority(filteredVisible, itemSortMeta);
  const partitionedVisible =
    effectiveFilter === "all" || effectiveFilter === "fav" || isCustomGroupFilter
      ? partitionOnlineOffline(filteredVisible, itemSortMeta)
      : null;
  const filters = [
    ["all", t("desk.all"), items.length],
    ["online", t("proHome.statusOnline"), items.filter(i=>i.online).length],
    ["offline", t("desk.offline"), items.filter(i=>!i.online).length],
    ["fav", t("desk.stars"), items.filter(i=>i.favorite).length],
  ] as const;
  const noDevices = !items.length && !searchQuery.trim();
  // Both layouts project the same device state and actions. Switching layouts cannot
  // alter filters, change the selected device, or grant additional permissions.
  function renderDevice(item: WorkbenchDeviceItem) {
    const ago = !item.online ? formatRelativeOfflineAgo(item.lastSeenMs,nowMs,t):"";
    const paused = item.kind==="cloud" && item.hostDisabled;
    const marker = markerForWorkbenchItem(item);
    const platform =
      item.kind === "connected"
        ? item.host.host_platform
        : item.kind === "cloud"
          ? item.node.os_platform
          : item.lanPeer?.beacon.platform ?? "";
    const os =
      item.kind === "bookmark"
        ? item.lanPeer
          ? markerCaption(marker, item.lanPeer.beacon.platform)
          : item.addressLabel || t("hosts.bookmarksLabel")
        : markerCaption(marker, platform);
    const isStoppedConnectedVm =
      item.kind === "connected" &&
      item.platformKind === "vm" &&
      item.target.status !== "running" &&
      item.target.status !== "online" &&
      Boolean(item.target.capabilities.android?.supports_vm_lifecycle);
    const canEnter = item.kind === "bookmark" ? true : item.online && !paused;
    const itemCanWake =
      item.kind === "cloud" &&
      canShowWakeButtonForCloudNode(item.node, marker, {
        hasActiveWebhook: hasActiveDevicePowerWebhook(item.deviceId),
      });
    const isItemWaking = wakingDeviceId === item.deviceId;
    const primary = isStoppedConnectedVm ? t("proHome.bootVmBtn") : t("desk.connectNow");
    const status = paused
      ? t("desk.hostPaused")
      : item.kind==="connected" && item.online
        ? t("bento.deviceConnectedTag")
        : item.kind === "bookmark"
          ? item.lanPeer
            ? t("proHome.statusOnline")
            : item.online
              ? t("desk.deviceReady")
              : t("desk.offline")
          : item.online
            ? t("proHome.statusOnline")
            : t("desk.offline");
    const help = paused ? t("desk.pausedHint") : !item.online ? t("desk.offlineHint") :
      item.kind==="connected" ? resolveHostTransportSummary(t,item.host,{compact:true,includeRtt:true}).label : undefined;
    const groupDevId = resolveGroupDeviceId(item);
    const assignedGroups = customGroups.filter((g) => isDeviceInGroup?.(groupDevId, g.id));
    const favorite = (
      <Button variant="ghost" size="icon-sm" aria-pressed={item.favorite}
        aria-label={(item.favorite?t("desk.unstar"):t("bento.setFavoriteBtn"))+" · "+item.displayTitle}
        onClick={()=>onToggleFavorite(item.deviceId)}>
        <Star className={item.favorite?"fill-foreground":"text-muted-foreground/65"}/>
      </Button>
    );
    const name = (
      <Button variant="ghost" className="h-auto min-w-0 shrink justify-start gap-2.5 px-1.5 py-0.5"
        title={item.displayTitle} onClick={()=>item.kind === "bookmark" ? onPrimaryEnter(item) : onSelectAndGoHome(item.key)}>
        <DeviceBadge marker={marker} size={32}/>
        <span className="truncate">{item.displayTitle}</span>
      </Button>
    );
    const matchedPeer =
      item.kind === "cloud"
        ? discoveredPeers.find((p) => p.beacon.host_id === item.deviceId)
        : undefined;
    const overlayTag =
      item.kind === "cloud" &&
      item.online &&
      (matchedPeer
        ? isOverlayMeshAddr(matchedPeer.addr)
        : item.node.lan_addrs.length > 0 && item.node.lan_addrs.every((a) => isOverlayMeshAddr(a)))
        ? t("hosts.badgeOverlayShort")
        : item.kind === "bookmark" && item.overlayMesh
          ? t("hosts.badgeOverlayShort")
          : null;
    const selfRelayTag =
      item.kind === "bookmark" && !item.lanPeer && item.selfHostedRelay
        ? t("hosts.badgeSelfRelayShort")
        : null;
    const groupChips = assignedGroups.length > 0 && (
      <div className="flex flex-wrap items-center gap-1 pt-0.5">
        {assignedGroups.slice(0, 2).map((g) => (
          <Badge key={g.id} variant="outline" className="px-1.5 py-0 text-[10px] font-normal text-muted-foreground">
            {g.name}
          </Badge>
        ))}
        {assignedGroups.length > 2 && (
          <Badge variant="outline" className="px-1.5 py-0 text-[10px] font-normal text-muted-foreground">
            +{assignedGroups.length - 2}
          </Badge>
        )}
      </div>
    );
    const state = (
      <div className="flex min-w-0 flex-col gap-0.5" title={help}>
        <span className="ku-status">
          <span className={item.online&&!paused?"bg-emerald-600 dark:bg-emerald-400":"bg-muted-foreground/65"} />{status}
        </span>
        {ago && <span className="pl-3.5 text-xs text-muted-foreground">{ago}</span>}
        {item.kind === "connected" && help && <span className="truncate pl-3.5 text-xs text-muted-foreground">{help}</span>}
        {(selfRelayTag || overlayTag) && (
          <div className="flex flex-wrap items-center gap-1 pl-3.5">
            {selfRelayTag && (
              <Badge variant="secondary" className="px-1.5 py-0 text-[10px] font-normal">
                {selfRelayTag}
              </Badge>
            )}
            {overlayTag && (
              <Badge variant="secondary" className="px-1.5 py-0 text-[10px] font-normal">
                {overlayTag}
              </Badge>
            )}
          </div>
        )}
      </div>
    );
    const action = (
      <div className="flex items-center gap-1.5">
        {itemCanWake && onWakeDevice && (
          <Button size="sm" variant="outline" disabled={isItemWaking}
            onClick={() => onWakeDevice(item)}>
            {isItemWaking ? <LoaderCircle className="size-3.5 animate-spin" /> : <Power className="size-3.5" />}
            {isItemWaking ? t("bento.wolWakingBtn") : t("bento.wolWakeBtn")}
          </Button>
        )}
        <Button size="sm" variant="outline" aria-label={(canEnter?primary:t("bento.detailBtn"))+" · "+item.displayTitle}
          onClick={()=>canEnter?onPrimaryEnter(item):onSelectAndGoHome(item.key)}>
          {canEnter?primary:t("bento.detailBtn")}
          {canEnter && <ArrowUpRight className="size-3.5" />}
        </Button>
      </div>
    );
    const menu = (
      <DropdownMenu>
        <DropdownMenuTrigger asChild>
          <Button size="icon-sm" variant="ghost" aria-label={t("desk.hiddenMenu",{device:item.displayTitle})}><Ellipsis /></Button>
        </DropdownMenuTrigger>
        <DropdownMenuContent align="end" className="w-56">
          {item.kind !== "bookmark" && (
            <DropdownMenuItem onSelect={()=>onSelectAndGoHome(item.key)}><Monitor />{t("desk.deviceHelp")}</DropdownMenuItem>
          )}
          {itemCanWake && onWakeDevice && (
            <DropdownMenuItem disabled={isItemWaking} onSelect={() => onWakeDevice(item)}>
              <Power />{t("bento.wolWakeBtn")}
            </DropdownMenuItem>
          )}
          {item.platformKind !== "vm" && Boolean(item.deviceId) && (
            <DropdownMenuItem
              onSelect={() =>
                setWebhookModalTarget({
                  deviceId: item.deviceId,
                  displayName: item.displayTitle,
                })
              }
            >
              <Webhook />
              <span className="flex-1 truncate">{t("powerWebhook.entryBtn")}</span>
              {hasActiveDevicePowerWebhook(item.deviceId) && (
                <Badge variant="secondary" className="ml-auto px-1.5 py-0 text-[10px]">
                  {t("powerWebhook.enabledBadge")}
                </Badge>
              )}
            </DropdownMenuItem>
          )}
          <DropdownMenuItem onSelect={()=>onSetRemark(item.deviceId,item.remark??"",item.rawTitle)}>
            <Pencil />{t("bento.remarkBtn")}</DropdownMenuItem>
          {customGroups.length > 0 && onToggleDeviceInGroup ? (
            <DropdownMenuSub>
              <DropdownMenuSubTrigger>
                <FolderCog />{t("mobile.groupAssignLabel")}
              </DropdownMenuSubTrigger>
              <DropdownMenuSubContent className="w-48">
                {customGroups.map((grp) => (
                  <DropdownMenuCheckboxItem
                    key={grp.id}
                    checked={Boolean(isDeviceInGroup?.(groupDevId, grp.id))}
                    onSelect={(e) => {
                      e.preventDefault();
                      onToggleDeviceInGroup(groupDevId, grp.id);
                    }}
                  >
                    <span className="truncate">{grp.name}</span>
                  </DropdownMenuCheckboxItem>
                ))}
                <DropdownMenuSeparator />
                <DropdownMenuItem onSelect={onOpenGroupModal}>
                  <FolderCog />{t("desk.groups")}
                </DropdownMenuItem>
              </DropdownMenuSubContent>
            </DropdownMenuSub>
          ) : (
            <DropdownMenuItem onSelect={onOpenGroupModal}>
              <FolderCog />{t("desk.groups")}
            </DropdownMenuItem>
          )}
          <DropdownMenuItem
            disabled={connecting || paused || (item.kind !== "bookmark" && !item.online)}
            onSelect={() => onOpenTransfer(item)}
          >
            <FolderOpen />
            <span className="flex-1 truncate">{t("proHome.toolbarTransfer")}</span>
          </DropdownMenuItem>
          <PluginActionSlot
            slot="device.row.menu"
            variant="bento-dropdown"
            ctx={{
              t,
              deviceId: item.deviceId,
              online: item.online,
              isBookmark: item.kind === "bookmark",
              portMappingCount: portMappingActiveCountByDevice?.[item.deviceId] ?? 0,
              folderMappingCount: folderMappingRuleCountByDevice?.[item.deviceId] ?? 0,
              onOpenTransfer: () => onOpenTransfer(item),
              onOpenPortMapping: onOpenPortMapping
                ? () =>
                    onOpenPortMapping(item.deviceId, {
                      autoConnectIfOnline: true,
                    })
                : undefined,
              onOpenFolderMapping: onOpenFolderMapping
                ? () => onOpenFolderMapping(item.deviceId)
                : undefined,
            }}
          />
          {onRequestDeleteDevice && (!canDeleteDevice || canDeleteDevice(item)) && <>
            <DropdownMenuSeparator />
            <DropdownMenuItem variant="destructive" onSelect={()=>onRequestDeleteDevice(item)}>
              <Trash2 />{t("desk.removeDevice")}
            </DropdownMenuItem>
          </>}
        </DropdownMenuContent>
      </DropdownMenu>
    );
    if (layout === "cards") return (
      <Card key={item.key} size="sm" className="ku-manager-card min-w-0 gap-4 p-4" role="listitem">
        <div className="-mx-1.5 flex min-w-0 items-center justify-between gap-1">{name}{favorite}</div>
        <div className="min-w-0 flex-1 space-y-1">
          <div className="truncate text-[13px] text-muted-foreground" title={os}>{os || "—"}</div>
          {groupChips}
        </div>
        <div className="flex flex-wrap items-center justify-between gap-2 border-t pt-3">
          {state}
          <div className="-mr-1 flex items-center gap-1">{action}{menu}</div>
        </div>
      </Card>
    );
    return (
      <TableRow key={item.key}>
        <TableCell><div className="flex min-w-0 items-center gap-1">{favorite}{name}</div></TableCell>
        <TableCell>
          <div className="min-w-0">
            <span className="block truncate text-muted-foreground" title={os}>{os || "—"}</span>
            {groupChips}
          </div>
        </TableCell>
        <TableCell>{state}</TableCell>
        <TableCell><div className="flex items-center justify-end gap-2">{action}{menu}</div></TableCell>
      </TableRow>
    );
  }

  return (
    <section className="ku-page ku-manager">
      <div className="ku-manager-head">
        <div className="relative min-w-0 flex-1">
          <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground" />
          <Input type="search" className="h-10 w-full max-w-sm pl-9" value={searchQuery}
            placeholder={t("desk.searchHint")} aria-label={t("proHome.sidebarSearch")}
            onChange={e=>setSearchQuery(e.target.value)} />
        </div>
        <Button variant="outline" onClick={onOpenGroupModal}><FolderCog />{t("desk.groups")}</Button>
        {onOpenBatchOta && (
          <Button variant="outline" onClick={onOpenBatchOta}><ArrowUpCircle />{t("batchOta.entryBtn")}</Button>
        )}
        <Button onClick={onOpenAddModal}><Plus />{t("mobile.addDeviceBtn")}</Button>
        <Separator orientation="vertical" className="mx-1 data-vertical:h-6" />
        <ToggleGroup type="single" variant="outline" spacing={0} aria-label={t("desk.viewMode")} value={layout}
          onValueChange={value => { if (value === "list" || value === "cards") setLayout(value); }}>
          <ToggleGroupItem value="list" aria-label={t("desk.listMode")} title={t("desk.listMode")}><List /></ToggleGroupItem>
          <ToggleGroupItem value="cards" aria-label={t("desk.cardsMode")} title={t("desk.cardsMode")}><LayoutGrid /></ToggleGroupItem>
        </ToggleGroup>
      </div>
      <Tabs value={effectiveFilter} onValueChange={setFilter}>
        <TabsList sliding className="ku-tabbar" variant="line" aria-label={t("bento.navDeviceMgr")}>
          {filters.map(([key,label,n]) => <TabsTrigger key={key} value={key}>{label}
            <span className="ml-0.5 text-xs font-normal tabular-nums text-muted-foreground">{n}</span>
          </TabsTrigger>)}
          {customGroups.map((grp) => {
            const count = items.filter((i) =>
              Boolean(isDeviceInGroup?.(resolveGroupDeviceId(i), grp.id))
            ).length;
            return (
              <TabsTrigger key={grp.id} value={grp.id}>
                <Folder className="size-3.5 text-muted-foreground" />
                {grp.name}
                <span className="ml-0.5 text-xs font-normal tabular-nums text-muted-foreground">{count}</span>
              </TabsTrigger>
            );
          })}
        </TabsList>
        <TabsContent value={effectiveFilter} key={effectiveFilter} className="pt-3">
          {loading && !items.length ? <div role="status">
            <span className="sr-only">{t("desk.loading")}</span>
            {[0,1,2].map(i=><Skeleton key={i} className="my-3 h-12" />)}
          </div> : !visible.length ?
            <Empty className="my-8 min-h-60">
              <EmptyHeader>
                <EmptyMedia variant="icon">{effectiveFilter==="fav" ? <Star/> : isCustomGroupFilter ? <Folder/> : <Monitor/>}</EmptyMedia>
                <EmptyTitle>{noDevices ? t("desk.empty") : t("desk.noFilter")}</EmptyTitle>
                {noDevices ? <EmptyDescription>{t("desk.emptyHint")}</EmptyDescription>
                  : effectiveFilter==="fav" && !searchQuery.trim() && <EmptyDescription>{t("desk.noFav")}</EmptyDescription>}
              </EmptyHeader>
              {!noDevices && <Button variant="outline" onClick={()=>{setSearchQuery("");setFilter("all")}}>
                {t("desk.clearFilter")}
              </Button>}
            </Empty>
            : layout === "cards" ? (
              partitionedVisible ? (
                <div className="space-y-4">
                  {partitionedVisible.online.length > 0 && (
                    <div className="space-y-2">
                      <div className="flex items-center gap-1.5 text-xs font-semibold text-muted-foreground">
                        <span className="size-2 rounded-full bg-emerald-600 dark:bg-emerald-400" />
                        <span>{t("hosts.subgroupOnline", { count: partitionedVisible.online.length })}</span>
                      </div>
                      <div className="ku-manager-cards" role="list" aria-label={t("desk.devices")}>
                        {partitionedVisible.online.map(renderDevice)}
                      </div>
                    </div>
                  )}
                  {partitionedVisible.offline.length > 0 && (
                    <div className="space-y-2">
                      <div className="flex items-center gap-1.5 text-xs font-semibold text-muted-foreground">
                        <span className="size-2 rounded-full bg-muted-foreground/65" />
                        <span>{t("hosts.subgroupOffline", { count: partitionedVisible.offline.length })}</span>
                      </div>
                      <div className="ku-manager-cards opacity-85" role="list" aria-label={t("desk.devices")}>
                        {partitionedVisible.offline.map(renderDevice)}
                      </div>
                    </div>
                  )}
                </div>
              ) : (
                <div className="ku-manager-cards" role="list" aria-label={t("desk.devices")}>{visible.map(renderDevice)}</div>
              )
            ) : <Table className="ku-devices">
              <TableHeader>
                <TableRow>
                  <TableHead>{t("desk.devices")}</TableHead>
                  <TableHead>{t("desk.os")}</TableHead>
                  <TableHead>{t("desk.status")}</TableHead>
                  <TableHead className="text-right">{t("desk.actions")}</TableHead>
                </TableRow>
              </TableHeader>
              <TableBody>
                {partitionedVisible ? (
                  <>
                    {partitionedVisible.online.length > 0 && (
                      <>
                        <TableRow className="bg-muted/35 hover:bg-muted/35">
                          <TableCell colSpan={4} className="py-1.5 text-xs font-semibold text-muted-foreground">
                            <span className="inline-flex items-center gap-1.5">
                              <span className="size-2 rounded-full bg-emerald-600 dark:bg-emerald-400" />
                              {t("hosts.subgroupOnline", { count: partitionedVisible.online.length })}
                            </span>
                          </TableCell>
                        </TableRow>
                        {partitionedVisible.online.map(renderDevice)}
                      </>
                    )}
                    {partitionedVisible.offline.length > 0 && (
                      <>
                        <TableRow className="bg-muted/35 hover:bg-muted/35">
                          <TableCell colSpan={4} className="py-1.5 text-xs font-semibold text-muted-foreground">
                            <span className="inline-flex items-center gap-1.5">
                              <span className="size-2 rounded-full bg-muted-foreground/65" />
                              {t("hosts.subgroupOffline", { count: partitionedVisible.offline.length })}
                            </span>
                          </TableCell>
                        </TableRow>
                        {partitionedVisible.offline.map(renderDevice)}
                      </>
                    )}
                  </>
                ) : (
                  visible.map(renderDevice)
                )}
              </TableBody>
            </Table>}
        </TabsContent>
      </Tabs>
      <PowerWebhookModal
        open={Boolean(webhookModalTarget)}
        onOpenChange={(open) => {
          if (!open) setWebhookModalTarget(null);
        }}
        deviceId={webhookModalTarget?.deviceId ?? ""}
        deviceName={webhookModalTarget?.displayName ?? ""}
        onShowToast={onShowToast}
        onSaved={() => setWebhookTick((v) => v + 1)}
        t={t}
      />
    </section>
  );
}

import { isStorePluginChannel, usePluginEnabled } from "../plugins/pluginRegistry";
import { useEmulatorSupportEnabled } from "../plugins/emulatorProviders";

export function WorkbenchToolboxView({
  t,
  selectedItem,
  hasSecondDisplay,
  onOpenTerminal,
  onOpenTransfer,
  onOpenWall,
  onOpenSecondDisplay,
  onInstallApk,
  onOpenSettings,
  onOpenPlugins,
  onOpenPortMapping,
  portMappingTotalActiveCount = 0,
  onOpenFolderMapping,
  folderMappingRuleCountByDevice,
}: {
  t: (key: string, params?: Record<string, string | number>) => string;
  selectedItem: ActiveWorkbenchDeviceItem | null;
  hasSecondDisplay: boolean;
  onOpenTerminal: () => void;
  onOpenTransfer: () => void;
  onOpenWall: () => void;
  onOpenSecondDisplay: () => void;
  onInstallApk: () => void;
  onOpenSettings: () => void;
  onOpenPlugins?: () => void;
  onOpenPortMapping?: (
    deviceId?: string,
    options?: { autoConnectIfOnline?: boolean }
  ) => void;
  portMappingTotalActiveCount?: number;
  portMappingActiveCountByDevice?: Record<string, number>;
  onOpenFolderMapping?: (deviceId?: string) => void;
  folderMappingRuleCountByDevice?: Record<string, number>;
}) {
  const isStoreChannel = isStorePluginChannel();
  const apkReady = selectedItem?.kind === "connected"
    && (selectedItem.platformKind === "android" || selectedItem.platformKind === "vm");
  const totalFolderRules = useMemo(
    () =>
      Object.values(folderMappingRuleCountByDevice ?? {}).reduce(
        (acc, n) => acc + (Number.isFinite(n) ? n : 0),
        0
      ),
    [folderMappingRuleCountByDevice]
  );
  const toolboxCtx = useMemo(
    () => ({
      t,
      deviceId: selectedItem?.deviceId ?? null,
      deviceName: selectedItem?.displayTitle ?? null,
      online: Boolean(selectedItem?.online),
      connected: selectedItem?.kind === "connected",
      apkReady,
      hasSecondDisplay,
      portMappingTotalCount: portMappingTotalActiveCount,
      folderMappingCount: selectedItem?.deviceId
        ? folderMappingRuleCountByDevice?.[selectedItem.deviceId] ?? totalFolderRules
        : totalFolderRules,
      onOpenTransfer,
      onInstallApk,
      onOpenTerminal,
      onOpenSecondDisplay,
      onOpenPortMapping: onOpenPortMapping
        ? () =>
            onOpenPortMapping(selectedItem?.deviceId, {
              autoConnectIfOnline: Boolean(selectedItem?.deviceId),
            })
        : undefined,
      onOpenFolderMapping: onOpenFolderMapping
        ? () => onOpenFolderMapping(selectedItem?.deviceId)
        : undefined,
      onOpenWorkspaceSection: (section: "apps" | "transfer" | "wall") => {
        if (section === "wall") onOpenWall();
        else if (section === "transfer") onOpenTransfer();
      },
    }),
    [
      t,
      selectedItem,
      apkReady,
      hasSecondDisplay,
      portMappingTotalActiveCount,
      folderMappingRuleCountByDevice,
      totalFolderRules,
      onOpenTransfer,
      onInstallApk,
      onOpenTerminal,
      onOpenSecondDisplay,
      onOpenPortMapping,
      onOpenFolderMapping,
      onOpenWall,
    ]
  );
  const deviceActions = usePluginActionContributions("nav.workspace.toolbox", toolboxCtx, {
    group: "device",
  });
  const displayActions = usePluginActionContributions("nav.workspace.toolbox", toolboxCtx, {
    group: "display",
  });
  const moreActions = usePluginActionContributions("nav.workspace.toolbox", toolboxCtx, {
    group: "more",
  });

  return (
    <section className="ku-page ku-toolbox">
      <section>
        <header className="mb-2 flex items-center justify-between gap-3">
          <h3 className="shrink-0 text-sm font-semibold">{t("desk.deviceTools")}</h3>
          {selectedItem?.displayTitle && (
            <span className="truncate text-[13px] text-muted-foreground">
              {t("desk.onDevice", { device: selectedItem.displayTitle })}
            </span>
          )}
        </header>
        <ItemGroup className="gap-0 rounded-xl border">
          <Item role="listitem" className="ku-tool" data-tool="transfer">
            <ItemMedia className="ku-tool-icon">
              <FolderOpen className="size-[19px]" />
            </ItemMedia>
            <ItemContent>
              <ItemTitle>{t("proHome.toolFileTransfer")}</ItemTitle>
              <ItemDescription id="ku-tool-transfer" className="text-[13px]">
                {t("desk.sendFile")}
              </ItemDescription>
            </ItemContent>
            <ItemActions>
              <ChevronRight className="size-4 text-muted-foreground" />
            </ItemActions>
            <Button
              type="button"
              variant="ghost"
              className="absolute inset-0 size-full hover:bg-transparent"
              aria-label={t("proHome.toolFileTransfer")}
              aria-describedby="ku-tool-transfer"
              onClick={onOpenTransfer}
            />
          </Item>
          {deviceActions.length > 0 && (
            <PluginActionSlot
              slot="nav.workspace.toolbox"
              variant="toolbox-items"
              group="device"
              ctx={toolboxCtx}
            />
          )}
        </ItemGroup>
      </section>
      {(Boolean(onOpenSecondDisplay) || displayActions.length > 0) && (
        <section>
          <header className="mb-2 flex items-center justify-between gap-3">
            <h3 className="shrink-0 text-sm font-semibold">{t("desk.displayTools")}</h3>
          </header>
          <ItemGroup className="gap-0 rounded-xl border">
            {onOpenSecondDisplay && (
              <Item
                role="listitem"
                className={`ku-tool${!toolboxCtx.hasSecondDisplay ? " opacity-60" : ""}`}
                data-tool="second-display"
              >
                <ItemMedia className="ku-tool-icon">
                  <MonitorUp className="size-[19px]" />
                </ItemMedia>
                <ItemContent>
                  <ItemTitle>{t("secondDisplay.title")}</ItemTitle>
                  <ItemDescription id="ku-tool-second-display" className="text-[13px]">
                    {toolboxCtx.hasSecondDisplay ? t("desk.viewSecond") : t("desk.needScreen")}
                  </ItemDescription>
                </ItemContent>
                <ItemActions>
                  <ChevronRight className="size-4 text-muted-foreground" />
                </ItemActions>
                <Button
                  type="button"
                  variant="ghost"
                  disabled={!toolboxCtx.hasSecondDisplay}
                  className="absolute inset-0 size-full hover:bg-transparent"
                  aria-label={t("secondDisplay.title")}
                  aria-describedby="ku-tool-second-display"
                  onClick={onOpenSecondDisplay}
                />
              </Item>
            )}
            {displayActions.length > 0 && (
              <PluginActionSlot
                slot="nav.workspace.toolbox"
                variant="toolbox-items"
                group="display"
                ctx={toolboxCtx}
              />
            )}
          </ItemGroup>
        </section>
      )}
      <section>
        <header className="mb-2 flex items-center justify-between gap-3">
          <h3 className="shrink-0 text-sm font-semibold">{t("desk.moreTools")}</h3>
        </header>
        <ItemGroup className="gap-0 rounded-xl border">
          <Item role="listitem" className="ku-tool" data-tool="security">
            <ItemMedia className="ku-tool-icon"><ShieldCheck className="size-[19px]" /></ItemMedia>
            <ItemContent>
              <ItemTitle>{t("desk.securityTools")}</ItemTitle>
              <ItemDescription id="ku-tool-security" className="text-[13px]">{t("desk.manageAccess")}</ItemDescription>
            </ItemContent>
            <ItemActions><ChevronRight className="size-4 text-muted-foreground" /></ItemActions>
            <Button type="button" variant="ghost" className="absolute inset-0 size-full hover:bg-transparent"
              aria-label={t("desk.securityTools")} aria-describedby="ku-tool-security" onClick={onOpenSettings} />
          </Item>
          {moreActions.length > 0 && (
            <PluginActionSlot
              slot="nav.workspace.toolbox"
              variant="toolbox-items"
              group="more"
              ctx={toolboxCtx}
            />
          )}
          {onOpenPlugins && (
            <Item role="listitem" className="ku-tool" data-tool="plugins">
              <ItemMedia className="ku-tool-icon"><LayoutGrid className="size-[19px]" /></ItemMedia>
              <ItemContent>
                <ItemTitle>{isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle")}</ItemTitle>
                <ItemDescription id="ku-tool-plugins" className="text-[13px]">
                  {isStoreChannel ? t("plugins.subtitleStore") : t("plugins.subtitleWebsite")}
                </ItemDescription>
              </ItemContent>
              <ItemActions><ChevronRight className="size-4 text-muted-foreground" /></ItemActions>
              <Button type="button" variant="ghost" className="absolute inset-0 size-full hover:bg-transparent"
                aria-label={isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle")}
                aria-describedby="ku-tool-plugins" onClick={onOpenPlugins} />
            </Item>
          )}
        </ItemGroup>
      </section>
      <PluginSlotMount
        slotId="nav.workspace"
        variant="toolbox"
        t={t}
        platform={isWebControllerRuntime() ? "web" : "desktop"}
        connected={Boolean(selectedItem?.online)}
        deviceId={selectedItem?.deviceId ?? null}
        hostOs={selectedItem?.platformKind ?? null}
      />
    </section>
  );
}
