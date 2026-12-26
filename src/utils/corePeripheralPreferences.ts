/**
 * Core peripheral, audio, and file-transfer preferences repatriated from retired
 * thin-wrapper official plugins (`Issue #110`), plus one-time idempotent migration
 * from legacy `kuku_plugin_cfg_v1:<id>` localStorage entries.
 */

import type { PluginKeyValueStorage } from "../plugins/pluginTypes.ts";
import { TOUCH_KEYMAP_STORAGE_KEY } from "./touchKeymapSchema.ts";

export type GamepadVirtualTargetProfile = "x360" | "ds4";

export interface CorePeripheralPreferences {
  gamepadTargetProfile: GamepadVirtualTargetProfile;
  gamepadRumbleEnabled: boolean;
  micEchoSuppression: boolean;
  fileTransferAutoOpenTargetDir: boolean;
}

export const CORE_PERIPHERAL_PREFS_STORAGE_KEY = "kuku.remote.peripheralPrefs.v1";
export const RETIRED_PLUGIN_CFG_MIGRATED_KEY = "kuku_retired_plugin_cfg_migrated_v1";
export const HYBRID_GFX_EXP_STORAGE_KEY = "kuku_remote_exp_hybrid_gfx_v1";
const LEGACY_PLUGIN_CFG_PREFIX = "kuku_plugin_cfg_v1:";

export const DEFAULT_CORE_PERIPHERAL_PREFS: Readonly<CorePeripheralPreferences> = {
  gamepadTargetProfile: "x360",
  gamepadRumbleEnabled: true,
  micEchoSuppression: true,
  fileTransferAutoOpenTargetDir: true,
};

function getDefaultStorage(): PluginKeyValueStorage | null {
  if (typeof window !== "undefined") {
    try {
      if (window.localStorage) return window.localStorage;
    } catch {
      // ignore
    }
  }
  if (typeof globalThis !== "undefined") {
    const desc = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    if (desc && "value" in desc && desc.value) {
      return desc.value as PluginKeyValueStorage;
    }
  }
  return null;
}

function clampTouchOpacity(val: unknown): number | null {
  const num = Number(val);
  if (!Number.isFinite(num)) return null;
  // Plugin schema stored 15..100 (%); TouchKeymapStoreState stores normalized 0.15..1.0.
  const normalized = num > 1 ? num / 100 : num;
  return Math.min(1, Math.max(0.15, Math.round(normalized * 100) / 100));
}

export function loadCorePeripheralPreferences(
  storage: PluginKeyValueStorage | null = getDefaultStorage()
): CorePeripheralPreferences {
  if (!storage) return { ...DEFAULT_CORE_PERIPHERAL_PREFS };
  try {
    const raw = storage.getItem(CORE_PERIPHERAL_PREFS_STORAGE_KEY);
    if (!raw) return { ...DEFAULT_CORE_PERIPHERAL_PREFS };
    const parsed = JSON.parse(raw) as Partial<Record<keyof CorePeripheralPreferences, unknown>>;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return { ...DEFAULT_CORE_PERIPHERAL_PREFS };
    }
    return {
      gamepadTargetProfile: parsed.gamepadTargetProfile === "ds4" ? "ds4" : "x360",
      gamepadRumbleEnabled:
        typeof parsed.gamepadRumbleEnabled === "boolean"
          ? parsed.gamepadRumbleEnabled
          : DEFAULT_CORE_PERIPHERAL_PREFS.gamepadRumbleEnabled,
      micEchoSuppression:
        typeof parsed.micEchoSuppression === "boolean"
          ? parsed.micEchoSuppression
          : DEFAULT_CORE_PERIPHERAL_PREFS.micEchoSuppression,
      fileTransferAutoOpenTargetDir:
        typeof parsed.fileTransferAutoOpenTargetDir === "boolean"
          ? parsed.fileTransferAutoOpenTargetDir
          : DEFAULT_CORE_PERIPHERAL_PREFS.fileTransferAutoOpenTargetDir,
    };
  } catch {
    return { ...DEFAULT_CORE_PERIPHERAL_PREFS };
  }
}

export function saveCorePeripheralPreferences(
  patch: Partial<CorePeripheralPreferences>,
  storage: PluginKeyValueStorage | null = getDefaultStorage()
): CorePeripheralPreferences {
  const prev = loadCorePeripheralPreferences(storage);
  const next: CorePeripheralPreferences = {
    gamepadTargetProfile:
      patch.gamepadTargetProfile !== undefined
        ? patch.gamepadTargetProfile === "ds4"
          ? "ds4"
          : "x360"
        : prev.gamepadTargetProfile,
    gamepadRumbleEnabled:
      typeof patch.gamepadRumbleEnabled === "boolean"
        ? patch.gamepadRumbleEnabled
        : prev.gamepadRumbleEnabled,
    micEchoSuppression:
      typeof patch.micEchoSuppression === "boolean"
        ? patch.micEchoSuppression
        : prev.micEchoSuppression,
    fileTransferAutoOpenTargetDir:
      typeof patch.fileTransferAutoOpenTargetDir === "boolean"
        ? patch.fileTransferAutoOpenTargetDir
        : prev.fileTransferAutoOpenTargetDir,
  };
  if (storage) {
    try {
      storage.setItem(CORE_PERIPHERAL_PREFS_STORAGE_KEY, JSON.stringify(next));
    } catch {
      // ignore quota / private mode errors
    }
  }
  return next;
}

function readLegacyPluginCfg(
  storage: PluginKeyValueStorage,
  pluginId: string
): Record<string, unknown> | null {
  try {
    const raw = storage.getItem(`${LEGACY_PLUGIN_CFG_PREFIX}${pluginId}`);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
    return parsed as Record<string, unknown>;
  } catch {
    return null;
  }
}

/**
 * One-time idempotent migration that backfills non-default user settings from retired
 * official plugin config slots (`kuku_plugin_cfg_v1:<id>`) into core local preferences.
 */
export function migrateRetiredOfficialPluginConfigs(
  storage: PluginKeyValueStorage | null | undefined = getDefaultStorage()
): boolean {
  if (!storage) return false;
  try {
    if (storage.getItem(RETIRED_PLUGIN_CFG_MIGRATED_KEY) === "1") {
      return false;
    }
  } catch {
    return false;
  }

  let migratedAny = false;
  const periphPatch: Partial<CorePeripheralPreferences> = {};

  const gamepadCfg = readLegacyPluginCfg(storage, "kuku.gamepad-vigem");
  if (gamepadCfg) {
    if (gamepadCfg.target_profile === "ds4" || gamepadCfg.target_profile === "x360") {
      periphPatch.gamepadTargetProfile = gamepadCfg.target_profile;
      migratedAny = true;
    }
    if (typeof gamepadCfg.rumble_enabled === "boolean") {
      periphPatch.gamepadRumbleEnabled = gamepadCfg.rumble_enabled;
      migratedAny = true;
    }
  }

  const micCfg = readLegacyPluginCfg(storage, "kuku.mic-uplink");
  if (micCfg && typeof micCfg.echo_suppression === "boolean") {
    periphPatch.micEchoSuppression = micCfg.echo_suppression;
    migratedAny = true;
  }

  const fileToolsCfg = readLegacyPluginCfg(storage, "kuku.file-tools");
  if (fileToolsCfg && typeof fileToolsCfg.auto_open_target_dir === "boolean") {
    periphPatch.fileTransferAutoOpenTargetDir = fileToolsCfg.auto_open_target_dir;
    migratedAny = true;
  }

  if (Object.keys(periphPatch).length > 0) {
    saveCorePeripheralPreferences(periphPatch, storage);
  }

  const touchCfg = readLegacyPluginCfg(storage, "kuku.touch-keymap");
  if (touchCfg && touchCfg.default_opacity !== undefined) {
    const opacity = clampTouchOpacity(touchCfg.default_opacity);
    if (opacity !== null && Math.abs(opacity - 0.75) > 0.001) {
      try {
        const existingRaw = storage.getItem(TOUCH_KEYMAP_STORAGE_KEY);
        const existingObj = existingRaw
          ? (JSON.parse(existingRaw) as Record<string, unknown>)
          : {};
        const baseObj =
          existingObj && typeof existingObj === "object" && !Array.isArray(existingObj)
            ? existingObj
            : {};
        storage.setItem(
          TOUCH_KEYMAP_STORAGE_KEY,
          JSON.stringify({ ...baseObj, globalOpacity: opacity })
        );
        migratedAny = true;
      } catch {
        // ignore
      }
    }
  }

  const labsCfg = readLegacyPluginCfg(storage, "kuku.labs-gfx");
  if (labsCfg && typeof labsCfg.hybrid_mode === "boolean") {
    try {
      if (storage.getItem(HYBRID_GFX_EXP_STORAGE_KEY) === null && labsCfg.hybrid_mode) {
        storage.setItem(HYBRID_GFX_EXP_STORAGE_KEY, "1");
        migratedAny = true;
      }
    } catch {
      // ignore
    }
  }

  try {
    storage.setItem(RETIRED_PLUGIN_CFG_MIGRATED_KEY, "1");
  } catch {
    // ignore
  }
  return migratedAny;
}
