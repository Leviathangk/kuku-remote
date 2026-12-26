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
  };
};
const path = (await import(NODE_PATH_SPEC)) as {
  default: { resolve(...parts: string[]): string; dirname(p: string): string };
};
const { fileURLToPath } = (await import(NODE_URL_SPEC)) as {
  fileURLToPath(url: string): string;
};

import {
  computeFolderMappingPlan,
  matchesExcludePatterns,
} from "./folderMappingEngine.ts";
import {
  isEmulatorHostEnabled,
  isKnownEmulatorHost,
  registerEmulatorProvider,
} from "./emulatorProviders.ts";
import { OFFICIAL_PLUGIN_CATALOG } from "./officialCatalog.ts";
import {
  PLUGIN_CONFIG_STORAGE_PREFIX,
  PLUGIN_QUARANTINE_WINDOW_MS,
  PLUGIN_SECRET_STORAGE_PREFIX,
  createPluginRegistryStore,
  detectLegacyPluginMigrations,
  isRetiredOfficialPluginId,
  resolveActiveSectionForPlugins,
} from "./pluginRegistry.ts";
import type { PluginKeyValueStorage } from "./pluginTypes.ts";

function makeMemoryStorage(): {
  storage: PluginKeyValueStorage;
  map: Map<string, string>;
} {
  const map = new Map<string, string>();
  return {
    map,
    storage: {
      getItem: (key) => map.get(key) ?? null,
      setItem: (key, value) => {
        map.set(key, value);
      },
      removeItem: (key) => {
        map.delete(key);
      },
    },
  };
}

void describe("PluginRegistry clean-core microkernel", () => {
  void it("defaults all 8 retained official plugins to disabled on a fresh install", () => {
    assert.equal(OFFICIAL_PLUGIN_CATALOG.length, 8);
    assert.deepEqual(
      OFFICIAL_PLUGIN_CATALOG.map((p) => p.id),
      [
        "kuku.terminal",
        "kuku.port-mapping",
        "kuku.mcp-gateway",
        "kuku.screen-wall",
        "kuku.folder-mapping",
        "kuku.app-launcher",
        "kuku.vm-kukuvm",
        "kuku.piv-security",
      ]
    );
    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    for (const desc of OFFICIAL_PLUGIN_CATALOG) {
      assert.equal(store.isPluginEnabled(desc.id), false, `${desc.id} must start disabled`);
    }
    const enabled = store.getEnabledPlugins({
      isWebRuntime: false,
      isNativeMobilePlatform: false,
    });
    assert.deepEqual(enabled, []);
  });

  void it("supports enable, disable, and uninstall with optional config purge", () => {
    const { storage, map } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });

    assert.equal(store.enablePlugin("kuku.terminal"), true);
    assert.equal(store.isPluginEnabled("kuku.terminal"), true);

    store.updatePluginConfig("kuku.terminal", { font_size: 16 });
    assert.ok(map.has(`${PLUGIN_CONFIG_STORAGE_PREFIX}kuku.terminal`));

    // Uninstall without purge preserves isolated config
    assert.equal(store.uninstallPlugin("kuku.terminal", { purgeConfig: false }), true);
    assert.equal(store.isPluginEnabled("kuku.terminal"), false);
    assert.equal(store.getPluginState("kuku.terminal")?.installed, false);
    assert.equal(store.getPluginConfig("kuku.terminal").font_size, 16);

    // Secrets must NEVER be written to plaintext localStorage; purge clears both plain & in-memory secrets
    store.applyNativeSnapshot({
      state: {
        plugins: {
          "dev.acme.power": { installed: true, enabled: true, version: "1.0.0", source: "market" },
        },
      },
      installedManifests: {
        "dev.acme.power": {
          id: "dev.acme.power",
          version: "1.0.0",
          publisher: "acme",
          permissions: ["storage.local"],
          slots: [],
          settings_schema: [
            { key: "wol_broadcast_addr", type: "string", scope: "controller", default: "255.255.255.255" },
            { key: "webhook_secret", type: "secret", scope: "host", default: "" },
          ],
        },
      },
    });
    store.updatePluginConfig("dev.acme.power", {
      webhook_secret: "top-secret-token",
    });
    assert.equal(map.has(`${PLUGIN_SECRET_STORAGE_PREFIX}dev.acme.power`), false);
    assert.equal(store.readRawSecretConfig("dev.acme.power").webhook_secret, "top-secret-token");
    assert.equal(store.uninstallPlugin("dev.acme.power", { purgeConfig: true }), true);
    assert.equal(map.has(`${PLUGIN_SECRET_STORAGE_PREFIX}dev.acme.power`), false);
    assert.equal(store.readRawSecretConfig("dev.acme.power").webhook_secret, undefined);
  });

  void it("isolates secret fields from plain config JSON and clamps numeric/select values", () => {
    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });

    store.updatePluginConfig("kuku.terminal", {
      font_size: 999,
      default_shell: "invalid-shell",
    });
    const cfg = store.getPluginConfig("kuku.terminal");
    const desc = OFFICIAL_PLUGIN_CATALOG.find((p) => p.id === "kuku.terminal");
    const fontField = desc?.settingsSchema.find((f) => f.key === "font_size");
    assert.equal(cfg.font_size, fontField?.max);
    assert.equal(cfg.default_shell, "auto");

    store.applyNativeSnapshot({
      state: {
        plugins: {
          "dev.acme.power": { installed: true, enabled: true, version: "1.0.0", source: "market" },
        },
      },
      installedManifests: {
        "dev.acme.power": {
          id: "dev.acme.power",
          version: "1.0.0",
          publisher: "acme",
          permissions: ["storage.local"],
          slots: [],
          settings_schema: [
            { key: "wol_broadcast_addr", type: "string", scope: "controller", default: "255.255.255.255" },
            { key: "webhook_secret", type: "secret", scope: "host", default: "" },
          ],
        },
      },
    });
    store.updatePluginConfig("dev.acme.power", {
      wol_broadcast_addr: "192.168.1.255",
      webhook_secret: "s3cr3t-value",
    });
    const plainRaw = store.readRawPlainConfig("dev.acme.power");
    const secretRaw = store.readRawSecretConfig("dev.acme.power");
    assert.equal(plainRaw.webhook_secret, undefined);
    assert.equal(plainRaw.wol_broadcast_addr, "192.168.1.255");
    assert.equal(secretRaw.webhook_secret, "s3cr3t-value");
  });

  void it("quarantines a plugin after 2 runtime faults within 5 minutes and allows reset", () => {
    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    store.enablePlugin("kuku.screen-wall");

    const t0 = 1_700_000_000_000;
    const first = store.recordPluginFault("kuku.screen-wall", "boom-1", t0);
    assert.equal(first?.quarantined, false);
    assert.equal(store.isPluginEnabled("kuku.screen-wall"), true);

    const second = store.recordPluginFault(
      "kuku.screen-wall",
      "boom-2",
      t0 + PLUGIN_QUARANTINE_WINDOW_MS - 1000
    );
    assert.equal(second?.quarantined, true);
    assert.equal(store.isPluginEnabled("kuku.screen-wall"), false);
    assert.equal(store.enablePlugin("kuku.screen-wall"), false);

    assert.equal(store.clearPluginQuarantine("kuku.screen-wall"), true);
    assert.equal(store.enablePlugin("kuku.screen-wall"), true);
  });

  void it("filters non-store-bundled plugins in store profile and marks bundled items installed", () => {
    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "store" });
    const visible = store.getVisibleCatalog({
      isWebRuntime: false,
      isNativeMobilePlatform: false,
      isStoreChannel: true,
    });
    for (const desc of visible) {
      assert.equal(desc.storeBundled, true);
      assert.equal(store.getPluginState(desc.id)?.installed, true);
      assert.equal(store.getPluginState(desc.id)?.enabled, false);
    }
  });

  void it("detects legacy migration signals without altering fresh clean installs", () => {
    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    const ctx = { isWebRuntime: false, isNativeMobilePlatform: false };
    assert.deepEqual(detectLegacyPluginMigrations({}, store.getState(), ctx), []);
    const detected = detectLegacyPluginMigrations(
      {
        hasPortMappingRules: true,
        hasMcpGatewayEnabled: true,
        hasPivBinding: true,
        hasScreenWallPins: true,
        hasHostTotp: true,
        hasCustomShortcutsOrBossKey: true,
        hasCodecQosPrefs: true,
        hasUnattendedPrefs: true,
        hasKuKuVmHosts: true,
      },
      store.getState(),
      ctx
    );
    assert.deepEqual(detected, [
      "kuku.port-mapping",
      "kuku.mcp-gateway",
      "kuku.piv-security",
      "kuku.screen-wall",
      "kuku.vm-kukuvm",
    ]);
  });

  void it("ignores all 12 retired official plugin entries in persisted state and promotes stale bundled v1.0.0 versions", () => {
    const retiredIds = [
      "kuku.expert-tuning",
      "kuku.unattended-host",
      "kuku.virtual-display",
      "kuku.file-tools",
      "kuku.touch-keymap",
      "kuku.hotkeys",
      "kuku.codec-qos",
      "kuku.host-totp",
      "kuku.gamepad-vigem",
      "kuku.mic-uplink",
      "kuku.power-control",
      "kuku.labs-gfx",
    ];
    for (const id of retiredIds) {
      assert.equal(isRetiredOfficialPluginId(id), true, `${id} must be marked retired`);
    }
    const { storage, map } = makeMemoryStorage();
    const persistedPlugins: Record<string, { installed: boolean; enabled: boolean; version: string }> = {
      "kuku.terminal": { installed: true, enabled: true, version: "1.0.0" },
    };
    for (const id of retiredIds) {
      persistedPlugins[id] = { installed: true, enabled: true, version: "1.1.0" };
    }
    map.set(
      "kuku_plugins_state_v1",
      JSON.stringify({
        schemaVersion: 1,
        profile: "offline-full",
        plugins: persistedPlugins,
      })
    );
    const store = createPluginRegistryStore(storage, { profile: "offline-full" });
    for (const id of retiredIds) {
      assert.equal(store.getPluginState(id), null);
      assert.equal(store.isPluginEnabled(id), false);
    }
    assert.equal(store.getPluginState("kuku.terminal")?.version, "1.1.0");
  });

  void it("matches all 8 retained monorepo plugin manifest.json files when present", () => {
    const here = path.default.dirname(fileURLToPath(import.meta.url));
    const pluginsRoot = path.default.resolve(here, "../../../kuku-plugins/plugins");
    if (!fs.default.existsSync(pluginsRoot)) {
      return;
    }
    for (const desc of OFFICIAL_PLUGIN_CATALOG) {
      const manifestPath = path.default.resolve(pluginsRoot, desc.id, "manifest.json");
      assert.ok(fs.default.existsSync(manifestPath), `missing manifest for ${desc.id}`);
      const manifest = JSON.parse(fs.default.readFileSync(manifestPath, "utf8")) as {
        id: string;
        version: string;
        slots?: Array<string | { id: string }>;
        permissions?: string[];
      };
      assert.equal(manifest.id, desc.id);
      assert.equal(manifest.version, desc.version);
      const slotIds = (manifest.slots ?? []).map((s) =>
        typeof s === "string" ? s : s.id
      );
      assert.deepEqual(slotIds, [...desc.slots]);
      assert.deepEqual(manifest.permissions ?? [], [...desc.permissions]);
    }
  });

  void it("mirrors lifecycle and config mutations to an attached native sync bridge", () => {
    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    const events: string[] = [];
    store.attachNativeSyncBridge({
      setState: (p) => {
        events.push(`state:${p.pluginId}:${p.installed}:${p.enabled}:${Boolean(p.purgeConfig)}`);
      },
      saveConfig: (p) => {
        events.push(`cfg:${p.pluginId}:${String(p.plain.font_size ?? "")}:${p.secrets.webhook_secret ?? ""}`);
      },
      recordFault: (id, msg) => {
        events.push(`fault:${id}:${msg}`);
      },
      clearQuarantine: (id) => {
        events.push(`clear:${id}`);
      },
    });

    store.applyNativeSnapshot({
      state: {
        plugins: {
          "dev.acme.power": { installed: true, enabled: true, version: "1.0.0", source: "market" },
        },
      },
      installedManifests: {
        "dev.acme.power": {
          id: "dev.acme.power",
          version: "1.0.0",
          publisher: "acme",
          permissions: ["storage.local"],
          slots: [],
          settings_schema: [{ key: "webhook_secret", type: "secret", scope: "host", default: "" }],
        },
      },
    });
    store.enablePlugin("kuku.terminal");
    store.updatePluginConfig("kuku.terminal", { font_size: 18 });
    store.updatePluginConfig("dev.acme.power", { webhook_secret: "shh" });
    store.recordPluginFault("kuku.terminal", "crash-1", 1000);
    store.recordPluginFault("kuku.terminal", "crash-2", 2000);
    store.clearPluginQuarantine("kuku.terminal");
    store.disablePlugin("kuku.terminal");
    store.uninstallPlugin("kuku.terminal", { purgeConfig: true });

    assert.ok(events.includes("state:kuku.terminal:true:true:false"));
    assert.ok(events.includes("cfg:kuku.terminal:18:"));
    assert.ok(events.includes("cfg:dev.acme.power::shh"));
    assert.ok(events.includes("fault:kuku.terminal:crash-1"));
    assert.ok(events.includes("fault:kuku.terminal:crash-2"));
    assert.ok(events.includes("clear:kuku.terminal"));
    assert.ok(events.includes("state:kuku.terminal:true:false:false"));
    assert.ok(events.includes("state:kuku.terminal:false:false:true"));

    // Store profile refuses enabling non-store-bundled plugin.
    const storeMem = makeMemoryStorage();
    const storeProfile = createPluginRegistryStore(storeMem.storage, { profile: "store" });
    assert.equal(storeProfile.enablePlugin("kuku.mcp-gateway"), false);
    assert.equal(storeProfile.enablePlugin("kuku.screen-wall"), true);
  });

  void it("gates KuKuVM hosts via extensible emulator provider registry", () => {
    const vmInput = {
      targets: [
        {
          id: "vm-1",
          name: "Android 15",
          status: "running",
          resolution: [1080, 1920] as [number, number],
          refresh_rate: 60,
          android_api: 35,
          capabilities: {
            node_kind: "kuku_vm_instance" as const,
            media: {
              codecs: ["h264"],
              supports_yuv444: false,
              supports_audio_capture: true,
              max_refresh_rate: 144,
            },
            input: {
              multitouch_slots: 10,
              hid_keyboard: true,
              gamepad: true,
              relative_mouse: false,
              cursor_shape_sync: false,
            },
            transfer: { clipboard_sync: true, chunked_file_transfer: true },
            android: {
              silent_apk_install: true,
              split_apks_install: true,
              launch_package: true,
              supports_root_su: false,
              supports_vm_lifecycle: true,
              supports_vm_hardware_ctl: true,
              supports_amoled_blackout_keepawake: false,
            },
            desktop: null,
          },
        },
      ],
      osPlatform: "macOS",
      nodeKind: "kuku_vm_instance",
    };
    const macDesktopInput = {
      targets: [],
      osPlatform: "macOS",
      nodeKind: "macos_desktop",
    };

    assert.equal(isKnownEmulatorHost(vmInput), true);
    assert.equal(isKnownEmulatorHost(macDesktopInput), false);

    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    assert.equal(isEmulatorHostEnabled(vmInput, store.getState()), false);
    store.enablePlugin("kuku.vm-kukuvm");
    assert.equal(isEmulatorHostEnabled(vmInput, store.getState()), true);

    const unregister = registerEmulatorProvider({
      pluginId: "dev.vm-mumu",
      engineId: "mumu",
      displayName: "MuMu Player",
      capabilities: {
        supportsStartStop: true,
        supportsClone: false,
        supportsMultiInstance: true,
        supportsHeadlessBoot: false,
        supportsAdbBridge: true,
      },
      matchHost: (inp) => Boolean(inp.hostName?.toLowerCase().includes("mumu")),
    });
    try {
      assert.equal(
        isKnownEmulatorHost({
          targets: [],
          osPlatform: "Windows",
          nodeKind: "android_device",
          hostName: "MuMu Player 12",
        }),
        true
      );
    } finally {
      unregister();
    }
    assert.equal(
      isKnownEmulatorHost({
        targets: [],
        osPlatform: "Windows",
        nodeKind: "android_device",
        hostName: "MuMu Player 12",
      }),
      false
    );
  });

  void it("computes folder mapping diff plans and honors excludes and readonly_mirror", () => {
    assert.equal(matchesExcludePatterns(".git", ".git,node_modules,*.tmp"), true);
    assert.equal(matchesExcludePatterns("cache.tmp", ".git,node_modules,*.tmp"), true);
    assert.equal(matchesExcludePatterns("report.md", ".git,node_modules,*.tmp"), false);

    const local = [
      { name: "a.txt", path: "/loc/a.txt", is_dir: false, size_bytes: 10, modified_ms: 5000 },
      { name: "same.txt", path: "/loc/same.txt", is_dir: false, size_bytes: 20, modified_ms: 2000 },
      { name: "skip.tmp", path: "/loc/skip.tmp", is_dir: false, size_bytes: 5, modified_ms: 9000 },
      { name: "sub", path: "/loc/sub", is_dir: true, size_bytes: 0, modified_ms: 9000 },
    ];
    const remote = [
      { name: "b.txt", path: "/rem/b.txt", is_dir: false, size_bytes: 30, modified_ms: 6000 },
      { name: "same.txt", path: "/rem/same.txt", is_dir: false, size_bytes: 20, modified_ms: 2200 },
    ];

    const bi = computeFolderMappingPlan(local, remote, "bidirectional", "*.tmp", "/loc", "/rem");
    assert.deepEqual(bi.toUpload.map((x) => x.name), ["a.txt"]);
    assert.deepEqual(bi.toDownload.map((x) => x.name), ["b.txt"]);
    assert.equal(bi.skippedCount, 1);
    assert.equal(bi.excludedCount, 1);

    const push = computeFolderMappingPlan(local, remote, "local_to_remote", "*.tmp", "/loc", "/rem");
    assert.deepEqual(push.toUpload.map((x) => x.name), ["a.txt"]);
    assert.deepEqual(push.toDownload, []);

    const pull = computeFolderMappingPlan(local, remote, "remote_to_local", "*.tmp", "/loc", "/rem");
    assert.deepEqual(pull.toUpload, []);
    assert.deepEqual(pull.toDownload.map((x) => x.name), ["b.txt"]);

    const ro = computeFolderMappingPlan(local, remote, "readonly_mirror", "*.tmp", "/loc", "/rem");
    assert.deepEqual(ro.toUpload, []);
    assert.deepEqual(ro.toDownload.map((x) => x.name), ["b.txt"]);
  });

  void it("supports full custom third-party .kpk lifecycle with least-privilege manifest persistence", () => {
    const { storage } = makeMemoryStorage();
    const store = createPluginRegistryStore(storage, { profile: "minimal" });
    store.applyNativeSnapshot({
      state: {
        plugins: {
          "dev.acme.custom": {
            installed: true,
            enabled: false,
            version: "1.2.3",
            source: "market",
            quarantined: false,
            faultCount: 0,
            firstFaultAtMs: 0,
            lastError: null,
          },
        },
      },
      installedManifests: {
        "dev.acme.custom": {
          id: "dev.acme.custom",
          version: "1.2.3",
          publisher: "acme",
          display_name: { "zh-CN": "Custom Tool ZH", en: "Custom Tool" },
          description: { "zh-CN": "Test ZH", en: "Test" },
          category: "ops",
          permissions: ["storage.local", "ui.settings"],
          slots: [{ id: "floating.panel", entry: "ui/index.html" }],
        },
      },
    });

    assert.equal(store.getPluginState("dev.acme.custom")?.installed, true);
    assert.deepEqual(store.getCustomManifest("dev.acme.custom")?.permissions, [
      "storage.local",
      "ui.settings",
    ]);

    // Reload from same storage must keep custom plugin & verified manifest.
    const reloaded = createPluginRegistryStore(storage, { profile: "minimal" });
    assert.equal(reloaded.getCustomManifest("dev.acme.custom")?.version, "1.2.3");

    // Enable, save/read/reset isolated config, 2-strike quarantine, reset, uninstall.
    assert.equal(reloaded.enablePlugin("dev.acme.custom"), true);
    assert.equal(reloaded.isPluginEnabled("dev.acme.custom"), true);
    reloaded.updatePluginConfig("dev.acme.custom", { endpoint: "https://example.com", retries: 3 });
    assert.equal(reloaded.getPluginConfig("dev.acme.custom").retries, 3);
    reloaded.resetPluginConfig("dev.acme.custom");
    assert.deepEqual(reloaded.getPluginConfig("dev.acme.custom"), {});

    const f1 = reloaded.recordPluginFault("dev.acme.custom", "boom1", 1000);
    assert.equal(f1?.quarantined, false);
    const f2 = reloaded.recordPluginFault("dev.acme.custom", "boom2", 2000);
    assert.equal(f2?.quarantined, true);
    assert.equal(reloaded.isPluginEnabled("dev.acme.custom"), false);
    assert.equal(reloaded.clearPluginQuarantine("dev.acme.custom"), true);
    assert.equal(reloaded.enablePlugin("dev.acme.custom"), true);

    assert.equal(reloaded.uninstallPlugin("dev.acme.custom", { purgeConfig: true }), true);
    assert.equal(reloaded.getPluginState("dev.acme.custom"), null);
    assert.equal(reloaded.getCustomManifest("dev.acme.custom"), null);

    // Store profile MUST strictly ignore custom third-party plugins.
    const storeMem = makeMemoryStorage();
    const storeProfile = createPluginRegistryStore(storeMem.storage, { profile: "store" });
    storeProfile.applyNativeSnapshot({
      state: {
        plugins: {
          "dev.acme.custom": { installed: true, enabled: true, version: "1.0.0" },
        },
      },
    });
    assert.equal(storeProfile.getPluginState("dev.acme.custom"), null);
    assert.equal(storeProfile.enablePlugin("dev.acme.custom"), false);
  });

  void it("ignores retired kuku.expert-tuning entries from legacy persisted state", () => {
    const legacyMem = makeMemoryStorage();
    legacyMem.storage.setItem(
      "kuku_plugins_state_v1",
      JSON.stringify({
        schemaVersion: 1,
        profile: "minimal",
        plugins: {
          "kuku.expert-tuning": { installed: true, enabled: true, version: "1.0.0" },
        },
        migrationDismissed: false,
      })
    );
    const store = createPluginRegistryStore(legacyMem.storage, { profile: "minimal" });
    assert.equal(store.getPluginState("kuku.expert-tuning"), null);
    assert.equal(store.isPluginEnabled("kuku.expert-tuning"), false);
  });

  void it("blocks uninstalling bundled plugins while allowing uninstall of minimal/custom plugins", () => {
    const storeMem = makeMemoryStorage();
    const storeProfile = createPluginRegistryStore(storeMem.storage, { profile: "store" });
    assert.equal(storeProfile.isPluginBundled("kuku.screen-wall"), true);
    assert.equal(storeProfile.enablePlugin("kuku.screen-wall"), true);
    assert.equal(storeProfile.uninstallPlugin("kuku.screen-wall"), false);
    assert.equal(storeProfile.getPluginState("kuku.screen-wall")?.installed, true);

    const offMem = makeMemoryStorage();
    const offProfile = createPluginRegistryStore(offMem.storage, { profile: "offline-full" });
    assert.equal(offProfile.isPluginBundled("kuku.terminal"), true);
    assert.equal(offProfile.uninstallPlugin("kuku.terminal"), false);

    const minMem = makeMemoryStorage();
    const minProfile = createPluginRegistryStore(minMem.storage, { profile: "minimal" });
    assert.equal(minProfile.isPluginBundled("kuku.terminal"), false);
    assert.equal(minProfile.installOfficialPlugin("kuku.terminal", { autoEnable: true }), true);
    assert.equal(minProfile.isPluginEnabled("kuku.terminal"), true);
    assert.equal(minProfile.uninstallPlugin("kuku.terminal", { purgeConfig: true }), true);
    assert.equal(minProfile.getPluginState("kuku.terminal")?.installed, false);
    assert.equal(minProfile.getPluginState("kuku.terminal")?.enabled, false);
  });

  void it("redirects disabled plugin sections back to devices without touching core sections", () => {
    const allOff = { appLauncher: false, screenWall: false };
    assert.equal(resolveActiveSectionForPlugins("transfer", allOff), "transfer");
    assert.equal(resolveActiveSectionForPlugins("apps", allOff), "devices");
    assert.equal(resolveActiveSectionForPlugins("wall", allOff), "devices");

    // Core sections and headless terminal remain unaffected
    assert.equal(resolveActiveSectionForPlugins("devices", allOff), "devices");
    assert.equal(resolveActiveSectionForPlugins("stage", allOff), "stage");
    assert.equal(resolveActiveSectionForPlugins("settings", allOff), "settings");
    assert.equal(resolveActiveSectionForPlugins("plugins", allOff), "plugins");
    assert.equal(resolveActiveSectionForPlugins("assist", allOff), "assist");
    assert.equal(resolveActiveSectionForPlugins("terminal", allOff), "terminal");

    const allOn = { appLauncher: true, screenWall: true };
    assert.equal(resolveActiveSectionForPlugins("transfer", allOn), "transfer");
    assert.equal(resolveActiveSectionForPlugins("apps", allOn), "apps");
    assert.equal(resolveActiveSectionForPlugins("wall", allOn), "wall");
  });

  void it("tracks unpacked official .kpk package versions and clears them on uninstall or store profile", () => {
    const minStore = createPluginRegistryStore(undefined, { profile: "minimal" });
    minStore.applyNativeSnapshot({
      hardDisabled: false,
      state: {
        plugins: {
          "kuku.screen-wall": {
            installed: true,
            enabled: true,
            version: "1.2.0",
            source: "market",
            faultCount: 0,
            firstFaultAtMs: 0,
            quarantined: false,
            lastError: null,
          },
        },
      },
      installedManifests: {
        "kuku.screen-wall": {
          id: "kuku.screen-wall",
          version: "1.2.0",
          permissions: ["storage.local", "ui.workspace", "device.list:read"],
        },
      },
    });
    assert.equal(minStore.getInstalledPackageVersion("kuku.screen-wall"), "1.2.0");
    assert.equal(minStore.hasInstalledPackage("kuku.screen-wall"), true);
    assert.equal(minStore.uninstallPlugin("kuku.screen-wall"), true);
    assert.equal(minStore.getInstalledPackageVersion("kuku.screen-wall"), null);
    assert.equal(minStore.hasInstalledPackage("kuku.screen-wall"), false);

    const storeProfile = createPluginRegistryStore(undefined, { profile: "store" });
    storeProfile.applyNativeSnapshot({
      hardDisabled: false,
      state: {
        plugins: {
          "kuku.screen-wall": {
            installed: true,
            enabled: true,
            version: "1.2.0",
            source: "bundled",
            faultCount: 0,
            firstFaultAtMs: 0,
            quarantined: false,
            lastError: null,
          },
        },
      },
      installedManifests: {
        "kuku.screen-wall": {
          id: "kuku.screen-wall",
          version: "1.2.0",
        },
      },
    });
    assert.equal(storeProfile.getInstalledPackageVersion("kuku.screen-wall"), null);
    assert.equal(storeProfile.hasInstalledPackage("kuku.screen-wall"), false);
  });
});
