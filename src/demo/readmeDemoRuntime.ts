/**
 * Build-gated README screenshot & demo runtime (`VITE_KUKU_DEMO=1` + `?demo=1`).
 *
 * Replaces native Tauri IPC with deterministic, fictional sample data so the
 * full React UI (Bento Workbench, Screen Wall, live RGBA Stage, Zero-SSH
 * Terminal, File Transfer, Toolbox, Settings & Mobile layouts) renders cleanly
 * inside headless Chromium without any live remote hosts or backend.
 */

import type {
  AccountSessionView,
  AgentHostStatusView,
  AppUpdateCheckView,
  BossKeyStatusView,
  BuiltinKeymapSummary,
  ConnectedHostView,
  DesktopPermissionStatus,
  DirectCipherMode,
  DiscoveredPeer,
  DynamicNetworkProfile,
  KeepAwakeStatus,
  KeymapProfile,
  LinuxPreloginStatus,
  MacosPreloginStatus,
  MeshNodeSummary,
  NetworkProxySettingsView,
  OfficialRelayNodeCert,
  PortMappingRuleRuntimeView,
  PrivateCloudStatusView,
  PublicOAuthProviderBrief,
  RemoteAppEntry,
  RemoteDisplayModesView,
  RemoteMcpGatewayStatus,
  RemoteSessionLiveMeta,
  RemoteTerminalAttachedView,
  RemoteTerminalPollView,
  RemoteTerminalSummary,
  SavedHostBookmark,
  SecurityAuditRecord,
  SelfHostedRelayNode,
  StageWindowTabsPayload,
  TerminalEnvironmentView,
  TrustedControllerEntry,
  UiPreferencesView,
  VirtualDisplayHostStatus,
  WindowsPreloginStatus,
} from "../types/remote";
import {
  DEMO_APP_VERSION,
  DEMO_DEVICES,
  DEMO_SELF_DEVICE_ID,
  DEMO_SELF_NAME,
  DEMO_USER_ID,
  demoAccount,
  demoAgentStatus,
  demoAnnouncements,
  demoBuildFlavor,
  demoChangelogs,
  demoConnectedHost,
  demoDeviceMeta,
  demoLocalFiles,
  demoLocale,
  demoMeshNodes,
  demoRemoteFiles,
  demoTelemetryFor,
  findDemoDevice,
  pick,
} from "./fixtures";
import {
  renderSceneFrame,
  renderSceneThumbnail,
  type DemoSceneKind,
} from "./syntheticDesktop";
import {
  buildTerminalInitialSnapshot,
  encodeUtf8Base64,
  renderTmuxStatusBar,
  TERMINAL_PROMPT,
  TERMINAL_STREAM_CHUNKS,
} from "./terminalTranscript";
import demoStrings from "./demoStrings.json";
import { translateDirect } from "../i18n";

const DEMO_EVENT_NAME = "kuku:readme-demo-event";

declare global {
  interface Window {
    __kukuDemo?: {
      emit: <T = unknown>(eventName: string, payload: T) => void;
    };
  }
}

export function emitDemoEvent<T = unknown>(eventName: string, payload: T): void {
  if (typeof window === "undefined") return;
  window.dispatchEvent(
    new CustomEvent(DEMO_EVENT_NAME, {
      detail: { event: eventName, payload },
    })
  );
}

export function listenDemoEvent<T = unknown>(
  eventName: string,
  handler: (event: { payload: T }) => void
): Promise<() => void> {
  if (typeof window === "undefined") {
    return Promise.resolve(() => {});
  }
  const listener = (ev: Event) => {
    const detail = (ev as CustomEvent<{ event?: string; payload?: T }>).detail;
    if (detail && detail.event === eventName) {
      handler({ payload: detail.payload as T });
    }
  };
  window.addEventListener(DEMO_EVENT_NAME, listener);
  return Promise.resolve(() => window.removeEventListener(DEMO_EVENT_NAME, listener));
}

if (typeof window !== "undefined") {
  window.__kukuDemo = { emit: emitDemoEvent };
}

// ---------------------------------------------------------------------------
// Query helpers & localStorage seeding
// ---------------------------------------------------------------------------

function readDemoQueryParam(key: string): string {
  if (typeof window === "undefined") return "";
  try {
    return (new URLSearchParams(window.location.search).get(key) || "").trim();
  } catch {
    return "";
  }
}

function demoLanguageTag(): "en-US" | "zh-CN" {
  return demoLocale() === "zh" ? "zh-CN" : "en-US";
}

function demoThemeMode(): "dark" | "light" {
  const q = readDemoQueryParam("demoTheme").toLowerCase();
  return q === "dark" ? "dark" : "light";
}

export function seedDemoLocalStorage(): void {
  if (typeof window === "undefined") return;
  try {
    const ls = window.localStorage;
    const now = Date.now();
    const mode = demoThemeMode();
    const lang = demoLanguageTag();
    const presetParam = readDemoQueryParam("demoPreset");
    const presetId = presetParam || "tech-blue";

    ls.setItem(
      "kuku-remote-theme-v2",
      JSON.stringify({
        version: 2,
        mode,
        presetId,
        customAccentHex: "#2563eb",
        buttonStyle: "solid",
        homeLayout: "bento",
        updatedAtMs: now,
      })
    );
    ls.setItem("kuku-remote-theme", mode);
    ls.setItem(
      "kuku-remote-appearance-v1",
      JSON.stringify({
        baseColor: "neutral",
        radius: 10,
      })
    );
    ls.setItem("kuku_remote_ui_language", lang);
    // Leave `demo-ann-lite` unread so the bell badge highlights 1 unread notice.
    ls.setItem(
      "kuku_remote_read_announcements_v1",
      JSON.stringify(["demo-ann-relay", "demo-ann-maint"])
    );
    ls.setItem("kuku-remote-guide-v2-seen", "1");

    const wallItems = [
      {
        key: "482913075::display-0",
        hostId: "482913075",
        targetId: "display-0",
        label: "Alex-Workstation",
        platform: "Windows 11 Pro",
        nodeKind: "windows_desktop",
        savedAddr: "203.0.113.24:17589",
        addedAtMs: now - 90_000,
      },
      {
        key: "615402398::display-0",
        hostId: "615402398",
        targetId: "display-0",
        label: "Alex's MacBook Pro",
        platform: "macOS 15",
        nodeKind: "mac_os_desktop",
        savedAddr: "192.168.1.36:17589",
        addedAtMs: now - 80_000,
      },
      {
        key: "260871539::vm-1",
        hostId: "260871539",
        targetId: "vm-1",
        label: "KuKuVM · Android 15",
        platform: "Android 15",
        nodeKind: "kuku_vm_instance",
        savedAddr: "192.168.1.36:17600",
        addedAtMs: now - 70_000,
      },
      {
        key: "907318264::shell",
        hostId: "907318264",
        targetId: "shell",
        label: "build-server-01",
        platform: "Ubuntu 24.04 LTS",
        nodeKind: "linux_server",
        savedAddr: "192.168.1.50:17589",
        addedAtMs: now - 60_000,
      },
      {
        key: "358106742::display-0",
        hostId: "358106742",
        targetId: "display-0",
        label: "Pixel 9 Pro",
        platform: "Android 15",
        nodeKind: "android_device",
        savedAddr: null,
        addedAtMs: now - 50_000,
      },
      {
        key: "482913075::display-1",
        hostId: "482913075",
        targetId: "display-1",
        label: "Alex-Workstation · Display 2",
        platform: "Windows 11 Pro",
        nodeKind: "windows_desktop",
        savedAddr: "203.0.113.24:17589",
        addedAtMs: now - 40_000,
      },
      {
        key: "529047316::display-0",
        hostId: "529047316",
        targetId: "display-0",
        label: "Design-iMac",
        platform: "macOS 14",
        nodeKind: "mac_os_desktop",
        savedAddr: "192.168.1.41:17589",
        addedAtMs: now - 30_000,
      },
      {
        key: "174602983::display-0",
        hostId: "174602983",
        targetId: "display-0",
        label: "Living-Room-PC",
        platform: "Windows 10",
        nodeKind: "windows_desktop",
        savedAddr: null,
        addedAtMs: now - 20_000,
      },
      {
        key: "946213058::shell",
        hostId: "946213058",
        targetId: "shell",
        label: "nas-edge",
        platform: "Debian 12",
        nodeKind: "linux_server",
        savedAddr: null,
        addedAtMs: now - 10_000,
      },
    ];
    ls.setItem(
      "kuku-remote-screen-wall-v2",
      JSON.stringify({
        items: wallItems,
        gridPreset: "3x3",
        refreshIntervalMs: 3000,
        aspectFit: "contain",
        autoConnectOnline: true,
      })
    );

    const rawMeta = demoDeviceMeta();
    const seededMeta: Record<
      string,
      { remark?: string; favorite?: boolean; lastConnectedAtMs?: number; updatedAtMs: number }
    > = {};
    for (const [id, entry] of Object.entries(rawMeta)) {
      seededMeta[id] = { ...entry, updatedAtMs: now };
    }
    ls.setItem("kuku-remote-device-meta-v1", JSON.stringify(seededMeta));
    ls.setItem("kuku.remote.localAvatar.v1", "preset:astral-cat");
    ls.setItem(
      "kuku.remote.stagePrefs.v2",
      JSON.stringify({
        keepConnectionOnStageExit: false,
        desktopStageWindowMode: "tabs",
        desktopSeparateStageWindow: true,
        stageTopBarMode: "auto",
        clipboardFilePromptEnabled: false,
        defaultPrivacyBlackoutOnConnect: false,
        defaultLockHostOnDisconnect: true,
        defaultMuteHostOnConnect: false,
      })
    );
  } catch {
    // ignore storage errors in restricted contexts
  }
}

// ---------------------------------------------------------------------------
// Stateful runtime tables
// ---------------------------------------------------------------------------

let accountState: AccountSessionView = demoAccount();
let agentStatusState: AgentHostStatusView = demoAgentStatus();

const connectedHostsMap = new Map<string, ConnectedHostView>(
  DEMO_DEVICES.filter((d) => d.connected).map((d) => [d.id, demoConnectedHost(d)])
);

const subscribedTargetByHost = new Map<string, string>();
const latestSeqByHost = new Map<string, number>();

let uiPrefsState: UiPreferencesView = {
  language: demoLanguageTag(),
  theme: demoThemeMode(),
  prefer_official_relay_only: false,
  keep_connection_on_stage_exit: false,
  mobile_auto_pip_on_background: true,
  preferred_self_hosted_relay_id: null,
  relay_sync_enabled: true,
  relay_sync_include_keys: false,
  boss_key_enabled: true,
  boss_key_shortcut: "Ctrl+Alt+Q",
  boss_key_mute_audio: true,
  boss_key_hide_tray: false,
  connection_route_mode: "p2p_first",
  relay_transport_mode: "auto",
  relay_disable_dscp: false,
  direct_encryption_mode: "weak",
  allow_wan_p2p_unencrypted: false,
  host_min_direct_encryption_mode: "none",
};

let networkProxyState: NetworkProxySettingsView = {
  mode: "system",
  customUrl: "",
  controlPlaneOnly: true,
  bypassHosts: "localhost,127.0.0.1",
  detectedSystemProxy: null,
};

let selfHostedRelaysState: SelfHostedRelayNode[] = [
  {
    id: "sh-demo-nas",
    name: "Home NAS Relay",
    ws_url: "wss://relay-nas.example.net:17690",
    https_url: "https://relay-nas.example.net:17690",
    connection_mode: "auto",
    link_mode: "auto",
    access_token: "demo-relay-key",
    server_pubkey_hex: "9a3f18c4d2e0b7416f85a9023c4e7b11",
    updated_at_ms: Date.now() - 86_400_000,
  },
];

let savedBookmarksState: SavedHostBookmark[] = [
  {
    host_id: "482913075",
    host_name: "Alex-Workstation",
    addr: "203.0.113.24:17589",
    security_pin: null,
  },
  {
    host_id: "615402398",
    host_name: "Alex's MacBook Pro",
    addr: "192.168.1.36:17589",
    security_pin: null,
  },
];

let portMappingRulesState: PortMappingRuleRuntimeView[] = [
  {
    rule: {
      rule_id: "pm-vite-5173",
      device_id: "907318264",
      name: "Vite Dev Server",
      mode: "tcp",
      bind_ip: "127.0.0.1",
      local_port: 5173,
      target_host: "127.0.0.1",
      target_port: 5173,
      enabled: true,
      auto_start: true,
      max_streams: 32,
      preset_tag: "web",
      sort_order: 0,
      created_at_ms: Date.now() - 7_200_000,
      updated_at_ms: Date.now() - 3_600_000,
    },
    status: "active",
    tunnel_id: "tun-demo-5173",
    active_streams: 2,
    total_connections: 19,
    bytes_tx: 482_100,
    bytes_rx: 3_910_400,
    tx_bps: 12_400,
    rx_bps: 98_200,
    last_probe_ok: true,
    last_probe_latency_ms: 3,
    failure: null,
  },
  {
    rule: {
      rule_id: "pm-socks-1080",
      device_id: "482913075",
      name: "Studio SOCKS5",
      mode: "socks5",
      bind_ip: "127.0.0.1",
      local_port: 11080,
      target_host: "127.0.0.1",
      target_port: 0,
      enabled: false,
      auto_start: false,
      max_streams: 64,
      preset_tag: "socks5",
      sort_order: 1,
      created_at_ms: Date.now() - 86_400_000,
      updated_at_ms: Date.now() - 86_400_000,
    },
    status: "disabled",
    tunnel_id: null,
    active_streams: 0,
    total_connections: 0,
    bytes_tx: 0,
    bytes_rx: 0,
    tx_bps: 0,
    rx_bps: 0,
    last_probe_ok: null,
    last_probe_latency_ms: null,
    failure: null,
  },
];

let trustedControllersState: TrustedControllerEntry[] = [
  {
    controller_id: "ctrl-mbp-demo",
    pubkey_hex: "7b2e19c48a013d5ef26890ab4c7d8e12f019283746554433221100aabbccdde0",
    pubkey_fingerprint: "7b2e:19c4:8a01:3d5e",
    display_name: "Alex's MacBook Pro",
    platform: "macos",
    allowed_scopes: ["desktop", "terminal", "files"],
    created_at_ms: Date.now() - 14 * 86_400_000,
    last_used_at_ms: Date.now() - 180_000,
    expires_at_ms: Date.now() + 180 * 86_400_000,
  },
  {
    controller_id: "ctrl-pixel-demo",
    pubkey_hex: "31a8f5d209c74b8e61209f4a8d3c1e779900112233445566778899aabbccdd12",
    pubkey_fingerprint: "31a8:f5d2:09c7:4b8e",
    display_name: "Pixel 9 Pro",
    platform: "android",
    allowed_scopes: ["desktop", "files"],
    created_at_ms: Date.now() - 7 * 86_400_000,
    last_used_at_ms: Date.now() - 3_600_000,
    expires_at_ms: Date.now() + 180 * 86_400_000,
  },
];

let mcpGatewayState: RemoteMcpGatewayStatus = {
  running: true,
  port: 17581,
  http_url: "http://127.0.0.1:17581/mcp",
  protocol_version: "2025-03-26",
  tool_count: 41,
  allow_agent_operate: false,
  stdio_config_json: JSON.stringify(
    { mcpServers: { "kuku-remote": { command: "kuku", args: ["mcp", "stdio"] } } },
    null,
    2
  ),
  http_config_json: JSON.stringify({ url: "http://127.0.0.1:17581/mcp" }, null, 2),
};

let macosPreloginState: MacosPreloginStatus = {
  supported: true,
  service_installed: true,
  filevault_active: false,
  authrestart_supported: true,
};

let vddStatusState: VirtualDisplayHostStatus = {
  supported: true,
  platform: "macos",
  driver_installed: true,
  driver_active: true,
  driver_name: "CGVirtualDisplay",
  os_compatible: true,
  os_build: 24,
  iddcx_present: false,
  preferred_gpu: "Apple Silicon GPU",
  physical_display_count: 1,
  virtual_display_count: 0,
  basic_display_only: false,
  headless_takeover_active: false,
  headless_auto_enabled: false,
  can_silent_install: true,
  status_code: "ready",
  detail: "Ready",
};

let keepAwakeState: KeepAwakeStatus = {
  supported: true,
  enabled: false,
  active: false,
  prevent_lid_sleep: false,
  lid_sleep_supported: true,
  only_on_ac_power: false,
  on_ac_power: true,
  paused_on_battery: false,
  platform: "macos",
  method: "idle",
  detail: "",
};

const BUILTIN_KEYMAPS: Array<{ summary: BuiltinKeymapSummary; profile: KeymapProfile }> = [
  {
    summary: { id: "fps_shooter", name: "FPS / Action Gamepad", binding_count: 10 },
    profile: {
      schema_version: 1,
      package_name: "com.kukuvm.preset.fps_shooter",
      display_name: "FPS / Action Gamepad",
      bindings: [
        { trigger: "KeyW", action: { kind: "tap", slot: 0, x_norm: 0.2, y_norm: 0.65, pressed: true } },
        { trigger: "Space", action: { kind: "tap", slot: 1, x_norm: 0.85, y_norm: 0.72, pressed: true } },
      ],
    },
  },
  {
    summary: { id: "moba_classic", name: "MOBA Skill Cast", binding_count: 8 },
    profile: {
      schema_version: 1,
      package_name: "com.kukuvm.preset.moba_classic",
      display_name: "MOBA Skill Cast",
      bindings: [
        { trigger: "KeyQ", action: { kind: "aimed_skill", slot: 2, origin_x_norm: 0.78, origin_y_norm: 0.76, range_norm: 0.14, aim_dx: 0, aim_dy: 0, active: true } },
      ],
    },
  },
];

// ---------------------------------------------------------------------------
// Terminal session state (per host+target)
// ---------------------------------------------------------------------------

interface DemoTerminalSession {
  summary: RemoteTerminalSummary;
  termNum: number;
  cols: number;
  rows: number;
  attachedAtMs: number;
  nextChunkIndex: number;
  streamMainTranscript: boolean;
  pendingExtraText: string;
}

const terminalSessionsByHost = new Map<string, DemoTerminalSession[]>();
let nextTerminalNumber = 2;

function getOrInitHostTerminals(hostId: string, targetId: string): DemoTerminalSession[] {
  let list = terminalSessionsByHost.get(hostId);
  if (list) return list;
  const dev = findDemoDevice(hostId);
  const win = dev?.nodeKind === "windows_desktop";
  const summary: RemoteTerminalSummary = {
    term_id: "tmux-kuku-0",
    custom_title: win ? "pwsh · dev" : "claude · ~/kuku",
    osc_title: win ? "PowerShell — Alex-Workstation" : "tmux: [kuku] 1:claude* — build-server-01",
    shell: win ? "pwsh" : dev?.nodeKind === "mac_os_desktop" ? "zsh" : "bash",
    foreground_cmd: "claude",
    cwd: win ? "C:\\Users\\alex\\kuku" : "/home/alex/kuku",
    pid: 18422,
    cols: 110,
    rows: 32,
    state: "running_task",
    exit_code: null,
    current_offset: 0,
    bell_pending: false,
    created_at_ms: Date.now() - 420_000,
    attached_viewers: 1,
  };
  list = [
    {
      summary,
      termNum: 1,
      cols: 110,
      rows: 32,
      attachedAtMs: 0,
      nextChunkIndex: 0,
      streamMainTranscript: true,
      pendingExtraText: "",
    },
  ];
  void targetId;
  terminalSessionsByHost.set(hostId, list);
  return list;
}

function findTerminalByNum(hostId: string, termNum: number): DemoTerminalSession | undefined {
  return terminalSessionsByHost.get(hostId)?.find((s) => s.termNum === termNum);
}

// ---------------------------------------------------------------------------
// Synthetic desktop / frame helpers
// ---------------------------------------------------------------------------

function sceneSizeFor(kind: DemoSceneKind): [number, number] {
  switch (kind) {
    case "windows":
      return [1600, 900];
    case "macos":
      return [1512, 982];
    case "android":
      return [640, 1428];
    case "vm":
      return [1600, 720];
    case "server":
      return [1280, 720];
  }
}

function makeAppIconDataUrl(bgFrom: string, bgTo: string, glyph: string): string {
  const svg =
    `<svg xmlns="http://www.w3.org/2000/svg" width="96" height="96" viewBox="0 0 96 96">` +
    `<defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1">` +
    `<stop offset="0%" stop-color="${bgFrom}"/><stop offset="100%" stop-color="${bgTo}"/>` +
    `</linearGradient></defs>` +
    `<rect width="96" height="96" rx="22" fill="url(#g)"/>` +
    `<text x="48" y="60" text-anchor="middle" font-family="system-ui,sans-serif" font-size="38" font-weight="700" fill="#ffffff">${glyph}</text>` +
    `</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function demoAndroidApps(): RemoteAppEntry[] {
  return [
    {
      package_name: "com.example.racing",
      label: pick("Apex Drift", demoStrings.apps.racing),
      version_name: "3.4.2",
      is_game: true,
      recommended_orientation: "landscape",
      icon_data_url: makeAppIconDataUrl("#ef4444", "#f97316", "A"),
    },
    {
      package_name: "com.example.browser",
      label: pick("Browser", demoStrings.apps.browser),
      version_name: "131.0",
      is_game: false,
      recommended_orientation: "auto",
      icon_data_url: makeAppIconDataUrl("#0ea5e9", "#2563eb", "B"),
    },
    {
      package_name: "com.example.terminal",
      label: pick("Shell Box", demoStrings.apps.terminal),
      version_name: "2.1.0",
      is_game: false,
      recommended_orientation: "auto",
      icon_data_url: makeAppIconDataUrl("#1e293b", "#475569", ">_"),
    },
    {
      package_name: "com.example.notes",
      label: pick("Field Notes", demoStrings.apps.notes),
      version_name: "1.9.4",
      is_game: false,
      recommended_orientation: "portrait",
      icon_data_url: makeAppIconDataUrl("#eab308", "#f59e0b", "N"),
    },
    {
      package_name: "com.example.photos",
      label: pick("Gallery", demoStrings.apps.photos),
      version_name: "4.2.1",
      is_game: false,
      recommended_orientation: "auto",
      icon_data_url: makeAppIconDataUrl("#10b981", "#0d9488", "G"),
    },
    {
      package_name: "com.example.music",
      label: pick("Wave Music", demoStrings.apps.music),
      version_name: "5.0.8",
      is_game: false,
      recommended_orientation: "portrait",
      icon_data_url: makeAppIconDataUrl("#ec4899", "#8b5cf6", "♪"),
    },
  ];
}

function connectDemoDeviceById(deviceId: string): ConnectedHostView {
  const existing = connectedHostsMap.get(deviceId);
  if (existing) return existing;
  const dev = findDemoDevice(deviceId) ?? DEMO_DEVICES[0];
  if (!dev.online) {
    throw new Error("HOST_OFFLINE");
  }
  const view = demoConnectedHost(dev);
  connectedHostsMap.set(dev.id, view);
  return view;
}

// ---------------------------------------------------------------------------
// Command dispatcher (`demoInvoke`)
// ---------------------------------------------------------------------------

export async function demoInvoke<T>(
  cmd: string,
  args: Record<string, unknown> = {}
): Promise<T> {
  if (
    !(typeof __KUKU_STORE_CHANNEL__ !== "undefined" && __KUKU_STORE_CHANNEL__) &&
    cmd === "get_hot_ui_boot_descriptor"
  ) {
    return {
      active: false,
      version: DEMO_APP_VERSION,
      nativeVersion: DEMO_APP_VERSION,
      baseUrl: "",
      entryJs: "",
      cssFiles: [],
    } as unknown as T;
  }

  switch (cmd) {
    case "confirm_hot_ui_healthy":
    case "report_hot_ui_boot_failure":
    case "confirm_app_boot_healthy":
    case "dismiss_auto_rollback_notice":
      return undefined as unknown as T;

    case "get_ota_rollback_status":
      return {
        canRollback: false,
        track: null,
        fromVersion: null,
        toVersion: null,
        fromSource: null,
        updatedAtMs: null,
        allowRollback: true,
        suppressedVersions: [],
        autoRollbackNotice: null,
        hasPendingFeedback: false,
      } as unknown as T;

    case "flush_pending_rollback_feedback":
      return null as unknown as T;

    case "get_build_flavor_info":
      return demoBuildFlavor() as unknown as T;

    case "get_remote_frame_ws_port":
      return 0 as unknown as T;

    case "issue_remote_frame_ws_ticket":
      return { port: 0, ticket: "" } as unknown as T;

    case "get_agent_host_status":
      return { ...agentStatusState } as unknown as T;

    case "set_local_device_name": {
      const name = typeof args.deviceName === "string" && args.deviceName.trim()
        ? args.deviceName.trim()
        : DEMO_SELF_NAME;
      agentStatusState = { ...agentStatusState, host_name: name };
      return { ...agentStatusState } as unknown as T;
    }

    case "rename_mesh_device": {
      const targetId = String(args.deviceId ?? "").trim();
      const name = String(args.displayName ?? "").trim().slice(0, 48);
      if (targetId === DEMO_SELF_DEVICE_ID && name) {
        agentStatusState = { ...agentStatusState, host_name: name };
      }
      return {
        device_id: targetId,
        display_name: name,
        updated_at_ms: Date.now(),
      } as unknown as T;
    }

    case "set_agent_host_preferences": {
      agentStatusState = {
        ...agentStatusState,
        remember_hosting_state:
          typeof args.rememberHostingState === "boolean"
            ? args.rememberHostingState
            : agentStatusState.remember_hosting_state,
        launch_at_login:
          typeof args.launchAtLogin === "boolean"
            ? args.launchAtLogin
            : agentStatusState.launch_at_login,
        close_to_tray:
          typeof args.closeToTray === "boolean"
            ? args.closeToTray
            : agentStatusState.close_to_tray,
        silent_autostart:
          typeof args.silentAutostart === "boolean"
            ? args.silentAutostart
            : agentStatusState.silent_autostart,
        lan_only_mode:
          typeof args.lanOnlyMode === "boolean"
            ? args.lanOnlyMode
            : agentStatusState.lan_only_mode,
        guard_banner_mode:
          typeof args.guardBannerMode === "string" && args.guardBannerMode.trim()
            ? args.guardBannerMode
            : agentStatusState.guard_banner_mode,
        mobile_guard_overlay_mode:
          typeof args.mobileGuardOverlayMode === "string" && args.mobileGuardOverlayMode.trim()
            ? args.mobileGuardOverlayMode
            : agentStatusState.mobile_guard_overlay_mode,
      };
      return { ...agentStatusState } as unknown as T;
    }

    case "set_agent_security_pin": {
      const pin = typeof args.pin === "string" ? args.pin.trim() : "";
      agentStatusState = {
        ...agentStatusState,
        has_static_pin: Boolean(pin),
        has_custom_password: Boolean(pin),
      };
      return { ...agentStatusState } as unknown as T;
    }

    case "set_agent_security_options": {
      agentStatusState = {
        ...agentStatusState,
        dynamic_token_enabled:
          typeof args.dynamicTokenEnabled === "boolean"
            ? args.dynamicTokenEnabled
            : agentStatusState.dynamic_token_enabled,
        manual_approval_enabled:
          typeof args.manualApprovalEnabled === "boolean"
            ? args.manualApprovalEnabled
            : agentStatusState.manual_approval_enabled,
        require_verify_for_same_account:
          typeof args.requireVerifyForSameAccount === "boolean"
            ? args.requireVerifyForSameAccount
            : agentStatusState.require_verify_for_same_account,
        lan_only_mode:
          typeof args.lanOnlyMode === "boolean"
            ? args.lanOnlyMode
            : agentStatusState.lan_only_mode,
        guard_banner_mode:
          typeof args.guardBannerMode === "string" && args.guardBannerMode.trim()
            ? args.guardBannerMode
            : agentStatusState.guard_banner_mode,
        mobile_guard_overlay_mode:
          typeof args.mobileGuardOverlayMode === "string" && args.mobileGuardOverlayMode.trim()
            ? args.mobileGuardOverlayMode
            : agentStatusState.mobile_guard_overlay_mode,
      };
      return { ...agentStatusState } as unknown as T;
    }

    case "rotate_agent_dynamic_token": {
      const alphabet = "abcdefghjkmnpqrstuvwxyz23456789";
      let next = "";
      for (let i = 0; i < 6; i++) {
        next += alphabet[Math.floor(Math.random() * alphabet.length)];
      }
      agentStatusState = {
        ...agentStatusState,
        dynamic_token: next,
        dynamic_token_expires_at_ms: Date.now() + 5 * 60_000,
      };
      return { ...agentStatusState } as unknown as T;
    }

    case "set_agent_terminal_and_mcp_options": {
      agentStatusState = {
        ...agentStatusState,
        allow_remote_terminal:
          typeof args.allowRemoteTerminal === "boolean"
            ? args.allowRemoteTerminal
            : agentStatusState.allow_remote_terminal,
        allow_guest_power_control:
          typeof args.allowGuestPowerControl === "boolean"
            ? args.allowGuestPowerControl
            : agentStatusState.allow_guest_power_control,
        mcp_allowed:
          typeof args.mcpAllowed === "boolean"
            ? args.mcpAllowed
            : agentStatusState.mcp_allowed,
        mcp_allow_terminal_exec:
          typeof args.mcpAllowTerminalExec === "boolean"
            ? args.mcpAllowTerminalExec
            : agentStatusState.mcp_allow_terminal_exec,
        mcp_allow_file_read:
          typeof args.mcpAllowFileRead === "boolean"
            ? args.mcpAllowFileRead
            : agentStatusState.mcp_allow_file_read,
        mcp_allow_file_write:
          typeof args.mcpAllowFileWrite === "boolean"
            ? args.mcpAllowFileWrite
            : agentStatusState.mcp_allow_file_write,
        mcp_allow_screen_capture:
          typeof args.mcpAllowScreenCapture === "boolean"
            ? args.mcpAllowScreenCapture
            : agentStatusState.mcp_allow_screen_capture,
        mcp_allow_gui_input:
          typeof args.mcpAllowGuiInput === "boolean"
            ? args.mcpAllowGuiInput
            : agentStatusState.mcp_allow_gui_input,
        filesystem_scope:
          typeof args.filesystemScope === "string" && args.filesystemScope.trim()
            ? args.filesystemScope.trim()
            : agentStatusState.filesystem_scope,
      };
      return { ...agentStatusState } as unknown as T;
    }

    case "set_agent_port_mapping_options": {
      agentStatusState = {
        ...agentStatusState,
        allow_port_mapping:
          typeof args.allowPortMapping === "boolean"
            ? args.allowPortMapping
            : agentStatusState.allow_port_mapping,
        port_mapping_scope:
          typeof args.portMappingScope === "string" && args.portMappingScope.trim()
            ? args.portMappingScope
            : agentStatusState.port_mapping_scope,
      };
      return { ...agentStatusState } as unknown as T;
    }

    case "update_p2p_port_settings": {
      agentStatusState = {
        ...agentStatusState,
        custom_p2p_port: Number(args.customP2pPort ?? agentStatusState.custom_p2p_port ?? 0) || 0,
        external_wan_host:
          typeof args.externalWanHost === "string" ? args.externalWanHost : null,
        external_wan_port: Number(args.externalWanPort ?? 0) || 0,
        enable_local_upnp:
          typeof args.enableLocalUpnp === "boolean"
            ? args.enableLocalUpnp
            : agentStatusState.enable_local_upnp,
      };
      return { ...agentStatusState } as unknown as T;
    }

    case "begin_mobile_host_antifraud_challenge": {
      const reqLocale = String(args.locale ?? "").trim().toLowerCase();
      const targetLocale = !reqLocale || reqLocale.startsWith("zh") ? "zh-CN" : "en-US";
      return {
        challenge_id: "demo-mafc-001",
        stage_seconds: 15,
        total_stages: 6,
        required_phrase: translateDirect(targetLocale, "agentShield.mobileAntiFraudPhraseAndroid"),
        mobile_self_account_only: true,
        warnings: [1, 3, 5].map((step) => ({
          step,
          title: translateDirect(targetLocale, `agentShield.mobileAntiFraudWarn${step}Title`),
          body: translateDirect(targetLocale, `agentShield.mobileAntiFraudWarn${step}Body`),
        })),
        quizzes: [2, 4, 6].map((step) => ({
          step,
          paired_warning_step: step - 1,
          question: translateDirect(targetLocale, `agentShield.mobileAntiFraudQuiz${step}Question`),
          options: [0, 1, 2, 3].map((idx) => ({
            option_id: `demo-opt-${step}-${idx}`,
            label: translateDirect(targetLocale, `agentShield.mobileAntiFraudQuiz${step}Opt${idx}`),
          })),
        })),
      } as unknown as T;
    }

    case "advance_mobile_host_antifraud_step": {
      const step = Number(args.step ?? 1);
      return {
        current_step: Math.min(6, step + 1),
        total_stages: 6,
        stage_seconds: 15,
      } as unknown as T;
    }

    case "submit_mobile_host_antifraud_quiz": {
      const step = Number(args.step ?? 2);
      const optionId = String(args.optionId ?? "");
      if (!optionId.endsWith("-0")) {
        throw new Error("MOBILE_ANTIFRAUD_QUIZ_WRONG: demo quiz wrong");
      }
      return {
        passed: true,
        advanced: true,
        next_step: Math.min(6, step + 1),
        remaining_seconds: 0,
      } as unknown as T;
    }

    case "cancel_mobile_host_antifraud_challenge":
      return undefined as unknown as T;

    case "resume_agent_hosting":
      agentStatusState = { ...agentStatusState, listening: true, shield_paused: false };
      return { ...agentStatusState } as unknown as T;

    case "stop_all_agent_sessions":
      agentStatusState = {
        ...agentStatusState,
        listening: false,
        shield_paused: true,
        active_controllers: [],
      };
      return { ...agentStatusState } as unknown as T;

    case "disconnect_active_agent_sessions":
      agentStatusState = { ...agentStatusState, active_controllers: [] };
      return { ...agentStatusState } as unknown as T;

    case "resolve_incoming_control_approval":
    case "resolve_manual_approval":
      return { ...agentStatusState } as unknown as T;

    case "get_private_cloud_config":
    case "clear_private_cloud_config":
      return {
        enabled: false,
        ws_url: "",
        has_key: false,
        peer_code: DEMO_SELF_DEVICE_ID,
        device_id: DEMO_SELF_DEVICE_ID,
      } satisfies PrivateCloudStatusView as unknown as T;

    case "set_private_cloud_config":
      return {
        enabled: true,
        ws_url: String(args.nodeAddr ?? "wss://relay-nas.example.net:17690"),
        has_key: Boolean(args.accessKey),
        peer_code: DEMO_SELF_DEVICE_ID,
        device_id: DEMO_SELF_DEVICE_ID,
      } satisfies PrivateCloudStatusView as unknown as T;

    case "list_private_cloud_peers":
      return [] as unknown as T;

    case "get_account_session":
    case "refresh_cloud_session":
    case "refresh_cloud_policy":
      return { ...accountState } as unknown as T;

    case "update_account_profile": {
      accountState = {
        ...accountState,
        display_name:
          typeof args.displayName === "string" && args.displayName.trim()
            ? args.displayName.trim()
            : accountState.display_name,
        avatar: typeof args.avatar === "string" ? args.avatar : accountState.avatar,
        client_prefs_json:
          typeof args.clientPrefsJson === "string"
            ? args.clientPrefsJson
            : accountState.client_prefs_json,
      };
      return { ...accountState } as unknown as T;
    }

    case "sign_out_account":
    case "expire_temporary_session":
      return { ...accountState, signed_in: false } as unknown as T;

    case "list_cloud_mesh_nodes":
      return demoMeshNodes() as unknown as T;

    case "list_official_relay_nodes": {
      const now = Date.now();
      const relays: OfficialRelayNodeCert[] = [
        {
          node_id: "relay-hk-premium-01",
          display_name: pick("Hong Kong BGP Premium #1", demoStrings.relays.hkPremium),
          region: "ap-hk",
          ws_url: "wss://hk-bgp-01.example.net:443",
          https_url: "https://hk-bgp-01.example.net",
          supports_http_tunnel: true,
          tls_enabled: true,
          pool_kind: "community_contributed",
          pool_tier: "premium",
          max_parallel_lanes: 16,
          node_pubkey_hex: "11".repeat(32),
          issued_at_ms: now - 3_600_000,
          expires_at_ms: now + 86_400_000,
          signature_hex: "1a".repeat(32),
        },
        {
          node_id: "relay-jp-premium-02",
          display_name: pick("Tokyo NTT Premium #2", demoStrings.relays.jpPremium),
          region: "ap-jp",
          ws_url: "wss://jp-ntt-02.example.net:443",
          https_url: "https://jp-ntt-02.example.net",
          supports_http_tunnel: true,
          tls_enabled: true,
          pool_kind: "community_contributed",
          pool_tier: "premium",
          max_parallel_lanes: 16,
          node_pubkey_hex: "12".repeat(32),
          issued_at_ms: now - 3_600_000,
          expires_at_ms: now + 86_400_000,
          signature_hex: "1b".repeat(32),
        },
        {
          node_id: "relay-sgp-01",
          display_name: pick("Singapore Edge 01", demoStrings.relays.sgp),
          region: "ap-southeast-1",
          ws_url: "wss://relay-sgp-01.example.net:443",
          https_url: "https://relay-sgp-01.example.net",
          supports_http_tunnel: true,
          tls_enabled: true,
          pool_kind: "official_managed",
          pool_tier: "standard",
          max_parallel_lanes: 16,
          node_pubkey_hex: "01".repeat(32),
          issued_at_ms: now - 3_600_000,
          expires_at_ms: now + 86_400_000,
          signature_hex: "ab".repeat(32),
        },
        {
          node_id: "relay-sg-std-01",
          display_name: pick("Singapore Community SG-01", demoStrings.relays.sgStd),
          region: "ap-sg",
          ws_url: "wss://sg-std-01.example.net:443",
          https_url: "https://sg-std-01.example.net",
          supports_http_tunnel: true,
          tls_enabled: true,
          pool_kind: "community_contributed",
          pool_tier: "standard",
          max_parallel_lanes: 8,
          node_pubkey_hex: "02".repeat(32),
          issued_at_ms: now - 3_600_000,
          expires_at_ms: now + 86_400_000,
          signature_hex: "cd".repeat(32),
        },
        {
          node_id: "relay-fra-01",
          display_name: pick("Frankfurt Community FRA-01", demoStrings.relays.fra),
          region: "eu-central-1",
          ws_url: "wss://relay-fra-01.example.net:443",
          https_url: "https://relay-fra-01.example.net",
          supports_http_tunnel: true,
          tls_enabled: true,
          pool_kind: "community_contributed",
          pool_tier: "onboarding",
          max_parallel_lanes: 8,
          node_pubkey_hex: "03".repeat(32),
          issued_at_ms: now - 3_600_000,
          expires_at_ms: now + 86_400_000,
          signature_hex: "ef".repeat(32),
        },
      ];
      return relays as unknown as T;
    }

    case "get_ui_preferences":
      return {
        ...uiPrefsState,
        language: demoLanguageTag(),
      } as unknown as T;

    case "sync_ui_preferences": {
      uiPrefsState = {
        ...uiPrefsState,
        language:
          typeof args.language === "string" && args.language.trim()
            ? args.language
            : uiPrefsState.language,
        theme:
          args.theme === "dark" || args.theme === "light" ? args.theme : uiPrefsState.theme,
        prefer_official_relay_only:
          typeof args.preferOfficialRelayOnly === "boolean"
            ? args.preferOfficialRelayOnly
            : uiPrefsState.prefer_official_relay_only,
        keep_connection_on_stage_exit:
          typeof args.keepConnectionOnStageExit === "boolean"
            ? args.keepConnectionOnStageExit
            : uiPrefsState.keep_connection_on_stage_exit,
        mobile_auto_pip_on_background:
          typeof args.mobileAutoPipOnBackground === "boolean"
            ? args.mobileAutoPipOnBackground
            : uiPrefsState.mobile_auto_pip_on_background,
        preferred_self_hosted_relay_id:
          args.preferredSelfHostedRelayId !== undefined
            ? (args.preferredSelfHostedRelayId as string | null)
            : uiPrefsState.preferred_self_hosted_relay_id,
        relay_sync_enabled:
          typeof args.relaySyncEnabled === "boolean"
            ? args.relaySyncEnabled
            : uiPrefsState.relay_sync_enabled,
        relay_sync_include_keys:
          typeof args.relaySyncIncludeKeys === "boolean"
            ? args.relaySyncIncludeKeys
            : uiPrefsState.relay_sync_include_keys,
        boss_key_enabled:
          typeof args.bossKeyEnabled === "boolean"
            ? args.bossKeyEnabled
            : uiPrefsState.boss_key_enabled,
        boss_key_shortcut:
          typeof args.bossKeyShortcut === "string" && args.bossKeyShortcut.trim()
            ? args.bossKeyShortcut
            : uiPrefsState.boss_key_shortcut,
        boss_key_mute_audio:
          typeof args.bossKeyMuteAudio === "boolean"
            ? args.bossKeyMuteAudio
            : uiPrefsState.boss_key_mute_audio,
        boss_key_hide_tray:
          typeof args.bossKeyHideTray === "boolean"
            ? args.bossKeyHideTray
            : uiPrefsState.boss_key_hide_tray,
        connection_route_mode:
          typeof args.connectionRouteMode === "string"
            ? args.connectionRouteMode
            : uiPrefsState.connection_route_mode,
        relay_transport_mode:
          typeof args.relayTransportMode === "string"
            ? args.relayTransportMode
            : uiPrefsState.relay_transport_mode,
        relay_disable_dscp:
          typeof args.relayDisableDscp === "boolean"
            ? args.relayDisableDscp
            : uiPrefsState.relay_disable_dscp,
        direct_encryption_mode:
          typeof args.directEncryptionMode === "string"
            ? args.directEncryptionMode
            : uiPrefsState.direct_encryption_mode,
        allow_wan_p2p_unencrypted:
          typeof args.allowWanP2pUnencrypted === "boolean"
            ? args.allowWanP2pUnencrypted
            : uiPrefsState.allow_wan_p2p_unencrypted,
        host_min_direct_encryption_mode:
          typeof args.hostMinDirectEncryptionMode === "string"
            ? args.hostMinDirectEncryptionMode
            : uiPrefsState.host_min_direct_encryption_mode,
      };
      emitDemoEvent("kuku-ui-preferences-updated", uiPrefsState);
      return { ...uiPrefsState } as unknown as T;
    }

    case "get_relay_sync_passphrase":
    case "get_session_prefs_sync_passphrase":
      return null as unknown as T;

    case "set_session_prefs_sync_passphrase":
      return undefined as unknown as T;

    case "list_self_hosted_relays":
      return [...selfHostedRelaysState] as unknown as T;

    case "replace_self_hosted_relays":
      selfHostedRelaysState = Array.isArray(args.nodes)
        ? (args.nodes as SelfHostedRelayNode[])
        : selfHostedRelaysState;
      return [...selfHostedRelaysState] as unknown as T;

    case "remove_self_hosted_relay": {
      const id = String(args.id ?? "");
      selfHostedRelaysState = selfHostedRelaysState.filter((r) => r.id !== id);
      return [...selfHostedRelaysState] as unknown as T;
    }

    case "list_saved_bookmarks":
      return [...savedBookmarksState] as unknown as T;

    case "remove_saved_bookmark": {
      const hid = typeof args.hostId === "string" ? args.hostId : "";
      const addr = typeof args.addr === "string" ? args.addr : "";
      savedBookmarksState = savedBookmarksState.filter(
        (b) => (hid ? b.host_id !== hid : true) && (addr ? b.addr !== addr : true)
      );
      return [...savedBookmarksState] as unknown as T;
    }

    case "list_builtin_keymap_presets":
      return BUILTIN_KEYMAPS.map((k) => k.summary) as unknown as T;

    case "get_builtin_keymap_profile": {
      const pid = String(args.presetId ?? "");
      const pkg = String(args.packageName ?? "*");
      const found = BUILTIN_KEYMAPS.find((k) => k.summary.id === pid) ?? BUILTIN_KEYMAPS[0];
      return { ...found.profile, package_name: pkg } as unknown as T;
    }

    case "scan_lan_hosts": {
      const peers: DiscoveredPeer[] = [
        {
          addr: "192.168.1.41:17589",
          beacon: {
            protocol_version: 1,
            host_id: "529047316",
            host_name: "Design-iMac",
            platform: "macOS 14",
            krp_port: 17589,
            requires_pin: false,
            target_count: 1,
            running_count: 1,
          },
        },
        {
          addr: "192.168.1.36:17589",
          beacon: {
            protocol_version: 1,
            host_id: "615402398",
            host_name: "Alex's MacBook Pro",
            platform: "macOS 15",
            krp_port: 17589,
            requires_pin: false,
            target_count: 1,
            running_count: 1,
          },
        },
      ];
      return peers as unknown as T;
    }

    case "take_pending_package_paths":
      return [] as unknown as T;

    case "take_pending_launch_uri":
    case "get_pending_crash_report":
    case "record_frontend_fatal_error":
      return null as unknown as T;

    case "get_desktop_permissions":
    case "request_desktop_permission":
      return {
        supported: true,
        platform: "macos",
        screen_capture_granted: true,
        input_control_granted: true,
        is_elevated: true,
        firewall_ready: true,
      } satisfies DesktopPermissionStatus as unknown as T;

    case "list_port_mapping_rules":
    case "reconcile_host_port_mappings": {
      const devId = typeof args.deviceId === "string" ? args.deviceId : "";
      const list = devId
        ? portMappingRulesState.filter((r) => r.rule.device_id === devId)
        : portMappingRulesState;
      return [...list] as unknown as T;
    }

    case "toggle_port_mapping_rule": {
      const rid = String(args.ruleId ?? "");
      const enabled = Boolean(args.enabled);
      portMappingRulesState = portMappingRulesState.map((item) =>
        item.rule.rule_id === rid
          ? {
              ...item,
              rule: { ...item.rule, enabled, updated_at_ms: Date.now() },
              status: enabled ? "active" : "disabled",
            }
          : item
      );
      return (
        portMappingRulesState.find((r) => r.rule.rule_id === rid) ?? portMappingRulesState[0]
      ) as unknown as T;
    }

    case "export_port_mapping_sync_snapshot":
      return {
        rules: portMappingRulesState.map((r) => r.rule),
        deleted_ids: {},
        updated_at_ms: Date.now(),
      } as unknown as T;

    case "merge_port_mapping_rules_from_cloud":
      return {
        snapshot: args.snapshot ?? { rules: [], deleted_ids: {}, updated_at_ms: 0 },
        changedLocal: false,
      } as unknown as T;

    case "pick_free_local_port":
      return 18420 as unknown as T;

    case "list_ephemeral_tunnels":
      return [] as unknown as T;

    case "close_ephemeral_tunnel":
      return 0 as unknown as T;

    case "force_official_update_check":
    case "check_app_update":
      return {
        current_version: DEMO_APP_VERSION,
        latest_version: DEMO_APP_VERSION,
        has_update: false,
        product: "kuku-remote",
        platform_slot: "macos-arm64",
        file_name: "",
        file_size_bytes: 0,
        sha256: "",
        download_url: "",
        published_at: "2026-12-14",
        update_mode: "none",
      } satisfies AppUpdateCheckView as unknown as T;

    case "check_remote_host_update":
      return {
        host_id: String(args.hostId ?? ""),
        current_version: DEMO_APP_VERSION,
        latest_version: null,
        update_mode: "none",
        stage: "up_to_date",
        percent: 100,
        file_size_bytes: 0,
        changelog: null,
        detail: "Up to date",
      } as unknown as T;

    case "export_remote_host_diagnostic_logs_zip":
    case "fetch_remote_host_diagnostic_log_summary":
      throw new Error("remote_diag_export_unsupported");

    case "fetch_official_announcements":
      return demoAnnouncements() as unknown as T;

    case "fetch_app_changelogs":
      return demoChangelogs() as unknown as T;

    case "get_stage_window_tabs":
    case "activate_stage_window_tab":
    case "update_stage_window_tab_target":
    case "reorder_stage_window_tab":
    case "close_stage_window_tab":
    case "merge_all_stage_windows_into_current":
      return {
        windowLabel: "main",
        tabs: [],
        activeIndex: 0,
        dedicatedSlot: false,
      } satisfies StageWindowTabsPayload as unknown as T;

    case "list_open_stage_windows":
      return [] as unknown as T;

    case "get_boss_key_status":
      return {
        enabled: Boolean(uiPrefsState.boss_key_enabled),
        shortcut: uiPrefsState.boss_key_shortcut || "Ctrl+Alt+Q",
        registered: true,
        hidden: false,
        muteAudio: Boolean(uiPrefsState.boss_key_mute_audio),
        hideTray: Boolean(uiPrefsState.boss_key_hide_tray),
        errorCode: null,
        backend: "macos",
      } satisfies BossKeyStatusView as unknown as T;

    case "get_network_proxy_settings":
      return { ...networkProxyState } as unknown as T;

    case "set_network_proxy_settings":
      networkProxyState = {
        mode: (args.mode as NetworkProxySettingsView["mode"]) ?? "system",
        customUrl: String(args.customUrl ?? ""),
        controlPlaneOnly: Boolean(args.controlPlaneOnly),
        bypassHosts: String(args.bypassHosts ?? ""),
        detectedSystemProxy: null,
      };
      emitDemoEvent("kuku-network-proxy-updated", networkProxyState);
      return { ...networkProxyState } as unknown as T;

    case "test_network_proxy":
      return {
        ok: true,
        latencyMs: 14,
        httpStatus: 200,
        connectTunnelOk: true,
        effectiveProxyDisplay: "Direct",
        error: null,
      } as unknown as T;

    case "get_mcp_control_states":
      return [] as unknown as T;

    case "get_mcp_audit_recent":
      return [
        {
          ts_ms: Date.now() - 120_000,
          tool: "kuku_terminal_exec",
          host_id: "907318264",
          ok: true,
        },
      ] as unknown as T;

    case "get_dynamic_network_profile":
    case "sync_dynamic_network_profile":
      return {
        revision: 14,
        profile_label: "krp-adaptive-v2",
        updated_at_ms: Date.now(),
        enable_ipv6_direct: true,
        enable_cgnat_direct: true,
        enable_stun_discovery: true,
        stun_servers: ["stun.example.net:3478"],
        stun_timeout_ms: 900,
        enable_udp_hole_punch: true,
        enable_tcp_simul_open: true,
        force_relay_only: false,
        lan_probe_timeout_ms: 350,
        wan_probe_timeout_ms: 1400,
        lan_head_start_ms: 40,
        ipv6_head_start_ms: 80,
        wan_ipv4_head_start_ms: 120,
        relay_p2p_tiebreak_ms: 280,
        enable_krp_udp_lan: true,
        enable_krp_udp_wan: true,
        enable_relay_udp: true,
        fec_enabled: true,
        wan_max_inflight_kb: 1024,
        lan_default_fps: 144,
        wan_p2p_default_fps: 120,
        relay_default_fps: 60,
        lan_auto_bitrate_kbps: 45_000,
        wan_p2p_auto_bitrate_kbps: 24_000,
        relay_auto_bitrate_kbps: 10_000,
        wan_max_height_px: 2160,
        relay_max_height_px: 1440,
        multi_viewer_fps_cap: 60,
        win_prefer_hw_mft: true,
      } satisfies DynamicNetworkProfile as unknown as T;

    case "get_macos_prelogin_status":
      return { ...macosPreloginState } as unknown as T;

    case "install_macos_prelogin_service":
      macosPreloginState = { ...macosPreloginState, service_installed: true };
      return { ...macosPreloginState } as unknown as T;

    case "uninstall_macos_prelogin_service":
      macosPreloginState = { ...macosPreloginState, service_installed: false };
      return { ...macosPreloginState } as unknown as T;

    case "get_keep_awake_status":
      return { ...keepAwakeState } as unknown as T;

    case "set_keep_awake_preferences": {
      const enabled =
        typeof args.enabled === "boolean" ? args.enabled : keepAwakeState.enabled;
      const preventLidSleep =
        typeof args.preventLidSleep === "boolean"
          ? args.preventLidSleep
          : keepAwakeState.prevent_lid_sleep;
      const onlyOnAcPower =
        typeof args.onlyOnAcPower === "boolean"
          ? args.onlyOnAcPower
          : Boolean(keepAwakeState.only_on_ac_power);
      const onAcPower = keepAwakeState.on_ac_power ?? true;
      const pausedOnBattery = (enabled || preventLidSleep) && onlyOnAcPower && !onAcPower;
      const active = (enabled || preventLidSleep) && !pausedOnBattery;
      keepAwakeState = {
        ...keepAwakeState,
        enabled: enabled || preventLidSleep,
        prevent_lid_sleep: pausedOnBattery ? false : preventLidSleep,
        only_on_ac_power: onlyOnAcPower,
        on_ac_power: onAcPower,
        paused_on_battery: pausedOnBattery,
        active,
        method: !active
          ? "idle"
          : preventLidSleep
            ? "caffeinate+pmset_disablesleep"
            : "caffeinate",
        detail: pausedOnBattery
          ? "paused while on battery power (only-on-AC enabled)"
          : !active
            ? ""
            : preventLidSleep
              ? "caffeinate active with session closed-lid sleep disabled"
              : "caffeinate preventing idle and system sleep",
      };
      return { ...keepAwakeState } as unknown as T;
    }

    case "get_windows_prelogin_status":
      return {
        supported: false,
        service_installed: false,
        service_running: false,
        sas_enabled: false,
      } satisfies WindowsPreloginStatus as unknown as T;

    case "get_linux_prelogin_status":
    case "install_linux_prelogin_service":
    case "uninstall_linux_prelogin_service":
    case "set_linux_prefer_drm_capture":
      return {
        supported: false,
        service_installed: false,
        service_running: false,
        helper_connected: false,
        drm_capable: false,
        active_crtc_count: 0,
        uinput_ready: false,
        active_display_manager: null,
        nvidia_modeset_ok: null,
        prefer_drm_capture: Boolean(args.enabled),
        is_appimage: false,
        detail: "Demo mode",
      } satisfies LinuxPreloginStatus as unknown as T;

    case "set_linux_close_portal_on_idle":
      agentStatusState = {
        ...agentStatusState,
        linux_close_portal_on_idle: Boolean(args.enabled),
      };
      return { ...agentStatusState } as unknown as T;

    case "set_native_system_key_capture":
      return false as unknown as T;

    case "reset_linux_wayland_portal_token":
      return {
        supported: true,
        platform: "macos",
        screen_capture_granted: true,
        input_control_granted: true,
        is_elevated: true,
        firewall_ready: true,
      } satisfies DesktopPermissionStatus as unknown as T;

    case "get_virtual_display_host_status":
      return { ...vddStatusState } as unknown as T;

    case "set_headless_virtual_display_pref":
      vddStatusState = {
        ...vddStatusState,
        headless_auto_enabled: Boolean(args.enabled),
      };
      return { ...vddStatusState } as unknown as T;

    case "prepare_local_virtual_display_driver":
    case "set_local_virtual_display_active":
      return { ...vddStatusState } as unknown as T;

    case "get_mcp_gateway_status":
      return { ...mcpGatewayState } as unknown as T;

    case "set_mcp_gateway_enabled":
      mcpGatewayState = { ...mcpGatewayState, running: Boolean(args.enabled) };
      return { ...mcpGatewayState } as unknown as T;

    case "set_mcp_allow_operate":
      mcpGatewayState = { ...mcpGatewayState, allow_agent_operate: Boolean(args.allow) };
      return { ...mcpGatewayState } as unknown as T;

    case "list_trusted_controllers":
      return [...trustedControllersState] as unknown as T;

    case "revoke_trusted_controller": {
      const idOrPub = String(args.idOrPubkey ?? "");
      trustedControllersState = trustedControllersState.filter(
        (c) => c.controller_id !== idOrPub && c.pubkey_hex !== idOrPub
      );
      return [...trustedControllersState] as unknown as T;
    }

    case "clear_trusted_controllers": {
      const removed = trustedControllersState.length;
      trustedControllersState = [];
      return removed as unknown as T;
    }

    case "list_security_audit_logs": {
      const now = Date.now();
      const logs: SecurityAuditRecord[] = [
        {
          ts_ms: now - 240_000,
          event: "auth_verified_same_account",
          session_id: "sess-demo-01",
          client_name: "Alex's MacBook Pro",
          client_platform: "macos",
          controller_fingerprint: "7b2e:19c4:8a01:3d5e",
          peer_desc: "192.168.1.36:17589",
          detail: "Trusted controller Ed25519 signature verified",
        },
        {
          ts_ms: now - 3_600_000,
          event: "session_ended_auto_lock",
          session_id: "sess-demo-00",
          client_name: "Pixel 9 Pro",
          client_platform: "android",
          controller_fingerprint: "31a8:f5d2:09c7:4b8e",
          peer_desc: "relay-sgp-02.example.net",
          detail: "Host screen locked on disconnect",
        },
      ];
      return logs as unknown as T;
    }

    case "list_control_oauth_providers":
      return [] as PublicOAuthProviderBrief[] as unknown as T;

    case "capture_target_thumbnail": {
      const hostId = String(args.hostId ?? "");
      const maxWidth = Number(args.maxWidth ?? 384) || 384;
      const dev = findDemoDevice(hostId);
      const scene: DemoSceneKind = dev?.scene ?? "windows";
      return renderSceneThumbnail(scene, maxWidth) as unknown as T;
    }

    case "capture_target_thumbnail_if_changed": {
      const hostId = String(args.hostId ?? "");
      const maxWidth = Number(args.maxWidth ?? 384) || 384;
      const dev = findDemoDevice(hostId);
      const scene: DemoSceneKind = dev?.scene ?? "windows";
      const dhashHex = `demo-${scene}-${maxWidth}`;
      if (args.knownDhashHex && String(args.knownDhashHex) === dhashHex) {
        return { unchanged: true, data_url: null, dhash_hex: dhashHex } as unknown as T;
      }
      return {
        unchanged: false,
        data_url: renderSceneThumbnail(scene, maxWidth),
        dhash_hex: dhashHex,
      } as unknown as T;
    }

    case "list_connected_hosts":
      return Array.from(connectedHostsMap.values()) as unknown as T;

    case "smart_connect_mesh_node": {
      const node = args.node as MeshNodeSummary | undefined;
      const devId = node?.device_id ?? String(args.targetDeviceId ?? "482913075");
      return connectDemoDeviceById(devId) as unknown as T;
    }

    case "probe_direct_endpoints": {
      const addrs = Array.isArray(args.addrs) ? (args.addrs as string[]) : [];
      return addrs.map((addr, idx) => ({
        addr,
        reachable: true,
        rtt_ms: /^(192\.168|10\.|172\.(1[6-9]|2\d|3[01]))/.test(addr)
          ? 2 + (idx % 4)
          : /^100\.(6[4-9]|[7-9]\d|1[01]\d|12[0-7])\./.test(addr)
          ? 12 + (idx % 6)
          : 24 + (idx % 10),
        error: null,
      })) as unknown as T;
    }

    case "connect_cloud_relay_node":
      return connectDemoDeviceById(String(args.targetDeviceId ?? "482913075")) as unknown as T;

    case "connect_private_cloud_peer_id": {
      const peer = String(args.peerId ?? "").replace(/\s+/g, "");
      const dev = findDemoDevice(peer) ?? DEMO_DEVICES[0];
      return connectDemoDeviceById(dev.id) as unknown as T;
    }

    case "connect_remote_host": {
      const addr = String(args.addr ?? "").trim();
      const dev =
        DEMO_DEVICES.find(
          (d) => d.addr === addr || d.lanAddrs.some((ip) => addr.startsWith(ip))
        ) ?? DEMO_DEVICES[0];
      return connectDemoDeviceById(dev.id) as unknown as T;
    }

    case "reconnect_host_via_relay":
      return connectDemoDeviceById(String(args.hostId ?? "482913075")) as unknown as T;

    case "ensure_remote_app_ready": {
      const launch = args.launch as { host?: string } | undefined;
      return connectDemoDeviceById(launch?.host ?? "260871539") as unknown as T;
    }

    case "disconnect_remote_host": {
      connectedHostsMap.delete(String(args.hostId ?? ""));
      return undefined as unknown as T;
    }

    case "try_silent_upgrade_connection":
      return null as unknown as T;

    case "refresh_host_targets": {
      const hostId = String(args.hostId ?? "");
      const host = connectedHostsMap.get(hostId) ?? connectDemoDeviceById(hostId);
      return host.targets as unknown as T;
    }

    case "control_remote_target": {
      const hostId = String(args.hostId ?? "");
      const targetId = String(args.targetId ?? "");
      const action = String(args.action ?? "");
      const host = connectedHostsMap.get(hostId) ?? connectDemoDeviceById(hostId);
      if (action === "start" || action === "stop") {
        const nextStatus = action === "start" ? "running" : "stopped";
        const nextTargets = host.targets.map((tg) =>
          tg.id === targetId ? { ...tg, status: nextStatus } : tg
        );
        connectedHostsMap.set(hostId, { ...host, targets: nextTargets });
        return nextTargets as unknown as T;
      }
      return host.targets as unknown as T;
    }

    // Reject multi-window native calls so `App.tsx` opens Stage & Settings inline in the active tab.
    case "open_vm_remote_window":
    case "open_settings_window":
    case "open_standalone_remote_window":
      throw new Error("demo_inline_navigation");

    case "subscribe_remote_stream": {
      const hostId = String(args.hostId ?? "");
      const targetId = String(args.targetId ?? "");
      if (hostId && targetId) {
        subscribedTargetByHost.set(hostId, targetId);
      }
      return undefined as unknown as T;
    }

    case "unsubscribe_remote_stream":
    case "request_remote_keyframe":
    case "send_remote_video_ack":
    case "set_remote_stream_quality":
    case "set_remote_cursor_capture":
    case "release_remote_modifiers":
    case "set_remote_auto_clipboard":
      return undefined as unknown as T;

    case "set_remote_hybrid_gfx_mode":
      return {
        active_pipeline: "classic_video",
        fallback_reason: "unsupported",
      } as unknown as T;

    case "get_host_hybrid_gfx_policy":
      return true as unknown as T;

    case "set_host_hybrid_gfx_policy":
      return Boolean(args.allow) as unknown as T;

    case "set_remote_host_cursor_hidden":
      return "ok" as unknown as T;

    case "poll_remote_frame": {
      const hostId = String(args.hostId ?? "482913075");
      const lastSeq = Number(args.lastSeq ?? 0) || 0;
      const dev = findDemoDevice(hostId) ?? DEMO_DEVICES[0];
      const targetId = subscribedTargetByHost.get(hostId) ?? dev.targets[0]?.id ?? "display-0";
      const [w, h] = sceneSizeFor(dev.scene);
      const buf = renderSceneFrame(`${hostId}:${targetId}`, dev.scene, w, h, lastSeq, 300);
      if (buf.byteLength >= 12) {
        const seq = new DataView(buf).getUint32(8, true);
        latestSeqByHost.set(hostId, seq);
      }
      return buf as unknown as T;
    }

    case "poll_remote_live_meta": {
      const hostId = String(args.hostId ?? "482913075");
      const sinceClipboardSeq = Number(args.sinceClipboardSeq ?? 0) || 0;
      const dev = findDemoDevice(hostId) ?? DEMO_DEVICES[0];
      const prefEnc = (uiPrefsState.direct_encryption_mode as DirectCipherMode) || "weak";
      const effectiveEnc: DirectCipherMode =
        dev.transport !== "direct_p2p"
          ? "full"
          : prefEnc === "none" && !dev.isLan && !uiPrefsState.allow_wan_p2p_unencrypted
          ? "weak"
          : prefEnc;
      const meta: RemoteSessionLiveMeta = {
        cursor_css: "default",
        cursor_visible: true,
        clipboard_seq: sinceClipboardSeq,
        clipboard_text: null,
        live_rtt_ms: dev.rttMs || 6,
        udp_active: dev.transport === "direct_p2p",
        transport_kind: dev.transport,
        addr: dev.addr,
        is_lan: dev.isLan,
        effective_encryption_mode: effectiveEnc,
        capture_ms: 1.6,
        encode_ms: 2.3,
        pacer_ms: 0.7,
        decode_ms: 1.8,
        fec_active: true,
        fec_recovered: 0,
        quality_tier: 1,
        session_state: "connected",
        latest_frame_seq: latestSeqByHost.get(hostId) ?? 0,
      };
      return meta as unknown as T;
    }

    case "list_remote_display_modes": {
      const hostId = String(args.hostId ?? "482913075");
      const targetId = String(args.targetId ?? "display-0");
      const dev = findDemoDevice(hostId) ?? DEMO_DEVICES[0];
      const tg = dev.targets.find((item) => item.id === targetId) ?? dev.targets[0];
      const [w, h] = tg?.resolution ?? [2560, 1440];
      const view: RemoteDisplayModesView = {
        target_id: targetId,
        current: [w, h],
        original: [w, h],
        modes: [
          { width: w, height: h, is_native: true, has_hi_dpi: true },
          { width: 1920, height: 1080, is_native: false, has_hi_dpi: true },
          { width: 1600, height: 900, is_native: false },
          { width: 1280, height: 720, is_native: false },
        ].filter(
          (m, idx, arr) =>
            m.width <= Math.max(w, 1280) &&
            arr.findIndex((x) => x.width === m.width && x.height === m.height) === idx
        ),
        current_hi_dpi: true,
        supports_hi_dpi: true,
        current_scale_percent: 100,
        recommended_scale_percent: 100,
        scale_options: [100, 125, 150, 200],
      };
      return view as unknown as T;
    }

    case "set_remote_display_resolution":
    case "send_remote_key_combo":
    case "host_power_control":
    case "open_remote_local_terminal_co_view":
      return "ok" as unknown as T;

    case "list_remote_apps": {
      const hostId = String(args.hostId ?? "");
      const dev = findDemoDevice(hostId);
      if (dev?.nodeKind === "android_device" || dev?.nodeKind === "kuku_vm_instance") {
        return demoAndroidApps() as unknown as T;
      }
      return [] as unknown as T;
    }

    // -----------------------------------------------------------------------
    // Remote Terminal (`RemoteTerminalView.tsx`)
    // -----------------------------------------------------------------------

    case "check_remote_terminal_environment": {
      const hostId = String(args.hostId ?? "907318264");
      const targetId = String(args.targetId ?? "shell");
      const dev = findDemoDevice(hostId);
      const win = dev?.nodeKind === "windows_desktop";
      const env: TerminalEnvironmentView = {
        target_id: targetId,
        ready: true,
        mux_backend: win ? "conpty" : "tmux",
        mux_version: win ? null : "tmux 3.4",
        available_shells: win ? ["pwsh", "powershell", "cmd"] : ["zsh", "bash", "fish"],
        default_shell: win ? "pwsh" : dev?.nodeKind === "mac_os_desktop" ? "zsh" : "bash",
        user_logged_in: true,
        screen_locked: false,
        access_verified: true,
        supports_local_co_view: false,
        os_platform: dev?.osLabel ?? "Ubuntu 24.04.1 LTS",
        hint: null,
      };
      return env as unknown as T;
    }

    case "verify_remote_terminal_access":
      return {
        target_id: String(args.targetId ?? "shell"),
        verified: true,
        attempts_used: 0,
        max_attempts: 5,
        message: "Verified",
      } as unknown as T;

    case "list_remote_terminals": {
      const hostId = String(args.hostId ?? "907318264");
      const targetId = String(args.targetId ?? "shell");
      return getOrInitHostTerminals(hostId, targetId).map((s) => s.summary) as unknown as T;
    }

    case "attach_remote_terminal": {
      const hostId = String(args.hostId ?? "907318264");
      const targetId = String(args.targetId ?? "shell");
      const termId = String(args.termId ?? "tmux-kuku-0");
      const cols = Math.max(40, Number(args.cols ?? 110) || 110);
      const rows = Math.max(10, Number(args.rows ?? 32) || 32);
      const list = getOrInitHostTerminals(hostId, targetId);
      const sess = list.find((s) => s.summary.term_id === termId) ?? list[0];
      sess.cols = cols;
      sess.rows = rows;
      sess.summary = { ...sess.summary, cols, rows };
      sess.attachedAtMs = Date.now();
      sess.nextChunkIndex = 0;
      sess.pendingExtraText = "";
      const initText = sess.streamMainTranscript
        ? buildTerminalInitialSnapshot()
        : TERMINAL_PROMPT;
      const view: RemoteTerminalAttachedView = {
        summary: sess.summary,
        term_num: sess.termNum,
        hydrate_mode: "vt_snapshot",
        payload_base64: encodeUtf8Base64(initText),
      };
      return view as unknown as T;
    }

    case "open_remote_terminal": {
      const hostId = String(args.hostId ?? "907318264");
      const targetId = String(args.targetId ?? "shell");
      const cols = Math.max(40, Number(args.cols ?? 110) || 110);
      const rows = Math.max(10, Number(args.rows ?? 32) || 32);
      const list = getOrInitHostTerminals(hostId, targetId);
      const termNum = nextTerminalNumber++;
      const dev = findDemoDevice(hostId);
      const win = dev?.nodeKind === "windows_desktop";
      const summary: RemoteTerminalSummary = {
        term_id: `tmux-kuku-${termNum - 1}`,
        custom_title: typeof args.customTitle === "string" ? args.customTitle : null,
        osc_title: `${dev?.name ?? "build-server-01"} — ${String(args.shell ?? "bash")}`,
        shell: String(args.shell ?? (win ? "pwsh" : "bash")),
        foreground_cmd: String(args.shell ?? (win ? "pwsh" : "bash")),
        cwd: win ? "C:\\Users\\alex\\kuku" : "/home/alex/kuku",
        pid: 19200 + termNum,
        cols,
        rows,
        state: "idle_shell",
        exit_code: null,
        current_offset: 0,
        bell_pending: false,
        created_at_ms: Date.now(),
        attached_viewers: 1,
      };
      const created: DemoTerminalSession = {
        summary,
        termNum,
        cols,
        rows,
        attachedAtMs: Date.now(),
        nextChunkIndex: 0,
        streamMainTranscript: false,
        pendingExtraText: "",
      };
      list.push(created);
      const initText = buildTerminalInitialSnapshot();
      const view: RemoteTerminalAttachedView = {
        summary,
        term_num: termNum,
        hydrate_mode: "vt_snapshot",
        payload_base64: encodeUtf8Base64(initText),
      };
      return view as unknown as T;
    }

    case "poll_remote_terminal_output": {
      const hostId = String(args.hostId ?? "907318264");
      const termNum = Number(args.termNum ?? 1) || 1;
      const sess = findTerminalByNum(hostId, termNum);
      if (!sess) {
        return { data_base64: "", latest_offset: 0 } satisfies RemoteTerminalPollView as unknown as T;
      }
      let out = "";
      if (sess.streamMainTranscript && sess.attachedAtMs > 0) {
        const elapsed = Date.now() - sess.attachedAtMs;
        const wasAtStart = sess.nextChunkIndex === 0;
        while (sess.nextChunkIndex < TERMINAL_STREAM_CHUNKS.length) {
          const chunk = TERMINAL_STREAM_CHUNKS[sess.nextChunkIndex];
          if (elapsed < chunk.atMs) break;
          out += chunk.text;
          sess.nextChunkIndex += 1;
        }
        if (wasAtStart && out) {
          out += renderTmuxStatusBar(sess.cols, sess.rows);
        } else if (sess.nextChunkIndex === TERMINAL_STREAM_CHUNKS.length && out) {
          out += renderTmuxStatusBar(sess.cols, sess.rows);
        }
      }
      if (sess.pendingExtraText) {
        out += sess.pendingExtraText;
        sess.pendingExtraText = "";
      }
      if (out) {
        sess.summary = {
          ...sess.summary,
          current_offset: sess.summary.current_offset + out.length,
        };
      }
      return {
        data_base64: out ? encodeUtf8Base64(out) : "",
        latest_offset: sess.summary.current_offset,
        exit_code: null,
        exit_reason: null,
      } satisfies RemoteTerminalPollView as unknown as T;
    }

    case "resize_remote_terminal": {
      const hostId = String(args.hostId ?? "907318264");
      const termNum = Number(args.termNum ?? 1) || 1;
      const nextCols = Math.max(40, Number(args.cols ?? 110) || 110);
      const nextRows = Math.max(10, Number(args.rows ?? 32) || 32);
      const sess = findTerminalByNum(hostId, termNum);
      if (sess && (sess.cols !== nextCols || sess.rows !== nextRows)) {
        sess.cols = nextCols;
        sess.rows = nextRows;
        sess.summary = { ...sess.summary, cols: nextCols, rows: nextRows };
        if (sess.nextChunkIndex > 0) {
          sess.pendingExtraText += renderTmuxStatusBar(nextCols, nextRows);
        }
      }
      return undefined as unknown as T;
    }

    case "write_remote_terminal": {
      const hostId = String(args.hostId ?? "907318264");
      const termNum = Number(args.termNum ?? 1) || 1;
      const sess = findTerminalByNum(hostId, termNum);
      const txt = typeof args.text === "string" ? args.text : "";
      if (sess && txt) {
        sess.pendingExtraText += txt === "\r" ? `\r\n${TERMINAL_PROMPT}` : txt;
      }
      return undefined as unknown as T;
    }

    case "signal_remote_terminal":
      return undefined as unknown as T;

    case "rename_remote_terminal": {
      const hostId = String(args.hostId ?? "907318264");
      const termId = String(args.termId ?? "");
      const title = typeof args.customTitle === "string" ? args.customTitle.trim() || null : null;
      const list = terminalSessionsByHost.get(hostId) ?? [];
      for (const s of list) {
        if (s.summary.term_id === termId) {
          s.summary = { ...s.summary, custom_title: title };
        }
      }
      return list.map((s) => s.summary) as unknown as T;
    }

    case "detach_remote_terminal": {
      const hostId = String(args.hostId ?? "907318264");
      return (terminalSessionsByHost.get(hostId) ?? []).map((s) => s.summary) as unknown as T;
    }

    case "close_remote_terminal": {
      const hostId = String(args.hostId ?? "907318264");
      const termId = String(args.termId ?? "");
      const list = (terminalSessionsByHost.get(hostId) ?? []).filter(
        (s) => s.summary.term_id !== termId
      );
      terminalSessionsByHost.set(hostId, list);
      return list.map((s) => s.summary) as unknown as T;
    }

    case "get_remote_system_telemetry":
      return demoTelemetryFor(String(args.hostId ?? "482913075")) as unknown as T;

    // -----------------------------------------------------------------------
    // File Transfer & Clipboard
    // -----------------------------------------------------------------------

    case "list_local_files":
      return demoLocalFiles(args.path as string | null | undefined) as unknown as T;

    case "list_remote_files":
      return demoRemoteFiles(
        String(args.hostId ?? "482913075"),
        String(args.targetId ?? "display-0"),
        args.path as string | null | undefined
      ) as unknown as T;

    case "push_local_file_to_remote":
    case "pull_remote_file_to_local":
      return {
        package_name: null,
        detail: pick("Transferred via KRP-E2EE", demoStrings.transfer.e2eeDone),
        instant_dedup_hit: false,
      } as unknown as T;

    case "read_local_clipboard_bundle":
    case "get_remote_clipboard_bundle":
      return {
        kind: "empty",
        text: "",
        files: [],
        seq: 0,
        updatedAtMs: 0,
        ageMs: null,
      } as unknown as T;

    case "get_remote_clipboard":
    case "read_local_clipboard_text":
      return "" as unknown as T;

    case "get_diagnostic_log_snapshot":
      return {
        log_text: `[2026-12-14T14:28:00Z] [INFO] demo runtime initialized (${DEMO_USER_ID})`,
        total_lines: 1,
        warn_error_count: 0,
        log_file_path: "demo://kuku-remote.log",
      } as unknown as T;

    case "lookup_app_feedback_tickets":
      return [] as unknown as T;

    default: {
      if (/^(set|send|trigger|save|dismiss|clear|cancel|delete|create|write|resize|signal|close|confirm|report|release|subscribe|unsubscribe|move|hide|show|open|launch|reset)_/.test(cmd)) {
        return undefined as unknown as T;
      }
      if (cmd.startsWith("list_")) {
        return [] as unknown as T;
      }
      return undefined as unknown as T;
    }
  }
}

export { DEMO_SELF_DEVICE_ID, DEMO_SELF_NAME };
