interface NodeTestApi {
  describe(name: string, fn: () => void | Promise<void>): Promise<void>;
  it(name: string, fn: () => void | Promise<void>): Promise<void>;
}

interface NodeAssertStrict {
  equal<T>(actual: T, expected: T, message?: string): void;
  deepEqual<T>(actual: T, expected: T, message?: string): void;
  ok(value: unknown, message?: string): asserts value;
}

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";
const NODE_FS_SPEC: string = "node:fs";
const NODE_PATH_SPEC: string = "node:path";
const NODE_URL_SPEC: string = "node:url";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;
const fs = (await import(NODE_FS_SPEC)) as {
  default: {
    existsSync(p: string): boolean;
    readFileSync(p: string, enc: string): string;
    readdirSync(p: string): string[];
  };
};
const path = (await import(NODE_PATH_SPEC)) as {
  default: { resolve(...parts: string[]): string; dirname(p: string): string };
};
const { fileURLToPath } = (await import(NODE_URL_SPEC)) as {
  fileURLToPath(url: string): string;
};

import type { LocalClipboardBundle, RemoteClipboardBundle } from "../types/remote.ts";
import { DEVICE_POWER_WEBHOOK_STORAGE_KEY } from "../utils/devicePowerWebhook.ts";
import {
  CLEAN_CORE_SETTINGS_MENUS,
  buildDesktopSettingsOutline,
  normalizeCleanSettingsMenu,
  resolveActiveOutlineSection,
  searchSettingsCatalog,
  type CleanSettingsMenuSection,
  type SettingsOutlineFlags,
} from "../utils/settingsOutline.ts";
import { evaluateSmartClipboardEntrySync } from "../utils/smartClipboard.ts";
import {
  STAGE_DISPLAY_PREFS_STORAGE_KEY,
  STAGE_PREFS_STORAGE_KEY,
  STAGE_PRIVACY_PREFS_STORAGE_KEY,
  loadStageDisplayPreferencesStore,
  loadStageShortcutPreferences,
} from "../utils/stageViewportPreferences.ts";
import {
  DEFAULT_TOUCH_KEYMAP_STORE,
  TOUCH_KEYMAP_STORAGE_KEY,
  loadTouchKeymapStore,
} from "../utils/touchKeymapSchema.ts";
import { HOST_PLUGIN_API_VERSION, OFFICIAL_PLUGIN_CATALOG } from "./officialCatalog.ts";
import { resolvePluginActionContributions } from "./pluginActionContributions.ts";
import { CANONICAL_PLUGIN_LOCALES, PLUGIN_ICON_WHITELIST } from "./pluginI18n.ts";
import {
  PLUGINS_STATE_STORAGE_KEY,
  PLUGIN_CONFIG_STORAGE_PREFIX,
  PLUGIN_QUARANTINE_WINDOW_MS,
  PLUGIN_SECRET_STORAGE_PREFIX,
  createPluginRegistryStore,
  isRetiredOfficialPluginId,
} from "./pluginRegistry.ts";
import type { PluginKeyValueStorage } from "./pluginTypes.ts";

const HERE = path.default.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.default.resolve(HERE, "../../..");

function makeMemoryStorage(): {
  storage: PluginKeyValueStorage;
  map: Map<string, string>;
} {
  const map = new Map<string, string>();
  return {
    map,
    storage: {
      getItem: (k) => map.get(k) ?? null,
      setItem: (k, v) => {
        map.set(k, v);
      },
      removeItem: (k) => {
        map.delete(k);
      },
    },
  };
}

function installGlobalStorage(backing: Map<string, string>): void {
  const storageObj = {
    getItem: (k: string) => (backing.has(k) ? (backing.get(k) ?? null) : null),
    setItem: (k: string, v: string) => {
      backing.set(k, String(v));
    },
    removeItem: (k: string) => {
      backing.delete(k);
    },
  };
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    writable: true,
    value: {
      localStorage: storageObj,
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => true,
    },
  });
  Object.defineProperty(globalThis, "localStorage", {
    configurable: true,
    writable: true,
    value: storageObj,
  });
}

const baseOutlineFlags: SettingsOutlineFlags = {
  isNativeMobilePlatform: false,
  isWebRuntime: false,
  privateCloudEnabled: false,
  agentSupported: true,
  hostListening: true,
  hasTerminalAndMcp: true,
  hasMcpGateway: true,
  mcpGatewayRunning: false,
  remotePowerActive: false,
  signedIn: true,
};

void describe("Issue #110 Refactor Invariants: Persistence, ABI v1.6.0, Sandbox & Compliance", () => {
  void it("pins canonical localStorage persistence keys and recovers cleanly from corrupted JSON", () => {
    assert.equal(STAGE_PREFS_STORAGE_KEY, "kuku.remote.stagePrefs.v2");
    assert.equal(STAGE_DISPLAY_PREFS_STORAGE_KEY, "kuku.remote.stageDisplayPrefs.v1");
    assert.equal(STAGE_PRIVACY_PREFS_STORAGE_KEY, "kuku.remote.hostPrivacyPrefs.v1");
    assert.equal(TOUCH_KEYMAP_STORAGE_KEY, "kuku.remote.touchKeymap.v1");
    assert.equal(PLUGINS_STATE_STORAGE_KEY, "kuku_plugins_state_v1");
    assert.equal(PLUGIN_CONFIG_STORAGE_PREFIX, "kuku_plugin_cfg_v1:");
    assert.equal(PLUGIN_SECRET_STORAGE_PREFIX, "kuku_plugin_secret_v1:");
    assert.equal(DEVICE_POWER_WEBHOOK_STORAGE_KEY, "kuku.remote.devicePowerWebhook.v1");

    const backing = new Map<string, string>([
      [STAGE_PREFS_STORAGE_KEY, "{not-valid-json"],
      [STAGE_DISPLAY_PREFS_STORAGE_KEY, "null"],
      [TOUCH_KEYMAP_STORAGE_KEY, "[]"],
      [PLUGINS_STATE_STORAGE_KEY, "{broken"],
    ]);
    installGlobalStorage(backing);

    const stagePrefs = loadStageShortcutPreferences();
    assert.equal(stagePrefs.macWinKeymapMode, "smart_hybrid");
    assert.equal(stagePrefs.smartClipboardEnabled, true);
    assert.equal(stagePrefs.clipboardFilePromptEnabled, true);

    const displayStore = loadStageDisplayPreferencesStore();
    assert.deepEqual(displayStore.byHost, {});
    assert.equal(displayStore.globalDefault.qualityPreset, "auto");
    assert.equal(displayStore.globalDefault.preferredCodec, "auto");

    const keymapStore = loadTouchKeymapStore();
    assert.equal(keymapStore.activePlanId, DEFAULT_TOUCH_KEYMAP_STORE.activePlanId);

    const pluginStore = createPluginRegistryStore(
      {
        getItem: (k) => backing.get(k) ?? null,
        setItem: (k, v) => {
          backing.set(k, v);
        },
        removeItem: (k) => {
          backing.delete(k);
        },
      },
      { profile: "minimal" }
    );
    assert.deepEqual(
      pluginStore.getEnabledPlugins({ isWebRuntime: false, isNativeMobilePlatform: false }),
      []
    );
  });

  void it("blocks prototype-pollution keys, caps custom config keys at 64, and resets fault count after 5-minute window", () => {
    const { storage, map } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    store.applyNativeSnapshot({
      state: {
        plugins: {
          "dev.acme.safe": { installed: true, enabled: true, version: "1.0.0", source: "market" },
        },
      },
      installedManifests: {
        "dev.acme.safe": {
          id: "dev.acme.safe",
          version: "1.0.0",
          publisher: "acme",
          permissions: ["storage.local"],
          slots: [],
        },
      },
    });

    // Attempt prototype pollution and oversized string values
    const patch: Record<string, unknown> = JSON.parse(
      '{"__proto__":{"polluted":true},"constructor":"bad","prototype":"bad"}'
    ) as Record<string, unknown>;
    for (let i = 0; i < 70; i += 1) {
      patch[`k_${i}`] = i === 0 ? "x".repeat(5000) : i;
    }
    store.updatePluginConfig("dev.acme.safe", patch);

    const rawSaved = JSON.parse(
      map.get(`${PLUGIN_CONFIG_STORAGE_PREFIX}dev.acme.safe`) ?? "{}"
    ) as Record<string, unknown>;
    assert.equal(Object.prototype.hasOwnProperty.call(rawSaved, "__proto__"), false);
    assert.equal(Object.prototype.hasOwnProperty.call(rawSaved, "constructor"), false);
    assert.equal(Object.prototype.hasOwnProperty.call(rawSaved, "prototype"), false);
    assert.equal(Object.keys(rawSaved).length, 64);
    assert.equal(String(rawSaved.k_0).length, 4096);

    // 2-strike fault window expiry: a 2nd fault strictly after PLUGIN_QUARANTINE_WINDOW_MS must reset to strike 1
    const t0 = 1_800_000_000_000;
    const f1 = store.recordPluginFault("dev.acme.safe", "transient-1", t0);
    assert.equal(f1?.faultCount, 1);
    assert.equal(f1?.quarantined, false);

    const fAfterWindow = store.recordPluginFault(
      "dev.acme.safe",
      "transient-after-expiry",
      t0 + PLUGIN_QUARANTINE_WINDOW_MS + 1
    );
    assert.equal(fAfterWindow?.faultCount, 1);
    assert.equal(fAfterWindow?.quarantined, false);
    assert.equal(store.isPluginEnabled("dev.acme.safe"), true);
  });

  void it("silently ignores retired official plugin IDs across registry, settings outline, and search", () => {
    for (const retiredId of [
      "kuku.expert-tuning",
      "kuku.unattended-host",
      "kuku.virtual-display",
    ]) {
      assert.equal(isRetiredOfficialPluginId(retiredId), true);
    }

    const { storage, map } = makeMemoryStorage();
    map.set(
      PLUGINS_STATE_STORAGE_KEY,
      JSON.stringify({
        schemaVersion: 1,
        profile: "minimal",
        plugins: {
          "kuku.expert-tuning": { installed: true, enabled: true, version: "1.1.0" },
          "kuku.unattended-host": { installed: true, enabled: true, version: "1.1.0" },
          "kuku.virtual-display": { installed: true, enabled: true, version: "1.1.0" },
        },
      })
    );
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    const enabled = store.getEnabledPlugins({
      isWebRuntime: false,
      isNativeMobilePlatform: false,
    });
    assert.deepEqual(enabled, []);
    // With 0 active non-retired plugins, requesting "extensions" falls back cleanly to "general" core cards
    assert.deepEqual(
      buildDesktopSettingsOutline("extensions", { ...baseOutlineFlags, enabledPlugins: enabled }).map(
        (i) => i.id
      ),
      [
        "sec-general-appearance",
        "sec-host-startup",
        "sec-shortcuts-custom",
        "sec-general-shortcuts",
        "sec-general-bosskey",
      ]
    );
    const extHits = searchSettingsCatalog(
      "virtual",
      { ...baseOutlineFlags, enabledPlugins: enabled },
      (k) => k
    ).filter((r) => r.menu === "extensions");
    assert.deepEqual(extHits, []);
  });

  void it("deterministically maps legacy settings deep-links and handles outline scroll & search edge cases", () => {
    const validTabs = new Set<CleanSettingsMenuSection>([
      ...CLEAN_CORE_SETTINGS_MENUS,
      "extensions",
    ]);
    for (const hasPlugins of [false, true]) {
      for (const raw of [
        "general",
        "display",
        "security",
        "account",
        "shortcuts",
        "permissions",
        "private_net",
        "about",
        "extensions",
        "",
        "unknown_legacy_section",
        null,
        undefined,
      ]) {
        const resolved = normalizeCleanSettingsMenu(raw, hasPlugins);
        assert.ok(
          validTabs.has(resolved),
          `deep-link ${String(raw)} (hasPlugins=${String(hasPlugins)}) resolved to invalid tab ${resolved}`
        );
        if (!hasPlugins) {
          assert.ok(
            resolved !== "extensions",
            `deep-link ${String(raw)} must never resolve to extensions when 0 plugins are enabled`
          );
        }
      }
      assert.equal(normalizeCleanSettingsMenu("private_net", hasPlugins), "display");
      assert.equal(normalizeCleanSettingsMenu("permissions", hasPlugins), "security");
      assert.equal(normalizeCleanSettingsMenu("about", hasPlugins), "account");
      assert.equal(normalizeCleanSettingsMenu("", hasPlugins), "general");
      assert.equal(normalizeCleanSettingsMenu(null, hasPlugins), "general");
      assert.equal(normalizeCleanSettingsMenu(undefined, hasPlugins), "general");
    }

    // Outline active scroll section edge cases
    assert.equal(resolveActiveOutlineSection([], 0, 600, 1200), null);
    const secs = [
      { id: "sec-a", top: 0 },
      { id: "sec-b", top: 320 },
      { id: "sec-c", top: 760 },
    ];
    assert.equal(resolveActiveOutlineSection(secs, 0, 500, 1200), "sec-a");
    assert.equal(resolveActiveOutlineSection(secs, 240, 500, 1200), "sec-b");
    // Bottom-of-container snap selects final section even if its top > scrollTop + threshold
    assert.equal(resolveActiveOutlineSection(secs, 690, 500, 1200), "sec-c");

    // Empty / whitespace queries return empty results; disabled plugins never appear in search
    assert.deepEqual(searchSettingsCatalog("   ", baseOutlineFlags, (k) => k), []);
    const terminalHitsOff = searchSettingsCatalog(
      "kuku.terminal",
      { ...baseOutlineFlags, enabledPlugins: [] },
      (k) => k
    );
    assert.deepEqual(terminalHitsOff, []);

    const termDesc = OFFICIAL_PLUGIN_CATALOG.find((p) => p.id === "kuku.terminal");
    assert.ok(termDesc, "kuku.terminal must remain in official plugin catalog");
    const terminalHitsOn = searchSettingsCatalog(
      "kuku.terminal",
      { ...baseOutlineFlags, enabledPlugins: [termDesc] },
      (k) => k
    );
    assert.equal(terminalHitsOn[0]?.id, "sec-ext-kuku.terminal");
  });

  void it("locks PluginIframeSandbox.tsx to ABI v1.6.0 (121 methods, 37 icons, 10 locales) and zero-same-origin iframe", () => {
    assert.equal(HOST_PLUGIN_API_VERSION, 1);
    assert.equal(CANONICAL_PLUGIN_LOCALES.length, 10);
    assert.equal(PLUGIN_ICON_WHITELIST.size, 37);

    const sandboxPath = path.default.resolve(HERE, "./PluginIframeSandbox.tsx");
    const sandboxSrc = fs.default.readFileSync(sandboxPath, "utf8");

    // 1. ABI version constant
    assert.ok(
      sandboxSrc.includes('export const HOST_PLUGIN_ABI_VERSION = "1.6.0";'),
      "PluginIframeSandbox.tsx must export HOST_PLUGIN_ABI_VERSION = 1.6.0"
    );

    // 2. Zero-same-origin iframe sandbox invariant (Red Line #3.3)
    assert.ok(
      sandboxSrc.includes('sandbox="allow-scripts"'),
      'PluginIframeSandbox.tsx must enforce sandbox="allow-scripts"'
    );
    assert.equal(
      sandboxSrc.includes("allow-same-origin"),
      false,
      "PluginIframeSandbox.tsx must NEVER include allow-same-origin"
    );

    // 3. Store channel & traversal guards in asset origin resolver
    assert.ok(
      sandboxSrc.includes('rawPath.includes("..") || rawPath.includes("://")'),
      "PluginIframeSandbox.tsx must block .. path traversal and protocol injection in entryPath"
    );

    // 4. Cross-check 121 ABI methods & 37 icons against kuku-plugin-sdk/rust-sdk/src/lib.rs
    const rustSdkPath = path.default.resolve(REPO_ROOT, "kuku-plugin-sdk/rust-sdk/src/lib.rs");
    if (fs.default.existsSync(rustSdkPath)) {
      const rustSrc = fs.default.readFileSync(rustSdkPath, "utf8");
      const capBlockStart = sandboxSrc.indexOf("const ABI_CAPABILITIES: readonly string[] = [");
      assert.ok(capBlockStart >= 0, "missing ABI_CAPABILITIES in PluginIframeSandbox.tsx");
      const capBlockEnd = sandboxSrc.indexOf("];", capBlockStart);
      const capBlock = sandboxSrc.slice(capBlockStart, capBlockEnd);
      const hostCapabilities = Array.from(capBlock.matchAll(/"([a-zA-Z0-9._]+)"/g)).map(
        (m) => m[1]
      );
      const hostRpcMethods = hostCapabilities.filter((c) => c !== "events");
      assert.equal(
        hostRpcMethods.length,
        120,
        `expected 120 capability methods (+ plugin.error = 121), got ${hostRpcMethods.length}`
      );
      assert.ok(
        sandboxSrc.includes('method === "plugin.error"'),
        'PluginIframeSandbox.tsx must handle "plugin.error" fault reporting RPC'
      );

      // Every METHOD_* literal in rust-sdk must exist in hostRpcMethods or be "plugin.error"
      const rustMethods = Array.from(
        rustSrc.matchAll(/pub const METHOD_[A-Z0-9_]+:\s*&str\s*=\s*"([^"]+)";/g)
      ).map((m) => m[1]);
      assert.equal(rustMethods.length, 121);
      const hostMethodSet = new Set([...hostRpcMethods, "plugin.error"]);
      for (const m of rustMethods) {
        assert.ok(hostMethodSet.has(m), `ABI v1.6.0 method '${m}' missing from PluginIframeSandbox.tsx`);
      }

      // Every EVENT_* literal in rust-sdk must count to 21
      const rustEvents = Array.from(
        rustSrc.matchAll(/pub const EVENT_[A-Z0-9_]+:\s*&str\s*=\s*"([^"]+)";/g)
      ).map((m) => m[1]);
      assert.equal(rustEvents.length, 21);

      // Icon whitelist parity (37 icons)
      const iconStart = rustSrc.indexOf("pub const PLUGIN_ICON_WHITELIST: &[&str] = &[");
      const iconEnd = rustSrc.indexOf("];", iconStart);
      const rustIcons = Array.from(
        rustSrc.slice(iconStart, iconEnd).matchAll(/"([a-z0-9-]+)"/g)
      ).map((m) => m[1]);
      assert.equal(rustIcons.length, 37);
      for (const icon of rustIcons) {
        assert.ok(PLUGIN_ICON_WHITELIST.has(icon), `whitelisted icon '${icon}' missing in pluginI18n.ts`);
      }
    }
  });

  void it("enforces viewOnly read-only block on local image push and local file clipboard prompt while allowing remote pull", () => {
    const nowMs = 1_800_000_000_000;
    const emptyRemote: RemoteClipboardBundle = {
      kind: "empty",
      text: "",
      files: [],
      seq: 0,
      updatedAtMs: 0,
      ageMs: null,
    };
    const localImage: LocalClipboardBundle = {
      kind: "image",
      text: "",
      imagePngBase64: "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=",
      imageSha256: "deadbeef",
      files: [],
      seq: 4,
      ageMs: 2_000,
    };
    const localFiles: LocalClipboardBundle = {
      kind: "files",
      text: "",
      files: [
        {
          localPath: "/Users/demo/archive.zip",
          name: "archive.zip",
          sizeBytes: 1024 * 1024,
          isDir: false,
        },
      ],
      seq: 5,
      ageMs: 2_000,
    };

    const blockedImage = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: true,
      supportsFileClipboard: true,
      local: localImage,
      remote: emptyRemote,
      nowMs,
    });
    assert.equal(blockedImage.action, "none");

    const blockedFiles = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: true,
      supportsFileClipboard: true,
      local: localFiles,
      remote: emptyRemote,
      nowMs,
    });
    assert.equal(blockedFiles.action, "none");

    // Remote files prompt remains allowed in viewOnly (pulling from host to local controller does not mutate host)
    const remoteFiles: RemoteClipboardBundle = {
      kind: "files",
      text: "",
      files: [
        {
          remotePath: "/home/host/report.pdf",
          name: "report.pdf",
          sizeBytes: 2048,
          isDir: false,
        },
      ],
      seq: 8,
      ageMs: 4_000,
    };
    const allowedRemoteFiles = evaluateSmartClipboardEntrySync({
      enabled: true,
      windowMinutes: 5,
      viewOnly: true,
      supportsFileClipboard: true,
      local: localFiles,
      remote: remoteFiles,
      nowMs,
    });
    assert.equal(allowedRemoteFiles.action, "prompt_remote_files");
  });

  void it("enforces OSS Clean-Room single-license separation and headless Linux terminal rescue invariant", () => {
    const remotePkgPath = path.default.resolve(REPO_ROOT, "kuku-remote/package.json");
    const remotePkg = JSON.parse(fs.default.readFileSync(remotePkgPath, "utf8")) as {
      license?: string;
    };
    assert.equal(remotePkg.license, "AGPL-3.0-only");

    const sdkEcosystemLicense = ["Apache", "-2.0"].join("");
    const officialDocsPath = path.default.resolve(HERE, "./officialPluginDocs.json");
    const officialDocsRaw = fs.default.readFileSync(officialDocsPath, "utf8");
    assert.equal(
      officialDocsRaw.includes(sdkEcosystemLicense),
      false,
      "kuku-remote/src/plugins/officialPluginDocs.json must never contain SDK license literal"
    );

    const sdkPkgPath = path.default.resolve(REPO_ROOT, "kuku-plugin-sdk/package.json");
    if (fs.default.existsSync(sdkPkgPath)) {
      const sdkPkg = JSON.parse(fs.default.readFileSync(sdkPkgPath, "utf8")) as {
        license?: string;
      };
      assert.equal(sdkPkg.license, sdkEcosystemLicense);
    }

    const pluginsDir = path.default.resolve(REPO_ROOT, "kuku-plugins/plugins");
    if (fs.default.existsSync(pluginsDir)) {
      for (const entry of fs.default.readdirSync(pluginsDir)) {
        const mp = path.default.resolve(pluginsDir, entry, "manifest.json");
        if (!fs.default.existsSync(mp)) continue;
        const manifest = JSON.parse(fs.default.readFileSync(mp, "utf8")) as {
          id: string;
          license?: string;
        };
        assert.equal(
          manifest.license,
          sdkEcosystemLicense,
          `${manifest.id} in kuku-plugins must stay ${sdkEcosystemLicense}`
        );
      }
    }

    // Headless Linux terminal rescue must remain available even with 0 enabled plugins
    const { storage } = makeMemoryStorage();
    const cleanStore = createPluginRegistryStore(storage, { profile: "minimal" });
    const rescue = resolvePluginActionContributions(
      "wall.tile.action",
      {
        t: (k) => k,
        deviceId: "srv-1",
        deviceName: "Ubuntu Headless",
        online: true,
        connected: true,
        connecting: false,
        canControl: true,
        isDesktop: false,
        isHeadless: true,
        isAndroidOrVm: false,
        isVm: false,
        isBookmark: false,
        hostDisabled: false,
        supportsTerminal: true,
        supportsSecondDisplay: false,
        supportsPowerControl: false,
        emulatorSupportEnabled: false,
        sendDisabled: false,
        shutdownDisabled: false,
        apkInstalling: false,
        apkReady: false,
        onWall: true,
        wallCount: 1,
        hostsCount: 1,
        portMappingCount: 0,
        portMappingTotalCount: 0,
        folderMappingCount: 0,
        sshFallbackEnabled: false,
        hasPowerWebhook: false,
        hasSecondDisplay: false,
        activeSection: "wall",
        onOpenTransfer: () => {},
        onQuickSendFile: () => {},
        onInstallApk: () => {},
        onOpenTerminal: () => {},
        onOpenSshFallbackTerminal: () => {},
        onOpenSshFallbackConfig: () => {},
        onOpenPortMapping: () => {},
        onOpenFolderMapping: () => {},
        onOpenSecondDisplay: () => {},
        onToggleWallPin: () => {},
        onRequestReboot: () => {},
        onRequestShutdown: () => {},
        onOpenPowerWebhook: () => {},
        onOpenWorkspaceSection: () => {},
      },
      cleanStore.getState()
    );
    assert.deepEqual(
      rescue.map((a) => a.id),
      ["kuku.terminal:wall-tile-terminal"]
    );
  });
});
