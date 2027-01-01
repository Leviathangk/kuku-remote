import { parseComboLabels, parseStickFourKeys, resolveTouchKeySpec } from "./touchKeymapCatalog.ts";
import { createDefaultControl } from "./touchKeymapSchema.ts";
import {
  TouchKeymapInputArbitrator,
  TouchKeymapMacroRunner,
  clampControlCenter,
  computeBitmaskDiff,
  computeControlRadiusPx,
  detectControlCollisions,
  hitTestTouchControls,
  projectStageBoxToOverlayLocal,
  resolveNonOverlappingPosition,
  solveEightWayStickMask,
  solveRadialSectorIndex,
  type MacroScheduler,
  type TouchKeymapBounds,
  type TouchKeymapInputSink,
} from "./touchKeymapRuntime.ts";

const NODE_TEST_SPEC: string = "node:test";
const NODE_ASSERT_SPEC: string = "node:assert/strict";

const { describe, it } = (await import(NODE_TEST_SPEC)) as {
  describe: (name: string, fn: () => void | Promise<void>) => void;
  it: (name: string, fn: () => void | Promise<void>) => void;
};
const assert = ((await import(NODE_ASSERT_SPEC)) as {
  default: {
    equal: (a: unknown, b: unknown, msg?: string) => void;
    deepEqual: (a: unknown, b: unknown, msg?: string) => void;
    ok: (v: unknown, msg?: string) => void;
  };
}).default;

const BOUNDS: TouchKeymapBounds = {
  width: 800,
  height: 400,
  safeLeft: 10,
  safeTop: 10,
  safeRight: 10,
  safeBottom: 10,
};

function createMockSink() {
  const events: string[] = [];
  const sink: TouchKeymapInputSink = {
    sendHidKey(usage, pressed, modifiers) {
      events.push(`hid:${usage}:${pressed ? 1 : 0}:m${modifiers}`);
    },
    sendMouseRelative(buttonsMask, dx, dy) {
      events.push(`mouse:${buttonsMask}:${dx},${dy}`);
    },
    sendWheel(dx, dy) {
      events.push(`wheel:${dx},${dy}`);
    },
    sendGamepad(buttons, lx, ly, rx, ry, lt, rt) {
      events.push(`pad:${buttons}:${lx},${ly},${rx},${ry}:${lt},${rt}`);
    },
    releaseAllRemote() {
      events.push("release_all_remote");
    },
  };
  return { sink, events };
}

function createFakeScheduler() {
  let nextId = 1;
  let now = 0;
  const timers = new Map<number, { at: number; fn: () => void }>();
  const scheduler: MacroScheduler = {
    setTimeout(fn, ms) {
      const id = nextId++;
      timers.set(id, { at: now + Math.max(0, ms), fn });
      return id;
    },
    clearTimeout(handle) {
      timers.delete(handle);
    },
  };
  return {
    scheduler,
    pendingCount: () => timers.size,
    advance(ms: number) {
      const target = now + ms;
      while (true) {
        let earliestId: number | null = null;
        let earliestAt = Infinity;
        for (const [id, entry] of timers.entries()) {
          if (entry.at <= target && entry.at < earliestAt) {
            earliestAt = entry.at;
            earliestId = id;
          }
        }
        if (earliestId === null) break;
        const item = timers.get(earliestId)!;
        timers.delete(earliestId);
        now = item.at;
        item.fn();
      }
      now = target;
    },
  };
}

describe("touchKeymapRuntime", () => {
  it("scales radius linearly across rate 1..20 and clamps centers inside safe area", () => {
    const rMin = computeControlRadiusPx("single_key", 1);
    const rMax = computeControlRadiusPx("single_key", 20);
    assert.equal(rMin, 18);
    assert.equal(rMax, 54);
    assert.ok(computeControlRadiusPx("dpad_stick", 10) > rMax);

    const clamped = clampControlCenter(0, 999, 25, BOUNDS);
    assert.equal(clamped.x, 35);
    assert.equal(clamped.y, 365);
  });

  it("supports top-most circular hit testing and half-screen capture fallback", () => {
    const leftHalf = createDefaultControl("single_key", 15, 20);
    leftHalf.id = "half";
    leftHalf.extra.captureHalf = "left";

    const btn = createDefaultControl("single_key", 50, 50);
    btn.id = "center";

    assert.equal(hitTestTouchControls(400, 200, [leftHalf, btn], BOUNDS)?.id, "center");
    assert.equal(hitTestTouchControls(200, 350, [leftHalf, btn], BOUNDS)?.id, "half");
    assert.equal(hitTestTouchControls(700, 350, [leftHalf, btn], BOUNDS), null);
  });

  it("detects overlapping controls and separates them without overlap", () => {
    const a = createDefaultControl("single_key", 50, 50);
    a.id = "a";
    const b = createDefaultControl("single_key", 51, 50);
    b.id = "b";

    const cols = detectControlCollisions([a, b], BOUNDS);
    assert.ok(cols.has("a"));
    assert.ok(cols.has("b"));

    const rB = computeControlRadiusPx(b.kind, b.rate);
    const moved = resolveNonOverlappingPosition(408, 200, rB, [a], BOUNDS);
    const dist = Math.hypot(moved.x - 400, moved.y - 200);
    assert.ok(dist >= rB + computeControlRadiusPx(a.kind, a.rate));
  });

  it("solves 8-way joystick sectors, deadzone, and minimal bitmask diff transitions", () => {
    const dead = solveEightWayStickMask(4, 3, 60, 16);
    assert.equal(dead.mask, 0);

    const up = solveEightWayStickMask(0, -50, 60, 16);
    assert.equal(up.mask, 0b0001);
    assert.deepEqual(up.sectors, ["UP"]);

    const upRight = solveEightWayStickMask(40, -40, 60, 16);
    assert.equal(upRight.mask, 0b1001);
    assert.deepEqual(upRight.sectors, ["UP", "RIGHT"]);

    // Transitioning UP -> UP+RIGHT must ONLY press RIGHT without releasing UP
    const diff = computeBitmaskDiff(up.mask, upRight.mask, 4);
    assert.deepEqual(diff, [{ bit: 3, pressed: true }]);

    assert.equal(solveRadialSectorIndex(0, 0, 10, 4), -1);
    assert.equal(solveRadialSectorIndex(0, -30, 10, 4), 0);
    assert.equal(solveRadialSectorIndex(30, 0, 10, 4), 1);
    assert.equal(solveRadialSectorIndex(0, 30, 10, 4), 2);
    assert.equal(solveRadialSectorIndex(-30, 0, 10, 4), 3);
  });

  it("arbitrates overlapping inputs idempotently with reference counts and releaseAll()", () => {
    const { sink, events } = createMockSink();
    const arb = new TouchKeymapInputArbitrator(sink);
    const shift = resolveTouchKeySpec("SHIFT_LEFT")!;
    const lmb = resolveTouchKeySpec("MOUSE_LEFT")!;
    const lt = resolveTouchKeySpec("GAMEPAD_LT")!;

    assert.equal(arb.pressSpec(shift, "btn1"), true);
    assert.equal(arb.pressSpec(shift, "btn1"), false); // duplicate same source ignored
    assert.equal(arb.pressSpec(shift, "btn2"), false); // ref count 1 -> 2, no duplicate wire down
    assert.equal(arb.releaseSpec(shift, "btn1"), false); // still held by btn2
    assert.equal(arb.releaseSpec(shift, "btn2"), true); // ref count 1 -> 0, emits release
    assert.equal(arb.releaseSpec(shift, "btn2"), false); // already released

    arb.pressSpec(lmb, "fire");
    arb.pressSpec(lt, "aim");
    arb.emitRelativeMouseDrag(12, -5);
    arb.releaseAll(true);

    assert.deepEqual(events, [
      `hid:${shift.hidUsage}:1:m2`,
      `hid:${shift.hidUsage}:0:m0`,
      "mouse:1:0,0",
      `pad:${lt.gamepadBit}:0,0,0,0:65535,0`,
      "mouse:1:12,-5",
      "mouse:0:0,0",
      "pad:0:0,0,0,0:0,0",
      "release_all_remote",
    ]);
  });

  it("runs macros deterministically and cancels held keys cleanly on re-trigger", () => {
    const { sink, events } = createMockSink();
    const arb = new TouchKeymapInputArbitrator(sink);
    const fake = createFakeScheduler();
    const progressLog: Array<number | null> = [];
    const runner = new TouchKeymapMacroRunner(arb, {
      scheduler: fake.scheduler,
      onProgress: (_id, p) => progressLog.push(p),
    });

    const r = resolveTouchKeySpec("R")!;
    const e = resolveTouchKeySpec("E")!;

    // Triggering a press+delay+release macro and interrupting mid-way releases R safely
    const started = runner.trigger("m1", [
      { id: "1", action: "press", label: "R", delayMs: 100 },
      { id: "2", action: "tap", label: "E", delayMs: 50 },
    ]);
    assert.equal(started, true);
    assert.equal(events[0], `hid:${r.hidUsage}:1:m0`);

    // Interrupt before step 2 -> should release R and never press E
    const restarted = runner.trigger("m1", []);
    assert.equal(restarted, false);
    assert.equal(runner.isRunning("m1"), false);
    assert.equal(events[1], `hid:${r.hidUsage}:0:m0`);
    assert.equal(fake.pendingCount(), 0);
    assert.equal(progressLog[progressLog.length - 1], null);

    // Full completion test
    events.length = 0;
    runner.trigger("m2", [
      { id: "1", action: "tap", label: "E", delayMs: 40 },
      { id: "2", action: "delay", label: "", delayMs: 20 },
      { id: "3", action: "tap", label: "R", delayMs: 0 },
    ]);
    fake.advance(200);
    assert.equal(runner.isRunning("m2"), false);
    assert.deepEqual(events, [
      `hid:${e.hidUsage}:1:m0`,
      `hid:${e.hidUsage}:0:m0`,
      `hid:${r.hidUsage}:1:m0`,
      `hid:${r.hidUsage}:0:m0`,
    ]);
  });

  it("presses modifiers first and releases non-modifiers first for combo chords", () => {
    const { sink, events } = createMockSink();
    const arb = new TouchKeymapInputArbitrator(sink);
    const c = resolveTouchKeySpec("C")!;
    const ctrl = resolveTouchKeySpec("CTRL_LEFT")!;
    const shift = resolveTouchKeySpec("SHIFT_LEFT")!;

    // Intentionally pass primary key before modifiers.
    const pressed = arb.pressSpecsOrdered([c, shift, ctrl], "combo:copy");
    assert.equal(pressed, 3);
    arb.releaseSource("combo:copy");

    assert.deepEqual(events, [
      `hid:${shift.hidUsage}:1:m2`,
      `hid:${ctrl.hidUsage}:1:m3`,
      `hid:${c.hidUsage}:1:m3`,
      `hid:${c.hidUsage}:0:m3`,
      `hid:${shift.hidUsage}:0:m1`,
      `hid:${ctrl.hidUsage}:0:m0`,
    ]);
  });

  it("handles relative mouse button bitmasks (LMB/RMB/MMB), Alt+F4 order, joystick masks, and scroll", () => {
    const { sink, events } = createMockSink();
    const arb = new TouchKeymapInputArbitrator(sink);

    // Relative mouse bitmask transitions: LMB(0x01) + RMB(0x02) + MMB(0x04)
    const lmb = resolveTouchKeySpec("MOUSE_LEFT")!;
    const rmb = resolveTouchKeySpec("MOUSE_RIGHT")!;
    const mmb = resolveTouchKeySpec("MOUSE_MIDDLE")!;
    arb.pressSpec(lmb, "m:l");
    arb.pressSpec(rmb, "m:r");
    arb.pressSpec(mmb, "m:m");
    arb.releaseSpec(rmb, "m:r");
    arb.releaseSpec(lmb, "m:l");
    arb.releaseSpec(mmb, "m:m");
    assert.deepEqual(events, [
      "mouse:1:0,0",
      "mouse:3:0,0",
      "mouse:7:0,0",
      "mouse:5:0,0",
      "mouse:4:0,0",
      "mouse:0:0,0",
    ]);

    // Combo chords: Ctrl+C and Alt+F4 press modifiers first and release modifiers last
    events.length = 0;
    const ctrlC = parseComboLabels("Ctrl+C", 4);
    const ctrl = resolveTouchKeySpec("CTRL_LEFT")!;
    const c = resolveTouchKeySpec("C")!;
    arb.pressSpecsOrdered(ctrlC, "combo:ctrlc");
    arb.releaseSource("combo:ctrlc");
    assert.deepEqual(events, [
      `hid:${ctrl.hidUsage}:1:m1`,
      `hid:${c.hidUsage}:1:m1`,
      `hid:${c.hidUsage}:0:m1`,
      `hid:${ctrl.hidUsage}:0:m0`,
    ]);

    events.length = 0;
    const altF4 = parseComboLabels("F4+Alt", 4);
    const alt = resolveTouchKeySpec("ALT_LEFT")!;
    const f4 = resolveTouchKeySpec("F4")!;
    arb.pressSpecsOrdered(altF4, "combo:altf4");
    arb.releaseSource("combo:altf4");
    assert.deepEqual(events, [
      `hid:${alt.hidUsage}:1:m4`,
      `hid:${f4.hidUsage}:1:m4`,
      `hid:${f4.hidUsage}:0:m4`,
      `hid:${alt.hidUsage}:0:m0`,
    ]);

    // 8-way joystick bitmask diffing + clean release to 0
    events.length = 0;
    const wasd = parseStickFourKeys("W+A+S+D");
    arb.applyComboMask(wasd, 0b0000, 0b0001, "stick:move"); // W down
    arb.applyComboMask(wasd, 0b0001, 0b1001, "stick:move"); // D down (W stays held)
    arb.applyComboMask(wasd, 0b1001, 0b1000, "stick:move"); // W up (D stays held)
    arb.applyComboMask(wasd, 0b1000, 0b0000, "stick:move"); // D up (all released)
    assert.deepEqual(events, [
      `hid:${wasd[0].hidUsage}:1:m0`,
      `hid:${wasd[3].hidUsage}:1:m0`,
      `hid:${wasd[0].hidUsage}:0:m0`,
      `hid:${wasd[3].hidUsage}:0:m0`,
    ]);

    // Bidirectional and one-way scroll emission
    events.length = 0;
    arb.emitScroll(0, -14);
    arb.emitScroll(-6.5, 12.25);
    assert.deepEqual(events, ["wheel:0,-14", "wheel:-6.5,12.25"]);
  });

  it("projects stageBox rect into overlay-local coordinates across 0/90/-90/180 rotations (PR #140)", () => {
    const mk = (left: number, top: number, width: number, height: number) => ({
      left,
      top,
      right: left + width,
      bottom: top + height,
      width,
      height,
    });

    // 0 deg: letterboxed video inside 800x400 root
    const r0 = mk(10, 20, 800, 400);
    const s0 = mk(90, 20, 640, 400);
    assert.deepEqual(projectStageBoxToOverlayLocal(r0, s0, 0), {
      left: 80,
      top: 0,
      width: 640,
      height: 400,
    });

    // +90 deg CW: 800x400 local overlay rotated 90deg appears 400x800 on screen
    const r90 = mk(0, 0, 400, 800);
    const s90 = mk(0, 80, 400, 640);
    assert.deepEqual(projectStageBoxToOverlayLocal(r90, s90, 90), {
      left: 80,
      top: 0,
      width: 640,
      height: 400,
    });

    // -90 deg CCW: 800x400 local overlay rotated -90deg appears 400x800 on screen
    const rNeg90 = mk(0, 0, 400, 800);
    const sNeg90 = mk(20, 80, 360, 640);
    assert.deepEqual(projectStageBoxToOverlayLocal(rNeg90, sNeg90, -90), {
      left: 80,
      top: 20,
      width: 640,
      height: 360,
    });

    // 180 deg: inverted margins
    const r180 = mk(0, 0, 800, 400);
    const s180 = mk(100, 30, 600, 340);
    assert.deepEqual(projectStageBoxToOverlayLocal(r180, s180, 180), {
      left: 100,
      top: 30,
      width: 600,
      height: 340,
    });
  });
});
