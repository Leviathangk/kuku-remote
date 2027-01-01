import { panelNavigation } from "./stagePanelKeys";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import { Switch } from "@/components/ui/switch";
import {
  ArrowDown, ArrowLeft, ArrowRightLeft, ArrowUp, BookOpen, ChevronRight, Command, Download, Eye, Folder,
  Keyboard, LayoutGrid, LogOut, Maximize, Mic, Monitor, Pencil, PictureInPicture2,
  Plus, Power, RotateCw, ShieldAlert, ShieldCheck, Signal, Trash2, Unplug, Volume2, VolumeX, X,
} from "lucide-react";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { capturePointerSafe, isWebControllerRuntime, remoteApi } from "../api/remote";
import { KrSelect } from "./KrSelect";
import { supportsCaptureExcludedPrivacyBlackout } from "../types/remote";
import type {
  BuiltinKeymapSummary,
  ConnectedHostView,
  KeymapProfile,
  PipelineDiagnostics,
  RemoteDisplayModesView,
  RemoteHostUpdateStatus,
  RemoteTargetSummary,
  StreamQualityPreset,
} from "../types/remote";
import type { DesktopTouchMode } from "../utils/kukuDesktopInput";
import type { StageScaleMode } from "../utils/stageViewportEngine";
import type {
  PreferredVideoCodec,
  VideoDecoderMode,
} from "../utils/stageViewportPreferences";
import { localizeRemoteError } from "../utils/errorLocalizer";
import {
  DEFAULT_DESKTOP_FALLBACK_MODES,
  mergeMobileResolutionModes,
} from "../utils/mobileDisplayResolution";
import {
  formatCleanPeerAddr,
  formatHostEncryptionDetail,
  formatHostEncryptionShortLabel,
  formatStageConnectionMode,
  isHostDirectWanP2p,
  isHostOnLan,
  resolveHostTransportTier,
  resolveStageTransportBadge,
} from "../utils/lanTransport";
import {
  type TouchKeymapPlan,
  type TouchKeymapStoreState,
} from "../utils/touchKeymapSchema";
import {
  computeMatchedSecondDisplayResolution,
  shouldAutoEnableHiDpi,
} from "../utils/secondDisplayEligibility";
import type {
  DisplayResolutionRequestSpec,
  SavedDisplayResolutionPolicy,
} from "../utils/displayResolutionPolicy";
import {
  clearSavedDisplaySystemScale,
  getSavedDisplaySystemScale,
  saveDisplaySystemScale,
  subscribeDisplaySystemScaleChanges,
} from "../utils/displaySystemScalePolicy";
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
  computeToggleLockHideTopBarPatch,
  DEFAULT_WIN_TO_MAC_MODIFIER_MAP,
  detectWinToMacModifierPreset,
  loadStageShortcutPreferences,
  saveStageShortcutPreferences,
  STAGE_PREFS_STORAGE_KEY,
  STAGE_PREFS_SYNC_EVENT,
  type MacWinKeymapMode,
  type MobileStageOrientationMode,
  type StageShortcutPreferences,
  type StageTopBarMode,
  type WinToMacModifierMap,
} from "../utils/stageViewportPreferences";
import { isLocalMacClient } from "../utils/hidKeyMap";
import {
  MAX_CUSTOM_REMOTE_COMBOS,
  deleteCustomRemoteCombo,
  formatRemoteComboForDisplay,
  reorderCustomRemoteCombos,
  upsertCustomRemoteCombo,
  type CustomRemoteComboItem,
} from "../utils/customRemoteCombos";
import { CustomRemoteComboEditor } from "./CustomRemoteComboEditor";
import { AnimatedSheetStage } from "./AnimatedSheetStage";
import {
  resolveControlCenterPageDepth,
  resolveSheetSubmenuMotion,
} from "../utils/mobileNavMotion";

export type ControlCenterPage =
  | "main"
  | "display"
  | "security"
  | "peripherals"
  | "more"
  | "network"
  | "shortcuts"
  | "host_ota"
  | "touch_keymap_settings";

interface MobileControlCenterProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  open: boolean;
  initialPage?: ControlCenterPage;
  onClose: () => void;
  activeHost: ConnectedHostView;
  activeTarget: RemoteTargetSummary;
  isDesktopTarget: boolean;
  isMacTarget: boolean;
  switchableTargets: Array<{ host: ConnectedHostView; target: RemoteTargetSummary }>;
  onSelectTarget: (host: ConnectedHostView, target: RemoteTargetSummary) => void;
  onRefreshHosts?: () => Promise<void> | void;
  onShowToast?: (msg: string) => void;
  streamStats: { fps: number; w: number; h: number };
  sessionTrafficBytes: number;
  liveRttMs: number;
  udpFastActive?: boolean;
  activeCodecLabel?: string;
  liveSpeedKbps?: number;
  autoEquilibriumTier?: number;
  pipelineDiag?: PipelineDiagnostics;
  targetFps: number;
  fpsAuto?: boolean;
  onChangeTargetFps: (fps: number | null) => void;
  qualityPreset: StreamQualityPreset;
  customBitrateMbps: number | null;
  onApplyStreamQuality: (preset: StreamQualityPreset, customMbps: number | null) => void;
  stageScaleMode?: StageScaleMode;
  onChangeStageScaleMode?: (mode: StageScaleMode, options?: { transient?: boolean }) => void;
  preferYuv444?: boolean;
  liveYuv444?: boolean;
  onTogglePreferYuv444?: () => void;
  dataSaver?: boolean;
  onToggleDataSaver?: () => void;
  preferredCodec?: PreferredVideoCodec;
  supportedCodecs?: { h264: boolean; hevc: boolean; av1: boolean; vp9: boolean };
  onChangePreferredCodec?: (codec: PreferredVideoCodec) => void;
  videoDecoderMode?: VideoDecoderMode;
  onChangeVideoDecoderMode?: (mode: VideoDecoderMode) => void;
  mobileNative1To1Zoom?: number;
  isMobileNative1To1?: boolean;
  onToggleMobileNative1To1?: () => void;
  mobileMatchedScreenLabel?: string;
  onMatchMobileScreenResolution?: () => Promise<void> | void;
  desktopTouchMode: DesktopTouchMode;
  supportsDesktopMultitouch?: boolean;
  onChangeDesktopTouchMode: (mode: DesktopTouchMode) => void;
  touchVirtualMouseEnabled?: boolean;
  onToggleTouchVirtualMouse?: () => void;
  floatingMouseVisible: boolean;
  onToggleFloatingMouse: () => void;
  pointerSpeed: number;
  onChangePointerSpeed: (v: number) => void;
  autoHideCursor: boolean;
  onToggleAutoHideCursor: () => void;
  smartMacWinMap: boolean;
  macWinKeymapMode?: MacWinKeymapMode;
  onToggleSmartMacWinMap: () => void;
  winToMacModifierMap?: WinToMacModifierMap;
  onToggleWinToMacModifierMap?: () => void;
  gamepadConnected: boolean;
  viewOnlyMode: boolean;
  onToggleViewOnlyMode: () => void;
  landscapeRotated: boolean;
  onToggleRotateScreen: () => void;
  remoteAudioEnabled?: boolean;
  onToggleRemoteAudio?: () => void;
  hostMuted: boolean;
  onToggleHostMuted: () => void;
  restoreSoundOnExit: boolean;
  onToggleRestoreSoundOnExit: () => void;
  blackoutEnabled: boolean;
  onToggleBlackout?: () => void;
  lockHostOnExit: boolean;
  onToggleLockHostOnExit: () => void;
  autoUnlockEnabled: boolean;
  autoUnlockPassword: string;
  onChangeAutoUnlock: (enabled: boolean, password: string) => void;
  onTriggerAutoUnlockNow: () => void;
  micEnabled: boolean;
  onToggleMic: () => void;
  showMicInQuickBar: boolean;
  onToggleShowMicInQuickBar: () => void;
  autoHideToolbar: boolean;
  onToggleAutoHideToolbar: () => void;
  showHudStats?: boolean;
  onToggleShowHudStats?: () => void;
  edgeShortcutsVisible: boolean;
  onToggleEdgeShortcuts: () => void;
  forceSafeRelay: boolean;
  onToggleForceSafeRelay: () => void;
  onReconnectWithRouteMode?: (deviceId: string, nextMode: DeviceRouteModeOverride) => void;
  endpointCandidates?: DeviceEndpointCandidate[];
  endpointDefaultPort?: number;
  onReconnectWithEndpoint?: (deviceId: string, payload: EndpointSelectionPayload) => void;
  onAddCustomEndpoint?: (hostId: string, addr: string) => Promise<void> | void;
  presets: BuiltinKeymapSummary[];
  activeKeymap: KeymapProfile | null;
  onToggleKeymapMaster: () => void;
  onSelectPreset: (p: BuiltinKeymapSummary) => void;
  touchKeymapStore?: TouchKeymapStoreState;
  activeTouchKeymapPlan?: TouchKeymapPlan;
  onToggleTouchKeymap?: () => void;
  onSelectTouchKeymapPlan?: (planId: string) => void;
  onChangeTouchKeymapOpacity?: (opacity: number) => void;
  onChangeTouchKeymapSettings?: (
    patch: Partial<
      Pick<
        TouchKeymapStoreState,
        "globalOpacity" | "globalScale" | "cameraSens" | "pinchZoomEnabled" | "hapticEnabled"
      >
    >
  ) => void;
  onOpenTouchKeymapEditor?: () => void;
  onOpenTouchKeymapPlans?: () => void;
  autoClipboard: boolean;
  onToggleAutoClipboard?: () => void;
  onPushClipboard: () => void;
  onPullClipboard: () => void;
  onPasteLocalBundleToRemote?: () => void;
  hostCursorHidden?: boolean;
  onToggleHostCursorHidden?: () => void;
  hiDpiOverride?: boolean;
  onChangeHiDpiOverride?: (enabled: boolean) => void;
  onSyncAppliedDisplayState?: (info: {
    width: number;
    height: number;
    hiDpi: boolean;
    supportsHiDpi?: boolean;
  }) => void;
  savedDisplayResPolicy?: SavedDisplayResolutionPolicy | null;
  displayModesRefreshNonce?: number;
  onRequestDisplayResolution?: (spec: DisplayResolutionRequestSpec) => void;
  onClearDisplayResolutionPolicy?: () => void;
  onTrackVirtualDisplay?: (hostId: string, targetId: string) => void;
  onUntrackVirtualDisplay?: (hostId: string, targetId: string) => void;
  onSendKeyCombo?: (combo: string) => void;
  onSendNav: (
    nav: "back" | "home" | "recents" | "vol_up" | "vol_down" | "rotate" | "wake" | "lock"
  ) => void;
  onResetViewport?: () => void;
  onToggleFullscreen: () => void;
  onEnterMiniWindow: () => void;
  onOpenFileTransfer?: () => void;
  onOpenPortMapping?: () => void;
  portMappingActiveCount?: number;
  onOpenGestureGuide: () => void;
  onExitKeepBackground: () => void;
  onDisconnectSession: () => void;
  handoffHold?: { newVersion: string; reconnected: boolean } | null;
  remoteHostUpdateStatus?: RemoteHostUpdateStatus | null;
  onUpdateRemoteHostUpdateStatus?: (status: RemoteHostUpdateStatus) => void;
  backHandlerRef?: { current: (() => boolean) | null };
}

function isAllDisplaysTarget(target: RemoteTargetSummary): boolean {
  const norm = target.id.trim().toLowerCase();
  return norm === "all" || norm === "desktop-all";
}

function ToggleSwitch({ label, checked, onChange }: {
  label: string;
  checked: boolean;
  onChange: () => void;
}) {
  return <Switch aria-label={label} checked={checked} onCheckedChange={() => onChange()} />;
}

function InteractiveRangeSlider({
  label,
  value,
  min,
  max,
  step,
  onCommit,
}: {
  label: string;
  value: number;
  min: number;
  max: number;
  step: number;
  onCommit: (next: number) => void;
}) {
  const [draft, setDraft] = useState<number>(value);
  const draggingRef = useRef(false);
  const trackRef = useRef<HTMLDivElement | null>(null);
  const lastEmitAtRef = useRef(0);

  useEffect(() => {
    if (!draggingRef.current) {
      setDraft(value);
    }
  }, [value]);

  const snapValue = (raw: number) => {
    const clamped = Math.min(max, Math.max(min, raw));
    const snapped = Math.round((clamped - min) / step) * step + min;
    const inv = Math.round(1 / step) || 20;
    return Math.min(max, Math.max(min, Math.round(snapped * inv) / inv));
  };

  const computeFromClient = (clientX: number, clientY: number) => {
    const el = trackRef.current;
    if (!el) return draft;
    const rect = el.getBoundingClientRect();
    const isRotatedVertical = rect.height > rect.width * 1.4;
    const ratio = isRotatedVertical
      ? (clientY - rect.top) / Math.max(1, rect.height)
      : (clientX - rect.left) / Math.max(1, rect.width);
    return snapValue(min + Math.min(1, Math.max(0, ratio)) * (max - min));
  };

  const pct = Math.min(100, Math.max(0, ((draft - min) / Math.max(0.0001, max - min)) * 100));

  const stepBy = (delta: number) => {
    const next = snapValue(draft + delta);
    setDraft(next);
    onCommit(next);
  };

  return (
    <div
      className="kr-kuku-floating-ctl"
      style={{ display: "flex", alignItems: "center", gap: 8, width: "100%", userSelect: "none" }}
      onPointerDown={(e) => e.stopPropagation()}
    >
      <Button variant="outline" size="sm"
        type="button"
        className="kr-btn"
        style={{ width: 28, minWidth: 28, height: 28, minHeight: 28, padding: 0, fontSize: 15, fontWeight: 700 }}
        onClick={() => stepBy(-step * 2)}
      >
        −
      </Button>
      <div
        ref={trackRef}
        tabIndex={0}
        onKeyDown={(event) => {
          const delta = event.key === "ArrowLeft" || event.key === "ArrowDown" ? -step :
            event.key === "ArrowRight" || event.key === "ArrowUp" ? step : 0;
          if (!delta || event.altKey || event.ctrlKey || event.metaKey) return;
          event.preventDefault();
          event.stopPropagation();
          stepBy(delta);
        }}
        role="slider"
        aria-label={label}
        aria-valuemin={min}
        aria-valuemax={max}
        aria-valuenow={draft}
        style={{
          flex: 1,
          height: 32,
          display: "flex",
          alignItems: "center",
          position: "relative",
          cursor: "pointer",
          touchAction: "none",
        }}
        onPointerDown={(e) => {
          e.stopPropagation();
          e.preventDefault();
          draggingRef.current = true;
          capturePointerSafe(e.currentTarget, e.pointerId);
          const next = computeFromClient(e.clientX, e.clientY);
          setDraft(next);
          lastEmitAtRef.current = Date.now();
          onCommit(next);
        }}
        onPointerMove={(e) => {
          if (!draggingRef.current) return;
          e.stopPropagation();
          const next = computeFromClient(e.clientX, e.clientY);
          setDraft(next);
          const now = Date.now();
          if (now - lastEmitAtRef.current >= 90) {
            lastEmitAtRef.current = now;
            onCommit(next);
          }
        }}
        onPointerUp={(e) => {
          if (!draggingRef.current) return;
          e.stopPropagation();
          draggingRef.current = false;
          const next = computeFromClient(e.clientX, e.clientY);
          setDraft(next);
          onCommit(next);
        }}
        onPointerCancel={(e) => {
          if (!draggingRef.current) return;
          e.stopPropagation();
          draggingRef.current = false;
          onCommit(draft);
        }}
      >
        <div
          style={{
            width: "100%",
            height: 6,
            borderRadius: 999,
            background: "var(--input)",
            position: "relative",
            overflow: "hidden",
          }}
        >
          <div
            style={{
              width: `${pct}%`,
              height: "100%",
              borderRadius: 999,
              background: "var(--primary)",
            }}
          />
        </div>
        <div
          style={{
            position: "absolute",
            left: `${pct}%`,
            top: "50%",
            width: 18,
            height: 18,
            borderRadius: 999,
            background: "var(--background)",
            border: "2.5px solid var(--primary)",
            boxShadow: "0 2px 8px rgb(0 0 0 / .14)",
            transform: "translate(-50%, -50%)",
            pointerEvents: "none",
          }}
        />
      </div>
      <Button variant="outline" size="sm"
        type="button"
        className="kr-btn"
        style={{ width: 28, minWidth: 28, height: 28, minHeight: 28, padding: 0, fontSize: 15, fontWeight: 700 }}
        onClick={() => stepBy(step * 2)}
      >
        +
      </Button>
    </div>
  );
}

export function MobileControlCenter(props: MobileControlCenterProps) {
  const {
    t,
    open,
    onClose,
    activeHost,
    activeTarget,
    isDesktopTarget,
    isMacTarget,
    switchableTargets,
    onSelectTarget,
    onRefreshHosts,
    onShowToast,
    streamStats,
    sessionTrafficBytes,
    liveRttMs,
    udpFastActive = false,
    activeCodecLabel = "HEVC / H.264",
    liveSpeedKbps = 0,
    autoEquilibriumTier = 1,
    pipelineDiag,
    targetFps,
    fpsAuto = true,
    onChangeTargetFps,
    qualityPreset,
    customBitrateMbps,
    onApplyStreamQuality,
    stageScaleMode = "adaptive",
    onChangeStageScaleMode,
    preferYuv444 = false,
    liveYuv444 = false,
    onTogglePreferYuv444,
    dataSaver = false,
    onToggleDataSaver,
    preferredCodec = "auto",
    supportedCodecs,
    onChangePreferredCodec,
    videoDecoderMode = "auto",
    onChangeVideoDecoderMode,
    mobileNative1To1Zoom = 1,
    isMobileNative1To1 = false,
    onToggleMobileNative1To1,
    mobileMatchedScreenLabel,
    onMatchMobileScreenResolution,
    desktopTouchMode,
    supportsDesktopMultitouch = false,
    onChangeDesktopTouchMode,
    touchVirtualMouseEnabled = true,
    onToggleTouchVirtualMouse,
    floatingMouseVisible,
    onToggleFloatingMouse,
    pointerSpeed,
    onChangePointerSpeed,
    autoHideCursor,
    onToggleAutoHideCursor,
    smartMacWinMap,
    macWinKeymapMode,
    onToggleSmartMacWinMap,
    winToMacModifierMap,
    onToggleWinToMacModifierMap,
    gamepadConnected,
    viewOnlyMode,
    onToggleViewOnlyMode,
    landscapeRotated,
    onToggleRotateScreen,
    remoteAudioEnabled = true,
    onToggleRemoteAudio,
    hostMuted,
    onToggleHostMuted,
    restoreSoundOnExit,
    onToggleRestoreSoundOnExit,
    blackoutEnabled,
    onToggleBlackout,
    lockHostOnExit,
    onToggleLockHostOnExit,
    autoUnlockEnabled,
    autoUnlockPassword,
    onChangeAutoUnlock,
    onTriggerAutoUnlockNow,
    micEnabled,
    onToggleMic,
    showMicInQuickBar,
    onToggleShowMicInQuickBar,
    autoHideToolbar,
    onToggleAutoHideToolbar,
    showHudStats = false,
    onToggleShowHudStats,
    edgeShortcutsVisible,
    onToggleEdgeShortcuts,
    forceSafeRelay: _forceSafeRelay,
    onToggleForceSafeRelay: _onToggleForceSafeRelay,
    onReconnectWithRouteMode,
    endpointCandidates = [],
    endpointDefaultPort = 17582,
    onReconnectWithEndpoint,
    onAddCustomEndpoint,
    presets,
    activeKeymap,
    onToggleKeymapMaster,
    onSelectPreset,
    touchKeymapStore,
    activeTouchKeymapPlan,
    onToggleTouchKeymap,
    onSelectTouchKeymapPlan: _onSelectTouchKeymapPlan,
    onChangeTouchKeymapOpacity,
    onChangeTouchKeymapSettings,
    onOpenTouchKeymapEditor,
    onOpenTouchKeymapPlans,
    autoClipboard,
    onToggleAutoClipboard,
    onPushClipboard,
    onPullClipboard,
    onPasteLocalBundleToRemote,
    hostCursorHidden = false,
    onToggleHostCursorHidden,
    hiDpiOverride,
    onChangeHiDpiOverride,
    onSyncAppliedDisplayState,
    savedDisplayResPolicy = null,
    displayModesRefreshNonce = 0,
    onRequestDisplayResolution,
    onClearDisplayResolutionPolicy,
    onTrackVirtualDisplay,
    onUntrackVirtualDisplay,
    onSendKeyCombo,
    onSendNav,
    onResetViewport,
    onToggleFullscreen,
    onEnterMiniWindow,
    onOpenFileTransfer,
    onOpenPortMapping,
    portMappingActiveCount = 0,
    onOpenGestureGuide,
    onExitKeepBackground,
    onDisconnectSession,
    handoffHold = null,
    remoteHostUpdateStatus = null,
    onUpdateRemoteHostUpdateStatus,
    backHandlerRef,
    initialPage = "main",
  } = props;

  const [page, setPage] = useState<ControlCenterPage>(initialPage);
  const [crcManageMode, setCrcManageMode] = useState(false);
  const [crcEditorOpen, setCrcEditorOpen] = useState(false);
  const currentSheetDepth = resolveControlCenterPageDepth(page, crcEditorOpen);
  const prevSheetDepthRef = useRef<number>(currentSheetDepth);
  const sheetMotionDir = open
    ? resolveSheetSubmenuMotion(prevSheetDepthRef.current, currentSheetDepth)
    : "none";
  useEffect(() => {
    prevSheetDepthRef.current = currentSheetDepth;
  }, [currentSheetDepth, open]);
  const [crcEditingItem, setCrcEditingItem] = useState<CustomRemoteComboItem | null>(null);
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
    if (!open || page !== "host_ota") {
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
        // Silent auto-check failure; user can still tap manual check for explicit feedback.
      })
      .finally(() => {
        if (hostOtaCheckSeqRef.current === seq) {
          setCheckingHostOta(false);
        }
      });
  }, [
    open,
    page,
    activeHost?.host_id,
    activeHost?.supports_remote_ota,
    activeHost?.connected,
    remoteHostUpdateStatus,
    triggeringHostOta,
    handoffHold,
    onUpdateRemoteHostUpdateStatus,
  ]);
  useEffect(() => {
    if (!open || page !== "host_ota") {
      observedHostOtaRef.current = false;
      return;
    }
    if (isRemoteHostOtaActive(remoteHostUpdateStatus) || triggeringHostOta || handoffHold) {
      observedHostOtaRef.current = true;
      return;
    }
    if (observedHostOtaRef.current && isRemoteHostOtaDone(remoteHostUpdateStatus)) {
      observedHostOtaRef.current = false;
      setPage("main");
      onClose();
    }
  }, [open, page, remoteHostUpdateStatus, triggeringHostOta, handoffHold, onClose]);
  const [exportingHostLogs, setExportingHostLogs] = useState(false);
  const handleExportHostLogs = () => {
    if (exportingHostLogs || !activeHost?.connected || !activeHost?.host_id) return;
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
  };
  const [qualityTab, setQualityTab] = useState<"preset" | "custom">(
    customBitrateMbps != null ? "custom" : "preset"
  );
  const [displayModesInfo, setDisplayModesInfo] = useState<RemoteDisplayModesView | null>(null);
  const [switchingDisplayRes, setSwitchingDisplayRes] = useState(false);
  const [virtualDispBusy, setVirtualDispBusy] = useState(false);
  const [virtualDispHiDpi, setVirtualDispHiDpi] = useState<boolean>(() =>
    shouldAutoEnableHiDpi(isMacTarget)
  );
  const [virtualDispHiDpiTouched, setVirtualDispHiDpiTouched] = useState(false);
  const [systemScalePolicyRev, setSystemScalePolicyRev] = useState(0);
  const [systemScalePersistEnabled, setSystemScalePersistEnabled] = useState(true);
  const [stagePrefs, setStagePrefs] = useState<StageShortcutPreferences>(() =>
    loadStageShortcutPreferences()
  );
  const [routeModeOverride, setRouteModeOverride] = useState<DeviceRouteModeOverride>(() =>
    activeHost?.host_id ? getDeviceRouteModeOverride(activeHost.host_id) : "inherit"
  );
  const [preferredEndpoint, setPreferredEndpoint] = useState<string | null>(() =>
    activeHost?.host_id ? getDevicePreferredEndpoint(activeHost.host_id) : null
  );

  useEffect(() => {
    const hid = activeHost?.host_id ?? "";
    setRouteModeOverride(hid ? getDeviceRouteModeOverride(hid) : "inherit");
    setPreferredEndpoint(hid ? getDevicePreferredEndpoint(hid) : null);
    const onRouteChange = (ev: Event) => {
      const detail = (ev as CustomEvent<{ deviceId?: string; mode?: DeviceRouteModeOverride }>)
        .detail;
      if (hid && detail?.deviceId === hid && detail.mode) {
        setRouteModeOverride(detail.mode);
      }
    };
    window.addEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, onRouteChange);
    const unsubEp = subscribeDevicePreferredEndpoints(() => {
      setPreferredEndpoint(hid ? getDevicePreferredEndpoint(hid) : null);
      setRouteModeOverride(hid ? getDeviceRouteModeOverride(hid) : "inherit");
    });
    return () => {
      window.removeEventListener(DEVICE_ROUTE_OVERRIDE_EVENT, onRouteChange);
      unsubEp();
    };
  }, [activeHost?.host_id]);

  const handleSelectRouteMode = (nextMode: DeviceRouteModeOverride) => {
    const hid = activeHost?.host_id;
    if (!hid) return;
    if (onReconnectWithRouteMode) {
      onReconnectWithRouteMode(hid, nextMode);
    } else {
      setDeviceRouteModeOverride(hid, nextMode);
      setRouteModeOverride(nextMode);
      if (nextMode === "force_relay") {
        setPreferredEndpoint(null);
      }
      onShowToast?.(t("bento.routeModeSavedReconnectToast"));
    }
  };

  useEffect(() => {
    const syncPrefs = () => setStagePrefs(loadStageShortcutPreferences());
    const onStorage = (ev: StorageEvent) => {
      if (!ev.key || ev.key === STAGE_PREFS_STORAGE_KEY) {
        syncPrefs();
      }
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener(STAGE_PREFS_SYNC_EVENT, syncPrefs);
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener(STAGE_PREFS_SYNC_EVENT, syncPrefs);
    };
  }, []);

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
      !open ||
      page !== "display" ||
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
        const isVirt = Boolean(activeTarget.capabilities.desktop?.is_virtual);
        const fallbackCandidates: Array<[number, number]> = [
          [cw, ch],
          ...DEFAULT_DESKTOP_FALLBACK_MODES.map((m) => [m.width, m.height] as [number, number]),
        ];
        const merged = fallbackCandidates.filter(
          ([w, h], idx, arr) =>
            w > 0 &&
            h > 0 &&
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
          supports_hi_dpi: isVirt,
        });
      });
    return () => {
      cancelled = true;
    };
  }, [
    open,
    page,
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
  const isVirtualTargetMob = Boolean(activeTarget?.capabilities.desktop?.is_virtual);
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
    return getSavedDisplaySystemScale(activeHost.host_id, activeTarget.id, isVirtualTargetMob);
  }, [systemScalePolicyRev, activeHost, activeTarget, isVirtualTargetMob]);
  const systemScaleOptions = matchedModes?.scale_options ?? [];
  const currentSystemScale = matchedModes?.current_scale_percent ?? null;
  const recommendedSystemScale = matchedModes?.recommended_scale_percent ?? null;

  // Keep the panel inside the transformed stage (and its pointer/wheel boundary).
  // A document-level portal would lose stage rotation and system PiP visibility.
  const panel = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    if (!open || !panel.current) return;
    panel.current.scrollTop = 0;
    panel.current.focus({ preventScroll: true });
  }, [open, page]);

  const prevOpenRef = useRef(false);
  useEffect(() => {
    if (open && !prevOpenRef.current) {
      setPage(initialPage);
      setCrcEditorOpen(false);
      setCrcEditingItem(null);
      setCrcManageMode(false);
    } else if (!open && prevOpenRef.current) {
      setPage("main");
      setCrcEditorOpen(false);
      setCrcEditingItem(null);
      setCrcManageMode(false);
    }
    prevOpenRef.current = open;
  }, [open, initialPage]);

  useEffect(() => {
    if (page !== "shortcuts") {
      setCrcEditorOpen(false);
      setCrcEditingItem(null);
      setCrcManageMode(false);
    }
  }, [page]);

  useEffect(() => {
    if (!backHandlerRef) return;
    if (!open) {
      backHandlerRef.current = null;
      return;
    }
    backHandlerRef.current = () => {
      if (page === "shortcuts" && crcEditorOpen) {
        setCrcEditorOpen(false);
        setCrcEditingItem(null);
        return true;
      }
      if (page !== "main") {
        if (page === "shortcuts") {
          setCrcManageMode(false);
        }
        setPage(page === "network" ? "more" : "main");
        return true;
      }
      return false;
    };
    return () => {
      backHandlerRef.current = null;
    };
  }, [backHandlerRef, open, page, crcEditorOpen]);

  if (!open) return null;

  const trafficMb = sessionTrafficBytes / (1024 * 1024);
  const supportsBlackout =
    supportsCaptureExcludedPrivacyBlackout(activeTarget, activeHost) &&
    Boolean(onToggleBlackout);
  const privacyProtected = (supportsBlackout && blackoutEnabled) || hostMuted || lockHostOnExit;
  const isDirectTransport =
    udpFastActive || activeHost.transport_kind === "direct_p2p";
  const defaultCustomMbps = isDirectTransport
    ? 15
    : activeHost.transport_kind === "self_hosted_relay"
    ? 8
    : 4;
  const resolveMobileCustomBitratePreset = (
    val: number,
    curPreset: StreamQualityPreset
  ): StreamQualityPreset => {
    if (curPreset === "original" || val >= 36) return "original";
    if (curPreset === "p4k" || curPreset === "ultra" || val >= 28) return "p4k";
    if (curPreset === "p3k" || val >= 22) return "p3k";
    if (curPreset === "p2k" || val > 14) return "p2k";
    if (curPreset === "p15k" || val > 9) return "p15k";
    if (val > 5) return "p1080";
    return "p720";
  };
  const autoTierMbpsMap = isDirectTransport
    ? [24.0, 14.0, 8.0, 5.0, 3.5, 2.5]
    : [10.0, 6.0, 4.5, 3.5, 2.5, 2.0];
  const effectiveMbps = dataSaver
    ? customBitrateMbps != null
      ? Math.min(customBitrateMbps, 2.2)
      : isDirectTransport
      ? 2.1
      : 1.8
    : customBitrateMbps != null
    ? customBitrateMbps
    : qualityPreset === "original"
    ? isDirectTransport
      ? 45.0
      : 32.0
    : qualityPreset === "p4k" || qualityPreset === "ultra"
    ? isDirectTransport
      ? 32.0
      : 24.0
    : qualityPreset === "p3k"
    ? isDirectTransport
      ? 26.0
      : 19.0
    : qualityPreset === "p2k"
    ? isDirectTransport
      ? 20.0
      : 15.0
    : qualityPreset === "p15k"
    ? isDirectTransport
      ? 16.0
      : 11.0
    : qualityPreset === "p1080" || qualityPreset === "balanced"
    ? isDirectTransport
      ? 12.0
      : 8.0
    : qualityPreset === "p720" ||
      qualityPreset === "smooth" ||
      qualityPreset === "low" ||
      qualityPreset === "ultra_low"
    ? isDirectTransport
      ? 6.0
      : 4.5
    : autoTierMbpsMap[Math.min(5, Math.max(0, autoEquilibriumTier))] ??
      (isDirectTransport ? 15.0 : 6.0);
  const fpsOptions = [30, 60, 90, 120, 144] as const;
  const highlightedFps = fpsOptions.reduce((best, cur) =>
    Math.abs(cur - targetFps) < Math.abs(best - targetFps) ? cur : best
  );
  const estMbPerMin = (effectiveMbps * 7.5).toFixed(effectiveMbps < 1 ? 1 : 0);
  const rttDisplay = liveRttMs > 0 ? liveRttMs : activeHost.rtt_ms || 12;
  const transportBadge = resolveStageTransportBadge(t, activeHost, udpFastActive);
  const yuv444StatusBadge = preferYuv444
    ? dataSaver
      ? t("stage.yuv444PausedByDataSaverBadge")
      : liveYuv444
      ? t("stage.yuv444ActiveBadge")
      : t("stage.yuv444FallbackBadge")
    : null;
  const baseQualitySummary =
    customBitrateMbps != null
      ? `${customBitrateMbps}M`
      : qualityPreset === "original"
      ? t("kuku.qOriginal")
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
      : t("kuku.qAuto");
  const qualitySummary = dataSaver
    ? `${baseQualitySummary} · ${t("stage.dataSaverShortBadge")}`
    : baseQualitySummary;

  const routeModeOptions: Array<{ mode: DeviceRouteModeOverride; label: string }> = [
    { mode: "inherit", label: t("bento.routeModeInherit") },
    { mode: "p2p_first", label: t("bento.routeModeP2p") },
    { mode: "force_relay", label: t("bento.routeModeForceRelay") },
  ];

  const renderRouteModeCard = () =>
    activeHost?.host_id ? (
      <div className="kr-kuku-card-group" style={{ padding: "8px 10px", gap: 6 }}>
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            fontSize: 12,
            fontWeight: 600,
            color: "var(--muted-foreground)",
            padding: "0 2px",
          }}
        >
          <span>{t("bento.routeModeLabel")}</span>
        </div>
        <div className="kr-kuku-segmented" role="group" aria-label={t("bento.routeModeLabel")}>
          {routeModeOptions.map((opt) => {
            const active = routeModeOverride === opt.mode;
            return (
              <Button
                variant="ghost"
                size="sm"
                key={opt.mode}
                type="button"
                aria-pressed={active}
                className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                style={{ height: 32, fontSize: 11.5 }}
                onClick={() => handleSelectRouteMode(opt.mode)}
              >
                <span>{opt.label}</span>
                {active && <span className="kr-kuku-seg-indicator" aria-hidden="true" />}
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
              padding: "4px 2px 0",
            }}
          >
            <span style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
              {t("endpointSwitch.label")}
            </span>
            <EndpointSwitchPopover
              t={t}
              candidates={endpointCandidates}
              defaultPort={endpointDefaultPort}
              selectedAddr={preferredEndpoint}
              isForceRelay={routeModeOverride === "force_relay"}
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
                    setRouteModeOverride("force_relay");
                    setPreferredEndpoint(null);
                  } else {
                    setDevicePreferredEndpoint(activeHost.host_id, payload.addr);
                    setPreferredEndpoint(payload.addr);
                    if (routeModeOverride === "force_relay") {
                      setRouteModeOverride("inherit");
                    }
                  }
                  onShowToast?.(t("bento.routeModeSavedReconnectToast"));
                }
              }}
            />
          </div>
        )}
      </div>
    ) : null;

  const renderBackHeader = (title: string, backTo: ControlCenterPage = "main") => (
    <div className="kr-kuku-subhead">
      {page !== "main" && (
        <Button variant="ghost" size="sm" type="button" className="kr-kuku-back-btn" aria-label={t("kuku.navBack")}
          onClick={() => {
            if (page === "shortcuts" && crcEditorOpen) {
              setCrcEditorOpen(false);
              setCrcEditingItem(null);
              return;
            }
            if (page === "shortcuts") {
              setCrcManageMode(false);
            }
            setPage(backTo);
          }}>
          <ArrowLeft />
        </Button>
      )}
      <h2 id="ku-controls-title" className="kr-kuku-subhead-title">{title}</h2>
      <Button variant="ghost" size="sm" type="button" className="kr-kuku-back-btn" aria-label={t("common.close")} onClick={onClose}>
        <X />
      </Button>
    </div>
  );

  return (
    <div
      className="kr-kuku-sheet-backdrop kr-kuku-floating-ctl"
      onPointerDown={(e) => e.stopPropagation()}
      onWheel={(e) => e.stopPropagation()}
      onClick={() => {
        setPage("main");
        onClose();
      }}
    >
      <Card
        {...panelNavigation}
        ref={panel}
        role="dialog"
        tabIndex={-1}
        aria-labelledby="ku-controls-title"
        className="kr-kuku-sheet kr-kuku-floating-ctl ku-touch-controls"
        data-page={page}
        onPointerDown={(e) => e.stopPropagation()}
        onWheel={(e) => e.stopPropagation()}
        onClick={(e) => e.stopPropagation()}
      >
        <AnimatedSheetStage
          pageKey={`${page}:${crcEditorOpen ? "editor" : "view"}`}
          direction={sheetMotionDir}
          panelClassName="ku-control-sheet-panel"
        >
        {page === "main" && (
          <>
            {renderBackHeader(activeHost.host_name || activeTarget.name)}
            <div className="ku-control-summary">
              <Button variant="ghost" size="sm"
                type="button"
                className="ku-control-privacy"
                data-protected={privacyProtected}
                onClick={() => setPage("security")}
              >
                {privacyProtected ? <ShieldCheck /> : <ShieldAlert />}
                {privacyProtected ? t("kuku.privacyOk") : t("kuku.privacyWarn")}
              </Button>
              <Button variant="ghost" size="sm"
                type="button"
                onClick={() => setPage("network")}
                title={transportBadge.tooltip}
                className="ku-control-network"
              >
                <span>{transportBadge.label}</span>
                <span className="sr-only">{t("kuku.trafficUsed")}</span>
                <span>{trafficMb.toFixed(2)} MB</span>
                <ChevronRight />
              </Button>
            </div>

            {renderRouteModeCard()}

            {!isDesktopTarget && (
              <div className="kr-android-mobile-quick-row">
                <Button variant="ghost" size="sm"
                  type="button"
                  className="kr-android-mobile-quick-btn"
                  onClick={() => onSendNav("vol_up")}
                >
                  {t("stage.railVolUp")}
                </Button>
                <Button variant="ghost" size="sm"
                  type="button"
                  className="kr-android-mobile-quick-btn"
                  onClick={() => onSendNav("vol_down")}
                >
                  {t("stage.railVolDown")}
                </Button>
                <Button variant="ghost" size="sm"
                  type="button"
                  className="kr-android-mobile-quick-btn"
                  onClick={() => {
                    onSendKeyCombo?.("notifications");
                    onClose();
                  }}
                >
                  {t("stage.navNotifications")}
                </Button>
                <Button variant="ghost" size="sm"
                  type="button"
                  className="kr-android-mobile-quick-btn"
                  onClick={() => onSendNav("wake")}
                >
                  {t("stage.railWake")}
                </Button>
                <Button variant="ghost" size="sm"
                  type="button"
                  className="kr-android-mobile-quick-btn"
                  onClick={() => {
                    onSendNav("lock");
                    if (activeTarget.capabilities.node_kind === "android_device") {
                      onShowToast?.(t("stage.androidLockCaptureNoticeToast"));
                    }
                    onClose();
                  }}
                >
                  {t("stage.railLock")}
                </Button>
              </div>
            )}

            <div className="kr-kuku-quick-strip">
              <Button variant="ghost" size="sm"
                type="button"
                className="kr-kuku-quick-tile"
                onClick={() => {
                  onClose();
                  onExitKeepBackground();
                }}
              >
                <LogOut />
                <span>{t("kuku.exitKeepBg")}</span>
              </Button>

              <Button variant="ghost" size="sm"
                type="button"
                aria-pressed={landscapeRotated}
                className={`kr-kuku-quick-tile ${landscapeRotated ? "active" : ""}`}
                onClick={onToggleRotateScreen}
              >
                <RotateCw />
                <span>{t("kuku.rotateScreen")}</span>
              </Button>

              <Button variant="ghost" size="sm"
                type="button"
                aria-pressed={remoteAudioEnabled}
                className={`kr-kuku-quick-tile ${remoteAudioEnabled ? "active" : ""}`}
                onClick={() => (onToggleRemoteAudio ?? onToggleHostMuted)()}
              >
                {remoteAudioEnabled ? <Volume2 /> : <VolumeX />}
                <span>{remoteAudioEnabled ? t("kuku.soundOn") : t("kuku.soundMuted")}</span>
              </Button>

              <Button variant="ghost" size="sm"
                type="button"
                aria-pressed={viewOnlyMode}
                className={`kr-kuku-quick-tile ${viewOnlyMode ? "active" : ""}`}
                onClick={onToggleViewOnlyMode}
              >
                <Eye />
                <span>{t("kuku.viewOnly")}</span>
              </Button>

              <Button variant="ghost" size="sm"
                type="button"
                className="kr-kuku-quick-tile"
                onClick={() => {
                  onClose();
                  onEnterMiniWindow();
                }}
              >
                <PictureInPicture2 />
                <span>{t("kuku.miniWindow")}</span>
              </Button>

              <Button variant="ghost" size="sm"
                type="button"
                className="kr-kuku-quick-tile"
                onClick={() => {
                  onResetViewport?.();
                  onToggleFullscreen();
                  onClose();
                }}
              >
                <Maximize />
                <span>{t("kuku.fullscreenWin")}</span>
              </Button>

              {onToggleMobileNative1To1 && (
                <Button variant="ghost" size="sm"
                  type="button"
                  aria-pressed={isMobileNative1To1}
                  className={`kr-kuku-quick-tile ${isMobileNative1To1 ? "active" : ""}`}
                  onClick={() => {
                    onToggleMobileNative1To1();
                    onClose();
                  }}
                >
                  <span style={{ fontSize: 13.5, fontWeight: 800, letterSpacing: "-0.02em" }}>
                    1:1
                  </span>
                  <span>{t("kuku.mobileNative1To1Quick")}</span>
                </Button>
              )}

              {showMicInQuickBar && (
                <Button variant="ghost" size="sm"
                  type="button"
                  aria-pressed={micEnabled}
                  className={`kr-kuku-quick-tile ${micEnabled ? "active" : ""}`}
                  onClick={onToggleMic}
                >
                  <Mic />
                  <span>{t("kuku.microphone")}</span>
                </Button>
              )}

              <Button variant="destructive" size="sm"
                type="button"
                className="kr-kuku-quick-tile danger"
                onClick={() => {
                  onClose();
                  onDisconnectSession();
                }}
              >
                <Power />
                <span>{t("kuku.disconnectNow")}</span>
              </Button>
            </div>

            <div style={{ fontSize: 12, fontWeight: 600, color: "var(--muted-foreground)" }}>
              {t("kuku.sectionControls")}
            </div>

            {touchKeymapStore && onToggleTouchKeymap && (
              <div className="kr-kuku-card-group">
                <div className="kr-kuku-row-item">
                  <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                    <span
                      className="kr-kuku-keycap-badge"
                      style={
                        touchKeymapStore.enabled
                          ? {
                              background: "var(--accent-soft)",
                              color: "var(--accent-text)",
                              borderColor: "var(--accent-border)",
                            }
                          : undefined
                      }
                    >
                      A
                    </span>
                    <span style={{ fontSize: 14, fontWeight: 600 }}>
                      {t("touchKeymap.enableMapping")}
                    </span>
                  </div>
                  <ToggleSwitch
                    label={t("touchKeymap.enableMapping")}
                    checked={touchKeymapStore.enabled}
                    onChange={onToggleTouchKeymap}
                  />
                </div>
                {touchKeymapStore.enabled && (
                  <>
                    <Button
                      variant="ghost"
                      size="sm"
                      type="button"
                      className="kr-kuku-nav-row"
                      onClick={() => {
                        onClose();
                        onOpenTouchKeymapPlans?.();
                      }}
                    >
                      <span className="kr-kuku-nav-left" style={{ flexDirection: "column", alignItems: "flex-start", gap: 2 }}>
                        <span>{t("touchKeymap.switchPlan")}</span>
                        <span style={{ fontSize: 11.5, fontWeight: 400, color: "var(--muted-foreground)" }}>
                          {t("touchKeymap.currentPlanLabel", {
                            name: activeTouchKeymapPlan
                              ? activeTouchKeymapPlan.nameKey
                                ? t(activeTouchKeymapPlan.nameKey)
                                : activeTouchKeymapPlan.name
                              : t("touchKeymap.presetDefault"),
                          })}
                        </span>
                      </span>
                      <span className="kr-kuku-nav-right"><ChevronRight /></span>
                    </Button>

                    <Button
                      variant="ghost"
                      size="sm"
                      type="button"
                      className="kr-kuku-nav-row"
                      onClick={() => {
                        onClose();
                        onOpenTouchKeymapEditor?.();
                      }}
                    >
                      <span className="kr-kuku-nav-left">
                        <span>{t("touchKeymap.editCurrentPlan")}</span>
                      </span>
                      <span className="kr-kuku-nav-right"><ChevronRight /></span>
                    </Button>

                    <Button
                      variant="ghost"
                      size="sm"
                      type="button"
                      className="kr-kuku-nav-row"
                      onClick={() => setPage("touch_keymap_settings")}
                    >
                      <span className="kr-kuku-nav-left">
                        <span>{t("touchKeymap.otherSettings")}</span>
                      </span>
                      <span className="kr-kuku-nav-right"><ChevronRight /></span>
                    </Button>
                  </>
                )}
              </div>
            )}

            {!isDesktopTarget && (
              <div className="kr-kuku-card-group">
                <div className="kr-kuku-row-item">
                  <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                    <span className="kr-kuku-keycap-badge">A</span>
                    <span style={{ fontSize: 14, fontWeight: 600 }}>{t("kuku.enableKeymap")}</span>
                  </div>
                  <ToggleSwitch label={t("kuku.enableKeymap")} checked={Boolean(activeKeymap)} onChange={onToggleKeymapMaster} />
                </div>
                {activeKeymap && presets.length > 0 && (
                  <div style={{ display: "flex", gap: 6, overflowX: "auto", padding: "0 12px 10px" }}>
                    {presets.map((p) => {
                      const selected = activeKeymap.package_name === `com.kukuvm.preset.${p.id}`;
                      return (
                        <Button variant="outline" size="sm"
                          key={p.id}
                          type="button"
                          className={`kr-btn ${selected ? "primary" : ""}`}
                          style={{ height: 28, minHeight: 28, fontSize: 11.5, flexShrink: 0 }}
                          onClick={() => onSelectPreset(p)}
                        >
                          {p.name}
                        </Button>
                      );
                    })}
                  </div>
                )}
              </div>
            )}

            {isDesktopTarget && (
              <div className="kr-kuku-card-group" style={{ padding: 10, gap: 10 }}>
                <div className="kr-kuku-segmented">
                  <Button variant="ghost" size="sm"
                    type="button"
                    aria-pressed={desktopTouchMode === "touch"}
                    className={`kr-kuku-seg-btn ${desktopTouchMode === "touch" ? "active" : ""}`}
                    onClick={() => onChangeDesktopTouchMode("touch")}
                  >
                    <span>{t("kuku.modeDirectTouch")}</span>
                    {desktopTouchMode === "touch" && (
                      <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                    )}
                  </Button>
                  <Button variant="ghost" size="sm"
                    type="button"
                    aria-pressed={desktopTouchMode === "trackpad"}
                    className={`kr-kuku-seg-btn ${desktopTouchMode === "trackpad" ? "active" : ""}`}
                    onClick={() => onChangeDesktopTouchMode("trackpad")}
                  >
                    <span>{t("kuku.modeMousePtr")}</span>
                    {desktopTouchMode === "trackpad" && (
                      <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                    )}
                  </Button>
                  {supportsDesktopMultitouch && (
                    <Button variant="ghost" size="sm"
                      type="button"
                      aria-pressed={desktopTouchMode === "multitouch"}
                      className={`kr-kuku-seg-btn ${desktopTouchMode === "multitouch" ? "active" : ""}`}
                      onClick={() => onChangeDesktopTouchMode("multitouch")}
                    >
                      <span>{t("kuku.modeMultiTouch")}</span>
                      {desktopTouchMode === "multitouch" && (
                        <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                      )}
                    </Button>
                  )}
                </div>
                {desktopTouchMode === "touch" && (
                  <div className="kr-kuku-row-item" style={{ padding: "4px 4px 2px" }}>
                    <span style={{ fontSize: 13.5, fontWeight: 500 }}>{t("kuku.virtualMouse")}</span>
                    <ToggleSwitch label={t("kuku.virtualMouse")}
                      checked={touchVirtualMouseEnabled}
                      onChange={() => onToggleTouchVirtualMouse?.()}
                    />
                  </div>
                )}
                {desktopTouchMode === "trackpad" && (
                  <>
                    <div className="kr-kuku-row-item" style={{ padding: "4px 4px 2px" }}>
                      <span style={{ fontSize: 13.5, fontWeight: 500 }}>{t("kuku.showMouseBtns")}</span>
                      <ToggleSwitch label={t("kuku.showMouseBtns")} checked={floatingMouseVisible} onChange={onToggleFloatingMouse} />
                    </div>
                    <div className="kr-kuku-row-item" style={{ padding: "4px 4px 2px" }}>
                      <span style={{ fontSize: 13.5, fontWeight: 500 }}>{t("kuku.ptrAccelTitle")}</span>
                      <ToggleSwitch
                        label={t("kuku.ptrAccelTitle")}
                        checked={stagePrefs.mobilePointerAcceleration === true}
                        onChange={() => {
                          const next = saveStageShortcutPreferences({
                            mobilePointerAcceleration: !stagePrefs.mobilePointerAcceleration,
                          });
                          setStagePrefs(next);
                        }}
                      />
                    </div>
                  </>
                )}
                {desktopTouchMode === "multitouch" && (
                  <div
                    style={{
                      padding: "4px 6px 2px",
                      fontSize: 12,
                      lineHeight: 1.45,
                      color: "var(--kr-text-muted, rgba(255,255,255,0.68))",
                    }}
                  >
                    {t("kuku.modeMultiTouchHint")}
                  </div>
                )}

                {desktopTouchMode !== "multitouch" && (() => {
                  const currentLongPress = stagePrefs.mobileLongPressAction ?? "right_click";
                  const longPressOpts: Array<{ mode: "right_click" | "drag"; label: string }> = [
                    { mode: "right_click", label: t("kuku.longPressRightClick") },
                    { mode: "drag", label: t("kuku.longPressDrag") },
                  ];
                  return (
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        padding: "4px 4px 2px",
                      }}
                    >
                      <span style={{ fontSize: 13, fontWeight: 500 }}>
                        {t("kuku.longPressActionTitle")}
                      </span>
                      <div className="kr-kuku-segmented" style={{ minWidth: 168 }}>
                        {longPressOpts.map((opt) => {
                          const active = currentLongPress === opt.mode;
                          return (
                            <Button
                              variant="ghost"
                              size="sm"
                              key={opt.mode}
                              type="button"
                              aria-pressed={active}
                              className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                              style={{ height: 30, fontSize: 11.5, padding: "0 10px" }}
                              onClick={() => {
                                const next = saveStageShortcutPreferences({
                                  mobileLongPressAction: opt.mode,
                                });
                                setStagePrefs(next);
                              }}
                            >
                              <span>{opt.label}</span>
                              {active && (
                                <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                              )}
                            </Button>
                          );
                        })}
                      </div>
                    </div>
                  );
                })()}
              </div>
            )}

            <div className="kr-kuku-card-group">
              <Button variant="ghost" size="sm" type="button" className="kr-kuku-nav-row" onClick={() => setPage("display")}>
                <span className="kr-kuku-nav-left">
                  <Monitor />
                  <span>{t("kuku.menuDisplay")}</span>
                </span>
                <span className="kr-kuku-nav-right">
                  <span>
                    {fpsAuto
                      ? t("kuku.fpsDynamicSummary", { quality: qualitySummary })
                      : t("kuku.fpsSummary", { fps: targetFps, quality: qualitySummary })}
                  </span>
                  <ChevronRight />
                </span>
              </Button>

              <Button variant="ghost" size="sm" type="button" className="kr-kuku-nav-row" onClick={() => setPage("security")}>
                <span className="kr-kuku-nav-left">
                  <ShieldCheck />
                  <span>{t("kuku.menuSecurity")}</span>
                </span>
                <span className="kr-kuku-nav-right"><ChevronRight /></span>
              </Button>

              <Button variant="ghost" size="sm" type="button" className="kr-kuku-nav-row" onClick={() => setPage("peripherals")}>
                <span className="kr-kuku-nav-left">
                  <Unplug />
                  <span>{t("kuku.menuPeripherals")}</span>
                </span>
                <span className="kr-kuku-nav-right"><ChevronRight /></span>
              </Button>

              <Button variant="ghost" size="sm" type="button" className="kr-kuku-nav-row" onClick={() => setPage("more")}>
                <span className="kr-kuku-nav-left">
                  <LayoutGrid />
                  <span>{t("kuku.menuMore")}</span>
                </span>
                <span className="kr-kuku-nav-right">
                  <span className={`kr-pro-transport-chip on-dark ${transportBadge.tone}`}>
                    {transportBadge.label}
                  </span>
                  <span>{rttDisplay} ms</span>
                  <ChevronRight />
                </span>
              </Button>

              {activeHost.supports_remote_ota && (
                <Button variant="ghost" size="sm" type="button" className="kr-kuku-nav-row" onClick={() => setPage("host_ota")}>
                  <span className="kr-kuku-nav-left">
                    <RotateCw />
                    <span>{t("stage.hostOtaMenuBtn")}</span>
                  </span>
                  <span className="kr-kuku-nav-right">
                    <span
                      style={{
                        color: hasRemoteHostOtaUpdate(remoteHostUpdateStatus)
                          ? "var(--ku-good)"
                          : "var(--muted-foreground)",
                      }}
                    >
                      {hasRemoteHostOtaUpdate(remoteHostUpdateStatus) &&
                      remoteHostUpdateStatus?.latest_version
                        ? `v${remoteHostUpdateStatus.latest_version.replace(/^v/i, "")}`
                        : (activeHost.host_app_version || remoteHostUpdateStatus?.current_version)
                        ? `v${(
                            activeHost.host_app_version ||
                            remoteHostUpdateStatus?.current_version ||
                            ""
                          ).replace(/^v/i, "")}`
                        : ""}
                    </span>
                    <ChevronRight />
                  </span>
                </Button>
              )}

              {activeHost?.connected && (
                <Button
                  variant="ghost"
                  size="sm"
                  type="button"
                  className="kr-kuku-nav-row"
                  disabled={exportingHostLogs}
                  onClick={handleExportHostLogs}
                >
                  <span className="kr-kuku-nav-left">
                    <Download />
                    <span>
                      {exportingHostLogs
                        ? t("stage.exportHostDiagLogsBusy")
                        : t("stage.exportHostDiagLogsBtn")}
                    </span>
                  </span>
                </Button>
              )}
            </div>

            <div className="kr-kuku-card-group">
              <Button variant="ghost" size="sm" type="button" className="kr-kuku-nav-row" onClick={() => setPage("shortcuts")}>
                <span className="kr-kuku-nav-left">
                  {isMacTarget ? <Command /> : <Keyboard />}
                  <span>{t("kuku.menuShortcuts")}</span>
                </span>
                <span className="kr-kuku-nav-right"><ChevronRight /></span>
              </Button>
            </div>
          </>
        )}

        {page === "display" && (
          <>
            {renderBackHeader(t("kuku.menuDisplay"))}

            {(() => {
              const currentOrientMode: MobileStageOrientationMode =
                stagePrefs.mobileDefaultOrientation ?? "auto_landscape";
              const orientOptions: Array<{
                mode: MobileStageOrientationMode;
                label: string;
              }> = [
                { mode: "auto_landscape", label: t("kuku.mobileDefaultOrientAuto") },
                { mode: "keep_portrait", label: t("kuku.mobileDefaultOrientPortrait") },
                { mode: "always_landscape", label: t("kuku.mobileDefaultOrientLandscape") },
                { mode: "always_portrait", label: t("kuku.mobileDefaultOrientLockPortrait") },
              ];
              return (
                <>
                  <div style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
                    {t("kuku.mobileDefaultOrientTitle")}
                  </div>
                  <div className="kr-kuku-card-group" style={{ padding: 10, gap: 8 }}>
                    <div
                      className="kr-kuku-segmented"
                      style={{
                        display: "grid",
                        gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                        gap: 4,
                      }}
                    >
                      {orientOptions.map((opt) => {
                        const active = currentOrientMode === opt.mode;
                        return (
                          <Button variant="ghost" size="sm"
                            key={opt.mode}
                            type="button"
                            aria-pressed={active}
                            className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                            style={{ minHeight: 34, height: "auto", fontSize: 12 }}
                            onClick={() => {
                              const next = saveStageShortcutPreferences({
                                mobileDefaultOrientation: opt.mode,
                              });
                              setStagePrefs(next);
                            }}
                          >
                            <span>{opt.label}</span>
                            {active && (
                              <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                            )}
                          </Button>
                        );
                      })}
                    </div>
                    <div
                      style={{
                        fontSize: 11.5,
                        color: "var(--muted-foreground)",
                        lineHeight: 1.4,
                      }}
                    >
                      {t("kuku.mobileDefaultOrientDesc")}
                    </div>
                  </div>
                </>
              );
            })()}

            {isDesktopTarget && onChangeStageScaleMode && (
              <>
                <div style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
                  {t("stage.scaleSectionTitle")}
                </div>
                <div className="kr-kuku-card-group" style={{ padding: 10, gap: 8 }}>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                      gap: 6,
                    }}
                  >
                    {(
                      [
                        { mode: "adaptive" as StageScaleMode, label: t("stage.scaleAdaptiveBtn") },
                        { mode: "cover" as StageScaleMode, label: t("stage.scaleCover") },
                        { mode: "stretch" as StageScaleMode, label: t("stage.scaleStretchBtn") },
                        { mode: "actual_1_1" as StageScaleMode, label: t("stage.scaleActual1To1Btn") },
                      ]
                    ).map((opt) => {
                      const active = stageScaleMode === opt.mode;
                      return (
                        <Button
                          variant="ghost"
                          size="sm"
                          key={opt.mode}
                          type="button"
                          aria-pressed={active}
                          className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                          style={{ height: 34, fontSize: 12 }}
                          onClick={() => onChangeStageScaleMode(opt.mode)}
                        >
                          <span>{opt.label}</span>
                          {active && (
                            <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                          )}
                        </Button>
                      );
                    })}
                  </div>
                  {stageScaleMode === "cover" && (
                    <div
                      style={{
                        fontSize: 11.5,
                        color: "var(--muted-foreground)",
                        lineHeight: 1.4,
                      }}
                    >
                      {t("stage.scaleCoverHint")}
                    </div>
                  )}
                </div>
              </>
            )}

            {isDesktopTarget &&
              activeTarget.capabilities.desktop?.supports_virtual_display !== false && (
                <div className="kr-kuku-card-group" style={{ padding: "10px 12px", gap: 6 }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 10,
                    }}
                  >
                    <span style={{ fontSize: 13, fontWeight: 600, color: "var(--foreground)" }}>
                      {t("stage.autoVddToggle")}
                    </span>
                    <ToggleSwitch
                      label={t("stage.autoVddToggle")}
                      checked={Boolean(stagePrefs.mobileAutoVddOnAspectMismatch)}
                      onChange={() => {
                        const nextEnabled = !stagePrefs.mobileAutoVddOnAspectMismatch;
                        const next = saveStageShortcutPreferences({
                          mobileAutoVddOnAspectMismatch: nextEnabled,
                        });
                        setStagePrefs(next);
                        if (
                          nextEnabled &&
                          activeTarget.capabilities.desktop?.virtual_display_ready === false
                        ) {
                          onShowToast?.(t("stage.autoVddDriverMissing"));
                        }
                      }}
                    />
                  </div>
                  <div
                    style={{
                      fontSize: 11.5,
                      color: "var(--muted-foreground)",
                      lineHeight: 1.4,
                    }}
                  >
                    {t("stage.autoVddHint")}
                  </div>
                </div>
              )}

            {(onToggleMobileNative1To1 ||
              (isDesktopTarget &&
                activeTarget.id !== "all" &&
                !isAllDisplaysTarget(activeTarget) &&
                onMatchMobileScreenResolution)) && (
              <>
                <div style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
                  {t("kuku.mobilePixelViewTitle")}
                </div>
                <div className="kr-kuku-card-group" style={{ padding: 10 }}>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns:
                        onToggleMobileNative1To1 &&
                        isDesktopTarget &&
                        activeTarget.id !== "all" &&
                        !isAllDisplaysTarget(activeTarget) &&
                        onMatchMobileScreenResolution
                          ? "1fr 1fr"
                          : "1fr",
                      gap: 8,
                    }}
                  >
                    {onToggleMobileNative1To1 && (
                      <Button variant="ghost" size="sm"
                        type="button"
                        aria-pressed={isMobileNative1To1}
                        className={`kr-kuku-seg-btn ${isMobileNative1To1 ? "active" : ""}`}
                        style={{ height: 36, fontSize: 12, padding: "0 8px" }}
                        onClick={() => {
                          onToggleMobileNative1To1();
                          onClose();
                        }}
                      >
                        {mobileNative1To1Zoom > 1.02
                          ? t("kuku.mobileNative1To1ActiveBtn", {
                              pct: Math.round(mobileNative1To1Zoom * 100),
                            })
                          : t("kuku.mobileNative1To1Btn")}
                      </Button>
                    )}
                    {isDesktopTarget &&
                      activeTarget.id !== "all" &&
                      !isAllDisplaysTarget(activeTarget) &&
                      onMatchMobileScreenResolution && (
                      <Button variant="ghost" size="sm"
                        type="button"
                        disabled={switchingDisplayRes}
                        className="kr-kuku-seg-btn"
                        style={{ height: 36, fontSize: 12, padding: "0 8px" }}
                        onClick={() => {
                          if (switchingDisplayRes) return;
                          setSwitchingDisplayRes(true);
                          void Promise.resolve(onMatchMobileScreenResolution())
                            .then(() =>
                              remoteApi
                                .listRemoteDisplayModes(activeHost.host_id, activeTarget.id)
                                .catch(() => null)
                            )
                            .then((fresh) => {
                              if (fresh) setDisplayModesInfo(fresh);
                            })
                            .finally(() => setSwitchingDisplayRes(false));
                        }}
                      >
                        {mobileMatchedScreenLabel
                          ? t("kuku.matchMobileScreenBtn", { res: mobileMatchedScreenLabel })
                          : t("kuku.matchMobileScreenShortBtn")}
                      </Button>
                    )}
                  </div>
                </div>
              </>
            )}

            {isDesktopTarget &&
              activeTarget &&
              activeTarget.id !== "all" &&
              !isAllDisplaysTarget(activeTarget) &&
              (() => {
                const isVirtualTarget = Boolean(activeTarget.capabilities.desktop?.is_virtual);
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
                const handleMobileToggleHostHiDpi = () => {
                  if (switchingDisplayRes) return;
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
                          t(
                            actualHiDpi
                              ? "stage.hiDpiEnabledToast"
                              : "stage.hiDpiDisabledToast",
                            { res: resText }
                          )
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
                const handleMobileSelectHostSystemScale = (pct: number) => {
                  if (switchingDisplayRes) return;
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
                      const actualHiDpi =
                        fresh?.current_hi_dpi !== undefined
                          ? Boolean(fresh.current_hi_dpi)
                          : typeof detail === "string" && detail.includes("(HiDPI)");
                      const applied = fresh?.current ?? [reqW, reqH];
                      const appliedPct = fresh?.current_scale_percent ?? pct;
                      onChangeHiDpiOverride?.(actualHiDpi);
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
                        onShowToast?.(
                          t("stage.systemScaleAppliedPersistToast", { pct })
                        );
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
                const handleMobileToggleSystemScalePersist = () => {
                  const currentlyActive =
                    Boolean(savedSystemScale?.applyOnConnect) || systemScalePersistEnabled;
                  if (currentlyActive) {
                    setSystemScalePersistEnabled(false);
                    clearSavedDisplaySystemScale(
                      activeHost.host_id,
                      activeTarget.id,
                      isVirtualTarget
                    );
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
                return (
                  <>
                    <div style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
                      {t("stage.proHostDisplayResLabel")}
                    </div>
                    <div className="kr-kuku-card-group" style={{ padding: "8px 10px", gap: 10 }}>
                      {(() => {
                        const cur = matchedModes?.current ?? activeTarget.resolution;
                        const orig = matchedModes?.original ?? activeTarget.resolution;
                        const modes = mergeMobileResolutionModes(matchedModes?.modes, orig, cur);
                        const hasCurrentInList =
                          (cur[0] === orig[0] && cur[1] === orig[1]) ||
                          modes.some((m) => m.width === cur[0] && m.height === cur[1]);
                        const nonOrigModes = modes.filter(
                          (m) => !(m.width === orig[0] && m.height === orig[1])
                        );
                        const landscapeModes = nonOrigModes.filter((m) => m.width >= m.height);
                        const portraitModes = nonOrigModes.filter((m) => m.width < m.height);
                        const hasBothOrientations =
                          landscapeModes.length > 0 && portraitModes.length > 0;
                        const selectVal =
                          cur[0] === orig[0] && cur[1] === orig[1]
                            ? "restore"
                            : `${cur[0]}x${cur[1]}`;
                        const formatModeOption = (
                          m: (typeof modes)[number],
                          orientTag?: string
                        ) => {
                          const showHiDpi =
                            hostSupportsHiDpi &&
                            m.has_hi_dpi &&
                            (effectiveHiDpiEnabled || !m.has_lo_dpi);
                          const tags: string[] = [];
                          if (orientTag) tags.push(orientTag);
                          if (showHiDpi) tags.push("HiDPI");
                          return {
                            value: `${m.width}x${m.height}`,
                            label: `${m.width}×${m.height}${
                              tags.length > 0 ? ` (${tags.join(" · ")})` : ""
                            }`,
                          };
                        };
                        const resOptions = [
                          {
                            value: "restore",
                            label: t("stage.proHostDisplayResRestore", { w: orig[0], h: orig[1] }),
                          },
                          ...(!hasCurrentInList && cur[0] > 0 && cur[1] > 0
                            ? [
                                {
                                  value: `${cur[0]}x${cur[1]}`,
                                  label: `${cur[0]}×${cur[1]}${
                                    effectiveHiDpiEnabled ? " (HiDPI)" : ""
                                  }`,
                                },
                              ]
                            : []),
                          ...landscapeModes.map((m) =>
                            formatModeOption(
                              m,
                              hasBothOrientations ? t("stage.resOrientationLandscape") : undefined
                            )
                          ),
                          ...portraitModes.map((m) =>
                            formatModeOption(m, t("stage.resOrientationPortrait"))
                          ),
                        ];
                        return (
                          <KrSelect
                            ariaLabel={t("stage.proHostDisplayResLabel")}
                            className="kr-input"
                            disabled={switchingDisplayRes}
                            value={selectVal}
                            options={resOptions}
                            style={{ width: "100%", height: 34, fontSize: 12.5 }}
                            onChange={(raw) => {
                              let w = 0;
                              let h = 0;
                              if (raw !== "restore") {
                                const parts = raw.split("x").map(Number);
                                if (parts.length === 2 && parts[0] > 0 && parts[1] > 0) {
                                  w = parts[0];
                                  h = parts[1];
                                } else {
                                  return;
                                }
                              }
                              const selectedMode =
                                raw !== "restore"
                                  ? modes.find((m) => m.width === w && m.height === h)
                                  : undefined;
                              const reqHiDpi =
                                raw === "restore"
                                  ? null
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
                                onRequestDisplayResolution(
                                  raw === "restore"
                                    ? {
                                        kind: "restore",
                                        width: 0,
                                        height: 0,
                                        hiDpi: null,
                                        displayLabel: t("stage.proHostDisplayResRestore", {
                                          w: orig[0],
                                          h: orig[1],
                                        }),
                                      }
                                    : {
                                        kind: "fixed",
                                        width: w,
                                        height: h,
                                        hiDpi: reqHiDpi,
                                        displayLabel: `${w}×${h}${reqHiDpi ? " (HiDPI)" : ""}`,
                                      }
                                );
                                return;
                              }
                              const reqWinScale =
                                !isMacTarget && savedSystemScale?.applyOnConnect
                                  ? savedSystemScale.scalePercent
                                  : !isMacTarget && currentSystemScale != null
                                  ? currentSystemScale
                                  : null;
                              const reqEffHiDpi =
                                reqWinScale != null ? reqWinScale > 100 : reqHiDpi;
                              setSwitchingDisplayRes(true);
                              void remoteApi
                                .setRemoteDisplayResolution(
                                  activeHost.host_id,
                                  activeTarget.id,
                                  w,
                                  h,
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
                                    fresh?.current ??
                                    (w > 0 && h > 0 ? [w, h] : activeTarget.resolution);
                                  const actualHiDpi =
                                    fresh?.current_hi_dpi !== undefined
                                      ? Boolean(fresh.current_hi_dpi)
                                      : typeof detail === "string" && detail.includes("(HiDPI)");
                                  onSyncAppliedDisplayState?.({
                                    width: applied[0],
                                    height: applied[1],
                                    hiDpi: actualHiDpi,
                                    supportsHiDpi: fresh?.supports_hi_dpi,
                                  });
                                  void remoteApi
                                    .refreshHostTargets(activeHost.host_id)
                                    .then(() => onRefreshHosts?.())
                                    .catch(() => {});
                                })
                                .catch(() => {})
                                .finally(() => setSwitchingDisplayRes(false));
                            }}
                          />
                        );
                      })()}

                      {savedDisplayResPolicy && (
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            padding: "5px 9px",
                            borderRadius: 8,
                            background: "var(--secondary)",
                            border: "1px solid var(--border)",
                          }}
                        >
                          <span style={{ fontSize: 11.5, color: "var(--foreground)", fontWeight: 550 }}>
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
                            <Button variant="outline" size="sm"
                              type="button"
                              className="kr-btn"
                              onClick={onClearDisplayResolutionPolicy}
                              style={{ height: 22, minHeight: 22, padding: "0 8px", fontSize: 11 }}
                            >
                              {t("stage.resScopeClearRuleBtn")}
                            </Button>
                          )}
                        </div>
                      )}

                      {systemScaleOptions.length > 1 && (
                        <>
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 10,
                            }}
                          >
                            <span style={{ fontSize: 13, color: "var(--foreground)" }}>
                              {t("stage.systemScaleSectionTitle")}
                            </span>
                            <KrSelect
                              ariaLabel={t("stage.systemScaleSectionTitle")}
                              className="kr-input"
                              disabled={switchingDisplayRes}
                              value={
                                currentSystemScale != null
                                  ? String(currentSystemScale)
                                  : String(systemScaleOptions[0])
                              }
                              options={systemScaleOptions.map((pct) => ({
                                value: String(pct),
                                label:
                                  recommendedSystemScale === pct
                                    ? `${pct}% (${t("stage.systemScaleRecommendedTag")})`
                                    : `${pct}%`,
                              }))}
                              style={{ width: 156, height: 32, fontSize: 12.5 }}
                              onChange={(raw) => {
                                const nextPct = Number(raw);
                                if (Number.isFinite(nextPct) && nextPct >= 100) {
                                  handleMobileSelectHostSystemScale(nextPct);
                                }
                              }}
                            />
                          </div>
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 10,
                            }}
                          >
                            <span style={{ fontSize: 12.5, color: "var(--muted-foreground)" }}>
                              {t("stage.systemScalePersistToggle")}
                            </span>
                            <ToggleSwitch
                              label={t("stage.systemScalePersistToggle")}
                              checked={
                                Boolean(savedSystemScale?.applyOnConnect) ||
                                systemScalePersistEnabled
                              }
                              onChange={handleMobileToggleSystemScalePersist}
                            />
                          </div>
                        </>
                      )}

                      {showHostHiDpiRow && (
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 10,
                            paddingTop: 2,
                            opacity: isHiDpiUnsupportedOnMonitor ? 0.58 : undefined,
                          }}
                        >
                          <span style={{ fontSize: 13, color: "var(--foreground)" }}>
                            {t("stage.hiDpiToggleLabel")}
                          </span>
                          <div style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
                            {isHiDpiUnsupportedOnMonitor && (
                              <Button variant="ghost" size="sm"
                                type="button"
                                onClick={handleMobileToggleHostHiDpi}
                                style={{
                                  fontSize: 11,
                                  padding: "2px 7px",
                                  borderRadius: 999,
                                  border: "1px solid var(--border)",
                                  background: "var(--muted)",
                                  color: "var(--muted-foreground)",
                                  cursor: "pointer",
                                }}
                              >
                                {t("stage.hiDpiUnsupportedBadge")}
                              </Button>
                            )}
                            <ToggleSwitch label={t("stage.hiDpiToggleLabel")}
                              checked={effectiveHiDpiEnabled && !isHiDpiUnsupportedOnMonitor}
                              onChange={handleMobileToggleHostHiDpi}
                            />
                          </div>
                        </div>
                      )}
                    </div>
                  </>
                );
              })()}

            <div style={{ fontSize: 12, color: "var(--muted-foreground)" }}>{t("kuku.lblFps")}</div>
            <div className="kr-kuku-card-group" style={{ padding: 10 }}>
              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(3, minmax(0, 1fr))",
                  gap: 6,
                }}
              >
                <Button variant="ghost" size="sm"
                  type="button"
                  aria-pressed={fpsAuto}
                  className={`kr-kuku-seg-btn ${fpsAuto ? "active" : ""}`}
                  style={{ height: 34, fontSize: 12 }}
                  onClick={() => onChangeTargetFps(null)}
                >
                  {t("kuku.fpsDynamic")}
                </Button>
                {fpsOptions.map((fps) => (
                  <Button variant="ghost" size="sm"
                    key={fps}
                    type="button"
                    aria-pressed={!fpsAuto && highlightedFps === fps}
                    className={`kr-kuku-seg-btn ${!fpsAuto && highlightedFps === fps ? "active" : ""}`}
                    style={{ height: 34, fontSize: 12 }}
                    onClick={() => onChangeTargetFps(fps)}
                  >
                    {t("kuku.fpsUnit", { fps })}
                  </Button>
                ))}
              </div>
            </div>

            <div style={{ fontSize: 12, color: "var(--muted-foreground)" }}>{t("kuku.lblQuality")}</div>
            <div className="kr-kuku-card-group" style={{ padding: 10, gap: 10 }}>
              <div className="kr-kuku-segmented">
                <Button variant="ghost" size="sm"
                  type="button"
                  aria-pressed={qualityTab === "preset"}
                  className={`kr-kuku-seg-btn ${qualityTab === "preset" ? "active" : ""}`}
                  onClick={() => {
                    setQualityTab("preset");
                    if (customBitrateMbps != null) {
                      onApplyStreamQuality(qualityPreset, null);
                    }
                  }}
                >
                  {t("kuku.tabPresetQuality")}
                </Button>
                <Button variant="ghost" size="sm"
                  type="button"
                  aria-pressed={qualityTab === "custom"}
                  className={`kr-kuku-seg-btn ${qualityTab === "custom" ? "active" : ""}`}
                  onClick={() => {
                    setQualityTab("custom");
                    if (customBitrateMbps == null) {
                      onApplyStreamQuality(
                        resolveMobileCustomBitratePreset(defaultCustomMbps, qualityPreset),
                        defaultCustomMbps
                      );
                    }
                  }}
                >
                  {t("kuku.tabCustomBitrate")}
                </Button>
              </div>

              {qualityTab === "preset" ? (
                <div
                  style={{
                    display: "grid",
                    gridTemplateColumns: "repeat(4, minmax(0, 1fr))",
                    gap: 6,
                  }}
                >
                  {[
                    {
                      label: t("kuku.qAutoSmart"),
                      preset: "auto" as StreamQualityPreset,
                      active: qualityPreset === "auto",
                    },
                    {
                      label: t("kuku.q720p"),
                      preset: "p720" as StreamQualityPreset,
                      active:
                        qualityPreset === "p720" ||
                        qualityPreset === "smooth" ||
                        qualityPreset === "low" ||
                        qualityPreset === "ultra_low",
                    },
                    {
                      label: t("kuku.q1080p"),
                      preset: "p1080" as StreamQualityPreset,
                      active: qualityPreset === "p1080" || qualityPreset === "balanced",
                    },
                    {
                      label: t("kuku.q15k"),
                      preset: "p15k" as StreamQualityPreset,
                      active: qualityPreset === "p15k",
                    },
                    {
                      label: t("kuku.q2k"),
                      preset: "p2k" as StreamQualityPreset,
                      active: qualityPreset === "p2k",
                    },
                    {
                      label: t("kuku.q3k"),
                      preset: "p3k" as StreamQualityPreset,
                      active: qualityPreset === "p3k",
                    },
                    {
                      label: t("kuku.q4k"),
                      preset: "p4k" as StreamQualityPreset,
                      active: qualityPreset === "p4k" || qualityPreset === "ultra",
                    },
                    {
                      label: t("kuku.qOriginal"),
                      preset: "original" as StreamQualityPreset,
                      active: qualityPreset === "original",
                    },
                  ].map((opt) => {
                    const isSelected = customBitrateMbps == null && opt.active;
                    return (
                      <Button variant="ghost" size="sm"
                        key={opt.preset}
                        type="button"
                        aria-pressed={isSelected}
                        className={`kr-kuku-seg-btn ${isSelected ? "active" : ""}`}
                        style={{ height: 34, fontSize: 12, padding: "0 4px" }}
                        onClick={() => onApplyStreamQuality(opt.preset, null)}
                      >
                        {opt.label}
                      </Button>
                    );
                  })}
                </div>
              ) : (
                <div style={{ display: "flex", flexDirection: "column", gap: 8, padding: "4px 2px" }}>
                  <div style={{ display: "flex", justifyContent: "space-between", fontSize: 13 }}>
                    <span>{t("kuku.targetBitrate")}</span>
                    <strong style={{ color: "var(--foreground)" }}>
                      {(customBitrateMbps ?? defaultCustomMbps) < 1
                        ? `${Math.round((customBitrateMbps ?? 0.2) * 1000)} Kbps (${customBitrateMbps}M)`
                        : `${customBitrateMbps ?? defaultCustomMbps} Mbps`}
                    </strong>
                  </div>
                  <InteractiveRangeSlider label={t("kuku.targetBitrate")}
                    min={1}
                    max={50}
                    step={0.5}
                    value={customBitrateMbps ?? defaultCustomMbps}
                    onCommit={(val) => {
                      onApplyStreamQuality(
                        resolveMobileCustomBitratePreset(val, qualityPreset),
                        val
                      );
                    }}
                  />
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {[2, 4, 8, 12, 20, 30, 50].map((mb) => (
                      <Button variant="outline" size="sm"
                        key={mb}
                        type="button"
                        className={`kr-btn ${customBitrateMbps === mb ? "primary" : ""}`}
                        style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11.5 }}
                        onClick={() => {
                          onApplyStreamQuality(
                            resolveMobileCustomBitratePreset(mb, qualityPreset),
                            mb
                          );
                        }}
                      >
                        {`${mb}M`}
                      </Button>
                    ))}
                  </div>
                </div>
              )}

              {onToggleDataSaver && (
                <div
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: 4,
                    padding: "10px 12px",
                    borderRadius: 10,
                    border: dataSaver
                      ? "1px solid var(--accent, #0ea5e9)"
                      : "1px solid var(--muted)",
                    background: dataSaver
                      ? "var(--accent-soft, rgba(14, 165, 233, 0.08))"
                      : "var(--card)",
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 10,
                    }}
                  >
                    <span
                      style={{
                        fontSize: 13,
                        fontWeight: 600,
                        color: "var(--foreground)",
                        display: "inline-flex",
                        alignItems: "center",
                        gap: 6,
                      }}
                    >
                      <span>{t("stage.dataSaverToggle")}</span>
                      {dataSaver && (
                        <span
                          style={{
                            fontSize: 10.5,
                            padding: "1px 7px",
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
                    <Switch
                      aria-label={t("stage.dataSaverToggle")}
                      checked={dataSaver}
                      onCheckedChange={() => onToggleDataSaver()}
                    />
                  </div>
                  <div style={{ fontSize: 11.5, color: "var(--muted-foreground)", lineHeight: 1.4 }}>
                    {dataSaver ? t("stage.dataSaverHintOn") : t("stage.dataSaverHintOff")}
                  </div>
                  {dataSaver && preferYuv444 && (
                    <div
                      style={{
                        fontSize: 11.5,
                        color: "var(--accent-text, #38bdf8)",
                        lineHeight: 1.4,
                      }}
                    >
                      {t("stage.yuv444PausedByDataSaverHint")}
                    </div>
                  )}
                </div>
              )}

              <div style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                {dataSaver
                  ? t("kuku.estDataPerMinDataSaver", { mb: estMbPerMin })
                  : t("kuku.estDataPerMin", { mb: estMbPerMin })}
              </div>

              {onTogglePreferYuv444 && (() => {
                const supportsYuv444 = Boolean(activeTarget?.capabilities.media?.supports_yuv444);
                return (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 4,
                      paddingTop: 8,
                      borderTop: "1px solid var(--muted)",
                      opacity: supportsYuv444 ? 1 : 0.62,
                    }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 10,
                      }}
                    >
                      <span
                        style={{
                          fontSize: 13,
                          fontWeight: 600,
                          color: "var(--foreground)",
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 6,
                        }}
                      >
                        <span>{t("stage.yuv444Toggle")}</span>
                        {yuv444StatusBadge && (
                          <span
                            style={{
                              fontSize: 10.5,
                              padding: "1px 7px",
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
                      <Switch
                        aria-label={t("stage.yuv444Toggle")}
                        checked={preferYuv444 && supportsYuv444}
                        disabled={!supportsYuv444}
                        onCheckedChange={() => {
                          if (supportsYuv444) onTogglePreferYuv444();
                        }}
                      />
                    </div>
                    <div style={{ fontSize: 11.5, color: "var(--muted-foreground)", lineHeight: 1.4 }}>
                      {supportsYuv444 ? t("stage.yuv444Hint") : t("stage.yuv444UnsupportedHint")}
                    </div>
                  </div>
                );
              })()}
              {onChangePreferredCodec && (() => {
                const codecSupport = supportedCodecs ?? {
                  h264: true,
                  hevc: true,
                  av1: false,
                  vp9: false,
                };
                const codecOptions: Array<{
                  value: PreferredVideoCodec;
                  label: string;
                  supported: boolean;
                }> = [
                  { value: "auto", label: t("stage.videoCodecAuto"), supported: true },
                  { value: "h264", label: t("stage.videoCodecH264"), supported: true },
                  {
                    value: "hevc",
                    label: t("stage.videoCodecHevc"),
                    supported: codecSupport.hevc,
                  },
                  {
                    value: "av1",
                    label: t("stage.videoCodecAv1"),
                    supported: codecSupport.av1,
                  },
                  {
                    value: "vp9",
                    label: t("stage.videoCodecVp9"),
                    supported: codecSupport.vp9,
                  },
                ];
                const hasUnsupported = codecOptions.some((opt) => !opt.supported);
                return (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 6,
                      padding: "10px 12px",
                      borderRadius: 12,
                      border: "1px solid var(--border)",
                      background: "var(--background)",
                    }}
                  >
                    <div
                      style={{
                        fontSize: 13,
                        fontWeight: 600,
                        color: "var(--foreground)",
                      }}
                    >
                      {t("stage.videoCodecLabel")}
                    </div>
                    <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                      {codecOptions.map((opt) => {
                        const selected = preferredCodec === opt.value;
                        return (
                          <Button
                            key={opt.value}
                            type="button"
                            size="xs"
                            variant={selected ? "default" : "outline"}
                            disabled={!opt.supported}
                            aria-pressed={selected}
                            style={!opt.supported ? { opacity: 0.48 } : undefined}
                            onClick={() => onChangePreferredCodec(opt.value)}
                          >
                            {opt.label}
                          </Button>
                        );
                      })}
                    </div>
                    <div
                      style={{
                        fontSize: 11.5,
                        color: "var(--muted-foreground)",
                        lineHeight: 1.4,
                      }}
                    >
                      {hasUnsupported
                        ? t("stage.videoCodecUnsupportedHint")
                        : t("stage.videoCodecAutoHint")}
                    </div>
                  </div>
                );
              })()}
              {onChangeVideoDecoderMode && (
                <div
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: 6,
                    padding: "10px 12px",
                    borderRadius: 12,
                    border: "1px solid var(--border)",
                    background: "var(--background)",
                  }}
                >
                  <div
                    style={{
                      fontSize: 13,
                      fontWeight: 600,
                      color: "var(--foreground)",
                    }}
                  >
                    {t("stage.videoDecoderLabel")}
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {(
                      [
                        { value: "auto", label: t("stage.videoDecoderAutoShort") },
                        { value: "hardware", label: t("stage.videoDecoderHardwareShort") },
                        { value: "software", label: t("stage.videoDecoderSoftwareShort") },
                      ] as Array<{ value: VideoDecoderMode; label: string }>
                    ).map((opt) => {
                      const selected = videoDecoderMode === opt.value;
                      return (
                        <Button
                          key={opt.value}
                          type="button"
                          size="xs"
                          variant={selected ? "default" : "outline"}
                          aria-pressed={selected}
                          onClick={() => onChangeVideoDecoderMode(opt.value)}
                        >
                          {opt.label}
                        </Button>
                      );
                    })}
                  </div>
                  <div
                    style={{
                      fontSize: 11.5,
                      color: "var(--muted-foreground)",
                      lineHeight: 1.4,
                    }}
                  >
                    {t("stage.videoDecoderHint")}
                  </div>
                </div>
              )}
            </div>

            <div style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
              {t("kuku.multiMonitorTitle")}
            </div>
            <div className="kr-kuku-card-group">
              {switchableTargets.map(({ host, target }) => {
                const selected =
                  host.host_id === activeHost.host_id && target.id === activeTarget.id;
                const isVirt = Boolean(target.capabilities.desktop?.is_virtual);
                return (
                  <div
                    key={`${host.host_id}:${target.id}`}
                    style={{ display: "flex", alignItems: "center", gap: 6, paddingRight: isVirt ? 8 : 0 }}
                  >
                    <Button variant="ghost" size="sm"
                      type="button"
                      className="kr-kuku-nav-row"
                      style={{ flex: 1, minWidth: 0 }}
                      onClick={() => {
                        onSelectTarget(host, target);
                        onClose();
                      }}
                    >
                      <span className="kr-kuku-nav-left">
                        <span
                          style={{
                            width: 16,
                            height: 16,
                            borderRadius: 999,
                            border: `2px solid ${selected ? "var(--primary)" : "var(--border)"}`,
                            background: selected ? "var(--primary)" : "transparent",
                            display: "inline-block",
                            flexShrink: 0,
                          }}
                        />
                        <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                          {target.name}
                        </span>
                      </span>
                      <span className="kr-kuku-nav-right" style={{ flexShrink: 0 }}>
                        {target.resolution[0]}×{target.resolution[1]} · {target.refresh_rate}Hz
                      </span>
                    </Button>
                    {isVirt && host.host_id === activeHost.host_id && (
                      <Button variant="outline" size="sm"
                        type="button"
                        className="kr-btn"
                        disabled={virtualDispBusy}
                        style={{ height: 28, minHeight: 28, padding: "0 9px", fontSize: 11.5, flexShrink: 0 }}
                        onClick={() => {
                          setVirtualDispBusy(true);
                          void remoteApi
                            .removeRemoteVirtualDisplay(activeHost.host_id, target.id)
                            .then(async (updated) => {
                              onUntrackVirtualDisplay?.(activeHost.host_id, target.id);
                              await onRefreshHosts?.();
                              const nextTarget =
                                updated.find((tg) => !tg.capabilities.desktop?.is_virtual) ??
                                updated[0];
                              if (activeTarget.id === target.id && nextTarget) {
                                onSelectTarget({ ...activeHost, targets: updated }, nextTarget);
                              }
                              if (stagePrefs.mobileAutoVddOnAspectMismatch) {
                                const next = saveStageShortcutPreferences({
                                  mobileAutoVddOnAspectMismatch: false,
                                });
                                setStagePrefs(next);
                              }
                              onShowToast?.(t("stage.virtualDisplayRemovedToast"));
                            })
                            .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
                            .finally(() => setVirtualDispBusy(false));
                        }}
                      >
                        {t("stage.removeVirtualDisplayBtn")}
                      </Button>
                    )}
                  </div>
                );
              })}

              {isDesktopTarget && activeTarget.capabilities.desktop?.supports_virtual_display !== false && (
                <div
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                    padding: "10px 12px",
                    borderTop: "1px solid var(--muted)",
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                    }}
                  >
                    <span style={{ fontSize: 12, color: "var(--muted-foreground)" }}>
                      {t("stage.virtualDisplaySectionTitle")}
                    </span>
                    <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                      <span style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                        {t("stage.virtualDisplayHiDpiToggle")}
                      </span>
                      <ToggleSwitch label={t("stage.virtualDisplayHiDpiToggle")}
                        checked={virtualDispHiDpi}
                        onChange={() => {
                          setVirtualDispHiDpiTouched(true);
                          setVirtualDispHiDpi((v) => !v);
                        }}
                      />
                    </div>
                  </div>
                  <Button variant="destructive" size="sm"
                    type="button"
                    className={`kr-btn ${activeTarget.capabilities.desktop?.is_virtual ? "danger" : "primary"}`}
                    disabled={virtualDispBusy}
                    style={{ height: 34, minHeight: 34, fontSize: 12, width: "100%" }}
                    onClick={() => {
                      setVirtualDispBusy(true);
                      if (activeTarget.capabilities.desktop?.is_virtual) {
                        void remoteApi
                          .removeRemoteVirtualDisplay(activeHost.host_id, activeTarget.id)
                          .then(async (updated) => {
                            onUntrackVirtualDisplay?.(activeHost.host_id, activeTarget.id);
                            await onRefreshHosts?.();
                            const nextTarget =
                              updated.find((tg) => !tg.capabilities.desktop?.is_virtual) ??
                              updated[0];
                            if (nextTarget) {
                              onSelectTarget({ ...activeHost, targets: updated }, nextTarget);
                            }
                            if (stagePrefs.mobileAutoVddOnAspectMismatch) {
                              const next = saveStageShortcutPreferences({
                                mobileAutoVddOnAspectMismatch: false,
                              });
                              setStagePrefs(next);
                            }
                            onShowToast?.(t("stage.virtualDisplayRemovedToast"));
                            onClose();
                          })
                          .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
                          .finally(() => setVirtualDispBusy(false));
                        return;
                      }
                      const matched = computeMatchedSecondDisplayResolution(isMacTarget);
                      const beforeIds = new Set(activeHost.targets.map((tg) => tg.id));
                      const savedVirtScale =
                        getSavedDisplaySystemScale(activeHost.host_id, "", true)?.scalePercent ??
                        null;
                      const effVirtHiDpi =
                        savedVirtScale != null ? savedVirtScale > 100 : virtualDispHiDpi;
                      void remoteApi
                        .createRemoteVirtualDisplay(
                          activeHost.host_id,
                          matched.width,
                          matched.height,
                          60,
                          effVirtHiDpi,
                          null,
                          savedVirtScale
                        )
                        .then(async (updated) => {
                          await onRefreshHosts?.();
                          const newest =
                            updated.find((tg) => !beforeIds.has(tg.id) && tg.capabilities.desktop?.is_virtual) ??
                            [...updated].reverse().find((tg) => tg.capabilities.desktop?.is_virtual) ??
                            updated[updated.length - 1];
                          if (newest) {
                            onTrackVirtualDisplay?.(activeHost.host_id, newest.id);
                            onSelectTarget({ ...activeHost, targets: updated }, newest);
                          }
                          onShowToast?.(
                            t("stage.virtualDisplayCreatedToast", {
                              w: matched.width,
                              h: matched.height,
                              hz: 60,
                            })
                          );
                          onClose();
                        })
                        .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
                        .finally(() => setVirtualDispBusy(false));
                    }}
                  >
                    {activeTarget.capabilities.desktop?.is_virtual
                      ? t("secondDisplay.oneTapDisableBtn")
                      : t("secondDisplay.oneTapEnableBtn")}
                  </Button>
                  <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr", gap: 6 }}>
                    {[
                      { label: "+ 1080p", w: 1920, h: 1080, hz: 60 },
                      { label: "+ 2K 144Hz", w: 2560, h: 1440, hz: 144 },
                      { label: "+ 4K", w: 3840, h: 2160, hz: 60 },
                    ].map((preset) => (
                      <Button variant="outline" size="sm"
                        key={preset.label}
                        type="button"
                        className="kr-btn"
                        disabled={virtualDispBusy}
                        style={{ height: 32, minHeight: 32, fontSize: 11.5 }}
                        onClick={() => {
                          const beforeIds = new Set(activeHost.targets.map((tg) => tg.id));
                          const savedVirtScale =
                            getSavedDisplaySystemScale(activeHost.host_id, "", true)
                              ?.scalePercent ?? null;
                          const effVirtHiDpi =
                            savedVirtScale != null ? savedVirtScale > 100 : virtualDispHiDpi;
                          setVirtualDispBusy(true);
                          void remoteApi
                            .createRemoteVirtualDisplay(
                              activeHost.host_id,
                              preset.w,
                              preset.h,
                              preset.hz,
                              effVirtHiDpi,
                              null,
                              savedVirtScale
                            )
                            .then(async (updated) => {
                              await onRefreshHosts?.();
                              const newest =
                                updated.find((tg) => !beforeIds.has(tg.id) && tg.capabilities.desktop?.is_virtual) ??
                                [...updated]
                                  .reverse()
                                  .find((tg) => tg.capabilities.desktop?.is_virtual) ??
                                updated[updated.length - 1];
                              if (newest) {
                                onTrackVirtualDisplay?.(activeHost.host_id, newest.id);
                                onSelectTarget({ ...activeHost, targets: updated }, newest);
                              }
                              onShowToast?.(
                                t("stage.virtualDisplayCreatedToast", {
                                  w: preset.w,
                                  h: preset.h,
                                  hz: preset.hz,
                                })
                              );
                              onClose();
                            })
                            .catch((err) => onShowToast?.(localizeRemoteError(err, t)))
                            .finally(() => setVirtualDispBusy(false));
                        }}
                      >
                        {preset.label}
                      </Button>
                    ))}
                  </div>
                </div>
              )}
            </div>
          </>
        )}

        {page === "security" && (
          <>
            {renderBackHeader(t("kuku.menuSecurity"))}

            <div className="kr-kuku-card-group">
              {supportsBlackout && onToggleBlackout && (
                <div className="kr-kuku-row-item">
                  <div>
                    <div style={{ fontSize: 14, fontWeight: 600 }}>{t("kuku.secBlackoutTitle")}</div>
                    <div style={{ fontSize: 11.5, color: "var(--muted-foreground)", marginTop: 2 }}>
                      {t("kuku.secBlackoutDesc")}
                    </div>
                  </div>
                  <ToggleSwitch label={t("kuku.secBlackoutTitle")} checked={blackoutEnabled} onChange={onToggleBlackout} />
                </div>
              )}

              <div className="kr-kuku-row-item" style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                  <div>
                    <div style={{ fontSize: 14, fontWeight: 600 }}>{t("kuku.secAutoUnlockTitle")}</div>
                    <div style={{ fontSize: 11.5, color: "var(--muted-foreground)", marginTop: 2 }}>
                      {t("kuku.secAutoUnlockDesc")}
                    </div>
                  </div>
                  <ToggleSwitch label={t("kuku.secAutoUnlockTitle")}
                    checked={autoUnlockEnabled}
                    onChange={() => onChangeAutoUnlock(!autoUnlockEnabled, autoUnlockPassword)}
                  />
                </div>
                {autoUnlockEnabled && (
                  <div style={{ display: "flex", gap: 8 }}>
                    <Input
                      type="password"
                      className="kr-input"
                      style={{ flex: 1, height: 34, fontSize: 13 }}
                      value={autoUnlockPassword}
                      onChange={(e) => onChangeAutoUnlock(true, e.target.value)}
                      placeholder={t("kuku.secAutoUnlockPh")}
                    />
                    <Button variant="default" size="sm"
                      type="button"
                      className="kr-btn primary"
                      style={{ height: 34, minHeight: 34, fontSize: 12 }}
                      disabled={!autoUnlockPassword}
                      onClick={() => {
                        onTriggerAutoUnlockNow();
                        onClose();
                      }}
                    >
                      {t("kuku.secUnlockNowBtn")}
                    </Button>
                  </div>
                )}
              </div>

              <div className="kr-kuku-row-item">
                <span style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.secLockOnExit")}</span>
                <ToggleSwitch label={t("kuku.secLockOnExit")} checked={lockHostOnExit} onChange={onToggleLockHostOnExit} />
              </div>

              {onToggleRemoteAudio && (
                <div className="kr-kuku-row-item" style={{ alignItems: "flex-start", gap: 10 }}>
                  <div style={{ flex: 1, minWidth: 0 }}>
                    <div style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.remoteAudioTitle")}</div>
                    <div style={{ fontSize: 11.5, color: "var(--muted-foreground)", marginTop: 2, lineHeight: 1.4 }}>
                      {t("kuku.remoteAudioDesc")}
                    </div>
                  </div>
                  <ToggleSwitch label={t("kuku.remoteAudioTitle")} checked={remoteAudioEnabled} onChange={onToggleRemoteAudio} />
                </div>
              )}

              <div className="kr-kuku-row-item">
                <span style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.secHostMute")}</span>
                <ToggleSwitch label={t("kuku.secHostMute")} checked={hostMuted} onChange={onToggleHostMuted} />
              </div>

              <div className="kr-kuku-row-item">
                <span style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.secRestoreSound")}</span>
                <ToggleSwitch label={t("kuku.secRestoreSound")} checked={restoreSoundOnExit} onChange={onToggleRestoreSoundOnExit} />
              </div>
            </div>
          </>
        )}

        {page === "peripherals" && (
          <>
            {renderBackHeader(t("kuku.menuPeripherals"))}

            <div className="kr-kuku-card-group">
              {isMacTarget && !isLocalMacClient() && onToggleWinToMacModifierMap ? (() => {
                const effMap = winToMacModifierMap ?? DEFAULT_WIN_TO_MAC_MODIFIER_MAP;
                const preset = detectWinToMacModifierPreset(effMap);
                const modeLabelKey =
                  preset === "default"
                    ? "kuku.periphWinToMacDefault"
                    : preset === "physical_mac"
                    ? "kuku.periphWinToMacPhysical"
                    : preset === "direct"
                    ? "kuku.periphWinToMacDirect"
                    : "kuku.periphWinToMacCustom";
                return (
                  <div className="kr-kuku-row-item">
                    <span>{t(modeLabelKey)}</span>
                    <ToggleSwitch label={t(modeLabelKey)} checked={preset !== "direct"} onChange={onToggleWinToMacModifierMap} />
                  </div>
                );
              })() : !isMacTarget && isLocalMacClient() ? (() => {
                const effMode: MacWinKeymapMode =
                  macWinKeymapMode ?? (smartMacWinMap ? "smart_hybrid" : "direct");
                const modeLabelKey =
                  effMode === "smart_hybrid"
                    ? "kuku.periphKbdHybrid"
                    : effMode === "swap_cmd_ctrl"
                    ? "kuku.periphKbdSwap"
                    : "kuku.periphKbdDirect";
                return (
                  <div className="kr-kuku-row-item">
                    <span>{t(modeLabelKey)}</span>
                    <ToggleSwitch label={t(modeLabelKey)} checked={effMode !== "direct"} onChange={onToggleSmartMacWinMap} />
                  </div>
                );
              })() : null}

              <div className="kr-kuku-row-item">
                <div style={{ minWidth: 0, paddingRight: 8 }}>
                  <div style={{ fontSize: 14, fontWeight: 500 }}>
                    {t("stage.proMagicKeyboardGrab")}
                  </div>
                  <div
                    style={{
                      fontSize: 11.5,
                      color: "var(--muted-foreground)",
                      marginTop: 2,
                      lineHeight: 1.35,
                    }}
                  >
                    {t("stage.proMagicKeyboardGrabDesc")}
                  </div>
                </div>
                <ToggleSwitch label={t("stage.proMagicKeyboardGrab")}
                  checked={stagePrefs.captureSystemShortcuts}
                  onChange={() => {
                    const next = saveStageShortcutPreferences({
                      captureSystemShortcuts: !stagePrefs.captureSystemShortcuts,
                    });
                    setStagePrefs(next);
                  }}
                />
              </div>

              <div className="kr-kuku-row-item">
                <div style={{ minWidth: 0, paddingRight: 8 }}>
                  <div style={{ fontSize: 14, fontWeight: 500 }}>
                    {t("stage.proTrackpadPassthrough")}
                  </div>
                  <div
                    style={{
                      fontSize: 11.5,
                      color: "var(--muted-foreground)",
                      marginTop: 2,
                      lineHeight: 1.35,
                    }}
                  >
                    {t("stage.proTrackpadPassthroughDesc")}
                  </div>
                </div>
                <ToggleSwitch label={t("stage.proTrackpadPassthrough")}
                  checked={stagePrefs.trackpadGesturePassthrough}
                  onChange={() => {
                    const next = saveStageShortcutPreferences({
                      trackpadGesturePassthrough: !stagePrefs.trackpadGesturePassthrough,
                    });
                    setStagePrefs(next);
                  }}
                />
              </div>

              {(() => {
                const currentImeBarMode =
                  (
                    stagePrefs as {
                      mobileImeShortcutBarMode?: "always" | "landscape_auto" | "never";
                    }
                  ).mobileImeShortcutBarMode ?? "landscape_auto";
                const imeBarOptions: Array<{
                  mode: "always" | "landscape_auto" | "never";
                  label: string;
                }> = [
                  { mode: "always", label: t("kuku.imeShortcutBarAlways") },
                  { mode: "landscape_auto", label: t("kuku.imeShortcutBarLandscapeAuto") },
                  { mode: "never", label: t("kuku.imeShortcutBarNever") },
                ];
                return (
                  <div
                    className="kr-kuku-row-item"
                    style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}
                  >
                    <div>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>
                        {t("kuku.imeShortcutBarTitle")}
                      </div>
                      <div
                        style={{
                          fontSize: 11.5,
                          color: "var(--muted-foreground)",
                          marginTop: 2,
                          lineHeight: 1.4,
                        }}
                      >
                        {t("kuku.imeShortcutBarDesc")}
                      </div>
                    </div>
                    <div className="kr-kuku-segmented">
                      {imeBarOptions.map((opt) => {
                        const active = currentImeBarMode === opt.mode;
                        return (
                          <Button variant="ghost" size="sm"
                            key={opt.mode}
                            type="button"
                            aria-pressed={active}
                            className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                            style={{ height: 34, fontSize: 12 }}
                            onClick={() => {
                              const next = saveStageShortcutPreferences({
                                mobileImeShortcutBarMode: opt.mode,
                              } as Partial<StageShortcutPreferences>);
                              setStagePrefs(next);
                            }}
                          >
                            <span>{opt.label}</span>
                            {active && (
                              <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                            )}
                          </Button>
                        );
                      })}
                    </div>
                  </div>
                );
              })()}

              {(() => {
                const currentImeBarStyle =
                  stagePrefs.mobileImeShortcutBarStyle ?? "standard";
                const imeStyleOptions = [
                  { mode: "standard" as const, label: t("kuku.imeShortcutBarStyleStandard") },
                  { mode: "termux" as const, label: t("kuku.imeShortcutBarStyleTermux") },
                ];
                return (
                  <div
                    className="kr-kuku-row-item"
                    style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}
                  >
                    <div>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>
                        {t("kuku.imeShortcutBarStyleTitle")}
                      </div>
                      <div
                        style={{
                          fontSize: 11.5,
                          color: "var(--muted-foreground)",
                          marginTop: 2,
                          lineHeight: 1.4,
                        }}
                      >
                        {t("kuku.imeShortcutBarStyleDesc")}
                      </div>
                    </div>
                    <div className="kr-kuku-segmented">
                      {imeStyleOptions.map((opt) => {
                        const active = currentImeBarStyle === opt.mode;
                        return (
                          <Button variant="ghost" size="sm"
                            key={opt.mode}
                            type="button"
                            aria-pressed={active}
                            className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                            style={{ height: 34, fontSize: 12 }}
                            onClick={() => {
                              const next = saveStageShortcutPreferences({
                                mobileImeShortcutBarStyle: opt.mode,
                              });
                              setStagePrefs(next);
                            }}
                          >
                            <span>{opt.label}</span>
                            {active && (
                              <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                            )}
                          </Button>
                        );
                      })}
                    </div>
                  </div>
                );
              })()}

              {(() => {
                const currentPcLayout =
                  stagePrefs.mobilePcKeyboardLayout ?? "classic_2page";
                const pcLayoutOptions = [
                  { mode: "classic_2page" as const, label: t("kuku.pcKbdLayoutClassic") },
                  { mode: "full_pc" as const, label: t("kuku.pcKbdLayoutFull") },
                ];
                return (
                  <div
                    className="kr-kuku-row-item"
                    style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}
                  >
                    <div>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>
                        {t("kuku.pcKbdLayoutTitle")}
                      </div>
                      <div
                        style={{
                          fontSize: 11.5,
                          color: "var(--muted-foreground)",
                          marginTop: 2,
                          lineHeight: 1.4,
                        }}
                      >
                        {t("kuku.pcKbdLayoutDesc")}
                      </div>
                    </div>
                    <div className="kr-kuku-segmented">
                      {pcLayoutOptions.map((opt) => {
                        const active = currentPcLayout === opt.mode;
                        return (
                          <Button variant="ghost" size="sm"
                            key={opt.mode}
                            type="button"
                            aria-pressed={active}
                            className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                            style={{ height: 34, fontSize: 12 }}
                            onClick={() => {
                              const next = saveStageShortcutPreferences({
                                mobilePcKeyboardLayout: opt.mode,
                              });
                              setStagePrefs(next);
                            }}
                          >
                            <span>{opt.label}</span>
                            {active && (
                              <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                            )}
                          </Button>
                        );
                      })}
                    </div>
                  </div>
                );
              })()}

              {isDesktopTarget && (
                <>
                  <div className="kr-kuku-row-item" style={{ flexDirection: "column", alignItems: "stretch", gap: 6 }}>
                    <div style={{ display: "flex", justifyContent: "space-between", fontSize: 13.5 }}>
                      <span>{t("kuku.periphPtrSpeed")}</span>
                      <strong style={{ color: "var(--foreground)" }}>{pointerSpeed.toFixed(1)}x</strong>
                    </div>
                    <InteractiveRangeSlider label={t("kuku.periphPtrSpeed")}
                      min={0.6}
                      max={2.2}
                      step={0.1}
                      value={pointerSpeed}
                      onCommit={(val) => onChangePointerSpeed(val)}
                    />
                  </div>

                  <div className="kr-kuku-row-item">
                    <div>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.ptrAccelTitle")}</div>
                      <div style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                        {t("kuku.ptrAccelDesc")}
                      </div>
                    </div>
                    <ToggleSwitch
                      label={t("kuku.ptrAccelTitle")}
                      checked={stagePrefs.mobilePointerAcceleration === true}
                      onChange={() => {
                        const next = saveStageShortcutPreferences({
                          mobilePointerAcceleration: !stagePrefs.mobilePointerAcceleration,
                        });
                        setStagePrefs(next);
                      }}
                    />
                  </div>

                  {activeTarget.capabilities.desktop?.supports_hide_host_cursor !== false &&
                    onToggleHostCursorHidden && (
                      <div className="kr-kuku-row-item">
                        <div>
                          <div style={{ fontSize: 14, fontWeight: 500 }}>
                            {t("stage.hideHostCursorBtn")}
                          </div>
                          <div style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                            {t("stage.hideHostCursorDesc")}
                          </div>
                        </div>
                        <ToggleSwitch label={t("stage.hideHostCursorBtn")}
                          checked={hostCursorHidden}
                          onChange={onToggleHostCursorHidden}
                        />
                      </div>
                    )}

                  <div className="kr-kuku-row-item">
                    <div>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.periphAutoHideTitle")}</div>
                      <div style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                        {t("kuku.periphAutoHideDesc")}
                      </div>
                    </div>
                    <ToggleSwitch label={t("kuku.periphAutoHideTitle")} checked={autoHideCursor} onChange={onToggleAutoHideCursor} />
                  </div>

                  <div className="kr-kuku-row-item">
                    <div>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.periphEdgeZonesTitle")}</div>
                      <div style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                        {t("kuku.periphEdgeZonesDesc")}
                      </div>
                    </div>
                    <ToggleSwitch label={t("kuku.periphEdgeZonesTitle")} checked={edgeShortcutsVisible} onChange={onToggleEdgeShortcuts} />
                  </div>
                </>
              )}

              <div className="kr-kuku-row-item">
                <span>{t("kuku.periphGamepad")}</span>
                <span style={{ fontSize: 12.5, color: gamepadConnected ? "var(--ku-good)" : "var(--muted-foreground)" }}>
                  {gamepadConnected ? t("kuku.periphConnected") : t("kuku.periphNone")}
                </span>
              </div>
            </div>

            <div className="kr-kuku-card-group">
              <div className="kr-kuku-row-item">
                <span>{t("kuku.microphone")}</span>
                <ToggleSwitch label={t("kuku.microphone")} checked={micEnabled} onChange={onToggleMic} />
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("kuku.periphShowMicQuick")}</span>
                <ToggleSwitch label={t("kuku.periphShowMicQuick")} checked={showMicInQuickBar} onChange={onToggleShowMicInQuickBar} />
              </div>
            </div>
          </>
        )}

        {page === "more" && (
          <>
            {renderBackHeader(t("kuku.menuMore"))}

            <div className="kr-kuku-card-group">
              {onOpenFileTransfer && (
              <Button variant="ghost" size="sm"
                type="button"
                className="kr-kuku-nav-row"
                onClick={() => {
                  onClose();
                  onOpenFileTransfer();
                }}
              >
                <span className="kr-kuku-nav-left">
                  <Folder />
                  <span>{t("kuku.moreFileTransfer")}</span>
                </span>
                <span className="kr-kuku-nav-right"><ChevronRight /></span>
              </Button>
              )}

              {onOpenPortMapping && (
                <Button variant="ghost" size="sm"
                  type="button"
                  className="kr-kuku-nav-row"
                  onClick={() => {
                    onClose();
                    onOpenPortMapping();
                  }}
                >
                  <span className="kr-kuku-nav-left">
                    <ArrowRightLeft />
                    <span>{t("portMapping.entryBtn")}</span>
                  </span>
                  <span className="kr-kuku-nav-right">
                    {portMappingActiveCount > 0 && (
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          justifyContent: "center",
                          minWidth: 18,
                          height: 18,
                          padding: "0 5px",
                          borderRadius: 999,
                          fontSize: 11,
                          fontWeight: 700,
                          lineHeight: 1,
                          background: "rgba(52, 211, 153, 0.18)",
                          color: "var(--ku-good)",
                          border: "1px solid rgba(52, 211, 153, 0.36)",
                        }}
                      >
                        {portMappingActiveCount}
                      </span>
                    )}
                    <ChevronRight />
                  </span>
                </Button>
              )}

              <Button variant="ghost" size="sm"
                type="button"
                className="kr-kuku-nav-row"
                onClick={() => setPage("network")}
              >
                <span className="kr-kuku-nav-left">
                  <Signal />
                  <span>{t("kuku.moreNetworkStatus")}</span>
                </span>
                <span className="kr-kuku-nav-right">
                  <span style={{ color: "var(--ku-good)" }}>{rttDisplay} ms</span>
                  <ChevronRight />
                </span>
              </Button>

              <Button variant="ghost" size="sm"
                type="button"
                className="kr-kuku-nav-row"
                onClick={() => {
                  onClose();
                  onEnterMiniWindow();
                }}
              >
                <span className="kr-kuku-nav-left">
                  <PictureInPicture2 />
                  <span>{t("kuku.miniWindow")}</span>
                </span>
                <span className="kr-kuku-nav-right"><ChevronRight /></span>
              </Button>

              <div className="kr-kuku-row-item">
                <div style={{ minWidth: 0, flex: 1, paddingRight: 8 }}>
                  <div style={{ fontSize: 14, fontWeight: 500 }}>
                    {t("stage.prefKeepConnOnExitTitle")}
                  </div>
                  <div style={{ fontSize: 11.5, color: "var(--muted-foreground)", marginTop: 2, lineHeight: 1.4 }}>
                    {t("stage.prefKeepConnOnExitDesc")}
                  </div>
                </div>
                <ToggleSwitch label={t("stage.prefKeepConnOnExitTitle")}
                  checked={stagePrefs.keepConnectionOnStageExit}
                  onChange={() =>
                    setStagePrefs((prev) =>
                      saveStageShortcutPreferences({
                        ...prev,
                        keepConnectionOnStageExit: !prev.keepConnectionOnStageExit,
                      })
                    )
                  }
                />
              </div>

              {!isWebControllerRuntime() && (
                <div className="kr-kuku-row-item">
                  <div style={{ minWidth: 0, flex: 1, paddingRight: 8 }}>
                    <div style={{ fontSize: 14, fontWeight: 500 }}>
                      {t("stage.prefMobileAutoPipTitle")}
                    </div>
                    <div style={{ fontSize: 11.5, color: "var(--muted-foreground)", marginTop: 2, lineHeight: 1.4 }}>
                      {t("stage.prefMobileAutoPipDesc")}
                    </div>
                  </div>
                  <ToggleSwitch label={t("stage.prefMobileAutoPipTitle")}
                    checked={stagePrefs.mobileAutoPipOnBackground}
                    onChange={() =>
                      setStagePrefs((prev) =>
                        saveStageShortcutPreferences({
                          ...prev,
                          mobileAutoPipOnBackground: !prev.mobileAutoPipOnBackground,
                        })
                      )
                    }
                  />
                </div>
              )}

              {(() => {
                const curTopHudMode: StageTopBarMode =
                  stagePrefs.stageTopBarMode ?? "auto";
                const topHudOptions: Array<{
                  mode: StageTopBarMode;
                  label: string;
                }> = [
                  { mode: "auto", label: t("stage.topBarModeAuto") },
                  { mode: "pinned", label: t("stage.topBarModePinned") },
                  { mode: "auto_hide", label: t("stage.topBarModeAutoHide") },
                  { mode: "locked_hidden", label: t("stage.topBarModeLockedHidden") },
                ];
                return (
                  <div
                    className="kr-kuku-row-item"
                    style={{
                      flexDirection: "column",
                      alignItems: "stretch",
                      gap: 8,
                    }}
                  >
                    <div>
                      <div style={{ fontSize: 14, fontWeight: 500 }}>
                        {t("kuku.mobileTopHudModeTitle")}
                      </div>
                      <div
                        style={{
                          fontSize: 11.5,
                          color: "var(--muted-foreground)",
                          marginTop: 2,
                          lineHeight: 1.4,
                        }}
                      >
                        {t("kuku.mobileTopHudModeDesc")}
                      </div>
                    </div>
                    <div className="kr-kuku-segmented">
                      {topHudOptions.map((opt) => {
                        const active = curTopHudMode === opt.mode;
                        return (
                          <Button variant="ghost" size="sm"
                            key={opt.mode}
                            type="button"
                            aria-pressed={active}
                            className={`kr-kuku-seg-btn ${active ? "active" : ""}`}
                            style={{ minHeight: 34, height: "auto", fontSize: 12 }}
                            onClick={() => {
                              if (opt.mode === "locked_hidden") {
                                const { patch } = computeToggleLockHideTopBarPatch(
                                  stagePrefs,
                                  false
                                );
                                const next = saveStageShortcutPreferences(patch);
                                setStagePrefs(next);
                                onShowToast?.(t("stage.topBarLockedMobileToast"));
                              } else {
                                const wasLocked = stagePrefs.stageTopBarMode === "locked_hidden";
                                const next = saveStageShortcutPreferences({
                                  stageTopBarMode: opt.mode,
                                });
                                setStagePrefs(next);
                                if (wasLocked) {
                                  onShowToast?.(t("stage.topBarRestoredToast"));
                                }
                              }
                            }}
                          >
                            <span>{opt.label}</span>
                            {active && (
                              <span className="kr-kuku-seg-indicator" aria-hidden="true" />
                            )}
                          </Button>
                        );
                      })}
                    </div>
                  </div>
                );
              })()}

              <div className="kr-kuku-row-item">
                <span>{t("kuku.moreAutoHideBar")}</span>
                <ToggleSwitch label={t("kuku.moreAutoHideBar")} checked={autoHideToolbar} onChange={onToggleAutoHideToolbar} />
              </div>

              {onToggleShowHudStats && (
                <div className="kr-kuku-row-item">
                  <div>
                    <div style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.showHudStatsTitle")}</div>
                    <div style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                      {t("kuku.showHudStatsDesc")}
                    </div>
                  </div>
                  <ToggleSwitch label={t("kuku.showHudStatsTitle")} checked={showHudStats} onChange={onToggleShowHudStats} />
                </div>
              )}

              {onToggleAutoClipboard && (
                <div className="kr-kuku-row-item">
                  <span>{t("kuku.moreAutoClip")}</span>
                  <ToggleSwitch label={t("kuku.moreAutoClip")} checked={autoClipboard} onChange={onToggleAutoClipboard} />
                </div>
              )}

              <Button variant="ghost" size="sm"
                type="button"
                className="kr-kuku-nav-row"
                onClick={() => {
                  onClose();
                  onOpenGestureGuide();
                }}
              >
                <span className="kr-kuku-nav-left">
                  <BookOpen />
                  <span>{t("kuku.moreGuide")}</span>
                </span>
                <span className="kr-kuku-nav-right"><ChevronRight /></span>
              </Button>
            </div>

            <div style={{ display: "grid", gridTemplateColumns: onPasteLocalBundleToRemote ? "1fr 1fr 1fr" : "1fr 1fr", gap: 8 }}>
              <Button variant="outline" size="sm"
                type="button"
                className="kr-btn"
                onClick={() => {
                  onPushClipboard();
                  onClose();
                }}
              >
                {t("kuku.morePushClip")}
              </Button>
              <Button variant="outline" size="sm"
                type="button"
                className="kr-btn"
                onClick={() => {
                  onPullClipboard();
                  onClose();
                }}
              >
                {t("kuku.morePullClip")}
              </Button>
              {onPasteLocalBundleToRemote && (
                <Button variant="default" size="sm"
                  type="button"
                  className="kr-btn primary"
                  onClick={() => {
                    onPasteLocalBundleToRemote();
                    onClose();
                  }}
                >
                  {t("stage.pasteLocalBundleBtn")}
                </Button>
              )}
            </div>
          </>
        )}

        {page === "network" && (
          <>
            {renderBackHeader(t("kuku.moreNetworkStatus"), "more")}
            {renderRouteModeCard()}
            <div className="kr-kuku-card-group">
              {onToggleShowHudStats && (
                <div className="kr-kuku-row-item">
                  <div>
                    <div style={{ fontSize: 14, fontWeight: 500 }}>{t("kuku.showHudStatsTitle")}</div>
                    <div style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                      {t("kuku.showHudStatsDesc")}
                    </div>
                  </div>
                  <ToggleSwitch label={t("kuku.showHudStatsTitle")} checked={showHudStats} onChange={onToggleShowHudStats} />
                </div>
              )}
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netTransport")}</span>
                <strong style={{ color: "var(--foreground)" }}>
                  {activeHost.transport_kind === "direct_p2p" && activeHost.direct_network !== undefined
                    ? formatStageConnectionMode(t, activeHost, udpFastActive)
                    : resolveHostTransportTier(activeHost) === "overlay"
                    ? `${t("stage.badgeOverlayDirect")}${udpFastActive ? " · UDP" : ""}`
                    : isHostOnLan(activeHost)
                    ? udpFastActive
                      ? t("kuku.netLanUdp")
                      : t("kuku.netLanDirect")
                    : activeHost.transport_kind === "direct_p2p"
                    ? udpFastActive
                      ? t("kuku.netKrpUdp")
                      : t("kuku.netDirectP2p")
                    : activeHost.transport_kind === "self_hosted_relay"
                    ? udpFastActive
                      ? t("kuku.netSelfRelayUdp")
                      : t("kuku.netSelfRelay")
                    : udpFastActive
                    ? t("kuku.netRelayUdp")
                    : t("kuku.netOfficialRelay")}
                  {(() => {
                    const encShort = formatHostEncryptionShortLabel(t, activeHost);
                    return encShort ? ` · ${encShort}` : "";
                  })()}
                </strong>
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("proHome.telemEncryption")}</span>
                <strong style={{ color: "var(--foreground)", textAlign: "right" }}>
                  {formatHostEncryptionDetail(t, activeHost)}
                </strong>
              </div>
              {isHostOnLan(activeHost) && formatCleanPeerAddr(activeHost.addr) && (
                <div className="kr-kuku-row-item">
                  <span>{t("proHome.telemLanAddr")}</span>
                  <strong style={{ color: "var(--ku-good)" }}>
                    {formatCleanPeerAddr(activeHost.addr)}
                  </strong>
                </div>
              )}
              {isHostDirectWanP2p(activeHost) && formatCleanPeerAddr(activeHost.addr) && (
                <div className="kr-kuku-row-item">
                  <span>{t("proHome.telemP2pAddr")}</span>
                  <strong style={{ color: "var(--foreground)" }}>
                    {formatCleanPeerAddr(activeHost.addr)}
                  </strong>
                </div>
              )}
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netRtt")}</span>
                <strong style={{ color: "var(--ku-good)" }}>{rttDisplay} ms</strong>
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netSessionState")}</span>
                <strong
                  style={{
                    color:
                      pipelineDiag?.sessionState === "degraded" ? "var(--ku-warn)" : "var(--ku-good)",
                  }}
                >
                  {pipelineDiag?.sessionState === "degraded"
                    ? t("kuku.netStateDegraded")
                    : pipelineDiag?.sessionState === "still"
                    ? t("kuku.netStateStill")
                    : t("kuku.netStateHealthy")}
                </strong>
              </div>
              {udpFastActive && (
                <div className="kr-kuku-row-item">
                  <span>{t("kuku.netFecStatus")}</span>
                  <strong
                    style={{
                      color: pipelineDiag?.fecActive ? "var(--foreground)" : "var(--ku-good)",
                    }}
                  >
                    {pipelineDiag?.fecActive
                      ? t("kuku.netFecActive", { count: pipelineDiag.fecRecovered })
                      : (pipelineDiag?.fecRecovered ?? 0) > 0
                      ? t("kuku.netFecStandbyRecovered", {
                          count: pipelineDiag?.fecRecovered ?? 0,
                        })
                      : t("kuku.netFecSuppressed")}
                  </strong>
                </div>
              )}
              {pipelineDiag && (
                <div className="kr-kuku-row-item">
                  <span>{t("kuku.netPipelineStages")}</span>
                  <strong style={{ fontVariantNumeric: "tabular-nums" }}>
                    {pipelineDiag.captureMs.toFixed(1)} / {pipelineDiag.encodeMs.toFixed(1)} /{" "}
                    {pipelineDiag.pacerMs.toFixed(1)} / {pipelineDiag.decodeMs.toFixed(1)} ms
                  </strong>
                </div>
              )}
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netLiveSpeed")}</span>
                <strong style={{ color: "var(--foreground)" }}>
                  {liveSpeedKbps / 8 < 0.5
                    ? t("kuku.netIdleZeroSpeed")
                    : liveSpeedKbps / 8 >= 1024
                    ? `${(liveSpeedKbps / 8 / 1024).toFixed(2)} MB/s`
                    : `${Math.max(1, Math.round(liveSpeedKbps / 8))} KB/s`}
                </strong>
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netFpsCap")}</span>
                <strong>
                  {streamStats.fps > 0 ? `${streamStats.fps} FPS` : t("kuku.netIdleZeroFps")} / {targetFps} FPS
                </strong>
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netRes")}</span>
                <strong>
                  {streamStats.w || activeTarget.resolution[0]} × {streamStats.h || activeTarget.resolution[1]}
                </strong>
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netCodec")}</span>
                <strong>
                  {activeCodecLabel}
                  {yuv444StatusBadge ? ` · ${yuv444StatusBadge}` : ""}
                </strong>
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netBitrate")}</span>
                <strong>
                  {effectiveMbps < 1
                    ? `${Math.round(effectiveMbps * 1000)} Kbps`
                    : `${effectiveMbps.toFixed(1)} Mbps`}
                </strong>
              </div>
              <div className="kr-kuku-row-item">
                <span>{t("kuku.netTraffic")}</span>
                <strong>{trafficMb.toFixed(2)} MB</strong>
              </div>
            </div>
          </>
        )}

        {page === "host_ota" && activeHost.supports_remote_ota && (() => {
          const hostSt = remoteHostUpdateStatus;
          const hostCurVer = activeHost.host_app_version || hostSt?.current_version || "";
          const otaActive = isRemoteHostOtaActive(hostSt) || triggeringHostOta;
          const otaDone = isRemoteHostOtaDone(hostSt);
          const otaError = isRemoteHostOtaError(hostSt);
          const hasUpdate = hasRemoteHostOtaUpdate(hostSt);
          const pct = hostSt ? Math.min(100, Math.max(0, Math.round(hostSt.percent || 0))) : 0;
          const isIndeterminate = isRemoteHostOtaIndeterminate(hostSt, triggeringHostOta);
          const tierBg =
            hostSt?.update_mode === "ui_hot"
              ? "rgba(34, 197, 94, 0.18)"
              : hostSt?.update_mode === "core_silent"
              ? "var(--muted)"
              : "rgba(245, 158, 11, 0.18)";
          const tierColor =
            hostSt?.update_mode === "ui_hot"
              ? "var(--ku-good)"
              : hostSt?.update_mode === "core_silent"
              ? "var(--foreground)"
              : "var(--ku-warn)";

          return (
            <>
              {renderBackHeader(t("stage.hostOtaMenuBtn"))}
              <div className="kr-kuku-card-group">
                <div className="kr-kuku-row-item" style={{ flexWrap: "wrap", gap: 8 }}>
                  <span style={{ fontSize: 13.5 }}>{t("stage.hostOtaCurrentVerLabel")}</span>
                  <strong style={{ fontVariantNumeric: "tabular-nums", color: "var(--foreground)" }}>
                    {hostCurVer ? `v${hostCurVer.replace(/^v/i, "")}` : "—"}
                  </strong>
                </div>

                {hasUpdate && hostSt?.latest_version && (
                  <div className="kr-kuku-row-item" style={{ flexWrap: "wrap", gap: 8 }}>
                    <span style={{ fontSize: 13.5 }}>{t("stage.hostOtaTargetVerLabel")}</span>
                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                      <strong style={{ color: "var(--ku-good)", fontVariantNumeric: "tabular-nums" }}>
                        v{hostSt.latest_version.replace(/^v/i, "")}
                      </strong>
                      {hostSt.file_size_bytes > 0 && (
                        <span style={{ fontSize: 11.5, color: "var(--muted-foreground)" }}>
                          {formatRemoteHostOtaBytes(hostSt.file_size_bytes)}
                        </span>
                      )}
                    </div>
                  </div>
                )}

                {hostSt && hostSt.update_mode !== "none" && (
                  <div className="kr-kuku-row-item" style={{ flexWrap: "wrap", gap: 8 }}>
                    <span style={{ fontSize: 13.5 }}>{t("stage.hostOtaModeLabel")}</span>
                    <span
                      style={{
                        fontSize: 11.5,
                        fontWeight: 600,
                        padding: "3px 9px",
                        borderRadius: 999,
                        background: tierBg,
                        color: tierColor,
                      }}
                    >
                      {getRemoteHostOtaTierLabel(hostSt.update_mode, t)}
                    </span>
                  </div>
                )}

                {hostSt && (otaActive || otaDone || otaError) && (
                  <div
                    className="kr-kuku-row-item"
                    style={{ flexDirection: "column", alignItems: "stretch", gap: 8 }}
                  >
                    <div
                      style={{
                        display: "flex",
                        justifyContent: "space-between",
                        alignItems: "center",
                        gap: 8,
                        fontSize: 12.5,
                        color: otaError ? "var(--destructive)" : otaDone ? "var(--ku-good)" : "var(--foreground)",
                      }}
                    >
                      <span style={{ minWidth: 0, wordBreak: "break-word" }}>
                        {hostSt
                          ? getRemoteHostOtaStageLabel(hostSt, t)
                          : t("proHome.updStageDownloading")}
                      </span>
                      <strong style={{ fontVariantNumeric: "tabular-nums", flexShrink: 0 }}>
                        {isIndeterminate ? "…" : `${pct}%`}
                      </strong>
                    </div>
                    <div
                      role="progressbar"
                      aria-label={t("stage.hostOtaMenuBtn")}
                      aria-valuemin={0}
                      aria-valuemax={100}
                      aria-valuenow={isIndeterminate ? undefined : pct}
                      style={{
                        width: "100%",
                        height: 6,
                        borderRadius: 999,
                        background: "var(--muted)",
                        overflow: "hidden",
                      }}
                    >
                      <div
                        className={isIndeterminate ? "kr-host-ota-bar-indeterminate" : undefined}
                        style={{
                          width: isIndeterminate ? "42%" : `${Math.max(otaActive ? 6 : 0, pct)}%`,
                          height: "100%",
                          borderRadius: 999,
                          background: otaError
                            ? "var(--destructive)"
                            : otaDone
                            ? "var(--ku-good)"
                            : "var(--primary)",
                          transition: isIndeterminate ? undefined : "width 0.16s ease",
                        }}
                      />
                    </div>
                  </div>
                )}

                {hostSt?.changelog && hasUpdate && (
                  <div
                    className="kr-kuku-row-item"
                    style={{
                      flexDirection: "column",
                      alignItems: "stretch",
                      gap: 4,
                      fontSize: 12,
                      color: "var(--muted-foreground)",
                      lineHeight: 1.5,
                    }}
                  >
                    {hostSt.changelog}
                  </div>
                )}
              </div>

              <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }}>
                <Button variant="outline" size="sm"
                  type="button"
                  className="kr-btn"
                  style={{ flex: "1 1 120px", minHeight: 40 }}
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
                    style={{ flex: "1 1 140px", minHeight: 40 }}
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
                {activeHost?.connected && (
                  <Button
                    variant="outline"
                    size="sm"
                    type="button"
                    className="kr-btn"
                    style={{ flex: "1 1 160px", minHeight: 40 }}
                    disabled={exportingHostLogs}
                    onClick={handleExportHostLogs}
                  >
                    {exportingHostLogs
                      ? t("stage.exportHostDiagLogsBusy")
                      : t("stage.exportHostDiagLogsBtn")}
                  </Button>
                )}
              </div>
            </>
          );
        })()}

        {page === "shortcuts" && (
          <>
            {renderBackHeader(t("kuku.menuShortcuts"))}
            {isDesktopTarget ? (
              <>
                <div className="kr-crc-section">
                  <div className="kr-crc-section-head">
                    <span className="kr-crc-section-title">
                      {t("kuku.customCombosSectionTitle")}
                    </span>
                    {!crcEditorOpen && (
                      <div className="kr-crc-section-actions">
                        {stagePrefs.customRemoteCombos.length > 0 && (
                          <Button
                            variant="ghost"
                            size="sm"
                            type="button"
                            className="kr-crc-manage-btn"
                            onClick={() => setCrcManageMode((prev) => !prev)}
                          >
                            {crcManageMode ? t("kuku.crcDoneBtn") : t("kuku.crcManageBtn")}
                          </Button>
                        )}
                        <Button
                          variant="outline"
                          size="sm"
                          type="button"
                          className="kr-crc-add-btn"
                          disabled={stagePrefs.customRemoteCombos.length >= MAX_CUSTOM_REMOTE_COMBOS}
                          onClick={() => {
                            setCrcEditingItem(null);
                            setCrcManageMode(false);
                            setCrcEditorOpen(true);
                          }}
                        >
                          <Plus />
                          <span>{t("kuku.crcAddBtn")}</span>
                        </Button>
                      </div>
                    )}
                  </div>

                  {crcEditorOpen ? (
                    <CustomRemoteComboEditor
                      t={t}
                      isMacTarget={isMacTarget}
                      initialItem={crcEditingItem}
                      maxReached={stagePrefs.customRemoteCombos.length >= MAX_CUSTOM_REMOTE_COMBOS}
                      onSave={(payload) => {
                        const next = upsertCustomRemoteCombo(stagePrefs.customRemoteCombos, payload);
                        const saved = saveStageShortcutPreferences({ customRemoteCombos: next });
                        setStagePrefs(saved);
                        setCrcEditorOpen(false);
                        setCrcEditingItem(null);
                      }}
                      onDelete={(id) => {
                        const next = deleteCustomRemoteCombo(stagePrefs.customRemoteCombos, id);
                        const saved = saveStageShortcutPreferences({ customRemoteCombos: next });
                        setStagePrefs(saved);
                        setCrcEditorOpen(false);
                        setCrcEditingItem(null);
                      }}
                      onCancel={() => {
                        setCrcEditorOpen(false);
                        setCrcEditingItem(null);
                      }}
                    />
                  ) : stagePrefs.customRemoteCombos.length === 0 ? (
                    <div className="kr-crc-empty">{t("kuku.crcEmptyHint")}</div>
                  ) : crcManageMode ? (
                    <div className="kr-crc-manage-list">
                      {stagePrefs.customRemoteCombos.map((item, idx) => {
                        const chordText = formatRemoteComboForDisplay(item.combo, isMacTarget);
                        const primaryText = item.label || chordText;
                        return (
                          <div key={item.id} className="kr-crc-manage-row">
                            <div className="kr-crc-manage-info">
                              <span className="kr-crc-manage-label">{primaryText}</span>
                              {item.label && item.label !== chordText && (
                                <span className="kr-crc-manage-chord">{chordText}</span>
                              )}
                            </div>
                            <div className="kr-crc-manage-btns">
                              <Button
                                variant="ghost"
                                size="icon-xs"
                                type="button"
                                className="kr-crc-icon-btn"
                                disabled={idx === 0}
                                aria-label={t("kuku.crcMoveUpAria")}
                                onClick={() => {
                                  const next = reorderCustomRemoteCombos(
                                    stagePrefs.customRemoteCombos,
                                    idx,
                                    idx - 1
                                  );
                                  const saved = saveStageShortcutPreferences({
                                    customRemoteCombos: next,
                                  });
                                  setStagePrefs(saved);
                                }}
                              >
                                <ArrowUp />
                              </Button>
                              <Button
                                variant="ghost"
                                size="icon-xs"
                                type="button"
                                className="kr-crc-icon-btn"
                                disabled={idx === stagePrefs.customRemoteCombos.length - 1}
                                aria-label={t("kuku.crcMoveDownAria")}
                                onClick={() => {
                                  const next = reorderCustomRemoteCombos(
                                    stagePrefs.customRemoteCombos,
                                    idx,
                                    idx + 1
                                  );
                                  const saved = saveStageShortcutPreferences({
                                    customRemoteCombos: next,
                                  });
                                  setStagePrefs(saved);
                                }}
                              >
                                <ArrowDown />
                              </Button>
                              <Button
                                variant="ghost"
                                size="icon-xs"
                                type="button"
                                className="kr-crc-icon-btn"
                                aria-label={t("kuku.crcEditAria")}
                                onClick={() => {
                                  setCrcEditingItem(item);
                                  setCrcEditorOpen(true);
                                }}
                              >
                                <Pencil />
                              </Button>
                              <Button
                                variant="ghost"
                                size="icon-xs"
                                type="button"
                                className="kr-crc-icon-btn kr-crc-icon-btn-danger"
                                aria-label={t("kuku.customCombosDeleteAria")}
                                onClick={() => {
                                  const next = deleteCustomRemoteCombo(
                                    stagePrefs.customRemoteCombos,
                                    item.id
                                  );
                                  const saved = saveStageShortcutPreferences({
                                    customRemoteCombos: next,
                                  });
                                  setStagePrefs(saved);
                                }}
                              >
                                <Trash2 />
                              </Button>
                            </div>
                          </div>
                        );
                      })}
                    </div>
                  ) : (
                    <div className="kr-crc-grid">
                      {stagePrefs.customRemoteCombos.map((item) => {
                        const chordText = formatRemoteComboForDisplay(item.combo, isMacTarget);
                        const primaryText = item.label || chordText;
                        return (
                          <Button
                            variant="outline"
                            size="sm"
                            key={item.id}
                            type="button"
                            className="kr-btn kr-crc-shortcut-btn"
                            title={chordText}
                            onClick={() => {
                              onSendKeyCombo?.(item.combo);
                              onClose();
                            }}
                          >
                            <span className="kr-crc-shortcut-label">{primaryText}</span>
                            {item.label && item.label !== chordText && (
                              <span className="kr-crc-shortcut-chord">{chordText}</span>
                            )}
                          </Button>
                        );
                      })}
                    </div>
                  )}
                </div>

                <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                  {[
                    { label: isMacTarget ? t("kuku.scMissionMac") : t("kuku.scTaskViewWin"), combo: "mission_control" },
                    ...(isMacTarget
                      ? [
                          { label: t("stage.macSpaceLeft"), combo: "space_left" },
                          { label: t("stage.macSpaceRight"), combo: "space_right" },
                          { label: t("stage.macAppExpose"), combo: "app_expose" },
                          { label: t("stage.macLaunchpad"), combo: "launchpad" },
                        ]
                      : []),
                    { label: t("kuku.scShowDesktop"), combo: "show_desktop" },
                    { label: isMacTarget ? t("kuku.scSwitchMac") : t("kuku.scSwitchWin"), combo: isMacTarget ? "cmd+tab" : "alt_tab" },
                    { label: isMacTarget ? t("kuku.scSpotlight") : t("kuku.scTaskMgr"), combo: isMacTarget ? "cmd_space" : "task_manager" },
                    { label: isMacTarget ? t("kuku.scForceQuitMac") : t("kuku.scCtrlAltDel"), combo: isMacTarget ? "force_quit" : "ctrl_alt_del" },
                    { label: t("kuku.scScreenshot"), combo: "screenshot" },
                    { label: t("kuku.scLock"), combo: "lock_screen" },
                    { label: t("kuku.scCloseWin"), combo: "close_window" },
                    { label: t("kuku.scCopy"), combo: "copy" },
                    { label: t("kuku.scPaste"), combo: "paste" },
                    { label: t("kuku.scSelectAll"), combo: "select_all" },
                    { label: t("kuku.scUndo"), combo: "undo" },
                  ].map((item) => (
                    <Button variant="outline" size="sm"
                      key={item.combo}
                      type="button"
                      className="kr-btn"
                      style={{ justifyContent: "flex-start", height: 40 }}
                      onClick={() => {
                        onSendKeyCombo?.(item.combo);
                        onClose();
                      }}
                    >
                      {item.label}
                    </Button>
                  ))}
                </div>
              </>
            ) : (
              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 8 }}>
                {[
                  { label: t("kuku.navBack"), nav: "back" as const },
                  { label: t("kuku.navHome"), nav: "home" as const },
                  { label: t("kuku.navRecents"), nav: "recents" as const },
                  { label: t("kuku.navRotate"), nav: "rotate" as const },
                  { label: t("kuku.navVolUp"), nav: "vol_up" as const },
                  { label: t("kuku.navVolDown"), nav: "vol_down" as const },
                  { label: t("kuku.navWake"), nav: "wake" as const },
                  { label: t("kuku.navLock"), nav: "lock" as const },
                ].map((item) => (
                  <Button variant="outline" size="sm"
                    key={item.nav}
                    type="button"
                    className="kr-btn"
                    style={{ height: 40 }}
                    onClick={() => {
                      onSendNav(item.nav);
                      onClose();
                    }}
                  >
                    {item.label}
                  </Button>
                ))}
              </div>
            )}
          </>
        )}
        {page === "touch_keymap_settings" && touchKeymapStore && (
          <>
            {renderBackHeader(t("touchKeymap.otherSettings"), "main")}
            <div style={{ fontSize: 12, fontWeight: 600, color: "var(--muted-foreground)" }}>
              {t("touchKeymap.basicSettings")}
            </div>
            <div className="kr-kuku-card-group">
              <div className="kr-kuku-row-item" style={{ gap: 12 }}>
                <span style={{ fontSize: 14, fontWeight: 500, whiteSpace: "nowrap", minWidth: 88 }}>
                  {t("touchKeymap.opacity")}
                </span>
                <input
                  type="range"
                  className="kr-tkm-settings-slider"
                  min={0.15}
                  max={1}
                  step={0.05}
                  value={touchKeymapStore.globalOpacity}
                  aria-label={t("touchKeymap.opacity")}
                  onChange={(e) => {
                    const val = Number(e.target.value);
                    if (onChangeTouchKeymapSettings) {
                      onChangeTouchKeymapSettings({ globalOpacity: val });
                    } else {
                      onChangeTouchKeymapOpacity?.(val);
                    }
                  }}
                />
                <span style={{ fontSize: 12, color: "var(--muted-foreground)", minWidth: 38, textAlign: "right", fontVariantNumeric: "tabular-nums" }}>
                  {Math.round(touchKeymapStore.globalOpacity * 100)}%
                </span>
              </div>

              <div className="kr-kuku-row-item" style={{ gap: 12 }}>
                <span style={{ fontSize: 14, fontWeight: 500, whiteSpace: "nowrap", minWidth: 88 }}>
                  {t("touchKeymap.keyScale")}
                </span>
                <input
                  type="range"
                  className="kr-tkm-settings-slider"
                  min={0.7}
                  max={1.5}
                  step={0.05}
                  value={touchKeymapStore.globalScale ?? 1}
                  aria-label={t("touchKeymap.keyScale")}
                  onChange={(e) =>
                    onChangeTouchKeymapSettings?.({ globalScale: Number(e.target.value) })
                  }
                />
                <span style={{ fontSize: 12, color: "var(--muted-foreground)", minWidth: 38, textAlign: "right", fontVariantNumeric: "tabular-nums" }}>
                  {Math.round((touchKeymapStore.globalScale ?? 1) * 100)}%
                </span>
              </div>

              <div className="kr-kuku-row-item" style={{ gap: 12 }}>
                <span style={{ fontSize: 14, fontWeight: 500, whiteSpace: "nowrap", minWidth: 88 }}>
                  {t("touchKeymap.cameraSensitivity")}
                </span>
                <input
                  type="range"
                  className="kr-tkm-settings-slider"
                  min={0.3}
                  max={3}
                  step={0.1}
                  value={touchKeymapStore.cameraSens ?? 1}
                  aria-label={t("touchKeymap.cameraSensitivity")}
                  onChange={(e) =>
                    onChangeTouchKeymapSettings?.({ cameraSens: Number(e.target.value) })
                  }
                />
                <span style={{ fontSize: 12, color: "var(--muted-foreground)", minWidth: 38, textAlign: "right", fontVariantNumeric: "tabular-nums" }}>
                  {(touchKeymapStore.cameraSens ?? 1).toFixed(1)}x
                </span>
              </div>

              <div className="kr-kuku-row-item">
                <span style={{ fontSize: 14, fontWeight: 500 }}>
                  {t("touchKeymap.pinchZoom")}
                </span>
                <ToggleSwitch
                  label={t("touchKeymap.pinchZoom")}
                  checked={Boolean(touchKeymapStore.pinchZoomEnabled)}
                  onChange={() =>
                    onChangeTouchKeymapSettings?.({
                      pinchZoomEnabled: !touchKeymapStore.pinchZoomEnabled,
                    })
                  }
                />
              </div>
            </div>

            <div style={{ fontSize: 12, fontWeight: 600, color: "var(--muted-foreground)" }}>
              {t("touchKeymap.feedbackSettings")}
            </div>
            <div className="kr-kuku-card-group">
              <div className="kr-kuku-row-item">
                <span style={{ fontSize: 14, fontWeight: 500 }}>
                  {t("touchKeymap.vibrateOnTap")}
                </span>
                <ToggleSwitch
                  label={t("touchKeymap.vibrateOnTap")}
                  checked={touchKeymapStore.hapticEnabled !== false}
                  onChange={() =>
                    onChangeTouchKeymapSettings?.({
                      hapticEnabled: touchKeymapStore.hapticEnabled === false,
                    })
                  }
                />
              </div>
            </div>

            <div style={{ display: "flex", justifyContent: "center", paddingTop: 6 }}>
              <Button
                variant="ghost"
                size="sm"
                type="button"
                className="kr-btn"
                style={{ fontSize: 12.5, color: "var(--muted-foreground)" }}
                onClick={() =>
                  onChangeTouchKeymapSettings?.({
                    globalOpacity: 0.72,
                    globalScale: 1.0,
                    cameraSens: 1.0,
                    pinchZoomEnabled: false,
                    hapticEnabled: true,
                  })
                }
              >
                {t("touchKeymap.resetOtherSettings")}
              </Button>
            </div>
          </>
        )}
        </AnimatedSheetStage>
      </Card>
    </div>
  );
}
