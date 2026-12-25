export type BundleProfileMode = "minimal" | "store" | "offline-full";

export type PluginSlotId =
  | "settings.section"
  | "stage.toolbar"
  | "stage.overlay"
  | "stage.sidebar"
  | "device.action"
  | "nav.workspace"
  | "floating.panel"
  | "theme.pack";

export type PluginSlotActionKind =
  | "open_floating"
  | "open_drawer"
  | "open_modal"
  | "open_workspace"
  | "toggle"
  | "command";

export type PluginSlotPinPriority = "auto" | "primary" | "overflow";

export interface PluginSlotWhenClause {
  session?: "any" | "connected" | "disconnected";
  platforms?: Array<"desktop" | "mobile" | "web">;
  host_os?: Array<"windows" | "macos" | "linux" | "android" | "ios" | "harmony">;
}

export interface PluginSlotUiMeta {
  label: Record<string, string>;
  short_label?: Record<string, string>;
  tooltip?: Record<string, string>;
  icon?: string;
  action?: PluginSlotActionKind;
  order?: number;
  pin_priority?: PluginSlotPinPriority;
  when?: PluginSlotWhenClause;
  floating?: { width?: number; height?: number };
  drawer?: { width?: number };
}

export interface PluginSlotManifestEntry {
  id: string;
  mode?: string;
  entry?: string;
  ui?: PluginSlotUiMeta;
}

export interface CustomPluginSettingOption {
  value: string;
  label?: Record<string, string>;
}

export interface CustomPluginSettingField {
  key: string;
  type: PluginSettingFieldType;
  scope: PluginSettingScope;
  default: boolean | number | string;
  min?: number;
  max?: number;
  step?: number;
  options?: CustomPluginSettingOption[];
  label?: Record<string, string>;
  description?: Record<string, string>;
}

export interface PluginSlotDynamicState {
  label?: Record<string, string> | string;
  tooltip?: Record<string, string> | string;
  badge?: string | number | null;
  active?: boolean;
  disabled?: boolean;
}

export type PluginTrustTier = "official" | "verified" | "local_dev";
export type PluginRuntimeTier = 1 | 2 | 3;
export type PluginTopology = "controller_only" | "host_only" | "dual_peer";
export type PluginCategory = "ops" | "display" | "input" | "security";
export type PluginSettingScope = "controller" | "host" | "shared";
export type PluginSettingFieldType =
  | "boolean"
  | "select"
  | "number"
  | "string"
  | "hotkey"
  | "secret";

export interface PluginSettingOptionDescriptor {
  value: string;
  labelKey: string;
}

export interface PluginSettingFieldDescriptor {
  key: string;
  type: PluginSettingFieldType;
  scope: PluginSettingScope;
  defaultValue: boolean | number | string;
  min?: number;
  max?: number;
  step?: number;
  options?: readonly PluginSettingOptionDescriptor[];
  labelKey: string;
  descKey?: string;
}

export type OfficialPluginId =
  | "kuku.terminal"
  | "kuku.port-mapping"
  | "kuku.mcp-gateway"
  | "kuku.screen-wall"
  | "kuku.file-tools"
  | "kuku.folder-mapping"
  | "kuku.app-launcher"
  | "kuku.vm-kukuvm"
  | "kuku.touch-keymap"
  | "kuku.gamepad-vigem"
  | "kuku.mic-uplink"
  | "kuku.power-control"
  | "kuku.piv-security"
  | "kuku.labs-gfx"
  | "kuku.codec-qos"
  | "kuku.host-totp"
  | "kuku.hotkeys";

export interface OfficialPluginDescriptor {
  id: OfficialPluginId;
  version: string;
  trustTier: PluginTrustTier;
  runtimeTier: PluginRuntimeTier;
  topology: PluginTopology;
  category: PluginCategory;
  titleKey: string;
  descKey: string;
  keywordsKey: string;
  keywords: string;
  supportsWeb: boolean;
  supportsMobile: boolean;
  supportsDesktop: boolean;
  storeBundled: boolean;
  hasRichSettingsPanel: boolean;
  slots: readonly PluginSlotId[];
  permissions: readonly string[];
  settingsSchema: readonly PluginSettingFieldDescriptor[];
}

export interface PluginRuntimeState {
  installed: boolean;
  enabled: boolean;
  version: string;
  source: "bundled" | "market";
  faultCount: number;
  firstFaultAtMs: number;
  quarantined: boolean;
  lastError: string | null;
}

export interface PluginI18nMeta {
  default_locale?: string;
  locales_dir?: string;
  supported_locales?: string[];
}

export interface PluginGuideSectionData {
  id: string;
  title: Record<string, string>;
  body: Record<string, string>;
}

export interface PluginGuideData {
  summary: Record<string, string>;
  sections: PluginGuideSectionData[];
}

export type PluginChangelogItemKind =
  | "feat"
  | "fix"
  | "perf"
  | "security"
  | "docs"
  | "breaking"
  | "chore";

export interface PluginChangelogEntryData {
  version: string;
  date: string;
  changes: Array<{
    type: PluginChangelogItemKind;
    text: Record<string, string>;
  }>;
}

export interface InstalledCustomPluginManifest {
  id: string;
  version: string;
  publisher: string;
  displayName: Record<string, string>;
  description: Record<string, string>;
  category: PluginCategory;
  repositoryUrl?: string;
  supportUrl?: string;
  permissions: string[];
  declaredDomains?: string[];
  slots: PluginSlotManifestEntry[];
  settingsSchema?: CustomPluginSettingField[];
  i18n?: PluginI18nMeta;
  guide?: PluginGuideData;
  changelog?: PluginChangelogEntryData[];
}

export interface PluginsStateDocument {
  schemaVersion: 1;
  profile: BundleProfileMode;
  plugins: Record<string, PluginRuntimeState>;
  customManifests?: Record<string, InstalledCustomPluginManifest>;
  migrationDismissed: boolean;
}

export interface PluginPlatformContext {
  isWebRuntime: boolean;
  isNativeMobilePlatform: boolean;
  bundleProfile?: BundleProfileMode;
  isStoreChannel?: boolean;
}

export interface LegacyMigrationSignals {
  hasCustomShortcutsOrBossKey?: boolean;
  hasPortMappingRules?: boolean;
  hasMcpGatewayEnabled?: boolean;
  hasScreenWallPins?: boolean;
  hasPowerWolOrWebhook?: boolean;
  hasCustomTouchKeymapPlans?: boolean;
  hasHostTotp?: boolean;
  hasHostTotpOrExpertPrefs?: boolean;
  hasCodecQosPrefs?: boolean;
  hasUnattendedPrefs?: boolean;
  hasClipboardFileSyncOrFsScope?: boolean;
  hasVirtualDisplayActive?: boolean;
  hasHybridGfxActive?: boolean;
  hasKuKuVmHosts?: boolean;
}

export interface PluginKeyValueStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem(key: string): void;
}
