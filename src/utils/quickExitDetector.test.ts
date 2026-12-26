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
const NODE_MODULE_SPEC: string = "node:module";

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

// Allow Node's native --experimental-strip-types runner to resolve Vite-style extensionless
// relative `.ts` imports inside untouched production modules (`quickExitDetector.ts`).
const nodeModule = (await import(NODE_MODULE_SPEC)) as {
  registerHooks?: (hooks: {
    resolve: (
      specifier: string,
      context: Record<string, unknown>,
      nextResolve: (spec: string, ctx: Record<string, unknown>) => unknown
    ) => unknown;
  }) => void;
};
nodeModule.registerHooks?.({
  resolve(specifier, context, nextResolve) {
    try {
      return nextResolve(specifier, context);
    } catch (err) {
      if (
        (specifier.startsWith("./") || specifier.startsWith("../")) &&
        !specifier.endsWith(".ts") &&
        !specifier.endsWith(".js")
      ) {
        return nextResolve(`${specifier}.ts`, context);
      }
      throw err;
    }
  },
});

import {
  isBossKeyRecordingActive,
  setBossKeyRecordingActive,
} from "./bossKeyRecordingState.ts";
import { DEFAULT_STAGE_SHORTCUT_PREFS } from "./stageViewportPreferences.ts";
import type { QuickExitController as QuickExitControllerType } from "./quickExitDetector.ts";

const QUICK_EXIT_MOD_SPEC: string = "./quickExitDetector.ts";
const { QuickExitController } = (await import(QUICK_EXIT_MOD_SPEC)) as {
  QuickExitController: new () => QuickExitControllerType;
};

function makeKeyEvent(
  code: string,
  mods: {
    repeat?: boolean;
    ctrlKey?: boolean;
    shiftKey?: boolean;
    altKey?: boolean;
    metaKey?: boolean;
  } = {}
) {
  return {
    code,
    repeat: mods.repeat ?? false,
    ctrlKey: mods.ctrlKey ?? (code === "ControlLeft" || code === "ControlRight"),
    shiftKey: mods.shiftKey ?? false,
    altKey: mods.altKey ?? false,
    metaKey: mods.metaKey ?? false,
  };
}

void describe("QuickExitController & bossKeyRecordingState stage shortcut invariants", () => {
  void it("tracks bossKeyRecordingState cleanly without leaking active state", () => {
    assert.equal(isBossKeyRecordingActive(), false);
    setBossKeyRecordingActive(true);
    assert.equal(isBossKeyRecordingActive(), true);
    setBossKeyRecordingActive(false);
    assert.equal(isBossKeyRecordingActive(), false);
  });

  void it("unlocks relative mouse on clean double-tap Ctrl and swallows the 2nd keydown/keyup", () => {
    const ctl = new QuickExitController();
    const prefs = {
      ...DEFAULT_STAGE_SHORTCUT_PREFS,
      doubleTapCtrlUnlock: true,
      doubleTapIntervalMs: 350,
    };

    // Tap #1 at t=1000..1060
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
        relativeMouseLocked: true,
        prefs,
        nowMs: 1000,
      }),
      { kind: "none" }
    );
    assert.equal(ctl.handleKeyUp("ControlLeft", 1060), false);

    // Tap #2 at t=1220 (within 350ms) -> triggers unlock_ctrl and swallows keyup
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlRight"), {
        relativeMouseLocked: true,
        prefs,
        nowMs: 1220,
      }),
      { kind: "unlock_ctrl", swallowEvent: true }
    );
    assert.equal(ctl.handleKeyUp("ControlRight", 1260), true);
    assert.equal(ctl.handleKeyUp("ControlRight", 1270), false);

    // Must not trigger when relativeMouseLocked is false
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
        relativeMouseLocked: false,
        prefs,
        nowMs: 2000,
      }),
      { kind: "none" }
    );
    ctl.handleKeyUp("ControlLeft", 2040);
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
        relativeMouseLocked: false,
        prefs,
        nowMs: 2150,
      }),
      { kind: "none" }
    );
  });

  void it("never false-triggers on Ctrl+C, Ctrl+Shift, Ctrl+Click, or long-held Ctrl (>500ms)", () => {
    const ctl = new QuickExitController();
    const prefs = {
      ...DEFAULT_STAGE_SHORTCUT_PREFS,
      doubleTapCtrlUnlock: true,
      doubleTapIntervalMs: 350,
    };

    // Case 1: Ctrl+C chord dirties Tap #1
    ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
      relativeMouseLocked: true,
      prefs,
      nowMs: 1000,
    });
    ctl.handleKeyDown(makeKeyEvent("KeyC", { ctrlKey: true }), {
      relativeMouseLocked: true,
      prefs,
      nowMs: 1030,
    });
    ctl.handleKeyUp("KeyC", 1050);
    ctl.handleKeyUp("ControlLeft", 1070);
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
        relativeMouseLocked: true,
        prefs,
        nowMs: 1180,
      }),
      { kind: "none" }
    );
    ctl.reset();

    // Case 2: Pointer click during Ctrl hold (`Ctrl+Click`) dirties Tap #1
    ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
      relativeMouseLocked: true,
      prefs,
      nowMs: 2000,
    });
    ctl.notifyPointerInteraction();
    ctl.handleKeyUp("ControlLeft", 2050);
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
        relativeMouseLocked: true,
        prefs,
        nowMs: 2150,
      }),
      { kind: "none" }
    );
    ctl.reset();

    // Case 3: Modifier chord (`Ctrl+Shift`) rejected
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft", { shiftKey: true }), {
        relativeMouseLocked: true,
        prefs,
        nowMs: 3000,
      }),
      { kind: "none" }
    );
    ctl.handleKeyUp("ControlLeft", 3040);
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
        relativeMouseLocked: true,
        prefs,
        nowMs: 3120,
      }),
      { kind: "none" }
    );
    ctl.reset();

    // Case 4: Holding Ctrl > 500ms does not record a clean tap
    ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
      relativeMouseLocked: true,
      prefs,
      nowMs: 4000,
    });
    ctl.handleKeyUp("ControlLeft", 4600);
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("ControlLeft"), {
        relativeMouseLocked: true,
        prefs,
        nowMs: 4700,
      }),
      { kind: "none" }
    );
  });

  void it("executes 2-stage Escape unlock -> 3s exit arming -> Stage-2 exit and expires cleanly", () => {
    const ctl = new QuickExitController();
    const prefs = {
      ...DEFAULT_STAGE_SHORTCUT_PREFS,
      doubleTapEscExit: true,
      doubleTapIntervalMs: 350,
    };

    // Normal vim Esc when unlocked & unarmed does NOT arm or exit
    ctl.handleKeyDown(makeKeyEvent("Escape"), { relativeMouseLocked: false, prefs, nowMs: 500 });
    ctl.handleKeyUp("Escape", 540);
    assert.deepEqual(
      ctl.handleKeyDown(makeKeyEvent("Escape"), { relativeMouseLocked: false, prefs, nowMs: 650 }),
      { kind: "none" }
    );
    ctl.handleKeyUp("Escape", 690);

    // Stage 1: While relativeMouseLocked, double-tap Esc unlocks & arms exit for 3000ms
    ctl.handleKeyDown(makeKeyEvent("Escape"), { relativeMouseLocked: true, prefs, nowMs: 1000 });
    ctl.handleKeyUp("Escape", 1040);
    const stage1 = ctl.handleKeyDown(makeKeyEvent("Escape"), {
      relativeMouseLocked: true,
      prefs,
      nowMs: 1180,
    });
    assert.deepEqual(stage1, {
      kind: "esc_stage1_unlock_and_arm",
      swallowEvent: true,
      armedUntilMs: 4180,
    });
    assert.equal(ctl.handleKeyUp("Escape", 1220), true);
    assert.equal(ctl.isEscExitArmed(2000), true);
    assert.equal(ctl.isEscExitArmed(4200), false);

    // Stage 2: While unlocked & within 3000ms armed window, another double-tap Esc exits stage
    ctl.handleKeyDown(makeKeyEvent("Escape"), { relativeMouseLocked: false, prefs, nowMs: 2000 });
    ctl.handleKeyUp("Escape", 2040);
    const stage2 = ctl.handleKeyDown(makeKeyEvent("Escape"), {
      relativeMouseLocked: false,
      prefs,
      nowMs: 2180,
    });
    assert.deepEqual(stage2, { kind: "esc_stage2_exit_stage", swallowEvent: true });
    assert.equal(ctl.handleKeyUp("Escape", 2220), true);
    assert.equal(ctl.isEscExitArmed(2250), false);

    // Browser pointerlockchange consuming physical Tap #1 (`markSyntheticBrowserEscUnlock`) still enters Stage 1 on Tap #2
    ctl.markSyntheticBrowserEscUnlock(5000);
    const synthStage1 = ctl.handleKeyDown(makeKeyEvent("Escape"), {
      relativeMouseLocked: false,
      prefs,
      nowMs: 5180,
    });
    assert.deepEqual(synthStage1, {
      kind: "esc_stage1_unlock_and_arm",
      swallowEvent: true,
      armedUntilMs: 8180,
    });
  });
});
