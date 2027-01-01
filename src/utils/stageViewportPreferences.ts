/**
 * Persisted stage shortcut, panning, and minimap preferences synchronized across
 * KuKu Remote windows (`main`, `?view=vm`, `?view=settings`) via `localStorage`.
 */

import type { StreamQualityPreset } from "../types/remote.ts";
import {
  DEFAULT_CUSTOM_STAGE_SHORTCUTS,
  normalizeCustomStageShortcuts,
  type CustomStageShortcutsMap,
} from "./customShortcuts.ts";
import {
  normalizeCustomRemoteCombos,
  type CustomRemoteComboItem,
} from "./customRemoteCombos.ts";
import {
  normalizeSmartClipboardWindowMinutes,
  type SmartClipboardWindowMinutes,
} from "./smartClipboard.ts";
import {
  clampPhysicalScale,
  type StageScaleMode,
} from "./stageViewportEngine.ts";

export type { SmartClipboardWindowMinutes };
export type MobileImeShortcutBarMode = "always" | "landscape_auto" | "never";

export type MobileImeShortcutBarStyle = "standard" | "termux";

export type MobilePcKeyboardLayout = "classic_2page" | "full_pc";

export type MobileLongPressAction = "right_click" | "drag";

export type MobileStageOrientationMode =
  | "keep_portrait"
  | "auto_landscape"
  | "always_landscape"
  | "always_portrait";

export type StageTopBarMode = "auto" | "pinned" | "auto_hide" | "locked_hidden";

export type StageNonLockedTopBarMode = Exclude<StageTopBarMode, "locked_hidden">;

export type DesktopStageWindowMode = "tabs" | "separate";

export type DesktopMultiDisplayOpenMode = "single" | "all_tabs" | "separate_windows";

export type FitWindowDisplayTarget = "physical" | "virtual_experimental";

export type MacWinKeymapMode = "smart_hybrid" | "direct" | "swap_cmd_ctrl";

export type MacModifierTarget = "control" | "option" | "command";

export interface WinToMacModifierMap {
  ctrl: MacModifierTarget;
  meta: MacModifierTarget;
  alt: MacModifierTarget;
}

export type WinToMacModifierPreset = "default" | "physical_mac" | "direct" | "custom";

export const WIN_TO_MAC_MODIFIER_PRESETS: Readonly<
  Record<Exclude<WinToMacModifierPreset, "custom">, WinToMacModifierMap>
> = {
  /** Existing default: Ctrl -> Command, Win -> Control, Alt -> Option. */
  default: { ctrl: "command", meta: "control", alt: "option" },
  /** Physical Apple bottom-row layout: Ctrl (far left) -> Control, Win (middle) -> Option, Alt (next to Space) -> Command. */
  physical_mac: { ctrl: "control", meta: "option", alt: "command" },
  /** Strict 1:1 HID passthrough: Ctrl -> Control, Win -> Command, Alt -> Option. */
  direct: { ctrl: "control", meta: "command", alt: "option" },
};

export const DEFAULT_WIN_TO_MAC_MODIFIER_MAP: WinToMacModifierMap = {
  ...WIN_TO_MAC_MODIFIER_PRESETS.default,
};

export type MobileNativeOrientationCommand =
  | "auto"
  | "auto_landscape"
  | "manual_landscape"
  | "manual_portrait"
  | "landscape"
  | "portrait";

export type CssStageRotationDeg = 0 | 90 | -90;

export function normalizeCssRotationDeg(
  val: boolean | number | null | undefined
): CssStageRotationDeg {
  if (val === -90) return -90;
  if (val === 90 || val === true) return 90;
  return 0;
}

export interface StageShortcutPreferences {
  doubleTapCtrlUnlock: boolean;
  doubleTapEscExit: boolean;
  doubleTapIntervalMs: number;
  customIntervalAdjusted: boolean;
  spacebarHandPan: boolean;
  showMinimapOnOverflow: boolean;
  /** Keep the underlying KRP session connected when exiting the remote view (excluding mobile OS backgrounding). */
  keepConnectionOnStageExit: boolean;
  /** Automatically enter OS-level Picture-in-Picture when backgrounding the mobile app during a remote session. */
  mobileAutoPipOnBackground: boolean;
  /** Intercept OS-level shortcuts (`Win`, `Alt+Tab`, `Cmd+Tab`, `Cmd+Space`, `Ctrl+Arrows`) while the remote desktop window is focused. */
  captureSystemShortcuts: boolean;
  /** Strictly intercept bare modifier taps/holds (`Ctrl` / `Shift`) when `captureSystemShortcuts` is enabled so local tools (e.g. double-tap Ctrl launchers) never see them; temporarily disables local double-tap Ctrl unlock. */
  captureBareModifiers: boolean;
  /** Cross-OS Command / Win / Ctrl modifier mapping mode (`"smart_hybrid"` [default]: single-tap Command = Win, chords/clicks Command+... = Ctrl+..., Control = Win; `"direct"`: 1:1 Command <-> Win & Control <-> Ctrl; `"swap_cmd_ctrl"`: full Command <-> Ctrl swap). */
  macWinKeymapMode: MacWinKeymapMode;
  /** Windows / Linux -> macOS physical modifier mapping (`ctrl`, `meta`/`Win`, `alt` -> `control` | `option` | `command`). */
  winToMacModifierMap: WinToMacModifierMap;
  /** Forward multi-touch trackpad gestures (pinch zoom, rotate, smart zoom, 2/3/4-finger swipes, Force Touch) directly to the remote host instead of zooming the local stage canvas. */
  trackpadGesturePassthrough: boolean;
  /** Controls visibility of the mobile IME auxiliary shortcut bar (`Esc`/`Tab`/`Ctrl`...) above the soft keyboard. */
  mobileImeShortcutBarMode: MobileImeShortcutBarMode;
  /** Visual layout style of the mobile IME auxiliary shortcut bar (`"standard"` single-row vs `"termux"` 2-row extra-keys bar). */
  mobileImeShortcutBarStyle: MobileImeShortcutBarStyle;
  /** Virtual PC keyboard layout in the mobile keyboard dock (`"classic_2page"` vs single-screen `"full_pc"` ANSI layout). */
  mobilePcKeyboardLayout: MobilePcKeyboardLayout;
  /** Single-finger long-press action on mobile remote desktop (`"right_click"` default with double-tap-and-drag, or `"drag"` to hold left button). */
  mobileLongPressAction: MobileLongPressAction;
  /** Enable smooth pointer acceleration curve in mobile trackpad/mouse pointer mode (`false` default). */
  mobilePointerAcceleration: boolean;
  /** Cross-platform custom remote combo buttons (Control Center, Mobile Keyboard Dock, Desktop Stage Bar). */
  customRemoteCombos: CustomRemoteComboItem[];
  /** Default screen orientation behavior when entering a remote control session on a mobile device. */
  mobileDefaultOrientation: MobileStageOrientationMode;
  /** Enables timestamp-aware Smart Clipboard auto-sync upon entering/focusing a remote session and during active control. */
  smartClipboardEnabled: boolean;
  /** Freshness window in minutes (`1` | `5` | `15` | `0` for unlimited) for automatic entry/focus clipboard sync. */
  smartClipboardWindowMinutes: SmartClipboardWindowMinutes;
  /**
   * Controls the remote stage top bar / top HUD anti-misclick behavior across all controller & target OS combinations:
   * - `"auto"` (default): Desktop docks in windowed mode & collapses to a narrow draggable pull-tab in fullscreen; Mobile shows collapsible top HUD.
   * - `"pinned"`: Desktop keeps top bar docked as a non-overlapping flex row even in fullscreen; Mobile keeps top HUD expanded.
   * - `"auto_hide"`: Desktop collapses top bar to the narrow draggable pull-tab in both windowed and fullscreen; Mobile collapses top HUD to a draggable side-edge tab.
   * - `"locked_hidden"`: Completely hides and locks top bar / top pull-tab / mobile top HUD against top-edge misclicks; auto-enables side FloatingBall on desktop and restores via FloatingBall, Mobile Control Center, or `Ctrl+Alt+Shift+H`.
   */
  stageTopBarMode: StageTopBarMode;
  /** Remembers the last non-locked top bar mode so unlocking from `"locked_hidden"` restores the user's prior preference. */
  stageTopBarPrevMode: StageNonLockedTopBarMode;
  /** Normalized horizontal center ratio (`[0.06, 0.94]`) of the ~64px draggable top pull-tab on desktop/web stages. */
  stageTopBarPullTabRatio: number;
  /** Persists visibility of the edge-snapping stage FloatingBall (auto-enabled when entering `"locked_hidden"`). */
  stageFloatingBallEnabled: boolean;
  /** Normalized vertical position ratio (`[0.12, 0.86]`) of the collapsed mobile top HUD edge reveal tab, avoiding `y=0` browser/app close buttons. */
  mobileTopHudRailRatio: number;
  /** Desktop control window mode: `"tabs"` (Chrome-style multi-tab single window) or `"separate"` (independent window per device). */
  desktopStageWindowMode: DesktopStageWindowMode;
  /** Default multi-monitor open layout when connecting to a desktop host with 2+ displays. */
  desktopMultiDisplayOpenMode: DesktopMultiDisplayOpenMode;
  /** Keep the main devices/settings window open independently (`true`), or auto-hide it into a toggle button on the remote control bar (`false`). */
  desktopSeparateStageWindow: boolean;
  /** Show bottom prompt banner when files are copied locally or remotely (`true` default; disable permanently via banner button or Settings). */
  clipboardFilePromptEnabled: boolean;
  /** Default to enabling host privacy blackout automatically when entering a graphical remote session (`false` default). */
  defaultPrivacyBlackoutOnConnect: boolean;
  /** Default to locking the remote host screen when disconnecting a remote session (`false` default). */
  defaultLockHostOnDisconnect: boolean;
  /** Default to muting the remote host audio when entering a remote session (`false` default). */
  defaultMuteHostOnConnect: boolean;
  /** Show left-edge mobile shortcut trigger handles during a mobile remote session (`true` default). */
  mobileEdgeShortcutsVisible: boolean;
  /** Collapse left-edge mobile shortcut trigger pills into a flush-left reveal tab (`false` default). */
  mobileEdgeTriggersCollapsed: boolean;
  /** Auto-hide the floating mobile quick-action bar after 4s of inactivity (`false` default). */
  mobileAutoHideToolbar: boolean;
  /** Show microphone toggle directly inside the mobile floating quick-action bar (`false` default). */
  mobileShowMicInQuickBar: boolean;
  /** Show translucent floating mouse buttons & wheel strip in mobile trackpad mode (`true` default). */
  mobileFloatingMouseVisible: boolean;
  /** Automatically create a matching virtual display on mobile when host aspect ratio differs > 4% (`false` default). */
  mobileAutoVddOnAspectMismatch: boolean;
  /** Automatically enable "Fit Window Resolution" on desktop connects when no per-device policy overrides it (`false` default). */
  defaultFitWindowResolutionOnConnect: boolean;
  /** Target display strategy for "Fit Window Resolution" (`"physical"` default mutates the current monitor temporarily; `"virtual_experimental"` never mutates physical monitors and uses a session virtual display when ready). */
  fitWindowDisplayTarget: FitWindowDisplayTarget;
  /** User-configurable exclusive stage hotkeys (Ctrl+Alt+F fullscreen toggle, topbar lock, monitor switch, mouse lock, exit stage). */
  customShortcuts: CustomStageShortcutsMap;
}

export const STAGE_PREFS_STORAGE_KEY = "kuku.remote.stagePrefs.v2";
const LEGACY_STAGE_PREFS_STORAGE_KEY = "kuku.remote.stagePrefs.v1";
export const STAGE_PREFS_SYNC_EVENT = "kuku-stage-prefs-changed";

export const DEFAULT_STAGE_SHORTCUT_PREFS: StageShortcutPreferences = {
  doubleTapCtrlUnlock: true,
  doubleTapEscExit: true,
  doubleTapIntervalMs: 350,
  customIntervalAdjusted: false,
  spacebarHandPan: false,
  showMinimapOnOverflow: true,
  keepConnectionOnStageExit: false,
  mobileAutoPipOnBackground: true,
  captureSystemShortcuts: true,
  captureBareModifiers: false,
  macWinKeymapMode: "smart_hybrid",
  winToMacModifierMap: { ...DEFAULT_WIN_TO_MAC_MODIFIER_MAP },
  trackpadGesturePassthrough: true,
  mobileImeShortcutBarMode: "landscape_auto",
  mobileImeShortcutBarStyle: "standard",
  mobilePcKeyboardLayout: "classic_2page",
  mobileLongPressAction: "right_click",
  mobilePointerAcceleration: false,
  customRemoteCombos: [],
  mobileDefaultOrientation: "auto_landscape",
  smartClipboardEnabled: true,
  smartClipboardWindowMinutes: 5,
  stageTopBarMode: "auto",
  stageTopBarPrevMode: "auto",
  stageTopBarPullTabRatio: 0.5,
  stageFloatingBallEnabled: false,
  mobileTopHudRailRatio: 0.26,
  desktopStageWindowMode: "tabs",
  desktopMultiDisplayOpenMode: "single",
  desktopSeparateStageWindow: true,
  clipboardFilePromptEnabled: true,
  defaultPrivacyBlackoutOnConnect: false,
  defaultLockHostOnDisconnect: false,
  defaultMuteHostOnConnect: false,
  mobileEdgeShortcutsVisible: true,
  mobileEdgeTriggersCollapsed: false,
  mobileAutoHideToolbar: false,
  mobileShowMicInQuickBar: false,
  mobileFloatingMouseVisible: true,
  mobileAutoVddOnAspectMismatch: false,
  defaultFitWindowResolutionOnConnect: false,
  fitWindowDisplayTarget: "physical",
  customShortcuts: { ...DEFAULT_CUSTOM_STAGE_SHORTCUTS },
};

function getStorageSafe(): Storage | null {
  if (typeof window !== "undefined") {
    try {
      return window.localStorage ?? null;
    } catch {
      return null;
    }
  }
  if (typeof globalThis !== "undefined") {
    const desc = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    if (desc && "value" in desc && desc.value) {
      return desc.value as Storage;
    }
  }
  return null;
}

function clampInterval(ms: unknown, fallback: number): number {
  const num = Number(ms);
  if (!Number.isFinite(num)) return fallback;
  return Math.min(500, Math.max(200, Math.round(num)));
}

export function normalizeImeShortcutBarMode(
  val: unknown,
  fallback: MobileImeShortcutBarMode
): MobileImeShortcutBarMode {
  if (val === "always" || val === "landscape_auto" || val === "never") {
    return val;
  }
  return fallback;
}

export function normalizeMobileImeShortcutBarStyle(
  val: unknown,
  fallback: MobileImeShortcutBarStyle = DEFAULT_STAGE_SHORTCUT_PREFS.mobileImeShortcutBarStyle
): MobileImeShortcutBarStyle {
  if (val === "standard" || val === "termux") {
    return val;
  }
  return fallback;
}

export function normalizeMobilePcKeyboardLayout(
  val: unknown,
  fallback: MobilePcKeyboardLayout = DEFAULT_STAGE_SHORTCUT_PREFS.mobilePcKeyboardLayout
): MobilePcKeyboardLayout {
  if (val === "classic_2page" || val === "full_pc") {
    return val;
  }
  return fallback;
}

export function normalizeMobileLongPressAction(
  val: unknown,
  fallback: MobileLongPressAction = DEFAULT_STAGE_SHORTCUT_PREFS.mobileLongPressAction
): MobileLongPressAction {
  if (val === "right_click" || val === "drag") {
    return val;
  }
  return fallback;
}

export function shouldShowMobileImeShortcutBar(
  mode: MobileImeShortcutBarMode | undefined,
  isLandscape: boolean
): boolean {
  const resolved = mode ?? "landscape_auto";
  if (resolved === "never") return false;
  if (resolved === "always") return true;
  return !isLandscape;
}

export function normalizeMobileStageOrientationMode(
  val: unknown,
  fallback: MobileStageOrientationMode
): MobileStageOrientationMode {
  if (
    val === "keep_portrait" ||
    val === "auto_landscape" ||
    val === "always_landscape" ||
    val === "always_portrait"
  ) {
    return val;
  }
  return fallback;
}

export function normalizeStageTopBarMode(
  val: unknown,
  fallback: StageTopBarMode = DEFAULT_STAGE_SHORTCUT_PREFS.stageTopBarMode
): StageTopBarMode {
  if (val === "auto" || val === "pinned" || val === "auto_hide" || val === "locked_hidden") {
    return val;
  }
  return fallback;
}

export function normalizeStageNonLockedTopBarMode(
  val: unknown,
  fallback: StageNonLockedTopBarMode = DEFAULT_STAGE_SHORTCUT_PREFS.stageTopBarPrevMode
): StageNonLockedTopBarMode {
  if (val === "auto" || val === "pinned" || val === "auto_hide") {
    return val;
  }
  return fallback;
}

export function normalizeDesktopStageWindowMode(
  val: unknown,
  fallback: DesktopStageWindowMode = DEFAULT_STAGE_SHORTCUT_PREFS.desktopStageWindowMode
): DesktopStageWindowMode {
  if (val === "tabs" || val === "separate") {
    return val;
  }
  return fallback;
}

export function normalizeDesktopMultiDisplayOpenMode(
  val: unknown,
  fallback: DesktopMultiDisplayOpenMode = DEFAULT_STAGE_SHORTCUT_PREFS.desktopMultiDisplayOpenMode
): DesktopMultiDisplayOpenMode {
  if (val === "single" || val === "all_tabs" || val === "separate_windows") {
    return val;
  }
  return fallback;
}

export function normalizeFitWindowDisplayTarget(
  val: unknown,
  fallback: FitWindowDisplayTarget = DEFAULT_STAGE_SHORTCUT_PREFS.fitWindowDisplayTarget
): FitWindowDisplayTarget {
  if (val === "physical" || val === "virtual_experimental") {
    return val;
  }
  return fallback;
}

export function normalizeMacWinKeymapMode(
  val: unknown,
  fallback: MacWinKeymapMode = DEFAULT_STAGE_SHORTCUT_PREFS.macWinKeymapMode
): MacWinKeymapMode {
  if (val === "smart_hybrid" || val === "direct" || val === "swap_cmd_ctrl") {
    return val;
  }
  return fallback;
}

export function cycleNextMacWinKeymapMode(cur: MacWinKeymapMode): MacWinKeymapMode {
  if (cur === "smart_hybrid") return "direct";
  if (cur === "direct") return "swap_cmd_ctrl";
  return "smart_hybrid";
}

export function normalizeMacModifierTarget(
  val: unknown,
  fallback: MacModifierTarget
): MacModifierTarget {
  if (val === "control" || val === "option" || val === "command") {
    return val;
  }
  return fallback;
}

export function normalizeWinToMacModifierMap(
  val: unknown,
  fallback: WinToMacModifierMap = DEFAULT_WIN_TO_MAC_MODIFIER_MAP
): WinToMacModifierMap {
  if (!val || typeof val !== "object") {
    return { ...fallback };
  }
  const obj = val as Partial<Record<keyof WinToMacModifierMap, unknown>>;
  return {
    ctrl: normalizeMacModifierTarget(obj.ctrl, fallback.ctrl),
    meta: normalizeMacModifierTarget(obj.meta, fallback.meta),
    alt: normalizeMacModifierTarget(obj.alt, fallback.alt),
  };
}

export function detectWinToMacModifierPreset(
  map: WinToMacModifierMap
): WinToMacModifierPreset {
  const matches = (preset: WinToMacModifierMap) =>
    map.ctrl === preset.ctrl && map.meta === preset.meta && map.alt === preset.alt;
  if (matches(WIN_TO_MAC_MODIFIER_PRESETS.default)) return "default";
  if (matches(WIN_TO_MAC_MODIFIER_PRESETS.physical_mac)) return "physical_mac";
  if (matches(WIN_TO_MAC_MODIFIER_PRESETS.direct)) return "direct";
  return "custom";
}

export function hasDuplicateWinToMacModifierTargets(map: WinToMacModifierMap): boolean {
  return new Set([map.ctrl, map.meta, map.alt]).size < 3;
}

export function cycleNextWinToMacModifierMap(cur: WinToMacModifierMap): WinToMacModifierMap {
  const preset = detectWinToMacModifierPreset(cur);
  if (preset === "default") return { ...WIN_TO_MAC_MODIFIER_PRESETS.physical_mac };
  if (preset === "physical_mac") return { ...WIN_TO_MAC_MODIFIER_PRESETS.direct };
  return { ...WIN_TO_MAC_MODIFIER_PRESETS.default };
}

export function clampNormalizedRatio(
  val: unknown,
  min: number,
  max: number,
  fallback: number
): number {
  const num = Number(val);
  if (!Number.isFinite(num)) return fallback;
  return Math.min(max, Math.max(min, Math.round(num * 10000) / 10000));
}

/**
 * Returns `true` when `DesktopStageBar` should occupy its dedicated 38px flex row above the
 * remote canvas (guaranteeing 0px overlap with remote browser tabs, macOS menu bar, or window close buttons).
 */
export function isDesktopTopBarEffectivelyPinned(
  mode: StageTopBarMode,
  isFullscreen: boolean
): boolean {
  if (mode === "pinned") return true;
  if (mode === "auto") return !isFullscreen;
  return false;
}

/**
 * Computes the next `StageNonLockedTopBarMode` when the user clicks the Pin / Collapse button on `DesktopStageBar`.
 */
export function computeNextPinToggleTopBarMode(
  currentMode: StageTopBarMode,
  isFullscreen: boolean
): StageNonLockedTopBarMode {
  const currentlyPinned = isDesktopTopBarEffectivelyPinned(currentMode, isFullscreen);
  if (currentlyPinned) {
    return isFullscreen ? "auto" : "auto_hide";
  }
  return isFullscreen ? "pinned" : "auto";
}

/**
 * Computes the preference patch for toggling `"locked_hidden"` mode (`🔒 锁定隐藏顶栏` / `Ctrl+Alt+Shift+H`),
 * automatically linking `stageFloatingBallEnabled = true` when locking so touch and mouse users always have
 * an off-top-edge restore entry.
 */
export function computeToggleLockHideTopBarPatch(
  prefs: Pick<
    StageShortcutPreferences,
    "stageTopBarMode" | "stageTopBarPrevMode" | "stageFloatingBallEnabled"
  >,
  enableFloatingBallOnLock = true
): {
  patch: Partial<StageShortcutPreferences>;
  locked: boolean;
} {
  if (prefs.stageTopBarMode !== "locked_hidden") {
    const prevMode: StageNonLockedTopBarMode = normalizeStageNonLockedTopBarMode(
      prefs.stageTopBarMode,
      prefs.stageTopBarPrevMode
    );
    return {
      locked: true,
      patch: {
        stageTopBarMode: "locked_hidden",
        stageTopBarPrevMode: prevMode,
        stageFloatingBallEnabled: enableFloatingBallOnLock
          ? true
          : prefs.stageFloatingBallEnabled,
      },
    };
  }
  const restoredMode = normalizeStageNonLockedTopBarMode(prefs.stageTopBarPrevMode, "auto");
  return {
    locked: false,
    patch: {
      stageTopBarMode: restoredMode,
    },
  };
}

export interface DesktopNotchAvoidBand {
  leftPx: number;
  rightPx: number;
  marginPx?: number;
}

/**
 * Computes a clamped pixel `left` position for the ~64px top pull-tab capsule so it never overlaps
 * macOS overlay traffic lights (`x < 84px`), the right-edge Android action dock rail (`54px`), or
 * an active MacBook camera housing (`notchAvoidBand`) in borderless fullscreen.
 */
export function clampDesktopPullTabLeftPx(params: {
  ratio: number;
  viewportWidth: number;
  pillWidth?: number;
  macTrafficLightInset?: number;
  hasRightAndroidDockRail?: boolean;
  notchAvoidBand?: DesktopNotchAvoidBand | null;
}): number {
  const pillW = Math.max(40, params.pillWidth ?? 64);
  const vw = Math.max(240, params.viewportWidth || 1200);
  const minLeft = Math.max(14, (params.macTrafficLightInset ?? 10) > 40 ? 84 : 14);
  const rightReserve = params.hasRightAndroidDockRail ? 68 : 14;
  const maxLeft = Math.max(minLeft, vw - pillW - rightReserve);
  const safeRatio = clampNormalizedRatio(params.ratio, 0.06, 0.94, 0.5);
  const desiredLeft = Math.round(vw * safeRatio - pillW / 2);
  const clamped = Math.min(maxLeft, Math.max(minLeft, desiredLeft));
  const notch = params.notchAvoidBand;
  if (!notch || !(notch.rightPx > notch.leftPx)) {
    return clamped;
  }
  const margin = Math.max(0, Math.round(notch.marginPx ?? 12));
  const exclLeft = Math.max(0, Math.floor(notch.leftPx) - margin);
  const exclRight = Math.min(vw, Math.ceil(notch.rightPx) + margin);
  if (clamped < exclRight && clamped + pillW > exclLeft) {
    const rightCand = exclRight;
    const leftCand = exclLeft - pillW;
    const canRight = rightCand <= maxLeft;
    const canLeft = leftCand >= minLeft;
    const desiredCenter = desiredLeft + pillW / 2;
    const notchCenter = (notch.leftPx + notch.rightPx) / 2;
    if (desiredCenter < notchCenter) {
      return canLeft ? leftCand : canRight ? rightCand : clamped;
    }
    return canRight ? rightCand : canLeft ? leftCand : clamped;
  }
  return clamped;
}

/**
 * Clamps the edge-snapping `FloatingBall` horizontal `right` offset so it avoids the 54px right-side
 * `.kr-android-dock-rail` when controlling Android/iOS targets and reports `snappedLeft` so the expanded
 * quick-action bar always opens inward toward the center of the viewport without clipping off-screen.
 */
export function clampFloatingBallPosition(params: {
  rightPx: number;
  topPx: number;
  viewportWidth: number;
  viewportHeight: number;
  hasRightAndroidDockRail: boolean;
  snapToEdge?: boolean;
}): { right: number; top: number; snappedLeft: boolean } {
  const vw = Math.max(280, params.viewportWidth || 1200);
  const vh = Math.max(240, params.viewportHeight || 720);
  const ballSize = 44;
  const minRight = params.hasRightAndroidDockRail ? 68 : 14;
  const maxRight = Math.max(minRight, vw - ballSize - 14);
  const minTop = 52;
  const maxTop = Math.max(minTop, vh - ballSize - 16);
  let clampedRight = Math.min(maxRight, Math.max(minRight, Math.round(params.rightPx)));
  const clampedTop = Math.min(maxTop, Math.max(minTop, Math.round(params.topPx)));
  const midpointRight = (minRight + maxRight) / 2;
  if (params.snapToEdge) {
    clampedRight = clampedRight > midpointRight ? maxRight : minRight;
  }
  return {
    right: clampedRight,
    top: clampedTop,
    snappedLeft: clampedRight > midpointRight,
  };
}

/**
 * Resolves the desired mobile stage orientation command:
 * - `"keep_portrait"` -> `"auto"` (starts without forcing landscape jump and follows OS Auto-Rotate `0°` / `+90°` / `-90°`)
 * - `"always_landscape"` -> `"landscape"` (`+90°` & `-90°` sensor landscape)
 * - `"always_portrait"` -> `"portrait"` (locks to portrait)
 * - `"auto_landscape"` -> `"auto_landscape"` for wide/desktop streams (initial landscape nudge that unlocks to full
 *   `0°` / `+90°` / `-90°` OS Auto-Rotate on physical phone rotation), or `"auto"` for portrait streams.
 */
export function resolveDesiredMobileStageOrientation(params: {
  mode: MobileStageOrientationMode;
  isDesktopTarget: boolean;
  frameWidth: number;
  frameHeight: number;
  launchOrientation?: string | null;
}): "auto" | "auto_landscape" | "landscape" | "portrait" {
  if (params.mode === "always_landscape") return "landscape";
  if (params.mode === "always_portrait") return "portrait";
  if (params.mode === "keep_portrait") return "auto";

  const launch = params.launchOrientation?.trim().toLowerCase();
  if (launch === "landscape") return "auto_landscape";
  if (launch === "portrait") return "auto";

  if (params.frameWidth > 0 && params.frameHeight > 0) {
    return params.frameWidth >= params.frameHeight ? "auto_landscape" : "auto";
  }
  return params.isDesktopTarget ? "auto_landscape" : "auto";
}

/**
 * Scope key for mobile manual stage orientation lock.
 * Keyed only by connected host ID (excluding monitor/target ID) so switching displays
 * on the same host preserves manual landscape/portrait rotation, while disconnecting
 * or switching to a different host resets the manual lock cleanly (#111 Bug 2).
 */
export function resolveMobileStageOrientationSessionKey(params: {
  hostId?: string | null;
  connected?: boolean;
}): string {
  if (!params.connected) return "";
  return params.hostId?.trim() ?? "";
}

export function shouldResetMobileStageOrientationLock(params: {
  previousSessionKey: string;
  nextSessionKey: string;
}): boolean {
  return params.previousSessionKey !== params.nextSessionKey;
}

export function isManualMobileStageOrientationLocked(params: {
  manualLockSessionKey: string | null;
  currentSessionKey: string;
}): boolean {
  return (
    Boolean(params.currentSessionKey) &&
    params.manualLockSessionKey === params.currentSessionKey
  );
}

type StoredStageShortcutPreferences = Partial<StageShortcutPreferences> & {
  keepConnectionOnStageExitExplicit?: boolean;
};

function readRawStoredStagePrefsMeta(storage: Storage | null): {
  keepConnectionOnStageExitExplicit: boolean;
} {
  if (!storage) {
    return { keepConnectionOnStageExitExplicit: false };
  }
  try {
    const raw = storage.getItem(STAGE_PREFS_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as StoredStageShortcutPreferences;
      if (parsed && typeof parsed === "object") {
        return {
          keepConnectionOnStageExitExplicit: parsed.keepConnectionOnStageExitExplicit === true,
        };
      }
    }
  } catch {
    // ignore malformed storage JSON
  }
  return { keepConnectionOnStageExitExplicit: false };
}

function normalizeStageShortcutPreferences(
  parsed: StoredStageShortcutPreferences,
  preserveSpacebarHandPan: boolean
): StageShortcutPreferences {
  const macWinKeymapMode = normalizeMacWinKeymapMode(
    parsed.macWinKeymapMode,
    DEFAULT_STAGE_SHORTCUT_PREFS.macWinKeymapMode
  );
  const winToMacModifierMap =
    parsed.winToMacModifierMap && typeof parsed.winToMacModifierMap === "object"
      ? normalizeWinToMacModifierMap(
          parsed.winToMacModifierMap,
          DEFAULT_WIN_TO_MAC_MODIFIER_MAP
        )
      : macWinKeymapMode === "direct"
      ? { ...WIN_TO_MAC_MODIFIER_PRESETS.direct }
      : { ...DEFAULT_WIN_TO_MAC_MODIFIER_MAP };
  return {
    doubleTapCtrlUnlock:
      typeof parsed.doubleTapCtrlUnlock === "boolean"
        ? parsed.doubleTapCtrlUnlock
        : DEFAULT_STAGE_SHORTCUT_PREFS.doubleTapCtrlUnlock,
    doubleTapEscExit:
      typeof parsed.doubleTapEscExit === "boolean"
        ? parsed.doubleTapEscExit
        : DEFAULT_STAGE_SHORTCUT_PREFS.doubleTapEscExit,
    doubleTapIntervalMs: clampInterval(
      parsed.doubleTapIntervalMs,
      DEFAULT_STAGE_SHORTCUT_PREFS.doubleTapIntervalMs
    ),
    customIntervalAdjusted: Boolean(parsed.customIntervalAdjusted),
    spacebarHandPan:
      preserveSpacebarHandPan && typeof parsed.spacebarHandPan === "boolean"
        ? parsed.spacebarHandPan
        : DEFAULT_STAGE_SHORTCUT_PREFS.spacebarHandPan,
    showMinimapOnOverflow:
      typeof parsed.showMinimapOnOverflow === "boolean"
        ? parsed.showMinimapOnOverflow
        : DEFAULT_STAGE_SHORTCUT_PREFS.showMinimapOnOverflow,
    keepConnectionOnStageExit:
      typeof parsed.keepConnectionOnStageExit === "boolean"
        ? parsed.keepConnectionOnStageExitExplicit === true
          ? parsed.keepConnectionOnStageExit
          : false
        : DEFAULT_STAGE_SHORTCUT_PREFS.keepConnectionOnStageExit,
    mobileAutoPipOnBackground:
      typeof parsed.mobileAutoPipOnBackground === "boolean"
        ? parsed.mobileAutoPipOnBackground
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobileAutoPipOnBackground,
    captureSystemShortcuts:
      typeof parsed.captureSystemShortcuts === "boolean"
        ? parsed.captureSystemShortcuts
        : DEFAULT_STAGE_SHORTCUT_PREFS.captureSystemShortcuts,
    captureBareModifiers:
      typeof parsed.captureBareModifiers === "boolean"
        ? parsed.captureBareModifiers
        : DEFAULT_STAGE_SHORTCUT_PREFS.captureBareModifiers,
    macWinKeymapMode,
    winToMacModifierMap,
    trackpadGesturePassthrough:
      typeof parsed.trackpadGesturePassthrough === "boolean"
        ? parsed.trackpadGesturePassthrough
        : DEFAULT_STAGE_SHORTCUT_PREFS.trackpadGesturePassthrough,
    mobileImeShortcutBarMode: normalizeImeShortcutBarMode(
      parsed.mobileImeShortcutBarMode,
      DEFAULT_STAGE_SHORTCUT_PREFS.mobileImeShortcutBarMode
    ),
    mobileImeShortcutBarStyle: normalizeMobileImeShortcutBarStyle(
      parsed.mobileImeShortcutBarStyle,
      DEFAULT_STAGE_SHORTCUT_PREFS.mobileImeShortcutBarStyle
    ),
    mobilePcKeyboardLayout: normalizeMobilePcKeyboardLayout(
      parsed.mobilePcKeyboardLayout,
      DEFAULT_STAGE_SHORTCUT_PREFS.mobilePcKeyboardLayout
    ),
    mobileLongPressAction: normalizeMobileLongPressAction(
      parsed.mobileLongPressAction,
      DEFAULT_STAGE_SHORTCUT_PREFS.mobileLongPressAction
    ),
    mobilePointerAcceleration:
      typeof parsed.mobilePointerAcceleration === "boolean"
        ? parsed.mobilePointerAcceleration
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobilePointerAcceleration,
    customRemoteCombos: normalizeCustomRemoteCombos(parsed.customRemoteCombos),
    mobileDefaultOrientation: normalizeMobileStageOrientationMode(
      parsed.mobileDefaultOrientation,
      DEFAULT_STAGE_SHORTCUT_PREFS.mobileDefaultOrientation
    ),
    smartClipboardEnabled:
      typeof parsed.smartClipboardEnabled === "boolean"
        ? parsed.smartClipboardEnabled
        : DEFAULT_STAGE_SHORTCUT_PREFS.smartClipboardEnabled,
    smartClipboardWindowMinutes: normalizeSmartClipboardWindowMinutes(
      parsed.smartClipboardWindowMinutes,
      DEFAULT_STAGE_SHORTCUT_PREFS.smartClipboardWindowMinutes
    ),
    stageTopBarMode: normalizeStageTopBarMode(
      parsed.stageTopBarMode,
      DEFAULT_STAGE_SHORTCUT_PREFS.stageTopBarMode
    ),
    stageTopBarPrevMode: normalizeStageNonLockedTopBarMode(
      parsed.stageTopBarPrevMode,
      parsed.stageTopBarMode && parsed.stageTopBarMode !== "locked_hidden"
        ? normalizeStageNonLockedTopBarMode(parsed.stageTopBarMode, "auto")
        : DEFAULT_STAGE_SHORTCUT_PREFS.stageTopBarPrevMode
    ),
    stageTopBarPullTabRatio: clampNormalizedRatio(
      parsed.stageTopBarPullTabRatio,
      0.06,
      0.94,
      DEFAULT_STAGE_SHORTCUT_PREFS.stageTopBarPullTabRatio
    ),
    stageFloatingBallEnabled:
      typeof parsed.stageFloatingBallEnabled === "boolean"
        ? parsed.stageFloatingBallEnabled
        : DEFAULT_STAGE_SHORTCUT_PREFS.stageFloatingBallEnabled,
    mobileTopHudRailRatio: clampNormalizedRatio(
      parsed.mobileTopHudRailRatio,
      0.12,
      0.86,
      DEFAULT_STAGE_SHORTCUT_PREFS.mobileTopHudRailRatio
    ),
    desktopStageWindowMode: normalizeDesktopStageWindowMode(
      parsed.desktopStageWindowMode,
      DEFAULT_STAGE_SHORTCUT_PREFS.desktopStageWindowMode
    ),
    desktopMultiDisplayOpenMode: normalizeDesktopMultiDisplayOpenMode(
      parsed.desktopMultiDisplayOpenMode,
      DEFAULT_STAGE_SHORTCUT_PREFS.desktopMultiDisplayOpenMode
    ),
    desktopSeparateStageWindow:
      typeof parsed.desktopSeparateStageWindow === "boolean"
        ? parsed.desktopSeparateStageWindow
        : DEFAULT_STAGE_SHORTCUT_PREFS.desktopSeparateStageWindow,
    clipboardFilePromptEnabled:
      typeof parsed.clipboardFilePromptEnabled === "boolean"
        ? parsed.clipboardFilePromptEnabled
        : DEFAULT_STAGE_SHORTCUT_PREFS.clipboardFilePromptEnabled,
    defaultPrivacyBlackoutOnConnect:
      typeof parsed.defaultPrivacyBlackoutOnConnect === "boolean"
        ? parsed.defaultPrivacyBlackoutOnConnect
        : DEFAULT_STAGE_SHORTCUT_PREFS.defaultPrivacyBlackoutOnConnect,
    defaultLockHostOnDisconnect:
      typeof parsed.defaultLockHostOnDisconnect === "boolean"
        ? parsed.defaultLockHostOnDisconnect
        : DEFAULT_STAGE_SHORTCUT_PREFS.defaultLockHostOnDisconnect,
    defaultMuteHostOnConnect:
      typeof parsed.defaultMuteHostOnConnect === "boolean"
        ? parsed.defaultMuteHostOnConnect
        : DEFAULT_STAGE_SHORTCUT_PREFS.defaultMuteHostOnConnect,
    mobileEdgeShortcutsVisible:
      typeof parsed.mobileEdgeShortcutsVisible === "boolean"
        ? parsed.mobileEdgeShortcutsVisible
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobileEdgeShortcutsVisible,
    mobileEdgeTriggersCollapsed:
      typeof parsed.mobileEdgeTriggersCollapsed === "boolean"
        ? parsed.mobileEdgeTriggersCollapsed
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobileEdgeTriggersCollapsed,
    mobileAutoHideToolbar:
      typeof parsed.mobileAutoHideToolbar === "boolean"
        ? parsed.mobileAutoHideToolbar
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobileAutoHideToolbar,
    mobileShowMicInQuickBar:
      typeof parsed.mobileShowMicInQuickBar === "boolean"
        ? parsed.mobileShowMicInQuickBar
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobileShowMicInQuickBar,
    mobileFloatingMouseVisible:
      typeof parsed.mobileFloatingMouseVisible === "boolean"
        ? parsed.mobileFloatingMouseVisible
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobileFloatingMouseVisible,
    mobileAutoVddOnAspectMismatch:
      typeof parsed.mobileAutoVddOnAspectMismatch === "boolean"
        ? parsed.mobileAutoVddOnAspectMismatch
        : DEFAULT_STAGE_SHORTCUT_PREFS.mobileAutoVddOnAspectMismatch,
    defaultFitWindowResolutionOnConnect:
      typeof parsed.defaultFitWindowResolutionOnConnect === "boolean"
        ? parsed.defaultFitWindowResolutionOnConnect
        : DEFAULT_STAGE_SHORTCUT_PREFS.defaultFitWindowResolutionOnConnect,
    fitWindowDisplayTarget: normalizeFitWindowDisplayTarget(
      parsed.fitWindowDisplayTarget,
      DEFAULT_STAGE_SHORTCUT_PREFS.fitWindowDisplayTarget
    ),
    customShortcuts: normalizeCustomStageShortcuts(parsed.customShortcuts),
  };
}

export function loadStageShortcutPreferences(): StageShortcutPreferences {
  const storage = getStorageSafe();
  if (!storage) {
    return {
      ...DEFAULT_STAGE_SHORTCUT_PREFS,
      winToMacModifierMap: { ...DEFAULT_WIN_TO_MAC_MODIFIER_MAP },
      customShortcuts: { ...DEFAULT_CUSTOM_STAGE_SHORTCUTS },
    };
  }
  try {
    const raw = storage.getItem(STAGE_PREFS_STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw) as Partial<StageShortcutPreferences>;
      if (parsed && typeof parsed === "object") {
        return normalizeStageShortcutPreferences(parsed, true);
      }
    }
  } catch {
    // Fall through to legacy v1 or defaults if v2 payload is malformed
  }
  try {
    const legacyRaw = storage.getItem(LEGACY_STAGE_PREFS_STORAGE_KEY);
    if (!legacyRaw) {
      return {
        ...DEFAULT_STAGE_SHORTCUT_PREFS,
        winToMacModifierMap: { ...DEFAULT_WIN_TO_MAC_MODIFIER_MAP },
        customShortcuts: { ...DEFAULT_CUSTOM_STAGE_SHORTCUTS },
      };
    }
    const legacyParsed = JSON.parse(legacyRaw) as Partial<StageShortcutPreferences>;
    if (!legacyParsed || typeof legacyParsed !== "object") {
      return {
        ...DEFAULT_STAGE_SHORTCUT_PREFS,
        winToMacModifierMap: { ...DEFAULT_WIN_TO_MAC_MODIFIER_MAP },
        customShortcuts: { ...DEFAULT_CUSTOM_STAGE_SHORTCUTS },
      };
    }
    return normalizeStageShortcutPreferences(legacyParsed, false);
  } catch {
    return {
      ...DEFAULT_STAGE_SHORTCUT_PREFS,
      winToMacModifierMap: { ...DEFAULT_WIN_TO_MAC_MODIFIER_MAP },
      customShortcuts: { ...DEFAULT_CUSTOM_STAGE_SHORTCUTS },
    };
  }
}

export function saveStageShortcutPreferences(
  patch: Partial<StageShortcutPreferences>
): StageShortcutPreferences {
  const current = loadStageShortcutPreferences();
  const next: StageShortcutPreferences = {
    ...current,
    ...patch,
    captureBareModifiers:
      patch.captureBareModifiers !== undefined
        ? Boolean(patch.captureBareModifiers)
        : current.captureBareModifiers,
    macWinKeymapMode:
      patch.macWinKeymapMode !== undefined
        ? normalizeMacWinKeymapMode(patch.macWinKeymapMode, current.macWinKeymapMode)
        : current.macWinKeymapMode,
    winToMacModifierMap:
      patch.winToMacModifierMap !== undefined
        ? normalizeWinToMacModifierMap(patch.winToMacModifierMap, current.winToMacModifierMap)
        : { ...current.winToMacModifierMap },
    customShortcuts:
      patch.customShortcuts !== undefined
        ? normalizeCustomStageShortcuts({ ...current.customShortcuts, ...patch.customShortcuts })
        : { ...current.customShortcuts },
    doubleTapIntervalMs:
      patch.doubleTapIntervalMs !== undefined
        ? clampInterval(patch.doubleTapIntervalMs, current.doubleTapIntervalMs)
        : current.doubleTapIntervalMs,
    customIntervalAdjusted:
      patch.customIntervalAdjusted !== undefined
        ? patch.customIntervalAdjusted
        : patch.doubleTapIntervalMs !== undefined
        ? true
        : current.customIntervalAdjusted,
    mobileImeShortcutBarMode:
      patch.mobileImeShortcutBarMode !== undefined
        ? normalizeImeShortcutBarMode(
            patch.mobileImeShortcutBarMode,
            current.mobileImeShortcutBarMode
          )
        : current.mobileImeShortcutBarMode,
    mobileImeShortcutBarStyle:
      patch.mobileImeShortcutBarStyle !== undefined
        ? normalizeMobileImeShortcutBarStyle(
            patch.mobileImeShortcutBarStyle,
            current.mobileImeShortcutBarStyle
          )
        : current.mobileImeShortcutBarStyle,
    mobilePcKeyboardLayout:
      patch.mobilePcKeyboardLayout !== undefined
        ? normalizeMobilePcKeyboardLayout(
            patch.mobilePcKeyboardLayout,
            current.mobilePcKeyboardLayout
          )
        : current.mobilePcKeyboardLayout,
    mobileLongPressAction:
      patch.mobileLongPressAction !== undefined
        ? normalizeMobileLongPressAction(
            patch.mobileLongPressAction,
            current.mobileLongPressAction
          )
        : current.mobileLongPressAction,
    mobilePointerAcceleration:
      patch.mobilePointerAcceleration !== undefined
        ? patch.mobilePointerAcceleration === true
        : current.mobilePointerAcceleration,
    customRemoteCombos:
      patch.customRemoteCombos !== undefined
        ? normalizeCustomRemoteCombos(patch.customRemoteCombos)
        : current.customRemoteCombos,
    mobileDefaultOrientation:
      patch.mobileDefaultOrientation !== undefined
        ? normalizeMobileStageOrientationMode(
            patch.mobileDefaultOrientation,
            current.mobileDefaultOrientation
          )
        : current.mobileDefaultOrientation,
    smartClipboardWindowMinutes:
      patch.smartClipboardWindowMinutes !== undefined
        ? normalizeSmartClipboardWindowMinutes(
            patch.smartClipboardWindowMinutes,
            current.smartClipboardWindowMinutes
          )
        : current.smartClipboardWindowMinutes,
    stageTopBarMode:
      patch.stageTopBarMode !== undefined
        ? normalizeStageTopBarMode(patch.stageTopBarMode, current.stageTopBarMode)
        : current.stageTopBarMode,
    stageTopBarPrevMode:
      patch.stageTopBarPrevMode !== undefined
        ? normalizeStageNonLockedTopBarMode(patch.stageTopBarPrevMode, current.stageTopBarPrevMode)
        : patch.stageTopBarMode !== undefined && patch.stageTopBarMode !== "locked_hidden"
        ? normalizeStageNonLockedTopBarMode(patch.stageTopBarMode, current.stageTopBarPrevMode)
        : current.stageTopBarPrevMode,
    stageTopBarPullTabRatio:
      patch.stageTopBarPullTabRatio !== undefined
        ? clampNormalizedRatio(
            patch.stageTopBarPullTabRatio,
            0.06,
            0.94,
            current.stageTopBarPullTabRatio
          )
        : current.stageTopBarPullTabRatio,
    stageFloatingBallEnabled:
      patch.stageFloatingBallEnabled !== undefined
        ? Boolean(patch.stageFloatingBallEnabled)
        : patch.stageTopBarMode === "locked_hidden"
        ? true
        : current.stageFloatingBallEnabled,
    mobileTopHudRailRatio:
      patch.mobileTopHudRailRatio !== undefined
        ? clampNormalizedRatio(
            patch.mobileTopHudRailRatio,
            0.12,
            0.86,
            current.mobileTopHudRailRatio
          )
        : current.mobileTopHudRailRatio,
    desktopStageWindowMode:
      patch.desktopStageWindowMode !== undefined
        ? normalizeDesktopStageWindowMode(
            patch.desktopStageWindowMode,
            current.desktopStageWindowMode
          )
        : current.desktopStageWindowMode,
    desktopMultiDisplayOpenMode:
      patch.desktopMultiDisplayOpenMode !== undefined
        ? normalizeDesktopMultiDisplayOpenMode(
            patch.desktopMultiDisplayOpenMode,
            current.desktopMultiDisplayOpenMode
          )
        : current.desktopMultiDisplayOpenMode,
    desktopSeparateStageWindow:
      patch.desktopSeparateStageWindow !== undefined
        ? Boolean(patch.desktopSeparateStageWindow)
        : current.desktopSeparateStageWindow,
    clipboardFilePromptEnabled:
      patch.clipboardFilePromptEnabled !== undefined
        ? Boolean(patch.clipboardFilePromptEnabled)
        : current.clipboardFilePromptEnabled,
    defaultPrivacyBlackoutOnConnect:
      patch.defaultPrivacyBlackoutOnConnect !== undefined
        ? Boolean(patch.defaultPrivacyBlackoutOnConnect)
        : current.defaultPrivacyBlackoutOnConnect,
    defaultLockHostOnDisconnect:
      patch.defaultLockHostOnDisconnect !== undefined
        ? Boolean(patch.defaultLockHostOnDisconnect)
        : current.defaultLockHostOnDisconnect,
    defaultMuteHostOnConnect:
      patch.defaultMuteHostOnConnect !== undefined
        ? Boolean(patch.defaultMuteHostOnConnect)
        : current.defaultMuteHostOnConnect,
    mobileEdgeShortcutsVisible:
      patch.mobileEdgeShortcutsVisible !== undefined
        ? Boolean(patch.mobileEdgeShortcutsVisible)
        : current.mobileEdgeShortcutsVisible,
    mobileEdgeTriggersCollapsed:
      patch.mobileEdgeTriggersCollapsed !== undefined
        ? Boolean(patch.mobileEdgeTriggersCollapsed)
        : current.mobileEdgeTriggersCollapsed,
    mobileAutoHideToolbar:
      patch.mobileAutoHideToolbar !== undefined
        ? Boolean(patch.mobileAutoHideToolbar)
        : current.mobileAutoHideToolbar,
    mobileShowMicInQuickBar:
      patch.mobileShowMicInQuickBar !== undefined
        ? Boolean(patch.mobileShowMicInQuickBar)
        : current.mobileShowMicInQuickBar,
    mobileFloatingMouseVisible:
      patch.mobileFloatingMouseVisible !== undefined
        ? Boolean(patch.mobileFloatingMouseVisible)
        : current.mobileFloatingMouseVisible,
    mobileAutoVddOnAspectMismatch:
      patch.mobileAutoVddOnAspectMismatch !== undefined
        ? Boolean(patch.mobileAutoVddOnAspectMismatch)
        : current.mobileAutoVddOnAspectMismatch,
    defaultFitWindowResolutionOnConnect:
      patch.defaultFitWindowResolutionOnConnect !== undefined
        ? Boolean(patch.defaultFitWindowResolutionOnConnect)
        : current.defaultFitWindowResolutionOnConnect,
    fitWindowDisplayTarget:
      patch.fitWindowDisplayTarget !== undefined
        ? normalizeFitWindowDisplayTarget(
            patch.fitWindowDisplayTarget,
            current.fitWindowDisplayTarget
          )
        : current.fitWindowDisplayTarget,
  };
  const storage = getStorageSafe();
  const prevMeta = readRawStoredStagePrefsMeta(storage);
  const keepConnectionOnStageExitExplicit =
    patch.keepConnectionOnStageExit !== undefined
      ? true
      : prevMeta.keepConnectionOnStageExitExplicit;
  if (storage) {
    try {
      const persisted: StoredStageShortcutPreferences = keepConnectionOnStageExitExplicit
        ? { ...next, keepConnectionOnStageExitExplicit: true }
        : next;
      storage.setItem(STAGE_PREFS_STORAGE_KEY, JSON.stringify(persisted));
    } catch {
      // ignore storage quota errors
    }
  }
  if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
    window.dispatchEvent(new CustomEvent(STAGE_PREFS_SYNC_EVENT, { detail: next }));
  }
  return next;
}

export function resolveEffectiveEscDoubleTapMs(prefs: StageShortcutPreferences): number {
  return prefs.customIntervalAdjusted ? prefs.doubleTapIntervalMs : 250;
}

export function loadMobileEdgeShortcutsVisible(): boolean {
  return loadStageShortcutPreferences().mobileEdgeShortcutsVisible;
}

export function saveMobileEdgeShortcutsVisible(visible: boolean): boolean {
  const next = Boolean(visible);
  saveStageShortcutPreferences({ mobileEdgeShortcutsVisible: next });
  return next;
}

export function loadMobileEdgeTriggersCollapsed(): boolean {
  return loadStageShortcutPreferences().mobileEdgeTriggersCollapsed;
}

export function saveMobileEdgeTriggersCollapsed(collapsed: boolean): boolean {
  const next = Boolean(collapsed);
  saveStageShortcutPreferences({ mobileEdgeTriggersCollapsed: next });
  return next;
}

export function loadMobileAutoHideToolbar(): boolean {
  return loadStageShortcutPreferences().mobileAutoHideToolbar;
}

export function saveMobileAutoHideToolbar(enabled: boolean): boolean {
  const next = Boolean(enabled);
  saveStageShortcutPreferences({ mobileAutoHideToolbar: next });
  return next;
}

export function loadMobileShowMicInQuickBar(): boolean {
  return loadStageShortcutPreferences().mobileShowMicInQuickBar;
}

export function saveMobileShowMicInQuickBar(enabled: boolean): boolean {
  const next = Boolean(enabled);
  saveStageShortcutPreferences({ mobileShowMicInQuickBar: next });
  return next;
}

export function loadMobileFloatingMouseVisible(): boolean {
  return loadStageShortcutPreferences().mobileFloatingMouseVisible;
}

export function saveMobileFloatingMouseVisible(visible: boolean): boolean {
  const next = Boolean(visible);
  saveStageShortcutPreferences({ mobileFloatingMouseVisible: next });
  return next;
}

export function loadMobileAutoVddOnAspectMismatch(): boolean {
  return loadStageShortcutPreferences().mobileAutoVddOnAspectMismatch;
}

export function saveMobileAutoVddOnAspectMismatch(enabled: boolean): boolean {
  const next = Boolean(enabled);
  saveStageShortcutPreferences({ mobileAutoVddOnAspectMismatch: next });
  return next;
}

// ---- Persisted Stage Scale Mode & Stream Quality Preferences (`globalDefault` + `byHost` LRU) ----

export type PreferredVideoCodec = "auto" | "h264" | "hevc" | "av1" | "vp9";

export type VideoDecoderMode = "auto" | "hardware" | "software";

export interface StageDisplayPreferences {
  scaleMode: StageScaleMode;
  customPhysicalScale: number;
  qualityPreset: StreamQualityPreset;
  userStreamFps: number | null;
  customBitrateMbps: number | null;
  preferYuv444: boolean;
  dataSaver: boolean;
  preferredCodec: PreferredVideoCodec;
  decoderMode: VideoDecoderMode;
  selectedTargetId?: string | null;
}

export interface StageHostDisplayPreferencesEntry extends StageDisplayPreferences {
  updatedAtMs: number;
}

export interface StageDisplayPreferencesStore {
  globalDefault: StageDisplayPreferences;
  byHost: Record<string, StageHostDisplayPreferencesEntry>;
}

export const STAGE_DISPLAY_PREFS_STORAGE_KEY = "kuku.remote.stageDisplayPrefs.v1";
export const STAGE_DISPLAY_PREFS_SYNC_EVENT = "kuku-stage-display-prefs-changed";
export const MAX_STAGE_DISPLAY_HOST_ENTRIES = 128;

export const DEFAULT_STAGE_DISPLAY_PREFS: StageDisplayPreferences = {
  scaleMode: "adaptive",
  customPhysicalScale: 1.0,
  qualityPreset: "auto",
  userStreamFps: null,
  customBitrateMbps: null,
  preferYuv444: false,
  dataSaver: false,
  preferredCodec: "auto",
  decoderMode: "auto",
  selectedTargetId: null,
};

const VALID_STREAM_QUALITY_PRESETS: ReadonlySet<StreamQualityPreset> = new Set<StreamQualityPreset>([
  "auto",
  "p720",
  "p1080",
  "p15k",
  "p2k",
  "p3k",
  "p4k",
  "original",
  "ultra",
  "balanced",
  "smooth",
  "low",
  "ultra_low",
]);

export function normalizeStageScaleMode(
  val: unknown,
  fallback: StageScaleMode = DEFAULT_STAGE_DISPLAY_PREFS.scaleMode
): StageScaleMode {
  if (
    val === "adaptive" ||
    val === "cover" ||
    val === "actual_1_1" ||
    val === "stretch" ||
    val === "custom"
  ) {
    return val;
  }
  return fallback;
}

export function normalizeStreamQualityPreset(
  val: unknown,
  fallback: StreamQualityPreset = DEFAULT_STAGE_DISPLAY_PREFS.qualityPreset
): StreamQualityPreset {
  if (typeof val === "string" && VALID_STREAM_QUALITY_PRESETS.has(val as StreamQualityPreset)) {
    return val as StreamQualityPreset;
  }
  return fallback;
}

function normalizeUserStreamFps(val: unknown, fallback: number | null = null): number | null {
  if (val === undefined) return fallback;
  if (val === null) return null;
  const num = Number(val);
  if (!Number.isFinite(num) || num <= 0) return null;
  return Math.min(240, Math.max(5, Math.round(num)));
}

function normalizeCustomBitrateMbps(val: unknown, fallback: number | null = null): number | null {
  if (val === undefined) return fallback;
  if (val === null) return null;
  const num = Number(val);
  if (!Number.isFinite(num) || num <= 0) return null;
  return Math.min(200, Math.max(0.2, Math.round(num * 100) / 100));
}

export function normalizePreferredVideoCodec(
  val: unknown,
  fallback: PreferredVideoCodec = DEFAULT_STAGE_DISPLAY_PREFS.preferredCodec
): PreferredVideoCodec {
  if (val === "auto" || val === "h264" || val === "hevc" || val === "av1" || val === "vp9") {
    return val;
  }
  return fallback;
}

export function normalizeVideoDecoderMode(
  val: unknown,
  fallback: VideoDecoderMode = DEFAULT_STAGE_DISPLAY_PREFS.decoderMode
): VideoDecoderMode {
  if (val === "auto" || val === "hardware" || val === "software") {
    return val;
  }
  return fallback;
}

export function normalizeSelectedTargetId(val: unknown): string | null {
  if (typeof val !== "string") return null;
  const trimmed = val.trim();
  if (!trimmed) return null;
  return trimmed.slice(0, 96);
}

function normalizeStageDisplayPrefsRecord(
  raw: Partial<StageDisplayPreferences> | null | undefined,
  fallback: StageDisplayPreferences = DEFAULT_STAGE_DISPLAY_PREFS
): StageDisplayPreferences {
  if (!raw || typeof raw !== "object") {
    return { ...fallback };
  }
  return {
    scaleMode: normalizeStageScaleMode(raw.scaleMode, fallback.scaleMode),
    customPhysicalScale:
      raw.customPhysicalScale !== undefined
        ? clampPhysicalScale(Number(raw.customPhysicalScale))
        : fallback.customPhysicalScale,
    qualityPreset: normalizeStreamQualityPreset(raw.qualityPreset, fallback.qualityPreset),
    userStreamFps:
      "userStreamFps" in raw
        ? normalizeUserStreamFps(raw.userStreamFps, fallback.userStreamFps)
        : fallback.userStreamFps,
    customBitrateMbps:
      "customBitrateMbps" in raw
        ? normalizeCustomBitrateMbps(raw.customBitrateMbps, fallback.customBitrateMbps)
        : fallback.customBitrateMbps,
    preferYuv444:
      typeof raw.preferYuv444 === "boolean" ? raw.preferYuv444 : fallback.preferYuv444,
    dataSaver:
      typeof raw.dataSaver === "boolean" ? raw.dataSaver : fallback.dataSaver,
    preferredCodec: normalizePreferredVideoCodec(raw.preferredCodec, fallback.preferredCodec),
    decoderMode: normalizeVideoDecoderMode(raw.decoderMode, fallback.decoderMode),
    selectedTargetId:
      "selectedTargetId" in raw
        ? normalizeSelectedTargetId(raw.selectedTargetId)
        : normalizeSelectedTargetId(fallback.selectedTargetId),
  };
}

export function loadStageDisplayPreferencesStore(): StageDisplayPreferencesStore {
  const storage = getStorageSafe();
  if (!storage) {
    return {
      globalDefault: { ...DEFAULT_STAGE_DISPLAY_PREFS },
      byHost: {},
    };
  }
  try {
    const raw = storage.getItem(STAGE_DISPLAY_PREFS_STORAGE_KEY);
    if (!raw) {
      return {
        globalDefault: { ...DEFAULT_STAGE_DISPLAY_PREFS },
        byHost: {},
      };
    }
    const parsed = JSON.parse(raw) as Partial<StageDisplayPreferencesStore> | null;
    if (!parsed || typeof parsed !== "object") {
      return {
        globalDefault: { ...DEFAULT_STAGE_DISPLAY_PREFS },
        byHost: {},
      };
    }
    const globalDefault = normalizeStageDisplayPrefsRecord(
      parsed.globalDefault,
      DEFAULT_STAGE_DISPLAY_PREFS
    );
    const byHost: Record<string, StageHostDisplayPreferencesEntry> = {};
    if (parsed.byHost && typeof parsed.byHost === "object") {
      for (const [rawHostId, rawEntry] of Object.entries(parsed.byHost)) {
        const hid = rawHostId.trim();
        if (!hid || !rawEntry || typeof rawEntry !== "object") continue;
        const normEntry = normalizeStageDisplayPrefsRecord(rawEntry, globalDefault);
        const ts = Number((rawEntry as { updatedAtMs?: unknown }).updatedAtMs);
        byHost[hid] = {
          ...normEntry,
          updatedAtMs: Number.isFinite(ts) && ts > 0 ? Math.round(ts) : 0,
        };
      }
    }
    return { globalDefault, byHost };
  } catch {
    return {
      globalDefault: { ...DEFAULT_STAGE_DISPLAY_PREFS },
      byHost: {},
    };
  }
}

export function resolveInitialStageDisplayPrefs(
  hostId?: string | null
): StageDisplayPreferences {
  const store = loadStageDisplayPreferencesStore();
  const hid = hostId?.trim() || "";
  if (hid && store.byHost[hid]) {
    const entry = store.byHost[hid];
    return {
      scaleMode: entry.scaleMode,
      customPhysicalScale: entry.customPhysicalScale,
      qualityPreset: entry.qualityPreset,
      userStreamFps: entry.userStreamFps,
      customBitrateMbps: entry.customBitrateMbps,
      preferYuv444: entry.preferYuv444,
      dataSaver: entry.dataSaver,
      preferredCodec: entry.preferredCodec,
      decoderMode: entry.decoderMode,
      selectedTargetId: normalizeSelectedTargetId(entry.selectedTargetId),
    };
  }
  return { ...store.globalDefault };
}

export function loadStageDisplayPreferences(
  hostId?: string | null
): StageDisplayPreferences {
  return resolveInitialStageDisplayPrefs(hostId);
}

export function loadPreferYuv444(hostId?: string | null): boolean {
  return resolveInitialStageDisplayPrefs(hostId).preferYuv444;
}

export function savePreferYuv444(enabled: boolean, hostId?: string | null): boolean {
  const next = Boolean(enabled);
  saveStageDisplayPreferences(hostId, { preferYuv444: next });
  return next;
}

export function loadPreferredCodec(hostId?: string | null): PreferredVideoCodec {
  return resolveInitialStageDisplayPrefs(hostId).preferredCodec;
}

export function savePreferredCodec(
  codec: PreferredVideoCodec,
  hostId?: string | null
): PreferredVideoCodec {
  const next = normalizePreferredVideoCodec(codec);
  saveStageDisplayPreferences(hostId, { preferredCodec: next });
  return next;
}

export function loadVideoDecoderMode(hostId?: string | null): VideoDecoderMode {
  return resolveInitialStageDisplayPrefs(hostId).decoderMode;
}

export function saveVideoDecoderMode(
  mode: VideoDecoderMode,
  hostId?: string | null
): VideoDecoderMode {
  const next = normalizeVideoDecoderMode(mode);
  saveStageDisplayPreferences(hostId, { decoderMode: next });
  return next;
}

export function saveStageDisplayPreferences(
  hostId: string | null | undefined,
  patch: Partial<StageDisplayPreferences>,
  nowMs: number = Date.now()
): StageDisplayPreferences {
  const store = loadStageDisplayPreferencesStore();
  const nextGlobal = normalizeStageDisplayPrefsRecord(patch, store.globalDefault);
  const hid = hostId?.trim() || "";
  const safeNow = Number.isFinite(nowMs) ? Math.round(nowMs) : Date.now();
  const nextByHost: Record<string, StageHostDisplayPreferencesEntry> = { ...store.byHost };

  let resolved: StageDisplayPreferences = nextGlobal;
  if (hid) {
    const hostBase = store.byHost[hid] ?? store.globalDefault;
    const nextHostPrefs = normalizeStageDisplayPrefsRecord(patch, hostBase);
    nextByHost[hid] = {
      ...nextHostPrefs,
      updatedAtMs: safeNow,
    };
    resolved = nextHostPrefs;
  }

  const hostEntries = Object.entries(nextByHost);
  let prunedByHost = nextByHost;
  if (hostEntries.length > MAX_STAGE_DISPLAY_HOST_ENTRIES) {
    hostEntries.sort((a, b) => {
      if (a[0] === hid) return -1;
      if (b[0] === hid) return 1;
      return b[1].updatedAtMs - a[1].updatedAtMs;
    });
    prunedByHost = {};
    for (const [k, v] of hostEntries.slice(0, MAX_STAGE_DISPLAY_HOST_ENTRIES)) {
      prunedByHost[k] = v;
    }
  }

  const nextStore: StageDisplayPreferencesStore = {
    globalDefault: nextGlobal,
    byHost: prunedByHost,
  };

  const storage = getStorageSafe();
  if (storage) {
    try {
      storage.setItem(STAGE_DISPLAY_PREFS_STORAGE_KEY, JSON.stringify(nextStore));
    } catch {
      // ignore storage quota errors
    }
  }
  if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
    window.dispatchEvent(
      new CustomEvent(STAGE_DISPLAY_PREFS_SYNC_EVENT, {
        detail: { hostId: hid || null, prefs: resolved },
      })
    );
  }
  return resolved;
}

export function mergeStageDisplayPreferencesFromCloud(
  remoteByHost: Record<string, Partial<StageHostDisplayPreferencesEntry>>
): boolean {
  if (!remoteByHost || typeof remoteByHost !== "object") return false;
  const store = loadStageDisplayPreferencesStore();
  const nextByHost: Record<string, StageHostDisplayPreferencesEntry> = { ...store.byHost };
  let changed = false;
  for (const [rawHostId, rawEntry] of Object.entries(remoteByHost)) {
    const hid = rawHostId.trim();
    if (!hid || !rawEntry || typeof rawEntry !== "object") continue;
    const remoteTs =
      typeof rawEntry.updatedAtMs === "number" && Number.isFinite(rawEntry.updatedAtMs)
        ? Math.round(rawEntry.updatedAtMs)
        : 0;
    const localEntry = nextByHost[hid];
    if (localEntry && localEntry.updatedAtMs >= remoteTs && remoteTs > 0) {
      continue;
    }
    if (localEntry && remoteTs === 0) {
      continue;
    }
    const base = localEntry ?? store.globalDefault;
    const mergedPrefs = normalizeStageDisplayPrefsRecord(rawEntry, base);
    nextByHost[hid] = {
      ...mergedPrefs,
      updatedAtMs: remoteTs,
    };
    changed = true;
  }
  if (!changed) return false;
  const hostEntries = Object.entries(nextByHost)
    .sort((a, b) => b[1].updatedAtMs - a[1].updatedAtMs)
    .slice(0, MAX_STAGE_DISPLAY_HOST_ENTRIES);
  const prunedByHost: Record<string, StageHostDisplayPreferencesEntry> = {};
  for (const [k, v] of hostEntries) {
    prunedByHost[k] = v;
  }
  const nextStore: StageDisplayPreferencesStore = {
    globalDefault: store.globalDefault,
    byHost: prunedByHost,
  };
  const storage = getStorageSafe();
  if (storage) {
    try {
      storage.setItem(STAGE_DISPLAY_PREFS_STORAGE_KEY, JSON.stringify(nextStore));
    } catch {
      // ignore storage quota errors
    }
  }
  if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
    window.dispatchEvent(
      new CustomEvent(STAGE_DISPLAY_PREFS_SYNC_EVENT, {
        detail: { hostId: null, fromCloud: true },
      })
    );
  }
  return true;
}

// ---- Per-Host Remembered Privacy Blackout & Auto-Lock Preferences ----

export interface StageHostPrivacyPreferences {
  blackoutEnabled?: boolean;
  lockHostOnExit?: boolean;
  muteHostOnConnect?: boolean;
  updatedAtMs: number;
}

export interface ResolvedHostPrivacyPreferences {
  blackoutEnabled: boolean;
  lockHostOnExit: boolean;
  muteHostOnConnect: boolean;
  hasBlackoutOverride: boolean;
  hasLockOnExitOverride: boolean;
  hasMuteOnConnectOverride: boolean;
}

export const STAGE_PRIVACY_PREFS_STORAGE_KEY = "kuku.remote.hostPrivacyPrefs.v1";
export const STAGE_PRIVACY_PREFS_SYNC_EVENT = "kuku-stage-privacy-prefs-changed";
const MAX_STAGE_PRIVACY_HOST_ENTRIES = 128;

function normalizeHostPrivacyEntry(raw: unknown): StageHostPrivacyPreferences | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const entry: StageHostPrivacyPreferences = {
    updatedAtMs:
      typeof obj.updatedAtMs === "number" && Number.isFinite(obj.updatedAtMs) && obj.updatedAtMs > 0
        ? Math.round(obj.updatedAtMs)
        : 0,
  };
  if (typeof obj.blackoutEnabled === "boolean") {
    entry.blackoutEnabled = obj.blackoutEnabled;
  }
  if (typeof obj.lockHostOnExit === "boolean") {
    entry.lockHostOnExit = obj.lockHostOnExit;
  }
  if (typeof obj.muteHostOnConnect === "boolean") {
    entry.muteHostOnConnect = obj.muteHostOnConnect;
  }
  if (
    entry.blackoutEnabled === undefined &&
    entry.lockHostOnExit === undefined &&
    entry.muteHostOnConnect === undefined
  ) {
    return null;
  }
  return entry;
}

export function loadHostPrivacyPreferencesMap(): Record<string, StageHostPrivacyPreferences> {
  const storage = getStorageSafe();
  if (!storage) return {};
  try {
    const raw = storage.getItem(STAGE_PRIVACY_PREFS_STORAGE_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, unknown> | null;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return {};
    const result: Record<string, StageHostPrivacyPreferences> = {};
    for (const [rawHostId, rawEntry] of Object.entries(parsed)) {
      const hid = rawHostId.trim();
      if (!hid) continue;
      const normalized = normalizeHostPrivacyEntry(rawEntry);
      if (normalized) {
        result[hid] = normalized;
      }
    }
    return result;
  } catch {
    return {};
  }
}

export function resolveHostPrivacyPreferences(
  hostId?: string | null,
  globalPrefs?: Pick<
    StageShortcutPreferences,
    "defaultPrivacyBlackoutOnConnect" | "defaultLockHostOnDisconnect" | "defaultMuteHostOnConnect"
  >
): ResolvedHostPrivacyPreferences {
  const defaultBlackout = Boolean(globalPrefs?.defaultPrivacyBlackoutOnConnect);
  const defaultLock = Boolean(globalPrefs?.defaultLockHostOnDisconnect);
  const defaultMute = Boolean(globalPrefs?.defaultMuteHostOnConnect);
  const hid = hostId?.trim() || "";
  if (!hid) {
    return {
      blackoutEnabled: defaultBlackout,
      lockHostOnExit: defaultLock,
      muteHostOnConnect: defaultMute,
      hasBlackoutOverride: false,
      hasLockOnExitOverride: false,
      hasMuteOnConnectOverride: false,
    };
  }
  const map = loadHostPrivacyPreferencesMap();
  const entry = map[hid];
  const hasBlackoutOverride = typeof entry?.blackoutEnabled === "boolean";
  const hasLockOnExitOverride = typeof entry?.lockHostOnExit === "boolean";
  const hasMuteOnConnectOverride = typeof entry?.muteHostOnConnect === "boolean";
  return {
    blackoutEnabled: hasBlackoutOverride ? Boolean(entry?.blackoutEnabled) : defaultBlackout,
    lockHostOnExit: hasLockOnExitOverride ? Boolean(entry?.lockHostOnExit) : defaultLock,
    muteHostOnConnect: hasMuteOnConnectOverride ? Boolean(entry?.muteHostOnConnect) : defaultMute,
    hasBlackoutOverride,
    hasLockOnExitOverride,
    hasMuteOnConnectOverride,
  };
}

export function saveHostPrivacyPreference(
  hostId: string,
  patch: { blackoutEnabled?: boolean; lockHostOnExit?: boolean; muteHostOnConnect?: boolean },
  nowMs: number = Date.now()
): StageHostPrivacyPreferences {
  const hid = hostId.trim();
  const safeNow = Number.isFinite(nowMs) ? Math.round(nowMs) : Date.now();
  const map = loadHostPrivacyPreferencesMap();
  const existing = (hid ? map[hid] : undefined) ?? { updatedAtMs: safeNow };
  const nextEntry: StageHostPrivacyPreferences = {
    ...(typeof existing.blackoutEnabled === "boolean"
      ? { blackoutEnabled: existing.blackoutEnabled }
      : {}),
    ...(typeof existing.lockHostOnExit === "boolean"
      ? { lockHostOnExit: existing.lockHostOnExit }
      : {}),
    ...(typeof existing.muteHostOnConnect === "boolean"
      ? { muteHostOnConnect: existing.muteHostOnConnect }
      : {}),
    ...(typeof patch.blackoutEnabled === "boolean"
      ? { blackoutEnabled: patch.blackoutEnabled }
      : {}),
    ...(typeof patch.lockHostOnExit === "boolean"
      ? { lockHostOnExit: patch.lockHostOnExit }
      : {}),
    ...(typeof patch.muteHostOnConnect === "boolean"
      ? { muteHostOnConnect: patch.muteHostOnConnect }
      : {}),
    updatedAtMs: safeNow,
  };
  if (hid) {
    map[hid] = nextEntry;
    const entries = Object.entries(map);
    let nextMap = map;
    if (entries.length > MAX_STAGE_PRIVACY_HOST_ENTRIES) {
      entries.sort((a, b) => {
        if (a[0] === hid) return -1;
        if (b[0] === hid) return 1;
        return b[1].updatedAtMs - a[1].updatedAtMs;
      });
      nextMap = {};
      for (const [k, v] of entries.slice(0, MAX_STAGE_PRIVACY_HOST_ENTRIES)) {
        nextMap[k] = v;
      }
    }
    const storage = getStorageSafe();
    if (storage) {
      try {
        storage.setItem(STAGE_PRIVACY_PREFS_STORAGE_KEY, JSON.stringify(nextMap));
      } catch {
        // ignore storage quota errors
      }
    }
    if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
      window.dispatchEvent(
        new CustomEvent(STAGE_PRIVACY_PREFS_SYNC_EVENT, {
          detail: { hostId: hid, prefs: nextEntry },
        })
      );
    }
  }
  return nextEntry;
}

/**
 * Determines whether the remote stage should render the touchscreen mobile HUD/dock.
 * Native desktop Tauri stage windows (e.g. a 432x820 portrait Android window on macOS/Windows/Linux)
 * stay in desktop stage mode with `DesktopStageBar` and `data-tauri-drag-region`.
 */
export function resolveIsStageMobile(
  isNativeMobile: boolean,
  isTauri: boolean,
  isNarrowViewport: boolean
): boolean {
  return isNativeMobile || (!isTauri && isNarrowViewport);
}
