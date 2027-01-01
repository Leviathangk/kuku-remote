import {
  clampDisplayDimsByEdge,
  shouldAutoResizeForOrientation,
} from "../utils/mobileDisplayResolution";
import {
  resolveFloatingWheelStripTapDy,
  touchMetrics,
  type GestureFeedback,
  type WheelGesturePhase,
} from "../utils/mobileMouseGestures";
import { panelNavigation } from "./stagePanelKeys";
import { ArrowLeft, Check, Circle, Loader2, X } from "lucide-react";
import { Card } from "@/components/ui/card";
import { Button } from "@/components/ui/button";
import {
  Suspense,
  lazy,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type Dispatch,
  type MutableRefObject,
  type PointerEvent as ReactPointerEvent,
  type RefObject,
  type SetStateAction,
} from "react";
import { capturePointerSafe, isIosClient, remoteApi } from "../api/remote";
import { CLOUD_COMPILED_IN } from "../config/cloudFeature";
import type {
  AccountSessionView,
  BuiltinKeymapSummary,
  ConnectedHostView,
  KeymapProfile,
  PipelineDiagnostics,
  RemoteHostUpdateStatus,
  RemoteTargetSummary,
  StageTabDropActionResult,
  StageTabDropProbeResult,
  StageTabEntry,
  StageTabMergeHoverEvent,
  StreamQualityPreset,
} from "../types/remote";
import {
  clampViewport,
  computeLayoutBoxZoomStyle,
  DEFAULT_VIEWPORT,
  isMobileCrispPixelated,
  panViewportToRevealPoint,
  type DesktopTouchMode,
  type ViewportTransform,
} from "../utils/kukuDesktopInput";
import {
  clampNormalizedRatio,
  loadMobileAutoHideToolbar,
  loadMobileEdgeShortcutsVisible,
  loadMobileFloatingMouseVisible,
  loadMobileShowMicInQuickBar,
  loadStageShortcutPreferences,
  saveMobileAutoHideToolbar,
  saveMobileEdgeShortcutsVisible,
  saveMobileFloatingMouseVisible,
  saveMobileShowMicInQuickBar,
  saveStageShortcutPreferences,
  STAGE_PREFS_SYNC_EVENT,
  type MacWinKeymapMode,
  type PreferredVideoCodec,
  type StageShortcutPreferences,
  type StageTopBarMode,
  type VideoDecoderMode,
  type WinToMacModifierMap,
} from "../utils/stageViewportPreferences";
import {
  clampStagePanOffset,
  computeStageViewportMetrics,
  DEFAULT_STAGE_VIEWPORT_STATE,
  normalizeStageRotationDeg,
  rotateDeltaForStage,
  type EdgePushGlowState,
  type StagePanOffset,
  type StageRotationDeg,
  type StageScaleMode,
  type StageViewportMetrics,
  type StageViewportState,
} from "../utils/stageViewportEngine";
import { KukuLogo, KukuVmLogo, OfflineScreenArt } from "./Icons";
import {
  createSignalBarsStabilityState,
  stabilizeSignalBars,
  type SignalBarsStabilityState,
} from "../utils/signalBarsStability";
import { localizeRemoteError } from "../utils/errorLocalizer";
import {
  formatCleanPeerAddr,
  formatHostEncryptionDetail,
  formatStageConnectionMode,
  isHostDirectWanP2p,
  isHostOnLan,
  resolveStageTransportBadge,
} from "../utils/lanTransport";
import { DesktopStageBar } from "./DesktopStageBar";
import { PanelErrorBoundary } from "./ErrorBoundary";
import { StageMinimap } from "./StageMinimap";
import { MobileKeyboardDock } from "./MobileKeyboardDock";
import { MobileControlCenter, type ControlCenterPage } from "./MobileControlCenter";
import { LandscapeEdgeTriggers, MobileGestureGuide } from "./MobileGestureGuide";
import { TouchVirtualMouseOverlay } from "./TouchVirtualMouseOverlay";
import { PluginStageOverlay } from "../plugins/PluginStageOverlay";
import {
  detectMultiTouchSwipe,
  emitPluginBusEvent,
  isWithinMoveTolerance,
  openPluginFloatingPanel,
  publishStageLongPressProgress,
  publishStagePointerPosition,
  usePluginGestureBindings,
  usePluginHudDockLayout,
  usePluginHudPolicy,
  usePluginStageCursor,
} from "../plugins/pluginRuntimeBus";

const LazyTouchKeymapOverlay = lazy(() =>
  import("./TouchKeymapOverlay").then((m) => ({ default: m.TouchKeymapOverlay }))
);
const LazyTouchKeymapEditor = lazy(() =>
  import("./TouchKeymapEditor").then((m) => ({ default: m.TouchKeymapEditor }))
);
const LazyTouchKeymapPlanDrawer = lazy(() =>
  import("./TouchKeymapPlanDrawer").then((m) => ({ default: m.TouchKeymapPlanDrawer }))
);
import {
  TOUCH_KEYMAP_SYNC_EVENT,
  deleteCustomPlan,
  loadTouchKeymapStore,
  mergeCloudKeymapPlansIntoStore,
  reconcileStoreForCloudAccount,
  resolveEffectivePlan,
  sanitizeTouchKeymapPlan,
  saveTouchKeymapStore,
  upsertCustomPlan,
  type TouchKeymapPlan,
  type TouchKeymapStoreState,
} from "../utils/touchKeymapSchema";
import { DisplayResolutionScopeModal } from "./DisplayResolutionScopeModal";
import {
  clearSavedDisplayResolutionPolicy,
  commitDisplayResolutionPolicyChoice,
  didHostAckPermanentResolution,
  loadAllDisplayResolutionPolicies,
  savePreferredDisplayResolutionScope,
  shouldAutoApplyPolicyOnConnect,
  subscribeDisplayResolutionPolicyChanges,
  type DisplayResolutionRequestSpec,
  type DisplayResolutionScope,
  type SavedDisplayResolutionPolicy,
} from "../utils/displayResolutionPolicy";
import {
  getSavedDisplaySystemScale,
  loadAllDisplaySystemScales,
  subscribeDisplaySystemScaleChanges,
  type SavedDisplaySystemScalePolicy,
} from "../utils/displaySystemScalePolicy";
import {
  loadTouchVirtualMouseEnabled,
  saveTouchVirtualMouseEnabled,
} from "../utils/touchVirtualMouseEngine";
import {
  DEVICE_PREFERRED_ENDPOINT_STORAGE_KEY,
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
  classifyFitWindowApplyOutcome,
  computeFullscreenTargetDimensions,
  FIT_WINDOW_RETRY_DELAYS_MS,
  FitOscillationGuard,
  shouldAcceptFitOscillationStreamSample,
} from "../utils/fitWindowGuard";
import { shouldAutoEnableHiDpi } from "../utils/secondDisplayEligibility";

function formatTransferBytes(bytes: number): string {
  const safe = Math.max(0, Number(bytes) || 0);
  if (safe < 1024) return `${Math.round(safe)} B`;
  if (safe < 1024 * 1024) return `${(safe / 1024).toFixed(1)} KB`;
  if (safe < 1024 * 1024 * 1024) return `${(safe / (1024 * 1024)).toFixed(1)} MB`;
  return `${(safe / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

interface RemoteStageViewProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  isMobile?: boolean;
  account: AccountSessionView | null;
  cloudEnabled?: boolean;
  singleWindowMode?: boolean;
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
  onOpenDisplayInTab?: (host: ConnectedHostView, target: RemoteTargetSummary) => void;
  onOpenAllDisplaysInTabs?: (host: ConnectedHostView, targets: RemoteTargetSummary[]) => void;
  activeHost: ConnectedHostView | null;
  activeTarget: RemoteTargetSummary | null;
  streamStats: { fps: number; w: number; h: number; sessionKey?: string };
  hasFirstFrame: boolean;
  streamStale: boolean;
  setStreamStale: (v: boolean) => void;
  activeKeymap: KeymapProfile | null;
  presets?: BuiltinKeymapSummary[];
  onToggleKeymapMaster?: () => void;
  onSelectPreset?: (preset: BuiltinKeymapSummary) => void;
  keyboardInsetPx: number;
  softKeyboardVisible?: boolean;
  quickTextInput: string;
  setQuickTextInput: (v: string) => void;
  canvasRef: RefObject<HTMLCanvasElement | null>;
  canvasKey?: number;
  stageBoxRef?: RefObject<HTMLDivElement | null>;
  stageWrapRef?: RefObject<HTMLDivElement | null>;
  stageTransformDomRef?: RefObject<HTMLDivElement | null>;
  mouseFeedback?: GestureFeedback;
  onCanvasPointer: (
    phase: "down" | "move" | "up",
    e: ReactPointerEvent<HTMLElement>
  ) => void;
  onCanvasWheel?: (e: React.WheelEvent<HTMLElement>) => void;
  onDesktopRightClick?: () => void;
  onFloatingMouseButton?: (buttonMask: number, pressed: boolean) => void;
  onFloatingWheelDelta?: (dy: number, dx?: number, phase?: WheelGesturePhase) => void;
  onVirtualMousePointer?: (buttonsMask: number, normX: number, normY: number) => void;
  onKeymapRelativePointer?: (buttonsMask: number, dx: number, dy: number) => void;
  onKeymapGamepad?: (
    buttons: number,
    lx: number,
    ly: number,
    rx: number,
    ry: number,
    lt: number,
    rt: number
  ) => void;
  onKeymapReleaseAll?: () => void;
  onApplyMobileViewportPan?: (nextVp: ViewportTransform, commitState?: boolean) => void;
  lastDesktopFocusNormRef?: RefObject<{ x: number; y: number }>;
  onMobileObstacleMetricsChange?: (metrics: {
    bottomObstaclePx: number;
    rightObstaclePx: number;
    effWrapW: number;
    effWrapH: number;
    effBoxW: number;
    effBoxH: number;
  }) => void;
  qualityPreset?: StreamQualityPreset;
  onChangeQualityPreset?: (preset: StreamQualityPreset) => void;
  targetFps?: number;
  fpsAuto?: boolean;
  onChangeTargetFps?: (fps: number | null) => void;
  customBitrateMbps?: number | null;
  onApplyStreamQuality?: (preset: StreamQualityPreset, customMbps: number | null) => void;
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
  sessionTrafficBytes?: number;
  liveRttMs?: number;
  udpFastActive?: boolean;
  activeCodecLabel?: string;
  liveSpeedKbps?: number;
  autoEquilibriumTier?: number;
  pipelineDiag?: PipelineDiagnostics;
  desktopCursorMode?: "smart" | "controller" | "locked";
  onChangeDesktopCursorMode?: (mode: "smart" | "controller" | "locked") => void;
  desktopRelativeSpeed?: number;
  onChangeDesktopRelativeSpeed?: (speed: number) => void;
  relativeMouseLocked?: boolean;
  onToggleRelativeMouse?: () => void;
  remoteCursorCss?: string;
  autoClipboard?: boolean;
  onToggleAutoClipboard?: () => void;
  onSendKeyCombo?: (combo: string) => void;
  gamepadConnected?: boolean;
  desktopTouchMode?: DesktopTouchMode;
  supportsDesktopMultitouch?: boolean;
  onChangeDesktopTouchMode?: (mode: DesktopTouchMode) => void;
  viewport?: ViewportTransform;
  viewportLiveRef?: RefObject<ViewportTransform>;
  onResetViewport?: () => void;
  virtualCursor?: { x: number; y: number; visible: boolean; dragging: boolean };
  virtualCursorLiveRef?: RefObject<{ x: number; y: number; visible: boolean; dragging: boolean }>;
  virtualCursorDomRef?: RefObject<HTMLDivElement | null>;
  pointerSpeed?: number;
  onChangePointerSpeed?: (speed: number) => void;
  autoHideCursor?: boolean;
  onToggleAutoHideCursor?: () => void;
  viewOnlyMode?: boolean;
  onToggleViewOnlyMode?: () => void;
  cssRotated90?: boolean | StageRotationDeg;
  onToggleRotateScreen?: () => void;
  rightClickModeHeld?: boolean;
  onRightClickModeHold?: (held: boolean) => void;
  onModifierHold?: (bit: number, held: boolean) => void;
  remoteAudioEnabled?: boolean;
  onToggleRemoteAudio?: () => void;
  micUplinkActive?: boolean;
  micUplinkSupported?: boolean;
  micUplinkMode?: "continuous" | "push_to_talk";
  onToggleMicUplink?: () => void;
  onMicUplinkPttChange?: (pressed: boolean) => void;
  onChangeMicUplinkMode?: (mode: "continuous" | "push_to_talk") => void;
  hostMuted?: boolean;
  onToggleHostMuted?: () => void;
  restoreSoundOnExit?: boolean;
  onToggleRestoreSoundOnExit?: () => void;
  blackoutEnabled?: boolean;
  onToggleBlackout?: () => void;
  lockHostOnExit?: boolean;
  onToggleLockHostOnExit?: () => void;
  autoUnlockEnabled?: boolean;
  autoUnlockPassword?: string;
  onChangeAutoUnlock?: (enabled: boolean, password: string) => void;
  onTriggerAutoUnlockNow?: () => void;
  forceSafeRelay?: boolean;
  onToggleForceSafeRelay?: () => void;
  onReconnectWithRouteMode?: (deviceId: string, nextMode: DeviceRouteModeOverride) => void;
  endpointCandidates?: DeviceEndpointCandidate[];
  endpointDefaultPort?: number;
  onReconnectWithEndpoint?: (deviceId: string, payload: EndpointSelectionPayload) => void;
  onAddCustomEndpoint?: (hostId: string, addr: string) => Promise<void> | void;
  onOpenEndpointSwitchForHost?: (hostId: string) => void;
  onOpenEndpointSwitchForPending?: () => void;
  onEnterMiniWindow?: () => void;
  onOpenFileTransfer?: () => void;
  onOpenPortMapping?: () => void;
  portMappingActiveCount?: number;
  onDisconnectSession?: () => void;
  smartMacWinMap?: boolean;
  macWinKeymapMode?: MacWinKeymapMode;
  onToggleSmartMacWinMap?: () => void;
  winToMacModifierMap?: WinToMacModifierMap;
  onToggleWinToMacModifierMap?: () => void;
  captureSystemShortcuts?: boolean;
  onToggleCaptureSystemShortcuts?: () => void;
  trackpadGesturePassthrough?: boolean;
  onToggleTrackpadGesturePassthrough?: () => void;
  stickyModifiers?: number;
  onToggleStickyModifier?: (bit: number) => void;
  onSetStickyModifiers?: (mask: number) => void;
  onTapVirtualHidKey?: (usage: number, modifiersOverride?: number) => void;
  onHoldVirtualHidKey?: (usage: number, pressed: boolean, modifiers: number) => void;
  onDirectText?: (text: string) => void;
  onSelectTarget: (host: ConnectedHostView, target: RemoteTargetSummary) => void;
  onRefreshHosts?: () => Promise<void> | void;
  onDisplayResolutionApplied?: () => void;
  onShowToast?: (msg: string) => void;
  onStartTarget: (hostId: string, targetId: string) => void;
  onStopTarget?: (hostId: string, targetId: string) => void;
  onReconnect: () => void;
  streamReconnectNonce?: number;
  reconnectStatus?: {
    active: boolean;
    attempt: number;
    maxAttempts: number;
    exhausted: boolean;
    zeroFrameExhausted?: boolean;
  } | null;
  onRetryReconnectNow?: () => void;
  onSendNav: (
    nav: "back" | "home" | "recents" | "vol_up" | "vol_down" | "rotate" | "wake" | "lock"
  ) => void;
  onSendText: () => void;
  onPushClipboard: () => void;
  onPullClipboard: () => void;
  onBackToDevices: () => void;
  onOpenAuthModal: () => void;
  stageBackHandlerRef?: React.MutableRefObject<(() => boolean) | null>;
  pendingConnect?: {
    label: string;
    subtitle?: string;
    hostId?: string;
  } | null;
  onCancelPendingConnect?: () => void;
  stageViewportState?: StageViewportState;
  fitWindowMap?: Record<string, boolean>;
  onChangeFitWindowMap?: Dispatch<SetStateAction<Record<string, boolean>>>;
  stageMetricsRef?: MutableRefObject<StageViewportMetrics | null>;
  minimapCanvasRef?: RefObject<HTMLCanvasElement | null>;
  onChangeStageScaleMode?: (mode: StageScaleMode, options?: { transient?: boolean }) => void;
  onChangeCustomPhysicalScale?: (scale: number) => void;
  onChangeStagePanOffset?: (nextPan: StagePanOffset) => void;
  onPixelatedChange?: (isPixelated: boolean) => void;
  onMinimapVisibilityChange?: (visible: boolean) => void;
  onStageStreamHintChange?: (hint: {
    forceNative1To1: boolean;
    minAutoShortPx: number;
    viewportPhysicalShortPx: number;
    viewportPhysicalLongPx: number;
  }) => void;
  handToolActive?: boolean;
  spacePanHeld?: boolean;
  onToggleHandTool?: () => void;
  minimapEnabled?: boolean;
  onToggleMinimap?: () => void;
  edgePushGlow?: EdgePushGlowState;
  stageHudToast?: string | null;
  onShowStageHudToast?: (msg: string, durationMs?: number) => void;
  toolbarForceRevealed?: boolean;
  forceExitFullscreenNonce?: number;
  toggleFullscreenNonce?: number;
  handoffHold?: { newVersion: string; reconnected: boolean } | null;
  hostUiHotPill?: { hostId: string; version: string; done: boolean } | null;
  remoteHostUpdateStatus?: RemoteHostUpdateStatus | null;
  onUpdateRemoteHostUpdateStatus?: (status: RemoteHostUpdateStatus) => void;
  hostCursorHidden?: boolean;
  onToggleHostCursorHidden?: () => void;
  onTrackVirtualDisplay?: (hostId: string, targetId: string) => void;
  onUntrackVirtualDisplay?: (hostId: string, targetId: string) => void;
  stageDragOver?: boolean;
  onStageHtml5Drop?: (files: File[]) => void;
  onStageDragOverChange?: (over: boolean) => void;
  stageTransferProgress?: {
    active: boolean;
    direction?: "upload" | "download";
    phase?: "preparing" | "transferring" | "reconnecting";
    doneCount: number;
    totalCount: number;
    transferredBytes: number;
    totalBytes: number;
    activeFileName: string;
    stagedLocalPaths?: string[];
    error?: string | null;
  } | null;
  onDismissTransferProgress?: () => void;
  activeRemoteFileDrag?: {
    files: Array<{ name: string; remotePath: string; sizeBytes: number; isDir: boolean }>;
    hovered: boolean;
  } | null;
  onRemoteDragDockHoverChange?: (hovered: boolean) => void;
  onDropRemoteFilesToLocal?: () => void;
  onStartNativeFileDrag?: (paths: string[]) => void;
  onRevealLocalPath?: (path: string) => void;
  pendingApkDropPrompt?: {
    files: Array<{ localPath: string; fileName: string; sizeBytes: number }>;
    isWebFiles?: File[];
  } | null;
  onResolveApkDropPrompt?: (action: "install" | "share" | "cancel") => void;
  pendingRemoteClipboardBanner?: {
    files: Array<{ name: string; remotePath: string; sizeBytes: number; isDir: boolean }>;
    totalBytes: number;
    targetId?: string;
    ageLabel?: string;
  } | null;
  onConfirmSyncRemoteClipboard?: () => void;
  onDismissRemoteClipboardBanner?: () => void;
  pendingLocalClipboardBanner?: {
    files: Array<{ name: string; localPath: string; sizeBytes: number; isDir: boolean }>;
    totalBytes: number;
    ageLabel?: string;
  } | null;
  onConfirmSyncLocalClipboard?: () => void;
  onDismissLocalClipboardBanner?: () => void;
  onDisableClipboardFilePrompts?: () => void;
  onPasteLocalBundleToRemote?: () => void;
}

const GUIDE_SEEN_KEY = "kuku-remote-guide-v3-seen";
const MOUSE_BTN_POS_KEY = "kuku.remote.mouseBtnPos.v1";
const SHOW_HUD_STATS_KEY = "kuku.remote.showHudStats.v1";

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

import {
  computeDraggedFloatingCoord,
  parseSavedMouseBtnLayout,
  resolveInitialWheelGroupCoord,
  type SavedMouseBtnLayout,
} from "../utils/floatingMouseLayout";

function loadSavedMouseBtnLayout(): SavedMouseBtnLayout {
  if (typeof window === "undefined") return parseSavedMouseBtnLayout(null);
  try {
    return parseSavedMouseBtnLayout(window.localStorage.getItem(MOUSE_BTN_POS_KEY));
  } catch {
    return parseSavedMouseBtnLayout(null);
  }
}

function saveMouseBtnLayout(next: SavedMouseBtnLayout): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(MOUSE_BTN_POS_KEY, JSON.stringify(next));
  } catch {
    // ignore storage quota errors
  }
}

function KukuMouseIcon({ highlight }: { highlight: "left" | "right" | "middle" }) {
  return (
    <svg width="22" height="22" viewBox="0 0 24 24" fill="none" aria-hidden="true">
      <rect x="5.5" y="2.5" width="13" height="19" rx="6.5" fill="rgba(228,228,231,0.78)" />
      {highlight === "left" && (
        <path
          d="M12 2.5 C8.41 2.5 5.5 5.41 5.5 9 V11 H12 V2.5 Z"
          fill="#6366f1"
        />
      )}
      {highlight === "right" && (
        <path
          d="M12 2.5 C15.59 2.5 18.5 5.41 18.5 9 V11 H12 V2.5 Z"
          fill="#6366f1"
        />
      )}
      {highlight === "middle" && (
        <rect x="10.6" y="4.8" width="2.8" height="5.6" rx="1.4" fill="#22d3ee" />
      )}
      <line x1="5.5" y1="11" x2="18.5" y2="11" stroke="rgba(24,24,27,0.45)" strokeWidth="1" />
      <line x1="12" y1="2.5" x2="12" y2="11" stroke="rgba(24,24,27,0.45)" strokeWidth="1" />
    </svg>
  );
}

/**
 * Crisp, compact macOS-proportioned virtual cursor (`14px` arrow instead of oversized `22px`).
 */
function VirtualCursorGraphic({ cssCursor }: { cssCursor: string }) {
  const dropFilter = "drop-shadow(0 1px 1.8px rgba(0,0,0,0.92))";
  if (cssCursor === "text") {
    return (
      <svg
        width="13"
        height="16"
        viewBox="0 0 20 24"
        style={{ transform: "translate(-6.5px, -8px)", filter: dropFilter }}
      >
        <path
          d="M6 3 H14 M10 3 V21 M6 21 H14"
          stroke="#ffffff"
          strokeWidth="2.4"
          strokeLinecap="round"
        />
        <path
          d="M6 3 H14 M10 3 V21 M6 21 H14"
          stroke="#111827"
          strokeWidth="1.0"
          strokeLinecap="round"
        />
      </svg>
    );
  }
  if (cssCursor === "pointer") {
    return (
      <svg
        width="15"
        height="15"
        viewBox="0 0 24 24"
        style={{ transform: "translate(-4px, -1.5px)", filter: dropFilter }}
      >
        <path
          d="M9 2.5a1.5 1.5 0 0 1 1.5 1.5v5.2h1.2a1.4 1.4 0 0 1 1.4 1.2h1.1a1.4 1.4 0 0 1 1.4 1.3h1a1.4 1.4 0 0 1 1.4 1.4v3.4c0 2.8-2.2 5-5 5h-2.2c-2.1 0-3.9-1.2-4.7-3.1l-1.9-4.3a1.4 1.4 0 0 1 2.5-1.2l.8 1.6V4A1.5 1.5 0 0 1 9 2.5Z"
          fill="#ffffff"
          stroke="#111827"
          strokeWidth="1.6"
          strokeLinejoin="round"
        />
      </svg>
    );
  }
  if (cssCursor === "ew-resize" || cssCursor === "col-resize") {
    return (
      <svg
        width="16"
        height="16"
        viewBox="0 0 24 24"
        style={{ transform: "translate(-8px, -8px)", filter: dropFilter }}
      >
        <path
          d="M2 12 L7 7 V10.5 H17 V7 L22 12 L17 17 V13.5 H7 V17 Z"
          fill="#ffffff"
          stroke="#111827"
          strokeWidth="1.5"
          strokeLinejoin="round"
        />
      </svg>
    );
  }
  if (cssCursor === "ns-resize" || cssCursor === "row-resize") {
    return (
      <svg
        width="16"
        height="16"
        viewBox="0 0 24 24"
        style={{ transform: "translate(-8px, -8px)", filter: dropFilter }}
      >
        <path
          d="M12 2 L17 7 H13.5 V17 H17 L12 22 L7 17 H10.5 V7 H7 Z"
          fill="#ffffff"
          stroke="#111827"
          strokeWidth="1.5"
          strokeLinejoin="round"
        />
      </svg>
    );
  }
  if (cssCursor === "nwse-resize" || cssCursor === "nesw-resize") {
    const rot = cssCursor === "nwse-resize" ? 45 : -45;
    return (
      <svg
        width="16"
        height="16"
        viewBox="0 0 24 24"
        style={{
          transform: `translate(-8px, -8px) rotate(${rot}deg)`,
          filter: dropFilter,
        }}
      >
        <path
          d="M2 12 L7 7 V10.5 H17 V7 L22 12 L17 17 V13.5 H7 V17 Z"
          fill="#ffffff"
          stroke="#111827"
          strokeWidth="1.5"
          strokeLinejoin="round"
        />
      </svg>
    );
  }
  if (cssCursor === "grab" || cssCursor === "grabbing" || cssCursor === "move") {
    return (
      <svg
        width="16"
        height="16"
        viewBox="0 0 24 24"
        style={{ transform: "translate(-8px, -8px)", filter: dropFilter }}
      >
        <path
          d="M12 2 L15.5 5.5 H13.2 V10.8 H18.5 V8.5 L22 12 L18.5 15.5 V13.2 H13.2 V18.5 H15.5 L12 22 L8.5 18.5 H10.8 V13.2 H5.5 V15.5 L2 12 L5.5 8.5 V10.8 H10.8 V5.5 H8.5 Z"
          fill="#ffffff"
          stroke="#111827"
          strokeWidth="1.4"
          strokeLinejoin="round"
        />
      </svg>
    );
  }
  if (cssCursor === "crosshair") {
    return (
      <svg
        width="16"
        height="16"
        viewBox="0 0 24 24"
        style={{ transform: "translate(-8px, -8px)", filter: dropFilter }}
      >
        <path
          d="M12 3 V21 M3 12 H21"
          stroke="#ffffff"
          strokeWidth="2.6"
          strokeLinecap="round"
        />
        <path
          d="M12 3 V21 M3 12 H21"
          stroke="#111827"
          strokeWidth="1.1"
          strokeLinecap="round"
        />
      </svg>
    );
  }
  if (cssCursor === "not-allowed") {
    return (
      <svg
        width="15"
        height="15"
        viewBox="0 0 24 24"
        style={{ transform: "translate(-7.5px, -7.5px)", filter: dropFilter }}
      >
        <circle cx="12" cy="12" r="8.5" fill="rgba(17,24,39,0.55)" stroke="#ef4444" strokeWidth="2.4" />
        <path d="M6.3 6.3 L17.7 17.7" stroke="#ef4444" strokeWidth="2.4" strokeLinecap="round" />
      </svg>
    );
  }
  if (cssCursor === "wait" || cssCursor === "progress") {
    return (
      <svg
        width="15"
        height="15"
        viewBox="0 0 24 24"
        style={{ transform: "translate(-7.5px, -7.5px)", filter: dropFilter }}
      >
        <circle cx="12" cy="12" r="8.5" fill="rgba(17,24,39,0.62)" stroke="#ffffff" strokeWidth="2" />
        <path d="M12 7 V12 L15.5 14" stroke="#60a5fa" strokeWidth="2.2" strokeLinecap="round" />
      </svg>
    );
  }
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 24 24"
      style={{ transform: "translate(-1.5px, -1px)", filter: dropFilter }}
    >
      <path
        d="M3 2 L3 19 L8 14.5 L11.5 21 L14 19.7 L10.6 13.3 L17.2 13.3 Z"
        fill="#ffffff"
        stroke="#111827"
        strokeWidth="1.7"
        strokeLinejoin="round"
      />
    </svg>
  );
}

type NativePhysicalScreenPayload =
  | {
      width?: unknown;
      height?: unknown;
      widthPx?: unknown;
      heightPx?: unknown;
      physicalWidth?: unknown;
      physicalHeight?: unknown;
      w?: unknown;
      h?: unknown;
      longPx?: unknown;
      shortPx?: unknown;
    }
  | [unknown, unknown]
  | string
  | null
  | undefined;

function parseNativePhysicalScreen(raw: NativePhysicalScreenPayload): { w: number; h: number } | null {
  if (!raw) return null;
  if (typeof raw === "string") {
    const trimmed = raw.trim();
    if (!trimmed) return null;
    if (trimmed.startsWith("{") || trimmed.startsWith("[")) {
      try {
        return parseNativePhysicalScreen(JSON.parse(trimmed) as NativePhysicalScreenPayload);
      } catch {
        return null;
      }
    }
    const m = /^(\d{3,5})\s*[x×,]\s*(\d{3,5})$/i.exec(trimmed);
    if (m) {
      const w = Number(m[1]);
      const h = Number(m[2]);
      return w >= 320 && h >= 320 ? { w, h } : null;
    }
    return null;
  }
  if (Array.isArray(raw)) {
    const w = Number(raw[0]);
    const h = Number(raw[1]);
    return Number.isFinite(w) && Number.isFinite(h) && w >= 320 && h >= 320
      ? { w: Math.round(w), h: Math.round(h) }
      : null;
  }
  if (typeof raw === "object") {
    const wRaw = raw.width ?? raw.widthPx ?? raw.physicalWidth ?? raw.longPx ?? raw.w;
    const hRaw = raw.height ?? raw.heightPx ?? raw.physicalHeight ?? raw.shortPx ?? raw.h;
    const w = Number(wRaw);
    const h = Number(hRaw);
    return Number.isFinite(w) && Number.isFinite(h) && w >= 320 && h >= 320
      ? { w: Math.round(w), h: Math.round(h) }
      : null;
  }
  return null;
}

function readNativePhysicalDisplaySize(): { w: number; h: number } | null {
  if (typeof window === "undefined") return null;
  const winAny = window as unknown as {
    __KUKU_PHYSICAL_SCREEN__?: NativePhysicalScreenPayload;
    __KUKU_ANDROID_UI__?: { getPhysicalDisplaySize?: () => NativePhysicalScreenPayload };
    KukuWindowInsets?: { getPhysicalDisplaySize?: () => NativePhysicalScreenPayload };
    KukuWindowInsetsBridge?: { getPhysicalDisplaySize?: () => NativePhysicalScreenPayload };
  };
  const candidates: Array<() => NativePhysicalScreenPayload> = [
    () => winAny.__KUKU_PHYSICAL_SCREEN__,
    () => winAny.__KUKU_ANDROID_UI__?.getPhysicalDisplaySize?.(),
    () => winAny.KukuWindowInsets?.getPhysicalDisplaySize?.(),
    () => winAny.KukuWindowInsetsBridge?.getPhysicalDisplaySize?.(),
  ];
  for (const getter of candidates) {
    try {
      const parsed = parseNativePhysicalScreen(getter());
      if (parsed) return parsed;
    } catch {
      // ignore bridge errors
    }
  }
  return null;
}

function resolveMobileMatchedPhysDims(
  realDpr: number,
  isCssRotated: boolean
): { physLong: number; physShort: number; largeUnrotated: boolean } {
  if (typeof window === "undefined") {
    return { physLong: 1920, physShort: 1080, largeUnrotated: false };
  }
  const winW = window.innerWidth || window.screen?.width || 800;
  const winH = window.innerHeight || window.screen?.height || 400;
  const nativePhys = readNativePhysicalDisplaySize();
  const isLargeUnrotated = Math.min(winW, winH) >= 540 && !isCssRotated;

  if (nativePhys) {
    const natLong = Math.max(nativePhys.w, nativePhys.h);
    const natShort = Math.min(nativePhys.w, nativePhys.h);
    if (isLargeUnrotated) {
      const isLandscape = winW >= winH;
      let physW = Math.max(800, (isLandscape ? natLong : natShort) & ~1);
      let physH = Math.max(600, (isLandscape ? natShort : natLong) & ~1);
      if (physW > 3840 || physH > 3840) {
        const scale = Math.min(3840 / physW, 3840 / physH);
        physW = Math.max(800, Math.round(physW * scale) & ~1);
        physH = Math.max(600, Math.round(physH * scale) & ~1);
      }
      return { physLong: physW, physShort: physH, largeUnrotated: true };
    }
    let physLong = Math.max(800, natLong & ~1);
    let physShort = Math.max(600, natShort & ~1);
    if (physLong > 4096 || physShort > 2560) {
      const scale = Math.min(4096 / physLong, 2560 / physShort);
      physLong = Math.max(800, Math.round(physLong * scale) & ~1);
      physShort = Math.max(600, Math.round(physShort * scale) & ~1);
    }
    return { physLong, physShort, largeUnrotated: false };
  }

  if (isLargeUnrotated) {
    let physW = Math.max(800, Math.round(winW * realDpr) & ~1);
    let physH = Math.max(600, Math.round(winH * realDpr) & ~1);
    if (physW > 3840 || physH > 3840) {
      const scale = Math.min(3840 / physW, 3840 / physH);
      physW = Math.max(800, Math.round(physW * scale) & ~1);
      physH = Math.max(600, Math.round(physH * scale) & ~1);
    }
    return { physLong: physW, physShort: physH, largeUnrotated: true };
  }
  const rawLong = Math.round(Math.max(winW, winH) * realDpr) & ~1;
  const rawShort = Math.round(Math.min(winW, winH) * realDpr) & ~1;
  let physLong = Math.max(800, rawLong);
  let physShort = Math.max(600, rawShort);
  if (physLong > 4096 || physShort > 2560) {
    const scale = Math.min(4096 / physLong, 2560 / physShort);
    physLong = Math.max(800, Math.round(physLong * scale) & ~1);
    physShort = Math.max(600, Math.round(physShort * scale) & ~1);
  }
  return { physLong, physShort, largeUnrotated: false };
}

export function RemoteStageView(props: RemoteStageViewProps) {
  const {
    t,
    isMobile = false,
    account,
    cloudEnabled,
    onOpenAuthModal,
    singleWindowMode = false,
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
    onOpenDisplayInTab,
    onOpenAllDisplaysInTabs,
    activeHost,
    activeTarget,
    streamStats,
    hasFirstFrame,
    streamStale,
    setStreamStale,
    activeKeymap,
    presets = [],
    onToggleKeymapMaster,
    onSelectPreset,
    keyboardInsetPx,
    softKeyboardVisible = false,
    quickTextInput,
    setQuickTextInput,
    canvasRef,
    canvasKey = 0,
    stageBoxRef,
    stageWrapRef,
    stageTransformDomRef,
    onCanvasPointer,
    mouseFeedback,
    onCanvasWheel,
    onFloatingMouseButton,
    onFloatingWheelDelta,
    onVirtualMousePointer,
    onKeymapRelativePointer,
    onKeymapGamepad,
    onKeymapReleaseAll,
    onApplyMobileViewportPan,
    lastDesktopFocusNormRef,
    onMobileObstacleMetricsChange,
    qualityPreset = "auto",
    onChangeQualityPreset,
    targetFps = 60,
    fpsAuto = true,
    onChangeTargetFps,
    customBitrateMbps = null,
    onApplyStreamQuality,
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
    sessionTrafficBytes = 0,
    liveRttMs = 0,
    udpFastActive = false,
    activeCodecLabel = "HEVC / H.264",
    liveSpeedKbps = 0,
    autoEquilibriumTier = 1,
    pipelineDiag,
    desktopCursorMode = "smart",
    onChangeDesktopCursorMode,
    desktopRelativeSpeed,
    onChangeDesktopRelativeSpeed,
    relativeMouseLocked = false,
    onToggleRelativeMouse,
    remoteCursorCss = "default",
    autoClipboard = false,
    onToggleAutoClipboard,
    onSendKeyCombo,
    gamepadConnected = false,
    desktopTouchMode = "trackpad",
    supportsDesktopMultitouch,
    onChangeDesktopTouchMode,
    viewport = { zoom: 1, panX: 0, panY: 0 },
    viewportLiveRef,
    onResetViewport,
    virtualCursor,
    virtualCursorLiveRef,
    virtualCursorDomRef,
    pointerSpeed = 1.0,
    onChangePointerSpeed,
    autoHideCursor = true,
    onToggleAutoHideCursor,
    viewOnlyMode = false,
    onToggleViewOnlyMode,
    cssRotated90 = false,
    onToggleRotateScreen,
    rightClickModeHeld = false,
    onRightClickModeHold,
    onModifierHold,
    remoteAudioEnabled = true,
    onToggleRemoteAudio,
    micUplinkActive = false,
    micUplinkSupported,
    micUplinkMode = "continuous",
    onToggleMicUplink,
    onMicUplinkPttChange,
    onChangeMicUplinkMode,
    hostMuted = false,
    onToggleHostMuted,
    restoreSoundOnExit = true,
    onToggleRestoreSoundOnExit,
    blackoutEnabled = false,
    onToggleBlackout,
    lockHostOnExit = false,
    onToggleLockHostOnExit,
    autoUnlockEnabled = false,
    autoUnlockPassword = "",
    onChangeAutoUnlock,
    onTriggerAutoUnlockNow,
    forceSafeRelay = false,
    onToggleForceSafeRelay,
    onReconnectWithRouteMode,
    endpointCandidates = [],
    endpointDefaultPort = 17582,
    onReconnectWithEndpoint,
    onAddCustomEndpoint,
    onOpenEndpointSwitchForHost,
    onOpenEndpointSwitchForPending,
    onEnterMiniWindow,
    onOpenFileTransfer,
    onOpenPortMapping,
    portMappingActiveCount,
    onDisconnectSession,
    smartMacWinMap = false,
    macWinKeymapMode,
    onToggleSmartMacWinMap,
    winToMacModifierMap,
    onToggleWinToMacModifierMap,
    captureSystemShortcuts = true,
    onToggleCaptureSystemShortcuts,
    trackpadGesturePassthrough = true,
    onToggleTrackpadGesturePassthrough,
    stickyModifiers = 0,
    onToggleStickyModifier,
    onSetStickyModifiers,
    onTapVirtualHidKey,
    onHoldVirtualHidKey,
    onDirectText,
    onSelectTarget,
    onStartTarget,
    onStopTarget,
    onReconnect,
    streamReconnectNonce = 0,
    reconnectStatus = null,
    onRetryReconnectNow,
    onSendNav,
    onSendText,
    onPushClipboard,
    onPullClipboard,
    onBackToDevices,
    stageBackHandlerRef,
    onRefreshHosts,
    onDisplayResolutionApplied,
    onShowToast,
    pendingConnect = null,
    onCancelPendingConnect,
    stageViewportState = DEFAULT_STAGE_VIEWPORT_STATE,
    fitWindowMap: fitWindowMapProp,
    onChangeFitWindowMap: onChangeFitWindowMapProp,
    stageMetricsRef,
    minimapCanvasRef,
    onChangeStageScaleMode,
    onChangeCustomPhysicalScale,
    onChangeStagePanOffset,
    onPixelatedChange,
    onMinimapVisibilityChange,
    onStageStreamHintChange,
    handToolActive = false,
    spacePanHeld = false,
    onToggleHandTool,
    minimapEnabled = true,
    onToggleMinimap,
    edgePushGlow = { left: 0, right: 0, top: 0, bottom: 0 },
    stageHudToast = null,
    onShowStageHudToast,
    toolbarForceRevealed = false,
    forceExitFullscreenNonce = 0,
    toggleFullscreenNonce = 0,
    handoffHold = null,
    hostUiHotPill = null,
    remoteHostUpdateStatus = null,
    onUpdateRemoteHostUpdateStatus,
    hostCursorHidden = false,
    onToggleHostCursorHidden,
    onTrackVirtualDisplay,
    onUntrackVirtualDisplay,
    stageDragOver = false,
    onStageHtml5Drop,
    onStageDragOverChange,
    stageTransferProgress = null,
    onDismissTransferProgress,
    activeRemoteFileDrag = null,
    onRemoteDragDockHoverChange,
    onDropRemoteFilesToLocal,
    onStartNativeFileDrag,
    onRevealLocalPath,
    pendingApkDropPrompt = null,
    onResolveApkDropPrompt,
    pendingRemoteClipboardBanner = null,
    onConfirmSyncRemoteClipboard,
    onDismissRemoteClipboardBanner,
    pendingLocalClipboardBanner = null,
    onConfirmSyncLocalClipboard,
    onDismissLocalClipboardBanner,
    onDisableClipboardFilePrompts,
    onPasteLocalBundleToRemote,
  } = props;

  const html5DragDepthRef = useRef(0);
  const fpsAutoRef = useRef(fpsAuto);
  fpsAutoRef.current = fpsAuto;
  const targetFpsRef = useRef(targetFps);
  targetFpsRef.current = targetFps;
  const customBitrateMbpsRef = useRef(customBitrateMbps);
  customBitrateMbpsRef.current = customBitrateMbps;
  const qualityPresetRef = useRef<StreamQualityPreset>(qualityPreset);
  qualityPresetRef.current = qualityPreset;
  const hostSupportsHiDpiMapRef = useRef<Record<string, boolean>>({});
  const signalBarsStabilityRef = useRef<SignalBarsStabilityState>(
    createSignalBarsStabilityState()
  );
  const onDisplayResolutionAppliedRef = useRef(onDisplayResolutionApplied);
  onDisplayResolutionAppliedRef.current = onDisplayResolutionApplied;
  const onChangeStageScaleModeRef = useRef(onChangeStageScaleMode);
  onChangeStageScaleModeRef.current = onChangeStageScaleMode;
  const stageScaleModeRef = useRef<StageScaleMode>(stageViewportState.scaleMode);
  stageScaleModeRef.current = stageViewportState.scaleMode;
  const onChangeStagePanOffsetRef = useRef(onChangeStagePanOffset);
  onChangeStagePanOffsetRef.current = onChangeStagePanOffset;
  const onShowToastRef = useRef(onShowToast);
  onShowToastRef.current = onShowToast;
  const tRef = useRef(t);
  tRef.current = t;

  const [isFullscreen, setIsFullscreen] = useState(false);
  const [liveDpr, setLiveDpr] = useState<number>(() =>
    typeof window !== "undefined" ? Math.max(0.5, window.devicePixelRatio || 1) : 1
  );
  const [displayFrameSize, setDisplayFrameSize] = useState<{ width: number; height: number }>({
    width: 0,
    height: 0,
  });
  const [handDragging, setHandDragging] = useState(false);
  const handDragRef = useRef<{
    active: boolean;
    pointerId: number;
    startClientX: number;
    startClientY: number;
    startPanX: number;
    startPanY: number;
  }>({
    active: false,
    pointerId: -1,
    startClientX: 0,
    startClientY: 0,
    startPanX: 0,
    startPanY: 0,
  });

  useEffect(() => {
    if (typeof window === "undefined") return;
    let cancelled = false;
    const syncFs = () => {
      void remoteApi.getWindowFullscreen().then((fs) => {
        if (!cancelled) setIsFullscreen(fs);
      });
    };
    syncFs();
    const onDomFs = () => syncFs();
    document.addEventListener("fullscreenchange", onDomFs);
    window.addEventListener("resize", syncFs, { passive: true });
    return () => {
      cancelled = true;
      document.removeEventListener("fullscreenchange", onDomFs);
      window.removeEventListener("resize", syncFs);
    };
  }, []);

  useEffect(() => {
    if (forceExitFullscreenNonce <= 0) return;
    void remoteApi.setWindowFullscreen(false).then(setIsFullscreen);
  }, [forceExitFullscreenNonce]);

  useEffect(() => {
    if (toggleFullscreenNonce <= 0) return;
    void remoteApi
      .getWindowFullscreen()
      .then((cur) => {
        const nextFs = !cur;
        if (nextFs) {
          collapsePinnedTopBarOnFullscreenEntry();
        }
        return remoteApi.setWindowFullscreen(nextFs);
      })
      .then(setIsFullscreen)
      .catch(() => {});
  }, [toggleFullscreenNonce]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    window.dispatchEvent(
      new CustomEvent("kuku-window-fullscreen-changed", { detail: { fullscreen: isFullscreen } })
    );
  }, [isFullscreen]);

  // Live `devicePixelRatio` tracking across monitor drags / OS DPI scaling changes
  useEffect(() => {
    if (typeof window === "undefined") return;
    let mql: MediaQueryList | null = null;
    const updateDpr = () => {
      const next = Math.max(0.5, window.devicePixelRatio || 1);
      setLiveDpr((prev) => (Math.abs(prev - next) < 0.001 ? prev : next));
    };
    const bindDprMedia = () => {
      mql?.removeEventListener?.("change", onMqlChange);
      if (typeof window.matchMedia === "function") {
        mql = window.matchMedia(`(resolution: ${window.devicePixelRatio || 1}dppx)`);
        mql.addEventListener?.("change", onMqlChange);
      }
    };
    const onMqlChange = () => {
      updateDpr();
      bindDprMedia();
    };
    updateDpr();
    bindDprMedia();
    window.addEventListener("resize", updateDpr, { passive: true });
    return () => {
      mql?.removeEventListener?.("change", onMqlChange);
      window.removeEventListener("resize", updateDpr);
    };
  }, []);

  // Mobile KuKu states
  const [mobileKeyboardOpen, setMobileKeyboardOpen] = useState(false);
  const [keyboardObstaclePx, setKeyboardObstaclePx] = useState(0);
  const [unoccludedFrameSize, setUnoccludedFrameSize] = useState<{ width: number; height: number }>({
    width: 0,
    height: 0,
  });
  const [stagePrefs, setStagePrefs] = useState<StageShortcutPreferences>(() =>
    loadStageShortcutPreferences()
  );
  const stageTopBarModeRef = useRef(stagePrefs.stageTopBarMode);
  stageTopBarModeRef.current = stagePrefs.stageTopBarMode;
  const collapsePinnedTopBarOnFullscreenEntry = () => {
    if (stageTopBarModeRef.current === "pinned") {
      const saved = saveStageShortcutPreferences({ stageTopBarMode: "auto" });
      setStagePrefs(saved);
    }
  };
  const wasMobileKeyboardOccludingRef = useRef(false);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onSync = (ev: Event) => {
      const detail = (ev as CustomEvent<StageShortcutPreferences>).detail;
      const resolved = detail ?? loadStageShortcutPreferences();
      setStagePrefs(resolved);
      setShowMicInQuickBar(resolved.mobileShowMicInQuickBar);
      setAutoHideToolbar(resolved.mobileAutoHideToolbar);
      setEdgeShortcutsVisible(resolved.mobileEdgeShortcutsVisible);
      setFloatingMouseVisible(resolved.mobileFloatingMouseVisible);
    };
    const onStorage = () => {
      const resolved = loadStageShortcutPreferences();
      setStagePrefs(resolved);
      setShowMicInQuickBar(resolved.mobileShowMicInQuickBar);
      setAutoHideToolbar(resolved.mobileAutoHideToolbar);
      setEdgeShortcutsVisible(resolved.mobileEdgeShortcutsVisible);
      setFloatingMouseVisible(resolved.mobileFloatingMouseVisible);
    };
    window.addEventListener(STAGE_PREFS_SYNC_EVENT, onSync);
    window.addEventListener("storage", onStorage);
    return () => {
      window.removeEventListener(STAGE_PREFS_SYNC_EVENT, onSync);
      window.removeEventListener("storage", onStorage);
    };
  }, []);

  // Measure `displayFrameSize` of `stageWrapRef` inner content-box across both desktop & mobile
  // so WebKit (including iOS 14–15 without CSS container queries) always computes exact
  // aspect-locked pixel dimensions without `<canvas>` blowing up to intrinsic backing size.
  useLayoutEffect(() => {
    if (typeof window === "undefined") return;
    const el = stageWrapRef?.current;
    if (!el) return;
    const measure = () => {
      const cs = window.getComputedStyle(el);
      const padL = parseFloat(cs.paddingLeft || "0") || 0;
      const padR = parseFloat(cs.paddingRight || "0") || 0;
      const padT = parseFloat(cs.paddingTop || "0") || 0;
      const padB = parseFloat(cs.paddingBottom || "0") || 0;
      const w = Math.max(0, Math.floor(el.clientWidth - padL - padR));
      const h = Math.max(0, Math.floor(el.clientHeight - padT - padB));
      if (w > 0 && h > 0) {
        setDisplayFrameSize((prev) =>
          prev.width === w && prev.height === h ? prev : { width: w, height: h }
        );
        if (!mobileKeyboardOpen && !softKeyboardVisible && keyboardInsetPx <= 0 && keyboardObstaclePx <= 0) {
          setUnoccludedFrameSize((prev) =>
            prev.width === w && prev.height === h ? prev : { width: w, height: h }
          );
        }
      }
    };
    measure();
    // Re-measure after tao's async SWP_ASYNCWINDOWPOS settle when fullscreen toggles on desktop.
    let fsSettleRaf = 0;
    let fsSettleTimer120: number | null = null;
    let fsSettleTimer280: number | null = null;
    if (!isMobile) {
      fsSettleRaf = window.requestAnimationFrame(measure);
      fsSettleTimer120 = window.setTimeout(measure, 120);
      fsSettleTimer280 = window.setTimeout(measure, 280);
    }
    let ro: ResizeObserver | null = null;
    let measureRaf = 0;
    if (typeof ResizeObserver !== "undefined") {
      ro = new ResizeObserver(() => {
        if (measureRaf) return;
        measureRaf = window.requestAnimationFrame(() => {
          measureRaf = 0;
          measure();
        });
      });
      ro.observe(el);
    }
    const onOrientChange = () => {
      measure();
      window.requestAnimationFrame(measure);
    };
    window.addEventListener("resize", measure, { passive: true });
    window.addEventListener("orientationchange", onOrientChange);
    window.screen?.orientation?.addEventListener?.("change", onOrientChange);
    window.visualViewport?.addEventListener("resize", measure, { passive: true });
    return () => {
      if (fsSettleRaf) window.cancelAnimationFrame(fsSettleRaf);
      if (fsSettleTimer120 !== null) window.clearTimeout(fsSettleTimer120);
      if (fsSettleTimer280 !== null) window.clearTimeout(fsSettleTimer280);
      if (measureRaf) window.cancelAnimationFrame(measureRaf);
      ro?.disconnect();
      window.removeEventListener("resize", measure);
      window.removeEventListener("orientationchange", onOrientChange);
      window.screen?.orientation?.removeEventListener?.("change", onOrientChange);
      window.visualViewport?.removeEventListener("resize", measure);
    };
  }, [
    isMobile,
    stageWrapRef,
    activeHost?.host_id,
    activeTarget?.id,
    isFullscreen,
    stagePrefs.stageTopBarMode,
    cssRotated90,
    keyboardInsetPx,
    softKeyboardVisible,
    mobileKeyboardOpen,
    keyboardObstaclePx,
  ]);
  const [mobileActionsOpen, setMobileActionsOpen] = useState(false);
  const [mobileControlCenterInitialPage, setMobileControlCenterInitialPage] =
    useState<ControlCenterPage>("main");
  const [floatingMouseVisible, setFloatingMouseVisible] = useState<boolean>(() =>
    loadMobileFloatingMouseVisible()
  );
  const [touchVirtualMouseEnabled, setTouchVirtualMouseEnabled] = useState<boolean>(() =>
    loadTouchVirtualMouseEnabled()
  );
  const [touchKeymapStore, setTouchKeymapStore] = useState<TouchKeymapStoreState>(() =>
    loadTouchKeymapStore()
  );
  const pluginStageCursor = usePluginStageCursor();
  const pluginGestureBindings = usePluginGestureBindings();
  const pluginHudPolicy = usePluginHudPolicy();
  const pluginHudDock = usePluginHudDockLayout();
  const pluginLpTimerRef = useRef<number | null>(null);
  const pluginLpRafRef = useRef<number | null>(null);
  const pluginLpStartRef = useRef<{ x: number; y: number; button: number; ts: number } | null>(null);
  const stageBoxRectCacheRef = useRef<{ rect: DOMRect; ts: number } | null>(null);
  const pluginTouchStartRef = useRef<{ x: number; y: number; fingers: number; ts: number } | null>(null);

  const cancelPluginLongPress = useCallback(() => {
    if (pluginLpTimerRef.current !== null) {
      window.clearTimeout(pluginLpTimerRef.current);
      pluginLpTimerRef.current = null;
    }
    if (pluginLpRafRef.current !== null) {
      window.cancelAnimationFrame(pluginLpRafRef.current);
      pluginLpRafRef.current = null;
    }
    pluginLpStartRef.current = null;
    publishStageLongPressProgress(null);
  }, []);

  const executePluginGestureBinding = useCallback(
    (binding: (typeof pluginGestureBindings)[number], x: number, y: number) => {
      emitPluginBusEvent({
        name: "gesture.triggered",
        targetPluginId: binding.pluginId,
        params: { id: binding.id, trigger: binding.trigger, x, y },
      });
      if (!activeHost || !activeTarget) return;
      if (binding.action === "right_click") {
        void remoteApi.sendRemotePointer(activeHost.host_id, false, 2, Math.round(x), Math.round(y));
        window.setTimeout(() => {
          void remoteApi.sendRemotePointer(activeHost.host_id, false, 0, Math.round(x), Math.round(y));
        }, 40);
      } else if (binding.action === "middle_click") {
        void remoteApi.sendRemotePointer(activeHost.host_id, false, 4, Math.round(x), Math.round(y));
        window.setTimeout(() => {
          void remoteApi.sendRemotePointer(activeHost.host_id, false, 0, Math.round(x), Math.round(y));
        }, 40);
      } else if (binding.action === "key_combo" && binding.keyCombo) {
        void remoteApi.sendRemoteKeyCombo(activeHost.host_id, activeTarget.id, binding.keyCombo);
      } else if (binding.action === "open_floating") {
        openPluginFloatingPanel({ pluginId: binding.pluginId });
      }
    },
    [activeHost, activeTarget]
  );

  useEffect(() => () => cancelPluginLongPress(), [cancelPluginLongPress]);
  const [touchKeymapEditorOpen, setTouchKeymapEditorOpen] = useState(false);
  const [touchKeymapDrawerOpen, setTouchKeymapDrawerOpen] = useState(false);
  const [touchKeymapEditingPlan, setTouchKeymapEditingPlan] = useState<TouchKeymapPlan | null>(null);

  useEffect(() => {
    const sync = (ev: Event) => {
      const detail = (ev as CustomEvent<TouchKeymapStoreState>).detail;
      if (detail && detail.v === 1) {
        setTouchKeymapStore(detail);
      } else {
        setTouchKeymapStore(loadTouchKeymapStore());
      }
    };
    window.addEventListener(TOUCH_KEYMAP_SYNC_EVENT, sync);
    return () => window.removeEventListener(TOUCH_KEYMAP_SYNC_EVENT, sync);
  }, []);

  const updateTouchKeymapStore = useCallback(
    (updater: (prev: TouchKeymapStoreState) => TouchKeymapStoreState) => {
      setTouchKeymapStore((prev) => saveTouchKeymapStore(updater(prev)));
    },
    []
  );

  // Isolate synced cloud keymap plans when switching signed-in accounts.
  const cloudAccountEmailKey =
    CLOUD_COMPILED_IN && (cloudEnabled ?? true) && account?.signed_in && account?.email
      ? account.email.trim().toLowerCase()
      : null;
  useEffect(() => {
    if (!cloudAccountEmailKey) return;
    setTouchKeymapStore((prev) => {
      const next = reconcileStoreForCloudAccount(prev, cloudAccountEmailKey);
      return next === prev ? prev : saveTouchKeymapStore(next);
    });
  }, [cloudAccountEmailKey]);

  const activeTouchKeymapPlan = useMemo(
    () => resolveEffectivePlan(touchKeymapStore, activeHost?.host_id),
    [touchKeymapStore, activeHost?.host_id]
  );

  const handleSelectTouchKeymapPlan = useCallback(
    (planId: string) => {
      const hostId = activeHost?.host_id;
      updateTouchKeymapStore((prev) => ({
        ...prev,
        activePlanId: planId,
        planByHost: hostId ? { ...prev.planByHost, [hostId]: planId } : prev.planByHost,
      }));
    },
    [activeHost?.host_id, updateTouchKeymapStore]
  );
  const touchVmouseBackRef = useRef<(() => boolean) | null>(null);
  const mobileControlCenterBackRef = useRef<(() => boolean) | null>(null);
  const localViewportFallbackRef = useRef<ViewportTransform>(viewport);
  localViewportFallbackRef.current = viewport;
  const [micEnabled, setMicEnabled] = useState(false);
  const [showMicInQuickBar, setShowMicInQuickBar] = useState<boolean>(() =>
    loadMobileShowMicInQuickBar()
  );
  const [autoHideToolbar, setAutoHideToolbar] = useState<boolean>(() =>
    loadMobileAutoHideToolbar()
  );
  const [toolbarAutoHidden, setToolbarAutoHidden] = useState(false);
  const [railCollapsed, setRailCollapsed] = useState(false);
  const [mobileTopHudCollapsed, setMobileTopHudCollapsed] = useState(false);
  const [mobileTopHudTempExpanded, setMobileTopHudTempExpanded] = useState(false);
  const [mobileTopHudDragRatio, setMobileTopHudDragRatio] = useState<number | null>(null);
  const mobileTopHudDragRef = useRef<{
    active: boolean;
    moved: boolean;
    pointerId: number;
    startX: number;
    startY: number;
    startRatio: number;
  }>({ active: false, moved: false, pointerId: -1, startX: 0, startY: 0, startRatio: 0.26 });
  const [edgeDisplayDragOffsetPx, setEdgeDisplayDragOffsetPx] = useState(0);
  const edgeDisplaySwipeRef = useRef<{
    active: boolean;
    pointerId: number;
    startX: number;
    startY: number;
    triggered: boolean;
  }>({ active: false, pointerId: -1, startX: 0, startY: 0, triggered: false });

  useEffect(() => {
    setMobileTopHudCollapsed(false);
    setMobileTopHudTempExpanded(false);
    setSignalPopupOpen(false);
    setLagPopupOpen(false);
  }, [stagePrefs.stageTopBarMode]);
  const [edgeShortcutsVisible, setEdgeShortcutsVisible] = useState<boolean>(() =>
    loadMobileEdgeShortcutsVisible()
  );
  const [gestureGuideOpen, setGestureGuideOpen] = useState(false);
  const [signalPopupOpen, setSignalPopupOpen] = useState(false);
  const [lagPopupOpen, setLagPopupOpen] = useState(false);
  const [deviceRouteMode, setDeviceRouteMode] = useState<DeviceRouteModeOverride>(() =>
    activeHost?.host_id ? getDeviceRouteModeOverride(activeHost.host_id) : "inherit"
  );
  const [preferredEndpoint, setPreferredEndpoint] = useState<string | null>(() =>
    activeHost?.host_id ? getDevicePreferredEndpoint(activeHost.host_id) : null
  );
  const [pendingSlowHint, setPendingSlowHint] = useState(false);

  useEffect(() => {
    if (!pendingConnect) {
      setPendingSlowHint(false);
      return;
    }
    setPendingSlowHint(false);
    const timer = window.setTimeout(() => {
      setPendingSlowHint(true);
    }, 3200);
    return () => window.clearTimeout(timer);
  }, [pendingConnect?.hostId, pendingConnect?.label]);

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
    const onStorage = (ev: StorageEvent) => {
      if (!ev.key || ev.key === "kuku.remote.deviceRouteMode.v1") {
        setDeviceRouteMode(hid ? getDeviceRouteModeOverride(hid) : "inherit");
      }
      if (!ev.key || ev.key === DEVICE_PREFERRED_ENDPOINT_STORAGE_KEY) {
        setPreferredEndpoint(hid ? getDevicePreferredEndpoint(hid) : null);
      }
    };
    window.addEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, onRouteChange);
    window.addEventListener("storage", onStorage);
    const unsubEp = subscribeDevicePreferredEndpoints(() => {
      setPreferredEndpoint(hid ? getDevicePreferredEndpoint(hid) : null);
      setDeviceRouteMode(hid ? getDeviceRouteModeOverride(hid) : "inherit");
    });
    return () => {
      window.removeEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, onRouteChange);
      window.removeEventListener("storage", onStorage);
      unsubEp();
    };
  }, [activeHost?.host_id]);
  const [zeroFrameSlowHint, setZeroFrameSlowHint] = useState(false);
  const firstFrameAtRef = useRef(0);

  useEffect(() => {
    firstFrameAtRef.current = hasFirstFrame ? Date.now() : 0;
  }, [hasFirstFrame, activeHost?.host_id, activeTarget?.id]);

  useEffect(() => {
    const waitingForFirstFrame = Boolean(
      activeHost?.connected &&
        activeTarget &&
        !hasFirstFrame &&
        activeTarget.status !== "stopped" &&
        activeTarget.status !== "failed" &&
        activeTarget.status !== "starting"
    );
    if (!waitingForFirstFrame) {
      setZeroFrameSlowHint(false);
      return undefined;
    }
    setZeroFrameSlowHint(false);
    const id = window.setTimeout(() => {
      setZeroFrameSlowHint(true);
    }, 5000);
    return () => window.clearTimeout(id);
  }, [activeHost?.connected, activeHost?.host_id, activeTarget?.id, activeTarget?.status, hasFirstFrame]);

  // Auto-collapse mobile top-left HUD into edge reveal tab in `auto` mode (3.5s)
  useEffect(() => {
    if (
      !isMobile ||
      !hasFirstFrame ||
      stagePrefs.stageTopBarMode !== "auto" ||
      mobileTopHudCollapsed ||
      signalPopupOpen ||
      lagPopupOpen
    ) {
      return;
    }
    const id = window.setTimeout(() => setMobileTopHudCollapsed(true), 3500);
    return () => window.clearTimeout(id);
  }, [
    isMobile,
    hasFirstFrame,
    stagePrefs.stageTopBarMode,
    mobileTopHudCollapsed,
    signalPopupOpen,
    lagPopupOpen,
  ]);

  // Auto-collapse temporary expansion in `auto_hide` mode (4.0s)
  useEffect(() => {
    if (
      !isMobile ||
      stagePrefs.stageTopBarMode !== "auto_hide" ||
      !mobileTopHudTempExpanded ||
      signalPopupOpen ||
      lagPopupOpen
    ) {
      return;
    }
    const id = window.setTimeout(() => setMobileTopHudTempExpanded(false), 4000);
    return () => window.clearTimeout(id);
  }, [
    isMobile,
    stagePrefs.stageTopBarMode,
    mobileTopHudTempExpanded,
    signalPopupOpen,
    lagPopupOpen,
  ]);

  // Fold top-left HUD alongside auto-hiding bottom/rail toolbar (unless pinned or popup open)
  useEffect(() => {
    if (
      !isMobile ||
      !autoHideToolbar ||
      !toolbarAutoHidden ||
      signalPopupOpen ||
      lagPopupOpen ||
      stagePrefs.stageTopBarMode === "pinned"
    ) {
      return;
    }
    setMobileTopHudCollapsed(true);
    setMobileTopHudTempExpanded(false);
  }, [
    isMobile,
    autoHideToolbar,
    toolbarAutoHidden,
    signalPopupOpen,
    lagPopupOpen,
    stagePrefs.stageTopBarMode,
  ]);
  const [uncontrolledFitWindowMap, setUncontrolledFitWindowMap] = useState<
    Record<string, boolean>
  >({});
  const fitWindowMap = fitWindowMapProp ?? uncontrolledFitWindowMap;
  const setFitWindowMap = onChangeFitWindowMapProp ?? setUncontrolledFitWindowMap;
  const [fitWindowPermanentMap, setFitWindowPermanentMap] = useState<Record<string, boolean>>({});
  const [sessionPinnedResShortMap, setSessionPinnedResShortMap] = useState<Record<string, number>>({});
  const [savedResPolicies, setSavedResPolicies] = useState<
    Record<string, SavedDisplayResolutionPolicy>
  >(() => loadAllDisplayResolutionPolicies());
  const [savedSystemScales, setSavedSystemScales] = useState<
    Record<string, SavedDisplaySystemScalePolicy>
  >(() => loadAllDisplaySystemScales());
  const [pendingResScopeSpec, setPendingResScopeSpec] =
    useState<DisplayResolutionRequestSpec | null>(null);
  const [applyingResScope, setApplyingResScope] = useState(false);
  const [displayModesRefreshNonce, setDisplayModesRefreshNonce] = useState(0);
  const appliedConnEpochRef = useRef<string>("");
  const manualSessionResOverrideRef = useRef<Set<string>>(new Set());
  const scaleSettleVerifyTimerRef = useRef<number | null>(null);
  const orientationResizeTimerRef = useRef<number | null>(null);
  const lastOrientationResizeKeyRef = useRef<string>("");
  const lastFitReqRef = useRef<{ key: string; w: number; h: number }>({ key: "", w: 0, h: 0 });
  const [oneToOneFullscreenActive, setOneToOneFullscreenActive] = useState(false);
  const oneToOneFullscreenActiveRef = useRef(false);
  oneToOneFullscreenActiveRef.current = oneToOneFullscreenActive;
  const fitWindowEdidHintShownRef = useRef<Set<string>>(new Set());
  const fitWindowErrHintShownRef = useRef<Set<string>>(new Set());
  const fitOscillationGuardRef = useRef<FitOscillationGuard>(new FitOscillationGuard());
  const [mobileNative1To1Forced, setMobileNative1To1Forced] = useState(false);
  const wasFullscreenRef = useRef(false);
  const autoFitFrom1To1FullscreenRef = useRef<{
    sessionKey: string;
    hostId: string;
    targetId: string;
  } | null>(null);
  const autoScaleFrom1To1FullscreenRef = useRef<StageScaleMode | null>(null);
  const fitWindowMapRef = useRef(fitWindowMap);
  fitWindowMapRef.current = fitWindowMap;
  const activeHostRef = useRef(activeHost);
  activeHostRef.current = activeHost;
  const onSelectTargetRef = useRef(onSelectTarget);
  onSelectTargetRef.current = onSelectTarget;
  const onRefreshHostsRef = useRef(onRefreshHosts);
  onRefreshHostsRef.current = onRefreshHosts;
  const onTrackVirtualDisplayRef = useRef(onTrackVirtualDisplay);
  onTrackVirtualDisplayRef.current = onTrackVirtualDisplay;
  const onUntrackVirtualDisplayRef = useRef(onUntrackVirtualDisplay);
  onUntrackVirtualDisplayRef.current = onUntrackVirtualDisplay;
  const fitWindowVddSessionRef = useRef<
    Map<
      string,
      {
        sessionKey: string;
        hostId: string;
        vddId: string;
        origTargetId: string;
        origSessionKey: string;
      }
    >
  >(new Map());
  const fitWindowVddCreatingRef = useRef<Set<string>>(new Set());
  const fitWindowVddRemovingRef = useRef<Set<string>>(new Set());
  const fitWindowVddUnavailableShownRef = useRef<Set<string>>(new Set());

  const findFitWindowVddSession = useCallback(
    (hostId?: string | null, matchKeyOrTargetId?: string | null) => {
      if (matchKeyOrTargetId) {
        const direct = fitWindowVddSessionRef.current.get(matchKeyOrTargetId);
        if (direct && (!hostId || direct.hostId === hostId)) return direct;
      }
      for (const session of fitWindowVddSessionRef.current.values()) {
        if (hostId && session.hostId !== hostId) continue;
        if (
          !matchKeyOrTargetId ||
          session.sessionKey === matchKeyOrTargetId ||
          session.origSessionKey === matchKeyOrTargetId ||
          session.vddId === matchKeyOrTargetId
        ) {
          return session;
        }
      }
      return null;
    },
    []
  );

  const teardownFitWindowVirtualDisplay = useCallback(
    (hostOverride?: ConnectedHostView | null, sessionKeyOverride?: string | null) => {
      const targetHostId = hostOverride?.host_id ?? activeHostRef.current?.host_id ?? null;
      const session = findFitWindowVddSession(targetHostId, sessionKeyOverride);
      if (!session) return;
      if (fitWindowVddRemovingRef.current.has(session.vddId)) return;
      fitWindowVddSessionRef.current.delete(session.sessionKey);
      fitWindowVddRemovingRef.current.add(session.vddId);
      setFitWindowMap((prev) => {
        if (!prev[session.sessionKey] && !prev[session.origSessionKey]) return prev;
        return {
          ...prev,
          [session.sessionKey]: false,
          [session.origSessionKey]: false,
        };
      });
      if (
        autoFitFrom1To1FullscreenRef.current?.sessionKey === session.sessionKey ||
        autoFitFrom1To1FullscreenRef.current?.sessionKey === session.origSessionKey
      ) {
        autoFitFrom1To1FullscreenRef.current = null;
      }
      const hostSnap = hostOverride ?? activeHostRef.current;
      void remoteApi
        .removeRemoteVirtualDisplay(session.hostId, session.vddId)
        .then(async (updatedTargets) => {
          onUntrackVirtualDisplayRef.current?.(session.hostId, session.vddId);
          if (hostSnap?.connected && hostSnap.host_id === session.hostId) {
            await onRefreshHostsRef.current?.();
            const orig =
              updatedTargets.find((tg) => tg.id === session.origTargetId) ?? updatedTargets[0];
            if (orig) {
              onSelectTargetRef.current({ ...hostSnap, targets: updatedTargets }, orig);
            }
          }
          onShowToastRef.current?.(tRef.current("stage.virtualDisplayRemovedToast"));
        })
        .catch((err) => {
          onShowToastRef.current?.(localizeRemoteError(err, tRef.current));
        })
        .finally(() => {
          fitWindowVddRemovingRef.current.delete(session.vddId);
        });
    },
    [findFitWindowVddSession, setFitWindowMap]
  );

  useEffect(() => {
    if (
      stagePrefs.fitWindowDisplayTarget !== "virtual_experimental" &&
      activeHostRef.current?.connected
    ) {
      const matching = findFitWindowVddSession(activeHostRef.current.host_id);
      if (matching) {
        teardownFitWindowVirtualDisplay(activeHostRef.current, matching.sessionKey);
      }
    }
  }, [
    stagePrefs.fitWindowDisplayTarget,
    findFitWindowVddSession,
    teardownFitWindowVirtualDisplay,
  ]);

  useEffect(() => {
    return () => {
      for (const [key, session] of Array.from(fitWindowVddSessionRef.current.entries())) {
        if (
          activeHostRef.current?.connected &&
          activeHostRef.current.host_id === session.hostId &&
          !fitWindowVddRemovingRef.current.has(session.vddId)
        ) {
          fitWindowVddSessionRef.current.delete(key);
          fitWindowVddRemovingRef.current.add(session.vddId);
          void remoteApi
            .removeRemoteVirtualDisplay(session.hostId, session.vddId)
            .then(() => {
              onUntrackVirtualDisplayRef.current?.(session.hostId, session.vddId);
            })
            .catch(() => {})
            .finally(() => {
              fitWindowVddRemovingRef.current.delete(session.vddId);
            });
        }
      }
    };
  }, []);
  const [showHudStats, setShowHudStats] = useState<boolean>(() => {
    if (typeof window === "undefined") return !isMobile;
    try {
      const saved = window.localStorage.getItem(SHOW_HUD_STATS_KEY);
      return saved === null ? !isMobile : saved === "1";
    } catch {
      return !isMobile;
    }
  });

  const handleToggleShowHudStats = () => {
    setShowHudStats((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem(SHOW_HUD_STATS_KEY, next ? "1" : "0");
      } catch {
        // ignore storage quota
      }
      return next;
    });
  };

  useEffect(() => {
    const onPip = (ev: Event) => {
      const active = Boolean((ev as CustomEvent<{ active?: boolean }>).detail?.active);
      if (active) {
        setMobileActionsOpen(false);
        setMobileControlCenterInitialPage("main");
        setMobileKeyboardOpen(false);
        setSignalPopupOpen(false);
        setLagPopupOpen(false);
      }
    };
    window.addEventListener("kuku-system-pip", onPip);
    return () => window.removeEventListener("kuku-system-pip", onPip);
  }, []);

  useEffect(() => {
    return subscribeDisplayResolutionPolicyChanges(() => {
      setSavedResPolicies(loadAllDisplayResolutionPolicies());
    });
  }, []);

  useEffect(() => {
    return subscribeDisplaySystemScaleChanges(() => {
      setSavedSystemScales(loadAllDisplaySystemScales());
    });
  }, []);

  useEffect(() => {
    if (!stageBackHandlerRef) return;
    stageBackHandlerRef.current = () => {
      if (touchKeymapEditorOpen) {
        setTouchKeymapEditorOpen(false);
        setTouchKeymapEditingPlan(null);
        return true;
      }
      if (touchKeymapDrawerOpen) {
        setTouchKeymapDrawerOpen(false);
        return true;
      }
      if (pendingResScopeSpec) {
        if (!applyingResScope) {
          setPendingResScopeSpec(null);
        }
        return true;
      }
      if (signalPopupOpen || lagPopupOpen) {
        setSignalPopupOpen(false);
        setLagPopupOpen(false);
        return true;
      }
      if (gestureGuideOpen) {
        setGestureGuideOpen(false);
        return true;
      }
      if (mobileActionsOpen) {
        if (mobileControlCenterBackRef.current?.()) {
          return true;
        }
        setMobileActionsOpen(false);
        setMobileControlCenterInitialPage("main");
        return true;
      }
      if (touchVmouseBackRef.current?.()) {
        return true;
      }
      if (mobileKeyboardOpen) {
        setMobileKeyboardOpen(false);
        setKeyboardObstaclePx(0);
        return true;
      }
      return false;
    };
    return () => {
      stageBackHandlerRef.current = null;
    };
  }, [
    stageBackHandlerRef,
    touchKeymapEditorOpen,
    touchKeymapDrawerOpen,
    pendingResScopeSpec,
    applyingResScope,
    signalPopupOpen,
    lagPopupOpen,
    gestureGuideOpen,
    mobileActionsOpen,
    mobileKeyboardOpen,
  ]);
  const [isNativeLandscape, setIsNativeLandscape] = useState(() =>
    typeof window !== "undefined" ? window.innerWidth > window.innerHeight : false
  );

  const [leftBtnHeld, setLeftBtnHeld] = useState(false);
  const [rightBtnHeld, setRightBtnHeld] = useState(false);
  const [midBtnHeld, setMidBtnHeld] = useState(false);
  const [mouseBtnLayout, setMouseBtnLayout] = useState<SavedMouseBtnLayout>(() =>
    loadSavedMouseBtnLayout()
  );
  const [draggingMouseBtn, setDraggingMouseBtn] = useState<"left" | "right" | "middle" | null>(
    null
  );
  const buttonContacts = useRef(new Map<number, {
    pointerId: number; downAt: number; startClientX: number; startClientY: number;
    startXPct: number; startYPct: number; repositioning: boolean; controlHold: number; slop: number;
  }>());
  const floatingLayerRef = useRef<HTMLDivElement | null>(null);
  const wheelGroupRef = useRef<HTMLDivElement | null>(null);
  const [wheelThumbOffsetPx, setWheelThumbOffsetPx] = useState(0);
  const wheelDragRef = useRef<{
    id: number | null;
    lastY: number;
    startY: number;
    startedPhase: boolean;
    didScroll: boolean;
  }>({
    id: null,
    lastY: 0,
    startY: 0,
    startedPhase: false,
    didScroll: false,
  });
  const floatingMouseCallback = useRef(onFloatingMouseButton);
  floatingMouseCallback.current = onFloatingMouseButton;
  const floatingWheelCallback = useRef(onFloatingWheelDelta);
  floatingWheelCallback.current = onFloatingWheelDelta;
  useLayoutEffect(() => {
    const oldCallback = floatingMouseCallback.current;
    const oldWheelCallback = floatingWheelCallback.current;
    const resetButtons = () => {
      for (const [mask, contact] of buttonContacts.current) {
        if (!contact.repositioning) oldCallback?.(mask, false);
      }
      buttonContacts.current.clear();
      if (wheelDragRef.current.startedPhase) {
        oldWheelCallback?.(0, 0, "cancelled");
      }
      wheelDragRef.current = {
        id: null,
        lastY: 0,
        startY: 0,
        startedPhase: false,
        didScroll: false,
      };
      setLeftBtnHeld(false);
      setRightBtnHeld(false);
      setMidBtnHeld(false);
      setDraggingMouseBtn(null);
      setWheelThumbOffsetPx(0);
    };
    const onHidden = () => { if (document.hidden) resetButtons(); };
    window.addEventListener("blur", resetButtons);
    window.addEventListener("pagehide", resetButtons);
    window.addEventListener("kuku-system-pip", resetButtons);
    document.addEventListener("visibilitychange", onHidden);
    return () => {
      window.removeEventListener("blur", resetButtons);
      window.removeEventListener("pagehide", resetButtons);
      window.removeEventListener("kuku-system-pip", resetButtons);
      document.removeEventListener("visibilitychange", onHidden);
      resetButtons();
    };
  }, [activeHost?.host_id, activeHost?.connected, activeTarget?.id, activeTarget?.status,
    desktopTouchMode, floatingMouseVisible, streamReconnectNonce, hasFirstFrame,
    mobileKeyboardOpen, viewOnlyMode, cssRotated90]);

  useEffect(() => {
    let settleRaf = 0;
    const syncNativeOrient = () => {
      setIsNativeLandscape(window.innerWidth > window.innerHeight);
    };
    const onOrientChange = () => {
      syncNativeOrient();
      if (settleRaf) window.cancelAnimationFrame(settleRaf);
      settleRaf = window.requestAnimationFrame(() => {
        settleRaf = 0;
        syncNativeOrient();
      });
    };
    window.addEventListener("resize", syncNativeOrient, { passive: true });
    window.addEventListener("orientationchange", onOrientChange);
    window.screen?.orientation?.addEventListener?.("change", onOrientChange);
    return () => {
      if (settleRaf) window.cancelAnimationFrame(settleRaf);
      window.removeEventListener("resize", syncNativeOrient);
      window.removeEventListener("orientationchange", onOrientChange);
      window.screen?.orientation?.removeEventListener?.("change", onOrientChange);
    };
  }, []);

  const cssRotDeg: StageRotationDeg = normalizeStageRotationDeg(cssRotated90);
  const isCssRotated = cssRotDeg !== 0;
  const isCssRotated90 = cssRotDeg === 90 || cssRotDeg === -90;
  const mobileCssRotDeg: 0 | 90 | -90 = cssRotDeg === 180 ? 0 : cssRotDeg;
  const mobileCssRotated90Prop: boolean | 0 | 90 | -90 =
    cssRotated90 === 180 ? 0 : cssRotated90;

  const isTargetRunning =
    activeTarget?.status === "running" || activeTarget?.status === "online";
  const isDesktopTarget = Boolean(
    activeTarget &&
      (activeTarget.capabilities.desktop ||
        activeTarget.capabilities.node_kind === "windows_desktop" ||
        activeTarget.capabilities.node_kind === "mac_os_desktop" ||
        activeTarget.capabilities.node_kind === "linux_desktop")
  );
  const isMacTarget = activeTarget?.capabilities.node_kind === "mac_os_desktop";
  const isLandscapeStage = isNativeLandscape || isCssRotated90;

  // Show interactive 3-step KuKu Gesture Guide once on first mobile desktop session
  useEffect(() => {
    if (!hasFirstFrame || !isDesktopTarget || typeof window === "undefined") return;
    const isMobileStage =
      isMobile ||
      isIosClient() ||
      window.matchMedia("(max-width: 900px)").matches ||
      /android|iphone|ipad/i.test(navigator.userAgent);
    if (!isMobileStage) return;
    if (!window.localStorage.getItem(GUIDE_SEEN_KEY)) {
      window.localStorage.setItem(GUIDE_SEEN_KEY, "1");
      setGestureGuideOpen(true);
    }
  }, [hasFirstFrame, isDesktopTarget, isMobile]);

  // Auto-hide 4-button bar after 4s idle when `autoHideToolbar` is enabled
  useEffect(() => {
    if (!autoHideToolbar || mobileKeyboardOpen || mobileActionsOpen) {
      setToolbarAutoHidden(false);
      return;
    }
    const id = window.setTimeout(() => setToolbarAutoHidden(true), 4000);
    return () => window.clearTimeout(id);
  }, [autoHideToolbar, mobileKeyboardOpen, mobileActionsOpen, toolbarAutoHidden]);

  const activeDesktopTargetKey =
    isDesktopTarget && activeHost && activeTarget
      ? `${activeHost.host_id}::${activeTarget.id}`
      : "";
  const activeDesktopSessionKey = !isMobile ? activeDesktopTargetKey : "";
  const activeDesktopSessionKeyRef = useRef(activeDesktopSessionKey);
  activeDesktopSessionKeyRef.current = activeDesktopSessionKey;
  const [hiDpiOverrideMap, setHiDpiOverrideMap] = useState<Record<string, boolean>>({});
  const [hostSupportsHiDpiMap, setHostSupportsHiDpiMap] = useState<Record<string, boolean>>({});
  hostSupportsHiDpiMapRef.current = hostSupportsHiDpiMap;
  const autoHiDpiProbedRef = useRef<Set<string>>(new Set());
  const activeHiDpiOverride = activeDesktopTargetKey
    ? hiDpiOverrideMap[activeDesktopTargetKey]
    : undefined;
  const handleChangeHiDpiOverride = (enabled: boolean) => {
    if (!activeDesktopTargetKey) return;
    setHiDpiOverrideMap((prev) => ({ ...prev, [activeDesktopTargetKey]: enabled }));
  };

  const activeSavedResPolicy: SavedDisplayResolutionPolicy | null = activeDesktopTargetKey
    ? savedResPolicies[activeDesktopTargetKey] ?? null
    : null;
  const activeSavedSystemScale: SavedDisplaySystemScalePolicy | null = useMemo(() => {
    void savedSystemScales;
    if (!isDesktopTarget || !activeHost || !activeTarget) return null;
    return getSavedDisplaySystemScale(
      activeHost.host_id,
      activeTarget.id,
      Boolean(activeTarget.capabilities.desktop?.is_virtual)
    );
  }, [savedSystemScales, isDesktopTarget, activeHost, activeTarget]);
  const savedResPoliciesRef = useRef(savedResPolicies);
  savedResPoliciesRef.current = savedResPolicies;
  const activeSavedSystemScaleRef = useRef(activeSavedSystemScale);
  activeSavedSystemScaleRef.current = activeSavedSystemScale;
  const activeTargetResolutionRef = useRef(activeTarget?.resolution ?? null);
  activeTargetResolutionRef.current = activeTarget?.resolution ?? null;
  const isCssRotatedRef = useRef(isCssRotated90);
  isCssRotatedRef.current = isCssRotated90;
  const sessionMatchedMobileRef = useRef<boolean>(false);

  useEffect(() => {
    sessionMatchedMobileRef.current = false;
  }, [activeHost?.host_id, activeTarget?.id]);

  const syncAppliedDisplayStateForKey = useCallback(
    (
      key: string,
      info: {
        width: number;
        height: number;
        hiDpi: boolean;
        supportsHiDpi?: boolean;
      },
      customResolutionActive = false
    ) => {
      if (!key) return;
      setHiDpiOverrideMap((prev) =>
        prev[key] === info.hiDpi ? prev : { ...prev, [key]: info.hiDpi }
      );
      if (typeof info.supportsHiDpi === "boolean") {
        const sup = info.supportsHiDpi;
        setHostSupportsHiDpiMap((prev) =>
          prev[key] === sup ? prev : { ...prev, [key]: sup }
        );
      }
      if (info.width > 0 && info.height > 0) {
        const backingFactor = isMacTarget && info.hiDpi ? 2 : 1;
        const minShort = Math.min(2160, Math.min(info.width, info.height) * backingFactor);
        const savedPolicy = savedResPolicies[key] ?? null;
        const hasCustomPolicy =
          customResolutionActive || Boolean(savedPolicy && savedPolicy.kind !== "fit_window");
        const nextPinned = info.hiDpi || hasCustomPolicy ? minShort : 0;
        setSessionPinnedResShortMap((prev) =>
          (prev[key] ?? 0) === nextPinned ? prev : { ...prev, [key]: nextPinned }
        );
      }
    },
    [isMacTarget, savedResPolicies]
  );
  const syncAppliedDisplayStateForKeyRef = useRef(syncAppliedDisplayStateForKey);
  syncAppliedDisplayStateForKeyRef.current = syncAppliedDisplayStateForKey;

  const handleSyncAppliedDisplayState = (info: {
    width: number;
    height: number;
    hiDpi: boolean;
    supportsHiDpi?: boolean;
  }) => {
    onDisplayResolutionAppliedRef.current?.();
    if (activeDesktopTargetKey && info.width > 0 && info.height > 0) {
      fitOscillationGuardRef.current.recordApplied(
        activeDesktopTargetKey,
        info.width,
        info.height,
        Date.now(),
        info.hiDpi
      );
    }
    syncAppliedDisplayStateForKey(activeDesktopTargetKey, info);
  };

  // Clear session-only temporary resolution / fit-window overrides on disconnect so temporary
  // adjustments never leak into subsequent connections ("临时调整仅本次生效，下次连接不影响").
  useEffect(() => {
    if (!activeHost?.connected) {
      appliedConnEpochRef.current = "";
      autoVddAttemptedEpochRef.current = "";
      lastFitReqRef.current = { key: "", w: 0, h: 0 };
      if (!reconnectStatus?.active) {
        autoVddSessionRef.current = null;
        if (activeHost?.host_id) {
          for (const [k, s] of Array.from(fitWindowVddSessionRef.current.entries())) {
            if (s.hostId === activeHost.host_id) {
              fitWindowVddSessionRef.current.delete(k);
            }
          }
        }
        if (activeDesktopTargetKey) {
          fitWindowVddCreatingRef.current.delete(activeDesktopTargetKey);
          fitWindowVddUnavailableShownRef.current.delete(activeDesktopTargetKey);
          manualSessionResOverrideRef.current.delete(activeDesktopTargetKey);
          fitOscillationGuardRef.current.reset(activeDesktopTargetKey);
        }
      }
      setHiDpiOverrideMap((prev) => (Object.keys(prev).length > 0 ? {} : prev));
      setHostSupportsHiDpiMap((prev) => (Object.keys(prev).length > 0 ? {} : prev));
      if (activeHost && activeDesktopTargetKey) {
        autoHiDpiProbedRef.current.delete(activeDesktopTargetKey);
        setFitWindowMap((prev) =>
          prev[activeDesktopTargetKey] ? { ...prev, [activeDesktopTargetKey]: false } : prev
        );
        setFitWindowPermanentMap((prev) =>
          prev[activeDesktopTargetKey] ? { ...prev, [activeDesktopTargetKey]: false } : prev
        );
        setSessionPinnedResShortMap((prev) =>
          prev[activeDesktopTargetKey] ? { ...prev, [activeDesktopTargetKey]: 0 } : prev
        );
      } else if (!activeHost) {
        autoHiDpiProbedRef.current.clear();
        setFitWindowPermanentMap({});
        setSessionPinnedResShortMap({});
      }
    }
  }, [activeHost?.connected, activeHost?.host_id, activeDesktopTargetKey, reconnectStatus?.active, setFitWindowMap]);

  // Automatic resolution policy application on every connect / reconnect:
  // - `on_connect`: Automatically switches the controlled display to the saved resolution (or `fit_window` / `match_mobile`).
  // - `permanent`: Protects HiDPI & stream resolution ceiling (and re-applies on legacy un-upgraded hosts).
  useEffect(() => {
    if (
      !activeDesktopTargetKey ||
      !activeHost?.connected ||
      !activeTarget ||
      activeTarget.id === "all" ||
      activeTarget.id.trim().toLowerCase() === "desktop-all" ||
      !isTargetRunning ||
      reconnectStatus?.active ||
      handoffHold
    ) {
      return;
    }
    const epochKey = `${activeDesktopTargetKey}::${streamReconnectNonce}`;
    if (appliedConnEpochRef.current === epochKey) {
      return;
    }
    if (
      fitOscillationGuardRef.current.isTripped(activeDesktopTargetKey) ||
      manualSessionResOverrideRef.current.has(activeDesktopTargetKey)
    ) {
      appliedConnEpochRef.current = epochKey;
      return;
    }

    const policy = savedResPoliciesRef.current[activeDesktopTargetKey] ?? null;
    const isVirtualTarget = Boolean(activeTarget.capabilities.desktop?.is_virtual);
    const savedScaleRaw = getSavedDisplaySystemScale(
      activeHost.host_id,
      activeTarget.id,
      isVirtualTarget
    );
    const savedScale = savedScaleRaw?.applyOnConnect ? savedScaleRaw : null;

    if (!policy && !savedScale) {
      if (
        !isMobile &&
        activeDesktopSessionKey &&
        stagePrefs.defaultFitWindowResolutionOnConnect
      ) {
        autoHiDpiProbedRef.current.add(activeDesktopTargetKey);
        fitWindowEdidHintShownRef.current.delete(activeDesktopSessionKey);
        fitWindowErrHintShownRef.current.delete(activeDesktopSessionKey);
        setFitWindowPermanentMap((prev) => ({ ...prev, [activeDesktopSessionKey]: false }));
        fitWindowMapRef.current = {
          ...fitWindowMapRef.current,
          [activeDesktopSessionKey]: true,
        };
        setFitWindowMap((prev) => ({ ...prev, [activeDesktopSessionKey]: true }));
        lastFitReqRef.current = { key: "", w: 0, h: 0 };
        if (stageScaleModeRef.current !== "adaptive") {
          onChangeStageScaleModeRef.current?.("adaptive", { transient: true });
        }
      }
      appliedConnEpochRef.current = epochKey;
      return;
    }
    if (policy?.hiDpi === false && !savedScale) {
      setHiDpiOverrideMap((prev) => ({ ...prev, [activeDesktopTargetKey]: false }));
    }

    const targetKey = activeDesktopTargetKey;
    const hostId = activeHost.host_id;
    const targetId = activeTarget.id;

    let liveMatchW = policy?.width ?? 0;
    let liveMatchH = policy?.height ?? 0;
    let liveMatchHiDpi: boolean | null = policy?.hiDpi ?? null;
    if (policy?.kind === "match_mobile") {
      const liveDpr =
        typeof window !== "undefined" ? Math.max(1, window.devicePixelRatio || 1) : 1;
      const { physLong, physShort, largeUnrotated } = resolveMobileMatchedPhysDims(
        liveDpr,
        isCssRotatedRef.current
      );
      const macUseHiDpi =
        isMacTarget &&
        (hostSupportsHiDpiMapRef.current[targetKey] !== false || isVirtualTarget);
      liveMatchW = macUseHiDpi
        ? Math.min(3840, Math.max(800, Math.round(physLong / 2) & ~1))
        : Math.min(largeUnrotated ? 3840 : 4096, Math.max(800, physLong));
      liveMatchH = macUseHiDpi
        ? Math.min(
            largeUnrotated ? 3840 : 2400,
            Math.max(600, Math.round(physShort / 2) & ~1)
          )
        : Math.min(largeUnrotated ? 3840 : 2560, Math.max(600, physShort));
      liveMatchHiDpi = macUseHiDpi ? true : policy.hiDpi;
    }

    if (policy && shouldAutoApplyPolicyOnConnect(policy) && policy.kind !== "fit_window") {
      autoHiDpiProbedRef.current.add(activeDesktopTargetKey);
    } else if (
      policy &&
      policy.kind !== "fit_window" &&
      liveMatchW > 0 &&
      liveMatchH > 0
    ) {
      const minShort = Math.min(2160, Math.min(liveMatchW, liveMatchH));
      setSessionPinnedResShortMap((prev) => ({
        ...prev,
        [activeDesktopTargetKey]: Math.max(prev[activeDesktopTargetKey] ?? 0, minShort),
      }));
    }

    if (policy && shouldAutoApplyPolicyOnConnect(policy) && policy.kind === "fit_window") {
      if (!isMobile && activeDesktopSessionKey) {
        autoHiDpiProbedRef.current.add(activeDesktopTargetKey);
        fitWindowEdidHintShownRef.current.delete(activeDesktopSessionKey);
        fitWindowErrHintShownRef.current.delete(activeDesktopSessionKey);
        setFitWindowPermanentMap((prev) => ({ ...prev, [activeDesktopSessionKey]: false }));
        fitWindowMapRef.current = {
          ...fitWindowMapRef.current,
          [activeDesktopSessionKey]: true,
        };
        setFitWindowMap((prev) => ({ ...prev, [activeDesktopSessionKey]: true }));
        lastFitReqRef.current = { key: "", w: 0, h: 0 };
        if (stageScaleModeRef.current !== "adaptive") {
          onChangeStageScaleModeRef.current?.("adaptive", { transient: true });
        }
      }
      appliedConnEpochRef.current = epochKey;
      return;
    }

    const macScaleWins = Boolean(
      isMacTarget &&
        savedScale &&
        (!policy || !shouldAutoApplyPolicyOnConnect(policy) || savedScale.updatedAtMs > policy.updatedAtMs)
    );

    let cancelled = false;

    const scheduleScaleSettleVerify = (
      desiredScalePct: number,
      fallbackW: number,
      fallbackH: number,
      permWire: boolean
    ) => {
      if (cancelled) return;
      if (scaleSettleVerifyTimerRef.current !== null) {
        window.clearTimeout(scaleSettleVerifyTimerRef.current);
      }
      scaleSettleVerifyTimerRef.current = window.setTimeout(() => {
        scaleSettleVerifyTimerRef.current = null;
        if (cancelled) return;
        void remoteApi
          .listRemoteDisplayModes(hostId, targetId)
          .then((verifyInfo) => {
            if (cancelled || !verifyInfo) return;
            const verifyOpts = verifyInfo.scale_options ?? [];
            if (
              verifyOpts.length > 1 &&
              typeof verifyInfo.current_scale_percent === "number" &&
              verifyInfo.current_scale_percent !== desiredScalePct &&
              verifyOpts.includes(desiredScalePct)
            ) {
              const reW = verifyInfo.current[0] || fallbackW;
              const reH = verifyInfo.current[1] || fallbackH;
              const reHi = desiredScalePct > 100;
              return remoteApi
                .setRemoteDisplayResolution(
                  hostId,
                  targetId,
                  reW,
                  reH,
                  reHi,
                  permWire,
                  desiredScalePct
                )
                .then((reDetail) =>
                  remoteApi
                    .listRemoteDisplayModes(hostId, targetId)
                    .catch(() => null)
                    .then((reFresh) => ({ reDetail, reFresh }))
                )
                .then(({ reDetail, reFresh }) => {
                  if (cancelled) return;
                  const reHiApplied =
                    reFresh?.current_hi_dpi !== undefined
                      ? Boolean(reFresh.current_hi_dpi)
                      : typeof reDetail === "string" && reDetail.includes("(HiDPI)");
                  const reApplied = reFresh?.current ?? [reW, reH];
                  syncAppliedDisplayStateForKeyRef.current(
                    targetKey,
                    {
                      width: reApplied[0],
                      height: reApplied[1],
                      hiDpi: reHiApplied,
                      supportsHiDpi: reFresh ? reFresh.supports_hi_dpi !== false : undefined,
                    },
                    Boolean(policy && policy.kind !== "fit_window")
                  );
                  setDisplayModesRefreshNonce((n) => n + 1);
                  void remoteApi.refreshHostTargets(hostId).catch(() => {});
                  void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
                });
            }
          })
          .catch(() => {});
      }, 450);
    };

    if (policy && shouldAutoApplyPolicyOnConnect(policy) && !macScaleWins) {
      if (activeDesktopSessionKey) {
        setFitWindowMap((prev) =>
          prev[activeDesktopSessionKey] ? { ...prev, [activeDesktopSessionKey]: false } : prev
        );
        setFitWindowPermanentMap((prev) =>
          prev[activeDesktopSessionKey] ? { ...prev, [activeDesktopSessionKey]: false } : prev
        );
      }

      const isPermWire = policy.scope === "permanent";
      const winScaleArg = !isMacTarget && savedScale ? savedScale.scalePercent : null;
      const effHiDpiArg = winScaleArg != null ? winScaleArg > 100 : liveMatchHiDpi;
      fitOscillationGuardRef.current.recordApplied(
        targetKey,
        liveMatchW,
        liveMatchH,
        Date.now(),
        effHiDpiArg === true
      );
      void remoteApi
        .setRemoteDisplayResolution(
          hostId,
          targetId,
          liveMatchW,
          liveMatchH,
          effHiDpiArg,
          isPermWire,
          winScaleArg
        )
        .then((detail) =>
          remoteApi
            .listRemoteDisplayModes(hostId, targetId)
            .catch(() => null)
            .then((fresh) => ({ detail, fresh }))
        )
        .then(({ detail, fresh }) => {
          if (cancelled) return;
          appliedConnEpochRef.current = epochKey;
          const hiApplied =
            fresh?.current_hi_dpi !== undefined
              ? Boolean(fresh.current_hi_dpi)
              : typeof detail === "string" && detail.includes("(HiDPI)");
          const applied = fresh?.current ?? [liveMatchW, liveMatchH];
          syncAppliedDisplayStateForKeyRef.current(
            targetKey,
            {
              width: applied[0],
              height: applied[1],
              hiDpi: hiApplied,
              supportsHiDpi: fresh ? fresh.supports_hi_dpi !== false : undefined,
            },
            true
          );
          if (
            isPermWire &&
            policy.legacyHostFallback &&
            didHostAckPermanentResolution(detail, fresh?.original ?? null, fresh?.current ?? null)
          ) {
            commitDisplayResolutionPolicyChoice({
              hostId,
              targetId,
              scope: "permanent",
              spec: {
                kind: policy.kind,
                width: liveMatchW,
                height: liveMatchH,
                hiDpi: typeof policy.hiDpi === "boolean" ? hiApplied : null,
              },
              hostAckPermanent: true,
            });
          }
          setDisplayModesRefreshNonce((n) => n + 1);
          void remoteApi.refreshHostTargets(hostId).catch(() => {});
          void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
          if (winScaleArg != null) {
            scheduleScaleSettleVerify(winScaleArg, applied[0], applied[1], isPermWire);
          }
        })
        .catch(() => {
          if (!cancelled) {
            appliedConnEpochRef.current = epochKey;
          }
        });
      return () => {
        cancelled = true;
        if (scaleSettleVerifyTimerRef.current !== null) {
          window.clearTimeout(scaleSettleVerifyTimerRef.current);
          scaleSettleVerifyTimerRef.current = null;
        }
      };
    }

    if (!savedScale) {
      appliedConnEpochRef.current = epochKey;
      return;
    }

    autoHiDpiProbedRef.current.add(activeDesktopTargetKey);
    void remoteApi
      .listRemoteDisplayModes(hostId, targetId)
      .then((info) => {
        if (cancelled) return;
        const opts = info.scale_options ?? [];
        if (opts.length <= 1 || info.current_scale_percent === savedScale.scalePercent) {
          appliedConnEpochRef.current = epochKey;
          syncAppliedDisplayStateForKeyRef.current(targetKey, {
            width: info.current[0],
            height: info.current[1],
            hiDpi: Boolean(info.current_hi_dpi),
            supportsHiDpi: info.supports_hi_dpi !== false,
          });
          if (opts.length > 1) {
            scheduleScaleSettleVerify(
              savedScale.scalePercent,
              info.current[0] || activeTargetResolutionRef.current?.[0] || 0,
              info.current[1] || activeTargetResolutionRef.current?.[1] || 0,
              false
            );
          }
          return;
        }
        const curW = info.current[0] || activeTargetResolutionRef.current?.[0] || 0;
        const curH = info.current[1] || activeTargetResolutionRef.current?.[1] || 0;
        if (curW > 0 && curH > 0) {
          fitOscillationGuardRef.current.recordApplied(
            targetKey,
            curW,
            curH,
            Date.now(),
            savedScale.scalePercent > 100
          );
        }
        return remoteApi
          .setRemoteDisplayResolution(
            hostId,
            targetId,
            curW,
            curH,
            savedScale.scalePercent > 100,
            false,
            savedScale.scalePercent
          )
          .then((detail) =>
            remoteApi
              .listRemoteDisplayModes(hostId, targetId)
              .catch(() => null)
              .then((fresh) => ({ detail, fresh }))
          )
          .then(({ detail, fresh }) => {
            if (cancelled) return;
            appliedConnEpochRef.current = epochKey;
            const hiApplied =
              fresh?.current_hi_dpi !== undefined
                ? Boolean(fresh.current_hi_dpi)
                : typeof detail === "string" && detail.includes("(HiDPI)");
            const applied = fresh?.current ?? [curW, curH];
            syncAppliedDisplayStateForKeyRef.current(targetKey, {
              width: applied[0],
              height: applied[1],
              hiDpi: hiApplied,
              supportsHiDpi: fresh ? fresh.supports_hi_dpi !== false : undefined,
            });
            setDisplayModesRefreshNonce((n) => n + 1);
            void remoteApi.refreshHostTargets(hostId).catch(() => {});
            void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
            scheduleScaleSettleVerify(savedScale.scalePercent, applied[0], applied[1], false);
          });
      })
      .catch(() => {
        if (!cancelled) {
          appliedConnEpochRef.current = epochKey;
        }
      });
    return () => {
      cancelled = true;
      if (scaleSettleVerifyTimerRef.current !== null) {
        window.clearTimeout(scaleSettleVerifyTimerRef.current);
        scaleSettleVerifyTimerRef.current = null;
      }
    };
  }, [
    activeDesktopTargetKey,
    activeDesktopSessionKey,
    activeHost?.host_id,
    activeHost?.connected,
    activeTarget?.id,
    activeTarget?.capabilities.desktop?.is_virtual,
    stagePrefs.defaultFitWindowResolutionOnConnect,
    stagePrefs.fitWindowDisplayTarget,
    isTargetRunning,
    isMacTarget,
    isMobile,
    reconnectStatus?.active,
    handoffHold,
    streamReconnectNonce,
  ]);

  // Connect-time HiDPI capability probe & RustDesk-style automatic Retina HiDPI upgrade:
  // - Always records `hostSupportsHiDpiMap[key] = info.supports_hi_dpi !== false`.
  // - Pins `sessionPinnedResShortMap` for `2x` Retina pixels when `info.current_hi_dpi` is already active.
  // - When connecting to a macOS display (or any virtual display) currently operating in `1x` Low-DPI
  //   where a matching `2x` Retina HiDPI mode exists at the exact same logical workspace resolution,
  //   engages `2x` Retina HiDPI automatically and verifies actual application.
  useEffect(() => {
    if (
      !activeDesktopTargetKey ||
      !activeHost?.connected ||
      !activeTarget ||
      activeTarget.id === "all" ||
      activeTarget.id.trim().toLowerCase() === "desktop-all" ||
      !isTargetRunning ||
      reconnectStatus?.active ||
      handoffHold
    ) {
      return;
    }
    if (
      autoHiDpiProbedRef.current.has(activeDesktopTargetKey) ||
      fitOscillationGuardRef.current.isTripped(activeDesktopTargetKey) ||
      manualSessionResOverrideRef.current.has(activeDesktopTargetKey)
    ) {
      return;
    }
    autoHiDpiProbedRef.current.add(activeDesktopTargetKey);
    const targetKey = activeDesktopTargetKey;
    const isVirtualTarget = Boolean(activeTarget.capabilities.desktop?.is_virtual);
    const hostId = activeHost.host_id;
    const targetId = activeTarget.id;
    let cancelled = false;
    void remoteApi
      .listRemoteDisplayModes(hostId, targetId)
      .then((info) => {
        if (cancelled) return;
        const supportsHiDpi = info.supports_hi_dpi !== false;
        setHostSupportsHiDpiMap((prev) => ({ ...prev, [targetKey]: supportsHiDpi }));
        if (info.current_hi_dpi) {
          setHiDpiOverrideMap((prev) =>
            prev[targetKey] !== undefined ? prev : { ...prev, [targetKey]: true }
          );
          if (info.current[0] > 0 && info.current[1] > 0) {
            const minShort = Math.min(
              2160,
              Math.min(info.current[0], info.current[1]) * (isMacTarget ? 2 : 1)
            );
            setSessionPinnedResShortMap((prev) => ({
              ...prev,
              [targetKey]: Math.max(prev[targetKey] ?? 0, minShort),
            }));
          }
          return;
        }
        if (
          !supportsHiDpi ||
          (!isMacTarget && !isVirtualTarget) ||
          activeHiDpiOverride === false ||
          shouldAutoApplyPolicyOnConnect(activeSavedResPolicy) ||
          activeSavedResPolicy?.hiDpi === false ||
          Boolean(activeSavedSystemScale?.applyOnConnect)
        ) {
          return;
        }
        const [cw, ch] = info.current;
        const sameResHasHiDpi = info.modes.some(
          (m) => m.width === cw && m.height === ch && m.has_hi_dpi
        );
        if (sameResHasHiDpi || isVirtualTarget) {
          fitOscillationGuardRef.current.recordApplied(targetKey, cw, ch, Date.now(), true);
          return remoteApi
            .setRemoteDisplayResolution(hostId, targetId, cw, ch, true)
            .then((detail) =>
              remoteApi
                .listRemoteDisplayModes(hostId, targetId)
                .catch(() => null)
                .then((fresh) => ({ detail, fresh }))
            )
            .then(({ detail, fresh }) => {
              if (cancelled) return;
              const hiApplied =
                fresh?.current_hi_dpi !== undefined
                  ? Boolean(fresh.current_hi_dpi)
                  : typeof detail === "string" && detail.includes("(HiDPI)");
              const applied = fresh?.current ?? [cw, ch];
              syncAppliedDisplayStateForKey(targetKey, {
                width: applied[0],
                height: applied[1],
                hiDpi: hiApplied,
                supportsHiDpi: fresh ? fresh.supports_hi_dpi !== false : supportsHiDpi,
              });
              setDisplayModesRefreshNonce((n) => n + 1);
              void remoteApi.refreshHostTargets(hostId).catch(() => {});
              void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
            });
        }
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [
    activeDesktopTargetKey,
    activeHost?.host_id,
    activeHost?.connected,
    activeTarget?.id,
    activeTarget?.capabilities.desktop?.is_virtual,
    stagePrefs.fitWindowDisplayTarget,
    isTargetRunning,
    isMacTarget,
    activeHiDpiOverride,
    activeSavedResPolicy,
    activeSavedSystemScale,
    syncAppliedDisplayStateForKey,
    reconnectStatus?.active,
    handoffHold,
  ]);

  const fitWindowResolution = Boolean(
    activeDesktopSessionKey &&
      fitWindowMap[activeDesktopSessionKey] &&
      stageViewportState.scaleMode === "adaptive"
  );

  const handleChangeFitWindowResolution = (
    enabled: boolean,
    restoreHostResolution = false,
    opts?: { fromPolicyScope?: boolean }
  ) => {
    if (!activeDesktopSessionKey) return;
    const guardKey = activeDesktopTargetKey || activeDesktopSessionKey;
    if (!opts?.fromPolicyScope && activeDesktopTargetKey) {
      sessionMatchedMobileRef.current = false;
      manualSessionResOverrideRef.current.add(activeDesktopTargetKey);
    }
    fitWindowEdidHintShownRef.current.delete(activeDesktopSessionKey);
    fitWindowErrHintShownRef.current.delete(activeDesktopSessionKey);
    fitOscillationGuardRef.current.reset(guardKey);
    setFitWindowMap((prev) => ({ ...prev, [activeDesktopSessionKey]: enabled }));
    if (enabled) {
      lastFitReqRef.current = { key: "", w: 0, h: 0 };
      onResetViewport?.();
      if (stageViewportState.scaleMode !== "adaptive") {
        onChangeStageScaleMode?.("adaptive", { transient: true });
      }
    } else {
      if (autoFitFrom1To1FullscreenRef.current?.sessionKey === activeDesktopSessionKey) {
        autoFitFrom1To1FullscreenRef.current = null;
      }
      const matchingVddSession = activeHost?.connected
        ? findFitWindowVddSession(activeHost.host_id, activeDesktopSessionKey) ??
          findFitWindowVddSession(activeHost.host_id, activeTarget?.id)
        : null;
      if (matchingVddSession && activeHost?.connected) {
        teardownFitWindowVirtualDisplay(activeHost, matchingVddSession.sessionKey);
      } else if (
        restoreHostResolution &&
        activeHost?.connected &&
        activeTarget &&
        !(
          stagePrefs.fitWindowDisplayTarget === "virtual_experimental" &&
          !activeTarget.capabilities.desktop?.is_virtual
        )
      ) {
        const restoreHostId = activeHost.host_id;
        const restoreTargetId = activeTarget.id;
        const savedScale = activeSavedSystemScaleRef.current;
        const restoreWinScaleArg =
          !isMacTarget && savedScale?.applyOnConnect ? savedScale.scalePercent : null;
        const restoreHiDpiArg =
          restoreWinScaleArg != null
            ? restoreWinScaleArg > 100
            : isMacTarget && savedScale?.applyOnConnect
            ? savedScale.scalePercent > 100
            : null;
        void remoteApi
          .setRemoteDisplayResolution(
            restoreHostId,
            restoreTargetId,
            0,
            0,
            restoreHiDpiArg,
            false,
            restoreWinScaleArg
          )
          .then(() => {
            void remoteApi.refreshHostTargets(restoreHostId).catch(() => {});
            void remoteApi.requestRemoteKeyframe(restoreHostId).catch(() => {});
          })
          .catch(() => {});
      }
    }
    if (activeHost?.connected) {
      void remoteApi.requestRemoteKeyframe(activeHost.host_id).catch(() => {});
    }
  };

  useEffect(() => {
    if (
      !fitWindowResolution ||
      !activeDesktopSessionKey ||
      !activeHost?.connected ||
      !activeTarget ||
      !isTargetRunning ||
      reconnectStatus?.active ||
      handoffHold
    ) {
      return;
    }
    const hostId = activeHost.host_id;
    const targetId = activeTarget.id;
    const sessionKey = activeDesktopSessionKey;
    const targetKey = activeDesktopTargetKey;
    const isVirtualDisplay = Boolean(activeTarget.capabilities.desktop?.is_virtual);
    let debounceTimer: number | null = null;
    let settleTimer: number | null = null;
    let layoutSettleTimer: number | null = null;
    let retryTimer: number | null = null;
    let settleRetries = 0;
    let layoutSettleRetries = 0;
    let applyRetryAttempt = 0;
    let nonVirtualHiDpiFallbackAttempted = false;
    let applySeq = 0;
    let cancelled = false;
    let ro: ResizeObserver | null = null;
    let observedWrapEl: HTMLElement | null = null;

    const clearLastFitReqIfMatching = (w: number, h: number) => {
      const cur = lastFitReqRef.current;
      if (cur.key === sessionKey && cur.w === w && cur.h === h) {
        lastFitReqRef.current = { key: "", w: 0, h: 0 };
      }
    };

    const scheduleFit = () => {
      settleRetries = 0;
      layoutSettleRetries = 0;
      applyRetryAttempt = 0;
      if (debounceTimer !== null) {
        window.clearTimeout(debounceTimer);
      }
      if (settleTimer !== null) {
        window.clearTimeout(settleTimer);
        settleTimer = null;
      }
      if (layoutSettleTimer !== null) {
        window.clearTimeout(layoutSettleTimer);
        layoutSettleTimer = null;
      }
      if (retryTimer !== null) {
        window.clearTimeout(retryTimer);
        retryTimer = null;
      }
      debounceTimer = window.setTimeout(() => {
        debounceTimer = null;
        applyFitWindow(false);
      }, 380);
    };

    const attachResizeObserverIfNeeded = () => {
      if (cancelled || typeof ResizeObserver === "undefined") return;
      const el = stageWrapRef?.current ?? null;
      if (!el || el === observedWrapEl) return;
      ro?.disconnect();
      ro = new ResizeObserver(scheduleFit);
      ro.observe(el);
      observedWrapEl = el;
    };

    const scheduleLayoutSettleRetry = (immediateArg: boolean) => {
      if (cancelled || layoutSettleTimer !== null || layoutSettleRetries >= 8) return;
      layoutSettleRetries += 1;
      layoutSettleTimer = window.setTimeout(() => {
        layoutSettleTimer = null;
        if (cancelled) return;
        attachResizeObserverIfNeeded();
        applyFitWindow(immediateArg);
      }, 150);
    };

    const scheduleApplyRetry = (fitGuardKey: string): boolean => {
      if (
        cancelled ||
        applyRetryAttempt >= FIT_WINDOW_RETRY_DELAYS_MS.length ||
        fitOscillationGuardRef.current.isTripped(fitGuardKey) ||
        !fitWindowMapRef.current[sessionKey] ||
        !activeHostRef.current?.connected ||
        activeHostRef.current.host_id !== hostId ||
        activeDesktopSessionKeyRef.current !== sessionKey
      ) {
        return false;
      }
      const delayMs = FIT_WINDOW_RETRY_DELAYS_MS[applyRetryAttempt];
      applyRetryAttempt += 1;
      if (retryTimer !== null) {
        window.clearTimeout(retryTimer);
      }
      retryTimer = window.setTimeout(() => {
        retryTimer = null;
        if (cancelled || !fitWindowMapRef.current[sessionKey]) return;
        applyFitWindow(false, true);
      }, delayMs);
      return true;
    };

    const applyFitWindow = (immediate: boolean, isRetry = false) => {
      if (cancelled) return;
      const wrapEl = stageWrapRef?.current;
      if (!wrapEl) {
        scheduleLayoutSettleRetry(immediate);
        return;
      }
      attachResizeObserverIfNeeded();
      const dpr = Math.max(1, window.devicePixelRatio || 1);
      const cs = window.getComputedStyle(wrapEl);
      const padX =
        (parseFloat(cs.paddingLeft || "0") || 0) +
        (parseFloat(cs.paddingRight || "0") || 0);
      const padY =
        (parseFloat(cs.paddingTop || "0") || 0) +
        (parseFloat(cs.paddingBottom || "0") || 0);
      const rect = !isCssRotated90 ? wrapEl.getBoundingClientRect() : null;
      const rawWrapW = Math.max(
        0,
        (rect && rect.width > 0 ? rect.width : wrapEl.clientWidth) - padX
      );
      const rawWrapH = Math.max(
        0,
        (rect && rect.height > 0 ? rect.height : wrapEl.clientHeight) - padY
      );
      let wrapW = isCssRotated90 ? rawWrapH : rawWrapW;
      let wrapH = isCssRotated90 ? rawWrapW : rawWrapH;
      if (isFullscreen && typeof window !== "undefined" && window.screen) {
        const clamped = computeFullscreenTargetDimensions({
          isFullscreen,
          wrapW,
          wrapH,
          scrW: window.screen.width || 0,
          scrH: window.screen.height || 0,
          isCssRotated: isCssRotated90,
          settleAttempt: settleRetries,
        });
        wrapW = clamped.width;
        wrapH = clamped.height;
        if (clamped.needsSettleRetry && settleTimer === null && settleRetries < 4) {
          settleRetries += 1;
          settleTimer = window.setTimeout(() => {
            settleTimer = null;
            applyFitWindow(false);
          }, 260);
        }
      }
      if (wrapW < 320 || wrapH < 240) {
        scheduleLayoutSettleRetry(immediate);
        return;
      }
      layoutSettleRetries = 0;
      if (layoutSettleTimer !== null) {
        window.clearTimeout(layoutSettleTimer);
        layoutSettleTimer = null;
      }

      const physW = Math.max(640, Math.round(wrapW * dpr) & ~1);
      const physH = Math.max(480, Math.round(wrapH * dpr) & ~1);

      let reqW: number;
      let reqH: number;
      let fitHiDpiPref: boolean | null;
      if (isMacTarget) {
        const targetSupportsHiDpi =
          hostSupportsHiDpiMapRef.current[targetKey] !== false ||
          isVirtualDisplay;
        const useMacHiDpi =
          targetSupportsHiDpi &&
          (activeHiDpiOverride !== undefined ? activeHiDpiOverride : dpr > 1.35);
        if (useMacHiDpi) {
          let targetW = Math.round(physW / 2) & ~1;
          let targetH = Math.round(physH / 2) & ~1;
          if (targetW > 3840 || targetH > 2400) {
            const factor = Math.min(3840 / targetW, 2400 / targetH);
            targetW = Math.round(targetW * factor) & ~1;
            targetH = Math.round(targetH * factor) & ~1;
          }
          reqW = Math.min(3840, Math.max(800, targetW));
          reqH = Math.min(2400, Math.max(600, targetH));
          fitHiDpiPref = true;
        } else {
          let targetW = physW;
          let targetH = physH;
          if (targetW > 3840 || targetH > 2400) {
            const factor = Math.min(3840 / targetW, 2400 / targetH);
            targetW = Math.round(targetW * factor) & ~1;
            targetH = Math.round(targetH * factor) & ~1;
          }
          reqW = Math.min(3840, Math.max(800, targetW));
          reqH = Math.min(2400, Math.max(600, targetH));
          fitHiDpiPref = false;
        }
      } else {
        let scaledW = physW;
        let scaledH = physH;
        const maxW = 4096;
        const maxH = 2560;
        if (scaledW > maxW || scaledH > maxH) {
          const factor = Math.min(maxW / scaledW, maxH / scaledH);
          scaledW *= factor;
          scaledH *= factor;
        }
        reqW = Math.min(maxW, Math.max(800, Math.round(scaledW) & ~1));
        reqH = Math.min(maxH, Math.max(600, Math.round(scaledH) & ~1));
        fitHiDpiPref = activeHiDpiOverride !== undefined ? activeHiDpiOverride : null;
      }

      if (
        stagePrefs.fitWindowDisplayTarget === "virtual_experimental" &&
        !isVirtualDisplay
      ) {
        const canVirtual =
          activeTarget.id !== "all" &&
          activeTarget.id.trim().toLowerCase() !== "desktop-all" &&
          activeTarget.capabilities.desktop?.supports_virtual_display !== false &&
          activeTarget.capabilities.desktop?.virtual_display_ready === true;
        if (!canVirtual) {
          setFitWindowMap((prev) =>
            prev[sessionKey] ? { ...prev, [sessionKey]: false } : prev
          );
          if (oneToOneFullscreenActiveRef.current) {
            onChangeStageScaleModeRef.current?.("actual_1_1", { transient: true });
            onChangeStagePanOffsetRef.current?.({ x: 0, y: 0 });
          }
          if (!fitWindowVddUnavailableShownRef.current.has(sessionKey)) {
            fitWindowVddUnavailableShownRef.current.add(sessionKey);
            onShowToastRef.current?.(tRef.current("stage.fitWindowVirtualUnavailableToast"));
          }
          return;
        }
        if (
          fitWindowVddCreatingRef.current.has(sessionKey) ||
          findFitWindowVddSession(hostId)
        ) {
          return;
        }
        const vddW = Math.min(3840, Math.max(800, reqW & ~1));
        const vddH = Math.min(2160, Math.max(600, reqH & ~1));
        const origSessionKey = sessionKey;
        const origTargetId = targetId;
        const hostSnap = activeHost;
        const beforeIds = new Set(hostSnap.targets.map((tg) => tg.id));
        const savedVirtScale =
          getSavedDisplaySystemScale(hostId, "", true)?.scalePercent ?? null;
        const effHiDpi =
          savedVirtScale != null
            ? savedVirtScale > 100
            : isMacTarget
            ? fitHiDpiPref ?? shouldAutoEnableHiDpi(true)
            : false;
        const desiredRefresh =
          targetFpsRef.current > 60
            ? Math.min(144, Math.max(60, Math.round(targetFpsRef.current)))
            : 60;
        fitWindowVddCreatingRef.current.add(origSessionKey);
        void remoteApi
          .createRemoteVirtualDisplay(
            hostId,
            vddW,
            vddH,
            desiredRefresh,
            effHiDpi,
            null,
            savedVirtScale
          )
          .then(async (updatedTargets) => {
            const newest =
              updatedTargets.find(
                (tg) => !beforeIds.has(tg.id) && tg.capabilities.desktop?.is_virtual
              ) ??
              [...updatedTargets].reverse().find((tg) => tg.capabilities.desktop?.is_virtual) ??
              updatedTargets[updatedTargets.length - 1];
            if (!newest) {
              setFitWindowMap((prev) => ({ ...prev, [origSessionKey]: false }));
              if (oneToOneFullscreenActiveRef.current) {
                onChangeStageScaleModeRef.current?.("actual_1_1", { transient: true });
                onChangeStagePanOffsetRef.current?.({ x: 0, y: 0 });
              }
              return;
            }
            if (
              !fitWindowMapRef.current[origSessionKey] ||
              !activeHostRef.current?.connected ||
              activeHostRef.current.host_id !== hostId
            ) {
              void remoteApi.removeRemoteVirtualDisplay(hostId, newest.id).catch(() => {});
              return;
            }
            const vddSessionKey = `${hostId}::${newest.id}`;
            fitWindowVddSessionRef.current.set(vddSessionKey, {
              sessionKey: vddSessionKey,
              hostId,
              vddId: newest.id,
              origTargetId,
              origSessionKey,
            });
            lastFitReqRef.current = { key: vddSessionKey, w: vddW, h: vddH };
            setFitWindowMap((prev) => ({
              ...prev,
              [origSessionKey]: false,
              [vddSessionKey]: true,
            }));
            if (autoFitFrom1To1FullscreenRef.current?.sessionKey === origSessionKey) {
              autoFitFrom1To1FullscreenRef.current = {
                sessionKey: vddSessionKey,
                hostId,
                targetId: newest.id,
              };
            }
            onTrackVirtualDisplayRef.current?.(hostId, newest.id);
            await onRefreshHostsRef.current?.();
            onSelectTargetRef.current({ ...hostSnap, targets: updatedTargets }, newest);
            onShowToastRef.current?.(
              tRef.current("stage.autoVddSwitched", { res: `${vddW}×${vddH}` })
            );
          })
          .catch((err) => {
            setFitWindowMap((prev) => ({ ...prev, [origSessionKey]: false }));
            if (oneToOneFullscreenActiveRef.current) {
              onChangeStageScaleModeRef.current?.("actual_1_1", { transient: true });
              onChangeStagePanOffsetRef.current?.({ x: 0, y: 0 });
            }
            if (!fitWindowErrHintShownRef.current.has(origSessionKey)) {
              fitWindowErrHintShownRef.current.add(origSessionKey);
              onShowToastRef.current?.(localizeRemoteError(err, tRef.current));
            }
          })
          .finally(() => {
            fitWindowVddCreatingRef.current.delete(origSessionKey);
          });
        return;
      }

      const fitGuardKey = targetKey || sessionKey;
      if (fitOscillationGuardRef.current.isTripped(fitGuardKey)) {
        return;
      }
      const prev = lastFitReqRef.current;
      const deadband = isFullscreen ? 4 : 24;
      const isInitialSessionApply = prev.key !== sessionKey;
      if (
        !isRetry &&
        !(immediate && isInitialSessionApply) &&
        prev.key === sessionKey &&
        Math.abs(prev.w - reqW) < deadband &&
        Math.abs(prev.h - reqH) < deadband
      ) {
        return;
      }
      if (!isRetry) {
        applyRetryAttempt = 0;
        if (retryTimer !== null) {
          window.clearTimeout(retryTimer);
          retryTimer = null;
        }
      }
      const fitPermanent = Boolean(
        sessionKey && fitWindowPermanentMap[sessionKey]
      );
      const savedScaleForFit = activeSavedSystemScaleRef.current;
      const fitScaleArg =
        !isMacTarget && savedScaleForFit?.applyOnConnect
          ? savedScaleForFit.scalePercent
          : null;
      const fitEffHiDpi =
        fitScaleArg != null
          ? fitScaleArg > 100
          : isMacTarget &&
            savedScaleForFit?.applyOnConnect &&
            activeHiDpiOverride === undefined
          ? savedScaleForFit.scalePercent > 100
          : fitHiDpiPref;
      const reqSeq = ++applySeq;
      lastFitReqRef.current = { key: sessionKey, w: reqW, h: reqH };
      fitOscillationGuardRef.current.markApplied(
        fitGuardKey,
        reqW,
        reqH,
        Date.now(),
        { allowHiDpi2x: fitEffHiDpi === true, inFlight: true }
      );
      onDisplayResolutionAppliedRef.current?.();
      void remoteApi
        .setRemoteDisplayResolution(
          hostId,
          targetId,
          reqW,
          reqH,
          fitEffHiDpi,
          fitPermanent,
          fitScaleArg
        )
        .then((detail) =>
          remoteApi
            .listRemoteDisplayModes(hostId, targetId)
            .catch(() => null)
            .then((fresh) => ({ detail, fresh }))
        )
        .then(({ detail, fresh }) => {
          let appliedW = fresh?.current?.[0] ?? 0;
          let appliedH = fresh?.current?.[1] ?? 0;
          if ((appliedW <= 0 || appliedH <= 0) && typeof detail === "string") {
            const m = detail.match(/(\d{3,5})\s*[x×]\s*(\d{3,5})/i);
            if (m) {
              appliedW = Number(m[1]) || 0;
              appliedH = Number(m[2]) || 0;
            }
          }
          const appliedHiDpi: boolean | null =
            fresh?.current_hi_dpi !== undefined
              ? Boolean(fresh.current_hi_dpi)
              : typeof detail === "string" && detail.includes("(HiDPI)")
              ? true
              : null;
          const outcome = classifyFitWindowApplyOutcome({
            requestedWidth: reqW,
            requestedHeight: reqH,
            requestedHiDpi: fitEffHiDpi,
            appliedWidth: appliedW > 0 ? appliedW : null,
            appliedHeight: appliedH > 0 ? appliedH : null,
            appliedHiDpi,
            isVirtualDisplay,
            detail: typeof detail === "string" ? detail : null,
          });
          const sameSessionStillActive = Boolean(
            activeHostRef.current?.connected &&
              activeHostRef.current.host_id === hostId &&
              activeDesktopSessionKeyRef.current === sessionKey
          );

          if (cancelled) {
            if (sameSessionStillActive) {
              if (outcome === "retry") {
                clearLastFitReqIfMatching(reqW, reqH);
              } else {
                fitOscillationGuardRef.current.markAppliedSettled(fitGuardKey, Date.now());
                void remoteApi.refreshHostTargets(hostId).catch(() => {});
                void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
              }
            }
            return;
          }

          const explicitlyNoHiDpi = Boolean(
            isMacTarget &&
              fitEffHiDpi === true &&
              (fresh?.supports_hi_dpi === false ||
                (typeof detail === "string" &&
                  !detail.includes("(HiDPI)") &&
                  fresh?.current_hi_dpi === false))
          );
          if (explicitlyNoHiDpi && !isVirtualDisplay) {
            if (hostSupportsHiDpiMapRef.current[targetKey] !== false) {
              hostSupportsHiDpiMapRef.current = {
                ...hostSupportsHiDpiMapRef.current,
                [targetKey]: false,
              };
              setHostSupportsHiDpiMap((prev) => ({
                ...prev,
                [targetKey]: false,
              }));
            }
            if (!nonVirtualHiDpiFallbackAttempted && reqSeq === applySeq) {
              nonVirtualHiDpiFallbackAttempted = true;
              clearLastFitReqIfMatching(reqW, reqH);
              fitOscillationGuardRef.current.reset(fitGuardKey);
              applyFitWindow(false);
              return;
            }
          } else if (
            isMacTarget &&
            fresh?.supports_hi_dpi !== undefined &&
            (!isVirtualDisplay || fresh.supports_hi_dpi !== false)
          ) {
            const sup = fresh.supports_hi_dpi !== false;
            if (hostSupportsHiDpiMapRef.current[targetKey] !== sup) {
              hostSupportsHiDpiMapRef.current = {
                ...hostSupportsHiDpiMapRef.current,
                [targetKey]: sup,
              };
              setHostSupportsHiDpiMap((prev) => ({
                ...prev,
                [targetKey]: sup,
              }));
            }
          }

          if (outcome === "retry") {
            clearLastFitReqIfMatching(reqW, reqH);
            fitOscillationGuardRef.current.reset(fitGuardKey);
            if (reqSeq === applySeq && scheduleApplyRetry(fitGuardKey)) {
              return;
            }
            void remoteApi.refreshHostTargets(hostId).catch(() => {});
            void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
            return;
          }

          applyRetryAttempt = 0;
          fitOscillationGuardRef.current.markAppliedSettled(fitGuardKey, Date.now());

          if (appliedW > 0 && appliedH > 0) {
            onDisplayResolutionAppliedRef.current?.();
            const exactLogicalMatch =
              Math.abs(appliedW - reqW) <= 64 && Math.abs(appliedH - reqH) <= 64;
            const exactHiDpi2xMatch =
              fitEffHiDpi === true &&
              Math.abs(appliedW - reqW * 2) <= 64 &&
              Math.abs(appliedH - reqH * 2) <= 64;
            if (exactLogicalMatch && fresh?.current_hi_dpi === true) {
              fitOscillationGuardRef.current.acknowledgeSnappedResolution(
                fitGuardKey,
                appliedW,
                appliedH,
                true
              );
            } else if (!exactLogicalMatch && !exactHiDpi2xMatch) {
              if (!isVirtualDisplay) {
                fitOscillationGuardRef.current.acknowledgeSnappedResolution(
                  fitGuardKey,
                  appliedW,
                  appliedH,
                  fresh?.current_hi_dpi
                );
              }
              if (oneToOneFullscreenActiveRef.current) {
                setFitWindowMap((prev) => ({ ...prev, [sessionKey]: false }));
                onChangeStageScaleModeRef.current?.("actual_1_1", { transient: true });
                onChangeStagePanOffsetRef.current?.({ x: 0, y: 0 });
              } else if (
                !isVirtualDisplay &&
                !fitWindowEdidHintShownRef.current.has(sessionKey)
              ) {
                fitWindowEdidHintShownRef.current.add(sessionKey);
                onShowToastRef.current?.(tRef.current("stage.fitWindowEdidSnappedToast"));
              }
            }
          }
          void remoteApi.refreshHostTargets(hostId).catch(() => {});
          void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
        })
        .catch((err) => {
          fitOscillationGuardRef.current.reset(fitGuardKey);
          clearLastFitReqIfMatching(reqW, reqH);
          if (cancelled) return;
          const outcome = classifyFitWindowApplyOutcome({
            requestedWidth: reqW,
            requestedHeight: reqH,
            requestedHiDpi: fitEffHiDpi,
            isVirtualDisplay,
            error: err,
          });
          if (outcome === "retry" && reqSeq === applySeq && scheduleApplyRetry(fitGuardKey)) {
            return;
          }
          if (oneToOneFullscreenActiveRef.current) {
            setFitWindowMap((prev) => ({ ...prev, [sessionKey]: false }));
            onChangeStageScaleModeRef.current?.("actual_1_1", { transient: true });
            onChangeStagePanOffsetRef.current?.({ x: 0, y: 0 });
          } else if (
            immediate ||
            !fitWindowErrHintShownRef.current.has(sessionKey)
          ) {
            fitWindowErrHintShownRef.current.add(sessionKey);
            onShowToastRef.current?.(localizeRemoteError(err, tRef.current));
          }
          const shortEdge = Math.min(2160, Math.min(physW, physH));
          onDisplayResolutionAppliedRef.current?.();
          void (
            remoteApi.setRemoteStreamQuality as (
              hostId: string,
              targetId: string,
              preset: StreamQualityPreset,
              maxFps?: number | null,
              maxHeightPx?: number | null,
              bitrateKbps?: number | null,
              dynamicFps?: boolean | null,
              yuv444?: boolean | null
            ) => Promise<void>
          )(
            hostId,
            targetId,
            qualityPresetRef.current === "auto" ? "auto" : "original",
            targetFpsRef.current,
            shortEdge,
            customBitrateMbpsRef.current != null
              ? Math.round(customBitrateMbpsRef.current * 1000)
              : null,
            fpsAutoRef.current,
            preferYuv444
          ).catch(() => {});
        });
    };

    attachResizeObserverIfNeeded();
    applyFitWindow(true);
    window.addEventListener("resize", scheduleFit, { passive: true });

    return () => {
      cancelled = true;
      if (debounceTimer !== null) {
        window.clearTimeout(debounceTimer);
      }
      if (settleTimer !== null) {
        window.clearTimeout(settleTimer);
      }
      if (layoutSettleTimer !== null) {
        window.clearTimeout(layoutSettleTimer);
      }
      if (retryTimer !== null) {
        window.clearTimeout(retryTimer);
      }
      ro?.disconnect();
      window.removeEventListener("resize", scheduleFit);
    };
  }, [
    fitWindowResolution,
    fitWindowPermanentMap,
    activeDesktopSessionKey,
    activeDesktopTargetKey,
    activeHiDpiOverride,
    activeHost?.host_id,
    activeHost?.connected,
    activeTarget?.id,
    activeTarget?.capabilities.desktop?.is_virtual,
    stagePrefs.fitWindowDisplayTarget,
    isTargetRunning,
    isMacTarget,
    isFullscreen,
    cssRotated90,
    stageWrapRef,
    reconnectStatus?.active,
    handoffHold,
    streamReconnectNonce,
  ]);

  const latestTargetResRef = useRef<[number, number] | null>(null);
  latestTargetResRef.current = activeTarget?.resolution ?? null;

  const handleFitOscillationSample = useCallback(
    (sessionKey: string, w: number, h: number) => {
      if (!sessionKey || w <= 0 || h <= 0) return;
      const verdict = fitOscillationGuardRef.current.observeHostResolution(sessionKey, w, h);
      if (verdict.justTripped) {
        setFitWindowMap((prev) => {
          let next = prev;
          if (activeDesktopSessionKey && next[activeDesktopSessionKey]) {
            next = { ...next, [activeDesktopSessionKey]: false };
          }
          if (next[sessionKey]) {
            next = { ...next, [sessionKey]: false };
          }
          return next;
        });
        if (!isMobile) {
          onChangeStageScaleModeRef.current?.("actual_1_1", { transient: true });
          onChangeStagePanOffsetRef.current?.({ x: 0, y: 0 });
        }
        onShowToastRef.current?.(tRef.current("stage.fitWindowExternalConflictToast"));
      }
    },
    [activeDesktopSessionKey, isMobile]
  );

  // Circuit-breaker for external virtual-display conflicts (e.g. UU Remote forcing 1080p back
  // while KuKu requests 2K): observe host-reported resolution after any setRemoteDisplayResolution
  // request in the active session (including mobile / on_connect / match_mobile), stop fighting,
  // disable fitWindowResolution, suppress on_connect re-apply, and switch cleanly to local 1:1.
  useEffect(() => {
    if (!activeDesktopTargetKey || !activeHost?.connected || !activeTarget || !isTargetRunning) {
      return;
    }
    const [resW, resH] = activeTarget.resolution;
    if (resW <= 0 || resH <= 0) return;
    handleFitOscillationSample(activeDesktopTargetKey, resW, resH);
  }, [
    activeDesktopTargetKey,
    activeHost?.connected,
    activeTarget?.resolution?.[0],
    activeTarget?.resolution?.[1],
    isTargetRunning,
    handleFitOscillationSample,
  ]);

  const canChangeResolution = Boolean(
    isDesktopTarget &&
      activeTarget &&
      activeTarget.id !== "all" &&
      activeTarget.id.trim().toLowerCase() !== "desktop-all"
  );
  const isOneToOneFullscreen = Boolean(
    isFullscreen &&
      (oneToOneFullscreenActive ||
        (canChangeResolution
          ? (fitWindowResolution && stageViewportState.scaleMode === "adaptive") ||
            stageViewportState.scaleMode === "actual_1_1"
          : stageViewportState.scaleMode === "actual_1_1"))
  );

  const cleanupOneToOneFullscreen = () => {
    setOneToOneFullscreenActive(false);
    oneToOneFullscreenActiveRef.current = false;
    const autoFit = autoFitFrom1To1FullscreenRef.current;
    if (autoFit) {
      autoFitFrom1To1FullscreenRef.current = null;
      setFitWindowMap((prev) => ({ ...prev, [autoFit.sessionKey]: false }));
      lastFitReqRef.current = { key: "", w: 0, h: 0 };
      const savedForSession = savedResPoliciesRef.current[autoFit.sessionKey] ?? null;
      const savedScaleForSession = getSavedDisplaySystemScale(
        autoFit.hostId,
        autoFit.targetId,
        Boolean(activeTarget?.capabilities.desktop?.is_virtual)
      );
      const winScaleArg =
        !isMacTarget && savedScaleForSession?.applyOnConnect
          ? savedScaleForSession.scalePercent
          : null;
      const restoreW =
        savedForSession && savedForSession.kind !== "fit_window" && savedForSession.width > 0
          ? savedForSession.width
          : 0;
      const restoreH =
        savedForSession && savedForSession.kind !== "fit_window" && savedForSession.height > 0
          ? savedForSession.height
          : 0;
      const restoreHi =
        winScaleArg != null
          ? winScaleArg > 100
          : isMacTarget && savedScaleForSession?.applyOnConnect
          ? savedScaleForSession.scalePercent > 100
          : restoreW > 0 && restoreH > 0
          ? savedForSession?.hiDpi ?? null
          : null;
      const autoFitVddSession = findFitWindowVddSession(autoFit.hostId, autoFit.sessionKey);
      if (autoFitVddSession) {
        teardownFitWindowVirtualDisplay(activeHostRef.current, autoFitVddSession.sessionKey);
      } else if (
        !(
          stagePrefs.fitWindowDisplayTarget === "virtual_experimental" &&
          !activeTarget?.capabilities.desktop?.is_virtual
        )
      ) {
        if (restoreW > 0 && restoreH > 0) {
          fitOscillationGuardRef.current.recordApplied(
            autoFit.sessionKey,
            restoreW,
            restoreH,
            Date.now(),
            restoreHi === true
          );
        } else {
          fitOscillationGuardRef.current.reset(autoFit.sessionKey);
        }
        void remoteApi
          .setRemoteDisplayResolution(
            autoFit.hostId,
            autoFit.targetId,
            restoreW,
            restoreH,
            restoreHi,
            false,
            winScaleArg
          )
          .then(() => {
            setDisplayModesRefreshNonce((n) => n + 1);
            void remoteApi.refreshHostTargets(autoFit.hostId).catch(() => {});
            void remoteApi.requestRemoteKeyframe(autoFit.hostId).catch(() => {});
          })
          .catch(() => {});
      }
    }
    const prevScale = autoScaleFrom1To1FullscreenRef.current;
    if (prevScale) {
      autoScaleFrom1To1FullscreenRef.current = null;
      onChangeStageScaleMode?.(prevScale, { transient: true });
    }
  };

  const cleanupOneToOneFullscreenRef = useRef(cleanupOneToOneFullscreen);
  cleanupOneToOneFullscreenRef.current = cleanupOneToOneFullscreen;

  useEffect(() => {
    const wasFs = wasFullscreenRef.current;
    wasFullscreenRef.current = isFullscreen;
    if (!wasFs || isFullscreen) {
      return;
    }
    const timer = window.setTimeout(() => {
      void remoteApi
        .getWindowFullscreen()
        .then((stillFs) => {
          if (!stillFs) {
            cleanupOneToOneFullscreenRef.current();
          } else {
            setIsFullscreen(true);
          }
        })
        .catch(() => {
          cleanupOneToOneFullscreenRef.current();
        });
    }, 250);
    return () => window.clearTimeout(timer);
  }, [isFullscreen]);

  const handleToggleOneToOneFullscreen = () => {
    if (isOneToOneFullscreen) {
      cleanupOneToOneFullscreen();
      void remoteApi.setWindowFullscreen(false).then(setIsFullscreen);
      return;
    }
    setOneToOneFullscreenActive(true);
    oneToOneFullscreenActiveRef.current = true;
    autoScaleFrom1To1FullscreenRef.current = stageViewportState.scaleMode;
    fitOscillationGuardRef.current.reset(activeDesktopTargetKey || activeDesktopSessionKey);
    const applyOneToOneFitMode = () => {
      if (canChangeResolution && activeDesktopSessionKey && activeHost && activeTarget) {
        if (!fitWindowResolution) {
          autoFitFrom1To1FullscreenRef.current = {
            sessionKey: activeDesktopSessionKey,
            hostId: activeHost.host_id,
            targetId: activeTarget.id,
          };
          setFitWindowMap((prev) => ({ ...prev, [activeDesktopSessionKey]: true }));
        }
        lastFitReqRef.current = { key: "", w: 0, h: 0 };
        onResetViewport?.();
        if (stageViewportState.scaleMode !== "adaptive") {
          onChangeStageScaleMode?.("adaptive", { transient: true });
        }
      } else {
        onChangeStageScaleMode?.("actual_1_1", { transient: true });
        onChangeStagePanOffset?.({ x: 0, y: 0 });
      }
    };
    if (!isFullscreen) {
      onResetViewport?.();
      void remoteApi
        .setWindowFullscreen(true)
        .then((fs) => {
          setIsFullscreen(fs);
          if (fs) {
            applyOneToOneFitMode();
          } else {
            cleanupOneToOneFullscreen();
          }
        })
        .catch(() => {
          cleanupOneToOneFullscreen();
        });
    } else {
      applyOneToOneFitMode();
      if (activeHost?.connected) {
        void remoteApi.requestRemoteKeyframe(activeHost.host_id).catch(() => {});
      }
    }
  };

  const toggleFullscreen = () => {
    const nextFs = !isFullscreen;
    if (nextFs) {
      collapsePinnedTopBarOnFullscreenEntry();
    }
    void remoteApi.setWindowFullscreen(nextFs).then(setIsFullscreen);
  };

  const activeFrameW = Math.max(
    1,
    streamStats.w || activeTarget?.resolution[0] || 1920
  );
  const activeFrameH = Math.max(
    1,
    streamStats.h || activeTarget?.resolution[1] || 1080
  );
  const effDisplayW =
    isCssRotated90
      ? displayFrameSize.height || (typeof window !== "undefined" ? window.innerHeight : 900)
      : displayFrameSize.width || (typeof window !== "undefined" ? window.innerWidth : 1440);
  const effDisplayH =
    isCssRotated90
      ? displayFrameSize.width || (typeof window !== "undefined" ? window.innerWidth : 1440)
      : displayFrameSize.height ||
        (typeof window !== "undefined" ? Math.max(240, window.innerHeight - 38) : 862);

  const desktopStageMetrics: StageViewportMetrics | null =
    !isMobile &&
    (isDesktopTarget || stageViewportState.scaleMode !== "adaptive") &&
    activeHost &&
    activeTarget
      ? computeStageViewportMetrics({
          displayWidth: effDisplayW,
          displayHeight: effDisplayH,
          frameWidth: activeFrameW,
          frameHeight: activeFrameH,
          logicalFrameWidth: activeTarget.resolution?.[0],
          logicalFrameHeight: activeTarget.resolution?.[1],
          dpr: liveDpr,
          state: stageViewportState,
          fitWindowResolution,
          cssRotated90,
        })
      : null;

  if (stageMetricsRef) {
    stageMetricsRef.current = desktopStageMetrics;
  }

  // Keep pan/zoom cleanly clamped or centered when monitor resolution or aspect orientation changes
  // (e.g. switching `16:9` landscape -> `9:16` vertical secondary monitor or changing display mode).
  const prevTargetOrientationRef = useRef<{ key: string; isPortrait: boolean }>({
    key: "",
    isPortrait: false,
  });
  useEffect(() => {
    if (!desktopStageMetrics || !onChangeStagePanOffset) return;
    const targetKey = `${activeHost?.host_id ?? ""}::${activeTarget?.id ?? ""}`;
    const isPortrait = activeFrameH > activeFrameW;
    const prev = prevTargetOrientationRef.current;
    prevTargetOrientationRef.current = { key: targetKey, isPortrait };

    if (prev.key === targetKey && prev.isPortrait !== isPortrait) {
      if (stageViewportState.panOffset.x !== 0 || stageViewportState.panOffset.y !== 0) {
        onChangeStagePanOffset({ x: 0, y: 0 });
      }
      return;
    }

    const clamped = desktopStageMetrics.panOffset;
    if (
      Math.abs(clamped.x - stageViewportState.panOffset.x) > 0.5 ||
      Math.abs(clamped.y - stageViewportState.panOffset.y) > 0.5
    ) {
      onChangeStagePanOffset(clamped);
    }
  }, [
    activeHost?.host_id,
    activeTarget?.id,
    activeFrameW,
    activeFrameH,
    effDisplayW,
    effDisplayH,
    liveDpr,
    desktopStageMetrics,
    stageViewportState.panOffset.x,
    stageViewportState.panOffset.y,
    onChangeStagePanOffset,
  ]);

  const useDesktopViewportEngine = Boolean(desktopStageMetrics);
  const effectiveObstaclePx = mobileKeyboardOpen
    ? Math.max(keyboardObstaclePx, keyboardInsetPx)
    : keyboardInsetPx;
  const isMobileKeyboardOccluding = Boolean(
    isMobile &&
      isDesktopTarget &&
      (mobileKeyboardOpen || softKeyboardVisible || effectiveObstaclePx > 0)
  );
  // In landscape on mobile, never crush the 16:9 desktop into a tiny postage stamp above the IME;
  // instead keep its full un-occluded landscape width/height and overlay + auto-pan above the IME.
  const useLandscapeOverlayIme = Boolean(
    isMobileKeyboardOccluding && isLandscapeStage && !isCssRotated
  );
  const activeFitBox = (() => {
    if (displayFrameSize.width > 0 && displayFrameSize.height > 0) {
      let fitAvailW =
        !isMobile && isCssRotated90 ? displayFrameSize.height : displayFrameSize.width;
      let fitAvailH =
        !isMobile && isCssRotated90 ? displayFrameSize.width : displayFrameSize.height;
      if (useLandscapeOverlayIme) {
        const sameOrient =
          unoccludedFrameSize.width > 0 &&
          unoccludedFrameSize.height > 0 &&
          (unoccludedFrameSize.width >= unoccludedFrameSize.height) ===
            (displayFrameSize.width >= displayFrameSize.height);
        const rootH =
          typeof window !== "undefined"
            ? Number((window as { __KUKU_ROOT_HEIGHT__?: number }).__KUKU_ROOT_HEIGHT__ || 0)
            : 0;
        if (sameOrient) {
          fitAvailW = Math.max(fitAvailW, unoccludedFrameSize.width);
          fitAvailH = Math.max(fitAvailH, unoccludedFrameSize.height);
        } else if (rootH > fitAvailH) {
          fitAvailH = rootH;
        }
      }
      const fitScale = Math.min(fitAvailW / activeFrameW, fitAvailH / activeFrameH);
      if (isMobile && isDesktopTarget && stageViewportState.scaleMode === "cover") {
        const coverScale = Math.max(fitAvailW / activeFrameW, fitAvailH / activeFrameH);
        return {
          width: Math.max(1, Math.round(activeFrameW * coverScale)),
          height: Math.max(1, Math.round(activeFrameH * coverScale)),
        };
      }
      if (isMobile && isDesktopTarget && stageViewportState.scaleMode === "stretch") {
        return {
          width: Math.max(1, Math.round(fitAvailW)),
          height: Math.max(1, Math.round(fitAvailH)),
        };
      }
      if (isMobile && isDesktopTarget && stageViewportState.scaleMode === "actual_1_1") {
        const mobileRealDpr =
          typeof window !== "undefined"
            ? Math.max(1, window.devicePixelRatio || 1)
            : Math.max(1, liveDpr);
        return {
          width: Math.max(1, Math.round(activeFrameW / mobileRealDpr)),
          height: Math.max(1, Math.round(activeFrameH / mobileRealDpr)),
        };
      }
      const fitW = Math.max(1, Math.min(fitAvailW, Math.round(activeFrameW * fitScale)));
      const fitH = Math.max(
        1,
        Math.min(fitAvailH, Math.round((fitW * activeFrameH) / Math.max(1, activeFrameW)))
      );
      return { width: fitW, height: fitH };
    }
    return null;
  })();

  const effFitW =
    activeFitBox?.width ??
    (() => {
      if (typeof window === "undefined") return 390;
      const fbW = Math.max(1, isCssRotated90 ? window.innerHeight : window.innerWidth);
      const fbH = Math.max(1, isCssRotated90 ? window.innerWidth : window.innerHeight);
      const fitScale = Math.min(fbW / activeFrameW, fbH / activeFrameH);
      return Math.max(1, Math.round(activeFrameW * fitScale));
    })();
  const effFitH =
    activeFitBox?.height ??
    Math.max(1, Math.round((effFitW * activeFrameH) / Math.max(1, activeFrameW)));

  const rawLandscapeVisibleH = Math.max(
    48,
    (displayFrameSize.height || effFitH) - (useLandscapeOverlayIme ? effectiveObstaclePx : 0)
  );
  const isMobileOverflowBox =
    isMobile &&
    isDesktopTarget &&
    (stageViewportState.scaleMode === "cover" || stageViewportState.scaleMode === "actual_1_1");
  const effMobileWrapW = isMobileOverflowBox
    ? displayFrameSize.width || effFitW
    : Math.max(displayFrameSize.width || effFitW, effFitW);
  const effMobileWrapH = isMobileOverflowBox
    ? displayFrameSize.height || effFitH
    : useLandscapeOverlayIme
    ? Math.max(displayFrameSize.height || effFitH, effFitH)
    : displayFrameSize.height || effFitH;
  const normalizedBottomObstaclePx = useLandscapeOverlayIme
    ? Math.max(0, effMobileWrapH - rawLandscapeVisibleH)
    : 0;
  const normalizedRightObstaclePx =
    isMobileKeyboardOccluding && cssRotDeg === 90 ? keyboardInsetPx : 0;

  useEffect(() => {
    onMobileObstacleMetricsChange?.({
      bottomObstaclePx: normalizedBottomObstaclePx,
      rightObstaclePx: normalizedRightObstaclePx,
      effWrapW: effMobileWrapW,
      effWrapH: effMobileWrapH,
      effBoxW: effFitW,
      effBoxH: effFitH,
    });
  }, [
    onMobileObstacleMetricsChange,
    normalizedBottomObstaclePx,
    normalizedRightObstaclePx,
    effMobileWrapW,
    effMobileWrapH,
    effFitW,
    effFitH,
  ]);

  const revealedKeyboardRef = useRef("");
  // Automatically reveal the active cursor / tapped text input box in the clear strip above the
  // landscape soft keyboard when the IME opens or resizes, and restore 1x pan when it closes.
  useEffect(() => {
    if (!isMobile || !isDesktopTarget || !onApplyMobileViewportPan) return;
    const curVp = viewportLiveRef?.current ?? localViewportFallbackRef.current;
    if (useLandscapeOverlayIme && normalizedBottomObstaclePx > 12) {
      // Only reposition on actual IME geometry changes. Otherwise a HUD re-render
      // while holding a drag would pull the view back to the last click.
      const geometry = [activeHost?.host_id, activeTarget?.id, desktopTouchMode, effFitW, effFitH,
        effMobileWrapW, effMobileWrapH, normalizedBottomObstaclePx, normalizedRightObstaclePx].join("/");
      if (revealedKeyboardRef.current === geometry) return;
      revealedKeyboardRef.current = geometry;
      wasMobileKeyboardOccludingRef.current = true;
      const liveVc = virtualCursorLiveRef?.current ?? virtualCursor;
      const focusNorm =
        desktopTouchMode === "trackpad" && liveVc?.visible
          ? { x: liveVc.x, y: liveVc.y }
          : lastDesktopFocusNormRef?.current ?? { x: 0.5, y: 0.5 };
      const stageOffsetTop = Math.max(0, (effMobileWrapH - effFitH) / 2);
      const stageOffsetLeft = Math.max(0, (effMobileWrapW - effFitW) / 2);
      const revealed = panViewportToRevealPoint(
        focusNorm.x,
        focusNorm.y,
        curVp,
        effFitW,
        effFitH,
        effMobileWrapW,
        effMobileWrapH,
        normalizedBottomObstaclePx,
        normalizedRightObstaclePx,
        stageOffsetTop,
        stageOffsetLeft
      );
      if (
        Math.abs(revealed.panX - curVp.panX) > 0.002 ||
        Math.abs(revealed.panY - curVp.panY) > 0.002
      ) {
        onApplyMobileViewportPan(revealed, true);
      }
      return;
    }
    revealedKeyboardRef.current = "";
    if (!isMobileKeyboardOccluding && wasMobileKeyboardOccludingRef.current) {
      wasMobileKeyboardOccludingRef.current = false;
      if (curVp.zoom <= 1.005) {
        if (Math.abs(curVp.panX) > 0.002 || Math.abs(curVp.panY) > 0.002) {
          onApplyMobileViewportPan({ zoom: 1, panX: 0, panY: 0 }, true);
        }
      } else {
        const reclamped = clampViewport(
          curVp,
          effFitW,
          effFitH,
          effMobileWrapW,
          effMobileWrapH,
          0,
          0
        );
        if (
          Math.abs(reclamped.panX - curVp.panX) > 0.002 ||
          Math.abs(reclamped.panY - curVp.panY) > 0.002
        ) {
          onApplyMobileViewportPan(reclamped, true);
        }
      }
    }
  }, [
    isMobile,
    isDesktopTarget,
    useLandscapeOverlayIme,
    isMobileKeyboardOccluding,
    normalizedBottomObstaclePx,
    normalizedRightObstaclePx,
    effFitW,
    effFitH,
    effMobileWrapW,
    effMobileWrapH,
    desktopTouchMode,
    activeHost?.host_id,
    activeTarget?.id,
    virtualCursor,
    virtualCursorLiveRef,
    lastDesktopFocusNormRef,
    viewportLiveRef,
    onApplyMobileViewportPan,
  ]);

  const liveVp = viewportLiveRef?.current ?? viewport;
  const mobilePhysScale = (effFitW * liveVp.zoom * liveDpr) / activeFrameW;
  const effectivePhysScale = useDesktopViewportEngine
    ? (desktopStageMetrics?.effectivePhysicalScale ?? 1.0)
    : mobilePhysScale;
  const isPixelatedNow = useDesktopViewportEngine
    ? Boolean(desktopStageMetrics?.isPixelated)
    : isDesktopTarget && isMobileCrispPixelated(mobilePhysScale, liveVp.zoom);
  useEffect(() => {
    onPixelatedChange?.(isPixelatedNow);
  }, [isPixelatedNow, onPixelatedChange]);

  const realDpr =
    typeof window !== "undefined"
      ? Math.max(1, window.devicePixelRatio || 1)
      : Math.max(1, liveDpr);
  const streamWForMobile1To1 = Math.max(
    activeFrameW,
    activeTarget?.resolution[0] ?? 0
  );
  const mobileNative1To1Zoom =
    streamWForMobile1To1 / realDpr / Math.max(1, effFitW);
  const clampedMobile1To1Zoom = Math.min(5, Math.max(1, mobileNative1To1Zoom));
  const isMobileNative1To1 =
    mobileNative1To1Zoom > 1.02
      ? Math.abs(liveVp.zoom - clampedMobile1To1Zoom) <= 0.05
      : mobileNative1To1Forced;

  useEffect(() => {
    if (
      mobileNative1To1Forced &&
      mobileNative1To1Zoom > 1.02 &&
      Math.abs(liveVp.zoom - clampedMobile1To1Zoom) > 0.08
    ) {
      setMobileNative1To1Forced(false);
    }
  }, [
    mobileNative1To1Forced,
    mobileNative1To1Zoom,
    liveVp.zoom,
    clampedMobile1To1Zoom,
  ]);

  const handleToggleMobileNative1To1 = () => {
    if (isMobileNative1To1) {
      setMobileNative1To1Forced(false);
      if (onApplyMobileViewportPan) {
        onApplyMobileViewportPan({ zoom: 1, panX: 0, panY: 0 }, true);
      } else {
        onResetViewport?.();
      }
      return;
    }
    setMobileNative1To1Forced(true);
    const nextVp = clampViewport(
      { zoom: clampedMobile1To1Zoom, panX: 0, panY: 0 },
      effFitW,
      effFitH,
      effMobileWrapW,
      effMobileWrapH,
      normalizedBottomObstaclePx,
      normalizedRightObstaclePx
    );
    onApplyMobileViewportPan?.(nextVp, true);
    if (activeHost?.connected) {
      void remoteApi.requestRemoteKeyframe(activeHost.host_id).catch(() => {});
    }
  };

  const mobileMatchedPhysDims = resolveMobileMatchedPhysDims(realDpr, isCssRotated90);
  const mobileMatchedScreenLabel = `${mobileMatchedPhysDims.physLong}×${mobileMatchedPhysDims.physShort}`;

  const autoVddAttemptedEpochRef = useRef<string>("");
  const prevAutoVddOnRef = useRef<boolean>(Boolean(stagePrefs.mobileAutoVddOnAspectMismatch));
  const autoVddSessionRef = useRef<{
    hostId: string;
    vddId: string;
    origTargetId: string;
  } | null>(null);

  useEffect(() => {
    const autoVddOn = Boolean(stagePrefs.mobileAutoVddOnAspectMismatch);
    if (!autoVddOn) {
      const wasAutoVddOn = prevAutoVddOnRef.current;
      prevAutoVddOnRef.current = false;
      autoVddAttemptedEpochRef.current = "";
      const session = autoVddSessionRef.current;
      autoVddSessionRef.current = null;
      if (
        (session != null || wasAutoVddOn) &&
        activeHost?.connected &&
        (!session || activeHost.host_id === session.hostId)
      ) {
        const hostSnap = activeHost;
        const vddIds = new Set<string>();
        for (const tg of hostSnap.targets) {
          if (tg.capabilities.desktop?.is_virtual) {
            vddIds.add(tg.id);
          }
        }
        if (session?.vddId) {
          vddIds.add(session.vddId);
        }
        if (vddIds.size > 0) {
          const origId = session?.origTargetId ?? "";
          void (async () => {
            let removedAny = false;
            let latestTargets = hostSnap.targets;
            for (const vddId of vddIds) {
              try {
                latestTargets = await remoteApi.removeRemoteVirtualDisplay(hostSnap.host_id, vddId);
                removedAny = true;
                onUntrackVirtualDisplay?.(hostSnap.host_id, vddId);
              } catch (err) {
                if (String(err).includes("VIRTUAL_DISPLAY_NOT_FOUND")) {
                  onUntrackVirtualDisplay?.(hostSnap.host_id, vddId);
                } else {
                  onShowToastRef.current?.(localizeRemoteError(err, tRef.current));
                }
              }
            }
            await onRefreshHosts?.();
            const fallbackTarget =
              latestTargets.find((tg) => tg.id === origId && !tg.capabilities.desktop?.is_virtual) ??
              latestTargets.find((tg) => !tg.capabilities.desktop?.is_virtual) ??
              latestTargets[0];
            if (fallbackTarget) {
              onSelectTarget({ ...hostSnap, targets: latestTargets }, fallbackTarget);
            }
            if (removedAny) {
              onShowToastRef.current?.(tRef.current("stage.virtualDisplayRemovedToast"));
            }
          })();
        }
      }
      return;
    }

    prevAutoVddOnRef.current = true;
    if (
      !isMobile ||
      !isDesktopTarget ||
      !activeHost?.connected ||
      !activeTarget ||
      activeTarget.capabilities.desktop?.is_virtual ||
      activeTarget.id === "all" ||
      activeTarget.id.trim().toLowerCase() === "desktop-all" ||
      activeTarget.capabilities.desktop?.supports_virtual_display === false ||
      activeTarget.capabilities.desktop?.virtual_display_ready !== true ||
      !isTargetRunning ||
      reconnectStatus?.active ||
      handoffHold
    ) {
      return;
    }

    const policy = activeDesktopTargetKey
      ? savedResPoliciesRef.current[activeDesktopTargetKey] ?? null
      : null;
    if (
      (policy && (policy.scope === "on_connect" || policy.scope === "permanent")) ||
      (activeDesktopTargetKey && manualSessionResOverrideRef.current.has(activeDesktopTargetKey))
    ) {
      return;
    }

    const remoteW = activeTarget.resolution[0] || streamStats.w || 0;
    const remoteH = activeTarget.resolution[1] || streamStats.h || 0;
    if (remoteW <= 0 || remoteH <= 0) return;

    const dims = resolveMobileMatchedPhysDims(realDpr, isCssRotatedRef.current);
    const isViewportLandscapeNow =
      isNativeLandscape ||
      isCssRotated90 ||
      (displayFrameSize.width > 0 && displayFrameSize.height > 0
        ? displayFrameSize.width >= displayFrameSize.height
        : typeof window !== "undefined"
          ? window.innerWidth >= window.innerHeight
          : true);
    const rawW = Math.max(
      1,
      dims.largeUnrotated || isViewportLandscapeNow ? dims.physLong : dims.physShort
    );
    const rawH = Math.max(
      1,
      dims.largeUnrotated || isViewportLandscapeNow ? dims.physShort : dims.physLong
    );
    const mobileAR = rawW / rawH;
    const remoteAR = remoteW / remoteH;
    if (Math.abs(remoteAR - mobileAR) / mobileAR <= 0.04) {
      return;
    }

    const epochKey = `${activeHost.host_id}::${streamReconnectNonce}`;
    if (autoVddAttemptedEpochRef.current === epochKey) {
      return;
    }
    autoVddAttemptedEpochRef.current = epochKey;

    const [targetW, targetH] = clampDisplayDimsByEdge(rawW, rawH);
    const hostId = activeHost.host_id;
    const savedVirtScale =
      getSavedDisplaySystemScale(hostId, "", true)?.scalePercent ?? null;
    const effHiDpi =
      savedVirtScale != null ? savedVirtScale > 100 : shouldAutoEnableHiDpi(isMacTarget);

    const existingVirt = activeHost.targets.find((tg) => tg.capabilities.desktop?.is_virtual);
    if (existingVirt) {
      // Do NOT adopt a pre-existing virtual display into `autoVddSessionRef` / `onTrackVirtualDisplay`
      // so disconnect or toggling `autoVdd` off never tears down a user-created virtual display.
      onSelectTarget(activeHost, existingVirt);
      if (shouldAutoResizeForOrientation(existingVirt.resolution, [targetW, targetH])) {
        void remoteApi
          .setRemoteDisplayResolution(
            hostId,
            existingVirt.id,
            targetW,
            targetH,
            effHiDpi,
            false,
            savedVirtScale
          )
          .then(() => {
            setDisplayModesRefreshNonce((n) => n + 1);
            void remoteApi.refreshHostTargets(hostId).then(() => onRefreshHosts?.()).catch(() => {});
            void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
          })
          .catch(() => {});
      }
      return;
    }

    const origTargetId = activeTarget.id;
    const hostSnap = activeHost;
    const beforeIds = new Set(activeHost.targets.map((tg) => tg.id));
    const desiredRefresh =
      targetFpsRef.current > 60
        ? Math.min(144, Math.max(60, Math.round(targetFpsRef.current)))
        : 60;

    void remoteApi
      .createRemoteVirtualDisplay(
        hostId,
        targetW,
        targetH,
        desiredRefresh,
        effHiDpi,
        null,
        savedVirtScale
      )
      .then(async (updatedTargets) => {
        const newest =
          updatedTargets.find((tg) => !beforeIds.has(tg.id) && tg.capabilities.desktop?.is_virtual) ??
          [...updatedTargets].reverse().find((tg) => tg.capabilities.desktop?.is_virtual) ??
          updatedTargets[updatedTargets.length - 1];
        if (autoVddAttemptedEpochRef.current !== epochKey) {
          if (newest && newest.capabilities.desktop?.is_virtual) {
            void remoteApi.removeRemoteVirtualDisplay(hostId, newest.id).catch(() => {});
          }
          return;
        }
        if (newest) {
          autoVddSessionRef.current = { hostId, vddId: newest.id, origTargetId };
          onTrackVirtualDisplay?.(hostId, newest.id);
          await onRefreshHosts?.();
          onSelectTarget({ ...hostSnap, targets: updatedTargets }, newest);
          onShowToastRef.current?.(
            tRef.current("stage.autoVddSwitched", { res: `${targetW}×${targetH}` })
          );
        }
      })
      .catch((err) => onShowToastRef.current?.(localizeRemoteError(err, tRef.current)));
  }, [
    isMobile,
    stagePrefs.mobileAutoVddOnAspectMismatch,
    isDesktopTarget,
    activeHost,
    activeTarget,
    activeDesktopTargetKey,
    isTargetRunning,
    reconnectStatus?.active,
    handoffHold,
    streamStats.w,
    streamStats.h,
    realDpr,
    streamReconnectNonce,
    isMacTarget,
    onTrackVirtualDisplay,
    onUntrackVirtualDisplay,
    onRefreshHosts,
    onSelectTarget,
    isNativeLandscape,
    isCssRotated90,
    displayFrameSize.width,
    displayFrameSize.height,
  ]);

  const isDisplayFrameLandscape =
    displayFrameSize.width > 0 && displayFrameSize.height > 0
      ? displayFrameSize.width >= displayFrameSize.height
      : isNativeLandscape;
  useEffect(() => {
    if (
      !isMobile ||
      !isDesktopTarget ||
      !activeHost?.connected ||
      !activeTarget?.id ||
      !isTargetRunning ||
      viewOnlyMode ||
      reconnectStatus?.active ||
      handoffHold
    ) {
      return;
    }
    const targetKey = activeDesktopTargetKey || `${activeHost.host_id}::${activeTarget.id}`;
    const policy = savedResPoliciesRef.current[targetKey] ?? null;
    const isMatchMobilePolicy = policy?.kind === "match_mobile";
    const isSessionMatchedMobile = sessionMatchedMobileRef.current;
    if (manualSessionResOverrideRef.current.has(targetKey) && !isSessionMatchedMobile) {
      return;
    }
    const isAutoVddVirtual = Boolean(
      stagePrefs.mobileAutoVddOnAspectMismatch && activeTarget.capabilities.desktop?.is_virtual
    );
    if (!isMatchMobilePolicy && !isSessionMatchedMobile && !isAutoVddVirtual) {
      return;
    }

    const hostId = activeHost.host_id;
    const targetId = activeTarget.id;
    const curRes = activeTarget.resolution;
    const isVirtual = Boolean(activeTarget.capabilities.desktop?.is_virtual);
    if (orientationResizeTimerRef.current !== null) {
      window.clearTimeout(orientationResizeTimerRef.current);
    }
    orientationResizeTimerRef.current = window.setTimeout(() => {
      orientationResizeTimerRef.current = null;
      if (manualSessionResOverrideRef.current.has(targetKey) && !sessionMatchedMobileRef.current) {
        return;
      }
      const dims = resolveMobileMatchedPhysDims(realDpr, isCssRotatedRef.current);
      const isViewportLandscapeNow =
        isNativeLandscape || isCssRotated90 || isDisplayFrameLandscape;
      const rawW = Math.max(
        1,
        dims.largeUnrotated || isViewportLandscapeNow ? dims.physLong : dims.physShort
      );
      const rawH = Math.max(
        1,
        dims.largeUnrotated || isViewportLandscapeNow ? dims.physShort : dims.physLong
      );
      const [reqW, reqH] = clampDisplayDimsByEdge(rawW, rawH);
      if (!shouldAutoResizeForOrientation(curRes, [reqW, reqH])) {
        return;
      }
      const dedupeKey = `${targetKey}::${reqW}x${reqH}`;
      if (lastOrientationResizeKeyRef.current === dedupeKey) {
        return;
      }
      lastOrientationResizeKeyRef.current = dedupeKey;
      const savedScale = getSavedDisplaySystemScale(hostId, targetId, isVirtual);
      const reqWinScale =
        !isMacTarget && savedScale?.applyOnConnect ? savedScale.scalePercent : null;
      const effHiDpi =
        reqWinScale != null
          ? reqWinScale > 100
          : policy?.kind === "match_mobile" && typeof policy.hiDpi === "boolean"
          ? policy.hiDpi
          : shouldAutoEnableHiDpi(isMacTarget);
      void remoteApi
        .setRemoteDisplayResolution(
          hostId,
          targetId,
          reqW,
          reqH,
          effHiDpi,
          false,
          reqWinScale
        )
        .then((detail) =>
          remoteApi
            .listRemoteDisplayModes(hostId, targetId)
            .catch(() => null)
            .then((fresh) => ({ detail, fresh }))
        )
        .then(({ detail, fresh }) => {
          const applied = fresh?.current ?? [reqW, reqH];
          const hiApplied =
            fresh?.current_hi_dpi !== undefined
              ? Boolean(fresh.current_hi_dpi)
              : typeof detail === "string" && detail.includes("(HiDPI)");
          syncAppliedDisplayStateForKeyRef.current(
            targetKey,
            {
              width: applied[0],
              height: applied[1],
              hiDpi: hiApplied,
              supportsHiDpi: fresh ? fresh.supports_hi_dpi !== false : undefined,
            },
            true
          );
          setDisplayModesRefreshNonce((n) => n + 1);
          void remoteApi.refreshHostTargets(hostId).then(() => onRefreshHosts?.()).catch(() => {});
          void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
        })
        .catch(() => {
          if (lastOrientationResizeKeyRef.current === dedupeKey) {
            lastOrientationResizeKeyRef.current = "";
          }
        });
    }, 350);

    return () => {
      if (orientationResizeTimerRef.current !== null) {
        window.clearTimeout(orientationResizeTimerRef.current);
        orientationResizeTimerRef.current = null;
      }
    };
  }, [
    isMobile,
    isDesktopTarget,
    activeHost?.host_id,
    activeHost?.connected,
    activeTarget?.id,
    activeTarget?.resolution[0],
    activeTarget?.resolution[1],
    activeTarget?.capabilities.desktop?.is_virtual,
    activeDesktopTargetKey,
    isTargetRunning,
    viewOnlyMode,
    reconnectStatus?.active,
    handoffHold,
    stagePrefs.mobileAutoVddOnAspectMismatch,
    isNativeLandscape,
    isCssRotated90,
    isDisplayFrameLandscape,
    realDpr,
    isMacTarget,
    onRefreshHosts,
  ]);

  const executeDisplayResolutionWithScope = async (
    spec: DisplayResolutionRequestSpec,
    scope: DisplayResolutionScope
  ) => {
    if (scaleSettleVerifyTimerRef.current !== null) {
      window.clearTimeout(scaleSettleVerifyTimerRef.current);
      scaleSettleVerifyTimerRef.current = null;
    }
    if (!isDesktopTarget || !activeHost?.connected || !activeTarget) {
      setPendingResScopeSpec(null);
      return;
    }
    const hostId = activeHost.host_id;
    const targetId = activeTarget.id;
    const targetKey = activeDesktopTargetKey || `${hostId}::${targetId}`;
    const wirePermanent = scope === "permanent";
    if (spec.kind === "match_mobile") {
      sessionMatchedMobileRef.current = true;
    } else {
      sessionMatchedMobileRef.current = false;
    }
    if (spec.kind === "fixed") {
      manualSessionResOverrideRef.current.add(targetKey);
      if (scope === "temporary" || scope === "on_connect") {
        savePreferredDisplayResolutionScope(scope);
      }
    } else if (scope === "temporary") {
      manualSessionResOverrideRef.current.add(targetKey);
      savePreferredDisplayResolutionScope("temporary");
    } else {
      manualSessionResOverrideRef.current.delete(targetKey);
      if (scope === "on_connect") {
        savePreferredDisplayResolutionScope("on_connect");
      }
    }

    if (spec.kind === "fit_window") {
      commitDisplayResolutionPolicyChoice({
        hostId,
        targetId,
        scope,
        spec,
        hostAckPermanent: true,
      });
      if (activeDesktopSessionKey) {
        setFitWindowPermanentMap((prev) => ({
          ...prev,
          [activeDesktopSessionKey]: wirePermanent,
        }));
      }
      setPendingResScopeSpec(null);
      handleChangeFitWindowResolution(true, false, { fromPolicyScope: true });
      const fitLabel = t("stage.proHostDisplayResFitWindow");
      onShowToast?.(
        t(
          scope === "permanent"
            ? "stage.resScopeToastPermanent"
            : scope === "on_connect"
            ? "stage.resScopeToastOnConnect"
            : "stage.resScopeToastTemp",
          { res: fitLabel }
        )
      );
      return;
    }

    setApplyingResScope(true);
    try {
      if (activeDesktopSessionKey) {
        setFitWindowMap((prev) =>
          prev[activeDesktopSessionKey] ? { ...prev, [activeDesktopSessionKey]: false } : prev
        );
        setFitWindowPermanentMap((prev) =>
          prev[activeDesktopSessionKey] ? { ...prev, [activeDesktopSessionKey]: false } : prev
        );
      }

      if (spec.kind === "restore") {
        fitOscillationGuardRef.current.reset(targetKey);
        const savedScaleForRestore = activeSavedSystemScaleRef.current;
        const restoreWinScaleArg =
          !isMacTarget && savedScaleForRestore?.applyOnConnect
            ? savedScaleForRestore.scalePercent
            : null;
        await remoteApi.setRemoteDisplayResolution(
          hostId,
          targetId,
          0,
          0,
          restoreWinScaleArg != null ? restoreWinScaleArg > 100 : null,
          wirePermanent,
          restoreWinScaleArg
        );
        commitDisplayResolutionPolicyChoice({
          hostId,
          targetId,
          scope,
          spec,
          hostAckPermanent: true,
        });
        const fresh = await remoteApi.listRemoteDisplayModes(hostId, targetId).catch(() => null);
        const applied = fresh?.current ?? activeTarget.resolution;
        const restoredHiDpi = Boolean(fresh?.current_hi_dpi);
        if (applied[0] > 0 && applied[1] > 0) {
          fitOscillationGuardRef.current.recordApplied(
            targetKey,
            applied[0],
            applied[1],
            Date.now(),
            restoredHiDpi
          );
        }
        if (activeDesktopTargetKey) {
          setHiDpiOverrideMap((prev) => ({
            ...prev,
            [activeDesktopTargetKey]: restoredHiDpi,
          }));
          if (typeof fresh?.supports_hi_dpi === "boolean") {
            const sup = fresh.supports_hi_dpi;
            setHostSupportsHiDpiMap((prev) => ({
              ...prev,
              [activeDesktopTargetKey]: sup,
            }));
          }
          const restoredPinned =
            restoredHiDpi && applied[0] > 0 && applied[1] > 0
              ? Math.min(2160, Math.min(applied[0], applied[1]) * (isMacTarget ? 2 : 1))
              : 0;
          setSessionPinnedResShortMap((prev) => ({
            ...prev,
            [activeDesktopTargetKey]: restoredPinned,
          }));
        }
        setDisplayModesRefreshNonce((n) => n + 1);
        void remoteApi.refreshHostTargets(hostId).catch(() => {});
        void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});
        onShowToast?.(
          scope !== "temporary" && activeSavedResPolicy
            ? t("stage.resScopeToastRuleCleared")
            : t("stage.proHostDisplayResRestoredToast", {
                res: `${applied[0]}×${applied[1]}`,
              })
        );
        setPendingResScopeSpec(null);
        return;
      }

      if (spec.kind === "match_mobile") {
        setMobileNative1To1Forced(false);
        if (onApplyMobileViewportPan) {
          onApplyMobileViewportPan({ zoom: 1, panX: 0, panY: 0 }, true);
        } else {
          onResetViewport?.();
        }
      }

      onDisplayResolutionAppliedRef.current?.();
      const winScaleArg =
        !isMacTarget && activeSavedSystemScale?.applyOnConnect
          ? activeSavedSystemScale.scalePercent
          : null;
      const reqHiDpiArg = winScaleArg != null ? winScaleArg > 100 : spec.hiDpi;
      fitOscillationGuardRef.current.reset(targetKey);
      fitOscillationGuardRef.current.recordApplied(
        targetKey,
        spec.width,
        spec.height,
        Date.now(),
        reqHiDpiArg === true
      );
      const detail = await remoteApi.setRemoteDisplayResolution(
        hostId,
        targetId,
        spec.width,
        spec.height,
        reqHiDpiArg,
        wirePermanent,
        winScaleArg
      );
      const fresh = await remoteApi.listRemoteDisplayModes(hostId, targetId).catch(() => null);
      const hiApplied =
        fresh?.current_hi_dpi !== undefined
          ? Boolean(fresh.current_hi_dpi)
          : typeof detail === "string" && detail.includes("(HiDPI)");
      const applied = fresh?.current ?? [spec.width, spec.height];
      syncAppliedDisplayStateForKey(
        targetKey,
        {
          width: applied[0],
          height: applied[1],
          hiDpi: hiApplied,
          supportsHiDpi: fresh?.supports_hi_dpi,
        },
        true
      );
      if (activeDesktopTargetKey && applied[0] > 0 && applied[1] > 0) {
        const backingFactor = isMacTarget && hiApplied ? 2 : 1;
        const minShort = Math.min(2160, Math.min(applied[0], applied[1]) * backingFactor);
        setSessionPinnedResShortMap((prev) => ({ ...prev, [activeDesktopTargetKey]: minShort }));
      }
      const verifiedSpec: DisplayResolutionRequestSpec = {
        ...spec,
        hiDpi: typeof spec.hiDpi === "boolean" ? hiApplied : null,
      };
      const ackPerm = wirePermanent
        ? didHostAckPermanentResolution(detail, fresh?.original ?? null, fresh?.current ?? null)
        : undefined;
      commitDisplayResolutionPolicyChoice({
        hostId,
        targetId,
        scope,
        spec: verifiedSpec,
        hostAckPermanent: ackPerm,
      });
      setDisplayModesRefreshNonce((n) => n + 1);
      void remoteApi.refreshHostTargets(hostId).catch(() => {});
      void remoteApi.requestRemoteKeyframe(hostId).catch(() => {});

      const resLabel =
        spec.kind === "match_mobile" && isMacTarget && hiApplied
          ? `${applied[0] * 2}×${applied[1] * 2} (HiDPI)`
          : `${applied[0]}×${applied[1]}${hiApplied ? " (HiDPI)" : ""}`;
      onShowToast?.(
        t(
          scope === "permanent"
            ? "stage.resScopeToastPermanent"
            : scope === "on_connect"
            ? "stage.resScopeToastOnConnect"
            : "stage.resScopeToastTemp",
          { res: resLabel }
        )
      );
      setPendingResScopeSpec(null);
    } catch (err) {
      fitOscillationGuardRef.current.reset(targetKey);
      onDisplayResolutionAppliedRef.current?.();
      if (spec.width > 0 && spec.height > 0) {
        const shortEdge = Math.min(2160, Math.min(spec.width, spec.height));
        void remoteApi
          .setRemoteStreamQuality(
            hostId,
            targetId,
            "ultra",
            targetFps,
            shortEdge,
            customBitrateMbps != null ? Math.round(customBitrateMbps * 1000) : null,
            fpsAuto,
            preferYuv444,
            dataSaver,
            preferredCodec
          )
          .catch(() => {});
      }
      onShowToast?.(localizeRemoteError(err, t));
      setPendingResScopeSpec(null);
    } finally {
      setApplyingResScope(false);
    }
  };

  const handleRequestDisplayResolution = (spec: DisplayResolutionRequestSpec) => {
    if (!isDesktopTarget || !activeHost?.connected || !activeTarget) return;
    if (spec.kind === "restore" && activeSavedResPolicy?.scope !== "on_connect") {
      void executeDisplayResolutionWithScope(spec, "temporary");
      return;
    }
    setPendingResScopeSpec(spec);
  };

  const handleClearDisplayResolutionPolicy = () => {
    if (!activeHost || !activeTarget) return;
    sessionMatchedMobileRef.current = false;
    if (activeDesktopTargetKey) {
      manualSessionResOverrideRef.current.delete(activeDesktopTargetKey);
    }
    clearSavedDisplayResolutionPolicy(activeHost.host_id, activeTarget.id);
    onShowToast?.(t("stage.resScopeToastRuleCleared"));
  };

  const handleMatchMobileScreenResolution = async () => {
    if (!isDesktopTarget || !activeHost?.connected || !activeTarget) return;
    const { physLong, physShort, largeUnrotated } = mobileMatchedPhysDims;
    const macUseHiDpi =
      isMacTarget &&
      (hostSupportsHiDpiMap[activeDesktopTargetKey] !== false ||
        Boolean(activeTarget.capabilities.desktop?.is_virtual));
    const reqW = macUseHiDpi
      ? Math.min(3840, Math.max(800, Math.round(physLong / 2) & ~1))
      : Math.min(largeUnrotated ? 3840 : 4096, Math.max(800, physLong));
    const reqH = macUseHiDpi
      ? Math.min(largeUnrotated ? 3840 : 2400, Math.max(600, Math.round(physShort / 2) & ~1))
      : Math.min(largeUnrotated ? 3840 : 2560, Math.max(600, physShort));
    const reqHiDpi = macUseHiDpi ? true : null;
    handleRequestDisplayResolution({
      kind: "match_mobile",
      width: reqW,
      height: reqH,
      hiDpi: reqHiDpi,
      displayLabel: macUseHiDpi ? `${reqW * 2}×${reqH * 2} (HiDPI)` : `${reqW}×${reqH}`,
    });
  };

  const stageForceNative1To1 = isMobile
    ? Boolean(
        isMobileNative1To1 ||
          mobileNative1To1Forced ||
          (mobilePhysScale >= 0.95 && liveVp.zoom > 1.05)
      )
    : Boolean(
        oneToOneFullscreenActive ||
          fitWindowResolution ||
          stageViewportState.scaleMode === "actual_1_1" ||
          (stageViewportState.scaleMode === "custom" &&
            stageViewportState.customPhysicalScale >= 0.75)
      );
  const pinnedSessionShortPx = activeDesktopTargetKey
    ? sessionPinnedResShortMap[activeDesktopTargetKey] ?? 0
    : 0;
  const stageMinAutoShortPx =
    !isMobile && fitWindowResolution
      ? Math.round(Math.min(effDisplayW, effDisplayH) * realDpr)
      : pinnedSessionShortPx;
  const effZoomMult = Math.max(1, Number.isFinite(liveVp.zoom) ? liveVp.zoom : 1);
  const rawStagePhysW = Math.round(effDisplayW * realDpr * effZoomMult);
  const rawStagePhysH = Math.round(effDisplayH * realDpr * effZoomMult);
  const quantize32 = (v: number) => (v > 0 ? Math.round(v / 32) * 32 : 0);
  const stageViewportPhysicalShortPx = quantize32(Math.min(rawStagePhysW, rawStagePhysH));
  const stageViewportPhysicalLongPx = quantize32(Math.max(rawStagePhysW, rawStagePhysH));

  useEffect(() => {
    onStageStreamHintChange?.({
      forceNative1To1: stageForceNative1To1,
      minAutoShortPx: stageMinAutoShortPx,
      viewportPhysicalShortPx: stageViewportPhysicalShortPx,
      viewportPhysicalLongPx: stageViewportPhysicalLongPx,
    });
  }, [
    onStageStreamHintChange,
    stageForceNative1To1,
    stageMinAutoShortPx,
    stageViewportPhysicalShortPx,
    stageViewportPhysicalLongPx,
  ]);

  // Feed live stream dimensions into FitOscillationGuard so fast sub-2.5s external flips
  // (e.g. 2560x1440 <-> 1920x1200) trip immediately without slipping between refreshHosts() polls.
  const hasActiveTarget = Boolean(activeTarget);
  useEffect(() => {
    if (!activeDesktopTargetKey || !activeHost?.connected || !hasActiveTarget || !isTargetRunning) {
      return;
    }
    const sw = streamStats.w;
    const sh = streamStats.h;
    if (
      !shouldAcceptFitOscillationStreamSample({
        activeSessionKey: activeDesktopTargetKey,
        sampleSessionKey: streamStats.sessionKey,
        hasFirstFrame,
        streamW: sw,
        streamH: sh,
      })
    ) {
      return;
    }
    if (!stageForceNative1To1 && qualityPreset !== "original") {
      const refRes = latestTargetResRef.current;
      const refW = refRes?.[0] ?? 0;
      const refH = refRes?.[1] ?? 0;
      if (refW > 0 && refH > 0 && sw < refW - 64 && sh < refH - 64) {
        if (Math.abs(sw / sh - refW / refH) <= 0.04) {
          return;
        }
      }
    }
    handleFitOscillationSample(activeDesktopTargetKey, sw, sh);
  }, [
    activeDesktopTargetKey,
    activeHost?.connected,
    hasActiveTarget,
    isTargetRunning,
    hasFirstFrame,
    streamStats.w,
    streamStats.h,
    streamStats.sessionKey,
    stageForceNative1To1,
    qualityPreset,
    handleFitOscillationSample,
  ]);

  const isDesktopOverflowing = Boolean(desktopStageMetrics?.isOverflowing);
  const handPanActive = Boolean(
    !isMobile &&
      isDesktopTarget &&
      !relativeMouseLocked &&
      (handToolActive || (spacePanHeld && isDesktopOverflowing))
  );

  useEffect(() => {
    if (!handPanActive && handDragRef.current.active) {
      handDragRef.current.active = false;
      setHandDragging(false);
    }
  }, [handPanActive]);

  const handleStageScaleModeChange = (
    mode: StageScaleMode,
    opts?: { transient?: boolean }
  ) => {
    if (fitWindowResolution && mode !== "adaptive") {
      handleChangeFitWindowResolution(false);
    }
    if (isMobile) {
      setMobileNative1To1Forced(false);
      if (onApplyMobileViewportPan) {
        onApplyMobileViewportPan({ zoom: 1, panX: 0, panY: 0 }, true);
      } else {
        onResetViewport?.();
      }
    }
    onChangeStageScaleMode?.(mode, opts);
  };

  const yuv444StatusBadge = preferYuv444
    ? liveYuv444
      ? t("stage.yuv444ActiveBadge")
      : t("stage.yuv444FallbackBadge")
    : null;

  const showMinimapOverlay = Boolean(
    !isMobile &&
      isDesktopTarget &&
      desktopStageMetrics?.isOverflowing &&
      minimapEnabled &&
      hasFirstFrame &&
      activeTarget?.status !== "stopped" &&
      activeTarget?.status !== "failed"
  );

  useEffect(() => {
    onMinimapVisibilityChange?.(showMinimapOverlay);
  }, [showMinimapOverlay, onMinimapVisibilityChange]);

  // Expose active host displays (Display 1 / Display 2 / virtual displays) for quick switching
  const switchableTargets: Array<{ host: ConnectedHostView; target: RemoteTargetSummary }> =
    activeHost ? activeHost.targets.map((tg) => ({ host: activeHost, target: tg })) : [];
  const individualTargets: RemoteTargetSummary[] = activeHost
    ? activeHost.targets.filter((tg) => !isAllDisplaysTarget(tg))
    : [];
  const switchIndividualDisplayByStep = (step: number, showToast = false) => {
    if (!activeHost || !activeTarget || individualTargets.length <= 1) return;
    const curIdx = individualTargets.findIndex((tg) => tg.id === activeTarget.id);
    const nextIdx =
      curIdx < 0
        ? step >= 0
          ? 0
          : individualTargets.length - 1
        : (curIdx + step + individualTargets.length) % individualTargets.length;
    const nextTg = individualTargets[nextIdx];
    if (!nextTg) return;
    onSelectTarget(activeHost, nextTg);
    if (showToast) {
      const msg = t("stage.edgeDisplaySwitchedToast", {
        name: formatDisplayShortName(t, nextTg),
        cur: nextIdx + 1,
        total: individualTargets.length,
      });
      if (onShowStageHudToast) {
        onShowStageHudToast(msg, 1400);
      } else {
        onShowToast?.(msg);
      }
    }
  };

  const desktopLockedPointerActive = Boolean(!isMobile && isDesktopTarget && relativeMouseLocked);
  const shouldForwardLockedMainEvent = (target: EventTarget | null) =>
    desktopLockedPointerActive && !stageWrapRef?.current?.contains(target as Node);

  return (
    <main
      className={`kr-stage-main${!isMobile ? " kr-desktop-pro-stage" : ""}${
        isLandscapeStage ? " kr-landscape-mode" : ""
      }${
        cssRotDeg === 90
          ? " kr-css-rotated-90"
          : cssRotDeg === -90
          ? " kr-css-rotated-neg-90"
          : cssRotDeg === 180
          ? " kr-css-rotated-180"
          : ""
      }`}
      style={{
        flex: 1,
        minWidth: 0,
        minHeight: 0,
        background: !isMobile && activeHost && activeTarget ? "#000000" : "var(--bg-stage-grad)",
        display: "flex",
        flexDirection: "column",
        position: "relative",
        cursor:
          desktopLockedPointerActive || pluginStageCursor?.hideNativeCursor
            ? "none"
            : undefined,
      }}
      onPointerDown={(e) => {
        if (shouldForwardLockedMainEvent(e.target)) {
          onCanvasPointer("down", e);
        }
        if (pluginGestureBindings.length > 0 && stageBoxRef?.current) {
          const lp = pluginGestureBindings.find((g) => g.trigger === "mouse_long_press");
          if (lp) {
            const btnMatch =
              (lp.button === "right" && e.button === 2) ||
              (lp.button === "middle" && e.button === 1) ||
              ((!lp.button || lp.button === "left") && e.button === 0);
            if (btnMatch) {
              const rect = stageBoxRef.current.getBoundingClientRect();
              const rx = e.clientX - rect.left;
              const ry = e.clientY - rect.top;
              cancelPluginLongPress();
              pluginLpStartRef.current = { x: rx, y: ry, button: e.button, ts: Date.now() };
              const holdMs = lp.holdMs;
              const tick = () => {
                const start = pluginLpStartRef.current;
                if (!start) return;
                const progress = Math.min(1, (Date.now() - start.ts) / holdMs);
                publishStageLongPressProgress({ x: start.x, y: start.y, progress });
                if (progress < 1) {
                  pluginLpRafRef.current = window.requestAnimationFrame(tick);
                }
              };
              pluginLpRafRef.current = window.requestAnimationFrame(tick);
              pluginLpTimerRef.current = window.setTimeout(() => {
                const start = pluginLpStartRef.current;
                cancelPluginLongPress();
                if (start) {
                  executePluginGestureBinding(lp, start.x, start.y);
                }
              }, holdMs);
            }
          }
        }
      }}
      onPointerMove={(e) => {
        if (shouldForwardLockedMainEvent(e.target)) {
          onCanvasPointer("move", e);
        }
        if ((pluginStageCursor || pluginLpStartRef.current) && stageBoxRef?.current) {
          const nowMs = performance.now();
          let cached = stageBoxRectCacheRef.current;
          if (!cached || nowMs - cached.ts > 250) {
            cached = { rect: stageBoxRef.current.getBoundingClientRect(), ts: nowMs };
            stageBoxRectCacheRef.current = cached;
          }
          const rect = cached.rect;
          const rx = e.clientX - rect.left;
          const ry = e.clientY - rect.top;
          if (pluginStageCursor) {
            publishStagePointerPosition({ x: rx, y: ry });
          }
          if (pluginLpStartRef.current) {
            const lp = pluginGestureBindings.find((g) => g.trigger === "mouse_long_press");
            if (
              lp &&
              !isWithinMoveTolerance(
                rx - pluginLpStartRef.current.x,
                ry - pluginLpStartRef.current.y,
                lp.moveTolerancePx
              )
            ) {
              cancelPluginLongPress();
            }
          }
        }
      }}
      onPointerUp={(e) => {
        cancelPluginLongPress();
        if (shouldForwardLockedMainEvent(e.target)) {
          onCanvasPointer("up", e);
        }
      }}
      onTouchStart={(e) => {
        if (pluginGestureBindings.length === 0) return;
        if (e.touches.length === 2 || e.touches.length === 3) {
          const t0 = e.touches[0];
          pluginTouchStartRef.current = {
            x: t0.clientX,
            y: t0.clientY,
            fingers: e.touches.length,
            ts: Date.now(),
          };
        }
      }}
      onTouchEnd={(e) => {
        const start = pluginTouchStartRef.current;
        if (!start || pluginGestureBindings.length === 0) return;
        if (e.touches.length > 0) return;
        pluginTouchStartRef.current = null;
        const ct = e.changedTouches[0];
        if (!ct) return;
        const dx = ct.clientX - start.x;
        const dy = ct.clientY - start.y;
        const elapsed = Date.now() - start.ts;
        let matchedTrigger: string | null = null;
        if (start.fingers === 2 && elapsed < 320 && isWithinMoveTolerance(dx, dy, 24)) {
          matchedTrigger = "two_finger_tap";
        } else if (start.fingers === 3 && elapsed < 320 && isWithinMoveTolerance(dx, dy, 24)) {
          matchedTrigger = "three_finger_tap";
        } else if (start.fingers === 3) {
          matchedTrigger = detectMultiTouchSwipe(dx, dy, 3);
        }
        if (matchedTrigger) {
          const hit = pluginGestureBindings.find((g) => g.trigger === matchedTrigger);
          if (hit) executePluginGestureBinding(hit, ct.clientX, ct.clientY);
        }
      }}
      onPointerCancel={(e) => {
        cancelPluginLongPress();
        if (shouldForwardLockedMainEvent(e.target)) {
          onCanvasPointer("up", e);
        }
      }}
      onMouseDown={(e) => {
        if (e.button === 2 || e.button === 3) {
          e.preventDefault();
        }
        if (
          e.button === 1 &&
          (desktopLockedPointerActive || stageWrapRef?.current?.contains(e.target as Node)) &&
          !(e.target as HTMLElement | null)?.closest("input, textarea, select")
        ) {
          e.preventDefault();
        }
      }}
      onAuxClick={(e) => {
        if (e.button === 1 || e.button === 2 || e.button === 3 || desktopLockedPointerActive) {
          e.preventDefault();
        }
      }}
      onWheel={(e) => {
        if (shouldForwardLockedMainEvent(e.target)) {
          onCanvasWheel?.(e);
        }
      }}
      onContextMenu={(e) => {
        e.preventDefault();
      }}
      onDragEnter={(e) => {
        if (!activeHost?.connected || !onStageDragOverChange) return;
        const hasFiles = Array.from(e.dataTransfer?.types ?? []).includes("Files");
        if (!hasFiles) return;
        e.preventDefault();
        html5DragDepthRef.current += 1;
        onStageDragOverChange(true);
      }}
      onDragOver={(e) => {
        if (!activeHost?.connected) return;
        const hasFiles = Array.from(e.dataTransfer?.types ?? []).includes("Files");
        if (!hasFiles) return;
        e.preventDefault();
        if (e.dataTransfer) {
          e.dataTransfer.dropEffect = "copy";
        }
        onStageDragOverChange?.(true);
      }}
      onDragLeave={(e) => {
        if (!onStageDragOverChange) return;
        const hasFiles = Array.from(e.dataTransfer?.types ?? []).includes("Files");
        if (!hasFiles) return;
        html5DragDepthRef.current = Math.max(0, html5DragDepthRef.current - 1);
        if (html5DragDepthRef.current === 0) {
          onStageDragOverChange(false);
        }
      }}
      onDrop={(e) => {
        html5DragDepthRef.current = 0;
        onStageDragOverChange?.(false);
        if (!activeHost?.connected || !onStageHtml5Drop) return;
        const dropped = Array.from(e.dataTransfer?.files ?? []);
        if (dropped.length === 0) return;
        e.preventDefault();
        e.stopPropagation();
        onStageHtml5Drop(dropped);
      }}
    >
      {/* KuKu Pro Clean Integrated Desktop Tab Bar & Control Center */}
      {!isMobile && activeTarget != null && (
        <DesktopStageBar
          t={t}
          account={account}
          singleWindowMode={singleWindowMode}
          separateStageWindow={separateStageWindow}
          mainWindowVisible={mainWindowVisible}
          hosts={hosts}
          stageWindowLabel={stageWindowLabel}
          stageHostTabs={stageHostTabs}
          stageHostActiveIndex={stageHostActiveIndex}
          isDedicatedSlotWindow={isDedicatedSlotWindow}
          stageMergeHover={stageMergeHover}
          onSelectHostTab={onSelectHostTab}
          onCloseHostTab={onCloseHostTab}
          onReorderHostTab={onReorderHostTab}
          onDetachHostTab={onDetachHostTab}
          onProbeStageTabDrag={onProbeStageTabDrag}
          onCompleteStageTabDrop={onCompleteStageTabDrop}
          onCancelStageTabDrag={onCancelStageTabDrag}
          onMergeWindowIntoCurrent={onMergeWindowIntoCurrent}
          onMergeAllWindowsIntoCurrent={onMergeAllWindowsIntoCurrent}
          onOpenDisplayInTab={onOpenDisplayInTab}
          onOpenAllDisplaysInTabs={onOpenAllDisplaysInTabs}
          isFullscreen={isFullscreen}
          onToggleFullscreen={toggleFullscreen}
          isOneToOneFullscreen={isOneToOneFullscreen}
          onToggleOneToOneFullscreen={handleToggleOneToOneFullscreen}
          activeHost={activeHost}
          activeTarget={activeTarget}
          isDesktopTarget={isDesktopTarget}
          isMacTarget={isMacTarget}
          isTargetRunning={isTargetRunning}
          switchableTargets={switchableTargets}
          onSelectTarget={onSelectTarget}
          onRefreshHosts={onRefreshHosts}
          onShowToast={onShowToast}
          onShowStageHudToast={onShowStageHudToast}
          onCloseTab={() => {
            onDisconnectSession?.();
          }}
          onBackToDevices={onBackToDevices}
          streamStats={streamStats}
          hasFirstFrame={hasFirstFrame}
          streamStale={streamStale}
          sessionTrafficBytes={sessionTrafficBytes}
          liveRttMs={liveRttMs}
          udpFastActive={udpFastActive}
          activeCodecLabel={activeCodecLabel}
          liveSpeedKbps={liveSpeedKbps}
          autoEquilibriumTier={autoEquilibriumTier}
          pipelineDiag={pipelineDiag}
          showHudStats={showHudStats}
          onToggleShowHudStats={handleToggleShowHudStats}
          qualityPreset={qualityPreset}
          targetFps={targetFps}
          fpsAuto={fpsAuto}
          customBitrateMbps={customBitrateMbps}
          preferYuv444={preferYuv444}
          liveYuv444={liveYuv444}
          onTogglePreferYuv444={onTogglePreferYuv444}
          hybridGfxEnabled={hybridGfxEnabled}
          liveHybridGfxActive={liveHybridGfxActive}
          hybridPipelineMode={hybridPipelineMode}
          hybridSharpCoveragePct={hybridSharpCoveragePct}
          hybridTileKbps={hybridTileKbps}
          hybridTileDecodeMs={hybridTileDecodeMs}
          onToggleHybridGfx={onToggleHybridGfx}
          dataSaver={dataSaver}
          onToggleDataSaver={onToggleDataSaver}
          preferredCodec={preferredCodec}
          supportedCodecs={supportedCodecs}
          onChangePreferredCodec={onChangePreferredCodec}
          videoDecoderMode={videoDecoderMode}
          onChangeVideoDecoderMode={onChangeVideoDecoderMode}
          onChangeQualityPreset={onChangeQualityPreset}
          onChangeTargetFps={onChangeTargetFps}
          onApplyStreamQuality={onApplyStreamQuality}
          desktopCursorMode={desktopCursorMode}
          onChangeDesktopCursorMode={onChangeDesktopCursorMode}
          relativeMouseLocked={relativeMouseLocked}
          onToggleRelativeMouse={onToggleRelativeMouse}
          pointerSpeed={pointerSpeed}
          onChangePointerSpeed={onChangePointerSpeed}
          desktopRelativeSpeed={desktopRelativeSpeed}
          onChangeDesktopRelativeSpeed={onChangeDesktopRelativeSpeed}
          stageScaleMode={stageViewportState.scaleMode}
          customPhysicalScale={stageViewportState.customPhysicalScale}
          effectivePhysicalScale={desktopStageMetrics?.effectivePhysicalScale ?? 1.0}
          isStageOverflowing={Boolean(desktopStageMetrics?.isOverflowing)}
          onChangeStageScaleMode={handleStageScaleModeChange}
          onChangeCustomPhysicalScale={(s) => {
            if (fitWindowResolution) {
              handleChangeFitWindowResolution(false);
            }
            onChangeCustomPhysicalScale?.(s);
          }}
          handToolActive={handToolActive}
          spacePanHeld={spacePanHeld && isDesktopOverflowing}
          onToggleHandTool={onToggleHandTool}
          minimapEnabled={minimapEnabled}
          onToggleMinimap={onToggleMinimap}
          toolbarForceRevealed={toolbarForceRevealed}
          viewOnlyMode={viewOnlyMode}
          onToggleViewOnlyMode={onToggleViewOnlyMode}
          smartMacWinMap={smartMacWinMap}
          macWinKeymapMode={macWinKeymapMode}
          onToggleSmartMacWinMap={onToggleSmartMacWinMap}
          winToMacModifierMap={winToMacModifierMap}
          onToggleWinToMacModifierMap={onToggleWinToMacModifierMap}
          captureSystemShortcuts={captureSystemShortcuts}
          onToggleCaptureSystemShortcuts={onToggleCaptureSystemShortcuts}
          trackpadGesturePassthrough={trackpadGesturePassthrough}
          onToggleTrackpadGesturePassthrough={onToggleTrackpadGesturePassthrough}
          cssRotated90={cssRotated90}
          onToggleRotateScreen={onToggleRotateScreen}
          viewport={viewport}
          onResetViewport={onResetViewport}
          gamepadConnected={gamepadConnected}
          activeKeymap={activeKeymap}
          presets={presets}
          onToggleKeymapMaster={onToggleKeymapMaster}
          touchKeymapEnabled={touchKeymapStore.enabled}
          onToggleTouchKeymap={() =>
            updateTouchKeymapStore((prev) => ({ ...prev, enabled: !prev.enabled }))
          }
          onOpenTouchKeymapEditor={() => {
            setTouchKeymapEditingPlan(activeTouchKeymapPlan);
            setTouchKeymapEditorOpen(true);
          }}
          onOpenTouchKeymapPlans={() => setTouchKeymapDrawerOpen(true)}
          stickyModifiers={stickyModifiers}
          onToggleStickyModifier={onToggleStickyModifier}
          onTapVirtualHidKey={(u) => onTapVirtualHidKey?.(u)}
          onSendKeyCombo={onSendKeyCombo}
          onSendNav={onSendNav}
          onStopTarget={onStopTarget}
          quickTextInput={quickTextInput}
          setQuickTextInput={setQuickTextInput}
          onSendText={onSendText}
          autoClipboard={autoClipboard}
          onToggleAutoClipboard={onToggleAutoClipboard}
          onPushClipboard={onPushClipboard}
          onPullClipboard={onPullClipboard}
          onOpenFileTransfer={onOpenFileTransfer}
          onOpenPortMapping={onOpenPortMapping}
          portMappingActiveCount={portMappingActiveCount}
          remoteAudioEnabled={remoteAudioEnabled}
          onToggleRemoteAudio={onToggleRemoteAudio}
          micUplinkActive={micUplinkActive}
          micUplinkSupported={micUplinkSupported}
          micUplinkMode={micUplinkMode}
          onToggleMicUplink={onToggleMicUplink}
          onMicUplinkPttChange={onMicUplinkPttChange}
          onChangeMicUplinkMode={onChangeMicUplinkMode}
          hostMuted={hostMuted}
          onToggleHostMuted={onToggleHostMuted}
          blackoutEnabled={blackoutEnabled}
          onToggleBlackout={onToggleBlackout}
          lockHostOnExit={lockHostOnExit}
          onToggleLockHostOnExit={onToggleLockHostOnExit}
          autoUnlockEnabled={autoUnlockEnabled}
          autoUnlockPassword={autoUnlockPassword}
          onChangeAutoUnlock={onChangeAutoUnlock}
          onTriggerAutoUnlockNow={onTriggerAutoUnlockNow}
          fitWindowResolution={fitWindowResolution}
          onChangeFitWindowResolution={handleChangeFitWindowResolution}
          hiDpiOverride={activeHiDpiOverride}
          onChangeHiDpiOverride={handleChangeHiDpiOverride}
          onSyncAppliedDisplayState={handleSyncAppliedDisplayState}
          onDisplayResolutionApplied={onDisplayResolutionApplied}
          savedDisplayResPolicy={activeSavedResPolicy}
          displayModesRefreshNonce={displayModesRefreshNonce}
          onRequestDisplayResolution={handleRequestDisplayResolution}
          onClearDisplayResolutionPolicy={handleClearDisplayResolutionPolicy}
          hostCursorHidden={hostCursorHidden}
          onToggleHostCursorHidden={onToggleHostCursorHidden}
          onTrackVirtualDisplay={onTrackVirtualDisplay}
          onUntrackVirtualDisplay={onUntrackVirtualDisplay}
          onDisconnectSession={onDisconnectSession}
          onReconnectWithRouteMode={onReconnectWithRouteMode}
          endpointCandidates={endpointCandidates}
          endpointDefaultPort={endpointDefaultPort}
          onReconnectWithEndpoint={onReconnectWithEndpoint}
          onAddCustomEndpoint={onAddCustomEndpoint}
          handoffHold={handoffHold}
          remoteHostUpdateStatus={remoteHostUpdateStatus}
          onUpdateRemoteHostUpdateStatus={onUpdateRemoteHostUpdateStatus}
        />
      )}

      {activeHost && activeTarget ? (
        (() => {
          const frameW = Math.max(1, streamStats.w || activeTarget.resolution[0] || 1920);
          const frameH = Math.max(1, streamStats.h || activeTarget.resolution[1] || 1080);
          const isStopped = activeTarget.status === "stopped" || activeTarget.status === "failed";
          const isStarting = activeTarget.status === "starting";
          const isHandoffHolding = Boolean(handoffHold);
          const isAutoReconnecting = Boolean(
            !isHandoffHolding &&
              reconnectStatus &&
              (reconnectStatus.active || reconnectStatus.exhausted)
          );
          const showPreFrameCard =
            (isStopped || !hasFirstFrame) && !isAutoReconnecting && !isHandoffHolding;
          const desktopCanvasCursor = handPanActive
            ? handDragging
              ? "grabbing"
              : "grab"
            : viewOnlyMode && !isMobile
            ? "default"
            : desktopLockedPointerActive || relativeMouseLocked
            ? "none"
            : !hostCursorHidden && remoteCursorCss === "none"
            ? "none"
            : remoteCursorCss && remoteCursorCss !== "none"
            ? remoteCursorCss
            : "default";
          const desktopRemoteCursorActive =
            isDesktopTarget &&
            !isMobile &&
            !viewOnlyMode &&
            !handPanActive &&
            !desktopLockedPointerActive &&
            !relativeMouseLocked;

          return (
            <>
              <div
                style={{
                  display: "flex",
                  flex: 1,
                  minWidth: 0,
                  minHeight: 0,
                  overflow: "hidden",
                  position: "relative",
                }}
              >
              {/* Full-Screen Viewport Surface: acts as a full-bleed trackpad & pinch-zoom area on mobile */}
              <div
                ref={stageWrapRef}
                className="kr-stage-viewport-wrap"
                data-desktop-cursor-mode={desktopRemoteCursorActive ? "remote" : "local"}
                onDragStart={(e) => {
                  e.preventDefault();
                }}
                style={{
                  position: "relative",
                  alignItems:
                    useLandscapeOverlayIme &&
                    activeFitBox &&
                    displayFrameSize.height > 0 &&
                    activeFitBox.height > displayFrameSize.height + 2
                      ? "flex-start"
                      : undefined,
                  cursor:
                    isDesktopTarget && !isMobile
                      ? desktopCanvasCursor
                      : handPanActive
                      ? handDragging
                        ? "grabbing"
                        : "grab"
                      : desktopLockedPointerActive
                      ? "none"
                      : undefined,
                  paddingBottom:
                    !useLandscapeOverlayIme && effectiveObstaclePx > 0 && !isCssRotated
                      ? `${effectiveObstaclePx}px`
                      : mobileKeyboardOpen && isCssRotated && effectiveObstaclePx > keyboardInsetPx
                      ? `${effectiveObstaclePx - keyboardInsetPx}px`
                      : undefined,
                  paddingLeft:
                    keyboardInsetPx > 0 && cssRotDeg === -90 ? `${keyboardInsetPx}px` : undefined,
                  paddingRight:
                    keyboardInsetPx > 0 && cssRotDeg === 90 ? `${keyboardInsetPx}px` : undefined,
                  transition: useLandscapeOverlayIme
                    ? undefined
                    : "padding 0.18s cubic-bezier(0.22, 1, 0.36, 1)",
                }}
                onPointerDown={(e) => {
                  const targetEl = e.target as HTMLElement | null;
                  if (
                    !desktopLockedPointerActive &&
                    targetEl?.closest("button, input, textarea, select, .kr-kuku-floating-ctl")
                  ) {
                    return;
                  }
                  if (e.button === 2 || e.button === 3) {
                    e.preventDefault();
                  }
                  if (desktopLockedPointerActive && e.pointerType !== "touch") {
                    e.preventDefault();
                  }
                  if (
                    isMobile &&
                    hasFirstFrame &&
                    firstFrameAtRef.current > 0 &&
                    Date.now() - firstFrameAtRef.current >= 1500 &&
                    !signalPopupOpen &&
                    !lagPopupOpen
                  ) {
                    if (stagePrefs.stageTopBarMode === "auto" && !mobileTopHudCollapsed) {
                      setMobileTopHudCollapsed(true);
                    } else if (
                      stagePrefs.stageTopBarMode === "auto_hide" &&
                      mobileTopHudTempExpanded
                    ) {
                      setMobileTopHudTempExpanded(false);
                    }
                  }
                  if (typeof document !== "undefined" && document.activeElement instanceof HTMLElement) {
                    const activeEl = document.activeElement;
                    const activeTag = activeEl.tagName.toLowerCase();
                    if (
                      activeTag !== "body" &&
                      activeTag !== "html" &&
                      activeTag !== "input" &&
                      activeTag !== "textarea" &&
                      activeTag !== "select" &&
                      !activeEl.isContentEditable
                    ) {
                      activeEl.blur();
                    }
                  }
                  if (handPanActive && desktopStageMetrics) {
                    e.preventDefault();
                    capturePointerSafe(e.currentTarget, e.pointerId);
                    handDragRef.current = {
                      active: true,
                      pointerId: e.pointerId,
                      startClientX: e.clientX,
                      startClientY: e.clientY,
                      startPanX: desktopStageMetrics.panOffset.x,
                      startPanY: desktopStageMetrics.panOffset.y,
                    };
                    setHandDragging(true);
                    return;
                  }
                  onCanvasPointer("down", e);
                }}
                onPointerMove={(e) => {
                  const targetEl = e.target as HTMLElement | null;
                  if (handDragRef.current.active && e.pointerId === handDragRef.current.pointerId) {
                    if (desktopStageMetrics && onChangeStagePanOffset) {
                      const rawDx = e.clientX - handDragRef.current.startClientX;
                      const rawDy = e.clientY - handDragRef.current.startClientY;
                      const { dx, dy } = rotateDeltaForStage(rawDx, rawDy, cssRotDeg);
                      const clamped = clampStagePanOffset(
                        {
                          x: handDragRef.current.startPanX + dx,
                          y: handDragRef.current.startPanY + dy,
                        },
                        desktopStageMetrics.renderedCssWidth,
                        desktopStageMetrics.renderedCssHeight,
                        desktopStageMetrics.displayWidth,
                        desktopStageMetrics.displayHeight
                      );
                      onChangeStagePanOffset(clamped.panOffset);
                    }
                    return;
                  }
                  if (handPanActive) return;
                  if (!desktopLockedPointerActive && targetEl?.closest(".kr-kuku-floating-ctl")) {
                    return;
                  }
                  onCanvasPointer("move", e);
                }}
                onPointerUp={(e) => {
                  if (handDragRef.current.active && e.pointerId === handDragRef.current.pointerId) {
                    handDragRef.current.active = false;
                    setHandDragging(false);
                    return;
                  }
                  if (handPanActive) return;
                  const targetEl = e.target as HTMLElement | null;
                  if (!desktopLockedPointerActive && targetEl?.closest(".kr-kuku-floating-ctl")) {
                    return;
                  }
                  onCanvasPointer("up", e);
                }}
                onPointerCancel={(e) => {
                  if (handDragRef.current.active) {
                    handDragRef.current.active = false;
                    setHandDragging(false);
                    return;
                  }
                  if (handPanActive) return;
                  onCanvasPointer("up", e);
                }}
                onLostPointerCapture={(e) => {
                  if (
                    (!isDesktopTarget || e.pointerType === "touch") &&
                    e.target === e.currentTarget
                  ) {
                    onCanvasPointer("up", e);
                  }
                }}
                onMouseDown={(e) => {
                  if (e.button === 2 || e.button === 3) {
                    e.preventDefault();
                  }
                  if (
                    e.button === 1 &&
                    !(e.target as HTMLElement | null)?.closest("input, textarea, select")
                  ) {
                    e.preventDefault();
                  }
                }}
                onAuxClick={(e) => {
                  if (e.button === 1 || e.button === 2 || e.button === 3 || desktopLockedPointerActive) {
                    e.preventDefault();
                  }
                }}
                onWheel={(e) => {
                  const targetEl = e.target as HTMLElement | null;
                  if (!desktopLockedPointerActive && targetEl?.closest(".kr-kuku-floating-ctl")) {
                    return;
                  }
                  onCanvasWheel?.(e);
                }}
                onContextMenu={(e) => {
                  e.preventDefault();
                }}
              >
                {/* Mobile Minimal Translucent Top HUD: Row 1 = Back Pill ONLY; Row 2 (shifted down) = Signal Button + Conditional Lag Warning Button + Anti-Mistouch Collapse */}
                {isMobile && (() => {
                  const isTopHudLockedHidden =
                    stagePrefs.stageTopBarMode === "locked_hidden" && !toolbarForceRevealed;
                  if (isTopHudLockedHidden) {
                    return null;
                  }
                  const effRtt = liveRttMs > 0 ? Math.round(liveRttMs) : activeHost.rtt_ms || 0;
                  const isNetworkLagging = Boolean(
                    activeHost.connected &&
                      hasFirstFrame &&
                      (streamStale ||
                        effRtt >= 180 ||
                        (autoEquilibriumTier >= 3 && pipelineDiag?.sessionState === "degraded") ||
                        pipelineDiag?.sessionState === "degraded")
                  );
                  const stabilizedSignal = stabilizeSignalBars({
                    state: signalBarsStabilityRef.current,
                    input: {
                      connected: activeHost.connected,
                      streamStale,
                      effRttMs: effRtt,
                      autoEquilibriumTier,
                      sessionState: pipelineDiag?.sessionState,
                    },
                    nowMs: typeof performance !== "undefined" ? performance.now() : Date.now(),
                    sessionKey: activeHost.host_id,
                  });
                  signalBarsStabilityRef.current = stabilizedSignal.nextState;
                  const signalBars = stabilizedSignal.bars;
                  const signalColor =
                    signalBars === 1 ? "#ef4444" : signalBars === 2 ? "#f59e0b" : "#22c55e";
                  const isTopHudCollapsed =
                    !toolbarForceRevealed &&
                    (mobileTopHudCollapsed ||
                      (stagePrefs.stageTopBarMode === "auto_hide" && !mobileTopHudTempExpanded));
                  if (isTopHudCollapsed) {
                    const effectiveRailRatio =
                      mobileTopHudDragRatio ?? stagePrefs.mobileTopHudRailRatio;
                    return (
                      <Button variant="ghost" size="sm"
                        type="button"
                        className="kr-kuku-top-hud-reveal-tab kr-kuku-floating-ctl"
                        aria-label={t("kuku.expandTopHudAria")}
                        title={t("kuku.expandTopHudAria")}
                        style={{ top: `${Math.round(effectiveRailRatio * 1000) / 10}%` }}
                        onPointerDown={(e) => {
                          e.stopPropagation();
                          capturePointerSafe(e.currentTarget, e.pointerId);
                          mobileTopHudDragRef.current = {
                            active: true,
                            moved: false,
                            pointerId: e.pointerId,
                            startX: e.clientX,
                            startY: e.clientY,
                            startRatio: effectiveRailRatio,
                          };
                        }}
                        onPointerMove={(e) => {
                          e.stopPropagation();
                          const g = mobileTopHudDragRef.current;
                          if (!g.active || g.pointerId !== e.pointerId) return;
                          const wrapEl = stageWrapRef?.current;
                          const wrapRect = wrapEl?.getBoundingClientRect();
                          const wrapW = Math.max(
                            220,
                            wrapRect?.width ||
                              wrapEl?.clientHeight ||
                              (typeof window !== "undefined" ? window.innerWidth : 390)
                          );
                          const wrapH = Math.max(
                            220,
                            wrapEl?.clientHeight ||
                              wrapRect?.height ||
                              (typeof window !== "undefined" ? window.innerHeight : 640)
                          );
                          const deltaPx =
                            cssRotDeg === 90
                              ? -(e.clientX - g.startX)
                              : cssRotDeg === -90
                              ? e.clientX - g.startX
                              : e.clientY - g.startY;
                          if (!g.moved && Math.abs(deltaPx) > 5) {
                            g.moved = true;
                          }
                          if (!g.moved) return;
                          const deltaRatio =
                            cssRotDeg === 90
                              ? -(e.clientX - g.startX) / wrapW
                              : cssRotDeg === -90
                              ? (e.clientX - g.startX) / wrapW
                              : (e.clientY - g.startY) / wrapH;
                          const nextRatio = clampNormalizedRatio(
                            g.startRatio + deltaRatio,
                            0.12,
                            0.86,
                            0.26
                          );
                          setMobileTopHudDragRatio(nextRatio);
                        }}
                        onPointerUp={(e) => {
                          e.stopPropagation();
                          const g = mobileTopHudDragRef.current;
                          if (!g.active || g.pointerId !== e.pointerId) return;
                          g.active = false;
                          if (g.moved) {
                            const finalRatio =
                              mobileTopHudDragRatio ?? stagePrefs.mobileTopHudRailRatio;
                            setMobileTopHudDragRatio(null);
                            const saved = saveStageShortcutPreferences({
                              mobileTopHudRailRatio: finalRatio,
                            });
                            setStagePrefs(saved);
                          } else {
                            setMobileTopHudCollapsed(false);
                            if (stagePrefs.stageTopBarMode === "auto_hide") {
                              setMobileTopHudTempExpanded(true);
                            }
                          }
                        }}
                        onPointerCancel={(e) => {
                          e.stopPropagation();
                          mobileTopHudDragRef.current.active = false;
                          setMobileTopHudDragRatio(null);
                        }}
                      >
                        <span
                          style={{
                            width: 6,
                            height: 6,
                            borderRadius: 999,
                            background: signalColor,
                            boxShadow: `0 0 6px ${signalColor}`,
                          }}
                        />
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
                          <polyline points="9 18 15 12 9 6" />
                        </svg>
                      </Button>
                    );
                  }
                  const speedBytesKB = liveSpeedKbps / 8;
                  const liveSpeedText =
                    speedBytesKB < 0.5
                      ? t("kuku.netIdleZeroSpeed")
                      : speedBytesKB >= 1024
                      ? `${(speedBytesKB / 1024).toFixed(2)} MB/s`
                      : `${Math.max(1, Math.round(speedBytesKB))} KB/s`;
                  const compactSpeedText =
                    speedBytesKB >= 1024
                      ? `${(speedBytesKB / 1024).toFixed(1)} MB/s`
                      : `${Math.max(1, Math.round(speedBytesKB))} KB/s`;
                  const transportText = formatStageConnectionMode(t, activeHost, udpFastActive);
                  const transportBadge = resolveStageTransportBadge(t, activeHost, udpFastActive);
                  const cleanLanAddr = isHostOnLan(activeHost)
                    ? formatCleanPeerAddr(activeHost.addr)
                    : "";
                  const cleanP2pAddr = isHostDirectWanP2p(activeHost)
                    ? formatCleanPeerAddr(activeHost.addr)
                    : "";

                  return (
                    <div {...panelNavigation} className="kr-kuku-top-hud" style={{ alignItems: "flex-start" }}>
                      <div
                        className="kr-kuku-top-hud-group"
                        style={{
                          display: "flex",
                          flexDirection: "row",
                          flexWrap: "wrap",
                          alignItems: "center",
                          gap: 6,
                          position: "relative",
                          minWidth: 0,
                        }}
                      >
                        {/* Dedicated Back / Collapse Pill (respects ABI v1.4 hud.policy topBarLeftAction) */}
                        <Button variant="ghost" size="sm"
                          type="button"
                          className="kr-kuku-hud-pill kr-kuku-floating-ctl"
                          style={{ flexShrink: 0 }}
                          onClick={() => {
                            if (pluginHudPolicy.topBarLeftAction === "collapse") {
                              setMobileTopHudCollapsed((v) => !v);
                              setMobileTopHudTempExpanded(false);
                            } else {
                              onBackToDevices();
                            }
                          }}
                        >
                          <span style={{ fontSize: 13, lineHeight: 1 }}>‹</span>
                          <span
                            style={{
                              maxWidth: isLandscapeStage ? 126 : 96,
                              overflow: "hidden",
                              textOverflow: "ellipsis",
                              whiteSpace: "nowrap",
                            }}
                          >
                            {activeHost.host_name}
                          </span>
                          {showHudStats && (
                            <>
                              <span
                                style={{
                                  width: 5,
                                  height: 5,
                                  borderRadius: 999,
                                  background: signalColor,
                                }}
                              />
                              <span
                                style={{
                                  color: "#fafafa",
                                  fontVariantNumeric: "tabular-nums",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {streamStats.fps}fps
                                {speedBytesKB >= 0.5 ? ` · ${compactSpeedText}` : ""}
                                {effRtt > 0 ? ` · ${effRtt}ms` : ""}
                              </span>
                            </>
                          )}
                        </Button>

                        {/* Compact HUD Controls: Signal Button (click -> RTT & FPS) + Rotate + Lag Button + Anti-Mistouch Collapse */}
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          <Button variant="ghost" size="sm"
                            type="button"
                            aria-label={t("desk.stageSignal")}
                            title={transportBadge.tooltip}
                            className="kr-kuku-floating-ctl"
                            onClick={() => {
                              setLagPopupOpen(false);
                              setSignalPopupOpen((v) => !v);
                            }}
                            style={{
                              pointerEvents: "auto",
                              height: 28,
                              padding: "0 8px",
                              borderRadius: 7,
                              border: signalPopupOpen
                                ? "1px solid rgba(103, 232, 249, 0.55)"
                                : "1px solid rgba(255, 255, 255, 0.14)",
                              background: "rgba(24, 26, 34, 0.84)",
                              backdropFilter: "blur(10px)",
                              WebkitBackdropFilter: "blur(10px)",
                              display: "inline-flex",
                              alignItems: "center",
                              justifyContent: "center",
                              gap: 6,
                              cursor: "pointer",
                              flexShrink: 0,
                            }}
                          >
                            <span
                              style={{
                                display: "inline-flex",
                                alignItems: "flex-end",
                                gap: 2,
                                height: 14,
                              }}
                            >
                              <span
                                style={{
                                  width: 3,
                                  height: 6,
                                  borderRadius: 1.5,
                                  background: signalBars >= 1 ? signalColor : "rgba(255,255,255,0.22)",
                                }}
                              />
                              <span
                                style={{
                                  width: 3,
                                  height: 10,
                                  borderRadius: 1.5,
                                  background: signalBars >= 2 ? signalColor : "rgba(255,255,255,0.22)",
                                }}
                              />
                              <span
                                style={{
                                  width: 3,
                                  height: 14,
                                  borderRadius: 1.5,
                                  background: signalBars >= 3 ? signalColor : "rgba(255,255,255,0.22)",
                                }}
                              />
                            </span>
                            <span className={`kr-pro-transport-chip on-dark ${transportBadge.tone}`}>
                              {transportBadge.label}
                            </span>
                          </Button>

                          {onToggleRotateScreen && (
                            <Button variant="ghost" size="sm"
                              type="button"
                              title={t("kuku.rotateScreen")}
                              aria-label={t("kuku.rotateScreen")}
                              className="kr-kuku-floating-ctl"
                              onClick={onToggleRotateScreen}
                              style={{
                                pointerEvents: "auto",
                                width: 28,
                                height: 28,
                                padding: 0,
                                borderRadius: 7,
                                border: "1px solid rgba(255, 255, 255, 0.14)",
                                background: "rgba(24, 26, 34, 0.88)",
                                color: "rgba(244, 244, 245, 0.92)",
                                display: "inline-flex",
                                alignItems: "center",
                                justifyContent: "center",
                                cursor: "pointer",
                                flexShrink: 0,
                              }}
                            >
                              <svg
                                width="15"
                                height="15"
                                viewBox="0 0 24 24"
                                fill="none"
                                stroke="currentColor"
                                strokeWidth="1.9"
                                strokeLinecap="round"
                                strokeLinejoin="round"
                                aria-hidden="true"
                              >
                                <rect x="6" y="4" width="10" height="16" rx="2" />
                                <path d="M19 8.5a4.5 4.5 0 0 1 .5 6.5L17.5 17" />
                                <polyline points="17.5 13.8 17.5 17 20.7 17" />
                              </svg>
                            </Button>
                          )}

                          {isNetworkLagging && (
                            <Button variant="ghost" size="sm"
                              type="button"
                              aria-label={t("desk.stageLag")}
                              className="kr-kuku-floating-ctl"
                              onClick={() => {
                                setSignalPopupOpen(false);
                                setLagPopupOpen((v) => !v);
                              }}
                              style={{
                                pointerEvents: "auto",
                                width: 28,
                                height: 28,
                                padding: 0,
                                borderRadius: 999,
                                border: "1.5px solid rgba(255, 255, 255, 0.28)",
                                background: "#9a3412",
                                boxShadow: "0 4px 12px rgba(234, 88, 12, 0.42)",
                                display: "inline-flex",
                                alignItems: "center",
                                justifyContent: "center",
                                position: "relative",
                                cursor: "pointer",
                                flexShrink: 0,
                              }}
                            >
                              <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="#ffffff" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                                <circle cx="12" cy="12" r="9" />
                                <line x1="3.6" y1="9" x2="20.4" y2="9" />
                                <line x1="3.6" y1="15" x2="20.4" y2="15" />
                                <path d="M11.5 3a15 15 0 0 0 0 18" />
                                <path d="M12.5 3a15 15 0 0 1 0 18" />
                              </svg>
                              <span
                                style={{
                                  position: "absolute",
                                  right: -3,
                                  bottom: -3,
                                  width: 13,
                                  height: 13,
                                  borderRadius: 999,
                                  background: "#ea580c",
                                  border: "1.5px solid #ffffff",
                                  color: "#ffffff",
                                  fontSize: 9,
                                  fontWeight: 800,
                                  lineHeight: "10px",
                                  display: "inline-flex",
                                  alignItems: "center",
                                  justifyContent: "center",
                                }}
                              >
                                !
                              </span>
                            </Button>
                          )}

                          {individualTargets.length > 1 && (() => {
                            const curIndividualIdx = individualTargets.findIndex(
                              (tg) => tg.id === activeTarget.id
                            );
                            const isAllActive = isAllDisplaysTarget(activeTarget);
                            return (
                              <Button variant="ghost" size="sm"
                                type="button"
                                className="kr-kuku-hud-pill kr-kuku-floating-ctl"
                                style={{
                                  whiteSpace: "nowrap",
                                  flexShrink: 0,
                                  gap: 5,
                                  borderColor: "rgba(56, 189, 248, 0.45)",
                                  background: "rgba(15, 23, 42, 0.84)",
                                }}
                                onClick={() => {
                                  const nextTg =
                                    individualTargets[
                                      (curIndividualIdx >= 0 ? curIndividualIdx + 1 : 0) %
                                        individualTargets.length
                                    ];
                                  if (nextTg) {
                                    onSelectTarget(activeHost, nextTg);
                                  }
                                }}
                              >
                                <span style={{ color: "#fafafa", fontWeight: 700 }}>
                                  {isAllActive
                                    ? t("stage.allDisplaysTab")
                                    : t("stage.quickMonitorPill", {
                                        cur: curIndividualIdx >= 0 ? curIndividualIdx + 1 : 1,
                                        total: individualTargets.length,
                                      })}
                                </span>
                                <span style={{ opacity: 0.85 }}>⟳</span>
                              </Button>
                            );
                          })()}

                          {viewOnlyMode && onToggleViewOnlyMode && (
                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-kuku-hud-pill kr-kuku-floating-ctl"
                              style={{
                                borderColor: "rgba(129, 140, 248, 0.55)",
                                background: "rgba(30, 27, 75, 0.86)",
                                whiteSpace: "nowrap",
                                flexShrink: 0,
                                gap: 8,
                              }}
                              onClick={onToggleViewOnlyMode}
                            >
                              <span style={{ whiteSpace: "nowrap" }}>{t("proHome.viewModeBarLabel")}</span>
                              <span style={{ color: "#fafafa", whiteSpace: "nowrap" }}>
                                {t("proHome.viewModeResumeCtrl")}
                              </span>
                            </Button>
                          )}

                          {(() => {
                            const isTopHudPinned = stagePrefs.stageTopBarMode === "pinned";
                            const pinAria = isTopHudPinned
                              ? t("stage.unpinTopHudAria")
                              : t("stage.pinTopHudAria");
                            return (
                              <Button variant="ghost" size="sm"
                                type="button"
                                title={pinAria}
                                aria-label={pinAria}
                                aria-pressed={isTopHudPinned}
                                className="kr-kuku-floating-ctl"
                                onClick={() => {
                                  const nextMode: StageTopBarMode = isTopHudPinned
                                    ? "auto"
                                    : "pinned";
                                  const saved = saveStageShortcutPreferences({
                                    stageTopBarMode: nextMode,
                                  });
                                  setStagePrefs(saved);
                                  if (nextMode === "pinned") {
                                    setMobileTopHudCollapsed(false);
                                    setMobileTopHudTempExpanded(false);
                                  }
                                }}
                                style={{
                                  pointerEvents: "auto",
                                  width: 28,
                                  height: 28,
                                  padding: 0,
                                  borderRadius: 7,
                                  border: isTopHudPinned
                                    ? "1px solid rgba(56, 189, 248, 0.55)"
                                    : "1px solid rgba(255, 255, 255, 0.14)",
                                  background: isTopHudPinned
                                    ? "rgba(14, 116, 144, 0.48)"
                                    : "rgba(24, 26, 34, 0.84)",
                                  color: isTopHudPinned
                                    ? "#e0f2fe"
                                    : "rgba(244, 244, 245, 0.88)",
                                  display: "inline-flex",
                                  alignItems: "center",
                                  justifyContent: "center",
                                  cursor: "pointer",
                                  flexShrink: 0,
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
                                  strokeLinejoin="round"
                                  aria-hidden="true"
                                  style={isTopHudPinned ? undefined : { transform: "rotate(38deg)" }}
                                >
                                  <line x1="12" y1="17" x2="12" y2="22" />
                                  <path d="M5 17h14v-1.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V6h1a2 2 0 0 0 0-4H8a2 2 0 0 0 0 4h1v4.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24Z" />
                                </svg>
                              </Button>
                            );
                          })()}

                          <Button variant="ghost" size="sm"
                            type="button"
                            title={t("kuku.collapseTopHudAria")}
                            aria-label={t("kuku.collapseTopHudAria")}
                            className="kr-kuku-floating-ctl"
                            onClick={() => {
                              setSignalPopupOpen(false);
                              setLagPopupOpen(false);
                              setMobileTopHudTempExpanded(false);
                              setMobileTopHudCollapsed(true);
                            }}
                            style={{
                              pointerEvents: "auto",
                              width: 28,
                              height: 28,
                              padding: 0,
                              borderRadius: 7,
                              border: "1px solid rgba(255, 255, 255, 0.14)",
                              background: "rgba(24, 26, 34, 0.84)",
                              color: "rgba(244, 244, 245, 0.88)",
                              display: "inline-flex",
                              alignItems: "center",
                              justifyContent: "center",
                              cursor: "pointer",
                              flexShrink: 0,
                            }}
                          >
                            <svg
                              width="14"
                              height="14"
                              viewBox="0 0 24 24"
                              fill="none"
                              stroke="currentColor"
                              strokeWidth="2.1"
                              strokeLinecap="round"
                              strokeLinejoin="round"
                              aria-hidden="true"
                            >
                              <polyline points="11 17 6 12 11 7" />
                              <polyline points="18 17 13 12 18 7" />
                            </svg>
                          </Button>
                        </div>

                        {/* Popover A: Signal Button Details (Live Latency RTT + FPS + Speed + Codec + Encryption + Copy All) */}
                        {signalPopupOpen && (
                          <div
                            className="kr-kuku-floating-ctl kr-stage-signal-popup"
                            onPointerDown={(e) => e.stopPropagation()}
                            onWheel={(e) => e.stopPropagation()}
                            onTouchMove={(e) => e.stopPropagation()}
                            style={{
                              pointerEvents: "auto",
                              position: "absolute",
                              top: "calc(100% + 8px)",
                              left: 0,
                              width: "min(308px, calc(100vw - 24px))",
                              maxWidth: "calc(100vw - 24px)",
                              maxHeight: isCssRotated90
                                ? "calc(100vw - 96px)"
                                : "calc(100dvh - 108px - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px))",
                              boxSizing: "border-box",
                              overflowY: "auto",
                              overflowX: "hidden",
                              overscrollBehavior: "contain",
                              touchAction: "pan-y",
                              WebkitOverflowScrolling: "touch",
                              scrollbarWidth: "thin",
                              padding: "13px 15px 11px",
                              borderRadius: 14,
                              background: "rgba(22, 24, 34, 0.96)",
                              backdropFilter:
                                typeof document !== "undefined" &&
                                document.documentElement?.dataset?.iosLegacyBackdrop === "1"
                                  ? "none"
                                  : "blur(16px)",
                              WebkitBackdropFilter:
                                typeof document !== "undefined" &&
                                document.documentElement?.dataset?.iosLegacyBackdrop === "1"
                                  ? "none"
                                  : "blur(16px)",
                              border: "1px solid rgba(255, 255, 255, 0.14)",
                              boxShadow: "0 16px 38px rgba(0, 0, 0, 0.62)",
                              color: "#f4f4f5",
                              zIndex: 32,
                            }}
                          >
                            <div
                              style={{
                                display: "flex",
                                flexDirection: "column",
                                gap: 7,
                              }}
                            >
                            <div
                              style={{
                                display: "flex",
                                flexWrap: "wrap",
                                alignItems: "center",
                                justifyContent: "space-between",
                                columnGap: 8,
                                rowGap: 6,
                                minWidth: 0,
                              }}
                            >
                              <span
                                style={{
                                  fontSize: 13,
                                  fontWeight: 700,
                                  display: "inline-flex",
                                  alignItems: "center",
                                  gap: 6,
                                  whiteSpace: "nowrap",
                                  flexShrink: 0,
                                }}
                              >
                                <span style={{ width: 8, height: 8, borderRadius: 999, background: signalColor, flexShrink: 0 }} />
                                {t("proHome.telemTitle")}
                              </span>
                              <span
                                style={{
                                  display: "inline-flex",
                                  flexWrap: "wrap",
                                  alignItems: "center",
                                  justifyContent: "flex-end",
                                  gap: 6,
                                  minWidth: 0,
                                  maxWidth: "100%",
                                  marginLeft: "auto",
                                }}
                              >
                                <span
                                  className={`kr-pro-transport-chip on-dark ${transportBadge.tone}`}
                                  style={{
                                    height: "auto",
                                    minHeight: 18,
                                    padding: "2px 6px",
                                    lineHeight: 1.35,
                                    whiteSpace: "normal",
                                    overflowWrap: "anywhere",
                                    maxWidth: "100%",
                                    flexShrink: 1,
                                  }}
                                >
                                  {transportBadge.label}
                                </span>
                                <span
                                  style={{
                                    fontSize: 11.5,
                                    color: "rgba(161, 161, 170, 0.9)",
                                    fontVariantNumeric: "tabular-nums",
                                    whiteSpace: "nowrap",
                                    flexShrink: 0,
                                  }}
                                >
                                  {frameW}×{frameH}
                                </span>
                              </span>
                            </div>
                            <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 7, fontVariantNumeric: "tabular-nums" }}>
                              <div style={{ padding: "6px 8px", borderRadius: 9, background: "rgba(255,255,255,0.06)" }}>
                                <div style={{ fontSize: 10.5, color: "rgba(161, 161, 170, 0.9)" }}>
                                  {t("kuku.signalLatencyLabel")}
                                </div>
                                <div style={{ fontSize: 14, fontWeight: 700, color: signalColor, marginTop: 2 }}>
                                  {effRtt > 0 ? `${effRtt} ms` : "< 1 ms"}
                                </div>
                              </div>
                              <div style={{ padding: "6px 8px", borderRadius: 9, background: "rgba(255,255,255,0.06)" }}>
                                <div style={{ fontSize: 10.5, color: "rgba(161, 161, 170, 0.9)" }}>
                                  {t("kuku.signalFpsLabel")}
                                </div>
                                <div style={{ fontSize: 14, fontWeight: 700, color: "#fafafa", marginTop: 2 }}>
                                  {streamStats.fps > 0 ? `${streamStats.fps} FPS` : "0 FPS"}
                                </div>
                              </div>
                            </div>
                            <div style={{ fontSize: 11.5, color: "rgba(212, 212, 216, 0.9)", display: "flex", flexWrap: "wrap", alignItems: "baseline", justifyContent: "space-between", columnGap: 10, rowGap: 2, minWidth: 0, fontVariantNumeric: "tabular-nums" }}>
                              <span style={{ whiteSpace: "nowrap", flexShrink: 0 }}>{t("kuku.signalSpeedLabel")}</span>
                              <strong style={{ marginLeft: "auto", textAlign: "right", minWidth: 0, maxWidth: "100%", overflowWrap: "anywhere" }}>{liveSpeedText}</strong>
                            </div>
                            <div style={{ fontSize: 11, color: "rgba(161, 161, 170, 0.92)", display: "flex", flexWrap: "wrap", alignItems: "baseline", justifyContent: "space-between", columnGap: 10, rowGap: 2, minWidth: 0 }}>
                              <span style={{ whiteSpace: "nowrap", flexShrink: 0 }}>{t("proHome.telemCodec")}</span>
                              <span style={{ marginLeft: "auto", textAlign: "right", minWidth: 0, maxWidth: "100%", overflowWrap: "anywhere" }}>
                                {activeCodecLabel}
                                {yuv444StatusBadge ? ` · ${yuv444StatusBadge}` : ""}
                              </span>
                            </div>
                            <div style={{ fontSize: 11, color: "rgba(161, 161, 170, 0.92)", display: "flex", flexWrap: "wrap", alignItems: "baseline", justifyContent: "space-between", columnGap: 10, rowGap: 2, minWidth: 0 }}>
                              <span style={{ whiteSpace: "nowrap", flexShrink: 0 }}>{t("proHome.telemEncryption")}</span>
                              <span style={{ marginLeft: "auto", textAlign: "right", minWidth: 0, maxWidth: "100%", overflowWrap: "anywhere" }}>{formatHostEncryptionDetail(t, activeHost)}</span>
                            </div>
                            <div style={{ fontSize: 11, color: "rgba(161, 161, 170, 0.92)", display: "flex", flexWrap: "wrap", alignItems: "baseline", justifyContent: "space-between", columnGap: 10, rowGap: 2, minWidth: 0 }}>
                              <span style={{ whiteSpace: "nowrap", flexShrink: 0 }}>{t("kuku.signalChannelLabel")}</span>
                              <span style={{ marginLeft: "auto", textAlign: "right", minWidth: 0, maxWidth: "100%", overflowWrap: "anywhere" }}>{transportText}</span>
                            </div>
                            {cleanLanAddr && (
                              <div style={{ fontSize: 11, color: "rgba(161, 161, 170, 0.92)", display: "flex", flexWrap: "wrap", alignItems: "baseline", justifyContent: "space-between", columnGap: 10, rowGap: 2, minWidth: 0, fontVariantNumeric: "tabular-nums" }}>
                                <span style={{ whiteSpace: "nowrap", flexShrink: 0 }}>{t("proHome.telemLanAddr")}</span>
                                <span style={{ marginLeft: "auto", textAlign: "right", minWidth: 0, maxWidth: "100%", overflowWrap: "anywhere" }}>{cleanLanAddr}</span>
                              </div>
                            )}
                            {cleanP2pAddr && (
                              <div style={{ fontSize: 11, color: "rgba(161, 161, 170, 0.92)", display: "flex", flexWrap: "wrap", alignItems: "baseline", justifyContent: "space-between", columnGap: 10, rowGap: 2, minWidth: 0, fontVariantNumeric: "tabular-nums" }}>
                                <span style={{ whiteSpace: "nowrap", flexShrink: 0 }}>{t("proHome.telemP2pAddr")}</span>
                                <span style={{ marginLeft: "auto", textAlign: "right", minWidth: 0, maxWidth: "100%", overflowWrap: "anywhere" }}>{cleanP2pAddr}</span>
                              </div>
                            )}
                            {activeHost?.host_id && (
                              <div
                                style={{
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 5,
                                  paddingTop: 5,
                                  marginTop: 2,
                                  borderTop: "1px solid rgba(255, 255, 255, 0.08)",
                                }}
                              >
                                <div style={{ fontSize: 10.5, color: "rgba(161, 161, 170, 0.92)" }}>
                                  {t("bento.routeModeLabel")}
                                </div>
                                <div
                                  role="group"
                                  aria-label={t("bento.routeModeLabel")}
                                  style={{
                                    display: "grid",
                                    gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
                                    gap: 4,
                                    padding: 3,
                                    borderRadius: 9,
                                    background: "rgba(255, 255, 255, 0.06)",
                                    border: "1px solid rgba(255, 255, 255, 0.08)",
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
                                      <button
                                        key={opt.mode}
                                        type="button"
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
                                        style={{
                                          height: 26,
                                          padding: "0 4px",
                                          borderRadius: 6,
                                          border: active
                                            ? "1px solid rgba(103, 232, 249, 0.45)"
                                            : "1px solid transparent",
                                          background: active
                                            ? "rgba(56, 189, 248, 0.2)"
                                            : "transparent",
                                          color: active ? "#f0f9ff" : "rgba(212, 212, 216, 0.85)",
                                          fontSize: 10.5,
                                          fontWeight: active ? 700 : 500,
                                          cursor: "pointer",
                                          whiteSpace: "nowrap",
                                          overflow: "hidden",
                                          textOverflow: "ellipsis",
                                        }}
                                      >
                                        {opt.label}
                                      </button>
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
                                      marginTop: 4,
                                    }}
                                  >
                                    <span style={{ fontSize: 10.5, color: "rgba(161, 161, 170, 0.92)" }}>
                                      {t("endpointSwitch.label")}
                                    </span>
                                    <EndpointSwitchPopover
                                      t={t}
                                      candidates={endpointCandidates}
                                      defaultPort={endpointDefaultPort}
                                      selectedAddr={preferredEndpoint}
                                      isForceRelay={deviceRouteMode === "force_relay"}
                                      variant="dark-hud"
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
                                        setSignalPopupOpen(false);
                                      }}
                                    />
                                  </div>
                                )}
                              </div>
                            )}
                            <div style={{ display: "flex", justifyContent: "space-between", gap: 8, marginTop: 4 }}>
                              <Button variant="ghost" size="sm"
                                type="button"
                                onClick={() => {
                                  const txt = [
                                    `${t("proHome.telemTitle")} — ${activeHost.host_name} (${frameW}×${frameH})`,
                                    `${t("kuku.signalLatencyLabel")}: ${effRtt}ms | ${t("kuku.signalFpsLabel")}: ${streamStats.fps} FPS`,
                                    `${t("proHome.telemCodec")}: ${activeCodecLabel}${
                                      yuv444StatusBadge ? ` (${yuv444StatusBadge})` : ""
                                    } | ${t("kuku.signalSpeedLabel")}: ${liveSpeedText}`,
                                    `${t("proHome.telemEncryption")}: ${formatHostEncryptionDetail(t, activeHost)}`,
                                    `${t("kuku.signalChannelLabel")}: ${transportText}`,
                                    ...(cleanLanAddr ? [`${t("proHome.telemLanAddr")}: ${cleanLanAddr}`] : []),
                                    ...(cleanP2pAddr ? [`${t("proHome.telemP2pAddr")}: ${cleanP2pAddr}`] : []),
                                  ].join("\n");
                                  void navigator.clipboard?.writeText(txt).catch(() => {});
                                  onShowToast?.(t("proHome.telemCopiedToast"));
                                  setSignalPopupOpen(false);
                                }}
                                style={{
                                  height: 30,
                                  padding: "0 12px",
                                  borderRadius: 999,
                                  border: "1px solid rgba(255,255,255,0.16)",
                                  background: "rgba(255, 255, 255, 0.08)",
                                  color: "#e4e4e7",
                                  fontSize: 11.5,
                                  fontWeight: 600,
                                  cursor: "pointer",
                                }}
                              >
                                {t("proHome.telemCopyAll")}
                              </Button>
                              <Button variant="ghost" size="sm"
                                type="button"
                                onClick={() => setSignalPopupOpen(false)}
                                style={{
                                  height: 30,
                                  padding: "0 18px",
                                  borderRadius: 999,
                                  border: "none",
                                  background: "var(--accent-btn-grad)",
                                  color: "#ffffff",
                                  fontSize: 12,
                                  fontWeight: 600,
                                  cursor: "pointer",
                                }}
                              >
                                {t("kuku.gotItBtn")}
                              </Button>
                            </div>
                            </div>
                          </div>
                        )}

                        {/* Popover B: Network Lag Button Notice (Only when lagging & clicked) */}
                        {lagPopupOpen && isNetworkLagging && (
                          <div
                            className="kr-kuku-floating-ctl"
                            onPointerDown={(e) => e.stopPropagation()}
                            onWheel={(e) => e.stopPropagation()}
                            onTouchMove={(e) => e.stopPropagation()}
                            style={{
                              pointerEvents: "auto",
                              position: "absolute",
                              top: "calc(100% + 8px)",
                              left: 0,
                              width: 268,
                              maxWidth: "calc(100vw - 40px)",
                              maxHeight: isCssRotated90
                                ? "calc(100vw - 96px)"
                                : "calc(100dvh - 108px - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px))",
                              boxSizing: "border-box",
                              overflowY: "auto",
                              overflowX: "hidden",
                              overscrollBehavior: "contain",
                              touchAction: "pan-y",
                              WebkitOverflowScrolling: "touch",
                              scrollbarWidth: "thin",
                              padding: "14px 16px 12px",
                              borderRadius: 14,
                              background: "rgba(34, 36, 46, 0.95)",
                              backdropFilter: "blur(16px)",
                              WebkitBackdropFilter: "blur(16px)",
                              border: "1px solid rgba(255, 255, 255, 0.12)",
                              boxShadow: "0 16px 38px rgba(0, 0, 0, 0.62)",
                              color: "#f4f4f5",
                              zIndex: 32,
                            }}
                          >
                            <div
                              style={{
                                display: "flex",
                                flexDirection: "column",
                                gap: 10,
                              }}
                            >
                            <div style={{ fontSize: 13.5, fontWeight: 500, lineHeight: 1.52 }}>
                              {t("kuku.netHighLatencyTip")}
                            </div>
                            <div style={{ display: "flex", justifyContent: "flex-end" }}>
                              <Button variant="ghost" size="sm"
                                type="button"
                                onClick={() => setLagPopupOpen(false)}
                                style={{
                                  height: 32,
                                  padding: "0 24px",
                                  borderRadius: 999,
                                  border: "none",
                                  background: "rgba(255, 255, 255, 0.16)",
                                  color: "#ffffff",
                                  fontSize: 13,
                                  fontWeight: 600,
                                  cursor: "pointer",
                                }}
                              >
                                {t("kuku.gotItBtn")}
                              </Button>
                            </div>
                            </div>
                          </div>
                        )}
                      </div>

                      <div style={{ display: "flex", alignItems: "center", gap: 6, flexShrink: 0 }}>
                        {isDesktopTarget &&
                          (viewport.zoom > 1.02 ||
                            (!isMobileKeyboardOccluding &&
                              (Math.abs(viewport.panX) > 0.02 ||
                                Math.abs(viewport.panY) > 0.02))) &&
                          onResetViewport && (
                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-kuku-hud-pill kr-kuku-floating-ctl"
                              style={{ whiteSpace: "nowrap", flexShrink: 0 }}
                              onClick={onResetViewport}
                            >
                              <span>{Math.round(viewport.zoom * 100)}%</span>
                              <span style={{ color: "#fafafa" }}>↺</span>
                            </Button>
                          )}
                      </div>
                    </div>
                  );
                })()}

                {/* Landscape Left-Edge Hold Trigger Pills (Right-Click Mode / Shift / Cmd or Ctrl) */}
                {isMobile &&
                  isDesktopTarget &&
                  hasFirstFrame &&
                  !isStopped &&
                  !viewOnlyMode &&
                  isLandscapeStage &&
                  edgeShortcutsVisible &&
                  onRightClickModeHold &&
                  onModifierHold && (
                    <LandscapeEdgeTriggers
                      key={JSON.stringify([activeHost.host_id, activeTarget.id, cssRotDeg, desktopTouchMode, streamReconnectNonce])}
                      t={t}
                      visible={true}
                      isMacTarget={isMacTarget}
                      rightClickModeHeld={rightClickModeHeld}
                      onRightClickModeHold={onRightClickModeHold}
                      onModifierHold={onModifierHold}
                    />
                  )}

                {/* UU-Style Mobile Side-Edge Vertical-Swipe Quick Display Switcher */}
                {isMobile && individualTargets.length > 1 && !mobileKeyboardOpen && (() => {
                  const curIndIdx = individualTargets.findIndex((tg) => tg.id === activeTarget.id);
                  const badgeCur = curIndIdx >= 0 ? String(curIndIdx + 1) : "·";
                  const badgeTotal = String(individualTargets.length);
                  const computeVerticalDelta = (
                    clientX: number,
                    clientY: number,
                    startX: number,
                    startY: number
                  ) =>
                    cssRotDeg === 90
                      ? -(clientX - startX)
                      : cssRotDeg === -90
                      ? clientX - startX
                      : clientY - startY;
                  return (
                    <Button
                      variant="ghost"
                      size="sm"
                      type="button"
                      className="kr-kuku-edge-display-switcher kr-kuku-floating-ctl"
                      aria-label={t("stage.edgeDisplaySwitchAria")}
                      title={t("stage.edgeDisplaySwitchAria")}
                      onPointerDown={(e) => {
                        e.stopPropagation();
                        capturePointerSafe(e.currentTarget, e.pointerId);
                        edgeDisplaySwipeRef.current = {
                          active: true,
                          pointerId: e.pointerId,
                          startX: e.clientX,
                          startY: e.clientY,
                          triggered: false,
                        };
                        setEdgeDisplayDragOffsetPx(0);
                      }}
                      onPointerMove={(e) => {
                        e.stopPropagation();
                        const g = edgeDisplaySwipeRef.current;
                        if (!g.active || g.pointerId !== e.pointerId || g.triggered) return;
                        const dy = computeVerticalDelta(e.clientX, e.clientY, g.startX, g.startY);
                        if (Math.abs(dy) >= 18) {
                          g.triggered = true;
                          setEdgeDisplayDragOffsetPx(0);
                          navigator.vibrate?.(10);
                          switchIndividualDisplayByStep(dy < 0 ? 1 : -1, true);
                          return;
                        }
                        setEdgeDisplayDragOffsetPx(Math.max(-14, Math.min(14, dy * 0.55)));
                      }}
                      onPointerUp={(e) => {
                        e.stopPropagation();
                        const g = edgeDisplaySwipeRef.current;
                        if (!g.active || g.pointerId !== e.pointerId) return;
                        g.active = false;
                        setEdgeDisplayDragOffsetPx(0);
                        if (g.triggered) return;
                        const dy = computeVerticalDelta(e.clientX, e.clientY, g.startX, g.startY);
                        const dist = Math.hypot(e.clientX - g.startX, e.clientY - g.startY);
                        if (Math.abs(dy) >= 14) {
                          navigator.vibrate?.(10);
                          switchIndividualDisplayByStep(dy < 0 ? 1 : -1, true);
                        } else if (dist <= 8) {
                          navigator.vibrate?.(8);
                          switchIndividualDisplayByStep(1, true);
                        }
                      }}
                      onPointerCancel={(e) => {
                        e.stopPropagation();
                        edgeDisplaySwipeRef.current.active = false;
                        setEdgeDisplayDragOffsetPx(0);
                      }}
                      onLostPointerCapture={(e) => {
                        e.stopPropagation();
                        edgeDisplaySwipeRef.current.active = false;
                        setEdgeDisplayDragOffsetPx(0);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "ArrowUp") {
                          e.preventDefault();
                          switchIndividualDisplayByStep(-1, true);
                        } else if (e.key === "ArrowDown" || e.key === "Enter" || e.key === " ") {
                          e.preventDefault();
                          switchIndividualDisplayByStep(1, true);
                        }
                      }}
                    >
                      <span
                        className="kr-kuku-edge-display-switcher-inner"
                        style={
                          edgeDisplayDragOffsetPx !== 0
                            ? { transform: `translateY(${edgeDisplayDragOffsetPx}px)` }
                            : undefined
                        }
                      >
                        <svg
                          width="10"
                          height="10"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2.4"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          aria-hidden="true"
                        >
                          <polyline points="18 15 12 9 6 15" />
                        </svg>
                        <span className="kr-kuku-edge-display-badge">
                          {badgeCur}/{badgeTotal}
                        </span>
                        <svg
                          width="10"
                          height="10"
                          viewBox="0 0 24 24"
                          fill="none"
                          stroke="currentColor"
                          strokeWidth="2.4"
                          strokeLinecap="round"
                          strokeLinejoin="round"
                          aria-hidden="true"
                        >
                          <polyline points="6 9 12 15 18 9" />
                        </svg>
                      </span>
                    </Button>
                  );
                })()}

                {/* Non-blocking warning if controlled Android phone has Accessibility touch disabled */}
                {activeTarget.capabilities.node_kind === "android_device" &&
                  activeTarget.capabilities.input.multitouch_slots === 0 &&
                  hasFirstFrame &&
                  !isStopped &&
                  !viewOnlyMode && (
                    <div
                      className="kr-kuku-floating-ctl"
                      onPointerDown={(e) => e.stopPropagation()}
                      style={{
                        position: "absolute",
                        top: isMobile ? 64 : 12,
                        left: "50%",
                        transform: "translateX(-50%)",
                        padding: "6px 13px",
                        borderRadius: 999,
                        background: "rgba(24, 18, 8, 0.88)",
                        border: "1px solid rgba(245, 158, 11, 0.55)",
                        color: "#fcd34d",
                        fontSize: 12,
                        fontWeight: 600,
                        zIndex: 22,
                        maxWidth: "calc(100% - 28px)",
                        textAlign: "center",
                        pointerEvents: "auto",
                        boxShadow: "0 8px 24px rgba(0, 0, 0, 0.42)",
                      }}
                    >
                      {t("stage.androidA11yMissingHint")}
                    </div>
                  )}

                {/* Non-blocking warning if controlled Mac has Accessibility input permission disabled */}
                {activeTarget.capabilities.node_kind === "mac_os_desktop" &&
                  activeTarget.capabilities.mcp?.supports_action_sequence === false &&
                  hasFirstFrame &&
                  !isStopped &&
                  !viewOnlyMode && (
                    <div
                      className="kr-kuku-floating-ctl"
                      onPointerDown={(e) => e.stopPropagation()}
                      style={{
                        position: "absolute",
                        top: isMobile ? 64 : 12,
                        left: "50%",
                        transform: "translateX(-50%)",
                        padding: "6px 13px",
                        borderRadius: 999,
                        background: "rgba(24, 18, 8, 0.88)",
                        border: "1px solid rgba(245, 158, 11, 0.55)",
                        color: "#fcd34d",
                        fontSize: 12,
                        fontWeight: 600,
                        zIndex: 22,
                        maxWidth: "calc(100% - 28px)",
                        textAlign: "center",
                        pointerEvents: "auto",
                        boxShadow: "0 8px 24px rgba(0, 0, 0, 0.42)",
                      }}
                    >
                      {t("stage.macosA11yMissingHint")}
                    </div>
                  )}

                <div
                  ref={stageBoxRef}
                  className="kr-stage-frame-box"
                  style={
                    desktopStageMetrics && displayFrameSize.width > 0
                      ? (() => {
                          if (!isMobile && isCssRotated) {
                            const cx =
                              cssRotDeg === 90
                                ? displayFrameSize.width -
                                  (desktopStageMetrics.renderedTop +
                                    desktopStageMetrics.renderedCssHeight / 2)
                                : cssRotDeg === -90
                                ? desktopStageMetrics.renderedTop +
                                  desktopStageMetrics.renderedCssHeight / 2
                                : displayFrameSize.width -
                                  (desktopStageMetrics.renderedLeft +
                                    desktopStageMetrics.renderedCssWidth / 2);
                            const cy =
                              cssRotDeg === 90
                                ? desktopStageMetrics.renderedLeft +
                                  desktopStageMetrics.renderedCssWidth / 2
                                : cssRotDeg === -90
                                ? displayFrameSize.height -
                                  (desktopStageMetrics.renderedLeft +
                                    desktopStageMetrics.renderedCssWidth / 2)
                                : displayFrameSize.height -
                                  (desktopStageMetrics.renderedTop +
                                    desktopStageMetrics.renderedCssHeight / 2);
                            const tx =
                              Math.round(
                                (cx - desktopStageMetrics.renderedCssWidth / 2) * liveDpr
                              ) / liveDpr;
                            const ty =
                              Math.round(
                                (cy - desktopStageMetrics.renderedCssHeight / 2) * liveDpr
                              ) / liveDpr;
                            return {
                              position: "absolute" as const,
                              left: 0,
                              top: 0,
                              flexShrink: 0,
                              width: `${desktopStageMetrics.renderedCssWidth}px`,
                              height: `${desktopStageMetrics.renderedCssHeight}px`,
                              transform: `translate3d(${tx}px, ${ty}px, 0) rotate(${cssRotDeg}deg)`,
                              transformOrigin: "center center",
                              background: hasFirstFrame && !isStopped ? "#000" : "var(--bg-surface)",
                            };
                          }
                          const snappedLeft =
                            Math.round(desktopStageMetrics.renderedLeft * liveDpr) / liveDpr;
                          const snappedTop =
                            Math.round(desktopStageMetrics.renderedTop * liveDpr) / liveDpr;
                          return {
                            position: "absolute" as const,
                            left: 0,
                            top: 0,
                            flexShrink: 0,
                            width: `${desktopStageMetrics.renderedCssWidth}px`,
                            height: `${desktopStageMetrics.renderedCssHeight}px`,
                            transform: `translate3d(${snappedLeft}px, ${snappedTop}px, 0)`,
                            background: hasFirstFrame && !isStopped ? "#000" : "var(--bg-surface)",
                          };
                        })()
                      : (() => {
                          if (activeFitBox) {
                            const allowMobileOverflow =
                              isMobile &&
                              isDesktopTarget &&
                              (stageViewportState.scaleMode === "cover" ||
                                stageViewportState.scaleMode === "actual_1_1");
                            return {
                              width: `${activeFitBox.width}px`,
                              height: `${activeFitBox.height}px`,
                              maxWidth:
                                (!isMobile && isCssRotated90) || allowMobileOverflow
                                  ? "none"
                                  : "100%",
                              maxHeight:
                                useLandscapeOverlayIme ||
                                (!isMobile && isCssRotated90) ||
                                allowMobileOverflow
                                  ? "none"
                                  : "100%",
                              flexShrink: 0,
                              overflow: isDesktopTarget ? ("visible" as const) : undefined,
                              transform:
                                !isMobile && isCssRotated ? `rotate(${cssRotDeg}deg)` : undefined,
                              transformOrigin:
                                !isMobile && isCssRotated ? "center center" : undefined,
                              background: hasFirstFrame && !isStopped ? "#000" : "var(--bg-surface)",
                              position: "relative" as const,
                            };
                          }
                          return {
                            width: "100%",
                            height: "100%",
                            maxWidth: "100%",
                            maxHeight: "100%",
                            flexShrink: 0,
                            overflow: isDesktopTarget ? ("visible" as const) : undefined,
                            background: hasFirstFrame && !isStopped ? "#000" : "var(--bg-surface)",
                            position: "relative" as const,
                          };
                        })()
                  }
                >
                  {(() => {
                    const liveVc = virtualCursorLiveRef?.current ?? virtualCursor;
                    const virtualCursorCssShape =
                      remoteCursorCss && remoteCursorCss !== "none" ? remoteCursorCss : "default";
                    const isPix = isPixelatedNow;
                    const isCrispWebkit =
                      isIosClient() && !isPix && effectivePhysScale > 1.05;
                    const stageZoomCss = computeLayoutBoxZoomStyle(
                      !useDesktopViewportEngine && isDesktopTarget ? liveVp : DEFAULT_VIEWPORT
                    );
                    return (
                      <div
                        ref={stageTransformDomRef}
                        style={stageZoomCss}
                      >
                        <canvas
                          key={canvasKey}
                          ref={canvasRef}
                          data-desktop-cursor-mode={desktopRemoteCursorActive ? "remote" : "local"}
                          data-fit-fill={
                            (useDesktopViewportEngine &&
                              (!fitWindowResolution ||
                                stageViewportState.scaleMode === "stretch" ||
                                stageViewportState.scaleMode === "cover")) ||
                            (isMobile &&
                              isDesktopTarget &&
                              (stageViewportState.scaleMode === "stretch" ||
                                stageViewportState.scaleMode === "cover"))
                              ? "1"
                              : "0"
                          }
                          data-pixelated={isPix ? "1" : "0"}
                          data-crisp-webkit={isCrispWebkit ? "1" : "0"}
                          style={{
                            width: "100%",
                            height: "100%",
                            display: "block",
                            objectFit:
                              (useDesktopViewportEngine &&
                                (!fitWindowResolution ||
                                  stageViewportState.scaleMode === "stretch" ||
                                  stageViewportState.scaleMode === "cover")) ||
                              (isMobile &&
                                isDesktopTarget &&
                                (stageViewportState.scaleMode === "stretch" ||
                                  stageViewportState.scaleMode === "cover"))
                                ? "fill"
                                : "contain",
                            imageRendering: isPix
                              ? "pixelated"
                              : isCrispWebkit
                              ? undefined
                              : "auto",
                            background: "transparent",
                            touchAction: "none",
                            cursor: pluginStageCursor?.hideNativeCursor
                              ? "none"
                              : isDesktopTarget
                              ? desktopCanvasCursor
                              : "default",
                            opacity: hasFirstFrame && !isStopped ? (isHandoffHolding ? 0.96 : 1) : 0,
                            transition: "opacity 0.18s ease",
                          }}
                        />
                        <PluginStageOverlay t={t} />
                        {isDesktopTarget &&
                          hasFirstFrame &&
                          !isStopped &&
                          liveVc?.visible &&
                          (remoteCursorCss !== "none" || hostCursorHidden) && (
                            <div
                              ref={virtualCursorDomRef}
                              style={{
                                position: "absolute",
                                left: `${liveVc.x * 100}%`,
                                top: `${liveVc.y * 100}%`,
                                pointerEvents: "none",
                                zIndex: 6,
                                transform: "scale(1)",
                                transformOrigin: "0 0",
                              }}
                            >
                              {liveVc.dragging && (
                                <div
                                  style={{
                                    position: "absolute",
                                    left: -9,
                                    top: -9,
                                    width: 18,
                                    height: 18,
                                    borderRadius: 999,
                                    border: "1.8px solid #38bdf8",
                                    background: "rgba(56, 189, 248, 0.24)",
                                  }}
                                />
                              )}
                              <VirtualCursorGraphic cssCursor={virtualCursorCssShape} />
                            </div>
                          )}
                      </div>
                    );
                  })()}

                  {showPreFrameCard && (() => {
                    const missingPermHint =
                      activeTarget.capabilities.mcp?.missing_permissions_hint?.trim() || "";
                    const missingCapturePerm =
                      Boolean(missingPermHint) ||
                      activeTarget.capabilities.mcp?.allow_screen_capture === false;
                    const showZeroFrameDiagHint = Boolean(
                      activeHost.connected &&
                        !hasFirstFrame &&
                        !isStopped &&
                        !isStarting &&
                        (zeroFrameSlowHint || missingCapturePerm)
                    );
                    return (
                    <div className="kr-stage-placeholder ku-stage-wait">
                      <Card className="ku-stage-status">
                        <div className="flex min-w-0 items-center gap-3">
                          {isStopped ? (
                            <OfflineScreenArt size={38} />
                          ) : activeTarget.capabilities.node_kind === "kuku_vm_instance" ? (
                            <KukuVmLogo size={38} />
                          ) : (
                            <KukuLogo size={38} />
                          )}
                          <div className="min-w-0 flex-1">
                            <div className="truncate text-base font-semibold" title={activeTarget.name}>{activeTarget.name}</div>
                            <div className="truncate text-xs text-muted-foreground" title={activeHost.host_name}>
                              {activeHost.host_name} · {frameW} × {frameH} · {activeTarget.refresh_rate} Hz
                            </div>
                          </div>
                        </div>
                        <div
                          className={`flex items-center gap-2 text-sm font-medium ${
                            streamStale || showZeroFrameDiagHint ? "text-amber-500" : ""
                          }`}
                          role="status"
                        >
                          {!isStopped && <Loader2 className="size-4 shrink-0 animate-spin" aria-hidden="true" />}
                          {isStopped
                            ? t("stage.stoppedOverlay")
                            : isStarting
                            ? t("stage.bootingOverlay", { name: activeTarget.name })
                            : !hasFirstFrame && (streamStale || showZeroFrameDiagHint)
                            ? t("stage.zeroFrameWaitingTitle")
                            : streamStale
                            ? t("stage.reconnecting")
                            : t("desk.stageProgress", { name: activeTarget.name })}
                        </div>
                        {!isStopped && !isStarting && !streamStale && !showZeroFrameDiagHint && !isMobile && (
                          <ol aria-label={t("desk.stageDetails")} className="grid gap-2 border-t border-border pt-3 text-xs text-muted-foreground">
                            <li><Check />{t("proHome.connStep1")}</li>
                            <li><Check />{t("proHome.connStep2")}</li>
                            <li>{activeHost.connected ? <Check /> : <Loader2 className="animate-spin" />}{t("proHome.connStep3")}</li>
                            <li className="text-foreground"><span className="size-3.5 text-center">•</span>{t("proHome.connStep4")}</li>
                          </ol>
                        )}
                        {showZeroFrameDiagHint && (
                          <div
                            role="status"
                            className="rounded-lg border border-amber-500/35 bg-amber-500/10 px-3 py-2 text-center text-xs leading-relaxed text-amber-700 dark:text-amber-200"
                          >
                            <div>
                              {t(
                                isDesktopTarget
                                  ? "stage.zeroFrameSlowDesktopHint"
                                  : "stage.zeroFrameSlowMobileHint"
                              )}
                            </div>
                            {missingPermHint && (
                              <div className="mt-1 text-[11.5px] opacity-90">
                                {t("stage.zeroFramePermDetail", { hint: missingPermHint })}
                              </div>
                            )}
                          </div>
                        )}
                        {isStopped && (
                          <div className="flex flex-wrap items-center justify-center gap-2">
                            {activeTarget.capabilities.android?.supports_vm_lifecycle && (
                              <Button variant="default" size="sm"
                                type="button"
                                className="kr-kuku-floating-ctl"
                                onClick={() => onStartTarget(activeHost.host_id, activeTarget.id)}
                              >
                                {t("stage.startNowBtn")}
                              </Button>
                            )}
                            {onOpenEndpointSwitchForHost && activeHost?.host_id && (
                              <Button
                                variant="outline"
                                size="sm"
                                type="button"
                                className="kr-kuku-floating-ctl"
                                onClick={() => onOpenEndpointSwitchForHost(activeHost.host_id)}
                              >
                                {t("endpointSwitch.switchRouteBtn")}
                              </Button>
                            )}
                            <Button
                              variant="outline"
                              size="sm"
                              type="button"
                              className="kr-kuku-floating-ctl"
                              onClick={() => (onDisconnectSession ?? onBackToDevices)()}
                            >
                              {onDisconnectSession
                                ? t("stage.disconnectAndBackBtn")
                                : t("stage.backToDevicesShort")}
                            </Button>
                          </div>
                        )}

                        {!isStopped && (streamStale || showZeroFrameDiagHint) && !isHandoffHolding && (
                          <div className="flex flex-wrap items-center justify-center gap-2">
                            {!isDesktopTarget && (
                              <Button variant="outline" size="sm"
                                type="button"
                                className="kr-kuku-floating-ctl"
                                onClick={() => onSendNav("wake")}
                              >
                                {t("stage.wakeScreenBtn")}
                              </Button>
                            )}
                            <Button variant="default" size="sm"
                              type="button"
                              className="kr-kuku-floating-ctl"
                              onClick={() => {
                                setZeroFrameSlowHint(false);
                                setStreamStale(false);
                                onReconnect();
                              }}
                            >
                              {t("stage.reconnectBtn")}
                            </Button>
                            {(zeroFrameSlowHint || showZeroFrameDiagHint) &&
                              onOpenEndpointSwitchForHost &&
                              activeHost?.host_id && (
                                <Button
                                  variant="outline"
                                  size="sm"
                                  type="button"
                                  className="kr-kuku-floating-ctl"
                                  onClick={() => onOpenEndpointSwitchForHost(activeHost.host_id)}
                                >
                                  {t("endpointSwitch.switchRouteBtn")}
                                </Button>
                              )}
                            {(zeroFrameSlowHint || showZeroFrameDiagHint || streamStale) && (
                              <Button
                                variant="outline"
                                size="sm"
                                type="button"
                                className="kr-kuku-floating-ctl"
                                onClick={() => (onDisconnectSession ?? onBackToDevices)()}
                              >
                                {onDisconnectSession
                                  ? t("stage.disconnectAndBackBtn")
                                  : t("stage.backToDevicesShort")}
                              </Button>
                            )}
                          </div>
                        )}
                      </Card>
                    </div>
                    );
                  })()}

                  {isHandoffHolding && handoffHold && (
                    <div
                      className="kr-kuku-floating-ctl"
                      style={{
                        position: "absolute",
                        top: isMobile ? 64 : 14,
                        left: "50%",
                        transform: "translateX(-50%)",
                        padding: "6px 14px",
                        borderRadius: 999,
                        background: "var(--card)",
                        backdropFilter: "blur(12px)",
                        WebkitBackdropFilter: "blur(12px)",
                        border: "1px solid var(--border)",
                        boxShadow: "0 8px 24px rgba(0, 0, 0, 0.42)",
                        color: "var(--foreground)",
                        fontSize: 12,
                        fontWeight: 600,
                        display: "flex",
                        alignItems: "center",
                        gap: 8,
                        zIndex: 24,
                        pointerEvents: "none",
                        maxWidth: "calc(100% - 28px)",
                        whiteSpace: "nowrap",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                    >
                      <Loader2 className="size-4 shrink-0 animate-spin" aria-hidden="true" />
                      <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>
                        {t("stage.hostHandoffHoldPill", {
                          version: handoffHold.newVersion.replace(/^v/i, ""),
                        })}
                      </span>
                    </div>
                  )}

                  {!isHandoffHolding && hostUiHotPill && (
                    <div
                      className="kr-kuku-floating-ctl"
                      style={{
                        position: "absolute",
                        top: isMobile ? 64 : 14,
                        left: "50%",
                        transform: "translateX(-50%)",
                        padding: "5px 13px",
                        borderRadius: 999,
                        background: hostUiHotPill.done
                          ? "rgba(16, 42, 28, 0.88)"
                          : "rgba(13, 18, 28, 0.84)",
                        backdropFilter: "blur(12px)",
                        WebkitBackdropFilter: "blur(12px)",
                        border: hostUiHotPill.done
                          ? "1px solid rgba(74, 222, 128, 0.45)"
                          : "1px solid rgba(56, 189, 248, 0.42)",
                        color: hostUiHotPill.done ? "#86efac" : "#bae6fd",
                        fontSize: 11.5,
                        fontWeight: 600,
                        zIndex: 23,
                        pointerEvents: "none",
                        maxWidth: "calc(100% - 28px)",
                        whiteSpace: "nowrap",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                    >
                      {hostUiHotPill.done
                        ? t("stage.hostUiHotDonePill", {
                            version: hostUiHotPill.version.replace(/^v/i, ""),
                          })
                        : t("stage.hostUiHotRunningPill", {
                            version: hostUiHotPill.version.replace(/^v/i, ""),
                          })}
                    </div>
                  )}

                  {!showPreFrameCard && streamStale && !isAutoReconnecting && !isHandoffHolding && (
                    <div
                      className="kr-kuku-floating-ctl"
                      style={{
                        position: "absolute",
                        top: 40,
                        left: "50%",
                        transform: "translateX(-50%)",
                        padding: "5px 12px",
                        borderRadius: 999,
                        background: "rgba(9, 13, 22, 0.78)",
                        backdropFilter: "blur(12px)",
                        border: "1px solid var(--border-strong)",
                        color: "#f59e0b",
                        fontSize: 11.5,
                        fontWeight: 600,
                        display: "flex",
                        alignItems: "center",
                        gap: 8,
                        zIndex: 18,
                        whiteSpace: "nowrap",
                      }}
                    >
                      <span>{t("stage.reconnecting")}</span>
                      <Button variant="outline" size="sm"
                        className="kr-btn"
                        style={{ height: 24, minHeight: 24, fontSize: 11, padding: "0 8px" }}
                        onClick={() => {
                          setStreamStale(false);
                          onReconnect();
                        }}
                      >
                        {t("stage.reconnectBtn")}
                      </Button>
                    </div>
                  )}

                  {isAutoReconnecting && reconnectStatus && (
                    <div
                      className="kr-kuku-floating-ctl"
                      onPointerDown={(e) => e.stopPropagation()}
                      style={{
                        position: "absolute",
                        inset: 0,
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "center",
                        zIndex: 28,
                        background: hasFirstFrame ? "rgba(0, 0, 0, 0.42)" : "rgba(0, 0, 0, 0.72)",
                      }}
                    >
                      <Card {...panelNavigation} className="ku-reconnect-panel" role="status">
                      {reconnectStatus.active ? (
                        <>
                          <Loader2 aria-hidden="true" className="size-6 animate-spin" />
                          <p className="text-sm font-medium tabular-nums">
                            {t("kuku.reconnectingAttempt", {
                              current: reconnectStatus.attempt,
                              max: reconnectStatus.maxAttempts,
                            })}
                          </p>
                        </>
                      ) : (
                        <>
                          <h2 className="text-base font-semibold">
                            {reconnectStatus.zeroFrameExhausted
                              ? t("kuku.reconnectZeroFrameExhaustedTitle")
                              : t("kuku.reconnectExhaustedTitle")}
                          </h2>
                          {reconnectStatus.zeroFrameExhausted && (
                            <p className="max-w-xs text-center text-xs leading-relaxed text-muted-foreground">
                              {t("kuku.reconnectZeroFrameExhaustedDesc", {
                                max: reconnectStatus.maxAttempts,
                              })}
                            </p>
                          )}
                          <div className="flex flex-wrap items-center justify-center gap-2">
                            <Button type="button" onClick={() => onRetryReconnectNow?.()}>
                              {t("kuku.reconnectRetryBtn")}
                            </Button>
                            {onOpenEndpointSwitchForHost && activeHost?.host_id && (
                              <Button
                                type="button"
                                variant="outline"
                                onClick={() => onOpenEndpointSwitchForHost(activeHost.host_id)}
                              >
                                {t("endpointSwitch.switchRouteBtn")}
                              </Button>
                            )}
                            <Button type="button" variant="outline" onClick={onBackToDevices}>
                              {t("kuku.reconnectExitBtn")}
                            </Button>
                          </div>
                        </>
                      )}
                    </Card>
                    </div>
                  )}

                  {activeKeymap && (
                    <div style={{ position: "absolute", inset: 0, pointerEvents: "none" }}>
                      {activeKeymap.bindings.map((b, idx) => {
                        const pos =
                          b.action.kind === "joystick"
                            ? { x: b.action.center_x_norm, y: b.action.center_y_norm, lbl: "WASD" }
                            : b.action.kind === "tap" ||
                              b.action.kind === "rapid_tap" ||
                              b.action.kind === "auto_click"
                            ? { x: b.action.x_norm, y: b.action.y_norm, lbl: b.trigger.replace("Key", "") }
                            : b.action.kind === "aimed_skill"
                            ? { x: b.action.origin_x_norm, y: b.action.origin_y_norm, lbl: b.trigger.replace("Key", "") }
                            : null;
                        if (!pos) return null;
                        return (
                          <div
                            key={`${b.trigger}-${idx}`}
                            style={{
                              position: "absolute",
                              left: `${pos.x * 100}%`,
                              top: `${pos.y * 100}%`,
                              transform: "translate(-50%, -50%)",
                              padding: "3px 7px",
                              borderRadius: 999,
                              background: "rgba(99, 102, 241, 0.32)",
                              border: "1px solid rgba(103, 232, 249, 0.72)",
                              color: "#eff6ff",
                              fontSize: 10.5,
                              fontWeight: 700,
                            }}
                          >
                            {pos.lbl}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </div>

                {/* Locked-Mouse 8% Edge Directional Glow Indicators */}
                {!isMobile &&
                  isDesktopTarget &&
                  (edgePushGlow.left > 0.02 ||
                    edgePushGlow.right > 0.02 ||
                    edgePushGlow.top > 0.02 ||
                    edgePushGlow.bottom > 0.02) && (
                    <div
                      style={{
                        position: "absolute",
                        inset: 0,
                        pointerEvents: "none",
                        zIndex: 20,
                      }}
                    >
                      {edgePushGlow.left > 0.02 && (
                        <div
                          style={{
                            position: "absolute",
                            left: 0,
                            top: 0,
                            bottom: 0,
                            width: 36,
                            background: `linear-gradient(90deg, rgba(99, 102, 241, ${(
                              0.42 * edgePushGlow.left
                            ).toFixed(2)}) 0%, transparent 100%)`,
                          }}
                        />
                      )}
                      {edgePushGlow.right > 0.02 && (
                        <div
                          style={{
                            position: "absolute",
                            right: 0,
                            top: 0,
                            bottom: 0,
                            width: 36,
                            background: `linear-gradient(270deg, rgba(99, 102, 241, ${(
                              0.42 * edgePushGlow.right
                            ).toFixed(2)}) 0%, transparent 100%)`,
                          }}
                        />
                      )}
                      {edgePushGlow.top > 0.02 && (
                        <div
                          style={{
                            position: "absolute",
                            top: 0,
                            left: 0,
                            right: 0,
                            height: 36,
                            background: `linear-gradient(180deg, rgba(99, 102, 241, ${(
                              0.42 * edgePushGlow.top
                            ).toFixed(2)}) 0%, transparent 100%)`,
                          }}
                        />
                      )}
                      {edgePushGlow.bottom > 0.02 && (
                        <div
                          style={{
                            position: "absolute",
                            bottom: 0,
                            left: 0,
                            right: 0,
                            height: 36,
                            background: `linear-gradient(0deg, rgba(99, 102, 241, ${(
                              0.42 * edgePushGlow.bottom
                            ).toFixed(2)}) 0%, transparent 100%)`,
                          }}
                        />
                      )}
                    </div>
                  )}

                {/* Centered Quick-Exit / Unlock HUD Toast (`Double-Tap Ctrl` / `Double-Tap Esc`) */}
                {stageHudToast && (
                  <div
                    style={{
                      position: "absolute",
                      top: "50%",
                      left: "50%",
                      transform: "translate(-50%, -50%)",
                      padding: "9px 18px",
                      borderRadius: 999,
                      background: "rgba(13, 17, 28, 0.9)",
                      backdropFilter: "blur(14px)",
                      WebkitBackdropFilter: "blur(14px)",
                      border: "1px solid rgba(129, 140, 248, 0.48)",
                      boxShadow: "0 12px 34px rgba(0, 0, 0, 0.58)",
                      color: "#f8fafc",
                      fontSize: 13,
                      fontWeight: 600,
                      letterSpacing: "0.01em",
                      pointerEvents: "none",
                      zIndex: 30,
                      whiteSpace: "nowrap",
                    }}
                  >
                    {stageHudToast}
                  </div>
                )}

                {/* Non-Occluding Stage File Drop Border & Top Pill */}
                {stageDragOver && activeHost?.connected && (
                  <div className="kr-stage-drop-overlay" aria-live="polite">
                    <div className="kr-stage-drop-card">
                      <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="#67e8f9" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" style={{ flexShrink: 0 }}>
                        <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
                        <polyline points="17 8 12 3 7 8" />
                        <line x1="12" y1="3" x2="12" y2="15" />
                      </svg>
                      <div>
                        <div className="kr-stage-drop-title">
                          {t("stage.dropFilesTitle", { host: activeHost.host_name })}
                        </div>
                        <div className="kr-stage-drop-sub">
                          {isDesktopTarget
                            ? t("stage.dropFilesDesktopSub")
                            : t("stage.dropFilesAndroidSub")}
                        </div>
                      </div>
                    </div>
                  </div>
                )}

                {/* Remote -> Local Mouse File Drag-Out Drop Dock */}
                {activeRemoteFileDrag && activeRemoteFileDrag.files.length > 0 && activeHost?.connected && (
                  <div
                    className={`kr-stage-remote-dragout-dock kr-kuku-floating-ctl ${
                      activeRemoteFileDrag.hovered ? "hovered" : ""
                    }`}
                    onPointerEnter={() => onRemoteDragDockHoverChange?.(true)}
                    onPointerLeave={() => onRemoteDragDockHoverChange?.(false)}
                    onPointerUp={(e) => {
                      e.preventDefault();
                      e.stopPropagation();
                      onDropRemoteFilesToLocal?.();
                    }}
                  >
                    <svg width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="#67e8f9" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" style={{ flexShrink: 0 }}>
                      <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
                      <polyline points="7 10 12 15 17 10" />
                      <line x1="12" y1="15" x2="12" y2="3" />
                    </svg>
                    <div style={{ minWidth: 0 }}>
                      <div className="kr-stage-drop-title">
                        {t("stage.remoteDragOutZoneTitle")}
                      </div>
                      <div className="kr-stage-drop-sub" style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        {t("stage.remoteDragOutZoneSub", {
                          summary:
                            activeRemoteFileDrag.files.length === 1
                              ? activeRemoteFileDrag.files[0].name
                              : `${activeRemoteFileDrag.files[0].name} (+${activeRemoteFileDrag.files.length - 1})`,
                        })}
                      </div>
                    </div>
                  </div>
                )}

                {/* Non-Blocking Stage Transfer Progress Pill */}
                {stageTransferProgress && (() => {
                  const transferPct =
                    stageTransferProgress.totalBytes > 0
                      ? Math.min(
                          100,
                          Math.round(
                            (stageTransferProgress.transferredBytes /
                              stageTransferProgress.totalBytes) *
                              100
                          )
                        )
                      : Math.min(
                          100,
                          Math.round(
                            (stageTransferProgress.doneCount /
                              Math.max(1, stageTransferProgress.totalCount)) *
                              100
                          )
                        );
                  const isReconnecting =
                    stageTransferProgress.active &&
                    stageTransferProgress.phase === "reconnecting";
                  const isPreparing =
                    stageTransferProgress.active &&
                    (isReconnecting ||
                      stageTransferProgress.phase === "preparing" ||
                      (stageTransferProgress.transferredBytes === 0 &&
                        stageTransferProgress.totalBytes > 0));
                  const isDone = !stageTransferProgress.active && !stageTransferProgress.error;
                  const isError = Boolean(stageTransferProgress.error);
                  return (
                  <div
                    {...panelNavigation}
                    className="kr-stage-transfer-pill kr-kuku-floating-ctl"
                    onPointerDown={(e) => e.stopPropagation()}
                    onClick={() => {
                      if (
                        !stageTransferProgress.active &&
                        !(stageTransferProgress.stagedLocalPaths?.length)
                      ) {
                        onDismissTransferProgress?.();
                      }
                    }}
                  >
                    <div className="kr-stage-transfer-head">
                      <span>
                        {stageTransferProgress.error
                          ? stageTransferProgress.error
                          : isReconnecting
                          ? t("stage.transferReconnecting")
                          : stageTransferProgress.active
                          ? t(
                              stageTransferProgress.direction === "download"
                                ? "stage.receivingFilesProgress"
                                : "stage.sendingFilesProgress",
                              {
                                done: stageTransferProgress.doneCount,
                                total: stageTransferProgress.totalCount,
                                pct: transferPct,
                              }
                            )
                          : t(
                              stageTransferProgress.direction === "download"
                                ? "stage.receivingFilesDone"
                                : "stage.sendingFilesDone",
                              {
                                total: stageTransferProgress.totalCount,
                              }
                            )}
                      </span>
                      {!stageTransferProgress.active && (
                        <Button variant="ghost" size="sm"
                          type="button"
                          className="kr-stage-pill-close size-8"
                          onClick={(e) => {
                            e.stopPropagation();
                            onDismissTransferProgress?.();
                          }}
                          aria-label={t("common.close")}
                        >
                          <X />
                        </Button>
                      )}
                    </div>
                    <div className="kr-stage-transfer-bar-track" aria-hidden="true">
                      <div
                        className={`kr-stage-transfer-bar-fill${
                          isError
                            ? " is-error"
                            : isDone
                            ? " is-done"
                            : isPreparing
                            ? " is-indeterminate"
                            : ""
                        }`}
                        style={
                          isError || isDone
                            ? { width: "100%" }
                            : isPreparing
                            ? undefined
                            : { width: `${Math.max(2, transferPct)}%` }
                        }
                      />
                    </div>
                    {stageTransferProgress.active &&
                      (stageTransferProgress.activeFileName ||
                        stageTransferProgress.totalBytes > 0) && (
                        <div className="kr-stage-transfer-meta">
                          {stageTransferProgress.activeFileName && (
                            <span className="kr-stage-transfer-sub">
                              {stageTransferProgress.activeFileName}
                            </span>
                          )}
                          {stageTransferProgress.totalBytes > 0 && (
                            <span className="kr-stage-transfer-bytes">
                              {stageTransferProgress.phase === "reconnecting"
                                ? t("drawer.fmStatusReconnecting")
                                : stageTransferProgress.phase === "preparing"
                                ? `${t("stage.transferPreparingLabel")} · ${formatTransferBytes(
                                    stageTransferProgress.totalBytes
                                  )}`
                                : `${formatTransferBytes(
                                    stageTransferProgress.transferredBytes
                                  )} / ${formatTransferBytes(stageTransferProgress.totalBytes)}`}
                            </span>
                          )}
                        </div>
                      )}
                    {!stageTransferProgress.active &&
                      !stageTransferProgress.error &&
                      stageTransferProgress.stagedLocalPaths &&
                      stageTransferProgress.stagedLocalPaths.length > 0 && (
                        <div className="kr-stage-transfer-actions">
                          {onStartNativeFileDrag && (
                            <span
                              role="button"
                              tabIndex={0}
                              className="kr-stage-drag-chip"
                              onPointerDown={(e) => {
                                e.preventDefault();
                                e.stopPropagation();
                                onStartNativeFileDrag(stageTransferProgress.stagedLocalPaths!);
                              }}
                            >
                              ⇄ {t("stage.dragOutToLocalHandle")}
                            </span>
                          )}
                          {onRevealLocalPath && (
                            <Button variant="outline" size="sm"
                              type="button"
                              className="kr-btn"
                              style={{ height: 25, minHeight: 25, fontSize: 11, padding: "0 8px" }}
                              onClick={(e) => {
                                e.stopPropagation();
                                onRevealLocalPath(stageTransferProgress.stagedLocalPaths![0]);
                              }}
                            >
                              {t("stage.revealInFolderBtn")}
                            </Button>
                          )}
                        </div>
                      )}
                  </div>
                  );
                })()}

                {/* Android Dropped APK 2-Action Prompt */}
                {pendingApkDropPrompt && (
                  <div
                    {...panelNavigation}
                    role="dialog" aria-labelledby="ku-package-title"
                    className="kr-stage-apk-prompt kr-kuku-floating-ctl"
                    onPointerDown={(e) => e.stopPropagation()}
                  >
                    <div id="ku-package-title" className="kr-stage-apk-title">
                      {t("stage.apkDropPromptTitle", {
                        count: pendingApkDropPrompt.files.length,
                        name: pendingApkDropPrompt.files[0]?.fileName ?? "app.apk",
                      })}
                    </div>
                    <div className="kr-stage-apk-actions">
                      <Button variant="default" size="sm"
                        type="button"
                        className="kr-btn primary"
                        onClick={() => onResolveApkDropPrompt?.("install")}
                      >
                        {t("stage.apkInstallBtn")}
                      </Button>
                      <Button variant="outline" size="sm"
                        type="button"
                        className="kr-btn"
                        onClick={() => onResolveApkDropPrompt?.("share")}
                      >
                        {t("stage.apkSendShareBtn")}
                      </Button>
                      <Button variant="outline" size="sm"
                        type="button"
                        className="kr-btn ghost"
                        onClick={() => onResolveApkDropPrompt?.("cancel")}
                      >
                        {t("common.cancel")}
                      </Button>
                    </div>
                  </div>
                )}

                {/* Remote Clipboard Large / Entry File Banner */}
                {pendingRemoteClipboardBanner && (
                  <div
                    {...panelNavigation}
                    className="kr-stage-clipboard-banner kr-kuku-floating-ctl" role="status"
                    onPointerDown={(e) => e.stopPropagation()}
                  >
                    <span className="kr-stage-clipboard-text">
                      {pendingRemoteClipboardBanner.ageLabel
                        ? t("stage.remoteClipboardBannerAge", {
                            age: pendingRemoteClipboardBanner.ageLabel,
                            count: pendingRemoteClipboardBanner.files.length,
                            sizeMb: (
                              pendingRemoteClipboardBanner.totalBytes /
                              (1024 * 1024)
                            ).toFixed(1),
                          })
                        : t("stage.remoteClipboardBanner", {
                            count: pendingRemoteClipboardBanner.files.length,
                            sizeMb: (
                              pendingRemoteClipboardBanner.totalBytes /
                              (1024 * 1024)
                            ).toFixed(1),
                          })}
                    </span>
                    <Button variant="default" size="sm"
                      type="button"
                      className="kr-btn primary"
                      style={{ height: 28, minHeight: 28, fontSize: 11.5, padding: "0 10px" }}
                      onClick={() => onConfirmSyncRemoteClipboard?.()}
                    >
                      {t("stage.remoteClipboardCopyBtn")}
                    </Button>
                    {onDisableClipboardFilePrompts && (
                      <Button variant="ghost" size="sm"
                        type="button"
                        style={{ height: 28, minHeight: 28, fontSize: 11, padding: "0 8px", opacity: 0.82 }}
                        title={t("stage.clipboardBannerNeverShowTitle")}
                        onClick={() => onDisableClipboardFilePrompts()}
                      >
                        {t("stage.clipboardBannerNeverShowBtn")}
                      </Button>
                    )}
                    <Button variant="ghost" size="sm"
                      type="button"
                      className="kr-stage-pill-close size-8"
                      aria-label={t("common.close")}
                      onClick={() => onDismissRemoteClipboardBanner?.()}
                    >
                      <X />
                    </Button>
                  </div>
                )}

                {/* Local Clipboard Entry File Banner (Smart Clipboard anti-traffic-drain prompt) */}
                {!pendingRemoteClipboardBanner && pendingLocalClipboardBanner && (
                  <div
                    {...panelNavigation}
                    className="kr-stage-clipboard-banner kr-kuku-floating-ctl" role="status"
                    onPointerDown={(e) => e.stopPropagation()}
                  >
                    <span className="kr-stage-clipboard-text">
                      {pendingLocalClipboardBanner.ageLabel
                        ? t("stage.localClipboardBannerAge", {
                            age: pendingLocalClipboardBanner.ageLabel,
                            count: pendingLocalClipboardBanner.files.length,
                            sizeMb: (
                              pendingLocalClipboardBanner.totalBytes /
                              (1024 * 1024)
                            ).toFixed(1),
                          })
                        : t("stage.localClipboardBanner", {
                            count: pendingLocalClipboardBanner.files.length,
                            sizeMb: (
                              pendingLocalClipboardBanner.totalBytes /
                              (1024 * 1024)
                            ).toFixed(1),
                          })}
                    </span>
                    <Button variant="default" size="sm"
                      type="button"
                      className="kr-btn primary"
                      style={{ height: 28, minHeight: 28, fontSize: 11.5, padding: "0 10px" }}
                      onClick={() => onConfirmSyncLocalClipboard?.()}
                    >
                      {t("stage.localClipboardSyncBtn")}
                    </Button>
                    {onDisableClipboardFilePrompts && (
                      <Button variant="ghost" size="sm"
                        type="button"
                        style={{ height: 28, minHeight: 28, fontSize: 11, padding: "0 8px", opacity: 0.82 }}
                        title={t("stage.clipboardBannerNeverShowTitle")}
                        onClick={() => onDisableClipboardFilePrompts()}
                      >
                        {t("stage.clipboardBannerNeverShowBtn")}
                      </Button>
                    )}
                    <Button variant="ghost" size="sm"
                      type="button"
                      className="kr-stage-pill-close size-8"
                      aria-label={t("common.close")}
                      onClick={() => onDismissLocalClipboardBanner?.()}
                    >
                      <X />
                    </Button>
                  </div>
                )}

                {/* Locked-Mouse Full-Viewport Hit Shield: prevents invisible OS-confined cursor from triggering floating overlays */}
                {desktopLockedPointerActive && !isAutoReconnecting && (
                  <div
                    aria-hidden="true"
                    style={{
                      position: "absolute",
                      inset: 0,
                      zIndex: 27,
                      cursor: "none",
                      background: "transparent",
                    }}
                  />
                )}

                {/* Bottom-Right 160px Real-Time Minimap (`StageMinimap`) */}
                {showMinimapOverlay && desktopStageMetrics && minimapCanvasRef && onChangeStagePanOffset && (
                  <StageMinimap
                    t={t}
                    metrics={desktopStageMetrics}
                    minimapCanvasRef={minimapCanvasRef}
                    onChangePanOffset={onChangeStagePanOffset}
                    onCloseMinimap={onToggleMinimap}
                  />
                )}

                {isMobile && isDesktopTarget && hasFirstFrame && !isStopped && !viewOnlyMode &&
                  (mouseFeedback || rightClickModeHeld) && (
                    <div className="kr-mouse-status" role="status">
                      {t(mouseFeedback === "drag" ? "kuku.mouseDragging" :
                        mouseFeedback === "scroll" ? "kuku.mouseScrolling" : "kuku.edgeRightClick")}
                    </div>
                  )}

                {/* Touch Virtual Key Mapping Overlay (buttons, 8-way joystick, combos, macros) */}
                {hasFirstFrame &&
                  activeHost.connected &&
                  !isStopped &&
                  !viewOnlyMode &&
                  touchKeymapStore.enabled &&
                  !touchKeymapEditorOpen &&
                  !mobileKeyboardOpen &&
                  stageWrapRef && (
                    <PanelErrorBoundary>
                      <Suspense fallback={null}>
                        <LazyTouchKeymapOverlay
                          t={t}
                          plan={activeTouchKeymapPlan}
                          visible={true}
                          controlsVisible={touchKeymapStore.controlsVisible}
                          globalOpacity={touchKeymapStore.globalOpacity}
                          globalScale={touchKeymapStore.globalScale}
                          cameraSens={touchKeymapStore.cameraSens}
                          hapticEnabled={touchKeymapStore.hapticEnabled}
                          isMacTarget={isMacTarget}
                          capabilities={activeTarget.capabilities.input}
                          cssRotated90={isMobile ? cssRotDeg : 0}
                          stageWrapRef={stageWrapRef}
                          stageBoxRef={stageBoxRef}
                          inputSuspended={Boolean(mobileActionsOpen || touchKeymapDrawerOpen || isAutoReconnecting)}
                          sessionResetKey={`${activeHost.host_id}:${activeTarget.id}:${streamReconnectNonce}`}
                          onToggleControlsVisible={() =>
                            updateTouchKeymapStore((prev) => ({
                              ...prev,
                              controlsVisible: !prev.controlsVisible,
                            }))
                          }
                          onOpenEditor={() => {
                            setTouchKeymapEditingPlan(activeTouchKeymapPlan);
                            setTouchKeymapEditorOpen(true);
                          }}
                          onOpenPlans={() => setTouchKeymapDrawerOpen(true)}
                          onHidKey={(usage, pressed, modifiers) =>
                            onHoldVirtualHidKey?.(usage, pressed, modifiers)
                          }
                          onCanvasPointer={onCanvasPointer}
                          onRelativePointer={(buttonsMask, dx, dy) =>
                            onKeymapRelativePointer?.(buttonsMask, dx, dy)
                          }
                          onWheel={(dx, dy) => onFloatingWheelDelta?.(dy, dx)}
                          onGamepad={(buttons, lx, ly, rx, ry, lt, rt) =>
                            onKeymapGamepad?.(buttons, lx, ly, rx, ry, lt, rt)
                          }
                          onReleaseAll={() => onKeymapReleaseAll?.()}
                        />
                      </Suspense>
                    </PanelErrorBoundary>
                  )}

                {/* Floating mouse for direct touch */}
                {isMobile &&
                  isDesktopTarget &&
                  hasFirstFrame &&
                  activeHost.connected &&
                  !isStopped &&
                  !viewOnlyMode &&
                  desktopTouchMode === "touch" &&
                  touchVirtualMouseEnabled &&
                  (!effectiveObstaclePx || effMobileWrapH - effectiveObstaclePx >= 132) &&
                  stageWrapRef &&
                  stageBoxRef && (
                    <TouchVirtualMouseOverlay
                      key={JSON.stringify([activeHost.host_id, activeTarget.id, cssRotDeg, streamReconnectNonce])}
                      t={t}
                      visible={true}
                      isLandscapeStage={isLandscapeStage}
                      cssRotated90={mobileCssRotated90Prop}
                      pointerSpeed={pointerSpeed}
                      onChangePointerSpeed={(s) => onChangePointerSpeed?.(s)}
                      bottomObstaclePx={effectiveObstaclePx}
                      stageWrapRef={stageWrapRef}
                      stageBoxRef={stageBoxRef}
                      viewportLiveRef={viewportLiveRef ?? localViewportFallbackRef}
                      onApplyEdgeViewportPan={onApplyMobileViewportPan}
                      onPointerEvent={(buttonsMask, normX, normY) => {
                        onVirtualMousePointer?.(buttonsMask, normX, normY);
                      }}
                      onWheelDelta2D={(dx, dy, phase) => {
                        onFloatingWheelDelta?.(dy, dx, phase);
                      }}
                      backInterceptorRef={touchVmouseBackRef}
                    />
                  )}

                {/* KuKu-Remote Translucent Floating Mouse Buttons & Vertical Wheel Strip (Trackpad Mode) */}
                {isMobile &&
                  isDesktopTarget &&
                  hasFirstFrame &&
                  activeHost.connected &&
                  !isStopped &&
                  !viewOnlyMode &&
                  desktopTouchMode === "trackpad" &&
                  floatingMouseVisible &&
                  !(touchKeymapStore.enabled && touchKeymapStore.controlsVisible) &&
                  !mobileKeyboardOpen && (() => {
                    const orientKey = isLandscapeStage ? "landscape" : "portrait";
                    const curPos = mouseBtnLayout[orientKey];
                    const endWheel = (e: ReactPointerEvent<HTMLDivElement>) => {
                      e.stopPropagation();
                      if (wheelDragRef.current.id !== e.pointerId) return;
                      const cancelled =
                        e.type === "pointercancel" || e.type === "lostpointercapture";
                      const { startedPhase, didScroll } = wheelDragRef.current;
                      wheelDragRef.current = {
                        id: null,
                        lastY: 0,
                        startY: 0,
                        startedPhase: false,
                        didScroll: false,
                      };
                      setWheelThumbOffsetPx(0);
                      if (startedPhase) {
                        onFloatingWheelDelta?.(0, 0, cancelled ? "cancelled" : "ended");
                      } else if (!cancelled && !didScroll) {
                        const notchDy = resolveFloatingWheelStripTapDy(
                          e.clientX,
                          e.clientY,
                          e.currentTarget.getBoundingClientRect(),
                          cssRotDeg
                        );
                        onFloatingWheelDelta?.(notchDy, 0, "began");
                        onFloatingWheelDelta?.(0, 0, "ended");
                      }
                    };

                    const handleMouseBtnDown = (
                      which: "left" | "right" | "middle",
                      mask: number,
                      e: ReactPointerEvent<HTMLButtonElement>
                    ) => {
                      e.stopPropagation();
                      capturePointerSafe(e.currentTarget, e.pointerId);
                      if (buttonContacts.current.has(mask)) return;
                      const pt =
                        which === "middle"
                          ? resolveInitialWheelGroupCoord(
                              curPos.wheelGroup,
                              floatingLayerRef.current && wheelGroupRef.current
                                ? {
                                    layerWidth: floatingLayerRef.current.offsetWidth,
                                    layerHeight: floatingLayerRef.current.offsetHeight,
                                    groupOffsetLeft: wheelGroupRef.current.offsetLeft,
                                    groupOffsetTop: wheelGroupRef.current.offsetTop,
                                    groupWidth: wheelGroupRef.current.offsetWidth,
                                    groupHeight: wheelGroupRef.current.offsetHeight,
                                  }
                                : null,
                              isLandscapeStage
                            )
                          : curPos[which];
                      buttonContacts.current.set(mask, {
                        ...touchMetrics(),
                        pointerId: e.pointerId,
                        downAt: performance.now(),
                        startClientX: e.clientX,
                        startClientY: e.clientY,
                        startXPct: pt.xPct,
                        startYPct: pt.yPct,
                        repositioning: false,
                      });
                      if (which === "left") setLeftBtnHeld(true);
                      else if (which === "right") setRightBtnHeld(true);
                      else setMidBtnHeld(true);
                      navigator.vibrate?.(8);
                      onFloatingMouseButton?.(mask, true);
                    };

                    const handleMouseBtnMove = (
                      which: "left" | "right" | "middle",
                      mask: number,
                      e: ReactPointerEvent<HTMLButtonElement>
                    ) => {
                      e.stopPropagation();
                      const g = buttonContacts.current.get(mask);
                      if (!g || g.pointerId !== e.pointerId) return;
                      const rawDx = e.clientX - g.startClientX;
                      const rawDy = e.clientY - g.startClientY;
                      const dist = Math.hypot(rawDx, rawDy);
                      if (!g.repositioning) {
                        // Staying down holds the remote button. Moving after the
                        // system long-press threshold starts local repositioning
                        // (for "middle", moving the entire [middle + vertical wheel] group together).
                        const wheelIdle = which !== "middle" || wheelDragRef.current.id === null;
                        if (
                          wheelIdle &&
                          performance.now() - g.downAt >= g.controlHold &&
                          dist > g.slop
                        ) {
                          g.repositioning = true;
                          setDraggingMouseBtn(which);
                          if (which === "left") setLeftBtnHeld(false);
                          else if (which === "right") setRightBtnHeld(false);
                          else setMidBtnHeld(false);
                          onFloatingMouseButton?.(mask, false);
                          navigator.vibrate?.(20);
                        } else {
                          return;
                        }
                      }
                      const layerEl = floatingLayerRef.current;
                      if (!layerEl) return;
                      const rect = layerEl.getBoundingClientRect();
                      const spanW = Math.max(1, isCssRotated90 ? rect.height : rect.width);
                      const spanH = Math.max(1, isCssRotated90 ? rect.width : rect.height);
                      const nextCoord = computeDraggedFloatingCoord({
                        which,
                        startCoord: { xPct: g.startXPct, yPct: g.startYPct },
                        rawDx,
                        rawDy,
                        cssRotDeg: mobileCssRotDeg,
                        spanW,
                        spanH,
                        isLandscapeStage,
                        groupWidthPx: wheelGroupRef.current?.offsetWidth,
                        groupHeightPx: wheelGroupRef.current?.offsetHeight,
                      });
                      setMouseBtnLayout((prev) => ({
                        ...prev,
                        [orientKey]:
                          which === "middle"
                            ? {
                                ...prev[orientKey],
                                wheelGroup: nextCoord,
                              }
                            : {
                                ...prev[orientKey],
                                [which]: nextCoord,
                              },
                      }));
                    };

                    const handleMouseBtnUp = (
                      which: "left" | "right" | "middle",
                      mask: number,
                      e: ReactPointerEvent<HTMLButtonElement>
                    ) => {
                      e.stopPropagation();
                      const g = buttonContacts.current.get(mask);
                      if (!g || g.pointerId !== e.pointerId) return;
                      const wasRepositioning = g.repositioning;
                      buttonContacts.current.delete(mask);
                      setDraggingMouseBtn((cur) => (cur === which ? null : cur));
                      if (which === "left") setLeftBtnHeld(false);
                      else if (which === "right") setRightBtnHeld(false);
                      else setMidBtnHeld(false);
                      if (wasRepositioning) {
                        setMouseBtnLayout((cur) => {
                          saveMouseBtnLayout(cur);
                          return cur;
                        });
                      } else {
                        onFloatingMouseButton?.(mask, false);
                      }
                    };

                    return (
                      <div ref={floatingLayerRef} className="kr-kuku-floating-layer">
                        {/* Draggable & Globally Persisted [Middle Button + Vertical Wheel] Composite Group */}
                        <div
                          ref={wheelGroupRef}
                          style={{
                            position: "absolute",
                            ...(curPos.wheelGroup
                              ? {
                                  left: `${curPos.wheelGroup.xPct}%`,
                                  top: `${curPos.wheelGroup.yPct}%`,
                                  transform:
                                    draggingMouseBtn === "middle"
                                      ? "translate(-50%, -50%) scale(1.05)"
                                      : "translate(-50%, -50%)",
                                }
                              : {
                                  right: isLandscapeStage ? 54 : 8,
                                  bottom: isLandscapeStage ? 22 : 148,
                                  transform:
                                    draggingMouseBtn === "middle" ? "scale(1.05)" : undefined,
                                }),
                            display: "flex",
                            alignItems: "center",
                            gap: 10,
                          }}
                        >
                          <Button variant="ghost" size="sm"
                            type="button"
                            aria-label={t("desk.mouseMiddle")}
                            className={`kr-kuku-mouse-circle kr-kuku-floating-ctl ${
                              midBtnHeld ? "pressed" : ""
                            } ${draggingMouseBtn === "middle" ? "dragging-pos" : ""}`}
                            style={{ width: 48, height: 48, background: "rgba(24, 26, 34, 0.36)" }}
                            onPointerDown={(e) => handleMouseBtnDown("middle", 0x04, e)}
                            onPointerMove={(e) => handleMouseBtnMove("middle", 0x04, e)}
                            onPointerUp={(e) => handleMouseBtnUp("middle", 0x04, e)}
                            onPointerCancel={(e) => handleMouseBtnUp("middle", 0x04, e)}
                            onLostPointerCapture={(e) => handleMouseBtnUp("middle", 0x04, e)}
                          >
                            <KukuMouseIcon highlight="middle" />
                          </Button>

                          <div
                            role="slider"
                            aria-label={t("desk.mouseWheel")}
                            aria-valuenow={wheelThumbOffsetPx}
                            className={`kr-kuku-wheel-strip kr-kuku-floating-ctl${
                              draggingMouseBtn === "middle" ? " dragging-pos" : ""
                            }`}
                            style={{ background: "rgba(22, 24, 32, 0.36)" }}
                            onPointerDown={(e) => {
                              e.stopPropagation();
                              if (draggingMouseBtn === "middle") return;
                              capturePointerSafe(e.currentTarget, e.pointerId);
                              const coord =
                                cssRotDeg === 90
                                  ? -e.clientX
                                  : cssRotDeg === -90
                                  ? e.clientX
                                  : e.clientY;
                              wheelDragRef.current = {
                                id: e.pointerId,
                                lastY: coord,
                                startY: coord,
                                startedPhase: false,
                                didScroll: false,
                              };
                            }}
                            onPointerMove={(e) => {
                              e.stopPropagation();
                              if (wheelDragRef.current.id !== e.pointerId) return;
                              const coord =
                                cssRotDeg === 90
                                  ? -e.clientX
                                  : cssRotDeg === -90
                                  ? e.clientX
                                  : e.clientY;
                              const dy = (coord - wheelDragRef.current.lastY) * (window.devicePixelRatio || 1);
                              setWheelThumbOffsetPx(Math.max(-28, Math.min(28, coord - wheelDragRef.current.startY)));
                              if (Math.abs(dy) >= 5) {
                                const phase: WheelGesturePhase = wheelDragRef.current.startedPhase
                                  ? "changed"
                                  : "began";
                                wheelDragRef.current.startedPhase = true;
                                wheelDragRef.current.didScroll = true;
                                wheelDragRef.current.lastY = coord;
                                onFloatingWheelDelta?.(-Math.round(Math.trunc(dy) * 2.2), 0, phase);
                              }
                            }}
                            onPointerUp={endWheel}
                            onPointerCancel={endWheel}
                            onLostPointerCapture={endWheel}
                          >
                            <div
                              className="kr-kuku-wheel-thumb"
                              style={{ transform: `translateY(${wheelThumbOffsetPx}px)` }}
                            >
                              <svg width="10" height="7" viewBox="0 0 10 7" fill="currentColor">
                                <path d="M5 0L9.5 6.5H0.5L5 0Z" />
                              </svg>
                              <div
                                style={{
                                  width: 6,
                                  height: 6,
                                  borderRadius: 999,
                                  background: "#6366f1",
                                }}
                              />
                              <svg width="10" height="7" viewBox="0 0 10 7" fill="currentColor">
                                <path d="M5 7L0.5 0.5H9.5L5 7Z" />
                              </svg>
                            </div>
                          </div>
                        </div>

                        {/* Draggable & Globally Persisted Left Mouse Button (long-press + drag to move) */}
                        <Button variant="ghost" size="sm"
                          type="button"
                          aria-label={t("desk.mouseLeft")}
                          className={`kr-kuku-mouse-circle kr-kuku-floating-ctl ${
                            leftBtnHeld ? "pressed" : ""
                          } ${draggingMouseBtn === "left" ? "dragging-pos" : ""}`}
                          style={{
                            position: "absolute",
                            left: `${curPos.left.xPct}%`,
                            top: `${curPos.left.yPct}%`,
                            transform: leftBtnHeld
                              ? "translate(-50%, -50%) scale(0.93)"
                              : draggingMouseBtn === "left"
                              ? "translate(-50%, -50%) scale(1.08)"
                              : "translate(-50%, -50%)",
                            background: "rgba(24, 26, 34, 0.36)",
                          }}
                          onPointerDown={(e) => handleMouseBtnDown("left", 0x01, e)}
                          onPointerMove={(e) => handleMouseBtnMove("left", 0x01, e)}
                          onPointerUp={(e) => handleMouseBtnUp("left", 0x01, e)}
                          onPointerCancel={(e) => handleMouseBtnUp("left", 0x01, e)}
                          onLostPointerCapture={(e) => handleMouseBtnUp("left", 0x01, e)}
                        >
                          <KukuMouseIcon highlight="left" />
                        </Button>

                        {/* Draggable & Globally Persisted Right Mouse Button (long-press + drag to move) */}
                        <Button variant="ghost" size="sm"
                          type="button"
                          aria-label={t("desk.mouseRight")}
                          className={`kr-kuku-mouse-circle kr-kuku-floating-ctl ${
                            rightBtnHeld ? "pressed" : ""
                          } ${draggingMouseBtn === "right" ? "dragging-pos" : ""}`}
                          style={{
                            position: "absolute",
                            left: `${curPos.right.xPct}%`,
                            top: `${curPos.right.yPct}%`,
                            transform: rightBtnHeld
                              ? "translate(-50%, -50%) scale(0.93)"
                              : draggingMouseBtn === "right"
                              ? "translate(-50%, -50%) scale(1.08)"
                              : "translate(-50%, -50%)",
                            background: "rgba(24, 26, 34, 0.36)",
                          }}
                          onPointerDown={(e) => handleMouseBtnDown("right", 0x02, e)}
                          onPointerMove={(e) => handleMouseBtnMove("right", 0x02, e)}
                          onPointerUp={(e) => handleMouseBtnUp("right", 0x02, e)}
                          onPointerCancel={(e) => handleMouseBtnUp("right", 0x02, e)}
                          onLostPointerCapture={(e) => handleMouseBtnUp("right", 0x02, e)}
                        >
                          <KukuMouseIcon highlight="right" />
                        </Button>
                      </div>
                    );
                  })()}

              </div>

              {/* KuKuVM-Style Right-Edge Vertical Action Dock Rail for Android Devices & VMs on Desktop */}
              {!isMobile && !isDesktopTarget && (
                <aside
                  className="kr-android-dock-rail kr-kuku-floating-ctl"
                  onPointerDown={(e) => e.stopPropagation()}
                >
                  <Button variant="ghost" size="sm"
                    type="button"
                    className="kr-android-rail-btn"
                    disabled={!isTargetRunning || viewOnlyMode}
                    title={`${t("stage.navBack")} (Esc)`}
                    onClick={() => onSendNav("back")}
                  >
                    <svg width="17" height="17" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                      <polyline points="15 18 9 12 15 6" />
                    </svg>
                    <span>{t("stage.navBack")}</span>
                  </Button>
                  <Button variant="ghost" size="sm"
                    type="button"
                    className="kr-android-rail-btn"
                    disabled={!isTargetRunning || viewOnlyMode}
                    title={t("stage.navHome")}
                    onClick={() => onSendNav("home")}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                      <circle cx="12" cy="12" r="8" />
                    </svg>
                    <span>{t("stage.navHome")}</span>
                  </Button>
                  <Button variant="ghost" size="sm"
                    type="button"
                    className="kr-android-rail-btn"
                    disabled={!isTargetRunning || viewOnlyMode}
                    title={t("stage.navRecents")}
                    onClick={() => onSendNav("recents")}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                      <rect x="5" y="5" width="14" height="14" rx="2.5" />
                    </svg>
                    <span>{t("stage.navRecents")}</span>
                  </Button>

                  {activeTarget.capabilities.node_kind === "android_device" && onSendKeyCombo && (
                    <Button variant="ghost" size="sm"
                      type="button"
                      className="kr-android-rail-btn"
                      disabled={!isTargetRunning || viewOnlyMode}
                      title={t("stage.navNotifications")}
                      onClick={() => onSendKeyCombo("notifications")}
                    >
                      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                        <path d="M18 8a6 6 0 0 0-12 0c0 7-3 9-3 9h18s-3-2-3-9" />
                        <path d="M13.73 21a2 2 0 0 1-3.46 0" />
                      </svg>
                      <span>{t("stage.navNotifications")}</span>
                    </Button>
                  )}

                  {(() => {
                    const supportsVmLifecycle = Boolean(
                      activeTarget.capabilities.android?.supports_vm_lifecycle
                    );
                    const displayDeg = cssRotDeg === -90 ? 270 : cssRotDeg;
                    const isRotated = !supportsVmLifecycle && cssRotDeg !== 0;
                    const rotateTitle = isRotated
                      ? t("stage.proRotateScreenAngle", { deg: displayDeg })
                      : t("stage.railRotate");
                    return (
                      <Button variant="ghost" size="sm"
                        type="button"
                        className={`kr-android-rail-btn${isRotated ? " active" : ""}`}
                        disabled={supportsVmLifecycle ? !isTargetRunning || viewOnlyMode : false}
                        aria-pressed={isRotated}
                        title={rotateTitle}
                        onClick={() => {
                          if (supportsVmLifecycle) {
                            onSendNav("rotate");
                          } else {
                            onToggleRotateScreen?.();
                          }
                        }}
                      >
                        <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                          <path d="M21 12a9 9 0 1 1-3-6.7" />
                          <polyline points="21 3 21 9 15 9" />
                        </svg>
                        <span>{t("stage.railRotate")}</span>
                        {isRotated && (
                          <span className="kr-android-rail-angle-badge">{displayDeg}°</span>
                        )}
                      </Button>
                    );
                  })()}

                  <div className="kr-android-rail-divider" />

                  <Button variant="ghost" size="sm"
                    type="button"
                    className="kr-android-rail-btn"
                    disabled={!isTargetRunning || viewOnlyMode}
                    title={t("stage.navVolUp")}
                    onClick={() => onSendNav("vol_up")}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                      <polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5" />
                      <line x1="19" y1="9" x2="19" y2="15" />
                      <line x1="16" y1="12" x2="22" y2="12" />
                    </svg>
                    <span>{t("stage.railVolUp")}</span>
                  </Button>
                  <Button variant="ghost" size="sm"
                    type="button"
                    className="kr-android-rail-btn"
                    disabled={!isTargetRunning || viewOnlyMode}
                    title={t("stage.navVolDown")}
                    onClick={() => onSendNav("vol_down")}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                      <polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5" />
                      <line x1="16" y1="12" x2="22" y2="12" />
                    </svg>
                    <span>{t("stage.railVolDown")}</span>
                  </Button>
                  <Button variant="ghost" size="sm"
                    type="button"
                    className="kr-android-rail-btn"
                    disabled={!isTargetRunning || viewOnlyMode}
                    title={t("stage.proWakeScreen")}
                    onClick={() => onSendNav("wake")}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                      <circle cx="12" cy="12" r="4" />
                      <line x1="12" y1="2" x2="12" y2="4" />
                      <line x1="12" y1="20" x2="12" y2="22" />
                      <line x1="4.93" y1="4.93" x2="6.34" y2="6.34" />
                      <line x1="17.66" y1="17.66" x2="19.07" y2="19.07" />
                      <line x1="2" y1="12" x2="4" y2="12" />
                      <line x1="20" y1="12" x2="22" y2="12" />
                    </svg>
                    <span>{t("stage.railWake")}</span>
                  </Button>
                  <Button variant="ghost" size="sm"
                    type="button"
                    className="kr-android-rail-btn"
                    disabled={!isTargetRunning || viewOnlyMode}
                    title={t("stage.railLock")}
                    onClick={() => {
                      onSendNav("lock");
                      if (activeTarget.capabilities.node_kind === "android_device") {
                        onShowToast?.(t("stage.androidLockCaptureNoticeToast"));
                      }
                    }}
                  >
                    <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                      <rect x="4" y="11" width="16" height="10" rx="2" />
                      <path d="M8 11V7a4 4 0 0 1 8 0v4" />
                    </svg>
                    <span>{t("stage.railLock")}</span>
                  </Button>

                  <div className="kr-android-rail-divider" />

                  {onToggleKeymapMaster && (
                    <Button variant="ghost" size="sm"
                      type="button"
                      className={`kr-android-rail-btn ${activeKeymap ? "active" : ""}`}
                      disabled={!isTargetRunning || viewOnlyMode}
                      title={t("stage.railKeymap")}
                      onClick={onToggleKeymapMaster}
                    >
                      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                        <rect x="2" y="5" width="20" height="14" rx="2" />
                        <line x1="6" y1="9" x2="6.01" y2="9" />
                        <line x1="10" y1="9" x2="10.01" y2="9" />
                        <line x1="14" y1="9" x2="14.01" y2="9" />
                        <line x1="18" y1="9" x2="18.01" y2="9" />
                        <line x1="8" y1="15" x2="16" y2="15" />
                      </svg>
                      <span>{t("stage.railKeymap")}</span>
                    </Button>
                  )}

                  {onOpenFileTransfer && (
                    <Button variant="ghost" size="sm"
                      type="button"
                      className="kr-android-rail-btn"
                      title={t("stage.proFileTransferBtn")}
                      onClick={onOpenFileTransfer}
                    >
                      <svg width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round">
                        <path d="M3 7a2 2 0 0 1 2-2h5l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
                      </svg>
                      <span>{t("stage.railFiles")}</span>
                    </Button>
                  )}
                </aside>
              )}
              </div>

              {isMobile && (
                <>
                  {/* Translucent KuKu Direct IME + 2-Page Swipable PC Keyboard Dock */}
                  <PanelErrorBoundary>
                    <MobileKeyboardDock
                      t={t}
                      open={mobileKeyboardOpen}
                      isMacTarget={isMacTarget}
                      cssRotated90={mobileCssRotated90Prop}
                      isLandscape={isLandscapeStage}
                      imeShortcutBarMode={stagePrefs.mobileImeShortcutBarMode}
                      imeShortcutBarStyle={stagePrefs.mobileImeShortcutBarStyle}
                      showImeHint={pluginHudPolicy.showImeHint}
                      showImeShortcutBar={pluginHudPolicy.showImeShortcutBar}
                      pcKeyboardLayout={stagePrefs.mobilePcKeyboardLayout}
                      onChangeImeShortcutBar={(mode, style) => {
                        saveStageShortcutPreferences({
                          mobileImeShortcutBarMode: mode,
                          ...(style !== undefined ? { mobileImeShortcutBarStyle: style } : {}),
                        });
                      }}
                      onChangePcKeyboardLayout={(layout) => {
                        saveStageShortcutPreferences({
                          mobilePcKeyboardLayout: layout,
                        });
                      }}
                      keyboardInsetPx={keyboardInsetPx}
                      softKeyboardVisible={softKeyboardVisible}
                      stickyModifiers={stickyModifiers}
                      onSetModifiers={(mask) => onSetStickyModifiers?.(mask)}
                      onTapHidKey={(usage, mods) => onTapVirtualHidKey?.(usage, mods)}
                      onHoldHidKey={(usage, pressed, mods) => {
                        if (onHoldVirtualHidKey) {
                          onHoldVirtualHidKey(usage, pressed, mods);
                        } else if (activeHost && !viewOnlyMode) {
                          void remoteApi
                            .sendRemoteHidKey(activeHost.host_id, usage, pressed, mods)
                            .catch(() => {});
                        }
                      }}
                      onDirectText={(txt) => onDirectText?.(txt)}
                      onSendKeyCombo={onSendKeyCombo}
                      customCombos={isDesktopTarget ? stagePrefs.customRemoteCombos : undefined}
                      onOpenCustomComboManager={
                        isDesktopTarget
                          ? () => {
                              setMobileKeyboardOpen(false);
                              setMobileControlCenterInitialPage("shortcuts");
                              setMobileActionsOpen(true);
                            }
                          : undefined
                      }
                      onObstaclePxChange={setKeyboardObstaclePx}
                      onClose={() => {
                        setMobileKeyboardOpen(false);
                        setKeyboardObstaclePx(0);
                      }}
                    />
                  </PanelErrorBoundary>

                  {/* KuKu-Remote Frosted-Glass Bar (Bottom in Portrait, Collapsible Right Rail in Landscape) */}
                  {(!mobileKeyboardOpen || pluginHudPolicy.keepSideDockOnIme) && (
                    <>
                      <div
                        {...panelNavigation}
                        data-btn-count={isDesktopTarget ? 4 : 5}
                        data-hud-dock-edge={pluginHudDock.edge}
                        data-hud-dock-order={pluginHudDock.order.join(",")}
                        data-hud-dock-hidden={pluginHudDock.hiddenIds.join(",")}
                        className={`kr-kuku-bottom-bar kr-kuku-floating-ctl ${
                          toolbarAutoHidden || (isLandscapeStage && railCollapsed) ? "auto-hidden" : ""
                        }`}
                      >
                        {isLandscapeStage && (
                          <Button variant="ghost" size="sm"
                            type="button"
                            className="kr-kuku-rail-toggle"
                            aria-label={t("stage.collapseRailAria")}
                            onClick={() => setRailCollapsed(true)}
                          >
                            <svg width="13" height="13" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
                              <polyline points="9 18 15 12 9 6" />
                            </svg>
                          </Button>
                        )}
                        {isDesktopTarget ? (
                          <>
                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-kuku-bar-btn"
                              aria-label={t("stage.mobileShowWindows")}
                              title={t("stage.mobileShowWindows")}
                              onClick={() => onSendKeyCombo?.("mission_control")}
                            >
                              <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                                <rect x="3" y="4" width="8" height="7" rx="1.5" />
                                <rect x="13" y="4" width="8" height="7" rx="1.5" />
                                <rect x="3" y="13" width="8" height="7" rx="1.5" />
                                <rect x="13" y="13" width="8" height="7" rx="1.5" />
                              </svg>
                              <span>{t("stage.mobileShowWindows")}</span>
                            </Button>

                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-kuku-bar-btn"
                              aria-label={t("stage.mobileShowDesktop")}
                              title={t("stage.mobileShowDesktop")}
                              onClick={() => onSendKeyCombo?.("show_desktop")}
                            >
                              <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                                <rect x="3" y="4" width="18" height="14" rx="2" />
                                <line x1="8" y1="21" x2="16" y2="21" />
                                <line x1="12" y1="18" x2="12" y2="21" />
                              </svg>
                              <span>{t("stage.mobileShowDesktop")}</span>
                            </Button>
                          </>
                        ) : (
                          <>
                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-kuku-bar-btn"
                              aria-label={t("stage.navBack")}
                              title={t("stage.navBack")}
                              onClick={() => onSendNav("back")}
                            >
                              <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
                                <polyline points="15 18 9 12 15 6" />
                              </svg>
                              <span>{t("stage.navBack")}</span>
                            </Button>

                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-kuku-bar-btn"
                              aria-label={t("stage.navHome")}
                              title={t("stage.navHome")}
                              onClick={() => onSendNav("home")}
                            >
                              <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                                <circle cx="12" cy="12" r="8" />
                              </svg>
                              <span>{t("stage.navHome")}</span>
                            </Button>

                            <Button variant="ghost" size="sm"
                              type="button"
                              className="kr-kuku-bar-btn"
                              aria-label={t("stage.navRecents")}
                              title={t("stage.navRecents")}
                              onClick={() => onSendNav("recents")}
                            >
                              <svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                                <rect x="5" y="5" width="14" height="14" rx="2.5" />
                              </svg>
                              <span>{t("stage.navRecents")}</span>
                            </Button>
                          </>
                        )}

                        <Button variant="ghost" size="sm"
                          type="button"
                          aria-expanded={mobileKeyboardOpen}
                          aria-label={t("stage.mobileKeyboard")}
                          title={t("stage.mobileKeyboard")}
                          className={`kr-kuku-bar-btn ${mobileKeyboardOpen ? "active" : ""}`}
                          onClick={() => {
                            setMobileActionsOpen(false);
                            setMobileControlCenterInitialPage("main");
                            setMobileKeyboardOpen((v) => !v);
                          }}
                        >
                          <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                            <rect x="2" y="5" width="20" height="14" rx="2" />
                            <line x1="6" y1="9" x2="6.01" y2="9" />
                            <line x1="10" y1="9" x2="10.01" y2="9" />
                            <line x1="14" y1="9" x2="14.01" y2="9" />
                            <line x1="18" y1="9" x2="18.01" y2="9" />
                            <line x1="8" y1="15" x2="16" y2="15" />
                          </svg>
                          <span>{t("stage.mobileKeyboard")}</span>
                        </Button>

                        <Button variant="ghost" size="sm"
                          type="button"
                          aria-expanded={mobileActionsOpen}
                          aria-label={t("stage.mobileActions")}
                          title={t("stage.mobileActions")}
                          className={`kr-kuku-bar-btn ${mobileActionsOpen ? "active" : ""}`}
                          onClick={() => {
                            setMobileKeyboardOpen(false);
                            setMobileControlCenterInitialPage("main");
                            setMobileActionsOpen(true);
                          }}
                        >
                          <svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round">
                            <rect x="3" y="5" width="18" height="5" rx="2.5" />
                            <circle cx="8" cy="7.5" r="1" fill="currentColor" />
                            <rect x="3" y="14" width="18" height="5" rx="2.5" />
                            <circle cx="16" cy="16.5" r="1" fill="currentColor" />
                          </svg>
                          <span>{t("stage.mobileActions")}</span>
                        </Button>
                      </div>

                      {isLandscapeStage && (toolbarAutoHidden || railCollapsed) && (
                        <Button variant="ghost" size="sm"
                          type="button"
                          className="kr-kuku-rail-reveal-tab kr-kuku-floating-ctl"
                          aria-label={t("stage.expandRailAria")}
                          onClick={() => {
                            setRailCollapsed(false);
                            setToolbarAutoHidden(false);
                          }}
                        >
                          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
                            <polyline points="15 18 9 12 15 6" />
                          </svg>
                        </Button>
                      )}

                      {!isLandscapeStage && toolbarAutoHidden && (
                        <Button variant="ghost" size="sm"
                          type="button"
                          className="kr-kuku-portrait-reveal-pill kr-kuku-floating-ctl"
                          aria-label={t("stage.expandRailAria")}
                          onClick={() => {
                            setToolbarAutoHidden(false);
                          }}
                        >
                          <svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.2" strokeLinecap="round" strokeLinejoin="round">
                            <polyline points="18 15 12 9 6 15" />
                          </svg>
                        </Button>
                      )}
                    </>
                  )}

                  {/* Complete KuKu-Remote Frosted Control Center */}
                  <MobileControlCenter
                    t={t}
                    open={mobileActionsOpen}
                    initialPage={mobileControlCenterInitialPage}
                    onClose={() => {
                      setMobileActionsOpen(false);
                      setMobileControlCenterInitialPage("main");
                    }}
                    backHandlerRef={mobileControlCenterBackRef}
                    activeHost={activeHost}
                    activeTarget={activeTarget}
                    isDesktopTarget={isDesktopTarget}
                    isMacTarget={isMacTarget}
                    switchableTargets={switchableTargets}
                    onSelectTarget={onSelectTarget}
                    onRefreshHosts={onRefreshHosts}
                    onShowToast={onShowToast}
                    streamStats={streamStats}
                    sessionTrafficBytes={sessionTrafficBytes}
                    liveRttMs={liveRttMs}
                    udpFastActive={udpFastActive}
                    activeCodecLabel={activeCodecLabel}
                    liveSpeedKbps={liveSpeedKbps}
                    autoEquilibriumTier={autoEquilibriumTier}
                    pipelineDiag={pipelineDiag}
                    targetFps={targetFps}
                    fpsAuto={fpsAuto}
                    onChangeTargetFps={(fps) => onChangeTargetFps?.(fps)}
                    qualityPreset={qualityPreset}
                    customBitrateMbps={customBitrateMbps}
                    stageScaleMode={stageViewportState.scaleMode}
                    onChangeStageScaleMode={handleStageScaleModeChange}
                    preferYuv444={preferYuv444}
                    liveYuv444={liveYuv444}
                    onTogglePreferYuv444={onTogglePreferYuv444}
                    dataSaver={dataSaver}
                    onToggleDataSaver={onToggleDataSaver}
                    preferredCodec={preferredCodec}
                    supportedCodecs={supportedCodecs}
                    onChangePreferredCodec={onChangePreferredCodec}
                    videoDecoderMode={videoDecoderMode}
                    onChangeVideoDecoderMode={onChangeVideoDecoderMode}
                    onApplyStreamQuality={(preset, mbps) => {
                      if (onApplyStreamQuality) {
                        onApplyStreamQuality(preset, mbps);
                      } else {
                        onChangeQualityPreset?.(preset);
                      }
                    }}
                    mobileNative1To1Zoom={clampedMobile1To1Zoom}
                    isMobileNative1To1={isMobileNative1To1}
                    onToggleMobileNative1To1={handleToggleMobileNative1To1}
                    mobileMatchedScreenLabel={mobileMatchedScreenLabel}
                    onMatchMobileScreenResolution={
                      isDesktopTarget ? handleMatchMobileScreenResolution : undefined
                    }
                    desktopTouchMode={desktopTouchMode}
                    supportsDesktopMultitouch={
                      supportsDesktopMultitouch ??
                      (isDesktopTarget && (activeTarget?.capabilities.input.multitouch_slots ?? 0) > 0)
                    }
                    onChangeDesktopTouchMode={(m) => onChangeDesktopTouchMode?.(m)}
                    floatingMouseVisible={floatingMouseVisible}
                    onToggleFloatingMouse={() => {
                      setFloatingMouseVisible((prev) => {
                        const next = !prev;
                        saveMobileFloatingMouseVisible(next);
                        return next;
                      });
                    }}
                    touchVirtualMouseEnabled={touchVirtualMouseEnabled}
                    onToggleTouchVirtualMouse={() => {
                      setTouchVirtualMouseEnabled((prev) => {
                        const next = !prev;
                        saveTouchVirtualMouseEnabled(next);
                        return next;
                      });
                    }}
                    pointerSpeed={pointerSpeed}
                    onChangePointerSpeed={(s) => onChangePointerSpeed?.(s)}
                    autoHideCursor={autoHideCursor}
                    onToggleAutoHideCursor={() => onToggleAutoHideCursor?.()}
                    smartMacWinMap={smartMacWinMap}
                    macWinKeymapMode={macWinKeymapMode}
                    onToggleSmartMacWinMap={() => onToggleSmartMacWinMap?.()}
                    winToMacModifierMap={winToMacModifierMap}
                    onToggleWinToMacModifierMap={onToggleWinToMacModifierMap}
                    gamepadConnected={gamepadConnected}
                    viewOnlyMode={viewOnlyMode}
                    onToggleViewOnlyMode={() => onToggleViewOnlyMode?.()}
                    landscapeRotated={isLandscapeStage}
                    onToggleRotateScreen={() => onToggleRotateScreen?.()}
                    remoteAudioEnabled={remoteAudioEnabled}
                    onToggleRemoteAudio={() => onToggleRemoteAudio?.()}
                    hostMuted={hostMuted}
                    onToggleHostMuted={() => onToggleHostMuted?.()}
                    restoreSoundOnExit={restoreSoundOnExit}
                    onToggleRestoreSoundOnExit={() => onToggleRestoreSoundOnExit?.()}
                    blackoutEnabled={blackoutEnabled}
                    onToggleBlackout={onToggleBlackout}
                    lockHostOnExit={lockHostOnExit}
                    onToggleLockHostOnExit={() => onToggleLockHostOnExit?.()}
                    autoUnlockEnabled={autoUnlockEnabled}
                    autoUnlockPassword={autoUnlockPassword}
                    onChangeAutoUnlock={(en, pwd) => onChangeAutoUnlock?.(en, pwd)}
                    onTriggerAutoUnlockNow={() => onTriggerAutoUnlockNow?.()}
                    micEnabled={micEnabled}
                    onToggleMic={() => setMicEnabled((v) => !v)}
                    showMicInQuickBar={showMicInQuickBar}
                    onToggleShowMicInQuickBar={() =>
                      setShowMicInQuickBar((v) => saveMobileShowMicInQuickBar(!v))
                    }
                    autoHideToolbar={autoHideToolbar}
                    onToggleAutoHideToolbar={() =>
                      setAutoHideToolbar((v) => saveMobileAutoHideToolbar(!v))
                    }
                    showHudStats={showHudStats}
                    onToggleShowHudStats={handleToggleShowHudStats}
                    edgeShortcutsVisible={edgeShortcutsVisible}
                    onToggleEdgeShortcuts={() =>
                      setEdgeShortcutsVisible((v) => saveMobileEdgeShortcutsVisible(!v))
                    }
                    forceSafeRelay={forceSafeRelay}
                    onToggleForceSafeRelay={() => onToggleForceSafeRelay?.()}
                    onReconnectWithRouteMode={onReconnectWithRouteMode}
                    endpointCandidates={endpointCandidates}
                    endpointDefaultPort={endpointDefaultPort}
                    onReconnectWithEndpoint={onReconnectWithEndpoint}
                    onAddCustomEndpoint={onAddCustomEndpoint}
                    presets={presets}
                    activeKeymap={activeKeymap}
                    onToggleKeymapMaster={() => onToggleKeymapMaster?.()}
                    onSelectPreset={(p) => onSelectPreset?.(p)}
                    touchKeymapStore={touchKeymapStore}
                    activeTouchKeymapPlan={activeTouchKeymapPlan}
                    onToggleTouchKeymap={() =>
                      updateTouchKeymapStore((prev) => ({ ...prev, enabled: !prev.enabled }))
                    }
                    onSelectTouchKeymapPlan={handleSelectTouchKeymapPlan}
                    onChangeTouchKeymapOpacity={(opacity) =>
                      updateTouchKeymapStore((prev) => ({ ...prev, globalOpacity: opacity }))
                    }
                    onChangeTouchKeymapSettings={(patch) =>
                      updateTouchKeymapStore((prev) => ({ ...prev, ...patch }))
                    }
                    onOpenTouchKeymapEditor={() => {
                      setTouchKeymapEditingPlan(activeTouchKeymapPlan);
                      setTouchKeymapEditorOpen(true);
                    }}
                    onOpenTouchKeymapPlans={() => setTouchKeymapDrawerOpen(true)}
                    autoClipboard={autoClipboard}
                    onToggleAutoClipboard={onToggleAutoClipboard}
                    onPushClipboard={onPushClipboard}
                    onPullClipboard={onPullClipboard}
                    onPasteLocalBundleToRemote={onPasteLocalBundleToRemote}
                    hostCursorHidden={hostCursorHidden}
                    onToggleHostCursorHidden={onToggleHostCursorHidden}
                    hiDpiOverride={activeHiDpiOverride}
                    onChangeHiDpiOverride={handleChangeHiDpiOverride}
                    onSyncAppliedDisplayState={handleSyncAppliedDisplayState}
                    savedDisplayResPolicy={activeSavedResPolicy}
                    displayModesRefreshNonce={displayModesRefreshNonce}
                    onRequestDisplayResolution={handleRequestDisplayResolution}
                    onClearDisplayResolutionPolicy={handleClearDisplayResolutionPolicy}
                    onTrackVirtualDisplay={onTrackVirtualDisplay}
                    onUntrackVirtualDisplay={onUntrackVirtualDisplay}
                    onSendKeyCombo={onSendKeyCombo}
                    onSendNav={onSendNav}
                    onResetViewport={onResetViewport}
                    onToggleFullscreen={toggleFullscreen}
                    onEnterMiniWindow={() => onEnterMiniWindow?.()}
                    onOpenFileTransfer={() => onOpenFileTransfer?.()}
                    onOpenPortMapping={onOpenPortMapping}
                    portMappingActiveCount={portMappingActiveCount}
                    onOpenGestureGuide={() => setGestureGuideOpen(true)}
                    onExitKeepBackground={onBackToDevices}
                    onDisconnectSession={() => onDisconnectSession?.()}
                    handoffHold={handoffHold}
                    remoteHostUpdateStatus={remoteHostUpdateStatus}
                    onUpdateRemoteHostUpdateStatus={onUpdateRemoteHostUpdateStatus}
                  />

                  {/* 3-Step Interactive Control Guide */}
                  <MobileGestureGuide
                    t={t}
                    open={gestureGuideOpen}
                    onClose={() => setGestureGuideOpen(false)}
                  />
                </>
              )}
              {touchKeymapEditorOpen && stageWrapRef && (
                <PanelErrorBoundary>
                  <Suspense fallback={null}>
                    <LazyTouchKeymapEditor
                  t={t}
                  plan={touchKeymapEditingPlan ?? activeTouchKeymapPlan}
                  globalOpacity={touchKeymapStore.globalOpacity}
                  globalScale={touchKeymapStore.globalScale}
                  isMacTarget={isMacTarget}
                  capabilities={activeTarget.capabilities.input}
                  cssRotated90={isMobile ? cssRotDeg : 0}
                  stageWrapRef={stageWrapRef}
                  onChangeGlobalOpacity={(opacity) =>
                    updateTouchKeymapStore((prev) => ({ ...prev, globalOpacity: opacity }))
                  }
                  onSave={(savedPlan) => {
                    const effectiveCloudOn = CLOUD_COMPILED_IN && (cloudEnabled ?? true);
                    const signedIn = Boolean(effectiveCloudOn && account?.signed_in);
                    const ownerKey = account?.email?.trim().toLowerCase() || undefined;
                    updateTouchKeymapStore((prev) => ({
                      ...upsertCustomPlan(prev, savedPlan, activeHost?.host_id),
                      enabled: true,
                      controlsVisible: true,
                    }));
                    setTouchKeymapEditorOpen(false);
                    setTouchKeymapEditingPlan(null);
                    if (signedIn && savedPlan.controls.length > 0) {
                      void remoteApi
                        .upsertCloudUserKeymapPlan({
                          id: savedPlan.id,
                          name: savedPlan.name,
                          description: "",
                          category: savedPlan.category,
                          game_tag: "",
                          target_os: "all",
                          control_count: savedPlan.controls.length,
                          plan_json: JSON.stringify(savedPlan),
                        })
                        .then(() => {
                          updateTouchKeymapStore((prev) => ({
                            ...prev,
                            plans: prev.plans.map((p) =>
                              p.id === savedPlan.id
                                ? { ...p, cloudSynced: true, cloudOwner: ownerKey }
                                : p
                            ),
                          }));
                        })
                        .catch(() => {});
                    }
                  }}
                  onCancel={() => {
                    setTouchKeymapEditorOpen(false);
                    setTouchKeymapEditingPlan(null);
                  }}
                />
                  </Suspense>
                </PanelErrorBoundary>
              )}
              {touchKeymapDrawerOpen && (
                <PanelErrorBoundary>
                  <Suspense fallback={null}>
                    <LazyTouchKeymapPlanDrawer
                  t={t}
                  open={touchKeymapDrawerOpen}
                  store={touchKeymapStore}
                  activePlan={activeTouchKeymapPlan}
                  capabilities={activeTarget.capabilities.input}
                  cloudEnabled={CLOUD_COMPILED_IN && (cloudEnabled ?? true)}
                  isSignedIn={Boolean(CLOUD_COMPILED_IN && (cloudEnabled ?? true) && account?.signed_in)}
                  onOpenAuthModal={onOpenAuthModal}
                  onClose={() => setTouchKeymapDrawerOpen(false)}
                  onApplyPlan={(planId) => {
                    handleSelectTouchKeymapPlan(planId);
                    updateTouchKeymapStore((prev) => ({
                      ...prev,
                      enabled: true,
                      controlsVisible: true,
                      activePlanId: planId,
                      planByHost: activeHost?.host_id
                        ? { ...prev.planByHost, [activeHost.host_id]: planId }
                        : prev.planByHost,
                    }));
                  }}
                  onCreateOrClonePlan={(newPlan, openEditor) => {
                    const effectiveCloudOn = CLOUD_COMPILED_IN && (cloudEnabled ?? true);
                    const signedIn = Boolean(effectiveCloudOn && account?.signed_in);
                    const ownerKey = account?.email?.trim().toLowerCase() || undefined;
                    updateTouchKeymapStore((prev) => ({
                      ...upsertCustomPlan(prev, newPlan, activeHost?.host_id),
                      enabled: true,
                    }));
                    if (signedIn && newPlan.controls.length > 0) {
                      void remoteApi
                        .upsertCloudUserKeymapPlan({
                          id: newPlan.id,
                          name: newPlan.name,
                          description: "",
                          category: newPlan.category,
                          game_tag: "",
                          target_os: "all",
                          control_count: newPlan.controls.length,
                          plan_json: JSON.stringify(newPlan),
                        })
                        .then(() => {
                          updateTouchKeymapStore((prev) => ({
                            ...prev,
                            plans: prev.plans.map((p) =>
                              p.id === newPlan.id
                                ? { ...p, cloudSynced: true, cloudOwner: ownerKey }
                                : p
                            ),
                          }));
                        })
                        .catch(() => {});
                    }
                    if (openEditor) {
                      setTouchKeymapDrawerOpen(false);
                      setTouchKeymapEditingPlan(newPlan);
                      setTouchKeymapEditorOpen(true);
                    }
                  }}
                  onEditPlan={(targetPlan) => {
                    setTouchKeymapDrawerOpen(false);
                    setTouchKeymapEditingPlan(targetPlan);
                    setTouchKeymapEditorOpen(true);
                  }}
                  onDeletePlan={(planId) => {
                    const effectiveCloudOn = CLOUD_COMPILED_IN && (cloudEnabled ?? true);
                    const signedIn = Boolean(effectiveCloudOn && account?.signed_in);
                    updateTouchKeymapStore((prev) => deleteCustomPlan(prev, planId));
                    if (signedIn) {
                      void remoteApi.deleteCloudUserKeymapPlan(planId).catch(() => {});
                    }
                  }}
                  onImportPlan={(importedPlan) => {
                    const effectiveCloudOn = CLOUD_COMPILED_IN && (cloudEnabled ?? true);
                    const signedIn = Boolean(effectiveCloudOn && account?.signed_in);
                    const ownerKey = account?.email?.trim().toLowerCase() || undefined;
                    updateTouchKeymapStore((prev) => ({
                      ...upsertCustomPlan(prev, importedPlan, activeHost?.host_id),
                      enabled: true,
                      controlsVisible: true,
                    }));
                    setTouchKeymapDrawerOpen(false);
                    if (signedIn && importedPlan.controls.length > 0) {
                      void remoteApi
                        .upsertCloudUserKeymapPlan({
                          id: importedPlan.id,
                          name: importedPlan.name,
                          description: "",
                          category: importedPlan.category,
                          game_tag: "",
                          target_os: "all",
                          control_count: importedPlan.controls.length,
                          plan_json: JSON.stringify(importedPlan),
                        })
                        .then(() => {
                          updateTouchKeymapStore((prev) => ({
                            ...prev,
                            plans: prev.plans.map((p) =>
                              p.id === importedPlan.id
                                ? { ...p, cloudSynced: true, cloudOwner: ownerKey }
                                : p
                            ),
                          }));
                        })
                        .catch(() => {});
                    }
                  }}
                  onMergeCloudPlans={(remotePlans) => {
                    const ownerKey = account?.email?.trim().toLowerCase() || undefined;
                    const cleanPlans: TouchKeymapPlan[] = [];
                    for (let i = 0; i < remotePlans.length; i += 1) {
                      const sanitized = sanitizeTouchKeymapPlan(remotePlans[i], {
                        preserveBuiltin: false,
                      });
                      if (sanitized) {
                        cleanPlans.push({
                          ...sanitized,
                          cloudSynced: true,
                          ...(ownerKey ? { cloudOwner: ownerKey } : {}),
                        });
                      }
                    }
                    updateTouchKeymapStore((prev) =>
                      mergeCloudKeymapPlansIntoStore(prev, cleanPlans)
                    );
                  }}
                />
                  </Suspense>
                </PanelErrorBoundary>
              )}
            </>
          );
        })()
      ) : pendingConnect ? (
        <div {...panelNavigation} className="ku-stage-entry">
          <Button type="button" variant="ghost" className="kr-kuku-floating-ctl justify-self-start"
            onClick={() => (onCancelPendingConnect ?? onBackToDevices)()}>
            <ArrowLeft />{t("stage.backToDevicesShort")}
          </Button>
          <Card className="ku-stage-status">
            <div className="flex min-w-0 items-center gap-3">
              <KukuLogo size={38} />
              <div className="min-w-0">
                <h2 className="truncate text-base font-semibold" title={pendingConnect.label}>
                  {pendingConnect.label}
                </h2>
                {pendingConnect.subtitle && (
                  <div className="text-xs text-muted-foreground">{pendingConnect.subtitle}</div>
                )}
              </div>
            </div>
            <ol aria-label={t("desk.stageDetails")} className="grid gap-3 border-t border-border pt-3 text-sm text-muted-foreground">
              <li><Check />{t("proHome.connStep1")}</li>
              <li aria-current="step" className="font-medium text-foreground">
                <Loader2 className="animate-spin" />{t("proHome.connStep2")}
              </li>
              <li><Circle />{t("proHome.connStep3")}</li>
              <li><Circle />{t("proHome.connStep4")}</li>
            </ol>
            <p role="status" className="text-xs text-muted-foreground">{t("stage.fastConnectingHint")}</p>
            <div className="flex flex-wrap items-center justify-center gap-2">
              {pendingSlowHint && Boolean(pendingConnect.hostId) && onOpenEndpointSwitchForPending && (
                <Button
                  type="button"
                  variant="secondary"
                  onClick={onOpenEndpointSwitchForPending}
                >
                  {t("endpointSwitch.slowConnectSwitchBtn")}
                </Button>
              )}
              <Button type="button" variant="outline" onClick={() => (onCancelPendingConnect ?? onBackToDevices)()}>
                {t("stage.cancelConnectBtn")}
              </Button>
            </div>
          </Card>
        </div>
      ) : (
        <div {...panelNavigation} className="ku-stage-entry items-center">
          <Card className="ku-stage-status">
            <KukuLogo size={38} />
            <h2 className="text-lg font-semibold tracking-tight">{t("stage.emptyTitle")}</h2>
            <p className="text-sm text-muted-foreground">{t("stage.emptyDesc")}</p>
            <Button type="button" onClick={onBackToDevices}>{t("stage.openManagerBtn")}</Button>
          </Card>
        </div>
      )}
      <DisplayResolutionScopeModal
        t={t}
        open={pendingResScopeSpec != null}
        spec={pendingResScopeSpec}
        currentSavedPolicy={activeSavedResPolicy}
        busy={applyingResScope}
        onSelectScope={(scope) => {
          if (pendingResScopeSpec) {
            void executeDisplayResolutionWithScope(pendingResScopeSpec, scope);
          }
        }}
        onCancel={() => {
          if (!applyingResScope) {
            setPendingResScopeSpec(null);
          }
        }}
      />
      <StageCanvasRecorderOverlay
        t={t}
        canvasRef={canvasRef}
        hasFirstFrame={hasFirstFrame}
        targetName={activeTarget?.name || activeHost?.host_name || "KuKu"}
        onShowToast={onShowToast}
      />
    </main>
  );
}

function StageCanvasRecorderOverlay({
  t,
  canvasRef,
  hasFirstFrame,
  targetName,
  onShowToast,
}: {
  t: (key: string, params?: Record<string, string | number>) => string;
  canvasRef: RefObject<HTMLCanvasElement | null>;
  hasFirstFrame: boolean;
  targetName: string;
  onShowToast?: (msg: string) => void;
}) {
  const [recording, setRecording] = useState(false);
  const [elapsedSec, setElapsedSec] = useState(0);
  const recorderRef = useRef<MediaRecorder | null>(null);
  const chunksRef = useRef<Blob[]>([]);
  const pendingAutoStartRef = useRef(false);

  const stopAndSaveRecording = () => {
    const rec = recorderRef.current;
    if (rec && rec.state !== "inactive") {
      rec.stop();
    }
    recorderRef.current = null;
    setRecording(false);
  };

  const startRecordingNow = () => {
    const canvas = canvasRef.current;
    if (!canvas || typeof MediaRecorder === "undefined" || typeof canvas.captureStream !== "function") {
      onShowToast?.(t("bento.recordUnsupportedToast"));
      return;
    }
    if (recorderRef.current && recorderRef.current.state !== "inactive") return;
    try {
      const stream = canvas.captureStream(30);
      const mimeCandidates = [
        "video/webm;codecs=vp9",
        "video/webm;codecs=vp8",
        "video/webm",
        "video/mp4",
      ];
      const chosenMime =
        mimeCandidates.find((m) =>
          typeof MediaRecorder.isTypeSupported === "function"
            ? MediaRecorder.isTypeSupported(m)
            : false
        ) || "";
      const recorder = chosenMime
        ? new MediaRecorder(stream, { mimeType: chosenMime })
        : new MediaRecorder(stream);
      chunksRef.current = [];
      recorder.ondataavailable = (ev) => {
        if (ev.data && ev.data.size > 0) {
          chunksRef.current.push(ev.data);
        }
      };
      recorder.onstop = () => {
        const mime = recorder.mimeType || chosenMime || "video/webm";
        const ext = mime.includes("mp4") ? "mp4" : "webm";
        const blob = new Blob(chunksRef.current, { type: mime });
        chunksRef.current = [];
        if (blob.size > 0 && typeof document !== "undefined") {
          const url = URL.createObjectURL(blob);
          const safe = targetName.replace(/[^a-zA-Z0-9\u4e00-\u9fa5_-]+/g, "_");
          const stamp = new Date().toISOString().replace(/[:.]/g, "-").slice(0, 19);
          const a = document.createElement("a");
          a.href = url;
          a.download = `KuKu_Record_${safe}_${stamp}.${ext}`;
          a.style.display = "none";
          document.body.appendChild(a);
          a.click();
          window.setTimeout(() => {
            a.remove();
            URL.revokeObjectURL(url);
          }, 2000);
          onShowToast?.(t("bento.recordSavedToast"));
        }
      };
      recorder.start(1000);
      recorderRef.current = recorder;
      setElapsedSec(0);
      setRecording(true);
      onShowToast?.(t("bento.recordStartedToast"));
    } catch (e) {
      onShowToast?.(String(e));
    }
  };

  useEffect(() => {
    if (typeof window === "undefined") return;
    try {
      const raw = window.localStorage.getItem("kuku-remote-next-record");
      if (raw) {
        const ts = Number(raw);
        window.localStorage.removeItem("kuku-remote-next-record");
        if (Number.isFinite(ts) && Date.now() - ts < 15_000) {
          pendingAutoStartRef.current = true;
        }
      }
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    if (pendingAutoStartRef.current && hasFirstFrame) {
      pendingAutoStartRef.current = false;
      startRecordingNow();
    }
  });

  useEffect(() => {
    if (!recording) return;
    const id = window.setInterval(() => setElapsedSec((s) => s + 1), 1000);
    return () => window.clearInterval(id);
  }, [recording]);

  useEffect(() => {
    return () => {
      if (recorderRef.current && recorderRef.current.state !== "inactive") {
        recorderRef.current.stop();
      }
    };
  }, []);

  if (!recording) return null;

  const mm = String(Math.floor(elapsedSec / 60)).padStart(2, "0");
  const ss = String(elapsedSec % 60).padStart(2, "0");

  return (
    <div
      style={{
        position: "fixed",
        top: 52,
        right: 16,
        zIndex: 90,
        display: "inline-flex",
        alignItems: "center",
        gap: 8,
        padding: "5px 10px",
        borderRadius: 999,
        background: "rgba(15, 23, 42, 0.86)",
        border: "1px solid rgba(239, 68, 68, 0.55)",
        color: "#ffffff",
        fontSize: 12,
        fontWeight: 600,
        backdropFilter: "blur(8px)",
        boxShadow: "0 4px 14px rgba(0, 0, 0, 0.35)",
      }}
    >
      <span
        style={{
          width: 8,
          height: 8,
          borderRadius: 999,
          background: "#ef4444",
          display: "inline-block",
        }}
      />
      <span style={{ fontVariantNumeric: "tabular-nums" }}>
        REC {mm}:{ss}
      </span>
      <Button variant="ghost" size="sm"
        type="button"
        onClick={stopAndSaveRecording}
        style={{
          border: "none",
          borderRadius: 999,
          background: "#ef4444",
          color: "#ffffff",
          fontSize: 11,
          fontWeight: 700,
          padding: "2px 9px",
          cursor: "pointer",
        }}
      >
        {t("bento.recordStopSaveBtn")}
      </Button>
    </div>
  );
}
