import { useEffect, useMemo, useRef, useState } from "react";
import { copyTextSafe, remoteApi } from "../api/remote";
import type {
  ConnectedHostView,
  DiscoveredPeer,
  MeshNodeSummary,
  RemoteTargetSummary,
  SavedHostBookmark,
} from "../types/remote";
import { isHostOnLan } from "../utils/lanTransport";
import { getOfficialPluginDescriptor, isOfficialPluginId } from "./officialCatalog";
import { pluginRegistry, useInstalledPluginPackageVersion } from "./pluginRegistry";
import {
  applyPluginTheme,
  canDeliverPluginNotification,
  closePluginBinaryStream,
  closePluginFloatingPanel,
  collectHostDesignTokens,
  compressPluginBinary,
  decodePluginBinaryBytes,
  encodePluginBinaryBase64,
  getPluginMediaQosPolicy,
  getPluginNetworkPolicy,
  getPluginHostGuardStyle,
  getPluginHudDockLayout,
  getPluginHudPolicy,
  getPluginInputPolicy,
  listPluginGestures,
  listPluginThemes,
  markPluginInputInjected,
  openPluginBinaryStream,
  openPluginFloatingPanel,
  registerPluginGesture,
  registerPluginTheme,
  resetPluginHostGuardStyle,
  resetPluginHudDockLayout,
  resetPluginStageCursor,
  resetPluginTheme,
  setPluginHostGuardStyle,
  setPluginHudDockLayout,
  setPluginHudPolicy,
  setPluginInputPolicy,
  setPluginMediaQosPolicy,
  setPluginNetworkPolicy,
  setPluginSlotState,
  setPluginStageCursor,
  subscribePluginBusEvents,
  triggerPluginInputEmergencyStop,
  unregisterPluginGesture,
  updatePluginFloatingBounds,
  validatePluginFetchUrl,
  writePluginBinaryStream,
  type RuntimeGestureAction,
  type RuntimeGestureTrigger,
  type RuntimeHudDockLayout,
  type RuntimeHudPolicy,
  type RuntimeImeState,
  type RuntimeInputPolicy,
  type RuntimeViewportFitMode,
  type RuntimeViewportState,
} from "./pluginRuntimeBus";
import {
  resolvePluginLocalizedMultilineText,
  resolvePluginLocalizedText,
  sanitizeLocalizedTextMap,
  sanitizeSlotPlainText,
} from "./pluginI18n";
import type { PluginChangelogEntryData, PluginGuideData, PluginI18nMeta } from "./pluginTypes";

type OfficialPluginDocsMap = Record<
  string,
  { i18n?: PluginI18nMeta; guide?: PluginGuideData; changelog?: PluginChangelogEntryData[] }
>;

let officialPluginDocsCache: OfficialPluginDocsMap | null = null;
let officialPluginDocsPromise: Promise<OfficialPluginDocsMap> | null = null;

function loadOfficialPluginDocs(): Promise<OfficialPluginDocsMap> {
  if (officialPluginDocsCache) return Promise.resolve(officialPluginDocsCache);
  if (!officialPluginDocsPromise) {
    officialPluginDocsPromise = import("./officialPluginDocs.json")
      .then((mod) => {
        const map = (mod.default ?? mod) as OfficialPluginDocsMap;
        officialPluginDocsCache = map;
        return map;
      })
      .catch(() => {
        officialPluginDocsPromise = null;
        return {};
      });
  }
  return officialPluginDocsPromise;
}

export const HOST_PLUGIN_ABI_VERSION = "1.6.0";

export interface PluginIframeFileToolsBridge {
  getState: () => unknown;
  selectTarget: (req: { hostId: string; targetId?: string; isCloud?: boolean }) => Promise<unknown> | unknown;
  enqueueTransfers: (items: Array<Record<string, unknown>>) => Promise<unknown> | unknown;
  clearFinished: () => void;
  pickUploadFiles: (req: { hostId: string; targetId: string; remoteDir: string }) => Promise<unknown> | unknown;
  requestAllFilesPermission: () => Promise<unknown> | unknown;
  rememberDir?: (req: { side: "local" | "remote"; targetKey?: string; path: string }) => void;
}

export interface PluginIframeAppsBridge {
  getState: () => unknown;
  selectTarget: (req: { hostId: string; targetId?: string; isCloud?: boolean }) => Promise<unknown> | unknown;
  refresh: () => Promise<unknown> | unknown;
  launch: (packageName: string, orientation?: string | null) => Promise<unknown> | unknown;
  pinShortcut: (packageName: string) => Promise<unknown> | unknown;
  downloadWebClip: (packageName: string) => Promise<unknown> | unknown;
  pickApk: () => Promise<unknown> | unknown;
  inspectApk: (path: string) => Promise<unknown> | unknown;
  installApk: (path?: string) => Promise<unknown> | unknown;
}

export interface PluginIframePortMappingBridge {
  getState: () => unknown;
  selectDevice: (deviceId: string) => void;
  connectTunnelOnly: (deviceId: string) => Promise<unknown> | unknown;
  upsertRule: (input: Record<string, unknown>) => Promise<unknown> | unknown;
  deleteRule: (ruleId: string) => Promise<unknown> | unknown;
  toggleRule: (ruleId: string, enabled: boolean) => Promise<unknown> | unknown;
  probeTarget: (req: { deviceId: string; targetHost: string; targetPort: number }) => Promise<unknown> | unknown;
  pickFreePort: (bindIp?: string) => Promise<unknown> | unknown;
  closeEphemeral: (tunnelId: string) => Promise<unknown> | unknown;
  triggerRemoteUpgrade?: (hostId: string) => Promise<unknown> | unknown;
}

export interface PluginIframeVirtualDisplayBridge {
  getState: () => unknown;
  launch: (req: {
    hostId: string;
    width: number;
    height: number;
    refreshRate: number;
    hiDpi: boolean;
    touchMode: "touch" | "trackpad";
    hidePhysicalCursor: boolean;
  }) => Promise<unknown> | unknown;
  openRemoteToAuth: (hostId: string) => Promise<unknown> | unknown;
  dismissError: () => void;
}

export interface PluginIframePowerControlBridge {
  getState: () => unknown;
  wakeDevice: (deviceId: string) => Promise<unknown> | unknown;
  setHostWol: (req: { enabled: boolean; broadcastAddrs?: string[] }) => Promise<unknown> | unknown;
  inspectHostWol: () => Promise<unknown> | unknown;
  applyHostWolSetup: () => Promise<unknown> | unknown;
}

export interface PluginIframeKeymapBridge {
  getState: () => unknown;
  activatePreset: (presetId: string) => Promise<unknown> | unknown;
  disableActive: () => Promise<unknown> | unknown;
  importShareCode?: (code: string) => Promise<unknown> | unknown;
  exportShareCode?: () => Promise<unknown> | unknown;
}

export interface PluginIframeHostControlBridge {
  getState: () => unknown;
  setPolicy: (patch: Record<string, unknown>) => Promise<unknown> | unknown;
  openSurface: (target: string, params?: Record<string, unknown>) => Promise<unknown> | unknown;
}

export interface PluginIframeSandboxHostContext {
  appVersion?: string;
  platform?: string;
  locale?: string;
  theme?: string;
  hosts?: ConnectedHostView[];
  cloudNodes?: MeshNodeSummary[];
  discovered?: DiscoveredPeer[];
  bookmarks?: SavedHostBookmark[];
  thumbnails?: Record<string, string>;
  connectingHostIds?: readonly string[] | ReadonlySet<string>;
  selfDeviceIds?: ReadonlySet<string>;
  windowFullscreen?: boolean;
  canOpenTerminal?: boolean;
  canOpenTransfer?: boolean;
  canToggleFullscreen?: boolean;
  storageRevision?: number;
  workspaceRevision?: number;
  fileToolsBridge?: PluginIframeFileToolsBridge;
  appsBridge?: PluginIframeAppsBridge;
  portMappingBridge?: PluginIframePortMappingBridge;
  virtualDisplayBridge?: PluginIframeVirtualDisplayBridge;
  powerControlBridge?: PluginIframePowerControlBridge;
  keymapBridge?: PluginIframeKeymapBridge;
  hostControlBridge?: PluginIframeHostControlBridge;
  activeHostId?: string | null;
  activeTargetId?: string | null;
  activeHost?: ConnectedHostView | null;
  activeTarget?: RemoteTargetSummary | null;
  stageStats?: {
    fps?: number;
    rttMs?: number;
    transportKind?: string;
    viewportWidth?: number;
    viewportHeight?: number;
  };
  captureStageSnapshot?: (opts: {
    maxWidth?: number;
    quality?: number;
    format?: "image/jpeg" | "image/png";
  }) => Promise<{
    dataUrl: string;
    width: number;
    height: number;
    format: "image/jpeg" | "image/png";
    capturedAtMs: number;
  }>;
  onCaptureTargetThumbnail?: (req: {
    hostId: string;
    targetId: string;
    maxWidth: number;
    knownDhash: string | null;
  }) => Promise<{
    dataUrl?: string | null;
    dhashHex?: string | null;
    unchanged: boolean;
  }>;
  onConnectDevice?: (req: {
    hostId: string;
    targetId?: string;
    label?: string;
    platform?: string;
    savedAddr?: string | null;
  }) => Promise<void> | void;
  onOpenDeviceSession?: (req: {
    hostId: string;
    targetId: string;
    mode: "control" | "view_only" | "terminal" | "transfer";
  }) => Promise<void> | void;
  onControlDeviceTarget?: (req: {
    hostId: string;
    targetId: string;
    action: "start" | "stop" | "blackout_on" | "blackout_off";
  }) => Promise<void> | void;
  onSetWindowFullscreen?: (req: {
    fullscreen?: boolean;
    toggle?: boolean;
  }) => Promise<{ fullscreen: boolean }> | { fullscreen: boolean };
  onReadPluginStorage?: (pluginId: string, key: string) => unknown;
  onWritePluginStorage?: (pluginId: string, key: string, value: unknown) => boolean | void;
  injectStageInput?: (action: Record<string, unknown>) => Promise<void>;
  onEmergencyStopInput?: () => void;
  getStageViewport?: () => RuntimeViewportState;
  setStageViewport?: (patch: {
    scale?: number;
    panX?: number;
    panY?: number;
    fitMode?: RuntimeViewportFitMode;
    reset?: boolean;
  }) => Promise<RuntimeViewportState>;
  getImeState?: () => RuntimeImeState;
  setImeVisible?: (visible: boolean) => Promise<{ ok: boolean; visible: boolean }>;
  startSpeechRecognition?: (
    pluginId: string,
    opts: { locale?: string; partialResults?: boolean }
  ) => Promise<{ started: boolean; supported: boolean; reason?: string }>;
  stopSpeechRecognition?: (pluginId: string) => Promise<{ stopped: boolean }>;
  onToast?: (msg: string) => void;
  onOpenSlot?: (target: "devices" | "settings" | "transfer" | "terminal") => void;
  onSendBinaryExt?: (
    schema: string,
    dataBase64: string,
    compression: "none" | "gzip" | "deflate"
  ) => Promise<void>;
}

export interface PluginIframeSandboxProps {
  pluginId: string;
  entryPath?: string;
  permissions: readonly string[];
  title: string;
  className?: string;
  hostContext?: PluginIframeSandboxHostContext;
  allowStaticBundledInStore?: boolean;
  forceStaticBundled?: boolean;
  autoHeight?: { min?: number; max?: number };
  onSendExt?: (schema: string, payload: Record<string, unknown>) => Promise<void>;
}

export interface ResolvedPluginAssetLocation {
  assetBaseUrl: string;
  iframeSrc: string;
  source: "kpk" | "bundled";
}

function isLocalhostHttpSchemeWebView(): boolean {
  if (typeof window === "undefined") return false;
  if (window.location.protocol === "http:" && window.location.hostname.endsWith(".localhost")) {
    return true;
  }
  const ua = typeof navigator !== "undefined" ? navigator.userAgent : "";
  return /windows|android/i.test(ua);
}

function splitEntryPathAndQuery(raw: string): { pathPart: string; queryPart: string } {
  const trimmed = raw.trim();
  const qIdx = trimmed.indexOf("?");
  const rawPath = (qIdx >= 0 ? trimmed.slice(0, qIdx) : trimmed).replace(/\\/g, "/").replace(/^\/+/, "");
  const rawQuery = qIdx >= 0 ? trimmed.slice(qIdx + 1) : "";
  const safePath =
    !rawPath || rawPath.includes("..") || rawPath.includes("://") ? "ui/index.html" : rawPath;
  const safeQuery = /^[a-zA-Z0-9=&._%-]{1,160}$/.test(rawQuery) ? rawQuery : "";
  return { pathPart: safePath, queryPart: safeQuery };
}

export function resolvePluginAssetOriginAndPath(
  pluginId: string,
  entryPath: string,
  opts: {
    isStore?: boolean;
    forceStaticBundled?: boolean;
    installedPackageVersion?: string | null;
    useHttpLocalhostScheme?: boolean;
    windowHref?: string;
  } = {}
): ResolvedPluginAssetLocation {
  const safeId = encodeURIComponent(pluginId.trim());
  const { pathPart, queryPart } = splitEntryPathAndQuery(entryPath);
  const withQuery = (baseAndPath: string, extraParam?: string) => {
    const parts = [queryPart, extraParam].filter(Boolean);
    return parts.length > 0 ? `${baseAndPath}?${parts.join("&")}` : baseAndPath;
  };
  const resolveBundledLocation = (): ResolvedPluginAssetLocation => {
    const hotBase =
      !opts.windowHref &&
      (typeof __KUKU_STORE_CHANNEL__ === "undefined" || !__KUKU_STORE_CHANNEL__) &&
      typeof window !== "undefined" &&
      typeof window.__KUKU_ACTIVE_HOT_UI_BASE_URL__ === "string" &&
      window.__KUKU_ACTIVE_HOT_UI_BASE_URL__.trim()
        ? window.__KUKU_ACTIVE_HOT_UI_BASE_URL__.trim()
        : undefined;
    const href =
      opts.windowHref ??
      hotBase ??
      (typeof window !== "undefined" ? window.location.href : undefined);
    let assetBaseUrl = `./bundled-plugins/${safeId}`;
    if (href) {
      try {
        assetBaseUrl = new URL(`bundled-plugins/${safeId}/`, href).href.replace(/\/$/, "");
      } catch {
        assetBaseUrl = `./bundled-plugins/${safeId}`;
      }
    }
    return {
      assetBaseUrl,
      iframeSrc: withQuery(`${assetBaseUrl}/${pathPart}`),
      source: "bundled",
    };
  };

  if (typeof __KUKU_STORE_CHANNEL__ === "undefined" || !__KUKU_STORE_CHANNEL__) {
    const useHttpLocalhost = opts.useHttpLocalhostScheme ?? isLocalhostHttpSchemeWebView();
    const buildKpkBase = () =>
      useHttpLocalhost
        ? `http://kukuplugin.localhost/${safeId}`
        : `kukuplugin://${safeId}`;

    if (!opts.isStore && !opts.forceStaticBundled && opts.installedPackageVersion) {
      const assetBaseUrl = buildKpkBase();
      return {
        assetBaseUrl,
        iframeSrc: withQuery(
          `${assetBaseUrl}/${pathPart}`,
          `v=${encodeURIComponent(opts.installedPackageVersion)}`
        ),
        source: "kpk",
      };
    }

    if (isOfficialPluginId(pluginId)) {
      return resolveBundledLocation();
    }

    const assetBaseUrl = buildKpkBase();
    return {
      assetBaseUrl,
      iframeSrc: withQuery(`${assetBaseUrl}/${pathPart}`),
      source: "kpk",
    };
  }

  return resolveBundledLocation();
}

interface JsonRpcRequest {
  jsonrpc?: string;
  id?: string | number | null;
  method?: string;
  params?: Record<string, unknown>;
}

function sanitizeEntryPath(raw: string): string {
  const { pathPart, queryPart } = splitEntryPathAndQuery(raw);
  return queryPart ? `${pathPart}?${queryPart}` : pathPart;
}

function isSafeFsPath(raw: unknown): raw is string {
  if (typeof raw !== "string") return false;
  if (!raw || raw.length > 1024 || raw.includes("\0")) return false;
  return !raw.replace(/\\/g, "/").split("/").some((seg) => seg === "..");
}

function hasAnyFsScope(permSet: Set<string>): boolean {
  for (const p of permSet) {
    if (p.startsWith("fs.scoped:")) return true;
  }
  return false;
}

function hasWriteFsScope(permSet: Set<string>): boolean {
  for (const p of permSet) {
    if (p === "fs.scoped:readwrite") return true;
    if (p.startsWith("fs.scoped:") && !p.toLowerCase().includes("readonly")) {
      return true;
    }
  }
  return false;
}

function stripSecretFields(
  pluginId: string,
  cfg: Record<string, boolean | number | string>
): Record<string, boolean | number | string> {
  const desc = getOfficialPluginDescriptor(pluginId);
  if (!desc) {
    return { ...cfg };
  }
  const secretKeys = new Set(
    desc.settingsSchema.filter((f) => f.type === "secret").map((f) => f.key)
  );
  const out: Record<string, boolean | number | string> = {};
  for (const [k, v] of Object.entries(cfg)) {
    if (!secretKeys.has(k)) {
      out[k] = v;
    }
  }
  return out;
}

function sanitizeHosts(hosts: ConnectedHostView[] | undefined) {
  return (hosts ?? []).map((h) => ({
    host_id: h.host_id,
    host_name: h.host_name,
    host_platform: h.host_platform,
    connected: Boolean(h.connected),
    online: Boolean(h.connected),
    targets: (h.targets ?? []).map((tg) => ({
      id: tg.id,
      name: tg.name,
      status: tg.status,
      node_kind: tg.capabilities?.node_kind ?? "android_device",
    })),
  }));
}

const ABI_CAPABILITIES: readonly string[] = [
  "host.info",
  "i18n.getBundle",
  "plugin.getDocs",
  "config.get",
  "config.set",
  "config.reset",
  "storage.getJson",
  "storage.setJson",
  "ui.toast",
  "ui.openSlot",
  "ui.openFloating",
  "ui.closeFloating",
  "ui.setFloatingBounds",
  "ui.setSlotState",
  "ui.setWindowFullscreen",
  "ui.getDesignTokens",
  "ui.reportHeight",
  "ui.ready",
  "notifications.send",
  "theme.list",
  "theme.register",
  "theme.apply",
  "theme.reset",
  "theme.getHostGuardStyle",
  "theme.setHostGuardStyle",
  "theme.resetHostGuardStyle",
  "devices.list",
  "devices.listInventory",
  "devices.getActive",
  "devices.captureThumbnail",
  "devices.connect",
  "devices.openSession",
  "devices.controlTarget",
  "session.getState",
  "session.snapshotFrame",
  "session.injectInput",
  "session.emergencyStop",
  "stage.setCursor",
  "stage.resetCursor",
  "stage.getViewport",
  "stage.setViewport",
  "input.getPolicy",
  "input.setPolicy",
  "ime.show",
  "ime.hide",
  "ime.getState",
  "speech.startRecognition",
  "speech.stopRecognition",
  "hud.getPolicy",
  "hud.setPolicy",
  "hud.dock.getLayout",
  "hud.dock.setLayout",
  "hud.dock.reset",
  "gesture.register",
  "gesture.unregister",
  "gesture.list",
  "network.getStats",
  "network.getPolicy",
  "network.setPolicy",
  "media.getQos",
  "media.setQos",
  "fs.listLocal",
  "fs.listRemote",
  "fs.createLocalDir",
  "fs.createRemoteDir",
  "fs.deleteLocal",
  "fs.deleteRemote",
  "fs.pushFile",
  "fs.pullFile",
  "fs.getWorkspaceState",
  "fs.selectTarget",
  "fs.enqueueTransfers",
  "fs.clearFinishedTransfers",
  "fs.pickUploadFiles",
  "fs.requestAllFilesPermission",
  "fs.rememberDir",
  "apps.getState",
  "apps.selectTarget",
  "apps.refresh",
  "apps.launch",
  "apps.pinShortcut",
  "apps.downloadWebClip",
  "apps.pickApk",
  "apps.inspectApk",
  "apps.installApk",
  "portMapping.getState",
  "portMapping.selectDevice",
  "portMapping.connectTunnelOnly",
  "portMapping.upsertRule",
  "portMapping.deleteRule",
  "portMapping.toggleRule",
  "portMapping.probeTarget",
  "portMapping.pickFreePort",
  "portMapping.closeEphemeral",
  "portMapping.openLocalHttp",
  "portMapping.triggerRemoteUpgrade",
  "virtualDisplay.getState",
  "virtualDisplay.launch",
  "virtualDisplay.openRemoteToAuth",
  "virtualDisplay.dismissError",
  "powerControl.getState",
  "powerControl.wakeDevice",
  "powerControl.setHostWol",
  "powerControl.inspectHostWol",
  "powerControl.applyHostWolSetup",
  "keymap.getState",
  "keymap.activatePreset",
  "keymap.disableActive",
  "keymap.importShareCode",
  "keymap.exportShareCode",
  "hostControl.getState",
  "hostControl.setPolicy",
  "hostControl.openSurface",
  "hostControl.copyText",
  "ext.send",
  "ext.sendBinary",
  "stream.open",
  "stream.write",
  "stream.close",
  "net.fetch",
  "events",
];

const MAX_SNAPSHOT_INTERVAL_MS = 500;
const MAX_THUMBNAIL_INTERVAL_MS = 400;
const MAX_CONCURRENT_THUMBNAILS = 6;
const MAX_STORAGE_JSON_BYTES = 256 * 1024;
const SAFE_STORAGE_KEY_RE = /^[a-zA-Z0-9._-]{1,64}$/;
const MAX_INPUT_INJECT_INTERVAL_MS = 33;
const MAX_FETCH_RESPONSE_BYTES = 2 * 1024 * 1024;

function sanitizeInventoryHosts(hosts: ConnectedHostView[] | undefined) {
  return (hosts ?? []).map((h) => ({
    host_id: h.host_id,
    host_name: h.host_name,
    host_platform: h.host_platform,
    connected: Boolean(h.connected),
    online: Boolean(h.connected),
    transport_kind: h.transport_kind,
    rtt_ms: Number.isFinite(h.rtt_ms) ? h.rtt_ms : 0,
    is_lan: isHostOnLan(h),
    targets: (h.targets ?? []).map((tg) => {
      const nodeKind = tg.capabilities?.node_kind ?? "android_device";
      const isHeadless = nodeKind === "linux_server";
      const isVm =
        nodeKind === "kuku_vm_instance" ||
        Boolean(tg.capabilities?.android?.supports_vm_lifecycle);
      const isAmoled =
        nodeKind === "android_device" &&
        Boolean(tg.capabilities?.android?.supports_amoled_blackout_keepawake);
      return {
        id: tg.id,
        name: tg.name,
        status: tg.status,
        resolution: Array.isArray(tg.resolution) ? [tg.resolution[0] ?? 0, tg.resolution[1] ?? 0] : [0, 0],
        refresh_rate: tg.refresh_rate ?? 0,
        battery_pct: typeof tg.battery_percent === "number" ? tg.battery_percent : null,
        node_kind: nodeKind,
        capabilities: {
          remote_control: !isHeadless,
          terminal: true,
          file_transfer: Boolean(tg.capabilities?.transfer?.chunked_file_transfer),
          vm_lifecycle: isVm,
          amoled_blackout: isAmoled,
        },
      };
    }),
  }));
}

function sanitizeInventoryCloudNodes(
  nodes: MeshNodeSummary[] | undefined,
  selfDeviceIds: ReadonlySet<string> | undefined
) {
  return (nodes ?? []).map((n) => {
    const firstTarget = n.targets?.[0];
    return {
      device_id: n.device_id,
      display_name: n.display_name,
      os_platform: n.os_platform,
      node_kind: n.node_kind,
      online: Boolean(n.online),
      is_self: Boolean(selfDeviceIds?.has(n.device_id)),
      requires_pin: Boolean(n.requires_pin),
      battery_pct: typeof firstTarget?.battery_percent === "number" ? firstTarget.battery_percent : null,
      last_seen_ms: Number.isFinite(n.last_seen_ms) ? n.last_seen_ms : 0,
      targets: (n.targets ?? []).map((tg) => ({
        id: tg.id,
        name: tg.name,
        status: tg.status,
        node_kind: tg.capabilities?.node_kind ?? n.node_kind,
      })),
    };
  });
}

function sanitizeInventoryDiscovered(discovered: DiscoveredPeer[] | undefined) {
  return (discovered ?? []).map((p) => ({
    device_id: p.beacon.host_id,
    host_name: p.beacon.host_name,
    platform: p.beacon.platform,
    addr: p.addr,
    requires_pin: Boolean(p.beacon.requires_pin),
  }));
}

function sanitizeInventoryBookmarks(bookmarks: SavedHostBookmark[] | undefined) {
  return (bookmarks ?? []).map((b) => ({
    id: b.host_id,
    host_id: b.host_id,
    name: b.host_name,
    addr: b.addr,
    platform: "",
    requires_pin: Boolean(b.security_pin),
  }));
}

function normalizeConnectingIds(ids: readonly string[] | ReadonlySet<string> | undefined): string[] {
  if (!ids) return [];
  return Array.isArray(ids) ? [...ids] : Array.from(ids);
}

function PluginIframeSandboxInner({
  pluginId,
  entryPath = "ui/index.html",
  permissions,
  title,
  className,
  hostContext,
  forceStaticBundled = false,
  autoHeight,
  onSendExt,
}: PluginIframeSandboxProps) {
  const iframeRef = useRef<HTMLIFrameElement | null>(null);
  const [reportedHeight, setReportedHeight] = useState<number | null>(null);
  const [iframeReady, setIframeReady] = useState<boolean>(false);
  const hostContextRef = useRef<PluginIframeSandboxHostContext | undefined>(hostContext);
  hostContextRef.current = hostContext;
  const initialThemeRef = useRef<string>(hostContext?.theme === "dark" ? "dark" : "light");
  const lastIframeBaseRef = useRef<string>("");
  const recentRpcRef = useRef<
    Map<
      string,
      | { state: "inflight"; atMs: number }
      | { state: "done"; payload: { result?: unknown; error?: { code: number; message: string } }; atMs: number }
    >
  >(new Map());
  const lastSnapshotAtRef = useRef(0);
  const lastThumbAtMapRef = useRef<Map<string, number>>(new Map());
  const inFlightThumbCountRef = useRef(0);
  const lastInjectAtRef = useRef(0);
  const permSet = useMemo(() => new Set(permissions), [permissions]);
  const safeEntry = useMemo(() => sanitizeEntryPath(entryPath), [entryPath]);
  const installedPackageVersion = useInstalledPluginPackageVersion(pluginId);
  const isStore = typeof __KUKU_STORE_CHANNEL__ !== "undefined" && Boolean(__KUKU_STORE_CHANNEL__);
  const assetLoc = useMemo(
    () =>
      resolvePluginAssetOriginAndPath(pluginId, safeEntry, {
        isStore,
        forceStaticBundled,
        installedPackageVersion,
      }),
    [pluginId, safeEntry, isStore, forceStaticBundled, installedPackageVersion]
  );
  const assetBaseUrlRef = useRef(assetLoc.assetBaseUrl);
  assetBaseUrlRef.current = assetLoc.assetBaseUrl;
  const iframeSrc = useMemo(() => {
    const base = assetLoc.iframeSrc;
    if (lastIframeBaseRef.current !== base) {
      lastIframeBaseRef.current = base;
      initialThemeRef.current = hostContextRef.current?.theme === "dark" ? "dark" : "light";
    }
    const sep = base.includes("?") ? "&" : "?";
    return `${base}${sep}theme=${encodeURIComponent(initialThemeRef.current)}`;
  }, [assetLoc.iframeSrc]);

  useEffect(() => {
    recentRpcRef.current.clear();
    setIframeReady(false);
    const safetyTimer = window.setTimeout(() => {
      setIframeReady(true);
    }, 180);
    return () => window.clearTimeout(safetyTimer);
  }, [iframeSrc]);
  const connectingIdsList = useMemo(
    () => normalizeConnectingIds(hostContext?.connectingHostIds),
    [hostContext?.connectingHostIds]
  );
  const inventoryFingerprint = useMemo(() => {
    const hSig = (hostContext?.hosts ?? [])
      .map((h) => `${h.host_id}:${h.connected ? 1 : 0}:${h.transport_kind}:${Math.round(h.rtt_ms ?? 0)}:${(h.targets ?? []).map((t) => `${t.id}=${t.status}:${t.battery_percent ?? ""}`).join(",")}`)
      .join("|");
    const cSig = (hostContext?.cloudNodes ?? [])
      .map((n) => `${n.device_id}:${n.online ? 1 : 0}:${n.display_name}:${n.requires_pin ? 1 : 0}`)
      .join("|");
    const dSig = (hostContext?.discovered ?? [])
      .map((p) => `${p.beacon.host_id}:${p.addr}`)
      .join("|");
    const bSig = (hostContext?.bookmarks ?? [])
      .map((b) => `${b.host_id}:${b.addr}:${b.host_name}`)
      .join("|");
    const connSig = connectingIdsList.slice().sort().join(",");
    return `${hSig}#${cSig}#${dSig}#${bSig}#${connSig}#${hostContext?.windowFullscreen ? 1 : 0}#${hostContext?.canOpenTerminal ? 1 : 0}#${hostContext?.canOpenTransfer ? 1 : 0}`;
  }, [
    hostContext?.hosts,
    hostContext?.cloudNodes,
    hostContext?.discovered,
    hostContext?.bookmarks,
    hostContext?.windowFullscreen,
    hostContext?.canOpenTerminal,
    hostContext?.canOpenTransfer,
    connectingIdsList,
  ]);

  useEffect(() => {
    const pushEvent = (eventName: string, params: Record<string, unknown>) => {
      try {
        iframeRef.current?.contentWindow?.postMessage(
          { jsonrpc: "2.0", method: `event.${eventName}`, params },
          "*"
        );
      } catch {
        // Ignore detached iframe windows.
      }
    };
    if (hostContext?.theme) {
      pushEvent("theme.changed", { theme: hostContext.theme });
      pushEvent("theme.tokensChanged", collectHostDesignTokens(hostContext.theme));
      if (typeof window !== "undefined" && typeof window.requestAnimationFrame === "function") {
        const rafId = window.requestAnimationFrame(() => {
          pushEvent("theme.tokensChanged", collectHostDesignTokens(hostContext.theme));
        });
        return () => window.cancelAnimationFrame(rafId);
      }
    }
    return undefined;
  }, [hostContext?.theme]);

  useEffect(() => {
    if (!hostContext?.locale) return;
    try {
      iframeRef.current?.contentWindow?.postMessage(
        {
          jsonrpc: "2.0",
          method: "event.locale.changed",
          params: { locale: hostContext.locale, dir: "ltr" },
        },
        "*"
      );
    } catch {
      // Ignore detached iframe windows.
    }
  }, [hostContext?.locale]);

  useEffect(() => {
    try {
      iframeRef.current?.contentWindow?.postMessage(
        {
          jsonrpc: "2.0",
          method: "event.devices.changed",
          params: {
            count: (hostContext?.hosts ?? []).length,
            activeHostId: hostContext?.activeHostId ?? null,
            activeTargetId: hostContext?.activeTargetId ?? null,
          },
        },
        "*"
      );
    } catch {
      // Ignore detached iframe windows.
    }
  }, [inventoryFingerprint, hostContext?.activeHostId, hostContext?.activeTargetId, hostContext?.hosts?.length]);

  useEffect(() => {
    if (hostContext?.storageRevision === undefined) return;
    try {
      iframeRef.current?.contentWindow?.postMessage(
        {
          jsonrpc: "2.0",
          method: "event.storage.changed",
          params: { revision: hostContext.storageRevision },
        },
        "*"
      );
    } catch {
      // Ignore detached iframe windows.
    }
  }, [hostContext?.storageRevision]);

  useEffect(() => {
    if (hostContext?.workspaceRevision === undefined) return;
    try {
      iframeRef.current?.contentWindow?.postMessage(
        {
          jsonrpc: "2.0",
          method: "event.workspace.changed",
          params: { revision: hostContext.workspaceRevision },
        },
        "*"
      );
    } catch {
      // Ignore detached iframe windows.
    }
  }, [hostContext?.workspaceRevision]);

  useEffect(() => {
    if (typeof window === "undefined" || !hasWriteFsScope(permSet)) return;
    const onNativeDrop = (ev: Event) => {
      const detail = (ev as CustomEvent<Record<string, unknown>>).detail;
      if (!detail || typeof detail !== "object") return;
      const dropKind = typeof detail.kind === "string" ? detail.kind : "drop";
      if (dropKind !== "drop") return;
      const paths = Array.isArray(detail.paths)
        ? detail.paths.filter((p): p is string => typeof p === "string")
        : [];
      if (paths.length === 0) return;
      try {
        iframeRef.current?.contentWindow?.postMessage(
          {
            jsonrpc: "2.0",
            method: "event.fs.nativeDrop",
            params: {
              kind: "drop",
              paths,
            },
          },
          "*"
        );
      } catch {
        // Ignore detached iframe windows.
      }
    };
    window.addEventListener("kuku:transfer-native-drop", onNativeDrop);
    return () => window.removeEventListener("kuku:transfer-native-drop", onNativeDrop);
  }, [permSet]);

  useEffect(() => {
    return subscribePluginBusEvents((ev) => {
      if (ev.targetPluginId && ev.targetPluginId !== pluginId) return;
      try {
        iframeRef.current?.contentWindow?.postMessage(
          { jsonrpc: "2.0", method: `event.${ev.name}`, params: ev.params },
          "*"
        );
      } catch {
        // Ignore detached iframe windows.
      }
    });
  }, [pluginId]);

  useEffect(() => {
    const postEnvelope = (
      id: string | number | null | undefined,
      payload: { result?: unknown; error?: { code: number; message: string } }
    ) => {
      const envelope = {
        jsonrpc: "2.0",
        id,
        ...payload,
      };
      try {
        iframeRef.current?.contentWindow?.postMessage(envelope, "*");
      } catch {
        try {
          const safeEnvelope = JSON.parse(JSON.stringify(envelope)) as unknown;
          iframeRef.current?.contentWindow?.postMessage(safeEnvelope, "*");
        } catch {
          // Ignore closed or detached iframe windows.
        }
      }
    };

    const reply = (
      id: string | number | null | undefined,
      payload: { result?: unknown; error?: { code: number; message: string } }
    ) => {
      if (id === undefined) return;
      if (id !== null) {
        const key = String(id);
        const cache = recentRpcRef.current;
        cache.set(key, { state: "done", payload, atMs: Date.now() });
        if (cache.size > 128) {
          const now = Date.now();
          for (const [k, v] of cache) {
            if (v.state === "done" && now - v.atMs > 15_000) {
              cache.delete(k);
            }
          }
          if (cache.size > 128) {
            const oldestKey = cache.keys().next().value;
            if (oldestKey !== undefined) cache.delete(oldestKey);
          }
        }
      }
      postEnvelope(id, payload);
    };

    const handleMessage = (event: MessageEvent) => {
      const targetWin = iframeRef.current?.contentWindow;
      if (!targetWin || event.source !== targetWin) {
        return;
      }
      const msg = event.data as JsonRpcRequest | null | undefined;
      if (!msg || typeof msg !== "object" || msg.jsonrpc !== "2.0" || !msg.method) {
        return;
      }
      // Coalesce duplicate postMessage frames sharing the same request id.
      if (msg.id !== undefined && msg.id !== null) {
        const dedupKey = String(msg.id);
        const existing = recentRpcRef.current.get(dedupKey);
        if (existing) {
          if (existing.state === "done" && Date.now() - existing.atMs < 15_000) {
            postEnvelope(msg.id, existing.payload);
            return;
          }
          if (existing.state === "inflight" && Date.now() - existing.atMs < 60_000) {
            return;
          }
        }
        recentRpcRef.current.set(dedupKey, { state: "inflight", atMs: Date.now() });
      }
      const method = msg.method;
      const params =
        msg.params && typeof msg.params === "object" && !Array.isArray(msg.params)
          ? msg.params
          : {};
      const ctx = hostContextRef.current;

      try {
        if (method === "plugin.error") {
          const errMsg =
            typeof params.message === "string" && params.message.trim()
              ? params.message.trim()
              : "Sandbox plugin reported a runtime error";
          pluginRegistry.recordPluginFault(pluginId, errMsg);
          reply(msg.id, { result: { recorded: true } });
          return;
        }

        if (method === "host.info") {
          reply(msg.id, {
            result: {
              host_plugin_api: 1,
              abi_version: HOST_PLUGIN_ABI_VERSION,
              app_version: ctx?.appVersion ?? "0.1.9",
              platform: ctx?.platform ?? "desktop",
              locale: ctx?.locale ?? (typeof navigator !== "undefined" ? navigator.language : "en"),
              theme: ctx?.theme ?? "light",
              plugin_id: pluginId,
              granted_permissions: [...permSet],
              capabilities: [...ABI_CAPABILITIES],
            },
          });
          return;
        }

        if (method === "plugin.getDocs" || method === "i18n.getBundle") {
          const reqLocale =
            typeof params.locale === "string" && params.locale.trim()
              ? params.locale.trim()
              : ctx?.locale ?? (typeof navigator !== "undefined" ? navigator.language : "en");
          void (async () => {
            const docsMap = isOfficialPluginId(pluginId) ? await loadOfficialPluginDocs() : {};
            const officialDoc = isOfficialPluginId(pluginId) ? docsMap[pluginId] : undefined;
            const customDoc = pluginRegistry.getCustomManifest(pluginId);
            const i18nMeta = customDoc?.i18n ?? officialDoc?.i18n;
            const guide = customDoc?.guide ?? officialDoc?.guide;
            const changelog = customDoc?.changelog ?? officialDoc?.changelog ?? [];
            const supportedLocales = i18nMeta?.supported_locales?.length
              ? i18nMeta.supported_locales
              : ["en"];
            const resolvedGuide = {
              summary: resolvePluginLocalizedText(guide?.summary, reqLocale, "", 400),
              sections: (guide?.sections ?? []).map((sec) => ({
                id: sec.id,
                title: resolvePluginLocalizedText(sec.title, reqLocale, sec.id, 80),
                body: resolvePluginLocalizedMultilineText(sec.body, reqLocale, "", 2000),
              })),
            };
            const resolvedChangelog = changelog.map((entry) => ({
              version: entry.version,
              date: entry.date,
              changes: (entry.changes ?? []).map((c) => ({
                type: c.type,
                text: resolvePluginLocalizedText(c.text, reqLocale, "", 300),
              })),
            }));

            if (method === "plugin.getDocs") {
              reply(msg.id, {
                result: {
                  locale: reqLocale,
                  supportedLocales,
                  guide: resolvedGuide,
                  changelog: resolvedChangelog,
                },
              });
              return;
            }

            const localesDir = i18nMeta?.locales_dir || "locales";
            const loadBundle = async (loc: string): Promise<Record<string, unknown> | null> => {
              try {
                const resp = await fetch(`${assetBaseUrlRef.current}/${localesDir}/${encodeURIComponent(loc)}.json`);
                if (!resp.ok) return null;
                const json = (await resp.json()) as Record<string, unknown>;
                return json && typeof json === "object" ? json : null;
              } catch {
                return null;
              }
            };
            const norm = reqLocale.replace(/_/g, "-");
            const matched =
              supportedLocales.find((l) => l.toLowerCase() === norm.toLowerCase()) ??
              supportedLocales.find((l) => l.toLowerCase().startsWith(norm.split("-")[0].toLowerCase())) ??
              i18nMeta?.default_locale ??
              "en";
            const loaded = (await loadBundle(matched)) ?? (matched !== "en" ? await loadBundle("en") : null);
            reply(msg.id, {
              result: {
                schema_version: 1,
                locale: matched,
                activeLocale: matched,
                defaultLocale: i18nMeta?.default_locale ?? "en",
                supportedLocales,
                display_name: loaded?.display_name ?? title,
                description: loaded?.description ?? "",
                guide: loaded?.guide ?? resolvedGuide,
                changelog: loaded?.changelog ?? Object.fromEntries(resolvedChangelog.map((e) => [e.version, e.changes])),
                messages: (loaded?.messages && typeof loaded.messages === "object") ? loaded.messages : {},
              },
            });
          })();
          return;
        }

        const hasUiScope =
          permSet.has("ui.settings") || permSet.has("ui.workspace") || permSet.has("ui.toolbar");

        if (method === "ui.toast") {
          if (!hasUiScope) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.* permission" } });
            return;
          }
          const message = typeof params.message === "string" ? params.message.slice(0, 300) : "";
          if (message) ctx?.onToast?.(message);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ui.openSlot") {
          if (!hasUiScope) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.* permission" } });
            return;
          }
          const target = params.target;
          if (
            target !== "devices" &&
            target !== "settings" &&
            target !== "transfer" &&
            target !== "terminal"
          ) {
            reply(msg.id, { error: { code: -32602, message: "invalid slot target" } });
            return;
          }
          ctx?.onOpenSlot?.(target);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ui.openFloating") {
          if (!hasUiScope) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.* permission" } });
            return;
          }
          openPluginFloatingPanel({
            pluginId,
            title: typeof params.title === "string" ? params.title : title,
            entryPath: typeof params.entryPath === "string" ? params.entryPath : safeEntry,
            permissions: [...permSet],
            x: typeof params.x === "number" ? params.x : undefined,
            y: typeof params.y === "number" ? params.y : undefined,
            width: typeof params.width === "number" ? params.width : undefined,
            height: typeof params.height === "number" ? params.height : undefined,
            minimized: typeof params.minimized === "boolean" ? params.minimized : false,
          });
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ui.closeFloating") {
          closePluginFloatingPanel(pluginId);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ui.setFloatingBounds") {
          updatePluginFloatingBounds(pluginId, {
            x: typeof params.x === "number" ? params.x : undefined,
            y: typeof params.y === "number" ? params.y : undefined,
            width: typeof params.width === "number" ? params.width : undefined,
            height: typeof params.height === "number" ? params.height : undefined,
          });
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ui.setSlotState") {
          if (!hasUiScope) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.* permission" } });
            return;
          }
          const slotId = typeof params.slotId === "string" ? params.slotId.trim() : "";
          if (!slotId) {
            reply(msg.id, { error: { code: -32602, message: "slotId is required" } });
            return;
          }
          const patchLabel =
            typeof params.label === "string"
              ? sanitizeSlotPlainText(params.label, 24)
              : sanitizeLocalizedTextMap(params.label, 24);
          const patchTooltip =
            typeof params.tooltip === "string"
              ? sanitizeSlotPlainText(params.tooltip, 80)
              : sanitizeLocalizedTextMap(params.tooltip, 80);
          const rawBadge = params.badge;
          const badge =
            rawBadge === null
              ? null
              : typeof rawBadge === "number" && Number.isFinite(rawBadge)
              ? Math.max(0, Math.min(999, Math.round(rawBadge)))
              : typeof rawBadge === "string"
              ? sanitizeSlotPlainText(rawBadge, 12)
              : undefined;
          setPluginSlotState(pluginId, slotId, {
            ...(patchLabel !== undefined ? { label: patchLabel } : {}),
            ...(patchTooltip !== undefined ? { tooltip: patchTooltip } : {}),
            ...(badge !== undefined ? { badge } : {}),
            ...(typeof params.active === "boolean" ? { active: params.active } : {}),
            ...(typeof params.disabled === "boolean" ? { disabled: params.disabled } : {}),
          });
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ui.getDesignTokens") {
          reply(msg.id, { result: collectHostDesignTokens(ctx?.theme) });
          return;
        }

        if (method === "ui.ready") {
          setIframeReady(true);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ui.reportHeight") {
          const rawH = Number(params.height);
          if (Number.isFinite(rawH) && rawH > 0) {
            setReportedHeight(Math.round(rawH));
          }
          setIframeReady(true);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "notifications.send") {
          if (!permSet.has("ui.notifications")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing ui.notifications permission" },
            });
            return;
          }
          if (!canDeliverPluginNotification(pluginId)) {
            reply(msg.id, {
              result: { delivered: false, channel: "rate_limited" },
            });
            return;
          }
          const nTitle = typeof params.title === "string" ? params.title.slice(0, 100) : pluginId;
          const nBody = typeof params.body === "string" ? params.body.slice(0, 300) : "";
          if (
            typeof Notification !== "undefined" &&
            Notification.permission === "granted"
          ) {
            try {
              new Notification(nTitle, {
                body: nBody,
                tag: typeof params.tag === "string" ? params.tag : `kuku-plugin:${pluginId}`,
              });
              reply(msg.id, { result: { delivered: true, channel: "os" } });
              return;
            } catch {
              // Fall back to in-app toast below.
            }
          }
          ctx?.onToast?.(nBody ? `${nTitle}: ${nBody}` : nTitle);
          reply(msg.id, { result: { delivered: true, channel: "toast" } });
          return;
        }

        if (method === "theme.list") {
          reply(msg.id, { result: listPluginThemes() });
          return;
        }

        if (method === "theme.register") {
          if (!permSet.has("theme.write")) {
            reply(msg.id, { error: { code: -32001, message: "missing theme.write permission" } });
            return;
          }
          const tid = typeof params.id === "string" ? params.id.trim() : "";
          if (!tid) {
            reply(msg.id, { error: { code: -32602, message: "theme id is required" } });
            return;
          }
          const tokens =
            params.tokens && typeof params.tokens === "object" && !Array.isArray(params.tokens)
              ? (params.tokens as Record<string, string>)
              : {};
          const hostGuard =
            params.hostGuard && typeof params.hostGuard === "object" && !Array.isArray(params.hostGuard)
              ? (params.hostGuard as Record<string, unknown>)
              : undefined;
          const pack = registerPluginTheme(pluginId, {
            id: tid,
            name: typeof params.name === "string" ? params.name : tid,
            mode:
              params.mode === "light" || params.mode === "dark" || params.mode === "auto"
                ? params.mode
                : "auto",
            tokens,
            hostGuard,
          });
          reply(msg.id, { result: { ok: true, id: pack.id } });
          return;
        }

        if (method === "theme.getHostGuardStyle") {
          reply(msg.id, { result: getPluginHostGuardStyle() });
          return;
        }

        if (method === "theme.setHostGuardStyle") {
          if (!permSet.has("theme.write")) {
            reply(msg.id, { error: { code: -32001, message: "missing theme.write permission" } });
            return;
          }
          const styleObj =
            params.style && typeof params.style === "object" && !Array.isArray(params.style)
              ? (params.style as Record<string, unknown>)
              : params;
          const saved = setPluginHostGuardStyle(pluginId, styleObj);
          reply(msg.id, { result: { ok: true, style: saved } });
          return;
        }

        if (method === "theme.resetHostGuardStyle") {
          if (!permSet.has("theme.write")) {
            reply(msg.id, { error: { code: -32001, message: "missing theme.write permission" } });
            return;
          }
          resetPluginHostGuardStyle(pluginId);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "theme.apply") {
          if (!permSet.has("theme.write")) {
            reply(msg.id, { error: { code: -32001, message: "missing theme.write permission" } });
            return;
          }
          const themeId = typeof params.themeId === "string" ? params.themeId.trim() : "";
          const ok = applyPluginTheme(pluginId, themeId);
          reply(msg.id, { result: { ok, id: themeId } });
          return;
        }

        if (method === "theme.reset") {
          if (!permSet.has("theme.write")) {
            reply(msg.id, { error: { code: -32001, message: "missing theme.write permission" } });
            return;
          }
          resetPluginTheme(pluginId);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "devices.list") {
          if (!permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing device.list:read permission" },
            });
            return;
          }
          reply(msg.id, {
            result: {
              hosts: sanitizeHosts(ctx?.hosts),
              activeHostId: ctx?.activeHostId ?? null,
              activeTargetId: ctx?.activeTargetId ?? null,
            },
          });
          return;
        }

        if (method === "devices.getActive") {
          if (!permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing device.list:read permission" },
            });
            return;
          }
          reply(msg.id, {
            result: {
              hostId: ctx?.activeHostId ?? null,
              targetId: ctx?.activeTargetId ?? null,
            },
          });
          return;
        }

        if (method === "session.getState") {
          if (!permSet.has("session.lifecycle:read") && !permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing session.lifecycle:read permission" },
            });
            return;
          }
          reply(msg.id, {
            result: {
              connected: Boolean(ctx?.activeHost?.connected && ctx?.activeTarget),
              hostId: ctx?.activeHost?.host_id ?? ctx?.activeHostId ?? null,
              hostName: ctx?.activeHost?.host_name ?? null,
              targetId: ctx?.activeTarget?.id ?? ctx?.activeTargetId ?? null,
              targetName: ctx?.activeTarget?.name ?? null,
              viewportWidth: ctx?.stageStats?.viewportWidth ?? ctx?.activeTarget?.resolution?.[0] ?? 0,
              viewportHeight: ctx?.stageStats?.viewportHeight ?? ctx?.activeTarget?.resolution?.[1] ?? 0,
              fps: ctx?.stageStats?.fps ?? 0,
              rttMs: ctx?.stageStats?.rttMs ?? ctx?.activeHost?.rtt_ms ?? 0,
              transportKind: ctx?.stageStats?.transportKind ?? ctx?.activeHost?.transport_kind ?? "unknown",
            },
          });
          return;
        }

        if (method === "session.snapshotFrame") {
          if (!permSet.has("session.frame:snapshot")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing session.frame:snapshot permission" },
            });
            return;
          }
          const now = Date.now();
          if (now - lastSnapshotAtRef.current < MAX_SNAPSHOT_INTERVAL_MS) {
            reply(msg.id, { error: { code: -32008, message: "snapshot rate limit exceeded (max 2/s)" } });
            return;
          }
          if (!ctx?.captureStageSnapshot) {
            reply(msg.id, { error: { code: -32004, message: "no active stage snapshot provider" } });
            return;
          }
          lastSnapshotAtRef.current = now;
          void ctx
            .captureStageSnapshot({
              maxWidth: typeof params.maxWidth === "number" ? params.maxWidth : 720,
              quality: typeof params.quality === "number" ? params.quality : 0.72,
              format: params.format === "image/png" ? "image/png" : "image/jpeg",
            })
            .then((snap) => reply(msg.id, { result: snap }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "session.injectInput") {
          if (!permSet.has("session.input:inject")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing session.input:inject permission" },
            });
            return;
          }
          const now = Date.now();
          if (now - lastInjectAtRef.current < MAX_INPUT_INJECT_INTERVAL_MS) {
            reply(msg.id, { error: { code: -32008, message: "input injection rate limit exceeded (max 30/s)" } });
            return;
          }
          if (!markPluginInputInjected()) {
            reply(msg.id, { error: { code: -32009, message: "input injection halted by emergency stop" } });
            return;
          }
          if (!ctx?.injectStageInput) {
            reply(msg.id, { error: { code: -32004, message: "input injection bridge unavailable" } });
            return;
          }
          lastInjectAtRef.current = now;
          void ctx
            .injectStageInput(params)
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "session.emergencyStop") {
          triggerPluginInputEmergencyStop();
          ctx?.onEmergencyStopInput?.();
          reply(msg.id, { result: { stopped: true } });
          return;
        }

        if (method === "stage.setCursor") {
          if (!permSet.has("stage.cursor")) {
            reply(msg.id, { error: { code: -32001, message: "missing stage.cursor permission" } });
            return;
          }
          const styleRaw = params.style;
          const style =
            styleRaw === "crosshair" ||
            styleRaw === "spotlight" ||
            styleRaw === "ring" ||
            styleRaw === "custom_svg"
              ? styleRaw
              : "default";
          setPluginStageCursor(pluginId, {
            style,
            color: typeof params.color === "string" ? params.color : undefined,
            sizePx: typeof params.sizePx === "number" ? params.sizePx : undefined,
            hotspotX: typeof params.hotspotX === "number" ? params.hotspotX : undefined,
            hotspotY: typeof params.hotspotY === "number" ? params.hotspotY : undefined,
            svgDataUri: typeof params.svgDataUri === "string" ? params.svgDataUri : undefined,
            hideNativeCursor: Boolean(params.hideNativeCursor),
          });
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "stage.resetCursor") {
          resetPluginStageCursor(pluginId);
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "stage.getViewport") {
          if (!permSet.has("stage.viewport") && !permSet.has("session.lifecycle:read")) {
            reply(msg.id, { error: { code: -32001, message: "missing stage.viewport permission" } });
            return;
          }
          const vp = ctx?.getStageViewport?.() ?? { scale: 1, panX: 0, panY: 0, fitMode: "fit" as const };
          reply(msg.id, { result: vp });
          return;
        }

        if (method === "stage.setViewport") {
          if (!permSet.has("stage.viewport")) {
            reply(msg.id, { error: { code: -32001, message: "missing stage.viewport permission" } });
            return;
          }
          if (!ctx?.setStageViewport) {
            reply(msg.id, { error: { code: -32004, message: "stage viewport bridge unavailable" } });
            return;
          }
          const fitRaw = params.fitMode;
          const fitMode: RuntimeViewportFitMode | undefined =
            fitRaw === "fit" || fitRaw === "actual" || fitRaw === "stretch" || fitRaw === "custom"
              ? fitRaw
              : undefined;
          const clampNum = (v: unknown, lo: number, hi: number): number | undefined =>
            typeof v === "number" && Number.isFinite(v) ? Math.max(lo, Math.min(hi, v)) : undefined;
          void ctx
            .setStageViewport({
              scale: clampNum(params.scale, 0.25, 8),
              panX: clampNum(params.panX, -4, 4),
              panY: clampNum(params.panY, -4, 4),
              fitMode,
              reset: Boolean(params.reset),
            })
            .then((next) => reply(msg.id, { result: next }))
            .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
          return;
        }

        if (method === "input.getPolicy") {
          if (!permSet.has("input.policy:read") && !permSet.has("input.policy:write")) {
            reply(msg.id, { error: { code: -32001, message: "missing input.policy:read permission" } });
            return;
          }
          reply(msg.id, { result: getPluginInputPolicy(ctx?.activeHostId) });
          return;
        }

        if (method === "input.setPolicy") {
          if (!permSet.has("input.policy:write")) {
            reply(msg.id, { error: { code: -32001, message: "missing input.policy:write permission" } });
            return;
          }
          reply(msg.id, {
            result: setPluginInputPolicy(
              params as Partial<RuntimeInputPolicy>,
              ctx?.activeHostId,
              pluginId
            ),
          });
          return;
        }

        if (method === "ime.getState") {
          if (!permSet.has("ui.ime")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.ime permission" } });
            return;
          }
          const st = ctx?.getImeState?.() ?? {
            visible: false,
            heightPx: 0,
            decoupled: getPluginHudPolicy().decoupleSystemIme,
          };
          reply(msg.id, { result: st });
          return;
        }

        if (method === "ime.show" || method === "ime.hide") {
          if (!permSet.has("ui.ime")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.ime permission" } });
            return;
          }
          const visible = method === "ime.show";
          if (!ctx?.setImeVisible) {
            reply(msg.id, { result: { ok: false, visible: false } });
            return;
          }
          void ctx
            .setImeVisible(visible)
            .then((res) => reply(msg.id, { result: res }))
            .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
          return;
        }

        if (method === "speech.startRecognition") {
          if (!permSet.has("input.speech")) {
            reply(msg.id, { error: { code: -32001, message: "missing input.speech permission" } });
            return;
          }
          if (!ctx?.startSpeechRecognition) {
            reply(msg.id, { result: { started: false, supported: false, reason: "unsupported" } });
            return;
          }
          void ctx
            .startSpeechRecognition(pluginId, {
              locale: typeof params.locale === "string" ? params.locale.slice(0, 16) : undefined,
              partialResults: Boolean(params.partialResults),
            })
            .then((res) => reply(msg.id, { result: res }))
            .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
          return;
        }

        if (method === "speech.stopRecognition") {
          if (!permSet.has("input.speech")) {
            reply(msg.id, { error: { code: -32001, message: "missing input.speech permission" } });
            return;
          }
          if (!ctx?.stopSpeechRecognition) {
            reply(msg.id, { result: { stopped: true } });
            return;
          }
          void ctx
            .stopSpeechRecognition(pluginId)
            .then((res) => reply(msg.id, { result: res }))
            .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
          return;
        }

        if (method === "hud.getPolicy") {
          if (!permSet.has("ui.hud.layout")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.hud.layout permission" } });
            return;
          }
          reply(msg.id, { result: getPluginHudPolicy() });
          return;
        }

        if (method === "hud.setPolicy") {
          if (!permSet.has("ui.hud.layout")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.hud.layout permission" } });
            return;
          }
          reply(msg.id, { result: setPluginHudPolicy(params as Partial<RuntimeHudPolicy>, pluginId) });
          return;
        }

        if (method === "hud.dock.getLayout") {
          if (!permSet.has("ui.hud.layout")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.hud.layout permission" } });
            return;
          }
          reply(msg.id, { result: getPluginHudDockLayout() });
          return;
        }

        if (method === "hud.dock.setLayout") {
          if (!permSet.has("ui.hud.layout")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.hud.layout permission" } });
            return;
          }
          reply(msg.id, {
            result: setPluginHudDockLayout(params as Partial<RuntimeHudDockLayout>, pluginId),
          });
          return;
        }

        if (method === "hud.dock.reset") {
          if (!permSet.has("ui.hud.layout")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.hud.layout permission" } });
            return;
          }
          reply(msg.id, { result: resetPluginHudDockLayout() });
          return;
        }

        if (method === "gesture.register") {
          if (!permSet.has("gesture.bind")) {
            reply(msg.id, { error: { code: -32001, message: "missing gesture.bind permission" } });
            return;
          }
          const gid = typeof params.id === "string" ? params.id.trim() : "";
          const trigger = params.trigger as RuntimeGestureTrigger;
          const action = params.action as RuntimeGestureAction;
          if (!gid || !trigger || !action) {
            reply(msg.id, { error: { code: -32602, message: "invalid gesture binding" } });
            return;
          }
          const saved = registerPluginGesture(pluginId, {
            id: gid,
            trigger,
            button:
              params.button === "left" || params.button === "right" || params.button === "middle"
                ? params.button
                : "left",
            holdMs: typeof params.holdMs === "number" ? params.holdMs : undefined,
            moveTolerancePx:
              typeof params.moveTolerancePx === "number" ? params.moveTolerancePx : undefined,
            action,
            keyCombo: typeof params.keyCombo === "string" ? params.keyCombo : undefined,
          });
          reply(msg.id, { result: { ok: true, id: saved.id } });
          return;
        }

        if (method === "gesture.unregister") {
          unregisterPluginGesture(pluginId, typeof params.id === "string" ? params.id : "");
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "gesture.list") {
          reply(msg.id, { result: listPluginGestures(pluginId) });
          return;
        }

        if (method === "network.getStats") {
          if (!permSet.has("network.policy:read") && !permSet.has("network.policy:write")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing network.policy:read permission" },
            });
            return;
          }
          reply(msg.id, {
            result: {
              transportKind: ctx?.stageStats?.transportKind ?? ctx?.activeHost?.transport_kind ?? "unknown",
              rttMs: ctx?.stageStats?.rttMs ?? ctx?.activeHost?.rtt_ms ?? 0,
              fps: ctx?.stageStats?.fps ?? 0,
              connected: Boolean(ctx?.activeHost?.connected),
            },
          });
          return;
        }

        if (method === "network.getPolicy") {
          if (!permSet.has("network.policy:read") && !permSet.has("network.policy:write")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing network.policy:read permission" },
            });
            return;
          }
          reply(msg.id, { result: getPluginNetworkPolicy() });
          return;
        }

        if (method === "network.setPolicy") {
          if (!permSet.has("network.policy:write")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing network.policy:write permission" },
            });
            return;
          }
          reply(msg.id, { result: setPluginNetworkPolicy(params, pluginId) });
          return;
        }

        if (method === "media.getQos") {
          reply(msg.id, { result: getPluginMediaQosPolicy() });
          return;
        }

        if (method === "media.setQos") {
          if (!permSet.has("media.qos:write")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing media.qos:write permission" },
            });
            return;
          }
          reply(msg.id, { result: setPluginMediaQosPolicy(params, pluginId) });
          return;
        }

        const hasConfigScope =
          permSet.has("storage.local") || permSet.has("ui.settings");

        if (method === "config.get") {
          if (!hasConfigScope) {
            reply(msg.id, {
              error: { code: -32001, message: "missing storage.local/ui.settings permission" },
            });
            return;
          }
          reply(msg.id, {
            result: stripSecretFields(pluginId, pluginRegistry.getPluginConfig(pluginId)),
          });
          return;
        }

        if (method === "config.set") {
          if (!hasConfigScope) {
            reply(msg.id, {
              error: { code: -32001, message: "missing storage.local/ui.settings permission" },
            });
            return;
          }
          const patch =
            params.patch && typeof params.patch === "object" && !Array.isArray(params.patch)
              ? (params.patch as Record<string, unknown>)
              : params;
          reply(msg.id, {
            result: stripSecretFields(pluginId, pluginRegistry.updatePluginConfig(pluginId, patch)),
          });
          return;
        }

        if (method === "config.reset") {
          if (!hasConfigScope) {
            reply(msg.id, {
              error: { code: -32001, message: "missing storage.local/ui.settings permission" },
            });
            return;
          }
          reply(msg.id, {
            result: stripSecretFields(pluginId, pluginRegistry.resetPluginConfig(pluginId)),
          });
          return;
        }

        if (method === "fs.listLocal") {
          if (!hasAnyFsScope(permSet)) {
            reply(msg.id, { error: { code: -32001, message: "missing fs.scoped:* permission" } });
            return;
          }
          const rawPath = params.path ?? null;
          if (rawPath !== null && !isSafeFsPath(rawPath)) {
            reply(msg.id, { error: { code: -32602, message: "invalid filesystem path" } });
            return;
          }
          void remoteApi
            .listLocalFiles(rawPath)
            .then((listing) => reply(msg.id, { result: listing }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "fs.listRemote") {
          if (!hasAnyFsScope(permSet) || !permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing fs.scoped:* or device.list:read permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          const rawPath = params.path ?? null;
          if (!hostId || !targetId || (rawPath !== null && !isSafeFsPath(rawPath))) {
            reply(msg.id, { error: { code: -32602, message: "invalid remote listing parameters" } });
            return;
          }
          void remoteApi
            .listRemoteFiles(hostId, targetId, rawPath)
            .then((listing) => reply(msg.id, { result: listing }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "fs.createLocalDir") {
          if (!hasWriteFsScope(permSet)) {
            reply(msg.id, { error: { code: -32001, message: "missing fs.scoped:readwrite permission" } });
            return;
          }
          if (!isSafeFsPath(params.path)) {
            reply(msg.id, { error: { code: -32602, message: "invalid filesystem path" } });
            return;
          }
          void remoteApi
            .createLocalDir(params.path)
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "fs.createRemoteDir") {
          if (!hasWriteFsScope(permSet) || !permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing fs.scoped:readwrite or device.list:read permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          if (!hostId || !targetId || !isSafeFsPath(params.path)) {
            reply(msg.id, { error: { code: -32602, message: "invalid directory parameters" } });
            return;
          }
          void remoteApi
            .createRemoteDir(hostId, targetId, params.path)
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "fs.pushFile") {
          if (!hasWriteFsScope(permSet) || !permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing fs.scoped:readwrite or device.list:read permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          if (!hostId || !targetId || !isSafeFsPath(params.localPath) || !isSafeFsPath(params.remoteDir)) {
            reply(msg.id, { error: { code: -32602, message: "invalid pushFile parameters" } });
            return;
          }
          void remoteApi
            .pushLocalFileToRemote(hostId, targetId, params.localPath, params.remoteDir)
            .then((res) => reply(msg.id, { result: { ok: true, detail: res?.detail } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "fs.pullFile") {
          if (!hasWriteFsScope(permSet) || !permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing fs.scoped:readwrite or device.list:read permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          if (!hostId || !targetId || !isSafeFsPath(params.remotePath) || !isSafeFsPath(params.localDir)) {
            reply(msg.id, { error: { code: -32602, message: "invalid pullFile parameters" } });
            return;
          }
          void remoteApi
            .pullRemoteFileToLocal(hostId, targetId, params.remotePath, params.localDir)
            .then((res) => reply(msg.id, { result: { ok: true, detail: res?.detail } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "storage.getJson") {
          if (!permSet.has("storage.local")) {
            reply(msg.id, { error: { code: -32001, message: "missing storage.local permission" } });
            return;
          }
          const key = typeof params.key === "string" ? params.key.trim() : "";
          if (!SAFE_STORAGE_KEY_RE.test(key)) {
            reply(msg.id, { error: { code: -32602, message: "invalid storage key" } });
            return;
          }
          let value: unknown = null;
          if (ctx?.onReadPluginStorage) {
            value = ctx.onReadPluginStorage(pluginId, key);
          } else {
            try {
              const raw = window.localStorage.getItem(`kuku_plugin_data_v1:${pluginId}:${key}`);
              value = raw ? JSON.parse(raw) : null;
            } catch {
              value = null;
            }
          }
          reply(msg.id, { result: { key, value: value ?? null } });
          return;
        }

        if (method === "storage.setJson") {
          if (!permSet.has("storage.local")) {
            reply(msg.id, { error: { code: -32001, message: "missing storage.local permission" } });
            return;
          }
          const key = typeof params.key === "string" ? params.key.trim() : "";
          if (!SAFE_STORAGE_KEY_RE.test(key)) {
            reply(msg.id, { error: { code: -32602, message: "invalid storage key" } });
            return;
          }
          const rawJson = JSON.stringify(params.value ?? null);
          if (rawJson.length > MAX_STORAGE_JSON_BYTES) {
            reply(msg.id, { error: { code: -32002, message: "storage payload exceeds 256 KiB limit" } });
            return;
          }
          const parsedValue = JSON.parse(rawJson) as unknown;
          const handled = ctx?.onWritePluginStorage ? ctx.onWritePluginStorage(pluginId, key, parsedValue) : false;
          if (!handled) {
            try {
              window.localStorage.setItem(`kuku_plugin_data_v1:${pluginId}:${key}`, rawJson);
            } catch {
              // Ignore quota errors inside restricted webviews.
            }
          }
          reply(msg.id, { result: { ok: true, key } });
          return;
        }

        if (method === "devices.listInventory") {
          if (!permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing device.list:read permission" },
            });
            return;
          }
          reply(msg.id, {
            result: {
              hosts: sanitizeInventoryHosts(ctx?.hosts),
              cloudNodes: sanitizeInventoryCloudNodes(ctx?.cloudNodes, ctx?.selfDeviceIds),
              discovered: sanitizeInventoryDiscovered(ctx?.discovered),
              bookmarks: sanitizeInventoryBookmarks(ctx?.bookmarks),
              connectingHostIds: normalizeConnectingIds(ctx?.connectingHostIds),
              thumbnails: ctx?.thumbnails ?? {},
              windowFullscreen: Boolean(ctx?.windowFullscreen),
              capabilities: {
                canOpenTerminal: ctx?.canOpenTerminal !== false,
                canOpenTransfer: ctx?.canOpenTransfer !== false,
                canToggleFullscreen: ctx?.canToggleFullscreen !== false,
              },
            },
          });
          return;
        }

        if (method === "devices.captureThumbnail") {
          if (!permSet.has("session.frame:snapshot") || !permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing session.frame:snapshot or device.list:read permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          if (!hostId || !targetId) {
            reply(msg.id, { error: { code: -32602, message: "hostId and targetId are required" } });
            return;
          }
          const rawMaxWidth = typeof params.maxWidth === "number" ? Math.round(params.maxWidth) : 480;
          const maxWidth = Math.max(160, Math.min(1280, rawMaxWidth));
          const knownDhash = typeof params.knownDhash === "string" && params.knownDhash.trim() ? params.knownDhash.trim() : null;
          const thumbKey = `${hostId}:${targetId}`;
          const now = Date.now();
          const lastAt = lastThumbAtMapRef.current.get(thumbKey) ?? 0;
          if (now - lastAt < MAX_THUMBNAIL_INTERVAL_MS) {
            reply(msg.id, {
              result: { dataUrl: null, dhashHex: knownDhash, unchanged: true, capturedAtMs: now },
            });
            return;
          }
          if (inFlightThumbCountRef.current >= MAX_CONCURRENT_THUMBNAILS) {
            reply(msg.id, { error: { code: -32008, message: "thumbnail concurrency limit reached" } });
            return;
          }
          if (!ctx?.onCaptureTargetThumbnail) {
            reply(msg.id, { error: { code: -32004, message: "thumbnail provider unavailable" } });
            return;
          }
          lastThumbAtMapRef.current.set(thumbKey, now);
          inFlightThumbCountRef.current += 1;
          void ctx
            .onCaptureTargetThumbnail({ hostId, targetId, maxWidth, knownDhash })
            .then((res) =>
              reply(msg.id, {
                result: {
                  dataUrl: res?.dataUrl ?? null,
                  dhashHex: res?.dhashHex ?? null,
                  unchanged: Boolean(res?.unchanged),
                  capturedAtMs: Date.now(),
                },
              })
            )
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            )
            .finally(() => {
              inFlightThumbCountRef.current = Math.max(0, inFlightThumbCountRef.current - 1);
            });
          return;
        }

        if (method === "devices.connect") {
          if (!permSet.has("device.list:read") || !permSet.has("ui.workspace")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing device.list:read or ui.workspace permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          if (!hostId) {
            reply(msg.id, { error: { code: -32602, message: "hostId is required" } });
            return;
          }
          if (!ctx?.onConnectDevice) {
            reply(msg.id, { error: { code: -32004, message: "device connect bridge unavailable" } });
            return;
          }
          void Promise.resolve(
            ctx.onConnectDevice({
              hostId,
              targetId: typeof params.targetId === "string" ? params.targetId.trim() : undefined,
              label: typeof params.label === "string" ? params.label.slice(0, 120) : undefined,
              platform: typeof params.platform === "string" ? params.platform.slice(0, 32) : undefined,
              savedAddr: typeof params.savedAddr === "string" ? params.savedAddr.slice(0, 256) : null,
            })
          )
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "devices.openSession") {
          if (!permSet.has("device.list:read") || !permSet.has("ui.workspace")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing device.list:read or ui.workspace permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          const mode = params.mode;
          if (
            !hostId ||
            !targetId ||
            (mode !== "control" && mode !== "view_only" && mode !== "terminal" && mode !== "transfer")
          ) {
            reply(msg.id, { error: { code: -32602, message: "invalid openSession parameters" } });
            return;
          }
          if (!ctx?.onOpenDeviceSession) {
            reply(msg.id, { error: { code: -32004, message: "openSession bridge unavailable" } });
            return;
          }
          void Promise.resolve(ctx.onOpenDeviceSession({ hostId, targetId, mode }))
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "devices.controlTarget") {
          if (!permSet.has("session.lifecycle:read") || !permSet.has("krp.ext:send")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing session.lifecycle:read or krp.ext:send permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          const action = params.action;
          if (
            !hostId ||
            !targetId ||
            (action !== "start" && action !== "stop" && action !== "blackout_on" && action !== "blackout_off")
          ) {
            reply(msg.id, { error: { code: -32602, message: "invalid controlTarget parameters" } });
            return;
          }
          if (!ctx?.onControlDeviceTarget) {
            reply(msg.id, { error: { code: -32004, message: "controlTarget bridge unavailable" } });
            return;
          }
          void Promise.resolve(ctx.onControlDeviceTarget({ hostId, targetId, action }))
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "ui.setWindowFullscreen") {
          if (!permSet.has("ui.workspace")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.workspace permission" } });
            return;
          }
          if (!ctx?.onSetWindowFullscreen) {
            reply(msg.id, { error: { code: -32004, message: "fullscreen bridge unavailable" } });
            return;
          }
          void Promise.resolve(
            ctx.onSetWindowFullscreen({
              fullscreen: typeof params.fullscreen === "boolean" ? params.fullscreen : undefined,
              toggle: typeof params.toggle === "boolean" ? params.toggle : undefined,
            })
          )
            .then((res) => reply(msg.id, { result: { fullscreen: Boolean(res?.fullscreen) } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "fs.deleteLocal") {
          if (!hasWriteFsScope(permSet)) {
            reply(msg.id, { error: { code: -32001, message: "missing fs.scoped:readwrite permission" } });
            return;
          }
          if (!isSafeFsPath(params.path)) {
            reply(msg.id, { error: { code: -32602, message: "invalid local path" } });
            return;
          }
          void remoteApi
            .deleteLocalFile(params.path)
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "fs.deleteRemote") {
          if (!hasWriteFsScope(permSet) || !permSet.has("device.list:read")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing fs.scoped:readwrite or device.list:read permission" },
            });
            return;
          }
          const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
          const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
          if (!hostId || !targetId || !isSafeFsPath(params.path)) {
            reply(msg.id, { error: { code: -32602, message: "invalid deleteRemote parameters" } });
            return;
          }
          void remoteApi
            .deleteRemoteFile(hostId, targetId, params.path)
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method.startsWith("fs.")) {
          const fb = ctx?.fileToolsBridge;
          if (method === "fs.getWorkspaceState") {
            if (!hasUiScope && !hasAnyFsScope(permSet)) {
              reply(msg.id, { error: { code: -32001, message: "missing ui.* or fs.scoped permission" } });
              return;
            }
            reply(msg.id, { result: fb ? fb.getState() : {} });
            return;
          }
          if (method === "fs.selectTarget") {
            if (!hasUiScope || !permSet.has("device.list:read")) {
              reply(msg.id, { error: { code: -32001, message: "missing ui.* or device.list:read permission" } });
              return;
            }
            const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
            if (!hostId || !fb) {
              reply(msg.id, { error: { code: -32004, message: "fileTools selectTarget unavailable" } });
              return;
            }
            void Promise.resolve(
              fb.selectTarget({
                hostId,
                targetId: typeof params.targetId === "string" ? params.targetId.trim() : undefined,
                isCloud: Boolean(params.isCloud),
              })
            )
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "fs.enqueueTransfers") {
            if (!hasWriteFsScope(permSet) || !permSet.has("device.list:read")) {
              reply(msg.id, { error: { code: -32001, message: "missing fs.scoped:readwrite or device.list:read permission" } });
              return;
            }
            const items = Array.isArray(params.items)
              ? params.items.filter((x): x is Record<string, unknown> => Boolean(x && typeof x === "object"))
              : [];
            if (!fb) {
              reply(msg.id, { error: { code: -32004, message: "fileTools enqueueTransfers unavailable" } });
              return;
            }
            void Promise.resolve(fb.enqueueTransfers(items))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "fs.clearFinishedTransfers") {
            if (!hasUiScope && !hasAnyFsScope(permSet)) {
              reply(msg.id, { error: { code: -32001, message: "missing ui.* or fs.scoped permission" } });
              return;
            }
            fb?.clearFinished();
            reply(msg.id, { result: { ok: true } });
            return;
          }
          if (method === "fs.pickUploadFiles") {
            if (!hasWriteFsScope(permSet) && !permSet.has("ui.workspace")) {
              reply(msg.id, { error: { code: -32001, message: "missing fs.scoped:readwrite or ui.workspace permission" } });
              return;
            }
            const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
            const targetId = typeof params.targetId === "string" ? params.targetId.trim() : "";
            const remoteDir = typeof params.remoteDir === "string" ? params.remoteDir.trim() : "/";
            if (!hostId || !targetId || !fb) {
              reply(msg.id, { error: { code: -32004, message: "fileTools pickUploadFiles unavailable" } });
              return;
            }
            void Promise.resolve(fb.pickUploadFiles({ hostId, targetId, remoteDir }))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "fs.requestAllFilesPermission") {
            if (!hasUiScope) {
              reply(msg.id, { error: { code: -32001, message: "missing ui.* permission" } });
              return;
            }
            void Promise.resolve(fb?.requestAllFilesPermission())
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "fs.rememberDir") {
            if (!hasUiScope && !hasAnyFsScope(permSet)) {
              reply(msg.id, { error: { code: -32001, message: "missing ui.* or fs.scoped permission" } });
              return;
            }
            const side = params.side === "remote" ? "remote" : "local";
            const pathStr = typeof params.path === "string" ? params.path.slice(0, 1024) : "";
            const targetKey = typeof params.targetKey === "string" ? params.targetKey.slice(0, 256) : undefined;
            if (pathStr) fb?.rememberDir?.({ side, targetKey, path: pathStr });
            reply(msg.id, { result: { ok: true } });
            return;
          }
        }

        if (method.startsWith("apps.")) {
          if (!permSet.has("device.list:read") || !permSet.has("krp.ext:send")) {
            reply(msg.id, { error: { code: -32001, message: "missing device.list:read or krp.ext:send permission" } });
            return;
          }
          const ab = ctx?.appsBridge;
          if (!ab) {
            reply(msg.id, { error: { code: -32004, message: "apps bridge unavailable" } });
            return;
          }
          if (method === "apps.getState") {
            reply(msg.id, { result: ab.getState() });
            return;
          }
          if (method === "apps.selectTarget") {
            const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
            if (!hostId) {
              reply(msg.id, { error: { code: -32602, message: "hostId is required" } });
              return;
            }
            void Promise.resolve(
              ab.selectTarget({
                hostId,
                targetId: typeof params.targetId === "string" ? params.targetId.trim() : undefined,
                isCloud: Boolean(params.isCloud),
              })
            )
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "apps.refresh") {
            void Promise.resolve(ab.refresh())
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "apps.launch" || method === "apps.pinShortcut" || method === "apps.downloadWebClip") {
            const pkg = typeof params.packageName === "string" ? params.packageName.trim() : "";
            if (!pkg) {
              reply(msg.id, { error: { code: -32602, message: "packageName is required" } });
              return;
            }
            const callFn =
              method === "apps.launch"
                ? () => ab.launch(pkg, typeof params.orientation === "string" ? params.orientation : null)
                : method === "apps.pinShortcut"
                  ? () => ab.pinShortcut(pkg)
                  : () => ab.downloadWebClip(pkg);
            void Promise.resolve(callFn())
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "apps.pickApk") {
            void Promise.resolve(ab.pickApk())
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "apps.inspectApk") {
            const apkPath = typeof params.path === "string" ? params.path.trim() : "";
            if (!apkPath || !isSafeFsPath(apkPath)) {
              reply(msg.id, { error: { code: -32602, message: "invalid apk path" } });
              return;
            }
            void Promise.resolve(ab.inspectApk(apkPath))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "apps.installApk") {
            const apkPath = typeof params.path === "string" && params.path.trim() ? params.path.trim() : undefined;
            if (apkPath && !isSafeFsPath(apkPath)) {
              reply(msg.id, { error: { code: -32602, message: "invalid apk path" } });
              return;
            }
            void Promise.resolve(ab.installApk(apkPath))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
        }

        if (method.startsWith("portMapping.")) {
          if (!permSet.has("device.list:read") || !permSet.has("krp.ext:send")) {
            reply(msg.id, { error: { code: -32001, message: "missing device.list:read or krp.ext:send permission" } });
            return;
          }
          if (method === "portMapping.openLocalHttp") {
            const port = Number(params.port ?? 0);
            const rawHost = typeof params.host === "string" ? params.host.trim() : "127.0.0.1";
            const safeHost =
              rawHost === "::1" || rawHost === "[::1]"
                ? "[::1]"
                : rawHost === "localhost"
                  ? "localhost"
                  : "127.0.0.1";
            const scheme = params.https === true ? "https" : "http";
            if (!Number.isInteger(port) || port < 1 || port > 65535) {
              reply(msg.id, { error: { code: -32602, message: "invalid local port" } });
              return;
            }
            void remoteApi
              .openExternalUrl(`${scheme}://${safeHost}:${port}`)
              .then(() => reply(msg.id, { result: { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          const pb = ctx?.portMappingBridge;
          if (!pb) {
            reply(msg.id, { error: { code: -32004, message: "portMapping bridge unavailable" } });
            return;
          }
          if (method === "portMapping.getState") {
            reply(msg.id, { result: pb.getState() });
            return;
          }
          if (method === "portMapping.selectDevice") {
            const devId = typeof params.deviceId === "string" ? params.deviceId.trim() : "";
            pb.selectDevice(devId);
            reply(msg.id, { result: { ok: true } });
            return;
          }
          if (method === "portMapping.connectTunnelOnly") {
            const devId = typeof params.deviceId === "string" ? params.deviceId.trim() : "";
            if (!devId) {
              reply(msg.id, { error: { code: -32602, message: "deviceId is required" } });
              return;
            }
            void Promise.resolve(pb.connectTunnelOnly(devId))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "portMapping.upsertRule") {
            const rule =
              params.rule && typeof params.rule === "object" && !Array.isArray(params.rule)
                ? (params.rule as Record<string, unknown>)
                : params;
            void Promise.resolve(pb.upsertRule(rule))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "portMapping.deleteRule") {
            const ruleId = typeof params.ruleId === "string" ? params.ruleId.trim() : "";
            if (!ruleId) {
              reply(msg.id, { error: { code: -32602, message: "ruleId is required" } });
              return;
            }
            void Promise.resolve(pb.deleteRule(ruleId))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "portMapping.toggleRule") {
            const ruleId = typeof params.ruleId === "string" ? params.ruleId.trim() : "";
            if (!ruleId) {
              reply(msg.id, { error: { code: -32602, message: "ruleId is required" } });
              return;
            }
            void Promise.resolve(pb.toggleRule(ruleId, Boolean(params.enabled)))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "portMapping.probeTarget") {
            const deviceId = typeof params.deviceId === "string" ? params.deviceId.trim() : "";
            const targetHost = typeof params.targetHost === "string" ? params.targetHost.trim() : "127.0.0.1";
            const targetPort = Number(params.targetPort ?? 0);
            if (!deviceId || !Number.isInteger(targetPort) || targetPort < 1 || targetPort > 65535) {
              reply(msg.id, { error: { code: -32602, message: "invalid probeTarget parameters" } });
              return;
            }
            void Promise.resolve(pb.probeTarget({ deviceId, targetHost, targetPort }))
              .then((res) => reply(msg.id, { result: res }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "portMapping.pickFreePort") {
            const bindIp = typeof params.bindIp === "string" ? params.bindIp.trim() : undefined;
            void Promise.resolve(pb.pickFreePort(bindIp))
              .then((port) => reply(msg.id, { result: { port } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "portMapping.closeEphemeral") {
            const tunnelId = typeof params.tunnelId === "string" ? params.tunnelId.trim() : "";
            if (!tunnelId) {
              reply(msg.id, { error: { code: -32602, message: "tunnelId is required" } });
              return;
            }
            void Promise.resolve(pb.closeEphemeral(tunnelId))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "portMapping.triggerRemoteUpgrade") {
            const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
            if (!hostId || !pb.triggerRemoteUpgrade) {
              reply(msg.id, { error: { code: -32004, message: "remote upgrade unavailable" } });
              return;
            }
            void Promise.resolve(pb.triggerRemoteUpgrade(hostId))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
        }

        if (method.startsWith("virtualDisplay.")) {
          if (!permSet.has("device.list:read") || !permSet.has("krp.ext:send")) {
            reply(msg.id, { error: { code: -32001, message: "missing device.list:read or krp.ext:send permission" } });
            return;
          }
          const vb = ctx?.virtualDisplayBridge;
          if (!vb) {
            reply(msg.id, { error: { code: -32004, message: "virtualDisplay bridge unavailable" } });
            return;
          }
          if (method === "virtualDisplay.getState") {
            reply(msg.id, { result: vb.getState() });
            return;
          }
          if (method === "virtualDisplay.dismissError") {
            vb.dismissError();
            reply(msg.id, { result: { ok: true } });
            return;
          }
          if (method === "virtualDisplay.openRemoteToAuth") {
            const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
            if (!hostId) {
              reply(msg.id, { error: { code: -32602, message: "hostId is required" } });
              return;
            }
            void Promise.resolve(vb.openRemoteToAuth(hostId))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "virtualDisplay.launch") {
            const hostId = typeof params.hostId === "string" ? params.hostId.trim() : "";
            const width = Math.max(640, Math.min(7680, Math.round(Number(params.width ?? 1920))));
            const height = Math.max(480, Math.min(4320, Math.round(Number(params.height ?? 1080))));
            const refreshRate = Number(params.refreshRate) === 120 ? 120 : 60;
            const hiDpi = Boolean(params.hiDpi);
            const touchMode = params.touchMode === "touch" ? "touch" : "trackpad";
            const hidePhysicalCursor = Boolean(params.hidePhysicalCursor);
            if (!hostId) {
              reply(msg.id, { error: { code: -32602, message: "hostId is required" } });
              return;
            }
            void Promise.resolve(
              vb.launch({
                hostId,
                width,
                height,
                refreshRate,
                hiDpi,
                touchMode,
                hidePhysicalCursor,
              })
            )
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
        }

        if (method.startsWith("powerControl.")) {
          if (!permSet.has("ui.settings") && !permSet.has("device.list:read")) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.settings or device.list:read permission" } });
            return;
          }
          const pwb = ctx?.powerControlBridge;
          if (!pwb) {
            reply(msg.id, { error: { code: -32004, message: "powerControl bridge unavailable" } });
            return;
          }
          if (method === "powerControl.getState") {
            reply(msg.id, { result: pwb.getState() });
            return;
          }
          if (method === "powerControl.wakeDevice") {
            if (!permSet.has("krp.ext:send")) {
              reply(msg.id, { error: { code: -32001, message: "missing krp.ext:send permission" } });
              return;
            }
            const deviceId = typeof params.deviceId === "string" ? params.deviceId.trim() : "";
            if (!deviceId) {
              reply(msg.id, { error: { code: -32602, message: "deviceId is required" } });
              return;
            }
            void Promise.resolve(pwb.wakeDevice(deviceId))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "powerControl.setHostWol") {
            const broadcastAddrs = Array.isArray(params.broadcastAddrs)
              ? params.broadcastAddrs.filter((x): x is string => typeof x === "string").slice(0, 16)
              : undefined;
            void Promise.resolve(pwb.setHostWol({ enabled: Boolean(params.enabled), broadcastAddrs }))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "powerControl.inspectHostWol") {
            void Promise.resolve(pwb.inspectHostWol())
              .then((res) => reply(msg.id, { result: res ?? {} }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "powerControl.applyHostWolSetup") {
            void Promise.resolve(pwb.applyHostWolSetup())
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
        }

        if (method.startsWith("keymap.")) {
          if (!permSet.has("storage.local") && !permSet.has("ui.settings")) {
            reply(msg.id, { error: { code: -32001, message: "missing storage.local or ui.settings permission" } });
            return;
          }
          const kb = ctx?.keymapBridge;
          if (!kb) {
            reply(msg.id, { error: { code: -32004, message: "keymap bridge unavailable" } });
            return;
          }
          if (method === "keymap.getState") {
            reply(msg.id, { result: kb.getState() });
            return;
          }
          if (method === "keymap.activatePreset") {
            const presetId = typeof params.presetId === "string" ? params.presetId.trim() : "";
            if (!presetId) {
              reply(msg.id, { error: { code: -32602, message: "presetId is required" } });
              return;
            }
            void Promise.resolve(kb.activatePreset(presetId))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "keymap.disableActive") {
            void Promise.resolve(kb.disableActive())
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "keymap.importShareCode") {
            const code = typeof params.code === "string" ? params.code.trim() : "";
            if (!code || !kb.importShareCode) {
              reply(msg.id, { error: { code: -32004, message: "share code import unavailable" } });
              return;
            }
            void Promise.resolve(kb.importShareCode(code))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "keymap.exportShareCode") {
            if (!kb.exportShareCode) {
              reply(msg.id, { error: { code: -32004, message: "share code export unavailable" } });
              return;
            }
            void Promise.resolve(kb.exportShareCode())
              .then((res) => reply(msg.id, { result: res ?? {} }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
        }

        if (method.startsWith("hostControl.")) {
          if (!hasUiScope) {
            reply(msg.id, { error: { code: -32001, message: "missing ui.* permission" } });
            return;
          }
          if (method === "hostControl.copyText") {
            const text = typeof params.text === "string" ? params.text.slice(0, 65536) : "";
            void copyTextSafe(text)
              .then((ok) => reply(msg.id, { result: { ok } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (pluginId === "kuku.hotkeys") {
            if (method === "hostControl.getBossKey") {
              void remoteApi
                .getBossKeyStatus()
                .then((st) =>
                  reply(msg.id, {
                    result: {
                      supported: true,
                      platform: ctx?.platform ?? "desktop",
                      ...st,
                    },
                  })
                )
                .catch(() =>
                  reply(msg.id, {
                    result: {
                      supported: false,
                      platform: ctx?.platform ?? "desktop",
                      enabled: false,
                      shortcut: "Ctrl+Alt+B",
                      registered: false,
                      hidden: false,
                      muteAudio: true,
                      hideTray: false,
                      errorCode: null,
                      backend: "web",
                    },
                  })
                );
              return;
            }
            if (method === "hostControl.setBossKeyRecording") {
              void remoteApi
                .setBossKeyRecording(Boolean(params.recording))
                .then(() => reply(msg.id, { result: { ok: true } }))
                .catch(() => reply(msg.id, { result: { ok: false } }));
              return;
            }
            if (method === "hostControl.triggerBossKey") {
              void remoteApi
                .triggerBossKey()
                .then((ok) => reply(msg.id, { result: { ok } }))
                .catch((err: unknown) =>
                  reply(msg.id, { error: { code: -32005, message: String(err) } })
                );
              return;
            }
            if (method === "hostControl.setBossKey") {
              void (async () => {
                await remoteApi.syncUiPreferences({
                  ...(typeof params.enabled === "boolean"
                    ? { bossKeyEnabled: params.enabled }
                    : {}),
                  ...(typeof params.shortcut === "string" && params.shortcut.trim()
                    ? { bossKeyShortcut: params.shortcut.trim().slice(0, 64) }
                    : {}),
                  ...(typeof params.muteAudio === "boolean"
                    ? { bossKeyMuteAudio: params.muteAudio }
                    : {}),
                  ...(typeof params.hideTray === "boolean"
                    ? { bossKeyHideTray: params.hideTray }
                    : {}),
                });
                const st = await remoteApi.getBossKeyStatus();
                return {
                  supported: true,
                  platform: ctx?.platform ?? "desktop",
                  ...st,
                };
              })()
                .then((res) => reply(msg.id, { result: res }))
                .catch((err: unknown) =>
                  reply(msg.id, { error: { code: -32005, message: String(err) } })
                );
              return;
            }
          }
          if (pluginId === "kuku.mcp-gateway") {
            const readMcpSnapshot = async () => {
              const [gw, states] = await Promise.all([
                remoteApi.getMcpGatewayStatus(),
                remoteApi.getMcpControlStates().catch(() => []),
              ]);
              return {
                supported: true,
                ...gw,
                emergencyPaused: states.some(
                  (s) => s.host_id === "__global__" && Boolean(s.paused)
                ),
              };
            };
            if (method === "hostControl.getMcpGateway") {
              void readMcpSnapshot()
                .then((res) => reply(msg.id, { result: res }))
                .catch(() =>
                  reply(msg.id, {
                    result: {
                      supported: false,
                      running: false,
                      port: 17580,
                      http_url: "",
                      protocol_version: "2024-11-05",
                      tool_count: 0,
                      allow_agent_operate: false,
                      stdio_config_json: "",
                      http_config_json: "",
                      emergencyPaused: false,
                    },
                  })
                );
              return;
            }
            if (method === "hostControl.setMcpGateway") {
              void (async () => {
                if (typeof params.enabled === "boolean") {
                  await remoteApi.setMcpGatewayEnabled(params.enabled);
                  if (typeof window !== "undefined") {
                    window.dispatchEvent(new CustomEvent("kuku-mcp-pause-changed"));
                  }
                }
                if (typeof params.allowOperate === "boolean") {
                  await remoteApi.setMcpAllowOperate(params.allowOperate);
                }
                if (typeof params.emergencyPaused === "boolean") {
                  await remoteApi.setMcpHumanPause("__global__", params.emergencyPaused);
                  if (typeof window !== "undefined") {
                    window.dispatchEvent(new CustomEvent("kuku-mcp-pause-changed"));
                  }
                }
                return readMcpSnapshot();
              })()
                .then((res) => reply(msg.id, { result: res }))
                .catch((err: unknown) =>
                  reply(msg.id, { error: { code: -32005, message: String(err) } })
                );
              return;
            }
          }
          const hcb = ctx?.hostControlBridge;
          if (!hcb) {
            reply(msg.id, { error: { code: -32004, message: "hostControl bridge unavailable" } });
            return;
          }
          if (method === "hostControl.getState") {
            reply(msg.id, { result: hcb.getState() });
            return;
          }
          if (method === "hostControl.setPolicy") {
            const patch =
              params.patch && typeof params.patch === "object" && !Array.isArray(params.patch)
                ? (params.patch as Record<string, unknown>)
                : params;
            void Promise.resolve(hcb.setPolicy(patch))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
          if (method === "hostControl.openSurface") {
            const target = typeof params.target === "string" ? params.target.trim() : "";
            if (!target) {
              reply(msg.id, { error: { code: -32602, message: "target is required" } });
              return;
            }
            void Promise.resolve(hcb.openSurface(target, params))
              .then((res) => reply(msg.id, { result: res ?? { ok: true } }))
              .catch((err: unknown) => reply(msg.id, { error: { code: -32005, message: String(err) } }));
            return;
          }
        }

        if (method === "stream.open") {
          if (!permSet.has("krp.stream:binary")) {
            reply(msg.id, { error: { code: -32001, message: "missing krp.stream:binary permission" } });
            return;
          }
          const tag = typeof params.tag === "string" ? params.tag : "data";
          const comp =
            params.compression === "gzip" || params.compression === "deflate"
              ? params.compression
              : "none";
          const st = openPluginBinaryStream(pluginId, tag, comp);
          reply(msg.id, { result: { streamId: st.streamId } });
          return;
        }

        if (method === "stream.write") {
          if (!permSet.has("krp.stream:binary")) {
            reply(msg.id, { error: { code: -32001, message: "missing krp.stream:binary permission" } });
            return;
          }
          const streamId = typeof params.streamId === "string" ? params.streamId : "";
          const rawBinary =
            params.data instanceof Uint8Array || params.data instanceof ArrayBuffer
              ? params.data
              : params.bytes instanceof Uint8Array || params.bytes instanceof ArrayBuffer
                ? params.bytes
                : typeof params.dataBase64 === "string"
                  ? params.dataBase64
                  : "";
          const comp =
            params.compression === "gzip" || params.compression === "deflate"
              ? params.compression
              : "none";
          if (comp !== "none" && typeof rawBinary !== "string") {
            void compressPluginBinary(decodePluginBinaryBytes(rawBinary), comp)
              .then((compressed) => {
                const wr = writePluginBinaryStream(pluginId, streamId, compressed);
                reply(msg.id, { result: { ...wr, compressed: true } });
              })
              .catch((err: unknown) =>
                reply(msg.id, { error: { code: -32005, message: String(err) } })
              );
            return;
          }
          const wr = writePluginBinaryStream(pluginId, streamId, rawBinary);
          reply(msg.id, { result: wr });
          return;
        }

        if (method === "stream.close") {
          closePluginBinaryStream(pluginId, typeof params.streamId === "string" ? params.streamId : "");
          reply(msg.id, { result: { ok: true } });
          return;
        }

        if (method === "ext.sendBinary") {
          if (!permSet.has("krp.stream:binary") || !permSet.has("krp.ext:send")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing krp.stream:binary or krp.ext:send permission" },
            });
            return;
          }
          const schema = typeof params.schema === "string" ? params.schema.trim() : "";
          const requiredPrefix = `ext.plugin.${pluginId}.`;
          if (!schema.startsWith(requiredPrefix)) {
            reply(msg.id, { error: { code: -32002, message: `schema must start with '${requiredPrefix}'` } });
            return;
          }
          const rawBinary =
            params.data instanceof Uint8Array || params.data instanceof ArrayBuffer
              ? params.data
              : params.bytes instanceof Uint8Array || params.bytes instanceof ArrayBuffer
                ? params.bytes
                : typeof params.dataBase64 === "string"
                  ? params.dataBase64
                  : "";
          const comp =
            params.compression === "gzip" || params.compression === "deflate"
              ? params.compression
              : "none";
          if (!ctx?.onSendBinaryExt) {
            reply(msg.id, { result: { ok: true, queued: false } });
            return;
          }
          void (async () => {
            const payloadBase64 =
              comp !== "none"
                ? encodePluginBinaryBase64(
                    await compressPluginBinary(decodePluginBinaryBytes(rawBinary), comp)
                  )
                : encodePluginBinaryBase64(rawBinary);
            await ctx.onSendBinaryExt!(schema, payloadBase64, comp);
          })()
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            );
          return;
        }

        if (method === "net.fetch") {
          const rawUrl = typeof params.url === "string" ? params.url : "";
          const checked = validatePluginFetchUrl(rawUrl, permSet);
          if (!checked.ok) {
            reply(msg.id, { error: { code: -32002, message: checked.error } });
            return;
          }
          const ctrl = new AbortController();
          const timeoutMs =
            typeof params.timeoutMs === "number"
              ? Math.max(1000, Math.min(15000, params.timeoutMs))
              : 10000;
          const timer = window.setTimeout(() => ctrl.abort(), timeoutMs);
          const fetchMethod =
            params.method === "POST" ||
            params.method === "PUT" ||
            params.method === "PATCH" ||
            params.method === "DELETE"
              ? params.method
              : "GET";
          const fetchHeaders =
            params.headers && typeof params.headers === "object" && !Array.isArray(params.headers)
              ? (params.headers as Record<string, string>)
              : undefined;
          const fetchBody = typeof params.body === "string" ? params.body : undefined;
          void fetch(checked.url, {
            method: fetchMethod,
            headers: fetchHeaders,
            body: fetchMethod === "GET" ? undefined : fetchBody,
            signal: ctrl.signal,
            credentials: "omit",
          })
            .then(async (resp) => {
              const rawText = await resp.text();
              const headers: Record<string, string> = {};
              resp.headers.forEach((v, k) => {
                headers[k] = v;
              });
              reply(msg.id, {
                result: {
                  status: resp.status,
                  headers,
                  bodyText: rawText.slice(0, MAX_FETCH_RESPONSE_BYTES),
                },
              });
            })
            .catch((err: unknown) =>
              reply(msg.id, { error: { code: -32005, message: String(err) } })
            )
            .finally(() => window.clearTimeout(timer));
          return;
        }

        if (method === "ext.send") {
          if (!permSet.has("krp.ext:send")) {
            reply(msg.id, {
              error: { code: -32001, message: "missing krp.ext:send permission" },
            });
            return;
          }
          const schema = typeof params.schema === "string" ? params.schema.trim() : "";
          const requiredPrefix = `ext.plugin.${pluginId}.`;
          if (!schema.startsWith(requiredPrefix)) {
            reply(msg.id, {
              error: {
                code: -32002,
                message: `schema must start with '${requiredPrefix}'`,
              },
            });
            return;
          }
          const payload =
            params.payload && typeof params.payload === "object" && !Array.isArray(params.payload)
              ? (params.payload as Record<string, unknown>)
              : {};
          if (!onSendExt) {
            reply(msg.id, {
              error: { code: -32004, message: "ext.send bridge unavailable" },
            });
            return;
          }
          void onSendExt(schema, payload)
            .then(() => reply(msg.id, { result: { ok: true } }))
            .catch((err: unknown) => {
              reply(msg.id, {
                error: { code: -32005, message: String(err) },
              });
            });
          return;
        }

        reply(msg.id, {
          error: { code: -32601, message: `unsupported method: ${method}` },
        });
      } catch (err) {
        const errText = err instanceof Error ? err.message : String(err);
        pluginRegistry.recordPluginFault(pluginId, errText);
        reply(msg.id, {
          error: { code: -32603, message: errText },
        });
      }
    };

    window.addEventListener("message", handleMessage);
    try {
      iframeRef.current?.contentWindow?.postMessage(
        {
          jsonrpc: "2.0",
          method: "event.host.ready",
          params: { abiVersion: HOST_PLUGIN_ABI_VERSION },
        },
        "*"
      );
    } catch {
      // Ignore detached iframe windows.
    }
    return () => {
      window.removeEventListener("message", handleMessage);
    };
  }, [pluginId, permSet, onSendExt, title, safeEntry]);

  const autoHeightStyle =
    autoHeight && reportedHeight
      ? {
          height: `${Math.max(autoHeight.min ?? 180, Math.min(autoHeight.max ?? 680, reportedHeight))}px`,
        }
      : undefined;

  const iframeInlineStyle = {
    ...autoHeightStyle,
    opacity: iframeReady ? 1 : 0,
    transition: "opacity 90ms ease-out",
    colorScheme: hostContext?.theme === "dark" ? ("dark" as const) : ("light" as const),
  };

  return (
    <iframe
      ref={iframeRef}
      title={title}
      src={iframeSrc}
      style={iframeInlineStyle}
      sandbox="allow-scripts"
      referrerPolicy="no-referrer"
      onLoad={() => {
        const ctx = hostContextRef.current;
        try {
          const win = iframeRef.current?.contentWindow;
          win?.postMessage(
            {
              jsonrpc: "2.0",
              method: "event.host.ready",
              params: { abiVersion: HOST_PLUGIN_ABI_VERSION },
            },
            "*"
          );
          win?.postMessage(
            {
              jsonrpc: "2.0",
              method: "event.theme.tokensChanged",
              params: collectHostDesignTokens(ctx?.theme),
            },
            "*"
          );
          if (ctx?.locale) {
            win?.postMessage(
              {
                jsonrpc: "2.0",
                method: "event.locale.changed",
                params: { locale: ctx.locale, dir: "ltr" },
              },
              "*"
            );
          }
        } catch {
          // Ignore detached iframe windows.
        }
      }}
      className={className ?? "h-[360px] w-full rounded-lg border border-border/70 bg-background"}
    />
  );
}

/**
 * Tier-2 sandboxed UI plugin host (ABI v1.5.0).
 * Renders plugin assets inside a zero-same-origin iframe (`sandbox="allow-scripts"`)
 * backed by a strict JSON-RPC 2.0 `postMessage` bridge scoped to declared permissions.
 *
 * Dynamic third-party / `kukuplugin://` packages are completely omitted from App Store builds
 * (`__KUKU_STORE_CHANNEL__`). Statically bundled official plugins opt in via
 * `allowStaticBundledInStore`.
 */
export function PluginIframeSandbox(props: PluginIframeSandboxProps) {
  const isStore = typeof __KUKU_STORE_CHANNEL__ !== "undefined" && Boolean(__KUKU_STORE_CHANNEL__);
  if (isStore && !(props.allowStaticBundledInStore && isOfficialPluginId(props.pluginId))) {
    return null;
  }
  return (
    <PluginIframeSandboxInner
      {...props}
      forceStaticBundled={isStore || props.forceStaticBundled}
    />
  );
}
