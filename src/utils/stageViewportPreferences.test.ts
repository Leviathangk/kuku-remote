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
  isMeteredRelayTransportKind,
  isRelayTransportKind,
  resolveStreamQualityWire,
} from "../types/remote.ts";
import { DEFAULT_CUSTOM_STAGE_SHORTCUTS } from "./customShortcuts.ts";
import {
  clampDesktopPullTabLeftPx,
  clampFloatingBallPosition,
  computeNextPinToggleTopBarMode,
  computeToggleLockHideTopBarPatch,
  cycleNextMacWinKeymapMode,
  cycleNextWinToMacModifierMap,
  DEFAULT_STAGE_DISPLAY_PREFS,
  DEFAULT_STAGE_SHORTCUT_PREFS,
  DEFAULT_WIN_TO_MAC_MODIFIER_MAP,
  detectWinToMacModifierPreset,
  hasDuplicateWinToMacModifierTargets,
  isDesktopTopBarEffectivelyPinned,
  isManualMobileStageOrientationLocked,
  loadHostPrivacyPreferencesMap,
  loadMobileAutoHideToolbar,
  loadMobileAutoVddOnAspectMismatch,
  loadMobileEdgeShortcutsVisible,
  loadMobileFloatingMouseVisible,
  loadMobileShowMicInQuickBar,
  loadPreferYuv444,
  resolveMobileStageOrientationSessionKey,
  shouldResetMobileStageOrientationLock,
  loadVideoDecoderMode,
  loadStageDisplayPreferencesStore,
  loadStageShortcutPreferences,
  MAX_STAGE_DISPLAY_HOST_ENTRIES,
  mergeStageDisplayPreferencesFromCloud,
  normalizeDesktopStageWindowMode,
  normalizeFitWindowDisplayTarget,
  normalizeMobileImeShortcutBarStyle,
  normalizeMobilePcKeyboardLayout,
  normalizeStageScaleMode,
  normalizeStreamQualityPreset,
  normalizeVideoDecoderMode,
  resolveHostPrivacyPreferences,
  resolveInitialStageDisplayPrefs,
  resolveIsStageMobile,
  saveHostPrivacyPreference,
  saveMobileAutoHideToolbar,
  saveMobileAutoVddOnAspectMismatch,
  saveMobileEdgeShortcutsVisible,
  saveMobileFloatingMouseVisible,
  saveMobileShowMicInQuickBar,
  savePreferYuv444,
  saveStageDisplayPreferences,
  saveStageShortcutPreferences,
  saveVideoDecoderMode,
  STAGE_PREFS_STORAGE_KEY,
  STAGE_PRIVACY_PREFS_STORAGE_KEY,
  WIN_TO_MAC_MODIFIER_PRESETS,
} from "./stageViewportPreferences.ts";

function installMockWindow(): Map<string, string> {
  const store = new Map<string, string>();
  Object.defineProperty(globalThis, "window", {
    configurable: true,
    writable: true,
    value: {
      localStorage: {
        getItem: (k: string) => store.get(k) ?? null,
        setItem: (k: string, v: string) => {
          store.set(k, String(v));
        },
        removeItem: (k: string) => {
          store.delete(k);
        },
      },
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => true,
    },
  });
  Object.defineProperty(globalThis, "CustomEvent", {
    configurable: true,
    writable: true,
    value: class MockCustomEvent {
      type: string;
      detail: unknown;
      constructor(type: string, init?: { detail?: unknown }) {
        this.type = type;
        this.detail = init?.detail;
      }
    },
  });
  return store;
}

void describe("stageViewportPreferences top bar anti-misclick modes", () => {
  void it("resolves effective pin state across windowed and fullscreen modes", () => {
    assert.equal(isDesktopTopBarEffectivelyPinned("auto", false), true);
    assert.equal(isDesktopTopBarEffectivelyPinned("auto", true), false);
    assert.equal(isDesktopTopBarEffectivelyPinned("pinned", false), true);
    assert.equal(isDesktopTopBarEffectivelyPinned("pinned", true), true);
    assert.equal(isDesktopTopBarEffectivelyPinned("auto_hide", false), false);
    assert.equal(isDesktopTopBarEffectivelyPinned("auto_hide", true), false);
    assert.equal(isDesktopTopBarEffectivelyPinned("locked_hidden", false), false);
    assert.equal(isDesktopTopBarEffectivelyPinned("locked_hidden", true), false);
  });

  void it("toggles pin <-> pull-tab cleanly in both windowed and fullscreen modes", () => {
    // Windowed: default 'auto' (pinned) -> 'auto_hide' (pull-tab) -> 'auto' (pinned)
    assert.equal(computeNextPinToggleTopBarMode("auto", false), "auto_hide");
    assert.equal(computeNextPinToggleTopBarMode("auto_hide", false), "auto");
    assert.equal(computeNextPinToggleTopBarMode("pinned", false), "auto_hide");

    // Fullscreen: default 'auto' (pull-tab) -> 'pinned' (docked non-overlapping) -> 'auto' (pull-tab)
    assert.equal(computeNextPinToggleTopBarMode("auto", true), "pinned");
    assert.equal(computeNextPinToggleTopBarMode("pinned", true), "auto");
    assert.equal(computeNextPinToggleTopBarMode("auto_hide", true), "pinned");
  });

  void it("locks top bar with floating ball auto-link on desktop and restores previous mode on unlock", () => {
    installMockWindow();
    const initial = loadStageShortcutPreferences();
    assert.equal(initial.stageTopBarMode, DEFAULT_STAGE_SHORTCUT_PREFS.stageTopBarMode);
    assert.equal(initial.stageFloatingBallEnabled, false);

    // User pins top bar in fullscreen, then locks/hides via button or Ctrl+Alt+Shift+H
    const pinnedPrefs = saveStageShortcutPreferences({ stageTopBarMode: "pinned" });
    assert.equal(pinnedPrefs.stageTopBarMode, "pinned");
    assert.equal(pinnedPrefs.stageTopBarPrevMode, "pinned");

    const lockStep = computeToggleLockHideTopBarPatch(pinnedPrefs, true);
    assert.equal(lockStep.locked, true);
    const lockedPrefs = saveStageShortcutPreferences(lockStep.patch);
    assert.equal(lockedPrefs.stageTopBarMode, "locked_hidden");
    assert.equal(lockedPrefs.stageTopBarPrevMode, "pinned");
    assert.equal(lockedPrefs.stageFloatingBallEnabled, true);

    // Unlocking restores exact prior 'pinned' mode
    const unlockStep = computeToggleLockHideTopBarPatch(lockedPrefs, true);
    assert.equal(unlockStep.locked, false);
    const unlockedPrefs = saveStageShortcutPreferences(unlockStep.patch);
    assert.equal(unlockedPrefs.stageTopBarMode, "pinned");
  });

  void it("does not force desktop floating ball when locking mobile top HUD", () => {
    installMockWindow();
    const prefs = loadStageShortcutPreferences();
    const mobileLock = computeToggleLockHideTopBarPatch(prefs, false);
    const saved = saveStageShortcutPreferences(mobileLock.patch);
    assert.equal(saved.stageTopBarMode, "locked_hidden");
    assert.equal(saved.stageFloatingBallEnabled, false);
  });

  void it("clamps top pull-tab away from macOS overlay traffic lights and Android right dock rail", () => {
    // macOS standalone overlay window (`macTrafficLightInset = 76`) clamps left edge >= 84px
    const macLeft = clampDesktopPullTabLeftPx({
      ratio: 0.01,
      viewportWidth: 1200,
      pillWidth: 64,
      macTrafficLightInset: 76,
      hasRightAndroidDockRail: false,
    });
    assert.equal(macLeft, 84);

    // Standard Windows/Linux window (`macTrafficLightInset = 10`) allows left edge down to 40px (0.06 ratio) or >= 14px
    const winLeft = clampDesktopPullTabLeftPx({
      ratio: 0.5,
      viewportWidth: 1000,
      pillWidth: 64,
      macTrafficLightInset: 10,
      hasRightAndroidDockRail: false,
    });
    assert.equal(winLeft, 468);

    // Controlling Android/iOS target on desktop reserves 68px on the right for the 54px dock rail
    const androidTargetRight = clampDesktopPullTabLeftPx({
      ratio: 0.99,
      viewportWidth: 1000,
      pillWidth: 64,
      macTrafficLightInset: 10,
      hasRightAndroidDockRail: true,
    });
    assert.equal(androidTargetRight, 1000 - 64 - 68);
  });

  void it("avoids active MacBook notch band without shifting non-overlapping positions", () => {
    // Without notch band: exact center stays untouched
    assert.equal(
      clampDesktopPullTabLeftPx({
        ratio: 0.5,
        viewportWidth: 1512,
        pillWidth: 64,
        macTrafficLightInset: 10,
      }),
      724
    );

    const mbp14Notch = { leftPx: 656, rightPx: 856, marginPx: 12 };
    // Default centered ratio (0.5) snaps cleanly right of the notch housing
    assert.equal(
      clampDesktopPullTabLeftPx({
        ratio: 0.5,
        viewportWidth: 1512,
        pillWidth: 64,
        macTrafficLightInset: 10,
        notchAvoidBand: mbp14Notch,
      }),
      868
    );

    // Desired center slightly left of notch center (0.48) snaps cleanly left of the notch
    assert.equal(
      clampDesktopPullTabLeftPx({
        ratio: 0.48,
        viewportWidth: 1512,
        pillWidth: 64,
        macTrafficLightInset: 10,
        notchAvoidBand: mbp14Notch,
      }),
      580
    );

    // Positions already well outside the notch remain untouched
    assert.equal(
      clampDesktopPullTabLeftPx({
        ratio: 0.2,
        viewportWidth: 1512,
        pillWidth: 64,
        macTrafficLightInset: 10,
        notchAvoidBand: mbp14Notch,
      }),
      Math.round(1512 * 0.2 - 32)
    );
    assert.equal(
      clampDesktopPullTabLeftPx({
        ratio: 0.85,
        viewportWidth: 1512,
        pillWidth: 64,
        macTrafficLightInset: 10,
        notchAvoidBand: mbp14Notch,
      }),
      Math.round(1512 * 0.85 - 32)
    );

    // Narrow viewport fallback stays within min/max bounds
    const narrow = clampDesktopPullTabLeftPx({
      ratio: 0.5,
      viewportWidth: 260,
      pillWidth: 64,
      macTrafficLightInset: 10,
      notchAvoidBand: { leftPx: 40, rightPx: 220, marginPx: 12 },
    });
    assert.ok(narrow >= 14 && narrow <= 260 - 64 - 14);
  });

  void it("snaps floating ball away from Android right dock rail and detects left-edge inward expansion", () => {
    // Desktop target right snap -> 14px, snappedLeft = false
    const desktopRight = clampFloatingBallPosition({
      rightPx: 30,
      topPx: 90,
      viewportWidth: 1280,
      viewportHeight: 800,
      hasRightAndroidDockRail: false,
      snapToEdge: true,
    });
    assert.equal(desktopRight.right, 14);
    assert.equal(desktopRight.snappedLeft, false);

    // Android target right snap -> 68px (clears 54px right dock rail!), snappedLeft = false
    const androidRight = clampFloatingBallPosition({
      rightPx: 20,
      topPx: 90,
      viewportWidth: 1280,
      viewportHeight: 800,
      hasRightAndroidDockRail: true,
      snapToEdge: true,
    });
    assert.equal(androidRight.right, 68);
    assert.equal(androidRight.snappedLeft, false);

    // Dragged past center to left side -> snaps to left edge (`1280 - 44 - 14 = 1222`), snappedLeft = true
    const leftEdge = clampFloatingBallPosition({
      rightPx: 980,
      topPx: 120,
      viewportWidth: 1280,
      viewportHeight: 800,
      hasRightAndroidDockRail: true,
      snapToEdge: true,
    });
    assert.equal(leftEdge.right, 1222);
    assert.equal(leftEdge.snappedLeft, true);
  });
});

void describe("stageViewportPreferences per-host & global stage display persistence", () => {
  void it("falls back from per-host -> globalDefault -> built-in adaptive default across simulated window reopens", () => {
    installMockWindow();

    // Fresh boot with no saved prefs -> built-in default
    assert.deepEqual(resolveInitialStageDisplayPrefs("host-alpha"), DEFAULT_STAGE_DISPLAY_PREFS);
    assert.deepEqual(resolveInitialStageDisplayPrefs(null), DEFAULT_STAGE_DISPLAY_PREFS);

    // User switches host-alpha to Actual 1:1 + Original quality + 120 FPS
    saveStageDisplayPreferences(
      "host-alpha",
      {
        scaleMode: "actual_1_1",
        qualityPreset: "original",
        userStreamFps: 120,
      },
      1000
    );

    // Reopening host-alpha in a dedicated `?view=vm&hostId=host-alpha` window restores exact per-host prefs
    const alphaReopened = resolveInitialStageDisplayPrefs("host-alpha");
    assert.equal(alphaReopened.scaleMode, "actual_1_1");
    assert.equal(alphaReopened.qualityPreset, "original");
    assert.equal(alphaReopened.userStreamFps, 120);
    assert.equal(alphaReopened.customBitrateMbps, null);

    // Connecting to a brand-new host-beta inherits the user's latest globalDefault preference
    const betaFirstOpen = resolveInitialStageDisplayPrefs("host-beta");
    assert.equal(betaFirstOpen.scaleMode, "actual_1_1");
    assert.equal(betaFirstOpen.qualityPreset, "original");
    assert.equal(betaFirstOpen.userStreamFps, 120);

    // Customizing host-beta to Stretch + 1080p + 12 Mbps does NOT overwrite host-alpha's per-host Actual 1:1!
    saveStageDisplayPreferences(
      "host-beta",
      {
        scaleMode: "stretch",
        qualityPreset: "p1080",
        customBitrateMbps: 12.5,
        userStreamFps: null,
      },
      2000
    );

    const alphaAfterBeta = resolveInitialStageDisplayPrefs("host-alpha");
    assert.equal(alphaAfterBeta.scaleMode, "actual_1_1");
    assert.equal(alphaAfterBeta.qualityPreset, "original");
    assert.equal(alphaAfterBeta.userStreamFps, 120);

    const betaReopened = resolveInitialStageDisplayPrefs("host-beta");
    assert.equal(betaReopened.scaleMode, "stretch");
    assert.equal(betaReopened.qualityPreset, "p1080");
    assert.equal(betaReopened.customBitrateMbps, 12.5);
    assert.equal(betaReopened.userStreamFps, null);

    // Brand-new host-gamma inherits latest globalDefault ("stretch", "p1080", 12.5 Mbps)
    const gammaFirstOpen = resolveInitialStageDisplayPrefs("host-gamma");
    assert.equal(gammaFirstOpen.scaleMode, "stretch");
    assert.equal(gammaFirstOpen.qualityPreset, "p1080");
    assert.equal(gammaFirstOpen.customBitrateMbps, 12.5);
  });

  void it("clamps customPhysicalScale and prunes per-host map via 128-entry LRU", () => {
    installMockWindow();

    for (let i = 1; i <= 135; i++) {
      saveStageDisplayPreferences(
        `host-${i}`,
        {
          scaleMode: "custom",
          customPhysicalScale: 0.5 + (i % 10) * 0.1,
        },
        10_000 + i
      );
    }

    const store = loadStageDisplayPreferencesStore();
    const keys = Object.keys(store.byHost);
    assert.equal(keys.length, MAX_STAGE_DISPLAY_HOST_ENTRIES);
    assert.equal("host-1" in store.byHost, false);
    assert.equal("host-7" in store.byHost, false);
    assert.equal("host-8" in store.byHost, true);
    assert.equal("host-135" in store.byHost, true);

    // Out-of-range scale values are safely clamped to [0.25, 4.0]
    const clamped = saveStageDisplayPreferences("host-135", {
      scaleMode: "custom",
      customPhysicalScale: 99,
    });
    assert.equal(clamped.customPhysicalScale, 4.0);
  });

  void it("defaults macWinKeymapMode to smart_hybrid, cycles cleanly, and persists across reloads", () => {
    const store = installMockWindow();
    const defaults = loadStageShortcutPreferences();
    assert.equal(defaults.macWinKeymapMode, "smart_hybrid");

    assert.equal(cycleNextMacWinKeymapMode("smart_hybrid"), "direct");
    assert.equal(cycleNextMacWinKeymapMode("direct"), "swap_cmd_ctrl");
    assert.equal(cycleNextMacWinKeymapMode("swap_cmd_ctrl"), "smart_hybrid");

    const direct = saveStageShortcutPreferences({ macWinKeymapMode: "direct" });
    assert.equal(direct.macWinKeymapMode, "direct");
    assert.equal(loadStageShortcutPreferences().macWinKeymapMode, "direct");

    const swapped = saveStageShortcutPreferences({ macWinKeymapMode: "swap_cmd_ctrl" });
    assert.equal(swapped.macWinKeymapMode, "swap_cmd_ctrl");
    assert.equal(loadStageShortcutPreferences().macWinKeymapMode, "swap_cmd_ctrl");

    const backToHybrid = saveStageShortcutPreferences({ macWinKeymapMode: "smart_hybrid" });
    assert.equal(backToHybrid.macWinKeymapMode, "smart_hybrid");

    // Corrupt stored value safely falls back to "smart_hybrid"
    store.set("kuku.remote.stagePrefs.v2", JSON.stringify({ macWinKeymapMode: "bogus" }));
    assert.equal(loadStageShortcutPreferences().macWinKeymapMode, "smart_hybrid");
  });

  void it("preserves classic_2page & standard defaults for mobile keyboard/IME bar and persists toggles", () => {
    const store = installMockWindow();
    const defaults = loadStageShortcutPreferences();
    assert.equal(defaults.mobilePcKeyboardLayout, "classic_2page");
    assert.equal(defaults.mobileImeShortcutBarStyle, "standard");

    assert.equal(normalizeMobilePcKeyboardLayout("full_pc"), "full_pc");
    assert.equal(normalizeMobilePcKeyboardLayout("invalid"), "classic_2page");
    assert.equal(normalizeMobileImeShortcutBarStyle("termux"), "termux");
    assert.equal(normalizeMobileImeShortcutBarStyle("invalid"), "standard");

    const updated = saveStageShortcutPreferences({
      mobilePcKeyboardLayout: "full_pc",
      mobileImeShortcutBarStyle: "termux",
    });
    assert.equal(updated.mobilePcKeyboardLayout, "full_pc");
    assert.equal(updated.mobileImeShortcutBarStyle, "termux");

    const reloaded = loadStageShortcutPreferences();
    assert.equal(reloaded.mobilePcKeyboardLayout, "full_pc");
    assert.equal(reloaded.mobileImeShortcutBarStyle, "termux");

    // Corrupt stored values fall back safely to preserved defaults
    store.set(
      "kuku.remote.stagePrefs.v2",
      JSON.stringify({
        mobilePcKeyboardLayout: "unknown_layout",
        mobileImeShortcutBarStyle: 123,
      })
    );
    const fallback = loadStageShortcutPreferences();
    assert.equal(fallback.mobilePcKeyboardLayout, "classic_2page");
    assert.equal(fallback.mobileImeShortcutBarStyle, "standard");
  });

  void it("defaults desktopStageWindowMode to tabs, normalizes safely, and persists across reloads", () => {
    const store = installMockWindow();
    const defaults = loadStageShortcutPreferences();
    assert.equal(defaults.desktopStageWindowMode, "tabs");

    assert.equal(normalizeDesktopStageWindowMode("tabs"), "tabs");
    assert.equal(normalizeDesktopStageWindowMode("separate"), "separate");
    assert.equal(normalizeDesktopStageWindowMode("bogus"), "tabs");
    assert.equal(normalizeDesktopStageWindowMode(null, "separate"), "separate");

    const separate = saveStageShortcutPreferences({ desktopStageWindowMode: "separate" });
    assert.equal(separate.desktopStageWindowMode, "separate");
    assert.equal(loadStageShortcutPreferences().desktopStageWindowMode, "separate");

    const backToTabs = saveStageShortcutPreferences({ desktopStageWindowMode: "tabs" });
    assert.equal(backToTabs.desktopStageWindowMode, "tabs");
    assert.equal(loadStageShortcutPreferences().desktopStageWindowMode, "tabs");

    // Corrupt stored value safely falls back to "tabs"
    store.set("kuku.remote.stagePrefs.v2", JSON.stringify({ desktopStageWindowMode: 42 }));
    assert.equal(loadStageShortcutPreferences().desktopStageWindowMode, "tabs");
  });

  void it("defaults desktopSeparateStageWindow to true and persists boolean toggles safely", () => {
    const store = installMockWindow();
    const initial = loadStageShortcutPreferences();
    assert.equal(initial.desktopSeparateStageWindow, true);

    const collapsed = saveStageShortcutPreferences({ desktopSeparateStageWindow: false });
    assert.equal(collapsed.desktopSeparateStageWindow, false);
    assert.equal(loadStageShortcutPreferences().desktopSeparateStageWindow, false);

    const restored = saveStageShortcutPreferences({ desktopSeparateStageWindow: true });
    assert.equal(restored.desktopSeparateStageWindow, true);
    assert.equal(loadStageShortcutPreferences().desktopSeparateStageWindow, true);

    store.set("kuku.remote.stagePrefs.v2", JSON.stringify({ desktopSeparateStageWindow: "nope" }));
    assert.equal(loadStageShortcutPreferences().desktopSeparateStageWindow, true);
  });

  void it("defaults clipboardFilePromptEnabled to true and persists boolean toggles safely", () => {
    const store = installMockWindow();
    const initial = loadStageShortcutPreferences();
    assert.equal(initial.clipboardFilePromptEnabled, true);

    const muted = saveStageShortcutPreferences({ clipboardFilePromptEnabled: false });
    assert.equal(muted.clipboardFilePromptEnabled, false);
    assert.equal(loadStageShortcutPreferences().clipboardFilePromptEnabled, false);

    const reenabled = saveStageShortcutPreferences({ clipboardFilePromptEnabled: true });
    assert.equal(reenabled.clipboardFilePromptEnabled, true);
    assert.equal(loadStageShortcutPreferences().clipboardFilePromptEnabled, true);

    store.set("kuku.remote.stagePrefs.v2", JSON.stringify({ clipboardFilePromptEnabled: 0 }));
    assert.equal(loadStageShortcutPreferences().clipboardFilePromptEnabled, true);
  });

  void it("defaults global privacy blackout & auto-lock to false and resolves per-host overrides", () => {
    const store = installMockWindow();
    const initial = loadStageShortcutPreferences();
    assert.equal(initial.defaultPrivacyBlackoutOnConnect, false);
    assert.equal(initial.defaultLockHostOnDisconnect, false);
    assert.equal(initial.defaultMuteHostOnConnect, false);

    // Per-host false override beats global true, and untouched host follows global defaults.
    const savedGlobal = saveStageShortcutPreferences({
      defaultPrivacyBlackoutOnConnect: true,
      defaultLockHostOnDisconnect: true,
      defaultMuteHostOnConnect: true,
    });
    assert.equal(savedGlobal.defaultPrivacyBlackoutOnConnect, true);
    assert.equal(savedGlobal.defaultLockHostOnDisconnect, true);
    assert.equal(savedGlobal.defaultMuteHostOnConnect, true);

    const untouched = resolveHostPrivacyPreferences("host-untouched", savedGlobal);
    assert.deepEqual(untouched, {
      blackoutEnabled: true,
      lockHostOnExit: true,
      muteHostOnConnect: true,
      hasBlackoutOverride: false,
      hasLockOnExitOverride: false,
      hasMuteOnConnectOverride: false,
    });

    // Partial per-host override on lockHostOnExit keeps blackout following global default.
    saveHostPrivacyPreference("host-partial", { lockHostOnExit: false }, 1000);
    const partialResolved = resolveHostPrivacyPreferences("host-partial", savedGlobal);
    assert.deepEqual(partialResolved, {
      blackoutEnabled: true,
      lockHostOnExit: false,
      muteHostOnConnect: true,
      hasBlackoutOverride: false,
      hasLockOnExitOverride: true,
      hasMuteOnConnectOverride: false,
    });

    // Updating blackout on same host preserves existing lockHostOnExit override.
    saveHostPrivacyPreference("host-partial", { blackoutEnabled: false }, 2000);
    const bothOverridden = resolveHostPrivacyPreferences("host-partial", savedGlobal);
    assert.deepEqual(bothOverridden, {
      blackoutEnabled: false,
      lockHostOnExit: false,
      muteHostOnConnect: true,
      hasBlackoutOverride: true,
      hasLockOnExitOverride: true,
      hasMuteOnConnectOverride: false,
    });

    // Per-host true override beats global false when global defaults are reset off.
    const offGlobal = saveStageShortcutPreferences({
      defaultPrivacyBlackoutOnConnect: false,
      defaultLockHostOnDisconnect: false,
      defaultMuteHostOnConnect: false,
    });
    saveHostPrivacyPreference(
      "host-office",
      { blackoutEnabled: true, lockHostOnExit: true, muteHostOnConnect: true },
      3000,
    );
    const officeResolved = resolveHostPrivacyPreferences("host-office", offGlobal);
    assert.deepEqual(officeResolved, {
      blackoutEnabled: true,
      lockHostOnExit: true,
      muteHostOnConnect: true,
      hasBlackoutOverride: true,
      hasLockOnExitOverride: true,
      hasMuteOnConnectOverride: true,
    });

    // Malformed per-host storage falls back cleanly without throwing.
    store.set(STAGE_PRIVACY_PREFS_STORAGE_KEY, "{broken-json");
    assert.deepEqual(loadHostPrivacyPreferencesMap(), {});
  });

  void it("prunes per-host privacy preferences to 128 entries via LRU", () => {
    installMockWindow();
    for (let i = 0; i < 135; i++) {
      saveHostPrivacyPreference(`host-${i}`, { blackoutEnabled: i % 2 === 0 }, i + 1);
    }
    const map = loadHostPrivacyPreferencesMap();
    assert.equal(Object.keys(map).length, 128);
    assert.equal(map["host-0"], undefined);
    assert.equal(map["host-6"], undefined);
    assert.equal(map["host-7"]?.blackoutEnabled, false);
    assert.equal(map["host-134"]?.blackoutEnabled, true);
  });

  void it("persists mobile edge shortcuts, auto-hide toolbar, and quick-bar mic toggles safely", () => {
    // Missing/SSR window falls back cleanly to defaults without throwing
    const prevWindowDesc = Object.getOwnPropertyDescriptor(globalThis, "window");
    const prevStorageDesc = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    try {
      Object.defineProperty(globalThis, "window", {
        configurable: true,
        writable: true,
        value: undefined,
      });
      Object.defineProperty(globalThis, "localStorage", {
        configurable: true,
        writable: true,
        value: undefined,
      });
      assert.equal(loadMobileEdgeShortcutsVisible(), true);
      assert.equal(loadMobileAutoHideToolbar(), false);
      assert.equal(loadMobileShowMicInQuickBar(), false);
      assert.equal(loadMobileFloatingMouseVisible(), true);
      assert.equal(saveMobileEdgeShortcutsVisible(false), false);
      assert.equal(saveMobileAutoHideToolbar(true), true);
      assert.equal(saveMobileShowMicInQuickBar(true), true);
      assert.equal(saveMobileFloatingMouseVisible(false), false);
    } finally {
      if (prevWindowDesc) {
        Object.defineProperty(globalThis, "window", prevWindowDesc);
      }
      if (prevStorageDesc) {
        Object.defineProperty(globalThis, "localStorage", prevStorageDesc);
      }
    }

    const store = installMockWindow();
    assert.equal(loadMobileEdgeShortcutsVisible(), true);
    assert.equal(loadMobileAutoHideToolbar(), false);
    assert.equal(loadMobileShowMicInQuickBar(), false);
    assert.equal(loadMobileFloatingMouseVisible(), true);

    assert.equal(saveMobileEdgeShortcutsVisible(false), false);
    assert.equal(saveMobileAutoHideToolbar(true), true);
    assert.equal(saveMobileShowMicInQuickBar(true), true);
    assert.equal(saveMobileFloatingMouseVisible(false), false);

    assert.equal(loadMobileEdgeShortcutsVisible(), false);
    assert.equal(loadMobileAutoHideToolbar(), true);
    assert.equal(loadMobileShowMicInQuickBar(), true);
    assert.equal(loadMobileFloatingMouseVisible(), false);

    const reloaded = loadStageShortcutPreferences();
    assert.equal(reloaded.mobileEdgeShortcutsVisible, false);
    assert.equal(reloaded.mobileAutoHideToolbar, true);
    assert.equal(reloaded.mobileShowMicInQuickBar, true);
    assert.equal(reloaded.mobileFloatingMouseVisible, false);

    assert.equal(saveMobileFloatingMouseVisible(true), true);
    assert.equal(loadMobileFloatingMouseVisible(), true);

    // Corrupt non-boolean values fall back to defaults
    store.set(
      "kuku.remote.stagePrefs.v2",
      JSON.stringify({
        mobileEdgeShortcutsVisible: "invalid",
        mobileAutoHideToolbar: 1,
        mobileShowMicInQuickBar: null,
        mobileFloatingMouseVisible: "no",
      })
    );
    assert.equal(loadMobileEdgeShortcutsVisible(), true);
    assert.equal(loadMobileAutoHideToolbar(), false);
    assert.equal(loadMobileShowMicInQuickBar(), false);
    assert.equal(loadMobileFloatingMouseVisible(), true);
  });

  void it("supports cover scaleMode, mobileAutoVddOnAspectMismatch, and preferYuv444 persistence", () => {
    const store = installMockWindow();
    assert.equal(normalizeStageScaleMode("cover"), "cover");
    assert.equal(normalizeStageScaleMode("bogus_mode"), "adaptive");

    assert.equal(loadMobileAutoVddOnAspectMismatch(), false);
    assert.equal(saveMobileAutoVddOnAspectMismatch(true), true);
    assert.equal(loadMobileAutoVddOnAspectMismatch(), true);
    assert.equal(loadStageShortcutPreferences().mobileAutoVddOnAspectMismatch, true);

    assert.equal(loadPreferYuv444("host-yuv"), false);
    assert.equal(savePreferYuv444(true, "host-yuv"), true);
    assert.equal(loadPreferYuv444("host-yuv"), true);
    assert.equal(resolveInitialStageDisplayPrefs("host-yuv").preferYuv444, true);

    saveStageDisplayPreferences("host-cover", { scaleMode: "cover" });
    assert.equal(resolveInitialStageDisplayPrefs("host-cover").scaleMode, "cover");

    store.set(
      "kuku.remote.stagePrefs.v2",
      JSON.stringify({ mobileAutoVddOnAspectMismatch: "not_bool" })
    );
    assert.equal(loadMobileAutoVddOnAspectMismatch(), false);
  });

  void it("defaults fitWindowDisplayTarget to physical, normalizes safely, and persists across reloads", () => {
    const store = installMockWindow();
    const defaults = loadStageShortcutPreferences();
    assert.equal(defaults.fitWindowDisplayTarget, "physical");

    assert.equal(normalizeFitWindowDisplayTarget("physical"), "physical");
    assert.equal(normalizeFitWindowDisplayTarget("virtual_experimental"), "virtual_experimental");
    assert.equal(normalizeFitWindowDisplayTarget("unknown"), "physical");
    assert.equal(
      normalizeFitWindowDisplayTarget(null, "virtual_experimental"),
      "virtual_experimental"
    );

    const virtualPrefs = saveStageShortcutPreferences({
      fitWindowDisplayTarget: "virtual_experimental",
    });
    assert.equal(virtualPrefs.fitWindowDisplayTarget, "virtual_experimental");
    assert.equal(loadStageShortcutPreferences().fitWindowDisplayTarget, "virtual_experimental");

    const backToPhysical = saveStageShortcutPreferences({ fitWindowDisplayTarget: "physical" });
    assert.equal(backToPhysical.fitWindowDisplayTarget, "physical");
    assert.equal(loadStageShortcutPreferences().fitWindowDisplayTarget, "physical");

    store.set(
      "kuku.remote.stagePrefs.v2",
      JSON.stringify({ fitWindowDisplayTarget: "bogus_target" })
    );
    assert.equal(loadStageShortcutPreferences().fitWindowDisplayTarget, "physical");
  });

  void it("persists global and per-host dataSaver preferences and resolves QoS v3 wire presets", () => {
    installMockWindow();
    assert.equal(DEFAULT_STAGE_DISPLAY_PREFS.dataSaver, false);
    assert.equal(resolveInitialStageDisplayPrefs("host-lan").dataSaver, false);

    // Turning on global Data Saver applies to hosts without a per-host entry
    saveStageDisplayPreferences(null, { dataSaver: true }, 1000);
    assert.equal(loadStageDisplayPreferencesStore().globalDefault.dataSaver, true);
    assert.equal(resolveInitialStageDisplayPrefs(null).dataSaver, true);
    assert.equal(resolveInitialStageDisplayPrefs("host-new").dataSaver, true);

    // Per-host override can turn Data Saver off on a LAN workstation without altering global default
    saveStageDisplayPreferences("host-workstation", { dataSaver: false }, 2000);
    assert.equal(resolveInitialStageDisplayPrefs("host-workstation").dataSaver, false);

    // Metered vs Private Cloud relay transport classification
    assert.equal(isRelayTransportKind("official_relay"), true);
    assert.equal(isRelayTransportKind("self_hosted_relay"), true);
    assert.equal(isRelayTransportKind("direct_p2p"), false);
    assert.equal(isMeteredRelayTransportKind("official_relay"), true);
    assert.equal(isMeteredRelayTransportKind("self_hosted_relay"), false);
    assert.equal(isMeteredRelayTransportKind("direct_p2p"), false);
    assert.equal(isMeteredRelayTransportKind(null), false);

    // QoS v3 Auto resolution: Data Saver caps at 1080p; Viewport × Host 2D balancing matches 4K host + 2K viewer to 1440p
    assert.deepEqual(resolveStreamQualityWire("auto", { dataSaver: true }), {
      wirePreset: "auto",
      maxHeightPx: 1080,
    });
    assert.deepEqual(
      resolveStreamQualityWire("auto", {
        isLan: true,
        dataSaver: false,
        targetWidthPx: 1512,
        targetHeightPx: 982,
        stageViewportShortPx: 720,
      }),
      {
        wirePreset: "auto",
        maxHeightPx: null,
      }
    );
    assert.deepEqual(resolveStreamQualityWire("auto", { isLan: true, dataSaver: true }), {
      wirePreset: "auto",
      maxHeightPx: 1080,
    });
    assert.deepEqual(
      resolveStreamQualityWire("auto", {
        dataSaver: false,
        viewerPhysicalShortPx: 1440,
        viewerPhysicalLongPx: 2560,
        targetWidthPx: 3840,
        targetHeightPx: 2160,
        minAutoShortPx: 1440,
      }),
      {
        wirePreset: "auto",
        maxHeightPx: 1440,
      }
    );
    // forceNative1To1 keeps "auto" with maxHeightPx=null so native 1:1 resolution preserves BBR & bitrate caps (fb_2bd0fcb7)
    assert.deepEqual(
      resolveStreamQualityWire("auto", {
        forceNative1To1: true,
        isRelay: true,
        isSelfHostedRelay: true,
      }),
      {
        wirePreset: "auto",
        maxHeightPx: null,
      }
    );
    assert.deepEqual(
      resolveStreamQualityWire("auto", {
        forceNative1To1: true,
        isRelay: true,
        isSelfHostedRelay: false,
        yuv444: false,
      }),
      {
        wirePreset: "auto",
        maxHeightPx: null,
      }
    );
    // Explicit remote display resolution adjustment (`minAutoShortPx > 1440`) is preserved even over Official Relay
    assert.deepEqual(
      resolveStreamQualityWire("auto", {
        isRelay: true,
        isSelfHostedRelay: false,
        minAutoShortPx: 2160,
      }),
      {
        wirePreset: "auto",
        maxHeightPx: 2160,
      }
    );

    // 1.5K (`p15k`) and 3K (`p3k`) preset normalization, persistence & wire resolution
    assert.equal(normalizeStreamQualityPreset("p15k"), "p15k");
    assert.equal(normalizeStreamQualityPreset("p3k"), "p3k");
    assert.deepEqual(resolveStreamQualityWire("p15k"), {
      wirePreset: "balanced",
      maxHeightPx: 1260,
    });
    assert.deepEqual(resolveStreamQualityWire("p3k"), {
      wirePreset: "ultra",
      maxHeightPx: 1800,
    });
    saveStageDisplayPreferences("host-15k", { qualityPreset: "p15k" }, 3000);
    saveStageDisplayPreferences("host-3k", { qualityPreset: "p3k" }, 4000);
    assert.equal(resolveInitialStageDisplayPrefs("host-15k").qualityPreset, "p15k");
    assert.equal(resolveInitialStageDisplayPrefs("host-3k").qualityPreset, "p3k");
  });

  void it("persists, migrates, detects presets, and cycles winToMacModifierMap cleanly", () => {
    const store = installMockWindow();

    // Default matches legacy behavior (Ctrl->Command, Win->Control, Alt->Option)
    assert.deepEqual(DEFAULT_STAGE_SHORTCUT_PREFS.winToMacModifierMap, {
      ctrl: "command",
      meta: "control",
      alt: "option",
    });
    assert.deepEqual(loadStageShortcutPreferences().winToMacModifierMap, DEFAULT_WIN_TO_MAC_MODIFIER_MAP);

    // Preset detection & duplicate check
    assert.equal(detectWinToMacModifierPreset(WIN_TO_MAC_MODIFIER_PRESETS.default), "default");
    assert.equal(detectWinToMacModifierPreset(WIN_TO_MAC_MODIFIER_PRESETS.physical_mac), "physical_mac");
    assert.equal(detectWinToMacModifierPreset(WIN_TO_MAC_MODIFIER_PRESETS.direct), "direct");
    assert.equal(
      detectWinToMacModifierPreset({ ctrl: "option", meta: "command", alt: "control" }),
      "custom"
    );
    assert.equal(hasDuplicateWinToMacModifierTargets(WIN_TO_MAC_MODIFIER_PRESETS.physical_mac), false);
    assert.equal(
      hasDuplicateWinToMacModifierTargets({ ctrl: "command", meta: "command", alt: "option" }),
      true
    );

    // Preset cycle: default -> physical_mac -> direct -> default; custom -> default
    const p1 = cycleNextWinToMacModifierMap(WIN_TO_MAC_MODIFIER_PRESETS.default);
    assert.deepEqual(p1, WIN_TO_MAC_MODIFIER_PRESETS.physical_mac);
    const p2 = cycleNextWinToMacModifierMap(p1);
    assert.deepEqual(p2, WIN_TO_MAC_MODIFIER_PRESETS.direct);
    const p3 = cycleNextWinToMacModifierMap(p2);
    assert.deepEqual(p3, WIN_TO_MAC_MODIFIER_PRESETS.default);
    assert.deepEqual(
      cycleNextWinToMacModifierMap({ ctrl: "option", meta: "command", alt: "control" }),
      WIN_TO_MAC_MODIFIER_PRESETS.default
    );

    // Persistence & invalid value normalization
    saveStageShortcutPreferences({
      winToMacModifierMap: WIN_TO_MAC_MODIFIER_PRESETS.physical_mac,
    });
    assert.deepEqual(
      loadStageShortcutPreferences().winToMacModifierMap,
      WIN_TO_MAC_MODIFIER_PRESETS.physical_mac
    );

    store.set(
      STAGE_PREFS_STORAGE_KEY,
      JSON.stringify({
        winToMacModifierMap: { ctrl: "invalid", meta: "option", alt: "command" },
      })
    );
    assert.deepEqual(loadStageShortcutPreferences().winToMacModifierMap, {
      ctrl: DEFAULT_WIN_TO_MAC_MODIFIER_MAP.ctrl,
      meta: "option",
      alt: "command",
    });

    // Legacy migration: macWinKeymapMode="direct" without winToMacModifierMap -> direct preset
    store.set(STAGE_PREFS_STORAGE_KEY, JSON.stringify({ macWinKeymapMode: "direct" }));
    assert.deepEqual(
      loadStageShortcutPreferences().winToMacModifierMap,
      WIN_TO_MAC_MODIFIER_PRESETS.direct
    );

    // Legacy migration: macWinKeymapMode="smart_hybrid" without winToMacModifierMap -> default preset
    store.set(STAGE_PREFS_STORAGE_KEY, JSON.stringify({ macWinKeymapMode: "smart_hybrid" }));
    assert.deepEqual(
      loadStageShortcutPreferences().winToMacModifierMap,
      WIN_TO_MAC_MODIFIER_PRESETS.default
    );
  });

  it("keeps desktop Tauri narrow portrait windows in desktop stage layout", () => {
    assert.equal(resolveIsStageMobile(false, true, true), false);
    assert.equal(resolveIsStageMobile(false, true, false), false);
    assert.equal(resolveIsStageMobile(true, true, true), true);
    assert.equal(resolveIsStageMobile(true, false, false), true);
    assert.equal(resolveIsStageMobile(false, false, true), true);
    assert.equal(resolveIsStageMobile(false, false, false), false);
  });

  void it("defaults captureBareModifiers to false, persists toggles, and ignores invalid payloads", () => {
    const store = installMockWindow();
    const initial = loadStageShortcutPreferences();
    assert.equal(DEFAULT_STAGE_SHORTCUT_PREFS.captureBareModifiers, false);
    assert.equal(initial.captureBareModifiers, false);

    const enabled = saveStageShortcutPreferences({ captureBareModifiers: true });
    assert.equal(enabled.captureBareModifiers, true);
    assert.equal(loadStageShortcutPreferences().captureBareModifiers, true);

    const disabled = saveStageShortcutPreferences({ captureBareModifiers: false });
    assert.equal(disabled.captureBareModifiers, false);
    assert.equal(loadStageShortcutPreferences().captureBareModifiers, false);

    store.set(STAGE_PREFS_STORAGE_KEY, JSON.stringify({ captureBareModifiers: "yes" }));
    assert.equal(loadStageShortcutPreferences().captureBareModifiers, false);
  });

  void it("defaults keepConnectionOnStageExit to false, migrates implicit legacy true, and preserves explicit true", () => {
    const store = installMockWindow();
    assert.equal(DEFAULT_STAGE_SHORTCUT_PREFS.keepConnectionOnStageExit, false);
    assert.equal(loadStageShortcutPreferences().keepConnectionOnStageExit, false);

    // Legacy v2 payload from older versions where `keepConnectionOnStageExit: true` was auto-saved without explicit opt-in
    store.set(
      STAGE_PREFS_STORAGE_KEY,
      JSON.stringify({ keepConnectionOnStageExit: true, desktopStageWindowMode: "tabs" })
    );
    assert.equal(loadStageShortcutPreferences().keepConnectionOnStageExit, false);

    // Explicit opt-in persists `true` across reloads and subsequent unrelated preference edits
    const optedIn = saveStageShortcutPreferences({ keepConnectionOnStageExit: true });
    assert.equal(optedIn.keepConnectionOnStageExit, true);
    assert.equal(loadStageShortcutPreferences().keepConnectionOnStageExit, true);

    saveStageShortcutPreferences({ captureBareModifiers: true });
    assert.equal(loadStageShortcutPreferences().keepConnectionOnStageExit, true);

    // Explicit opt-out persists `false`
    const optedOut = saveStageShortcutPreferences({ keepConnectionOnStageExit: false });
    assert.equal(optedOut.keepConnectionOnStageExit, false);
    assert.equal(loadStageShortcutPreferences().keepConnectionOnStageExit, false);
  });

  void it("persists custom stage shortcuts, preserves explicit disabled slots, and keeps defaults for omitted actions", () => {
    installMockWindow();
    const initial = loadStageShortcutPreferences();
    assert.deepEqual(initial.customShortcuts, DEFAULT_CUSTOM_STAGE_SHORTCUTS);

    const updated = saveStageShortcutPreferences({
      customShortcuts: {
        ...initial.customShortcuts,
        toggleFullscreen: "F11",
        cycleMonitor: "",
        toggleMouseLock: "Alt+Shift+L",
      },
    });
    assert.equal(updated.customShortcuts.toggleFullscreen, "F11");
    assert.equal(updated.customShortcuts.cycleMonitor, "");
    assert.equal(updated.customShortcuts.toggleMouseLock, "Alt+Shift+L");
    assert.equal(
      updated.customShortcuts.toggleTopBarLock,
      DEFAULT_CUSTOM_STAGE_SHORTCUTS.toggleTopBarLock
    );

    // Unrelated save must not overwrite customShortcuts
    saveStageShortcutPreferences({ doubleTapCtrlUnlock: false });
    const reloaded = loadStageShortcutPreferences();
    assert.equal(reloaded.customShortcuts.toggleFullscreen, "F11");
    assert.equal(reloaded.customShortcuts.cycleMonitor, "");
    assert.equal(reloaded.customShortcuts.toggleMouseLock, "Alt+Shift+L");
  });

  void it("defaults mobilePointerAcceleration to false, round-trips booleans, and rejects corrupt values", () => {
    const store = installMockWindow();
    assert.equal(DEFAULT_STAGE_SHORTCUT_PREFS.mobilePointerAcceleration, false);
    assert.equal(loadStageShortcutPreferences().mobilePointerAcceleration, false);

    const enabled = saveStageShortcutPreferences({ mobilePointerAcceleration: true });
    assert.equal(enabled.mobilePointerAcceleration, true);
    assert.equal(loadStageShortcutPreferences().mobilePointerAcceleration, true);

    const disabled = saveStageShortcutPreferences({ mobilePointerAcceleration: false });
    assert.equal(disabled.mobilePointerAcceleration, false);
    assert.equal(loadStageShortcutPreferences().mobilePointerAcceleration, false);

    for (const bad of ["true", 1, null, {}]) {
      store.set(STAGE_PREFS_STORAGE_KEY, JSON.stringify({ mobilePointerAcceleration: bad }));
      assert.equal(loadStageShortcutPreferences().mobilePointerAcceleration, false);
    }
  });

  void it("defaults customRemoteCombos to empty, round-trips valid entries, and sanitizes corrupt data", () => {
    const store = installMockWindow();
    assert.deepEqual(DEFAULT_STAGE_SHORTCUT_PREFS.customRemoteCombos, []);
    assert.deepEqual(loadStageShortcutPreferences().customRemoteCombos, []);

    const saved = saveStageShortcutPreferences({
      customRemoteCombos: [
        { id: "r1", label: "SAS", combo: "Ctrl+Alt+Delete" },
        { id: "r2", label: "", combo: "ctrl+shift" },
        { id: "r3", label: "Task", combo: "ctrl+shift+esc" },
      ],
    });
    assert.deepEqual(saved.customRemoteCombos, [
      { id: "r1", label: "SAS", combo: "ctrl_alt_del" },
      { id: "r2", label: "", combo: "ctrl+shift" },
      { id: "r3", label: "Task", combo: "ctrl+shift+escape" },
    ]);
    assert.deepEqual(
      loadStageShortcutPreferences().customRemoteCombos,
      saved.customRemoteCombos
    );

    // Unrelated save preserves customRemoteCombos
    saveStageShortcutPreferences({ mobilePointerAcceleration: true });
    assert.deepEqual(
      loadStageShortcutPreferences().customRemoteCombos,
      saved.customRemoteCombos
    );

    // Corrupt entries are sanitized cleanly
    store.set(
      STAGE_PREFS_STORAGE_KEY,
      JSON.stringify({
        customRemoteCombos: [
          null,
          { id: "", label: "NoId", combo: "f5" },
          { id: "bad", label: "Bad", combo: "not_a_key_xyz" },
          { id: "ok", label: "  Refresh  ", combo: "F5" },
          { id: "ok", label: "Dup", combo: "F11" },
        ],
      })
    );
    assert.deepEqual(loadStageShortcutPreferences().customRemoteCombos, [
      { id: "ok", label: "Refresh", combo: "f5" },
    ]);
  });

  void it("defaults desktopMultiDisplayOpenMode to single, persists valid modes, and rejects corrupt values", () => {
    const store = installMockWindow();
    assert.equal(loadStageShortcutPreferences().desktopMultiDisplayOpenMode, "single");

    const allTabs = saveStageShortcutPreferences({ desktopMultiDisplayOpenMode: "all_tabs" });
    assert.equal(allTabs.desktopMultiDisplayOpenMode, "all_tabs");
    assert.equal(loadStageShortcutPreferences().desktopMultiDisplayOpenMode, "all_tabs");

    // Unrelated preference save preserves desktopMultiDisplayOpenMode
    saveStageShortcutPreferences({ desktopSeparateStageWindow: false });
    assert.equal(loadStageShortcutPreferences().desktopMultiDisplayOpenMode, "all_tabs");

    const sepWin = saveStageShortcutPreferences({
      desktopMultiDisplayOpenMode: "separate_windows",
    });
    assert.equal(sepWin.desktopMultiDisplayOpenMode, "separate_windows");
    assert.equal(loadStageShortcutPreferences().desktopMultiDisplayOpenMode, "separate_windows");

    // Corrupt value falls back safely to default "single"
    store.set(
      STAGE_PREFS_STORAGE_KEY,
      JSON.stringify({ desktopMultiDisplayOpenMode: "invalid_mode_xyz" })
    );
    assert.equal(loadStageShortcutPreferences().desktopMultiDisplayOpenMode, "single");
  });

  void it("defaults defaultFitWindowResolutionOnConnect to false and persists boolean updates", () => {
    const store = installMockWindow();
    assert.equal(loadStageShortcutPreferences().defaultFitWindowResolutionOnConnect, false);

    const enabled = saveStageShortcutPreferences({ defaultFitWindowResolutionOnConnect: true });
    assert.equal(enabled.defaultFitWindowResolutionOnConnect, true);
    assert.equal(loadStageShortcutPreferences().defaultFitWindowResolutionOnConnect, true);

    saveStageShortcutPreferences({ desktopSeparateStageWindow: false });
    assert.equal(loadStageShortcutPreferences().defaultFitWindowResolutionOnConnect, true);

    store.set(
      STAGE_PREFS_STORAGE_KEY,
      JSON.stringify({ defaultFitWindowResolutionOnConnect: "yes" })
    );
    assert.equal(loadStageShortcutPreferences().defaultFitWindowResolutionOnConnect, false);
  });

  void it("persists local video decoder mode per host and preserves it across cloud merge", () => {
    installMockWindow();
    assert.equal(DEFAULT_STAGE_DISPLAY_PREFS.decoderMode, "auto");
    assert.equal(normalizeVideoDecoderMode("software"), "software");
    assert.equal(normalizeVideoDecoderMode("hardware"), "hardware");
    assert.equal(normalizeVideoDecoderMode("bogus"), "auto");
    assert.equal(loadVideoDecoderMode(null), "auto");

    saveVideoDecoderMode("software", "linux-host");
    assert.equal(loadVideoDecoderMode("linux-host"), "software");
    assert.equal(loadVideoDecoderMode(null), "software");

    saveVideoDecoderMode("hardware", "mac-host");
    assert.equal(loadVideoDecoderMode("mac-host"), "hardware");
    assert.equal(loadVideoDecoderMode("linux-host"), "software");

    // Newer cloud update omits decoderMode; local per-host decoderMode must be preserved
    const changed = mergeStageDisplayPreferencesFromCloud({
      "linux-host": {
        qualityPreset: "p1080",
        updatedAtMs: Date.now() + 10_000,
      },
    });
    assert.equal(changed, true);
    assert.equal(resolveInitialStageDisplayPrefs("linux-host").qualityPreset, "p1080");
    assert.equal(loadVideoDecoderMode("linux-host"), "software");
  });

  void it("preserves mobile manual orientation lock across same-host monitor switches and resets on host change or disconnect", () => {
    const hostAMonitor1Key = resolveMobileStageOrientationSessionKey({
      hostId: "host-a",
      connected: true,
    });
    const hostAMonitor2Key = resolveMobileStageOrientationSessionKey({
      hostId: "host-a",
      connected: true,
    });
    assert.equal(hostAMonitor1Key, "host-a");
    assert.equal(hostAMonitor2Key, "host-a");

    // User manually rotated to landscape while on Host A Monitor 1
    let manualLockKey: string | null = hostAMonitor1Key;

    // Switching to Monitor 2 on Host A must NOT reset manual orientation lock
    assert.equal(
      shouldResetMobileStageOrientationLock({
        previousSessionKey: hostAMonitor1Key,
        nextSessionKey: hostAMonitor2Key,
      }),
      false
    );
    assert.equal(
      isManualMobileStageOrientationLocked({
        manualLockSessionKey: manualLockKey,
        currentSessionKey: hostAMonitor2Key,
      }),
      true
    );

    // Switching to a different host resets the manual orientation lock
    const hostBKey = resolveMobileStageOrientationSessionKey({
      hostId: "host-b",
      connected: true,
    });
    assert.equal(
      shouldResetMobileStageOrientationLock({
        previousSessionKey: hostAMonitor2Key,
        nextSessionKey: hostBKey,
      }),
      true
    );
    assert.equal(
      isManualMobileStageOrientationLocked({
        manualLockSessionKey: manualLockKey,
        currentSessionKey: hostBKey,
      }),
      false
    );

    // Disconnecting produces an empty key that resets and never falsely matches null/empty
    const disconnectedKey = resolveMobileStageOrientationSessionKey({
      hostId: "host-a",
      connected: false,
    });
    assert.equal(disconnectedKey, "");
    assert.equal(
      shouldResetMobileStageOrientationLock({
        previousSessionKey: hostAMonitor2Key,
        nextSessionKey: disconnectedKey,
      }),
      true
    );
    manualLockKey = "";
    assert.equal(
      isManualMobileStageOrientationLocked({
        manualLockSessionKey: manualLockKey,
        currentSessionKey: disconnectedKey,
      }),
      false
    );
  });
});
