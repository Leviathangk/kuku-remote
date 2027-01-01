import {
  buildRemoteComboString,
  CUSTOM_REMOTE_COMBO_KEY_OPTIONS,
  deleteCustomRemoteCombo,
  formatRemoteComboForDisplay,
  MAX_CUSTOM_REMOTE_COMBO_LABEL_LEN,
  MAX_CUSTOM_REMOTE_COMBOS,
  upsertCustomRemoteCombo,
  type RemoteComboModifiers,
} from "../utils/customRemoteCombos";
import {
  classifyRelayPoolGroup,
  groupRelayNodesByPool,
  RELAY_POOL_GROUPS,
  relayPoolShortTag,
  sortRelayNodesByPool,
} from "../utils/relayPoolTier";
import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { SessionPrefsCloudSyncCard } from "./SessionPrefsCloudSyncCard";
import type { SessionPrefsSyncAuthMode } from "../utils/sessionPrefsCloudSync";
import { Slider } from "@/components/ui/slider";
import {
  Activity,
  ArrowUp,
  ChevronDown,
  ChevronsDownUp,
  ChevronsUpDown,
  Cloud,
  Cpu,
  Database,
  EyeOff,
  FolderOpen,
  History,
  KeyRound,
  Keyboard,
  Lock,
  Monitor,
  Network,
  Palette,
  Power,
  Puzzle,
  RefreshCw,
  Route,
  Search,
  Server,
  Shield,
  Terminal,
  UserRound,
  X,
  type LucideIcon,
} from "lucide-react";
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from "@/components/ui/collapsible";
import { Switch } from "@/components/ui/switch";
import type { ReactNode } from "react";
import { ArrowLeft, ChevronRight, Copy, Info, MessageSquare, Plus, ScanLine, ShieldCheck, SlidersHorizontal } from "lucide-react";
import { Alert, AlertDescription, AlertTitle } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import { Card } from "@/components/ui/card";
import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
  type CSSProperties,
} from "react";
import {
  copyTextSafe,
  emitHostEvent,
  hasNativeRuntime,
  isIosClient,
  isWebControllerRuntime,
  listenHostEvent,
  remoteApi,
  triggerHapticSafe,
} from "../api/remote";
import { MoonIcon, SunIcon } from "./Icons";
import { KrSelect } from "./KrSelect";
import { OAuthProviderIcon } from "./OAuthProviderIcon";
import { resolveEffectiveAvatar, UserAvatar } from "./UserAvatar";
import { TotpTwoFactorPanel, type TotpStatusData } from "./TotpTwoFactorPanel";
import { HostConnectionTotpPanel } from "./HostConnectionTotpPanel";
import { ThemePaletteControls } from "../theme/ThemePaletteControls";
import {
  PluginIframeSandbox,
  type PluginIframeSandboxHostContext,
} from "../plugins/PluginIframeSandbox";
import { PluginSlotMount } from "../plugins/PluginSlotMount";
import { resolveIncomingControllerTransport } from "../utils/lanTransport";
import { isLocalMacClient } from "../utils/hidKeyMap";
import { normalizeLocaleCode } from "../i18n/localeUtils";
import { localizeRemoteError } from "../utils/errorLocalizer";
import type { ThemePreferencesV2 } from "../theme/themeEngine";
import { CLOUD_COMPILED_IN, isCloudEnabled } from "../config/cloudFeature";
import {
  OFFICIAL_RELAY_OVERRIDE_ID,
  type AccountSessionView,
  type AgentHostStatusView,
  type BossKeyStatusView,
  type BuildFlavorInfo,
  type ConnectedHostView,
  type ConnectionRouteMode,
  isOAuthRelayEmail,
  type DesktopPermissionStatus,
  type DirectCipherMode,
  type DiscoveredPeer,
  type DynamicNetworkProfile,
  type EntitlementPolicy,
  type HostTotpStatusView,
  type HostVideoAdapterInfo,
  type HostVideoEncoderBackendPref,
  type HostVideoEncoderPreference,
  type KeepAwakeStatus,
  type LinuxPreloginStatus,
  type LocalNetworkProfileOverride,
  type MacosPreloginStatus,
  type MeshNodeSummary,
  type NetworkProxyMode,
  type NetworkProxySettingsView,
  type NetworkProxyTestResult,
  type OfficialRelayNodeCert,
  type PrivateCloudStatusView,
  type PublicChangelogEntry,
  type PublicOAuthProviderBrief,
  type RelayConnectionMode,
  type RelayLinkMode,
  type RelayTransportMode,
  type RemoteMcpGatewayStatus,
  type SecurityAuditRecord,
  type SelfHostedRelayNode,
  type SelfHostedRelayProbeResult,
  type TrustedControllerEntry,
  type UiPreferencesView,
  type WindowsPreloginStatus,
  type VirtualDisplayHostStatus,
} from "../types/remote";
import type { AppLockConfig } from "./MobileAppLockOverlay";
import { APP_LOCK_IDLE_OPTIONS } from "../utils/appLock";
import { AppUpdateCard } from "./UpdateAndAnnouncementCenter";
import { WebLocalStateCard } from "./WebLocalStateCard";
import { HostWolConfigCard } from "./HostWolConfigCard";
import { RemotePowerWebhookSettings } from "./RemotePowerWebhookSettings";
import {
  countActiveDevicePowerWebhooks,
  DEVICE_POWER_WEBHOOK_EVENT,
} from "../utils/devicePowerWebhook";
import {
  AddSelfHostedRelayModal,
  RelayBundleExportModal,
  RelayBundleImportModal,
  SelfHostedRelayQuickDeployCard,
} from "./SelfHostedRelayDeployModal";
import {
  encodeRelayQuickCode,
} from "../utils/relayNodeCode";
import {
  computeToggleLockHideTopBarPatch,
  DEFAULT_WIN_TO_MAC_MODIFIER_MAP,
  detectWinToMacModifierPreset,
  hasDuplicateWinToMacModifierTargets,
  loadPreferredCodec,
  loadStageDisplayPreferencesStore,
  loadStageShortcutPreferences,
  savePreferredCodec,
  saveStageDisplayPreferences,
  saveStageShortcutPreferences,
  loadVideoDecoderMode,
  saveVideoDecoderMode,
  STAGE_DISPLAY_PREFS_STORAGE_KEY,
  STAGE_DISPLAY_PREFS_SYNC_EVENT,
  STAGE_PREFS_STORAGE_KEY,
  STAGE_PREFS_SYNC_EVENT,
  WIN_TO_MAC_MODIFIER_PRESETS,
  type DesktopMultiDisplayOpenMode,
  type DesktopStageWindowMode,
  type FitWindowDisplayTarget,
  type MacModifierTarget,
  type MacWinKeymapMode,
  type MobileStageOrientationMode,
  type PreferredVideoCodec,
  type SmartClipboardWindowMinutes,
  type StageShortcutPreferences,
  type StageTopBarMode,
  type VideoDecoderMode,
  type WinToMacModifierMap,
} from "../utils/stageViewportPreferences";
import {
  buildDesktopSettingsOutline,
  getPrivateNetDisclosureIds,
  normalizeCleanSettingsMenu,
  resolveActiveOutlineSection,
  searchSettingsCatalog,
  type CleanSettingsMenuSection,
  type SettingsOutlineFlags,
  type SettingsOutlineIcon,
  type SettingsOutlineItem,
  type SettingsSearchResult,
} from "../utils/settingsOutline";
import {
  isStorePluginChannel,
  useEnabledPlugins,
  usePluginsSnapshot,
} from "../plugins/pluginRegistry";
import { PluginSettingsSchemaForm } from "../plugins/PluginSettingsSchemaForm";
import { PluginSlotErrorBoundary } from "../plugins/PluginSlotHost";
import {
  captureCustomShortcutFromEvent,
  CUSTOM_STAGE_SHORTCUT_ACTIONS,
  DEFAULT_CUSTOM_STAGE_SHORTCUTS,
  findCustomShortcutConflict,
  formatCustomShortcutForDisplay,
  hasCustomStageShortcutChanges,
  type CustomStageShortcutAction,
} from "../utils/customShortcuts";
import {
  HOST_GUARD_HIDE_PAUSE_BTN_STORAGE_KEY,
  HOST_GUARD_PREFS_EVENT,
  HOST_GUARD_PREFS_LOCAL_EVENT,
  readHideGuardPauseHostBtn,
  writeHideGuardPauseHostBtn,
  type HostGuardPreferencesPayload,
} from "../utils/hostGuardPreferences";
import {
  loadCorePeripheralPreferences,
  saveCorePeripheralPreferences,
  type CorePeripheralPreferences,
} from "../utils/corePeripheralPreferences";
import {
  formatGamepadButtons,
  readHtml5GamepadSnapshot,
  VIGEMBUS_DOWNLOAD_URL,
  type GamepadWireSnapshot,
} from "../utils/gamepadBridge";
import type { GamepadDriverInstallStatus, GamepadHostCapabilities } from "../types/remote";

export type SettingsMenuSection =
  | CleanSettingsMenuSection
  | "private_net"
  | "permissions"
  | "shortcuts"
  | "about";

interface SettingsCenterViewProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  isMobile: boolean;
  macOverlay?: boolean;
  announcementsButton: ReactNode;
  initialMenuSection?: SettingsMenuSection;
  initialMenuSeq?: number;
  onCloseSettings?: () => void;
  onOpenPlugins?: () => void;
  sandboxHostContext?: PluginIframeSandboxHostContext;
  account: AccountSessionView | null;
  policy: EntitlementPolicy | undefined;
  flavorInfo: BuildFlavorInfo | null;
  privateCloud: PrivateCloudStatusView | null;
  privateNodeInput?: string;
  setPrivateNodeInput?: (val: string) => void;
  privateKeyInput?: string;
  setPrivateKeyInput?: (val: string) => void;
  privateBusy?: boolean;
  onSavePrivateCloud?: () => void;
  onClearPrivateCloud?: () => void;
  onCopyPeerId?: (code: string) => void;
  onOpenAddPeerModal?: () => void;
  agentHostStatus: AgentHostStatusView | null;
  desktopPermissions?: DesktopPermissionStatus | null;
  cloudNodes?: MeshNodeSummary[];
  hosts?: ConnectedHostView[];
  discovered?: DiscoveredPeer[];
  onSaveDeviceName?: (deviceName: string | null) => void;
  onRefreshMyDevices?: () => void;
  onRemoteSignOutDevice?: (deviceId: string, lanAddrs: string[], displayName: string) => void;
  agentPinDraft: string;
  setAgentPinDraft: (val: string) => void;
  language: string;
  setLanguage: (code: string) => void;
  locales: Array<{ code: string; nativeName: string }>;
  theme: "dark" | "light";
  setTheme: (next: "dark" | "light") => void;
  themePrefs?: ThemePreferencesV2;
  onChangeThemePrefs?: (next: ThemePreferencesV2) => void;
  officialNodes: OfficialRelayNodeCert[];
  selectedOfficialNodeId: string;
  setSelectedOfficialNodeId: (val: string) => void;
  onRefreshOfficialNodes?: () => void;
  selfHostedNodes: SelfHostedRelayNode[];
  selectedSelfHostedId: string;
  setSelectedSelfHostedId: (val: string) => void;
  appLockConfig: AppLockConfig;
  onOpenAppLockSetup: () => void;
  onUpdateAppLockConfig?: (patch: Partial<AppLockConfig>) => void;
  onLockNow: () => void;
  onOpenQrScanner: () => void;
  onOpenAuthModal: (mode: "qr" | "login" | "register") => void;
  onOpenAccountManage: () => void;
  onOpenEmailBind?: (info?: {
    hasPassword?: boolean;
    totpEnabled?: boolean;
    isRelayEmail?: boolean;
    emailOtpRequired?: boolean;
  }) => void;
  oauthRefreshNonce?: number;
  onSignOut: () => void;
  onEmergencyStopAgent: () => void;
  onDisconnectActiveAgent?: () => void;
  onResumeAgentHost: () => void;
  onUpdateHostPreferences?: (opts: {
    rememberHostingState?: boolean;
    launchAtLogin?: boolean;
    closeToTray?: boolean;
    silentAutostart?: boolean;
    lanOnlyMode?: boolean;
    lanAllowOverlayMesh?: boolean;
    guardBannerMode?: string;
    mobileGuardOverlayMode?: string;
  }) => void;
  onOpenMobileAutostartWizard?: () => void;
  onRequestCapturePerm: (kind?: "screen" | "all") => void;
  requestingCapturePerm?: boolean;
  onOpenA11yWizard: () => void;
  onOpenRestrictedSettings: () => void;
  onOpenHarmonyPureMode?: () => void;
  onRequestWindowsFirewall?: () => void;
  onRequestWindowsAdmin?: () => void;
  onSaveAgentPin: (pin: string | null) => void;
  onUpdateSecurityOptions: (opts: {
    dynamicTokenEnabled?: boolean;
    manualApprovalEnabled?: boolean;
    requireVerifyForSameAccount?: boolean;
    lanOnlyMode?: boolean;
    lanAllowOverlayMesh?: boolean;
  }) => void;
  onSetAgentOnlyMode?: (
    enabled: boolean,
    unlockPin?: string | null
  ) => Promise<void> | void;
  onUpdateTerminalAndMcpOptions?: (opts: {
    allowRemoteTerminal?: boolean;
    allowGuestPowerControl?: boolean;
    mcpAllowed?: boolean;
    mcpAllowTerminalExec?: boolean;
    mcpAllowFileRead?: boolean;
    mcpAllowFileWrite?: boolean;
    mcpAllowScreenCapture?: boolean;
    mcpAllowGuiInput?: boolean;
    filesystemScope?: string;
  }) => void;
  onUpdatePortMappingOptions?: (opts: {
    allowPortMapping?: boolean;
    portMappingScope?: string;
  }) => Promise<void> | void;
  onRotateDynamicToken: () => void;
  onCopyDynamicToken: (token: string) => void;
  onRefreshAgentStatus: () => void;
  onRefreshAgentHostStatus?: () => void;
  onResetMacosTcc?: () => void;
  onRelaunchApp?: () => void;
  onRemoveSelfHostedRelay: (id: string) => void;
  onUpdateSelfHostedRelayLinkMode?: (id: string, linkMode: RelayLinkMode) => void;
  onUpdateSelfHostedRelay?: (params: {
    id: string;
    name?: string;
    wsUrl?: string;
    accessToken?: string | null;
    clearAccessToken?: boolean;
    serverPubkeyHex?: string | null;
    connectionMode?: RelayConnectionMode;
    linkMode?: RelayLinkMode;
  }) => Promise<void> | void;
  onAddSelfHostedRelay?: (params: {
    name: string;
    wsUrl: string;
    accessToken: string;
    serverPubkeyHex: string;
    linkMode: RelayLinkMode;
    connectionMode: RelayConnectionMode;
  }) => Promise<SelfHostedRelayNode | void>;
  onImportRelayBundleCode?: (
    code: string,
    passphrase?: string | null
  ) => Promise<SelfHostedRelayNode[]>;
  onExportRelayBundleCode?: (
    ids: string[],
    passphrase?: string | null
  ) => Promise<string>;
  relaySyncEnabled?: boolean;
  relaySyncIncludeKeys?: boolean;
  hasRelaySyncPassphrase?: boolean;
  cloudE2eeNeedsUnlock?: boolean;
  hasCloudRelaySyncEnvelope?: boolean;
  onUpdateRelaySyncSettings?: (opts: {
    enabled?: boolean;
    includeKeys?: boolean;
    passphrase?: string | null;
    wipeCloudCopy?: boolean;
  }) => Promise<void> | void;
  onUnlockCloudRelaySync?: (passphrase: string) => Promise<boolean>;
  sessionPrefsSyncEnabled?: boolean;
  sessionPrefsSyncAuthMode?: SessionPrefsSyncAuthMode;
  sessionPrefsSyncNeedsUnlock?: boolean;
  hasCloudSessionPrefsEnvelope?: boolean;
  hasSessionPrefsSyncPassphrase?: boolean;
  onEnableSessionPrefsSyncWithTotp?: (opts: {
    code?: string;
    recoveryCode?: string;
  }) => Promise<boolean>;
  onUpdateSessionPrefsSyncWithPassphrase?: (opts: {
    enabled: boolean;
    passphrase?: string | null;
    wipeCloudCopy?: boolean;
    rekey?: boolean;
  }) => Promise<boolean>;
  onUnlockSessionPrefsSync?: (passphrase: string) => Promise<boolean>;
  onDisableSessionPrefsSync?: (opts?: { wipeCloudCopy?: boolean }) => Promise<void>;
  powerWebhookSyncEnabled?: boolean;
  powerWebhookSyncNeedsUnlock?: boolean;
  hasCloudPowerWebhookEnvelope?: boolean;
  onUpdatePowerWebhookCloudSync?: (opts: {
    enabled: boolean;
    passphrase?: string | null;
    wipeCloudCopy?: boolean;
  }) => Promise<boolean>;
  onUnlockPowerWebhookCloudSync?: (passphrase: string) => Promise<boolean>;
  onShowToast?: (msg: string) => void;
  onOpenAddModal: () => void;
  onOpenAboutFeedback?: (
    tab: "about" | "feedback" | "history",
    options?: { focusChangelog?: boolean }
  ) => void;
  settingsBackHandlerRef?: React.MutableRefObject<(() => boolean) | null>;
  settingsResetRootRef?: React.MutableRefObject<(() => void) | null>;
  localAvatar?: string;
  onOpenAvatarPicker?: () => void;
  clipboardFileSyncEnabled?: boolean;
  onChangeClipboardFileSyncEnabled?: (enabled: boolean) => void;
  hybridGfxEnabled?: boolean;
  onChangeHybridGfxEnabled?: (enabled: boolean) => void;
  hostHybridGfxAllowed?: boolean;
  onChangeHostHybridGfxAllowed?: (allow: boolean) => void;
}

function formatTokenCountdown(expiresAtMs?: number): string {
  if (!expiresAtMs) return "05:00";
  const sec = Math.max(0, Math.ceil((expiresAtMs - Date.now()) / 1000));
  const m = Math.floor(sec / 60);
  const s = sec % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

function formatDynamicTokenDisplay(raw: string): string {
  const clean = raw.trim();
  if (clean.length === 6) {
    return `${clean.slice(0, 3)} ${clean.slice(3)}`;
  }
  if (clean.length === 8) {
    return `${clean.slice(0, 4)}-${clean.slice(4)}`;
  }
  return clean;
}

const LAN_BITRATE_KBPS_RANGE: readonly [number, number] = [1500, 100000];
const WAN_BITRATE_KBPS_RANGE: readonly [number, number] = [1000, 80000];
const RELAY_BITRATE_KBPS_RANGE: readonly [number, number] = [800, 50000];

function formatKbpsAsMbps(kbps?: number | null): string {
  if (typeof kbps !== "number" || !Number.isFinite(kbps) || kbps <= 0) return "";
  const mbps = kbps / 1000;
  return Number.isInteger(mbps) ? String(mbps) : mbps.toFixed(1).replace(/\.0$/, "");
}

function parseBitrateMbpsDraft(
  raw: string,
  [minKbps, maxKbps]: readonly [number, number]
): { ok: true; kbps: number | null } | { ok: false } {
  const trimmed = raw.trim();
  if (!trimmed) return { ok: true, kbps: null };
  const num = Number(trimmed);
  if (!Number.isFinite(num) || num <= 0) return { ok: false };
  const clamped = Math.min(maxKbps, Math.max(minKbps, Math.round(num * 1000)));
  return { ok: true, kbps: clamped };
}

let bossKeyRecordingActive = false;

export function isBossKeyRecordingActive(): boolean {
  return bossKeyRecordingActive;
}

function isMobileClientPlatform(flavorInfo?: BuildFlavorInfo | null): boolean {
  if (
    flavorInfo?.os_platform === "macos" ||
    flavorInfo?.os_platform === "windows" ||
    flavorInfo?.os_platform === "linux"
  ) {
    return false;
  }
  if (
    flavorInfo?.os_platform === "android" ||
    flavorInfo?.os_platform === "ios" ||
    flavorInfo?.os_platform === "harmonyos"
  ) {
    return true;
  }
  if (typeof window === "undefined") return false;
  return (
    isIosClient() ||
    /android|iphone|ipad|openharmony.*(phone|tablet)|harmonyos.*mobile/i.test(
      navigator.userAgent
    )
  );
}

interface OAuthBindingEntryCompat {
  id?: string;
  provider_code?: string;
  providerCode?: string;
  provider_subject?: string;
  providerSubject?: string;
  provider_username?: string;
  providerUsername?: string;
  provider_email?: string;
  providerEmail?: string;
}

interface OAuthProviderCompat extends Partial<PublicOAuthProviderBrief> {
  code?: string;
  name?: string;
  provider_name?: string;
}

interface OAuthIdentitiesSnapshotCompat {
  providers?: OAuthProviderCompat[];
  bindings?: OAuthBindingEntryCompat[];
  has_password?: boolean;
  hasPassword?: boolean;
  email?: string | null;
  is_oauth_relay_email?: boolean;
  isOauthRelayEmail?: boolean;
  email_otp_required?: boolean;
  emailOtpRequired?: boolean;
  totp_enabled?: boolean;
  totpEnabled?: boolean;
}

interface OAuthBindStartResponseCompat {
  authorize_url: string;
  state: string;
  expires_in_secs?: number;
}

interface OAuthBindStatusResponseCompat {
  status: "pending" | "success" | "error" | string;
  provider?: string | null;
  error?: string | null;
}

interface OAuthBindRemoteApiCompat {
  listMyOAuthIdentities: () => Promise<OAuthIdentitiesSnapshotCompat>;
  startOAuthBindFlow: (providerCode: string) => Promise<OAuthBindStartResponseCompat>;
  pollOAuthBindStatus: (state: string) => Promise<OAuthBindStatusResponseCompat>;
  unbindOAuthIdentity: (providerCode: string) => Promise<unknown>;
}

function maskOAuthSubject(raw?: string | null): string {
  const s = (raw ?? "").trim();
  if (!s) return "";
  if (s.length <= 6) return `${s.slice(0, 2)}***`;
  return `${s.slice(0, 3)}***${s.slice(-3)}`;
}

const oauthBindApi = remoteApi as unknown as Partial<OAuthBindRemoteApiCompat>;

function renderOutlineIcon(icon: SettingsOutlineIcon) {
  const cls = "ku-settings-toc-icon size-3.5 shrink-0";
  switch (icon) {
    case "palette":
      return <Palette className={cls} />;
    case "sliders":
      return <SlidersHorizontal className={cls} />;
    case "keyboard":
      return <Keyboard className={cls} />;
    case "eye-off":
      return <EyeOff className={cls} />;
    case "activity":
      return <Activity className={cls} />;
    case "database":
      return <Database className={cls} />;
    case "cloud":
      return <Cloud className={cls} />;
    case "route":
      return <Route className={cls} />;
    case "network":
      return <Network className={cls} />;
    case "lock":
      return <Lock className={cls} />;
    case "shield":
      return <Shield className={cls} />;
    case "folder":
      return <FolderOpen className={cls} />;
    case "key":
      return <KeyRound className={cls} />;
    case "terminal":
      return <Terminal className={cls} />;
    case "server":
      return <Server className={cls} />;
    case "cpu":
      return <Cpu className={cls} />;
    case "refresh":
      return <RefreshCw className={cls} />;
    case "info":
      return <Info className={cls} />;
    case "history":
      return <History className={cls} />;
    case "user":
      return <UserRound className={cls} />;
    case "monitor":
      return <Monitor className={cls} />;
    case "power":
      return <Power className={cls} />;
  }
}

function SettingsDisclosure({ icon: Icon, title, hint, children, defaultOpen, id, open: controlledOpen, onOpenChange, flashing }: {
  icon: LucideIcon;
  title: string;
  hint: string;
  children: ReactNode;
  defaultOpen?: boolean;
  id?: string;
  open?: boolean;
  onOpenChange?: (next: boolean) => void;
  flashing?: boolean;
}) {
  const [uncontrolledOpen, setUncontrolledOpen] = useState(Boolean(defaultOpen));
  const userToggledRef = useRef(false);
  const prevDefaultOpenRef = useRef(Boolean(defaultOpen));
  const isControlled = controlledOpen !== undefined;
  const open = isControlled ? controlledOpen : uncontrolledOpen;

  useEffect(() => {
    const nextDefault = Boolean(defaultOpen);
    if (!isControlled && !prevDefaultOpenRef.current && nextDefault && !userToggledRef.current) {
      setUncontrolledOpen(true);
    }
    prevDefaultOpenRef.current = nextDefault;
  }, [defaultOpen, isControlled]);

  return <Collapsible
    id={id}
    data-settings-anchor={id}
    data-flash={flashing ? "true" : undefined}
    open={open}
    onOpenChange={(next) => {
      userToggledRef.current = true;
      if (isControlled) {
        onOpenChange?.(next);
      } else {
        setUncontrolledOpen(next);
      }
    }}
    className="rounded-xl border border-border"
  >
    <CollapsibleTrigger asChild>
      <Button type="button" variant="ghost" className="group h-auto w-full justify-start gap-4 rounded-xl px-5 py-5 text-left whitespace-normal">
        <Icon className="size-5 text-muted-foreground" />
        <span className="grid min-w-0 flex-1 gap-1">
          <span className="text-sm font-semibold">{title}</span>
          <span className="text-[13px] font-normal text-muted-foreground">{hint}</span>
        </span>
        <ChevronDown className="text-muted-foreground group-data-[state=open]:rotate-180" />
      </Button>
    </CollapsibleTrigger>
    <CollapsibleContent forceMount className="border-t border-border data-[state=closed]:hidden">
      {children}
    </CollapsibleContent>
  </Collapsible>;
}

export function SettingsCenterView(props: SettingsCenterViewProps) {
  const {
    t,
    isMobile,
    initialMenuSection = "general",
    initialMenuSeq = 0,
    onCloseSettings,
    account,
    flavorInfo,
    privateCloud,
    onCopyPeerId,
    onClearPrivateCloud,
    onOpenAddPeerModal,
    agentHostStatus,
    desktopPermissions,
    cloudNodes = [],
    hosts = [],
    discovered = [],
    onSaveDeviceName,
    onRefreshMyDevices,
    onRemoteSignOutDevice,
    agentPinDraft,
    setAgentPinDraft,
    language,
    setLanguage,
    locales,
    theme,
    setTheme,
    officialNodes,
    selectedOfficialNodeId,
    setSelectedOfficialNodeId,
    onRefreshOfficialNodes,
    selfHostedNodes,
    selectedSelfHostedId,
    setSelectedSelfHostedId,
    appLockConfig,
    onOpenAppLockSetup,
    onUpdateAppLockConfig,
    onLockNow,
    onOpenQrScanner,
    onOpenAuthModal,
    onOpenAccountManage,
    onOpenEmailBind,
    oauthRefreshNonce = 0,
    onSignOut,
    onEmergencyStopAgent,
    onDisconnectActiveAgent,
    onResumeAgentHost,
    onUpdateHostPreferences,
    onOpenMobileAutostartWizard,
    onRequestCapturePerm,
    requestingCapturePerm = false,
    onOpenA11yWizard,
    onOpenRestrictedSettings,
    onOpenHarmonyPureMode,
    onRequestWindowsFirewall,
    onRequestWindowsAdmin,
    onSaveAgentPin,
    onUpdateSecurityOptions,
    onSetAgentOnlyMode,
    onRotateDynamicToken,
    onCopyDynamicToken,
    onRefreshAgentStatus,
    onRefreshAgentHostStatus,
    onResetMacosTcc,
    onRelaunchApp,
    onRemoveSelfHostedRelay,
    onUpdateSelfHostedRelayLinkMode,
    onUpdateSelfHostedRelay,
    onAddSelfHostedRelay,
    onImportRelayBundleCode,
    onExportRelayBundleCode,
    relaySyncEnabled = false,
    relaySyncIncludeKeys = false,
    hasRelaySyncPassphrase = false,
    cloudE2eeNeedsUnlock = false,
    hasCloudRelaySyncEnvelope = false,
    onUpdateRelaySyncSettings,
    onUnlockCloudRelaySync,
    sessionPrefsSyncEnabled = false,
    sessionPrefsSyncAuthMode = "passphrase",
    sessionPrefsSyncNeedsUnlock = false,
    hasCloudSessionPrefsEnvelope = false,
    hasSessionPrefsSyncPassphrase = false,
    onEnableSessionPrefsSyncWithTotp,
    onUpdateSessionPrefsSyncWithPassphrase,
    onUnlockSessionPrefsSync,
    onDisableSessionPrefsSync,
    powerWebhookSyncEnabled = false,
    powerWebhookSyncNeedsUnlock = false,
    hasCloudPowerWebhookEnvelope = false,
    onUpdatePowerWebhookCloudSync,
    onUnlockPowerWebhookCloudSync,
    onShowToast,
    onOpenAddModal,
    onOpenAboutFeedback,
    settingsBackHandlerRef,
    settingsResetRootRef,
    localAvatar = "",
    onOpenAvatarPicker,
    clipboardFileSyncEnabled = false,
    onChangeClipboardFileSyncEnabled,
    hybridGfxEnabled = false,
    onChangeHybridGfxEnabled,
    hostHybridGfxAllowed = true,
    onChangeHostHybridGfxAllowed,
  } = props;

  const cloudEnabled = CLOUD_COMPILED_IN && isCloudEnabled(flavorInfo);
  const isNativeMobilePlatform = isMobileClientPlatform(flavorInfo);
  const isStoreChannel = isStorePluginChannel();
  const pluginSnapshot = usePluginsSnapshot();
  const enabledPlugins = useEnabledPlugins({
    isWebRuntime: isWebControllerRuntime(),
    isNativeMobilePlatform,
    isStoreChannel,
  });
  const customSettingsPluginCount = useMemo(() => {
    if (isStoreChannel || !pluginSnapshot.customManifests) return 0;
    let count = 0;
    for (const [pid, st] of Object.entries(pluginSnapshot.plugins)) {
      if (!st.installed || !st.enabled || st.quarantined) continue;
      if (pluginSnapshot.customManifests[pid]?.slots.some((s) => s.id === "settings.section")) {
        count += 1;
      }
    }
    return count;
  }, [isStoreChannel, pluginSnapshot]);
  const hasEnabledPlugins = enabledPlugins.length > 0 || customSettingsPluginCount > 0;
  const safeInitialMenu: SettingsMenuSection =
    isMobile && initialMenuSection === "about"
      ? "about"
      : normalizeCleanSettingsMenu(
          initialMenuSection === "account" && !cloudEnabled ? "display" : initialMenuSection,
          hasEnabledPlugins
        );
  const [activeMenu, setActiveMenu] = useState<SettingsMenuSection>(safeInitialMenu);
  const [corePeripheralPrefs, setCorePeripheralPrefs] = useState<CorePeripheralPreferences>(() =>
    loadCorePeripheralPreferences()
  );
  const updateCorePeripheralPrefs = useCallback((patch: Partial<CorePeripheralPreferences>) => {
    setCorePeripheralPrefs(saveCorePeripheralPreferences(patch));
  }, []);
  const [hostGamepadCaps, setHostGamepadCaps] = useState<GamepadHostCapabilities | null>(null);
  const [gamepadInstallStatus, setGamepadInstallStatus] = useState<GamepadDriverInstallStatus | null>(
    null
  );
  const [localGamepadDiag, setLocalGamepadDiag] = useState<GamepadWireSnapshot | null>(null);
  const [gamepadProbeBusy, setGamepadProbeBusy] = useState(false);

  const refreshHostGamepadCaps = useCallback(async (force = false) => {
    if (isWebControllerRuntime()) return;
    setGamepadProbeBusy(true);
    try {
      const [caps, installSt] = await Promise.all([
        remoteApi.getGamepadHostCapabilities(force),
        remoteApi.getGamepadDriverInstallStatus().catch(() => null),
      ]);
      setHostGamepadCaps(caps);
      if (installSt) setGamepadInstallStatus(installSt);
    } catch {
      // Ignore on unsupported runtimes
    } finally {
      setGamepadProbeBusy(false);
    }
  }, []);

  const startLocalGamepadDriverInstall = useCallback(async () => {
    if (isWebControllerRuntime()) return;
    try {
      const st = await remoteApi.installLocalGamepadDriver();
      setGamepadInstallStatus(st);
      if (st.driver_ready) {
        void refreshHostGamepadCaps(true);
      }
    } catch {
      // Ignore on unsupported runtimes
    }
  }, [refreshHostGamepadCaps]);

  useEffect(() => {
    if (activeMenu !== "display") return;
    void refreshHostGamepadCaps(false);
    let cancelled = false;
    let lastNativeAt = 0;
    let unlistenInstall: (() => void) | undefined;

    if (!isWebControllerRuntime()) {
      void listenHostEvent<GamepadDriverInstallStatus>("gamepad-driver-install-progress", (ev) => {
        if (cancelled || !ev.payload) return;
        setGamepadInstallStatus(ev.payload);
        if (ev.payload.driver_ready) {
          void refreshHostGamepadCaps(true);
        }
      }).then((fn) => {
        if (cancelled) fn();
        else unlistenInstall = fn;
      });
    }

    const onNativeSnap = (ev: Event) => {
      const detail = (ev as CustomEvent<GamepadWireSnapshot | null>).detail;
      lastNativeAt = performance.now();
      setLocalGamepadDiag(detail && detail.connected ? detail : null);
    };
    window.addEventListener("kuku-native-gamepad-snapshot", onNativeSnap);

    const pollOnce = () => {
      if (cancelled) return;
      if (flavorInfo?.os_platform === "macos" && !isWebControllerRuntime()) {
        remoteApi
          .pollLocalNativeGamepad()
          .then((res) => {
            if (cancelled) return;
            if (res && res.connected) {
              lastNativeAt = performance.now();
              setLocalGamepadDiag({
                connected: true,
                name: res.name || "Gamepad",
                source: "macos-native",
                vendorId: res.vendor_id,
                productId: res.product_id,
                buttons: res.buttons >>> 0,
                lx: res.lx | 0,
                ly: res.ly | 0,
                rx: res.rx | 0,
                ry: res.ry | 0,
                lt: res.lt & 0xffff,
                rt: res.rt & 0xffff,
              });
              return;
            }
            const html5 = readHtml5GamepadSnapshot();
            setLocalGamepadDiag(html5);
          })
          .catch(() => {
            if (!cancelled) setLocalGamepadDiag(readHtml5GamepadSnapshot());
          });
      } else if (performance.now() - lastNativeAt > 2000) {
        setLocalGamepadDiag(readHtml5GamepadSnapshot());
      }
    };
    pollOnce();
    const timer = window.setInterval(pollOnce, 120);
    return () => {
      cancelled = true;
      unlistenInstall?.();
      window.removeEventListener("kuku-native-gamepad-snapshot", onNativeSnap);
      window.clearInterval(timer);
    };
  }, [activeMenu, flavorInfo?.os_platform, refreshHostGamepadCaps]);
  const [addSelfHostedModalOpen, setAddSelfHostedModalOpen] = useState(false);
  const [importRelayModalOpen, setImportRelayModalOpen] = useState(false);
  const [exportRelayModalOpen, setExportRelayModalOpen] = useState(false);
  const [exportSelectedNodeIds, setExportSelectedNodeIds] = useState<string[] | null>(null);
  const [editingKeyNodeId, setEditingKeyNodeId] = useState<string | null>(null);
  const [editingKeyDraft, setEditingKeyDraft] = useState<string>("");
  const [editingNameDraft, setEditingNameDraft] = useState<string>("");
  const [editingWsUrlDraft, setEditingWsUrlDraft] = useState<string>("");
  const [editingPubkeyDraft, setEditingPubkeyDraft] = useState<string>("");
  const [probingNodeId, setProbingNodeId] = useState<string | null>(null);
  const [probeResultsByNodeId, setProbeResultsByNodeId] = useState<
    Record<string, { probe?: SelfHostedRelayProbeResult; error?: string }>
  >({});
  const [syncPassphraseDraft, setSyncPassphraseDraft] = useState<string>("");
  const [unlockPassphraseDraft, setUnlockPassphraseDraft] = useState<string>("");
  const [unlockBusy, setUnlockBusy] = useState<boolean>(false);
  const [hideGuardPauseHostBtn, setHideGuardPauseHostBtn] = useState<boolean>(() =>
    readHideGuardPauseHostBtn()
  );
  const [agentOnlyBusy, setAgentOnlyBusy] = useState(false);
  const [agentOnlyUnlockOpen, setAgentOnlyUnlockOpen] = useState(false);
  const [agentOnlyUnlockPin, setAgentOnlyUnlockPin] = useState("");
  const [agentOnlyUnlockError, setAgentOnlyUnlockError] = useState<string | null>(null);
  const [mobileSubpage, setMobileSubpage] = useState<SettingsMenuSection | null>(() =>
    isMobile && props.initialMenuSection
      ? props.initialMenuSection === "about"
        ? "about"
        : normalizeCleanSettingsMenu(
            props.initialMenuSection === "account" && !cloudEnabled
              ? "display"
              : props.initialMenuSection,
            hasEnabledPlugins
          )
      : null
  );
  const [exitingMobileSubpage, setExitingMobileSubpage] = useState<SettingsMenuSection | null>(
    null
  );
  const [meNavMotion, setMeNavMotion] = useState<"idle" | "push" | "pop">("idle");
  const meMotionTimerRef = useRef<number | null>(null);
  useEffect(() => {
    return () => {
      if (meMotionTimerRef.current !== null) {
        window.clearTimeout(meMotionTimerRef.current);
      }
    };
  }, []);
  const discoveredById = useMemo(() => {
    const map = new Map<string, DiscoveredPeer>();
    for (const p of discovered) {
      if (p.beacon.host_id) {
        map.set(p.beacon.host_id, p);
      }
    }
    return map;
  }, [discovered]);
  const isBoundDeviceOnline = useCallback(
    (dev: MeshNodeSummary) => {
      const liveConn = hosts.find((h) => h.host_id === dev.device_id && h.connected);
      const lanPeer = discoveredById.get(dev.device_id);
      return Boolean(dev.online || liveConn || (lanPeer && lanPeer.beacon.krp_port > 0));
    },
    [hosts, discoveredById]
  );
  const lastAccountRefreshRef = useRef(0);
  useEffect(() => {
    if (!account?.signed_in || !onRefreshMyDevices) return;
    if (isMobile && mobileSubpage !== "account") return;
    const now = Date.now();
    if (now - lastAccountRefreshRef.current < 4000) return;
    lastAccountRefreshRef.current = now;
    onRefreshMyDevices();
  }, [account?.signed_in, isMobile, mobileSubpage, onRefreshMyDevices]);
  const edgeSwipeStartRef = useRef<{ x: number; y: number } | null>(null);

  useEffect(() => {
    if (!agentHostStatus?.agent_only_mode_enabled) {
      setAgentOnlyUnlockOpen(false);
      setAgentOnlyUnlockPin("");
      setAgentOnlyUnlockError(null);
    }
  }, [agentHostStatus?.agent_only_mode_enabled]);

  useEffect(() => {
    const syncPref = () => {
      setHideGuardPauseHostBtn(readHideGuardPauseHostBtn());
    };
    const onStorage = (ev: StorageEvent) => {
      if (!ev.key || ev.key === HOST_GUARD_HIDE_PAUSE_BTN_STORAGE_KEY) {
        syncPref();
      }
    };
    const onLocal = (ev: Event) => {
      const detail = (ev as CustomEvent<HostGuardPreferencesPayload>).detail;
      if (typeof detail?.hidePauseHostBtn === "boolean") {
        setHideGuardPauseHostBtn(detail.hidePauseHostBtn);
      } else {
        syncPref();
      }
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener(HOST_GUARD_PREFS_LOCAL_EVENT, onLocal);
    let unlistenTauri: (() => void) | undefined;
    void listenHostEvent<HostGuardPreferencesPayload>(HOST_GUARD_PREFS_EVENT, (ev) => {
      if (typeof ev.payload?.hidePauseHostBtn === "boolean") {
        setHideGuardPauseHostBtn(ev.payload.hidePauseHostBtn);
      } else {
        syncPref();
      }
    }).then((fn) => {
      unlistenTauri = fn;
    });
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener(HOST_GUARD_PREFS_LOCAL_EVENT, onLocal);
      unlistenTauri?.();
    };
  }, []);

  const handleToggleHideGuardPauseHostBtn = (nextHide: boolean) => {
    setHideGuardPauseHostBtn(nextHide);
    writeHideGuardPauseHostBtn(nextHide);
    void emitHostEvent<HostGuardPreferencesPayload>(HOST_GUARD_PREFS_EVENT, {
      hidePauseHostBtn: nextHide,
    }).catch(() => {});
  };

  useEffect(() => {
    const resolved: SettingsMenuSection =
      isMobile && initialMenuSection === "about"
        ? "about"
        : normalizeCleanSettingsMenu(
            initialMenuSection === "account" && !cloudEnabled ? "display" : initialMenuSection,
            hasEnabledPlugins
          );
    setActiveMenu(resolved);
    if (!isMobile && initialMenuSection === "shortcuts") {
      window.requestAnimationFrame(() => {
        window.requestAnimationFrame(() => {
          document.getElementById("sec-shortcuts-custom")?.scrollIntoView({
            behavior: "smooth",
            block: "start",
          });
        });
      });
    }
    setMobileSubpage(
      isMobile && props.initialMenuSection
        ? props.initialMenuSection === "about"
          ? "about"
          : normalizeCleanSettingsMenu(
              props.initialMenuSection === "account" && !cloudEnabled
                ? "display"
                : props.initialMenuSection,
              hasEnabledPlugins
            )
        : null
    );
  }, [initialMenuSection, initialMenuSeq, isMobile, props.initialMenuSection, cloudEnabled, hasEnabledPlugins]);

  useEffect(() => {
    if (isMobile || !onCloseSettings) return;
    const handleKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape" || ev.defaultPrevented) return;
      if (addSelfHostedModalOpen || importRelayModalOpen || exportRelayModalOpen) return;
      if (
        document.querySelector(
          '.kr-modal-backdrop, .kr-pro-popover, .kr-pro-dropdown, .kr-kuku-sheet, [role="dialog"], [aria-modal="true"]'
        )
      ) {
        return;
      }
      const active = document.activeElement as HTMLElement | null;
      if (active) {
        const tag = active.tagName;
        if (
          tag === "INPUT" ||
          tag === "TEXTAREA" ||
          tag === "SELECT" ||
          active.isContentEditable ||
          active.closest("[contenteditable]") !== null
        ) {
          return;
        }
      }
      ev.preventDefault();
      onCloseSettings();
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [
    isMobile,
    onCloseSettings,
    addSelfHostedModalOpen,
    importRelayModalOpen,
    exportRelayModalOpen,
  ]);

  const mobileHubRef = useRef<HTMLElement>(null);
  const mobileBackRef = useRef<HTMLButtonElement>(null);
  const lastMobilePage = useRef<SettingsMenuSection | null>(null);
  useEffect(() => {
    if (!isMobile) {
      lastMobilePage.current = null;
      return;
    }
    if (mobileSubpage) {
      // Remember the displayed page for both menu taps and direct navigation.
      lastMobilePage.current = mobileSubpage;
      mobileBackRef.current?.focus({ preventScroll: true });
    } else if (lastMobilePage.current) {
      const targetBtn =
        mobileHubRef.current?.querySelector<HTMLButtonElement>(
          '[data-mobile-setting="' + lastMobilePage.current + '"]'
        ) ??
        (lastMobilePage.current === "account"
          ? mobileHubRef.current?.querySelector<HTMLButtonElement>("[data-mobile-profile]")
          : null);
      targetBtn?.focus({ preventScroll: true });
      lastMobilePage.current = null;
    }
  }, [isMobile, mobileSubpage]);

  const triggerMobileSubpagePush = useCallback(
    (sec: SettingsMenuSection) => {
      if (meMotionTimerRef.current !== null) {
        window.clearTimeout(meMotionTimerRef.current);
        meMotionTimerRef.current = null;
      }
      setExitingMobileSubpage(null);
      setActiveMenu(sec);
      setMobileSubpage(sec);
      const reduced =
        typeof window !== "undefined" &&
        typeof window.matchMedia === "function" &&
        window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      if (isMobile && !reduced) {
        setMeNavMotion("push");
        meMotionTimerRef.current = window.setTimeout(() => {
          meMotionTimerRef.current = null;
          setMeNavMotion("idle");
        }, 295);
      } else {
        setMeNavMotion("idle");
      }
    },
    [isMobile]
  );

  const closeMobileSubpage = useCallback(() => {
    setMobileSubpage((prev) => {
      if (prev === null) return null;
      if (meMotionTimerRef.current !== null) {
        window.clearTimeout(meMotionTimerRef.current);
        meMotionTimerRef.current = null;
      }
      const reduced =
        typeof window !== "undefined" &&
        typeof window.matchMedia === "function" &&
        window.matchMedia("(prefers-reduced-motion: reduce)").matches;
      if (isMobile && !reduced) {
        setExitingMobileSubpage(prev);
        setMeNavMotion("pop");
        meMotionTimerRef.current = window.setTimeout(() => {
          meMotionTimerRef.current = null;
          setExitingMobileSubpage(null);
          setMeNavMotion("idle");
        }, 285);
      } else {
        setExitingMobileSubpage(null);
        setMeNavMotion("idle");
      }
      return null;
    });
  }, [isMobile]);

  const openMobileSubpage = (sec: SettingsMenuSection) => {
    triggerHapticSafe("light");
    triggerMobileSubpagePush(sec);
  };

  useEffect(() => {
    if (!settingsBackHandlerRef) return;
    if (isMobile && mobileSubpage !== null) {
      settingsBackHandlerRef.current = () => {
        triggerHapticSafe("light");
        closeMobileSubpage();
        return true;
      };
    } else {
      settingsBackHandlerRef.current = null;
    }
    return () => {
      if (settingsBackHandlerRef) settingsBackHandlerRef.current = null;
    };
  }, [closeMobileSubpage, isMobile, mobileSubpage, settingsBackHandlerRef]);

  useEffect(() => {
    if (!settingsResetRootRef) return;
    settingsResetRootRef.current = () => {
      closeMobileSubpage();
    };
    return () => {
      if (settingsResetRootRef) settingsResetRootRef.current = null;
    };
  }, [closeMobileSubpage, settingsResetRootRef]);

  const selfDeviceId =
    agentHostStatus?.host_id || account?.device_id || privateCloud?.device_id || "";
  const [deviceNameDraft, setDeviceNameDraft] = useState<string>(
    agentHostStatus?.host_name ?? ""
  );
  const [confirmSignOutDeviceId, setConfirmSignOutDeviceId] = useState<string | null>(null);
  const [dynNetProfile, setDynNetProfile] = useState<DynamicNetworkProfile | null>(null);
  const [localNetOverride, setLocalNetOverride] = useState<LocalNetworkProfileOverride>({});
  const [lanDraftMbps, setLanDraftMbps] = useState("");
  const [wanDraftMbps, setWanDraftMbps] = useState("");
  const [relayDraftMbps, setRelayDraftMbps] = useState("");
  const [savingNetOverride, setSavingNetOverride] = useState(false);
  const [netOverrideOpen, setNetOverrideOpen] = useState(false);
  const [syncingNetProfile, setSyncingNetProfile] = useState(false);
  const [preferOfficialRelayOnly, setPreferOfficialRelayOnly] = useState(false);
  const [connectionRouteMode, setConnectionRouteMode] = useState<ConnectionRouteMode>("p2p_first");
  const [relayTransportMode, setRelayTransportMode] = useState<RelayTransportMode>("auto");
  const [relayDisableDscp, setRelayDisableDscp] = useState(false);
  const [directEncryptionMode, setDirectEncryptionMode] = useState<DirectCipherMode>("weak");
  const [allowWanP2pUnencrypted, setAllowWanP2pUnencrypted] = useState(false);
  const [hostMinDirectEncryptionMode, setHostMinDirectEncryptionMode] =
    useState<DirectCipherMode>("none");
  const [bossKeyEnabled, setBossKeyEnabled] = useState(false);
  const [bossKeyShortcut, setBossKeyShortcut] = useState("Ctrl+Alt+Q");
  const [bossKeyMuteAudio, setBossKeyMuteAudio] = useState(true);
  const [bossKeyHideTray, setBossKeyHideTray] = useState(false);
  const [hideDockWhenInTray, setHideDockWhenInTray] = useState(false);
  const [bossKeyStatus, setBossKeyStatus] = useState<BossKeyStatusView | null>(null);
  const [bossKeyRecording, setBossKeyRecording] = useState(false);
  const bossKeyRecordingRef = useRef(false);
  const [recordingCustomAction, setRecordingCustomAction] =
    useState<CustomStageShortcutAction | null>(null);
  const recordingCustomActionRef = useRef<CustomStageShortcutAction | null>(null);
  recordingCustomActionRef.current = recordingCustomAction;
  const [customShortcutFeedback, setCustomShortcutFeedback] = useState<string | null>(null);
  const [customP2pPortDraft, setCustomP2pPortDraft] = useState("");
  const [externalWanHostDraft, setExternalWanHostDraft] = useState("");
  const [externalWanPortDraft, setExternalWanPortDraft] = useState("");
  const [enableLocalUpnpDraft, setEnableLocalUpnpDraft] = useState(false);
  const [p2pDirty, setP2pDirty] = useState(false);
  const [p2pSaving, setP2pSaving] = useState(false);
  const [p2pError, setP2pError] = useState<string | null>(null);
  const [p2pSavedNotice, setP2pSavedNotice] = useState(false);
  const [proxyMode, setProxyMode] = useState<NetworkProxyMode>("system");
  const [proxyCustomUrl, setProxyCustomUrl] = useState("");
  const [proxyControlPlaneOnly, setProxyControlPlaneOnly] = useState(true);
  const [proxyBypassHosts, setProxyBypassHosts] = useState("");
  const [detectedSystemProxy, setDetectedSystemProxy] = useState<string | null>(null);
  const [proxyDirty, setProxyDirty] = useState(false);
  const [proxySaving, setProxySaving] = useState(false);
  const [proxyTesting, setProxyTesting] = useState(false);
  const [proxyTestResult, setProxyTestResult] = useState<NetworkProxyTestResult | null>(null);
  const [proxyError, setProxyError] = useState<string | null>(null);
  const [proxySavedNotice, setProxySavedNotice] = useState(false);

  const applyLoadedProxyView = useCallback((view: NetworkProxySettingsView, overwriteDraft: boolean) => {
    setDetectedSystemProxy(view.detectedSystemProxy ?? null);
    if (overwriteDraft) {
      setProxyMode(view.mode ?? "system");
      setProxyCustomUrl(view.customUrl ?? "");
      setProxyControlPlaneOnly(view.controlPlaneOnly !== false);
      setProxyBypassHosts(view.bypassHosts ?? "");
      setProxyDirty(false);
    }
  }, []);

  const refreshNetworkProxySettings = useCallback(
    (overwriteDraft = false) => {
      if (isWebControllerRuntime()) return;
      void remoteApi
        .getNetworkProxySettings()
        .then((view) => {
          if (view) {
            applyLoadedProxyView(view, overwriteDraft);
          }
        })
        .catch(() => {});
    },
    [applyLoadedProxyView]
  );

  useEffect(() => {
    refreshNetworkProxySettings(true);
  }, [refreshNetworkProxySettings]);

  useEffect(() => {
    if (activeMenu === "private_net") {
      refreshNetworkProxySettings(!proxyDirty);
      if (cloudEnabled) {
        onRefreshOfficialNodes?.();
      }
    }
  }, [activeMenu, cloudEnabled, onRefreshOfficialNodes, proxyDirty, refreshNetworkProxySettings]);

  useEffect(() => {
    if (isWebControllerRuntime()) return;
    let active = true;
    let unlisten: (() => void) | null = null;
    void listenHostEvent<NetworkProxySettingsView>("kuku-network-proxy-updated", (ev) => {
      if (!active || !ev?.payload) return;
      applyLoadedProxyView(ev.payload, true);
    }).then((fn) => {
      if (!active) {
        fn();
      } else {
        unlisten = fn;
      }
    });
    return () => {
      active = false;
      unlisten?.();
    };
  }, [applyLoadedProxyView]);

  const handleTestNetworkProxy = useCallback(async () => {
    if (isWebControllerRuntime()) return;
    setProxyError(null);
    setProxySavedNotice(false);
    setProxyTesting(true);
    try {
      const res = await remoteApi.testNetworkProxy({
        mode: proxyMode,
        customUrl: proxyCustomUrl.trim(),
        controlPlaneOnly: proxyControlPlaneOnly,
        bypassHosts: proxyBypassHosts.trim(),
      });
      setProxyTestResult(res);
    } catch (err) {
      setProxyTestResult(null);
      setProxyError(err instanceof Error ? err.message : String(err));
    } finally {
      setProxyTesting(false);
    }
  }, [proxyMode, proxyCustomUrl, proxyControlPlaneOnly, proxyBypassHosts]);

  const handleSaveNetworkProxy = useCallback(
    async (overrideMode?: NetworkProxyMode) => {
      if (isWebControllerRuntime()) return;
      const targetMode = overrideMode ?? proxyMode;
      setProxyError(null);
      setProxySavedNotice(false);
      setProxySaving(true);
      try {
        const saved = await remoteApi.setNetworkProxySettings({
          mode: targetMode,
          customUrl: proxyCustomUrl.trim(),
          controlPlaneOnly: proxyControlPlaneOnly,
          bypassHosts: proxyBypassHosts.trim(),
        });
        applyLoadedProxyView(saved, true);
        setProxySavedNotice(true);
        onShowToast?.(
          targetMode === "direct"
            ? t("networkProxy.directAppliedToast")
            : targetMode === "system"
            ? t("networkProxy.systemAppliedToast")
            : t("networkProxy.savedToast")
        );
      } catch (err) {
        setProxyError(err instanceof Error ? err.message : String(err));
      } finally {
        setProxySaving(false);
      }
    },
    [
      proxyMode,
      proxyCustomUrl,
      proxyControlPlaneOnly,
      proxyBypassHosts,
      applyLoadedProxyView,
      onShowToast,
      t,
    ]
  );

  const applyUiPrefsToState = useCallback((prefs?: UiPreferencesView | null) => {
    if (!prefs) return;
    setPreferOfficialRelayOnly(Boolean(prefs.prefer_official_relay_only));
    setConnectionRouteMode(
      prefs.connection_route_mode === "force_relay" ? "force_relay" : "p2p_first"
    );
    setRelayTransportMode(
      prefs.relay_transport_mode === "tcp_ws_only" ? "tcp_ws_only" : "auto"
    );
    setRelayDisableDscp(Boolean(prefs.relay_disable_dscp));
    setDirectEncryptionMode(
      prefs.direct_encryption_mode === "full" || prefs.direct_encryption_mode === "none"
        ? prefs.direct_encryption_mode
        : "weak"
    );
    setAllowWanP2pUnencrypted(Boolean(prefs.allow_wan_p2p_unencrypted));
    setHostMinDirectEncryptionMode(
      prefs.host_min_direct_encryption_mode === "full" ||
        prefs.host_min_direct_encryption_mode === "weak"
        ? prefs.host_min_direct_encryption_mode
        : "none"
    );
    setBossKeyEnabled(Boolean(prefs.boss_key_enabled));
    if (typeof prefs.boss_key_shortcut === "string" && prefs.boss_key_shortcut.trim()) {
      setBossKeyShortcut(prefs.boss_key_shortcut.trim());
    }
    setBossKeyMuteAudio(prefs.boss_key_mute_audio !== false);
    setBossKeyHideTray(Boolean(prefs.boss_key_hide_tray));
    setHideDockWhenInTray(Boolean(prefs.hide_dock_when_in_tray ?? false));
  }, []);

  const refreshBossKeyStatus = useCallback(() => {
    if (isNativeMobilePlatform || isWebControllerRuntime()) return;
    void remoteApi
      .getBossKeyStatus()
      .then((st) => {
        if (st) setBossKeyStatus(st);
      })
      .catch(() => {});
  }, [isNativeMobilePlatform]);

  const [totpStatus, setTotpStatus] = useState<TotpStatusData | null>(null);
  const [totpLoading, setTotpLoading] = useState(false);
  const refreshTotpStatus = useCallback(async () => {
    if (!cloudEnabled || !account?.signed_in || !account?.cloud_url) {
      setTotpStatus(null);
      return;
    }
    setTotpLoading(true);
    try {
      const st = await remoteApi.totp2faStatus();
      setTotpStatus(st);
    } catch {
      // ignore on older servers without TOTP routes
    } finally {
      setTotpLoading(false);
    }
  }, [account?.cloud_url, account?.signed_in, cloudEnabled]);

  useEffect(() => {
    if (activeMenu === "account" && cloudEnabled && account?.signed_in && account?.cloud_url) {
      void refreshTotpStatus();
    }
  }, [activeMenu, account?.cloud_url, account?.signed_in, cloudEnabled, refreshTotpStatus]);

  useEffect(() => {
    void remoteApi
      .getUiPreferences()
      .then((prefs) => {
        applyUiPrefsToState(prefs);
      })
      .catch(() => {});
    refreshBossKeyStatus();
  }, [applyUiPrefsToState, refreshBossKeyStatus]);

  useEffect(() => {
    if (activeMenu === "general") {
      refreshBossKeyStatus();
    } else {
      if (bossKeyRecordingRef.current) {
        bossKeyRecordingActive = false;
        bossKeyRecordingRef.current = false;
        setBossKeyRecording(false);
        void remoteApi.setBossKeyRecording(false).catch(() => {});
      }
      if (recordingCustomActionRef.current !== null) {
        recordingCustomActionRef.current = null;
        setRecordingCustomAction(null);
        setCustomShortcutFeedback(null);
        void remoteApi.setBossKeyRecording(false).catch(() => {});
      }
    }
  }, [activeMenu, refreshBossKeyStatus]);

  useEffect(() => {
    return () => {
      if (bossKeyRecordingRef.current || recordingCustomActionRef.current !== null) {
        bossKeyRecordingActive = false;
        bossKeyRecordingRef.current = false;
        recordingCustomActionRef.current = null;
        void remoteApi.setBossKeyRecording(false).catch(() => {});
      }
    };
  }, []);

  useEffect(() => {
    let active = true;
    let unlistenPrefs: (() => void) | null = null;
    let unlistenBoss: (() => void) | null = null;
    void listenHostEvent<UiPreferencesView>("kuku-ui-preferences-updated", (ev) => {
      if (!active || !ev?.payload) return;
      applyUiPrefsToState(ev.payload);
      refreshBossKeyStatus();
    }).then((fn) => {
      if (!active) fn();
      else unlistenPrefs = fn;
    });
    if (!isNativeMobilePlatform && !isWebControllerRuntime()) {
      void listenHostEvent<{ hidden?: boolean }>("kuku-boss-key-state", () => {
        if (!active) return;
        refreshBossKeyStatus();
      }).then((fn) => {
        if (!active) fn();
        else unlistenBoss = fn;
      });
    }
    return () => {
      active = false;
      unlistenPrefs?.();
      unlistenBoss?.();
    };
  }, [applyUiPrefsToState, isNativeMobilePlatform, refreshBossKeyStatus]);

  useEffect(() => {
    if (p2pDirty || !agentHostStatus) return;
    setCustomP2pPortDraft(
      agentHostStatus.custom_p2p_port && agentHostStatus.custom_p2p_port > 0
        ? String(agentHostStatus.custom_p2p_port)
        : ""
    );
    setExternalWanHostDraft(agentHostStatus.external_wan_host ?? "");
    setExternalWanPortDraft(
      agentHostStatus.external_wan_port && agentHostStatus.external_wan_port > 0
        ? String(agentHostStatus.external_wan_port)
        : ""
    );
    setEnableLocalUpnpDraft(Boolean(agentHostStatus.enable_local_upnp));
  }, [agentHostStatus, p2pDirty]);

  const handleTogglePreferOfficialRelayOnly = useCallback((next: boolean) => {
    setPreferOfficialRelayOnly(next);
    void remoteApi.syncUiPreferences(null, null, next).catch(() => {});
  }, []);

  const handleSaveRouteAndRelayPrefs = useCallback(
    async (patch: {
      connectionRouteMode?: ConnectionRouteMode;
      relayTransportMode?: RelayTransportMode;
      relayDisableDscp?: boolean;
      directEncryptionMode?: DirectCipherMode;
      allowWanP2pUnencrypted?: boolean;
      hostMinDirectEncryptionMode?: DirectCipherMode;
    }) => {
      if (patch.connectionRouteMode !== undefined) {
        setConnectionRouteMode(patch.connectionRouteMode);
      }
      if (patch.relayTransportMode !== undefined) {
        setRelayTransportMode(patch.relayTransportMode);
      }
      if (patch.relayDisableDscp !== undefined) {
        setRelayDisableDscp(patch.relayDisableDscp);
      }
      if (patch.directEncryptionMode !== undefined) {
        setDirectEncryptionMode(patch.directEncryptionMode);
      }
      if (patch.allowWanP2pUnencrypted !== undefined) {
        setAllowWanP2pUnencrypted(patch.allowWanP2pUnencrypted);
      }
      if (patch.hostMinDirectEncryptionMode !== undefined) {
        setHostMinDirectEncryptionMode(patch.hostMinDirectEncryptionMode);
      }
      try {
        const updated = await remoteApi.syncUiPreferences(patch);
        applyUiPrefsToState(updated);
        onShowToast?.(t("relayQoS.savedToast"));
      } catch (err) {
        onShowToast?.(err instanceof Error ? err.message : String(err));
      }
    },
    [applyUiPrefsToState, onShowToast, t]
  );

  const handleToggleHideDockWhenInTray = useCallback(
    async (checked: boolean) => {
      const prev = hideDockWhenInTray;
      setHideDockWhenInTray(checked);
      try {
        const updated = await remoteApi.syncUiPreferences({ hideDockWhenInTray: checked });
        applyUiPrefsToState(updated);
      } catch (err) {
        setHideDockWhenInTray(prev);
        onShowToast?.(err instanceof Error ? err.message : String(err));
      }
    },
    [applyUiPrefsToState, hideDockWhenInTray, onShowToast]
  );

  const handleSaveBossKeyPrefs = useCallback(
    async (patch: {
      bossKeyEnabled?: boolean;
      bossKeyShortcut?: string;
      bossKeyMuteAudio?: boolean;
      bossKeyHideTray?: boolean;
    }) => {
      if (patch.bossKeyEnabled !== undefined) setBossKeyEnabled(patch.bossKeyEnabled);
      if (patch.bossKeyShortcut !== undefined) setBossKeyShortcut(patch.bossKeyShortcut);
      if (patch.bossKeyMuteAudio !== undefined) setBossKeyMuteAudio(patch.bossKeyMuteAudio);
      if (patch.bossKeyHideTray !== undefined) setBossKeyHideTray(patch.bossKeyHideTray);
      try {
        const updated = await remoteApi.syncUiPreferences(patch);
        applyUiPrefsToState(updated);
        refreshBossKeyStatus();
      } catch (err) {
        onShowToast?.(err instanceof Error ? err.message : String(err));
      }
    },
    [applyUiPrefsToState, onShowToast, refreshBossKeyStatus]
  );

  const handleStopCustomShortcutRecording = useCallback(() => {
    if (recordingCustomActionRef.current === null) return;
    recordingCustomActionRef.current = null;
    setRecordingCustomAction(null);
    if (!bossKeyRecordingRef.current && !isWebControllerRuntime()) {
      void remoteApi.setBossKeyRecording(false).catch(() => {});
    }
  }, []);

  const handleStartCustomShortcutRecording = useCallback(
    (action: CustomStageShortcutAction) => {
      if (bossKeyRecordingRef.current) {
        bossKeyRecordingActive = false;
        bossKeyRecordingRef.current = false;
        setBossKeyRecording(false);
      }
      recordingCustomActionRef.current = action;
      setRecordingCustomAction(action);
      setCustomShortcutFeedback(null);
      if (!isWebControllerRuntime()) {
        void remoteApi.setBossKeyRecording(true).catch(() => {});
      }
    },
    []
  );

  const handleStartBossKeyRecording = useCallback(() => {
    if (recordingCustomActionRef.current !== null) {
      recordingCustomActionRef.current = null;
      setRecordingCustomAction(null);
      setCustomShortcutFeedback(null);
    }
    bossKeyRecordingActive = true;
    bossKeyRecordingRef.current = true;
    setBossKeyRecording(true);
    void remoteApi.setBossKeyRecording(true).catch(() => {});
  }, []);

  const handleStopBossKeyRecording = useCallback(() => {
    if (!bossKeyRecordingRef.current && !bossKeyRecordingActive) return;
    bossKeyRecordingActive = false;
    bossKeyRecordingRef.current = false;
    setBossKeyRecording(false);
    void remoteApi.setBossKeyRecording(false).catch(() => {});
  }, []);

  useEffect(() => {
    if (!bossKeyRecording) {
      bossKeyRecordingActive = false;
      return;
    }
    bossKeyRecordingActive = true;
    const handler = (ev: KeyboardEvent) => {
      if (!bossKeyRecordingRef.current) return;
      ev.preventDefault();
      ev.stopImmediatePropagation();

      if (
        ev.code === "ControlLeft" ||
        ev.code === "ControlRight" ||
        ev.code === "AltLeft" ||
        ev.code === "AltRight" ||
        ev.code === "ShiftLeft" ||
        ev.code === "ShiftRight" ||
        ev.code === "MetaLeft" ||
        ev.code === "MetaRight" ||
        ev.code === "OSLeft" ||
        ev.code === "OSRight" ||
        ev.code === "CapsLock" ||
        ev.code === "NumLock"
      ) {
        return;
      }

      if (!ev.ctrlKey && !ev.altKey && !ev.shiftKey && !ev.metaKey && ev.key === "Escape") {
        handleStopBossKeyRecording();
        return;
      }

      const mods: string[] = [];
      const onMac =
        desktopPermissions?.platform === "macos" || flavorInfo?.os_platform === "macos";
      if (ev.ctrlKey) mods.push("Ctrl");
      if (ev.altKey) mods.push("Alt");
      if (ev.shiftKey) mods.push("Shift");
      if (ev.metaKey) mods.push(onMac ? "Cmd" : "Win");
      if (mods.length === 0) {
        onShowToast?.(t("bossKey.errRequiresModifier"));
        return;
      }

      let mainKey = "";
      if (/^Key[A-Z]$/.test(ev.code)) {
        mainKey = ev.code.slice(3);
      } else if (/^Digit[0-9]$/.test(ev.code)) {
        mainKey = ev.code.slice(5);
      } else if (/^F([1-9]|1[0-2])$/.test(ev.code)) {
        mainKey = ev.code;
      } else if (
        [
          "Space",
          "Tab",
          "Escape",
          "Backquote",
          "Minus",
          "Equal",
          "BracketLeft",
          "BracketRight",
          "Backslash",
          "Semicolon",
          "Quote",
          "Comma",
          "Period",
          "Slash",
        ].includes(ev.code)
      ) {
        mainKey = ev.code;
      } else if (/^[a-zA-Z0-9]$/.test(ev.key)) {
        mainKey = ev.key.toUpperCase();
      } else {
        onShowToast?.(t("bossKey.errUnsupportedKey"));
        return;
      }

      const nextShortcut = [...mods, mainKey].join("+");
      handleStopBossKeyRecording();
      void handleSaveBossKeyPrefs({
        bossKeyEnabled: true,
        bossKeyShortcut: nextShortcut,
      });
    };
    window.addEventListener("keydown", handler, true);
    return () => {
      window.removeEventListener("keydown", handler, true);
      bossKeyRecordingActive = false;
      if (bossKeyRecordingRef.current) {
        bossKeyRecordingRef.current = false;
        setBossKeyRecording(false);
      }
      void remoteApi.setBossKeyRecording(false).catch(() => {});
    };
  }, [
    bossKeyRecording,
    desktopPermissions?.platform,
    flavorInfo?.os_platform,
    handleSaveBossKeyPrefs,
    handleStopBossKeyRecording,
    onShowToast,
    t,
  ]);

  const handleSaveP2pPortSettings = useCallback(async () => {
    setP2pError(null);
    setP2pSavedNotice(false);
    const parsePortField = (raw: string): number | null => {
      const trimmed = raw.trim();
      if (!trimmed || trimmed === "0") return 0;
      if (!/^\d+$/.test(trimmed)) return null;
      const num = Number(trimmed);
      if (!Number.isInteger(num) || num < 1024 || num > 65535) return null;
      return num;
    };
    const localPort = parsePortField(customP2pPortDraft);
    const extPort = parsePortField(externalWanPortDraft);
    if (localPort === null || extPort === null) {
      setP2pError(t("p2pPort.invalidPortErr"));
      return;
    }
    setP2pSaving(true);
    try {
      await remoteApi.updateP2pPortSettings({
        customP2pPort: localPort,
        externalWanHost: externalWanHostDraft.trim() || null,
        externalWanPort: extPort,
        enableLocalUpnp: enableLocalUpnpDraft,
      });
      setP2pDirty(false);
      setP2pSavedNotice(true);
      onRefreshAgentStatus();
      onShowToast?.(t("p2pPort.savedToast"));
    } catch (err) {
      setP2pError(err instanceof Error ? err.message : String(err));
    } finally {
      setP2pSaving(false);
    }
  }, [
    customP2pPortDraft,
    enableLocalUpnpDraft,
    externalWanHostDraft,
    externalWanPortDraft,
    onRefreshAgentStatus,
    onShowToast,
    t,
  ]);
  const [mcpGateway, setMcpGateway] = useState<RemoteMcpGatewayStatus | null>(null);
  const [hostTotpStatus, setHostTotpStatus] = useState<HostTotpStatusView | null>(null);
  const [hostTotpLoading, setHostTotpLoading] = useState(false);

  const refreshHostTotpStatus = useCallback(async () => {
    if (isWebControllerRuntime()) return;
    setHostTotpLoading(true);
    try {
      const st = await remoteApi.getHostTotpStatus();
      setHostTotpStatus(st);
    } catch {
      // Keep prior status if host does not yet support local TOTP.
    } finally {
      setHostTotpLoading(false);
    }
  }, []);
  const [mcpCopiedNotice, setMcpCopiedNotice] = useState(false);
  const [mcpEmergencyPaused, setMcpEmergencyPaused] = useState(false);
  const [mcpAuditExpanded, setMcpAuditExpanded] = useState(false);
  const [mcpAuditEntries, setMcpAuditEntries] = useState<Record<string, unknown>[]>([]);
  const [mcpAuditLoading, setMcpAuditLoading] = useState(false);
  const [trustedControllers, setTrustedControllers] = useState<TrustedControllerEntry[]>([]);
  const [secAuditExpanded, setSecAuditExpanded] = useState(false);
  const [secAuditEntries, setSecAuditEntries] = useState<SecurityAuditRecord[]>([]);
  const [activePowerWebhookCount, setActivePowerWebhookCount] = useState(() =>
    countActiveDevicePowerWebhooks()
  );

  useEffect(() => {
    const syncWebhookCount = () => {
      setActivePowerWebhookCount(countActiveDevicePowerWebhooks());
    };
    window.addEventListener(DEVICE_POWER_WEBHOOK_EVENT, syncWebhookCount);
    return () => {
      window.removeEventListener(DEVICE_POWER_WEBHOOK_EVENT, syncWebhookCount);
    };
  }, []);

  const refreshTrustedControllers = useCallback(() => {
    void remoteApi
      .listTrustedControllers()
      .then(setTrustedControllers)
      .catch(() => {});
  }, []);

  const refreshSecurityAuditLogs = useCallback(() => {
    void remoteApi
      .listSecurityAuditLogs(60)
      .then(setSecAuditEntries)
      .catch(() => {});
  }, []);

  useEffect(() => {
    refreshTrustedControllers();
  }, [refreshTrustedControllers, agentHostStatus?.trusted_controller_count]);

  const handleToggleMcpHumanPause = useCallback(
    async (forcePause?: boolean) => {
      const nextPaused = forcePause !== undefined ? forcePause : !mcpEmergencyPaused;
      try {
        await remoteApi.setMcpHumanPause("__global__", nextPaused).catch(() => null);
        setMcpEmergencyPaused(nextPaused);
        window.dispatchEvent(new CustomEvent("kuku-mcp-pause-changed"));
      } catch {
        // ignore transient errors
      }
    },
    [mcpEmergencyPaused]
  );

  const loadMcpAuditLogs = useCallback(async () => {
    setMcpAuditLoading(true);
    try {
      const list = await remoteApi.getMcpAuditRecent(50);
      setMcpAuditEntries(list);
    } catch {
      setMcpAuditEntries([]);
    } finally {
      setMcpAuditLoading(false);
    }
  }, []);

  useEffect(() => {
    if (isNativeMobilePlatform) return;
    const syncPauseState = () => {
      void remoteApi
        .getMcpControlStates()
        .then((states) => {
          setMcpEmergencyPaused(states.some((s) => s.paused));
        })
        .catch(() => {});
    };
    syncPauseState();
    window.addEventListener("kuku-mcp-pause-changed", syncPauseState);
    return () => window.removeEventListener("kuku-mcp-pause-changed", syncPauseState);
  }, [isNativeMobilePlatform]);
  const [macPrelogin, setMacPrelogin] = useState<MacosPreloginStatus | null>(null);
  const [macPreloginBusy, setMacPreloginBusy] = useState(false);
  const [macPreloginMsg, setMacPreloginMsg] = useState<string | null>(null);
  const [winPrelogin, setWinPrelogin] = useState<WindowsPreloginStatus | null>(null);
  const [winPreloginBusy, setWinPreloginBusy] = useState(false);
  const [winPreloginMsg, setWinPreloginMsg] = useState<string | null>(null);
  const [linuxPrelogin, setLinuxPrelogin] = useState<LinuxPreloginStatus | null>(null);
  const [linuxPreloginBusy, setLinuxPreloginBusy] = useState(false);
  const [linuxPreloginMsg, setLinuxPreloginMsg] = useState<string | null>(null);
  const [linuxClosePortalBusy, setLinuxClosePortalBusy] = useState(false);
  const [vddStatus, setVddStatus] = useState<VirtualDisplayHostStatus | null>(null);
  const [vddBusy, setVddBusy] = useState(false);
  const [vddMsg, setVddMsg] = useState<string | null>(null);
  const [vddPresetKey, setVddPresetKey] = useState<"1080p" | "1440p" | "2160p">("1080p");
  const [vddHiDpi, setVddHiDpi] = useState(false);
  const [keepAwakeStatus, setKeepAwakeStatus] = useState<KeepAwakeStatus | null>(null);
  const [keepAwakeBusy, setKeepAwakeBusy] = useState(false);
  const [keepAwakeMsg, setKeepAwakeMsg] = useState<string | null>(null);

  const isMacDesktop =
    !isNativeMobilePlatform &&
    (desktopPermissions?.platform === "macos" || flavorInfo?.os_platform === "macos");
  const isWinDesktop =
    !isNativeMobilePlatform &&
    (desktopPermissions?.platform === "windows" || flavorInfo?.os_platform === "windows");
  const isLinuxDesktop =
    !isNativeMobilePlatform &&
    (desktopPermissions?.platform === "linux" || flavorInfo?.os_platform === "linux");
  const isIosMobile = isNativeMobilePlatform && (flavorInfo?.os_platform === "ios" || isIosClient());

  const [winEncoderPref, setWinEncoderPref] = useState<HostVideoEncoderPreference>({
    backend: "auto",
    adapter_key: null,
    fallback_on_failure: true,
  });
  const [winVideoAdapters, setWinVideoAdapters] = useState<HostVideoAdapterInfo[]>([]);
  const [winAdaptersLoading, setWinAdaptersLoading] = useState(false);
  const [winEncoderSaving, setWinEncoderSaving] = useState(false);

  const refreshWinVideoAdapters = useCallback(async () => {
    if (!isWinDesktop || !agentHostStatus?.supported) return;
    setWinAdaptersLoading(true);
    try {
      const [pref, adapters] = await Promise.all([
        remoteApi.getHostVideoEncoderPreference(),
        remoteApi.listHostVideoAdapters(),
      ]);
      if (pref) setWinEncoderPref(pref);
      if (Array.isArray(adapters)) setWinVideoAdapters(adapters);
    } catch {
      // Ignore transient IPC errors on non-Windows or unsupported runtimes.
    } finally {
      setWinAdaptersLoading(false);
    }
  }, [agentHostStatus?.supported, isWinDesktop]);

  useEffect(() => {
    if (!isWinDesktop || !agentHostStatus?.supported) return;
    void refreshWinVideoAdapters();
  }, [agentHostStatus?.supported, isWinDesktop, refreshWinVideoAdapters]);

  const updateWinEncoderPref = useCallback(
    async (patch: Partial<HostVideoEncoderPreference>) => {
      const next: HostVideoEncoderPreference = {
        ...winEncoderPref,
        ...patch,
      };
      setWinEncoderPref(next);
      setWinEncoderSaving(true);
      try {
        const saved = await remoteApi.setHostVideoEncoderPreference(next);
        setWinEncoderPref(saved);
        props.onShowToast?.(t("stage.winEncoderSavedToast"));
      } catch (err) {
        props.onShowToast?.(localizeRemoteError(err, t));
      } finally {
        setWinEncoderSaving(false);
      }
    },
    [props, t, winEncoderPref]
  );

  const renderFilesystemScopePicker = () => {
    if (!agentHostStatus || !props.onUpdateTerminalAndMcpOptions) return null;
    const isDesktopHostPerms = Boolean(desktopPermissions?.supported);
    const currentFsScope =
      agentHostStatus.filesystem_scope ||
      (isDesktopHostPerms ? "full_filesystem" : "sandbox_shared");
    const scopeOptions = [
      {
        id: "full_filesystem",
        label: t("permCenter.fsScopeFull"),
        desc: t("permCenter.fsScopeFullDesc"),
      },
      {
        id: "user_home",
        label: t("permCenter.fsScopeHome"),
        desc: t("permCenter.fsScopeHomeDesc"),
      },
      {
        id: "sandbox_shared",
        label: t("permCenter.fsScopeSandbox"),
        desc: t("permCenter.fsScopeSandboxDesc"),
      },
    ];
    return (
      <div
        style={{
          padding: "10px 12px",
          borderRadius: 9,
          background: "var(--bg-elevated)",
          border: "1px solid var(--border-subtle)",
          display: "flex",
          flexDirection: "column",
          gap: 8,
        }}
      >
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
            {t("permCenter.fsScopeLabel")}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
            {scopeOptions.find((o) => o.id === currentFsScope)?.desc ?? t("permCenter.fsScopeFullDesc")}
          </div>
        </div>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          {scopeOptions.map((opt) => {
            const active = currentFsScope === opt.id;
            return (
              <Button
                key={opt.id}
                type="button"
                size="sm"
                variant={active ? "default" : "outline"}
                onClick={() => {
                  triggerHapticSafe("light");
                  props.onUpdateTerminalAndMcpOptions?.({
                    filesystemScope: opt.id,
                  });
                }}
              >
                {opt.label}
              </Button>
            );
          })}
        </div>
      </div>
    );
  };

  const applyLocalNetOverrideState = useCallback((ovr: LocalNetworkProfileOverride) => {
    setLocalNetOverride(ovr);
    setLanDraftMbps(formatKbpsAsMbps(ovr.lan_auto_bitrate_kbps));
    setWanDraftMbps(formatKbpsAsMbps(ovr.wan_p2p_auto_bitrate_kbps));
    setRelayDraftMbps(formatKbpsAsMbps(ovr.relay_auto_bitrate_kbps));
    if (
      ovr.lan_auto_bitrate_kbps != null ||
      ovr.wan_p2p_auto_bitrate_kbps != null ||
      ovr.relay_auto_bitrate_kbps != null
    ) {
      setNetOverrideOpen(true);
    }
  }, []);

  useEffect(() => {
    let cancelled = false;
    void Promise.all([
      remoteApi.getDynamicNetworkProfile().catch(() => null),
      remoteApi.getLocalNetworkProfileOverride().catch(() => null),
    ]).then(([prof, ovr]) => {
      if (cancelled) return;
      if (prof) setDynNetProfile(prof);
      if (ovr) applyLocalNetOverrideState(ovr);
    });
    return () => {
      cancelled = true;
    };
  }, [applyLocalNetOverrideState]);

  useEffect(() => {
    if (!isWebControllerRuntime() && activeMenu === "security" && agentHostStatus) {
      void refreshHostTotpStatus();
    }
    if (!isNativeMobilePlatform && activeMenu === "security") {
      void remoteApi
        .getMcpGatewayStatus()
        .then((st) => setMcpGateway(st))
        .catch(() => {});
      void remoteApi
        .getMcpControlStates()
        .then((states) => setMcpEmergencyPaused(states.some((s) => s.paused)))
        .catch(() => {});
    }
    if (!isNativeMobilePlatform && !isWebControllerRuntime() && (activeMenu === "general" || !keepAwakeStatus)) {
      void remoteApi
        .getKeepAwakeStatus()
        .then((st) => setKeepAwakeStatus(st))
        .catch(() => {});
    }
    if (isMacDesktop && (activeMenu === "general" || !macPrelogin)) {
      void remoteApi
        .getMacosPreloginStatus()
        .then((st) => setMacPrelogin(st))
        .catch(() => {});
    }
    if (
      isWinDesktop &&
      (activeMenu === "general" ||
        activeMenu === "security" ||
        !winPrelogin)
    ) {
      void remoteApi
        .getWindowsPreloginStatus()
        .then((st) => setWinPrelogin(st))
        .catch(() => {});
    }
    if (isLinuxDesktop && (activeMenu === "general" || !linuxPrelogin)) {
      void remoteApi
        .getLinuxPreloginStatus()
        .then((st) => setLinuxPrelogin(st))
        .catch(() => {});
    }
    if ((isWinDesktop || isMacDesktop) && (activeMenu === "display" || !vddStatus)) {
      void remoteApi
        .getVirtualDisplayHostStatus()
        .then((st) => setVddStatus(st))
        .catch(() => {});
    }
  }, [activeMenu, isNativeMobilePlatform, isMacDesktop, isWinDesktop, isLinuxDesktop, Boolean(agentHostStatus), refreshHostTotpStatus]);

  useEffect(() => {
    if (isNativeMobilePlatform || isWebControllerRuntime()) return;
    let unlisten: (() => void) | undefined;
    void listenHostEvent<KeepAwakeStatus>("keep-awake-updated", (ev) => {
      if (ev.payload && typeof ev.payload.enabled === "boolean") {
        setKeepAwakeStatus(ev.payload);
      }
    }).then((fn) => {
      unlisten = fn;
    });
    return () => {
      unlisten?.();
    };
  }, [isNativeMobilePlatform]);

  const handleSyncDynamicNetworkProfile = async () => {
    if (syncingNetProfile) return;
    setSyncingNetProfile(true);
    try {
      const updated = await remoteApi.syncDynamicNetworkProfile();
      setDynNetProfile(updated);
      onShowToast?.(
        t("kuku.dynNetSyncSuccessToast", {
          rev: updated.revision,
          label: updated.profile_label,
        })
      );
    } catch (err) {
      onShowToast?.(localizeRemoteError(err, t));
      // Fall back to local runtime snapshot
      try {
        setDynNetProfile(await remoteApi.getDynamicNetworkProfile());
      } catch {
        // Keep previous snapshot when local fallback also fails
      }
    } finally {
      setSyncingNetProfile(false);
    }
  };

  const handleSaveLocalNetOverride = async () => {
    if (savingNetOverride) return;
    const lanParsed = parseBitrateMbpsDraft(lanDraftMbps, LAN_BITRATE_KBPS_RANGE);
    const wanParsed = parseBitrateMbpsDraft(wanDraftMbps, WAN_BITRATE_KBPS_RANGE);
    const relayParsed = parseBitrateMbpsDraft(relayDraftMbps, RELAY_BITRATE_KBPS_RANGE);
    if (!lanParsed.ok || !wanParsed.ok || !relayParsed.ok) {
      onShowToast?.(t("kuku.dynNetOverrideInvalidToast"));
      return;
    }
    const nextOverride: LocalNetworkProfileOverride = {
      lan_auto_bitrate_kbps: lanParsed.kbps,
      wan_p2p_auto_bitrate_kbps: wanParsed.kbps,
      relay_auto_bitrate_kbps: relayParsed.kbps,
    };
    setSavingNetOverride(true);
    try {
      const updatedProfile = await remoteApi.setLocalNetworkProfileOverride(nextOverride);
      setDynNetProfile(updatedProfile);
      applyLocalNetOverrideState(nextOverride);
      onShowToast?.(t("kuku.dynNetOverrideSavedToast"));
    } catch (err) {
      onShowToast?.(localizeRemoteError(err, t));
    } finally {
      setSavingNetOverride(false);
    }
  };

  const handleResetLocalNetOverride = async () => {
    if (savingNetOverride) return;
    const cleared: LocalNetworkProfileOverride = {
      lan_auto_bitrate_kbps: null,
      wan_p2p_auto_bitrate_kbps: null,
      relay_auto_bitrate_kbps: null,
    };
    setSavingNetOverride(true);
    try {
      const updatedProfile = await remoteApi.setLocalNetworkProfileOverride(cleared);
      setDynNetProfile(updatedProfile);
      applyLocalNetOverrideState(cleared);
      onShowToast?.(t("kuku.dynNetOverrideResetToast"));
    } catch (err) {
      onShowToast?.(localizeRemoteError(err, t));
    } finally {
      setSavingNetOverride(false);
    }
  };

  useEffect(() => {
    if (agentHostStatus?.host_name) {
      setDeviceNameDraft((prev) => (prev ? prev : agentHostStatus.host_name!));
    }
  }, [agentHostStatus?.host_name]);

  const [tokenCountdown, setTokenCountdown] = useState(() =>
    formatTokenCountdown(agentHostStatus?.dynamic_token_expires_at_ms)
  );

  useEffect(() => {
    if (!agentHostStatus?.dynamic_token_enabled || !agentHostStatus?.dynamic_token_expires_at_ms) {
      return;
    }
    const exp = agentHostStatus.dynamic_token_expires_at_ms;
    setTokenCountdown(formatTokenCountdown(exp));
    let refreshed = false;
    const timer = window.setInterval(() => {
      const remSec = Math.max(0, Math.ceil((exp - Date.now()) / 1000));
      setTokenCountdown(formatTokenCountdown(exp));
      if (remSec <= 0 && !refreshed) {
        refreshed = true;
        onRefreshAgentStatus();
      }
    }, 1000);
    return () => window.clearInterval(timer);
  }, [
    agentHostStatus?.dynamic_token_enabled,
    agentHostStatus?.dynamic_token_expires_at_ms,
    agentHostStatus?.dynamic_token,
    onRefreshAgentStatus,
  ]);

  const menuItems: Array<{
    key: CleanSettingsMenuSection;
    label: string;
    badge?: boolean;
  }> = [
    {
      key: "general",
      label: t("mobile.settingsMenuGeneral"),
    },
    {
      key: "display",
      label: t("plugins.coreTabDisplayNet"),
    },
    {
      key: "private_net",
      label: t("plugins.coreNetConnectionCardTitle"),
      badge: Boolean(privateCloud?.enabled),
    },
    {
      key: "security",
      label: t("plugins.coreTabSecurityPerm"),
      badge: Boolean(agentHostStatus?.listening),
    },
    {
      key: "account",
      label: t("plugins.coreTabAccountAbout"),
      badge: Boolean(cloudEnabled && account?.signed_in && account?.cloud_online),
    },
    ...(hasEnabledPlugins
      ? [
          {
            key: "extensions" as const,
            label: t("plugins.coreTabExtensions"),
            badge: true,
          },
        ]
      : []),
  ];

  const navLabels: Record<SettingsMenuSection, string> = {
    account: t("plugins.coreTabAccountAbout"),
    private_net: t("plugins.coreNetConnectionCardTitle"),
    security: t("plugins.coreTabSecurityPerm"),
    permissions: t("plugins.coreTabSecurityPerm"),
    shortcuts: t("plugins.coreTabExtensions"),
    display: t("plugins.coreTabDisplayNet"),
    general: t("desk.gen"),
    about: t("plugins.coreTabAccountAbout"),
    extensions: t("plugins.coreTabExtensions"),
  };

  const handleCopyLocalPeer = (code: string) => {
    if (onCopyPeerId) {
      onCopyPeerId(code);
      return;
    }
    void copyTextSafe(code);
  };

  const [remoteChangelogs, setRemoteChangelogs] = useState<PublicChangelogEntry[] | null>(null);
  const [changelogsLoading, setChangelogsLoading] = useState(false);
  const [changelogVisibleCount, setChangelogVisibleCount] = useState(10);
  const changelogsLoadedRef = useRef(false);
  const [stagePrefs, setStagePrefs] = useState<StageShortcutPreferences>(() =>
    loadStageShortcutPreferences()
  );
  const [draftComboMods, setDraftComboMods] = useState<RemoteComboModifiers>({
    ctrl: true,
    alt: false,
    shift: false,
    meta: false,
  });
  const [draftComboKey, setDraftComboKey] = useState<string>("escape");
  const [draftComboLabel, setDraftComboLabel] = useState<string>("");
  const [globalDataSaver, setGlobalDataSaver] = useState<boolean>(
    () => loadStageDisplayPreferencesStore().globalDefault.dataSaver
  );
  const [globalPreferredCodec, setGlobalPreferredCodec] = useState<PreferredVideoCodec>(
    () => loadPreferredCodec(null)
  );
  const [globalDecoderMode, setGlobalDecoderMode] = useState<VideoDecoderMode>(
    () => loadVideoDecoderMode(null)
  );
  const isZhLocale = language.toLowerCase().startsWith("zh");

  useEffect(() => {
    const syncPrefs = () => setStagePrefs(loadStageShortcutPreferences());
    const syncDisplayPrefs = () => {
      setGlobalDataSaver(loadStageDisplayPreferencesStore().globalDefault.dataSaver);
      setGlobalPreferredCodec(loadPreferredCodec(null));
      setGlobalDecoderMode(loadVideoDecoderMode(null));
    };
    const onStorage = (ev: StorageEvent) => {
      if (!ev.key || ev.key === STAGE_PREFS_STORAGE_KEY) {
        syncPrefs();
      }
      if (!ev.key || ev.key === STAGE_DISPLAY_PREFS_STORAGE_KEY) {
        syncDisplayPrefs();
      }
    };
    window.addEventListener("storage", onStorage);
    window.addEventListener(STAGE_PREFS_SYNC_EVENT, syncPrefs);
    window.addEventListener(STAGE_DISPLAY_PREFS_SYNC_EVENT, syncDisplayPrefs);
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener(STAGE_PREFS_SYNC_EVENT, syncPrefs);
      window.removeEventListener(STAGE_DISPLAY_PREFS_SYNC_EVENT, syncDisplayPrefs);
    };
  }, []);

  const handleToggleGlobalDataSaver = useCallback(
    (checked: boolean) => {
      const next = Boolean(checked);
      setGlobalDataSaver(next);
      saveStageDisplayPreferences(null, { dataSaver: next });
      onShowToast?.(
        next
          ? t("kuku.globalDataSaverEnabledToast")
          : t("kuku.globalDataSaverDisabledToast")
      );
    },
    [onShowToast, t]
  );

  const updateStagePrefs = useCallback((patch: Partial<StageShortcutPreferences>) => {
    setStagePrefs((prev) => saveStageShortcutPreferences({ ...prev, ...patch }));
  }, []);

  useEffect(() => {
    if (recordingCustomAction === null) return;
    const isMacDisplay =
      desktopPermissions?.platform === "macos" ||
      flavorInfo?.os_platform === "macos" ||
      isLocalMacClient();
    const actionLabelMap: Record<CustomStageShortcutAction, string> = {
      toggleFullscreen: t("shortcutsPage.actionToggleFullscreenTitle"),
      toggleTopBarLock: t("shortcutsPage.actionToggleTopBarLockTitle"),
      cycleMonitor: t("shortcutsPage.actionCycleMonitorTitle"),
      toggleMouseLock: t("shortcutsPage.actionToggleMouseLockTitle"),
      exitStage: t("shortcutsPage.actionExitStageTitle"),
    };
    const handler = (ev: KeyboardEvent) => {
      const targetAction = recordingCustomActionRef.current;
      if (!targetAction) return;
      ev.preventDefault();
      ev.stopImmediatePropagation();

      const res = captureCustomShortcutFromEvent(ev);
      if (res.status === "ignore") {
        return;
      }
      if (res.status === "cancel") {
        handleStopCustomShortcutRecording();
        return;
      }
      if (res.status === "clear") {
        updateStagePrefs({
          customShortcuts: {
            ...stagePrefs.customShortcuts,
            [targetAction]: "",
          },
        });
        setCustomShortcutFeedback(null);
        handleStopCustomShortcutRecording();
        onShowToast?.(t("shortcutsPage.clearedToast"));
        return;
      }
      if (res.status === "error") {
        const msg =
          res.code === "requires_modifier"
            ? t("shortcutsPage.errRequiresModifier")
            : res.code === "reserved_os_shortcut"
            ? t("shortcutsPage.errReservedOs")
            : t("shortcutsPage.errUnsupportedKey");
        setCustomShortcutFeedback(msg);
        onShowToast?.(msg);
        return;
      }

      const conflict = findCustomShortcutConflict(
        targetAction,
        res.shortcut,
        stagePrefs.customShortcuts,
        !isWebControllerRuntime() && bossKeyEnabled ? bossKeyShortcut : null
      );
      if (conflict) {
        const msg =
          conflict.kind === "boss_key"
            ? t("shortcutsPage.errConflictBossKey")
            : t("shortcutsPage.errConflictAction", {
                action: actionLabelMap[conflict.action],
              });
        setCustomShortcutFeedback(msg);
        onShowToast?.(msg);
        return;
      }

      updateStagePrefs({
        customShortcuts: {
          ...stagePrefs.customShortcuts,
          [targetAction]: res.shortcut,
        },
      });
      setCustomShortcutFeedback(null);
      handleStopCustomShortcutRecording();
      onShowToast?.(
        t("shortcutsPage.savedToast", {
          shortcut: formatCustomShortcutForDisplay(res.shortcut, isMacDisplay),
        })
      );
    };
    window.addEventListener("keydown", handler, true);
    return () => {
      window.removeEventListener("keydown", handler, true);
    };
  }, [
    bossKeyEnabled,
    bossKeyShortcut,
    desktopPermissions?.platform,
    flavorInfo?.os_platform,
    handleStopCustomShortcutRecording,
    onShowToast,
    recordingCustomAction,
    stagePrefs.customShortcuts,
    t,
    updateStagePrefs,
  ]);

  const settingsScrollRef = useRef<HTMLDivElement | null>(null);
  const scrollLockUntilRef = useRef<number>(0);
  const flashTimerRef = useRef<number | null>(null);
  const disclosureUserToggledRef = useRef<Record<string, boolean>>({});
  const [disclosureOpenMap, setDisclosureOpenMap] = useState<Record<string, boolean>>(() => ({
    "sec-net-relay": !isMobile || Boolean(privateCloud?.enabled),
    "sec-net-proxy": false,
    "sec-net-qos":
      connectionRouteMode === "force_relay" ||
      relayTransportMode === "tcp_ws_only" ||
      relayDisableDscp,
    "sec-net-p2p": Boolean(
      (agentHostStatus?.custom_p2p_port ?? 0) > 0 ||
        agentHostStatus?.external_wan_host ||
        agentHostStatus?.enable_local_upnp
    ),
  }));

  useEffect(() => {
    const nextQos =
      connectionRouteMode === "force_relay" ||
      relayTransportMode === "tcp_ws_only" ||
      relayDisableDscp;
    const nextP2p = Boolean(
      (agentHostStatus?.custom_p2p_port ?? 0) > 0 ||
        agentHostStatus?.external_wan_host ||
        agentHostStatus?.enable_local_upnp
    );
    setDisclosureOpenMap((prev) => {
      let changed = false;
      const next = { ...prev };
      if (!disclosureUserToggledRef.current["sec-net-qos"] && nextQos && !prev["sec-net-qos"]) {
        next["sec-net-qos"] = true;
        changed = true;
      }
      if (!disclosureUserToggledRef.current["sec-net-p2p"] && nextP2p && !prev["sec-net-p2p"]) {
        next["sec-net-p2p"] = true;
        changed = true;
      }
      return changed ? next : prev;
    });
  }, [
    connectionRouteMode,
    relayTransportMode,
    relayDisableDscp,
    agentHostStatus?.custom_p2p_port,
    agentHostStatus?.external_wan_host,
    agentHostStatus?.enable_local_upnp,
  ]);

  const setDisclosureOpen = useCallback((id: string, next: boolean) => {
    disclosureUserToggledRef.current[id] = true;
    setDisclosureOpenMap((prev) => ({ ...prev, [id]: next }));
  }, []);

  const hasPreloginService =
    (isMacDesktop && (macPrelogin === null || Boolean(macPrelogin.supported))) ||
    (isWinDesktop && (winPrelogin === null || Boolean(winPrelogin.supported))) ||
    (isLinuxDesktop && (linuxPrelogin === null || Boolean(linuxPrelogin.supported)));
  const hasVirtualDisplay =
    (isWinDesktop || isMacDesktop) &&
    Boolean(agentHostStatus?.supported) &&
    (vddStatus === null || Boolean(vddStatus.supported));
  const outlineFlags = useMemo<SettingsOutlineFlags>(
    () => ({
      isNativeMobilePlatform,
      isWebRuntime: isWebControllerRuntime(),
      privateCloudEnabled: Boolean(privateCloud?.enabled),
      agentSupported: Boolean(agentHostStatus?.supported),
      hostListening: Boolean(agentHostStatus?.listening),
      hasTerminalAndMcp: Boolean(
        props.onUpdateTerminalAndMcpOptions ||
          (!isNativeMobilePlatform && props.onUpdatePortMappingOptions)
      ),
      hasMcpGateway: Boolean(mcpGateway),
      mcpGatewayRunning: Boolean(mcpGateway?.running),
      remotePowerActive:
        Boolean(agentHostStatus?.wol_enabled) || activePowerWebhookCount > 0,
      signedIn: Boolean(account?.signed_in),
      cloudEnabled,
      isMobileUi: isMobile,
      hasVirtualDisplay,
      virtualDisplayActive: Boolean(vddStatus && vddStatus.virtual_display_count > 0),
      hasPreloginService,
      keepAwakeSupported:
        !isNativeMobilePlatform &&
        !isWebControllerRuntime() &&
        (keepAwakeStatus === null || Boolean(keepAwakeStatus.supported)),
      keepAwakeActive: Boolean(keepAwakeStatus?.active || keepAwakeStatus?.prevent_lid_sleep),
      appLockEnabled: Boolean(appLockConfig.enabled),
      hostTotpEnabled: Boolean(hostTotpStatus?.enabled || agentHostStatus?.host_totp_enabled),
      agentOnlyEnabled: Boolean(agentHostStatus?.agent_only_mode_enabled),
      dataSaverEnabled: Boolean(globalDataSaver),
      isStoreChannel,
      enabledPlugins,
    }),
    [
      isNativeMobilePlatform,
      privateCloud?.enabled,
      agentHostStatus?.supported,
      agentHostStatus?.listening,
      agentHostStatus?.wol_enabled,
      agentHostStatus?.host_totp_enabled,
      agentHostStatus?.agent_only_mode_enabled,
      props.onUpdateTerminalAndMcpOptions,
      props.onUpdatePortMappingOptions,
      mcpGateway,
      activePowerWebhookCount,
      account?.signed_in,
      cloudEnabled,
      isMobile,
      hasVirtualDisplay,
      vddStatus,
      hasPreloginService,
      keepAwakeStatus,
      appLockConfig.enabled,
      hostTotpStatus?.enabled,
      globalDataSaver,
      isStoreChannel,
      enabledPlugins,
    ]
  );

  const outlineItems = useMemo(
    () => (isMobile ? [] : buildDesktopSettingsOutline(activeMenu, outlineFlags)),
    [isMobile, activeMenu, outlineFlags]
  );

  const [activeOutlineId, setActiveOutlineId] = useState<string | null>(null);
  const [flashingAnchor, setFlashingAnchor] = useState<string | null>(null);
  const [showBackToTop, setShowBackToTop] = useState(false);

  const privateNetDisclosureIds = useMemo(
    () =>
      getPrivateNetDisclosureIds({
        isWebRuntime: isWebControllerRuntime(),
        agentSupported: Boolean(agentHostStatus?.supported),
      }),
    [agentHostStatus?.supported]
  );

  const allPrivateNetExpanded = useMemo(
    () => privateNetDisclosureIds.every((id) => Boolean(disclosureOpenMap[id])),
    [privateNetDisclosureIds, disclosureOpenMap]
  );

  const handleToggleAllPrivateNetDisclosures = useCallback(() => {
    const nextOpen = !allPrivateNetExpanded;
    for (const id of privateNetDisclosureIds) {
      disclosureUserToggledRef.current[id] = true;
    }
    setDisclosureOpenMap((prev) => {
      const next = { ...prev };
      for (const id of privateNetDisclosureIds) {
        next[id] = nextOpen;
      }
      return next;
    });
  }, [allPrivateNetExpanded, privateNetDisclosureIds]);

  const handleScrollToTop = useCallback(() => {
    scrollLockUntilRef.current = Date.now() + 450;
    setActiveOutlineId(outlineItems[0]?.id ?? null);
    settingsScrollRef.current?.scrollTo({ top: 0, behavior: "smooth" });
  }, [outlineItems]);

  useEffect(() => {
    setShowBackToTop(false);
  }, [activeMenu]);

  useEffect(() => {
    setActiveOutlineId((prev) =>
      prev && outlineItems.some((item) => item.id === prev)
        ? prev
        : (outlineItems[0]?.id ?? null)
    );
  }, [activeMenu, outlineItems]);

  useEffect(() => {
    if (isMobile) return;
    const container = settingsScrollRef.current;
    if (!container || outlineItems.length === 0) return;

    let rafId = 0;
    const updateActive = () => {
      rafId = 0;
      setShowBackToTop(container.scrollTop > 220);
      if (Date.now() < scrollLockUntilRef.current) return;
      const cRect = container.getBoundingClientRect();
      const positions = outlineItems
        .map((item) => {
          const el = document.getElementById(item.id);
          if (!el) return null;
          return {
            id: item.id,
            top: el.getBoundingClientRect().top - cRect.top + container.scrollTop,
          };
        })
        .filter((x): x is { id: string; top: number } => x !== null);
      const next = resolveActiveOutlineSection(
        positions,
        container.scrollTop,
        container.clientHeight,
        container.scrollHeight,
        96
      );
      if (next) {
        setActiveOutlineId((prev) => (prev === next ? prev : next));
      }
    };

    const onScroll = () => {
      if (!rafId) {
        rafId = window.requestAnimationFrame(updateActive);
      }
    };

    updateActive();
    container.addEventListener("scroll", onScroll, { passive: true });
    return () => {
      container.removeEventListener("scroll", onScroll);
      if (rafId) window.cancelAnimationFrame(rafId);
    };
  }, [isMobile, activeMenu, outlineItems, disclosureOpenMap]);

  useEffect(() => {
    return () => {
      if (flashTimerRef.current !== null) {
        window.clearTimeout(flashTimerRef.current);
      }
    };
  }, []);

  const [searchQuery, setSearchQuery] = useState("");
  const [searchOpen, setSearchOpen] = useState(false);
  const [activeSearchIndex, setActiveSearchIndex] = useState(0);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const searchBoxRef = useRef<HTMLDivElement | null>(null);
  const pendingSearchJumpRef = useRef<{
    id: string;
    menu: SettingsMenuSection;
    disclosureId?: string;
  } | null>(null);

  const searchResults = useMemo(
    () => searchSettingsCatalog(searchQuery, outlineFlags, t),
    [searchQuery, outlineFlags, t]
  );

  useEffect(() => {
    setActiveSearchIndex(0);
  }, [searchQuery, searchResults.length]);

  useEffect(() => {
    if (isMobile) return;
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.defaultPrevented) return;
      if ((ev.metaKey || ev.ctrlKey) && !ev.altKey && ev.key.toLowerCase() === "f") {
        if (addSelfHostedModalOpen || importRelayModalOpen || exportRelayModalOpen) return;
        if (
          document.querySelector(
            '.kr-modal-backdrop, .kr-kuku-sheet, [role="dialog"], [aria-modal="true"]'
          )
        ) {
          return;
        }
        ev.preventDefault();
        setSearchOpen(true);
        searchInputRef.current?.focus();
        searchInputRef.current?.select();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [isMobile, addSelfHostedModalOpen, importRelayModalOpen, exportRelayModalOpen]);

  useEffect(() => {
    if (!searchOpen) return;
    const onPointerDown = (ev: PointerEvent) => {
      if (!searchBoxRef.current?.contains(ev.target as Node)) {
        setSearchOpen(false);
      }
    };
    window.addEventListener("pointerdown", onPointerDown);
    return () => window.removeEventListener("pointerdown", onPointerDown);
  }, [searchOpen]);

  useEffect(() => {
    const pending = pendingSearchJumpRef.current;
    if (!pending) return;
    if (activeMenu !== pending.menu) return;
    if (isMobile && mobileSubpage !== pending.menu) return;
    pendingSearchJumpRef.current = null;

    let raf2 = 0;
    const raf1 = window.requestAnimationFrame(() => {
      raf2 = window.requestAnimationFrame(() => {
        const el =
          document.querySelector<HTMLElement>(
            `[data-settings-anchor="${pending.id}"]`
          ) ?? document.getElementById(pending.id);
        el?.scrollIntoView({ behavior: "smooth", block: "start" });
      });
    });
    return () => {
      window.cancelAnimationFrame(raf1);
      if (raf2) window.cancelAnimationFrame(raf2);
    };
  }, [activeMenu, mobileSubpage, disclosureOpenMap, isMobile]);

  const handleJumpToOutlineItem = useCallback(
    (item: SettingsOutlineItem) => {
      if (item.disclosureId) {
        setDisclosureOpen(item.disclosureId, true);
      }
      setActiveOutlineId(item.id);
      scrollLockUntilRef.current = Date.now() + 520;
      setFlashingAnchor(item.id);
      if (flashTimerRef.current !== null) {
        window.clearTimeout(flashTimerRef.current);
      }
      flashTimerRef.current = window.setTimeout(() => {
        setFlashingAnchor((prev) => (prev === item.id ? null : prev));
        flashTimerRef.current = null;
      }, 1100);

      window.requestAnimationFrame(() => {
        window.requestAnimationFrame(() => {
          const el = document.getElementById(item.id);
          el?.scrollIntoView({ behavior: "smooth", block: "start" });
        });
      });
    },
    [setDisclosureOpen]
  );

  const jumpToSection = useCallback(
    (menu: SettingsMenuSection, id: string, disclosureId?: string) => {
      if (disclosureId) {
        setDisclosureOpen(disclosureId, true);
      }
      setActiveOutlineId(id);
      scrollLockUntilRef.current = Date.now() + 650;
      setFlashingAnchor(id);
      if (flashTimerRef.current !== null) {
        window.clearTimeout(flashTimerRef.current);
      }
      flashTimerRef.current = window.setTimeout(() => {
        setFlashingAnchor((prev) => (prev === id ? null : prev));
        flashTimerRef.current = null;
      }, 1400);

      const targetMenu: SettingsMenuSection =
        isMobile && (id === "sec-about-app" || id === "sec-about-update" || id === "sec-about-changelog")
          ? "about"
          : menu;
      pendingSearchJumpRef.current = { id, menu: targetMenu, disclosureId };

      if (isMobile) {
        triggerHapticSafe("light");
        triggerMobileSubpagePush(targetMenu);
      } else {
        setActiveMenu(targetMenu);
      }
    },
    [isMobile, setDisclosureOpen, triggerMobileSubpagePush]
  );

  const handleSelectSearchResult = useCallback(
    (res: SettingsSearchResult) => {
      setSearchQuery("");
      setSearchOpen(false);
      setActiveSearchIndex(0);
      searchInputRef.current?.blur();
      jumpToSection(res.menu, res.id, res.disclosureId);
    },
    [jumpToSection]
  );

  const handleSearchKeyDown = useCallback(
    (ev: React.KeyboardEvent<HTMLInputElement>) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        ev.stopPropagation();
        setSearchQuery("");
        setSearchOpen(false);
        searchInputRef.current?.blur();
        return;
      }
      if (ev.key === "ArrowDown" && searchResults.length > 0) {
        ev.preventDefault();
        setSearchOpen(true);
        setActiveSearchIndex((i) => (i + 1) % searchResults.length);
        return;
      }
      if (ev.key === "ArrowUp" && searchResults.length > 0) {
        ev.preventDefault();
        setSearchOpen(true);
        setActiveSearchIndex(
          (i) => (i - 1 + searchResults.length) % searchResults.length
        );
        return;
      }
      if (ev.key === "Enter" && searchResults.length > 0) {
        ev.preventDefault();
        const target = searchResults[activeSearchIndex] ?? searchResults[0];
        if (target) handleSelectSearchResult(target);
      }
    },
    [searchResults, activeSearchIndex, handleSelectSearchResult]
  );

  const refreshChangelogs = useCallback(
    async (force = false) => {
      if (!cloudEnabled) return;
      if (!force && changelogsLoadedRef.current) return;
      setChangelogsLoading(true);
      try {
        const list = await remoteApi.fetchAppChangelogs();
        if (Array.isArray(list) && list.length > 0) {
          changelogsLoadedRef.current = true;
          setRemoteChangelogs(list);
        }
      } catch {
        // Keep existing cached changelogs or fallback on transient failure.
      } finally {
        setChangelogsLoading(false);
      }
    },
    [cloudEnabled]
  );

  useEffect(() => {
    if (!cloudEnabled || activeMenu !== "about") return;
    if (changelogsLoadedRef.current) return;
    let cancelled = false;
    setChangelogsLoading(true);
    remoteApi
      .fetchAppChangelogs()
      .then((list) => {
        if (!cancelled && Array.isArray(list) && list.length > 0) {
          changelogsLoadedRef.current = true;
          setRemoteChangelogs(list);
        }
      })
      .catch(() => {})
      .finally(() => {
        if (!cancelled) setChangelogsLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [cloudEnabled, activeMenu]);

  useEffect(() => {
    if (activeMenu !== "about") {
      setChangelogVisibleCount(10);
    }
  }, [activeMenu]);

  const [oauthSnapshot, setOauthSnapshot] = useState<OAuthIdentitiesSnapshotCompat | null>(null);
  const [oauthLoading, setOauthLoading] = useState(false);
  const [oauthBusyProvider, setOauthBusyProvider] = useState<string | null>(null);
  const [confirmUnbindProvider, setConfirmUnbindProvider] = useState<string | null>(null);
  const [pendingOAuthBind, setPendingOAuthBind] = useState<{
    providerCode: string;
    providerName: string;
    state: string;
    startedAt: number;
  } | null>(null);
  const [oauthFeedback, setOauthFeedback] = useState<{
    kind: "success" | "error";
    text: string;
  } | null>(null);
  const oauthPollInFlightRef = useRef(false);
  const oauthCompletedStateRef = useRef("");

  const refreshOAuthIdentities = useCallback(async () => {
    if (!account?.signed_in || typeof oauthBindApi.listMyOAuthIdentities !== "function") {
      setOauthSnapshot(null);
      return;
    }
    setOauthLoading(true);
    try {
      const snap = await oauthBindApi.listMyOAuthIdentities();
      setOauthSnapshot(snap ?? null);
    } catch {
      // Keep existing snapshot or empty fallback when offline or unavailable.
    } finally {
      setOauthLoading(false);
    }
  }, [account?.signed_in]);

  useEffect(() => {
    if (!cloudEnabled || !account?.signed_in) {
      setOauthSnapshot(null);
      setPendingOAuthBind(null);
      setConfirmUnbindProvider(null);
      setOauthFeedback(null);
      oauthCompletedStateRef.current = "";
      return;
    }
    if (activeMenu === "account" || isMobile) {
      void refreshOAuthIdentities();
    }
  }, [
    cloudEnabled,
    account?.signed_in,
    account?.email,
    account?.cloud_url,
    activeMenu,
    isMobile,
    oauthRefreshNonce,
    refreshOAuthIdentities,
  ]);

  const pendingBindState = pendingOAuthBind?.state ?? "";
  const pendingBindCode = pendingOAuthBind?.providerCode ?? "";
  const pendingBindName = pendingOAuthBind?.providerName ?? "";
  const pendingBindStartedAt = pendingOAuthBind?.startedAt ?? 0;

  useEffect(() => {
    if (!pendingBindState || !account?.signed_in) return;
    if (typeof oauthBindApi.pollOAuthBindStatus !== "function") return;
    let cancelled = false;
    oauthPollInFlightRef.current = false;

    const finishBindSuccess = () => {
      if (oauthCompletedStateRef.current === pendingBindState) return;
      oauthCompletedStateRef.current = pendingBindState;
      setPendingOAuthBind(null);
      const msg = t("oauthBind.bindSuccess", { provider: pendingBindName || pendingBindCode });
      setOauthFeedback({ kind: "success", text: msg });
      onShowToast?.(msg);
      void refreshOAuthIdentities();
    };

    const finishBindError = (rawMsg: string) => {
      if (oauthCompletedStateRef.current === pendingBindState) return;
      oauthCompletedStateRef.current = pendingBindState;
      setPendingOAuthBind(null);
      const msg = t("oauthBind.bindFailed", { msg: rawMsg });
      setOauthFeedback({ kind: "error", text: msg });
      onShowToast?.(msg);
    };

    const pollNow = () => {
      if (
        cancelled ||
        oauthPollInFlightRef.current ||
        oauthCompletedStateRef.current === pendingBindState
      ) {
        return;
      }
      if (pendingBindStartedAt > 0 && Date.now() - pendingBindStartedAt > 180_000) {
        finishBindError("Timed out");
        return;
      }
      oauthPollInFlightRef.current = true;
      void oauthBindApi
        .pollOAuthBindStatus?.(pendingBindState)
        .then((res) => {
          if (cancelled || !res) return;
          if (res.status === "success") {
            finishBindSuccess();
          } else if (
            res.status === "error" ||
            res.status === "expired" ||
            res.status === "cancelled"
          ) {
            finishBindError((res.error ?? "").trim() || res.status);
          }
        })
        .catch(() => {})
        .finally(() => {
          oauthPollInFlightRef.current = false;
        });
    };

    const onVisibilityChange = () => {
      if (typeof document === "undefined" || document.visibilityState === "visible") {
        pollNow();
      }
    };

    const timer = window.setInterval(pollNow, 1200);
    window.addEventListener("focus", pollNow);
    document.addEventListener("visibilitychange", onVisibilityChange);

    let unlistenWakeup: (() => void) | undefined;
    void listenHostEvent("app-sso-wakeup", () => {
      pollNow();
    })
      .then((fn) => {
        if (cancelled) fn();
        else unlistenWakeup = fn;
      })
      .catch(() => {});

    return () => {
      cancelled = true;
      window.clearInterval(timer);
      window.removeEventListener("focus", pollNow);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      unlistenWakeup?.();
    };
  }, [
    account?.signed_in,
    onShowToast,
    pendingBindCode,
    pendingBindName,
    pendingBindStartedAt,
    pendingBindState,
    refreshOAuthIdentities,
    t,
  ]);

  const handleStartOAuthBind = useCallback(
    async (providerCode: string, providerName: string) => {
      if (typeof oauthBindApi.startOAuthBindFlow !== "function") return;
      setOauthFeedback(null);
      setConfirmUnbindProvider(null);
      oauthCompletedStateRef.current = "";
      setOauthBusyProvider(providerCode);
      try {
        const res = await oauthBindApi.startOAuthBindFlow(providerCode);
        await remoteApi.openExternalUrl(res.authorize_url);
        setPendingOAuthBind({
          providerCode,
          providerName,
          state: res.state,
          startedAt: Date.now(),
        });
      } catch (err) {
        const raw = err instanceof Error ? err.message : String(err);
        const msg = t("oauthBind.bindFailed", { msg: raw });
        setOauthFeedback({ kind: "error", text: msg });
        onShowToast?.(msg);
      } finally {
        setOauthBusyProvider(null);
      }
    },
    [onShowToast, t]
  );

  const handleConfirmOAuthUnbind = useCallback(
    async (providerCode: string, providerName: string) => {
      if (typeof oauthBindApi.unbindOAuthIdentity !== "function") return;
      setOauthFeedback(null);
      setConfirmUnbindProvider(null);
      setOauthBusyProvider(providerCode);
      try {
        await oauthBindApi.unbindOAuthIdentity(providerCode);
        const msg = t("oauthBind.unbindSuccess", { provider: providerName });
        setOauthFeedback({ kind: "success", text: msg });
        onShowToast?.(msg);
        await refreshOAuthIdentities();
      } catch (err) {
        const raw = err instanceof Error ? err.message : String(err);
        setOauthFeedback({ kind: "error", text: raw });
        onShowToast?.(raw);
      } finally {
        setOauthBusyProvider(null);
      }
    },
    [onShowToast, refreshOAuthIdentities, t]
  );

  const changelogPreview = useMemo(() => {
    if (remoteChangelogs && remoteChangelogs.length > 0) {
      return remoteChangelogs.map((cl) => ({
        version: cl.version,
        date: cl.date,
        title: isZhLocale ? cl.title_zh || cl.title_en : cl.title_en || cl.title_zh,
        items:
          isZhLocale
            ? cl.items_zh && cl.items_zh.length > 0
              ? cl.items_zh
              : cl.items_en
            : cl.items_en && cl.items_en.length > 0
              ? cl.items_en
              : cl.items_zh,
      }));
    }
    return [
      {
        version: flavorInfo?.app_version ?? "0.1.8.0021",
        date: "2026-12-01",
        title: t("app.cl018Title"),
        items: [
          t("app.cl018Item1"),
          t("app.cl018Item2"),
          t("app.cl018Item3"),
          t("app.cl018Item4"),
        ],
      },
      {
        version: "0.1.7",
        date: "2026-11-22",
        title: t("app.cl017Title"),
        items: [t("app.cl017Item1"), t("app.cl017Item2")],
      },
    ];
  }, [remoteChangelogs, isZhLocale, flavorInfo?.app_version, t]);

  const visibleChangelogs = useMemo(
    () => changelogPreview.slice(0, changelogVisibleCount),
    [changelogPreview, changelogVisibleCount]
  );

  const showMobileSubLayer =
    isMobile && (mobileSubpage !== null || exitingMobileSubpage !== null);
  const isMobileHubHiddenBehindSub =
    isMobile && mobileSubpage !== null && meNavMotion === "idle";

  const mobileHubLayerNode = isMobile
    ? (() => {
        const totalBoundCount = (cloudNodes ?? []).length;
        const onlineBoundCount = (cloudNodes ?? []).filter((n) => isBoundDeviceOnline(n)).length;
    const localCodeRaw = privateCloud?.peer_code ?? "";
    const formattedLocalCode = localCodeRaw
      ? localCodeRaw.replace(/(\d{3})(?=\d)/g, "$1 ")
      : agentHostStatus?.host_name || "— — —";
    const currentLocaleName =
      locales.find((l) => l.code === language)?.nativeName ?? language;
    const userTitle =
      cloudEnabled && account?.signed_in
        ? account.display_name || account.email || t("mobile.tabMe")
        : cloudEnabled
          ? t("me.loginTitle")
          : t("app.brand");
    const effectiveAvatar = resolveEffectiveAvatar(account, localAvatar);
    const avatarSeed = account?.email || account?.device_id || "kuku";

    const openProfile = () => {
      if (!cloudEnabled) {
        openMobileSubpage("private_net");
        return;
      }
      if (account?.signed_in) {
        openMobileSubpage("account");
      } else {
        triggerHapticSafe("light");
        onOpenAuthModal("login");
      }
    };
    const scan = () => {
      triggerHapticSafe("light");
      onOpenQrScanner();
    };
    const entries: Array<{
      key: CleanSettingsMenuSection | "about" | "plugins" | "feedback";
      icon: LucideIcon;
      title: string;
      detail: ReactNode;
    }> = [
      ...(props.onOpenPlugins
        ? [
            {
              key: "plugins" as const,
              icon: Puzzle,
              title: isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle"),
              detail: <>{t("plugins.mobileEnabledBadge", { count: enabledPlugins.length })}</>,
            },
          ]
        : []),
      {
        key: "general",
        icon: SlidersHorizontal,
        title: t("mobile.settingsMenuGeneral"),
        detail: <>{theme === "dark" ? t("app.themeDark") : t("app.themeLight")} · {currentLocaleName}</>,
      },
      {
        key: "display",
        icon: Monitor,
        title: t("plugins.coreTabDisplayNet"),
        detail: <>{globalDataSaver ? t("stage.dataSaverIdleZeroBadge") : t("me.officialNet")}</>,
      },
      {
        key: "private_net",
        icon: Network,
        title: t("plugins.coreNetConnectionCardTitle"),
        detail: <>{privateCloud?.enabled ? t("me.privateNetOn") : selfHostedNodes.length > 0 ? t("me.relayCount", { count: selfHostedNodes.length }) : t("me.officialNet")}</>,
      },
      {
        key: "security",
        icon: ShieldCheck,
        title: t("plugins.coreTabSecurityPerm"),
        detail: appLockConfig.enabled
          ? t("me.appLockEnabled")
          : agentHostStatus?.listening
            ? t("me.hostingOn")
            : t("me.tapToConfigure"),
      },
      {
        key: "about",
        icon: Info,
        title: isStoreChannel ? t("desk.secAboutApp") : t("mobile.settingsMenuAboutUpdates"),
        detail: <>v{flavorInfo?.app_version ?? "0.1.9"}</>,
      },
      ...(hasEnabledPlugins
        ? [
            {
              key: "extensions" as const,
              icon: Puzzle,
              title: t("plugins.coreTabExtensions"),
              detail: <>{enabledPlugins.length}</>,
            },
          ]
        : []),
      ...(cloudEnabled
        ? [
            {
              key: "feedback" as const,
              icon: MessageSquare,
              title: t("me.menuFeedback"),
              detail: t("me.feedbackSub"),
            },
          ]
        : []),
    ];

      return (
        <section
          key="me-hub-layer"
          ref={mobileHubRef}
          data-me-hub-hidden={isMobileHubHiddenBehindSub ? "true" : undefined}
          data-me-motion={
            meNavMotion === "push"
              ? "hub-exit-push"
              : meNavMotion === "pop"
              ? "hub-enter-pop"
              : undefined
          }
          aria-hidden={mobileSubpage !== null || undefined}
          inert={mobileSubpage !== null || undefined}
          className="kr-me-hub kr-scroll ku-mobile-profile"
        >
        <header className="flex items-center justify-between" data-tauri-drag-region={props.macOverlay || undefined}>
          <h1 className="mr-auto text-lg font-semibold tracking-tight">{t("mobile.tabMe")}</h1>
          {cloudEnabled ? props.announcementsButton : null}
          <Button type="button" size="icon" variant="ghost" className="size-10"
            aria-label={theme === "dark" ? t("app.themeLight") : t("app.themeDark")}
            onClick={() => {
              triggerHapticSafe("light");
              setTheme(theme === "dark" ? "light" : "dark");
            }}>
            {theme === "dark" ? <SunIcon size={18} /> : <MoonIcon size={18} />}
          </Button>
        </header>
        <div className="relative">
          <div className="relative flex items-center">
            <Search className="pointer-events-none absolute left-3 size-4 text-muted-foreground" aria-hidden="true" />
            <Input
              ref={searchInputRef}
              type="text"
              role="searchbox"
              value={searchQuery}
              aria-label={t("desk.settingsSearchAria")}
              placeholder={t("desk.settingsSearchPlaceholder")}
              className={`h-9 pl-9 text-sm ${searchQuery ? "pr-8" : "pr-3"}`}
              onFocus={() => setSearchOpen(true)}
              onChange={(e) => {
                setSearchQuery(e.target.value);
                setSearchOpen(true);
              }}
              onKeyDown={handleSearchKeyDown}
            />
            {searchQuery && (
              <Button
                type="button"
                variant="ghost"
                size="icon"
                className="absolute right-1 size-7 text-muted-foreground"
                aria-label={t("desk.settingsSearchClear")}
                onClick={() => {
                  setSearchQuery("");
                  searchInputRef.current?.focus();
                }}
              >
                <X className="size-3.5" />
              </Button>
            )}
          </div>
          {searchQuery.trim().length > 0 && (
            <div className="mt-2 divide-y divide-border overflow-hidden rounded-xl border border-border bg-card shadow-sm">
              {searchResults.length === 0 ? (
                <div className="px-3 py-3 text-center text-xs text-muted-foreground">
                  {t("desk.settingsSearchNoResults")}
                </div>
              ) : (
                searchResults.slice(0, 12).map((res) => (
                  <button
                    key={res.id}
                    type="button"
                    className="flex w-full items-center gap-2.5 px-3 py-2.5 text-left text-sm hover:bg-muted/60"
                    onClick={() => handleSelectSearchResult(res)}
                  >
                    {renderOutlineIcon(res.icon)}
                    <span className="min-w-0 flex-1 truncate font-medium">{res.title}</span>
                    <Badge variant="secondary" className="shrink-0 text-[11px] font-normal">
                      {res.menuLabel}
                    </Badge>
                  </button>
                ))
              )}
            </div>
          )}
        </div>
        <div className="flex items-center gap-2">
          <Button type="button" variant="ghost" size="icon" className="size-[52px] shrink-0 rounded-full"
            aria-label={onOpenAvatarPicker ? t("avatar.editEntryBtn") : userTitle}
            onClick={() => {
              if (!onOpenAvatarPicker) return openProfile();
              triggerHapticSafe("light");
              onOpenAvatarPicker();
            }}>
            <UserAvatar avatar={effectiveAvatar} seed={avatarSeed} size={52}
              signedIn={Boolean(account?.signed_in || effectiveAvatar)}
              online={Boolean(account?.cloud_online)} showOnlineDot={Boolean(account?.signed_in)} />
          </Button>
          <Button type="button" variant="ghost" className="h-auto min-w-0 flex-1 justify-start px-2 py-2 text-left"
            data-mobile-profile="" onClick={openProfile}>
            <span className="grid min-w-0 flex-1 gap-1">
              <span className="truncate text-lg font-semibold">{userTitle}</span>
              <span className="text-xs leading-5 font-normal whitespace-normal text-muted-foreground">
                {cloudEnabled
                  ? account?.signed_in
                    ? t("me.boundDevicesStat", { total: totalBoundCount, online: onlineBoundCount })
                    : t("me.loginDesc")
                  : privateCloud?.enabled
                    ? t("me.privateNetOn")
                    : t("me.officialNet")}
              </span>
            </span>
            <ChevronRight className="text-muted-foreground" />
          </Button>
        </div>
        <div className="grid grid-cols-2 gap-2">
          <Button type="button" variant="outline" className="h-auto min-h-11 whitespace-normal"
            title={t("mobile.qrDirectBtn")} data-mobile-scan="" onClick={scan}>
            <ScanLine />{t("me.scanBtn")}
          </Button>
          <Button type="button" variant="outline" className="h-auto min-h-11 whitespace-normal"
            data-mobile-add="" onClick={() => {
              triggerHapticSafe("light");
              (onOpenAddPeerModal ?? onOpenAddModal)();
            }}>
            <Plus />{t("me.addDeviceBtn")}
          </Button>
        </div>
        <div className="flex flex-wrap items-center gap-x-2 rounded-xl bg-muted/55 p-3">
          <div className="min-w-0">
            <div className="text-xs text-muted-foreground">{t("proHome.assistLocalIdLabel")}</div>
            <div className="mt-1 text-base font-semibold tracking-wide break-words tabular-nums">{formattedLocalCode}</div>
          </div>
          {localCodeRaw && (
            <Button type="button" size="icon" variant="ghost" className="size-10 shrink-0"
              aria-label={t("hosts.copyBtn")} onClick={() => {
                triggerHapticSafe("light");
                handleCopyLocalPeer(localCodeRaw);
              }}><Copy /></Button>
          )}
          <Button type="button" variant="ghost" className="ml-auto h-10 px-1 text-xs text-muted-foreground"
            onClick={() => openMobileSubpage("security")}>
            <span className={agentHostStatus?.listening ? "size-1.5 rounded-full bg-emerald-600" : "size-1.5 rounded-full bg-muted-foreground/50"} />
            {t(agentHostStatus?.listening ? "me.hostingOn" : "me.hostingOff")}
            <ChevronRight />
          </Button>
        </div>
        <nav className="grid min-w-0 divide-y" aria-label={t("mobile.tabMe")}>
          {entries.map(({ key, icon: Icon, title, detail }) => (
            <Button type="button" variant="ghost" key={key} data-mobile-setting={key}
              className="h-auto min-h-[54px] min-w-0 justify-start gap-3 rounded-none px-1 py-2 text-left"
              onClick={() => {
                if (key === "plugins") {
                  triggerHapticSafe("light");
                  props.onOpenPlugins?.();
                  return;
                }
                if (key !== "feedback") return openMobileSubpage(key);
                triggerHapticSafe("light");
                onOpenAboutFeedback?.("feedback");
              }}>
              <Icon className="size-[18px]" />
              <span className="min-w-0 flex-1 whitespace-normal">{title}</span>
              <span className="max-w-[45%] truncate text-right text-xs font-normal text-muted-foreground">{detail}</span>
              <ChevronRight className="text-muted-foreground" />
            </Button>
          ))}
        </nav>
      </section>
      );
    })()
    : null;

  if (isMobile && !showMobileSubLayer) {
    return (
      <div className="ku-me-parallax-stage" data-me-stage="hub">
        {mobileHubLayerNode}
        {null}
      </div>
    );
  }

  const currentMobileSection = mobileSubpage ?? exitingMobileSubpage ?? activeMenu;
  const activeMobileTitle =
    currentMobileSection === "account"
      ? t("mobile.meAccountSection")
      : currentMobileSection === "about"
        ? isStoreChannel
          ? t("desk.secAboutApp")
          : t("mobile.settingsMenuAboutUpdates")
        : menuItems.find((m) => m.key === currentMobileSection)?.label ??
          t("mobile.tabMe");

  const renderWindowsServiceBridgeRow = (withDivider = false) => {
    if (!isWinDesktop || !winPrelogin?.supported) return null;
    const installed = Boolean(winPrelogin.service_installed);
    const running = Boolean(winPrelogin.service_running);
    const statusLabel = installed
      ? running
        ? t("kuku.winServiceBridgeRunning")
        : t("kuku.winServiceBridgeStopped")
      : t("kuku.winServiceBridgeNotInstalled");
    return (
      <div
        data-win-service-bridge-row=""
        style={{
          ...(withDivider
            ? {
                borderTop: "1px solid var(--border-subtle)",
                paddingTop: 8,
              }
            : {
                padding: "10px 12px",
                borderRadius: 9,
                background: "var(--bg-elevated)",
                border: "1px solid var(--border-subtle)",
              }),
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
            gap: 10,
            flexWrap: "wrap",
          }}
        >
          <div style={{ flex: "1 1 220px", minWidth: 0 }}>
            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: 6,
                flexWrap: "wrap",
              }}
            >
              <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                {t("kuku.winServiceBridgeTitle")}
              </span>
              <span
                className={`kr-status-pill ${installed && running ? "online" : ""}`}
                style={{ fontSize: 10.5 }}
              >
                {statusLabel}
              </span>
            </div>
            <div
              style={{
                fontSize: withDivider ? 11.5 : 11,
                color: "var(--text-muted)",
                marginTop: withDivider ? 0 : 2,
                lineHeight: withDivider ? 1.4 : 1.45,
              }}
            >
              {t("kuku.winServiceBridgeDesc")}
            </div>
          </div>
          <Button
            type="button"
            variant={installed && running ? "outline" : "default"}
            size="sm"
            disabled={winPreloginBusy}
            style={{ flexShrink: 0 }}
            onClick={() => {
              setWinPreloginBusy(true);
              setWinPreloginMsg(null);
              void remoteApi
                .installWindowsPreloginService()
                .then((st) => {
                  setWinPrelogin(st);
                  setWinPreloginMsg(t("kuku.winPreLoginSuccessToast"));
                  onRefreshAgentStatus();
                })
                .catch((err: unknown) => {
                  setWinPreloginMsg(String(err));
                })
                .finally(() => setWinPreloginBusy(false));
            }}
          >
            {installed
              ? t("kuku.winServiceBridgeRepairBtn")
              : t("kuku.winServiceBridgeInstallBtn")}
          </Button>
        </div>
        {winPreloginMsg && (
          <div
            style={{
              fontSize: 11.5,
              color: "var(--accent-primary, #6366f1)",
              fontWeight: 500,
            }}
          >
            {winPreloginMsg}
          </div>
        )}
      </div>
    );
  };

  const desktopToggleGridStyle: CSSProperties = {
    display: "grid",
    gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 320px), 1fr))",
    gap: 10,
  };
  const desktopToggleTileStyle: CSSProperties = {
    display: "flex",
    alignItems: "center",
    justifyContent: "space-between",
    gap: 10,
    padding: "8px 10px",
    borderRadius: 8,
    background: "var(--bg-elevated)",
    border: "1px solid var(--border-subtle)",
    cursor: "pointer",
  };

  const renderHostMinDirectEncryptionButtons = (compact = false) => (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: compact
          ? "repeat(3, minmax(0, 1fr))"
          : "repeat(auto-fit, minmax(min(100%, 145px), 1fr))",
        gap: 6,
      }}
    >
      {(
        [
          { mode: "none" as DirectCipherMode, label: t("kuku.hostMinDirectEncNone") },
          { mode: "weak" as DirectCipherMode, label: t("kuku.hostMinDirectEncWeak") },
          { mode: "full" as DirectCipherMode, label: t("kuku.hostMinDirectEncFull") },
        ] as const
      ).map((opt) => {
        const active = hostMinDirectEncryptionMode === opt.mode;
        return (
          <Button
            key={opt.mode}
            type="button"
            size="sm"
            variant={active ? "default" : "outline"}
            aria-pressed={active}
            style={{
              height: "auto",
              minHeight: compact ? 30 : 34,
              padding: compact ? "5px 8px" : "7px 10px",
              fontSize: compact ? 11 : 12,
              whiteSpace: "normal",
              lineHeight: 1.25,
            }}
            onClick={() =>
              void handleSaveRouteAndRelayPrefs({
                hostMinDirectEncryptionMode: opt.mode,
              })
            }
          >
            {opt.label}
          </Button>
        );
      })}
    </div>
  );

  const renderMacosTccRecoveryBlock = (screenGranted: boolean, inputGranted: boolean) => {
    if (!isMacDesktop || !desktopPermissions?.supported || (screenGranted && inputGranted)) {
      return null;
    }
    const macPerm = desktopPermissions as typeof desktopPermissions & {
      macos_bundle_path?: string | null;
      macos_app_translocated?: boolean;
      macos_outside_applications?: boolean;
    };
    const macOutsideApps = Boolean(
      macPerm.macos_app_translocated || macPerm.macos_outside_applications
    );
    const resetCmd =
      "tccutil reset ScreenCapture com.kukuvm.remote && tccutil reset Accessibility com.kukuvm.remote";
    return (
      <div
        role="alert"
        className="rounded-lg border border-amber-500/40 bg-amber-500/10 px-3 py-2.5"
        style={{ display: "flex", flexDirection: "column", gap: 6 }}
      >
        <div style={{ fontSize: 12, fontWeight: 600 }}>
          {t(macOutsideApps ? "macosPerm.outsideAppsWarnTitle" : "macosPerm.staleTccTitle")}
        </div>
        <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
          {macOutsideApps
            ? t("macosPerm.outsideAppsWarnDesc", { path: macPerm.macos_bundle_path || "" })
            : t("macosPerm.staleTccDesc")}
        </div>
        <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
          {onResetMacosTcc && (
            <Button type="button" variant="outline" size="sm" onClick={onResetMacosTcc}>
              {t("macosPerm.resetTccBtn")}
            </Button>
          )}
          {onRelaunchApp && (
            <Button type="button" variant="outline" size="sm" onClick={onRelaunchApp}>
              {t("macosPerm.relaunchBtn")}
            </Button>
          )}
          <Button
            type="button"
            variant="ghost"
            size="sm"
            onClick={() => {
              void copyTextSafe(resetCmd).then((ok) =>
                onShowToast?.(ok ? t("macosPerm.copyResetCmdToast") : t("desk.copyFailed"))
              );
            }}
          >
            {t("macosPerm.copyResetCmdBtn")}
          </Button>
        </div>
      </div>
    );
  };

  const renderSecurityPrivacyDefaultsCard = () => (
    <Card
      id="sec-sec-privacy"
      data-settings-anchor="sec-sec-privacy"
      data-flash={flashingAnchor === "sec-sec-privacy" ? "true" : undefined}
      className="overflow-visible p-5 shadow-none"
      style={{ gap: 15 }}
    >
      <h3 className="text-sm font-semibold">{t("stage.privacyDefaultsTitle")}</h3>
      <label
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 12,
          cursor: "pointer",
        }}
      >
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
            {t("stage.prefDefaultBlackoutTitle")}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
            {t("stage.prefDefaultBlackoutDesc")}
          </div>
        </div>
        <Switch
          checked={stagePrefs.defaultPrivacyBlackoutOnConnect}
          onCheckedChange={(checked) => {
            triggerHapticSafe("light");
            updateStagePrefs({ defaultPrivacyBlackoutOnConnect: checked });
          }}
        />
      </label>

      <label
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 12,
          cursor: "pointer",
        }}
      >
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
            {t("stage.prefDefaultLockOnExitTitle")}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
            {t("stage.prefDefaultLockOnExitDesc")}
          </div>
        </div>
        <Switch
          checked={stagePrefs.defaultLockHostOnDisconnect}
          onCheckedChange={(checked) => {
            triggerHapticSafe("light");
            updateStagePrefs({ defaultLockHostOnDisconnect: checked });
          }}
        />
      </label>

      <label
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: 12,
          cursor: "pointer",
        }}
      >
        <div style={{ minWidth: 0 }}>
          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
            {t("stage.prefDefaultMuteHostTitle")}
          </div>
          <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
            {t("stage.prefDefaultMuteHostDesc")}
          </div>
        </div>
        <Switch
          checked={stagePrefs.defaultMuteHostOnConnect}
          onCheckedChange={(checked) => {
            triggerHapticSafe("light");
            updateStagePrefs({ defaultMuteHostOnConnect: checked });
          }}
        />
      </label>
    </Card>
  );

  const renderDirectEncryptionCard = (anchorId?: string) => {
    const activeShort =
      isWebControllerRuntime() || directEncryptionMode === "full"
        ? t("stage.encFullShort")
        : directEncryptionMode === "none"
          ? t("stage.encNoneShort")
          : t("stage.encWeakShort");
    return (
      <Card
        id={anchorId}
        data-settings-anchor={anchorId}
        data-flash={anchorId && flashingAnchor === anchorId ? "true" : undefined}
        className="overflow-visible p-5 shadow-none"
        style={{ display: "flex", flexDirection: "column", gap: 12 }}
      >
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: 8,
            flexWrap: "wrap",
          }}
        >
          <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
            {t("relayQoS.directEncTitle")}
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <span className="kr-status-pill online">{activeShort}</span>
            <span
              style={{
                fontSize: 11,
                fontWeight: 600,
                padding: "2px 8px",
                borderRadius: 999,
                background: "var(--bg-elevated)",
                border: "1px solid var(--border-subtle)",
                color: "var(--text-secondary)",
              }}
            >
              {t("relayQoS.relayLockedFullBadge")}
            </span>
          </div>
        </div>

        {isWebControllerRuntime() ? (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: 8,
              background: "var(--bg-elevated)",
              border: "1px solid var(--border-subtle)",
              fontSize: 12,
              color: "var(--text-secondary)",
              lineHeight: 1.5,
            }}
          >
            {t("relayQoS.webRelayFullOnlyNote")}
          </div>
        ) : (
          <>
            <div
              style={{
                display: "grid",
                gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 175px), 1fr))",
                gap: 8,
              }}
            >
              {(
                [
                  {
                    mode: "weak" as DirectCipherMode,
                    title: t("relayQoS.directEncWeakTitle"),
                    desc: t("relayQoS.directEncWeakDesc"),
                  },
                  {
                    mode: "none" as DirectCipherMode,
                    title: t("relayQoS.directEncNoneTitle"),
                    desc: t("relayQoS.directEncNoneDesc"),
                  },
                  {
                    mode: "full" as DirectCipherMode,
                    title: t("relayQoS.directEncFullTitle"),
                    desc: t("relayQoS.directEncFullDesc"),
                  },
                ] as const
              ).map((opt) => {
                const active = directEncryptionMode === opt.mode;
                return (
                  <Button
                    key={opt.mode}
                    type="button"
                    variant={active ? "default" : "outline"}
                    aria-pressed={active}
                    style={{
                      height: "auto",
                      padding: "9px 11px",
                      justifyContent: "flex-start",
                      textAlign: "left",
                      whiteSpace: "normal",
                      flexDirection: "column",
                      alignItems: "flex-start",
                      gap: 2,
                    }}
                    onClick={() =>
                      void handleSaveRouteAndRelayPrefs({
                        directEncryptionMode: opt.mode,
                      })
                    }
                  >
                    <span style={{ fontSize: 12.5, fontWeight: 700 }}>{opt.title}</span>
                    <span
                      style={{
                        fontSize: 11,
                        opacity: active ? 0.92 : 0.72,
                        fontWeight: 400,
                      }}
                    >
                      {opt.desc}
                    </span>
                  </Button>
                );
              })}
            </div>

            {directEncryptionMode === "none" && (
              <label
                style={{
                  display: "flex",
                  alignItems: "flex-start",
                  justifyContent: "space-between",
                  gap: 10,
                  paddingTop: 6,
                  cursor: "pointer",
                }}
              >
                <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                  <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                    {t("relayQoS.allowWanP2pUnencTitle")}
                  </span>
                  <span
                    style={{
                      fontSize: 11.5,
                      color: "var(--text-secondary)",
                      lineHeight: 1.45,
                    }}
                  >
                    {t("relayQoS.allowWanP2pUnencDesc")}
                  </span>
                </span>
                <Switch
                  checked={allowWanP2pUnencrypted}
                  onCheckedChange={(checked) =>
                    void handleSaveRouteAndRelayPrefs({
                      allowWanP2pUnencrypted: checked,
                    })
                  }
                />
              </label>
            )}
          </>
        )}

        {agentHostStatus?.supported && (
          <div
            style={{
              paddingTop: 10,
              borderTop: "1px solid var(--border-subtle)",
              display: "flex",
              flexDirection: "column",
              gap: 8,
            }}
          >
            <div>
              <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                {t("kuku.hostMinDirectEncTitle")}
              </div>
              <div style={{ fontSize: 11, color: "var(--text-secondary)", lineHeight: 1.45, marginTop: 2 }}>
                {t("kuku.hostMinDirectEncDesc")}
              </div>
            </div>
            {renderHostMinDirectEncryptionButtons()}
          </div>
        )}
      </Card>
    );
  };

  const subpageLayerMotion =
    isMobile && meNavMotion === "push"
      ? "sub-enter-push"
      : isMobile && meNavMotion === "pop"
      ? "sub-exit-pop"
      : undefined;

  const settingsContentNode = (
    <div
      key={isMobile ? "me-sub-layer" : undefined}
      className={isMobile ? "ku-me-subpage-layer" : "ku-settings"}
      data-me-motion={subpageLayerMotion}
      aria-hidden={isMobile && mobileSubpage === null ? true : undefined}
      style={
        isMobile
          ? undefined
          : {
              flex: 1,
              minHeight: 0,
              display: "flex",
              flexDirection: "column",
              overflow: "hidden",
            }
      }
    >
      {/* Section navigation on desktop / Native Level-2 Sticky Sub-Header on Mobile */}
      {isMobile ? (
        <header className="kr-me-subbar ku-me-subbar" data-tauri-drag-region={props.macOverlay || undefined}>
          <Button ref={mobileBackRef} type="button" variant="ghost" size="icon" className="size-10 shrink-0"
            aria-label={t("mobile.tabMe")} onClick={() => {
              triggerHapticSafe("light");
              closeMobileSubpage();
            }}>
            <ArrowLeft />
          </Button>
          <h2 className="min-w-0 flex-1 truncate text-center text-base font-semibold">{activeMobileTitle}</h2>
          {props.announcementsButton}
        </header>
      ) : (
        <nav className="ku-settings-nav" aria-label={t("mobile.aboutAndSecurity")}>
          {onCloseSettings && <Button type="button" variant="ghost" size="icon-sm"
            aria-label={t("proHome.toolbarBackHome")} title={t("proHome.toolbarBackHome")}
            onClick={onCloseSettings}><ArrowLeft /></Button>}
          <div className="ku-settings-sections">
            {menuItems.map((item) => (
              <Button type="button" key={item.key} title={item.label} data-section={item.key}
                variant={activeMenu === item.key ? "secondary" : "ghost"} size="sm"
                aria-current={activeMenu === item.key ? "page" : undefined}
                onClick={() => setActiveMenu(item.key)}>
                {navLabels[item.key]}
                {item.badge && <span className="size-1.5 rounded-full bg-[var(--online)]" />}
              </Button>
            ))}
          </div>
          <div className="ml-auto flex shrink-0 items-center gap-1.5">
            <div ref={searchBoxRef} className="relative flex items-center">
              <Search
                className="pointer-events-none absolute left-2.5 size-3.5 text-muted-foreground"
                aria-hidden="true"
              />
              <Input
                ref={searchInputRef}
                type="text"
                role="searchbox"
                value={searchQuery}
                aria-label={t("desk.settingsSearchAria")}
                placeholder={t("desk.settingsSearchPlaceholder")}
                className={`h-8 w-52 pl-8 text-xs md:text-xs transition-[width] duration-150 focus:w-64 sm:w-64 sm:focus:w-72 ${searchQuery ? "pr-7" : "pr-3"}`}
                onFocus={() => setSearchOpen(true)}
                onChange={(e) => {
                  setSearchQuery(e.target.value);
                  setSearchOpen(true);
                }}
                onKeyDown={handleSearchKeyDown}
              />
              {searchQuery && (
                <button
                  type="button"
                  aria-label={t("desk.settingsSearchClear")}
                  className="absolute right-1.5 inline-flex size-5 items-center justify-center rounded text-muted-foreground hover:bg-muted hover:text-foreground"
                  onClick={() => {
                    setSearchQuery("");
                    setSearchOpen(false);
                    searchInputRef.current?.focus();
                  }}
                >
                  <X className="size-3" />
                </button>
              )}
              {searchOpen && searchQuery.trim().length > 0 && (
                <div
                  role="listbox"
                  aria-label={t("desk.settingsSearchAria")}
                  className="absolute right-0 top-[calc(100%+6px)] z-50 max-h-80 w-[min(360px,85vw)] overflow-y-auto rounded-xl border border-border bg-popover p-1.5 text-popover-foreground shadow-lg"
                >
                  {searchResults.length === 0 ? (
                    <div className="px-3 py-3 text-center text-xs text-muted-foreground">
                      {t("desk.settingsSearchNoResults")}
                    </div>
                  ) : (
                    searchResults.map((res, idx) => {
                      const active = idx === activeSearchIndex;
                      return (
                        <button
                          key={res.id}
                          type="button"
                          role="option"
                          aria-selected={active}
                          className={`flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left text-xs transition-colors ${
                            active
                              ? "bg-accent text-accent-foreground"
                              : "hover:bg-muted/70"
                          }`}
                          onMouseEnter={() => setActiveSearchIndex(idx)}
                          onClick={() => handleSelectSearchResult(res)}
                        >
                          {renderOutlineIcon(res.icon)}
                          <span className="min-w-0 flex-1 truncate font-medium">
                            {res.title}
                          </span>
                          <Badge variant="secondary" className="shrink-0 text-[10px] font-normal">
                            {res.menuLabel}
                          </Badge>
                          {active && (
                            <span className="shrink-0 text-[10px] text-muted-foreground">
                              {t("desk.settingsSearchJumpHint")}
                            </span>
                          )}
                        </button>
                      );
                    })
                  )}
                </div>
              )}
            </div>
            {props.onOpenPlugins && (
              <Button
                type="button"
                variant="ghost"
                size="icon-sm"
                title={isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle")}
                aria-label={isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle")}
                onClick={props.onOpenPlugins}
              >
                <Puzzle />
              </Button>
            )}
            {cloudEnabled && !onCloseSettings && props.announcementsButton}
            {cloudEnabled && (
              <Button type="button" variant="ghost" size="icon-sm"
                title={t("app.feedbackShortMini")} aria-label={t("app.feedbackShortMini")}
                onClick={() => onOpenAboutFeedback?.("feedback")}><MessageSquare /></Button>
            )}
          </div>
        </nav>
      )}

      {/* Focused Content Panel + Desktop Right-Side Section Menu */}
      <div className={isMobile ? "flex min-h-0 flex-1 flex-col overflow-hidden" : "ku-settings-body"}>
      <div
        ref={isMobile ? undefined : settingsScrollRef}
        key={activeMenu}
        className={`kr-scroll${isMobile ? " kr-me-subpage-body" : " ku-settings-main"}`}
        style={
          isMobile
            ? {
                flex: 1,
                minHeight: 0,
                padding: "14px 16px 28px",
              }
            : undefined
        }
        onTouchStart={
          isMobile
            ? (e) => {
                if (e.touches.length === 1 && e.touches[0].clientX <= 32) {
                  edgeSwipeStartRef.current = {
                    x: e.touches[0].clientX,
                    y: e.touches[0].clientY,
                  };
                } else {
                  edgeSwipeStartRef.current = null;
                }
              }
            : undefined
        }
        onTouchEnd={
          isMobile
            ? (e) => {
                const start = edgeSwipeStartRef.current;
                edgeSwipeStartRef.current = null;
                if (!start || e.changedTouches.length === 0) return;
                const tEnd = e.changedTouches[0];
                const dx = tEnd.clientX - start.x;
                const dy = tEnd.clientY - start.y;
                if (dx > 68 && Math.abs(dy) < 48) {
                  triggerHapticSafe("light");
                  closeMobileSubpage();
                }
              }
            : undefined
        }
      >
        <div
          className={isMobile ? undefined : "ku-settings-stream"}
          style={
            isMobile
              ? {
                  maxWidth: 680,
                  display: "flex",
                  flexDirection: "column",
                  gap: 14,
                }
              : undefined
          }
        >
          {/* ================= 1. ACCOUNT & ABOUT (Clean Core) ================= */}
          {activeMenu === "account" && (
            <>
            {cloudEnabled && (
              <>
              <Card
                id="sec-account-profile"
                data-settings-anchor="sec-account-profile"
                data-flash={flashingAnchor === "sec-account-profile" ? "true" : undefined}
                className="ku-account-card overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 10 }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t("mobile.meAccountSection")}</span>
                  <span style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                    v{flavorInfo?.app_version ?? "0.1.8.0010"}
                  </span>
                </div>
                {account?.signed_in ? (
                  <>
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
                      <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
                        <UserAvatar
                          avatar={resolveEffectiveAvatar(account, localAvatar)}
                          seed={account.email || account.device_id || "kuku"}
                          size={44}
                          signedIn
                          online={Boolean(account.cloud_online)}
                          showOnlineDot
                        />
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 14.5, fontWeight: 600, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                            {account.display_name ?? account.email}
                          </div>
                          {account.email && (() => {
                            const relayEmail = Boolean(
                              oauthSnapshot?.is_oauth_relay_email ??
                                oauthSnapshot?.isOauthRelayEmail ??
                                isOAuthRelayEmail(account.email)
                            );
                            const oauthHasPassword = oauthSnapshot
                              ? Boolean(oauthSnapshot.has_password ?? oauthSnapshot.hasPassword)
                              : undefined;
                            const oauthTotpEnabled = Boolean(
                              oauthSnapshot?.totp_enabled ??
                                oauthSnapshot?.totpEnabled ??
                                totpStatus?.totp_enabled
                            );
                            const oauthEmailOtpRequired =
                              oauthSnapshot?.email_otp_required ??
                              oauthSnapshot?.emailOtpRequired;
                            return (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  flexWrap: "wrap",
                                  gap: 6,
                                  marginTop: 2,
                                }}
                              >
                                <span
                                  style={{
                                    fontSize: 12,
                                    color: "var(--text-muted)",
                                    overflow: "hidden",
                                    textOverflow: "ellipsis",
                                    whiteSpace: "nowrap",
                                    maxWidth: "100%",
                                  }}
                                >
                                  {account.email}
                                </span>
                                {relayEmail && (
                                  <span
                                    style={{
                                      fontSize: 10.5,
                                      fontWeight: 600,
                                      padding: "1px 6px",
                                      borderRadius: 999,
                                      background: "rgba(245, 158, 11, 0.14)",
                                      border: "1px solid rgba(245, 158, 11, 0.4)",
                                      color: "#d97706",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {t("accountEmail.relayBadge")}
                                  </span>
                                )}
                                {account.cloud_url && onOpenEmailBind && (
                                  <Button
                                    type="button"
                                    variant={relayEmail ? "default" : "outline"}
                                    size="sm"
                                    style={{
                                      height: 22,
                                      minHeight: 22,
                                      padding: "0 8px",
                                      fontSize: 11,
                                      flexShrink: 0,
                                    }}
                                    onClick={() => {
                                      triggerHapticSafe("light");
                                      onOpenEmailBind({
                                        hasPassword: oauthHasPassword,
                                        totpEnabled: oauthTotpEnabled,
                                        isRelayEmail: relayEmail,
                                        emailOtpRequired: oauthEmailOtpRequired,
                                      });
                                    }}
                                  >
                                    {relayEmail
                                      ? t("accountEmail.bindBtn")
                                      : t("accountEmail.changeBtn")}
                                  </Button>
                                )}
                              </div>
                            );
                          })()}
                        </div>
                      </div>
                      {onOpenAvatarPicker && (
                        <Button
                          type="button"
                          variant="outline" size="sm"
                          style={{ height: 32, minHeight: 32, padding: "0 10px", fontSize: 12, flexShrink: 0 }}
                          onClick={() => {
                            triggerHapticSafe("light");
                            onOpenAvatarPicker();
                          }}
                        >
                          {t("avatar.editEntryBtn")}
                        </Button>
                      )}
                    </div>
                    {account.cloud_url &&
                      Boolean(
                        oauthSnapshot?.is_oauth_relay_email ??
                          oauthSnapshot?.isOauthRelayEmail ??
                          isOAuthRelayEmail(account.email)
                      ) && (
                        <div
                          style={{
                            fontSize: 11.5,
                            padding: "7px 10px",
                            borderRadius: 8,
                            background: "rgba(245, 158, 11, 0.08)",
                            border: "1px solid rgba(245, 158, 11, 0.28)",
                            color: "var(--text-secondary)",
                            lineHeight: 1.45,
                          }}
                        >
                          {t("accountEmail.relayHint")}
                        </div>
                      )}
                    {account.cloud_url && (() => {
                      const isLanOnlyPaused =
                        Boolean(agentHostStatus?.lan_only_mode) && !account.cloud_online;
                      return (
                        <div
                          style={{
                            fontSize: 12,
                            display: "flex",
                            alignItems: "center",
                            flexWrap: "wrap",
                            gap: 6,
                            color: account.cloud_online
                              ? "var(--online-text)"
                              : isLanOnlyPaused
                                ? "var(--text-secondary)"
                                : account.cloud_error
                                  ? "var(--danger-text)"
                                  : "var(--text-secondary)",
                          }}
                        >
                          <span
                            style={{
                              width: 7,
                              height: 7,
                              borderRadius: 999,
                              flexShrink: 0,
                              background: account.cloud_online
                                ? "var(--online)"
                                : isLanOnlyPaused
                                  ? "#64748b"
                                  : account.cloud_error
                                    ? "var(--danger)"
                                    : "#f59e0b",
                            }}
                          />
                          <span>
                            {account.cloud_online
                              ? t("app.cloudSignalOnline")
                              : isLanOnlyPaused
                                ? t("app.cloudSignalPausedLanOnly")
                                : account.cloud_error
                                  ? t("app.cloudSignalError", { error: account.cloud_error })
                                  : t("app.cloudSignalConnecting")}
                          </span>
                          {isLanOnlyPaused && (
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11 }}
                              onClick={() => {
                                triggerHapticSafe("light");
                                if (onUpdateHostPreferences) {
                                  onUpdateHostPreferences({ lanOnlyMode: false });
                                } else {
                                  void remoteApi
                                    .setAgentHostPreferences({ lanOnlyMode: false })
                                    .then(() => onRefreshAgentStatus());
                                }
                              }}
                            >
                              {t("app.disableLanOnlyQuickBtn")}
                            </Button>
                          )}
                        </div>
                      );
                    })()}
                    <div
                      style={{
                        fontSize: 11.5,
                        padding: "7px 10px",
                        borderRadius: 8,
                        background:
                          account.trust_mode === "temporary"
                            ? "rgba(245, 158, 11, 0.12)"
                            : "var(--bg-elevated)",
                        border: `1px solid ${
                          account.trust_mode === "temporary"
                            ? "rgba(245, 158, 11, 0.4)"
                            : "var(--border-subtle)"
                        }`,
                        color:
                          account.trust_mode === "temporary"
                            ? "#d97706"
                            : "var(--text-secondary)",
                        fontWeight: account.trust_mode === "temporary" ? 600 : 400,
                        lineHeight: 1.45,
                      }}
                    >
                      {account.trust_mode === "temporary"
                        ? t("kuku.trustBadgeTemp", { mins: account.temp_idle_timeout_mins ?? 30 })
                        : t("kuku.trustBadgeTrusted")}
                    </div>
                    {isMobile ? (
                      <div style={{ display: "flex", flexDirection: "column", gap: 8, marginTop: 2 }}>
                        <Button size="sm" onClick={onOpenQrScanner}>
                          {t("kuku.qrScanDesktopBtn")}
                        </Button>
                        <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                          {account.cloud_url && (
                            <Button variant="outline" size="sm" style={{ flex: 1 }} onClick={onOpenAccountManage}>
                              {t("app.accountManageBtn")}
                            </Button>
                          )}
                          <Button variant="outline" size="sm" className="text-destructive hover:text-destructive" style={{ flex: 1 }} onClick={onSignOut}>
                            {t("app.signOutBtn")}
                          </Button>
                        </div>
                      </div>
                    ) : (
                      <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 2 }}>
                        {account.cloud_url && (
                          <Button size="sm" onClick={onOpenAccountManage}>
                            {t("app.accountManageBtn")}
                          </Button>
                        )}
                        <Button variant="outline" size="sm" className="text-destructive hover:text-destructive" onClick={onSignOut}>
                          {t("app.signOutBtn")}
                        </Button>
                      </div>
                    )}
                    {cloudEnabled && account.cloud_url && (
                      <div
                        id="sec-account-totp"
                        data-flash={flashingAnchor === "sec-account-totp" ? "true" : undefined}
                        style={{ marginTop: 12 }}
                      >
                        <TotpTwoFactorPanel
                          status={totpStatus}
                          loading={totpLoading}
                          locale={language.startsWith("zh") ? "zh" : "en"}
                          onRefresh={refreshTotpStatus}
                          onSetup={(password) => remoteApi.totp2faSetup(password)}
                          onConfirm={(code) => remoteApi.totp2faConfirm(code)}
                          onDisable={(payload) =>
                            remoteApi.totp2faDisable({
                              password: payload.password,
                              code: payload.code,
                              recoveryCode: payload.recovery_code,
                            })
                          }
                          onRegenerateRecovery={(code) => remoteApi.totp2faRegenerateRecovery(code)}
                          onUpdatePolicy={(requireEvenWithPiv) =>
                            remoteApi.totp2faSetPolicy(requireEvenWithPiv)
                          }
                        />
                      </div>
                    )}
                    {cloudEnabled &&
                      account.cloud_url &&
                      account.trust_mode !== "temporary" &&
                      onEnableSessionPrefsSyncWithTotp &&
                      onUpdateSessionPrefsSyncWithPassphrase &&
                      onUnlockSessionPrefsSync &&
                      onDisableSessionPrefsSync && (
                        <div
                          id="sec-account-cloud-sync"
                          data-flash={flashingAnchor === "sec-account-cloud-sync" ? "true" : undefined}
                        >
                        <SessionPrefsCloudSyncCard
                          t={t}
                          totpEnabled={Boolean(totpStatus?.totp_enabled)}
                          enabled={sessionPrefsSyncEnabled}
                          authMode={sessionPrefsSyncAuthMode}
                          needsUnlock={sessionPrefsSyncNeedsUnlock}
                          hasCloudEnvelope={hasCloudSessionPrefsEnvelope}
                          hasLocalPassphrase={hasSessionPrefsSyncPassphrase}
                          onEnableWithTotp={onEnableSessionPrefsSyncWithTotp}
                          onUpdateWithPassphrase={onUpdateSessionPrefsSyncWithPassphrase}
                          onUnlockWithPassphrase={onUnlockSessionPrefsSync}
                          onDisable={onDisableSessionPrefsSync}
                        />
                        </div>
                      )}
                  </>
                ) : (
                  <>
                    <div style={{ fontSize: 12.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                      {t("hosts.signInPromptDesc")}
                    </div>
                    <div style={{ display: "flex", gap: 8 }}>
                      {isMobile ? (
                        <>
                          <Button
                            size="sm"
                            style={{ flex: 1 }}
                            onClick={() => onOpenAuthModal("login")}
                          >
                            {t("app.modeLogin")}
                          </Button>
                          <Button
                            variant="outline" size="sm"
                            style={{ flex: 1 }}
                            onClick={() => onOpenAuthModal("register")}
                          >
                            {t("app.modeRegister")}
                          </Button>
                        </>
                      ) : (
                        <>
                          <Button
                            size="sm"
                            style={{ flex: 1 }}
                            onClick={() => onOpenAuthModal("qr")}
                          >
                            {t("kuku.modeQrTab")}
                          </Button>
                          <Button
                            variant="outline" size="sm"
                            style={{ flex: 1 }}
                            onClick={() => onOpenAuthModal("login")}
                          >
                            {t("app.modeLogin")}
                          </Button>
                        </>
                      )}
                    </div>
                  </>
                )}

                <div
                  id="sec-account-oauth"
                  data-flash={flashingAnchor === "sec-account-oauth" ? "true" : undefined}
                  style={{
                    marginTop: 4,
                    paddingTop: 10,
                    borderTop: "1px solid var(--border-subtle)",
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-strong)" }}>
                        {t("oauthBind.cardTitle")}
                      </div>
                      <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 1 }}>
                        {t("oauthBind.cardHint")}
                      </div>
                    </div>
                    {account?.signed_in && (
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        style={{ height: 28, minHeight: 28, padding: "0 8px" }}
                        disabled={oauthLoading || oauthBusyProvider !== null}
                        aria-label={t("kuku.myDevicesRefreshBtn")}
                        onClick={() => void refreshOAuthIdentities()}
                      >
                        <RefreshCw size={13} className={oauthLoading ? "animate-spin" : undefined} />
                      </Button>
                    )}
                  </div>

                  {!account?.signed_in ? (
                    <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                      {t("oauthBind.signInRequired")}
                    </div>
                  ) : (() => {
                    const bindings = oauthSnapshot?.bindings ?? [];
                    const rawProviders = oauthSnapshot?.providers ?? [];
                    const hasPassword = Boolean(
                      oauthSnapshot?.has_password ?? oauthSnapshot?.hasPassword
                    );
                    const bindingByCode = new Map<string, OAuthBindingEntryCompat>();
                    for (const b of bindings) {
                      const code = (b.provider_code ?? b.providerCode ?? "").trim().toLowerCase();
                      if (code && !bindingByCode.has(code)) {
                        bindingByCode.set(code, b);
                      }
                    }

                    const rows: Array<{
                      code: string;
                      displayName: string;
                      iconUrl: string;
                      binding?: OAuthBindingEntryCompat;
                    }> = [];
                    const seenCodes = new Set<string>();
                    for (const p of rawProviders) {
                      const code = (p.provider_code ?? p.code ?? "").trim().toLowerCase();
                      if (!code || seenCodes.has(code)) continue;
                      seenCodes.add(code);
                      rows.push({
                        code,
                        displayName: (p.display_name ?? p.name ?? p.provider_name ?? code).trim() || code,
                        iconUrl: (p.icon_url ?? "").trim(),
                        binding: bindingByCode.get(code),
                      });
                    }
                    for (const [code, b] of bindingByCode.entries()) {
                      if (seenCodes.has(code)) continue;
                      seenCodes.add(code);
                      rows.push({
                        code,
                        displayName: code,
                        iconUrl: "",
                        binding: b,
                      });
                    }

                    const soleAuthLocked = !hasPassword && bindings.length <= 1;

                    return (
                      <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                        {oauthFeedback && (
                          <div
                            style={{
                              fontSize: 11.5,
                              padding: "6px 9px",
                              borderRadius: 8,
                              background:
                                oauthFeedback.kind === "success"
                                  ? "rgba(16, 185, 129, 0.12)"
                                  : "rgba(239, 68, 68, 0.12)",
                              border: `1px solid ${
                                oauthFeedback.kind === "success"
                                  ? "rgba(16, 185, 129, 0.36)"
                                  : "rgba(239, 68, 68, 0.36)"
                              }`,
                              color:
                                oauthFeedback.kind === "success"
                                  ? "var(--online-text)"
                                  : "var(--danger-text, #dc2626)",
                            }}
                          >
                            {oauthFeedback.text}
                          </div>
                        )}

                        {rows.length === 0 ? (
                          <div style={{ fontSize: 12, color: "var(--text-muted)" }}>
                            {t("oauthBind.empty")}
                          </div>
                        ) : (
                          rows.map((row) => {
                            const bound = row.binding;
                            const isPending = pendingOAuthBind?.providerCode === row.code;
                            const isBusy = oauthBusyProvider === row.code;
                            const isConfirmingUnbind = confirmUnbindProvider === row.code;
                            const boundIdent = bound
                              ? (bound.provider_username ?? bound.providerUsername ?? "").trim() ||
                                (bound.provider_email ?? bound.providerEmail ?? "").trim() ||
                                maskOAuthSubject(bound.provider_subject ?? bound.providerSubject)
                              : "";

                            return (
                              <div
                                key={row.code}
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 8,
                                  padding: "7px 10px",
                                  borderRadius: 9,
                                  background: "var(--bg-elevated)",
                                  border: "1px solid var(--border-subtle)",
                                  flexWrap: "wrap",
                                }}
                              >
                                <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0, flex: 1 }}>
                                  <OAuthProviderIcon
                                    providerCode={row.code}
                                    displayName={row.displayName}
                                    iconUrl={row.iconUrl}
                                    size={16}
                                  />
                                  <div style={{ minWidth: 0 }}>
                                    <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                      <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                                        {row.displayName}
                                      </span>
                                      <span
                                        className={`kr-status-pill ${bound ? "online" : ""}`}
                                        style={{ padding: "0 6px", fontSize: 10.5 }}
                                      >
                                        {bound ? t("oauthBind.boundTag") : t("oauthBind.unboundTag")}
                                      </span>
                                    </div>
                                    {boundIdent && (
                                      <div
                                        style={{
                                          fontSize: 11,
                                          color: "var(--text-muted)",
                                          overflow: "hidden",
                                          textOverflow: "ellipsis",
                                          whiteSpace: "nowrap",
                                        }}
                                      >
                                        {boundIdent}
                                      </div>
                                    )}
                                  </div>
                                </div>

                                {bound ? (
                                  isConfirmingUnbind ? (
                                    <div style={{ display: "flex", alignItems: "center", gap: 5, flexShrink: 0 }}>
                                      <span style={{ fontSize: 11, color: "var(--text-secondary)" }}>
                                        {t("oauthBind.unbindConfirm", { provider: row.displayName })}
                                      </span>
                                      <Button
                                        type="button"
                                        variant="destructive"
                                        size="sm"
                                        style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11 }}
                                        disabled={isBusy}
                                        onClick={() =>
                                          void handleConfirmOAuthUnbind(row.code, row.displayName)
                                        }
                                      >
                                        {t("oauthBind.unbindBtn")}
                                      </Button>
                                      <Button
                                        type="button"
                                        variant="outline"
                                        size="sm"
                                        style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11 }}
                                        onClick={() => setConfirmUnbindProvider(null)}
                                      >
                                        {t("app.cancel")}
                                      </Button>
                                    </div>
                                  ) : (
                                    <Button
                                      type="button"
                                      variant="outline"
                                      size="sm"
                                      style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 11.5, flexShrink: 0 }}
                                      disabled={
                                        soleAuthLocked ||
                                        oauthBusyProvider !== null ||
                                        pendingOAuthBind !== null
                                      }
                                      title={soleAuthLocked ? t("oauthBind.unbindNeedPassword") : undefined}
                                      onClick={() => setConfirmUnbindProvider(row.code)}
                                    >
                                      {t("oauthBind.unbindBtn")}
                                    </Button>
                                  )
                                ) : isPending ? (
                                  <div style={{ display: "flex", alignItems: "center", gap: 5, flexShrink: 0 }}>
                                    <Button
                                      type="button"
                                      size="sm"
                                      style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 11.5 }}
                                      disabled
                                    >
                                      {t("oauthBind.bindingBtn")}
                                    </Button>
                                    <Button
                                      type="button"
                                      variant="outline"
                                      size="sm"
                                      style={{ height: 28, minHeight: 28, padding: "0 8px", fontSize: 11.5 }}
                                      onClick={() => setPendingOAuthBind(null)}
                                    >
                                      {t("app.cancel")}
                                    </Button>
                                  </div>
                                ) : (
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 11.5, flexShrink: 0 }}
                                    disabled={
                                      isBusy ||
                                      oauthBusyProvider !== null ||
                                      pendingOAuthBind !== null
                                    }
                                    onClick={() =>
                                      void handleStartOAuthBind(row.code, row.displayName)
                                    }
                                  >
                                    {t("oauthBind.bindBtn")}
                                  </Button>
                                )}
                              </div>
                            );
                          })
                        )}

                        {soleAuthLocked && bindings.length > 0 && (
                          <div style={{ fontSize: 11.5, color: "var(--text-muted)" }}>
                            {t("oauthBind.unbindNeedPassword")}
                          </div>
                        )}
                      </div>
                    );
                  })()}
                </div>
              </Card>

              {account?.signed_in &&
                (() => {
                  const otherDevices = cloudNodes.filter(
                    (n) =>
                      (!selfDeviceId || n.device_id !== selfDeviceId) &&
                      (!account?.device_id || n.device_id !== account.device_id)
                  );
                  const selfMeshEntry = cloudNodes.find(
                    (n) =>
                      (Boolean(selfDeviceId) && n.device_id === selfDeviceId) ||
                      (Boolean(account?.device_id) && n.device_id === account.device_id)
                  );
                  const selfName =
                    agentHostStatus?.host_name ||
                    selfMeshEntry?.display_name ||
                    account.display_name ||
                    flavorInfo?.os_platform ||
                    "KuKu Device";

                  return (
                    <Card
                      id="sec-account-devices"
                      data-flash={flashingAnchor === "sec-account-devices" ? "true" : undefined}
                      className="ku-signed-devices overflow-visible p-5 shadow-none"
                      style={{ display: "flex", flexDirection: "column", gap: 10 }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t("kuku.myDevicesCardTitle")}</span>
                        {onRefreshMyDevices && (
                          <Button
                            type="button"
                            variant="outline" size="sm"
                            style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 11.5 }}
                            onClick={onRefreshMyDevices}
                          >
                            {t("kuku.myDevicesRefreshBtn")}
                          </Button>
                        )}
                      </div>

                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div
                          className="ku-signed-device"
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            padding: "8px 10px",
                            borderRadius: 9,
                            background: "var(--bg-elevated)",
                            border: "1px solid var(--accent-border)",
                          }}
                        >
                          <div style={{ minWidth: 0 }}>
                            <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                              <span
                                style={{
                                  fontSize: 13,
                                  fontWeight: 700,
                                  overflow: "hidden",
                                  textOverflow: "ellipsis",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {selfName}
                              </span>
                              <span className="kr-status-pill online" style={{ padding: "0 6px", fontSize: 10.5 }}>
                                {t("kuku.myDevicesSelfTag")}
                              </span>
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                              {flavorInfo?.os_platform ?? "local"}
                            </div>
                          </div>
                          {isMobile && (
                            <Button
                              type="button"
                              variant="outline" size="sm" className="text-destructive hover:text-destructive"
                              style={{ height: 28, minHeight: 28, padding: "0 9px", fontSize: 11.5, flexShrink: 0 }}
                              onClick={onSignOut}
                            >
                              {t("app.signOutBtn")}
                            </Button>
                          )}
                        </div>

                        {otherDevices.map((dev) => {
                          const isConfirming = confirmSignOutDeviceId === dev.device_id;
                          const liveConn = hosts.find((h) => h.host_id === dev.device_id && h.connected);
                          const lanPeer = discoveredById.get(dev.device_id);
                          const isOnline = isBoundDeviceOnline(dev);
                          const addrs =
                            dev.lan_addrs && dev.lan_addrs.length > 0
                              ? dev.lan_addrs
                              : lanPeer?.addr
                                ? [lanPeer.addr]
                                : liveConn
                                  ? [liveConn.addr]
                                  : [];

                          return (
                            <div
                              key={dev.device_id}
                              className="ku-signed-device"
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                padding: "8px 10px",
                                borderRadius: 9,
                                background: "var(--bg-elevated)",
                                border: "1px solid var(--border-subtle)",
                              }}
                            >
                              <div style={{ minWidth: 0, flex: 1 }}>
                                <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                                  <span
                                    style={{
                                      fontSize: 13,
                                      fontWeight: 600,
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {dev.display_name}
                                  </span>
                                  <span
                                    className={`kr-status-pill ${isOnline ? "online" : "offline"}`}
                                    style={{ padding: "0 6px", fontSize: 10.5 }}
                                  >
                                    {isOnline ? t("hosts.onlineLabel") : t("hosts.nodeOffline")}
                                  </span>
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                                  {dev.os_platform}
                                </div>
                              </div>

                              {onRemoteSignOutDevice ? (
                                isConfirming ? (
                                  <div style={{ display: "flex", alignItems: "center", gap: 5, flexShrink: 0 }}>
                                    <Button
                                      type="button"
                                      variant="destructive" size="sm"
                                      style={{ height: 28, minHeight: 28, padding: "0 8px", fontSize: 11.5 }}
                                      onClick={() => {
                                        setConfirmSignOutDeviceId(null);
                                        onRemoteSignOutDevice(dev.device_id, addrs, dev.display_name);
                                      }}
                                    >
                                      {isOnline
                                        ? t("kuku.myDevicesConfirmSignOutBtn")
                                        : t("hosts.confirmDeleteBtn")}
                                    </Button>
                                    <Button
                                      type="button"
                                      variant="outline" size="sm"
                                      style={{ height: 28, minHeight: 28, padding: "0 8px", fontSize: 11.5 }}
                                      onClick={() => setConfirmSignOutDeviceId(null)}
                                    >
                                      {t("app.cancel")}
                                    </Button>
                                  </div>
                                ) : (
                                  <Button
                                    type="button"
                                    variant="ghost" size="sm" className="text-muted-foreground hover:text-destructive"
                                    style={{ height: 28, minHeight: 28, padding: "0 9px", fontSize: 11.5, flexShrink: 0 }}
                                    onClick={() => setConfirmSignOutDeviceId(dev.device_id)}
                                  >
                                    {isOnline
                                      ? t("kuku.myDevicesSignOutBtn")
                                      : t("hosts.deleteDeviceBtn")}
                                  </Button>
                                )
                              ) : null}
                            </div>
                          );
                        })}

                        {otherDevices.length === 0 && (
                          <div style={{ fontSize: 11.5, color: "var(--text-muted)", padding: "2px 2px" }}>
                            {t("kuku.myDevicesEmptyHint")}
                          </div>
                        )}
                      </div>
                    </Card>
                  );
                })()}
              {isWebControllerRuntime() && (
                <div
                  id="sec-account-web-state"
                  data-flash={flashingAnchor === "sec-account-web-state" ? "true" : undefined}
                >
                  <WebLocalStateCard t={t} onAfterWipe={onSignOut} />
                </div>
              )}
              </>
            )}

              {!isMobile && (
              <Card
                id="sec-about-app"
                data-settings-anchor="sec-about-app"
                data-flash={flashingAnchor === "sec-about-app" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 12 }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 10,
                    flexWrap: "wrap",
                  }}
                >
                  <div>
                    <div style={{ fontSize: 16, fontWeight: 700 }}>{t("app.brand")}</div>
                    <div style={{ fontSize: 12.5, color: "var(--text-secondary)", marginTop: 4 }}>
                      {t("app.aboutCurrentVersion", {
                        version: flavorInfo?.app_version ?? "0.1.9",
                      })}{" "}
                      · {t("app.aboutPlatformBadge", { platform: flavorInfo?.os_platform ?? "native" })}
                    </div>
                  </div>
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                    {cloudEnabled && (
                      <Button
                        type="button"
                        size="sm"
                        onClick={() => onOpenAboutFeedback?.("feedback")}
                      >
                        {t("app.aboutFeedbackEntryBtn")}
                      </Button>
                    )}
                    {!isStoreChannel && cloudEnabled && (
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        onClick={() => onOpenAboutFeedback?.("about", { focusChangelog: true })}
                      >
                        {t("app.aboutChangelogHeading")}
                      </Button>
                    )}
                  </div>
                </div>
                {!isStoreChannel && cloudEnabled && (
                  <div
                    id="sec-about-update"
                    className="border-t border-border/60 pt-3"
                  >
                    <AppUpdateCard
                      currentVersion={flavorInfo?.app_version ?? "0.1.9"}
                      language={language}
                      t={t}
                      onShowToast={onShowToast}
                      hasActiveRemoteSession={Boolean(hosts?.some((h) => h.connected))}
                    />
                  </div>
                )}
              </Card>
              )}
            </>
          )}

          {/* ================= 2. SELF-HOSTED RELAY & NETWORK ================= */}
          {activeMenu === "private_net" && (
            <>
              <SettingsDisclosure
                id="sec-net-relay"
                icon={Route}
                title={t("desk.nodeHead")}
                hint={t("desk.nodeIntro")}
                open={isMobile ? undefined : Boolean(disclosureOpenMap["sec-net-relay"])}
                onOpenChange={isMobile ? undefined : (next) => setDisclosureOpen("sec-net-relay", next)}
                flashing={!isMobile && flashingAnchor === "sec-net-relay"}
              >
                <Card className="overflow-visible p-5 shadow-none ring-0" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    flexWrap: "wrap",
                  }}
                >
                  <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t("mobile.meRelaySection")}</span>
                  <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      onClick={() => setImportRelayModalOpen(true)}
                    >
                      {t("relaySync.importCodeBtn")}
                    </Button>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      disabled={selfHostedNodes.length === 0}
                      onClick={() => {
                        setExportSelectedNodeIds(null);
                        setExportRelayModalOpen(true);
                      }}
                    >
                      {t("relaySync.exportCodeBtn")}
                    </Button>
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => setAddSelfHostedModalOpen(true)}
                    >
                      + {t("hosts.addSelfHostedBtn")}
                    </Button>
                  </div>
                </div>

                {/* Live Self-Hosted Relay Standby Telemetry & 9-Digit Peer ID Bar */}
                {(() => {
                  const st = privateCloud?.connection_state ?? (privateCloud?.enabled ? "connecting" : "disabled");
                  const isMobileOnly = st === "mobile_controller_only" || Boolean(privateCloud?.mobile_controller_only);
                  const isOnline = st === "online";
                  const isDegraded = st === "degraded";
                  const isPaused = st === "paused_lan_only" || st === "paused_shield";
                  const isConnecting = st === "connecting";
                  const dotColor = isOnline
                    ? "var(--online)"
                    : isDegraded
                      ? "#ef4444"
                      : isConnecting || isPaused || isMobileOnly
                        ? "#f59e0b"
                        : "var(--text-muted)";
                  const statusLabel = isMobileOnly
                    ? t("hosts.selfHostedStandbyMobileOnly")
                    : isOnline
                      ? t("hosts.selfHostedStandbyOnline")
                      : isDegraded
                        ? t("hosts.selfHostedStandbyDegraded")
                        : isPaused
                          ? t("hosts.selfHostedStandbyPaused")
                          : isConnecting
                            ? t("hosts.selfHostedStandbyConnecting")
                            : t("hosts.selfHostedNotConfiguredShort");
                  return (
                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 6,
                        padding: "9px 11px",
                        borderRadius: 9,
                        background: "var(--bg-elevated)",
                        border: isOnline
                          ? "1px solid var(--accent-border)"
                          : "1px solid var(--border-subtle)",
                        fontSize: 12,
                        color: "var(--text-secondary)",
                      }}
                    >
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          flexWrap: "wrap",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          <span style={{ width: 7, height: 7, borderRadius: 999, background: dotColor, flexShrink: 0 }} />
                          <span style={{ fontWeight: 600, color: "var(--text-strong)" }}>
                            {statusLabel}
                          </span>
                          {privateCloud?.node_name && (
                            <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              · {privateCloud.node_name}
                            </span>
                          )}
                          {typeof privateCloud?.rtt_ms === "number" && (
                            <span style={{ fontSize: 11, fontWeight: 600, color: "var(--online-text)" }}>
                              {privateCloud.rtt_ms}ms
                            </span>
                          )}
                          {privateCloud?.pubkey_pinned && (
                            <span
                              style={{
                                fontSize: 10.5,
                                fontWeight: 600,
                                padding: "1px 6px",
                                borderRadius: 999,
                                background: "rgba(16, 185, 129, 0.14)",
                                color: "var(--online-text)",
                              }}
                            >
                              {t("hosts.selfHostedPubkeyPinnedBadge")}
                            </span>
                          )}
                        </div>
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          {privateCloud?.peer_code && !isMobileOnly && (
                            <div
                              style={{
                                display: "inline-flex",
                                alignItems: "center",
                                gap: 5,
                                padding: "2px 7px",
                                borderRadius: 7,
                                background: "var(--bg-surface)",
                                border: "1px solid var(--border-subtle)",
                              }}
                            >
                              <span
                                style={{
                                  fontSize: 11.5,
                                  fontWeight: 700,
                                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                                  color: "var(--text-strong)",
                                }}
                              >
                                ID {privateCloud.peer_code.replace(/(\d{3})(?=\d)/g, "$1 ")}
                              </span>
                              <Button
                                type="button"
                                variant="outline"
                                size="sm"
                                style={{ height: 22, minHeight: 22, padding: "0 6px", fontSize: 10.5 }}
                                onClick={() => handleCopyLocalPeer(privateCloud.peer_code)}
                              >
                                {t("hosts.copyPeerIdBtn")}
                              </Button>
                            </div>
                          )}
                          {onOpenAddPeerModal && (
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11 }}
                              onClick={onOpenAddPeerModal}
                            >
                              {t("hosts.openAddPeerBtn")}
                            </Button>
                          )}
                          {privateCloud?.enabled && onClearPrivateCloud && (
                            <Button
                              type="button"
                              variant="outline"
                              size="sm"
                              className="text-destructive hover:text-destructive"
                              style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11 }}
                              onClick={onClearPrivateCloud}
                            >
                              {t("hosts.selfHostedDisconnectOfficialBtn")}
                            </Button>
                          )}
                        </div>
                      </div>
                      {privateCloud?.ws_url && (
                        <div
                          style={{
                            fontSize: 11,
                            color: "var(--text-muted)",
                            wordBreak: "break-all",
                            fontFamily: "ui-monospace, SFMono-Regular, monospace",
                          }}
                        >
                          {privateCloud.ws_url}
                        </div>
                      )}
                      {isDegraded && privateCloud?.last_error && (
                        <div style={{ fontSize: 11, color: "#ef4444", wordBreak: "break-word" }}>
                          {localizeRemoteError(privateCloud.last_error, t)}
                        </div>
                      )}
                      <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                        {isMobileOnly ? t("hosts.mobileControllerOnlyBanner") : t("hosts.selfHostedBookmarkHint")}
                      </div>
                    </div>
                  );
                })()}

                {/* Same-Account Multi-Device Opt-in Sync Panel */}
                {!account?.signed_in || account.trust_mode === "temporary" ? (
                  <div
                    style={{
                      padding: "9px 11px",
                      borderRadius: 9,
                      background: "var(--bg-elevated)",
                      border: "1px solid var(--border-subtle)",
                      fontSize: 11.5,
                      color: "var(--text-secondary)",
                      lineHeight: 1.5,
                    }}
                  >
                    {t("relaySync.offlineHint")}
                  </div>
                ) : (
                  <div
                    style={{
                      padding: "10px 12px",
                      borderRadius: 10,
                      background: "var(--bg-elevated)",
                      border: "1px solid var(--border-subtle)",
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                    }}
                  >
                    {cloudE2eeNeedsUnlock && (
                      <div
                        style={{
                          padding: "9px 10px",
                          borderRadius: 8,
                          background: "var(--accent-soft)",
                          border: "1px solid var(--accent-border)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 7,
                        }}
                      >
                        <div style={{ fontSize: 12, fontWeight: 700, color: "var(--text-strong)" }}>
                          {t("relaySync.unlockBannerTitle")}
                        </div>
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                          <Input
                            type="password"
                            style={{ flex: 1, minWidth: 160, height: 32, minHeight: 32, fontSize: 12 }}
                            value={unlockPassphraseDraft}
                            onChange={(e) => setUnlockPassphraseDraft(e.target.value)}
                            placeholder={t("relaySync.passphraseUnlockPlaceholder")}
                            onKeyDown={(e) => {
                              if (
                                e.key === "Enter" &&
                                unlockPassphraseDraft.trim() &&
                                !unlockBusy &&
                                onUnlockCloudRelaySync
                              ) {
                                setUnlockBusy(true);
                                void onUnlockCloudRelaySync(unlockPassphraseDraft.trim())
                                  .then((ok) => {
                                    if (ok) setUnlockPassphraseDraft("");
                                  })
                                  .finally(() => setUnlockBusy(false));
                              }
                            }}
                          />
                          <Button
                            type="button"
                            size="sm"
                            style={{ height: 32, minHeight: 32, fontSize: 12 }}
                            disabled={unlockBusy || !unlockPassphraseDraft.trim()}
                            onClick={() => {
                              if (!onUnlockCloudRelaySync || !unlockPassphraseDraft.trim()) return;
                              setUnlockBusy(true);
                              void onUnlockCloudRelaySync(unlockPassphraseDraft.trim())
                                .then((ok) => {
                                  if (ok) setUnlockPassphraseDraft("");
                                })
                                .finally(() => setUnlockBusy(false));
                            }}
                          >
                            {t("relaySync.unlockBtn")}
                          </Button>
                        </div>
                      </div>
                    )}

                    <label
                      style={{
                        display: "flex",
                        alignItems: "flex-start",
                        justifyContent: "space-between",
                        gap: 10,
                        cursor: "pointer",
                        userSelect: "none",
                      }}
                    >
                      <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                        <span style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                          {t("relaySync.enableTitle")}
                        </span>
                        <span style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                          {t("relaySync.enableDesc")}
                        </span>
                      </span>
                      <Switch
                        checked={relaySyncEnabled}
                        onCheckedChange={(checked) => {
                          void onUpdateRelaySyncSettings?.({ enabled: checked });
                        }}
                      />
                    </label>

                    {relaySyncEnabled && (
                      <>
                        <RadioGroup
                          name="kuku-relay-sync-mode"
                          aria-label={t("desk.syncContent")}
                          value={relaySyncIncludeKeys ? "keys" : "metadata"}
                          onValueChange={next => {
                            void onUpdateRelaySyncSettings?.({ includeKeys: next === "keys" });
                          }}
                          className="gap-2 border-t border-border pt-2"
                        >
                          <label
                            style={{
                              display: "flex",
                              alignItems: "flex-start",
                              gap: 8,
                              cursor: "pointer",
                              userSelect: "none",
                            }}
                          >
                            <RadioGroupItem value="keys" className="mt-0.5" />
                            <span style={{ display: "flex", flexDirection: "column", gap: 2, flex: 1 }}>
                              <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
                                {t("relaySync.modeE2eeTitle")}
                              </span>
                              <span style={{ fontSize: 11, color: "var(--text-secondary)", lineHeight: 1.4 }}>
                                {t("relaySync.modeE2eeDesc")}
                              </span>
                            </span>
                          </label>

                          {relaySyncIncludeKeys && (
                            <div
                              style={{
                                marginLeft: 20,
                                display: "flex",
                                flexDirection: "column",
                                gap: 6,
                              }}
                            >
                              <div style={{ fontSize: 11, color: hasRelaySyncPassphrase ? "var(--online-text)" : "var(--text-secondary)" }}>
                                {hasRelaySyncPassphrase
                                  ? t("relaySync.passphraseReadyHint")
                                  : t("relaySync.passphraseMissingHint")}
                              </div>
                              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                                <Input
                                  type="password"
                                  style={{ flex: 1, minWidth: 160, height: 30, minHeight: 30, fontSize: 12 }}
                                  value={syncPassphraseDraft}
                                  onChange={(e) => setSyncPassphraseDraft(e.target.value)}
                                  placeholder={t("relaySync.passphrasePlaceholder")}
                                />
                                <Button
                                  type="button"
                                  size="sm"
                                  style={{ height: 30, minHeight: 30, fontSize: 11.5 }}
                                  disabled={!syncPassphraseDraft.trim()}
                                  onClick={() => {
                                    const clean = syncPassphraseDraft.trim();
                                    if (!clean) return;
                                    void Promise.resolve(
                                      onUpdateRelaySyncSettings?.({
                                        enabled: true,
                                        includeKeys: true,
                                        passphrase: clean,
                                      })
                                    ).then(() => {
                                      setSyncPassphraseDraft("");
                                    });
                                  }}
                                >
                                  {t("relaySync.savePassphraseBtn")}
                                </Button>
                              </div>
                            </div>
                          )}

                          <label
                            style={{
                              display: "flex",
                              alignItems: "flex-start",
                              gap: 8,
                              cursor: "pointer",
                              userSelect: "none",
                            }}
                          >
                            <RadioGroupItem value="metadata" className="mt-0.5" />
                            <span style={{ display: "flex", flexDirection: "column", gap: 2, flex: 1 }}>
                              <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
                                {t("relaySync.modeMetadataOnlyTitle")}
                              </span>
                              <span style={{ fontSize: 11, color: "var(--text-secondary)", lineHeight: 1.4 }}>
                                {t("relaySync.modeMetadataOnlyDesc")}
                              </span>
                            </span>
                          </label>
                        </RadioGroup>
                        <div style={{ display: "flex", justifyContent: "flex-end" }}>
                          <Button
                            type="button"
                            variant="outline" size="sm" className="text-destructive hover:text-destructive"
                            style={{ height: 26, minHeight: 26, padding: "0 10px", fontSize: 11 }}
                            onClick={() => {
                              void onUpdateRelaySyncSettings?.({
                                enabled: false,
                                wipeCloudCopy: true,
                              });
                            }}
                          >
                            {t("relaySync.disableAndWipeCloudBtn")}
                          </Button>
                        </div>
                      </>
                    )}

                    {!relaySyncEnabled && hasCloudRelaySyncEnvelope && (
                      <div style={{ display: "flex", justifyContent: "flex-end" }}>
                        <Button
                          type="button"
                          variant="outline" size="sm" className="text-destructive hover:text-destructive"
                          style={{ height: 26, minHeight: 26, padding: "0 10px", fontSize: 11 }}
                          onClick={() => {
                            void onUpdateRelaySyncSettings?.({
                              enabled: false,
                              wipeCloudCopy: true,
                            });
                          }}
                        >
                          {t("relaySync.wipeCloudOnlyBtn")}
                        </Button>
                      </div>
                    )}
                  </div>
                )}

                {/* Per-Device Self-Hosted Relay Priority Selector & Saved Node Cards */}
                {(() => {
                  const hasAnySelfHosted = selfHostedNodes.length > 0;
                  const effectiveSelfHostedSelectVal =
                    !hasAnySelfHosted
                      ? ""
                      : selectedSelfHostedId === OFFICIAL_RELAY_OVERRIDE_ID
                        ? OFFICIAL_RELAY_OVERRIDE_ID
                        : selfHostedNodes.some((s) => s.id === selectedSelfHostedId)
                          ? selectedSelfHostedId
                          : (selfHostedNodes.find((s) =>
                              Boolean(s.access_token && s.access_token.trim())
                            )?.id ??
                            selfHostedNodes[0]?.id ??
                            "");

                  const handleUpdateNodeField = (patch: {
                    id: string;
                    name?: string;
                    wsUrl?: string;
                    accessToken?: string | null;
                    clearAccessToken?: boolean;
                    serverPubkeyHex?: string | null;
                    connectionMode?: RelayConnectionMode;
                    linkMode?: RelayLinkMode;
                  }) => {
                    if (onUpdateSelfHostedRelay) {
                      void onUpdateSelfHostedRelay(patch);
                      return;
                    }
                    if (patch.linkMode && onUpdateSelfHostedRelayLinkMode) {
                      onUpdateSelfHostedRelayLinkMode(patch.id, patch.linkMode);
                    }
                  };

                  const handleProbeNode = async (sh: SelfHostedRelayNode) => {
                    setProbingNodeId(sh.id);
                    try {
                      const res = await remoteApi.probeSelfHostedRelay({ id: sh.id });
                      setProbeResultsByNodeId((prev) => ({
                        ...prev,
                        [sh.id]: { probe: res },
                      }));
                    } catch (err) {
                      const localized = localizeRemoteError(err, t);
                      setProbeResultsByNodeId((prev) => ({
                        ...prev,
                        [sh.id]: { error: localized },
                      }));
                      onShowToast?.(localized);
                    } finally {
                      setProbingNodeId((curr) => (curr === sh.id ? null : curr));
                    }
                  };

                  return (
                    <>
                      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                        <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-secondary)" }}>
                          {t("hosts.selfHostedSelectLabel")}
                        </span>
                        <KrSelect
                          className="kr-input"
                          ariaLabel={t("hosts.selfHostedSelectLabel")}
                          value={effectiveSelfHostedSelectVal}
                          onChange={(val) => setSelectedSelfHostedId(val)}
                          options={
                            !hasAnySelfHosted
                              ? [{ value: "", label: t("hosts.selfHostedDisabledOpt") }]
                              : [
                                  ...selfHostedNodes.map((sh) => ({
                                    value: sh.id,
                                    label: sh.name,
                                  })),
                                  {
                                    value: OFFICIAL_RELAY_OVERRIDE_ID,
                                    label: t("hosts.selfHostedOfficialOverrideOpt"),
                                  },
                                ]
                          }
                        />
                      </div>

                      {selfHostedNodes.map((sh) => {
                        const httpsAddr =
                          sh.https_url ??
                          sh.ws_url
                            .replace(/^wss:\/\//i, "https://")
                            .replace(/^ws:\/\//i, "http://");
                        const modeVal: RelayLinkMode = sh.link_mode ?? "auto";
                        const connModeVal: RelayConnectionMode =
                          sh.connection_mode === "relay_only" ? "relay_only" : "auto";
                        const hasKey = Boolean(sh.access_token && sh.access_token.trim().length >= 8);
                        const hasPinnedPubkey = Boolean(sh.server_pubkey_hex && sh.server_pubkey_hex.trim());
                        const isDeviceDefault = sh.id === effectiveSelfHostedSelectVal;
                        const isEditingNode = editingKeyNodeId === sh.id;
                        const probeRes = probeResultsByNodeId[sh.id];

                        return (
                          <div
                            key={sh.id}
                            style={{
                              display: "flex",
                              flexDirection: "column",
                              gap: 6,
                              padding: "9px 11px",
                              borderRadius: 9,
                              background: "var(--bg-elevated)",
                              border: isDeviceDefault
                                ? "1px solid var(--accent-border)"
                                : "1px solid var(--border-subtle)",
                              fontSize: 12,
                              color: "var(--text-secondary)",
                            }}
                          >
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 6,
                                flexWrap: "wrap",
                              }}
                            >
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: 6,
                                  flexWrap: "wrap",
                                  minWidth: 0,
                                }}
                              >
                                <span
                                  style={{
                                    fontWeight: 700,
                                    color: "var(--text-strong)",
                                    overflow: "hidden",
                                    textOverflow: "ellipsis",
                                  }}
                                >
                                  {sh.name}
                                </span>
                                {isDeviceDefault && (
                                  <span
                                    style={{
                                      fontSize: 10.5,
                                      fontWeight: 700,
                                      padding: "1px 7px",
                                      borderRadius: 999,
                                      background: "rgba(16, 185, 129, 0.14)",
                                      color: "var(--online-text)",
                                    }}
                                  >
                                    {t("relaySync.activeOnDeviceBadge")}
                                  </span>
                                )}
                                <span
                                  style={{
                                    fontSize: 10.5,
                                    fontWeight: 600,
                                    padding: "1px 7px",
                                    borderRadius: 999,
                                    background: hasKey
                                      ? "var(--accent-soft)"
                                      : "rgba(245, 158, 11, 0.16)",
                                    color: hasKey ? "var(--accent-text)" : "#d97706",
                                  }}
                                >
                                  {hasKey
                                    ? t("relaySync.keyConfiguredBadge")
                                    : t("relaySync.keyMissingBadge")}
                                </span>
                                {hasPinnedPubkey && (
                                  <span
                                    style={{
                                      fontSize: 10.5,
                                      fontWeight: 600,
                                      padding: "1px 7px",
                                      borderRadius: 999,
                                      background: "rgba(16, 185, 129, 0.14)",
                                      color: "var(--online-text)",
                                    }}
                                  >
                                    {t("hosts.selfHostedPubkeyPinnedBadge")}
                                  </span>
                                )}
                              </div>

                              <Button
                                type="button"
                                variant="outline" size="sm" className="text-destructive hover:text-destructive"
                                style={{ height: 24, minHeight: 24, padding: "0 8px", flexShrink: 0 }}
                                onClick={() => onRemoveSelfHostedRelay(sh.id)}
                              >
                                ×
                              </Button>
                            </div>

                            <div
                              style={{
                                fontSize: 11,
                                color: "var(--text-muted)",
                                wordBreak: "break-all",
                                fontFamily: "ui-monospace, SFMono-Regular, monospace",
                              }}
                            >
                              {modeVal === "auto" ? sh.ws_url : `${httpsAddr} (${sh.ws_url})`}
                            </div>

                            {probeRes && (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 6,
                                  flexWrap: "wrap",
                                  fontSize: 11,
                                  padding: "4px 7px",
                                  borderRadius: 6,
                                  background: "var(--bg-surface)",
                                  border: "1px solid var(--border-subtle)",
                                }}
                              >
                                <span style={{ color: probeRes.probe?.reachable ? "var(--online-text)" : "#ef4444" }}>
                                  {probeRes.probe?.reachable
                                    ? `${t("hosts.probeReachable")} · ${probeRes.probe.rtt_ms ?? 0}ms${probeRes.probe.server_version ? ` · v${probeRes.probe.server_version}` : ""}${probeRes.probe.server_pubkey_hex ? ` · ${probeRes.probe.server_pubkey_hex.slice(0, 12)}…` : ""}`
                                    : `${t("hosts.probeFailed")}${probeRes.error ? `: ${probeRes.error}` : ""}`}
                                </span>
                                {probeRes.probe?.reachable &&
                                  probeRes.probe.server_pubkey_hex &&
                                  sh.server_pubkey_hex?.toLowerCase() !==
                                    probeRes.probe.server_pubkey_hex.toLowerCase() && (
                                    <Button
                                      type="button"
                                      variant="outline"
                                      size="sm"
                                      style={{ height: 22, minHeight: 22, padding: "0 7px", fontSize: 10.5 }}
                                      onClick={() =>
                                        handleUpdateNodeField({
                                          id: sh.id,
                                          serverPubkeyHex: probeRes.probe?.server_pubkey_hex ?? null,
                                        })
                                      }
                                    >
                                      {t("hosts.pinPubkeyBtn")}
                                    </Button>
                                  )}
                              </div>
                            )}

                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 6,
                                flexWrap: "wrap",
                              }}
                            >
                              <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                <KrSelect
                                  className="kr-input"
                                  style={{
                                    height: 26,
                                    minHeight: 26,
                                    fontSize: 11,
                                    padding: "0 6px",
                                    width: "auto",
                                  }}
                                  ariaLabel={t("desk.relayConnectionMode")}
                                  value={connModeVal}
                                  onChange={(val) =>
                                    handleUpdateNodeField({
                                      id: sh.id,
                                      connectionMode: val as RelayConnectionMode,
                                    })
                                  }
                                  options={[
                                    { value: "auto", label: t("hosts.relayConnModeAutoShort") },
                                    { value: "relay_only", label: t("hosts.relayConnModeRelayOnlyShort") },
                                  ]}
                                />

                                {isWebControllerRuntime() && (
                                  <KrSelect
                                    className="kr-input"
                                    style={{
                                      height: 26,
                                      minHeight: 26,
                                      fontSize: 11,
                                      padding: "0 6px",
                                      width: "auto",
                                    }}
                                    ariaLabel={t("hosts.relayLinkModeLabel")}
                                    value={modeVal}
                                    onChange={(val) =>
                                      handleUpdateNodeField({
                                        id: sh.id,
                                        linkMode: val as RelayLinkMode,
                                      })
                                    }
                                    options={[
                                      { value: "auto", label: t("hosts.relayLinkModeAuto") },
                                      { value: "https_stream", label: t("hosts.relayLinkModeHttpsStream") },
                                      { value: "https_poll", label: t("hosts.relayLinkModeHttpsPoll") },
                                    ]}
                                  />
                                )}
                              </div>

                              <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap" }}>
                                {!isDeviceDefault && (
                                  <Button
                                    type="button"
                                    variant="outline" size="sm"
                                    style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                                    onClick={() => setSelectedSelfHostedId(sh.id)}
                                  >
                                    {t("relaySync.setAsDeviceDefaultBtn")}
                                  </Button>
                                )}
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  disabled={probingNodeId === sh.id}
                                  style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                                  onClick={() => void handleProbeNode(sh)}
                                >
                                  {probingNodeId === sh.id ? t("hosts.probingBtn") : t("hosts.probeBtn")}
                                </Button>
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                                  onClick={() => {
                                    if (isEditingNode) {
                                      setEditingKeyNodeId(null);
                                      setEditingKeyDraft("");
                                      setEditingNameDraft("");
                                      setEditingWsUrlDraft("");
                                      setEditingPubkeyDraft("");
                                    } else {
                                      setEditingKeyNodeId(sh.id);
                                      setEditingNameDraft(sh.name);
                                      setEditingWsUrlDraft(sh.ws_url);
                                      setEditingKeyDraft(sh.access_token ?? "");
                                      setEditingPubkeyDraft(sh.server_pubkey_hex ?? "");
                                    }
                                  }}
                                >
                                  {t("relaySync.editNodeBtn")}
                                </Button>
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                                  onClick={() => {
                                    try {
                                      const quick = encodeRelayQuickCode([sh]);
                                      void copyTextSafe(quick).then((ok) => {
                                        if (ok) {
                                          onShowToast?.(t("relayDeploy.quickCodeCopiedToast"));
                                        }
                                      });
                                    } catch (err) {
                                      onShowToast?.(String(err));
                                    }
                                  }}
                                >
                                  {t("relaySync.copyNodeCodeBtn")}
                                </Button>
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                                  onClick={() => {
                                    setExportSelectedNodeIds([sh.id]);
                                    setExportRelayModalOpen(true);
                                  }}
                                >
                                  {t("relaySync.exportCodeBtn")}
                                </Button>
                              </div>
                            </div>

                            {isEditingNode && (
                              <div
                                style={{
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 6,
                                  paddingTop: 6,
                                  borderTop: "1px solid var(--border-subtle)",
                                }}
                              >
                                <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                                  <Input
                                    style={{ flex: "1 1 130px", height: 28, minHeight: 28, fontSize: 11.5 }}
                                    value={editingNameDraft}
                                    onChange={(e) => setEditingNameDraft(e.target.value)}
                                    placeholder={t("hosts.selfHostedNamePlaceholder")}
                                  />
                                  <Input
                                    style={{ flex: "2 1 200px", height: 28, minHeight: 28, fontSize: 11.5 }}
                                    value={editingWsUrlDraft}
                                    onChange={(e) => setEditingWsUrlDraft(e.target.value)}
                                    placeholder={t("hosts.privateNodePlaceholder")}
                                  />
                                </div>
                                <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                                  <Input
                                    type="password"
                                    style={{ flex: "1 1 160px", height: 28, minHeight: 28, fontSize: 11.5 }}
                                    value={editingKeyDraft}
                                    onChange={(e) => setEditingKeyDraft(e.target.value)}
                                    placeholder={t("relayDeploy.accessKeyPlaceholder")}
                                  />
                                  <Input
                                    style={{ flex: "1 1 160px", height: 28, minHeight: 28, fontSize: 11.5 }}
                                    value={editingPubkeyDraft}
                                    onChange={(e) => setEditingPubkeyDraft(e.target.value)}
                                    placeholder={t("hosts.selfHostedPubkeyPlaceholder")}
                                  />
                                  <Button
                                    type="button"
                                    size="sm"
                                    style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 11.5 }}
                                    onClick={() => {
                                      const cleanKey = editingKeyDraft.trim();
                                      if (cleanKey.length < 8) {
                                        onShowToast?.(t("hosts.selfHostedKeyTooShort"));
                                        return;
                                      }
                                      handleUpdateNodeField({
                                        id: sh.id,
                                        name: editingNameDraft.trim() || undefined,
                                        wsUrl: editingWsUrlDraft.trim() || undefined,
                                        accessToken: cleanKey,
                                        serverPubkeyHex: editingPubkeyDraft.trim() || null,
                                      });
                                      setEditingKeyNodeId(null);
                                      setEditingKeyDraft("");
                                      setEditingNameDraft("");
                                      setEditingWsUrlDraft("");
                                      setEditingPubkeyDraft("");
                                    }}
                                  >
                                    {t("relaySync.saveLocalKeyBtn")}
                                  </Button>
                                  <Button
                                    type="button"
                                    variant="outline" size="sm"
                                    style={{ height: 28, minHeight: 28, padding: "0 8px", fontSize: 11.5 }}
                                    onClick={() => {
                                      setEditingKeyNodeId(null);
                                      setEditingKeyDraft("");
                                      setEditingNameDraft("");
                                      setEditingWsUrlDraft("");
                                      setEditingPubkeyDraft("");
                                    }}
                                  >
                                    {t("app.cancel")}
                                  </Button>
                                </div>
                              </div>
                            )}
                          </div>
                        );
                      })}

                      <details style={{ borderTop: "1px solid var(--border-subtle)", paddingTop: 6 }}>
                        <summary className="kr-details-toggle">
                          <span style={{ fontSize: 11.5 }}>{t("relayDeploy.inlineToggleTitle")}</span>
                          <span>▾</span>
                        </summary>
                        <div style={{ marginTop: 8 }}>
                          <SelfHostedRelayQuickDeployCard
                            t={t}
                            language={language}
                            onShowToast={onShowToast}
                            compact
                          />
                        </div>
                      </details>
                    </>
                  );
                })()}

                {cloudEnabled && (() => {
                  const sortedOfficialNodes = sortRelayNodesByPool(officialNodes);
                  const groupedOfficialNodes = groupRelayNodesByPool(officialNodes);
                  return (
                <div
                  style={{
                    display: "flex",
                    flexDirection: "column",
                    gap: 8,
                    paddingTop: 8,
                    borderTop: "1px solid var(--border-subtle)",
                  }}
                >
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      flexWrap: "wrap",
                    }}
                  >
                    <span style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("hosts.officialNodeSelectLabel")}
                    </span>
                    {groupedOfficialNodes.length > 0 && (
                      <div style={{ display: "flex", alignItems: "center", gap: 5, flexWrap: "wrap" }}>
                        {groupedOfficialNodes.map(({ meta, nodes }) => (
                          <span
                            key={meta.key}
                            style={{
                              fontSize: 10.5,
                              fontWeight: 700,
                              padding: "1px 7px",
                              borderRadius: 999,
                              background: meta.badgeBg,
                              border: `1px solid ${meta.badgeBorder}`,
                              color: meta.badgeText,
                            }}
                          >
                            {t(meta.shortTagKey)} {nodes.length}
                          </span>
                        ))}
                      </div>
                    )}
                  </div>
                  <KrSelect
                    className="kr-input"
                    ariaLabel={t("hosts.officialNodeSelectLabel")}
                    value={selectedOfficialNodeId}
                    onChange={(val) => setSelectedOfficialNodeId(val)}
                    onOpen={() => onRefreshOfficialNodes?.()}
                    options={[
                      { value: "", label: t("hosts.officialNodeAuto") },
                      ...sortedOfficialNodes.map((node) => {
                        const protoTag = node.supports_http_tunnel
                          ? "WSS + HTTPS"
                          : node.ws_url.toLowerCase().startsWith("wss://")
                            ? "WSS"
                            : "WS";
                        const poolTag = relayPoolShortTag(node, t);
                        return {
                          value: node.node_id,
                          label: `[${poolTag}] ${node.display_name} (${node.region}) · ${protoTag}`,
                        };
                      }),
                    ]}
                  />
                  {groupedOfficialNodes.length > 0 && (
                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                        marginTop: 2,
                      }}
                    >
                      {groupedOfficialNodes.map(({ meta, nodes }) => (
                        <div
                          key={meta.key}
                          style={{
                            borderRadius: 10,
                            padding: "8px 10px",
                            border: `1px solid ${meta.key === "premium" ? meta.badgeBorder : "var(--border-subtle)"}`,
                            background:
                              meta.key === "premium"
                                ? "rgba(245, 158, 11, 0.06)"
                                : "var(--bg-subtle, rgba(148, 163, 184, 0.06))",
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
                              flexWrap: "wrap",
                            }}
                          >
                            <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                              <span
                                style={{
                                  fontSize: 11,
                                  fontWeight: 700,
                                  padding: "1px 8px",
                                  borderRadius: 999,
                                  background: meta.badgeBg,
                                  border: `1px solid ${meta.badgeBorder}`,
                                  color: meta.badgeText,
                                }}
                              >
                                {meta.key === "premium" ? "★ " : ""}
                                {t(meta.labelKey)}
                              </span>
                              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                {t(meta.descKey)}
                              </span>
                            </div>
                            <span style={{ fontSize: 11, fontWeight: 600, color: "var(--text-muted)" }}>
                              {nodes.length}
                            </span>
                          </div>
                          <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                            {nodes.map((node) => {
                              const isPicked = selectedOfficialNodeId === node.node_id;
                              return (
                                <button
                                  key={node.node_id}
                                  type="button"
                                  onClick={() =>
                                    setSelectedOfficialNodeId(isPicked ? "" : node.node_id)
                                  }
                                  style={{
                                    display: "inline-flex",
                                    alignItems: "center",
                                    gap: 6,
                                    padding: "4px 9px",
                                    borderRadius: 8,
                                    fontSize: 11.5,
                                    fontWeight: isPicked ? 700 : 500,
                                    cursor: "pointer",
                                    border: isPicked
                                      ? `1px solid ${meta.key === "premium" ? "#d97706" : "var(--accent, #2563eb)"}`
                                      : "1px solid var(--border-subtle)",
                                    background: isPicked
                                      ? meta.badgeBg
                                      : "var(--bg-card, transparent)",
                                    color: isPicked ? meta.badgeText : "var(--text-strong)",
                                  }}
                                >
                                  <span>{node.display_name}</span>
                                  <span style={{ fontSize: 10.5, opacity: 0.72 }}>
                                    {node.region}
                                  </span>
                                </button>
                              );
                            })}
                          </div>
                        </div>
                      ))}
                    </div>
                  )}
                  {isWebControllerRuntime() && officialNodes.length === 0 && (
                    <span style={{ fontSize: 11.5, color: "var(--text-muted)", lineHeight: 1.45 }}>
                      {t("hosts.officialNodeWebBuiltinHint")}
                    </span>
                  )}
                  {selectedOfficialNodeId &&
                    (() => {
                      const pickedOfficial = officialNodes.find(
                        (n) => n.node_id === selectedOfficialNodeId
                      );
                      if (!pickedOfficial) return null;
                      const pickedMeta = RELAY_POOL_GROUPS[classifyRelayPoolGroup(pickedOfficial)];
                      const httpsEndpoint =
                        pickedOfficial.https_url ??
                        (pickedOfficial.ws_url.toLowerCase().startsWith("wss://")
                          ? `https://${pickedOfficial.ws_url.slice("wss://".length)}`
                          : null);
                      return (
                        <div
                          style={{
                            fontSize: 11.5,
                            color: "var(--text-secondary)",
                            wordBreak: "break-all",
                            display: "flex",
                            flexDirection: "column",
                            gap: 3,
                          }}
                        >
                          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                            <span
                              style={{
                                fontSize: 10.5,
                                fontWeight: 700,
                                padding: "1px 7px",
                                borderRadius: 999,
                                background: pickedMeta.badgeBg,
                                border: `1px solid ${pickedMeta.badgeBorder}`,
                                color: pickedMeta.badgeText,
                              }}
                            >
                              {t(pickedMeta.labelKey)}
                            </span>
                            <span>{pickedOfficial.display_name} ({pickedOfficial.region})</span>
                          </div>
                          <span>WS: {pickedOfficial.ws_url}</span>
                          {httpsEndpoint && <span>HTTPS: {httpsEndpoint}</span>}
                        </div>
                      );
                    })()}
                </div>
                  );
                })()}

                <label
                  style={{
                    display: "flex",
                    alignItems: "flex-start",
                    justifyContent: "space-between",
                    gap: 10,
                    marginTop: 4,
                    paddingTop: 8,
                    borderTop: "1px solid var(--border-subtle)",
                    cursor: "pointer",
                  }}
                >
                  <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                    <span style={{ fontSize: 13, fontWeight: 600 }}>
                      {t("hosts.preferOfficialRelayTitle")}
                    </span>
                    <span style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                      {t("hosts.preferOfficialRelayDesc")}
                    </span>
                  </span>
                  <Switch
                    checked={preferOfficialRelayOnly}
                    onCheckedChange={(checked) => handleTogglePreferOfficialRelayOnly(checked)}
                  />
                </label>
              </Card>
              </SettingsDisclosure>

              {/* Network Proxy Settings Card */}
              <SettingsDisclosure
                id="sec-net-proxy"
                icon={Network}
                title={t("desk.proxyHead")}
                hint={t("desk.proxyIntro")}
                open={isMobile ? undefined : Boolean(disclosureOpenMap["sec-net-proxy"])}
                onOpenChange={isMobile ? undefined : (next) => setDisclosureOpen("sec-net-proxy", next)}
                flashing={!isMobile && flashingAnchor === "sec-net-proxy"}
              >
                <Card className="overflow-visible p-5 shadow-none ring-0" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 8,
                    flexWrap: "wrap",
                  }}
                >
                  <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t("networkProxy.title")}</span>
                  {!isWebControllerRuntime() && (
                    <span
                      style={{
                        fontSize: 11,
                        fontWeight: 600,
                        padding: "2px 8px",
                        borderRadius: 999,
                        background:
                          proxyMode === "custom"
                            ? "var(--accent-soft)"
                            : proxyMode === "direct"
                              ? "rgba(148, 163, 184, 0.16)"
                              : detectedSystemProxy
                                ? "rgba(16, 185, 129, 0.14)"
                                : "var(--bg-elevated)",
                        color:
                          proxyMode === "custom"
                            ? "var(--accent-text)"
                            : proxyMode === "system" && detectedSystemProxy
                              ? "var(--online-text)"
                              : "var(--text-secondary)",
                        border: "1px solid var(--border-subtle)",
                      }}
                    >
                      {proxyMode === "system"
                        ? t("networkProxy.modeSystem")
                        : proxyMode === "custom"
                          ? t("networkProxy.modeCustom")
                          : t("networkProxy.modeDirect")}
                    </span>
                  )}
                </div>

                {isWebControllerRuntime() ? (
                  <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                    {t("networkProxy.webControllerNote")}
                  </div>
                ) : (
                  <>
                    <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                      {t("networkProxy.desc")}
                    </div>

                    {/* 3-Mode Selector */}
                    <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                      {(
                        [
                          { id: "system", label: t("networkProxy.modeSystem") },
                          { id: "custom", label: t("networkProxy.modeCustom") },
                          { id: "direct", label: t("networkProxy.modeDirect") },
                        ] as const
                      ).map((opt) => {
                        const active = proxyMode === opt.id;
                        return (
                          <Button
                            key={opt.id}
                            type="button"
                            variant="outline" size="sm"
                            disabled={proxySaving}
                            style={{
                              flex: "1 1 130px",
                              minHeight: 34,
                              fontWeight: active ? 700 : 500,
                              background: active ? "var(--accent-soft)" : "var(--bg-elevated)",
                              color: active ? "var(--accent-text)" : "var(--text-strong)",
                              borderColor: active ? "var(--accent-border)" : "var(--border-subtle)",
                            }}
                            onClick={() => {
                              setProxyMode(opt.id);
                              setProxyError(null);
                              setProxyTestResult(null);
                              setProxySavedNotice(false);
                              if (opt.id === "direct" || opt.id === "system") {
                                setProxyDirty(false);
                                void handleSaveNetworkProxy(opt.id);
                              } else {
                                setProxyDirty(true);
                              }
                            }}
                          >
                            {opt.label}
                          </Button>
                        );
                      })}
                    </div>

                    {/* System mode detected proxy pill */}
                    {proxyMode === "system" && (
                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                          flexWrap: "wrap",
                          padding: "8px 10px",
                          borderRadius: 9,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border-subtle)",
                          fontSize: 12,
                        }}
                      >
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 6,
                            minWidth: 0,
                            flexWrap: "wrap",
                          }}
                        >
                          <span
                            style={{
                              width: 7,
                              height: 7,
                              borderRadius: 999,
                              flexShrink: 0,
                              background: detectedSystemProxy
                                ? "var(--online)"
                                : "var(--text-muted)",
                            }}
                          />
                          {detectedSystemProxy ? (
                            <>
                              <span style={{ color: "var(--text-secondary)" }}>
                                {t("networkProxy.detectedLabel")}:
                              </span>
                              <span
                                style={{
                                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                                  fontWeight: 600,
                                  color: "var(--text-strong)",
                                  wordBreak: "break-all",
                                }}
                              >
                                {detectedSystemProxy}
                              </span>
                            </>
                          ) : (
                            <span style={{ color: "var(--text-muted)" }}>
                              {t("networkProxy.detectedNone")}
                            </span>
                          )}
                        </div>
                        <Button
                          type="button"
                          variant="outline" size="sm"
                          style={{ height: 24, minHeight: 24, padding: "0 8px", fontSize: 11 }}
                          onClick={() => refreshNetworkProxySettings(false)}
                        >
                          {t("networkProxy.refreshSystemBtn")}
                        </Button>
                      </div>
                    )}

                    {/* Direct mode confirmation & OS TUN/VPN note */}
                    {proxyMode === "direct" && (
                      <div
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 4,
                          padding: "9px 11px",
                          borderRadius: 9,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border-subtle)",
                          fontSize: 12,
                          lineHeight: 1.5,
                        }}
                      >
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 6,
                            fontWeight: 600,
                            color: "var(--text-strong)",
                          }}
                        >
                          <span
                            style={{
                              width: 7,
                              height: 7,
                              borderRadius: 999,
                              flexShrink: 0,
                              background: "var(--online)",
                            }}
                          />
                          <span>{t("networkProxy.directStatusTitle")}</span>
                        </div>
                        <span style={{ color: "var(--text-secondary)", fontSize: 11.5 }}>
                          {t("networkProxy.directStatusDesc")}
                        </span>
                      </div>
                    )}

                    {/* Custom mode URL input */}
                    {proxyMode === "custom" && (
                      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                        <span
                          style={{
                            fontSize: 12,
                            fontWeight: 600,
                            color: "var(--text-secondary)",
                          }}
                        >
                          {t("networkProxy.customUrlLabel")}
                        </span>
                        <Input
                          value={proxyCustomUrl}
                          onChange={(e) => {
                            setProxyCustomUrl(e.target.value);
                            setProxyDirty(true);
                            setProxyError(null);
                            setProxySavedNotice(false);
                          }}
                          placeholder={t("networkProxy.customUrlPlaceholder")}
                          autoComplete="off"
                          spellCheck={false}
                        />
                        <span
                          style={{
                            fontSize: 11.5,
                            color: "var(--text-muted)",
                            lineHeight: 1.45,
                          }}
                        >
                          {t("networkProxy.customUrlHint")}
                        </span>
                      </div>
                    )}

                    {/* Control-plane-only toggle & Bypass Hosts (system + custom) */}
                    {proxyMode !== "direct" && (
                      <>
                        <label
                          style={{
                            display: "flex",
                            alignItems: "flex-start",
                            justifyContent: "space-between",
                            gap: 10,
                            paddingTop: 6,
                            borderTop: "1px solid var(--border-subtle)",
                            cursor: "pointer",
                          }}
                        >
                          <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                            <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("networkProxy.controlPlaneOnlyTitle")}
                            </span>
                            <span
                              style={{
                                fontSize: 11.5,
                                color: "var(--text-secondary)",
                                lineHeight: 1.45,
                              }}
                            >
                              {t("networkProxy.controlPlaneOnlyDesc")}
                            </span>
                          </span>
                          <Switch
                            checked={proxyControlPlaneOnly}
                            onCheckedChange={(checked) => {
                              setProxyControlPlaneOnly(checked);
                              setProxyDirty(true);
                              setProxySavedNotice(false);
                            }}
                          />
                        </label>

                        <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                          <span
                            style={{
                              fontSize: 12,
                              fontWeight: 600,
                              color: "var(--text-secondary)",
                            }}
                          >
                            {t("networkProxy.bypassHostsLabel")}
                          </span>
                          <Input
                            value={proxyBypassHosts}
                            onChange={(e) => {
                              setProxyBypassHosts(e.target.value);
                              setProxyDirty(true);
                              setProxySavedNotice(false);
                            }}
                            placeholder={t("networkProxy.bypassHostsPlaceholder")}
                            autoComplete="off"
                            spellCheck={false}
                          />
                          <span
                            style={{
                              fontSize: 11.5,
                              color: "var(--text-muted)",
                              lineHeight: 1.45,
                            }}
                          >
                            {t("networkProxy.bypassHostsHint")}
                          </span>
                        </div>
                      </>
                    )}

                    {/* Action Row */}
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: 8,
                        flexWrap: "wrap",
                        paddingTop: 2,
                      }}
                    >
                      <Button
                        type="button"
                        variant="outline" size="sm"
                        disabled={
                          proxyTesting ||
                          proxySaving ||
                          (proxyMode === "custom" && !proxyCustomUrl.trim())
                        }
                        onClick={() => void handleTestNetworkProxy()}
                      >
                        {proxyTesting
                          ? t("networkProxy.testingBtn")
                          : t("networkProxy.testBtn")}
                      </Button>
                      <Button
                        type="button"
                        size="sm"
                        style={{ flex: 1 }}
                        disabled={
                          proxySaving ||
                          (proxyMode === "custom" && !proxyCustomUrl.trim())
                        }
                        onClick={() => void handleSaveNetworkProxy()}
                      >
                        {proxySaving
                          ? t("networkProxy.savingBtn")
                          : t("networkProxy.saveBtn")}
                      </Button>
                    </div>

                    {/* Inline Test Result / Error / Saved Status Badge */}
                    {proxyError && (
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: 9,
                          background: "rgba(239, 68, 68, 0.12)",
                          border: "1px solid rgba(239, 68, 68, 0.35)",
                          fontSize: 12,
                          color: "#ef4444",
                          lineHeight: 1.45,
                          wordBreak: "break-word",
                        }}
                      >
                        {proxyError}
                      </div>
                    )}

                    {proxyTestResult && (
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: 9,
                          background: proxyTestResult.ok
                            ? "rgba(16, 185, 129, 0.12)"
                            : "rgba(245, 158, 11, 0.12)",
                          border: proxyTestResult.ok
                            ? "1px solid rgba(16, 185, 129, 0.35)"
                            : "1px solid rgba(245, 158, 11, 0.35)",
                          display: "flex",
                          flexDirection: "column",
                          gap: 3,
                          fontSize: 12,
                          lineHeight: 1.45,
                        }}
                      >
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            gap: 8,
                            flexWrap: "wrap",
                            fontWeight: 700,
                            color: proxyTestResult.ok ? "var(--online-text)" : "#d97706",
                          }}
                        >
                          <span>
                            {proxyTestResult.ok
                              ? t("networkProxy.testOkSummary", {
                                  ms: proxyTestResult.latencyMs,
                                })
                              : t("networkProxy.testFailSummary", {
                                  ms: proxyTestResult.latencyMs,
                                })}
                          </span>
                          {proxyTestResult.httpStatus != null && (
                            <span
                              style={{
                                fontSize: 11,
                                fontWeight: 600,
                                fontFamily: "ui-monospace, SFMono-Regular, monospace",
                                opacity: 0.9,
                              }}
                            >
                              HTTP {proxyTestResult.httpStatus}
                            </span>
                          )}
                          {proxyTestResult.connectTunnelOk != null && (
                            <span style={{ fontSize: 11, fontWeight: 600 }}>
                              ·{" "}
                              {proxyTestResult.connectTunnelOk
                                ? t("networkProxy.testConnectOk")
                                : t("networkProxy.testConnectFail")}
                            </span>
                          )}
                        </div>
                        <div
                          style={{
                            fontSize: 11.5,
                            color: "var(--text-secondary)",
                            wordBreak: "break-all",
                          }}
                        >
                          {proxyTestResult.effectiveProxyDisplay
                            ? t("networkProxy.testViaProxy", {
                                proxy: proxyTestResult.effectiveProxyDisplay,
                              })
                            : t("networkProxy.testDirect")}
                        </div>
                        {proxyTestResult.error && (
                          <div
                            style={{
                              fontSize: 11.5,
                              color: "#ef4444",
                              wordBreak: "break-word",
                            }}
                          >
                            {proxyTestResult.error}
                          </div>
                        )}
                      </div>
                    )}

                    {proxySavedNotice && !proxyError && (
                      <div
                        style={{
                          fontSize: 11.5,
                          color: "var(--online-text)",
                          fontWeight: 600,
                        }}
                      >
                        ✓ {t("networkProxy.savedToast")}
                      </div>
                    )}
                  </>
                )}
              </Card>
              </SettingsDisclosure>

              {/* LAN & P2P Direct Encryption Card (always expanded) */}
              {renderDirectEncryptionCard("sec-net-encryption")}

              {/* Connection Route & Anti-Carrier QoS Card */}
              <SettingsDisclosure
                id="sec-net-qos"
                icon={Route}
                title={t("relayQoS.disclosureTitle")}
                hint={t("relayQoS.disclosureHint")}
                defaultOpen={
                  connectionRouteMode === "force_relay" ||
                  relayTransportMode === "tcp_ws_only" ||
                  relayDisableDscp
                }
                open={isMobile ? undefined : Boolean(disclosureOpenMap["sec-net-qos"])}
                onOpenChange={isMobile ? undefined : (next) => setDisclosureOpen("sec-net-qos", next)}
                flashing={!isMobile && flashingAnchor === "sec-net-qos"}
              >
                <Card className="overflow-visible p-5 shadow-none ring-0" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
                  <div style={{ fontSize: 13.5, fontWeight: 700, color: "var(--text-strong)" }}>
                    {t("relayQoS.routeModeTitle")}
                  </div>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 200px), 1fr))",
                      gap: 8,
                    }}
                  >
                    {(
                      [
                        {
                          mode: "p2p_first" as ConnectionRouteMode,
                          title: t("relayQoS.routeP2pFirstTitle"),
                          desc: t("relayQoS.routeP2pFirstDesc"),
                        },
                        {
                          mode: "force_relay" as ConnectionRouteMode,
                          title: t("relayQoS.routeForceRelayTitle"),
                          desc: t("relayQoS.routeForceRelayDesc"),
                        },
                      ] as const
                    ).map((opt) => {
                      const active = connectionRouteMode === opt.mode;
                      return (
                        <Button
                          key={opt.mode}
                          type="button"
                          variant={active ? "default" : "outline"}
                          aria-pressed={active}
                          style={{
                            height: "auto",
                            padding: "9px 11px",
                            justifyContent: "flex-start",
                            textAlign: "left",
                            whiteSpace: "normal",
                            flexDirection: "column",
                            alignItems: "flex-start",
                            gap: 2,
                          }}
                          onClick={() =>
                            void handleSaveRouteAndRelayPrefs({ connectionRouteMode: opt.mode })
                          }
                        >
                          <span style={{ fontSize: 12.5, fontWeight: 700 }}>{opt.title}</span>
                          <span style={{ fontSize: 11, opacity: active ? 0.92 : 0.72, fontWeight: 400 }}>
                            {opt.desc}
                          </span>
                        </Button>
                      );
                    })}
                  </div>

                  <div style={{ paddingTop: 8, borderTop: "1px solid var(--border-subtle)" }}>
                    <div style={{ fontSize: 13, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("relayQoS.transportTitle")}
                    </div>
                  </div>
                  <div
                    style={{
                      display: "grid",
                      gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 200px), 1fr))",
                      gap: 8,
                    }}
                  >
                    {(
                      [
                        {
                          mode: "auto" as RelayTransportMode,
                          title: t("relayQoS.transportAutoTitle"),
                          desc: t("relayQoS.transportAutoDesc"),
                        },
                        {
                          mode: "tcp_ws_only" as RelayTransportMode,
                          title: t("relayQoS.transportTcpWsOnlyTitle"),
                          desc: t("relayQoS.transportTcpWsOnlyDesc"),
                        },
                      ] as const
                    ).map((opt) => {
                      const active = relayTransportMode === opt.mode;
                      return (
                        <Button
                          key={opt.mode}
                          type="button"
                          variant={active ? "default" : "outline"}
                          aria-pressed={active}
                          style={{
                            height: "auto",
                            padding: "9px 11px",
                            justifyContent: "flex-start",
                            textAlign: "left",
                            whiteSpace: "normal",
                            flexDirection: "column",
                            alignItems: "flex-start",
                            gap: 2,
                          }}
                          onClick={() =>
                            void handleSaveRouteAndRelayPrefs({ relayTransportMode: opt.mode })
                          }
                        >
                          <span style={{ fontSize: 12.5, fontWeight: 700 }}>{opt.title}</span>
                          <span style={{ fontSize: 11, opacity: active ? 0.92 : 0.72, fontWeight: 400 }}>
                            {opt.desc}
                          </span>
                        </Button>
                      );
                    })}
                  </div>

                  <label
                    style={{
                      display: "flex",
                      alignItems: "flex-start",
                      justifyContent: "space-between",
                      gap: 10,
                      paddingTop: 8,
                      borderTop: "1px solid var(--border-subtle)",
                      cursor: "pointer",
                    }}
                  >
                    <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                      <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("relayQoS.disableDscpTitle")}
                      </span>
                      <span style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                        {t("relayQoS.disableDscpDesc")}
                      </span>
                    </span>
                    <Switch
                      checked={relayDisableDscp}
                      onCheckedChange={(checked) =>
                        void handleSaveRouteAndRelayPrefs({ relayDisableDscp: checked })
                      }
                    />
                  </label>
                </Card>
              </SettingsDisclosure>

              {/* Custom Bidirectional P2P Port & Manual Forwarding Card */}
              {!isWebControllerRuntime() && agentHostStatus?.supported && (
                <SettingsDisclosure
                  id="sec-net-p2p"
                  icon={Network}
                  title={t("p2pPort.disclosureTitle")}
                  hint={t("p2pPort.disclosureHint")}
                  defaultOpen={Boolean(
                    (agentHostStatus.custom_p2p_port ?? 0) > 0 ||
                      agentHostStatus.external_wan_host ||
                      agentHostStatus.enable_local_upnp
                  )}
                  open={isMobile ? undefined : Boolean(disclosureOpenMap["sec-net-p2p"])}
                  onOpenChange={isMobile ? undefined : (next) => setDisclosureOpen("sec-net-p2p", next)}
                  flashing={!isMobile && flashingAnchor === "sec-net-p2p"}
                >
                  <Card className="overflow-visible p-5 shadow-none ring-0" style={{ display: "flex", flexDirection: "column", gap: 11 }}>
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                        flexWrap: "wrap",
                      }}
                    >
                      <span style={{ fontSize: 13.5, fontWeight: 700 }}>
                        {t("p2pPort.cardTitle")}
                      </span>
                      {agentHostStatus.listening && (
                        <span
                          style={{
                            fontSize: 11.5,
                            fontWeight: 600,
                            fontFamily: "ui-monospace, SFMono-Regular, monospace",
                            padding: "2px 8px",
                            borderRadius: 999,
                            background: "var(--bg-elevated)",
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {t("p2pPort.boundPortBadge", { port: agentHostStatus.krp_port || 17582 })}
                        </span>
                      )}
                    </div>
                    <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                      {t("p2pPort.bidirectionalDesc")}
                    </div>

                    <div
                      style={{
                        display: "grid",
                        gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 210px), 1fr))",
                        gap: 10,
                      }}
                    >
                      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                        <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-secondary)" }}>
                          {t("p2pPort.localPortLabel")}
                        </span>
                        <Input
                          inputMode="numeric"
                          value={customP2pPortDraft}
                          onChange={(e) => {
                            setCustomP2pPortDraft(e.target.value);
                            setP2pDirty(true);
                            setP2pError(null);
                            setP2pSavedNotice(false);
                          }}
                          placeholder="17582"
                          autoComplete="off"
                        />
                        <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                          {t("p2pPort.localPortHint")}
                        </span>
                      </div>

                      <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                        <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-secondary)" }}>
                          {t("p2pPort.externalPortLabel")}
                        </span>
                        <Input
                          inputMode="numeric"
                          value={externalWanPortDraft}
                          onChange={(e) => {
                            setExternalWanPortDraft(e.target.value);
                            setP2pDirty(true);
                            setP2pError(null);
                            setP2pSavedNotice(false);
                          }}
                          placeholder={customP2pPortDraft.trim() || String(agentHostStatus.krp_port || 17582)}
                          autoComplete="off"
                        />
                        <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                          {t("p2pPort.externalPortHint")}
                        </span>
                      </div>
                    </div>

                    <div style={{ display: "flex", flexDirection: "column", gap: 4 }}>
                      <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-secondary)" }}>
                        {t("p2pPort.externalHostLabel")}
                      </span>
                      <Input
                        value={externalWanHostDraft}
                        onChange={(e) => {
                          setExternalWanHostDraft(e.target.value);
                          setP2pDirty(true);
                          setP2pError(null);
                          setP2pSavedNotice(false);
                        }}
                        placeholder={t("p2pPort.externalHostPlaceholder")}
                        autoComplete="off"
                        spellCheck={false}
                      />
                      <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                        {t("p2pPort.externalHostHint")}
                      </span>
                    </div>

                    <label
                      style={{
                        display: "flex",
                        alignItems: "flex-start",
                        justifyContent: "space-between",
                        gap: 10,
                        paddingTop: 6,
                        borderTop: "1px solid var(--border-subtle)",
                        cursor: "pointer",
                      }}
                    >
                      <span style={{ display: "flex", flexDirection: "column", gap: 2 }}>
                        <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("p2pPort.upnpToggleTitle")}
                        </span>
                        <span style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                          {t("p2pPort.upnpToggleDesc")}
                        </span>
                        {agentHostStatus.upnp_mapped_addr && (
                          <span
                            style={{
                              fontSize: 11.5,
                              color: "var(--online-text)",
                              fontFamily: "ui-monospace, SFMono-Regular, monospace",
                            }}
                          >
                            {t("p2pPort.upnpMappedActive", { addr: agentHostStatus.upnp_mapped_addr })}
                          </span>
                        )}
                      </span>
                      <Switch
                        checked={enableLocalUpnpDraft}
                        onCheckedChange={(checked) => {
                          setEnableLocalUpnpDraft(checked);
                          setP2pDirty(true);
                          setP2pError(null);
                          setP2pSavedNotice(false);
                        }}
                      />
                    </label>

                    <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                      <Button
                        type="button"
                        size="sm"
                        disabled={p2pSaving}
                        onClick={() => void handleSaveP2pPortSettings()}
                      >
                        {p2pSaving ? t("networkProxy.savingBtn") : t("p2pPort.saveBtn")}
                      </Button>
                      {p2pSavedNotice && !p2pError && (
                        <span style={{ fontSize: 11.5, color: "var(--online-text)", fontWeight: 600 }}>
                          ✓ {t("p2pPort.savedToast")}
                        </span>
                      )}
                    </div>

                    {p2pError && (
                      <div
                        style={{
                          padding: "8px 10px",
                          borderRadius: 9,
                          background: "rgba(239, 68, 68, 0.12)",
                          border: "1px solid rgba(239, 68, 68, 0.35)",
                          fontSize: 12,
                          color: "#ef4444",
                        }}
                      >
                        {p2pError}
                      </div>
                    )}
                  </Card>
                </SettingsDisclosure>
              )}
            </>
          )}

          {/* ================= 3. SECURITY & PERMISSIONS (Clean Core) ================= */}
          {activeMenu === "security" && (
            <>
              <Card
                id="sec-perm-system"
                data-settings-anchor="sec-perm-system"
                data-flash={flashingAnchor === "sec-perm-system" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 10 }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                  <div>
                    <div style={{ fontSize: 14.5, fontWeight: 700 }}>{t("permCenter.systemTitle")}</div>
                    <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 2 }}>
                      {t("permCenter.systemDesc")}
                    </div>
                  </div>
                  <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      disabled={requestingCapturePerm}
                      onClick={() => onRequestCapturePerm("screen")}
                    >
                      {t("agentShield.capturePermBtn")}
                    </Button>
                    <Button type="button" variant="outline" size="sm" onClick={onOpenA11yWizard}>
                      {t("agentShield.a11yPermBtn")}
                    </Button>
                  </div>
                </div>
              </Card>

              <Card
                id="sec-sec-host-access"
                data-settings-anchor="sec-sec-host-access"
                data-flash={flashingAnchor === "sec-sec-host-access" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 12 }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                  <div>
                    <div style={{ fontSize: 14.5, fontWeight: 700 }}>{t("plugins.coreHostAccessCardTitle")}</div>
                    <div style={{ fontSize: 12, color: "var(--text-secondary)", marginTop: 2 }}>
                      {t("plugins.coreHostAccessCardDesc")}
                    </div>
                  </div>
                  {agentHostStatus?.supported && (
                    <Switch
                      checked={Boolean(agentHostStatus.listening)}
                      onCheckedChange={(checked) => {
                        if (checked) onResumeAgentHost();
                        else onEmergencyStopAgent();
                      }}
                    />
                  )}
                </div>
                {agentHostStatus?.supported && (
                  <div className="flex flex-wrap items-center justify-between gap-2 border-t border-border/60 pt-3">
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      <Input
                        type="password"
                        value={agentPinDraft}
                        onChange={(ev) => setAgentPinDraft(ev.target.value)}
                        placeholder={t("agentShield.pinSetPlaceholderActive")}
                        className="h-8 max-w-xs text-xs"
                      />
                      <Button
                        type="button"
                        size="sm"
                        onClick={() => onSaveAgentPin(agentPinDraft.trim() || null)}
                      >
                        {t("agentShield.pinSetBtn")}
                      </Button>
                    </div>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={onRotateDynamicToken}
                    >
                      {t("kuku.secDynamicTokenRotate")}
                    </Button>
                  </div>
                )}
              </Card>

              <Card
                id="sec-sec-app-lock"
                data-settings-anchor="sec-sec-app-lock"
                data-flash={flashingAnchor === "sec-sec-app-lock" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 10 }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t("kuku.appLockCardTitle")}</span>
                  {appLockConfig.enabled && <span className="kr-status-pill online">ON</span>}
                </div>
                <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                  {!appLockConfig.enabled
                    ? t(isMobile ? "kuku.appLockStatusOff" : "kuku.appLockCardDescDesktop")
                    : `${
                        appLockConfig.mode === "gesture"
                          ? t("kuku.appLockStatusGesture")
                          : appLockConfig.mode === "password"
                            ? t("kuku.appLockStatusPassword")
                            : t("kuku.appLockStatusPin")
                      }${appLockConfig.biometricEnabled ? t("kuku.appLockBioSuffix") : ""}`}
                </div>
                {appLockConfig.enabled && onUpdateAppLockConfig && (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: "10px 12px",
                      borderRadius: 9,
                      background: "var(--bg-elevated)",
                      border: "1px solid var(--border-subtle)",
                    }}
                  >
                    <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, cursor: "pointer" }}>
                      <span style={{ fontSize: 12, fontWeight: 600 }}>{t("kuku.appLockOnStartupLabel")}</span>
                      <Switch
                        checked={appLockConfig.lockOnStartup}
                        onCheckedChange={(checked) => onUpdateAppLockConfig({ lockOnStartup: checked })}
                      />
                    </label>
                    {!isMobile && (
                      <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, cursor: "pointer" }}>
                        <span style={{ fontSize: 12, fontWeight: 600 }}>{t("kuku.appLockOnMinimizeLabel")}</span>
                        <Switch
                          checked={appLockConfig.lockOnMinimize}
                          onCheckedChange={(checked) => onUpdateAppLockConfig({ lockOnMinimize: checked })}
                        />
                      </label>
                    )}
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                      <span style={{ fontSize: 12, fontWeight: 600 }}>{t("kuku.appLockIdleLabel")}</span>
                      <div style={{ display: "flex", gap: 5, flexWrap: "wrap" }}>
                        {APP_LOCK_IDLE_OPTIONS.map((mins) => (
                          <Button
                            key={mins}
                            type="button"
                            size="xs"
                            variant={appLockConfig.idleLockMinutes === mins ? "default" : "outline"}
                            aria-pressed={appLockConfig.idleLockMinutes === mins}
                            onClick={() => onUpdateAppLockConfig({ idleLockMinutes: mins })}
                          >
                            {mins === 0 ? t("kuku.appLockIdleOff") : t("kuku.appLockIdleMins", { mins })}
                          </Button>
                        ))}
                      </div>
                    </div>
                  </div>
                )}
                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                  <Button type="button" variant={appLockConfig.enabled ? "outline" : "default"}
                    className={isMobile ? "h-10 flex-1" : ""} size={isMobile ? undefined : "sm"} onClick={onOpenAppLockSetup}>
                    {appLockConfig.enabled ? t("kuku.appLockManageBtn") : t("kuku.appLockSetupBtn")}
                  </Button>
                  {appLockConfig.enabled && (
                    <Button type="button" variant="outline" className={isMobile ? "h-10 flex-1" : ""} size="sm" onClick={onLockNow}>
                      <Lock className="size-3.5" />
                      <span>{t("kuku.appLockNowBtn")}</span>
                    </Button>
                  )}
                </div>
              </Card>

              {/* Core Host Shield & Auth Policy (always visible in Security) */}
                <>
                  {!isWebControllerRuntime() && !agentHostStatus && (
                    <Card
                      id="sec-sec-host-shield"
                      data-settings-anchor="sec-sec-host-shield"
                      data-flash={flashingAnchor === "sec-sec-host-shield" ? "true" : undefined}
                      className="overflow-visible p-5 shadow-none"
                      style={{ display: "flex", flexDirection: "column", gap: 10 }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t("mobile.meShieldSection")}</span>
                  </div>
                  <div style={{ fontSize: 12.5, color: "var(--text-secondary)" }}>
                    {t("desk.railHostLoading")}
                  </div>
                  <div>
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => (onRefreshAgentHostStatus ?? onRefreshAgentStatus)()}
                    >
                      {t("desk.railHostRetry")}
                    </Button>
                  </div>
                </Card>
              )}

              {!agentHostStatus?.supported && (
                <>
                  {/* Controller-side privacy defaults applied to remote hosts this client controls */}
                  {renderSecurityPrivacyDefaultsCard()}

                  {/* Direct LAN & P2P Encryption Tiers (always visible in Security too) */}
                  {renderDirectEncryptionCard("sec-sec-encryption")}
                </>
              )}

              {agentHostStatus?.supported &&
                (() => {
                  const isDesktopPerms = Boolean(desktopPermissions?.supported);
                  const screenGranted = isDesktopPerms
                    ? Boolean(
                        desktopPermissions?.screen_capture_granted ||
                          agentHostStatus.screen_capture_granted
                      )
                    : Boolean(agentHostStatus.screen_capture_granted);
                  const inputGranted = isDesktopPerms
                    ? Boolean(
                        desktopPermissions?.input_control_granted ||
                          agentHostStatus.input_control_granted
                      )
                    : Boolean(agentHostStatus.input_control_granted);
                  const screenPermLabel = isDesktopPerms
                    ? t("agentShield.desktopScreenPermBtn")
                    : t("agentShield.capturePermBtn");
                  const inputPermLabel = isDesktopPerms
                    ? t("agentShield.desktopInputPermBtn")
                    : t("agentShield.a11yPermBtn");
                  const missingPerms: string[] = [];
                  if (!screenGranted) missingPerms.push(screenPermLabel);
                  if (!isIosMobile && !inputGranted) missingPerms.push(inputPermLabel);
                  const desktopTerminalReady =
                    !isNativeMobilePlatform && agentHostStatus.allow_remote_terminal !== false;
                  const normMissingLang = normalizeLocaleCode(language);
                  const missingSeparator =
                    normMissingLang === "zh-CN" ||
                    normMissingLang === "zh-TW" ||
                    normMissingLang === "ja"
                      ? "\u3001"
                      : ", ";

                  return (
                    <>
                    <Card
                      id="sec-sec-host-shield"
                      data-settings-anchor="sec-sec-host-shield"
                      data-flash={flashingAnchor === "sec-sec-host-shield" ? "true" : undefined}
                      className="overflow-visible p-5 shadow-none"
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 10,
                        borderColor: agentHostStatus.listening
                          ? "rgba(239, 68, 68, 0.4)"
                          : "var(--border-subtle)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <span style={{ fontSize: 14.5, fontWeight: 700 }}>{t("mobile.meShieldSection")}</span>
                        {agentHostStatus.blackout_enabled && (
                          <span className="kr-status-pill online">{t("agentShield.blackoutActive")}</span>
                        )}
                      </div>
                      <div style={{ fontSize: 12.5, color: "var(--text-secondary)" }}>
                        {agentHostStatus.listening
                          ? t("agentShield.listeningBadge", { port: agentHostStatus.krp_port })
                          : t("agentShield.pausedBadge")}
                      </div>
                      <div style={{ fontSize: 11.5, color: "var(--text-muted)", lineHeight: 1.45 }}>
                        {agentHostStatus.bound_account_user_id
                          ? t("agentShield.boundAccountLine", { id: agentHostStatus.bound_account_user_id })
                          : t("agentShield.unboundWarning")}
                      </div>

                      {onSaveDeviceName && (
                        <div
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 5,
                            padding: "8px 10px",
                            borderRadius: 9,
                            background: "var(--bg-elevated)",
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-secondary)" }}>
                            {t("kuku.deviceNameLabel")}
                          </div>
                          <div style={{ display: "flex", gap: 6, alignItems: "center" }}>
                            <Input
                              style={{ flex: 1, minWidth: 0 }}
                              value={deviceNameDraft}
                              onChange={(e) => setDeviceNameDraft(e.target.value)}
                              placeholder={agentHostStatus.host_name || t("kuku.deviceNamePlaceholder")}
                            />
                            <Button
                              type="button"
                              size="sm"
                              style={{ flexShrink: 0 }}
                              onClick={() => onSaveDeviceName(deviceNameDraft.trim() || null)}
                            >
                              {t("kuku.deviceNameSaveBtn")}
                            </Button>
                          </div>
                        </div>
                      )}

                      {(() => {
                        const lanPort = agentHostStatus.krp_port || 17582;
                        const fmtLanHostPort = (ip: string, port: number) =>
                          ip.includes(":") && !ip.startsWith("[")
                            ? `[${ip}]:${port}`
                            : `${ip}:${port}`;
                        const lanIps = (agentHostStatus.local_lan_ips ?? [])
                          .map((ip) => (ip ?? "").trim())
                          .filter(Boolean);
                        const primaryLanAddr =
                          lanIps.length > 0 ? fmtLanHostPort(lanIps[0], lanPort) : "";
                        const extraLanAddrs =
                          lanIps.length > 1
                            ? lanIps
                                .slice(1)
                                .map((ip) => fmtLanHostPort(ip, lanPort))
                                .join(" / ")
                            : "";
                        const hostNameStr = agentHostStatus.host_name?.trim() || "";
                        if (!primaryLanAddr && !hostNameStr) return null;
                        const copyTarget =
                          primaryLanAddr || (hostNameStr ? `${hostNameStr}:${lanPort}` : "");
                        return (
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 8,
                              padding: "8px 10px",
                              borderRadius: 9,
                              background: "var(--bg-elevated)",
                              border: "1px solid var(--border-subtle)",
                            }}
                          >
                            <div style={{ flex: 1, minWidth: 0 }}>
                              <div
                                style={{
                                  fontSize: 11.5,
                                  fontWeight: 600,
                                  color: "var(--text-secondary)",
                                }}
                              >
                                {t("kuku.lanDirectInfoLabel")}
                              </div>
                              <div
                                style={{
                                  fontSize: 12.5,
                                  fontWeight: 600,
                                  fontVariantNumeric: "tabular-nums",
                                  color: "var(--text-strong)",
                                  marginTop: 2,
                                  wordBreak: "break-all",
                                }}
                              >
                                {primaryLanAddr && hostNameStr
                                  ? t("kuku.lanDirectInfoValue", {
                                      addr: primaryLanAddr,
                                      host: hostNameStr,
                                    })
                                  : primaryLanAddr
                                  ? primaryLanAddr
                                  : t("kuku.lanDirectHostOnlyValue", {
                                      host: hostNameStr,
                                      port: lanPort,
                                    })}
                              </div>
                              {extraLanAddrs && (
                                <div
                                  style={{
                                    fontSize: 11,
                                    color: "var(--text-muted)",
                                    marginTop: 2,
                                    wordBreak: "break-all",
                                  }}
                                >
                                  {extraLanAddrs}
                                </div>
                              )}
                            </div>
                            {copyTarget && (
                              <Button
                                type="button"
                                variant="outline" size="sm"
                                style={{ flexShrink: 0 }}
                                onClick={() => {
                                  void copyTextSafe(copyTarget);
                                  onShowToast?.(t("kuku.lanDirectCopiedToast"));
                                }}
                              >
                                {t("kuku.lanDirectCopyBtn")}
                              </Button>
                            )}
                          </div>
                        );
                      })()}

                      {missingPerms.length > 0 && (
                        <div style={{ fontSize: 11.5, color: "#d97706", lineHeight: 1.5, display: "flex", flexDirection: "column", gap: 3 }}>
                          {isMacDesktop && !inputGranted && (
                            <span style={{ fontWeight: 600 }}>{t("macosPerm.settingsA11yGuide")}</span>
                          )}
                          <span>
                            {t(
                              agentHostStatus.listening
                                ? isMacDesktop
                                  ? "macosPerm.settingsActiveMissingHint"
                                  : "agentShield.activeMissingHint"
                                : desktopTerminalReady
                                ? "mcpHost.terminalOnlyPermHint"
                                : "agentShield.permGateHint",
                              {
                                missing: missingPerms.join(missingSeparator),
                              }
                            )}
                          </span>
                        </div>
                      )}

                      {agentHostStatus.listening ? (
                        <Button variant="outline" size="sm" className="text-destructive hover:text-destructive" onClick={onEmergencyStopAgent}>
                          {t("agentShield.emergencyStopBtn")}
                        </Button>
                      ) : (
                        <Button
                          size="sm"
                          disabled={isNativeMobilePlatform && !isIosMobile ? !inputGranted : false}
                          onClick={onResumeAgentHost}
                        >
                          {t("agentShield.resumeHostBtn")}
                        </Button>
                      )}

                      <div className="ku-permission-actions">
                        <Button
                          variant="outline" size="sm"
                          disabled={screenGranted || requestingCapturePerm}
                          style={{
                            flex: 1,
                            borderColor: screenGranted ? "var(--online-border)" : undefined,
                            color: screenGranted ? "var(--online-text)" : undefined,
                            opacity: screenGranted ? 0.92 : undefined,
                            cursor: screenGranted || requestingCapturePerm ? "default" : "pointer",
                          }}
                          onClick={() => {
                            if (!screenGranted && !requestingCapturePerm) {
                              onRequestCapturePerm("screen");
                            }
                          }}
                        >
                          {`${screenPermLabel} · ${t(
                            screenGranted ? "agentShield.permGrantedTag" : "agentShield.permMissingTag"
                          )}`}
                        </Button>
                        {!isIosMobile ? (
                          <Button
                            variant="outline" size="sm"
                            disabled={inputGranted}
                            style={{
                              flex: 1,
                              borderColor: inputGranted ? "var(--online-border)" : undefined,
                              color: inputGranted ? "var(--online-text)" : undefined,
                              opacity: inputGranted ? 0.92 : undefined,
                              cursor: inputGranted ? "default" : "pointer",
                            }}
                            onClick={() => {
                              if (!inputGranted) onOpenA11yWizard();
                            }}
                          >
                            {`${inputPermLabel} · ${t(
                              inputGranted ? "agentShield.permGrantedTag" : "agentShield.permMissingTag"
                            )}`}
                          </Button>
                        ) : (
                          <div
                            style={{
                              flex: 1,
                              padding: "8px 10px",
                              borderRadius: 9,
                              background: "var(--bg-elevated)",
                              border: "1px solid var(--border-subtle)",
                              fontSize: 11.5,
                              color: "var(--text-secondary)",
                              display: "flex",
                              alignItems: "center",
                            }}
                          >
                            {t("agentShield.iosScreenShareOnlyTag")}
                          </div>
                        )}
                      </div>
                      {isIosMobile && (
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)", lineHeight: 1.45 }}>
                          {t("agentShield.iosFilesAppTip")}
                        </div>
                      )}

                      {renderMacosTccRecoveryBlock(screenGranted, inputGranted)}

                      {desktopPermissions?.platform === "linux" &&
                        (!screenGranted ||
                          !inputGranted ||
                          desktopPermissions.session_type === "wayland" ||
                          Boolean(desktopPermissions.wayland_restore_token_saved) ||
                          Boolean(desktopPermissions.permission_hint)) && (() => {
                          const isLinuxDrmActive =
                            desktopPermissions.capture_backend === "linux_helper_drm";
                          return (
                          <div
                            style={{
                              display: "flex",
                              flexDirection: "column",
                              gap: 6,
                              padding: "10px 12px",
                              borderRadius: 9,
                              background: "var(--bg-elevated)",
                              border: "1px solid var(--border-subtle)",
                              fontSize: 11.5,
                              color: "var(--text-secondary)",
                              lineHeight: 1.5,
                            }}
                          >
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                flexWrap: "wrap",
                              }}
                            >
                              <div style={{ fontWeight: 600, color: "var(--text-strong)" }}>
                                {t("agentShield.linuxPermGuideTitle", {
                                  session:
                                    desktopPermissions.session_type === "wayland"
                                      ? "Wayland"
                                      : desktopPermissions.session_type === "x11"
                                      ? "X11"
                                      : desktopPermissions.session_type || "Linux",
                                })}
                              </div>
                              <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                                {desktopPermissions.capture_backend && (
                                  <span
                                    className={`kr-status-pill ${
                                      desktopPermissions.capture_backend !== "none" ? "online" : ""
                                    }`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    {desktopPermissions.capture_backend}
                                  </span>
                                )}
                                {desktopPermissions.input_backend && (
                                  <span
                                    className={`kr-status-pill ${
                                      desktopPermissions.input_backend !== "none" ? "online" : ""
                                    }`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    {desktopPermissions.input_backend}
                                  </span>
                                )}
                                {isLinuxDrmActive ? (
                                  <span className="kr-status-pill online" style={{ fontSize: 10.5 }}>
                                    {t("agentShield.linuxDrmActiveBadge")}
                                  </span>
                                ) : (
                                  desktopPermissions.session_type === "wayland" && (
                                    <span
                                      className={`kr-status-pill ${
                                        desktopPermissions.wayland_restore_token_saved ? "online" : ""
                                      }`}
                                      style={{ fontSize: 10.5 }}
                                    >
                                      {desktopPermissions.wayland_restore_token_saved
                                        ? t("agentShield.linuxWaylandTokenSaved")
                                        : t("agentShield.linuxWaylandTokenMissing")}
                                    </span>
                                  )
                                )}
                              </div>
                            </div>
                            {desktopPermissions.permission_hint && (
                              <div>{desktopPermissions.permission_hint}</div>
                            )}
                            {!screenGranted && (
                              <div>
                                {desktopPermissions.session_type === "wayland"
                                  ? t("agentShield.linuxWaylandScreenUnsupportedDesc")
                                  : t("agentShield.linuxX11ScreenMissingDesc")}
                              </div>
                            )}
                            {!inputGranted && (
                              <div>{t("agentShield.linuxInputMissingDesc")}</div>
                            )}
                            {isLinuxDesktop && desktopPermissions.session_type === "wayland" && (
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 10,
                                  paddingTop: 6,
                                  marginTop: 2,
                                  borderTop: "1px solid var(--border-subtle)",
                                }}
                              >
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
                                    {t("agentShield.linuxClosePortalOnIdleTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45, marginTop: 2 }}>
                                    {t("agentShield.linuxClosePortalOnIdleDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={agentHostStatus?.linux_close_portal_on_idle ?? false}
                                  disabled={linuxClosePortalBusy}
                                  onCheckedChange={(checked) => {
                                    setLinuxClosePortalBusy(true);
                                    void remoteApi
                                      .setLinuxClosePortalOnIdle(checked)
                                      .then(() => {
                                        onRefreshAgentStatus();
                                        onShowToast?.(
                                          t(
                                            checked
                                              ? "agentShield.linuxClosePortalOnIdleOnToast"
                                              : "agentShield.linuxClosePortalOnIdleOffToast"
                                          )
                                        );
                                      })
                                      .catch((err: unknown) =>
                                        onShowToast?.(localizeRemoteError(err, t))
                                      )
                                      .finally(() => setLinuxClosePortalBusy(false));
                                  }}
                                />
                              </div>
                            )}
                            {((!isLinuxDrmActive && desktopPermissions.session_type === "wayland") ||
                              Boolean(desktopPermissions.wayland_restore_token_saved)) && (
                              <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 2 }}>
                                <Button
                                  type="button"
                                  variant="outline"
                                  size="sm"
                                  onClick={() => {
                                    void remoteApi
                                      .resetLinuxWaylandPortalToken()
                                      .then((perms) => {
                                        onRefreshAgentStatus();
                                        onShowToast?.(t("agentShield.linuxWaylandPortalResetToast"));
                                        void perms;
                                      })
                                      .catch((err: unknown) => onShowToast?.(String(err)));
                                  }}
                                >
                                  {t("agentShield.linuxWaylandPortalResetBtn")}
                                </Button>
                                {!isLinuxDrmActive && (
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    disabled={requestingCapturePerm}
                                    onClick={() => onRequestCapturePerm("all")}
                                  >
                                    {t("agentShield.linuxWaylandPortalReauthBtn")}
                                  </Button>
                                )}
                              </div>
                            )}
                          </div>
                          );
                        })()}

                      {desktopPermissions?.platform === "windows" && (
                        <div
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 8,
                            padding: "10px 12px",
                            borderRadius: 9,
                            background: "var(--bg-elevated)",
                            border: "1px solid var(--border-subtle)",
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
                            <div style={{ minWidth: 0 }}>
                              <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                {t("kuku.winFirewallTitle")}
                              </div>
                              <div style={{ fontSize: 11.5, color: "var(--text-muted)", lineHeight: 1.4 }}>
                                {t("kuku.winFirewallDesc")}
                              </div>
                            </div>
                            <Button
                              type="button"
                              variant="outline" size="sm"
                              disabled={Boolean(desktopPermissions.firewall_ready)}
                              style={{
                                flexShrink: 0,
                                borderColor: desktopPermissions.firewall_ready
                                  ? "var(--online-border)"
                                  : undefined,
                                color: desktopPermissions.firewall_ready
                                  ? "var(--online-text)"
                                  : undefined,
                                cursor: desktopPermissions.firewall_ready ? "default" : "pointer",
                              }}
                              onClick={() => {
                                if (!desktopPermissions.firewall_ready) {
                                  onRequestWindowsFirewall?.();
                                }
                              }}
                            >
                              {desktopPermissions.firewall_ready
                                ? t("kuku.winFirewallReady")
                                : t("kuku.winFirewallBtn")}
                            </Button>
                          </div>

                          <div
                            style={{
                              borderTop: "1px solid var(--border-subtle)",
                              paddingTop: 8,
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 10,
                            }}
                          >
                            <div style={{ minWidth: 0 }}>
                              <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                {t("kuku.winAdminTitle")}
                              </div>
                              <div style={{ fontSize: 11.5, color: "var(--text-muted)", lineHeight: 1.4 }}>
                                {!desktopPermissions.is_elevated && desktopPermissions.service_bridge_ready
                                  ? t("kuku.winAdminServiceElevateDesc")
                                  : t("kuku.winAdminDesc")}
                              </div>
                            </div>
                            <Button
                              type="button"
                              variant={
                                desktopPermissions.is_elevated || desktopPermissions.service_bridge_ready
                                  ? "outline"
                                  : "default"
                              }
                              size="sm"
                              disabled={Boolean(desktopPermissions.is_elevated)}
                              style={{
                                flexShrink: 0,
                                borderColor: desktopPermissions.is_elevated
                                  ? "var(--online-border)"
                                  : undefined,
                                color: desktopPermissions.is_elevated
                                  ? "var(--online-text)"
                                  : undefined,
                                cursor: desktopPermissions.is_elevated
                                  ? "default"
                                  : "pointer",
                              }}
                              onClick={() => {
                                if (!desktopPermissions.is_elevated) {
                                  onRequestWindowsAdmin?.();
                                }
                              }}
                            >
                              {desktopPermissions.is_elevated
                                ? t("kuku.winAdminReady")
                                : desktopPermissions.service_bridge_ready
                                  ? t("kuku.winAdminServiceReadyElevate")
                                  : t("kuku.winAdminBtn")}
                            </Button>
                          </div>

                          {renderWindowsServiceBridgeRow(true)}
                        </div>
                      )}

                      {!isDesktopPerms && !isIosMobile && !inputGranted && (
                        <div
                          style={{
                            padding: "8px 10px",
                            borderRadius: 9,
                            background: "rgba(245, 158, 11, 0.11)",
                            border: "1px solid rgba(245, 158, 11, 0.35)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 6,
                          }}
                        >
                          <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                            {t("kuku.restrictedSettingsHint")}
                          </div>
                          <Button type="button" variant="outline" size="sm" onClick={onOpenRestrictedSettings}>
                            {t("kuku.restrictedSettingsBtn")}
                          </Button>
                        </div>
                      )}

                      {!isDesktopPerms && Boolean(agentHostStatus.harmony_os_compat) && (
                        <div
                          style={{
                            padding: "8px 10px",
                            borderRadius: 9,
                            background: "rgba(14, 165, 233, 0.10)",
                            border: "1px solid rgba(14, 165, 233, 0.35)",
                            display: "flex",
                            flexDirection: "column",
                            gap: 6,
                          }}
                        >
                          <div style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.45 }}>
                            {t("kuku.harmonyCompatGuideHint", {
                              ver: agentHostStatus.harmony_os_version ?? "4.x",
                            })}
                          </div>
                          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
                            {onOpenHarmonyPureMode && (
                              <Button type="button" variant="outline" size="sm" onClick={onOpenHarmonyPureMode}>
                                {t("kuku.harmonyPureModeBtn")}
                              </Button>
                            )}
                            {onOpenMobileAutostartWizard && (
                              <Button
                                type="button"
                                variant="outline" size="sm"
                                onClick={onOpenMobileAutostartWizard}
                              >
                                {t("kuku.harmonyStartupGuardBtn")}
                              </Button>
                            )}
                          </div>
                        </div>
                      )}
                    </Card>

                    {/* Controller-side privacy defaults applied to remote hosts this client controls */}
                    {renderSecurityPrivacyDefaultsCard()}

                    {/* Direct LAN & P2P Encryption Tiers (always visible in Security too) */}
                    {renderDirectEncryptionCard("sec-sec-encryption")}

                    <Card
                      id="sec-sec-auth-policy"
                      data-settings-anchor="sec-sec-auth-policy"
                      data-flash={flashingAnchor === "sec-sec-auth-policy" ? "true" : undefined}
                      className="overflow-visible p-5 shadow-none"
                      style={{ display: "flex", flexDirection: "column", gap: 12 }}
                    >
                      <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                        {t("desk.secAuthPolicy")}
                      </div>

                      {/* Unified Coexisting Auth Policy Banner + Independent Dynamic Code & Custom Password Cards */}
                      {agentHostStatus.mobile_self_account_only && account?.signed_in ? (
                        <Alert
                          style={{
                            background: "rgba(245, 158, 11, 0.10)",
                            borderColor: "rgba(245, 158, 11, 0.36)",
                          }}
                        >
                          <ShieldCheck className="size-4" />
                          <AlertTitle style={{ fontSize: 12.5, fontWeight: 700 }}>
                            {t("agentShield.mobileSelfAccountOnlySettingsTitle")}
                          </AlertTitle>
                          <AlertDescription style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                            {t("agentShield.mobileSelfAccountOnlySettingsDesc")}
                          </AlertDescription>
                        </Alert>
                      ) : (
                        <>
                      {agentHostStatus.mobile_self_account_only && !account?.signed_in && (
                        <Alert
                          style={{
                            background: "rgba(245, 158, 11, 0.10)",
                            borderColor: "rgba(245, 158, 11, 0.36)",
                          }}
                        >
                          <ShieldCheck className="size-4" />
                          <AlertTitle style={{ fontSize: 12.5, fontWeight: 700 }}>
                            {t("agentShield.mobileUnsignedLanSettingsTitle")}
                          </AlertTitle>
                          <AlertDescription style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                            {t("agentShield.mobileUnsignedLanSettingsDesc")}
                          </AlertDescription>
                        </Alert>
                      )}
                      <div
                        style={{
                          padding: "9px 11px",
                          borderRadius: 9,
                          background: "rgba(16, 185, 129, 0.11)",
                          border: "1px solid rgba(16, 185, 129, 0.36)",
                          fontSize: 11.5,
                          color: "var(--online-text)",
                          lineHeight: 1.5,
                          display: "flex",
                          flexDirection: "column",
                          gap: 3,
                        }}
                      >
                        <div style={{ fontWeight: 700 }}>
                          {t("kuku.secUnifiedPolicyBadgeTitle")}
                        </div>
                        <div style={{ color: "var(--text-secondary)", fontSize: 11 }}>
                          {t("kuku.secUnifiedPolicyBadgeDesc")}
                        </div>
                      </div>

                      {/* Card 1: 5-Minute Auto-Refreshing Dynamic Security Code */}
                      <div
                        style={{
                          borderTop: "1px solid var(--border-subtle)",
                          paddingTop: 10,
                          display: "flex",
                          flexDirection: "column",
                          gap: 8,
                        }}
                      >
                        <label
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 10,
                            cursor: "pointer",
                          }}
                        >
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                              {t("kuku.secDynCardTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                              {t("kuku.secDynCardDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={Boolean(agentHostStatus.dynamic_token_enabled)}
                            onCheckedChange={(checked) =>
                              onUpdateSecurityOptions({
                                dynamicTokenEnabled: checked,
                                manualApprovalEnabled: Boolean(
                                  agentHostStatus.manual_approval_enabled
                                ),
                                requireVerifyForSameAccount: Boolean(
                                  agentHostStatus.require_verify_for_same_account
                                ),
                              })
                            }
                          />
                        </label>

                        {agentHostStatus.dynamic_token_enabled && (
                          <div
                            style={{
                              padding: "10px 12px",
                              borderRadius: 9,
                              background: "var(--bg-elevated)",
                              border: "1px solid var(--accent-border)",
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 8,
                              flexWrap: "wrap",
                            }}
                          >
                            <div style={{ display: "flex", flexDirection: "column", gap: 3 }}>
                              <span
                                style={{
                                  fontSize: 16,
                                  fontWeight: 700,
                                  letterSpacing: "0.08em",
                                  fontFamily: "ui-monospace, SFMono-Regular, monospace",
                                  color: "var(--accent-text)",
                                }}
                              >
                                {agentHostStatus.dynamic_token
                                  ? formatDynamicTokenDisplay(agentHostStatus.dynamic_token)
                                  : "— — — —"}
                              </span>
                              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                {t("kuku.secDynamicTokenTtl", { time: tokenCountdown })}
                              </span>
                            </div>
                            <div style={{ display: "flex", gap: 6 }}>
                              {agentHostStatus.dynamic_token && (
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 11.5 }}
                                  onClick={() => onCopyDynamicToken(agentHostStatus.dynamic_token!)}
                                >
                                  {t("kuku.secDynamicTokenCopy")}
                                </Button>
                              )}
                              <Button
                                type="button"
                                variant="outline" size="sm"
                                style={{ height: 28, minHeight: 28, padding: "0 10px", fontSize: 11.5 }}
                                onClick={onRotateDynamicToken}
                              >
                                {t("kuku.secDynamicTokenRotate")}
                              </Button>
                            </div>
                          </div>
                        )}
                      </div>

                      {/* Card 2: Independent Custom Connection Password */}
                      {(() => {
                        const hasCustomPwd = Boolean(
                          agentHostStatus.has_custom_password ?? agentHostStatus.has_static_pin
                        );
                        return (
                          <div
                            style={{
                              borderTop: "1px solid var(--border-subtle)",
                              paddingTop: 10,
                              display: "flex",
                              flexDirection: "column",
                              gap: 8,
                            }}
                          >
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                flexWrap: "wrap",
                              }}
                            >
                              <div>
                                <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                                  {t("kuku.secCustomPwdCardTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                                  {t("kuku.secCustomPwdCardDesc")}
                                </div>
                              </div>
                              <span
                                className={`kr-badge ${hasCustomPwd ? "online" : ""}`}
                                style={{ fontSize: 10.5 }}
                              >
                                {hasCustomPwd
                                  ? t("kuku.secCustomPwdBadgeSet")
                                  : t("kuku.secCustomPwdBadgeUnset")}
                              </span>
                            </div>

                            <div
                              style={{
                                padding: "10px 12px",
                                borderRadius: 9,
                                background: "var(--bg-elevated)",
                                border: `1px solid ${
                                  hasCustomPwd ? "var(--online-border)" : "var(--border-subtle)"
                                }`,
                                display: "flex",
                                gap: 6,
                                alignItems: "center",
                                flexWrap: "wrap",
                              }}
                            >
                              <Input
                                type="password"
                                style={{ flex: "1 1 180px", minWidth: 0 }}
                                value={agentPinDraft}
                                onChange={(e) => setAgentPinDraft(e.target.value)}
                                placeholder={
                                  hasCustomPwd
                                    ? t("agentShield.pinSetPlaceholderActive")
                                    : t("agentShield.pinSectionLabel")
                                }
                              />
                              <Button
                                type="button"
                                size="sm"
                                disabled={agentPinDraft.trim().length < 4}
                                onClick={() => {
                                  onSaveAgentPin(agentPinDraft.trim());
                                }}
                              >
                                {hasCustomPwd
                                  ? t("kuku.secModifyCustomPwdBtn")
                                  : t("kuku.secSetCustomPwdBtn")}
                              </Button>
                              {hasCustomPwd && (
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  onClick={() => {
                                    onSaveAgentPin("");
                                  }}
                                >
                                  {t("agentShield.pinClearBtn")}
                                </Button>
                              )}
                            </div>
                          </div>
                        );
                      })()}

                      {/* Card 3: Manual Pop-up Approval Switch */}
                      <div
                        style={{
                          borderTop: "1px solid var(--border-subtle)",
                          paddingTop: 10,
                          display: "flex",
                          flexDirection: "column",
                          gap: 8,
                        }}
                      >
                        <label
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 10,
                            cursor: "pointer",
                          }}
                        >
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                              {t("kuku.secManualApprovalTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                              {t("kuku.secManualApprovalDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={Boolean(agentHostStatus.manual_approval_enabled)}
                            onCheckedChange={(checked) =>
                              onUpdateSecurityOptions({
                                manualApprovalEnabled: checked,
                              })
                            }
                          />
                        </label>
                      </div>

                      {!isWebControllerRuntime() && agentHostStatus && (
                        <div
                          id="sec-sec-host-totp"
                          data-settings-anchor="sec-sec-host-totp"
                          data-flash={flashingAnchor === "sec-sec-host-totp" ? "true" : undefined}
                        >
                        <HostConnectionTotpPanel
                          status={hostTotpStatus}
                          hasStaticPin={Boolean(
                            agentHostStatus.has_custom_password ?? agentHostStatus.has_static_pin
                          )}
                          loading={hostTotpLoading}
                          onRefresh={async () => {
                            await refreshHostTotpStatus();
                            onRefreshAgentStatus();
                          }}
                          onSetup={(currentPassword) => remoteApi.setupHostTotp(currentPassword)}
                          onConfirm={(code, mode) => remoteApi.confirmHostTotp(code, mode)}
                          onDisable={(opts) => remoteApi.disableHostTotp(opts)}
                          onRegenerateRecovery={(code) =>
                            remoteApi.regenerateHostTotpRecovery(code)
                          }
                          onUpdatePolicy={(opts) => remoteApi.setHostTotpPolicy(opts)}
                          onCopySecret={async (secret) => {
                            const ok = await copyTextSafe(secret);
                            if (!ok) {
                              throw new Error("clipboard_copy_failed");
                            }
                          }}
                        />
                        </div>
                      )}

                      {!agentHostStatus.dynamic_token_enabled &&
                        !agentHostStatus.has_custom_password &&
                        !agentHostStatus.manual_approval_enabled &&
                        !hostTotpStatus?.enabled &&
                        !agentHostStatus.host_totp_enabled && (
                          <Alert
                            style={{
                              background: "rgba(16, 185, 129, 0.10)",
                              borderColor: "rgba(16, 185, 129, 0.36)",
                              color: "var(--online-text)",
                            }}
                          >
                            <ShieldCheck className="size-4" />
                            <AlertTitle style={{ fontSize: 12.5, fontWeight: 700 }}>
                              {t("kuku.secStrictIsolationTitle")}
                            </AlertTitle>
                            <AlertDescription style={{ fontSize: 11.5, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                              {t("kuku.secStrictIsolationDesc")}
                            </AlertDescription>
                          </Alert>
                        )}
                        </>
                      )}

                      {/* Card 4: Agent-Only Mode (Lock Outbound Control) */}
                      {(() => {
                        const agentOnlyEnabled = Boolean(agentHostStatus.agent_only_mode_enabled);
                        const hasCustomPwd = Boolean(agentHostStatus.has_custom_password);
                        const submitAgentOnlyUnlock = () => {
                          if (!onSetAgentOnlyMode || agentOnlyBusy || !agentOnlyUnlockPin.trim()) {
                            return;
                          }
                          setAgentOnlyBusy(true);
                          setAgentOnlyUnlockError(null);
                          void Promise.resolve(onSetAgentOnlyMode(false, agentOnlyUnlockPin.trim()))
                            .then(() => {
                              setAgentOnlyUnlockOpen(false);
                              setAgentOnlyUnlockPin("");
                              setAgentOnlyUnlockError(null);
                            })
                            .catch((e) => {
                              setAgentOnlyUnlockError(localizeRemoteError(e, t));
                            })
                            .finally(() => setAgentOnlyBusy(false));
                        };
                        return (
                          <div
                            id="sec-sec-agent-only"
                            data-settings-anchor="sec-sec-agent-only"
                            data-flash={flashingAnchor === "sec-sec-agent-only" ? "true" : undefined}
                            style={{
                              borderTop: "1px solid var(--border-subtle)",
                              paddingTop: 10,
                              display: "flex",
                              flexDirection: "column",
                              gap: 8,
                            }}
                          >
                            <label
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 10,
                                cursor: agentOnlyBusy ? "default" : "pointer",
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 700, color: "var(--text-strong)" }}>
                                  {t("kuku.secAgentOnlyTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                                  {t("kuku.secAgentOnlyDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={agentOnlyEnabled}
                                disabled={agentOnlyBusy || !onSetAgentOnlyMode}
                                onCheckedChange={(checked) => {
                                  if (!onSetAgentOnlyMode || agentOnlyBusy) return;
                                  if (checked) {
                                    setAgentOnlyUnlockOpen(false);
                                    setAgentOnlyUnlockPin("");
                                    setAgentOnlyUnlockError(null);
                                    setAgentOnlyBusy(true);
                                    void Promise.resolve(onSetAgentOnlyMode(true))
                                      .catch((e) => onShowToast?.(localizeRemoteError(e, t)))
                                      .finally(() => setAgentOnlyBusy(false));
                                  } else if (!hasCustomPwd) {
                                    setAgentOnlyBusy(true);
                                    void Promise.resolve(onSetAgentOnlyMode(false))
                                      .catch((e) => onShowToast?.(localizeRemoteError(e, t)))
                                      .finally(() => setAgentOnlyBusy(false));
                                  } else {
                                    setAgentOnlyUnlockError(null);
                                    setAgentOnlyUnlockPin("");
                                    setAgentOnlyUnlockOpen(true);
                                  }
                                }}
                              />
                            </label>

                            {agentOnlyEnabled && !hasCustomPwd && (
                              <div
                                style={{
                                  padding: "7px 10px",
                                  borderRadius: 8,
                                  background: "rgba(245, 158, 11, 0.11)",
                                  border: "1px solid rgba(245, 158, 11, 0.35)",
                                  fontSize: 11,
                                  color: "var(--text-secondary)",
                                  lineHeight: 1.45,
                                }}
                              >
                                {t("kuku.secAgentOnlyNoPwdTip")}
                              </div>
                            )}

                            {agentOnlyEnabled && hasCustomPwd && agentOnlyUnlockOpen && (
                              <div
                                style={{
                                  padding: "10px 12px",
                                  borderRadius: 9,
                                  background: "var(--bg-elevated)",
                                  border: "1px solid var(--border-strong)",
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 8,
                                }}
                              >
                                <div style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-strong)" }}>
                                  {t("kuku.secAgentOnlyUnlockLabel")}
                                </div>
                                <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
                                  <Input
                                    type="password"
                                    autoFocus
                                    style={{ flex: "1 1 180px", minWidth: 0 }}
                                    value={agentOnlyUnlockPin}
                                    onChange={(e) => {
                                      setAgentOnlyUnlockPin(e.target.value);
                                      if (agentOnlyUnlockError) setAgentOnlyUnlockError(null);
                                    }}
                                    placeholder={t("kuku.secAgentOnlyUnlockPlaceholder")}
                                    onKeyDown={(e) => {
                                      if (e.key === "Enter") {
                                        e.preventDefault();
                                        submitAgentOnlyUnlock();
                                      }
                                    }}
                                  />
                                  <Button
                                    type="button"
                                    size="sm"
                                    disabled={agentOnlyBusy || !agentOnlyUnlockPin.trim()}
                                    onClick={submitAgentOnlyUnlock}
                                  >
                                    {t("kuku.secAgentOnlyUnlockConfirmBtn")}
                                  </Button>
                                  <Button
                                    type="button"
                                    variant="outline"
                                    size="sm"
                                    disabled={agentOnlyBusy}
                                    onClick={() => {
                                      setAgentOnlyUnlockOpen(false);
                                      setAgentOnlyUnlockPin("");
                                      setAgentOnlyUnlockError(null);
                                    }}
                                  >
                                    {t("kuku.secAgentOnlyUnlockCancelBtn")}
                                  </Button>
                                </div>
                                {agentOnlyUnlockError && (
                                  <div style={{ fontSize: 11.5, color: "var(--destructive, #ef4444)", lineHeight: 1.4 }}>
                                    {agentOnlyUnlockError}
                                  </div>
                                )}
                              </div>
                            )}
                          </div>
                        );
                      })()}

                      <div
                        id="sec-sec-trusted-audit"
                        data-settings-anchor="sec-sec-trusted-audit"
                        data-flash={flashingAnchor === "sec-sec-trusted-audit" ? "true" : undefined}
                        style={{
                          borderTop: "1px solid var(--border-subtle)",
                          paddingTop: 9,
                          display: "flex",
                          flexDirection: "column",
                          gap: 8,
                        }}
                      >
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            flexWrap: "wrap",
                          }}
                        >
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("zeroTrust.trustedTitle", { count: trustedControllers.length })}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {t("zeroTrust.trustedDesc")}
                            </div>
                          </div>
                          {trustedControllers.length > 0 && (
                            <Button
                              type="button"
                              variant="outline" size="sm"
                              style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11 }}
                              onClick={() => {
                                void remoteApi
                                  .clearTrustedControllers()
                                  .then(() => {
                                    setTrustedControllers([]);
                                    props.onRefreshAgentStatus?.();
                                  })
                                  .catch(() => {});
                              }}
                            >
                              {t("zeroTrust.clearAllBtn")}
                            </Button>
                          )}
                        </div>

                        {trustedControllers.length === 0 ? (
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {t("zeroTrust.trustedEmpty")}
                          </div>
                        ) : (
                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            {trustedControllers.map((tc) => (
                              <div
                                key={tc.pubkey_hex}
                                style={{
                                  padding: "7px 9px",
                                  borderRadius: 8,
                                  background: "var(--bg-elevated)",
                                  border: "1px solid var(--border-subtle)",
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 8,
                                }}
                              >
                                <div style={{ minWidth: 0 }}>
                                  <div
                                    style={{
                                      fontSize: 12,
                                      fontWeight: 600,
                                      overflow: "hidden",
                                      textOverflow: "ellipsis",
                                      whiteSpace: "nowrap",
                                    }}
                                  >
                                    {tc.display_name} · {tc.platform.toUpperCase()}
                                  </div>
                                  <div
                                    style={{
                                      fontSize: 10.5,
                                      color: "var(--text-muted)",
                                      fontFamily: "ui-monospace, SFMono-Regular, monospace",
                                    }}
                                  >
                                    {t("zeroTrust.fingerprintLabel", { fp: tc.pubkey_fingerprint })}
                                  </div>
                                </div>
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11 }}
                                  onClick={() => {
                                    void remoteApi
                                      .revokeTrustedController(tc.pubkey_hex)
                                      .then((next) => {
                                        setTrustedControllers(next);
                                        props.onRefreshAgentStatus?.();
                                      })
                                      .catch(() => {});
                                  }}
                                >
                                  {t("zeroTrust.revokeBtn")}
                                </Button>
                              </div>
                            ))}
                          </div>
                        )}

                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 8,
                            marginTop: 2,
                          }}
                        >
                          <span style={{ fontSize: 12, fontWeight: 600 }}>
                            {t("zeroTrust.auditTitle")}
                          </span>
                          <div style={{ display: "flex", gap: 6 }}>
                            {secAuditExpanded && (
                              <Button
                                type="button"
                                variant="outline" size="sm"
                                style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                                onClick={refreshSecurityAuditLogs}
                              >
                                {t("zeroTrust.auditRefreshBtn")}
                              </Button>
                            )}
                            <Button
                              type="button"
                              variant="outline" size="sm"
                              style={{ height: 25, minHeight: 25, padding: "0 8px", fontSize: 11 }}
                              onClick={() => {
                                const next = !secAuditExpanded;
                                setSecAuditExpanded(next);
                                if (next) {
                                  refreshSecurityAuditLogs();
                                }
                              }}
                            >
                              {t(secAuditExpanded ? "zeroTrust.auditHideBtn" : "zeroTrust.auditShowBtn")}
                            </Button>
                          </div>
                        </div>

                        {secAuditExpanded && (
                          <div
                            style={{
                              maxHeight: 160,
                              overflowY: "auto",
                              padding: "6px 8px",
                              borderRadius: 8,
                              background: "var(--bg-elevated)",
                              border: "1px solid var(--border-subtle)",
                              display: "flex",
                              flexDirection: "column",
                              gap: 4,
                              fontSize: 10.5,
                              fontFamily: "ui-monospace, SFMono-Regular, monospace",
                            }}
                          >
                            {secAuditEntries.length === 0 ? (
                              <span style={{ color: "var(--text-muted)" }}>
                                {t("zeroTrust.auditEmpty")}
                              </span>
                            ) : (
                              secAuditEntries.slice(0, 40).map((ev, idx) => (
                                <div
                                  key={`${ev.ts_ms}-${idx}`}
                                  style={{
                                    color: "var(--text-secondary)",
                                    wordBreak: "break-all",
                                  }}
                                >
                                  [{new Date(ev.ts_ms).toLocaleTimeString()}] {ev.event}
                                  {ev.client_name ? ` · ${ev.client_name}` : ""}
                                  {ev.controller_fingerprint ? ` (${ev.controller_fingerprint})` : ""}
                                  {ev.detail ? ` · ${ev.detail}` : ""}
                                </div>
                              ))
                            )}
                          </div>
                        )}
                      </div>
                    </Card>

                      {(props.onUpdateTerminalAndMcpOptions ||
                        (!isNativeMobilePlatform &&
                          props.onUpdatePortMappingOptions)) && (
                        <Card
                          id="sec-sec-terminal-mcp"
                          data-settings-anchor="sec-sec-terminal-mcp"
                          data-flash={flashingAnchor === "sec-sec-terminal-mcp" ? "true" : undefined}
                          className="overflow-visible p-5 shadow-none"
                          style={{ display: "flex", flexDirection: "column", gap: 12 }}
                        >
                          <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                            {t(isNativeMobilePlatform ? "mcpHost.allowMcpTitle" : "mcpHost.sectionTitle")}
                          </div>

                          {props.onUpdateTerminalAndMcpOptions && (
                          <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>

                          <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                            {!isNativeMobilePlatform && (
                              <>
                                <label style={desktopToggleTileStyle}>
                                  <div style={{ minWidth: 0 }}>
                                    <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                      {t("mcpHost.allowRemoteTerminalTitle")}
                                    </div>
                                    <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                      {t("mcpHost.allowRemoteTerminalDesc")}
                                    </div>
                                  </div>
                                  <Switch
                                    checked={agentHostStatus.allow_remote_terminal !== false}
                                    onCheckedChange={(checked) =>
                                      props.onUpdateTerminalAndMcpOptions?.({
                                        allowRemoteTerminal: checked,
                                      })
                                    }
                                  />
                                </label>

                                <label style={desktopToggleTileStyle}>
                                  <div style={{ minWidth: 0 }}>
                                    <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                      {t("bento.allowGuestPowerTitle")}
                                    </div>
                                    <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                      {t("bento.allowGuestPowerDesc")}
                                    </div>
                                  </div>
                                  <Switch
                                    checked={Boolean(agentHostStatus.allow_guest_power_control)}
                                    onCheckedChange={(checked) =>
                                      props.onUpdateTerminalAndMcpOptions?.({
                                        allowGuestPowerControl: checked,
                                      })
                                    }
                                  />
                                </label>
                              </>
                            )}

                            <label style={desktopToggleTileStyle}>
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("mcpHost.allowMcpTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("mcpHost.allowMcpDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={Boolean(agentHostStatus.mcp_allowed)}
                                onCheckedChange={(checked) =>
                                  props.onUpdateTerminalAndMcpOptions?.({
                                    mcpAllowed: checked,
                                  })
                                }
                              />
                            </label>

                            {!isNativeMobilePlatform && (
                              <label style={desktopToggleTileStyle}>
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("micUplink.allowHostTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("micUplink.allowHostDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={Boolean(agentHostStatus.allow_mic_uplink)}
                                  onCheckedChange={(checked) => {
                                    void remoteApi
                                      .setHostAllowMicUplink(checked)
                                      .then(() => onRefreshAgentStatus())
                                      .catch((err) => onShowToast?.(localizeRemoteError(err, t)));
                                  }}
                                />
                              </label>
                            )}
                          </div>

                          {agentHostStatus.mcp_allowed && !agentHostStatus.listening && (
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 10,
                                flexWrap: "wrap",
                                padding: "8px 10px",
                                borderRadius: 8,
                                background: "rgba(245, 158, 11, 0.1)",
                                border: "1px solid rgba(245, 158, 11, 0.35)",
                              }}
                            >
                              <div
                                style={{
                                  flex: "1 1 200px",
                                  minWidth: 0,
                                  fontSize: 11.5,
                                  color: "var(--status-warning, #f59e0b)",
                                  lineHeight: 1.45,
                                }}
                              >
                                {t("mcpHost.hostPausedHint")}
                              </div>
                              {isNativeMobilePlatform && !isIosMobile && !inputGranted ? (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="outline"
                                  onClick={onOpenA11yWizard}
                                >
                                  {t("agentShield.a11yPermBtn")}
                                </Button>
                              ) : (
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="outline"
                                  onClick={onResumeAgentHost}
                                >
                                  {t("agentShield.resumeHostBtn")}
                                </Button>
                              )}
                            </div>
                          )}

                          {agentHostStatus.mcp_allowed && (
                            <div
                              style={{
                                display: "grid",
                                gridTemplateColumns:
                                  "repeat(auto-fit, minmax(min(100%, 210px), 1fr))",
                                gap: 8,
                                padding: "8px 10px",
                                borderRadius: 8,
                                background: "var(--bg-elevated)",
                                border: "1px solid var(--border-subtle)",
                                fontSize: 11.5,
                              }}
                            >
                              {!isNativeMobilePlatform && (
                                <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                                  <Switch
                                    checked={agentHostStatus.mcp_allow_terminal_exec !== false}
                                    onCheckedChange={(checked) =>
                                      props.onUpdateTerminalAndMcpOptions?.({
                                        mcpAllowTerminalExec: checked,
                                      })
                                    }
                                  />
                                  <span>{t("mcpHost.scopeTerminal")}</span>
                                </label>
                              )}
                              <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                                <Switch
                                  checked={agentHostStatus.mcp_allow_file_read !== false}
                                  onCheckedChange={(checked) =>
                                    props.onUpdateTerminalAndMcpOptions?.({
                                      mcpAllowFileRead: checked,
                                    })
                                  }
                                />
                                <span>{t("mcpHost.scopeFileRead")}</span>
                              </label>
                              <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                                <Switch
                                  checked={Boolean(agentHostStatus.mcp_allow_file_write)}
                                  onCheckedChange={(checked) =>
                                    props.onUpdateTerminalAndMcpOptions?.({
                                      mcpAllowFileWrite: checked,
                                    })
                                  }
                                />
                                <span>{t("mcpHost.scopeFileWrite")}</span>
                              </label>
                              <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                                <Switch
                                  checked={Boolean(agentHostStatus.mcp_allow_screen_capture)}
                                  onCheckedChange={(checked) =>
                                    props.onUpdateTerminalAndMcpOptions?.({
                                      mcpAllowScreenCapture: checked,
                                    })
                                  }
                                />
                                <span>{t("mcpHost.scopeScreenObserve")}</span>
                              </label>
                              <label style={{ display: "flex", alignItems: "center", gap: 6, cursor: "pointer" }}>
                                <Switch
                                  checked={Boolean(agentHostStatus.mcp_allow_gui_input)}
                                  onCheckedChange={(checked) =>
                                    props.onUpdateTerminalAndMcpOptions?.({
                                      mcpAllowGuiInput: checked,
                                    })
                                  }
                                />
                                <span>{t("mcpHost.scopeGuiInput")}</span>
                              </label>
                            </div>
                          )}
                          {renderFilesystemScopePicker()}
                          </div>
                          )}

                      {!isNativeMobilePlatform && props.onUpdatePortMappingOptions && (
                        <div
                          style={{
                            borderTop: "1px solid var(--border-subtle)",
                            paddingTop: 9,
                            display: "flex",
                            flexDirection: "column",
                            gap: 8,
                          }}
                        >
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 8,
                              flexWrap: "wrap",
                            }}
                          >
                            <div
                              style={{
                                fontSize: 12,
                                fontWeight: 700,
                                color: "var(--text-secondary)",
                              }}
                            >
                              {t("portMapping.policyTitle")}
                            </div>
                            <span
                              style={{
                                fontSize: 10.5,
                                fontWeight: 600,
                                padding: "2px 8px",
                                borderRadius: 999,
                                background: "rgba(245, 158, 11, 0.14)",
                                border: "1px solid rgba(245, 158, 11, 0.35)",
                                color: "#f59e0b",
                              }}
                            >
                              {t("portMapping.policyGuestLocked")}
                            </span>
                          </div>

                          <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                            <label style={desktopToggleTileStyle}>
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("portMapping.policyAllowLabel")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("portMapping.policyAllowDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={agentHostStatus.allow_port_mapping !== false}
                                onCheckedChange={(checked) =>
                                  void props.onUpdatePortMappingOptions?.({
                                    allowPortMapping: checked,
                                  })
                                }
                              />
                            </label>

                            <div
                              style={{
                                ...desktopToggleTileStyle,
                                cursor: "default",
                                flexDirection: "column",
                                alignItems: "stretch",
                                gap: 6,
                                opacity: agentHostStatus.allow_port_mapping === false ? 0.55 : 1,
                              }}
                            >
                              <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                {t("portMapping.policyScopeLabel")}
                              </div>
                              <div
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  gap: 6,
                                  flexWrap: "wrap",
                                }}
                              >
                                {(["routable", "loopback_only"] as const).map((scope) => {
                                  const currentScope =
                                    agentHostStatus.port_mapping_scope === "loopback_only"
                                      ? "loopback_only"
                                      : "routable";
                                  const active = currentScope === scope;
                                  const disabled = agentHostStatus.allow_port_mapping === false;
                                  return (
                                    <Button
                                      key={scope}
                                      type="button"
                                      aria-pressed={active} variant={active ? "default" : "outline"} size="sm"
                                      disabled={disabled}
                                      style={{ height: 28, fontSize: 11.5, padding: "0 10px" }}
                                      onClick={() => {
                                        if (!disabled && currentScope !== scope) {
                                          void props.onUpdatePortMappingOptions?.({
                                            portMappingScope: scope,
                                          });
                                        }
                                      }}
                                    >
                                      {scope === "routable"
                                        ? t("portMapping.policyScopeRoutable")
                                        : t("portMapping.policyScopeLoopback")}
                                    </Button>
                                  );
                                })}
                              </div>
                            </div>
                          </div>
                        </div>
                      )}
                        </Card>
                      )}

                      <Card
                        id="sec-sec-guard-lan"
                        data-settings-anchor="sec-sec-guard-lan"
                        data-flash={flashingAnchor === "sec-sec-guard-lan" ? "true" : undefined}
                        className="overflow-visible p-5 shadow-none"
                        style={{ display: "flex", flexDirection: "column", gap: 12 }}
                      >
                        <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                          {t("desk.secSecGuardLan")}
                        </div>

                        {(agentHostStatus.active_controllers?.length ?? 0) > 0 &&
                          onDisconnectActiveAgent && (
                            <div
                              style={{
                                padding: "8px 10px",
                                borderRadius: 9,
                                background: "rgba(16, 185, 129, 0.12)",
                                border: "1px solid rgba(16, 185, 129, 0.42)",
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                              }}
                            >
                              <span style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap", fontSize: 11.5, color: "var(--online-text)", fontWeight: 600 }}>
                                <span>
                                  {t("kuku.guardTitleMulti", {
                                    count: agentHostStatus.active_controllers!.length,
                                    name: agentHostStatus.active_controllers![0].client_name,
                                  })}
                                </span>
                                {(() => {
                                  const chip = resolveIncomingControllerTransport(
                                    t,
                                    agentHostStatus.active_controllers![0]
                                  );
                                  return (
                                    <span className={`kr-pro-transport-chip ${chip.tone}`}>
                                      {chip.label}
                                    </span>
                                  );
                                })()}
                              </span>
                              <Button
                                type="button"
                                variant="outline" size="sm" className="text-destructive hover:text-destructive"
                                style={{ height: 26, minHeight: 26, padding: "0 9px", fontSize: 11 }}
                                onClick={onDisconnectActiveAgent}
                              >
                                {t("kuku.guardDisconnectBtn")}
                              </Button>
                            </div>
                          )}

                        {!isNativeMobilePlatform ? (
                          <>
                            <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                              <label style={desktopToggleTileStyle}>
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("kuku.lanOnlyModeTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("kuku.lanOnlyModeDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={Boolean(agentHostStatus.lan_only_mode)}
                                  onCheckedChange={(checked) => {
                                    const next = checked;
                                    if (onUpdateHostPreferences) {
                                      onUpdateHostPreferences({ lanOnlyMode: next });
                                    } else {
                                      void remoteApi
                                        .setAgentHostPreferences({ lanOnlyMode: next })
                                        .then(() => onRefreshAgentStatus());
                                    }
                                  }}
                                />
                              </label>

                              <label
                                style={{
                                  ...desktopToggleTileStyle,
                                  marginLeft: 12,
                                  borderLeft: "2px solid var(--border-subtle)",
                                  paddingLeft: 12,
                                }}
                              >
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12, fontWeight: 600 }}>
                                    {t("kuku.lanAllowOverlayMeshTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("kuku.lanAllowOverlayMeshDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={agentHostStatus.lan_allow_overlay_mesh ?? true}
                                  onCheckedChange={(checked) => {
                                    const next = checked;
                                    if (onUpdateHostPreferences) {
                                      onUpdateHostPreferences({ lanAllowOverlayMesh: next });
                                    } else {
                                      void remoteApi
                                        .setAgentHostPreferences({ lanAllowOverlayMesh: next })
                                        .then(() => onRefreshAgentStatus());
                                    }
                                  }}
                                />
                              </label>

                              <div
                                style={{
                                  ...desktopToggleTileStyle,
                                  flexDirection: "column",
                                  alignItems: "stretch",
                                  cursor: "default",
                                  gap: 8,
                                }}
                              >
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("kuku.hostMinDirectEncTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("kuku.hostMinDirectEncDesc")}
                                  </div>
                                </div>
                                {renderHostMinDirectEncryptionButtons(true)}
                              </div>
                            </div>

                            <div
                              style={{
                                display: "flex",
                                flexDirection: "column",
                                gap: 6,
                                padding: "8px 10px",
                                borderRadius: 9,
                                background: "var(--bg-elevated)",
                                border: "1px solid var(--border-subtle)",
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("kuku.guardBannerModeTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                                  {t("kuku.guardBannerModeDesc")}
                                </div>
                              </div>
                              <KrSelect
                                className="kr-input"
                                ariaLabel={t("kuku.guardBannerModeTitle")}
                                style={{ height: 32, fontSize: 12.5 }}
                                value={agentHostStatus.guard_banner_mode || "lan_silent"}
                                onChange={(nextMode) => {
                                  if (onUpdateHostPreferences) {
                                    onUpdateHostPreferences({ guardBannerMode: nextMode });
                                  } else {
                                    void remoteApi
                                      .setAgentHostPreferences({ guardBannerMode: nextMode })
                                      .then(() => onRefreshAgentStatus());
                                  }
                                }}
                                options={[
                                  { value: "lan_silent", label: t("kuku.guardBannerModeLanSilent") },
                                  { value: "always_show", label: t("kuku.guardBannerModeAlwaysShow") },
                                  { value: "always_silent", label: t("kuku.guardBannerModeAlwaysSilent") },
                                ]}
                              />
                            </div>

                            <label style={desktopToggleTileStyle}>
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("kuku.guardHidePauseHostBtnTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("kuku.guardHidePauseHostBtnDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={hideGuardPauseHostBtn}
                                onCheckedChange={(checked) =>
                                  handleToggleHideGuardPauseHostBtn(checked)
                                }
                              />
                            </label>

                          </>
                        ) : (
                          <>
                            <label
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                cursor: "pointer",
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("kuku.rememberHostStateTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("kuku.rememberHostStateDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={agentHostStatus.remember_hosting_state ?? true}
                                onCheckedChange={(checked) =>
                                  onUpdateHostPreferences?.({
                                    rememberHostingState: checked,
                                  })
                                }
                              />
                            </label>

                            <label
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                cursor: "pointer",
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("kuku.lanOnlyModeTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("kuku.lanOnlyModeDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={Boolean(agentHostStatus.lan_only_mode)}
                                onCheckedChange={(checked) => {
                                  const next = checked;
                                  if (onUpdateHostPreferences) {
                                    onUpdateHostPreferences({ lanOnlyMode: next });
                                  } else {
                                    void remoteApi
                                      .setAgentHostPreferences({ lanOnlyMode: next })
                                      .then(() => onRefreshAgentStatus());
                                  }
                                }}
                              />
                            </label>

                            <label
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                cursor: "pointer",
                                paddingLeft: 12,
                                borderLeft: "2px solid var(--border-subtle)",
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12, fontWeight: 600 }}>
                                  {t("kuku.lanAllowOverlayMeshTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("kuku.lanAllowOverlayMeshDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={agentHostStatus.lan_allow_overlay_mesh ?? true}
                                onCheckedChange={(checked) => {
                                  const next = checked;
                                  if (onUpdateHostPreferences) {
                                    onUpdateHostPreferences({ lanAllowOverlayMesh: next });
                                  } else {
                                    void remoteApi
                                      .setAgentHostPreferences({ lanAllowOverlayMesh: next })
                                      .then(() => onRefreshAgentStatus());
                                  }
                                }}
                              />
                            </label>

                            <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("kuku.hostMinDirectEncTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("kuku.hostMinDirectEncDesc")}
                                </div>
                              </div>
                              {renderHostMinDirectEncryptionButtons(true)}
                            </div>

                            <label
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                                cursor: "pointer",
                              }}
                            >
                              <div style={{ minWidth: 0 }}>
                                <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                  {t("kuku.guardHidePauseHostBtnTitle")}
                                </div>
                                <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                  {t("kuku.guardHidePauseHostBtnDesc")}
                                </div>
                              </div>
                              <Switch
                                checked={hideGuardPauseHostBtn}
                                onCheckedChange={(checked) =>
                                  handleToggleHideGuardPauseHostBtn(checked)
                                }
                              />
                            </label>

                            {!isDesktopPerms && !isIosMobile && (
                              <div
                                style={{
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 6,
                                  padding: "8px 10px",
                                  borderRadius: 9,
                                  background: "var(--bg-elevated)",
                                  border: "1px solid var(--border-subtle)",
                                }}
                              >
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("kuku.mobileGuardOverlayModeTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                                    {t("kuku.mobileGuardOverlayModeDesc")}
                                  </div>
                                </div>
                                <KrSelect
                                  className="kr-input"
                                  ariaLabel={t("kuku.mobileGuardOverlayModeTitle")}
                                  style={{ height: 32, fontSize: 12.5 }}
                                  value={agentHostStatus.mobile_guard_overlay_mode || "expanded"}
                                  onChange={(nextMode) => {
                                    if (onUpdateHostPreferences) {
                                      onUpdateHostPreferences({ mobileGuardOverlayMode: nextMode });
                                    } else {
                                      void remoteApi
                                        .setAgentHostPreferences({ mobileGuardOverlayMode: nextMode })
                                        .then(() => onRefreshAgentStatus());
                                    }
                                  }}
                                  options={[
                                    {
                                      value: "expanded",
                                      label: t("kuku.mobileGuardOverlayModeExpanded"),
                                    },
                                    {
                                      value: "collapsed",
                                      label: t("kuku.mobileGuardOverlayModeCollapsed"),
                                    },
                                    {
                                      value: "keep_alive_mini",
                                      label: t("kuku.mobileGuardOverlayModeKeepAliveMini"),
                                    },
                                  ]}
                                />
                              </div>
                            )}

                            {!isDesktopPerms &&
                              !isIosMobile &&
                              onOpenMobileAutostartWizard && (
                                <Button
                                  type="button"
                                  variant="outline" size="sm"
                                  onClick={onOpenMobileAutostartWizard}
                                >
                                  {t("kuku.mobileAutostartBtn")}
                                </Button>
                              )}
                          </>
                        )}
                    </Card>
                    </>
                  );
                })()}
                </>

              {agentHostStatus?.supported && (
                <Card
                  id="sec-sec-file-scope"
                  data-settings-anchor="sec-sec-file-scope"
                  data-flash={flashingAnchor === "sec-sec-file-scope" ? "true" : undefined}
                  className="overflow-visible p-5 shadow-none"
                  style={{ display: "flex", flexDirection: "column", gap: 12 }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                    <div style={{ flex: "1 1 200px", minWidth: 0 }}>
                      <h3 className="text-sm font-semibold">{t("permCenter.fileScopeTitle")}</h3>
                      <p className="mt-1 text-xs text-muted-foreground" style={{ lineHeight: 1.5 }}>
                        {t("permCenter.fileScopeDesc")}
                      </p>
                    </div>
                  </div>
                  {renderFilesystemScopePicker()}
                  {props.onUpdateTerminalAndMcpOptions && (
                    <>
                      {!agentHostStatus.mcp_allowed && (
                        <div
                          style={{
                            display: "flex",
                            alignItems: "center",
                            justifyContent: "space-between",
                            gap: 10,
                            flexWrap: "wrap",
                            padding: "8px 10px",
                            borderRadius: 8,
                            background: "rgba(245, 158, 11, 0.1)",
                            border: "1px solid rgba(245, 158, 11, 0.35)",
                          }}
                        >
                          <div
                            style={{
                              flex: "1 1 200px",
                              minWidth: 0,
                              fontSize: 11.5,
                              color: "var(--status-warning, #f59e0b)",
                              lineHeight: 1.45,
                            }}
                          >
                            {t("permCenter.mcpDisabledHint")}
                          </div>
                          <Button
                            type="button"
                            size="sm"
                            variant="outline"
                            onClick={() => {
                              triggerHapticSafe("light");
                              props.onUpdateTerminalAndMcpOptions?.({
                                mcpAllowed: true,
                              });
                            }}
                          >
                            {t("permCenter.enableMcpBtn")}
                          </Button>
                        </div>
                      )}
                      <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                        <label style={desktopToggleTileStyle}>
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("mcpHost.scopeFileRead")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {t("permCenter.mcpFileReadDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={agentHostStatus.mcp_allow_file_read !== false}
                            disabled={!agentHostStatus.mcp_allowed}
                            onCheckedChange={(checked) => {
                              triggerHapticSafe("light");
                              props.onUpdateTerminalAndMcpOptions?.({
                                mcpAllowFileRead: checked,
                              });
                            }}
                          />
                        </label>

                        <label style={desktopToggleTileStyle}>
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("mcpHost.scopeFileWrite")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {t("permCenter.mcpFileWriteDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={Boolean(agentHostStatus.mcp_allow_file_write)}
                            disabled={!agentHostStatus.mcp_allowed}
                            onCheckedChange={(checked) => {
                              triggerHapticSafe("light");
                              props.onUpdateTerminalAndMcpOptions?.({
                                mcpAllowFileWrite: checked,
                              });
                            }}
                          />
                        </label>
                      </div>
                    </>
                  )}
                </Card>
              )}

              {!isWebControllerRuntime() && (
                <Card
                  id="sec-sec-remote-power"
                  data-settings-anchor="sec-sec-remote-power"
                  data-flash={flashingAnchor === "sec-sec-remote-power" ? "true" : undefined}
                  className="overflow-visible p-5 shadow-none"
                  style={{ display: "flex", flexDirection: "column", gap: 14 }}
                >
                  <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                    <Power className="size-4 text-primary" aria-hidden="true" />
                    <span style={{ fontSize: 14.5, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("desk.secRemotePower")}
                    </span>
                  </div>
                  {!isNativeMobilePlatform && agentHostStatus?.supported && (
                    <HostWolConfigCard
                      agentHostStatus={agentHostStatus}
                      onRefreshAgentStatus={onRefreshAgentStatus}
                      onShowToast={onShowToast}
                      t={t}
                      standalone
                    />
                  )}
                  <Collapsible defaultOpen={activePowerWebhookCount > 0}>
                    <CollapsibleTrigger asChild>
                      <Button
                        type="button"
                        variant="ghost"
                        size="sm"
                        className="group w-full justify-between px-2"
                      >
                        <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("powerWebhook.entryBtn")}
                        </span>
                        <ChevronDown className="size-4 text-muted-foreground transition-transform group-data-[state=open]:rotate-180" />
                      </Button>
                    </CollapsibleTrigger>
                    <CollapsibleContent className="pt-2">
                      <RemotePowerWebhookSettings
                        t={t}
                        cloudNodes={cloudNodes}
                        hosts={hosts}
                        selfDeviceId={selfDeviceId}
                        onShowToast={onShowToast}
                        hasHostWolAbove={!isNativeMobilePlatform && Boolean(agentHostStatus?.supported)}
                        accountSignedIn={Boolean(account?.signed_in)}
                        isTemporaryAccount={account?.trust_mode === "temporary"}
                        powerWebhookSyncEnabled={powerWebhookSyncEnabled}
                        powerWebhookSyncNeedsUnlock={powerWebhookSyncNeedsUnlock}
                        hasCloudPowerWebhookEnvelope={hasCloudPowerWebhookEnvelope}
                        hasSyncPassphrase={hasSessionPrefsSyncPassphrase}
                        onUpdatePowerWebhookCloudSync={onUpdatePowerWebhookCloudSync}
                        onUnlockPowerWebhookCloudSync={onUnlockPowerWebhookCloudSync}
                      />
                    </CollapsibleContent>
                  </Collapsible>
                </Card>
              )}

              {Boolean(pluginSnapshot.plugins["kuku.mcp-gateway"]?.enabled) && !isNativeMobilePlatform && mcpGateway && (
                <Card
                  id="sec-sec-mcp-gateway"
                  data-settings-anchor="sec-sec-mcp-gateway"
                  data-flash={flashingAnchor === "sec-sec-mcp-gateway" ? "true" : undefined}
                  className="overflow-visible p-5 shadow-none"
                  style={{ display: "flex", flexDirection: "column", gap: 10 }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <span style={{ fontSize: 14.5, fontWeight: 700 }}>
                      {t("mcpHost.gatewayCardTitle")}
                    </span>
                    {mcpGateway.running && (
                      <span className="kr-status-pill online">
                        {t("mcpHost.gatewayOnlineBadge", { count: mcpGateway.tool_count })}
                      </span>
                    )}
                  </div>
                  <div style={{ fontSize: 12, color: "var(--text-secondary)", lineHeight: 1.5 }}>
                    {t("mcpHost.gatewayDesc")}
                  </div>
                  <div
                    style={{
                      padding: "6px 9px",
                      borderRadius: 7,
                      background: "var(--bg-elevated)",
                      border: "1px solid var(--border-subtle)",
                      fontFamily: "ui-monospace, SFMono-Regular, monospace",
                      fontSize: 11.5,
                      color: "var(--text-secondary)",
                      wordBreak: "break-all",
                    }}
                  >
                    {mcpGateway.http_url}
                  </div>
                  <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                    <label style={desktopToggleTileStyle}>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("mcpHost.gatewayEnableTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                          {t("mcpHost.gatewayEnableDesc")}
                        </div>
                      </div>
                      <Switch
                        checked={mcpGateway.running}
                        onCheckedChange={(checked) => {
                          void remoteApi
                            .setMcpGatewayEnabled(checked)
                            .then((next) => {
                              setMcpGateway(next);
                              window.dispatchEvent(new CustomEvent("kuku-mcp-pause-changed"));
                            })
                            .catch(() => {});
                        }}
                      />
                    </label>
                    <label style={desktopToggleTileStyle}>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("mcpHost.gatewayAllowOperateTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                          {t("mcpHost.gatewayAllowOperateDesc")}
                        </div>
                      </div>
                      <Switch
                        checked={mcpGateway.allow_agent_operate}
                        onCheckedChange={(checked) => {
                          void remoteApi
                            .setMcpAllowOperate(checked)
                            .then((next) => setMcpGateway(next))
                            .catch(() => {});
                        }}
                      />
                    </label>
                  </div>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 8,
                      padding: "8px 10px",
                      borderRadius: 8,
                      border: mcpEmergencyPaused
                        ? "1px solid rgba(248, 113, 113, 0.55)"
                        : "1px solid var(--border-subtle)",
                      background: mcpEmergencyPaused
                        ? "rgba(239, 68, 68, 0.14)"
                        : "var(--bg-elevated)",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("mcpHost.humanPauseTitle")}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                        {t("mcpHost.humanPauseDesc")} (Ctrl+Alt+Shift+P)
                      </div>
                    </div>
                    <Button
                      type="button"
                      variant={mcpEmergencyPaused ? "destructive" : "outline"} size="sm"
                      style={
                        mcpEmergencyPaused
                          ? { background: "#dc2626", borderColor: "#ef4444", color: "#fff" }
                          : undefined
                      }
                      onClick={() => void handleToggleMcpHumanPause()}
                    >
                      {mcpEmergencyPaused
                        ? t("mcpHost.humanPauseResumeBtn")
                        : t("mcpHost.humanPauseBtn")}
                    </Button>
                  </div>
                  <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                    <Button
                      type="button"
                      size="sm"
                      style={{ flex: 1 }}
                      onClick={() => {
                        void navigator.clipboard
                          ?.writeText(mcpGateway.stdio_config_json)
                          .then(() => {
                            setMcpCopiedNotice(true);
                            window.setTimeout(() => setMcpCopiedNotice(false), 2200);
                          })
                          .catch(() => {});
                      }}
                    >
                      {t("mcpHost.gatewayCopyStdio")}
                    </Button>
                    <Button
                      type="button"
                      variant="outline" size="sm"
                      style={{ flex: 1 }}
                      onClick={() => {
                        void navigator.clipboard
                          ?.writeText(mcpGateway.http_config_json)
                          .then(() => {
                            setMcpCopiedNotice(true);
                            window.setTimeout(() => setMcpCopiedNotice(false), 2200);
                          })
                          .catch(() => {});
                      }}
                    >
                      {t("mcpHost.gatewayCopyHttp")}
                    </Button>
                  </div>
                  {mcpCopiedNotice && (
                    <div style={{ fontSize: 11.5, color: "var(--online-text)" }}>
                      {t("mcpHost.gatewayCopiedToast")}
                    </div>
                  )}
                  <div style={{ borderTop: "1px solid var(--border-subtle)", paddingTop: 8 }}>
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 8,
                      }}
                    >
                      <Button
                        type="button"
                        variant="outline" size="sm"
                        style={{ fontSize: 12 }}
                        onClick={() => {
                          const next = !mcpAuditExpanded;
                          setMcpAuditExpanded(next);
                          if (next) void loadMcpAuditLogs();
                        }}
                      >
                        {mcpAuditExpanded
                          ? t("mcpHost.auditHideBtn")
                          : t("mcpHost.auditShowBtn")}
                      </Button>
                      {mcpAuditExpanded && (
                        <Button
                          type="button"
                          variant="outline" size="sm"
                          style={{ fontSize: 11.5 }}
                          disabled={mcpAuditLoading}
                          onClick={() => void loadMcpAuditLogs()}
                        >
                          {t("mcpHost.auditRefreshBtn")}
                        </Button>
                      )}
                    </div>
                    {mcpAuditExpanded && (
                      <div
                        style={{
                          marginTop: 8,
                          maxHeight: 220,
                          overflowY: "auto",
                          padding: "8px 10px",
                          borderRadius: 8,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border-subtle)",
                          fontFamily: "ui-monospace, SFMono-Regular, monospace",
                          fontSize: 11,
                          display: "flex",
                          flexDirection: "column",
                          gap: 5,
                        }}
                      >
                        {mcpAuditEntries.length === 0 ? (
                          <div style={{ color: "var(--text-muted)" }}>
                            {t("mcpHost.auditEmpty")}
                          </div>
                        ) : (
                          mcpAuditEntries.map((entry, idx) => (
                            <div
                              key={idx}
                              style={{
                                borderBottom: "1px solid var(--border-subtle)",
                                paddingBottom: 4,
                                wordBreak: "break-all",
                                color: "var(--text-secondary)",
                              }}
                            >
                              {JSON.stringify(entry)}
                            </div>
                          ))
                        )}
                      </div>
                    )}
                  </div>
                </Card>
              )}
            </>
          )}

          {/* ================= 4. GENERAL & APPEARANCE ================= */}
          {activeMenu === "general" && (
            <>
            <Card
              id="sec-general-appearance"
              data-settings-anchor="sec-general-appearance"
              data-flash={flashingAnchor === "sec-general-appearance" ? "true" : undefined}
              className="overflow-visible p-5 shadow-none"
              style={{ display: "flex", flexDirection: "column", gap: 12 }}
            >
              <div style={{ fontSize: 14.5, fontWeight: 700 }}>{t("mobile.mePrefsSection")}</div>
              {onSaveDeviceName && (
                <div style={{ display: "flex", flexDirection: "column", gap: 5 }}>
                  <span style={{ fontSize: 12, color: "var(--text-secondary)" }}>
                    {t("kuku.deviceNameLabel")}
                  </span>
                  <div style={{ display: "flex", gap: 6 }}>
                    <Input
                      style={{ flex: 1, minWidth: 0 }}
                      value={deviceNameDraft}
                      onChange={(e) => setDeviceNameDraft(e.target.value)}
                      placeholder={agentHostStatus?.host_name || t("kuku.deviceNamePlaceholder")}
                    />
                    <Button
                      type="button"
                      size="sm"
                      onClick={() => onSaveDeviceName(deviceNameDraft.trim() || null)}
                    >
                      {t("kuku.deviceNameSaveBtn")}
                    </Button>
                  </div>
                </div>
              )}
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, flexWrap: "wrap" }}>
                <span style={{ fontSize: 13, color: "var(--text-secondary)" }}>
                  {t("mobile.meLanguageLabel")}
                </span>
                <KrSelect
                  className="kr-input"
                  ariaLabel={t("mobile.meLanguageLabel")}
                  value={language}
                  onChange={(val) => setLanguage(val)}
                  style={{ width: "min(170px, 100%)" }}
                  options={locales.map((loc) => ({
                    value: loc.code,
                    label: loc.nativeName,
                  }))}
                />
              </div>
              {props.themePrefs && props.onChangeThemePrefs ? (
                <div
                  style={{
                    marginTop: 4,
                    paddingTop: 12,
                    borderTop: "1px solid var(--border-subtle)",
                  }}
                >
                  <ThemePaletteControls
                    t={t}
                    prefs={props.themePrefs}
                    onChangePrefs={props.onChangeThemePrefs}
                    showLayoutSwitch={!isMobile}
                  />
                </div>
              ) : (
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10 }}>
                  <span style={{ fontSize: 13, color: "var(--text-secondary)" }}>
                    {t("mobile.meThemeLabel")}
                  </span>
                  <Button
                    variant="outline" size="sm"
                    style={{ minWidth: 110 }}
                    onClick={() => setTheme(theme === "dark" ? "light" : "dark")}
                  >
                    {theme === "dark" ? t("app.themeLight") : t("app.themeDark")}
                  </Button>
                </div>
              )}
            </Card>

            {!isNativeMobilePlatform && agentHostStatus?.supported && (
              <Card
                id="sec-host-startup"
                data-settings-anchor="sec-host-startup"
                data-flash={flashingAnchor === "sec-host-startup" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 12 }}
              >
                <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                  {t("desk.secHostStartup")}
                </div>
                <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                              <label style={desktopToggleTileStyle}>
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("kuku.rememberHostStateTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("kuku.rememberHostStateDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={agentHostStatus.remember_hosting_state ?? true}
                                  onCheckedChange={(checked) =>
                                    onUpdateHostPreferences?.({
                                      rememberHostingState: checked,
                                    })
                                  }
                                />
                              </label>



                              <label style={desktopToggleTileStyle}>
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("kuku.launchAtLoginTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("kuku.launchAtLoginDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={Boolean(agentHostStatus.launch_at_login)}
                                  onCheckedChange={(checked) =>
                                    onUpdateHostPreferences?.({ launchAtLogin: checked })
                                  }
                                />
                              </label>

                              <label style={desktopToggleTileStyle}>
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("kuku.closeToTrayTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("kuku.closeToTrayDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={agentHostStatus.close_to_tray ?? true}
                                  onCheckedChange={(checked) =>
                                    onUpdateHostPreferences?.({ closeToTray: checked })
                                  }
                                />
                              </label>

                              {isMacDesktop && (
                                <label style={desktopToggleTileStyle}>
                                  <div style={{ minWidth: 0 }}>
                                    <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                      {t("kuku.hideDockWhenInTrayTitle")}
                                    </div>
                                    <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                      {t("kuku.hideDockWhenInTrayDesc")}
                                    </div>
                                    {!(agentHostStatus.close_to_tray ?? true) && (
                                      <div
                                        style={{
                                          fontSize: 11,
                                          color: "var(--warning, #d97706)",
                                          marginTop: 4,
                                        }}
                                      >
                                        {t("kuku.hideDockNeedsCloseToTrayHint")}
                                      </div>
                                    )}
                                  </div>
                                  <Switch
                                    checked={hideDockWhenInTray}
                                    onCheckedChange={(checked) =>
                                      void handleToggleHideDockWhenInTray(checked)
                                    }
                                  />
                                </label>
                              )}

                              <label style={desktopToggleTileStyle}>
                                <div style={{ minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                    {t("kuku.silentAutostartTitle")}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                    {t("kuku.silentAutostartDesc")}
                                  </div>
                                </div>
                                <Switch
                                  checked={agentHostStatus.silent_autostart ?? true}
                                  onCheckedChange={(checked) =>
                                    onUpdateHostPreferences?.({ silentAutostart: checked })
                                  }
                                />
                              </label>

                </div>
              </Card>
            )}
            {!isNativeMobilePlatform && !isWebControllerRuntime() && (keepAwakeStatus === null || keepAwakeStatus.supported) && (
              <Card
                id="sec-host-keepawake"
                data-settings-anchor="sec-host-keepawake"
                data-flash={flashingAnchor === "sec-host-keepawake" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 12 }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8, flexWrap: "wrap" }}>
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("keepAwake.title")}
                    </div>
                    <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                      {t("keepAwake.subtitle")}
                    </div>
                  </div>
                  <span
                    className={`kr-status-pill ${
                      !keepAwakeStatus?.paused_on_battery &&
                      (keepAwakeStatus?.prevent_lid_sleep || keepAwakeStatus?.active)
                        ? "online"
                        : ""
                    }`}
                    style={{ fontSize: 10.5 }}
                  >
                    {keepAwakeStatus?.paused_on_battery
                      ? t("keepAwake.statusPausedOnBattery")
                      : keepAwakeStatus?.prevent_lid_sleep
                        ? t("keepAwake.statusLidActive")
                        : keepAwakeStatus?.active
                          ? t("keepAwake.statusActive")
                          : t("keepAwake.statusOff")}
                  </span>
                </div>

                <label style={desktopToggleTileStyle}>
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                      {t("keepAwake.enableTitle")}
                    </div>
                    <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                      {t("keepAwake.enableDesc")}
                    </div>
                  </div>
                  <Switch
                    disabled={keepAwakeBusy || !keepAwakeStatus}
                    checked={Boolean(keepAwakeStatus?.enabled)}
                    onCheckedChange={(checked) => {
                      setKeepAwakeBusy(true);
                      setKeepAwakeMsg(null);
                      void remoteApi
                        .setKeepAwakePreferences({ enabled: checked })
                        .then((st) => {
                          setKeepAwakeStatus(st);
                          onShowToast?.(
                            t(checked ? "keepAwake.toggledOnToast" : "keepAwake.toggledOffToast")
                          );
                        })
                        .catch((err: unknown) => {
                          setKeepAwakeMsg(localizeRemoteError(err, t));
                        })
                        .finally(() => setKeepAwakeBusy(false));
                    }}
                  />
                </label>

                {(isMacDesktop ||
                  keepAwakeStatus?.platform === "macos" ||
                  typeof keepAwakeStatus?.on_ac_power === "boolean") && (
                  <label style={desktopToggleTileStyle}>
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("keepAwake.onlyOnAcTitle")}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                        {t("keepAwake.onlyOnAcDesc")}
                      </div>
                    </div>
                    <Switch
                      disabled={keepAwakeBusy || !keepAwakeStatus}
                      checked={Boolean(keepAwakeStatus?.only_on_ac_power)}
                      onCheckedChange={(checked) => {
                        setKeepAwakeBusy(true);
                        setKeepAwakeMsg(null);
                        void remoteApi
                          .setKeepAwakePreferences({ onlyOnAcPower: checked })
                          .then((st) => {
                            setKeepAwakeStatus(st);
                            onShowToast?.(
                              t(checked ? "keepAwake.onlyOnAcOnToast" : "keepAwake.onlyOnAcOffToast")
                            );
                          })
                          .catch((err: unknown) => {
                            setKeepAwakeMsg(localizeRemoteError(err, t));
                          })
                          .finally(() => setKeepAwakeBusy(false));
                      }}
                    />
                  </label>
                )}

                {keepAwakeStatus?.paused_on_battery && (
                  <div
                    style={{
                      fontSize: 11.5,
                      color: "var(--warning, #d97706)",
                      lineHeight: 1.45,
                      padding: "8px 10px",
                      borderRadius: 8,
                      background: "color-mix(in srgb, var(--warning, #d97706) 10%, transparent)",
                      border: "1px solid color-mix(in srgb, var(--warning, #d97706) 28%, transparent)",
                    }}
                  >
                    {t("keepAwake.pausedOnBatteryHint")}
                  </div>
                )}

                {keepAwakeStatus?.lid_sleep_supported && (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 8,
                      padding: "10px 12px",
                      borderRadius: 9,
                      background: "var(--bg-elevated)",
                      border: "1px solid var(--border-subtle)",
                    }}
                  >
                    <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, cursor: "pointer" }}>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("keepAwake.lidTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("keepAwake.lidDesc")}
                        </div>
                      </div>
                      <Switch
                        disabled={keepAwakeBusy}
                        checked={Boolean(keepAwakeStatus.prevent_lid_sleep)}
                        onCheckedChange={(checked) => {
                          setKeepAwakeBusy(true);
                          setKeepAwakeMsg(null);
                          void remoteApi
                            .setKeepAwakePreferences({ preventLidSleep: checked })
                            .then((st) => {
                              setKeepAwakeStatus(st);
                              onShowToast?.(
                                t(checked ? "keepAwake.lidOnToast" : "keepAwake.lidOffToast")
                              );
                            })
                            .catch((err: unknown) => {
                              setKeepAwakeMsg(localizeRemoteError(err, t));
                            })
                            .finally(() => setKeepAwakeBusy(false));
                        }}
                      />
                    </label>
                    <div style={{ fontSize: 11, color: "var(--warning, #d97706)", lineHeight: 1.45 }}>
                      {t("keepAwake.lidSafetyNote")}
                    </div>
                  </div>
                )}

                {keepAwakeStatus && (
                  <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                    {t("keepAwake.methodLabel", { method: keepAwakeStatus.method })}
                  </div>
                )}
                {keepAwakeMsg && (
                  <div style={{ fontSize: 11.5, color: "var(--destructive, #ef4444)", lineHeight: 1.45 }}>
                    {keepAwakeMsg}
                  </div>
                )}
              </Card>
            )}
            {!isNativeMobilePlatform && agentHostStatus?.supported && hasPreloginService && (
              <Card
                id="sec-host-prelogin"
                data-settings-anchor="sec-host-prelogin"
                data-flash={flashingAnchor === "sec-host-prelogin" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 10 }}
              >
                <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                  {t("desk.secHostPrelogin")}
                </div>
                            {isMacDesktop && macPrelogin?.supported && (
                              <div
                                style={{
                                  marginTop: 6,
                                  paddingTop: 10,
                                  borderTop: "1px solid var(--border-subtle, rgba(255,255,255,0.08))",
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 8,
                                }}
                              >
                                <div
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    justifyContent: "space-between",
                                    gap: 8,
                                    flexWrap: "wrap",
                                  }}
                                >
                                  <span style={{ fontSize: 12.5, fontWeight: 700 }}>
                                    {t("kuku.macPreLoginTitle")}
                                  </span>
                                  <span
                                    className={`kr-status-pill ${macPrelogin.service_installed ? "online" : ""}`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    {macPrelogin.service_installed
                                      ? t("kuku.macPreLoginInstalled")
                                      : t("kuku.macPreLoginNotInstalled")}
                                  </span>
                                </div>
                                <div
                                  style={{
                                    fontSize: 11.5,
                                    color: "var(--text-muted)",
                                    lineHeight: 1.5,
                                  }}
                                >
                                  {t("kuku.macPreLoginDesc")}
                                </div>
                                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                                  <Button
                                    type="button"
                                    size="sm"
                                    disabled={macPreloginBusy}
                                    onClick={() => {
                                      setMacPreloginBusy(true);
                                      setMacPreloginMsg(null);
                                      void remoteApi
                                        .installMacosPreloginService()
                                        .then((st) => {
                                          setMacPrelogin(st);
                                          setMacPreloginMsg(t("kuku.macPreLoginSuccessToast"));
                                          onRefreshAgentStatus();
                                        })
                                        .catch((err: unknown) => {
                                          setMacPreloginMsg(String(err));
                                        })
                                        .finally(() => setMacPreloginBusy(false));
                                    }}
                                  >
                                    {t("kuku.macPreLoginInstallBtn")}
                                  </Button>
                                  {macPrelogin.service_installed && (
                                    <Button
                                      type="button"
                                      variant="outline" size="sm"
                                      disabled={macPreloginBusy}
                                      onClick={() => {
                                        setMacPreloginBusy(true);
                                        setMacPreloginMsg(null);
                                        void remoteApi
                                          .uninstallMacosPreloginService()
                                          .then((st) => {
                                            setMacPrelogin(st);
                                            setMacPreloginMsg(t("kuku.macPreLoginRemovedToast"));
                                          })
                                          .catch((err: unknown) => {
                                            setMacPreloginMsg(String(err));
                                          })
                                          .finally(() => setMacPreloginBusy(false));
                                      }}
                                    >
                                      {t("kuku.macPreLoginRemoveBtn")}
                                    </Button>
                                  )}
                                </div>

                                <div
                                  style={{
                                    marginTop: 4,
                                    padding: "8px 10px",
                                    borderRadius: 8,
                                    background: "rgba(99, 102, 241, 0.08)",
                                    border: "1px solid rgba(99, 102, 241, 0.22)",
                                    display: "flex",
                                    flexDirection: "column",
                                    gap: 6,
                                  }}
                                >
                                  <div style={{ fontSize: 12, fontWeight: 600 }}>
                                    {t("kuku.macFileVaultTitle")}
                                  </div>
                                  <div
                                    style={{
                                      fontSize: 11,
                                      color: "var(--text-secondary)",
                                      lineHeight: 1.5,
                                    }}
                                  >
                                    {macPrelogin.filevault_active
                                      ? t("kuku.macFileVaultActiveDesc")
                                      : t("kuku.macFileVaultOffDesc")}
                                  </div>
                                  {macPrelogin.filevault_active && (
                                    <div>
                                      <Button
                                        type="button"
                                        variant="outline" size="sm"
                                        onClick={() => {
                                          if (
                                            typeof window !== "undefined" &&
                                            !window.confirm(t("kuku.macFileVaultRestartConfirm"))
                                          ) {
                                            return;
                                          }
                                          void remoteApi
                                            .triggerMacosFilevaultAuthrestart()
                                            .catch((err: unknown) => {
                                              setMacPreloginMsg(String(err));
                                            });
                                        }}
                                      >
                                        {t("kuku.macFileVaultRestartBtn")}
                                      </Button>
                                    </div>
                                  )}
                                </div>

                                {macPreloginMsg && (
                                  <div
                                    style={{
                                      fontSize: 11.5,
                                      color: "var(--accent-primary, #6366f1)",
                                      fontWeight: 500,
                                    }}
                                  >
                                    {macPreloginMsg}
                                  </div>
                                )}
                              </div>
                            )}

                            {isWinDesktop && winPrelogin?.supported && (
                              <div
                                style={{
                                  marginTop: 6,
                                  paddingTop: 10,
                                  borderTop: "1px solid var(--border-subtle, rgba(255,255,255,0.08))",
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 8,
                                }}
                              >
                                <div
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    justifyContent: "space-between",
                                    gap: 8,
                                    flexWrap: "wrap",
                                  }}
                                >
                                  <span style={{ fontSize: 12.5, fontWeight: 700 }}>
                                    {t("kuku.winPreLoginTitle")}
                                  </span>
                                  <span
                                    className={`kr-status-pill ${winPrelogin.service_installed ? "online" : ""}`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    {winPrelogin.service_installed
                                      ? t("kuku.winPreLoginInstalled")
                                      : t("kuku.winPreLoginNotInstalled")}
                                  </span>
                                </div>
                                <div
                                  style={{
                                    fontSize: 11.5,
                                    color: "var(--text-muted)",
                                    lineHeight: 1.5,
                                  }}
                                >
                                  {t("kuku.winPreLoginDesc")}
                                </div>
                                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                                  <Button
                                    type="button"
                                    size="sm"
                                    disabled={winPreloginBusy}
                                    onClick={() => {
                                      setWinPreloginBusy(true);
                                      setWinPreloginMsg(null);
                                      void remoteApi
                                        .installWindowsPreloginService()
                                        .then((st) => {
                                          setWinPrelogin(st);
                                          setWinPreloginMsg(t("kuku.winPreLoginSuccessToast"));
                                          onRefreshAgentStatus();
                                        })
                                        .catch((err: unknown) => {
                                          setWinPreloginMsg(String(err));
                                        })
                                        .finally(() => setWinPreloginBusy(false));
                                    }}
                                  >
                                    {t("kuku.winPreLoginInstallBtn")}
                                  </Button>
                                  {winPrelogin.service_installed && (
                                    <Button
                                      type="button"
                                      variant="outline" size="sm"
                                      disabled={winPreloginBusy}
                                      onClick={() => {
                                        setWinPreloginBusy(true);
                                        setWinPreloginMsg(null);
                                        void remoteApi
                                          .uninstallWindowsPreloginService()
                                          .then((st) => {
                                            setWinPrelogin(st);
                                            setWinPreloginMsg(t("kuku.winPreLoginRemovedToast"));
                                          })
                                          .catch((err: unknown) => {
                                            setWinPreloginMsg(String(err));
                                          })
                                          .finally(() => setWinPreloginBusy(false));
                                      }}
                                    >
                                      {t("kuku.winPreLoginRemoveBtn")}
                                    </Button>
                                  )}
                                </div>
                                {winPrelogin.service_installed && (
                                  <div
                                    style={{
                                      fontSize: 11,
                                      color: "var(--text-secondary)",
                                      lineHeight: 1.45,
                                    }}
                                  >
                                    {t("kuku.winPreLoginSasNote")}
                                  </div>
                                )}
                                {winPreloginMsg && (
                                  <div
                                    style={{
                                      fontSize: 11.5,
                                      color: "var(--accent-primary, #6366f1)",
                                      fontWeight: 500,
                                    }}
                                  >
                                    {winPreloginMsg}
                                  </div>
                                )}
                              </div>
                            )}

                            {isLinuxDesktop && linuxPrelogin?.supported && (
                              <div
                                style={{
                                  marginTop: 6,
                                  paddingTop: 10,
                                  borderTop: "1px solid var(--border-subtle, rgba(255,255,255,0.08))",
                                  display: "flex",
                                  flexDirection: "column",
                                  gap: 8,
                                }}
                              >
                                <div
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    justifyContent: "space-between",
                                    gap: 8,
                                    flexWrap: "wrap",
                                  }}
                                >
                                  <span style={{ fontSize: 12.5, fontWeight: 700 }}>
                                    {t("kuku.linuxPreLoginTitle")}
                                  </span>
                                  <span
                                    className={`kr-status-pill ${
                                      linuxPrelogin.service_installed && linuxPrelogin.service_running
                                        ? "online"
                                        : ""
                                    }`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    {linuxPrelogin.service_installed
                                      ? linuxPrelogin.service_running
                                        ? t("kuku.linuxPreLoginInstalled")
                                        : t("kuku.linuxPreLoginStopped")
                                      : t("kuku.linuxPreLoginNotInstalled")}
                                  </span>
                                </div>
                                <div
                                  style={{
                                    fontSize: 11.5,
                                    color: "var(--text-muted)",
                                    lineHeight: 1.5,
                                  }}
                                >
                                  {t("kuku.linuxPreLoginDesc")}
                                </div>
                                <div style={{ display: "flex", gap: 6, flexWrap: "wrap", fontSize: 11 }}>
                                  {linuxPrelogin.active_display_manager && (
                                    <span className="kr-status-pill" style={{ fontSize: 10.5 }}>
                                      DM: {linuxPrelogin.active_display_manager}
                                    </span>
                                  )}
                                  <span
                                    className={`kr-status-pill ${linuxPrelogin.drm_capable ? "online" : ""}`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    DRM CRTC: {linuxPrelogin.active_crtc_count}
                                  </span>
                                  <span
                                    className={`kr-status-pill ${linuxPrelogin.uinput_ready ? "online" : ""}`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    uinput: {linuxPrelogin.uinput_ready ? "OK" : "N/A"}
                                  </span>
                                  <span
                                    className={`kr-status-pill ${linuxPrelogin.helper_connected ? "online" : ""}`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    Helper: {linuxPrelogin.helper_connected ? "Connected" : "Idle"}
                                  </span>
                                </div>
                                {linuxPrelogin.is_appimage && (
                                  <div
                                    style={{
                                      fontSize: 11,
                                      color: "var(--status-warning, #f59e0b)",
                                      lineHeight: 1.45,
                                    }}
                                  >
                                    {t("kuku.linuxPreLoginAppImageWarning")}
                                  </div>
                                )}
                                {linuxPrelogin.nvidia_modeset_ok === false && (
                                  <div
                                    style={{
                                      fontSize: 11,
                                      color: "var(--status-warning, #f59e0b)",
                                      lineHeight: 1.45,
                                    }}
                                  >
                                    {t("kuku.linuxDrmNvidiaWarning")}
                                  </div>
                                )}
                                <div
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    justifyContent: "space-between",
                                    gap: 10,
                                    padding: "6px 0",
                                  }}
                                >
                                  <div style={{ minWidth: 0 }}>
                                    <div style={{ fontSize: 12, fontWeight: 600 }}>
                                      {t("kuku.linuxPreferDrmTitle")}
                                    </div>
                                    <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.4 }}>
                                      {t(
                                        linuxPrelogin.service_installed
                                          ? "kuku.linuxPreferDrmDesc"
                                          : "kuku.linuxPreferDrmRequiresService"
                                      )}
                                    </div>
                                  </div>
                                  <Switch
                                    checked={linuxPrelogin.prefer_drm_capture}
                                    disabled={linuxPreloginBusy || !linuxPrelogin.service_installed}
                                    onCheckedChange={(checked) => {
                                      setLinuxPreloginBusy(true);
                                      setLinuxPreloginMsg(null);
                                      void remoteApi
                                        .setLinuxPreferDrmCapture(checked)
                                        .then((st) => {
                                          setLinuxPrelogin(st);
                                          setLinuxPreloginMsg(t("kuku.linuxPreferDrmUpdatedToast"));
                                          onRefreshAgentStatus();
                                        })
                                        .catch((err: unknown) => {
                                          setLinuxPreloginMsg(String(err));
                                        })
                                        .finally(() => setLinuxPreloginBusy(false));
                                    }}
                                  />
                                </div>
                                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                                  <Button
                                    type="button"
                                    size="sm"
                                    disabled={linuxPreloginBusy || Boolean(linuxPrelogin.is_appimage)}
                                    onClick={() => {
                                      setLinuxPreloginBusy(true);
                                      setLinuxPreloginMsg(null);
                                      void remoteApi
                                        .installLinuxPreloginService()
                                        .then((st) => {
                                          setLinuxPrelogin(st);
                                          setLinuxPreloginMsg(t("kuku.linuxPreLoginSuccessToast"));
                                          onRefreshAgentStatus();
                                        })
                                        .catch((err: unknown) => {
                                          setLinuxPreloginMsg(String(err));
                                        })
                                        .finally(() => setLinuxPreloginBusy(false));
                                    }}
                                  >
                                    {t("kuku.linuxPreLoginInstallBtn")}
                                  </Button>
                                  {linuxPrelogin.service_installed && (
                                    <Button
                                      type="button"
                                      variant="outline" size="sm"
                                      disabled={linuxPreloginBusy}
                                      onClick={() => {
                                        setLinuxPreloginBusy(true);
                                        setLinuxPreloginMsg(null);
                                        void remoteApi
                                          .uninstallLinuxPreloginService()
                                          .then((st) => {
                                            setLinuxPrelogin(st);
                                            setLinuxPreloginMsg(t("kuku.linuxPreLoginRemovedToast"));
                                            onRefreshAgentStatus();
                                          })
                                          .catch((err: unknown) => {
                                            setLinuxPreloginMsg(String(err));
                                          })
                                          .finally(() => setLinuxPreloginBusy(false));
                                      }}
                                    >
                                      {t("kuku.linuxPreLoginRemoveBtn")}
                                    </Button>
                                  )}
                                </div>
                                {linuxPrelogin.detail && (
                                  <div
                                    style={{
                                      fontSize: 11,
                                      color: "var(--text-secondary)",
                                      lineHeight: 1.45,
                                    }}
                                  >
                                    {linuxPrelogin.detail}
                                  </div>
                                )}
                                {linuxPreloginMsg && (
                                  <div
                                    style={{
                                      fontSize: 11.5,
                                      color: "var(--accent-primary, #6366f1)",
                                      fontWeight: 500,
                                    }}
                                  >
                                    {linuxPreloginMsg}
                                  </div>
                                )}
                              </div>
                            )}


              </Card>
            )}
              {isWebControllerRuntime() && (
                <div
                  id="sec-general-web-state"
                  data-settings-anchor="sec-general-web-state"
                  data-flash={flashingAnchor === "sec-general-web-state" ? "true" : undefined}
                >
                  <WebLocalStateCard t={t} onAfterWipe={onSignOut} />
                </div>
              )}

              {!isNativeMobilePlatform && (
                <>
                  <Card
                    id="sec-shortcuts-custom"
                    data-settings-anchor="sec-shortcuts-custom"
                    data-flash={flashingAnchor === "sec-shortcuts-custom" ? "true" : undefined}
                    className="overflow-visible p-5 shadow-none"
                    style={{ display: "flex", flexDirection: "column", gap: 12 }}
                  >
                    <div
                      style={{
                        display: "flex",
                        alignItems: "flex-start",
                        justifyContent: "space-between",
                        gap: 10,
                        flexWrap: "wrap",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "flex-start", gap: 8, minWidth: 0 }}>
                        <Keyboard size={16} style={{ color: "var(--accent-text)", flexShrink: 0, marginTop: 2 }} />
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                            {t("shortcutsPage.customCardTitle")}
                          </div>
                          <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                            {t("shortcutsPage.customCardDesc")}
                          </div>
                        </div>
                      </div>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={!hasCustomStageShortcutChanges(stagePrefs.customShortcuts)}
                        onClick={() => {
                          triggerHapticSafe("light");
                          handleStopCustomShortcutRecording();
                          setCustomShortcutFeedback(null);
                          updateStagePrefs({ customShortcuts: { ...DEFAULT_CUSTOM_STAGE_SHORTCUTS } });
                          onShowToast?.(t("shortcutsPage.resetDefaultsToast"));
                        }}
                      >
                        {t("shortcutsPage.resetDefaultsBtn")}
                      </Button>
                    </div>

                    {(() => {
                      const isMacDisplay =
                        isMacDesktop ||
                        isIosMobile ||
                        (!isWinDesktop && !isLinuxDesktop && isLocalMacClient());
                      const actionMeta: Record<
                        CustomStageShortcutAction,
                        { title: string; desc: string }
                      > = {
                        toggleFullscreen: {
                          title: t("shortcutsPage.actionToggleFullscreenTitle"),
                          desc: t("shortcutsPage.actionToggleFullscreenDesc"),
                        },
                        toggleTopBarLock: {
                          title: t("shortcutsPage.actionToggleTopBarLockTitle"),
                          desc: t("shortcutsPage.actionToggleTopBarLockDesc"),
                        },
                        cycleMonitor: {
                          title: t("shortcutsPage.actionCycleMonitorTitle"),
                          desc: t("shortcutsPage.actionCycleMonitorDesc"),
                        },
                        toggleMouseLock: {
                          title: t("shortcutsPage.actionToggleMouseLockTitle"),
                          desc: t("shortcutsPage.actionToggleMouseLockDesc"),
                        },
                        exitStage: {
                          title: t("shortcutsPage.actionExitStageTitle"),
                          desc: t("shortcutsPage.actionExitStageDesc"),
                        },
                      };
                      return (
                        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
                          {CUSTOM_STAGE_SHORTCUT_ACTIONS.map((action) => {
                            const isRecording = recordingCustomAction === action;
                            const binding = stagePrefs.customShortcuts[action];
                            const formatted = binding
                              ? formatCustomShortcutForDisplay(binding, isMacDisplay)
                              : "";
                            return (
                              <div
                                key={action}
                                style={{
                                  display: "flex",
                                  alignItems: "center",
                                  justifyContent: "space-between",
                                  gap: 10,
                                  flexWrap: "wrap",
                                  padding: "9px 11px",
                                  borderRadius: 9,
                                  background: "var(--bg-elevated)",
                                  border: isRecording
                                    ? "1px solid var(--accent-border, var(--border-subtle))"
                                    : "1px solid var(--border-subtle)",
                                }}
                              >
                                <div style={{ flex: "1 1 220px", minWidth: 0 }}>
                                  <div style={{ fontSize: 12.5, fontWeight: 600, color: "var(--text-strong)" }}>
                                    {actionMeta[action].title}
                                  </div>
                                  <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.4, marginTop: 1 }}>
                                    {actionMeta[action].desc}
                                  </div>
                                </div>
                                <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                                  <Button
                                    type="button"
                                    variant={isRecording ? "default" : "outline"}
                                    size="sm"
                                    style={{
                                      minWidth: 148,
                                      fontFamily: "ui-monospace, SFMono-Regular, monospace",
                                    }}
                                    onClick={(e) => {
                                      if (isRecording) {
                                        handleStopCustomShortcutRecording();
                                      } else {
                                        e.currentTarget.focus();
                                        handleStartCustomShortcutRecording(action);
                                      }
                                    }}
                                    onBlur={() => handleStopCustomShortcutRecording()}
                                  >
                                    {isRecording
                                      ? t("shortcutsPage.listening")
                                      : formatted || t("shortcutsPage.unbound")}
                                  </Button>
                                  <Button
                                    type="button"
                                    variant="ghost"
                                    size="icon-sm"
                                    disabled={!binding || isRecording}
                                    aria-label={t("shortcutsPage.clearBtn")}
                                    title={t("shortcutsPage.clearBtn")}
                                    onMouseDown={(e) => e.preventDefault()}
                                    onClick={() => {
                                      triggerHapticSafe("light");
                                      setCustomShortcutFeedback(null);
                                      updateStagePrefs({
                                        customShortcuts: {
                                          ...stagePrefs.customShortcuts,
                                          [action]: "",
                                        },
                                      });
                                      onShowToast?.(t("shortcutsPage.clearedToast"));
                                    }}
                                  >
                                    <X className="size-3.5" />
                                  </Button>
                                </div>
                              </div>
                            );
                          })}
                        </div>
                      );
                    })()}

                    {customShortcutFeedback && (
                      <div
                        role="alert"
                        className="rounded-lg border border-[var(--destructive-border)] bg-[var(--destructive-soft)] px-3 py-2 text-xs text-destructive"
                      >
                        {customShortcutFeedback}
                      </div>
                    )}

                    <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                      {t("shortcutsPage.recorderTip")}
                    </div>
                  </Card>

                  <Card
                    id="sec-general-shortcuts"
                    data-settings-anchor="sec-general-shortcuts"
                    data-flash={flashingAnchor === "sec-general-shortcuts" ? "true" : undefined}
                    className="overflow-visible p-5 shadow-none"
                    style={{ display: "flex", flexDirection: "column", gap: 12 }}
                  >
                    <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("stage.shortcutPrefsTitle")}
                    </div>

                    {(() => {
                      const isMacLocalClient =
                        isMacDesktop ||
                        isIosMobile ||
                        (!isWinDesktop && !isLinuxDesktop && isLocalMacClient());
                      if (isMacLocalClient) {
                        return (
                          <div
                            style={{
                              display: "flex",
                              flexDirection: "column",
                              gap: 7,
                              padding: "9px 10px",
                              borderRadius: 9,
                              background: "var(--bg-elevated)",
                              border: "1px solid var(--border-subtle)",
                            }}
                          >
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("stage.prefMacWinKeymapTitle")}
                            </div>
                            <div
                              style={{
                                display: "flex",
                                gap: 4,
                                padding: 3,
                                borderRadius: 8,
                                background: "var(--bg-muted, rgba(128,128,128,0.12))",
                              }}
                            >
                              {(
                                [
                                  {
                                    mode: "smart_hybrid" as MacWinKeymapMode,
                                    label: t("stage.prefMacWinKeymapHybrid"),
                                  },
                                  {
                                    mode: "direct" as MacWinKeymapMode,
                                    label: t("stage.prefMacWinKeymapDirect"),
                                  },
                                  {
                                    mode: "swap_cmd_ctrl" as MacWinKeymapMode,
                                    label: t("stage.prefMacWinKeymapSwap"),
                                  },
                                ] as const
                              ).map((opt) => {
                                const active = stagePrefs.macWinKeymapMode === opt.mode;
                                return (
                                  <Button
                                    key={opt.mode}
                                    type="button"
                                    aria-pressed={active} variant="ghost" size="sm" className="ku-pref-choice"
                                    onClick={() => {
                                      triggerHapticSafe("light");
                                      updateStagePrefs({ macWinKeymapMode: opt.mode });
                                    }}
                                  >
                                    {opt.label}
                                  </Button>
                                );
                              })}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                              {t(
                                stagePrefs.macWinKeymapMode === "smart_hybrid"
                                  ? "stage.prefMacWinKeymapHybridHint"
                                  : stagePrefs.macWinKeymapMode === "swap_cmd_ctrl"
                                  ? "stage.prefMacWinKeymapSwapHint"
                                  : "stage.prefMacWinKeymapDirectHint"
                              )}
                            </div>
                          </div>
                        );
                      }
                      const curWinToMacMap: WinToMacModifierMap = stagePrefs.winToMacModifierMap;
                      const activePreset = detectWinToMacModifierPreset(curWinToMacMap);
                      const hasDuplicates = hasDuplicateWinToMacModifierTargets(curWinToMacMap);
                      const presetBadgeKey =
                        activePreset === "default"
                          ? "stage.prefWinToMacBadgeDefault"
                          : activePreset === "physical_mac"
                          ? "stage.prefWinToMacBadgePhysical"
                          : activePreset === "direct"
                          ? "stage.prefWinToMacBadgeDirect"
                          : "stage.prefWinToMacBadgeCustom";
                      const activeHintKey =
                        activePreset === "default"
                          ? "stage.prefWinToMacHintDefault"
                          : activePreset === "physical_mac"
                          ? "stage.prefWinToMacHintPhysical"
                          : activePreset === "direct"
                          ? "stage.prefWinToMacHintDirect"
                          : "stage.prefWinToMacHintCustom";
                      const macTargetOptions: ReadonlyArray<{
                        target: MacModifierTarget;
                        label: string;
                      }> = [
                        { target: "control", label: t("stage.prefWinToMacTargetControl") },
                        { target: "option", label: t("stage.prefWinToMacTargetOption") },
                        { target: "command", label: t("stage.prefWinToMacTargetCommand") },
                      ];
                      const physicalRows: ReadonlyArray<{
                        key: keyof WinToMacModifierMap;
                        keyLabel: string;
                        posHint: string;
                      }> = [
                        {
                          key: "ctrl",
                          keyLabel: "Ctrl",
                          posHint: t("stage.prefWinToMacPosLeft"),
                        },
                        {
                          key: "meta",
                          keyLabel: "Win",
                          posHint: t("stage.prefWinToMacPosMiddle"),
                        },
                        {
                          key: "alt",
                          keyLabel: "Alt",
                          posHint: t("stage.prefWinToMacPosSpace"),
                        },
                      ];
                      return (
                        <div
                          style={{
                            display: "flex",
                            flexDirection: "column",
                            gap: 8,
                            padding: "9px 10px",
                            borderRadius: 9,
                            background: "var(--bg-elevated)",
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          <div
                            style={{
                              display: "flex",
                              alignItems: "center",
                              justifyContent: "space-between",
                              gap: 8,
                              flexWrap: "wrap",
                            }}
                          >
                            <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                              <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                                {t("stage.prefWinToMacKeymapTitle")}
                              </span>
                              <Badge variant="secondary" style={{ fontSize: 10, padding: "1px 6px", lineHeight: 1.25 }}>
                                {t(presetBadgeKey)}
                              </Badge>
                            </div>
                            {activePreset !== "default" && (
                              <Button
                                type="button"
                                variant="ghost"
                                size="xs"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    winToMacModifierMap: { ...DEFAULT_WIN_TO_MAC_MODIFIER_MAP },
                                  });
                                }}
                              >
                                {t("stage.prefWinToMacResetBtn")}
                              </Button>
                            )}
                          </div>

                          <div
                            style={{
                              display: "flex",
                              flexWrap: "wrap",
                              gap: 4,
                              padding: 3,
                              borderRadius: 8,
                              background: "var(--bg-muted, rgba(128,128,128,0.12))",
                            }}
                          >
                            {(
                              [
                                {
                                  preset: "default" as const,
                                  label: t("stage.prefWinToMacPresetDefault"),
                                },
                                {
                                  preset: "physical_mac" as const,
                                  label: t("stage.prefWinToMacPresetPhysical"),
                                },
                                {
                                  preset: "direct" as const,
                                  label: t("stage.prefWinToMacPresetDirect"),
                                },
                              ] as const
                            ).map((opt) => {
                              const active = activePreset === opt.preset;
                              return (
                                <Button
                                  key={opt.preset}
                                  type="button"
                                  aria-pressed={active}
                                  variant="ghost"
                                  size="sm"
                                  className="ku-pref-choice"
                                  onClick={() => {
                                    triggerHapticSafe("light");
                                    updateStagePrefs({
                                      winToMacModifierMap: { ...WIN_TO_MAC_MODIFIER_PRESETS[opt.preset] },
                                    });
                                  }}
                                >
                                  {opt.label}
                                </Button>
                              );
                            })}
                          </div>

                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            {physicalRows.map((row) => {
                              const currentTarget = curWinToMacMap[row.key];
                              return (
                                <div
                                  key={row.key}
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    justifyContent: "space-between",
                                    gap: 8,
                                    flexWrap: "wrap",
                                  }}
                                >
                                  <div
                                    style={{
                                      display: "flex",
                                      alignItems: "center",
                                      gap: 6,
                                      minWidth: 120,
                                    }}
                                  >
                                    <span style={{ fontSize: 12, fontWeight: 600, color: "var(--text-strong)" }}>
                                      {row.keyLabel}
                                    </span>
                                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                      {row.posHint}
                                    </span>
                                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>→</span>
                                  </div>
                                  <div
                                    style={{
                                      display: "flex",
                                      flex: 1,
                                      minWidth: 230,
                                      gap: 4,
                                      padding: 2,
                                      borderRadius: 7,
                                      background: "var(--bg-muted, rgba(128,128,128,0.10))",
                                    }}
                                  >
                                    {macTargetOptions.map((opt) => {
                                      const selected = currentTarget === opt.target;
                                      return (
                                        <Button
                                          key={opt.target}
                                          type="button"
                                          aria-pressed={selected}
                                          variant="ghost"
                                          size="xs"
                                          className="ku-pref-choice"
                                          onClick={() => {
                                            triggerHapticSafe("light");
                                            updateStagePrefs({
                                              winToMacModifierMap: {
                                                ...curWinToMacMap,
                                                [row.key]: opt.target,
                                              },
                                            });
                                          }}
                                        >
                                          {opt.label}
                                        </Button>
                                      );
                                    })}
                                  </div>
                                </div>
                              );
                            })}
                          </div>

                          {hasDuplicates && (
                            <div style={{ fontSize: 11, color: "#d97706", lineHeight: 1.4 }}>
                              {t("stage.prefWinToMacDuplicateWarn")}
                            </div>
                          )}

                          <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                            {t(activeHintKey)}
                          </div>
                        </div>
                      );
                    })()}

                    <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                      {!isWebControllerRuntime() && (
                        <label style={desktopToggleTileStyle}>
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("stage.prefSystemKeyGrabTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {t("stage.prefSystemKeyGrabDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={stagePrefs.captureSystemShortcuts}
                            onCheckedChange={(checked) =>
                              updateStagePrefs({ captureSystemShortcuts: checked })
                            }
                          />
                        </label>
                      )}

                      {!isWebControllerRuntime() && (
                        <label
                          style={{
                            ...desktopToggleTileStyle,
                            opacity: stagePrefs.captureSystemShortcuts ? 1 : 0.55,
                            cursor: stagePrefs.captureSystemShortcuts ? "pointer" : "not-allowed",
                          }}
                        >
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("stage.prefCaptureBareModifiersTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {t("stage.prefCaptureBareModifiersDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={Boolean(stagePrefs.captureBareModifiers)}
                            disabled={!stagePrefs.captureSystemShortcuts}
                            onCheckedChange={(checked) =>
                              updateStagePrefs({ captureBareModifiers: checked })
                            }
                          />
                        </label>
                      )}

                      <label style={desktopToggleTileStyle}>
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("stage.prefTrackpadPassthroughTitle")}
                          </div>
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {t("stage.prefTrackpadPassthroughDesc")}
                          </div>
                        </div>
                        <Switch
                          checked={stagePrefs.trackpadGesturePassthrough}
                          onCheckedChange={(checked) =>
                            updateStagePrefs({ trackpadGesturePassthrough: checked })
                          }
                        />
                      </label>

                      <label style={desktopToggleTileStyle}>
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("stage.prefDoubleTapCtrlTitle")}
                          </div>
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {t("stage.prefDoubleTapCtrlDesc")}
                          </div>
                        </div>
                        <Switch
                          checked={stagePrefs.doubleTapCtrlUnlock}
                          onCheckedChange={(checked) => updateStagePrefs({ doubleTapCtrlUnlock: checked })}
                        />
                      </label>

                      <label style={desktopToggleTileStyle}>
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("stage.prefDoubleTapEscTitle")}
                          </div>
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {t("stage.prefDoubleTapEscDesc")}
                          </div>
                        </div>
                        <Switch
                          checked={stagePrefs.doubleTapEscExit}
                          onCheckedChange={(checked) => updateStagePrefs({ doubleTapEscExit: checked })}
                        />
                      </label>
                    </div>

                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        gap: 5,
                        padding: "8px 10px",
                        borderRadius: 9,
                        background: "var(--bg-elevated)",
                        border: "1px solid var(--border-subtle)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <span style={{ fontSize: 12, fontWeight: 600 }}>
                          {t("stage.prefDoubleTapIntervalLabel")}
                        </span>
                        <span style={{ fontSize: 11.5, fontVariantNumeric: "tabular-nums", color: "var(--accent-text)", fontWeight: 700 }}>
                          {stagePrefs.doubleTapIntervalMs} ms
                        </span>
                      </div>
                      <Slider
                        aria-label={t("stage.prefDoubleTapIntervalLabel")}
                        min={200}
                        max={500}
                        step={10}
                        value={[stagePrefs.doubleTapIntervalMs]}
                        onValueChange={([next]) =>
                          updateStagePrefs({
                            doubleTapIntervalMs: next,
                            customIntervalAdjusted: true,
                          })
                        }
                        style={{ width: "100%" }}
                      />
                    </div>

                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("stage.prefSpaceHandPanTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                          {t("stage.prefSpaceHandPanDesc")}
                        </div>
                      </div>
                      <Switch
                        checked={stagePrefs.spacebarHandPan}
                        onCheckedChange={(checked) => updateStagePrefs({ spacebarHandPan: checked })}
                      />
                    </label>
                  </Card>

                  {!isWebControllerRuntime() && (
                    <Card
                      id="sec-general-bosskey"
                      data-settings-anchor="sec-general-bosskey"
                      data-flash={flashingAnchor === "sec-general-bosskey" ? "true" : undefined}
                      className="overflow-visible p-5 shadow-none"
                      style={{ display: "flex", flexDirection: "column", gap: 11 }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 10, flexWrap: "wrap" }}>
                        <div style={{ display: "flex", alignItems: "center", gap: 8, minWidth: 0 }}>
                          <EyeOff size={15} style={{ color: "var(--accent-text)", flexShrink: 0 }} />
                          <div style={{ minWidth: 0 }}>
                            <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                              <span style={{ fontSize: 13.5, fontWeight: 700, color: "var(--text-strong)" }}>
                                {t("bossKey.sectionTitle")}
                              </span>
                              {bossKeyEnabled && bossKeyStatus && (
                                <Badge variant={bossKeyStatus.registered ? "secondary" : "destructive"}>
                                  {bossKeyStatus.registered
                                    ? t("bossKey.statusActive")
                                    : bossKeyStatus.errorCode === "hotkey_conflict"
                                    ? t("bossKey.statusConflict")
                                    : bossKeyStatus.errorCode === "wayland_unsupported"
                                    ? t("bossKey.statusWayland")
                                    : t("bossKey.statusInactive")}
                                </Badge>
                              )}
                            </div>
                            <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                              {t("bossKey.sectionDesc")}
                            </div>
                          </div>
                        </div>
                        <Switch
                          checked={bossKeyEnabled}
                          onCheckedChange={(checked) =>
                            void handleSaveBossKeyPrefs({ bossKeyEnabled: checked })
                          }
                        />
                      </div>

                      <div
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 10,
                          flexWrap: "wrap",
                          padding: "9px 11px",
                          borderRadius: 9,
                          background: "var(--bg-elevated)",
                          border: "1px solid var(--border-subtle)",
                        }}
                      >
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("bossKey.shortcutLabel")}
                          </div>
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {bossKeyRecording
                              ? t("bossKey.recorderPrompt")
                              : t("bossKey.recorderIdleHint")}
                          </div>
                        </div>
                        <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                          <Button
                            type="button"
                            variant={bossKeyRecording ? "default" : "outline"}
                            size="sm"
                            style={{
                              minWidth: 148,
                              fontFamily: "ui-monospace, SFMono-Regular, monospace",
                            }}
                            onClick={(e) => {
                              if (bossKeyRecording) {
                                handleStopBossKeyRecording();
                              } else {
                                e.currentTarget.focus();
                                handleStartBossKeyRecording();
                              }
                            }}
                            onBlur={() => handleStopBossKeyRecording()}
                          >
                            {bossKeyRecording
                              ? t("bossKey.recorderListening")
                              : bossKeyStatus?.shortcut || bossKeyShortcut}
                          </Button>
                          <Button
                            type="button"
                            variant="outline"
                            size="sm"
                            disabled={
                              !bossKeyEnabled ||
                              (bossKeyStatus != null && !bossKeyStatus.registered)
                            }
                            onClick={() => {
                              void remoteApi.triggerBossKey().catch(() => {});
                            }}
                          >
                            {t("bossKey.testBtn")}
                          </Button>
                        </div>
                      </div>

                      {bossKeyEnabled &&
                        bossKeyStatus &&
                        !bossKeyStatus.registered &&
                        bossKeyStatus.errorCode && (
                          <div
                            role="alert"
                            className="rounded-lg border border-[var(--destructive-border)] bg-[var(--destructive-soft)] px-3 py-2 text-xs text-destructive"
                          >
                            {bossKeyStatus.errorCode === "hotkey_conflict"
                              ? t("bossKey.errConflict")
                              : bossKeyStatus.errorCode === "wayland_unsupported"
                              ? t("bossKey.errWayland")
                              : bossKeyStatus.errorCode === "hotkey_backend_unavailable"
                              ? t("bossKey.errBackendUnavailable")
                              : bossKeyStatus.errorCode === "hotkey_backend_timeout"
                              ? t("bossKey.errBackendTimeout")
                              : bossKeyStatus.errorCode === "shortcut_requires_modifier"
                              ? t("bossKey.errRequiresModifier")
                              : bossKeyStatus.errorCode === "unsupported_shortcut_key"
                              ? t("bossKey.errUnsupportedKey")
                              : bossKeyStatus.errorCode}
                          </div>
                        )}

                      <div className="kr-settings-toggle-grid" style={desktopToggleGridStyle}>
                        <label style={desktopToggleTileStyle}>
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("bossKey.muteAudioTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {t("bossKey.muteAudioDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={bossKeyMuteAudio}
                            onCheckedChange={(checked) =>
                              void handleSaveBossKeyPrefs({ bossKeyMuteAudio: checked })
                            }
                          />
                        </label>

                        <label style={desktopToggleTileStyle}>
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("bossKey.hideTrayTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                              {t("bossKey.hideTrayDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={bossKeyHideTray}
                            onCheckedChange={(checked) =>
                              void handleSaveBossKeyPrefs({ bossKeyHideTray: checked })
                            }
                          />
                        </label>
                      </div>
                    </Card>
                  )}
                </>
              )}
            </>
          )}

          {/* ================= 4B. DISPLAY & NETWORK (Clean Core) ================= */}
          {activeMenu === "display" && (
            <>
              {(isWinDesktop || isMacDesktop) && agentHostStatus?.supported && (vddStatus === null || vddStatus.supported) && (
                <Card
                  id="sec-display-virtual"
                  data-settings-anchor="sec-display-virtual"
                  data-flash={flashingAnchor === "sec-display-virtual" ? "true" : undefined}
                  className="overflow-visible p-5 shadow-none"
                  style={{ display: "flex", flexDirection: "column", gap: 10 }}
                >
                  {vddStatus === null ? (
                    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      <span style={{ fontSize: 14, fontWeight: 700 }}>{t("kuku.headlessVddTitle")}</span>
                      <span style={{ fontSize: 12, color: "var(--text-muted)" }}>{t("hostTotp.loading")}</span>
                    </div>
                  ) : (
                    <>
                            <div
                              style={{
                                marginTop: 6,
                                paddingTop: 10,
                                borderTop: "1px solid var(--border-subtle, rgba(255,255,255,0.08))",
                                display: "flex",
                                flexDirection: "column",
                                gap: 8,
                              }}
                            >
                                <div
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    justifyContent: "space-between",
                                    gap: 8,
                                    flexWrap: "wrap",
                                  }}
                                >
                                  <span style={{ fontSize: 12.5, fontWeight: 700 }}>
                                    {t("kuku.headlessVddTitle")}
                                  </span>
                                  <span
                                    className={`kr-status-pill ${vddStatus.status_code === "ready" ? "online" : ""}`}
                                    style={{ fontSize: 10.5 }}
                                  >
                                    {vddStatus.status_code === "ready"
                                      ? t("kuku.headlessVddStatusReady")
                                      : vddStatus.status_code === "os_too_old"
                                      ? t("kuku.headlessVddStatusOsTooOld")
                                      : vddStatus.status_code === "driver_disabled"
                                      ? t("kuku.headlessVddStatusDisabled")
                                      : t("kuku.headlessVddStatusMissing")}
                                  </span>
                                </div>
                                <div
                                  style={{
                                    fontSize: 11.5,
                                    color: "var(--text-muted)",
                                    lineHeight: 1.5,
                                  }}
                                >
                                  {t("kuku.headlessVddDesc")}
                                </div>
                                <div
                                  style={{
                                    fontSize: 11,
                                    color: "var(--text-secondary)",
                                    padding: "6px 8px",
                                    borderRadius: 7,
                                    background: "var(--bg-elevated)",
                                    border: "1px solid var(--border-subtle)",
                                    lineHeight: 1.5,
                                  }}
                                >
                                  {t("kuku.headlessVddDiagSummary", {
                                    phys: vddStatus.physical_display_count,
                                    virt: vddStatus.virtual_display_count,
                                    gpu: vddStatus.preferred_gpu || "default",
                                  })}
                                  {vddStatus.driver_name ? ` · ${vddStatus.driver_name}` : ""}
                                  {vddStatus.basic_display_only
                                    ? ` · ${t("kuku.headlessVddBasicDisplayWarn")}`
                                    : ""}
                                </div>
                                <label style={desktopToggleTileStyle}>
                                  <div style={{ minWidth: 0 }}>
                                    <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                                      {t("kuku.headlessVddAutoToggleTitle")}
                                    </div>
                                    <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                      {t("kuku.headlessVddAutoToggleDesc")}
                                    </div>
                                  </div>
                                  <Switch
                                    disabled={vddBusy}
                                    checked={vddStatus.headless_auto_enabled}
                                    onCheckedChange={(checked) => {
                                      const next = checked;
                                      setVddBusy(true);
                                      setVddMsg(null);
                                      void remoteApi
                                        .setHeadlessVirtualDisplayPref(next)
                                        .then((st) => {
                                          setVddStatus(st);
                                          onRefreshAgentStatus();
                                        })
                                        .catch((err: unknown) => {
                                          setVddMsg(String(err));
                                        })
                                        .finally(() => setVddBusy(false));
                                    }}
                                  />
                                </label>
                                <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                                  {vddStatus.virtual_display_count === 0 &&
                                    ([
                                      { key: "1080p" as const, label: "1080p" },
                                      { key: "1440p" as const, label: "2K" },
                                      { key: "2160p" as const, label: "4K" },
                                    ] as const).map((p) => (
                                      <Button
                                        key={p.key}
                                        type="button"
                                        size="xs"
                                        variant={vddPresetKey === p.key ? "default" : "outline"}
                                        disabled={vddBusy}
                                        onClick={() => setVddPresetKey(p.key)}
                                      >
                                        {p.label}
                                      </Button>
                                    ))}
                                  {isMacDesktop && vddStatus.virtual_display_count === 0 && (
                                    <Button
                                      type="button"
                                      size="xs"
                                      variant={vddHiDpi ? "default" : "outline"}
                                      disabled={vddBusy}
                                      onClick={() => setVddHiDpi((v) => !v)}
                                    >
                                      HiDPI {vddHiDpi ? "ON" : "OFF"}
                                    </Button>
                                  )}
                                </div>
                                <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                                  {isWinDesktop && vddStatus.status_code !== "ready" && (
                                    <Button
                                      type="button"
                                      size="sm"
                                      disabled={vddBusy || !vddStatus.os_compatible}
                                      onClick={() => {
                                        setVddBusy(true);
                                        setVddMsg(null);
                                        void remoteApi
                                          .prepareLocalVirtualDisplayDriver(false)
                                          .then((st) => {
                                            setVddStatus(st);
                                            setVddMsg(t("kuku.headlessVddDriverReadyToast"));
                                            onRefreshAgentStatus();
                                          })
                                          .catch((err: unknown) => {
                                            setVddMsg(String(err));
                                          })
                                          .finally(() => setVddBusy(false));
                                      }}
                                    >
                                      {t("kuku.headlessVddInstallDriverBtn")}
                                    </Button>
                                  )}
                                  <Button
                                    type="button"
                                    variant={vddStatus.virtual_display_count > 0 ? "outline" : "default"} size="sm"
                                    disabled={vddBusy || !vddStatus.os_compatible}
                                    onClick={() => {
                                      const wantActive = vddStatus.virtual_display_count === 0;
                                      const presetDims =
                                        vddPresetKey === "2160p"
                                          ? { width: 3840, height: 2160, label: "4K" }
                                          : vddPresetKey === "1440p"
                                          ? { width: 2560, height: 1440, label: "2K" }
                                          : { width: 1920, height: 1080, label: "1080p" };
                                      setVddBusy(true);
                                      setVddMsg(null);
                                      void remoteApi
                                        .setLocalVirtualDisplayActive(
                                          wantActive,
                                          wantActive
                                            ? {
                                                width: presetDims.width,
                                                height: presetDims.height,
                                                hiDpi: isMacDesktop ? vddHiDpi : false,
                                              }
                                            : undefined
                                        )
                                        .then((st) => {
                                          setVddStatus(st);
                                          setVddMsg(
                                            wantActive
                                              ? t("kuku.headlessVddActivatedToast", {
                                                  res: `${presetDims.width}×${presetDims.height}`,
                                                })
                                              : t("kuku.headlessVddRemovedToast")
                                          );
                                          onRefreshAgentStatus();
                                        })
                                        .catch((err: unknown) => {
                                          setVddMsg(String(err));
                                        })
                                        .finally(() => setVddBusy(false));
                                    }}
                                  >
                                    {vddStatus.virtual_display_count > 0
                                      ? t("kuku.headlessVddDeactivateBtn")
                                      : t("kuku.headlessVddActivateBtn", {
                                          res:
                                            vddPresetKey === "2160p"
                                              ? "4K"
                                              : vddPresetKey === "1440p"
                                              ? "2K"
                                              : "1080p",
                                        })}
                                  </Button>
                                  <Button
                                    type="button"
                                    variant="outline" size="sm"
                                    disabled={vddBusy}
                                    onClick={() => {
                                      setVddBusy(true);
                                      setVddMsg(null);
                                      void remoteApi
                                        .getVirtualDisplayHostStatus()
                                        .then((st) => setVddStatus(st))
                                        .catch((err: unknown) => setVddMsg(String(err)))
                                        .finally(() => setVddBusy(false));
                                    }}
                                  >
                                    {t("kuku.headlessVddRefreshBtn")}
                                  </Button>
                                </div>
                                {vddMsg && (
                                  <div
                                    style={{
                                      fontSize: 11.5,
                                      color: "var(--accent-primary, #6366f1)",
                                      fontWeight: 500,
                                    }}
                                  >
                                    {vddMsg}
                                  </div>
                                )}
                            </div>
                    </>
                  )}
                </Card>
              )}

            <Card
              id="sec-display-stage"
              data-settings-anchor="sec-display-stage"
              data-flash={flashingAnchor === "sec-display-stage" ? "true" : undefined}
              className="overflow-visible p-5 shadow-none"
              style={{ display: "flex", flexDirection: "column", gap: 12 }}
            >
                  <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                    {t("desk.secDisplayStage")}
                  </div>

                  <label
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      cursor: "pointer",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("stage.prefKeepConnOnExitTitle")}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                        {t("stage.prefKeepConnOnExitDesc")}
                      </div>
                    </div>
                    <Switch
                      checked={stagePrefs.keepConnectionOnStageExit}
                      onCheckedChange={(checked) =>
                        updateStagePrefs({ keepConnectionOnStageExit: checked })
                      }
                    />
                  </label>


                  {isMobile && !isWebControllerRuntime() && (
                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("stage.prefMobileAutoPipTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("stage.prefMobileAutoPipDesc")}
                        </div>
                      </div>
                      <Switch
                        checked={stagePrefs.mobileAutoPipOnBackground}
                        onCheckedChange={(checked) =>
                          updateStagePrefs({ mobileAutoPipOnBackground: checked })
                        }
                      />
                    </label>
                  )}

                  {isMobile && (() => {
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
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("kuku.mobileDefaultOrientTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("kuku.mobileDefaultOrientDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("kuku.mobileDefaultOrientTitle")}
                          style={{
                            display: "grid",
                            gridTemplateColumns: "repeat(2, minmax(0, 1fr))",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {orientOptions.map((opt) => {
                            const active = currentOrientMode === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active} variant="ghost" size="sm" className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    mobileDefaultOrientation: opt.mode,
                                  });
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}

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
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("kuku.imeShortcutBarTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("kuku.imeShortcutBarDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("kuku.imeShortcutBarTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {imeBarOptions.map((opt) => {
                            const active = currentImeBarMode === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active} variant="ghost" size="sm" className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    mobileImeShortcutBarMode: opt.mode,
                                  } as Partial<StageShortcutPreferences>);
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}

                  {(() => {
                    const currentLongPress = stagePrefs.mobileLongPressAction ?? "right_click";
                    const longPressOpts: Array<{ mode: "right_click" | "drag"; label: string }> = [
                      { mode: "right_click", label: t("kuku.longPressRightClick") },
                      { mode: "drag", label: t("kuku.longPressDrag") },
                    ];
                    return (
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("kuku.longPressActionTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("kuku.longPressActionDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("kuku.longPressActionTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {longPressOpts.map((opt) => {
                            const active = currentLongPress === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active} variant="ghost" size="sm" className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    mobileLongPressAction: opt.mode,
                                  });
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}

                  {isMobile && (
                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("kuku.ptrAccelTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("kuku.ptrAccelDesc")}
                        </div>
                      </div>
                      <Switch
                        checked={stagePrefs.mobilePointerAcceleration === true}
                        onCheckedChange={(checked) => {
                          triggerHapticSafe("light");
                          updateStagePrefs({ mobilePointerAcceleration: checked });
                        }}
                      />
                    </label>
                  )}

                  {isMobile && (() => {
                    const draftCanonicalCombo = buildRemoteComboString(
                      draftComboMods,
                      draftComboKey
                    );
                    const draftChordDisplay = draftCanonicalCombo
                      ? formatRemoteComboForDisplay(draftCanonicalCombo, false)
                      : "";
                    const draftComboDuplicate = Boolean(
                      draftCanonicalCombo &&
                        stagePrefs.customRemoteCombos.some(
                          (item) => item.combo === draftCanonicalCombo
                        )
                    );
                    return (
                      <div
                        style={{
                          display: "flex",
                          flexDirection: "column",
                          gap: 8,
                          paddingTop: 4,
                        }}
                      >
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("kuku.customCombosTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("kuku.customCombosDesc")}
                          </div>
                        </div>

                        {stagePrefs.customRemoteCombos.length === 0 ? (
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {t("kuku.customCombosEmpty")}
                          </div>
                        ) : (
                          <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                            {stagePrefs.customRemoteCombos.map((item) => {
                              const chord = formatRemoteComboForDisplay(item.combo, false);
                              const title = item.label.trim() || chord;
                              return (
                                <div
                                  key={item.id}
                                  style={{
                                    display: "flex",
                                    alignItems: "center",
                                    justifyContent: "space-between",
                                    gap: 8,
                                    padding: "6px 8px",
                                    borderRadius: 8,
                                    background: "var(--bg-subbox)",
                                    border: "1px solid var(--border-subtle)",
                                  }}
                                >
                                  <div
                                    style={{
                                      minWidth: 0,
                                      display: "flex",
                                      alignItems: "center",
                                      gap: 8,
                                      flexWrap: "wrap",
                                    }}
                                  >
                                    <span
                                      style={{
                                        fontSize: 12,
                                        fontWeight: 600,
                                        overflow: "hidden",
                                        textOverflow: "ellipsis",
                                        whiteSpace: "nowrap",
                                      }}
                                    >
                                      {title}
                                    </span>
                                    {title !== chord && (
                                      <Badge variant="secondary" style={{ fontSize: 10.5 }}>
                                        {chord}
                                      </Badge>
                                    )}
                                  </div>
                                  <Button
                                    type="button"
                                    variant="ghost"
                                    size="sm"
                                    aria-label={t("kuku.customCombosDeleteAria")}
                                    style={{ width: 26, height: 26, padding: 0, flexShrink: 0 }}
                                    onClick={() => {
                                      triggerHapticSafe("light");
                                      updateStagePrefs({
                                        customRemoteCombos: deleteCustomRemoteCombo(
                                          stagePrefs.customRemoteCombos,
                                          item.id
                                        ),
                                      });
                                    }}
                                  >
                                    <X size={14} />
                                  </Button>
                                </div>
                              );
                            })}
                          </div>
                        )}

                        {stagePrefs.customRemoteCombos.length >= MAX_CUSTOM_REMOTE_COMBOS ? (
                          <div style={{ fontSize: 11, color: "var(--text-muted)" }}>
                            {t("kuku.customCombosLimitHint", { max: MAX_CUSTOM_REMOTE_COMBOS })}
                          </div>
                        ) : (
                          <div
                            style={{
                              display: "flex",
                              flexDirection: "column",
                              gap: 8,
                              padding: 8,
                              borderRadius: 8,
                              background: "var(--bg-subbox)",
                              border: "1px solid var(--border-subtle)",
                            }}
                          >
                            <div
                              style={{
                                display: "grid",
                                gridTemplateColumns: "repeat(4, minmax(0, 1fr))",
                                gap: 6,
                              }}
                            >
                              {(
                                [
                                  { key: "ctrl", label: "Ctrl" },
                                  { key: "shift", label: "Shift" },
                                  { key: "alt", label: "Alt" },
                                  { key: "meta", label: "Win/\u2318" },
                                ] as const
                              ).map((mod) => {
                                const active = draftComboMods[mod.key];
                                return (
                                  <Button
                                    key={mod.key}
                                    type="button"
                                    variant={active ? "default" : "outline"}
                                    size="sm"
                                    aria-pressed={active}
                                    style={{ height: 30, fontSize: 11.5 }}
                                    onClick={() => {
                                      triggerHapticSafe("light");
                                      setDraftComboMods((prev) => ({
                                        ...prev,
                                        [mod.key]: !prev[mod.key],
                                      }));
                                    }}
                                  >
                                    {mod.label}
                                  </Button>
                                );
                              })}
                            </div>
                            <div
                              style={{
                                display: "grid",
                                gridTemplateColumns: "110px minmax(0, 1fr)",
                                gap: 6,
                              }}
                            >
                              <KrSelect
                                value={draftComboKey}
                                ariaLabel={t("kuku.customCombosTitle")}
                                style={{ width: "100%", height: 34 }}
                                options={CUSTOM_REMOTE_COMBO_KEY_OPTIONS.map((opt) => ({
                                  value: opt.token,
                                  label: opt.label,
                                }))}
                                onChange={(val) => {
                                  if (val) setDraftComboKey(val);
                                }}
                              />
                              <Input
                                value={draftComboLabel}
                                maxLength={MAX_CUSTOM_REMOTE_COMBO_LABEL_LEN}
                                placeholder={t("kuku.customCombosNamePlaceholder")}
                                onChange={(e) => setDraftComboLabel(e.target.value)}
                                style={{ height: 34, fontSize: 12 }}
                              />
                            </div>
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: 8,
                              }}
                            >
                              <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                {draftChordDisplay}
                              </span>
                              <Button
                                type="button"
                                size="sm"
                                disabled={!draftCanonicalCombo || draftComboDuplicate}
                                style={{ height: 30, fontSize: 11.5 }}
                                onClick={() => {
                                  if (!draftCanonicalCombo || draftComboDuplicate) return;
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    customRemoteCombos: upsertCustomRemoteCombo(
                                      stagePrefs.customRemoteCombos,
                                      {
                                        label: draftComboLabel,
                                        combo: draftCanonicalCombo,
                                      }
                                    ),
                                  });
                                  setDraftComboLabel("");
                                }}
                              >
                                <Plus size={13} />
                                {t("kuku.customCombosAddBtn")}
                              </Button>
                            </div>
                          </div>
                        )}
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
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("kuku.imeShortcutBarStyleTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("kuku.imeShortcutBarStyleDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("kuku.imeShortcutBarStyleTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {imeStyleOptions.map((opt) => {
                            const active = currentImeBarStyle === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active}
                                variant="ghost"
                                size="sm"
                                className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    mobileImeShortcutBarStyle: opt.mode,
                                  });
                                }}
                              >
                                {opt.label}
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
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("kuku.pcKbdLayoutTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("kuku.pcKbdLayoutDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("kuku.pcKbdLayoutTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {pcLayoutOptions.map((opt) => {
                            const active = currentPcLayout === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active}
                                variant="ghost"
                                size="sm"
                                className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    mobilePcKeyboardLayout: opt.mode,
                                  });
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}

                  {(() => {
                    const currentTopBarMode: StageTopBarMode =
                      stagePrefs.stageTopBarMode ?? "auto";
                    const topBarOptions: Array<{
                      mode: StageTopBarMode;
                      label: string;
                    }> = [
                      { mode: "auto", label: t("stage.topBarModeAuto") },
                      { mode: "pinned", label: t("stage.topBarModePinned") },
                      { mode: "auto_hide", label: t("stage.topBarModeAutoHide") },
                      { mode: "locked_hidden", label: t("stage.topBarModeLockedHidden") },
                    ];
                    return (
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {isMobile
                              ? t("kuku.mobileTopHudModeTitle")
                              : t("stage.topBarModeLabel")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {isMobile
                              ? t("kuku.mobileTopHudModeDesc")
                              : t("stage.topBarModeDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={
                            isMobile
                              ? t("kuku.mobileTopHudModeTitle")
                              : t("stage.topBarModeLabel")
                          }
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {topBarOptions.map((opt) => {
                            const active = currentTopBarMode === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active} variant="ghost" size="sm" className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  if (opt.mode === "locked_hidden") {
                                    const { patch } = computeToggleLockHideTopBarPatch(
                                      stagePrefs,
                                      !isMobile
                                    );
                                    updateStagePrefs(patch);
                                  } else {
                                    updateStagePrefs({ stageTopBarMode: opt.mode });
                                  }
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}

                  {!isNativeMobilePlatform && !isWebControllerRuntime() && (() => {
                    const currentWindowMode: DesktopStageWindowMode =
                      stagePrefs.desktopStageWindowMode ?? "tabs";
                    const windowModeOptions: Array<{
                      mode: DesktopStageWindowMode;
                      label: string;
                    }> = [
                      { mode: "tabs", label: t("stage.desktopWindowModeTabs") },
                      { mode: "separate", label: t("stage.desktopWindowModeSeparate") },
                    ];
                    return (
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("stage.desktopWindowModeTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("stage.desktopWindowModeDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("stage.desktopWindowModeTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {windowModeOptions.map((opt) => {
                            const active = currentWindowMode === opt.mode;
                            return (
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active}
                                variant="ghost"
                                size="sm"
                                className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({ desktopStageWindowMode: opt.mode });
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                        <label style={desktopToggleTileStyle}>
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("stage.desktopSeparateWindowTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                              {t("stage.desktopSeparateWindowDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={stagePrefs.desktopSeparateStageWindow}
                            onCheckedChange={(checked) => {
                              triggerHapticSafe("light");
                              updateStagePrefs({ desktopSeparateStageWindow: checked });
                            }}
                          />
                        </label>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("stage.desktopMultiDisplayOpenModeTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("stage.desktopMultiDisplayOpenModeDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("stage.desktopMultiDisplayOpenModeTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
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
                              <Button
                                key={opt.mode}
                                type="button"
                                aria-pressed={active}
                                variant="ghost"
                                size="sm"
                                className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({ desktopMultiDisplayOpenMode: opt.mode });
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}

                  {!isNativeMobilePlatform && (() => {
                    const currentFitTarget: FitWindowDisplayTarget =
                      stagePrefs.fitWindowDisplayTarget ?? "physical";
                    return (
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <label style={desktopToggleTileStyle}>
                          <div style={{ minWidth: 0 }}>
                            <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                              {t("settings.defaultFitWindowOnConnectTitle")}
                            </div>
                            <div style={{ fontSize: 11, color: "var(--text-muted)", lineHeight: 1.45 }}>
                              {t("settings.defaultFitWindowOnConnectDesc")}
                            </div>
                          </div>
                          <Switch
                            checked={Boolean(stagePrefs.defaultFitWindowResolutionOnConnect)}
                            onCheckedChange={(checked) => {
                              triggerHapticSafe("light");
                              updateStagePrefs({ defaultFitWindowResolutionOnConnect: checked });
                            }}
                          />
                        </label>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("stage.fitWindowDisplayTargetTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("stage.fitWindowDisplayTargetDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("stage.fitWindowDisplayTargetTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          <Button
                            type="button"
                            aria-pressed={currentFitTarget === "physical"}
                            variant="ghost"
                            size="sm"
                            className="ku-pref-choice"
                            onClick={() => {
                              triggerHapticSafe("light");
                              updateStagePrefs({ fitWindowDisplayTarget: "physical" });
                            }}
                          >
                            {t("stage.fitWindowDisplayTargetPhysical")}
                          </Button>
                          <Button
                            type="button"
                            aria-pressed={currentFitTarget === "virtual_experimental"}
                            variant="ghost"
                            size="sm"
                            className="ku-pref-choice"
                            style={{ display: "inline-flex", alignItems: "center", gap: 6 }}
                            onClick={() => {
                              triggerHapticSafe("light");
                              updateStagePrefs({ fitWindowDisplayTarget: "virtual_experimental" });
                            }}
                          >
                            <span>{t("stage.fitWindowDisplayTargetVirtual")}</span>
                            <Badge
                              variant="secondary"
                              style={{ fontSize: 10, padding: "1px 5px", lineHeight: 1.2 }}
                            >
                              {t("stage.fitWindowDisplayTargetExperimentalBadge")}
                            </Badge>
                          </Button>
                        </div>
                      </div>
                    );
                  })()}

                  <div className="flex flex-col gap-3 border-t border-border/60 pt-3">
                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ display: "flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("kuku.globalDataSaverTitle")}
                          </span>
                          {globalDataSaver && (
                            <Badge variant="secondary" style={{ fontSize: 10, padding: "1px 5px" }}>
                              {t("stage.dataSaverIdleZeroBadge")}
                            </Badge>
                          )}
                        </div>
                        <div
                          style={{
                            fontSize: 11,
                            color: "var(--text-muted)",
                            marginTop: 2,
                            lineHeight: 1.45,
                          }}
                        >
                          {globalDataSaver
                            ? t("kuku.globalDataSaverDescOn")
                            : t("kuku.globalDataSaverDescOff")}
                        </div>
                      </div>
                      <Switch
                        aria-label={t("kuku.globalDataSaverTitle")}
                        checked={globalDataSaver}
                        onCheckedChange={handleToggleGlobalDataSaver}
                      />
                    </label>
                  </div>
                </Card>

              <Card
                id="sec-display-clipboard-audio"
                data-settings-anchor="sec-display-clipboard-audio"
                data-flash={flashingAnchor === "sec-display-clipboard-audio" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 12 }}
              >
                <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                  {t("desk.secDisplayClipboardAudio")}
                </div>
                  <label
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      cursor: "pointer",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("stage.smartClipPrefTitle")}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                        {t("stage.smartClipPrefDesc")}
                      </div>
                    </div>
                    <Switch
                      checked={stagePrefs.smartClipboardEnabled ?? true}
                      onCheckedChange={(checked) =>
                        updateStagePrefs({ smartClipboardEnabled: checked })
                      }
                    />
                  </label>

                  <label
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      cursor: "pointer",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("permCenter.clipFilesTitle")}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                        {t("permCenter.clipFilesDesc")}
                      </div>
                    </div>
                    <Switch
                      checked={Boolean(clipboardFileSyncEnabled)}
                      onCheckedChange={(checked) => {
                        triggerHapticSafe("light");
                        onChangeClipboardFileSyncEnabled?.(checked);
                      }}
                    />
                  </label>

                  <label
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      cursor: "pointer",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("stage.clipboardFilePromptPrefTitle")}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                        {t("stage.clipboardFilePromptPrefDesc")}
                      </div>
                    </div>
                    <Switch
                      checked={stagePrefs.clipboardFilePromptEnabled ?? true}
                      onCheckedChange={(checked) => {
                        triggerHapticSafe("light");
                        updateStagePrefs({ clipboardFilePromptEnabled: checked });
                      }}
                    />
                  </label>

                  {(stagePrefs.smartClipboardEnabled ?? true) && (() => {
                    const currentClipWin: SmartClipboardWindowMinutes =
                      stagePrefs.smartClipboardWindowMinutes ?? 5;
                    const clipWinOptions: Array<{
                      minutes: SmartClipboardWindowMinutes;
                      label: string;
                    }> = [
                      { minutes: 1, label: t("stage.smartClipWin1m") },
                      { minutes: 5, label: t("stage.smartClipWin5m") },
                      { minutes: 15, label: t("stage.smartClipWin15m") },
                      { minutes: 0, label: t("stage.smartClipWinUnlimited") },
                    ];
                    return (
                      <div style={{ display: "flex", flexDirection: "column", gap: 7 }}>
                        <div>
                          <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                            {t("stage.smartClipWindowTitle")}
                          </div>
                          <div
                            style={{
                              fontSize: 11,
                              color: "var(--text-muted)",
                              marginTop: 2,
                              lineHeight: 1.45,
                            }}
                          >
                            {t("stage.smartClipWindowDesc")}
                          </div>
                        </div>
                        <div
                          role="group"
                          aria-label={t("stage.smartClipWindowTitle")}
                          style={{
                            display: "flex",
                            gap: 6,
                            background: "var(--bg-subbox)",
                            padding: 3,
                            borderRadius: 8,
                            border: "1px solid var(--border-subtle)",
                          }}
                        >
                          {clipWinOptions.map((opt) => {
                            const active = currentClipWin === opt.minutes;
                            return (
                              <Button
                                key={opt.minutes}
                                type="button"
                                aria-pressed={active} variant="ghost" size="sm" className="ku-pref-choice"
                                onClick={() => {
                                  triggerHapticSafe("light");
                                  updateStagePrefs({
                                    smartClipboardWindowMinutes: opt.minutes,
                                  });
                                }}
                              >
                                {opt.label}
                              </Button>
                            );
                          })}
                        </div>
                      </div>
                    );
                  })()}

                  <div
                    style={{
                      borderTop: "1px solid var(--border-subtle)",
                      paddingTop: 12,
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                    }}
                  >
                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("pluginCatalog.micUplink.fieldEchoSuppress")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("pluginCatalog.micUplink.desc")}
                        </div>
                      </div>
                      <Switch
                        checked={corePeripheralPrefs.micEchoSuppression}
                        onCheckedChange={(checked) => {
                          triggerHapticSafe("light");
                          updateCorePeripheralPrefs({ micEchoSuppression: checked });
                        }}
                      />
                    </label>

                    <div
                      style={{
                        display: "flex",
                        flexWrap: "wrap",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 10,
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("pluginCatalog.gamepadVigem.fieldTargetProfile")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("pluginCatalog.gamepadVigem.desc")}
                        </div>
                      </div>
                      <div style={{ display: "flex", gap: 6 }}>
                        {(
                          [
                            { id: "x360" as const, label: t("pluginCatalog.gamepadVigem.profileX360") },
                            { id: "ds4" as const, label: t("pluginCatalog.gamepadVigem.profileDs4") },
                          ]
                        ).map((opt) => {
                          const active = corePeripheralPrefs.gamepadTargetProfile === opt.id;
                          return (
                            <Button
                              key={opt.id}
                              type="button"
                              size="xs"
                              variant={active ? "default" : "outline"}
                              aria-pressed={active}
                              onClick={() => {
                                triggerHapticSafe("light");
                                updateCorePeripheralPrefs({ gamepadTargetProfile: opt.id });
                              }}
                            >
                              {opt.label}
                            </Button>
                          );
                        })}
                      </div>
                    </div>

                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("pluginCatalog.gamepadVigem.fieldRumble")}
                        </div>
                      </div>
                      <Switch
                        checked={corePeripheralPrefs.gamepadRumbleEnabled}
                        onCheckedChange={(checked) => {
                          triggerHapticSafe("light");
                          updateCorePeripheralPrefs({ gamepadRumbleEnabled: checked });
                        }}
                      />
                    </label>

                    {/* Host Virtual Gamepad Driver Status & Live Physical Controller Tester (docs/31) */}
                    <div
                      style={{
                        borderRadius: 10,
                        border: "1px solid var(--border-subtle)",
                        background: "var(--bg-subtle)",
                        padding: "10px 12px",
                        display: "flex",
                        flexDirection: "column",
                        gap: 8,
                      }}
                    >
                      <div
                        style={{
                          display: "flex",
                          flexWrap: "wrap",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: 8,
                        }}
                      >
                        <div style={{ minWidth: 0 }}>
                          <div style={{ fontSize: 12, fontWeight: 600 }}>
                            {localGamepadDiag?.connected
                              ? t("pluginCatalog.gamepadVigem.localConnected", {
                                  name: `${localGamepadDiag.name}${
                                    localGamepadDiag.vendorId
                                      ? ` (${localGamepadDiag.vendorId.toString(16).padStart(4, "0").toUpperCase()}:${(
                                          localGamepadDiag.productId ?? 0
                                        )
                                          .toString(16)
                                          .padStart(4, "0")
                                          .toUpperCase()})`
                                      : ""
                                  }`,
                                })
                              : t("pluginCatalog.gamepadVigem.localDisconnected")}
                          </div>
                          {hostGamepadCaps && (
                            <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2 }}>
                              {hostGamepadCaps.backend === "vigem_x360"
                                ? t("pluginCatalog.gamepadVigem.hostReadyVigem", {
                                    slots: hostGamepadCaps.virtual_gamepad_slots,
                                  })
                                : hostGamepadCaps.backend === "vigem_missing"
                                  ? t("pluginCatalog.gamepadVigem.hostMissingVigem")
                                  : hostGamepadCaps.backend === "uinput_x360"
                                    ? t("pluginCatalog.gamepadVigem.hostReadyUinput")
                                    : hostGamepadCaps.backend === "macos_desktop_fallback"
                                      ? t("pluginCatalog.gamepadVigem.hostMacFallback")
                                      : t("pluginCatalog.gamepadVigem.hostStatusGeneric", {
                                          backend: hostGamepadCaps.backend,
                                        })}
                            </div>
                          )}
                        </div>
                        {hostGamepadCaps?.backend === "vigem_missing" && (
                          <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                            <Button
                              type="button"
                              size="xs"
                              variant="default"
                              disabled={
                                gamepadInstallStatus?.state === "downloading" ||
                                gamepadInstallStatus?.state === "verifying" ||
                                gamepadInstallStatus?.state === "installing"
                              }
                              onClick={() => void startLocalGamepadDriverInstall()}
                            >
                              {gamepadInstallStatus?.state === "downloading" ||
                              gamepadInstallStatus?.state === "verifying" ||
                              gamepadInstallStatus?.state === "installing"
                                ? t("pluginCatalog.gamepadVigem.installingBtn", {
                                    pct: gamepadInstallStatus.progress_pct,
                                  })
                                : t("pluginCatalog.gamepadVigem.oneClickInstallBtn")}
                            </Button>
                            <Button
                              type="button"
                              size="xs"
                              variant="outline"
                              onClick={() =>
                                void remoteApi
                                  .openExternalUrl(
                                    hostGamepadCaps.driver_download_url || VIGEMBUS_DOWNLOAD_URL
                                  )
                                  .catch(() => {})
                              }
                            >
                              {t("pluginCatalog.gamepadVigem.downloadVigem")}
                            </Button>
                            <Button
                              type="button"
                              size="xs"
                              variant="outline"
                              disabled={gamepadProbeBusy}
                              onClick={() => void refreshHostGamepadCaps(true)}
                            >
                              {t("pluginCatalog.gamepadVigem.redetectDriver")}
                            </Button>
                          </div>
                        )}
                      </div>

                      {gamepadInstallStatus &&
                        hostGamepadCaps?.backend === "vigem_missing" &&
                        gamepadInstallStatus.state !== "idle" && (
                          <div
                            style={{
                              display: "flex",
                              flexDirection: "column",
                              gap: 5,
                              paddingTop: 4,
                              borderTop: "1px dashed var(--border-subtle)",
                            }}
                          >
                            <div
                              style={{
                                fontSize: 11,
                                color:
                                  gamepadInstallStatus.state === "error"
                                    ? "var(--danger, #e5484d)"
                                    : "var(--text-secondary)",
                                display: "flex",
                                justifyContent: "space-between",
                                gap: 8,
                              }}
                            >
                              <span>
                                {gamepadInstallStatus.state === "downloading"
                                  ? t("pluginCatalog.gamepadVigem.stageDownloading")
                                  : gamepadInstallStatus.state === "verifying"
                                    ? t("pluginCatalog.gamepadVigem.stageVerifying")
                                    : gamepadInstallStatus.state === "installing"
                                      ? t("pluginCatalog.gamepadVigem.stageInstalling")
                                      : gamepadInstallStatus.state === "installed"
                                        ? t("pluginCatalog.gamepadVigem.stageInstalled")
                                        : t("pluginCatalog.gamepadVigem.stageError", {
                                            detail: gamepadInstallStatus.message,
                                          })}
                              </span>
                              {gamepadInstallStatus.progress_pct > 0 && (
                                <span>{gamepadInstallStatus.progress_pct}%</span>
                              )}
                            </div>
                            {(gamepadInstallStatus.state === "downloading" ||
                              gamepadInstallStatus.state === "verifying" ||
                              gamepadInstallStatus.state === "installing") && (
                              <div
                                style={{
                                  height: 5,
                                  borderRadius: 999,
                                  background: "var(--border-subtle)",
                                  overflow: "hidden",
                                }}
                              >
                                <div
                                  style={{
                                    height: "100%",
                                    width: `${Math.max(4, Math.min(100, gamepadInstallStatus.progress_pct))}%`,
                                    background: "var(--accent)",
                                    transition: "width 180ms ease",
                                  }}
                                />
                              </div>
                            )}
                          </div>
                        )}

                      {localGamepadDiag?.connected && (
                        <div
                          style={{
                            fontSize: 11,
                            fontFamily: "var(--font-mono, ui-monospace, monospace)",
                            color: "var(--text-secondary)",
                            display: "flex",
                            flexWrap: "wrap",
                            gap: "6px 12px",
                            paddingTop: 4,
                            borderTop: "1px dashed var(--border-subtle)",
                          }}
                        >
                          <span>
                            LS ({(localGamepadDiag.lx / 32767).toFixed(2)},{" "}
                            {(localGamepadDiag.ly / 32767).toFixed(2)})
                          </span>
                          <span>
                            RS ({(localGamepadDiag.rx / 32767).toFixed(2)},{" "}
                            {(localGamepadDiag.ry / 32767).toFixed(2)})
                          </span>
                          <span>
                            LT {Math.round((localGamepadDiag.lt / 65535) * 100)}% / RT{" "}
                            {Math.round((localGamepadDiag.rt / 65535) * 100)}%
                          </span>
                          <span>
                            {t("pluginCatalog.gamepadVigem.buttonsLabel", {
                              buttons:
                                formatGamepadButtons(localGamepadDiag.buttons).join(" + ") ||
                                t("pluginCatalog.gamepadVigem.buttonsNone"),
                            })}
                          </span>
                        </div>
                      )}
                    </div>
                  </div>
              </Card>

              <Card
                id="sec-display-codec"
                data-settings-anchor="sec-display-codec"
                data-flash={flashingAnchor === "sec-display-codec" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
              >
                <div
                  style={{
                    display: "flex",
                    flexWrap: "wrap",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 12,
                  }}
                >
                  <div style={{ flex: "1 1 200px", minWidth: 0 }}>
                    <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("stage.videoCodecLabel")}
                    </div>
                    <div
                      style={{
                        fontSize: 11.5,
                        color: "var(--text-muted)",
                        marginTop: 3,
                        lineHeight: 1.45,
                      }}
                    >
                      {t("stage.videoCodecAutoHint")}
                    </div>
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {(
                      [
                        { value: "auto", label: t("stage.videoCodecAuto") },
                        { value: "h264", label: t("stage.videoCodecH264") },
                        { value: "hevc", label: t("stage.videoCodecHevc") },
                        { value: "av1", label: t("stage.videoCodecAv1") },
                        { value: "vp9", label: t("stage.videoCodecVp9") },
                      ] as Array<{ value: PreferredVideoCodec; label: string }>
                    ).map((opt) => {
                      const active = globalPreferredCodec === opt.value;
                      return (
                        <Button
                          key={opt.value}
                          type="button"
                          size="xs"
                          variant={active ? "default" : "outline"}
                          aria-pressed={active}
                          onClick={() => {
                            const saved = savePreferredCodec(opt.value, null);
                            setGlobalPreferredCodec(saved);
                          }}
                        >
                          {opt.label}
                        </Button>
                      );
                    })}
                  </div>
                </div>
                <div
                  style={{
                    display: "flex",
                    flexWrap: "wrap",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 12,
                    borderTop: "1px solid var(--border)",
                    marginTop: 14,
                    paddingTop: 14,
                  }}
                >
                  <div style={{ flex: "1 1 200px", minWidth: 0 }}>
                    <div style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                      {t("stage.videoDecoderLabel")}
                    </div>
                    <div
                      style={{
                        fontSize: 11.5,
                        color: "var(--text-muted)",
                        marginTop: 3,
                        lineHeight: 1.45,
                      }}
                    >
                      {t("stage.videoDecoderHint")}
                    </div>
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                    {(
                      [
                        { value: "auto", label: t("stage.videoDecoderAuto") },
                        { value: "hardware", label: t("stage.videoDecoderHardware") },
                        { value: "software", label: t("stage.videoDecoderSoftware") },
                      ] as Array<{ value: VideoDecoderMode; label: string }>
                    ).map((opt) => {
                      const active = globalDecoderMode === opt.value;
                      return (
                        <Button
                          key={opt.value}
                          type="button"
                          size="xs"
                          variant={active ? "default" : "outline"}
                          aria-pressed={active}
                          onClick={() => {
                            const saved = saveVideoDecoderMode(opt.value, null);
                            setGlobalDecoderMode(saved);
                          }}
                        >
                          {opt.label}
                        </Button>
                      );
                    })}
                  </div>
                </div>

                {isWinDesktop && agentHostStatus?.supported && (
                  <div
                    style={{
                      display: "flex",
                      flexDirection: "column",
                      gap: 10,
                      marginTop: 14,
                      paddingTop: 14,
                      borderTop: "1px solid var(--border)",
                    }}
                  >
                    <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: 10 }}>
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("stage.winEncoderSectionTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("stage.winEncoderSectionDesc")}
                        </div>
                      </div>
                      <Button
                        type="button"
                        variant="outline"
                        size="sm"
                        disabled={winAdaptersLoading}
                        onClick={() => {
                          triggerHapticSafe("light");
                          void refreshWinVideoAdapters();
                        }}
                      >
                        {winAdaptersLoading ? t("stage.winEncoderRefreshing") : t("stage.winEncoderRefreshBtn")}
                      </Button>
                    </div>

                    <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                      {(
                        [
                          { id: "auto", label: t("stage.winEncoderBackendAuto") },
                          { id: "nvenc", label: t("stage.winEncoderBackendNvenc") },
                          { id: "mft", label: t("stage.winEncoderBackendMft") },
                          { id: "software", label: t("stage.winEncoderBackendSoftware") },
                        ] as Array<{ id: HostVideoEncoderBackendPref; label: string }>
                      ).map((opt) => {
                        const active = winEncoderPref.backend === opt.id;
                        return (
                          <Button
                            key={opt.id}
                            type="button"
                            size="sm"
                            variant={active ? "default" : "outline"}
                            disabled={winEncoderSaving}
                            onClick={() => {
                              triggerHapticSafe("light");
                              void updateWinEncoderPref({ backend: opt.id });
                            }}
                          >
                            {opt.label}
                          </Button>
                        );
                      })}
                    </div>

                    <div style={{ display: "flex", flexDirection: "column", gap: 6 }}>
                      <label
                        htmlFor="kuku-win-encoder-adapter-select"
                        style={{ fontSize: 11.5, fontWeight: 600, color: "var(--text-muted)" }}
                      >
                        {t("stage.winEncoderAdapterLabel")}
                      </label>
                      <select
                        id="kuku-win-encoder-adapter-select"
                        value={winEncoderPref.adapter_key ?? ""}
                        disabled={winEncoderSaving || winEncoderPref.backend === "software"}
                        onChange={(e) => {
                          const raw = e.target.value.trim();
                          void updateWinEncoderPref({ adapter_key: raw || null });
                        }}
                        style={{
                          width: "100%",
                          minHeight: 34,
                          borderRadius: 8,
                          border: "1px solid var(--border-subtle)",
                          background: "var(--bg-elevated, var(--background))",
                          color: "var(--text-strong, var(--foreground))",
                          padding: "0 10px",
                          fontSize: 12,
                        }}
                      >
                        <option value="">{t("stage.winEncoderAdapterAuto")}</option>
                        {winVideoAdapters.map((ad) => {
                          const vramLabel =
                            ad.dedicated_vram_mb >= 1024
                              ? `${(ad.dedicated_vram_mb / 1024).toFixed(ad.dedicated_vram_mb % 1024 === 0 ? 0 : 1)} GB`
                              : `${ad.dedicated_vram_mb} MB`;
                          const dispLabel = ad.has_display_output
                            ? t("stage.winEncoderDisplayAttached")
                            : t("stage.winEncoderHeadless");
                          const caps: string[] = [];
                          if (ad.nvenc_codecs.length > 0) {
                            caps.push(`NVENC: ${ad.nvenc_codecs.map((c) => c.toUpperCase()).join("/")}`);
                          }
                          if (ad.mft_codecs.length > 0) {
                            caps.push(`MFT: ${ad.mft_codecs.map((c) => c.toUpperCase()).join("/")}`);
                          }
                          const activeSuffix = ad.active_now ? ` · ${t("stage.winEncoderActiveBadge")}` : "";
                          return (
                            <option key={ad.adapter_key} value={ad.adapter_key}>
                              {ad.friendly_name} ({vramLabel} · {dispLabel}
                              {caps.length > 0 ? ` · ${caps.join(" / ")}` : ""})
                              {activeSuffix}
                            </option>
                          );
                        })}
                      </select>
                    </div>

                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12, fontWeight: 600 }}>
                          {t("stage.winEncoderFallbackTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("stage.winEncoderFallbackDesc")}
                        </div>
                      </div>
                      <Switch
                        checked={winEncoderPref.fallback_on_failure}
                        disabled={winEncoderSaving}
                        onCheckedChange={(checked) => {
                          triggerHapticSafe("light");
                          void updateWinEncoderPref({ fallback_on_failure: checked });
                        }}
                      />
                    </label>
                  </div>
                )}
              </Card>

              {(() => {
                const hasActiveLocalOverride =
                  localNetOverride.lan_auto_bitrate_kbps != null ||
                  localNetOverride.wan_p2p_auto_bitrate_kbps != null ||
                  localNetOverride.relay_auto_bitrate_kbps != null;
                const canResetNetOverride =
                  hasActiveLocalOverride ||
                  lanDraftMbps.trim() !== "" ||
                  wanDraftMbps.trim() !== "" ||
                  relayDraftMbps.trim() !== "";
                const bitrateFields = [
                  {
                    id: "dyn-net-lan-ceiling",
                    label: t("kuku.dynNetLanCeilingLabel"),
                    hint: t("kuku.dynNetLanCeilingHint"),
                    value: lanDraftMbps,
                    onChange: setLanDraftMbps,
                    placeholder: dynNetProfile
                      ? formatKbpsAsMbps(dynNetProfile.lan_auto_bitrate_kbps)
                      : "50",
                    min: "1.5",
                    max: "100",
                  },
                  {
                    id: "dyn-net-wan-ceiling",
                    label: t("kuku.dynNetWanCeilingLabel"),
                    hint: t("kuku.dynNetWanCeilingHint"),
                    value: wanDraftMbps,
                    onChange: setWanDraftMbps,
                    placeholder: dynNetProfile
                      ? formatKbpsAsMbps(dynNetProfile.wan_p2p_auto_bitrate_kbps)
                      : "24",
                    min: "1.0",
                    max: "80",
                  },
                  {
                    id: "dyn-net-relay-ceiling",
                    label: t("kuku.dynNetRelayCeilingLabel"),
                    hint: t("kuku.dynNetRelayCeilingHint"),
                    value: relayDraftMbps,
                    onChange: setRelayDraftMbps,
                    placeholder: dynNetProfile
                      ? formatKbpsAsMbps(dynNetProfile.relay_auto_bitrate_kbps)
                      : "10",
                    min: "0.8",
                    max: "50",
                  },
                ];
                return (
                  <Card
                    id="sec-general-network-profile"
                    data-settings-anchor="sec-general-network-profile"
                    data-flash={flashingAnchor === "sec-general-network-profile" ? "true" : undefined}
                    className="overflow-visible p-5 shadow-none"
                    style={{ display: "flex", flexDirection: "column", gap: 12 }}
                  >
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
                      <div style={{ flex: "1 1 200px", minWidth: 0 }}>
                        <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                          <span style={{ fontSize: 14, fontWeight: 700, color: "var(--text-strong)" }}>
                            {t("kuku.dynNetTitle")}
                          </span>
                          {hasActiveLocalOverride && (
                            <Badge variant="secondary">
                              {t("kuku.dynNetLocalOverrideActiveBadge")}
                            </Badge>
                          )}
                        </div>
                        <div style={{ fontSize: 11.5, color: "var(--text-muted)", marginTop: 3, lineHeight: 1.45 }}>
                          {dynNetProfile
                            ? t("kuku.dynNetDescActive", {
                                rev: dynNetProfile.revision,
                                label: dynNetProfile.profile_label,
                                lanMbps: formatKbpsAsMbps(dynNetProfile.lan_auto_bitrate_kbps),
                                wanMbps: formatKbpsAsMbps(dynNetProfile.wan_p2p_auto_bitrate_kbps),
                                relayMbps: formatKbpsAsMbps(dynNetProfile.relay_auto_bitrate_kbps),
                              })
                            : t("kuku.dynNetDescFallback")}
                        </div>
                      </div>
                      {cloudEnabled && (
                        <Button
                          type="button"
                          size="sm"
                          disabled={syncingNetProfile}
                          onClick={() => void handleSyncDynamicNetworkProfile()}
                        >
                          {syncingNetProfile ? t("kuku.dynNetSyncingBtn") : t("kuku.dynNetSyncBtn")}
                        </Button>
                      )}
                    </div>

                    {hasNativeRuntime() ? (
                      <Collapsible open={netOverrideOpen} onOpenChange={setNetOverrideOpen}>
                        <div
                          style={{
                            borderTop: "1px solid var(--border-subtle)",
                            paddingTop: 10,
                            display: "flex",
                            flexDirection: "column",
                            gap: 10,
                          }}
                        >
                          <CollapsibleTrigger asChild>
                            <Button
                              type="button"
                              variant="ghost"
                              size="sm"
                              className="group w-full justify-between px-2"
                            >
                              <span style={{ fontSize: 12.5, fontWeight: 600 }}>
                                {t("kuku.dynNetCustomBitratesToggle")}
                              </span>
                              <ChevronDown className="size-4 text-muted-foreground transition-transform group-data-[state=open]:rotate-180" />
                            </Button>
                          </CollapsibleTrigger>

                          <CollapsibleContent className="data-[state=closed]:hidden">
                            <div style={{ display: "flex", flexDirection: "column", gap: 10, paddingTop: 4 }}>
                              <div style={{ fontSize: 11.5, color: "var(--text-muted)", lineHeight: 1.45 }}>
                                {t("kuku.dynNetCustomBitratesHint")}
                              </div>

                              <div
                                style={{
                                  display: "grid",
                                  gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 170px), 1fr))",
                                  gap: 10,
                                }}
                              >
                                {bitrateFields.map((field) => (
                                  <div
                                    key={field.id}
                                    style={{ display: "flex", flexDirection: "column", gap: 4 }}
                                  >
                                    <label
                                      htmlFor={field.id}
                                      style={{ fontSize: 12, fontWeight: 600, color: "var(--text-secondary)" }}
                                    >
                                      {field.label}
                                    </label>
                                    <Input
                                      id={field.id}
                                      type="number"
                                      inputMode="decimal"
                                      min={field.min}
                                      max={field.max}
                                      step="0.1"
                                      value={field.value}
                                      onChange={(e) => field.onChange(e.target.value)}
                                      placeholder={field.placeholder}
                                      autoComplete="off"
                                      disabled={savingNetOverride}
                                    />
                                    <span style={{ fontSize: 11, color: "var(--text-muted)" }}>
                                      {field.hint}
                                    </span>
                                  </div>
                                ))}
                              </div>

                              <div style={{ display: "flex", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
                                <Button
                                  type="button"
                                  size="sm"
                                  disabled={savingNetOverride || syncingNetProfile}
                                  onClick={() => void handleSaveLocalNetOverride()}
                                >
                                  {savingNetOverride
                                    ? t("kuku.dynNetOverrideSavingBtn")
                                    : t("kuku.dynNetOverrideSaveBtn")}
                                </Button>
                                <Button
                                  type="button"
                                  size="sm"
                                  variant="outline"
                                  disabled={!canResetNetOverride || savingNetOverride || syncingNetProfile}
                                  onClick={() => void handleResetLocalNetOverride()}
                                >
                                  {t("kuku.dynNetOverrideResetBtn")}
                                </Button>
                              </div>
                            </div>
                          </CollapsibleContent>
                        </div>
                      </Collapsible>
                    ) : (
                      <div
                        style={{
                          borderTop: "1px solid var(--border-subtle)",
                          paddingTop: 8,
                          fontSize: 11.5,
                          color: "var(--text-muted)",
                          lineHeight: 1.45,
                        }}
                      >
                        {t("kuku.dynNetWebReadOnlyNote")}
                      </div>
                    )}
                  </Card>
                );
              })()}

              <SettingsDisclosure
                id="sec-general-labs"
                icon={Activity}
                title={t("stage.hybridGfxLabsSectionTitle")}
                hint={t("stage.hybridGfxBadgeLabs")}
                open={Boolean(disclosureOpenMap["sec-general-labs"] || hybridGfxEnabled)}
                onOpenChange={(next) => setDisclosureOpen("sec-general-labs", next)}
                flashing={!isMobile && flashingAnchor === "sec-general-labs"}
              >
                <div className="flex flex-col gap-3 px-5 pb-4">
                  <label
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: 12,
                      cursor: "pointer",
                    }}
                  >
                    <div style={{ minWidth: 0 }}>
                      <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                        {t("stage.hybridGfxToggle")}
                      </div>
                      <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                        {t("stage.hybridGfxHint")}
                      </div>
                    </div>
                    <Switch
                      checked={Boolean(hybridGfxEnabled)}
                      onCheckedChange={(checked) => {
                        triggerHapticSafe("light");
                        onChangeHybridGfxEnabled?.(checked);
                      }}
                    />
                  </label>
                  {!isNativeMobilePlatform && agentHostStatus?.supported && onChangeHostHybridGfxAllowed && (
                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: 12,
                        cursor: "pointer",
                        paddingTop: 10,
                        borderTop: "1px solid var(--border-subtle)",
                      }}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div style={{ fontSize: 12.5, fontWeight: 600 }}>
                          {t("stage.hybridGfxHostPolicyTitle")}
                        </div>
                        <div style={{ fontSize: 11, color: "var(--text-muted)", marginTop: 2, lineHeight: 1.45 }}>
                          {t("stage.hybridGfxHostPolicyDesc")}
                        </div>
                      </div>
                      <Switch
                        checked={Boolean(hostHybridGfxAllowed)}
                        onCheckedChange={(checked) => {
                          triggerHapticSafe("light");
                          onChangeHostHybridGfxAllowed(checked);
                        }}
                      />
                    </label>
                  )}
                </div>
              </SettingsDisclosure>

            </>
          )}

          {/* ================= 5. DYNAMIC EXTENSIONS (ONLY when plugins enabled) ================= */}
          {activeMenu === "extensions" && hasEnabledPlugins && (
            <>
              <div className="flex flex-wrap items-center justify-between gap-2 pb-1">
                <div>
                  <h2 className="text-base font-semibold">{t("plugins.coreTabExtensions")}</h2>
                  <p className="text-xs text-muted-foreground">
                    {t("plugins.extensionsTabDesc", { count: enabledPlugins.length })}
                  </p>
                </div>
                {props.onOpenPlugins && (
                  <Button type="button" variant="outline" size="sm" onClick={props.onOpenPlugins}>
                    <Puzzle className="mr-1.5 size-3.5" />
                    {isStoreChannel ? t("plugins.navTitleStore") : t("plugins.navTitle")}
                  </Button>
                )}
              </div>
              {enabledPlugins.map((plugin) => (
                <Card
                  key={plugin.id}
                  id={`sec-ext-${plugin.id}`}
                  data-settings-anchor={`sec-ext-${plugin.id}`}
                  data-flash={flashingAnchor === `sec-ext-${plugin.id}` ? "true" : undefined}
                  className="flex flex-col gap-3 p-5 shadow-none"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="min-w-0">
                      <div className="flex items-center gap-2">
                        <h3 className="text-sm font-semibold">{t(plugin.titleKey)}</h3>
                        <Badge variant="outline" className="text-[10px] font-normal">
                          v{plugin.version}
                        </Badge>
                      </div>
                      <p className="mt-0.5 text-xs text-muted-foreground">{t(plugin.descKey)}</p>
                    </div>
                  </div>
                  <PluginSlotErrorBoundary pluginId={plugin.id}>
                    {!plugin.hasRichSettingsPanel && (
                      <PluginSettingsSchemaForm plugin={plugin} t={t} />
                    )}
                    {plugin.hasRichSettingsPanel && (
                      <PluginIframeSandbox
                        pluginId={plugin.id}
                        entryPath="ui/index.html?surface=settings"
                        permissions={plugin.permissions}
                        title={t(plugin.titleKey)}
                        hostContext={props.sandboxHostContext}
                        allowStaticBundledInStore={plugin.storeBundled}
                        autoHeight={{ min: 64, max: 680 }}
                        className="block h-[136px] w-full border-0 bg-transparent transition-[height] duration-150"
                      />
                    )}
                  </PluginSlotErrorBoundary>
                </Card>
              ))}
              <PluginSlotMount
                slotId="settings.section"
                variant="settings"
                t={t}
                locale={language}
                platform={
                  isNativeMobilePlatform
                    ? "mobile"
                    : isWebControllerRuntime()
                    ? "web"
                    : "desktop"
                }
                hostContext={props.sandboxHostContext}
              />
            </>
          )}

          {/* ================= 5. ABOUT, CHANGELOG & USER FEEDBACK ================= */}
          {activeMenu === "about" && (
            <>
              {cloudEnabled && !isStoreChannel && (
                <div
                  id="sec-about-update"
                  data-settings-anchor="sec-about-update"
                  data-flash={flashingAnchor === "sec-about-update" ? "true" : undefined}
                >
                  <AppUpdateCard
                    currentVersion={flavorInfo?.app_version ?? "0.1.9"}
                    language={language}
                    t={t}
                    onShowToast={onShowToast}
                    hasActiveRemoteSession={Boolean(hosts?.some((h) => h.connected))}
                  />
                </div>
              )}

              <Card
                id="sec-about-app"
                data-settings-anchor="sec-about-app"
                data-flash={flashingAnchor === "sec-about-app" ? "true" : undefined}
                className="overflow-visible p-5 shadow-none"
                style={{ display: "flex", flexDirection: "column", gap: 12 }}
              >
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: 10,
                    flexWrap: "wrap",
                  }}
                >
                  <div>
                    <div style={{ fontSize: 16, fontWeight: 700 }}>{t("app.brand")}</div>
                    <div style={{ fontSize: 12.5, color: "var(--text-secondary)", marginTop: 4 }}>
                      {t("app.aboutCurrentVersion", {
                        version: flavorInfo?.app_version ?? "0.1.9",
                      })}{" "}
                      · {t("app.aboutPlatformBadge", { platform: flavorInfo?.os_platform ?? "native" })}
                    </div>
                    <div style={{ display: "flex", gap: 8, flexWrap: "wrap", marginTop: 8 }}>
                      <Button
                        type="button"
                        variant="outline" size="sm"
                        style={{ height: 26, minHeight: 26, padding: "0 10px", fontSize: 11.5 }}
                        onClick={() => void remoteApi.openExternalUrl("https://github.com/kukuvm/kuku-remote")}
                      >
                        GitHub · kuku-remote (AGPL-3.0) ↗
                      </Button>
                      <Button
                        type="button"
                        variant="outline" size="sm"
                        style={{ height: 26, minHeight: 26, padding: "0 10px", fontSize: 11.5 }}
                        onClick={() => void remoteApi.openExternalUrl("https://github.com/kukuvm/kuku-relay")}
                      >
                        GitHub · kuku-relay (MIT) ↗
                      </Button>
                    </div>
                  </div>
                  {cloudEnabled && (
                    <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
                      <Button
                        type="button"
                        size="sm"
                        onClick={() => onOpenAboutFeedback?.("feedback")}
                      >
                        {t("app.aboutFeedbackEntryBtn")}
                      </Button>
                      {!isStoreChannel && (
                        <Button
                          type="button"
                          variant="outline" size="sm"
                          onClick={() => onOpenAboutFeedback?.("about", { focusChangelog: true })}
                        >
                          {t("app.aboutChangelogHeading")}
                        </Button>
                      )}
                    </div>
                  )}
                </div>
              </Card>

              {cloudEnabled && !isStoreChannel && (
                <Card
                  id="sec-about-changelog"
                  data-settings-anchor="sec-about-changelog"
                  data-flash={flashingAnchor === "sec-about-changelog" ? "true" : undefined}
                  className="overflow-visible p-5 shadow-none"
                  style={{ display: "flex", flexDirection: "column", gap: 10 }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                    <div style={{ fontSize: 14, fontWeight: 700 }}>{t("app.aboutChangelogHeading")}</div>
                    <Button
                      type="button"
                      variant="ghost"
                      size="sm"
                      disabled={changelogsLoading}
                      onClick={() => void refreshChangelogs(true)}
                      aria-label={t("desk.refresh")}
                      style={{ height: 26, minHeight: 26, padding: "0 8px", fontSize: 11.5, gap: 4 }}
                    >
                      <RefreshCw className={`size-3.5 ${changelogsLoading ? "animate-spin" : ""}`} />
                      <span>{t("desk.refresh")}</span>
                    </Button>
                  </div>
                  {visibleChangelogs.map((cl) => (
                    <div
                      key={cl.version}
                      style={{
                        padding: "10px 12px",
                        borderRadius: 9,
                        background: "var(--bg-elevated)",
                        border: "1px solid var(--border-subtle)",
                      }}
                    >
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                        <span style={{ fontSize: 13, fontWeight: 700 }}>
                          v{cl.version} · {cl.title}
                        </span>
                        <span style={{ fontSize: 11, color: "var(--text-muted)" }}>{cl.date}</span>
                      </div>
                      <ul
                        style={{
                          margin: "6px 0 0",
                          paddingLeft: 18,
                          fontSize: 12,
                          color: "var(--text-secondary)",
                          lineHeight: 1.6,
                        }}
                      >
                        {cl.items.map((line, idx) => (
                          <li key={idx}>{line}</li>
                        ))}
                      </ul>
                    </div>
                  ))}
                  {changelogPreview.length > visibleChangelogs.length && (
                    <Button
                      type="button"
                      variant="outline"
                      size="sm"
                      onClick={() => setChangelogVisibleCount((n) => n + 15)}
                      style={{ alignSelf: "center", marginTop: 4 }}
                    >
                      {t("app.aboutShowMoreChangelogs", {
                        count: changelogPreview.length - visibleChangelogs.length,
                      })}
                    </Button>
                  )}
                </Card>
              )}
            </>
          )}
        </div>
      </div>

      {!isMobile && outlineItems.length > 0 && (
        <aside className="ku-settings-toc" aria-label={t("desk.settingsOutline")}>
          <div className="ku-settings-toc-head">
            <span>{t("desk.settingsOutline")}</span>
            <span className="truncate font-normal text-muted-foreground/80">
              {navLabels[activeMenu]}
            </span>
          </div>
          <nav className="ku-settings-toc-list" aria-label={t("desk.settingsOutline")}>
            {outlineItems.map((item) => {
              const active = activeOutlineId === item.id;
              return (
                <button
                  key={item.id}
                  type="button"
                  className="ku-settings-toc-item"
                  data-indent={item.indent ? "true" : undefined}
                  aria-current={active ? "location" : undefined}
                  onClick={() => handleJumpToOutlineItem(item)}
                >
                  {renderOutlineIcon(item.icon)}
                  <span className="min-w-0 flex-1 truncate">{t(item.labelKey)}</span>
                  {item.badgeTone === "online" && (
                    <span className="ku-settings-toc-dot" aria-hidden="true" />
                  )}
                </button>
              );
            })}
          </nav>
          {(activeMenu === "private_net" || showBackToTop) && (
            <div className="ku-settings-toc-foot">
              {activeMenu === "private_net" && (
                <button
                  type="button"
                  className="ku-settings-toc-action"
                  onClick={handleToggleAllPrivateNetDisclosures}
                >
                  {allPrivateNetExpanded ? (
                    <ChevronsDownUp className="size-3.5 shrink-0" />
                  ) : (
                    <ChevronsUpDown className="size-3.5 shrink-0" />
                  )}
                  <span>
                    {allPrivateNetExpanded
                      ? t("desk.settingsCollapseAll")
                      : t("desk.settingsExpandAll")}
                  </span>
                </button>
              )}
              {showBackToTop && (
                <button
                  type="button"
                  className="ku-settings-toc-action"
                  onClick={handleScrollToTop}
                >
                  <ArrowUp className="size-3.5 shrink-0" />
                  <span>{t("desk.settingsBackToTop")}</span>
                </button>
              )}
            </div>
          )}
        </aside>
      )}
      </div>

      <AddSelfHostedRelayModal
        open={addSelfHostedModalOpen}
        onClose={() => setAddSelfHostedModalOpen(false)}
        t={t}
        language={language}
        onShowToast={onShowToast}
        onImportCode={
          onImportRelayBundleCode ??
          (async (code, passphrase) => remoteApi.importSelfHostedRelayCode(code, passphrase))
        }
        onSubmit={async (params) => {
          if (onAddSelfHostedRelay) {
            return onAddSelfHostedRelay(params);
          }
          const next = await remoteApi.addSelfHostedRelay(
            params.name,
            params.wsUrl,
            params.accessToken,
            params.serverPubkeyHex,
            params.linkMode,
            params.connectionMode
          );
          const created = next.length > 0 ? next[next.length - 1] : undefined;
          if (created) {
            setSelectedSelfHostedId(created.id);
          }
          onRefreshAgentStatus();
          onShowToast?.(t("relayDeploy.addedNodeToast"));
          return created;
        }}
      />

      <RelayBundleImportModal
        open={importRelayModalOpen}
        onClose={() => setImportRelayModalOpen(false)}
        t={t}
        onShowToast={onShowToast}
        onImport={async (code, passphrase) => {
          if (onImportRelayBundleCode) {
            return onImportRelayBundleCode(code, passphrase);
          }
          return remoteApi.importSelfHostedRelayCode(code, passphrase);
        }}
      />

      <RelayBundleExportModal
        open={exportRelayModalOpen}
        onClose={() => setExportRelayModalOpen(false)}
        t={t}
        nodes={selfHostedNodes}
        initialSelectedIds={exportSelectedNodeIds}
        onShowToast={onShowToast}
        onExportCode={async (ids, passphrase) => {
          if (onExportRelayBundleCode) {
            return onExportRelayBundleCode(ids, passphrase);
          }
          return remoteApi.exportSelfHostedRelayCode(ids, passphrase);
        }}
      />
    </div>
  );

  if (isMobile) {
    return (
      <div
        className="ku-me-parallax-stage"
        data-me-stage={meNavMotion !== "idle" ? "dual" : "sub"}
      >
        {mobileHubLayerNode}
        {showMobileSubLayer ? settingsContentNode : null}
      </div>
    );
  }

  return settingsContentNode;
}
