import { Slider } from "@/components/ui/slider";
import { Tabs, TabsContent, TabsList, TabsTrigger } from "@/components/ui/tabs";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import { useEffect, useMemo, useRef, useState } from "react";
import {
  capturePointerSafe,
  copyTextSafe,
  getCurrentWindowLabel,
  isWebControllerRuntime,
  remoteApi,
} from "../api/remote";
import { KrSelect } from "./KrSelect";
import { PluginSlotMount } from "../plugins/PluginSlotMount";
import { isDesktopUnlockHostKind } from "../utils/desktopUnlock";
import {
  createSignalBarsStabilityState,
  stabilizeSignalBars,
  type SignalBarsStabilityState,
} from "../utils/signalBarsStability";
import { supportsCaptureExcludedPrivacyBlackout } from "../types/remote";
import type {
  AccountSessionView,
  BuiltinKeymapSummary,
  ConnectedHostView,
  KeymapProfile,
  PipelineDiagnostics,
  RemoteDisplayModesView,
  RemoteHostUpdateStatus,
  RemoteTargetSummary,
  StageTabDropActionResult,
  StageTabDropProbeResult,
  StageTabEntry,
  StageTabMergeHoverEvent,
  StageWindowSummary,
  StreamQualityPreset,
} from "../types/remote";
import {
  computeReorderInsertIndex,
  hasCrossedDragThreshold,
  shouldDetachDraggedTab,
} from "../utils/stageTabDrag";
import {
  OPEN_NESTED_PORTAL_SELECTOR,
  OVERLAY_BAR_MOUSE_LEAVE_DELAY_MS,
  RADIX_PORTAL_SELECTOR,
  shouldDismissStageOverlayOnPointerDown,
} from "../utils/stageOverlayDismiss";
import {
  formatRemoteHostOtaBytes,
  getRemoteHostOtaStageLabel,
  getRemoteHostOtaTierLabel,
  hasRemoteHostOtaUpdate,
  isExpectedHandoffDisconnectError,
  isRemoteHostOtaActive,
  isRemoteHostOtaDone,
  isRemoteHostOtaError,
  isRemoteHostOtaIndeterminate,
} from "../utils/remoteHostOta";
import type { ViewportTransform } from "../utils/kukuDesktopInput";
import {
  normalizeStageRotationDeg,
  STAGE_CUSTOM_SCALE_PRESETS,
  type StageRotationDeg,
  type StageScaleMode,
} from "../utils/stageViewportEngine";
import {
  STAGE_PREFS_SYNC_EVENT,
  DEFAULT_WIN_TO_MAC_MODIFIER_MAP,
  clampDesktopPullTabLeftPx,
  clampFloatingBallPosition,
  clampNormalizedRatio,
  computeNextPinToggleTopBarMode,
  computeToggleLockHideTopBarPatch,
  detectWinToMacModifierPreset,
  isDesktopTopBarEffectivelyPinned,
  loadStageShortcutPreferences,
  saveStageShortcutPreferences,
  type DesktopMultiDisplayOpenMode,
  type MacModifierTarget,
  type MacWinKeymapMode,
  type PreferredVideoCodec,
  type StageShortcutPreferences,
  type StageTopBarMode,
  type VideoDecoderMode,
  type WinToMacModifierMap,
} from "../utils/stageViewportPreferences";
import { isLocalMacClient } from "../utils/hidKeyMap";
import { formatRemoteComboForDisplay } from "../utils/customRemoteCombos";
import { localizeRemoteError } from "../utils/errorLocalizer";
import {
  formatCleanPeerAddr,
  formatHostEncryptionDetail,
  formatStageConnectionMode,
  isHostDirectWanP2p,
  isHostOnLan,
  resolveStageTransportBadge,
} from "../utils/lanTransport";
import {
  compactTransportBadgeLabel,
  resolveDesktopStageBarLayout,
} from "../utils/desktopStageBarLayout";
import {
  computeMatchedSecondDisplayResolution,
  shouldAutoEnableHiDpi,
} from "../utils/secondDisplayEligibility";
import type {
  DisplayResolutionRequestSpec,
  SavedDisplayResolutionPolicy,
} from "../utils/displayResolutionPolicy";
import {
  DEVICE_ROUTE_OVERRIDE_EVENT,
  getDevicePreferredEndpoint,
  getDeviceRouteModeOverride,
  setDevicePreferredEndpoint,
  setDeviceRouteModeOverride,
  subscribeDevicePreferredEndpoints,
  type DeviceRouteModeOverride,
} from "../utils/deviceRouteOverride";
import type { DeviceEndpointCandidate } from "../types/remote";
import { EndpointSwitchPopover, type EndpointSelectionPayload } from "./EndpointSwitchPopover";
import {
  clearSavedDisplaySystemScale,
  getSavedDisplaySystemScale,
  saveDisplaySystemScale,
  subscribeDisplaySystemScaleChanges,
} from "../utils/displaySystemScalePolicy";

export interface DesktopStageBarProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  account: AccountSessionView | null;
  singleWindowMode: boolean;
  separateStageWindow?: boolean;
  mainWindowVisible?: boolean;
  hosts?: ConnectedHostView[];
  stageWindowLabel?: string;
  stageHostTabs?: StageTabEntry[];
  stageHostActiveIndex?: number;
  isDedicatedSlotWindow?: boolean;
  stageMergeHover?: StageTabMergeHoverEvent | null;
  onSelectHostTab?: (entry: StageTabEntry) => void;
  onCloseHostTab?: (entry: StageTabEntry) => void;
  onReorderHostTab?: (fromIndex: number, toIndex: number) => void;
  onDetachHostTab?: (entry: StageTabEntry, dropX?: number, dropY?: number) => void;
  onProbeStageTabDrag?: (
    hostId: string,
    clientX: number,
    clientY: number,
    tabTitle?: string | null
  ) => Promise<StageTabDropProbeResult>;
  onCompleteStageTabDrop?: (
    hostId: string,
    targetId: string | null,
    clientX: number,
    clientY: number,
    allowDetach: boolean
  ) => Promise<StageTabDropActionResult>;
  onCancelStageTabDrag?: () => void;
  onMergeWindowIntoCurrent?: (windowLabel: string) => void;
  onMergeAllWindowsIntoCurrent?: () => void;
  isFullscreen: boolean;
  onToggleFullscreen: () => void;
  isOneToOneFullscreen?: boolean;
  onToggleOneToOneFullscreen?: () => void;
  activeHost: ConnectedHostView | null;
  activeTarget: RemoteTargetSummary | null;
  isDesktopTarget: boolean;
  isMacTarget: boolean;
  isTargetRunning: boolean;
  switchableTargets: Array<{ host: ConnectedHostView; target: RemoteTargetSummary }>;
  onSelectTarget: (host: ConnectedHostView, target: RemoteTargetSummary) => void;
  onOpenDisplayInTab?: (host: ConnectedHostView, target: RemoteTargetSummary) => void;
  onOpenAllDisplaysInTabs?: (host: ConnectedHostView, targets: RemoteTargetSummary[]) => void;
  onRefreshHosts?: () => Promise<void> | void;
  onShowToast?: (msg: string) => void;
  onShowStageHudToast?: (msg: string, durationMs?: number) => void;
  onCloseTab: (host: ConnectedHostView, target: RemoteTargetSummary) => void;
  onBackToDevices: () => void;
  streamStats: { fps: number; w: number; h: number };
  hasFirstFrame: boolean;
  streamStale: boolean;
  sessionTrafficBytes: number;
  liveRttMs: number;
  udpFastActive: boolean;
  activeCodecLabel: string;
  liveSpeedKbps: number;
  autoEquilibriumTier: number;
  pipelineDiag?: PipelineDiagnostics;
  showHudStats: boolean;
  onToggleShowHudStats: () => void;
  qualityPreset: StreamQualityPreset;
  targetFps: number;
  fpsAuto?: boolean;
  customBitrateMbps: number | null;
  preferYuv444?: boolean;
  liveYuv444?: boolean;
  onTogglePreferYuv444?: () => void;
  hybridGfxEnabled?: boolean;
  liveHybridGfxActive?: boolean;
  hybridPipelineMode?: "classic_video" | "hybrid_gfx_v1" | "pure_tile_lite";
  hybridSharpCoveragePct?: number;
  hybridTileKbps?: number;
  hybridTileDecodeMs?: number;
  onToggleHybridGfx?: () => void;
  dataSaver?: boolean;
  onToggleDataSaver?: () => void;
  preferredCodec?: PreferredVideoCodec;
  supportedCodecs?: { h264: boolean; hevc: boolean; av1: boolean; vp9: boolean };
  onChangePreferredCodec?: (codec: PreferredVideoCodec) => void;
  videoDecoderMode?: VideoDecoderMode;
  onChangeVideoDecoderMode?: (mode: VideoDecoderMode) => void;
  onChangeQualityPreset?: (preset: StreamQualityPreset) => void;
  onChangeTargetFps?: (fps: number | null) => void;
  onApplyStreamQuality?: (preset: StreamQualityPreset, customMbps: number | null) => void;
  desktopCursorMode?: "smart" | "controller" | "locked";
  onChangeDesktopCursorMode?: (mode: "smart" | "controller" | "locked") => void;
  relativeMouseLocked: boolean;
  onToggleRelativeMouse?: () => void;
  pointerSpeed?: number;
  onChangePointerSpeed?: (speed: number) => void;
  desktopRelativeSpeed?: number;
  onChangeDesktopRelativeSpeed?: (next: number) => void;
  stageScaleMode?: StageScaleMode;
  customPhysicalScale?: number;
  effectivePhysicalScale?: number;
  isStageOverflowing?: boolean;
  onChangeStageScaleMode?: (mode: StageScaleMode, options?: { transient?: boolean }) => void;
  onChangeCustomPhysicalScale?: (scale: number) => void;
  handToolActive?: boolean;
  spacePanHeld?: boolean;
  onToggleHandTool?: () => void;
  minimapEnabled?: boolean;
  onToggleMinimap?: () => void;
  toolbarForceRevealed?: boolean;
  viewOnlyMode: boolean;
  onToggleViewOnlyMode?: () => void;
  smartMacWinMap: boolean;
  macWinKeymapMode?: MacWinKeymapMode;
  onToggleSmartMacWinMap?: () => void;
  winToMacModifierMap?: WinToMacModifierMap;
  onToggleWinToMacModifierMap?: () => void;
  captureSystemShortcuts?: boolean;
  onToggleCaptureSystemShortcuts?: () => void;
  trackpadGesturePassthrough?: boolean;
  onToggleTrackpadGesturePassthrough?: () => void;
  cssRotated90: boolean | StageRotationDeg;
  onToggleRotateScreen?: () => void;
  viewport: ViewportTransform;
  onResetViewport?: () => void;
  gamepadConnected: boolean;
  activeKeymap: KeymapProfile | null;
  presets: BuiltinKeymapSummary[];
  onToggleKeymapMaster?: () => void;
  touchKeymapEnabled?: boolean;
  onToggleTouchKeymap?: () => void;
  onOpenTouchKeymapEditor?: () => void;
  onOpenTouchKeymapPlans?: () => void;
  stickyModifiers: number;
  onToggleStickyModifier?: (bit: number) => void;
  onTapVirtualHidKey?: (usage: number) => void;
  onSendKeyCombo?: (combo: string) => void;
  onSendNav: (
    nav: "back" | "home" | "recents" | "vol_up" | "vol_down" | "rotate" | "wake" | "lock"
  ) => void;
  onStopTarget?: (hostId: string, targetId: string) => void;
  quickTextInput: string;
  setQuickTextInput: (v: string) => void;
  onSendText: () => void;
  autoClipboard: boolean;
  onToggleAutoClipboard?: () => void;
  onPushClipboard: () => void;
  onPullClipboard: () => void;
  onOpenFileTransfer?: () => void;
  onOpenPortMapping?: () => void;
  portMappingActiveCount?: number;
  remoteAudioEnabled?: boolean;
  onToggleRemoteAudio?: () => void;
  micUplinkActive?: boolean;
  micUplinkSupported?: boolean;
  micUplinkMode?: "continuous" | "push_to_talk";
  onToggleMicUplink?: () => void;
  onMicUplinkPttChange?: (pressed: boolean) => void;
  onChangeMicUplinkMode?: (mode: "continuous" | "push_to_talk") => void;
  hostMuted: boolean;
  onToggleHostMuted?: () => void;
  blackoutEnabled: boolean;
  onToggleBlackout?: () => void;
  lockHostOnExit: boolean;
  onToggleLockHostOnExit?: () => void;
  autoUnlockEnabled?: boolean;
  autoUnlockPassword?: string;
  onChangeAutoUnlock?: (enabled: boolean, password: string) => void;
  onTriggerAutoUnlockNow?: () => void;
  fitWindowResolution?: boolean;
  onChangeFitWindowResolution?: (enabled: boolean, restoreHostResolution?: boolean) => void;
  hiDpiOverride?: boolean;
  onChangeHiDpiOverride?: (enabled: boolean) => void;
  onSyncAppliedDisplayState?: (info: {
    width: number;
    height: number;
    hiDpi: boolean;
    supportsHiDpi?: boolean;
  }) => void;
  onDisplayResolutionApplied?: () => void;
  savedDisplayResPolicy?: SavedDisplayResolutionPolicy | null;
  displayModesRefreshNonce?: number;
  onRequestDisplayResolution?: (spec: DisplayResolutionRequestSpec) => void;
  onClearDisplayResolutionPolicy?: () => void;
  hostCursorHidden?: boolean;
  onToggleHostCursorHidden?: () => void;
  onTrackVirtualDisplay?: (hostId: string, targetId: string) => void;
  onUntrackVirtualDisplay?: (hostId: string, targetId: string) => void;
  onDisconnectSession?: () => void;
  onReconnectWithRouteMode?: (deviceId: string, nextMode: DeviceRouteModeOverride) => void;
  endpointCandidates?: DeviceEndpointCandidate[];
  endpointDefaultPort?: number;
  onReconnectWithEndpoint?: (deviceId: string, payload: EndpointSelectionPayload) => void;
  onAddCustomEndpoint?: (hostId: string, addr: string) => Promise<void> | void;
  handoffHold?: { newVersion: string; reconnected: boolean } | null;
  remoteHostUpdateStatus?: RemoteHostUpdateStatus | null;
  onUpdateRemoteHostUpdateStatus?: (status: RemoteHostUpdateStatus) => void;
}

function formatHms(totalSeconds: number): string {
  const s = Math.max(0, Math.floor(totalSeconds));
  const hrs = Math.floor(s / 3600);
  const mins = Math.floor((s % 3600) / 60);
  const secs = s % 60;
  return `${String(hrs).padStart(2, "0")}:${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

function SessionElapsedClock({ activeSessionKey }: { activeSessionKey: string }) {
  const [elapsedSecs, setElapsedSecs] = useState(0);
  const startRef = useRef<number>(Date.now());
  useEffect(() => {
    if (!activeSessionKey) {
      setElapsedSecs(0);
      return;
    }
    startRef.current = Date.now();
    setElapsedSecs(0);
    const id = window.setInterval(() => {
      if (typeof document !== "undefined" && document.hidden) return;
      setElapsedSecs(Math.floor((Date.now() - startRef.current) / 1000));
    }, 1000);
    return () => window.clearInterval(id);
  }, [activeSessionKey]);
  return <span className="kr-pro-timer-text">{formatHms(elapsedSecs)}</span>;
}

function formatBytesCompact(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 MB";
  if (bytes >= 1024 * 1024 * 1024) {
    return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
  }
  if (bytes >= 1024 * 1024) {
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }
  return `${Math.max(1, Math.round(bytes / 1024))} KB`;
}

function resolveTransportBadge(
  t: (key: string, params?: Record<string, string | number>) => string,
  host: ConnectedHostView,
  udpFastActive: boolean
): { label: string; tooltip: string; tone: "lan" | "p2p" | "udp" | "relay" } {
  return resolveStageTransportBadge(t, host, udpFastActive);
}

function isAllDisplaysTarget(target: RemoteTargetSummary): boolean {
  const norm = target.id.trim().toLowerCase();
  return norm === "all" || norm === "desktop-all";
}

function formatDisplayShortName(
  t: (key: string, params?: Record<string, string | number>) => string,
  target: RemoteTargetSummary
): string {
  if (isAllDisplaysTarget(target)) {
    return t("stage.allDisplaysTab");
  }
  const displayMatch = /^display-(\d+)$/i.exec(target.id.trim());
  if (displayMatch) {
    return t("stage.displayShortLabel", { index: Number(displayMatch[1]) + 1 });
  }
  const nameDisplayMatch = /display\s*(\d+)/i.exec(target.name);
  if (nameDisplayMatch) {
    return t("stage.displayShortLabel", { index: Number(nameDisplayMatch[1]) });
  }
  return target.name;
}

function formatTabTitle(
  t: (key: string, params?: Record<string, string | number>) => string,
  host: ConnectedHostView,
  target: RemoteTargetSummary
): string {
  if (isAllDisplaysTarget(target)) {
    return t("stage.allDisplaysTab");
  }
  const displayMatch = /^display-(\d+)$/i.exec(target.id.trim());
  if (displayMatch) {
    const idx = Number(displayMatch[1]) + 1;
    return t("stage.proDisplayTabLabel", { index: idx, host: host.host_name });
  }
  const nameDisplayMatch = /display\s*(\d+)/i.exec(target.name);
  if (nameDisplayMatch) {
    return t("stage.proDisplayTabLabel", {
      index: Number(nameDisplayMatch[1]),
      host: host.host_name,
    });
  }
  if (target.name.trim() === host.host_name.trim()) {
    return host.host_name;
  }
  return t("stage.proTargetTabLabel", {
    target: target.name,
    host: host.host_name,
  });
}

function isDesktopHostOrTarget(
  host: ConnectedHostView | null | undefined,
  target: RemoteTargetSummary | null | undefined
): boolean {
  if (target?.capabilities.desktop) return true;
  const nk = target?.capabilities.node_kind;
  if (
    nk === "windows_desktop" ||
    nk === "mac_os_desktop" ||
    nk === "linux_desktop" ||
    nk === "harmony_os_desktop" ||
    nk === "linux_server"
  ) {
    return true;
  }
  if (nk === "android_device" || nk === "harmony_os_mobile" || nk === "kuku_vm_instance") {
    return false;
  }
  const plat = (host?.host_platform || "").toLowerCase();
  return plat.includes("win") || plat.includes("mac") || plat.includes("linux");
}

// Local toolbar navigation, including both edges of a slider keystroke,
// belongs to this control rather than the video canvas.
function containPanelNavigation(event: React.KeyboardEvent) {
  if (!event.ctrlKey && !event.altKey && !event.metaKey && !event.nativeEvent.isComposing &&
      (["Tab", "ArrowLeft", "ArrowRight", "Home", "End", "Enter", " "].includes(event.key) ||
       (event.target instanceof Element && event.target.matches('[role="slider"]') &&
        ["ArrowUp", "ArrowDown", "PageUp", "PageDown"].includes(event.key)))) {
    event.stopPropagation();
  }
}

export function DesktopStageBar(props: DesktopStageBarProps) {
  const {
    t,
    account,
    singleWindowMode,
    separateStageWindow = true,
    mainWindowVisible = false,
    hosts = [],
    stageWindowLabel,
    stageHostTabs = [],
    stageHostActiveIndex = 0,
    isDedicatedSlotWindow = false,
    stageMergeHover = null,
    onSelectHostTab,
    onCloseHostTab,
    onReorderHostTab,
    onDetachHostTab,
    onProbeStageTabDrag,
    onCompleteStageTabDrop,
    onCancelStageTabDrag,
    onMergeWindowIntoCurrent,
    onMergeAllWindowsIntoCurrent,
    isFullscreen,
    onToggleFullscreen,
    isOneToOneFullscreen = false,
    onToggleOneToOneFullscreen,
    activeHost,
    activeTarget,
    isDesktopTarget,
    isMacTarget,
    isTargetRunning,
    switchableTargets,
    onSelectTarget,
    onOpenDisplayInTab,
    onOpenAllDisplaysInTabs,
    onCloseTab,
    onBackToDevices,
    streamStats,
    streamStale,
    sessionTrafficBytes,
    liveRttMs,
    udpFastActive,
    activeCodecLabel,
    liveSpeedKbps,
    autoEquilibriumTier,
    pipelineDiag,
    showHudStats,
    onToggleShowHudStats,
    qualityPreset,
    targetFps,
    fpsAuto = true,
    customBitrateMbps,
    preferYuv444 = false,
    liveYuv444 = false,
    onTogglePreferYuv444,
    hybridGfxEnabled = false,
    liveHybridGfxActive = false,
    hybridPipelineMode = "classic_video",
    hybridSharpCoveragePct = 0,
    hybridTileKbps = 0,
    hybridTileDecodeMs = 0,
    onToggleHybridGfx,
    dataSaver = false,
    onToggleDataSaver,
    preferredCodec = "auto",
    supportedCodecs,
    onChangePreferredCodec,
    videoDecoderMode = "auto",
    onChangeVideoDecoderMode,
    onChangeQualityPreset,
    onChangeTargetFps,
    onApplyStreamQuality,
    desktopCursorMode = "smart",
    onChangeDesktopCursorMode,
    relativeMouseLocked,
    onToggleRelativeMouse,
    pointerSpeed = 1.0,
    onChangePointerSpeed,
    desktopRelativeSpeed,
    onChangeDesktopRelativeSpeed,
    stageScaleMode = "adaptive",
    customPhysicalScale = 1.0,
    effectivePhysicalScale = 1.0,
    isStageOverflowing = false,
    onChangeStageScaleMode,
    onChangeCustomPhysicalScale,
    handToolActive = false,
    spacePanHeld = false,
    onToggleHandTool,
    minimapEnabled = true,
    onToggleMinimap,
    toolbarForceRevealed = false,
    viewOnlyMode,
    onToggleViewOnlyMode,
    smartMacWinMap,
    macWinKeymapMode,
    onToggleSmartMacWinMap,
    winToMacModifierMap,
    onToggleWinToMacModifierMap,
    captureSystemShortcuts = true,
    onToggleCaptureSystemShortcuts,
    trackpadGesturePassthrough = true,
    onToggleTrackpadGesturePassthrough,
    cssRotated90,
    onToggleRotateScreen,
    viewport,
    onResetViewport,
    gamepadConnected,
    activeKeymap,
    onToggleKeymapMaster,
    touchKeymapEnabled = false,
    onToggleTouchKeymap,
    onOpenTouchKeymapEditor,
    onOpenTouchKeymapPlans,
    stickyModifiers,
    onToggleStickyModifier,
    onTapVirtualHidKey,
    onSendKeyCombo,
    onSendNav,
    onStopTarget,
    quickTextInput,
    setQuickTextInput,
    onSendText,
    autoClipboard,
    onToggleAutoClipboard,
    onPushClipboard,
    onPullClipboard,
    onOpenFileTransfer,
    onOpenPortMapping,
    portMappingActiveCount = 0,
    remoteAudioEnabled = true,
    onToggleRemoteAudio,
    micUplinkActive = false,
    micUplinkSupported,
    micUplinkMode = "continuous",
    onToggleMicUplink,
    onMicUplinkPttChange,
    onChangeMicUplinkMode,
    hostMuted,
    onToggleHostMuted,
    blackoutEnabled,
    onToggleBlackout,
    lockHostOnExit,
    onToggleLockHostOnExit,
    autoUnlockEnabled = false,
    autoUnlockPassword = "",
    onChangeAutoUnlock,
    onTriggerAutoUnlockNow,
    fitWindowResolution = false,
    onChangeFitWindowResolution,
    hiDpiOverride,
    onChangeHiDpiOverride,
    onSyncAppliedDisplayState,
    onDisplayResolutionApplied,
    savedDisplayResPolicy = null,
    displayModesRefreshNonce = 0,
    onRequestDisplayResolution,
    onClearDisplayResolutionPolicy,
    hostCursorHidden = false,
    onToggleHostCursorHidden,
    onTrackVirtualDisplay,
    onUntrackVirtualDisplay,
    onDisconnectSession,
    onReconnectWithRouteMode,
  endpointCandidates = [],
  endpointDefaultPort = 17582,
  onReconnectWithEndpoint,
  onAddCustomEndpoint,
    onRefreshHosts,
    onShowToast,
    onShowStageHudToast,
    handoffHold = null,
    remoteHostUpdateStatus = null,
    onUpdateRemoteHostUpdateStatus,
  } = props;

  const [openMenu, setOpenMenu] = useState<
    "none" | "switcher" | "signal" | "scale" | "cursorMode" | "control"
  >("none");
  const effDesktopSpeed = desktopRelativeSpeed ?? pointerSpeed;
  const onDesktopSpeed = onChangeDesktopRelativeSpeed ?? onChangePointerSpeed;
  const [speedDraft, setSpeedDraft] = useState<string>(() => effDesktopSpeed.toFixed(1));
  const speedInputFocusedRef = useRef(false);
  const micPttHeldRef = useRef(false);
  const onMicUplinkPttChangeRef = useRef(onMicUplinkPttChange);
  onMicUplinkPttChangeRef.current = onMicUplinkPttChange;

  useEffect(() => {
    const releasePtt = () => {
      if (micPttHeldRef.current) {
        micPttHeldRef.current = false;
        onMicUplinkPttChangeRef.current?.(false);
      }
    };
    window.addEventListener("blur", releasePtt);
    return () => {
      window.removeEventListener("blur", releasePtt);
      releasePtt();
    };
  }, []);

  useEffect(() => {
    if (!speedInputFocusedRef.current) {
      setSpeedDraft(effDesktopSpeed.toFixed(1));
    }
  }, [effDesktopSpeed]);

  const commitSpeedDraft = (raw: string, normalizeDraft: boolean) => {
    if (!onDesktopSpeed) return;
    const parsed = Number(raw);
    if (!Number.isFinite(parsed) || raw.trim() === "") {
      if (normalizeDraft) {
        setSpeedDraft(effDesktopSpeed.toFixed(1));
      }
      return;
    }
    const clamped = Math.round(Math.min(20.0, Math.max(0.2, parsed)) * 10) / 10;
    onDesktopSpeed(clamped);
    if (normalizeDraft) {
      setSpeedDraft(clamped.toFixed(1));
    }
  };
  const [checkingHostOta, setCheckingHostOta] = useState(false);
  const [triggeringHostOta, setTriggeringHostOta] = useState(false);
  const observedHostOtaRef = useRef(false);
  const autoCheckedHostOtaRef = useRef<string | null>(null);
  const hostOtaCheckSeqRef = useRef(0);
  const activeHostIdRef = useRef(activeHost?.host_id ?? "");
  activeHostIdRef.current = activeHost?.host_id ?? "";
  const checkingHostOtaRef = useRef(checkingHostOta);
  checkingHostOtaRef.current = checkingHostOta;
  const handoffHoldRef = useRef(handoffHold);
  handoffHoldRef.current = handoffHold;
  const remoteHostUpdateStatusRef = useRef(remoteHostUpdateStatus);
  remoteHostUpdateStatusRef.current = remoteHostUpdateStatus;
  useEffect(() => {
    if (openMenu !== "control") {
      autoCheckedHostOtaRef.current = null;
      return;
    }
    const hostId = activeHost?.host_id;
    if (
      !hostId ||
      !activeHost?.supports_remote_ota ||
      !activeHost?.connected ||
      remoteHostUpdateStatus != null ||
      checkingHostOtaRef.current ||
      triggeringHostOta ||
      handoffHold ||
      autoCheckedHostOtaRef.current === hostId
    ) {
      return;
    }
    autoCheckedHostOtaRef.current = hostId;
    const seq = ++hostOtaCheckSeqRef.current;
    setCheckingHostOta(true);
    void remoteApi
      .checkRemoteHostUpdate(hostId)
      .then((st) => {
        if (activeHostIdRef.current === hostId) {
          onUpdateRemoteHostUpdateStatus?.(st);
        }
      })
      .catch(() => {
        // Silent auto-check failure; user can still click manual check for explicit feedback.
      })
      .finally(() => {
        if (hostOtaCheckSeqRef.current === seq) {
          setCheckingHostOta(false);
        }
      });
  }, [
    openMenu,
    activeHost?.host_id,
    activeHost?.supports_remote_ota,
    activeHost?.connected,
    remoteHostUpdateStatus,
    triggeringHostOta,
    handoffHold,
    onUpdateRemoteHostUpdateStatus,
  ]);
  useEffect(() => {
    if (openMenu !== "control") {
      observedHostOtaRef.current = false;
      return;
    }
    if (isRemoteHostOtaActive(remoteHostUpdateStatus) || triggeringHostOta || handoffHold) {
      observedHostOtaRef.current = true;
      return;
    }
    if (observedHostOtaRef.current && isRemoteHostOtaDone(remoteHostUpdateStatus)) {
      observedHostOtaRef.current = false;
      setOpenMenu("none");
    }
  }, [openMenu, remoteHostUpdateStatus, triggeringHostOta, handoffHold]);
  const [exportingHostLogs, setExportingHostLogs] = useState(false);
  const [virtualDispBusy, setVirtualDispBusy] = useState(false);
  const [virtualKeysOpen, setVirtualKeysOpen] = useState(false);
  const [hoverTopOverlay, setHoverTopOverlay] = useState(false);
  const [stagePrefs, setStagePrefs] = useState<StageShortcutPreferences>(() =>
    loadStageShortcutPreferences()
  );
  const [dragPullRatio, setDragPullRatio] = useState<number | null>(null);
  const [isDraggingPullTab, setIsDraggingPullTab] = useState(false);
  const [viewportSize, setViewportSize] = useState<{ w: number; h: number }>(() => ({
    w: typeof window !== "undefined" ? window.innerWidth || 1200 : 1200,
    h: typeof window !== "undefined" ? window.innerHeight || 760 : 760,
  }));
  const hoverDwellTimerRef = useRef<number>(0);
  const hoverLeaveTimerRef = useRef<number>(0);
  const manualExpandGraceUntilRef = useRef<number>(0);
  const pullTabRef = useRef<HTMLButtonElement | null>(null);
  const fbAnchorRef = useRef<HTMLDivElement | null>(null);
  const pullDragRef = useRef<{
    active: boolean;
    moved: boolean;
    pointerId: number;
    startX: number;
    startLeftPx: number;
  }>({ active: false, moved: false, pointerId: -1, startX: 0, startLeftPx: 0 });
  const rttHistoryRef = useRef<number[]>([]);
  const signalBarsStabilityRef = useRef<SignalBarsStabilityState>(
    createSignalBarsStabilityState()
  );
  const [copiedTelem, setCopiedTelem] = useState(false);
  const [deviceRouteMode, setDeviceRouteMode] = useState<DeviceRouteModeOverride>(() =>
    activeHost?.host_id ? getDeviceRouteModeOverride(activeHost.host_id) : "inherit"
  );
  const [preferredEndpoint, setPreferredEndpoint] = useState<string | null>(() =>
    activeHost?.host_id ? getDevicePreferredEndpoint(activeHost.host_id) : null
  );

  useEffect(() => {
    const hid = activeHost?.host_id ?? "";
    setDeviceRouteMode(hid ? getDeviceRouteModeOverride(hid) : "inherit");
    setPreferredEndpoint(hid ? getDevicePreferredEndpoint(hid) : null);
    const onRouteChange = (ev: Event) => {
      const detail = (ev as CustomEvent<{ deviceId?: string; mode?: DeviceRouteModeOverride }>)
        .detail;
      if (hid && detail?.deviceId === hid && detail.mode) {
        setDeviceRouteMode(detail.mode);
      }
    };
    window.addEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, onRouteChange);
    const unsubEp = subscribeDevicePreferredEndpoints(() => {
      setPreferredEndpoint(hid ? getDevicePreferredEndpoint(hid) : null);
      setDeviceRouteMode(hid ? getDeviceRouteModeOverride(hid) : "inherit");
    });
    return () => {
      window.removeEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, onRouteChange);
      unsubEp();
    };
  }, [activeHost?.host_id]);
  const [viewBarHidden, setViewBarHidden] = useState(false);
  const [displayModesInfo, setDisplayModesInfo] = useState<RemoteDisplayModesView | null>(null);
  const [switchingDisplayRes, setSwitchingDisplayRes] = useState(false);
  const [virtualDispHiDpi, setVirtualDispHiDpi] = useState<boolean>(() =>
    shouldAutoEnableHiDpi(isMacTarget)
  );
  const [virtualDispHiDpiTouched, setVirtualDispHiDpiTouched] = useState(false);
  const [systemScalePolicyRev, setSystemScalePolicyRev] = useState(0);
  const [systemScalePersistEnabled, setSystemScalePersistEnabled] = useState(true);
  const [floatingBallExpanded, setFloatingBallExpanded] = useState(false);
  const [fbPos, setFbPos] = useState<{ right: number; top: number }>(() => ({
    right: isDesktopTarget ? 18 : 68,
    top: 88,
  }));
  const fbDragRef = useRef<{
    active: boolean;
    moved: boolean;
    startX: number;
    startY: number;
    startRight: number;
    startTop: number;
  }>({ active: false, moved: false, startX: 0, startY: 0, startRight: 18, startTop: 88 });
  const sessionStartRef = useRef<number>(Date.now());
  const rootRef = useRef<HTMLDivElement | null>(null);
  const tabsTrackRef = useRef<HTMLDivElement | null>(null);
  const [openStageWindows, setOpenStageWindows] = useState<StageWindowSummary[]>([]);
  const [tabDragUi, setTabDragUi] = useState<{
    hostId: string;
    targetId: string;
    title: string;
    fromIndex: number;
    insertIndex: number;
    curX: number;
    curY: number;
    tornOut: boolean;
    probeResult: StageTabDropProbeResult | null;
  } | null>(null);
  const tabDragRef = useRef<{
    active: boolean;
    dragging: boolean;
    pointerId: number;
    hostId: string;
    targetId: string;
    title: string;
    fromIndex: number;
    insertIndex: number;
    startX: number;
    startY: number;
    curX: number;
    curY: number;
    tornOut: boolean;
    lastProbeAt: number;
    probeInFlight: boolean;
    probeResult: StageTabDropProbeResult | null;
    wasHoveringRemote: boolean;
  }>({
    active: false,
    dragging: false,
    pointerId: -1,
    hostId: "",
    targetId: "",
    title: "",
    fromIndex: 0,
    insertIndex: 0,
    startX: 0,
    startY: 0,
    curX: 0,
    curY: 0,
    tornOut: false,
    lastProbeAt: 0,
    probeInFlight: false,
    probeResult: null,
    wasHoveringRemote: false,
  });

  const isMacClient =
    typeof navigator !== "undefined" && /macintosh|mac os x/i.test(navigator.userAgent);
  const macTrafficLightInset = singleWindowMode && isMacClient && !isFullscreen ? 76 : 10;

  const activeSessionKey =
    activeHost && activeTarget && activeHost.connected
      ? `${activeHost.host_id}::${activeTarget.id}`
      : "";

  useEffect(() => {
    sessionStartRef.current = Date.now();
    rttHistoryRef.current = [];
  }, [activeSessionKey]);

  useEffect(() => {
    const r = liveRttMs > 0 ? Math.round(liveRttMs) : activeHost?.rtt_ms || 0;
    if (r <= 0 || !activeHost?.connected) return;
    const hist = rttHistoryRef.current;
    if (hist.length >= 240) {
      hist.shift();
    }
    hist.push(r);
  }, [liveRttMs, activeHost?.rtt_ms, activeHost?.connected]);

  useEffect(() => {
    if (!viewOnlyMode) {
      setViewBarHidden(false);
    }
  }, [viewOnlyMode]);

  useEffect(() => {
    if (!virtualDispHiDpiTouched) {
      setVirtualDispHiDpi(shouldAutoEnableHiDpi(isMacTarget));
    }
  }, [isMacTarget, virtualDispHiDpiTouched]);

  useEffect(() => {
    setDisplayModesInfo(null);
  }, [activeHost?.host_id, activeTarget?.id]);

  useEffect(() => {
    return subscribeDisplaySystemScaleChanges(() => {
      setSystemScalePolicyRev((n) => n + 1);
    });
  }, []);

  useEffect(() => {
    if (!activeHost || !activeTarget) {
      setSystemScalePersistEnabled(true);
      return;
    }
    const saved = getSavedDisplaySystemScale(
      activeHost.host_id,
      activeTarget.id,
      Boolean(activeTarget.capabilities.desktop?.is_virtual)
    );
    setSystemScalePersistEnabled(saved ? saved.applyOnConnect : true);
  }, [activeHost?.host_id, activeTarget?.id, activeTarget?.capabilities.desktop?.is_virtual]);

  useEffect(() => {
    if (
      (openMenu !== "control" && openMenu !== "scale" && openMenu !== "switcher") ||
      !isDesktopTarget ||
      !activeHost?.connected ||
      !activeTarget ||
      activeTarget.id === "all" ||
      isAllDisplaysTarget(activeTarget)
    ) {
      return;
    }
    let cancelled = false;
    void remoteApi
      .listRemoteDisplayModes(activeHost.host_id, activeTarget.id)
      .then((info) => {
        if (!cancelled) setDisplayModesInfo(info);
      })
      .catch(() => {
        if (cancelled) return;
        const [cw, ch] = activeTarget.resolution;
        const std: Array<[number, number]> = [
          [3840, 2160],
          [2560, 1440],
          [1920, 1200],
          [1920, 1080],
          [1600, 900],
          [1366, 768],
          [1280, 720],
        ];
        const isVirt = Boolean(activeTarget.capabilities.desktop?.is_virtual);
        const merged = [[cw, ch] as [number, number], ...std].filter(
          ([w, h], idx, arr) =>
            (isVirt || (w <= cw && h <= ch)) &&
            arr.findIndex(([x, y]) => x === w && y === h) === idx
        );
        setDisplayModesInfo({
          target_id: activeTarget.id,
          current: [cw, ch],
          original: [cw, ch],
          modes: merged.map(([w, h]) => ({
            width: w,
            height: h,
            is_native: w === cw && h === ch,
          })),
          current_hi_dpi: false,
          supports_hi_dpi: Boolean(activeTarget.capabilities.desktop?.is_virtual),
        });
      });
    return () => {
      cancelled = true;
    };
  }, [
    openMenu,
    isDesktopTarget,
    activeHost?.host_id,
    activeHost?.connected,
    activeTarget?.id,
    activeTarget?.capabilities.desktop?.is_virtual,
    activeTarget?.resolution[0],
    activeTarget?.resolution[1],
    displayModesRefreshNonce,
  ]);

  const matchedModes =
    displayModesInfo && activeTarget && displayModesInfo.target_id === activeTarget.id
      ? displayModesInfo
      : null;
  const isVirtualTarget = Boolean(activeTarget?.capabilities.desktop?.is_virtual);
  const savedSystemScale = useMemo(() => {
    void systemScalePolicyRev;
    if (
      !activeHost ||
      !activeTarget ||
      activeTarget.id === "all" ||
      isAllDisplaysTarget(activeTarget)
    ) {
      return null;
    }
    return getSavedDisplaySystemScale(activeHost.host_id, activeTarget.id, isVirtualTarget);
  }, [systemScalePolicyRev, activeHost, activeTarget, isVirtualTarget]);
  const systemScaleOptions = matchedModes?.scale_options ?? [];
  const currentSystemScale = matchedModes?.current_scale_percent ?? null;
  const recommendedSystemScale = matchedModes?.recommended_scale_percent ?? null;
  const hostSupportsHiDpi = isVirtualTarget
    ? true
    : matchedModes != null
    ? matchedModes.supports_hi_dpi !== false
    : false;
  const effectiveHiDpiEnabled =
    matchedModes?.current_hi_dpi !== undefined
      ? Boolean(matchedModes.current_hi_dpi)
      : hostSupportsHiDpi && Boolean(hiDpiOverride);
  const showHostHiDpiRow = Boolean(
    isDesktopTarget &&
      activeTarget &&
      activeTarget.id !== "all" &&
      !isAllDisplaysTarget(activeTarget) &&
      (hostSupportsHiDpi || isMacTarget)
  );
  const isHiDpiUnsupportedOnMonitor = Boolean(
    matchedModes != null && matchedModes.supports_hi_dpi === false && !isVirtualTarget
  );

  const handleToggleHostHiDpi = () => {
    if (!activeHost || !activeTarget || switchingDisplayRes || !isTargetRunning) return;
    const cur = matchedModes?.current ?? activeTarget.resolution;
    const reqW = cur[0] || activeTarget.resolution[0] || 1920;
    const reqH = cur[1] || activeTarget.resolution[1] || 1080;
    if (isHiDpiUnsupportedOnMonitor) {
      onShowToast?.(
        t("stage.hiDpiUnsupportedToast", {
          res: `${cur[0]}×${cur[1]}`,
        })
      );
      return;
    }
    const nextHiDpi = !effectiveHiDpiEnabled;
    setSwitchingDisplayRes(true);
    const keepPerm = savedDisplayResPolicy?.scope === "permanent";
    void remoteApi
      .setRemoteDisplayResolution(
        activeHost.host_id,
        activeTarget.id,
        reqW,
        reqH,
        nextHiDpi,
        keepPerm
      )
      .then((detail) =>
        remoteApi
          .listRemoteDisplayModes(activeHost.host_id, activeTarget.id)
          .catch(() => null)
          .then((fresh) => ({ detail, fresh }))
      )
      .then(({ detail, fresh }) => {
        if (fresh) setDisplayModesInfo(fresh);
        const actualHiDpi =
          fresh?.current_hi_dpi !== undefined
            ? Boolean(fresh.current_hi_dpi)
            : typeof detail === "string" && detail.includes("(HiDPI)");
        const applied = fresh?.current ?? [reqW, reqH];
        onChangeHiDpiOverride?.(actualHiDpi);
        onDisplayResolutionApplied?.();
        onSyncAppliedDisplayState?.({
          width: applied[0],
          height: applied[1],
          hiDpi: actualHiDpi,
          supportsHiDpi: fresh?.supports_hi_dpi,
        });
        if (!virtualDispHiDpiTouched && actualHiDpi === nextHiDpi) {
          setVirtualDispHiDpi(actualHiDpi);
        }
        const resText = `${applied[0]}×${applied[1]}`;
        if (nextHiDpi && !actualHiDpi) {
          onShowToast?.(
            t(
              fresh?.supports_hi_dpi === false
                ? "stage.hiDpiUnsupportedToast"
                : "stage.hiDpiModeUnavailableToast",
              { res: resText }
            )
          );
        } else if (!nextHiDpi && actualHiDpi) {
          onShowToast?.(t("stage.hiDpiModeUnavailableToast", { res: resText }));
        } else {
          onShowToast?.(
            t(actualHiDpi ? "stage.hiDpiEnabledToast" : "stage.hiDpiDisabledToast", {
              res: resText,
            })
          );
        }
        void remoteApi
          .refreshHostTargets(activeHost.host_id)
          .then(() => onRefreshHosts?.())
          .catch(() => {});
        void remoteApi.requestRemoteKeyframe(activeHost.host_id).catch(() => {});
      })
      .catch((err) => {
        void remoteApi
          .listRemoteDisplayModes(activeHost.host_id, activeTarget.id)
          .then((fresh) => {
            setDisplayModesInfo(fresh);
            const actualHiDpi = Boolean(fresh.current_hi_dpi);
            onChangeHiDpiOverride?.(actualHiDpi);
            onSyncAppliedDisplayState?.({
              width: fresh.current[0],
              height: fresh.current[1],
              hiDpi: actualHiDpi,
              supportsHiDpi: fresh.supports_hi_dpi,
            });
          })
          .catch(() => {});
        onShowToast?.(localizeRemoteError(err, t));
      })
      .finally(() => setSwitchingDisplayRes(false));
  };

  const handleSelectHostSystemScale = (pct: number) => {
    if (!activeHost || !activeTarget || switchingDisplayRes || !isTargetRunning) return;
    const cur = matchedModes?.current ?? activeTarget.resolution;
    const reqW = cur[0] || activeTarget.resolution[0] || 0;
    const reqH = cur[1] || activeTarget.resolution[1] || 0;
    const keepPerm = savedDisplayResPolicy?.scope === "permanent";
    setSwitchingDisplayRes(true);
    void remoteApi
      .setRemoteDisplayResolution(
        activeHost.host_id,
        activeTarget.id,
        reqW,
        reqH,
        pct > 100,
        keepPerm,
        pct
      )
      .then((detail) =>
        remoteApi
          .listRemoteDisplayModes(activeHost.host_id, activeTarget.id)
          .catch(() => null)
          .then((fresh) => ({ detail, fresh }))
      )
      .then(({ detail, fresh }) => {
        if (fresh) setDisplayModesInfo(fresh);
        const applied = fresh?.current ?? [reqW, reqH];
        const actualHiDpi =
          fresh?.current_hi_dpi !== undefined
            ? Boolean(fresh.current_hi_dpi)
            : typeof detail === "string" && detail.includes("(HiDPI)");
        const appliedPct = fresh?.current_scale_percent ?? pct;
        onChangeHiDpiOverride?.(actualHiDpi);
        onDisplayResolutionApplied?.();
        onSyncAppliedDisplayState?.({
          width: applied[0],
          height: applied[1],
          hiDpi: actualHiDpi,
          supportsHiDpi: fresh?.supports_hi_dpi,
        });
        if (systemScalePersistEnabled) {
          saveDisplaySystemScale(
            activeHost.host_id,
            activeTarget.id,
            pct,
            true,
            isVirtualTarget
          );
          onShowToast?.(t("stage.systemScaleAppliedPersistToast", { pct }));
        } else {
          onShowToast?.(t("stage.systemScaleAppliedToast", { pct: appliedPct }));
        }
        void remoteApi
          .refreshHostTargets(activeHost.host_id)
          .then(() => onRefreshHosts?.())
          .catch(() => {});
        void remoteApi.requestRemoteKeyframe(activeHost.host_id).catch(() => {});
      })
      .catch((err) => {
        onShowToast?.(localizeRemoteError(err, t));
      })
      .finally(() => setSwitchingDisplayRes(false));
  };

  const handleToggleSystemScalePersist = () => {
    if (!activeHost || !activeTarget) return;
    const currentlyActive = Boolean(savedSystemScale?.applyOnConnect) || systemScalePersistEnabled;
    if (currentlyActive) {
      setSystemScalePersistEnabled(false);
      clearSavedDisplaySystemScale(activeHost.host_id, activeTarget.id, isVirtualTarget);
      onShowToast?.(t("stage.systemScalePersistClearedToast"));
      return;
    }
    setSystemScalePersistEnabled(true);
    const pctToSave = currentSystemScale ?? recommendedSystemScale;
    if (pctToSave != null) {
      saveDisplaySystemScale(
        activeHost.host_id,
        activeTarget.id,
        pctToSave,
        true,
        isVirtualTarget
      );
      onShowToast?.(t("stage.systemScalePersistEnabledToast", { pct: pctToSave }));
    }
  };

  const handleToggleFitWindowResolution = () => {
    if (!activeHost || !activeTarget || switchingDisplayRes || !isTargetRunning) return;
    const nextEnabled = !fitWindowResolution;
    if (nextEnabled) {
      if (onRequestDisplayResolution) {
        setOpenMenu("none");
        onRequestDisplayResolution({
          kind: "fit_window",
          width: 0,
          height: 0,
          hiDpi: null,
        });
        return;
      }
      onResetViewport?.();
      if (stageScaleMode !== "adaptive") {
        onChangeStageScaleMode?.("adaptive", { transient: true });
      }
      onChangeFitWindowResolution?.(true, false);
      const cur = matchedModes?.current ?? activeTarget.resolution;
      onShowToast?.(
        t("stage.proHostDisplayResFitWindowToast", {
          res: `${cur[0]}×${cur[1]}`,
        })
      );
    } else if (
      onRequestDisplayResolution &&
      savedDisplayResPolicy?.scope === "on_connect" &&
      savedDisplayResPolicy.kind === "fit_window"
    ) {
      const orig = matchedModes?.original ?? activeTarget.resolution;
      setOpenMenu("none");
      onRequestDisplayResolution({
        kind: "restore",
        width: 0,
        height: 0,
        hiDpi: null,
        displayLabel: t("stage.proHostDisplayResRestore", { w: orig[0], h: orig[1] }),
      });
    } else {
      onChangeFitWindowResolution?.(false, true);
    }
  };

  const handleSelectHostDisplayRes = (rawVal: string, explicitHiDpi?: boolean | null) => {
    if (!activeHost || !activeTarget || switchingDisplayRes) return;
    if (rawVal === "fit_window") {
      if (onRequestDisplayResolution) {
        setOpenMenu("none");
        onRequestDisplayResolution({
          kind: "fit_window",
          width: 0,
          height: 0,
          hiDpi: null,
        });
        return;
      }
      onResetViewport?.();
      if (stageScaleMode !== "adaptive") {
        onChangeStageScaleMode?.("adaptive", { transient: true });
      }
      onChangeFitWindowResolution?.(true, false);
      const cur = matchedModes?.current ?? activeTarget.resolution;
      onShowToast?.(
        t("stage.proHostDisplayResFitWindowToast", {
          res: `${cur[0]}×${cur[1]}`,
        })
      );
      return;
    }
    let reqW = 0;
    let reqH = 0;
    if (rawVal !== "restore") {
      const parts = rawVal.split("x").map(Number);
      if (parts.length === 2 && parts[0] > 0 && parts[1] > 0) {
        reqW = parts[0];
        reqH = parts[1];
      } else {
        return;
      }
    }
    const selectedMode =
      rawVal !== "restore"
        ? matchedModes?.modes.find((m) => m.width === reqW && m.height === reqH)
        : undefined;
    const reqHiDpi =
      rawVal === "restore"
        ? null
        : explicitHiDpi !== undefined
        ? hostSupportsHiDpi
          ? explicitHiDpi
          : null
        : hiDpiOverride !== undefined && hiDpiOverride !== null
        ? hostSupportsHiDpi
          ? hiDpiOverride
          : null
        : hostSupportsHiDpi
        ? selectedMode?.has_hi_dpi === false && selectedMode?.has_lo_dpi !== false
          ? false
          : selectedMode?.has_hi_dpi === true && selectedMode?.has_lo_dpi === false
          ? true
          : effectiveHiDpiEnabled
          ? true
          : null
        : null;
    if (onRequestDisplayResolution) {
      const orig = matchedModes?.original ?? activeTarget.resolution;
      setOpenMenu("none");
      onRequestDisplayResolution(
        rawVal === "restore"
          ? {
              kind: "restore",
              width: 0,
              height: 0,
              hiDpi: null,
              displayLabel: t("stage.proHostDisplayResRestore", { w: orig[0], h: orig[1] }),
            }
          : {
              kind: "fixed",
              width: reqW,
              height: reqH,
              hiDpi: reqHiDpi,
              displayLabel: `${reqW}×${reqH}${reqHiDpi ? " (HiDPI)" : ""}`,
            }
      );
      return;
    }
    if (fitWindowResolution) {
      onChangeFitWindowResolution?.(false);
    }
    const reqWinScale =
      !isMacTarget && savedSystemScale?.applyOnConnect
        ? savedSystemScale.scalePercent
        : !isMacTarget && currentSystemScale != null
        ? currentSystemScale
        : null;
    const reqEffHiDpi = reqWinScale != null ? reqWinScale > 100 : reqHiDpi;
    setSwitchingDisplayRes(true);
    void remoteApi
      .setRemoteDisplayResolution(
        activeHost.host_id,
        activeTarget.id,
        reqW,
        reqH,
        reqEffHiDpi,
        false,
        reqWinScale
      )
      .then((detail) =>
        remoteApi
          .listRemoteDisplayModes(activeHost.host_id, activeTarget.id)
          .catch(() => null)
          .then((fresh) => ({ detail, fresh }))
      )
      .then(({ detail, fresh }) => {
        if (fresh) setDisplayModesInfo(fresh);
        const applied =
          fresh?.current ?? (reqW > 0 && reqH > 0 ? [reqW, reqH] : activeTarget.resolution);
        const actualHiDpi =
          fresh?.current_hi_dpi !== undefined
            ? Boolean(fresh.current_hi_dpi)
            : typeof detail === "string" && detail.includes("(HiDPI)");
        onDisplayResolutionApplied?.();
        onSyncAppliedDisplayState?.({
          width: applied[0],
          height: applied[1],
          hiDpi: actualHiDpi,
          supportsHiDpi: fresh?.supports_hi_dpi,
        });
        onShowToast?.(
          rawVal === "restore"
            ? t("stage.proHostDisplayResRestoredToast", {
                res: `${applied[0]}×${applied[1]}`,
              })
            : t("stage.proHostDisplayResAppliedToast", {
                res: `${applied[0]}×${applied[1]}`,
              })
        );
        void remoteApi
          .refreshHostTargets(activeHost.host_id)
          .then(() => onRefreshHosts?.())
          .catch(() => {});
      })
      .catch(() => {
        // Fallback for older hosts: lock stream spatial ceiling to match requested resolution
        onDisplayResolutionApplied?.();
        const shortEdge = reqW > 0 && reqH > 0 ? Math.min(reqW, reqH) : null;
        void remoteApi
          .setRemoteStreamQuality(
            activeHost.host_id,
            activeTarget.id,
            shortEdge ? "ultra" : "auto",
            targetFps,
            shortEdge,
            customBitrateMbps != null ? Math.round(customBitrateMbps * 1000) : null,
            fpsAuto,
            preferYuv444,
            dataSaver,
            preferredCodec
          )
          .catch(() => {});
      })
      .finally(() => setSwitchingDisplayRes(false));
  };

  const clearHoverTimers = () => {
    if (hoverDwellTimerRef.current) {
      window.clearTimeout(hoverDwellTimerRef.current);
      hoverDwellTimerRef.current = 0;
    }
    if (hoverLeaveTimerRef.current) {
      window.clearTimeout(hoverLeaveTimerRef.current);
      hoverLeaveTimerRef.current = 0;
    }
    manualExpandGraceUntilRef.current = 0;
  };

  const notifyStageHud = (msg: string, durationMs = 2200) => {
    if (onShowStageHudToast) {
      onShowStageHudToast(msg, durationMs);
    } else {
      onShowToast?.(msg);
    }
  };

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onSync = (ev: Event) => {
      const detail = (ev as CustomEvent<StageShortcutPreferences>).detail;
      setStagePrefs(detail ?? loadStageShortcutPreferences());
    };
    const onStorage = () => {
      setStagePrefs(loadStageShortcutPreferences());
    };
    const onResize = () => {
      setViewportSize({
        w: window.innerWidth || 1200,
        h: window.innerHeight || 760,
      });
    };
    window.addEventListener(STAGE_PREFS_SYNC_EVENT, onSync);
    window.addEventListener("storage", onStorage);
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener(STAGE_PREFS_SYNC_EVENT, onSync);
      window.removeEventListener("storage", onStorage);
      window.removeEventListener("resize", onResize);
      if (hoverDwellTimerRef.current) window.clearTimeout(hoverDwellTimerRef.current);
      if (hoverLeaveTimerRef.current) window.clearTimeout(hoverLeaveTimerRef.current);
    };
  }, [isFullscreen]);

  useEffect(() => {
    if (stagePrefs.stageTopBarMode === "locked_hidden") {
      setHoverTopOverlay(false);
      setOpenMenu("none");
    }
  }, [stagePrefs.stageTopBarMode]);

  const [macNotchGeo, setMacNotchGeo] = useState<{
    topInsetPx: number;
    notchLeftPx: number;
    notchRightPx: number;
  }>({ topInsetPx: 0, notchLeftPx: 0, notchRightPx: 0 });

  useEffect(() => {
    const empty = { topInsetPx: 0, notchLeftPx: 0, notchRightPx: 0 };
    if (!isFullscreen || !isLocalMacClient() || isWebControllerRuntime()) {
      setMacNotchGeo(empty);
      return;
    }
    let cancelled = false;
    const syncNotch = () => {
      void remoteApi
        .getWindowNotchGeometry()
        .then((geo) => {
          if (cancelled) return;
          setMacNotchGeo({
            topInsetPx: geo.top_inset_px,
            notchLeftPx: geo.notch_left_px,
            notchRightPx: geo.notch_right_px,
          });
        })
        .catch(() => {
          if (!cancelled) setMacNotchGeo(empty);
        });
    };
    syncNotch();
    const settleTimer = window.setTimeout(syncNotch, 120);
    window.addEventListener("resize", syncNotch);
    window.addEventListener("focus", syncNotch);
    return () => {
      cancelled = true;
      window.clearTimeout(settleTimer);
      window.removeEventListener("resize", syncNotch);
      window.removeEventListener("focus", syncNotch);
    };
  }, [isFullscreen]);

  useEffect(() => {
    if (relativeMouseLocked) {
      clearHoverTimers();
      setOpenMenu("none");
      setHoverTopOverlay(false);
      setFloatingBallExpanded(false);
    }
  }, [relativeMouseLocked]);

  const topBarMode = stagePrefs.stageTopBarMode;
  const isLockedHidden = topBarMode === "locked_hidden";
  const isEffectivelyPinned = isDesktopTopBarEffectivelyPinned(topBarMode, isFullscreen);
  const isOverlayMode = !isEffectivelyPinned;
  const floatingBallEnabled = stagePrefs.stageFloatingBallEnabled;

  useEffect(() => {
    if (openMenu === "none" && (!isOverlayMode || !hoverTopOverlay)) return;
    const onPointerDown = (ev: PointerEvent) => {
      const target = ev.target as Node | null;
      if (!target) return;
      const shouldDismiss = shouldDismissStageOverlayOnPointerDown({
        insideBar: Boolean(rootRef.current?.contains(target)),
        insidePullTab: Boolean(pullTabRef.current?.contains(target)),
        insideFb: Boolean(fbAnchorRef.current?.contains(target)),
        insideSelectMenu: target instanceof Element && Boolean(target.closest(".kr-select-menu")),
        insideRadixPortal: target instanceof Element && Boolean(target.closest(RADIX_PORTAL_SELECTOR)),
        hasOpenNestedPortal: Boolean(document.querySelector(OPEN_NESTED_PORTAL_SELECTOR)),
      });
      if (shouldDismiss) {
        if (openMenu !== "none") {
          setOpenMenu("none");
        }
        if (isOverlayMode) {
          manualExpandGraceUntilRef.current = 0;
          setHoverTopOverlay(false);
        }
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape" && !relativeMouseLocked && openMenu !== "none") {
        if (document.querySelector(OPEN_NESTED_PORTAL_SELECTOR)) {
          return;
        }
        setOpenMenu("none");
      }
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [openMenu, isOverlayMode, hoverTopOverlay, relativeMouseLocked]);

  useEffect(() => {
    if (!singleWindowMode || isDedicatedSlotWindow || openMenu !== "switcher") {
      return;
    }
    let cancelled = false;
    void remoteApi
      .listOpenStageWindows()
      .then((list) => {
        if (!cancelled) {
          setOpenStageWindows(Array.isArray(list) ? list : []);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setOpenStageWindows([]);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [openMenu, singleWindowMode, isDedicatedSlotWindow, stageHostTabs]);

  useEffect(() => {
    if (!tabDragUi) return;
    const onDragKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        tabDragRef.current.active = false;
        tabDragRef.current.dragging = false;
        setTabDragUi(null);
        void onCancelStageTabDrag?.();
      }
    };
    window.addEventListener("keydown", onDragKeyDown, true);
    return () => {
      window.removeEventListener("keydown", onDragKeyDown, true);
    };
  }, [tabDragUi, onCancelStageTabDrag]);

  const useHostTabMode = Boolean(
    singleWindowMode && !isDedicatedSlotWindow && stageHostTabs.length >= 1
  );
  const currentWindowLabel = stageWindowLabel || getCurrentWindowLabel();
  const otherStageWindows = openStageWindows.filter(
    (w) => w.windowLabel && w.windowLabel !== currentWindowLabel
  );
  const safeHostTabActiveIndex =
    stageHostTabs.length > 0
      ? Math.max(0, Math.min(stageHostTabs.length - 1, stageHostActiveIndex))
      : 0;

  const tabs: Array<{ host: ConnectedHostView; target: RemoteTargetSummary }> = (() => {
    if (!activeHost) return [];
    if (activeHost.targets.length > 0) {
      const mapped = activeHost.targets.map((target) => ({ host: activeHost, target }));
      if (activeTarget && !activeHost.targets.some((tg) => tg.id === activeTarget.id)) {
        return [...mapped, { host: activeHost, target: activeTarget }];
      }
      return mapped;
    }
    if (activeTarget) return [{ host: activeHost, target: activeTarget }];
    return [];
  })();

  const controllerLabel = account?.signed_in
    ? account.display_name || account.email?.split("@")[0] || "KuKu"
    : "KuKu";

  const effRtt = liveRttMs > 0 ? Math.round(liveRttMs) : activeHost?.rtt_ms || 0;
  const rttSamples = rttHistoryRef.current;
  const avgRtt =
    rttSamples.length > 0
      ? Math.round(rttSamples.reduce((acc, v) => acc + v, 0) / rttSamples.length)
      : effRtt;
  const maxRtt = rttSamples.reduce((m, v) => (v > m ? v : m), effRtt);
  // Decoupled link health indicator: artificial auto-equilibrium tiers on a healthy relay no longer force red bars.
  const stabilizedSignal = stabilizeSignalBars({
    state: signalBarsStabilityRef.current,
    input: {
      connected: Boolean(activeHost?.connected),
      streamStale,
      effRttMs: effRtt,
      autoEquilibriumTier,
      sessionState: pipelineDiag?.sessionState,
    },
    nowMs: typeof performance !== "undefined" ? performance.now() : Date.now(),
    sessionKey: activeHost?.host_id ?? "",
  });
  signalBarsStabilityRef.current = stabilizedSignal.nextState;
  const signalBars = stabilizedSignal.bars;
  const signalColor =
    signalBars === 1 ? "#E63E2A" : signalBars === 2 ? "#D97706" : "#33DD36";

  const speedBytesKB = liveSpeedKbps / 8;
  const liveSpeedText =
    speedBytesKB < 0.5
      ? t("stage.idleZeroSpeed")
      : speedBytesKB >= 1024
      ? `${(speedBytesKB / 1024).toFixed(2)} MB/s`
      : `${Math.max(1, Math.round(speedBytesKB))} KB/s`;

  const overlayBarVisible =
    !isOverlayMode ||
    hoverTopOverlay ||
    openMenu !== "none" ||
    Boolean(toolbarForceRevealed);

  const notchAvoidBand =
    isFullscreen &&
    macNotchGeo.topInsetPx > 0 &&
    macNotchGeo.notchRightPx > macNotchGeo.notchLeftPx
      ? {
          leftPx: macNotchGeo.notchLeftPx,
          rightPx: macNotchGeo.notchRightPx,
          marginPx: 12,
        }
      : null;

  const effectivePullTabRatio = dragPullRatio ?? stagePrefs.stageTopBarPullTabRatio;
  const pullTabLeftPx = clampDesktopPullTabLeftPx({
    ratio: effectivePullTabRatio,
    viewportWidth: viewportSize.w,
    pillWidth: 64,
    macTrafficLightInset,
    hasRightAndroidDockRail: !isDesktopTarget,
    notchAvoidBand,
  });

  const clampedFb = clampFloatingBallPosition({
    rightPx: fbPos.right,
    topPx: fbPos.top,
    viewportWidth: viewportSize.w,
    viewportHeight: viewportSize.h,
    hasRightAndroidDockRail: !isDesktopTarget,
  });

  const handleToggleTopBarPin = () => {
    const nextMode = computeNextPinToggleTopBarMode(topBarMode, isFullscreen);
    clearHoverTimers();
    setHoverTopOverlay(false);
    setOpenMenu("none");
    const saved = saveStageShortcutPreferences({ stageTopBarMode: nextMode });
    setStagePrefs(saved);
  };

  const handleSelectTopBarMode = (nextMode: StageTopBarMode) => {
    clearHoverTimers();
    if (nextMode === "locked_hidden") {
      setHoverTopOverlay(false);
      setOpenMenu("none");
      const { patch } = computeToggleLockHideTopBarPatch(stagePrefs, true);
      const saved = saveStageShortcutPreferences(patch);
      setStagePrefs(saved);
      notifyStageHud(t("stage.topBarLockedToast"), 2400);
      return;
    }
    const wasLocked = topBarMode === "locked_hidden";
    const nextPinned = isDesktopTopBarEffectivelyPinned(nextMode, isFullscreen);
    if (!nextPinned) {
      setHoverTopOverlay(false);
      setOpenMenu("none");
    }
    const saved = saveStageShortcutPreferences({ stageTopBarMode: nextMode });
    setStagePrefs(saved);
    if (wasLocked) {
      notifyStageHud(t("stage.topBarRestoredToast"), 1500);
    }
  };

  const handleToggleTopBarLockHide = () => {
    clearHoverTimers();
    const { patch, locked } = computeToggleLockHideTopBarPatch(stagePrefs, true);
    setOpenMenu("none");
    const saved = saveStageShortcutPreferences(patch);
    setStagePrefs(saved);
    if (locked) {
      setHoverTopOverlay(false);
      notifyStageHud(t("stage.topBarLockedToast"), 2400);
    } else {
      const restoredPinned = isDesktopTopBarEffectivelyPinned(saved.stageTopBarMode, isFullscreen);
      setHoverTopOverlay(!restoredPinned);
      notifyStageHud(t("stage.topBarRestoredToast"), 1500);
    }
  };

  const handleToggleFloatingBall = () => {
    const next = !floatingBallEnabled;
    if (!next && isLockedHidden) {
      notifyStageHud(t("proHome.fbLockedHint"), 2400);
      return;
    }
    const saved = saveStageShortcutPreferences({ stageFloatingBallEnabled: next });
    setStagePrefs(saved);
    if (!next) {
      setFloatingBallExpanded(false);
      notifyStageHud(t("proHome.fbHiddenToast"), 2200);
    }
  };

  const applyPreset = (preset: StreamQualityPreset) => {
    if (onApplyStreamQuality) {
      onApplyStreamQuality(preset, customBitrateMbps);
    } else {
      onChangeQualityPreset?.(preset);
    }
  };

  const yuv444StatusBadge = preferYuv444
    ? dataSaver
      ? t("stage.yuv444PausedByDataSaverBadge")
      : liveYuv444
      ? t("stage.yuv444ActiveBadge")
      : t("stage.yuv444FallbackBadge")
    : null;

  const baseQualityBadgeLabel =
    qualityPreset === "original"
      ? t("stage.proQualityOriginalShort")
      : qualityPreset === "p4k" || qualityPreset === "ultra"
      ? "4K"
      : qualityPreset === "p3k"
      ? "3K"
      : qualityPreset === "p2k"
      ? "2K"
      : qualityPreset === "p15k"
      ? "1.5K"
      : qualityPreset === "p1080" || qualityPreset === "balanced"
      ? "1080P"
      : qualityPreset === "p720" ||
        qualityPreset === "smooth" ||
        qualityPreset === "low" ||
        qualityPreset === "ultra_low"
      ? "720P"
      : t("stage.proQualityAutoShort");

  const qualityBadgeLabel = dataSaver
    ? `${baseQualityBadgeLabel} · ${t("stage.dataSaverShortBadge")}`
    : baseQualityBadgeLabel;

  const isWebRuntime = isWebControllerRuntime();
  const hostMonitors = activeHost?.targets ?? [];
  const individualHostMonitors = hostMonitors.filter((m) => !isAllDisplaysTarget(m));
  const cycleMonitors =
    individualHostMonitors.length > 0 ? individualHostMonitors : hostMonitors;
  const canOpenMultiDisplayWindows =
    !isWebRuntime && isDesktopTarget && Boolean(activeHost) && individualHostMonitors.length >= 2;
  const activeCycleIndex = activeTarget
    ? cycleMonitors.findIndex((m) => m.id === activeTarget.id)
    : -1;

  const handleOpenDisplayInDedicatedWindow = (
    host: ConnectedHostView,
    target: RemoteTargetSummary
  ) => {
    const targetLabel = formatDisplayShortName(t, target);
    void remoteApi
      .openVmRemoteWindow(
        host.host_id,
        target.id,
        `${host.host_name} · ${targetLabel}`,
        undefined,
        undefined,
        true,
        false
      )
      .catch((err) => onShowToast?.(localizeRemoteError(err, t)));
  };

  const handleOpenAllDisplaysInSeparateWindows = () => {
    if (!activeHost || individualHostMonitors.length < 2) return;
    setOpenMenu("none");
    const primaryInCurrentWindow =
      activeTarget && !isAllDisplaysTarget(activeTarget)
        ? activeTarget
        : individualHostMonitors[0];
    if (primaryInCurrentWindow && activeTarget?.id !== primaryInCurrentWindow.id) {
      onSelectTarget(activeHost, primaryInCurrentWindow);
    }
    for (const disp of individualHostMonitors) {
      if (primaryInCurrentWindow && disp.id === primaryInCurrentWindow.id) continue;
      handleOpenDisplayInDedicatedWindow(activeHost, disp);
    }
  };

  const handleCycleMonitor = () => {
    if (!activeHost || cycleMonitors.length <= 1) return;
    const nextIdx = activeCycleIndex >= 0 ? (activeCycleIndex + 1) % cycleMonitors.length : 0;
    const next = cycleMonitors[nextIdx];
    if (next) {
      onSelectTarget(activeHost, next);
    }
  };

  const handleCreateVirtualDisplay = (w: number, h: number, hz: number, hiDpi = virtualDispHiDpi) => {
    if (!activeHost || virtualDispBusy) return;
    const beforeIds = new Set(activeHost.targets.map((tg) => tg.id));
    const savedVirtScale =
      getSavedDisplaySystemScale(activeHost.host_id, "", true)?.scalePercent ?? null;
    const effHiDpi = savedVirtScale != null ? savedVirtScale > 100 : hiDpi;
    setVirtualDispBusy(true);
    void remoteApi
      .createRemoteVirtualDisplay(
        activeHost.host_id,
        w,
        h,
        hz,
        effHiDpi,
        null,
        savedVirtScale
      )
      .then(async (updatedTargets) => {
        await onRefreshHosts?.();
        const newest =
          updatedTargets.find((tg) => !beforeIds.has(tg.id) && tg.capabilities.desktop?.is_virtual) ??
          [...updatedTargets].reverse().find((tg) => tg.capabilities.desktop?.is_virtual) ??
          updatedTargets[updatedTargets.length - 1];
        if (newest) {
          onTrackVirtualDisplay?.(activeHost.host_id, newest.id);
          onSelectTarget({ ...activeHost, targets: updatedTargets }, newest);
        }
        onShowToast?.(t("stage.virtualDisplayCreatedToast", { w, h, hz }));
      })
      .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
      .finally(() => setVirtualDispBusy(false));
  };

  const handleRemoveVirtualDisplay = (targetId: string) => {
    if (!activeHost || virtualDispBusy) return;
    setVirtualDispBusy(true);
    void remoteApi
      .removeRemoteVirtualDisplay(activeHost.host_id, targetId)
      .then(async (updatedTargets) => {
        onUntrackVirtualDisplay?.(activeHost.host_id, targetId);
        await onRefreshHosts?.();
        if (activeTarget?.id === targetId && updatedTargets[0]) {
          onSelectTarget({ ...activeHost, targets: updatedTargets }, updatedTargets[0]);
        }
        onShowToast?.(t("stage.virtualDisplayRemovedToast"));
      })
      .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
      .finally(() => setVirtualDispBusy(false));
  };

  useEffect(() => {
    if (!activeHost || cycleMonitors.length <= 1) return;
    const onShortcut = (ev: KeyboardEvent) => {
      if (ev.defaultPrevented) return;
      if (
        ev.ctrlKey &&
        ev.altKey &&
        !ev.metaKey &&
        !ev.shiftKey &&
        (ev.code === "KeyM" || ev.key === "m" || ev.key === "M")
      ) {
        ev.preventDefault();
        const nextIdx =
          activeCycleIndex >= 0 ? (activeCycleIndex + 1) % cycleMonitors.length : 0;
        const next = cycleMonitors[nextIdx];
        if (next) onSelectTarget(activeHost, next);
      }
    };
    window.addEventListener("keydown", onShortcut);
    return () => window.removeEventListener("keydown", onShortcut);
  }, [activeHost, cycleMonitors, activeCycleIndex, onSelectTarget]);

  const transportBadge = activeHost ? resolveTransportBadge(t, activeHost, udpFastActive) : null;
  const activeTabCount = useHostTabMode ? stageHostTabs.length : tabs.length;
  const barLayout = resolveDesktopStageBarLayout(
    viewportSize.w,
    activeTabCount,
    macTrafficLightInset > 20
  );
  const isCompactBar = barLayout.isCompact;
  const targetResW = activeTarget?.resolution?.[0] || 0;
  const targetResH = activeTarget?.resolution?.[1] || 0;
  const streamResW = streamStats.w || 0;
  const streamResH = streamStats.h || 0;
  const liveResW = targetResW && targetResH ? targetResW : streamResW;
  const liveResH = targetResW && targetResH ? targetResH : streamResH;
  const hasScaledStreamRes =
    streamResW > 0 &&
    streamResH > 0 &&
    targetResW > 0 &&
    targetResH > 0 &&
    (streamResW !== targetResW || streamResH !== targetResH);
  const liveFpsVal = streamStale ? 0 : streamStats.fps;

  const blurToolbarButtonOnMouseClick = (e: React.MouseEvent<HTMLElement>) => {
    if (e.detail > 0) {
      const btn = (e.target as HTMLElement | null)?.closest("button");
      if (btn instanceof HTMLElement) {
        btn.blur();
      }
    }
  };

  return (
    <>
      {!isFullscreen && isOverlayMode && !overlayBarVisible && !relativeMouseLocked && (
        <div
          className="kr-pro-window-drag-strip"
          data-tauri-drag-region
        />
      )}
      {isOverlayMode && !isLockedHidden && !relativeMouseLocked && !overlayBarVisible && (
        <Button variant="ghost" size="xs"
          ref={pullTabRef}
          type="button"
          className={`kr-pro-topbar-pull-tab${isDraggingPullTab ? " is-dragging" : ""}`}
          style={{ left: pullTabLeftPx }}
          title={t("stage.topBarPullTabHint")}
          aria-label={t("stage.topBarPullTabHint")}
          onPointerEnter={(e) => {
            if (e.pointerType !== "mouse" || pullDragRef.current.active) return;
            if (hoverDwellTimerRef.current) {
              window.clearTimeout(hoverDwellTimerRef.current);
            }
            hoverDwellTimerRef.current = window.setTimeout(() => {
              hoverDwellTimerRef.current = 0;
              if (!pullDragRef.current.active) {
                setHoverTopOverlay(true);
              }
            }, 850);
          }}
          onPointerLeave={() => {
            if (hoverDwellTimerRef.current) {
              window.clearTimeout(hoverDwellTimerRef.current);
              hoverDwellTimerRef.current = 0;
            }
          }}
          onPointerDown={(e) => {
            e.stopPropagation();
            if (hoverDwellTimerRef.current) {
              window.clearTimeout(hoverDwellTimerRef.current);
              hoverDwellTimerRef.current = 0;
            }
            capturePointerSafe(e.currentTarget, e.pointerId);
            pullDragRef.current = {
              active: true,
              moved: false,
              pointerId: e.pointerId,
              startX: e.clientX,
              startLeftPx: pullTabLeftPx,
            };
          }}
          onPointerMove={(e) => {
            const g = pullDragRef.current;
            if (!g.active || g.pointerId !== e.pointerId) return;
            const dx = e.clientX - g.startX;
            if (!g.moved && Math.abs(dx) > 4) {
              g.moved = true;
              setIsDraggingPullTab(true);
              if (hoverDwellTimerRef.current) {
                window.clearTimeout(hoverDwellTimerRef.current);
                hoverDwellTimerRef.current = 0;
              }
            }
            if (!g.moved) return;
            const vw = Math.max(240, window.innerWidth || viewportSize.w);
            const nextLeft = clampDesktopPullTabLeftPx({
              ratio: (g.startLeftPx + 32 + dx) / vw,
              viewportWidth: vw,
              pillWidth: 64,
              macTrafficLightInset,
              hasRightAndroidDockRail: !isDesktopTarget,
              notchAvoidBand,
            });
            setDragPullRatio(clampNormalizedRatio((nextLeft + 32) / vw, 0.06, 0.94, 0.5));
          }}
          onPointerUp={(e) => {
            const g = pullDragRef.current;
            if (!g.active || g.pointerId !== e.pointerId) return;
            g.active = false;
            setIsDraggingPullTab(false);
            if (g.moved) {
              const finalRatio = dragPullRatio ?? stagePrefs.stageTopBarPullTabRatio;
              setDragPullRatio(null);
              const saved = saveStageShortcutPreferences({ stageTopBarPullTabRatio: finalRatio });
              setStagePrefs(saved);
            } else {
              clearHoverTimers();
              manualExpandGraceUntilRef.current = Date.now() + 1800;
              setHoverTopOverlay(true);
            }
          }}
          onPointerCancel={() => {
            pullDragRef.current.active = false;
            setIsDraggingPullTab(false);
            setDragPullRatio(null);
          }}
        >
          <span
            style={{
              width: 5,
              height: 5,
              borderRadius: 999,
              background: signalColor,
              flexShrink: 0,
            }}
          />
          <span className="kr-pro-topbar-pull-grip" />
          <svg
            width="9"
            height="9"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2.4"
            strokeLinecap="round"
            strokeLinejoin="round"
            style={{ flexShrink: 0, opacity: 0.8 }}
          >
            <polyline points="6 9 12 15 18 9" />
          </svg>
        </Button>
      )}

      <div
        ref={rootRef}
        className={`kr-pro-stage-bar-wrap${isFullscreen ? " is-fullscreen" : ""}${
          isEffectivelyPinned ? " is-pinned" : " is-floating-overlay"
        }${overlayBarVisible ? " is-visible" : ""}${
          isFullscreen && macNotchGeo.topInsetPx > 0 ? " has-mac-notch" : ""
        }`}
        style={
          relativeMouseLocked || (isFullscreen && macNotchGeo.topInsetPx > 0)
            ? {
                ...(relativeMouseLocked ? { pointerEvents: "none", cursor: "none" } : {}),
                ...(isFullscreen && macNotchGeo.topInsetPx > 0
                  ? { paddingTop: Math.ceil(macNotchGeo.topInsetPx) }
                  : {}),
              }
            : undefined
        }
        onClickCapture={blurToolbarButtonOnMouseClick}
        onMouseEnter={() => {
          if (hoverLeaveTimerRef.current) {
            window.clearTimeout(hoverLeaveTimerRef.current);
            hoverLeaveTimerRef.current = 0;
          }
          if (isOverlayMode && !isLockedHidden && !relativeMouseLocked && overlayBarVisible) {
            setHoverTopOverlay(true);
          }
        }}
        onMouseLeave={() => {
          if (isOverlayMode && openMenu === "none") {
            if (hoverLeaveTimerRef.current) {
              window.clearTimeout(hoverLeaveTimerRef.current);
            }
            const leaveDelayMs = Math.max(
              OVERLAY_BAR_MOUSE_LEAVE_DELAY_MS,
              manualExpandGraceUntilRef.current - Date.now()
            );
            hoverLeaveTimerRef.current = window.setTimeout(() => {
              hoverLeaveTimerRef.current = 0;
              if (document.querySelector(OPEN_NESTED_PORTAL_SELECTOR)) {
                return;
              }
              manualExpandGraceUntilRef.current = 0;
              setHoverTopOverlay(false);
            }, leaveDelayMs);
          }
        }}
      >
        <header
          className={`kr-pro-topbar ku-stage-toolbar is-tier-${barLayout.tier}${isCompactBar ? " is-compact" : ""}`}
          onKeyDown={containPanelNavigation} onKeyUp={containPanelNavigation}
          style={{ paddingLeft: macTrafficLightInset }}
          data-tauri-drag-region={relativeMouseLocked ? undefined : true}
        >
          {/* Left: Controller / Back badge + Browser-style Display Tabs + `+` + Signal & Timer */}
          <div
            className="kr-pro-topbar-left"
            data-tauri-drag-region={relativeMouseLocked ? undefined : true}
          >
            <Button variant="ghost" size="xs"
              type="button"
              className={`kr-pro-user-chip${
                singleWindowMode && !separateStageWindow && mainWindowVisible
                  ? " is-console-open"
                  : ""
              }`}
              title={
                singleWindowMode && !separateStageWindow
                  ? mainWindowVisible
                    ? t("stage.proHideMainConsoleTitle")
                    : t("stage.proToggleMainConsoleTitle")
                  : t("stage.proBackToDevicesTitle")
              }
              aria-pressed={
                singleWindowMode && !separateStageWindow ? mainWindowVisible : undefined
              }
              onClick={onBackToDevices}
            >
              {!singleWindowMode && (
                <svg
                  width="13"
                  height="13"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2.2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <polyline points="15 18 9 12 15 6" />
                </svg>
              )}
              {singleWindowMode && !separateStageWindow && (
                <svg
                  width="13"
                  height="13"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                  aria-hidden="true"
                >
                  <rect x="3" y="4" width="18" height="16" rx="2.5" />
                  <line x1="9" y1="4" x2="9" y2="20" />
                </svg>
              )}
              <span className="kr-pro-user-chip-text">{controllerLabel}</span>
              <span className="kr-pro-brand-dot" aria-hidden="true">
                <svg width="11" height="11" viewBox="0 0 24 24" fill="currentColor">
                  <path d="M13 2L4 14h6l-1 8 9-12h-6l1-8z" />
                </svg>
              </span>
            </Button>

            {/* Browser-style Display Tabs / Chrome-style Multi-Host Tabs */}
            <div
              ref={tabsTrackRef}
              className="kr-pro-tabs-track"
              role="tablist"
              onPointerDown={(e) => e.stopPropagation()}
              onMouseDown={(e) => e.stopPropagation()}
            >
              {useHostTabMode
                ? stageHostTabs.map((entry, idx) => {
                    const matchedHost =
                      hosts.find((h) => h.host_id === entry.hostId) ??
                      (activeHost?.host_id === entry.hostId ? activeHost : null);
                    const matchedTarget =
                      matchedHost?.targets.find((tg) => tg.id === entry.targetId) ??
                      (activeHost?.host_id === entry.hostId && activeTarget?.id === entry.targetId
                        ? activeTarget
                        : null) ??
                      matchedHost?.targets[0] ??
                      null;
                    const isSelected = idx === safeHostTabActiveIndex;
                    const tabDesktop = isDesktopHostOrTarget(matchedHost, matchedTarget);
                    const hostName =
                      matchedHost?.host_name?.trim() ||
                      entry.title.split(" · ")[0]?.trim() ||
                      entry.hostId;
                    const hasSiblingSameHostTab =
                      stageHostTabs.filter((tb) => tb.hostId === entry.hostId).length > 1;
                    const showDisplayBadge = Boolean(
                      matchedHost &&
                        (matchedHost.targets.length > 1 || hasSiblingSameHostTab) &&
                        matchedTarget
                    );
                    const displayBadge =
                      showDisplayBadge && matchedTarget
                        ? formatDisplayShortName(t, matchedTarget)
                        : "";
                    const fullTabTitle = displayBadge ? `${hostName} (${displayBadge})` : hostName;
                    const statusTone: "green" | "amber" | "red" = matchedHost?.connected
                      ? isSelected && streamStale
                        ? "amber"
                        : "green"
                      : matchedHost && !matchedHost.connected
                      ? "red"
                      : "amber";
                    const showDetachBtn = stageHostTabs.length > 1;
                    const isDraggedTab = Boolean(tabDragUi && tabDragUi.fromIndex === idx);
                    const isDropBefore = Boolean(
                      tabDragUi &&
                        !tabDragUi.tornOut &&
                        tabDragUi.insertIndex !== tabDragUi.fromIndex &&
                        tabDragUi.insertIndex < tabDragUi.fromIndex &&
                        tabDragUi.insertIndex === idx
                    );
                    const isDropAfter = Boolean(
                      tabDragUi &&
                        !tabDragUi.tornOut &&
                        tabDragUi.insertIndex !== tabDragUi.fromIndex &&
                        tabDragUi.insertIndex > tabDragUi.fromIndex &&
                        tabDragUi.insertIndex === idx
                    );
                    return (
                      <div
                        key={`${entry.hostId}::${entry.targetId || idx}`}
                        data-stage-tab-idx={idx}
                        role="tab"
                        aria-selected={isSelected}
                        title={fullTabTitle}
                        className={`kr-pro-tab kr-pro-host-tab${isSelected ? " active" : ""}${
                          isDraggedTab ? " is-dragging" : ""
                        }${isDropBefore ? " is-drop-before" : ""}${
                          isDropAfter ? " is-drop-after" : ""
                        }`}
                        onMouseDown={(e) => e.stopPropagation()}
                        onPointerDown={(e) => {
                          e.stopPropagation();
                          if (e.pointerType === "mouse" && e.button !== 0) return;
                          const targetEl = e.target as HTMLElement | null;
                          if (targetEl?.closest(".kr-pro-tab-close, .kr-pro-tab-detach")) {
                            return;
                          }
                          e.preventDefault();
                          capturePointerSafe(e.currentTarget, e.pointerId);
                          tabDragRef.current = {
                            active: true,
                            dragging: false,
                            pointerId: e.pointerId,
                            hostId: entry.hostId,
                            targetId: entry.targetId,
                            title: fullTabTitle,
                            fromIndex: idx,
                            insertIndex: idx,
                            startX: e.clientX,
                            startY: e.clientY,
                            curX: e.clientX,
                            curY: e.clientY,
                            tornOut: false,
                            lastProbeAt: 0,
                            probeInFlight: false,
                            probeResult: null,
                            wasHoveringRemote: false,
                          };
                        }}
                        onPointerMove={(e) => {
                          const g = tabDragRef.current;
                          if (!g.active || g.pointerId !== e.pointerId) return;
                          g.curX = e.clientX;
                          g.curY = e.clientY;
                          if (!g.dragging) {
                            if (!hasCrossedDragThreshold(g.startX, g.startY, e.clientX, e.clientY)) {
                              return;
                            }
                            g.dragging = true;
                          }
                          const trackEl = tabsTrackRef.current;
                          const trackRect = trackEl?.getBoundingClientRect() ?? null;
                          const tornOut = shouldDetachDraggedTab({
                            startX: g.startX,
                            startY: g.startY,
                            curX: e.clientX,
                            curY: e.clientY,
                            trackRect,
                          });
                          g.tornOut = tornOut;
                          if (!tornOut) {
                            if (g.wasHoveringRemote) {
                              g.wasHoveringRemote = false;
                              g.probeResult = null;
                              void onCancelStageTabDrag?.();
                            }
                            const tabNodes = trackEl
                              ? Array.from(
                                  trackEl.querySelectorAll<HTMLElement>("[data-stage-tab-idx]")
                                )
                              : [];
                            const rects = tabNodes.map((node) => node.getBoundingClientRect());
                            g.insertIndex = computeReorderInsertIndex(
                              e.clientX,
                              rects,
                              g.fromIndex
                            );
                          } else {
                            g.wasHoveringRemote = true;
                            const now = performance.now();
                            if (
                              onProbeStageTabDrag &&
                              !g.probeInFlight &&
                              now - g.lastProbeAt >= 40
                            ) {
                              g.lastProbeAt = now;
                              g.probeInFlight = true;
                              void onProbeStageTabDrag(g.hostId, e.clientX, e.clientY, g.title)
                                .then((res) => {
                                  if (
                                    tabDragRef.current.active &&
                                    tabDragRef.current.pointerId === g.pointerId
                                  ) {
                                    tabDragRef.current.probeResult = res;
                                    setTabDragUi((prev) =>
                                      prev ? { ...prev, probeResult: res } : prev
                                    );
                                  }
                                })
                                .catch(() => {})
                                .finally(() => {
                                  tabDragRef.current.probeInFlight = false;
                                });
                            }
                          }
                          setTabDragUi({
                            hostId: g.hostId,
                            targetId: g.targetId,
                            title: g.title,
                            fromIndex: g.fromIndex,
                            insertIndex: g.insertIndex,
                            curX: g.curX,
                            curY: g.curY,
                            tornOut: g.tornOut,
                            probeResult: g.probeResult,
                          });
                        }}
                        onPointerUp={(e) => {
                          const g = tabDragRef.current;
                          if (!g.active || g.pointerId !== e.pointerId) return;
                          g.active = false;
                          const wasDragging = g.dragging;
                          const wasTornOut = g.tornOut;
                          const fromIdx = g.fromIndex;
                          const insertIdx = g.insertIndex;
                          const hostId = g.hostId;
                          const targetId = g.targetId;
                          g.dragging = false;
                          setTabDragUi(null);
                          try {
                            e.currentTarget.releasePointerCapture(e.pointerId);
                          } catch {
                            // ignore
                          }
                          if (!wasDragging) {
                            onSelectHostTab?.(entry);
                            return;
                          }
                          if (!wasTornOut) {
                            if (g.wasHoveringRemote) {
                              void onCancelStageTabDrag?.();
                            }
                            if (insertIdx !== fromIdx) {
                              onReorderHostTab?.(fromIdx, insertIdx);
                            }
                          } else {
                            void onCompleteStageTabDrop?.(
                              hostId,
                              targetId,
                              e.clientX,
                              e.clientY,
                              stageHostTabs.length > 1
                            );
                          }
                        }}
                        onPointerCancel={() => {
                          const g = tabDragRef.current;
                          if (!g.active) return;
                          g.active = false;
                          g.dragging = false;
                          setTabDragUi(null);
                          void onCancelStageTabDrag?.();
                        }}
                      >
                        <Button
                          variant="ghost"
                          size="xs"
                          type="button"
                          className="kr-pro-tab-main"
                          onClick={(e) => {
                            if (e.detail === 0) {
                              onSelectHostTab?.(entry);
                            }
                          }}
                        >
                          <span
                            className={`kr-pro-tab-status-dot ${statusTone}`}
                            aria-hidden="true"
                          />
                          {tabDesktop ? (
                            <svg
                              width="13"
                              height="13"
                              viewBox="0 0 24 24"
                              fill="none"
                              stroke="currentColor"
                              strokeWidth="1.8"
                              strokeLinecap="round"
                              strokeLinejoin="round"
                              style={{ flexShrink: 0, opacity: 0.78 }}
                            >
                              <rect x="2.5" y="4" width="19" height="13" rx="2" />
                              <line x1="8" y1="20" x2="16" y2="20" />
                              <line x1="12" y1="17" x2="12" y2="20" />
                            </svg>
                          ) : (
                            <svg
                              width="13"
                              height="13"
                              viewBox="0 0 24 24"
                              fill="none"
                              stroke="currentColor"
                              strokeWidth="1.8"
                              strokeLinecap="round"
                              strokeLinejoin="round"
                              style={{ flexShrink: 0, opacity: 0.78 }}
                            >
                              <rect x="6" y="2.5" width="12" height="19" rx="2.2" />
                              <line x1="10" y1="18.5" x2="14" y2="18.5" />
                            </svg>
                          )}
                          <span className="kr-pro-tab-title">{hostName}</span>
                          {displayBadge && barLayout.showTabDisplayBadge && (
                            <span className="kr-pro-tab-disp-badge">{displayBadge}</span>
                          )}
                        </Button>
                        {showDetachBtn && (
                          <Button
                            variant="ghost"
                            size="icon-xs"
                            type="button"
                            className="kr-pro-tab-close kr-pro-tab-detach"
                            title={t("stage.detachTabToWindowTitle")}
                            aria-label={t("stage.detachTabToWindowTitle")}
                            onPointerDown={(e) => e.stopPropagation()}
                            onMouseDown={(e) => e.stopPropagation()}
                            onClick={(e) => {
                              e.stopPropagation();
                              onDetachHostTab?.(entry);
                            }}
                          >
                            <span style={{ fontSize: 10.5, lineHeight: 1, fontWeight: 700 }}>↗</span>
                          </Button>
                        )}
                        <Button
                          variant="ghost"
                          size="icon-xs"
                          type="button"
                          className="kr-pro-tab-close"
                          title={t("stage.proCloseTabTitle")}
                          aria-label={t("stage.proCloseTabTitle")}
                          onPointerDown={(e) => e.stopPropagation()}
                          onMouseDown={(e) => e.stopPropagation()}
                          onClick={(e) => {
                            e.stopPropagation();
                            onCloseHostTab?.(entry);
                          }}
                        >
                          <svg
                            width="11"
                            height="11"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2.2"
                            strokeLinecap="round"
                          >
                            <line x1="6" y1="6" x2="18" y2="18" />
                            <line x1="18" y1="6" x2="6" y2="18" />
                          </svg>
                        </Button>
                      </div>
                    );
                  })
                : tabs.map(({ host, target }) => {
                const isSelected =
                  activeHost?.host_id === host.host_id && activeTarget?.id === target.id;
                const tabDesktop = Boolean(
                  target.capabilities.desktop ||
                    target.capabilities.node_kind === "windows_desktop" ||
                    target.capabilities.node_kind === "mac_os_desktop" ||
                    target.capabilities.node_kind === "linux_desktop"
                );
                const isVirtualDisplay = Boolean(target.capabilities.desktop?.is_virtual);
                const isRemovableVirtualTab = isVirtualDisplay && tabs.length > 1;
                const isSingleSessionTab = tabs.length === 1;
                const showTabClose = isSingleSessionTab || isRemovableVirtualTab;
                const showTabPopout =
                  canOpenMultiDisplayWindows &&
                  !isSelected &&
                  activeHost?.host_id === host.host_id &&
                  !isAllDisplaysTarget(target);
                const closeTitle = isRemovableVirtualTab
                  ? t("stage.removeVirtualDisplayBtn")
                  : t("stage.proCloseTabTitle");
                return (
                  <div
                    key={`${host.host_id}:${target.id}`}
                    role="tab"
                    aria-selected={isSelected}
                    className={`kr-pro-tab${isSelected ? " active" : ""}`}
                    style={!showTabClose && !showTabPopout ? { paddingRight: 9 } : undefined}
                  >
                    <Button variant="ghost" size="xs"
                      type="button"
                      className="kr-pro-tab-main"
                      onClick={() => onSelectTarget(host, target)}
                    >
                      {tabDesktop ? (
                        <svg
                          width="13"
                          height="13"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="1.8"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          style={{ flexShrink: 0, opacity: 0.78 }}
                        >
                          <rect x="2.5" y="4" width="19" height="13" rx="2" />
                          <line x1="8" y1="20" x2="16" y2="20" />
                          <line x1="12" y1="17" x2="12" y2="20" />
                        </svg>
                      ) : (
                        <svg
                          width="13"
                          height="13"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="1.8"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          style={{ flexShrink: 0, opacity: 0.78 }}
                        >
                          <rect x="6" y="2.5" width="12" height="19" rx="2.2" />
                          <line x1="10" y1="18.5" x2="14" y2="18.5" />
                        </svg>
                      )}
                      <span className="kr-pro-tab-title">
                        {formatTabTitle(t, host, target)}
                      </span>
                    </Button>
                    {showTabPopout && (
                      <Button variant="ghost" size="icon-xs"
                        type="button"
                        className="kr-pro-tab-close"
                        title={t("stage.openDisplayInNewWindowTitle")}
                        aria-label={t("stage.openDisplayInNewWindowTitle")}
                        onClick={(e) => {
                          e.stopPropagation();
                          handleOpenDisplayInDedicatedWindow(host, target);
                        }}
                      >
                        <span style={{ fontSize: 10.5, lineHeight: 1, fontWeight: 700 }}>↗</span>
                      </Button>
                    )}
                    {showTabClose && (
                      <Button variant="ghost" size="icon-xs"
                        type="button"
                        className="kr-pro-tab-close"
                        disabled={isRemovableVirtualTab ? virtualDispBusy : undefined}
                        title={closeTitle}
                        aria-label={closeTitle}
                        onClick={(e) => {
                          e.stopPropagation();
                          if (isRemovableVirtualTab) {
                            handleRemoveVirtualDisplay(target.id);
                          } else {
                            onCloseTab(host, target);
                          }
                        }}
                      >
                        <svg
                          width="11"
                          height="11"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2.2"
                          strokeLinecap="round"
                        >
                          <line x1="6" y1="6" x2="18" y2="18" />
                          <line x1="18" y1="6" x2="6" y2="18" />
                        </svg>
                      </Button>
                    )}
                  </div>
                );
              })}
            </div>

            {/* 1-Click Quick Monitor Cycle Pill (Ctrl+Alt+M) + Switcher */}
            {activeHost && individualHostMonitors.length > 1 && (
              <Button variant="ghost" size="xs"
                type="button"
                className="kr-pro-badge-pill accent"
                title={t("stage.quickSwitchMonitorHint")}
                onClick={handleCycleMonitor}
                style={{ flexShrink: 0, gap: 4 }}
              >
                <span>
                  {activeTarget && isAllDisplaysTarget(activeTarget)
                    ? t("stage.allDisplaysTab")
                    : t("stage.quickMonitorPill", {
                        cur: activeCycleIndex >= 0 ? activeCycleIndex + 1 : 1,
                        total: cycleMonitors.length,
                      })}
                </span>
                <span>⟳</span>
              </Button>
            )}

            {/* `+` Switch Display / Device Button */}
            <div style={{ position: "relative", display: "flex", alignItems: "center" }}>
              <Button variant="ghost" size="icon-xs"
                type="button"
                className={`kr-pro-icon-btn${openMenu === "switcher" ? " active" : ""}`}
                aria-expanded={openMenu === "switcher"}
                title={t("stage.proSwitchTargetTitle")}
                aria-label={t("stage.proSwitchTargetTitle")}
                onClick={() => {
                  const willOpen = openMenu !== "switcher";
                  setOpenMenu(willOpen ? "switcher" : "none");
                  if (willOpen && activeHost) {
                    void remoteApi
                      .refreshHostTargets(activeHost.host_id)
                      .then(() => onRefreshHosts?.())
                      .catch(() => {});
                  }
                }}
              >
                <svg
                  width="14"
                  height="14"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="2"
                  strokeLinecap="round"
                >
                  <line x1="12" y1="5" x2="12" y2="19" />
                  <line x1="5" y1="12" x2="19" y2="12" />
                </svg>
              </Button>

              {openMenu === "switcher" && (
                <div className="kr-pro-popover" style={{ left: 0, top: 34, minWidth: 268 }}>
                  {singleWindowMode && !isDedicatedSlotWindow && otherStageWindows.length > 0 && (
                    <>
                      <div className="kr-pro-popover-section-title">
                        {t("stage.mergeWindowsSectionTitle")}
                      </div>
                      <div style={{ display: "flex", flexDirection: "column", gap: 4, marginBottom: 6 }}>
                        <Button
                          variant="default"
                          size="sm"
                          type="button"
                          className="kr-btn primary"
                          style={{ height: 29, minHeight: 29, fontSize: 11.5, width: "100%" }}
                          onClick={() => {
                            setOpenMenu("none");
                            onMergeAllWindowsIntoCurrent?.();
                          }}
                        >
                          <span>
                            {t("stage.mergeAllWindowsBtn", { count: otherStageWindows.length })}
                          </span>
                        </Button>
                        {otherStageWindows.map((win) => (
                          <Button
                            key={win.windowLabel}
                            variant="ghost"
                            size="xs"
                            type="button"
                            className="kr-pro-menu-item"
                            onClick={() => {
                              setOpenMenu("none");
                              onMergeWindowIntoCurrent?.(win.windowLabel);
                            }}
                          >
                            <span
                              style={{
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                                whiteSpace: "nowrap",
                              }}
                            >
                              {win.activeTitle || win.windowLabel}
                            </span>
                            <span style={{ fontSize: 11, opacity: 0.72, flexShrink: 0 }}>
                              {win.tabs.length > 1
                                ? t("stage.mergeWindowTabCount", { count: win.tabs.length })
                                : t("stage.mergeWindowIntoHereBtn")}
                            </span>
                          </Button>
                        ))}
                      </div>
                      <div className="kr-pro-divider" />
                    </>
                  )}
                  <div className="kr-pro-popover-section-title">
                    {t("stage.proSwitchTargetTitle")}
                  </div>
                  <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
                    {switchableTargets.map(({ host, target }) => {
                      const active =
                        activeHost?.host_id === host.host_id && activeTarget?.id === target.id;
                      const isVirt = Boolean(target.capabilities.desktop?.is_virtual);
                      const canAddTabRow =
                        Boolean(onOpenDisplayInTab) &&
                        singleWindowMode &&
                        !isDedicatedSlotWindow &&
                        activeHost?.host_id === host.host_id &&
                        !isAllDisplaysTarget(target) &&
                        !active;
                      const canPopoutRow =
                        canOpenMultiDisplayWindows &&
                        activeHost?.host_id === host.host_id &&
                        !isAllDisplaysTarget(target) &&
                        !active;
                      return (
                        <div
                          key={`${host.host_id}:${target.id}`}
                          style={{ display: "flex", alignItems: "center", gap: 4 }}
                        >
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-menu-item${active ? " active" : ""}`}
                            style={{ flex: 1, minWidth: 0 }}
                            onClick={() => {
                              onSelectTarget(host, target);
                              setOpenMenu("none");
                            }}
                          >
                            <span
                              style={{
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                                whiteSpace: "nowrap",
                              }}
                            >
                              {formatTabTitle(t, host, target)}
                            </span>
                            <span style={{ fontSize: 11, opacity: 0.72, flexShrink: 0 }}>
                              {active
                                ? "✓"
                                : `${target.resolution[0]}×${target.resolution[1]}`}
                            </span>
                          </Button>
                          {canAddTabRow && (
                            <Button
                              variant="outline"
                              size="sm"
                              type="button"
                              className="kr-btn"
                              title={t("stage.openDisplayInNewTabTitle")}
                              aria-label={t("stage.openDisplayInNewTabTitle")}
                              style={{ height: 26, minHeight: 26, padding: "0 7px", fontSize: 11.5, flexShrink: 0 }}
                              onClick={() => {
                                onOpenDisplayInTab?.(host, target);
                                setOpenMenu("none");
                              }}
                            >
                              +
                            </Button>
                          )}
                          {canPopoutRow && (
                            <Button variant="outline" size="sm"
                              type="button"
                              className="kr-btn"
                              title={t("stage.openDisplayInNewWindowTitle")}
                              aria-label={t("stage.openDisplayInNewWindowTitle")}
                              style={{ height: 26, minHeight: 26, padding: "0 7px", fontSize: 11.5, flexShrink: 0 }}
                              onClick={() => {
                                handleOpenDisplayInDedicatedWindow(host, target);
                                setOpenMenu("none");
                              }}
                            >
                              ↗
                            </Button>
                          )}
                          {isVirt && activeHost?.host_id === host.host_id && (
                            <Button variant="outline" size="sm"
                              type="button"
                              className="kr-btn"
                              disabled={virtualDispBusy}
                              title={t("stage.removeVirtualDisplayBtn")}
                              style={{ height: 26, minHeight: 26, padding: "0 7px", fontSize: 11 }}
                              onClick={() => handleRemoveVirtualDisplay(target.id)}
                            >
                              ✕
                            </Button>
                          )}
                        </div>
                      );
                    })}
                    {singleWindowMode &&
                      !isDedicatedSlotWindow &&
                      Boolean(onOpenAllDisplaysInTabs) &&
                      activeHost &&
                      individualHostMonitors.length > 1 && (
                        <Button
                          variant="outline"
                          size="sm"
                          type="button"
                          className="kr-btn"
                          style={{ height: 29, minHeight: 29, fontSize: 11.5, width: "100%", marginTop: 3, gap: 6 }}
                          onClick={() => {
                            setOpenMenu("none");
                            onOpenAllDisplaysInTabs?.(activeHost, individualHostMonitors);
                          }}
                        >
                          <span>{t("stage.openAllDisplaysInTabsBtn")}</span>
                          {stagePrefs.desktopMultiDisplayOpenMode === "all_tabs" && (
                            <span
                              style={{
                                fontSize: 10,
                                fontWeight: 600,
                                padding: "1px 5px",
                                borderRadius: 999,
                                background: "color-mix(in srgb, var(--primary) 14%, transparent)",
                                color: "var(--foreground)",
                              }}
                            >
                              ✓ {t("stage.multiDisplayDefaultSavedBadge")}
                            </span>
                          )}
                        </Button>
                      )}
                    {canOpenMultiDisplayWindows && (
                      <Button variant="default" size="sm"
                        type="button"
                        className="kr-btn primary"
                        style={{ height: 29, minHeight: 29, fontSize: 11.5, width: "100%", marginTop: 3, gap: 6 }}
                        onClick={handleOpenAllDisplaysInSeparateWindows}
                      >
                        <span>{t("stage.openAllDisplaysMultiWindowBtn")}</span>
                        {stagePrefs.desktopMultiDisplayOpenMode === "separate_windows" && (
                          <span
                            style={{
                              fontSize: 10,
                              fontWeight: 600,
                              padding: "1px 5px",
                              borderRadius: 999,
                                background: "color-mix(in srgb, var(--primary-foreground) 18%, transparent)",
                                color: "var(--primary-foreground)",
                            }}
                          >
                            ✓ {t("stage.multiDisplayDefaultSavedBadge")}
                          </span>
                        )}
                      </Button>
                    )}
                    {singleWindowMode &&
                      !isDedicatedSlotWindow &&
                      activeHost &&
                      individualHostMonitors.length > 1 && (
                        <div
                          style={{
                            marginTop: 5,
                            display: "flex",
                            flexDirection: "column",
                            gap: 4,
                          }}
                        >
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--muted-foreground)",
                              paddingInline: 2,
                            }}
                          >
                            {t("stage.multiDisplayDefaultLabel")}
                          </div>
                          <div
                            className="kr-pro-seg-row"
                            role="group"
                            aria-label={t("stage.multiDisplayDefaultLabel")}
                            style={{
                              display: "grid",
                              gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
                              gap: 3,
                            }}
                          >
                            {(
                              [
                                { mode: "single", label: t("stage.multiDisplayDefaultSingle") },
                                { mode: "all_tabs", label: t("stage.multiDisplayDefaultAllTabs") },
                                {
                                  mode: "separate_windows",
                                  label: t("stage.multiDisplayDefaultSeparateWindows"),
                                },
                              ] as Array<{ mode: DesktopMultiDisplayOpenMode; label: string }>
                            ).map((opt) => {
                              const active =
                                (stagePrefs.desktopMultiDisplayOpenMode ?? "single") === opt.mode;
                              return (
                                <button
                                  key={opt.mode}
                                  type="button"
                                  aria-pressed={active}
                                  className={`kr-pro-seg-btn${active ? " active" : ""}`}
                                  style={{ fontSize: 11, padding: "4px 4px", lineHeight: 1.2, whiteSpace: "normal" }}
                                  onClick={() => {
                                    const saved = saveStageShortcutPreferences({
                                      desktopMultiDisplayOpenMode: opt.mode,
                                    });
                                    setStagePrefs(saved);
                                    if (opt.mode === "all_tabs") {
                                      setOpenMenu("none");
                                      onOpenAllDisplaysInTabs?.(activeHost, individualHostMonitors);
                                    } else if (opt.mode === "separate_windows") {
                                      handleOpenAllDisplaysInSeparateWindows();
                                    }
                                  }}
                                >
                                  {opt.label}
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      )}
                    {isDesktopTarget &&
                      activeHost &&
                      activeTarget?.capabilities.desktop?.supports_virtual_display !== false && (
                      <>
                        <div className="kr-pro-divider" />
                        <div
                          className="kr-pro-popover-section-title"
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                          }}
                        >
                          <span>{t("stage.virtualDisplaySectionTitle")}</span>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-mini-toggle${virtualDispHiDpi ? " active" : ""}`}
                            title={t("stage.hiDpiToggleLabel")}
                            onClick={() => {
                              setVirtualDispHiDpiTouched(true);
                              setVirtualDispHiDpi((v) => !v);
                            }}
                          >
                            {t("stage.virtualDisplayHiDpiToggle")} {virtualDispHiDpi ? "ON" : "OFF"}
                          </Button>
                        </div>
                        <Button variant="destructive" size="sm"
                          type="button"
                          className={`kr-btn ${activeTarget?.capabilities.desktop?.is_virtual ? "danger" : "primary"}`}
                          disabled={virtualDispBusy}
                          style={{ height: 29, minHeight: 29, fontSize: 11.5, width: "100%", marginBottom: 4 }}
                          onClick={() => {
                            if (activeTarget?.capabilities.desktop?.is_virtual) {
                              handleRemoveVirtualDisplay(activeTarget.id);
                            } else {
                              const matched = computeMatchedSecondDisplayResolution(isMacTarget);
                              handleCreateVirtualDisplay(
                                matched.width,
                                matched.height,
                                60,
                                virtualDispHiDpi
                              );
                            }
                          }}
                        >
                          {activeTarget?.capabilities.desktop?.is_virtual
                            ? t("secondDisplay.oneTapDisableBtn")
                            : t("secondDisplay.oneTapEnableBtn")}
                        </Button>
                        <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 5 }}>
                          <Button variant="outline" size="sm"
                            type="button"
                            className="kr-btn"
                            disabled={virtualDispBusy}
                            style={{ height: 27, minHeight: 27, padding: "0 6px", fontSize: 11 }}
                            onClick={() => handleCreateVirtualDisplay(1920, 1080, 60, virtualDispHiDpi)}
                          >
                            + 1080p
                          </Button>
                          <Button variant="outline" size="sm"
                            type="button"
                            className="kr-btn"
                            disabled={virtualDispBusy}
                            style={{ height: 27, minHeight: 27, padding: "0 6px", fontSize: 11 }}
                            onClick={() => handleCreateVirtualDisplay(2560, 1440, 144, virtualDispHiDpi)}
                          >
                            + 2K 144Hz
                          </Button>
                          <Button variant="outline" size="sm"
                            type="button"
                            className="kr-btn"
                            disabled={virtualDispBusy}
                            style={{ height: 27, minHeight: 27, padding: "0 6px", fontSize: 11 }}
                            onClick={() => handleCreateVirtualDisplay(3840, 2160, 60, virtualDispHiDpi)}
                          >
                            + 4K
                          </Button>
                        </div>
                        {activeTarget?.capabilities.desktop?.is_virtual && (
                          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 5, marginTop: 4 }}>
                            {([
                              { w: 1920, h: 1080, label: "1080p" },
                              { w: 2560, h: 1440, label: "2K" },
                              { w: 3840, h: 2160, label: "4K" },
                            ] as const).map((preset) => {
                              const curRes = matchedModes?.current ?? activeTarget.resolution;
                              const isCur = curRes[0] === preset.w && curRes[1] === preset.h;
                              return (
                                <Button
                                  key={preset.label}
                                  variant={isCur ? "default" : "outline"}
                                  size="sm"
                                  type="button"
                                  className={`kr-btn${isCur ? " primary" : ""}`}
                                  disabled={virtualDispBusy || switchingDisplayRes}
                                  style={{ height: 26, minHeight: 26, padding: "0 6px", fontSize: 11 }}
                                  onClick={() =>
                                    handleSelectHostDisplayRes(
                                      `${preset.w}x${preset.h}`,
                                      virtualDispHiDpi && preset.w < 3840 ? undefined : false
                                    )
                                  }
                                >
                                  {preset.label}
                                </Button>
                              );
                            })}
                          </div>
                        )}
                      </>
                    )}
                    <div className="kr-pro-divider" />
                    <Button variant="ghost" size="xs"
                      type="button"
                      className="kr-pro-menu-item"
                      onClick={() => {
                        setOpenMenu("none");
                        onBackToDevices();
                      }}
                    >
                      <span>{t("stage.proOpenDeviceManager")}</span>
                      <span style={{ opacity: 0.6 }}>↗</span>
                    </Button>
                  </div>
                </div>
              )}
            </div>

            {/* Live Transport Badge + FPS + RTT + Resolution + Elapsed Timer */}
            {activeHost && activeTarget && transportBadge && (
              <div style={{ position: "relative", display: "flex", alignItems: "center", minWidth: 0, flex: "0 1 auto" }}>
                <Button variant="ghost" size="xs"
                  type="button"
                  aria-expanded={openMenu === "signal"}
                  className={`kr-pro-signal-btn${openMenu === "signal" ? " active" : ""}`}
                  title={`${t("kuku.signalPopupTitle")} · ${transportBadge.tooltip}`}
                  onClick={() =>
                    setOpenMenu((prev) => (prev === "signal" ? "none" : "signal"))
                  }
                >
                  <svg width="13" height="12" viewBox="0 0 15 13" aria-hidden="true" style={{ flexShrink: 0 }}>
                    <rect
                      x="1"
                      y="8"
                      width="2.8"
                      height="4"
                      rx="0.9"
                      fill={signalColor}
                    />
                    <rect
                      x="5.8"
                      y="4.8"
                      width="2.8"
                      height="7.2"
                      rx="0.9"
                      fill={signalBars >= 2 ? signalColor : "rgba(148,163,184,0.38)"}
                    />
                    <rect
                      x="10.6"
                      y="1.5"
                      width="2.8"
                      height="10.5"
                      rx="0.9"
                      fill={signalBars >= 3 ? signalColor : "rgba(148,163,184,0.38)"}
                    />
                  </svg>
                  <span
                    className={`kr-pro-transport-chip ${transportBadge.tone}`}
                    title={transportBadge.tooltip}
                  >
                    {barLayout.useShortTransportLabel
                      ? compactTransportBadgeLabel(transportBadge.label)
                      : transportBadge.label}
                  </span>
                  {activeHost.connected && barLayout.showHudInline && (
                    <span className="kr-pro-hud-inline">
                      <span
                        className="kr-pro-hud-metric"
                        title={t("stage.hudFpsTooltip", {
                          fps: liveFpsVal,
                          target: targetFps,
                        })}
                      >
                        {streamStale ? "0 FPS" : liveFpsVal > 0 ? `${liveFpsVal} FPS` : "LIVE"}
                      </span>
                      <span className="kr-pro-hud-sep">·</span>
                      <span
                        className="kr-pro-hud-metric"
                        style={{ color: signalBars === 1 ? "#ef4444" : undefined }}
                        title={t("stage.hudRttTooltip", {
                          rtt: effRtt || 1,
                        })}
                      >
                        {effRtt > 0 ? `${effRtt}ms` : "1ms"}
                      </span>
                      {liveResW > 0 && liveResH > 0 && barLayout.showHudRes && (
                        <>
                          <span className="kr-pro-hud-sep">·</span>
                          <span
                            className="kr-pro-hud-metric kr-pro-hud-res"
                            title={t("stage.hudResTooltip", {
                              w: liveResW,
                              h: hasScaledStreamRes
                                ? `${liveResH} → ${streamResW}×${streamResH}`
                                : liveResH,
                              preset: qualityBadgeLabel,
                            })}
                          >
                            {liveResW}×{liveResH}
                          </span>
                        </>
                      )}
                      {showHudStats && liveSpeedKbps > 1 && barLayout.showHudSpeed && (
                        <span className="kr-pro-hud-speed">· {liveSpeedText}</span>
                      )}
                      {dataSaver && (
                        <>
                          <span className="kr-pro-hud-sep">·</span>
                          <span
                            className="kr-pro-hud-metric"
                            style={{
                              padding: "0 5px",
                              borderRadius: 999,
                              background: "var(--accent-soft, rgba(14, 165, 233, 0.16))",
                              color: "var(--accent-text, #38bdf8)",
                              fontSize: 10.5,
                              fontWeight: 600,
                            }}
                            title={t("stage.dataSaverHintOn")}
                          >
                            {t("stage.dataSaverShortBadge")}
                          </span>
                        </>
                      )}
                    </span>
                  )}
                  {barLayout.showElapsedTimer && (
                    <span className="kr-pro-timer-wrap">
                      <SessionElapsedClock activeSessionKey={activeSessionKey} />
                    </span>
                  )}
                </Button>

                {openMenu === "signal" && (
                  <div
                    className="kr-pro-popover"
                    onWheel={(e) => e.stopPropagation()}
                    onTouchMove={(e) => e.stopPropagation()}
                    style={{ left: 0, top: 34, width: 320 }}
                  >
                    <div
                      style={{
                        display: "flex",
                        flexWrap: "wrap",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 6,
                        marginBottom: 8,
                        minWidth: 0,
                      }}
                    >
                      <span
                        style={{
                          fontSize: 13,
                          fontWeight: 700,
                          color: "var(--text-strong)",
                          whiteSpace: "nowrap",
                          flexShrink: 0,
                        }}
                      >
                        {t("proHome.telemTitle")}
                      </span>
                      <span
                        className={`kr-pro-transport-chip ${transportBadge.tone}`}
                        style={{
                          height: "auto",
                          minHeight: 18,
                          padding: "2px 6px",
                          lineHeight: 1.35,
                          whiteSpace: "normal",
                          overflowWrap: "anywhere",
                          maxWidth: "100%",
                        }}
                        title={transportBadge.tooltip}
                      >
                        {transportBadge.label}
                      </span>
                    </div>

                    <div className="kr-pro-state-table">
                      <div className="kr-pro-state-row">
                        <span>{t("proHome.telemLatency")}</span>
                        <strong style={{ color: signalColor }}>
                          {t("proHome.telemLatencyDetail", {
                            cur: effRtt || 1,
                            avg: avgRtt || 1,
                            max: maxRtt || 1,
                          })}
                        </strong>
                      </div>
                      <div className="kr-pro-state-row">
                        <span>{t("proHome.telemFps")}</span>
                        <strong>
                          {streamStale
                            ? "0 fps"
                            : liveFpsVal > 0
                            ? `${liveFpsVal} fps`
                            : `0 / ${targetFps} fps`}
                        </strong>
                      </div>
                      {pipelineDiag && (
                        <div className="kr-pro-state-row">
                          <span>{t("proHome.telemFrameLatency")}</span>
                          <strong>
                            {pipelineDiag.captureMs.toFixed(1)}/{pipelineDiag.encodeMs.toFixed(1)}/
                            {pipelineDiag.pacerMs.toFixed(1)}/{pipelineDiag.decodeMs.toFixed(1)} ms
                          </strong>
                        </div>
                      )}
                      <div className="kr-pro-state-row">
                        <span>{t("proHome.telemBandwidth")}</span>
                        <strong>
                          {liveSpeedText} ({formatBytesCompact(sessionTrafficBytes)})
                        </strong>
                      </div>
                      <div className="kr-pro-state-row">
                        <span>{t("stage.proResolutionLabel")}</span>
                        <strong>
                          {hasScaledStreamRes
                            ? `${targetResW}×${targetResH} → ${streamResW}×${streamResH}`
                            : `${liveResW}×${liveResH}`}{" "}
                          ({qualityBadgeLabel})
                        </strong>
                      </div>
                      <div className="kr-pro-state-row">
                        <span>{t("proHome.telemCodec")}</span>
                        <strong>
                          {activeCodecLabel}
                          {yuv444StatusBadge ? ` · ${yuv444StatusBadge}` : ""}
                          {liveHybridGfxActive
                            ? ` + Tile (${Math.round(hybridSharpCoveragePct)}%)`
                            : ""}
                        </strong>
                      </div>
                      {(liveHybridGfxActive || hybridGfxEnabled) && (
                        <>
                          <div className="kr-pro-state-row">
                            <span>{t("stage.telemGfxMode")}</span>
                            <strong>
                              {hybridPipelineMode === "pure_tile_lite"
                                ? "Pure Tile (Lite)"
                                : liveHybridGfxActive
                                ? `${activeCodecLabel} + Tile (Labs)`
                                : "Classic (Off)"}
                            </strong>
                          </div>
                          <div className="kr-pro-state-row">
                            <span>{t("stage.telemSharpCoverage")}</span>
                            <strong>{`${Math.round(hybridSharpCoveragePct)}%`}</strong>
                          </div>
                          <div className="kr-pro-state-row">
                            <span>{t("stage.telemTilePerf")}</span>
                            <strong>{`${hybridTileKbps} kbps · ${hybridTileDecodeMs.toFixed(2)} ms`}</strong>
                          </div>
                        </>
                      )}
                      <div className="kr-pro-state-row">
                        <span>{t("proHome.telemEncryption")}</span>
                        <strong>{formatHostEncryptionDetail(t, activeHost)}</strong>
                      </div>
                      <div className="kr-pro-state-row">
                        <span>{t("proHome.telemConnType")}</span>
                        <strong>
                          {formatStageConnectionMode(t, activeHost, udpFastActive)}
                        </strong>
                      </div>
                      {isHostOnLan(activeHost) && formatCleanPeerAddr(activeHost.addr) && (
                        <div className="kr-pro-state-row">
                          <span>{t("proHome.telemLanAddr")}</span>
                          <strong>{formatCleanPeerAddr(activeHost.addr)}</strong>
                        </div>
                      )}
                      {isHostDirectWanP2p(activeHost) && formatCleanPeerAddr(activeHost.addr) && (
                        <div className="kr-pro-state-row">
                          <span>{t("proHome.telemP2pAddr")}</span>
                          <strong>{formatCleanPeerAddr(activeHost.addr)}</strong>
                        </div>
                      )}
                      <div className="kr-pro-state-row">
                        <span>{t("proHome.telemConnTime")}</span>
                        <strong>
                          <SessionElapsedClock activeSessionKey={activeSessionKey} />
                        </strong>
                      </div>
                    </div>

                    {activeHost?.host_id && (
                      <div style={{ marginTop: 10, paddingTop: 9, borderTop: "1px solid var(--border-subtle)" }}>
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginBottom: 6 }}>
                          {t("bento.routeModeLabel")}
                        </div>
                        <div
                          role="group"
                          aria-label={t("bento.routeModeLabel")}
                          style={{
                            display: "grid",
                            gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
                            gap: 4,
                          }}
                        >
                          {(
                            [
                              { mode: "inherit" as DeviceRouteModeOverride, label: t("bento.routeModeInherit") },
                              { mode: "p2p_first" as DeviceRouteModeOverride, label: t("bento.routeModeP2p") },
                              { mode: "force_relay" as DeviceRouteModeOverride, label: t("bento.routeModeForceRelay") },
                            ] as const
                          ).map((opt) => {
                            const active = deviceRouteMode === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                size="sm"
                                variant={active ? "default" : "outline"}
                                className="h-7 px-2 text-xs"
                                aria-pressed={active}
                                onClick={() => {
                                  if (onReconnectWithRouteMode) {
                                    onReconnectWithRouteMode(activeHost.host_id, opt.mode);
                                  } else {
                                    setDeviceRouteModeOverride(activeHost.host_id, opt.mode);
                                    setDeviceRouteMode(opt.mode);
                                    if (opt.mode === "force_relay") {
                                      setPreferredEndpoint(null);
                                    }
                                    onShowToast?.(t("bento.routeModeSavedReconnectToast"));
                                  }
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                        {(endpointCandidates.length > 0 || preferredEndpoint) && (
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 8,
                              marginTop: 8,
                            }}
                          >
                            <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                              {t("endpointSwitch.label")}
                            </span>
                            <EndpointSwitchPopover
                              t={t}
                              candidates={endpointCandidates}
                              defaultPort={endpointDefaultPort}
                              selectedAddr={preferredEndpoint}
                              isForceRelay={deviceRouteMode === "force_relay"}
                              align="end"
                              showAddCustom={Boolean(onAddCustomEndpoint)}
                              onShowToast={onShowToast}
                              onAddCustomEndpoint={
                                onAddCustomEndpoint
                                  ? (addr) => onAddCustomEndpoint(activeHost.host_id, addr)
                                  : undefined
                              }
                              onSelect={(payload) => {
                                if (onReconnectWithEndpoint) {
                                  onReconnectWithEndpoint(activeHost.host_id, {
                                    ...payload,
                                    persist: true,
                                  });
                                } else {
                                  if (payload.forceRelay) {
                                    setDeviceRouteModeOverride(activeHost.host_id, "force_relay");
                                    setDeviceRouteMode("force_relay");
                                    setPreferredEndpoint(null);
                                  } else {
                                    setDevicePreferredEndpoint(activeHost.host_id, payload.addr);
                                    setPreferredEndpoint(payload.addr);
                                    if (deviceRouteMode === "force_relay") {
                                      setDeviceRouteMode("inherit");
                                    }
                                  }
                                  onShowToast?.(t("bento.routeModeSavedReconnectToast"));
                                }
                                setOpenMenu("none");
                              }}
                            />
                          </div>
                        )}
                      </div>
                    )}

                    <Button variant="outline" size="sm"
                      type="button"
                      className="kr-btn"
                      style={{ width: "100%", height: 30, fontSize: 12, marginTop: 10 }}
                      onClick={() => {
                        const nowElapsedSecs = activeSessionKey
                          ? Math.floor((Date.now() - sessionStartRef.current) / 1000)
                          : 0;
                        const connModeText = formatStageConnectionMode(t, activeHost, udpFastActive);
                        const lanAddrText = isHostOnLan(activeHost)
                          ? formatCleanPeerAddr(activeHost.addr)
                          : "";
                        const p2pAddrText = isHostDirectWanP2p(activeHost)
                          ? formatCleanPeerAddr(activeHost.addr)
                          : "";
                        const report = [
                          `${t("proHome.telemTitle")} — ${activeHost.host_name}`,
                          `${t("proHome.telemLatency")}: ${effRtt}ms (avg ${avgRtt}ms / max ${maxRtt}ms)`,
                          `${t("proHome.telemFps")}: ${liveFpsVal} / ${targetFps} fps`,
                          `${t("proHome.telemBandwidth")}: ${liveSpeedText} (${formatBytesCompact(sessionTrafficBytes)})`,
                          `${t("stage.proResolutionLabel")}: ${
                            hasScaledStreamRes
                              ? `${targetResW}×${targetResH} → ${streamResW}×${streamResH}`
                              : `${liveResW}×${liveResH}`
                          } (${qualityBadgeLabel})`,
                          `${t("proHome.telemCodec")}: ${activeCodecLabel}${
                            yuv444StatusBadge ? ` (${yuv444StatusBadge})` : ""
                          }${
                            liveHybridGfxActive
                              ? ` + Tile (${Math.round(hybridSharpCoveragePct)}%)`
                              : ""
                          }`,
                          ...(liveHybridGfxActive || hybridGfxEnabled
                            ? [
                                `${t("stage.telemGfxMode")}: ${
                                  hybridPipelineMode === "pure_tile_lite"
                                    ? "Pure Tile (Lite)"
                                    : liveHybridGfxActive
                                    ? `${activeCodecLabel} + Tile (Labs)`
                                    : "Classic (Off)"
                                }`,
                                `${t("stage.telemSharpCoverage")}: ${Math.round(hybridSharpCoveragePct)}%`,
                                `${t("stage.telemTilePerf")}: ${hybridTileKbps} kbps · ${hybridTileDecodeMs.toFixed(2)} ms`,
                              ]
                            : []),
                          `${t("proHome.telemEncryption")}: ${formatHostEncryptionDetail(t, activeHost)}`,
                          `${t("proHome.telemConnType")}: ${connModeText}`,
                          ...(lanAddrText ? [`${t("proHome.telemLanAddr")}: ${lanAddrText}`] : []),
                          ...(p2pAddrText ? [`${t("proHome.telemP2pAddr")}: ${p2pAddrText}`] : []),
                          `${t("proHome.telemConnTime")}: ${formatHms(nowElapsedSecs)}`,
                        ].join("\n");
                        void copyTextSafe(report);
                        setCopiedTelem(true);
                        window.setTimeout(() => setCopiedTelem(false), 1800);
                      }}
                    >
                      {copiedTelem ? t("proHome.telemCopiedToast") : t("proHome.telemCopyAll")}
                    </Button>
                  </div>
                )}
              </div>
            )}
          </div>

          {/* Native Window Drag Spacer */}
          <div
            className="kr-pro-drag-spacer"
            data-tauri-drag-region={relativeMouseLocked ? undefined : true}
          />

          {/* Right: Contextual Status Pills + Scale + Pan + Mouse Lock + Fullscreen + Control Center */}
          {activeHost && activeTarget && (
            <div className="kr-pro-topbar-right">
              {isDesktopTarget && (onChangeDesktopCursorMode || onToggleRelativeMouse) && (
                onChangeDesktopCursorMode ? (
                  <div style={{ position: "relative", display: "flex", alignItems: "center" }}>
                    <Button
                      variant="ghost"
                      size="xs"
                      type="button"
                      className={`kr-pro-badge-pill${
                        desktopCursorMode === "locked" ||
                        (desktopCursorMode === "smart" && relativeMouseLocked)
                          ? " accent"
                          : ""
                      }`}
                      aria-expanded={openMenu === "cursorMode"}
                      title={
                        desktopCursorMode === "smart"
                          ? t("stage.mouseModeSmartDesc")
                          : desktopCursorMode === "locked"
                          ? t("stage.mouseModeLockedHint")
                          : t("stage.mouseModeControllerDesc")
                      }
                      onClick={() =>
                        setOpenMenu((prev) => (prev === "cursorMode" ? "none" : "cursorMode"))
                      }
                    >
                      <span>
                        {desktopCursorMode === "smart"
                          ? relativeMouseLocked
                            ? t("stage.mouseModeSmartLockedShort")
                            : t("stage.mouseModeSmartShort")
                          : desktopCursorMode === "locked"
                          ? t("stage.mouseModeLockedShort")
                          : t("stage.mouseModeControllerShort")}
                      </span>
                    </Button>

                    {openMenu === "cursorMode" && (
                      <div
                        className="kr-pro-popover"
                        style={{
                          right: 0,
                          top: 34,
                          width: 300,
                          maxWidth: "calc(100vw - 24px)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 6,
                        }}
                      >
                        {(
                          [
                            {
                              mode: "smart" as const,
                              title: t("stage.mouseModeSmartTitle"),
                              desc: t("stage.mouseModeSmartDesc"),
                            },
                            {
                              mode: "controller" as const,
                              title: t("stage.mouseModeControllerTitle"),
                              desc: t("stage.mouseModeControllerDesc"),
                            },
                            {
                              mode: "locked" as const,
                              title: t("stage.mouseModeLockedTitle"),
                              desc: t("stage.mouseModeLockedDesc"),
                            },
                          ] as const
                        ).map((opt) => {
                          const active = desktopCursorMode === opt.mode;
                          return (
                            <Button
                              key={opt.mode}
                              variant="ghost"
                              size="xs"
                              type="button"
                              className={`kr-pro-menu-item${active ? " active" : ""}`}
                              style={{
                                flexDirection: "column",
                                alignItems: "stretch",
                                gap: 2,
                                padding: "7px 9px",
                              }}
                              onClick={() => {
                                onChangeDesktopCursorMode(opt.mode);
                                setOpenMenu("none");
                              }}
                            >
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 8,
                                  fontWeight: 600,
                                }}
                              >
                                <span>{opt.title}</span>
                                {active && <span aria-hidden="true">✓</span>}
                              </div>
                              <div
                                style={{
                                  fontSize: 10.5,
                                  lineHeight: 1.35,
                                  opacity: active ? 0.92 : 0.72,
                                  fontWeight: 400,
                                }}
                              >
                                {opt.desc}
                              </div>
                            </Button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                ) : (
                  <Button variant="ghost" size="xs"
                    type="button"
                    className={`kr-pro-badge-pill${relativeMouseLocked ? " accent" : ""}`}
                    title={
                      relativeMouseLocked
                        ? t("stage.mouseModeLockedHint")
                        : t("stage.mouseModeControllerHint")
                    }
                    onClick={onToggleRelativeMouse}
                  >
                    <span>
                      {relativeMouseLocked
                        ? t("stage.mouseModeLockedShort")
                        : t("stage.mouseModeControllerShort")}
                    </span>
                  </Button>
                )
              )}

              {isDesktopTarget && onToggleHandTool && (
                <Button variant="ghost" size="icon-xs"
                  type="button"
                  className={`kr-pro-icon-btn${handToolActive || spacePanHeld ? " active" : ""}`}
                  title={t("stage.handPanBtnTitle")}
                  aria-label={t("stage.handPanBtnTitle")}
                  onClick={onToggleHandTool}
                >
                  <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.9"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <path d="M18 11V6a2 2 0 0 0-2-2 2 2 0 0 0-2 2v1" />
                    <path d="M14 10V4a2 2 0 0 0-2-2 2 2 0 0 0-2 2v6" />
                    <path d="M10 10.5V6a2 2 0 0 0-2-2 2 2 0 0 0-2 2v8" />
                    <path d="M18 8a2 2 0 1 1 4 0v6a8 8 0 0 1-8 8h-2c-2.8 0-4.5-.86-5.99-2.34l-3.6-3.6a2 2 0 0 1 2.83-2.82L7 15" />
                  </svg>
                </Button>
              )}

              {isDesktopTarget && onChangeStageScaleMode && (
                <div style={{ position: "relative", display: "flex", alignItems: "center" }}>
                  <Button variant="ghost" size="xs"
                    type="button"
                    className={`kr-pro-badge-pill${
                      openMenu === "scale" || stageScaleMode !== "adaptive" || fitWindowResolution
                        ? " accent"
                        : ""
                    }`}
                    aria-expanded={openMenu === "scale"}
                    title={t("stage.scaleMenuTitle")}
                    onClick={() =>
                      setOpenMenu((prev) => (prev === "scale" ? "none" : "scale"))
                    }
                  >
                    <span>
                      {isOneToOneFullscreen
                        ? t("stage.oneToOneFullscreenBtn")
                        : stageScaleMode === "actual_1_1"
                        ? "1:1"
                        : stageScaleMode === "cover"
                        ? t("stage.scaleCoverShort")
                        : stageScaleMode === "stretch"
                        ? t("stage.scaleStretchBadge")
                        : stageScaleMode === "custom"
                        ? `${Math.round(customPhysicalScale * 100)}%`
                        : t("stage.scaleAdaptiveBadge")}
                    </span>
                  </Button>

                  {openMenu === "scale" && (
                    <div
                      className="kr-pro-popover"
                      style={{
                        right: 0,
                        top: 34,
                        width: 316,
                        maxWidth: "calc(100vw - 24px)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                      }}
                    >
                      <div className="kr-pro-cc-head">
                        <span>{t("stage.scaleSectionTitle")}</span>
                        <span style={{ fontSize: 11, color: "var(--text-muted)", fontVariantNumeric: "tabular-nums" }}>
                          {Math.round(effectivePhysicalScale * 100)}%
                        </span>
                      </div>

                      <div
                        className="kr-pro-seg-row"
                        style={{
                          display: "grid",
                          gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                        }}
                      >
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-seg-btn${stageScaleMode === "adaptive" ? " active" : ""}`}
                          onClick={() => onChangeStageScaleMode("adaptive")}
                        >
                          {t("stage.scaleAdaptiveBtn")}
                        </Button>
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-seg-btn${stageScaleMode === "cover" ? " active" : ""}`}
                          onClick={() => onChangeStageScaleMode("cover")}
                        >
                          {t("stage.scaleCover")}
                        </Button>
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-seg-btn${stageScaleMode === "stretch" ? " active" : ""}`}
                          onClick={() => onChangeStageScaleMode("stretch")}
                        >
                          {t("stage.scaleStretchBtn")}
                        </Button>
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-seg-btn${stageScaleMode === "actual_1_1" ? " active" : ""}`}
                          onClick={() => onChangeStageScaleMode("actual_1_1")}
                        >
                          {t("stage.scaleActual1To1Btn")}
                        </Button>
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-seg-btn${stageScaleMode === "custom" ? " active" : ""}`}
                          style={{ gridColumn: "1 / -1" }}
                          onClick={() => onChangeStageScaleMode("custom")}
                        >
                          {t("stage.scaleCustomBtn")}
                        </Button>
                      </div>
                      {stageScaleMode === "cover" && (
                        <div style={{ fontSize: 10.5, color: "var(--text-muted)", lineHeight: 1.35 }}>
                          {t("stage.scaleCoverHint")}
                        </div>
                      )}

                      {onToggleOneToOneFullscreen && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-tile-btn${isOneToOneFullscreen ? " active" : ""}`}
                          title={
                            isOneToOneFullscreen
                              ? t("stage.exitOneToOneFullscreenTitle")
                              : t("stage.oneToOneFullscreenTitle")
                          }
                          onClick={() => {
                            onToggleOneToOneFullscreen();
                            setOpenMenu("none");
                          }}
                          style={{
                            width: "100%",
                            display: "inline-flex",
                            alignItems: "center",
                            justifyContent: "center",
                            gap: 6,
                            fontWeight: 600,
                          }}
                        >
                          <svg
                            width="13"
                            height="13"
                            viewBox="0 0 24 24"
                            fill="none"
                            stroke="currentColor"
                            strokeWidth="2"
                            strokeLinecap="round"
                            strokeLinejoin="round"
                          >
                            <path d="M8 3H5a2 2 0 0 0-2 2v3m18 0V5a2 2 0 0 0-2-2h-3m0 18h3a2 2 0 0 0 2-2v-3M3 16v3a2 2 0 0 0 2 2h3" />
                          </svg>
                          <span>{t("stage.oneToOneFullscreenMenuBtn")}</span>
                        </Button>
                      )}

                      <div className="kr-pro-tile-grid-3">
                        {STAGE_CUSTOM_SCALE_PRESETS.map((preset) => {
                          const activePreset =
                            stageScaleMode === "custom" &&
                            Math.abs(customPhysicalScale - preset) < 0.02;
                          return (
                            <Button variant="outline" size="xs"
                              key={preset}
                              type="button"
                              className={`kr-pro-chip-btn${activePreset ? " active" : ""}`}
                              onClick={() => onChangeCustomPhysicalScale?.(preset)}
                            >
                              {Math.round(preset * 100)}%
                            </Button>
                          );
                        })}
                      </div>

                      {onChangeCustomPhysicalScale && (
                        <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                          <span style={{ fontSize: 11, color: "var(--text-secondary)", minWidth: 42 }}>
                            {Math.round(
                              (stageScaleMode === "custom"
                                ? customPhysicalScale
                                : effectivePhysicalScale) * 100
                            )}
                            %
                          </span>
                          <Slider
                            aria-label={t("desk.screenScale")}
                            min={25}
                            max={300}
                            step={5}
                            value={[Math.round(
                              (stageScaleMode === "custom"
                                ? customPhysicalScale
                                : effectivePhysicalScale) * 100
                            )]}
                            onValueChange={([next]) =>
                              onChangeCustomPhysicalScale(next / 100)
                            }
                            style={{ flex: 1 }}
                          />
                        </div>
                      )}

                      {isDesktopTarget &&
                        activeTarget &&
                        activeTarget.id !== "all" &&
                        !isAllDisplaysTarget(activeTarget) && (
                          <>
                            <div className="kr-pro-divider" />
                            <div className="kr-pro-cc-head">
                              <span>{t("stage.systemScaleSectionTitle")}</span>
                              <span
                                style={{
                                  fontSize: 11,
                                  color: "var(--text-muted)",
                                  fontVariantNumeric: "tabular-nums",
                                }}
                              >
                                {currentSystemScale != null
                                  ? `${currentSystemScale}%${
                                      recommendedSystemScale === currentSystemScale
                                        ? ` (${t("stage.systemScaleRecommendedTag")})`
                                        : ""
                                    }`
                                  : matchedModes != null
                                  ? t("stage.hiDpiUnsupportedBadge")
                                  : "…"}
                              </span>
                            </div>
                            <div
                              style={{
                                fontSize: 10.5,
                                color: "var(--text-muted)",
                                lineHeight: 1.35,
                              }}
                            >
                              {t("stage.systemScaleHint")}
                            </div>
                            {systemScaleOptions.length > 1 ? (
                              <>
                                <div
                                  style={{
                                    display: "grid",
                                    gridTemplateColumns: "repeat(4, minmax(0, 1fr))",
                                    gap: 6,
                                  }}
                                >
                                  {systemScaleOptions.map((pct) => {
                                    const activePct = currentSystemScale === pct;
                                    const isRec = recommendedSystemScale === pct;
                                    return (
                                      <Button
                                        variant="outline"
                                        size="xs"
                                        key={pct}
                                        type="button"
                                        disabled={!isTargetRunning || switchingDisplayRes}
                                        title={
                                          isRec
                                            ? `${pct}% (${t("stage.systemScaleRecommendedTag")})`
                                            : `${pct}%`
                                        }
                                        className={`kr-pro-chip-btn${activePct ? " active" : ""}`}
                                        onClick={() => handleSelectHostSystemScale(pct)}
                                      >
                                        {pct}%
                                      </Button>
                                    );
                                  })}
                                </div>
                                <div className="kr-pro-inline-row">
                                  <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                                    {t("stage.systemScalePersistToggle")}
                                  </span>
                                  <Button
                                    variant="ghost"
                                    size="xs"
                                    type="button"
                                    disabled={!isTargetRunning}
                                    className={`kr-pro-mini-toggle${
                                      savedSystemScale?.applyOnConnect || systemScalePersistEnabled
                                        ? " active"
                                        : ""
                                    }`}
                                    onClick={handleToggleSystemScalePersist}
                                  >
                                    {savedSystemScale?.applyOnConnect || systemScalePersistEnabled
                                      ? "ON"
                                      : "OFF"}
                                  </Button>
                                </div>
                              </>
                            ) : (
                              matchedModes != null && (
                                <div
                                  style={{
                                    fontSize: 10.5,
                                    color: "var(--text-muted)",
                                    lineHeight: 1.35,
                                  }}
                                >
                                  {t("stage.systemScaleUnsupportedHint")}
                                </div>
                              )
                            )}
                          </>
                        )}

                      {isDesktopTarget &&
                        activeTarget &&
                        activeTarget.id !== "all" &&
                        !isAllDisplaysTarget(activeTarget) &&
                        onChangeFitWindowResolution && (
                          <div className="kr-pro-inline-row">
                            <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                              {t("stage.fitWindowResToggleLabel")}
                            </span>
                            <Button variant="ghost" size="xs"
                              type="button"
                              disabled={!isTargetRunning || switchingDisplayRes}
                              className={`kr-pro-mini-toggle${fitWindowResolution ? " active" : ""}`}
                              onClick={handleToggleFitWindowResolution}
                            >
                              {fitWindowResolution ? "ON" : "OFF"}
                            </Button>
                          </div>
                        )}

                      {showHostHiDpiRow && (
                        <div className="kr-pro-inline-row">
                          <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                            {t("stage.hiDpiToggleLabel")}
                          </span>
                          <Button variant="ghost" size="xs"
                            type="button"
                            disabled={!isTargetRunning || switchingDisplayRes}
                            aria-disabled={isHiDpiUnsupportedOnMonitor || undefined}
                            className={`kr-pro-mini-toggle${
                              effectiveHiDpiEnabled && !isHiDpiUnsupportedOnMonitor
                                ? " active"
                                : ""
                            }`}
                            style={isHiDpiUnsupportedOnMonitor ? { opacity: 0.58 } : undefined}
                            onClick={handleToggleHostHiDpi}
                          >
                            {isHiDpiUnsupportedOnMonitor
                              ? t("stage.hiDpiUnsupportedBadge")
                              : effectiveHiDpiEnabled
                              ? "ON"
                              : "OFF"}
                          </Button>
                        </div>
                      )}

                      {onToggleMinimap && (
                        <div className="kr-pro-inline-row">
                          <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                            {t("stage.minimapToggleLabel")}
                          </span>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-mini-toggle${minimapEnabled ? " active" : ""}`}
                            onClick={onToggleMinimap}
                          >
                            {minimapEnabled ? "ON" : "OFF"}
                          </Button>
                        </div>
                      )}

                      <div
                        style={{
                          fontSize: 10.5,
                          color: "var(--accent-text)",
                          lineHeight: 1.4,
                        }}
                      >
                        {t("stage.scalePersistedHint")}
                      </div>

                      <div style={{ fontSize: 10.5, color: "var(--text-muted)", lineHeight: 1.45 }}>
                        {t("stage.scaleShortcutHints")}
                      </div>
                    </div>
                  )}
                </div>
              )}

              {isDesktopTarget && isStageOverflowing && onToggleMinimap && (
                <Button variant="ghost" size="icon-xs"
                  type="button"
                  className={`kr-pro-icon-btn${minimapEnabled ? " active" : ""}`}
                  title={t("stage.minimapToggleLabel")}
                  aria-label={t("stage.minimapToggleLabel")}
                  onClick={onToggleMinimap}
                >
                  <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.9"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <rect x="3" y="4" width="18" height="16" rx="2" />
                    <rect x="11" y="11" width="7" height="6" rx="1" />
                  </svg>
                </Button>
              )}

              {viewOnlyMode && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className="kr-pro-badge-pill"
                  onClick={onToggleViewOnlyMode}
                >
                  {t("stage.proViewOnly")}
                </Button>
              )}

              {!isDesktopTarget && viewport.zoom > 1.01 && onResetViewport && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className="kr-pro-badge-pill"
                  title={t("stage.zoomResetTitle")}
                  onClick={onResetViewport}
                >
                  {Math.round(viewport.zoom * 100)}% ↺
                </Button>
              )}

              {gamepadConnected && (
                <span className="kr-pro-badge-pill online" title={t("stage.gamepadActiveBadge")}>
                  <svg
                    width="13"
                    height="13"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.9"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <rect x="2" y="6" width="20" height="12" rx="6" />
                    <line x1="6" y1="12" x2="10" y2="12" />
                    <line x1="8" y1="10" x2="8" y2="14" />
                    <circle cx="15.5" cy="10.5" r="1" fill="currentColor" />
                    <circle cx="17.5" cy="13.5" r="1" fill="currentColor" />
                  </svg>
                </span>
              )}

              {onToggleOneToOneFullscreen && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className={`kr-pro-badge-pill${isOneToOneFullscreen ? " accent" : ""}`}
                  title={
                    isOneToOneFullscreen
                      ? t("stage.exitOneToOneFullscreenTitle")
                      : t("stage.oneToOneFullscreenTitle")
                  }
                  aria-label={
                    isOneToOneFullscreen
                      ? t("stage.exitOneToOneFullscreenTitle")
                      : t("stage.oneToOneFullscreenTitle")
                  }
                  onClick={onToggleOneToOneFullscreen}
                  style={{ gap: 4, flexShrink: 0 }}
                >
                  <svg
                    width="12"
                    height="12"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2.1"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <path d="M8 3H5a2 2 0 0 0-2 2v3m18 0V5a2 2 0 0 0-2-2h-3m0 18h3a2 2 0 0 0 2-2v-3M3 16v3a2 2 0 0 0 2 2h3" />
                  </svg>
                  <span>{t("stage.oneToOneFullscreenBtn")}</span>
                </Button>
              )}

              {(() => {
                const rotDeg = normalizeStageRotationDeg(cssRotated90);
                const displayDeg = rotDeg === -90 ? 270 : rotDeg;
                const supportsVmLifecycle = Boolean(
                  activeTarget?.capabilities.android?.supports_vm_lifecycle
                );
                const useLocalRotate = Boolean(
                  onToggleRotateScreen && (isDesktopTarget || !supportsVmLifecycle)
                );
                if (!useLocalRotate && !supportsVmLifecycle) return null;
                const isDisabled = !useLocalRotate && (!isTargetRunning || viewOnlyMode);
                const rotTitle =
                  displayDeg !== 0
                    ? t("stage.proRotateScreenAngle", { deg: displayDeg })
                    : useLocalRotate
                    ? t("stage.proRotateScreen")
                    : t("stage.proRotate90");
                return (
                  <Button
                    variant="ghost"
                    size="xs"
                    type="button"
                    disabled={isDisabled}
                    className={`kr-pro-badge-pill kr-pro-rotate-pill${rotDeg !== 0 ? " accent" : ""}`}
                    title={rotTitle}
                    aria-label={rotTitle}
                    aria-pressed={rotDeg !== 0}
                    onClick={() => {
                      if (useLocalRotate && onToggleRotateScreen) {
                        onToggleRotateScreen();
                      } else {
                        onSendNav("rotate");
                      }
                    }}
                  >
                    <svg
                      width="12"
                      height="12"
                      viewBox="0 0 24 24"
                      fill="none"
                      stroke="currentColor"
                      strokeWidth="2.1"
                      strokeLinecap="round"
                      strokeLinejoin="round"
                    >
                      <path d="M21 12a9 9 0 1 1-3-6.7" />
                      <polyline points="21 3 21 9 15 9" />
                    </svg>
                    {displayDeg !== 0 && (
                      <span className="kr-rotate-angle-badge">{displayDeg}°</span>
                    )}
                  </Button>
                );
              })()}

              {onOpenPortMapping && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className={`kr-pro-badge-pill kr-pro-compact-hide${portMappingActiveCount > 0 ? " accent" : ""}`}
                  title={t("portMapping.entryBtn")}
                  onClick={onOpenPortMapping}
                >
                  <span>{t("portMapping.entryBtn")}</span>
                  {portMappingActiveCount > 0 && (
                    <span
                      style={{
                        padding: "0 5px",
                        borderRadius: 999,
                        background: "var(--online-soft)",
                        color: "var(--online-text)",
                        fontSize: 10,
                        fontWeight: 700,
                        lineHeight: "15px",
                      }}
                    >
                      {portMappingActiveCount}
                    </span>
                  )}
                </Button>
              )}
              <PluginSlotMount
                slotId="stage.toolbar"
                variant="stage-bar"
                t={t}
                platform={isWebControllerRuntime() ? "web" : "desktop"}
                connected={Boolean(activeHost?.connected)}
                hostId={activeHost?.host_id ?? null}
                deviceId={activeTarget?.id ?? null}
                hostOs={activeHost?.host_platform ?? null}
              />

              <Button variant="ghost" size="icon-xs"
                type="button"
                className={`kr-pro-icon-btn${topBarMode === "pinned" ? " active" : ""}`}
                title={
                  isEffectivelyPinned
                    ? t("stage.topBarUnpinBtnTitle")
                    : t("stage.topBarPinBtnTitle")
                }
                aria-label={
                  isEffectivelyPinned
                    ? t("stage.topBarUnpinBtnTitle")
                    : t("stage.topBarPinBtnTitle")
                }
                aria-pressed={isEffectivelyPinned}
                onClick={handleToggleTopBarPin}
              >
                {isEffectivelyPinned ? (
                  <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <line x1="12" y1="17" x2="12" y2="22" />
                    <path d="M5 17h14v-1.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V6h1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4h1v4.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24Z" />
                  </svg>
                ) : (
                  <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    style={{ transform: "rotate(38deg)" }}
                  >
                    <line x1="12" y1="17" x2="12" y2="22" />
                    <path d="M5 17h14v-1.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V6h1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4h1v4.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24Z" />
                  </svg>
                )}
              </Button>

              <Button variant="ghost" size="icon-xs"
                type="button"
                className={`kr-pro-icon-btn${isLockedHidden ? " active" : ""}`}
                title={t("stage.topBarLockHideBtnTitle")}
                aria-label={t("stage.topBarLockHideBtnTitle")}
                aria-pressed={isLockedHidden}
                onClick={handleToggleTopBarLockHide}
              >
                <svg
                  width="14"
                  height="14"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.95"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <path d="M17.94 17.94A10.07 10.07 0 0 1 12 20c-7 0-11-8-11-8a18.45 18.45 0 0 1 5.06-5.94" />
                  <path d="M9.9 4.24A9.12 9.12 0 0 1 12 4c7 0 11 8 11 8a18.5 18.5 0 0 1-2.16 3.19" />
                  <line x1="1" y1="1" x2="23" y2="23" />
                </svg>
              </Button>

              <Button variant="ghost" size="icon-xs"
                type="button"
                className="kr-pro-icon-btn"
                title={isFullscreen ? t("stage.exitFullscreenBtn") : t("stage.fullscreenBtn")}
                aria-label={isFullscreen ? t("stage.exitFullscreenBtn") : t("stage.fullscreenBtn")}
                onClick={onToggleFullscreen}
              >
                {isFullscreen ? (
                  <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <path d="M8 3v3a2 2 0 0 1-2 2H3m18 0h-3a2 2 0 0 1-2-2V3m0 18v-3a2 2 0 0 1 2-2h3M3 16h3a2 2 0 0 1 2 2v3" />
                  </svg>
                ) : (
                  <svg
                    width="14"
                    height="14"
                    viewBox="0 0 24 24"
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="2"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                  >
                    <path d="M8 3H5a2 2 0 0 0-2 2v3m18 0V5a2 2 0 0 0-2-2h-3m0 18h3a2 2 0 0 0 2-2v-3M3 16v3a2 2 0 0 0 2 2h3" />
                  </svg>
                )}
              </Button>

              <Button variant="default" size="xs"
                type="button"
                className={`kr-pro-control-btn${openMenu === "control" ? " active" : ""}`}
                aria-expanded={openMenu === "control"}
                title={t("stage.proControlCenterTooltip")}
                onClick={() =>
                  setOpenMenu((prev) => (prev === "control" ? "none" : "control"))
                }
              >
                <svg
                  width="14"
                  height="14"
                  viewBox="0 0 24 24"
                  fill="none"
                  stroke="currentColor"
                  strokeWidth="1.9"
                  strokeLinecap="round"
                  strokeLinejoin="round"
                >
                  <rect x="3" y="4" width="18" height="6" rx="3" />
                  <circle cx="8" cy="7" r="1.3" fill="currentColor" />
                  <rect x="3" y="14" width="18" height="6" rx="3" />
                  <circle cx="16" cy="17" r="1.3" fill="currentColor" />
                </svg>
                <span>{t("stage.proControlCenterBtn")}</span>
              </Button>

              {/* KuKu Pro Desktop Control Center Popover */}
              {openMenu === "control" && (
                <Tabs defaultValue="picture" className="kr-pro-popover kr-pro-control-popover ku-stage-panel">
                  <TabsList aria-label={t("stage.proControlCenterBtn")} className="w-full">
                    <TabsTrigger value="picture">{t("desk.stagePicture")}</TabsTrigger>
                    <TabsTrigger value="pointer">{t("desk.stagePointer")}</TabsTrigger>
                    <TabsTrigger value="keys">{t("desk.stageKeys")}</TabsTrigger>
                    <TabsTrigger value="privacy">{t("desk.stagePrivacy")}</TabsTrigger>
                  </TabsList>
                  {/* 1. Stream Quality & FPS */}
                  <TabsContent forceMount value="picture" className="kr-pro-cc-section">
                    <div className="kr-pro-cc-head">
                      <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                        <span>{t("stage.proSectionStream")}</span>
                        {dataSaver && (
                          <span
                            style={{
                              fontSize: 10,
                              padding: "1px 6px",
                              borderRadius: 999,
                              background: "var(--accent-soft, rgba(14, 165, 233, 0.16))",
                              color: "var(--accent-text, #38bdf8)",
                              fontWeight: 600,
                            }}
                          >
                            {t("stage.dataSaverShortBadge")}
                          </span>
                        )}
                      </span>
                      <Button variant="ghost" size="xs"
                        type="button"
                        className={`kr-pro-mini-toggle${showHudStats ? " active" : ""}`}
                        onClick={onToggleShowHudStats}
                      >
                        {t("stage.proHudStatsToggle")}
                      </Button>
                    </div>

                    <div className="kr-pro-seg-row kr-pro-seg-row--quality">
                      {(
                        [
                          {
                            id: "auto" as StreamQualityPreset,
                            label: t("stage.proQualityAutoShort"),
                            active: qualityPreset === "auto",
                          },
                          {
                            id: "p720" as StreamQualityPreset,
                            label: "720P",
                            active:
                              qualityPreset === "p720" ||
                              qualityPreset === "smooth" ||
                              qualityPreset === "low" ||
                              qualityPreset === "ultra_low",
                          },
                          {
                            id: "p1080" as StreamQualityPreset,
                            label: "1080P",
                            active: qualityPreset === "p1080" || qualityPreset === "balanced",
                          },
                          {
                            id: "p15k" as StreamQualityPreset,
                            label: "1.5K",
                            active: qualityPreset === "p15k",
                          },
                          {
                            id: "p2k" as StreamQualityPreset,
                            label: "2K",
                            active: qualityPreset === "p2k",
                          },
                          {
                            id: "p3k" as StreamQualityPreset,
                            label: "3K",
                            active: qualityPreset === "p3k",
                          },
                          {
                            id: "p4k" as StreamQualityPreset,
                            label: "4K",
                            active: qualityPreset === "p4k" || qualityPreset === "ultra",
                          },
                          {
                            id: "original" as StreamQualityPreset,
                            label: t("stage.proQualityOriginalShort"),
                            active: qualityPreset === "original",
                          },
                        ]
                      ).map((q) => (
                        <Button variant="ghost" size="xs"
                          key={q.id}
                          type="button"
                          disabled={!isTargetRunning}
                          className={`kr-pro-seg-btn${q.active ? " active" : ""}`}
                          onClick={() => applyPreset(q.id)}
                        >
                          {q.label}
                        </Button>
                      ))}
                    </div>

                    <div className="kr-pro-seg-row">
                      <Button variant="ghost" size="xs"
                        type="button"
                        disabled={!isTargetRunning}
                        className={`kr-pro-seg-btn${fpsAuto ? " active" : ""}`}
                        onClick={() => onChangeTargetFps?.(null)}
                      >
                        {t("stage.fpsDynamicShort")}
                      </Button>
                      {([30, 60, 90, 120, 144] as const).map((fpsVal) => {
                        const fpsList = [30, 60, 90, 120, 144] as const;
                        const activeFpsChip = fpsList.reduce((best, cur) =>
                          Math.abs(cur - targetFps) < Math.abs(best - targetFps) ? cur : best
                        );
                        const isChipActive = !fpsAuto && activeFpsChip === fpsVal;
                        return (
                          <Button variant="ghost" size="xs"
                            key={fpsVal}
                            type="button"
                            disabled={!isTargetRunning}
                            className={`kr-pro-seg-btn${isChipActive ? " active" : ""}`}
                            onClick={() => onChangeTargetFps?.(fpsVal)}
                          >
                            {fpsVal}
                          </Button>
                        );
                      })}
                    </div>

                    {onChangePreferredCodec && (() => {
                      const codecSupport = supportedCodecs ?? {
                        h264: true,
                        hevc: true,
                        av1: false,
                        vp9: false,
                      };
                      const options: Array<{
                        value: PreferredVideoCodec;
                        label: string;
                        supported: boolean;
                      }> = [
                        { value: "auto", label: t("stage.videoCodecAuto"), supported: true },
                        { value: "h264", label: "H.264", supported: true },
                        { value: "hevc", label: "H.265", supported: codecSupport.hevc },
                        { value: "av1", label: "AV1", supported: codecSupport.av1 },
                        { value: "vp9", label: "VP9", supported: codecSupport.vp9 },
                      ];
                      const selectedUnsupported =
                        preferredCodec !== "auto" &&
                        preferredCodec !== "h264" &&
                        !codecSupport[preferredCodec];
                      return (
                        <div className="kr-pro-inline-col" style={{ gap: 4 }}>
                          <div className="kr-pro-seg-row" style={{ flexWrap: "wrap" }}>
                            {options.map((opt) => (
                              <Button
                                variant="ghost"
                                size="xs"
                                key={opt.value}
                                type="button"
                                disabled={!isTargetRunning || !opt.supported}
                                aria-pressed={preferredCodec === opt.value}
                                title={
                                  !opt.supported
                                    ? t("stage.videoCodecUnsupportedHint")
                                    : opt.value === "auto"
                                      ? t("stage.videoCodecAutoHint")
                                      : opt.label
                                }
                                className={`kr-pro-seg-btn${preferredCodec === opt.value ? " active" : ""}`}
                                style={!opt.supported ? { opacity: 0.45 } : undefined}
                                onClick={() => onChangePreferredCodec(opt.value)}
                              >
                                {opt.label}
                              </Button>
                            ))}
                          </div>
                          {(selectedUnsupported ||
                            (preferredCodec === "auto" && activeCodecLabel)) && (
                            <span
                              style={{
                                fontSize: 10.5,
                                color: selectedUnsupported
                                  ? "#f59e0b"
                                  : "var(--text-muted)",
                                lineHeight: 1.35,
                                display: "flex",
                                justifyContent: "space-between",
                                alignItems: "center",
                                gap: 6,
                              }}
                            >
                              <span>
                                {selectedUnsupported
                                  ? t("stage.videoCodecUnsupportedHint")
                                  : t("stage.videoCodecLabel")}
                              </span>
                              {!selectedUnsupported && activeCodecLabel && (
                                <span
                                  style={{
                                    fontVariantNumeric: "tabular-nums",
                                    fontWeight: 600,
                                    color: "var(--text-secondary)",
                                  }}
                                >
                                  {activeCodecLabel}
                                </span>
                              )}
                            </span>
                          )}
                        </div>
                      );
                    })()}

                    {onChangeVideoDecoderMode && (
                      <div className="kr-pro-inline-col" style={{ gap: 4 }}>
                        <span
                          style={{
                            fontSize: 10.5,
                            color: "var(--text-muted)",
                            lineHeight: 1.35,
                          }}
                        >
                          {t("stage.videoDecoderLabel")}
                        </span>
                        <div className="kr-pro-seg-row" style={{ flexWrap: "wrap" }}>
                          {(
                            [
                              { value: "auto", label: t("stage.videoDecoderAutoShort") },
                              { value: "hardware", label: t("stage.videoDecoderHardwareShort") },
                              { value: "software", label: t("stage.videoDecoderSoftwareShort") },
                            ] as Array<{ value: VideoDecoderMode; label: string }>
                          ).map((opt) => (
                            <Button
                              variant="ghost"
                              size="xs"
                              key={opt.value}
                              type="button"
                              disabled={!isTargetRunning}
                              aria-pressed={videoDecoderMode === opt.value}
                              title={t("stage.videoDecoderHint")}
                              className={`kr-pro-seg-btn${videoDecoderMode === opt.value ? " active" : ""}`}
                              onClick={() => onChangeVideoDecoderMode(opt.value)}
                            >
                              {opt.label}
                            </Button>
                          ))}
                        </div>
                      </div>
                    )}

                    {isDesktopTarget &&
                      activeTarget &&
                      activeTarget.id !== "all" &&
                      !isAllDisplaysTarget(activeTarget) && (
                      <>
                        <div className="kr-pro-inline-row">
                          <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                            {t("stage.proHostDisplayResLabel")}
                          </span>
                          {(() => {
                            const cur = matchedModes?.current ?? activeTarget.resolution;
                            const orig = matchedModes?.original ?? activeTarget.resolution;
                            const modes = matchedModes?.modes ?? [
                              { width: orig[0], height: orig[1], is_native: true },
                            ];
                            const hasCurrentInList =
                              (cur[0] === orig[0] && cur[1] === orig[1]) ||
                              modes.some((m) => m.width === cur[0] && m.height === cur[1]);
                            const selectVal = fitWindowResolution
                              ? "fit_window"
                              : cur[0] === orig[0] && cur[1] === orig[1]
                                ? "restore"
                                : `${cur[0]}x${cur[1]}`;
                            const resOptions = [
                              {
                                value: "fit_window",
                                label: fitWindowResolution
                                  ? t("stage.proHostDisplayResFitWindowActive", {
                                      w: cur[0],
                                      h: cur[1],
                                    })
                                  : t("stage.proHostDisplayResFitWindow"),
                              },
                              {
                                value: "restore",
                                label: t("stage.proHostDisplayResRestore", {
                                  w: orig[0],
                                  h: orig[1],
                                }),
                              },
                              ...(!fitWindowResolution && !hasCurrentInList
                                ? [
                                    {
                                      value: `${cur[0]}x${cur[1]}`,
                                      label: `${cur[0]}×${cur[1]}${effectiveHiDpiEnabled ? " (HiDPI)" : ""}`,
                                    },
                                  ]
                                : []),
                              ...modes
                                .filter((m) => !(m.width === orig[0] && m.height === orig[1]))
                                .map((m) => ({
                                  value: `${m.width}x${m.height}`,
                                  label: `${m.width}×${m.height}${
                                    hostSupportsHiDpi &&
                                    m.has_hi_dpi &&
                                    (effectiveHiDpiEnabled || !m.has_lo_dpi)
                                      ? " (HiDPI)"
                                      : ""
                                  }`,
                                })),
                            ];
                            return (
                              <KrSelect
                                ariaLabel={t("stage.proHostDisplayResLabel")}
                                className="kr-input"
                                disabled={!isTargetRunning || switchingDisplayRes}
                                value={selectVal}
                                onChange={(val) => handleSelectHostDisplayRes(val)}
                                options={resOptions}
                                style={{
                                  height: 26,
                                  minHeight: 26,
                                  padding: "0 8px",
                                  fontSize: 11.5,
                                  width: 166,
                                }}
                              />
                            );
                          })()}
                        </div>

                        {systemScaleOptions.length > 1 && (
                          <>
                            <div className="kr-pro-inline-row">
                              <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                                {t("stage.systemScaleSectionTitle")}
                              </span>
                              <KrSelect
                                ariaLabel={t("stage.systemScaleSectionTitle")}
                                className="kr-input"
                                disabled={!isTargetRunning || switchingDisplayRes}
                                value={
                                  currentSystemScale != null
                                    ? String(currentSystemScale)
                                    : String(systemScaleOptions[0])
                                }
                                onChange={(raw) => {
                                  const nextPct = Number(raw);
                                  if (Number.isFinite(nextPct) && nextPct >= 100) {
                                    handleSelectHostSystemScale(nextPct);
                                  }
                                }}
                                options={systemScaleOptions.map((pct) => ({
                                  value: String(pct),
                                  label:
                                    recommendedSystemScale === pct
                                      ? `${pct}% (${t("stage.systemScaleRecommendedTag")})`
                                      : `${pct}%`,
                                }))}
                                style={{
                                  height: 26,
                                  minHeight: 26,
                                  padding: "0 8px",
                                  fontSize: 11.5,
                                  width: 166,
                                }}
                              />
                            </div>

                            {savedSystemScale?.applyOnConnect && (
                              <div
                                className="kr-pro-inline-row"
                                style={{
                                  padding: "3px 8px",
                                  borderRadius: 8,
                                  background: "rgba(59, 130, 246, 0.1)",
                                  border: "1px solid rgba(59, 130, 246, 0.25)",
                                }}
                              >
                                <span
                                  style={{
                                    fontSize: 11,
                                    color: "var(--accent, #60a5fa)",
                                    fontWeight: 550,
                                  }}
                                >
                                  {t("stage.systemScalePersistBadge", {
                                    pct: savedSystemScale.scalePercent,
                                  })}
                                </span>
                                <Button
                                  variant="ghost"
                                  size="xs"
                                  type="button"
                                  className="kr-pro-mini-toggle"
                                  onClick={() => {
                                    if (!activeHost || !activeTarget) return;
                                    setSystemScalePersistEnabled(false);
                                    clearSavedDisplaySystemScale(
                                      activeHost.host_id,
                                      activeTarget.id,
                                      isVirtualTarget
                                    );
                                    onShowToast?.(t("stage.systemScalePersistClearedToast"));
                                  }}
                                  style={{ height: 20, padding: "0 7px", fontSize: 10.5 }}
                                >
                                  {t("stage.resScopeClearRuleBtn")}
                                </Button>
                              </div>
                            )}
                          </>
                        )}

                        {savedDisplayResPolicy && (
                          <div
                            className="kr-pro-inline-row"
                            style={{
                              padding: "3px 8px",
                              borderRadius: 8,
                              background: "rgba(59, 130, 246, 0.1)",
                              border: "1px solid rgba(59, 130, 246, 0.25)",
                            }}
                          >
                            <span
                              style={{
                                fontSize: 11,
                                color: "var(--accent, #60a5fa)",
                                fontWeight: 550,
                              }}
                            >
                              {(() => {
                                const resLabel =
                                  savedDisplayResPolicy.kind === "fit_window"
                                    ? t("stage.proHostDisplayResFitWindow")
                                    : `${savedDisplayResPolicy.width}×${savedDisplayResPolicy.height}${
                                        savedDisplayResPolicy.hiDpi ? " (HiDPI)" : ""
                                      }`;
                                return savedDisplayResPolicy.scope === "on_connect"
                                  ? t("stage.resScopePolicyAutoPill", { res: resLabel })
                                  : t("stage.resScopePolicyPermPill", { res: resLabel });
                              })()}
                            </span>
                            {onClearDisplayResolutionPolicy && (
                              <Button variant="ghost" size="xs"
                                type="button"
                                className="kr-pro-mini-toggle"
                                onClick={onClearDisplayResolutionPolicy}
                                style={{ height: 20, padding: "0 7px", fontSize: 10.5 }}
                              >
                                {t("stage.resScopeClearRuleBtn")}
                              </Button>
                            )}
                          </div>
                        )}

                        {onChangeFitWindowResolution && (
                          <div className="kr-pro-inline-row">
                            <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                              {t("stage.fitWindowResToggleLabel")}
                            </span>
                            <Button variant="ghost" size="xs"
                              type="button"
                              aria-label="toggle-fit-window-resolution"
                              disabled={!isTargetRunning || switchingDisplayRes}
                              className={`kr-pro-mini-toggle${fitWindowResolution ? " active" : ""}`}
                              onClick={handleToggleFitWindowResolution}
                            >
                              {fitWindowResolution ? "ON" : "OFF"}
                            </Button>
                          </div>
                        )}

                        {showHostHiDpiRow && (
                          <div className="kr-pro-inline-row">
                            <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                              {t("stage.hiDpiToggleLabel")}
                            </span>
                            <Button variant="ghost" size="xs"
                              type="button"
                              aria-label="toggle-host-hidpi"
                              disabled={!isTargetRunning || switchingDisplayRes}
                              aria-disabled={isHiDpiUnsupportedOnMonitor || undefined}
                              className={`kr-pro-mini-toggle${
                                effectiveHiDpiEnabled && !isHiDpiUnsupportedOnMonitor
                                  ? " active"
                                  : ""
                              }`}
                              style={isHiDpiUnsupportedOnMonitor ? { opacity: 0.58 } : undefined}
                              onClick={handleToggleHostHiDpi}
                            >
                              {isHiDpiUnsupportedOnMonitor
                                ? t("stage.hiDpiUnsupportedBadge")
                                : effectiveHiDpiEnabled
                                ? "ON"
                                : "OFF"}
                            </Button>
                          </div>
                        )}
                      </>
                    )}

                    {onApplyStreamQuality && (
                      <div className="kr-pro-inline-row">
                        <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                          {t("stage.proBitrateCapLabel")}
                        </span>
                        <KrSelect
                          ariaLabel={t("stage.proBitrateCapLabel")}
                          className="kr-input"
                          disabled={!isTargetRunning}
                          value={customBitrateMbps != null ? String(customBitrateMbps) : ""}
                          onChange={(raw) => {
                            onApplyStreamQuality(
                              qualityPreset,
                              raw === "" ? null : Number(raw)
                            );
                          }}
                          style={{
                            height: 26,
                            minHeight: 26,
                            padding: "0 8px",
                            fontSize: 11.5,
                            width: 124,
                          }}
                          options={[
                            { value: "", label: t("stage.bitrateAuto") },
                            { value: "2", label: "2 Mbps" },
                            { value: "4", label: "4 Mbps" },
                            { value: "8", label: "8 Mbps" },
                            { value: "12", label: "12 Mbps" },
                            { value: "16", label: "16 Mbps" },
                            { value: "20", label: "20 Mbps" },
                            { value: "30", label: "30 Mbps" },
                            { value: "50", label: "50 Mbps" },
                          ]}
                        />
                      </div>
                    )}

                    {onToggleDataSaver && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
                        <div className="kr-pro-inline-row">
                          <span
                            style={{
                              fontSize: 11.5,
                              color: "var(--text-secondary)",
                              display: "inline-flex",
                              alignItems: "center",
                              gap: 6,
                            }}
                          >
                            <span>{t("stage.dataSaverToggle")}</span>
                            {dataSaver && (
                              <span
                                style={{
                                  fontSize: 10,
                                  padding: "1px 6px",
                                  borderRadius: 999,
                                  background: "var(--accent-soft, rgba(14, 165, 233, 0.16))",
                                  color: "var(--accent-text, #38bdf8)",
                                  fontWeight: 600,
                                }}
                              >
                                {t("stage.dataSaverIdleZeroBadge")}
                              </span>
                            )}
                          </span>
                          <Button
                            variant="ghost"
                            size="xs"
                            type="button"
                            aria-label="toggle-data-saver"
                            disabled={!isTargetRunning}
                            className={`kr-pro-mini-toggle${dataSaver ? " active" : ""}`}
                            onClick={onToggleDataSaver}
                          >
                            {dataSaver ? "ON" : "OFF"}
                          </Button>
                        </div>
                        <span
                          style={{
                            fontSize: 10.5,
                            color: "var(--text-muted)",
                            lineHeight: 1.35,
                          }}
                        >
                          {dataSaver ? t("stage.dataSaverHintOn") : t("stage.dataSaverHintOff")}
                        </span>
                        {dataSaver && preferYuv444 && (
                          <span
                            style={{
                              fontSize: 10.5,
                              color: "var(--accent-text, #38bdf8)",
                              lineHeight: 1.35,
                            }}
                          >
                            {t("stage.yuv444PausedByDataSaverHint")}
                          </span>
                        )}
                      </div>
                    )}

                    {onTogglePreferYuv444 && (() => {
                      const supportsYuv444 = Boolean(activeTarget?.capabilities.media?.supports_yuv444);
                      return (
                        <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
                          <div className="kr-pro-inline-row">
                            <span
                              style={{
                                fontSize: 11.5,
                                color: "var(--text-secondary)",
                                display: "inline-flex",
                                alignItems: "center",
                                gap: 6,
                              }}
                            >
                              <span>{t("stage.yuv444Toggle")}</span>
                              {yuv444StatusBadge && (
                                <span
                                  style={{
                                    fontSize: 10,
                                    padding: "1px 6px",
                                    borderRadius: 999,
                                    background: dataSaver
                                      ? "var(--accent-soft, rgba(14, 165, 233, 0.16))"
                                      : liveYuv444
                                      ? "rgba(34, 197, 94, 0.16)"
                                      : "rgba(245, 158, 11, 0.16)",
                                    color: dataSaver
                                      ? "var(--accent-text, #38bdf8)"
                                      : liveYuv444
                                      ? "#22c55e"
                                      : "#f59e0b",
                                    fontWeight: 600,
                                  }}
                                >
                                  {yuv444StatusBadge}
                                </span>
                              )}
                            </span>
                            <Button
                              variant="ghost"
                              size="xs"
                              type="button"
                              aria-label="toggle-yuv444"
                              disabled={!isTargetRunning || !supportsYuv444}
                              className={`kr-pro-mini-toggle${
                                preferYuv444 && supportsYuv444 ? " active" : ""
                              }`}
                              style={!supportsYuv444 ? { opacity: 0.58 } : undefined}
                              onClick={onTogglePreferYuv444}
                            >
                              {preferYuv444 && supportsYuv444 ? "ON" : "OFF"}
                            </Button>
                          </div>
                          <span
                            style={{
                              fontSize: 10.5,
                              color: "var(--text-muted)",
                              lineHeight: 1.35,
                            }}
                          >
                            {supportsYuv444
                              ? t("stage.yuv444Hint")
                              : t("stage.yuv444UnsupportedHint")}
                          </span>
                        </div>
                      );
                    })()}
                    {onToggleHybridGfx && (() => {
                      const supportsHybridGfx = Boolean(
                        activeTarget?.capabilities.media?.supports_hybrid_gfx_v1 ||
                          activeTarget?.capabilities.media?.supports_pure_tile_lite
                      );
                      return (
                        <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
                          <div className="kr-pro-inline-row">
                            <span
                              style={{
                                fontSize: 11.5,
                                color: "var(--text-secondary)",
                                display: "inline-flex",
                                alignItems: "center",
                                gap: 6,
                                flexWrap: "wrap",
                              }}
                            >
                              <span>{t("stage.hybridGfxToggle")}</span>
                              <span
                                style={{
                                  fontSize: 10,
                                  padding: "1px 6px",
                                  borderRadius: 999,
                                  background: liveHybridGfxActive
                                    ? "rgba(34, 197, 94, 0.16)"
                                    : "var(--accent-soft, rgba(14, 165, 233, 0.14))",
                                  color: liveHybridGfxActive
                                    ? "#22c55e"
                                    : "var(--accent-text, #38bdf8)",
                                  fontWeight: 600,
                                }}
                              >
                                {liveHybridGfxActive
                                  ? `${t("stage.hybridGfxBadgeActive")} ${Math.round(hybridSharpCoveragePct)}%${
                                      hybridTileKbps > 0 ? ` · ${hybridTileKbps} kbps` : ""
                                    }`
                                  : t("stage.hybridGfxBadgeLabs")}
                              </span>
                            </span>
                            <Button
                              variant="ghost"
                              size="xs"
                              type="button"
                              aria-label="toggle-hybrid-gfx"
                              disabled={!isTargetRunning || !supportsHybridGfx}
                              className={`kr-pro-mini-toggle${
                                hybridGfxEnabled && supportsHybridGfx ? " active" : ""
                              }`}
                              style={!supportsHybridGfx ? { opacity: 0.58 } : undefined}
                              onClick={onToggleHybridGfx}
                            >
                              {hybridGfxEnabled && supportsHybridGfx ? "ON" : "OFF"}
                            </Button>
                          </div>
                          <span
                            style={{
                              fontSize: 10.5,
                              color: "var(--text-muted)",
                              lineHeight: 1.35,
                            }}
                          >
                            {supportsHybridGfx
                              ? t("stage.hybridGfxHint")
                              : t("stage.hybridGfxUnsupportedHint")}
                          </span>
                        </div>
                      );
                    })()}
                    {(() => {
                      const rotDeg = normalizeStageRotationDeg(cssRotated90);
                      const displayDeg = rotDeg === -90 ? 270 : rotDeg;
                      const supportsVmLifecycle = Boolean(
                        activeTarget?.capabilities.android?.supports_vm_lifecycle
                      );
                      const useLocalRotate = Boolean(
                        onToggleRotateScreen && (isDesktopTarget || !supportsVmLifecycle)
                      );
                      if (!useLocalRotate && !supportsVmLifecycle) return null;
                      return (
                        <div className="kr-pro-inline-row">
                          <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                            {t("stage.proRotateScreen")}
                          </span>
                          <Button
                            variant="ghost"
                            size="xs"
                            type="button"
                            disabled={!useLocalRotate && (!isTargetRunning || viewOnlyMode)}
                            className={`kr-pro-mini-toggle${rotDeg !== 0 ? " active" : ""}`}
                            onClick={() => {
                              if (useLocalRotate && onToggleRotateScreen) {
                                onToggleRotateScreen();
                              } else {
                                onSendNav("rotate");
                              }
                            }}
                          >
                            {useLocalRotate
                              ? t("stage.proRotateScreenAngle", { deg: displayDeg })
                              : t("stage.proRotate90")}
                          </Button>
                        </div>
                      );
                    })()}
                  </TabsContent>

                  {/* 2. Pointer & Input Mode */}
                  <TabsContent forceMount value="pointer" className="kr-pro-cc-section">
                    <div className="kr-pro-cc-head">
                      <span>{t("stage.proSectionInput")}</span>
                    </div>
                    <div className="kr-pro-inline-row">
                      <span style={{ fontSize: 11.5, color: "var(--text-secondary)" }}>
                        {t("proHome.floatingBallToggle")}
                      </span>
                      <Button
                        variant="ghost"
                        size="xs"
                        type="button"
                        aria-label="toggle-floating-ball"
                        disabled={isLockedHidden && floatingBallEnabled}
                        title={
                          isLockedHidden && floatingBallEnabled
                            ? t("proHome.fbLockedHint")
                            : undefined
                        }
                        className={`kr-pro-mini-toggle${floatingBallEnabled ? " active" : ""}`}
                        onClick={handleToggleFloatingBall}
                      >
                        {floatingBallEnabled ? "ON" : "OFF"}
                      </Button>
                    </div>
                    <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                      <span style={{ fontSize: 11, color: "var(--text-muted)", fontWeight: 600 }}>
                        {t("stage.topBarModeLabel")}
                      </span>
                      <div className="kr-pro-seg-row">
                        {(
                          [
                            { id: "auto" as StageTopBarMode, label: t("stage.topBarModeAuto") },
                            { id: "pinned" as StageTopBarMode, label: t("stage.topBarModePinned") },
                            { id: "auto_hide" as StageTopBarMode, label: t("stage.topBarModeAutoHide") },
                            {
                              id: "locked_hidden" as StageTopBarMode,
                              label: t("stage.topBarModeLockedHidden"),
                            },
                          ]
                        ).map((opt) => (
                          <Button variant="ghost" size="xs"
                            key={opt.id}
                            type="button"
                            className={`kr-pro-seg-btn${topBarMode === opt.id ? " active" : ""}`}
                            onClick={() => handleSelectTopBarMode(opt.id)}
                          >
                            {opt.label}
                          </Button>
                        ))}
                      </div>
                    </div>
                    {isDesktopTarget && (onChangeDesktopCursorMode || onToggleRelativeMouse) && (
                      onChangeDesktopCursorMode ? (
                        <div className="kr-pro-seg-row">
                          {(
                            [
                              { mode: "smart" as const, label: t("stage.mouseModeSmartShort") },
                              { mode: "controller" as const, label: t("stage.mouseModeControllerShort") },
                              { mode: "locked" as const, label: t("stage.mouseModeLockedShort") },
                            ] as const
                          ).map((opt) => (
                            <Button
                              key={opt.mode}
                              variant="ghost"
                              size="xs"
                              type="button"
                              className={`kr-pro-seg-btn${desktopCursorMode === opt.mode ? " active" : ""}`}
                              onClick={() => {
                                onChangeDesktopCursorMode(opt.mode);
                                if (opt.mode === "locked") {
                                  setOpenMenu("none");
                                }
                              }}
                            >
                              {opt.label}
                            </Button>
                          ))}
                        </div>
                      ) : (
                        <div className="kr-pro-seg-row">
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-seg-btn${!relativeMouseLocked ? " active" : ""}`}
                            onClick={() => {
                              if (relativeMouseLocked) {
                                onToggleRelativeMouse?.();
                              }
                            }}
                          >
                            {t("stage.mouseModeControllerShort")}
                          </Button>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-seg-btn${relativeMouseLocked ? " active" : ""}`}
                            onClick={() => {
                              if (!relativeMouseLocked) {
                                onToggleRelativeMouse?.();
                                setOpenMenu("none");
                              }
                            }}
                          >
                            {t("stage.mouseModeLockedShort")}
                          </Button>
                        </div>
                      )
                    )}
                    {isDesktopTarget && onChangeStageScaleMode && (
                      <>
                        <div
                          className="kr-pro-seg-row"
                          style={{
                            display: "grid",
                            gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                          }}
                        >
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-seg-btn${stageScaleMode === "adaptive" ? " active" : ""}`}
                            onClick={() => onChangeStageScaleMode("adaptive")}
                          >
                            {t("stage.scaleAdaptiveBtn")}
                          </Button>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-seg-btn${stageScaleMode === "cover" ? " active" : ""}`}
                            onClick={() => onChangeStageScaleMode("cover")}
                          >
                            {t("stage.scaleCover")}
                          </Button>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-seg-btn${stageScaleMode === "stretch" ? " active" : ""}`}
                            onClick={() => onChangeStageScaleMode("stretch")}
                          >
                            {t("stage.scaleStretchBtn")}
                          </Button>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-seg-btn${stageScaleMode === "actual_1_1" ? " active" : ""}`}
                            onClick={() => onChangeStageScaleMode("actual_1_1")}
                          >
                            {t("stage.scaleActual1To1Btn")}
                          </Button>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-seg-btn${stageScaleMode === "custom" ? " active" : ""}`}
                            style={{ gridColumn: "1 / -1" }}
                            onClick={() => onChangeStageScaleMode("custom")}
                          >
                            {t("stage.scaleCustomBtn")}
                          </Button>
                        </div>
                        {stageScaleMode === "cover" && (
                          <div style={{ fontSize: 10.5, color: "var(--text-muted)", lineHeight: 1.35 }}>
                            {t("stage.scaleCoverHint")}
                          </div>
                        )}
                        {stageScaleMode === "custom" && onChangeCustomPhysicalScale && (
                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            <div className="kr-pro-tile-grid-3">
                              {STAGE_CUSTOM_SCALE_PRESETS.map((preset) => {
                                const activePreset = Math.abs(customPhysicalScale - preset) < 0.02;
                                return (
                                  <Button variant="outline" size="xs"
                                    key={preset}
                                    type="button"
                                    className={`kr-pro-chip-btn${activePreset ? " active" : ""}`}
                                    onClick={() => onChangeCustomPhysicalScale(preset)}
                                  >
                                    {Math.round(preset * 100)}%
                                  </Button>
                                );
                              })}
                            </div>
                            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                              <span style={{ fontSize: 11, color: "var(--text-secondary)", minWidth: 42 }}>
                                {Math.round(customPhysicalScale * 100)}%
                              </span>
                              <Slider
                                aria-label={t("desk.screenScale")}
                                min={25}
                                max={300}
                                step={5}
                                value={[Math.round(customPhysicalScale * 100)]}
                                onValueChange={([next]) =>
                                  onChangeCustomPhysicalScale(next / 100)
                                }
                                style={{ flex: 1 }}
                              />
                            </div>
                          </div>
                        )}
                      </>
                    )}
                    {isDesktopTarget && onDesktopSpeed && (
                      <div className="kr-pro-inline-row" style={{ gap: 6 }}>
                        <span style={{ fontSize: 11.5, color: "var(--text-secondary)", whiteSpace: "nowrap" }}>
                          {t("stage.pointerSpeedLabel", { speed: effDesktopSpeed.toFixed(1) })}
                        </span>
                        <div style={{ display: "flex", alignItems: "center", gap: 6, marginLeft: "auto" }}>
                          <Slider
                            aria-label={t("stage.pointerSpeedLabel", { speed: effDesktopSpeed.toFixed(1) })}
                            min={0.2}
                            max={10.0}
                            step={0.1}
                            value={[Math.min(10.0, Math.max(0.2, effDesktopSpeed))]}
                            onValueChange={([next]) =>
                              onDesktopSpeed(Math.round(next * 10) / 10)
                            }
                            style={{ width: 96 }}
                          />
                          <input
                            type="number"
                            min={0.2}
                            max={20.0}
                            step={0.1}
                            value={speedDraft}
                            title={t("stage.desktopRelativeSpeedInputTitle")}
                            aria-label={t("stage.desktopRelativeSpeedInputTitle")}
                            onFocus={(e) => {
                              speedInputFocusedRef.current = true;
                              e.currentTarget.select();
                            }}
                            onChange={(e) => {
                              const nextRaw = e.target.value;
                              setSpeedDraft(nextRaw);
                              const parsed = Number(nextRaw);
                              if (
                                nextRaw.trim() !== "" &&
                                Number.isFinite(parsed) &&
                                parsed >= 0.2 &&
                                parsed <= 20.0
                              ) {
                                onDesktopSpeed(Math.round(parsed * 10) / 10);
                              }
                            }}
                            onBlur={() => {
                              speedInputFocusedRef.current = false;
                              commitSpeedDraft(speedDraft, true);
                            }}
                            onKeyDown={(e) => {
                              if (e.key === "Enter") {
                                e.preventDefault();
                                commitSpeedDraft(speedDraft, true);
                                e.currentTarget.blur();
                              }
                            }}
                            style={{
                              width: 54,
                              height: 24,
                              padding: "0 5px",
                              fontSize: 11.5,
                              fontVariantNumeric: "tabular-nums",
                              borderRadius: "var(--radius-sm, 6px)",
                              border: "1px solid var(--border)",
                              background: "var(--background)",
                              color: "var(--foreground)",
                              textAlign: "right",
                            }}
                          />
                        </div>
                      </div>
                    )}
                    <div className="kr-pro-tile-grid-2">
                      {onToggleOneToOneFullscreen && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-tile-btn${isOneToOneFullscreen ? " active" : ""}`}
                          title={
                            isOneToOneFullscreen
                              ? t("stage.exitOneToOneFullscreenTitle")
                              : t("stage.oneToOneFullscreenTitle")
                          }
                          onClick={() => {
                            onToggleOneToOneFullscreen();
                            setOpenMenu("none");
                          }}
                        >
                          {t("stage.oneToOneFullscreenMenuBtn")}
                        </Button>
                      )}

                      {isDesktopTarget && onToggleHandTool && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-tile-btn${handToolActive || spacePanHeld ? " active" : ""}`}
                          onClick={onToggleHandTool}
                        >
                          {t("stage.handPanTileBtn")}
                        </Button>
                      )}

                      {isDesktopTarget && onToggleMinimap && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-tile-btn${minimapEnabled ? " active" : ""}`}
                          onClick={onToggleMinimap}
                        >
                          {t("stage.minimapToggleLabel")}
                        </Button>
                      )}

                      {onToggleViewOnlyMode && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-tile-btn${viewOnlyMode ? " active" : ""}`}
                          onClick={onToggleViewOnlyMode}
                        >
                          {t("stage.proViewOnly")}
                        </Button>
                      )}

                      {isDesktopTarget ? (
                        isMacTarget && !isLocalMacClient() && onToggleWinToMacModifierMap ? (() => {
                          const effMap = winToMacModifierMap ?? DEFAULT_WIN_TO_MAC_MODIFIER_MAP;
                          const preset = detectWinToMacModifierPreset(effMap);
                          const symbolForTarget = (target: MacModifierTarget): string =>
                            target === "control" ? "⌃" : target === "option" ? "⌥" : "⌘";
                          const labelKey =
                            preset === "default"
                              ? "stage.proWinToMacDefault"
                              : preset === "physical_mac"
                              ? "stage.proWinToMacPhysical"
                              : preset === "direct"
                              ? "stage.proWinToMacDirect"
                              : "stage.proWinToMacCustom";
                          const titleText =
                            preset === "default"
                              ? t("stage.proWinToMacDefaultDesc")
                              : preset === "physical_mac"
                              ? t("stage.proWinToMacPhysicalDesc")
                              : preset === "direct"
                              ? t("stage.proWinToMacDirectDesc")
                              : t("stage.proWinToMacCustomDesc", {
                                  ctrl: symbolForTarget(effMap.ctrl),
                                  meta: symbolForTarget(effMap.meta),
                                  alt: symbolForTarget(effMap.alt),
                                });
                          return (
                            <Button variant="ghost" size="xs"
                              type="button"
                              className={`kr-pro-tile-btn${preset !== "direct" ? " active" : ""}`}
                              title={titleText}
                              onClick={onToggleWinToMacModifierMap}
                            >
                              {t(labelKey)}
                            </Button>
                          );
                        })() : !isMacTarget && isLocalMacClient() && onToggleSmartMacWinMap ? (() => {
                          const effKeymapMode: MacWinKeymapMode =
                            macWinKeymapMode ?? (smartMacWinMap ? "smart_hybrid" : "direct");
                          const keymapLabelKey =
                            effKeymapMode === "smart_hybrid"
                              ? "stage.proSmartKeymapHybrid"
                              : effKeymapMode === "swap_cmd_ctrl"
                              ? "stage.proSmartKeymapSwap"
                              : "stage.proSmartKeymapDirect";
                          const keymapDescKey =
                            effKeymapMode === "smart_hybrid"
                              ? "stage.proSmartKeymapHybridDesc"
                              : effKeymapMode === "swap_cmd_ctrl"
                              ? "stage.proSmartKeymapSwapDesc"
                              : "stage.proSmartKeymapDirectDesc";
                          return (
                            <Button variant="ghost" size="xs"
                              type="button"
                              className={`kr-pro-tile-btn${effKeymapMode !== "direct" ? " active" : ""}`}
                              title={t(keymapDescKey)}
                              onClick={onToggleSmartMacWinMap}
                            >
                              {t(keymapLabelKey)}
                            </Button>
                          );
                        })() : null
                      ) : (
                        onToggleKeymapMaster && (
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-tile-btn${activeKeymap ? " active" : ""}`}
                            onClick={onToggleKeymapMaster}
                          >
                            {activeKeymap
                              ? t("drawer.activeKeymapBtn")
                              : t("drawer.activateKeymapBtn")}
                          </Button>
                        )
                      )}

                      {onToggleTouchKeymap && (
                        <>
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-tile-btn${touchKeymapEnabled ? " active" : ""}`}
                            title={t("touchKeymap.titleDesc")}
                            onClick={onToggleTouchKeymap}
                          >
                            {t("touchKeymap.title")}
                          </Button>
                          {onOpenTouchKeymapEditor && (
                            <Button variant="ghost" size="xs"
                              type="button"
                              className="kr-pro-tile-btn"
                              onClick={() => {
                                setOpenMenu("none");
                                onOpenTouchKeymapEditor();
                              }}
                            >
                              {t("touchKeymap.editLayout")}
                            </Button>
                          )}
                          {onOpenTouchKeymapPlans && (
                            <Button variant="ghost" size="xs"
                              type="button"
                              className="kr-pro-tile-btn"
                              onClick={() => {
                                setOpenMenu("none");
                                onOpenTouchKeymapPlans();
                              }}
                            >
                              {t("touchKeymap.plansAndShare")}
                            </Button>
                          )}
                        </>
                      )}

                      {isDesktopTarget && onToggleCaptureSystemShortcuts && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-tile-btn${captureSystemShortcuts ? " active" : ""}`}
                          title={t("stage.proSystemKeyGrabDesc")}
                          onClick={onToggleCaptureSystemShortcuts}
                        >
                          {t("stage.proSystemKeyGrab")}
                        </Button>
                      )}

                      {onToggleTrackpadGesturePassthrough && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-tile-btn${trackpadGesturePassthrough ? " active" : ""}`}
                          title={t("stage.proTrackpadPassthroughDesc")}
                          onClick={onToggleTrackpadGesturePassthrough}
                        >
                          {t("stage.proTrackpadPassthrough")}
                        </Button>
                      )}

                      {isDesktopTarget &&
                        activeTarget?.capabilities.desktop?.supports_hide_host_cursor !== false &&
                        onToggleHostCursorHidden && (
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-tile-btn${hostCursorHidden ? " active" : ""}`}
                            title={t("stage.hideHostCursorDesc")}
                            onClick={onToggleHostCursorHidden}
                          >
                            {t("stage.hideHostCursorBtn")}
                          </Button>
                        )}

                      {(() => {
                        const rotDeg = normalizeStageRotationDeg(cssRotated90);
                        const displayDeg = rotDeg === -90 ? 270 : rotDeg;
                        const supportsVmLifecycle = Boolean(
                          activeTarget?.capabilities.android?.supports_vm_lifecycle
                        );
                        const useLocalRotate = Boolean(
                          onToggleRotateScreen && (isDesktopTarget || !supportsVmLifecycle)
                        );
                        return (
                          <Button variant="ghost" size="xs"
                            type="button"
                            className={`kr-pro-tile-btn${rotDeg !== 0 ? " active" : ""}`}
                            disabled={!useLocalRotate && (!isTargetRunning || viewOnlyMode)}
                            onClick={() => {
                              if (useLocalRotate && onToggleRotateScreen) {
                                onToggleRotateScreen();
                              } else {
                                onSendNav("rotate");
                              }
                            }}
                          >
                            {useLocalRotate
                              ? t("stage.proRotateScreenAngle", { deg: displayDeg })
                              : t("stage.proRotate90")}
                          </Button>
                        );
                      })()}
                    </div>
                  </TabsContent>

                  {/* 3. Quick System Shortcuts */}
                  <TabsContent forceMount value="keys" className="kr-pro-cc-section">
                    <div className="kr-pro-cc-head">
                      <span>{t("stage.proSectionShortcuts")}</span>
                      {isDesktopTarget && (onToggleStickyModifier || onTapVirtualHidKey) && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-mini-toggle${virtualKeysOpen ? " active" : ""}`}
                          onClick={() => setVirtualKeysOpen((v) => !v)}
                        >
                          {t("stage.proVirtualKeysToggle")}
                        </Button>
                      )}
                    </div>

                    {isDesktopTarget ? (
                      <>
                        <div className="kr-pro-tile-grid-3">
                          <Button variant="outline" size="xs"
                            type="button"
                            className="kr-pro-chip-btn"
                            onClick={() => {
                              onSendKeyCombo?.(isMacTarget ? "cmd_space" : "task_manager");
                              setOpenMenu("none");
                            }}
                          >
                            {isMacTarget
                              ? t("stage.desktopSpotlight")
                              : t("stage.desktopTaskMgr")}
                          </Button>
                          <Button variant="outline" size="xs"
                            type="button"
                            className="kr-pro-chip-btn"
                            onClick={() => {
                              onSendKeyCombo?.(isMacTarget ? "cmd+tab" : "alt_tab");
                              setOpenMenu("none");
                            }}
                          >
                            {t("stage.desktopSwitchApp")}
                          </Button>
                          <Button variant="outline" size="xs"
                            type="button"
                            className="kr-pro-chip-btn"
                            onClick={() => {
                              onSendKeyCombo?.("win_d");
                              setOpenMenu("none");
                            }}
                          >
                            {t("stage.desktopShowDesktop")}
                          </Button>
                          {isMacTarget && (
                            <>
                              <Button variant="outline" size="xs"
                                type="button"
                                className="kr-pro-chip-btn"
                                onClick={() => {
                                  onSendKeyCombo?.("space_left");
                                  setOpenMenu("none");
                                }}
                              >
                                {t("stage.macSpaceLeft")}
                              </Button>
                              <Button variant="outline" size="xs"
                                type="button"
                                className="kr-pro-chip-btn"
                                onClick={() => {
                                  onSendKeyCombo?.("mission_control");
                                  setOpenMenu("none");
                                }}
                              >
                                {t("stage.macMissionControl")}
                              </Button>
                              <Button variant="outline" size="xs"
                                type="button"
                                className="kr-pro-chip-btn"
                                onClick={() => {
                                  onSendKeyCombo?.("space_right");
                                  setOpenMenu("none");
                                }}
                              >
                                {t("stage.macSpaceRight")}
                              </Button>
                              <Button variant="outline" size="xs"
                                type="button"
                                className="kr-pro-chip-btn"
                                onClick={() => {
                                  onSendKeyCombo?.("app_expose");
                                  setOpenMenu("none");
                                }}
                              >
                                {t("stage.macAppExpose")}
                              </Button>
                              <Button variant="outline" size="xs"
                                type="button"
                                className="kr-pro-chip-btn"
                                onClick={() => {
                                  onSendKeyCombo?.("launchpad");
                                  setOpenMenu("none");
                                }}
                              >
                                {t("stage.macLaunchpad")}
                              </Button>
                              <Button variant="outline" size="xs"
                                type="button"
                                className="kr-pro-chip-btn"
                                onClick={() => {
                                  onSendKeyCombo?.("input_source_switch");
                                  setOpenMenu("none");
                                }}
                              >
                                {t("stage.macInputSource")}
                              </Button>
                            </>
                          )}
                          <Button variant="outline" size="xs"
                            type="button"
                            className="kr-pro-chip-btn"
                            onClick={() => {
                              onSendKeyCombo?.("lock_screen");
                              setOpenMenu("none");
                            }}
                          >
                            {t("stage.desktopLockScreen")}
                          </Button>
                          <Button variant="outline" size="xs"
                            type="button"
                            className="kr-pro-chip-btn"
                            onClick={() => {
                              onSendKeyCombo?.("ctrl_alt_del");
                              setOpenMenu("none");
                            }}
                          >
                            {t("stage.proCtrlAltDel")}
                          </Button>
                          <Button variant="outline" size="xs"
                            type="button"
                            className="kr-pro-chip-btn"
                            onClick={() => {
                              onSendKeyCombo?.("wake_screen");
                              setOpenMenu("none");
                            }}
                          >
                            {t("stage.proWakeScreen")}
                          </Button>
                        </div>

                        {stagePrefs.customRemoteCombos.length > 0 && (
                          <div className="kr-pro-custom-combo-section">
                            <div className="kr-pro-custom-combo-head">
                              {t("kuku.customCombosSectionTitle")}
                            </div>
                            <div className="kr-pro-custom-combo-row">
                              {stagePrefs.customRemoteCombos.map((item) => {
                                const formattedCombo = formatRemoteComboForDisplay(
                                  item.combo,
                                  isMacTarget
                                );
                                const chipLabel = (item.label || formattedCombo).trim();
                                return (
                                  <Button
                                    variant="outline"
                                    size="xs"
                                    key={item.id}
                                    type="button"
                                    className="kr-pro-chip-btn kr-pro-custom-combo-chip"
                                    title={formattedCombo}
                                    onClick={() => {
                                      onSendKeyCombo?.(item.combo);
                                      setOpenMenu("none");
                                    }}
                                  >
                                    {chipLabel}
                                  </Button>
                                );
                              })}
                            </div>
                          </div>
                        )}

                        {virtualKeysOpen && (
                          <div className="kr-pro-vkeys-wrap">
                            {onToggleStickyModifier &&
                              [
                                { bit: 0x01, label: "Ctrl" },
                                { bit: 0x02, label: "Shift" },
                                { bit: 0x04, label: "Alt" },
                                { bit: 0x08, label: isMacTarget ? "Cmd" : "Win" },
                              ].map((m) => (
                                <Button variant="ghost" size="xs"
                                  key={m.bit}
                                  type="button"
                                  className={`kr-pro-vkey-btn${
                                    (stickyModifiers & m.bit) !== 0 ? " active" : ""
                                  }`}
                                  onClick={() => onToggleStickyModifier(m.bit)}
                                >
                                  {m.label}
                                </Button>
                              ))}
                            {onTapVirtualHidKey &&
                              [
                                ...(isMacTarget ? [{ u: 0xee, l: "Fn" }] : []),
                                { u: 0x29, l: "Esc" },
                                { u: 0x2b, l: "Tab" },
                                { u: 0x4c, l: "Del" },
                                { u: 0x50, l: "←" },
                                { u: 0x52, l: "↑" },
                                { u: 0x51, l: "↓" },
                                { u: 0x4f, l: "→" },
                              ].map((k) => (
                                <Button variant="ghost" size="xs"
                                  key={k.u}
                                  type="button"
                                  className="kr-pro-vkey-btn"
                                  onClick={() => onTapVirtualHidKey(k.u)}
                                >
                                  {k.l}
                                </Button>
                              ))}
                          </div>
                        )}
                      </>
                    ) : (
                      <div className="kr-pro-tile-grid-3">
                        <Button variant="outline" size="xs"
                          type="button"
                          className="kr-pro-chip-btn"
                          onClick={() => onSendNav("back")}
                        >
                          {t("stage.navBack")}
                        </Button>
                        <Button variant="outline" size="xs"
                          type="button"
                          className="kr-pro-chip-btn"
                          onClick={() => onSendNav("home")}
                        >
                          {t("stage.navHome")}
                        </Button>
                        <Button variant="outline" size="xs"
                          type="button"
                          className="kr-pro-chip-btn"
                          onClick={() => onSendNav("recents")}
                        >
                          {t("stage.navRecents")}
                        </Button>
                        <Button variant="outline" size="xs"
                          type="button"
                          className="kr-pro-chip-btn"
                          onClick={() => onSendNav("vol_up")}
                        >
                          {t("stage.navVolUp")}
                        </Button>
                        <Button variant="outline" size="xs"
                          type="button"
                          className="kr-pro-chip-btn"
                          onClick={() => onSendNav("vol_down")}
                        >
                          {t("stage.navVolDown")}
                        </Button>
                        <Button variant="outline" size="xs"
                          type="button"
                          className="kr-pro-chip-btn"
                          onClick={() => onSendNav("wake")}
                        >
                          {t("stage.proWakeScreen")}
                        </Button>
                        {onStopTarget &&
                          isTargetRunning &&
                          activeTarget.capabilities.android?.supports_vm_lifecycle && (
                            <Button variant="outline" size="xs"
                              type="button"
                              className="kr-pro-chip-btn"
                              onClick={() => {
                                onStopTarget(activeHost.host_id, activeTarget.id);
                                setOpenMenu("none");
                              }}
                            >
                              {t("hosts.stopTarget")}
                            </Button>
                          )}
                      </div>
                    )}
                  </TabsContent>

                  {/* 4. Collaboration & Privacy Tools */}
                  <TabsContent forceMount value="privacy" className="kr-pro-cc-section">
                    <div className="kr-pro-cc-head">
                      <span>{t("stage.proSectionTools")}</span>
                      {onToggleAutoClipboard && (
                        <Button variant="ghost" size="xs"
                          type="button"
                          className={`kr-pro-mini-toggle${autoClipboard ? " active" : ""}`}
                          onClick={onToggleAutoClipboard}
                        >
                          {t("stage.autoClipBtn")}
                        </Button>
                      )}
                    </div>

                    <div className="kr-pro-tile-grid-3">
                      {onOpenFileTransfer && (
                        <Button variant="outline" size="xs"
                          type="button"
                          className="kr-pro-chip-btn"
                          onClick={() => {
                            setOpenMenu("none");
                            onOpenFileTransfer();
                          }}
                        >
                          {t("stage.proFileTransferBtn")}
                        </Button>
                      )}
                      {onOpenPortMapping && (
                        <Button variant="outline" size="xs"
                          type="button"
                          className={`kr-pro-chip-btn${portMappingActiveCount > 0 ? " active" : ""}`}
                          onClick={() => {
                            setOpenMenu("none");
                            onOpenPortMapping();
                          }}
                        >
                          {t("portMapping.entryBtn")}
                          {portMappingActiveCount > 0 ? ` (${portMappingActiveCount})` : ""}
                        </Button>
                      )}
                      <PluginSlotMount
                        slotId="stage.toolbar"
                        variant="stage-grid"
                        t={t}
                        platform={isWebControllerRuntime() ? "web" : "desktop"}
                        connected={Boolean(activeHost?.connected)}
                        hostId={activeHost?.host_id ?? null}
                        deviceId={activeTarget?.id ?? null}
                        hostOs={activeHost?.host_platform ?? null}
                        onAfterAction={() => setOpenMenu("none")}
                      />
                      <Button variant="outline" size="xs"
                        type="button"
                        className="kr-pro-chip-btn"
                        onClick={onPushClipboard}
                      >
                        {t("stage.pushClipBtn")}
                      </Button>
                      <Button variant="outline" size="xs"
                        type="button"
                        className="kr-pro-chip-btn"
                        onClick={onPullClipboard}
                      >
                        {t("stage.pullClipBtn")}
                      </Button>
                    </div>

                    <div style={{ display: "flex", alignItems: "center", gap: 5 }}>
                      <Input
                        className="kr-input"
                        style={{ flex: 1, minWidth: 0, height: 29, fontSize: 12 }}
                        value={quickTextInput}
                        onChange={(e) => setQuickTextInput(e.target.value)}
                        onKeyDown={(e) => {
                          if (e.key === "Enter" && quickTextInput) {
                            onSendText();
                          }
                        }}
                        placeholder={t("stage.textInputPlaceholder")}
                      />
                      <Button variant="default" size="sm"
                        type="button"
                        className="kr-btn primary"
                        style={{ height: 29, minHeight: 29, padding: "0 10px", fontSize: 12 }}
                        disabled={!quickTextInput}
                        onClick={onSendText}
                      >
                        {t("stage.sendTextBtn")}
                      </Button>
                    </div>

                    {isDesktopTarget && (
                      <div className="kr-pro-tile-grid-3">
                        {onToggleRemoteAudio && (
                          <Button variant="outline" size="xs"
                            type="button"
                            className={`kr-pro-chip-btn${remoteAudioEnabled ? " active" : ""}`}
                            onClick={onToggleRemoteAudio}
                          >
                            {remoteAudioEnabled ? t("kuku.remoteAudioOn") : t("kuku.remoteAudioOff")}
                          </Button>
                        )}
                        {(() => {
                          const capSupported =
                            micUplinkSupported ??
                            Boolean(
                              (
                                activeTarget?.capabilities?.media as
                                  | { supports_mic_uplink?: boolean }
                                  | undefined
                              )?.supports_mic_uplink
                            );
                          if (!onToggleMicUplink && !onMicUplinkPttChange) return null;
                          const isPtt = micUplinkMode === "push_to_talk";
                          const tip = !capSupported
                            ? t("micUplink.unsupportedTooltip")
                            : isPtt
                              ? t("micUplink.pttTooltip")
                              : micUplinkActive
                                ? t("micUplink.muteTooltip")
                                : t("micUplink.enableTooltip");
                          return (
                            <>
                              <Button
                                variant={micUplinkActive ? "destructive" : "outline"}
                                size="xs"
                                type="button"
                                disabled={!capSupported}
                                title={tip}
                                className={`kr-pro-chip-btn${micUplinkActive ? " active" : ""}`}
                                onClick={() => {
                                  if (!isPtt) onToggleMicUplink?.();
                                }}
                                onPointerDown={(e) => {
                                  if (capSupported && isPtt) {
                                    capturePointerSafe(e.currentTarget, e.pointerId);
                                    micPttHeldRef.current = true;
                                    onMicUplinkPttChange?.(true);
                                  }
                                }}
                                onPointerUp={() => {
                                  if (capSupported && isPtt && micPttHeldRef.current) {
                                    micPttHeldRef.current = false;
                                    onMicUplinkPttChange?.(false);
                                  }
                                }}
                                onPointerCancel={() => {
                                  if (capSupported && isPtt && micPttHeldRef.current) {
                                    micPttHeldRef.current = false;
                                    onMicUplinkPttChange?.(false);
                                  }
                                }}
                                onPointerLeave={(e) => {
                                  if (
                                    capSupported &&
                                    isPtt &&
                                    micPttHeldRef.current &&
                                    !e.currentTarget.hasPointerCapture?.(e.pointerId)
                                  ) {
                                    micPttHeldRef.current = false;
                                    onMicUplinkPttChange?.(false);
                                  }
                                }}
                              >
                                {!capSupported
                                  ? t("micUplink.unsupportedLabel")
                                  : isPtt
                                    ? micUplinkActive
                                      ? t("micUplink.releaseToMute")
                                      : t("micUplink.holdToTalk")
                                    : micUplinkActive
                                      ? t("micUplink.micOn")
                                      : t("micUplink.micOff")}
                              </Button>
                              {capSupported && onChangeMicUplinkMode && (
                                <Button
                                  variant="outline"
                                  size="xs"
                                  type="button"
                                  title={t("micUplink.modeSwitchTooltip")}
                                  className="kr-pro-chip-btn"
                                  onClick={() =>
                                    onChangeMicUplinkMode(
                                      isPtt ? "continuous" : "push_to_talk"
                                    )
                                  }
                                >
                                  {isPtt ? "PTT" : t("micUplink.modeContinuous")}
                                </Button>
                              )}
                            </>
                          );
                        })()}
                        {onToggleHostMuted && (
                          <Button variant="outline" size="xs"
                            type="button"
                            className={`kr-pro-chip-btn${hostMuted ? " active" : ""}`}
                            onClick={onToggleHostMuted}
                          >
                            {t("stage.proHostMute")}
                          </Button>
                        )}
                        {onToggleBlackout &&
                          supportsCaptureExcludedPrivacyBlackout(activeTarget, activeHost) && (
                          <Button variant="outline" size="xs"
                            type="button"
                            className={`kr-pro-chip-btn${blackoutEnabled ? " active" : ""}`}
                            onClick={onToggleBlackout}
                          >
                            {t("stage.proPrivacyBlackout")}
                          </Button>
                        )}
                        {onToggleLockHostOnExit && (
                          <Button variant="outline" size="xs"
                            type="button"
                            className={`kr-pro-chip-btn${lockHostOnExit ? " active" : ""}`}
                            onClick={onToggleLockHostOnExit}
                          >
                            {t("stage.proLockOnExit")}
                          </Button>
                        )}
                      </div>
                    )}

                    {!isWebRuntime &&
                      isDesktopUnlockHostKind(activeTarget?.capabilities.node_kind) &&
                      onChangeAutoUnlock && (
                        <div className="mt-2 flex flex-col gap-1.5 rounded-lg border border-border/60 bg-background/40 p-2">
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-[11px] font-medium text-foreground">
                              {t("kuku.secAutoUnlockTitle")}
                            </span>
                            <Button
                              variant="outline"
                              size="xs"
                              type="button"
                              className={`kr-pro-chip-btn${autoUnlockEnabled ? " active" : ""}`}
                              onClick={() => onChangeAutoUnlock(!autoUnlockEnabled, autoUnlockPassword)}
                            >
                              {autoUnlockEnabled ? t("kuku.secAutoUnlockOn") : t("kuku.secAutoUnlockOff")}
                            </Button>
                          </div>
                          {autoUnlockEnabled && (
                            <div className="flex items-center gap-1.5">
                              <Input
                                type="password"
                                className="h-7 flex-1 text-[11px]"
                                value={autoUnlockPassword}
                                onChange={(e) => onChangeAutoUnlock(true, e.target.value)}
                                placeholder={t("kuku.secAutoUnlockPh")}
                              />
                              {onTriggerAutoUnlockNow && (
                                <Button
                                  variant="default"
                                  size="xs"
                                  type="button"
                                  className="h-7 shrink-0 px-2 text-[11px]"
                                  disabled={!autoUnlockPassword}
                                  onClick={() => onTriggerAutoUnlockNow()}
                                >
                                  {t("kuku.secUnlockNowBtn")}
                                </Button>
                              )}
                            </div>
                          )}
                        </div>
                      )}

                    {activeHost.supports_remote_ota && (() => {
                      const hostSt = remoteHostUpdateStatus;
                      const hostCurVer = activeHost.host_app_version || hostSt?.current_version || "";
                      const otaActive = isRemoteHostOtaActive(hostSt) || triggeringHostOta;
                      const otaDone = isRemoteHostOtaDone(hostSt);
                      const otaError = isRemoteHostOtaError(hostSt);
                      const hasUpdate = hasRemoteHostOtaUpdate(hostSt);
                      const pct = hostSt
                        ? Math.min(100, Math.max(0, Math.round(hostSt.percent || 0)))
                        : 0;
                      const isIndeterminate = isRemoteHostOtaIndeterminate(
                        hostSt,
                        triggeringHostOta
                      );
                      const tierBg =
                        hostSt?.update_mode === "ui_hot"
                          ? "rgba(34, 197, 94, 0.16)"
                          : hostSt?.update_mode === "core_silent"
                          ? "rgba(99, 102, 241, 0.2)"
                          : "rgba(245, 158, 11, 0.16)";
                      const tierColor =
                        hostSt?.update_mode === "ui_hot"
                          ? "#4ade80"
                          : hostSt?.update_mode === "core_silent"
                          ? "#a5b4fc"
                          : "#fbbf24";

                      return (
                        <div
                          style={{
                            padding: "8px 10px",
                            borderRadius: 9,
                            background: "rgba(255, 255, 255, 0.04)",
                            border: "1px solid var(--border-subtle)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 6,
                          }}
                        >
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 6,
                            }}
                          >
                            <span style={{ fontSize: 11.5, fontWeight: 700, color: "var(--text-strong)" }}>
                              {t("stage.hostOtaMenuBtn")}
                            </span>
                            <span
                              style={{
                                fontSize: 10.5,
                                color: "var(--text-muted)",
                                fontVariantNumeric: "tabular-nums",
                              }}
                            >
                              {hostCurVer ? `v${hostCurVer.replace(/^v/i, "")}` : "—"}
                              {hasUpdate && hostSt?.latest_version
                                ? ` → v${hostSt.latest_version.replace(/^v/i, "")}`
                                : ""}
                            </span>
                          </div>

                          {hostSt && hostSt.update_mode !== "none" && (
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 6,
                                flexWrap: "wrap",
                              }}
                            >
                              <span
                                style={{
                                  fontSize: 10.5,
                                  fontWeight: 600,
                                  padding: "2px 7px",
                                  borderRadius: 999,
                                  background: tierBg,
                                  color: tierColor,
                                }}
                              >
                                {getRemoteHostOtaTierLabel(hostSt.update_mode, t)}
                              </span>
                              {hostSt.file_size_bytes > 0 && (
                                <span style={{ fontSize: 10.5, color: "var(--text-muted)" }}>
                                  {formatRemoteHostOtaBytes(hostSt.file_size_bytes)}
                                </span>
                              )}
                            </div>
                          )}

                          {hostSt && (otaActive || otaDone || otaError) && (
                            <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                              <div
                                style={{
                                  display: "flex",
                                  justifyContent: "space-between",
                                  gap: 6,
                                  fontSize: 10.5,
                                  color: otaError
                                    ? "#f87171"
                                    : otaDone
                                    ? "#4ade80"
                                    : "var(--text-secondary)",
                                }}
                              >
                                <span style={{ minWidth: 0, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                                  {getRemoteHostOtaStageLabel(hostSt, t)}
                                </span>
                                <span style={{ fontVariantNumeric: "tabular-nums", flexShrink: 0 }}>
                                  {isIndeterminate ? "…" : `${pct}%`}
                                </span>
                              </div>
                              <div
                                role="progressbar"
                                aria-label={t("stage.hostOtaMenuBtn")}
                                aria-valuemin={0}
                                aria-valuemax={100}
                                aria-valuenow={isIndeterminate ? undefined : pct}
                                style={{
                                  width: "100%",
                                  height: 4,
                                  borderRadius: 999,
                                  background: "rgba(148, 163, 184, 0.2)",
                                  overflow: "hidden",
                                }}
                              >
                                <div
                                  className={
                                    isIndeterminate ? "kr-host-ota-bar-indeterminate" : undefined
                                  }
                                  style={{
                                    width: isIndeterminate
                                      ? "42%"
                                      : `${Math.max(otaActive ? 6 : 0, pct)}%`,
                                    height: "100%",
                                    borderRadius: 999,
                                    background: otaError
                                      ? "#ef4444"
                                      : otaDone
                                      ? "#22c55e"
                                      : "var(--accent-btn-grad)",
                                    transition: isIndeterminate ? undefined : "width 0.16s ease",
                                  }}
                                />
                              </div>
                            </div>
                          )}

                          {hostSt?.changelog && hasUpdate && (
                            <div
                              style={{
                                fontSize: 10.5,
                                color: "var(--text-muted)",
                                lineHeight: 1.4,
                                maxHeight: 44,
                                overflowY: "auto",
                              }}
                            >
                              {hostSt.changelog}
                            </div>
                          )}

                          <div style={{ display: "flex", gap: 6 }}>
                            <Button variant="outline" size="sm"
                              type="button"
                              className="kr-btn"
                              style={{ flex: 1, height: 26, minHeight: 26, fontSize: 11, padding: "0 8px" }}
                              disabled={checkingHostOta || otaActive}
                              onClick={() => {
                                setCheckingHostOta(true);
                                void remoteApi
                                  .checkRemoteHostUpdate(activeHost.host_id)
                                  .then((st) => {
                                    onUpdateRemoteHostUpdateStatus?.(st);
                                    if (!hasRemoteHostOtaUpdate(st)) {
                                      onShowToast?.(
                                        t("stage.hostOtaLatestToast", {
                                          version: st.current_version.replace(/^v/i, ""),
                                        })
                                      );
                                    }
                                  })
                                  .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
                                  .finally(() => setCheckingHostOta(false));
                              }}
                            >
                              {checkingHostOta ? t("stage.hostOtaChecking") : t("stage.hostOtaCheckBtn")}
                            </Button>
                            {hasUpdate && (
                              <Button variant="default" size="sm"
                                type="button"
                                className="kr-btn primary"
                                style={{ flex: 1, height: 26, minHeight: 26, fontSize: 11, padding: "0 8px" }}
                                disabled={otaActive}
                                onClick={() => {
                                  setTriggeringHostOta(true);
                                  onUpdateRemoteHostUpdateStatus?.({
                                    host_id: activeHost.host_id,
                                    current_version: hostCurVer,
                                    latest_version: hostSt?.latest_version ?? null,
                                    update_mode: hostSt?.update_mode ?? "full_installer",
                                    stage: "downloading",
                                    percent: 0,
                                    file_size_bytes: hostSt?.file_size_bytes ?? 0,
                                    changelog: hostSt?.changelog ?? null,
                                    detail: t("proHome.updStageDownloading"),
                                  });
                                  void remoteApi
                                    .triggerRemoteHostUpdate(
                                      activeHost.host_id,
                                      hostSt?.latest_version ?? null,
                                      true
                                    )
                                    .then((st) => {
                                      onUpdateRemoteHostUpdateStatus?.(st);
                                    })
                                    .catch((err) => {
                                      const effMode =
                                        remoteHostUpdateStatusRef.current?.update_mode ??
                                        hostSt?.update_mode;
                                      const isCoreRestart =
                                        Boolean(handoffHoldRef.current) ||
                                        remoteHostUpdateStatusRef.current?.stage === "handoff_ready" ||
                                        ((effMode === "core_silent" ||
                                          effMode === "full_installer") &&
                                          isExpectedHandoffDisconnectError(err));
                                      if (isCoreRestart) {
                                        observedHostOtaRef.current = true;
                                        onUpdateRemoteHostUpdateStatus?.({
                                          host_id: activeHost.host_id,
                                          current_version: hostCurVer,
                                          latest_version:
                                            handoffHoldRef.current?.newVersion ||
                                            hostSt?.latest_version ||
                                            null,
                                          update_mode: effMode ?? "core_silent",
                                          stage: "handoff_ready",
                                          percent: 100,
                                          file_size_bytes: hostSt?.file_size_bytes ?? 0,
                                          changelog: hostSt?.changelog ?? null,
                                          detail: "",
                                        });
                                        return;
                                      }
                                      const msg = localizeRemoteError(err, t);
                                      onUpdateRemoteHostUpdateStatus?.({
                                        host_id: activeHost.host_id,
                                        current_version: hostCurVer,
                                        latest_version: hostSt?.latest_version ?? null,
                                        update_mode: hostSt?.update_mode ?? "full_installer",
                                        stage: "error",
                                        percent: 0,
                                        file_size_bytes: hostSt?.file_size_bytes ?? 0,
                                        changelog: hostSt?.changelog ?? null,
                                        detail: msg,
                                      });
                                      onShowToast?.(msg);
                                    })
                                    .finally(() => setTriggeringHostOta(false));
                                }}
                              >
                                {otaActive ? t("stage.hostOtaUpdatingBtn") : t("stage.hostOtaUpdateNowBtn")}
                              </Button>
                            )}
                          </div>
                        </div>
                      );
                    })()}

                    {activeHost?.connected && (
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: 9,
                          background: "rgba(255, 255, 255, 0.04)",
                          border: "1px solid var(--border-subtle)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 6,
                        }}
                      >
                        <Button
                          variant="outline"
                          size="sm"
                          type="button"
                          className="kr-btn"
                          style={{
                            width: "100%",
                            height: 26,
                            minHeight: 26,
                            fontSize: 11,
                            padding: "0 8px",
                          }}
                          disabled={exportingHostLogs}
                          onClick={() => {
                            if (exportingHostLogs || !activeHost?.host_id) return;
                            setExportingHostLogs(true);
                            void remoteApi
                              .exportRemoteHostDiagnosticLogsZip(activeHost.host_id, true)
                              .then((res) => {
                                onShowToast?.(
                                  t("stage.exportHostDiagLogsSavedToast", {
                                    path: res.zip_path || res.file_name,
                                  })
                                );
                              })
                              .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
                              .finally(() => setExportingHostLogs(false));
                          }}
                        >
                          {exportingHostLogs
                            ? t("stage.exportHostDiagLogsBusy")
                            : t("stage.exportHostDiagLogsBtn")}
                        </Button>
                      </div>
                    )}
                  </TabsContent>
                  {onDisconnectSession && (
                    <Button variant="destructive" size="xs"
                      type="button"
                      className="kr-pro-disconnect-btn"
                      onClick={() => {
                        setOpenMenu("none");
                        onDisconnectSession();
                      }}
                    >
                      {t("stage.proDisconnectBtn")}
                    </Button>
                  )}
                </Tabs>
              )}
            </div>
          )}
        </header>
      </div>

      {stageMergeHover?.active && (
        <div className="kr-tab-merge-dropzone" aria-live="polite">
          <span className="kr-tab-merge-dropzone-pill">
            {t("stage.tabMergeHoverBanner", {
              title: stageMergeHover.title || stageMergeHover.hostId || "",
            })}
          </span>
        </div>
      )}

      {tabDragUi && tabDragUi.tornOut && (
        <div
          className={`kr-tab-drag-ghost${
            tabDragUi.probeResult?.targetWindowLabel ? " has-merge-target" : ""
          }`}
          style={{
            left: Math.min(Math.max(8, tabDragUi.curX + 12), Math.max(8, viewportSize.w - 248)),
            top: Math.min(Math.max(8, tabDragUi.curY + 12), Math.max(8, viewportSize.h - 56)),
          }}
        >
          <span className="kr-tab-drag-ghost-title">{tabDragUi.title}</span>
          <span className="kr-tab-drag-ghost-hint">
            {tabDragUi.probeResult?.targetWindowLabel
              ? t("stage.tabDragDropMergeHint", {
                  target:
                    tabDragUi.probeResult.targetWindowTitle ||
                    tabDragUi.probeResult.targetWindowLabel,
                })
              : stageHostTabs.length > 1
              ? t("stage.tabDragDropDetachHint")
              : t("stage.tabDragOnlyOneHint")}
          </span>
        </div>
      )}

      {/* KuKu Pro ViewMode Floating Top Bar (`ViewModeToolbarView`, §5.4) */}
      {viewOnlyMode && !viewBarHidden && activeHost && activeTarget && (
        <div
          className="kr-pro-viewmode-bar"
          onClickCapture={blurToolbarButtonOnMouseClick}
        >
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6, fontWeight: 600 }}>
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
              <path d="M1 12s4-7 11-7 11 7 11 7-4 7-11 7-11-7-11-7z" />
              <circle cx="12" cy="12" r="3" />
            </svg>
            {t("proHome.viewModeBarLabel")}
          </span>
          <span className="kr-pro-vm-sep" />
          <Button variant="ghost" size="xs"
            type="button"
            className="kr-pro-vm-btn primary"
            onClick={() => onToggleViewOnlyMode?.()}
          >
            {t("proHome.viewModeResumeCtrl")}
          </Button>
          {viewport.zoom > 1.01 && onResetViewport && (
            <Button variant="ghost" size="xs" type="button" className="kr-pro-vm-btn" onClick={onResetViewport}>
              {t("proHome.viewModeReset")}
            </Button>
          )}
          <Button variant="ghost" size="xs"
            type="button"
            className="kr-pro-vm-btn"
            onClick={() => setViewBarHidden(true)}
          >
            × {t("proHome.viewModeHide")}
          </Button>
        </div>
      )}

      {/* KuKu Pro Draggable Edge-Snapping FloatingBall + Horizontal Bar (`FloatingBallView`, §5.2) */}
      {floatingBallEnabled && activeHost && activeTarget && (
        <div
          ref={fbAnchorRef}
          className={`kr-pro-fb-anchor${clampedFb.snappedLeft ? " snapped-left" : ""}`}
          style={{
            right: clampedFb.right,
            top: clampedFb.top,
            pointerEvents: relativeMouseLocked ? "none" : undefined,
            cursor: relativeMouseLocked ? "none" : undefined,
          }}
          onClickCapture={blurToolbarButtonOnMouseClick}
        >
          {floatingBallExpanded && (
            <div className="kr-pro-fb-bar">
              {useHostTabMode &&
                stageHostTabs.length > 1 &&
                stageHostTabs.map((entry, idx) => {
                  const matchedHost =
                    hosts.find((h) => h.host_id === entry.hostId) ??
                    (activeHost?.host_id === entry.hostId ? activeHost : null);
                  const shortLabel =
                    matchedHost?.host_name?.trim() ||
                    entry.title.split(" · ")[0]?.trim() ||
                    entry.hostId;
                  const active = idx === safeHostTabActiveIndex;
                  return (
                    <Button
                      key={`fb-tab:${entry.hostId}:${idx}`}
                      variant="ghost"
                      size="xs"
                      type="button"
                      className={`kr-pro-fb-item${active ? " active" : ""}`}
                      onClick={() => {
                        setFloatingBallExpanded(false);
                        onSelectHostTab?.(entry);
                      }}
                    >
                      <span>{shortLabel}</span>
                    </Button>
                  );
                })}
              {isLockedHidden ? (
                <Button variant="ghost" size="xs"
                  type="button"
                  className="kr-pro-fb-item active"
                  onClick={() => {
                    setFloatingBallExpanded(false);
                    handleToggleTopBarLockHide();
                  }}
                >
                  <span>{t("proHome.fbRestoreTopBar")}</span>
                </Button>
              ) : (
                isOverlayMode && (
                  <Button variant="ghost" size="xs"
                    type="button"
                    className={`kr-pro-fb-item${overlayBarVisible ? " active" : ""}`}
                    onClick={() => {
                      setFloatingBallExpanded(false);
                      clearHoverTimers();
                      setHoverTopOverlay((v) => !v);
                    }}
                  >
                    <span>{t("proHome.fbExpandTopBar")}</span>
                  </Button>
                )
              )}
              <Button variant="ghost" size="xs"
                type="button"
                className="kr-pro-fb-item"
                onClick={onToggleFullscreen}
              >
                <span>{t("proHome.fbScreens")}</span>
              </Button>
              {isDesktopTarget && onToggleHostMuted && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className={`kr-pro-fb-item${hostMuted ? " active" : ""}`}
                  onClick={onToggleHostMuted}
                >
                  <span>{t("proHome.fbMute")}</span>
                </Button>
              )}
              <Button variant="ghost" size="xs"
                type="button"
                className="kr-pro-fb-item"
                onClick={() =>
                  applyPreset(
                    qualityPreset === "original" ||
                      qualityPreset === "p4k" ||
                      qualityPreset === "ultra"
                      ? "auto"
                      : "p4k"
                  )
                }
              >
                <span>{t("proHome.fbQuality")}</span>
              </Button>
              {isDesktopTarget && onToggleRelativeMouse && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className={`kr-pro-fb-item${relativeMouseLocked ? " active" : ""}`}
                  onClick={onToggleRelativeMouse}
                >
                  <span>{t("proHome.fbMouse")}</span>
                </Button>
              )}
              <Button variant="ghost" size="xs"
                type="button"
                className={`kr-pro-fb-item${viewOnlyMode ? " active" : ""}`}
                onClick={() => onToggleViewOnlyMode?.()}
              >
                <span>{t("proHome.fbViewOnly")}</span>
              </Button>
              {onOpenFileTransfer && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className="kr-pro-fb-item"
                  onClick={onOpenFileTransfer}
                >
                  <span>{t("proHome.fbFiles")}</span>
                </Button>
              )}
              {onOpenPortMapping && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className={`kr-pro-fb-item${portMappingActiveCount > 0 ? " active" : ""}`}
                  onClick={() => {
                    setFloatingBallExpanded(false);
                    onOpenPortMapping();
                  }}
                >
                  <span>
                    {t("portMapping.entryBtn")}
                    {portMappingActiveCount > 0 ? ` (${portMappingActiveCount})` : ""}
                  </span>
                </Button>
              )}
              <Button variant="ghost" size="xs"
                type="button"
                className="kr-pro-fb-item"
                onClick={() => {
                  setFloatingBallExpanded(false);
                  clearHoverTimers();
                  if (isOverlayMode && !isLockedHidden) {
                    setHoverTopOverlay(true);
                  }
                  setOpenMenu("control");
                }}
              >
                <span>⋯ {t("proHome.fbMore")}</span>
              </Button>
              {!isLockedHidden && (
                <Button variant="ghost" size="xs"
                  type="button"
                  className="kr-pro-fb-item"
                  onClick={handleToggleFloatingBall}
                >
                  <span>{t("proHome.fbHideBall")}</span>
                </Button>
              )}
            </div>
          )}

          <Button variant="ghost" size="xs"
            type="button"
            className={`kr-pro-floating-ball${floatingBallExpanded ? " open" : ""}`}
            onPointerDown={(e) => {
              e.stopPropagation();
              capturePointerSafe(e.currentTarget, e.pointerId);
              fbDragRef.current = {
                active: true,
                moved: false,
                startX: e.clientX,
                startY: e.clientY,
                startRight: clampedFb.right,
                startTop: clampedFb.top,
              };
            }}
            onPointerMove={(e) => {
              const g = fbDragRef.current;
              if (!g.active) return;
              const dx = e.clientX - g.startX;
              const dy = e.clientY - g.startY;
              if (Math.hypot(dx, dy) > 5) g.moved = true;
              if (!g.moved) return;
              const next = clampFloatingBallPosition({
                rightPx: g.startRight - dx,
                topPx: g.startTop + dy,
                viewportWidth: window.innerWidth || viewportSize.w,
                viewportHeight: window.innerHeight || viewportSize.h,
                hasRightAndroidDockRail: !isDesktopTarget,
              });
              setFbPos({ right: next.right, top: next.top });
            }}
            onPointerUp={() => {
              const g = fbDragRef.current;
              g.active = false;
              if (!g.moved) {
                setFloatingBallExpanded((v) => !v);
              } else {
                // Edge-snap horizontally to nearest side while avoiding Android right dock rail
                setFbPos((prev) => {
                  const snapped = clampFloatingBallPosition({
                    rightPx: prev.right,
                    topPx: prev.top,
                    viewportWidth: window.innerWidth || viewportSize.w,
                    viewportHeight: window.innerHeight || viewportSize.h,
                    hasRightAndroidDockRail: !isDesktopTarget,
                    snapToEdge: true,
                  });
                  return { right: snapped.right, top: snapped.top };
                });
              }
            }}
          >
            <span
              style={{
                width: 8,
                height: 8,
                borderRadius: 999,
                background: signalColor,
                boxShadow: `0 0 8px ${signalColor}`,
              }}
            />
          </Button>
        </div>
      )}
    </>
  );
}
