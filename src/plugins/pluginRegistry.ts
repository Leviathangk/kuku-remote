import { useSyncExternalStore } from "react";
import {
  getOfficialPluginDescriptor,
  OFFICIAL_PLUGIN_CATALOG,
} from "./officialCatalog.ts";
import {
  PLUGIN_ICON_WHITELIST,
  sanitizeLocalizedTextMap,
  sanitizeSlotPlainText,
} from "./pluginI18n.ts";
import type {
  BundleProfileMode,
  CustomPluginSettingField,
  InstalledCustomPluginManifest,
  LegacyMigrationSignals,
  OfficialPluginDescriptor,
  OfficialPluginId,
  PluginCategory,
  PluginKeyValueStorage,
  PluginPlatformContext,
  PluginRuntimeState,
  PluginSettingFieldType,
  PluginSettingScope,
  PluginSlotActionKind,
  PluginSlotManifestEntry,
  PluginSlotPinPriority,
  PluginSlotUiMeta,
  PluginSlotWhenClause,
  PluginsStateDocument,
} from "./pluginTypes.ts";

export const PLUGINS_STATE_STORAGE_KEY = "kuku_plugins_state_v1";
const RETIRED_OFFICIAL_PLUGIN_IDS = new Set<string>([
  "kuku.expert-tuning",
  "kuku.unattended-host",
  "kuku.virtual-display",
]);

export function isRetiredOfficialPluginId(id: string): boolean {
  return RETIRED_OFFICIAL_PLUGIN_IDS.has(id.trim());
}
export const PLUGIN_CONFIG_STORAGE_PREFIX = "kuku_plugin_cfg_v1:";
export const PLUGIN_SECRET_STORAGE_PREFIX = "kuku_plugin_secret_v1:";
export const PLUGIN_QUARANTINE_WINDOW_MS = 5 * 60 * 1000;
export const PLUGIN_QUARANTINE_STRIKE_LIMIT = 2;

export function getRuntimeBundleProfile(): BundleProfileMode {
  if (typeof __KUKU_BUNDLE_PROFILE__ !== "undefined") {
    if (
      __KUKU_BUNDLE_PROFILE__ === "store" ||
      __KUKU_BUNDLE_PROFILE__ === "offline-full"
    ) {
      return __KUKU_BUNDLE_PROFILE__;
    }
  }
  return "minimal";
}

export function isStorePluginChannel(): boolean {
  if (typeof __KUKU_STORE_CHANNEL__ !== "undefined") {
    return Boolean(__KUKU_STORE_CHANNEL__);
  }
  return getRuntimeBundleProfile() === "store";
}

function isBundledInProfile(
  plugin: OfficialPluginDescriptor,
  profile: BundleProfileMode
): boolean {
  if (
    typeof __KUKU_BUNDLED_PLUGIN_IDS__ !== "undefined" &&
    Array.isArray(__KUKU_BUNDLED_PLUGIN_IDS__)
  ) {
    if (profile === "store") {
      return plugin.storeBundled && __KUKU_BUNDLED_PLUGIN_IDS__.includes(plugin.id);
    }
    if (profile === "offline-full") {
      return __KUKU_BUNDLED_PLUGIN_IDS__.includes(plugin.id);
    }
    return false;
  }
  if (profile === "offline-full") return true;
  if (profile === "store") return plugin.storeBundled;
  return false;
}

function createInitialPluginState(
  plugin: OfficialPluginDescriptor,
  profile: BundleProfileMode
): PluginRuntimeState {
  const bundled = isBundledInProfile(plugin, profile);
  return {
    installed: bundled,
    enabled: false,
    version: plugin.version,
    source: bundled ? "bundled" : "market",
    faultCount: 0,
    firstFaultAtMs: 0,
    quarantined: false,
    lastError: null,
  };
}

function buildDefaultStateDocument(
  profile: BundleProfileMode
): PluginsStateDocument {
  const plugins: Record<string, PluginRuntimeState> = {};
  for (const desc of OFFICIAL_PLUGIN_CATALOG) {
    plugins[desc.id] = createInitialPluginState(desc, profile);
  }
  return {
    schemaVersion: 1,
    profile,
    plugins,
    customManifests: {},
    migrationDismissed: false,
  };
}

function createMemoryStorage(): PluginKeyValueStorage {
  const map = new Map<string, string>();
  return {
    getItem: (key) => map.get(key) ?? null,
    setItem: (key, value) => {
      map.set(key, value);
    },
    removeItem: (key) => {
      map.delete(key);
    },
  };
}

function getBrowserStorage(): PluginKeyValueStorage {
  try {
    if (typeof window !== "undefined" && window.localStorage) {
      return window.localStorage;
    }
  } catch {
    // Ignore storage access errors in restricted contexts.
  }
  return createMemoryStorage();
}

function parseSemverTuple(raw: string): [number, number, number] {
  const parts = raw.split(".").map((n) => Number.parseInt(n, 10));
  return [parts[0] || 0, parts[1] || 0, parts[2] || 0];
}

function isSemverStrictlyNewer(candidate: string, baseline: string): boolean {
  const [ca, cb, cc] = parseSemverTuple(candidate);
  const [ba, bb, bc] = parseSemverTuple(baseline);
  return ca !== ba ? ca > ba : cb !== bb ? cb > bb : cc > bc;
}

function sanitizeRuntimeState(
  raw: unknown,
  desc: OfficialPluginDescriptor,
  profile: BundleProfileMode
): PluginRuntimeState {
  const base = createInitialPluginState(desc, profile);
  if (!raw || typeof raw !== "object") return base;
  const obj = raw as Record<string, unknown>;
  const bundled = isBundledInProfile(desc, profile);
  const installed = bundled ? true : Boolean(obj.installed);
  const quarantined = Boolean(obj.quarantined);
  const enabled = installed && !quarantined ? Boolean(obj.enabled) : false;
  const storedVer =
    typeof obj.version === "string" && obj.version.trim()
      ? obj.version.trim()
      : "";
  const resolvedVer = !storedVer
    ? desc.version
    : bundled && isSemverStrictlyNewer(desc.version, storedVer)
      ? desc.version
      : storedVer;
  return {
    installed,
    enabled,
    version: resolvedVer,
    source: bundled ? "bundled" : obj.source === "bundled" ? "bundled" : "market",
    faultCount:
      typeof obj.faultCount === "number" && Number.isFinite(obj.faultCount)
        ? Math.max(0, Math.floor(obj.faultCount))
        : 0,
    firstFaultAtMs:
      typeof obj.firstFaultAtMs === "number" && Number.isFinite(obj.firstFaultAtMs)
        ? Math.max(0, Math.floor(obj.firstFaultAtMs))
        : 0,
    quarantined,
    lastError: typeof obj.lastError === "string" ? obj.lastError : null,
  };
}

function sanitizeConfigValue(
  desc: OfficialPluginDescriptor,
  rawPlain: Record<string, unknown>,
  rawSecrets: Record<string, unknown>
): Record<string, boolean | number | string> {
  const out: Record<string, boolean | number | string> = {};
  for (const field of desc.settingsSchema) {
    const src = field.type === "secret" ? rawSecrets : rawPlain;
    const candidate = src[field.key];
    if (field.type === "boolean") {
      out[field.key] =
        typeof candidate === "boolean" ? candidate : Boolean(field.defaultValue);
    } else if (field.type === "number") {
      let num =
        typeof candidate === "number" && Number.isFinite(candidate)
          ? candidate
          : Number(field.defaultValue);
      if (typeof field.min === "number") num = Math.max(field.min, num);
      if (typeof field.max === "number") num = Math.min(field.max, num);
      out[field.key] = num;
    } else if (field.type === "select") {
      const allowed = new Set((field.options ?? []).map((o) => o.value));
      out[field.key] =
        typeof candidate === "string" && allowed.has(candidate)
          ? candidate
          : String(field.defaultValue);
    } else {
      out[field.key] =
        typeof candidate === "string" ? candidate : String(field.defaultValue);
    }
  }
  return out;
}

export function isPluginEligibleForPlatform(
  desc: OfficialPluginDescriptor,
  ctx: PluginPlatformContext
): boolean {
  const profile = ctx.bundleProfile ?? getRuntimeBundleProfile();
  const isStore = ctx.isStoreChannel ?? profile === "store";
  if (isStore && !desc.storeBundled) return false;
  if (ctx.isWebRuntime && !desc.supportsWeb) return false;
  if (ctx.isNativeMobilePlatform && !desc.supportsMobile) return false;
  if (!ctx.isWebRuntime && !ctx.isNativeMobilePlatform && !desc.supportsDesktop) {
    return false;
  }
  return true;
}

export function detectLegacyPluginMigrations(
  signals: LegacyMigrationSignals,
  state: PluginsStateDocument,
  ctx: PluginPlatformContext
): OfficialPluginId[] {
  if (state.migrationDismissed) return [];
  const candidates: OfficialPluginId[] = [];
  const pushIfNeeded = (id: OfficialPluginId, cond: boolean | undefined) => {
    if (!cond) return;
    const desc = getOfficialPluginDescriptor(id);
    if (!desc || !isPluginEligibleForPlatform(desc, ctx)) return;
    const rt = state.plugins[id];
    if (rt?.enabled || rt?.quarantined) return;
    if (!candidates.includes(id)) candidates.push(id);
  };

  pushIfNeeded("kuku.port-mapping", signals.hasPortMappingRules);
  pushIfNeeded("kuku.mcp-gateway", signals.hasMcpGatewayEnabled);
  pushIfNeeded("kuku.screen-wall", signals.hasScreenWallPins);
  pushIfNeeded("kuku.power-control", signals.hasPowerWolOrWebhook);
  pushIfNeeded("kuku.touch-keymap", signals.hasCustomTouchKeymapPlans);
  pushIfNeeded("kuku.file-tools", signals.hasClipboardFileSyncOrFsScope);
  pushIfNeeded("kuku.labs-gfx", signals.hasHybridGfxActive);
  pushIfNeeded("kuku.vm-kukuvm", signals.hasKuKuVmHosts);
  pushIfNeeded(
    "kuku.host-totp",
    Boolean(signals.hasHostTotp || signals.hasHostTotpOrExpertPrefs)
  );
  pushIfNeeded("kuku.hotkeys", signals.hasCustomShortcutsOrBossKey);
  pushIfNeeded("kuku.codec-qos", signals.hasCodecQosPrefs);
  return candidates;
}

export interface NativePluginSyncBridge {
  setState?(params: {
    pluginId: string;
    installed: boolean;
    enabled: boolean;
    version: string;
    source?: string;
    purgeConfig?: boolean;
  }): void | Promise<unknown>;
  saveConfig?(params: {
    pluginId: string;
    plain: Record<string, unknown>;
    secrets: Record<string, string>;
  }): void | Promise<unknown>;
  recordFault?(pluginId: string, message: string): void | Promise<unknown>;
  clearQuarantine?(pluginId: string): void | Promise<unknown>;
}

export interface NativePluginHostSnapshotLike {
  hardDisabled?: boolean;
  state?: {
    plugins?: Record<
      string,
      {
        installed?: boolean;
        enabled?: boolean;
        version?: string;
        source?: string;
        faultCount?: number;
        firstFaultAtMs?: number;
        quarantined?: boolean;
        lastError?: string | null;
      }
    >;
  };
  installedManifests?: Record<
    string,
    {
      id?: string;
      version?: string;
      publisher?: string;
      display_name?: Record<string, string>;
      description?: Record<string, string>;
      category?: string;
      repository_url?: string;
      support_url?: string;
      permissions?: string[];
      declared_domains?: string[];
      slots?: Array<{ id: string; mode?: string; entry?: string; ui?: Record<string, unknown> }>;
      settings_schema?: Array<Record<string, unknown>>;
      i18n?: { default_locale?: string; locales_dir?: string; supported_locales?: string[] };
      guide?: {
        summary?: Record<string, string>;
        sections?: Array<{
          id?: string;
          title?: Record<string, string>;
          body?: Record<string, string>;
        }>;
      };
      changelog?: Array<{
        version?: string;
        date?: string;
        changes?: Array<{ type?: string; text?: Record<string, string> }>;
      }>;
    }
  >;
}

const MAX_CUSTOM_CONFIG_KEYS = 64;

function sanitizeCustomPluginState(raw: unknown): PluginRuntimeState | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  const installed = Boolean(obj.installed);
  if (!installed) return null;
  const quarantined = Boolean(obj.quarantined);
  return {
    installed: true,
    enabled: !quarantined && Boolean(obj.enabled),
    version:
      typeof obj.version === "string" && obj.version.trim()
        ? obj.version.trim()
        : "1.0.0",
    source: "market",
    faultCount:
      typeof obj.faultCount === "number" && Number.isFinite(obj.faultCount)
        ? Math.max(0, Math.floor(obj.faultCount))
        : 0,
    firstFaultAtMs:
      typeof obj.firstFaultAtMs === "number" && Number.isFinite(obj.firstFaultAtMs)
        ? Math.max(0, Math.floor(obj.firstFaultAtMs))
        : 0,
    quarantined,
    lastError: typeof obj.lastError === "string" ? obj.lastError.slice(0, 400) : null,
  };
}

function sanitizeSlotEntry(raw: unknown): PluginSlotManifestEntry | null {
  if (!raw || typeof raw !== "object") return null;
  const s = raw as Record<string, unknown>;
  if (typeof s.id !== "string" || !s.id.trim()) return null;
  const out: PluginSlotManifestEntry = { id: s.id.trim() };
  if (typeof s.mode === "string" && s.mode.trim()) {
    out.mode = s.mode.trim();
  }
  if (typeof s.entry === "string" && s.entry.trim()) {
    out.entry = s.entry.trim();
  }
  if (s.ui && typeof s.ui === "object" && !Array.isArray(s.ui)) {
    const uiObj = s.ui as Record<string, unknown>;
    const label = sanitizeLocalizedTextMap(uiObj.label, 24);
    if (label) {
      const ui: PluginSlotUiMeta = { label };
      const shortLabel = sanitizeLocalizedTextMap(uiObj.short_label, 10);
      if (shortLabel) ui.short_label = shortLabel;
      const tooltip = sanitizeLocalizedTextMap(uiObj.tooltip, 80);
      if (tooltip) ui.tooltip = tooltip;
      if (typeof uiObj.icon === "string" && PLUGIN_ICON_WHITELIST.has(uiObj.icon.trim())) {
        ui.icon = uiObj.icon.trim();
      }
      const act = uiObj.action;
      if (
        act === "open_floating" ||
        act === "open_drawer" ||
        act === "open_modal" ||
        act === "open_workspace" ||
        act === "toggle" ||
        act === "command"
      ) {
        ui.action = act as PluginSlotActionKind;
      }
      if (typeof uiObj.order === "number" && Number.isFinite(uiObj.order)) {
        ui.order = Math.max(0, Math.min(1000, Math.round(uiObj.order)));
      }
      if (
        uiObj.pin_priority === "auto" ||
        uiObj.pin_priority === "primary" ||
        uiObj.pin_priority === "overflow"
      ) {
        ui.pin_priority = uiObj.pin_priority as PluginSlotPinPriority;
      }
      if (uiObj.when && typeof uiObj.when === "object" && !Array.isArray(uiObj.when)) {
        const w = uiObj.when as Record<string, unknown>;
        const when: PluginSlotWhenClause = {};
        if (w.session === "any" || w.session === "connected" || w.session === "disconnected") {
          when.session = w.session;
        }
        if (Array.isArray(w.platforms)) {
          const plats = w.platforms.filter(
            (p): p is "desktop" | "mobile" | "web" =>
              p === "desktop" || p === "mobile" || p === "web"
          );
          if (plats.length > 0) when.platforms = plats;
        }
        if (Array.isArray(w.host_os)) {
          const osList = w.host_os.filter(
            (o): o is "windows" | "macos" | "linux" | "android" | "ios" | "harmony" =>
              o === "windows" ||
              o === "macos" ||
              o === "linux" ||
              o === "android" ||
              o === "ios" ||
              o === "harmony"
          );
          if (osList.length > 0) when.host_os = osList;
        }
        ui.when = when;
      }
      if (uiObj.floating && typeof uiObj.floating === "object" && !Array.isArray(uiObj.floating)) {
        const fl = uiObj.floating as Record<string, unknown>;
        const width =
          typeof fl.width === "number" && Number.isFinite(fl.width)
            ? Math.max(240, Math.min(720, Math.round(fl.width)))
            : undefined;
        const height =
          typeof fl.height === "number" && Number.isFinite(fl.height)
            ? Math.max(220, Math.min(760, Math.round(fl.height)))
            : undefined;
        if (width !== undefined || height !== undefined) ui.floating = { width, height };
      }
      if (uiObj.drawer && typeof uiObj.drawer === "object" && !Array.isArray(uiObj.drawer)) {
        const dr = uiObj.drawer as Record<string, unknown>;
        if (typeof dr.width === "number" && Number.isFinite(dr.width)) {
          ui.drawer = { width: Math.max(280, Math.min(520, Math.round(dr.width))) };
        }
      }
      out.ui = ui;
    }
  }
  return out;
}

function sanitizeSettingFieldEntry(raw: unknown): CustomPluginSettingField | null {
  if (!raw || typeof raw !== "object") return null;
  const f = raw as Record<string, unknown>;
  const key = typeof f.key === "string" ? f.key.trim() : "";
  if (!key || key.length > 64 || key === "__proto__" || key === "constructor" || key === "prototype") {
    return null;
  }
  const typeRaw = f.type ?? f.field_type;
  const fieldType: PluginSettingFieldType =
    typeRaw === "boolean" ||
    typeRaw === "select" ||
    typeRaw === "number" ||
    typeRaw === "string" ||
    typeRaw === "hotkey" ||
    typeRaw === "secret"
      ? typeRaw
      : "string";
  const scopeRaw = f.scope;
  const scope: PluginSettingScope =
    scopeRaw === "host" || scopeRaw === "shared" ? scopeRaw : "controller";
  const defRaw = f.default;
  const defaultVal: boolean | number | string =
    fieldType === "boolean"
      ? Boolean(defRaw)
      : fieldType === "number"
        ? typeof defRaw === "number" && Number.isFinite(defRaw)
          ? defRaw
          : 0
        : typeof defRaw === "string"
          ? defRaw
          : "";
  const out: CustomPluginSettingField = {
    key,
    type: fieldType,
    scope,
    default: defaultVal,
  };
  if (typeof f.min === "number" && Number.isFinite(f.min)) out.min = f.min;
  if (typeof f.max === "number" && Number.isFinite(f.max)) out.max = f.max;
  if (typeof f.step === "number" && Number.isFinite(f.step) && f.step > 0) out.step = f.step;
  const label = sanitizeLocalizedTextMap(f.label, 80);
  if (label) out.label = label;
  const description = sanitizeLocalizedTextMap(f.description, 240);
  if (description) out.description = description;
  if (Array.isArray(f.options)) {
    const opts = f.options
      .filter((o): o is Record<string, unknown> => Boolean(o && typeof o === "object"))
      .map((o) => {
        const value = typeof o.value === "string" ? o.value : String(o.value ?? "");
        const optLabel = sanitizeLocalizedTextMap(o.label, 80);
        return optLabel ? { value, label: optLabel } : { value };
      })
      .filter((o) => o.value.length > 0);
    if (opts.length > 0) out.options = opts;
  }
  return out;
}

function normalizeCustomManifest(
  id: string,
  raw: NonNullable<NativePluginHostSnapshotLike["installedManifests"]>[string]
): InstalledCustomPluginManifest {
  const catRaw = raw.category;
  const category: PluginCategory =
    catRaw === "display" || catRaw === "input" || catRaw === "security"
      ? catRaw
      : "ops";
  return {
    id,
    version:
      typeof raw.version === "string" && raw.version.trim()
        ? sanitizeSlotPlainText(raw.version, 24)
        : "1.0.0",
    publisher:
      typeof raw.publisher === "string" && raw.publisher.trim()
        ? sanitizeSlotPlainText(raw.publisher, 48)
        : "community",
    displayName:
      sanitizeLocalizedTextMap(raw.display_name, 48) ?? { en: id, "zh-CN": id },
    description:
      sanitizeLocalizedTextMap(raw.description, 240) ?? {},
    category,
    repositoryUrl:
      typeof raw.repository_url === "string" && raw.repository_url.startsWith("https://")
        ? raw.repository_url.slice(0, 256)
        : undefined,
    supportUrl:
      typeof raw.support_url === "string" && raw.support_url.startsWith("https://")
        ? raw.support_url.slice(0, 256)
        : undefined,
    permissions: Array.isArray(raw.permissions)
      ? raw.permissions.filter((p): p is string => typeof p === "string")
      : [],
    declaredDomains: Array.isArray(raw.declared_domains)
      ? raw.declared_domains.filter((d): d is string => typeof d === "string")
      : [],
    slots: Array.isArray(raw.slots)
      ? raw.slots.map(sanitizeSlotEntry).filter((s): s is PluginSlotManifestEntry => s !== null)
      : [],
    settingsSchema: Array.isArray(raw.settings_schema)
      ? raw.settings_schema
          .map(sanitizeSettingFieldEntry)
          .filter((f): f is CustomPluginSettingField => f !== null)
      : undefined,
    i18n: raw.i18n
      ? {
          default_locale:
            typeof raw.i18n.default_locale === "string" ? raw.i18n.default_locale : "en",
          locales_dir:
            typeof raw.i18n.locales_dir === "string" ? raw.i18n.locales_dir : "locales",
          supported_locales: Array.isArray(raw.i18n.supported_locales)
            ? raw.i18n.supported_locales.filter((l): l is string => typeof l === "string")
            : ["en"],
        }
      : undefined,
    guide:
      raw.guide && raw.guide.summary && Array.isArray(raw.guide.sections)
        ? {
            summary: raw.guide.summary,
            sections: raw.guide.sections
              .filter(
                (s): s is { id: string; title: Record<string, string>; body: Record<string, string> } =>
                  Boolean(s && typeof s.id === "string" && s.title && s.body)
              )
              .map((s) => ({ id: s.id, title: s.title, body: s.body })),
          }
        : undefined,
    changelog: Array.isArray(raw.changelog)
      ? raw.changelog
          .filter(
            (e): e is {
              version: string;
              date: string;
              changes: Array<{
                type: "feat" | "fix" | "perf" | "security" | "docs" | "breaking" | "chore";
                text: Record<string, string>;
              }>;
            } => Boolean(e && typeof e.version === "string" && typeof e.date === "string" && Array.isArray(e.changes))
          )
          .map((e) => ({ version: e.version, date: e.date, changes: e.changes }))
      : undefined,
  };
}

export interface PluginRegistryStore {
  getProfile(): BundleProfileMode;
  getState(): PluginsStateDocument;
  subscribe(listener: () => void): () => void;
  attachNativeSyncBridge(bridge: NativePluginSyncBridge | null): void;
  applyNativeSnapshot(snapshot: NativePluginHostSnapshotLike): void;
  getPluginState(id: string): PluginRuntimeState | null;
  getCustomManifest(id: string): InstalledCustomPluginManifest | null;
  getInstalledPackageVersion(id: string): string | null;
  hasInstalledPackage(id: string): boolean;
  isPluginBundled(id: string): boolean;
  isPluginEnabled(id: string): boolean;
  getVisibleCatalog(ctx: PluginPlatformContext): OfficialPluginDescriptor[];
  getEnabledPlugins(ctx: PluginPlatformContext): OfficialPluginDescriptor[];
  installOfficialPlugin(
    id: OfficialPluginId,
    opts?: { version?: string; autoEnable?: boolean }
  ): boolean;
  enablePlugin(id: string): boolean;
  disablePlugin(id: string): boolean;
  uninstallPlugin(id: string, opts?: { purgeConfig?: boolean }): boolean;
  recordPluginFault(id: string, message: string, nowMs?: number): PluginRuntimeState | null;
  clearPluginQuarantine(id: string): boolean;
  restoreDetectedPlugins(ids: readonly OfficialPluginId[]): void;
  dismissMigrationPrompt(): void;
  getPluginConfig(id: string): Record<string, boolean | number | string>;
  readRawPlainConfig(id: string): Record<string, unknown>;
  readRawSecretConfig(id: string): Record<string, unknown>;
  hydratePluginConfig(
    id: string,
    plain: Record<string, unknown>,
    secrets?: Record<string, string>
  ): void;
  updatePluginConfig(
    id: string,
    patch: Record<string, unknown>
  ): Record<string, boolean | number | string>;
  resetPluginConfig(id: string): Record<string, boolean | number | string>;
}

export function createPluginRegistryStore(
  storage: PluginKeyValueStorage = createMemoryStorage(),
  options?: { profile?: BundleProfileMode }
): PluginRegistryStore {
  const profile: BundleProfileMode = options?.profile ?? "minimal";
  const listeners = new Set<() => void>();
  let nativeBridge: NativePluginSyncBridge | null = null;

  const fireBridge = (fn: () => void | Promise<unknown>) => {
    try {
      const maybe = fn();
      if (maybe && typeof (maybe as Promise<unknown>).catch === "function") {
        (maybe as Promise<unknown>).catch(() => {
          // Best-effort non-blocking native mirror.
        });
      }
    } catch {
      // Ignore bridge errors to keep UI registry synchronous and resilient.
    }
  };

  const loadState = (): PluginsStateDocument => {
    const fallback = buildDefaultStateDocument(profile);
    try {
      const raw = storage.getItem(PLUGINS_STATE_STORAGE_KEY);
      if (!raw) return fallback;
      const parsed = JSON.parse(raw) as Partial<PluginsStateDocument>;
      const plugins: Record<string, PluginRuntimeState> = {};
      const officialIds = new Set<string>();
      for (const desc of OFFICIAL_PLUGIN_CATALOG) {
        officialIds.add(desc.id);
        plugins[desc.id] = sanitizeRuntimeState(
          parsed.plugins?.[desc.id],
          desc,
          profile
        );
      }
      const customManifests: Record<string, InstalledCustomPluginManifest> = {};
      if (profile !== "store" && parsed.plugins) {
        for (const [id, entry] of Object.entries(parsed.plugins)) {
          if (officialIds.has(id) || RETIRED_OFFICIAL_PLUGIN_IDS.has(id)) continue;
          const clean = sanitizeCustomPluginState(entry);
          if (clean) {
            plugins[id] = clean;
            const cm = parsed.customManifests?.[id];
            if (cm && typeof cm === "object") {
              customManifests[id] = cm;
            }
          }
        }
      }
      return {
        schemaVersion: 1,
        profile,
        plugins,
        customManifests,
        migrationDismissed: Boolean(parsed.migrationDismissed),
      };
    } catch {
      return fallback;
    }
  };

  let snapshot: PluginsStateDocument = loadState();
  let installedPackageVersions: Record<string, string> = {};
  const memorySecrets = new Map<string, Record<string, string>>();

  const persistState = (next: PluginsStateDocument) => {
    snapshot = next;
    try {
      storage.setItem(PLUGINS_STATE_STORAGE_KEY, JSON.stringify(next));
    } catch {
      // Ignore quota failures in restricted sandboxes.
    }
    for (const listener of listeners) {
      listener();
    }
  };

  const readJsonObject = (key: string): Record<string, unknown> => {
    try {
      const raw = storage.getItem(key);
      if (!raw) return {};
      const parsed = JSON.parse(raw) as unknown;
      return parsed && typeof parsed === "object" && !Array.isArray(parsed)
        ? (parsed as Record<string, unknown>)
        : {};
    } catch {
      return {};
    }
  };

  const writeJsonObject = (key: string, value: Record<string, unknown>) => {
    try {
      if (Object.keys(value).length === 0) {
        storage.removeItem(key);
      } else {
        storage.setItem(key, JSON.stringify(value));
      }
    } catch {
      // Ignore storage write errors.
    }
  };

  const notifyOnly = () => {
    for (const listener of listeners) {
      listener();
    }
  };

  return {
    getProfile: () => profile,
    getState: () => snapshot,
    subscribe: (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    attachNativeSyncBridge: (bridge) => {
      nativeBridge = bridge;
    },
    applyNativeSnapshot: (nativeSnap) => {
      if (!nativeSnap || nativeSnap.hardDisabled || !nativeSnap.state?.plugins) {
        return;
      }
      const incoming = nativeSnap.state.plugins;
      const officialIds = new Set<string>(OFFICIAL_PLUGIN_CATALOG.map((d) => d.id));
      const nextPlugins: Record<string, PluginRuntimeState> = {};
      const nextCustomManifests: Record<string, InstalledCustomPluginManifest> =
        profile === "store" ? {} : { ...(snapshot.customManifests ?? {}) };
      let changed = false;
      let pkgChanged = false;
      const nextInstalledPackageVersions: Record<string, string> = {};

      for (const desc of OFFICIAL_PLUGIN_CATALOG) {
        const cur = snapshot.plugins[desc.id] ?? createInitialPluginState(desc, profile);
        const remote = incoming[desc.id];
        if (!remote) {
          nextPlugins[desc.id] = cur;
          continue;
        }
        const sanitized = sanitizeRuntimeState(remote, desc, profile);
        if (
          cur.installed !== sanitized.installed ||
          cur.enabled !== sanitized.enabled ||
          cur.quarantined !== sanitized.quarantined ||
          cur.version !== sanitized.version ||
          cur.lastError !== sanitized.lastError
        ) {
          changed = true;
        }
        nextPlugins[desc.id] = sanitized;
        if (profile !== "store" && sanitized.installed) {
          const incomingManifest = nativeSnap.installedManifests?.[desc.id];
          const kpkVer =
            incomingManifest && typeof incomingManifest.version === "string"
              ? incomingManifest.version.trim()
              : "";
          if (kpkVer) {
            const parseVer = (v: string): [number, number, number] => {
              const parts = v.split(".").map((n) => Number.parseInt(n, 10));
              return [parts[0] || 0, parts[1] || 0, parts[2] || 0];
            };
            const [ka, kb, kc] = parseVer(kpkVer);
            const [da, db, dc] = parseVer(desc.version);
            const isStrictlyNewer =
              ka !== da ? ka > da : kb !== db ? kb > db : kc > dc;
            if (!isBundledInProfile(desc, profile) || isStrictlyNewer) {
              nextInstalledPackageVersions[desc.id] = kpkVer;
            }
          }
        }
      }

      if (profile !== "store") {
        // Hydrate installed custom third-party `.kpk` plugins & verified manifests.
        for (const [id, remote] of Object.entries(incoming)) {
          if (officialIds.has(id) || RETIRED_OFFICIAL_PLUGIN_IDS.has(id)) continue;
          const sanitized = sanitizeCustomPluginState(remote);
          if (!sanitized) {
            if (snapshot.plugins[id]) {
              changed = true;
              delete nextCustomManifests[id];
            }
            continue;
          }
          const cur = snapshot.plugins[id];
          if (
            !cur ||
            cur.installed !== sanitized.installed ||
            cur.enabled !== sanitized.enabled ||
            cur.quarantined !== sanitized.quarantined ||
            cur.version !== sanitized.version ||
            cur.lastError !== sanitized.lastError
          ) {
            changed = true;
          }
          nextPlugins[id] = sanitized;
          const incomingManifest = nativeSnap.installedManifests?.[id];
          if (incomingManifest) {
            nextCustomManifests[id] = normalizeCustomManifest(id, incomingManifest);
            changed = true;
            if (typeof incomingManifest.version === "string" && incomingManifest.version.trim()) {
              nextInstalledPackageVersions[id] = incomingManifest.version.trim();
            }
          }
        }
      }

      const prevPkgKeys = Object.keys(installedPackageVersions);
      const nextPkgKeys = Object.keys(nextInstalledPackageVersions);
      if (
        prevPkgKeys.length !== nextPkgKeys.length ||
        nextPkgKeys.some((k) => installedPackageVersions[k] !== nextInstalledPackageVersions[k])
      ) {
        installedPackageVersions = nextInstalledPackageVersions;
        pkgChanged = true;
      }

      if (changed) {
        persistState({
          ...snapshot,
          plugins: nextPlugins,
          customManifests: nextCustomManifests,
        });
      } else if (pkgChanged) {
        notifyOnly();
      }
    },
    getPluginState: (id) => snapshot.plugins[id] ?? null,
    getCustomManifest: (id) => snapshot.customManifests?.[id] ?? null,
    getInstalledPackageVersion: (id) => installedPackageVersions[id] ?? null,
    hasInstalledPackage: (id) => Boolean(installedPackageVersions[id]),
    isPluginBundled: (id) => {
      const desc = getOfficialPluginDescriptor(id);
      if (!desc) return false;
      return isBundledInProfile(desc, profile);
    },
    isPluginEnabled: (id) => {
      const st = snapshot.plugins[id];
      return Boolean(st && st.installed && st.enabled && !st.quarantined);
    },
    getVisibleCatalog: (ctx) =>
      OFFICIAL_PLUGIN_CATALOG.filter((desc) =>
        isPluginEligibleForPlatform(desc, {
          ...ctx,
          bundleProfile: ctx.bundleProfile ?? profile,
        })
      ),
    getEnabledPlugins: (ctx) =>
      OFFICIAL_PLUGIN_CATALOG.filter((desc) => {
        if (
          !isPluginEligibleForPlatform(desc, {
            ...ctx,
            bundleProfile: ctx.bundleProfile ?? profile,
          })
        ) {
          return false;
        }
        const st = snapshot.plugins[desc.id];
        return Boolean(st && st.installed && st.enabled && !st.quarantined);
      }),
    installOfficialPlugin: (id, opts) => {
      const desc = getOfficialPluginDescriptor(id);
      if (!desc) return false;
      if (profile === "store" && !desc.storeBundled) return false;
      const cur = snapshot.plugins[id] ?? createInitialPluginState(desc, profile);
      const nextSource = isBundledInProfile(desc, profile) ? "bundled" : "market";
      const nextVersion =
        opts?.version && opts.version.trim() ? opts.version.trim() : cur.version;
      const nextEnabled = cur.quarantined ? false : Boolean(opts?.autoEnable ?? true);
      persistState({
        ...snapshot,
        plugins: {
          ...snapshot.plugins,
          [id]: {
            ...cur,
            installed: true,
            enabled: nextEnabled,
            version: nextVersion,
            source: nextSource,
            lastError: null,
          },
        },
      });
      if (nativeBridge?.setState) {
        const b = nativeBridge.setState;
        fireBridge(() =>
          b({
            pluginId: id,
            installed: true,
            enabled: nextEnabled,
            version: nextVersion,
            source: nextSource,
          })
        );
      }
      return true;
    },
    enablePlugin: (id) => {
      const desc = getOfficialPluginDescriptor(id);
      if (!desc) {
        if (profile === "store") return false;
        const cur = snapshot.plugins[id];
        if (!cur || !cur.installed || cur.quarantined) return false;
        persistState({
          ...snapshot,
          plugins: {
            ...snapshot.plugins,
            [id]: { ...cur, enabled: true, lastError: null },
          },
        });
        if (nativeBridge?.setState) {
          const b = nativeBridge.setState;
          fireBridge(() =>
            b({ pluginId: id, installed: true, enabled: true, version: cur.version, source: "market" })
          );
        }
        return true;
      }
      const cur = snapshot.plugins[id] ?? createInitialPluginState(desc, profile);
      if (cur.quarantined) return false;
      if (profile === "store" && !desc.storeBundled) return false;
      const nextSource = isBundledInProfile(desc, profile) ? "bundled" : "market";
      persistState({
        ...snapshot,
        plugins: {
          ...snapshot.plugins,
          [id]: {
            ...cur,
            installed: true,
            enabled: true,
            source: nextSource,
            lastError: null,
          },
        },
      });
      if (nativeBridge?.setState) {
        const b = nativeBridge.setState;
        fireBridge(() =>
          b({
            pluginId: id,
            installed: true,
            enabled: true,
            version: cur.version,
            source: nextSource,
          })
        );
      }
      return true;
    },
    disablePlugin: (id) => {
      const desc = getOfficialPluginDescriptor(id);
      if (!desc) {
        const cur = snapshot.plugins[id];
        if (!cur) return false;
        persistState({
          ...snapshot,
          plugins: {
            ...snapshot.plugins,
            [id]: { ...cur, enabled: false },
          },
        });
        if (nativeBridge?.setState) {
          const b = nativeBridge.setState;
          fireBridge(() =>
            b({ pluginId: id, installed: cur.installed, enabled: false, version: cur.version, source: cur.source })
          );
        }
        return true;
      }
      const cur = snapshot.plugins[id] ?? createInitialPluginState(desc, profile);
      persistState({
        ...snapshot,
        plugins: {
          ...snapshot.plugins,
          [id]: {
            ...cur,
            enabled: false,
          },
        },
      });
      if (nativeBridge?.setState) {
        const b = nativeBridge.setState;
        fireBridge(() =>
          b({
            pluginId: id,
            installed: cur.installed,
            enabled: false,
            version: cur.version,
            source: cur.source,
          })
        );
      }
      return true;
    },
    uninstallPlugin: (id, opts) => {
      const desc = getOfficialPluginDescriptor(id);
      if (!desc) {
        const cur = snapshot.plugins[id];
        if (!cur) return false;
        if (opts?.purgeConfig) {
          storage.removeItem(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`);
          storage.removeItem(`${PLUGIN_SECRET_STORAGE_PREFIX}${id}`);
          memorySecrets.delete(id);
        }
        const nextPlugins = { ...snapshot.plugins };
        delete nextPlugins[id];
        const nextCustomManifests = { ...(snapshot.customManifests ?? {}) };
        delete nextCustomManifests[id];
        delete installedPackageVersions[id];
        persistState({
          ...snapshot,
          plugins: nextPlugins,
          customManifests: nextCustomManifests,
        });
        if (nativeBridge?.setState) {
          const b = nativeBridge.setState;
          fireBridge(() =>
            b({
              pluginId: id,
              installed: false,
              enabled: false,
              version: cur.version,
              source: cur.source,
              purgeConfig: Boolean(opts?.purgeConfig),
            })
          );
        }
        return true;
      }
      const cur = snapshot.plugins[id] ?? createInitialPluginState(desc, profile);
      const bundled = isBundledInProfile(desc, profile);
      if (bundled) {
        return false;
      }
      if (opts?.purgeConfig) {
        storage.removeItem(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`);
        storage.removeItem(`${PLUGIN_SECRET_STORAGE_PREFIX}${id}`);
        memorySecrets.delete(id);
      }
      delete installedPackageVersions[id];
      persistState({
        ...snapshot,
        plugins: {
          ...snapshot.plugins,
          [id]: {
            ...cur,
            installed: false,
            enabled: false,
            faultCount: 0,
            firstFaultAtMs: 0,
            quarantined: false,
            lastError: null,
          },
        },
      });
      if (nativeBridge?.setState) {
        const b = nativeBridge.setState;
        fireBridge(() =>
          b({
            pluginId: id,
            installed: false,
            enabled: false,
            version: cur.version,
            source: cur.source,
            purgeConfig: Boolean(opts?.purgeConfig),
          })
        );
      }
      return true;
    },
    recordPluginFault: (id, message, nowMs = Date.now()) => {
      const desc = getOfficialPluginDescriptor(id);
      const existing = snapshot.plugins[id];
      if (!desc && !existing) return null;
      const cur =
        existing ??
        (desc ? createInitialPluginState(desc, profile) : undefined);
      if (!cur) return null;
      const withinWindow =
        cur.firstFaultAtMs > 0 &&
        nowMs - cur.firstFaultAtMs <= PLUGIN_QUARANTINE_WINDOW_MS;
      const nextCount = withinWindow ? cur.faultCount + 1 : 1;
      const nextFirst = withinWindow ? cur.firstFaultAtMs : nowMs;
      const shouldQuarantine = nextCount >= PLUGIN_QUARANTINE_STRIKE_LIMIT;
      const nextEntry: PluginRuntimeState = {
        ...cur,
        faultCount: nextCount,
        firstFaultAtMs: nextFirst,
        quarantined: shouldQuarantine || cur.quarantined,
        enabled: shouldQuarantine ? false : cur.enabled,
        lastError: message.slice(0, 400),
      };
      persistState({
        ...snapshot,
        plugins: {
          ...snapshot.plugins,
          [id]: nextEntry,
        },
      });
      if (nativeBridge?.recordFault) {
        const b = nativeBridge.recordFault;
        fireBridge(() => b(id, message.slice(0, 400)));
      }
      return nextEntry;
    },
    clearPluginQuarantine: (id) => {
      const cur = snapshot.plugins[id];
      if (!cur) return false;
      persistState({
        ...snapshot,
        plugins: {
          ...snapshot.plugins,
          [id]: {
            ...cur,
            faultCount: 0,
            firstFaultAtMs: 0,
            quarantined: false,
            lastError: null,
          },
        },
      });
      if (nativeBridge?.clearQuarantine) {
        const b = nativeBridge.clearQuarantine;
        fireBridge(() => b(id));
      }
      return true;
    },
    restoreDetectedPlugins: (ids) => {
      const nextPlugins = { ...snapshot.plugins };
      let changed = false;
      for (const id of ids) {
        const desc = getOfficialPluginDescriptor(id);
        if (!desc) continue;
        if (profile === "store" && !desc.storeBundled) continue;
        const cur = nextPlugins[id] ?? createInitialPluginState(desc, profile);
        if (cur.quarantined) continue;
        nextPlugins[id] = {
          ...cur,
          installed: true,
          enabled: true,
          source: isBundledInProfile(desc, profile) ? "bundled" : "market",
          lastError: null,
        };
        changed = true;
      }
      if (changed || !snapshot.migrationDismissed) {
        persistState({
          ...snapshot,
          plugins: nextPlugins,
          migrationDismissed: true,
        });
      }
    },
    dismissMigrationPrompt: () => {
      if (snapshot.migrationDismissed) return;
      persistState({
        ...snapshot,
        migrationDismissed: true,
      });
    },
    getPluginConfig: (id) => {
      const desc = getOfficialPluginDescriptor(id);
      if (!desc) {
        if (profile === "store" || !snapshot.plugins[id]) return {};
        const plain = readJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`);
        const schema = snapshot.customManifests?.[id]?.settingsSchema ?? [];
        const out: Record<string, boolean | number | string> = {};
        if (schema.length > 0) {
          const sec = memorySecrets.get(id) ?? {};
          for (const field of schema) {
            const candidate = field.type === "secret" ? sec[field.key] : plain[field.key];
            if (field.type === "boolean") {
              out[field.key] = typeof candidate === "boolean" ? candidate : Boolean(field.default);
            } else if (field.type === "number") {
              let num =
                typeof candidate === "number" && Number.isFinite(candidate)
                  ? candidate
                  : Number(field.default);
              if (typeof field.min === "number") num = Math.max(field.min, num);
              if (typeof field.max === "number") num = Math.min(field.max, num);
              out[field.key] = num;
            } else if (field.type === "select") {
              const allowed = new Set((field.options ?? []).map((o) => o.value));
              out[field.key] =
                typeof candidate === "string" && (allowed.size === 0 || allowed.has(candidate))
                  ? candidate
                  : String(field.default);
            } else {
              out[field.key] =
                typeof candidate === "string" ? candidate : String(field.default);
            }
          }
          return out;
        }
        let count = 0;
        for (const [k, v] of Object.entries(plain)) {
          if (count >= MAX_CUSTOM_CONFIG_KEYS) break;
          if (typeof v === "boolean" || typeof v === "number" || typeof v === "string") {
            out[k] = v;
            count += 1;
          }
        }
        return out;
      }
      return sanitizeConfigValue(
        desc,
        readJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`),
        memorySecrets.get(id) ?? {}
      );
    },
    readRawPlainConfig: (id) => readJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`),
    readRawSecretConfig: (id) => ({ ...(memorySecrets.get(id) ?? {}) }),
    hydratePluginConfig: (id, plain, secrets) => {
      if (plain && typeof plain === "object" && !Array.isArray(plain)) {
        const cleanPlain: Record<string, unknown> = {};
        for (const [k, v] of Object.entries(plain)) {
          if (k === "__proto__" || k === "constructor" || k === "prototype") continue;
          cleanPlain[k] = v;
        }
        if (Object.keys(cleanPlain).length > 0) {
          writeJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`, cleanPlain);
        }
      }
      if (secrets && typeof secrets === "object") {
        const cleanSec: Record<string, string> = {};
        for (const [k, v] of Object.entries(secrets)) {
          if (typeof v === "string" && v.length > 0) cleanSec[k] = v;
        }
        if (Object.keys(cleanSec).length > 0) {
          memorySecrets.set(id, cleanSec);
        } else {
          memorySecrets.delete(id);
        }
      }
      // Scrub any legacy plaintext secrets from localStorage.
      storage.removeItem(`${PLUGIN_SECRET_STORAGE_PREFIX}${id}`);
      notifyOnly();
    },
    updatePluginConfig: (id, patch) => {
      const desc = getOfficialPluginDescriptor(id);
      if (!desc) {
        if (profile === "store" || !snapshot.plugins[id]) return {};
        const curPlain = readJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`);
        const curSecret: Record<string, string> = { ...(memorySecrets.get(id) ?? {}) };
        const schemaMap = new Map(
          (snapshot.customManifests?.[id]?.settingsSchema ?? []).map((f) => [f.key, f])
        );
        for (const [k, v] of Object.entries(patch)) {
          if (k === "__proto__" || k === "constructor" || k === "prototype") continue;
          const field = schemaMap.get(k);
          if (field?.type === "secret") {
            if (typeof v === "string" && v.length > 0) curSecret[k] = v.slice(0, 4096);
            else delete curSecret[k];
            continue;
          }
          if (typeof v === "boolean" || (typeof v === "number" && Number.isFinite(v)) || typeof v === "string") {
            if (Object.keys(curPlain).length < MAX_CUSTOM_CONFIG_KEYS || k in curPlain) {
              curPlain[k] = typeof v === "string" ? v.slice(0, 4096) : v;
            }
          } else if (v === null) {
            delete curPlain[k];
          }
        }
        writeJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`, curPlain);
        storage.removeItem(`${PLUGIN_SECRET_STORAGE_PREFIX}${id}`);
        if (Object.keys(curSecret).length > 0) memorySecrets.set(id, curSecret);
        else memorySecrets.delete(id);
        if (nativeBridge?.saveConfig) {
          const b = nativeBridge.saveConfig;
          fireBridge(() => b({ pluginId: id, plain: { ...curPlain }, secrets: { ...curSecret } }));
        }
        notifyOnly();
        return { ...curPlain, ...curSecret } as Record<string, boolean | number | string>;
      }
      const curPlain = readJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`);
      const curSecret: Record<string, unknown> = { ...(memorySecrets.get(id) ?? {}) };
      const fieldMap = new Map(desc.settingsSchema.map((f) => [f.key, f]));
      for (const [k, v] of Object.entries(patch)) {
        const field = fieldMap.get(k);
        if (!field) continue;
        if (field.type === "secret") {
          if (typeof v === "string" && v.length > 0) {
            curSecret[k] = v;
          } else {
            delete curSecret[k];
          }
        } else {
          curPlain[k] = v;
        }
      }
      const clean = sanitizeConfigValue(desc, curPlain, curSecret);
      const nextPlain: Record<string, unknown> = {};
      const nextSecret: Record<string, string> = {};
      for (const field of desc.settingsSchema) {
        if (field.type === "secret") {
          const val = clean[field.key];
          if (typeof val === "string" && val.length > 0) {
            nextSecret[field.key] = val;
          }
        } else {
          nextPlain[field.key] = clean[field.key];
        }
      }
      writeJsonObject(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`, nextPlain);
      // Secrets live exclusively in memory + Rust AEAD `secrets/<id>.enc`, never plaintext localStorage.
      storage.removeItem(`${PLUGIN_SECRET_STORAGE_PREFIX}${id}`);
      if (Object.keys(nextSecret).length > 0) {
        memorySecrets.set(id, nextSecret);
      } else {
        memorySecrets.delete(id);
      }
      if (nativeBridge?.saveConfig) {
        const b = nativeBridge.saveConfig;
        fireBridge(() =>
          b({
            pluginId: id,
            plain: { ...nextPlain },
            secrets: { ...nextSecret },
          })
        );
      }
      notifyOnly();
      return clean;
    },
    resetPluginConfig: (id) => {
      const desc = getOfficialPluginDescriptor(id);
      storage.removeItem(`${PLUGIN_CONFIG_STORAGE_PREFIX}${id}`);
      storage.removeItem(`${PLUGIN_SECRET_STORAGE_PREFIX}${id}`);
      memorySecrets.delete(id);
      if (nativeBridge?.saveConfig) {
        const b = nativeBridge.saveConfig;
        fireBridge(() =>
          b({
            pluginId: id,
            plain: {},
            secrets: {},
          })
        );
      }
      notifyOnly();
      if (!desc) return {};
      return sanitizeConfigValue(desc, {}, {});
    },
  };
}

export const pluginRegistry: PluginRegistryStore = createPluginRegistryStore(
  getBrowserStorage(),
  { profile: getRuntimeBundleProfile() }
);

/**
 * Best-effort hydration from the native desktop plugin host without overwriting
 * explicit user toggles on fresh or browser-only sessions.
 */
export async function hydratePluginRegistryFromNativeHost(api: {
  getSnapshot: () => Promise<NativePluginHostSnapshotLike>;
  getIsolatedConfig?: (
    pluginId: string
  ) => Promise<{ plain?: Record<string, unknown>; secrets?: Record<string, string> }>;
  detectDiskMigrations?: () => Promise<string[]>;
}): Promise<string[]> {
  let diskIds: string[] = [];
  try {
    const snap = await api.getSnapshot();
    pluginRegistry.applyNativeSnapshot(snap);
    if (api.getIsolatedConfig && snap?.state?.plugins) {
      const installedIds = Object.entries(snap.state.plugins)
        .filter(([, entry]) => Boolean(entry?.installed))
        .map(([id]) => id);
      await Promise.allSettled(
        installedIds.map(async (id) => {
          try {
            const cfg = await api.getIsolatedConfig!(id);
            if (cfg && typeof cfg === "object") {
              pluginRegistry.hydratePluginConfig(id, cfg.plain ?? {}, cfg.secrets ?? {});
            }
          } catch {
            // Ignore per-plugin config read failures.
          }
        })
      );
    }
  } catch {
    // Non-Tauri web preview or unavailable IPC.
  }
  if (api.detectDiskMigrations) {
    try {
      const detected = await api.detectDiskMigrations();
      if (Array.isArray(detected)) {
        diskIds = detected.filter((id) => typeof id === "string");
      }
    } catch {
      // Ignore unavailable migration IPC.
    }
  }
  return diskIds;
}

export function usePluginsSnapshot(): PluginsStateDocument {
  return useSyncExternalStore(
    pluginRegistry.subscribe,
    pluginRegistry.getState,
    pluginRegistry.getState
  );
}

export function usePluginEnabled(id: string): boolean {
  return useSyncExternalStore(
    pluginRegistry.subscribe,
    () => pluginRegistry.isPluginEnabled(id),
    () => false
  );
}

export function useInstalledPluginPackageVersion(id: string): string | null {
  return useSyncExternalStore(
    pluginRegistry.subscribe,
    () => pluginRegistry.getInstalledPackageVersion(id),
    () => null
  );
}

export function useEnabledPlugins(
  ctx: PluginPlatformContext
): OfficialPluginDescriptor[] {
  usePluginsSnapshot();
  return pluginRegistry.getEnabledPlugins(ctx);
}

export type PluginGatedWorkspaceSection =
  | "devices"
  | "wall"
  | "stage"
  | "apps"
  | "transfer"
  | "settings"
  | "plugins"
  | "terminal"
  | "assist";

export function resolveActiveSectionForPlugins(
  section: PluginGatedWorkspaceSection,
  enabled: {
    fileTools: boolean;
    appLauncher: boolean;
    screenWall: boolean;
  }
): PluginGatedWorkspaceSection {
  if (section === "transfer" && !enabled.fileTools) return "devices";
  if (section === "apps" && !enabled.appLauncher) return "devices";
  if (section === "wall" && !enabled.screenWall) return "devices";
  return section;
}

export function usePluginConfig(
  id: OfficialPluginId
): Record<string, boolean | number | string> {
  usePluginsSnapshot();
  return pluginRegistry.getPluginConfig(id);
}
