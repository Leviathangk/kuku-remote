import { useSyncExternalStore } from "react";
import type { PluginSlotDynamicState, PluginSlotManifestEntry } from "./pluginTypes.ts";
import { pluginRegistry } from "./pluginRegistry.ts";

export const ALLOWED_THEME_TOKENS: ReadonlySet<string> = new Set([
  "--background",
  "--foreground",
  "--card",
  "--card-foreground",
  "--popover",
  "--popover-foreground",
  "--primary",
  "--primary-foreground",
  "--secondary",
  "--secondary-foreground",
  "--muted",
  "--muted-foreground",
  "--accent",
  "--accent-foreground",
  "--border",
  "--input",
  "--ring",
  "--radius",
]);

export const PLUGIN_ACTIVE_THEME_STORAGE_KEY = "kuku_plugin_active_theme_v1";
export const PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY = "kuku_plugin_host_guard_style_v1";
export const PLUGIN_HOST_GUARD_STYLE_LOCAL_EVENT = "kuku:plugin-host-guard-style-updated";

export type HostGuardLayoutPreset = "default" | "compact" | "pill" | "card";

export interface RuntimeHostGuardSizeSpec {
  expanded?: { width?: number; height?: number };
  collapsed?: { width?: number; height?: number };
  consent?: { width?: number; height?: number };
}

export interface RuntimeHostGuardStyle {
  pluginId: string;
  layoutPreset?: HostGuardLayoutPreset;
  background?: string;
  foreground?: string;
  mutedForeground?: string;
  borderColor?: string;
  borderWidthPx?: number;
  borderRadiusPx?: number;
  accentColor?: string;
  dangerColor?: string;
  fontSizePx?: number;
  paddingX?: number;
  paddingY?: number;
  opacity?: number;
  size?: RuntimeHostGuardSizeSpec;
}

export interface HostGuardLayoutBridgePayload {
  expandedWidth?: number;
  expandedHeight?: number;
  collapsedWidth?: number;
  collapsedHeight?: number;
  consentWidth?: number;
  consentHeight?: number;
}

export interface PersistedPluginThemeSnapshot {
  pluginId: string;
  id: string;
  mode?: "light" | "dark" | "auto";
  tokens: Record<string, string>;
}

export interface RuntimeThemePack {
  pluginId: string;
  id: string;
  name: string;
  mode?: "light" | "dark" | "auto";
  tokens: Record<string, string>;
  hostGuard?: Omit<RuntimeHostGuardStyle, "pluginId">;
}

export interface RuntimeCursorSpec {
  pluginId: string;
  style: "default" | "crosshair" | "spotlight" | "ring" | "custom_svg";
  color?: string;
  sizePx: number;
  hotspotX: number;
  hotspotY: number;
  svgDataUri?: string;
  hideNativeCursor: boolean;
}

export type RuntimeGestureTrigger =
  | "mouse_long_press"
  | "two_finger_tap"
  | "three_finger_tap"
  | "three_finger_swipe_up"
  | "three_finger_swipe_down"
  | "three_finger_swipe_left"
  | "three_finger_swipe_right"
  | "edge_swipe_left"
  | "edge_swipe_right"
  | "pinch_in"
  | "pinch_out"
  | "long_press_drag";

export type RuntimeGestureAction =
  | "emit_event"
  | "right_click"
  | "middle_click"
  | "drag_lock"
  | "key_combo"
  | "open_floating";

export interface RuntimeGestureBinding {
  pluginId: string;
  id: string;
  trigger: RuntimeGestureTrigger;
  button?: "left" | "right" | "middle";
  holdMs: number;
  moveTolerancePx: number;
  action: RuntimeGestureAction;
  keyCombo?: string;
}

export interface RuntimeFloatingPanel {
  pluginId: string;
  title: string;
  entryPath: string;
  permissions: string[];
  x: number;
  y: number;
  width: number;
  height: number;
  minimized: boolean;
}

export interface RuntimeNetworkPolicy {
  prefer_lan: boolean;
  route_mode: "auto" | "p2p_first" | "relay_only";
  relay_fallback_ms: number;
  p2p_retry_limit: number;
}

export interface RuntimeMediaQosPolicy {
  profile: "auto" | "quality" | "balanced" | "smooth" | "data_saver";
  max_bitrate_kbps: number;
  target_fps: number;
  preferred_codec: "auto" | "h264" | "hevc" | "av1" | "vp9";
  data_compression: "none" | "balanced" | "aggressive";
}

export interface RuntimeBinaryStream {
  streamId: string;
  pluginId: string;
  tag: string;
  compression: "none" | "gzip" | "deflate";
  bytesWritten: number;
  openedAtMs: number;
}

export type RuntimeViewportFitMode = "fit" | "actual" | "stretch" | "custom";

export interface RuntimeViewportState {
  scale: number;
  panX: number;
  panY: number;
  fitMode: RuntimeViewportFitMode;
}

export interface RuntimeInputPolicy {
  enableLeftClick: boolean;
  enableRightClick: boolean;
  enableWheel: boolean;
  rightLongPressMs: number;
  disableBuiltinLongPress: boolean;
  persistScope: "global" | "host";
}

export interface RuntimeImeState {
  visible: boolean;
  heightPx: number;
  decoupled: boolean;
}

export type RuntimeCursorShapeKind =
  | "default"
  | "ibeam"
  | "pointer"
  | "resize"
  | "crosshair"
  | "move"
  | "wait"
  | "not_allowed"
  | "hidden";

export interface RuntimeHudPolicy {
  showImeHint: boolean;
  showImeShortcutBar: boolean;
  decoupleSystemIme: boolean;
  keepSideDockOnIme: boolean;
  topBarLeftAction: "collapse" | "disconnect";
}

export type RuntimeHudDockEdge = "left" | "right" | "top" | "bottom";

export interface RuntimeHudDockLayout {
  edge: RuntimeHudDockEdge;
  order: string[];
  hiddenIds: string[];
}

export interface RuntimePluginSurface {
  pluginId: string;
  title: string;
  entryPath: string;
  permissions: string[];
  width?: number;
}

export interface PluginBusEvent {
  name: string;
  targetPluginId?: string;
  params: Record<string, unknown>;
}

const NETWORK_POLICY_KEY = "kuku_plugin_network_policy_v1";
const MEDIA_QOS_KEY = "kuku_plugin_media_qos_v1";
const INPUT_POLICY_KEY = "kuku_plugin_input_policy_v1";
const HUD_POLICY_KEY = "kuku_plugin_hud_policy_v1";
const HUD_DOCK_KEY = "kuku_plugin_hud_dock_v1";

const DEFAULT_INPUT_POLICY: RuntimeInputPolicy = {
  enableLeftClick: true,
  enableRightClick: true,
  enableWheel: true,
  rightLongPressMs: 380,
  disableBuiltinLongPress: false,
  persistScope: "global",
};

const DEFAULT_HUD_POLICY: RuntimeHudPolicy = {
  showImeHint: true,
  showImeShortcutBar: true,
  decoupleSystemIme: false,
  keepSideDockOnIme: false,
  topBarLeftAction: "disconnect",
};

const DEFAULT_HUD_DOCK_LAYOUT: RuntimeHudDockLayout = {
  edge: "right",
  order: [],
  hiddenIds: [],
};
const MAX_STREAMS_PER_PLUGIN = 8;
const MAX_STREAM_WRITE_BYTES = 1024 * 1024;
const MAX_NOTIF_PER_WINDOW = 3;
const NOTIF_WINDOW_MS = 6000;

function clamp(val: number, min: number, max: number): number {
  if (!Number.isFinite(val)) return min;
  return Math.max(min, Math.min(max, val));
}

export function isSafeCssValue(raw: string): boolean {
  if (!raw || raw.length > 160) return false;
  if (/[;{}<>\\\0]/.test(raw)) return false;
  const lower = raw.toLowerCase();
  if (
    lower.includes("url(") ||
    lower.includes("expression(") ||
    lower.includes("@import") ||
    lower.includes("javascript:")
  ) {
    return false;
  }
  return true;
}

export function sanitizeHostGuardStyle(
  pluginId: string,
  raw: Record<string, unknown>
): RuntimeHostGuardStyle {
  const out: RuntimeHostGuardStyle = { pluginId };
  const preset = raw.layoutPreset;
  if (preset === "default" || preset === "compact" || preset === "pill" || preset === "card") {
    out.layoutPreset = preset;
  }
  const safeStr = (val: unknown): string | undefined => {
    if (typeof val !== "string") return undefined;
    const trimmed = val.trim();
    return isSafeCssValue(trimmed) ? trimmed : undefined;
  };
  const bg = safeStr(raw.background);
  if (bg) out.background = bg;
  const fg = safeStr(raw.foreground);
  if (fg) out.foreground = fg;
  const mfg = safeStr(raw.mutedForeground);
  if (mfg) out.mutedForeground = mfg;
  const bc = safeStr(raw.borderColor);
  if (bc) out.borderColor = bc;
  const ac = safeStr(raw.accentColor);
  if (ac) out.accentColor = ac;
  const dc = safeStr(raw.dangerColor);
  if (dc) out.dangerColor = dc;

  if (typeof raw.borderWidthPx === "number" && Number.isFinite(raw.borderWidthPx)) {
    out.borderWidthPx = clamp(raw.borderWidthPx, 0, 4);
  }
  if (typeof raw.borderRadiusPx === "number" && Number.isFinite(raw.borderRadiusPx)) {
    out.borderRadiusPx = clamp(raw.borderRadiusPx, 0, 24);
  }
  if (typeof raw.fontSizePx === "number" && Number.isFinite(raw.fontSizePx)) {
    out.fontSizePx = clamp(raw.fontSizePx, 11, 16);
  }
  if (typeof raw.paddingX === "number" && Number.isFinite(raw.paddingX)) {
    out.paddingX = clamp(raw.paddingX, 6, 24);
  }
  if (typeof raw.paddingY === "number" && Number.isFinite(raw.paddingY)) {
    out.paddingY = clamp(raw.paddingY, 2, 16);
  }
  if (typeof raw.opacity === "number" && Number.isFinite(raw.opacity)) {
    out.opacity = clamp(raw.opacity, 0.78, 1);
  }

  if (raw.size && typeof raw.size === "object" && !Array.isArray(raw.size)) {
    const s = raw.size as Record<string, unknown>;
    const sizeOut: RuntimeHostGuardSizeSpec = {};
    const clampBox = (
      box: unknown,
      minW: number,
      maxW: number,
      minH: number,
      maxH: number
    ): { width?: number; height?: number } | undefined => {
      if (!box || typeof box !== "object" || Array.isArray(box)) return undefined;
      const b = box as Record<string, unknown>;
      const res: { width?: number; height?: number } = {};
      if (typeof b.width === "number" && Number.isFinite(b.width)) {
        res.width = Math.round(clamp(b.width, minW, maxW));
      }
      if (typeof b.height === "number" && Number.isFinite(b.height)) {
        res.height = Math.round(clamp(b.height, minH, maxH));
      }
      return res.width !== undefined || res.height !== undefined ? res : undefined;
    };
    const expanded = clampBox(s.expanded, 360, 840, 44, 120);
    if (expanded) sizeOut.expanded = expanded;
    const collapsed = clampBox(s.collapsed, 136, 280, 30, 64);
    if (collapsed) sizeOut.collapsed = collapsed;
    const consent = clampBox(s.consent, 420, 760, 84, 160);
    if (consent) sizeOut.consent = consent;
    if (sizeOut.expanded || sizeOut.collapsed || sizeOut.consent) {
      out.size = sizeOut;
    }
  }
  return out;
}

function toHostGuardLayoutPayload(
  style: RuntimeHostGuardStyle | null
): HostGuardLayoutBridgePayload | null {
  if (!style?.size) return null;
  const payload: HostGuardLayoutBridgePayload = {};
  if (style.size.expanded?.width !== undefined) payload.expandedWidth = style.size.expanded.width;
  if (style.size.expanded?.height !== undefined) payload.expandedHeight = style.size.expanded.height;
  if (style.size.collapsed?.width !== undefined) payload.collapsedWidth = style.size.collapsed.width;
  if (style.size.collapsed?.height !== undefined) payload.collapsedHeight = style.size.collapsed.height;
  if (style.size.consent?.width !== undefined) payload.consentWidth = style.size.consent.width;
  if (style.size.consent?.height !== undefined) payload.consentHeight = style.size.consent.height;
  return Object.keys(payload).length > 0 ? payload : null;
}

export function sanitizeThemeTokens(
  tokens: Record<string, string>
): Record<string, string> {
  const out: Record<string, string> = {};
  for (const [k, v] of Object.entries(tokens)) {
    const key = k.trim();
    if (!ALLOWED_THEME_TOKENS.has(key)) continue;
    if (typeof v !== "string") continue;
    const val = v.trim();
    if (!isSafeCssValue(val)) continue;
    out[key] = val;
  }
  return out;
}

export function sanitizeSvgDataUri(raw: string | undefined): string | undefined {
  if (!raw || typeof raw !== "string") return undefined;
  const trimmed = raw.trim();
  if (!trimmed.startsWith("data:image/svg+xml") || trimmed.length > 16 * 1024) {
    return undefined;
  }
  let decoded = trimmed;
  try {
    const commaIdx = trimmed.indexOf(",");
    if (commaIdx > 0) {
      const meta = trimmed.slice(0, commaIdx);
      const body = trimmed.slice(commaIdx + 1);
      if (meta.includes(";base64") && typeof atob === "function") {
        decoded = atob(body);
      } else {
        decoded = decodeURIComponent(body);
      }
    }
  } catch {
    return undefined;
  }
  const lower = decoded.toLowerCase();
  if (
    lower.includes("<script") ||
    lower.includes("javascript:") ||
    lower.includes("<foreignobject") ||
    /\bon[a-z]+\s*=/.test(lower)
  ) {
    return undefined;
  }
  return trimmed;
}

export function isWithinMoveTolerance(dx: number, dy: number, tolerancePx: number): boolean {
  return Math.hypot(dx, dy) <= Math.max(1, tolerancePx);
}

export function detectMultiTouchSwipe(
  dx: number,
  dy: number,
  fingerCount: number,
  minDistancePx = 56
): RuntimeGestureTrigger | null {
  if (fingerCount !== 3) return null;
  if (Math.hypot(dx, dy) < minDistancePx) return null;
  if (Math.abs(dx) >= Math.abs(dy)) {
    return dx > 0 ? "three_finger_swipe_right" : "three_finger_swipe_left";
  }
  return dy > 0 ? "three_finger_swipe_down" : "three_finger_swipe_up";
}

function isBlockedIpv4(host: string): boolean {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(host);
  if (!m) return false;
  const octets = m.slice(1).map((n) => Number(n));
  if (octets.some((o) => o < 0 || o > 255)) return true;
  const [a, b] = octets;
  if (a === 0 || a === 10 || a === 127) return true;
  if (a === 169 && b === 254) return true;
  if (a === 172 && b >= 16 && b <= 31) return true;
  if (a === 192 && b === 168) return true;
  return false;
}

export function validatePluginFetchUrl(
  rawUrl: string,
  grantedPermissions: Iterable<string>
): { ok: true; url: string } | { ok: false; error: string } {
  let parsed: URL;
  try {
    parsed = new URL(rawUrl.trim());
  } catch {
    return { ok: false, error: "invalid URL" };
  }
  if (parsed.protocol !== "https:") {
    return { ok: false, error: "net.fetch only permits https:// URLs" };
  }
  if (parsed.username || parsed.password) {
    return { ok: false, error: "embedded URL credentials are forbidden" };
  }
  const host = parsed.hostname.toLowerCase();
  if (
    !host ||
    host === "localhost" ||
    host.endsWith(".local") ||
    host.endsWith(".internal") ||
    host.startsWith("[") ||
    isBlockedIpv4(host)
  ) {
    return { ok: false, error: "local/private/loopback hosts are blocked (SSRF guard)" };
  }
  const allowedDomains: string[] = [];
  for (const p of grantedPermissions) {
    if (p.startsWith("net.https:")) {
      const d = p.slice("net.https:".length).trim().toLowerCase();
      if (d) allowedDomains.push(d);
    }
  }
  const matched = allowedDomains.some((d) =>
    d.startsWith("*.") ? host === d.slice(2) || host.endsWith(d.slice(1)) : host === d
  );
  if (!matched) {
    return { ok: false, error: `domain '${host}' not declared in net.https:<domain>` };
  }
  return { ok: true, url: parsed.toString() };
}

// ---------- Runtime State Store ----------

const themes = new Map<string, RuntimeThemePack>();
let activeThemeKey: string | null = null;
let appliedThemeTokens: string[] = [];
let activeHostGuardStyle: RuntimeHostGuardStyle | null = null;
let nativeHostGuardLayoutBridge:
  | ((layout: HostGuardLayoutBridgePayload | null) => void | Promise<unknown>)
  | null = null;

function dispatchHostGuardStyleChanged(): void {
  try {
    if (typeof window !== "undefined" && typeof window.dispatchEvent === "function") {
      window.dispatchEvent(new CustomEvent(PLUGIN_HOST_GUARD_STYLE_LOCAL_EVENT));
    }
  } catch {
    // Ignore non-browser environments.
  }
}

function removeLocalStorageKey(key: string): void {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      window.localStorage.removeItem(key);
    }
  } catch {
    // Ignore restricted storage errors.
  }
}

function notifyNativeHostGuardLayout(style: RuntimeHostGuardStyle | null): void {
  const fn = nativeHostGuardLayoutBridge;
  if (!fn) return;
  try {
    const maybe = fn(toHostGuardLayoutPayload(style));
    if (maybe && typeof (maybe as Promise<unknown>).catch === "function") {
      (maybe as Promise<unknown>).catch(() => {
        // Best-effort native window resize sync.
      });
    }
  } catch {
    // Ignore bridge failures.
  }
}

export function attachNativeHostGuardLayoutBridge(
  fn: ((layout: HostGuardLayoutBridgePayload | null) => void | Promise<unknown>) | null
): void {
  nativeHostGuardLayoutBridge = fn;
  if (fn) {
    const persisted = readPersistedHostGuardStyle();
    if (persisted?.size) {
      notifyNativeHostGuardLayout(persisted);
    }
  }
}

export function readPersistedPluginThemeSnapshot(): PersistedPluginThemeSnapshot | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    const raw = window.localStorage.getItem(PLUGIN_ACTIVE_THEME_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Partial<PersistedPluginThemeSnapshot>;
    if (!parsed || typeof parsed.pluginId !== "string" || typeof parsed.id !== "string") {
      return null;
    }
    const tokens =
      parsed.tokens && typeof parsed.tokens === "object" && !Array.isArray(parsed.tokens)
        ? sanitizeThemeTokens(parsed.tokens as Record<string, string>)
        : {};
    const mode =
      parsed.mode === "light" || parsed.mode === "dark" || parsed.mode === "auto"
        ? parsed.mode
        : undefined;
    return { pluginId: parsed.pluginId, id: parsed.id, mode, tokens };
  } catch {
    return null;
  }
}

export function readPersistedHostGuardStyle(): RuntimeHostGuardStyle | null {
  try {
    if (typeof window === "undefined" || !window.localStorage) return null;
    const raw = window.localStorage.getItem(PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    if (!parsed || typeof parsed.pluginId !== "string" || !parsed.pluginId.trim()) {
      return null;
    }
    return sanitizeHostGuardStyle(parsed.pluginId.trim(), parsed);
  } catch {
    return null;
  }
}

let activeCursor: RuntimeCursorSpec | null = null;
const gestures = new Map<string, RuntimeGestureBinding>();
const floatingPanels = new Map<string, RuntimeFloatingPanel>();
const slotDynamicStates = new Map<string, Record<string, PluginSlotDynamicState>>();
let activeDrawer: RuntimePluginSurface | null = null;
let activeModal: RuntimePluginSurface | null = null;
let activeWorkspace: RuntimePluginSurface | null = null;
const streams = new Map<string, RuntimeBinaryStream>();
const notifTimestamps = new Map<string, number[]>();
const eventSubscribers = new Set<(ev: PluginBusEvent) => void>();
const stateSubscribers = new Set<() => void>();
let streamCounter = 1;
let inputInjectEmergencyStopped = false;
let lastInputInjectAtMs = 0;
let inputInjectExpireTimer: ReturnType<typeof setTimeout> | null = null;

type PointerPosListener = (pos: { x: number; y: number } | null) => void;
type LongPressListener = (state: { x: number; y: number; progress: number } | null) => void;
const pointerPosListeners = new Set<PointerPosListener>();
const longPressListeners = new Set<LongPressListener>();
let lastPointerPos: { x: number; y: number } | null = null;
let lastLongPressState: { x: number; y: number; progress: number } | null = null;

export function publishStagePointerPosition(pos: { x: number; y: number } | null): void {
  lastPointerPos = pos;
  for (const fn of pointerPosListeners) fn(pos);
}

export function subscribeStagePointerPosition(fn: PointerPosListener): () => void {
  pointerPosListeners.add(fn);
  if (lastPointerPos) fn(lastPointerPos);
  return () => {
    pointerPosListeners.delete(fn);
  };
}

export function publishStageLongPressProgress(
  state: { x: number; y: number; progress: number } | null
): void {
  lastLongPressState = state;
  for (const fn of longPressListeners) fn(state);
}

export function subscribeStageLongPressProgress(fn: LongPressListener): () => void {
  longPressListeners.add(fn);
  if (lastLongPressState) fn(lastLongPressState);
  return () => {
    longPressListeners.delete(fn);
  };
}

let cachedGestures: RuntimeGestureBinding[] = [];
let cachedPanels: RuntimeFloatingPanel[] = [];
let cachedSlotStates: Record<string, Record<string, PluginSlotDynamicState>> = {};

const DEFAULT_NET_POLICY: RuntimeNetworkPolicy = {
  prefer_lan: true,
  route_mode: "auto",
  relay_fallback_ms: 1500,
  p2p_retry_limit: 3,
};

const DEFAULT_MEDIA_QOS: RuntimeMediaQosPolicy = {
  profile: "auto",
  max_bitrate_kbps: 12000,
  target_fps: 60,
  preferred_codec: "auto",
  data_compression: "balanced",
};

let networkPolicy: RuntimeNetworkPolicy = loadJsonStorage(NETWORK_POLICY_KEY, DEFAULT_NET_POLICY);
let mediaQos: RuntimeMediaQosPolicy = loadJsonStorage(MEDIA_QOS_KEY, DEFAULT_MEDIA_QOS);
let networkPolicyOwner: string | null = null;
let mediaQosOwner: string | null = null;

function loadJsonStorage<T extends object>(key: string, fallback: T): T {
  try {
    if (typeof window === "undefined" || !window.localStorage) return { ...fallback };
    const raw = window.localStorage.getItem(key);
    if (!raw) return { ...fallback };
    const parsed = JSON.parse(raw) as Partial<T>;
    return { ...fallback, ...parsed };
  } catch {
    return { ...fallback };
  }
}

function saveJsonStorage(key: string, value: unknown): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    window.localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Ignore storage quota errors.
  }
}

function rebuildCachesAndNotify(): void {
  cachedGestures = [...gestures.values()];
  cachedPanels = [...floatingPanels.values()];
  const nextSlots: Record<string, Record<string, PluginSlotDynamicState>> = {};
  for (const [pid, map] of slotDynamicStates.entries()) {
    nextSlots[pid] = { ...map };
  }
  cachedSlotStates = nextSlots;
  for (const fn of stateSubscribers) {
    fn();
  }
}

function subscribeState(fn: () => void): () => void {
  stateSubscribers.add(fn);
  return () => {
    stateSubscribers.delete(fn);
  };
}

export function subscribePluginBusEvents(fn: (ev: PluginBusEvent) => void): () => void {
  eventSubscribers.add(fn);
  return () => {
    eventSubscribers.delete(fn);
  };
}

export function emitPluginBusEvent(ev: PluginBusEvent): void {
  for (const fn of eventSubscribers) {
    try {
      fn(ev);
    } catch {
      // Keep event fanout isolated.
    }
  }
}

// ---------- Themes ----------

export function listPluginThemes(): RuntimeThemePack[] {
  return [...themes.values()];
}

export function registerPluginTheme(
  pluginId: string,
  def: {
    id: string;
    name: string;
    mode?: "light" | "dark" | "auto";
    tokens: Record<string, string>;
    hostGuard?: Record<string, unknown>;
  }
): RuntimeThemePack {
  const safeTokens = sanitizeThemeTokens(def.tokens ?? {});
  let safeGuard: Omit<RuntimeHostGuardStyle, "pluginId"> | undefined;
  if (def.hostGuard && typeof def.hostGuard === "object" && !Array.isArray(def.hostGuard)) {
    const cleaned = sanitizeHostGuardStyle(pluginId, def.hostGuard);
    const { pluginId: _drop, ...rest } = cleaned;
    if (Object.keys(rest).length > 0) {
      safeGuard = rest;
    }
  }
  const pack: RuntimeThemePack = {
    pluginId,
    id: def.id.trim(),
    name: def.name.trim() || def.id.trim(),
    mode: def.mode ?? "auto",
    tokens: safeTokens,
    ...(safeGuard ? { hostGuard: safeGuard } : {}),
  };
  themes.set(`${pluginId}:${pack.id}`, pack);
  return pack;
}

function clearAppliedThemeDom(): void {
  if (typeof document !== "undefined" && document.documentElement) {
    for (const token of appliedThemeTokens) {
      document.documentElement.style.removeProperty(token);
    }
  }
  appliedThemeTokens = [];
}

export function applyPluginTheme(pluginId: string, themeId: string): boolean {
  const key = `${pluginId}:${themeId.trim()}`;
  const pack = themes.get(key);
  if (!pack) return false;
  clearAppliedThemeDom();
  if (typeof document !== "undefined" && document.documentElement) {
    for (const [token, value] of Object.entries(pack.tokens)) {
      document.documentElement.style.setProperty(token, value);
      appliedThemeTokens.push(token);
    }
  }
  activeThemeKey = key;
  saveJsonStorage(PLUGIN_ACTIVE_THEME_STORAGE_KEY, {
    pluginId: pack.pluginId,
    id: pack.id,
    mode: pack.mode,
    tokens: pack.tokens,
  });
  if (pack.hostGuard) {
    activeHostGuardStyle = sanitizeHostGuardStyle(
      pluginId,
      pack.hostGuard as Record<string, unknown>
    );
    saveJsonStorage(PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY, activeHostGuardStyle);
    notifyNativeHostGuardLayout(activeHostGuardStyle);
  } else {
    activeHostGuardStyle = null;
    removeLocalStorageKey(PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY);
    notifyNativeHostGuardLayout(null);
  }
  dispatchHostGuardStyleChanged();
  rebuildCachesAndNotify();
  return true;
}

export function resetPluginTheme(pluginId?: string): void {
  if (pluginId && activeThemeKey && !activeThemeKey.startsWith(`${pluginId}:`)) {
    return;
  }
  clearAppliedThemeDom();
  activeThemeKey = null;
  removeLocalStorageKey(PLUGIN_ACTIVE_THEME_STORAGE_KEY);
  if (!pluginId || activeHostGuardStyle?.pluginId === pluginId) {
    activeHostGuardStyle = null;
    removeLocalStorageKey(PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY);
    notifyNativeHostGuardLayout(null);
  }
  dispatchHostGuardStyleChanged();
  rebuildCachesAndNotify();
}

export function getPluginHostGuardStyle(): RuntimeHostGuardStyle | null {
  return activeHostGuardStyle ?? readPersistedHostGuardStyle();
}

export function setPluginHostGuardStyle(
  pluginId: string,
  raw: Record<string, unknown>
): RuntimeHostGuardStyle {
  const safe = sanitizeHostGuardStyle(pluginId, raw);
  activeHostGuardStyle = safe;
  saveJsonStorage(PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY, safe);
  notifyNativeHostGuardLayout(safe);
  dispatchHostGuardStyleChanged();
  rebuildCachesAndNotify();
  return safe;
}

export function resetPluginHostGuardStyle(pluginId?: string): void {
  if (pluginId && activeHostGuardStyle && activeHostGuardStyle.pluginId !== pluginId) {
    return;
  }
  activeHostGuardStyle = null;
  removeLocalStorageKey(PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY);
  notifyNativeHostGuardLayout(null);
  dispatchHostGuardStyleChanged();
  rebuildCachesAndNotify();
}

export function getActivePluginThemeKey(): string | null {
  return activeThemeKey;
}

// ---------- Stage Cursor ----------

export function setPluginStageCursor(
  pluginId: string,
  spec: {
    style: "default" | "crosshair" | "spotlight" | "ring" | "custom_svg";
    color?: string;
    sizePx?: number;
    hotspotX?: number;
    hotspotY?: number;
    svgDataUri?: string;
    hideNativeCursor?: boolean;
  }
): RuntimeCursorSpec {
  const safeSvg =
    spec.style === "custom_svg" ? sanitizeSvgDataUri(spec.svgDataUri) : undefined;
  const effectiveStyle =
    spec.style === "custom_svg" && !safeSvg ? "ring" : spec.style;
  activeCursor =
    effectiveStyle === "default"
      ? null
      : {
          pluginId,
          style: effectiveStyle,
          color: spec.color && isSafeCssValue(spec.color) ? spec.color : "#3b82f6",
          sizePx: clamp(spec.sizePx ?? 28, 12, 96),
          hotspotX: clamp(spec.hotspotX ?? 0, -48, 48),
          hotspotY: clamp(spec.hotspotY ?? 0, -48, 48),
          svgDataUri: safeSvg,
          hideNativeCursor: Boolean(spec.hideNativeCursor),
        };
  rebuildCachesAndNotify();
  return (
    activeCursor ?? {
      pluginId,
      style: "default",
      sizePx: 28,
      hotspotX: 0,
      hotspotY: 0,
      hideNativeCursor: false,
    }
  );
}

export function resetPluginStageCursor(pluginId?: string): void {
  if (pluginId && activeCursor && activeCursor.pluginId !== pluginId) return;
  activeCursor = null;
  rebuildCachesAndNotify();
}

export function usePluginStageCursor(): RuntimeCursorSpec | null {
  return useSyncExternalStore(
    subscribeState,
    () => activeCursor,
    () => null
  );
}

// ---------- Gestures & Long-Press ----------

export function registerPluginGesture(
  pluginId: string,
  binding: {
    id: string;
    trigger: RuntimeGestureTrigger;
    button?: "left" | "right" | "middle";
    holdMs?: number;
    moveTolerancePx?: number;
    action: RuntimeGestureAction;
    keyCombo?: string;
  }
): RuntimeGestureBinding {
  const clean: RuntimeGestureBinding = {
    pluginId,
    id: binding.id.trim(),
    trigger: binding.trigger,
    button: binding.button ?? "left",
    holdMs: clamp(binding.holdMs ?? 500, 250, 3000),
    moveTolerancePx: clamp(binding.moveTolerancePx ?? 10, 2, 48),
    action: binding.action,
    keyCombo: binding.keyCombo?.trim() || undefined,
  };
  gestures.set(`${pluginId}:${clean.id}`, clean);
  rebuildCachesAndNotify();
  return clean;
}

export function unregisterPluginGesture(pluginId: string, id: string): void {
  gestures.delete(`${pluginId}:${id.trim()}`);
  rebuildCachesAndNotify();
}

export function listPluginGestures(pluginId?: string): RuntimeGestureBinding[] {
  if (!pluginId) return cachedGestures;
  return cachedGestures.filter((g) => g.pluginId === pluginId);
}

export function usePluginGestureBindings(): RuntimeGestureBinding[] {
  return useSyncExternalStore(
    subscribeState,
    () => cachedGestures,
    () => []
  );
}

// ---------- Input Injection Safety Latch ----------

export function markPluginInputInjected(): boolean {
  if (inputInjectEmergencyStopped) return false;
  lastInputInjectAtMs = Date.now();
  if (inputInjectExpireTimer !== null) {
    clearTimeout(inputInjectExpireTimer);
  }
  inputInjectExpireTimer = setTimeout(() => {
    inputInjectExpireTimer = null;
    if (Date.now() - lastInputInjectAtMs >= 5000) {
      rebuildCachesAndNotify();
    }
  }, 5050);
  rebuildCachesAndNotify();
  return true;
}

export function triggerPluginInputEmergencyStop(): void {
  inputInjectEmergencyStopped = true;
  lastInputInjectAtMs = 0;
  if (inputInjectExpireTimer !== null) {
    clearTimeout(inputInjectExpireTimer);
    inputInjectExpireTimer = null;
  }
  rebuildCachesAndNotify();
}

export function clearPluginInputEmergencyStop(): void {
  inputInjectEmergencyStopped = false;
  rebuildCachesAndNotify();
}

export function usePluginInputInjectActive(): boolean {
  return useSyncExternalStore(
    subscribeState,
    () => !inputInjectEmergencyStopped && Date.now() - lastInputInjectAtMs < 5000,
    () => false
  );
}

// ---------- Floating Panels ----------

export function openPluginFloatingPanel(panel: {
  pluginId: string;
  title?: string;
  entryPath?: string;
  permissions?: string[];
  x?: number;
  y?: number;
  width?: number;
  height?: number;
  minimized?: boolean;
}): RuntimeFloatingPanel {
  const existing = floatingPanels.get(panel.pluginId);
  const next: RuntimeFloatingPanel = {
    pluginId: panel.pluginId,
    title: panel.title?.trim() || existing?.title || panel.pluginId,
    entryPath: panel.entryPath?.trim() || existing?.entryPath || "ui/index.html",
    permissions: panel.permissions ?? existing?.permissions ?? [],
    x: panel.x ?? existing?.x ?? 24,
    y: panel.y ?? existing?.y ?? 72,
    width: clamp(panel.width ?? existing?.width ?? 360, 260, 720),
    height: clamp(panel.height ?? existing?.height ?? 440, 240, 720),
    minimized: panel.minimized ?? false,
  };
  floatingPanels.set(panel.pluginId, next);
  rebuildCachesAndNotify();
  return next;
}

export function updatePluginFloatingBounds(
  pluginId: string,
  bounds: { x?: number; y?: number; width?: number; height?: number }
): void {
  const cur = floatingPanels.get(pluginId);
  if (!cur) return;
  floatingPanels.set(pluginId, {
    ...cur,
    x: bounds.x !== undefined ? clamp(bounds.x, 0, 4000) : cur.x,
    y: bounds.y !== undefined ? clamp(bounds.y, 0, 4000) : cur.y,
    width: bounds.width !== undefined ? clamp(bounds.width, 260, 720) : cur.width,
    height: bounds.height !== undefined ? clamp(bounds.height, 240, 720) : cur.height,
  });
  rebuildCachesAndNotify();
}

export function toggleMinimizePluginFloatingPanel(pluginId: string): void {
  const cur = floatingPanels.get(pluginId);
  if (!cur) return;
  floatingPanels.set(pluginId, { ...cur, minimized: !cur.minimized });
  rebuildCachesAndNotify();
}

export function closePluginFloatingPanel(pluginId: string): void {
  if (floatingPanels.delete(pluginId)) {
    rebuildCachesAndNotify();
  }
}

export function usePluginFloatingPanels(): RuntimeFloatingPanel[] {
  return useSyncExternalStore(
    subscribeState,
    () => cachedPanels,
    () => []
  );
}

// ---------- ABI v1.3 Dynamic Slot State & Host Surfaces ----------

export function setPluginSlotState(
  pluginId: string,
  slotId: string,
  patch: PluginSlotDynamicState
): void {
  const cur = slotDynamicStates.get(pluginId) ?? {};
  const prev = cur[slotId] ?? {};
  const next: PluginSlotDynamicState = { ...prev };
  if (patch.label !== undefined) next.label = patch.label;
  if (patch.tooltip !== undefined) next.tooltip = patch.tooltip;
  if (patch.badge !== undefined) next.badge = patch.badge;
  if (patch.active !== undefined) next.active = Boolean(patch.active);
  if (patch.disabled !== undefined) next.disabled = Boolean(patch.disabled);
  slotDynamicStates.set(pluginId, { ...cur, [slotId]: next });
  rebuildCachesAndNotify();
}

export function getPluginSlotState(
  pluginId: string,
  slotId: string
): PluginSlotDynamicState | null {
  return slotDynamicStates.get(pluginId)?.[slotId] ?? null;
}

export function usePluginSlotStates(): Record<string, Record<string, PluginSlotDynamicState>> {
  return useSyncExternalStore(
    subscribeState,
    () => cachedSlotStates,
    () => ({})
  );
}

export function openPluginDrawer(surface: RuntimePluginSurface): void {
  activeDrawer = {
    ...surface,
    width: surface.width !== undefined ? clamp(surface.width, 280, 520) : 360,
  };
  rebuildCachesAndNotify();
}

export function closePluginDrawer(): void {
  if (activeDrawer) {
    activeDrawer = null;
    rebuildCachesAndNotify();
  }
}

export function useActivePluginDrawer(): RuntimePluginSurface | null {
  return useSyncExternalStore(
    subscribeState,
    () => activeDrawer,
    () => null
  );
}

export function openPluginModal(surface: RuntimePluginSurface): void {
  activeModal = { ...surface };
  rebuildCachesAndNotify();
}

export function closePluginModal(): void {
  if (activeModal) {
    activeModal = null;
    rebuildCachesAndNotify();
  }
}

export function useActivePluginModal(): RuntimePluginSurface | null {
  return useSyncExternalStore(
    subscribeState,
    () => activeModal,
    () => null
  );
}

export function openPluginWorkspace(surface: RuntimePluginSurface): void {
  activeWorkspace = { ...surface };
  rebuildCachesAndNotify();
}

export function closePluginWorkspace(): void {
  if (activeWorkspace) {
    activeWorkspace = null;
    rebuildCachesAndNotify();
  }
}

export function useActivePluginWorkspace(): RuntimePluginSurface | null {
  return useSyncExternalStore(
    subscribeState,
    () => activeWorkspace,
    () => null
  );
}

export function dispatchPluginSlotAction(params: {
  pluginId: string;
  slot: PluginSlotManifestEntry;
  title: string;
  permissions: string[];
  deviceId?: string | null;
  hostId?: string | null;
  hostOs?: string | null;
}): void {
  const { pluginId, slot, title, permissions, deviceId, hostId, hostOs } = params;
  const action =
    slot.ui?.action ??
    (slot.id === "floating.panel"
      ? "open_floating"
      : slot.id === "stage.sidebar"
      ? "open_drawer"
      : slot.id === "nav.workspace"
      ? "open_workspace"
      : "open_modal");
  const entryPath = slot.entry?.trim() || "ui/index.html";
  if (action === "open_floating") {
    openPluginFloatingPanel({
      pluginId,
      title,
      entryPath,
      permissions,
      width: slot.ui?.floating?.width,
      height: slot.ui?.floating?.height,
    });
    return;
  }
  if (action === "open_drawer") {
    openPluginDrawer({
      pluginId,
      title,
      entryPath,
      permissions,
      width: slot.ui?.drawer?.width,
    });
    return;
  }
  if (action === "open_workspace") {
    openPluginWorkspace({ pluginId, title, entryPath, permissions });
    return;
  }
  if (action === "toggle") {
    const prev = getPluginSlotState(pluginId, slot.id);
    const nextActive = !prev?.active;
    setPluginSlotState(pluginId, slot.id, { active: nextActive });
    emitPluginBusEvent({
      name: "slot.clicked",
      targetPluginId: pluginId,
      params: {
        slotId: slot.id,
        active: nextActive,
        deviceId: deviceId ?? null,
        hostId: hostId ?? null,
        hostOs: hostOs ?? null,
      },
    });
    return;
  }
  if (action === "command") {
    emitPluginBusEvent({
      name: "slot.clicked",
      targetPluginId: pluginId,
      params: {
        slotId: slot.id,
        deviceId: deviceId ?? null,
        hostId: hostId ?? null,
        hostOs: hostOs ?? null,
      },
    });
    return;
  }
  openPluginModal({ pluginId, title, entryPath, permissions });
}

export function collectHostDesignTokens(themeOverride?: string): {
  theme: string;
  dir: "ltr" | "rtl";
  tokens: Record<string, string>;
} {
  const domIsDark =
    typeof document !== "undefined" &&
    (document.documentElement.getAttribute("data-theme") === "dark" ||
      document.documentElement.classList.contains("dark"));
  const isDark =
    themeOverride === "dark"
      ? true
      : themeOverride === "light"
        ? false
        : domIsDark;
  const resolvedTheme = isDark ? "dark" : "light";
  const fallback = isDark
    ? {
        "--kuku-bg": "#0f172a",
        "--kuku-surface": "#1e293b",
        "--kuku-fg": "#f8fafc",
        "--kuku-muted": "#94a3b8",
        "--kuku-border": "#334155",
        "--kuku-primary": "#3b82f6",
        "--kuku-primary-fg": "#ffffff",
        "--kuku-danger": "#ef4444",
        "--kuku-radius": "8px",
        "--kuku-font": "system-ui, sans-serif",
      }
    : {
        "--kuku-bg": "#f8fafc",
        "--kuku-surface": "#ffffff",
        "--kuku-fg": "#0f172a",
        "--kuku-muted": "#64748b",
        "--kuku-border": "#e2e8f0",
        "--kuku-primary": "#2563eb",
        "--kuku-primary-fg": "#ffffff",
        "--kuku-danger": "#dc2626",
        "--kuku-radius": "8px",
        "--kuku-font": "system-ui, sans-serif",
      };
  if (
    typeof window === "undefined" ||
    typeof document === "undefined" ||
    (themeOverride && (domIsDark ? "dark" : "light") !== resolvedTheme)
  ) {
    return {
      theme: resolvedTheme,
      dir: typeof document !== "undefined" && document.documentElement.dir === "rtl" ? "rtl" : "ltr",
      tokens: fallback,
    };
  }
  const cs = window.getComputedStyle(document.documentElement);
  const pick = (name: string, fb: string) => {
    const val = cs.getPropertyValue(name).trim();
    return val || fb;
  };
  return {
    theme: resolvedTheme,
    dir: document.documentElement.dir === "rtl" ? "rtl" : "ltr",
    tokens: {
      "--kuku-bg": pick("--background", fallback["--kuku-bg"]),
      "--kuku-surface": pick("--card", fallback["--kuku-surface"]),
      "--kuku-fg": pick("--foreground", fallback["--kuku-fg"]),
      "--kuku-muted": pick("--muted-foreground", fallback["--kuku-muted"]),
      "--kuku-border": pick("--border", fallback["--kuku-border"]),
      "--kuku-primary": pick("--primary", fallback["--kuku-primary"]),
      "--kuku-primary-fg": pick("--primary-foreground", fallback["--kuku-primary-fg"]),
      "--kuku-danger": pick("--destructive", fallback["--kuku-danger"]),
      "--kuku-radius": pick("--radius", fallback["--kuku-radius"]),
      "--kuku-font": pick("--font-sans", fallback["--kuku-font"]),
    },
  };
}

// ---------- Network & Media QoS Policies ----------

export function getPluginNetworkPolicy(): RuntimeNetworkPolicy {
  return { ...networkPolicy };
}

export function setPluginNetworkPolicy(
  patch: Partial<RuntimeNetworkPolicy>,
  pluginId?: string
): RuntimeNetworkPolicy {
  const mode =
    patch.route_mode === "auto" ||
    patch.route_mode === "p2p_first" ||
    patch.route_mode === "relay_only"
      ? patch.route_mode
      : networkPolicy.route_mode;
  networkPolicy = {
    prefer_lan:
      typeof patch.prefer_lan === "boolean" ? patch.prefer_lan : networkPolicy.prefer_lan,
    route_mode: mode,
    relay_fallback_ms:
      patch.relay_fallback_ms !== undefined
        ? clamp(patch.relay_fallback_ms, 400, 10000)
        : networkPolicy.relay_fallback_ms,
    p2p_retry_limit:
      patch.p2p_retry_limit !== undefined
        ? Math.round(clamp(patch.p2p_retry_limit, 1, 10))
        : networkPolicy.p2p_retry_limit,
  };
  if (pluginId) networkPolicyOwner = pluginId;
  saveJsonStorage(NETWORK_POLICY_KEY, networkPolicy);
  rebuildCachesAndNotify();
  return { ...networkPolicy };
}

export function getPluginMediaQosPolicy(): RuntimeMediaQosPolicy {
  return { ...mediaQos };
}

export function setPluginMediaQosPolicy(
  patch: Partial<RuntimeMediaQosPolicy>,
  pluginId?: string
): RuntimeMediaQosPolicy {
  const profile =
    patch.profile === "auto" ||
    patch.profile === "quality" ||
    patch.profile === "balanced" ||
    patch.profile === "smooth" ||
    patch.profile === "data_saver"
      ? patch.profile
      : mediaQos.profile;
  const codec =
    patch.preferred_codec === "auto" ||
    patch.preferred_codec === "h264" ||
    patch.preferred_codec === "hevc" ||
    patch.preferred_codec === "av1" ||
    patch.preferred_codec === "vp9"
      ? patch.preferred_codec
      : mediaQos.preferred_codec;
  const comp =
    patch.data_compression === "none" ||
    patch.data_compression === "balanced" ||
    patch.data_compression === "aggressive"
      ? patch.data_compression
      : mediaQos.data_compression;

  mediaQos = {
    profile,
    max_bitrate_kbps:
      patch.max_bitrate_kbps !== undefined
        ? Math.round(clamp(patch.max_bitrate_kbps, 300, 60000))
        : mediaQos.max_bitrate_kbps,
    target_fps:
      patch.target_fps !== undefined
        ? Math.round(clamp(patch.target_fps, 15, 144))
        : mediaQos.target_fps,
    preferred_codec: codec,
    data_compression: comp,
  };
  if (pluginId) mediaQosOwner = pluginId;
  saveJsonStorage(MEDIA_QOS_KEY, mediaQos);
  rebuildCachesAndNotify();
  return { ...mediaQos };
}

// ---------- Notifications Rate Limiter ----------

export function canDeliverPluginNotification(pluginId: string, nowMs = Date.now()): boolean {
  const prev = (notifTimestamps.get(pluginId) ?? []).filter((ts) => nowMs - ts < NOTIF_WINDOW_MS);
  if (prev.length >= MAX_NOTIF_PER_WINDOW) {
    notifTimestamps.set(pluginId, prev);
    return false;
  }
  prev.push(nowMs);
  notifTimestamps.set(pluginId, prev);
  return true;
}

// ---------- Binary Streams ----------

export function openPluginBinaryStream(
  pluginId: string,
  tag: string,
  compression: "none" | "gzip" | "deflate" = "none"
): RuntimeBinaryStream {
  const activeCount = [...streams.values()].filter((s) => s.pluginId === pluginId).length;
  if (activeCount >= MAX_STREAMS_PER_PLUGIN) {
    throw new Error(`stream limit reached (max ${MAX_STREAMS_PER_PLUGIN} per plugin)`);
  }
  const cleanTag = tag.replace(/[^a-zA-Z0-9_-]/g, "").slice(0, 24) || "data";
  const streamId = `${pluginId}__plg_${cleanTag}_${streamCounter++}`;
  const stream: RuntimeBinaryStream = {
    streamId,
    pluginId,
    tag: cleanTag,
    compression,
    bytesWritten: 0,
    openedAtMs: Date.now(),
  };
  streams.set(streamId, stream);
  return stream;
}

export function decodePluginBinaryBytes(data: string | Uint8Array | ArrayBuffer): Uint8Array {
  if (data instanceof Uint8Array) return data;
  if (data instanceof ArrayBuffer) return new Uint8Array(data);
  if (typeof data === "string" && data.length > 0) {
    if (typeof atob === "function") {
      const bin = atob(data);
      const out = new Uint8Array(bin.length);
      for (let i = 0; i < bin.length; i += 1) out[i] = bin.charCodeAt(i);
      return out;
    }
    const Buf = (globalThis as { Buffer?: { from(s: string, enc: string): Uint8Array } }).Buffer;
    if (Buf) return new Uint8Array(Buf.from(data, "base64"));
  }
  return new Uint8Array(0);
}

export function encodePluginBinaryBase64(data: string | Uint8Array | ArrayBuffer): string {
  if (typeof data === "string") return data;
  const bytes = data instanceof Uint8Array ? data : new Uint8Array(data);
  if (bytes.byteLength === 0) return "";
  if (typeof btoa === "function") {
    let bin = "";
    for (let i = 0; i < bytes.byteLength; i += 0x8000) {
      bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
    }
    return btoa(bin);
  }
  const Buf = (
    globalThis as { Buffer?: { from(u: Uint8Array): { toString(enc: string): string } } }
  ).Buffer;
  return Buf ? Buf.from(bytes).toString("base64") : "";
}

async function pipeThroughWebStream(
  bytes: Uint8Array,
  transform: TransformStream<Uint8Array, Uint8Array>
): Promise<Uint8Array> {
  const writer = transform.writable.getWriter();
  const writePromise = writer.write(bytes).then(() => writer.close());
  const reader = transform.readable.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (value && value.byteLength > 0) {
      chunks.push(value);
      total += value.byteLength;
    }
  }
  await writePromise;
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.byteLength;
  }
  return out;
}

export async function compressPluginBinary(
  input: Uint8Array,
  compression: "none" | "gzip" | "deflate"
): Promise<Uint8Array> {
  if (compression === "none" || input.byteLength === 0) return input;
  if (typeof CompressionStream === "undefined") return input;
  const cs = new CompressionStream(compression) as unknown as TransformStream<Uint8Array, Uint8Array>;
  return pipeThroughWebStream(input, cs);
}

export async function decompressPluginBinary(
  input: Uint8Array,
  compression: "none" | "gzip" | "deflate"
): Promise<Uint8Array> {
  if (compression === "none" || input.byteLength === 0) return input;
  if (typeof DecompressionStream === "undefined") return input;
  const ds = new DecompressionStream(compression) as unknown as TransformStream<Uint8Array, Uint8Array>;
  return pipeThroughWebStream(input, ds);
}

export function writePluginBinaryStream(
  pluginId: string,
  streamId: string,
  data: string | Uint8Array | ArrayBuffer
): { ok: true; bytes: number } {
  const stream = streams.get(streamId);
  if (!stream || stream.pluginId !== pluginId) {
    throw new Error("stream not found or not owned by plugin");
  }
  const estimatedBytes =
    typeof data === "string"
      ? Math.floor((data.length * 3) / 4)
      : data.byteLength;
  if (estimatedBytes > MAX_STREAM_WRITE_BYTES) {
    throw new Error(`stream write exceeds ${MAX_STREAM_WRITE_BYTES} bytes`);
  }
  stream.bytesWritten += estimatedBytes;
  return { ok: true, bytes: estimatedBytes };
}

export function closePluginBinaryStream(pluginId: string, streamId: string): void {
  const stream = streams.get(streamId);
  if (stream && stream.pluginId === pluginId) {
    streams.delete(streamId);
  }
}

// ---------- Lifecycle Cleanup ----------

const SAFE_DOCK_ID_RE = /^[a-zA-Z0-9._-]{1,48}$/;

function sanitizeDockIdList(raw: unknown): string[] {
  if (!Array.isArray(raw)) return [];
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of raw) {
    if (typeof item !== "string") continue;
    const clean = item.trim();
    if (!SAFE_DOCK_ID_RE.test(clean) || seen.has(clean)) continue;
    seen.add(clean);
    out.push(clean);
    if (out.length >= 40) break;
  }
  return out;
}

function sanitizeInputPolicy(
  base: RuntimeInputPolicy,
  patch: Partial<RuntimeInputPolicy>
): RuntimeInputPolicy {
  return {
    enableLeftClick:
      typeof patch.enableLeftClick === "boolean" ? patch.enableLeftClick : base.enableLeftClick,
    enableRightClick:
      typeof patch.enableRightClick === "boolean" ? patch.enableRightClick : base.enableRightClick,
    enableWheel:
      typeof patch.enableWheel === "boolean" ? patch.enableWheel : base.enableWheel,
    rightLongPressMs:
      typeof patch.rightLongPressMs === "number" && Number.isFinite(patch.rightLongPressMs)
        ? Math.round(clamp(patch.rightLongPressMs, 200, 3000))
        : base.rightLongPressMs,
    disableBuiltinLongPress:
      typeof patch.disableBuiltinLongPress === "boolean"
        ? patch.disableBuiltinLongPress
        : base.disableBuiltinLongPress,
    persistScope:
      patch.persistScope === "host" || patch.persistScope === "global"
        ? patch.persistScope
        : base.persistScope,
  };
}

function sanitizeHudPolicy(
  base: RuntimeHudPolicy,
  patch: Partial<RuntimeHudPolicy>
): RuntimeHudPolicy {
  return {
    showImeHint: typeof patch.showImeHint === "boolean" ? patch.showImeHint : base.showImeHint,
    showImeShortcutBar:
      typeof patch.showImeShortcutBar === "boolean"
        ? patch.showImeShortcutBar
        : base.showImeShortcutBar,
    decoupleSystemIme:
      typeof patch.decoupleSystemIme === "boolean"
        ? patch.decoupleSystemIme
        : base.decoupleSystemIme,
    keepSideDockOnIme:
      typeof patch.keepSideDockOnIme === "boolean"
        ? patch.keepSideDockOnIme
        : base.keepSideDockOnIme,
    topBarLeftAction:
      patch.topBarLeftAction === "collapse" || patch.topBarLeftAction === "disconnect"
        ? patch.topBarLeftAction
        : base.topBarLeftAction,
  };
}

function sanitizeHudDockLayout(
  base: RuntimeHudDockLayout,
  patch: Partial<RuntimeHudDockLayout>
): RuntimeHudDockLayout {
  return {
    edge:
      patch.edge === "left" ||
      patch.edge === "right" ||
      patch.edge === "top" ||
      patch.edge === "bottom"
        ? patch.edge
        : base.edge,
    order: patch.order !== undefined ? sanitizeDockIdList(patch.order) : [...base.order],
    hiddenIds:
      patch.hiddenIds !== undefined ? sanitizeDockIdList(patch.hiddenIds) : [...base.hiddenIds],
  };
}

let globalInputPolicy: RuntimeInputPolicy = sanitizeInputPolicy(
  DEFAULT_INPUT_POLICY,
  loadJsonStorage(INPUT_POLICY_KEY, DEFAULT_INPUT_POLICY)
);
const hostInputPolicies = new Map<string, RuntimeInputPolicy>();
let globalInputPolicyOwner: string | null = null;
const hostInputPolicyOwners = new Map<string, string>();

let hudPolicy: RuntimeHudPolicy = sanitizeHudPolicy(
  DEFAULT_HUD_POLICY,
  loadJsonStorage(HUD_POLICY_KEY, DEFAULT_HUD_POLICY)
);
let hudPolicyOwner: string | null = null;

let hudDockLayout: RuntimeHudDockLayout = sanitizeHudDockLayout(
  DEFAULT_HUD_DOCK_LAYOUT,
  loadJsonStorage(HUD_DOCK_KEY, DEFAULT_HUD_DOCK_LAYOUT)
);
let hudDockLayoutOwner: string | null = null;

let lastEmittedCursorShape: RuntimeCursorShapeKind | null = null;
let lastEmittedImeKey = "";
let lastEmittedViewportKey = "";
let lastEmittedViewportAtMs = 0;

export function getPluginInputPolicy(hostId?: string | null): RuntimeInputPolicy {
  const hid = hostId?.trim();
  if (hid) {
    let cached = hostInputPolicies.get(hid);
    if (!cached) {
      const stored = loadJsonStorage<Partial<RuntimeInputPolicy>>(
        `${INPUT_POLICY_KEY}:${hid}`,
        {}
      );
      if (Object.keys(stored).length > 0) {
        cached = sanitizeInputPolicy(globalInputPolicy, stored);
        hostInputPolicies.set(hid, cached);
        return { ...cached };
      }
    } else {
      return { ...cached };
    }
  }
  return { ...globalInputPolicy };
}

export function setPluginInputPolicy(
  patch: Partial<RuntimeInputPolicy>,
  hostId?: string | null,
  pluginId?: string
): RuntimeInputPolicy {
  const scope = patch.persistScope ?? globalInputPolicy.persistScope;
  const hid = hostId?.trim();
  if (scope === "host" && hid) {
    const base = getPluginInputPolicy(hid);
    const next = sanitizeInputPolicy(base, { ...patch, persistScope: "host" });
    hostInputPolicies.set(hid, next);
    if (pluginId) hostInputPolicyOwners.set(hid, pluginId);
    saveJsonStorage(`${INPUT_POLICY_KEY}:${hid}`, next);
    rebuildCachesAndNotify();
    return { ...next };
  }
  globalInputPolicy = sanitizeInputPolicy(globalInputPolicy, { ...patch, persistScope: "global" });
  if (pluginId) globalInputPolicyOwner = pluginId;
  saveJsonStorage(INPUT_POLICY_KEY, globalInputPolicy);
  rebuildCachesAndNotify();
  return { ...globalInputPolicy };
}

export function resetPluginInputPolicy(hostId?: string | null): RuntimeInputPolicy {
  const hid = hostId?.trim();
  if (hid) {
    hostInputPolicies.delete(hid);
    hostInputPolicyOwners.delete(hid);
    removeLocalStorageKey(`${INPUT_POLICY_KEY}:${hid}`);
  } else {
    globalInputPolicy = { ...DEFAULT_INPUT_POLICY };
    globalInputPolicyOwner = null;
    hostInputPolicies.clear();
    hostInputPolicyOwners.clear();
    removeLocalStorageKey(INPUT_POLICY_KEY);
  }
  rebuildCachesAndNotify();
  return getPluginInputPolicy(hostId);
}

export function usePluginInputPolicy(hostId?: string | null): RuntimeInputPolicy {
  const hid = hostId?.trim() || "";
  return useSyncExternalStore(
    subscribeState,
    () => (hid && hostInputPolicies.get(hid)) || globalInputPolicy,
    () => DEFAULT_INPUT_POLICY
  );
}

export function getPluginHudPolicy(): RuntimeHudPolicy {
  return { ...hudPolicy };
}

export function setPluginHudPolicy(
  patch: Partial<RuntimeHudPolicy>,
  pluginId?: string
): RuntimeHudPolicy {
  hudPolicy = sanitizeHudPolicy(hudPolicy, patch);
  if (pluginId) hudPolicyOwner = pluginId;
  saveJsonStorage(HUD_POLICY_KEY, hudPolicy);
  rebuildCachesAndNotify();
  return { ...hudPolicy };
}

export function resetPluginHudPolicy(): RuntimeHudPolicy {
  hudPolicy = { ...DEFAULT_HUD_POLICY };
  hudPolicyOwner = null;
  removeLocalStorageKey(HUD_POLICY_KEY);
  rebuildCachesAndNotify();
  return { ...hudPolicy };
}

export function usePluginHudPolicy(): RuntimeHudPolicy {
  return useSyncExternalStore(
    subscribeState,
    () => hudPolicy,
    () => DEFAULT_HUD_POLICY
  );
}

export function getPluginHudDockLayout(): RuntimeHudDockLayout {
  return {
    edge: hudDockLayout.edge,
    order: [...hudDockLayout.order],
    hiddenIds: [...hudDockLayout.hiddenIds],
  };
}

export function setPluginHudDockLayout(
  patch: Partial<RuntimeHudDockLayout>,
  pluginId?: string
): RuntimeHudDockLayout {
  hudDockLayout = sanitizeHudDockLayout(hudDockLayout, patch);
  if (pluginId) hudDockLayoutOwner = pluginId;
  saveJsonStorage(HUD_DOCK_KEY, hudDockLayout);
  rebuildCachesAndNotify();
  return getPluginHudDockLayout();
}

export function resetPluginHudDockLayout(): RuntimeHudDockLayout {
  hudDockLayout = { edge: "right", order: [], hiddenIds: [] };
  hudDockLayoutOwner = null;
  removeLocalStorageKey(HUD_DOCK_KEY);
  rebuildCachesAndNotify();
  return getPluginHudDockLayout();
}

export function usePluginHudDockLayout(): RuntimeHudDockLayout {
  return useSyncExternalStore(
    subscribeState,
    () => hudDockLayout,
    () => DEFAULT_HUD_DOCK_LAYOUT
  );
}

export function normalizeCursorCssToShape(css: string): RuntimeCursorShapeKind {
  const c = (css || "").trim().toLowerCase();
  if (!c || c === "default" || c === "auto") return "default";
  if (c === "none") return "hidden";
  if (c === "text" || c === "vertical-text") return "ibeam";
  if (c === "pointer") return "pointer";
  if (c.includes("resize")) return "resize";
  if (c === "crosshair") return "crosshair";
  if (c === "move" || c === "grab" || c === "grabbing" || c === "all-scroll") return "move";
  if (c === "wait" || c === "progress") return "wait";
  if (c === "not-allowed" || c === "no-drop") return "not_allowed";
  return "default";
}

export function emitStageCursorShapeChanged(css: string): RuntimeCursorShapeKind {
  const shape = normalizeCursorCssToShape(css);
  if (eventSubscribers.size === 0) return shape;
  if (shape === lastEmittedCursorShape) return shape;
  lastEmittedCursorShape = shape;
  emitPluginBusEvent({
    name: "stage.cursorShapeChanged",
    params: { shape, css },
  });
  return shape;
}

export function emitStageViewportChanged(state: RuntimeViewportState): void {
  if (eventSubscribers.size === 0) return;
  const key = `${state.scale.toFixed(3)}:${state.panX.toFixed(3)}:${state.panY.toFixed(3)}:${state.fitMode}`;
  if (key === lastEmittedViewportKey) return;
  const now = Date.now();
  if (now - lastEmittedViewportAtMs < 50) return;
  lastEmittedViewportKey = key;
  lastEmittedViewportAtMs = now;
  emitPluginBusEvent({
    name: "stage.viewportChanged",
    params: {
      scale: Number(state.scale.toFixed(4)),
      panX: Number(state.panX.toFixed(4)),
      panY: Number(state.panY.toFixed(4)),
      fitMode: state.fitMode,
    },
  });
}

export function emitImeVisibilityChanged(state: RuntimeImeState): void {
  const key = `${state.visible ? 1 : 0}:${Math.round(state.heightPx)}:${state.decoupled ? 1 : 0}`;
  if (key === lastEmittedImeKey) return;
  lastEmittedImeKey = key;
  emitPluginBusEvent({
    name: "ime.visibilityChanged",
    params: {
      visible: state.visible,
      heightPx: Math.round(state.heightPx),
      decoupled: state.decoupled,
    },
  });
}

export function emitSpeechResult(payload: {
  text: string;
  isFinal: boolean;
  locale?: string;
  error?: string;
  targetPluginId?: string;
}): void {
  emitPluginBusEvent({
    name: "speech.result",
    targetPluginId: payload.targetPluginId,
    params: {
      text: payload.text,
      isFinal: payload.isFinal,
      ...(payload.locale ? { locale: payload.locale } : {}),
      ...(payload.error ? { error: payload.error } : {}),
    },
  });
}

export function revokePluginRuntimeResources(pluginId: string): void {
  let changed = false;
  for (const key of Array.from(themes.keys())) {
    if (key.startsWith(`${pluginId}:`)) {
      themes.delete(key);
    }
  }
  notifTimestamps.delete(pluginId);
  if (activeThemeKey && activeThemeKey.startsWith(`${pluginId}:`)) {
    clearAppliedThemeDom();
    activeThemeKey = null;
    removeLocalStorageKey(PLUGIN_ACTIVE_THEME_STORAGE_KEY);
    dispatchHostGuardStyleChanged();
    changed = true;
  }
  if (activeHostGuardStyle && activeHostGuardStyle.pluginId === pluginId) {
    activeHostGuardStyle = null;
    removeLocalStorageKey(PLUGIN_HOST_GUARD_STYLE_STORAGE_KEY);
    notifyNativeHostGuardLayout(null);
    dispatchHostGuardStyleChanged();
    changed = true;
  }
  if (globalInputPolicyOwner === pluginId) {
    globalInputPolicy = { ...DEFAULT_INPUT_POLICY };
    globalInputPolicyOwner = null;
    removeLocalStorageKey(INPUT_POLICY_KEY);
    changed = true;
  }
  for (const [hid, owner] of Array.from(hostInputPolicyOwners.entries())) {
    if (owner === pluginId) {
      hostInputPolicyOwners.delete(hid);
      hostInputPolicies.delete(hid);
      removeLocalStorageKey(`${INPUT_POLICY_KEY}:${hid}`);
      changed = true;
    }
  }
  if (hudPolicyOwner === pluginId) {
    hudPolicy = { ...DEFAULT_HUD_POLICY };
    hudPolicyOwner = null;
    removeLocalStorageKey(HUD_POLICY_KEY);
    changed = true;
  }
  if (hudDockLayoutOwner === pluginId) {
    hudDockLayout = { edge: "right", order: [], hiddenIds: [] };
    hudDockLayoutOwner = null;
    removeLocalStorageKey(HUD_DOCK_KEY);
    changed = true;
  }
  if (networkPolicyOwner === pluginId) {
    networkPolicy = { ...DEFAULT_NET_POLICY };
    networkPolicyOwner = null;
    removeLocalStorageKey(NETWORK_POLICY_KEY);
    changed = true;
  }
  if (mediaQosOwner === pluginId) {
    mediaQos = { ...DEFAULT_MEDIA_QOS };
    mediaQosOwner = null;
    removeLocalStorageKey(MEDIA_QOS_KEY);
    changed = true;
  }
  if (activeCursor && activeCursor.pluginId === pluginId) {
    activeCursor = null;
    changed = true;
  }
  for (const key of Array.from(gestures.keys())) {
    if (key.startsWith(`${pluginId}:`)) {
      gestures.delete(key);
      changed = true;
    }
  }
  if (floatingPanels.delete(pluginId)) {
    changed = true;
  }
  if (slotDynamicStates.delete(pluginId)) {
    changed = true;
  }
  if (activeDrawer?.pluginId === pluginId) {
    activeDrawer = null;
    changed = true;
  }
  if (activeModal?.pluginId === pluginId) {
    activeModal = null;
    changed = true;
  }
  if (activeWorkspace?.pluginId === pluginId) {
    activeWorkspace = null;
    changed = true;
  }
  for (const [sid, st] of Array.from(streams.entries())) {
    if (st.pluginId === pluginId) {
      streams.delete(sid);
    }
  }
  if (changed) {
    rebuildCachesAndNotify();
  }
}

pluginRegistry.subscribe(() => {
  const snap = pluginRegistry.getState();
  for (const [id, st] of Object.entries(snap.plugins)) {
    if (!st.installed || !st.enabled || st.quarantined) {
      revokePluginRuntimeResources(id);
    }
  }
});
