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

import type { PluginKeyValueStorage } from "../plugins/pluginTypes.ts";
import {
  CORE_PERIPHERAL_PREFS_STORAGE_KEY,
  DEFAULT_CORE_PERIPHERAL_PREFS,
  HYBRID_GFX_EXP_STORAGE_KEY,
  RETIRED_PLUGIN_CFG_MIGRATED_KEY,
  loadCorePeripheralPreferences,
  migrateRetiredOfficialPluginConfigs,
  saveCorePeripheralPreferences,
} from "./corePeripheralPreferences.ts";
import { TOUCH_KEYMAP_STORAGE_KEY } from "./touchKeymapSchema.ts";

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

void describe("corePeripheralPreferences & migrateRetiredOfficialPluginConfigs (#110)", () => {
  void it("loads defaults cleanly and recovers from malformed JSON", () => {
    const { storage, map } = makeMemoryStorage();
    assert.deepEqual(loadCorePeripheralPreferences(storage), DEFAULT_CORE_PERIPHERAL_PREFS);

    map.set(CORE_PERIPHERAL_PREFS_STORAGE_KEY, "{broken-json");
    assert.deepEqual(loadCorePeripheralPreferences(storage), DEFAULT_CORE_PERIPHERAL_PREFS);

    const saved = saveCorePeripheralPreferences(
      {
        gamepadTargetProfile: "ds4",
        gamepadRumbleEnabled: false,
        micEchoSuppression: false,
        fileTransferAutoOpenTargetDir: false,
      },
      storage
    );
    assert.equal(saved.gamepadTargetProfile, "ds4");
    assert.equal(saved.gamepadRumbleEnabled, false);
    assert.equal(saved.micEchoSuppression, false);
    assert.equal(saved.fileTransferAutoOpenTargetDir, false);
    assert.deepEqual(loadCorePeripheralPreferences(storage), saved);
  });

  void it("migrates retired official plugin configs into core preferences idempotently once", () => {
    const { storage, map } = makeMemoryStorage();
    map.set(
      "kuku_plugin_cfg_v1:kuku.gamepad-vigem",
      JSON.stringify({ target_profile: "ds4", rumble_enabled: false })
    );
    map.set("kuku_plugin_cfg_v1:kuku.mic-uplink", JSON.stringify({ echo_suppression: false }));
    map.set(
      "kuku_plugin_cfg_v1:kuku.file-tools",
      JSON.stringify({ auto_open_target_dir: false })
    );
    map.set("kuku_plugin_cfg_v1:kuku.touch-keymap", JSON.stringify({ default_opacity: 60 }));
    map.set("kuku_plugin_cfg_v1:kuku.labs-gfx", JSON.stringify({ hybrid_mode: true }));

    assert.equal(migrateRetiredOfficialPluginConfigs(storage), true);
    assert.equal(map.get(RETIRED_PLUGIN_CFG_MIGRATED_KEY), "1");

    const periph = loadCorePeripheralPreferences(storage);
    assert.equal(periph.gamepadTargetProfile, "ds4");
    assert.equal(periph.gamepadRumbleEnabled, false);
    assert.equal(periph.micEchoSuppression, false);
    assert.equal(periph.fileTransferAutoOpenTargetDir, false);

    const touchSaved = JSON.parse(map.get(TOUCH_KEYMAP_STORAGE_KEY) ?? "{}") as {
      globalOpacity?: number;
    };
    assert.equal(touchSaved.globalOpacity, 0.6);
    assert.equal(map.get(HYBRID_GFX_EXP_STORAGE_KEY), "1");

    // User subsequently changes core preference back to x360; re-running migration must be a no-op
    saveCorePeripheralPreferences({ gamepadTargetProfile: "x360" }, storage);
    assert.equal(migrateRetiredOfficialPluginConfigs(storage), false);
    assert.equal(loadCorePeripheralPreferences(storage).gamepadTargetProfile, "x360");
  });
});
