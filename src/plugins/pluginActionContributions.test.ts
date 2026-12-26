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

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

import {
  registerPluginActionContribution,
  resolvePluginActionContributions,
  type HostActionSlotId,
  type HostPluginActionContext,
} from "./pluginActionContributions.ts";
import { createPluginRegistryStore } from "./pluginRegistry.ts";
import type { PluginKeyValueStorage } from "./pluginTypes.ts";

function makeMemoryStorage(): PluginKeyValueStorage {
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

function makeRichHostContext(
  overrides: Partial<HostPluginActionContext> = {}
): HostPluginActionContext {
  return {
    t: (key) => key,
    deviceId: "dev-1",
    deviceName: "MMM (macOS)",
    online: true,
    connected: true,
    connecting: false,
    canControl: true,
    isDesktop: true,
    isHeadless: false,
    isAndroidOrVm: true,
    isVm: false,
    isBookmark: false,
    hostDisabled: false,
    supportsTerminal: true,
    supportsSecondDisplay: true,
    supportsPowerControl: true,
    emulatorSupportEnabled: true,
    sendDisabled: false,
    shutdownDisabled: false,
    apkInstalling: false,
    apkReady: true,
    onWall: false,
    wallCount: 2,
    hostsCount: 1,
    portMappingCount: 1,
    portMappingTotalCount: 2,
    folderMappingCount: 1,
    sshFallbackEnabled: true,
    hasPowerWebhook: true,
    hasSecondDisplay: true,
    activeSection: "devices",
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
    ...overrides,
  };
}

void describe("PluginActionContributions slot injection", () => {
  void it("injects zero plugin actions across all host slots on a clean minimal install", () => {
    const store = createPluginRegistryStore(makeMemoryStorage(), { profile: "minimal" });
    const ctx = makeRichHostContext();
    const allSlots: HostActionSlotId[] = [
      "device.mobile_sheet.quick",
      "device.mobile_sheet.power",
      "device.mobile_sheet.tool",
      "device.row.desktop",
      "device.row.mobile",
      "device.toolbar",
      "device.action",
      "device.tools_tab",
      "device.tools_tab.power",
      "device.row.menu",
      "wall.tile.action",
      "nav.workspace.rail",
      "nav.workspace.mobile_tab",
      "nav.workspace.toolbox",
    ];
    for (const slot of allSlots) {
      const actions = resolvePluginActionContributions(slot, ctx, store.getState());
      assert.equal(actions.length, 0, `slot ${slot} must stay empty when all plugins are disabled`);
    }
  });

  void it("dynamically injects and removes app-launcher and folder-mapping actions while keeping core transfer native", () => {
    const store = createPluginRegistryStore(makeMemoryStorage(), { profile: "offline-full" });
    const ctx = makeRichHostContext();

    assert.equal(
      resolvePluginActionContributions("device.toolbar", ctx, store.getState()).length,
      0
    );

    store.enablePlugin("kuku.app-launcher");
    assert.deepEqual(
      resolvePluginActionContributions("device.toolbar", ctx, store.getState()).map((a) => a.id),
      ["kuku.app-launcher:toolbar-apk"]
    );
    assert.deepEqual(
      resolvePluginActionContributions("device.action", ctx, store.getState()).map((a) => a.id),
      ["kuku.app-launcher:bento-action-apk"]
    );
    assert.deepEqual(
      resolvePluginActionContributions("nav.workspace.rail", ctx, store.getState()).map(
        (a) => a.dataKey
      ),
      ["apps"]
    );
    assert.deepEqual(
      resolvePluginActionContributions("nav.workspace.mobile_tab", ctx, store.getState(), {
        group: "before_assist",
      }).map((a) => a.dataKey),
      ["apps"]
    );
    assert.deepEqual(
      resolvePluginActionContributions("nav.workspace.toolbox", ctx, store.getState()).map(
        (a) => a.dataKey
      ),
      ["apk"]
    );

    store.disablePlugin("kuku.app-launcher");
    assert.equal(
      resolvePluginActionContributions("device.toolbar", ctx, store.getState()).length,
      0
    );
    assert.equal(
      resolvePluginActionContributions("nav.workspace.rail", ctx, store.getState()).length,
      0
    );

    store.enablePlugin("kuku.folder-mapping");
    assert.deepEqual(
      resolvePluginActionContributions("device.mobile_sheet.tool", ctx, store.getState()).map(
        (a) => a.id
      ),
      ["kuku.folder-mapping:mobile-sheet-folder"]
    );
    assert.deepEqual(
      resolvePluginActionContributions("nav.workspace.toolbox", ctx, store.getState(), {
        group: "device",
      }).map((a) => a.id),
      ["kuku.folder-mapping:toolbox-folder"]
    );
    store.disablePlugin("kuku.folder-mapping");
  });

  void it("preserves headless Linux server terminal rescue in wall tiles even when kuku.terminal is disabled", () => {
    const store = createPluginRegistryStore(makeMemoryStorage(), { profile: "minimal" });
    const desktopCtx = makeRichHostContext({ isHeadless: false });
    const headlessCtx = makeRichHostContext({ isHeadless: true });

    assert.equal(
      resolvePluginActionContributions("wall.tile.action", desktopCtx, store.getState()).length,
      0
    );
    const headlessActions = resolvePluginActionContributions(
      "wall.tile.action",
      headlessCtx,
      store.getState()
    );
    assert.deepEqual(
      headlessActions.map((a) => a.id),
      ["kuku.terminal:wall-tile-terminal"]
    );
  });

  void it("supports runtime third-party plugin contribution registration and cleanup", () => {
    const store = createPluginRegistryStore(makeMemoryStorage(), { profile: "offline-full" });
    store.enablePlugin("kuku.terminal");
    let invoked = 0;
    const dispose = registerPluginActionContribution({
      id: "dev.acme:custom-mobile-quick",
      pluginIds: ["kuku.terminal"],
      slot: "device.mobile_sheet.quick",
      order: 50,
      icon: "puzzle",
      label: () => "Acme Action",
      onInvoke: () => {
        invoked += 1;
      },
    });
    try {
      const resolved = resolvePluginActionContributions(
        "device.mobile_sheet.quick",
        makeRichHostContext(),
        store.getState()
      );
      assert.deepEqual(
        resolved.map((a) => a.id),
        ["dev.acme:custom-mobile-quick"]
      );
      resolved[0].onInvoke();
      assert.equal(invoked, 1);
    } finally {
      dispose();
    }
    assert.equal(
      resolvePluginActionContributions(
        "device.mobile_sheet.quick",
        makeRichHostContext(),
        store.getState()
      ).length,
      0
    );
  });
});
