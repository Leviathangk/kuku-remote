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

export {};

const { describe, it }: NodeTestApi = (await import(NODE_TEST_SPEC)) as NodeTestApi;
const assert: NodeAssertStrict = (
  (await import(NODE_ASSERT_SPEC)) as { default: NodeAssertStrict }
).default;

// Minimal browser globals for MobileMouseGestures timer & DPR calls in Node tests.
type TimerEntry = { fn: () => void; at: number };
let nextTimerId = 1;
let nowMock = 0;
const timers = new Map<number, TimerEntry>();
const g = globalThis as unknown as {
  window?: {
    devicePixelRatio: number;
    setTimeout: (fn: () => void, ms?: number) => number;
    clearTimeout: (id?: number) => void;
  };
};
g.window = {
  devicePixelRatio: 1,
  setTimeout(fn: () => void, ms = 0) {
    const id = nextTimerId++;
    timers.set(id, { fn, at: nowMock + ms });
    return id;
  },
  clearTimeout(id?: number) {
    if (id !== undefined) timers.delete(id);
  },
};

function advanceTimersTo(targetMs: number) {
  nowMock = targetMs;
  for (const [id, entry] of Array.from(timers.entries())) {
    if (entry.at <= targetMs) {
      timers.delete(id);
      entry.fn();
    }
  }
}

const {
  MobileMouseGestures,
  encodeWheelGesturePhaseFlags,
  resolveFloatingWheelStripTapDy,
  shouldSendRemoteWheelPacket,
} = await import("./mobileMouseGestures.ts");
const { normalizeMobileLongPressAction, loadStageShortcutPreferences } = await import(
  "./stageViewportPreferences.ts"
);
const { computePointerAccelerationGain, computeTrackpadDelta } = await import(
  "./kukuDesktopInput.ts"
);

function makeHarness(
  mode: "touch" | "trackpad",
  longPressAction?: "right_click" | "drag"
) {
  let cursor = { x: 0.5, y: 0.5 };
  const events: Array<{ x: number; y: number; buttons: number; dragging: boolean }> = [];
  const offsetCalls: Array<{ dx: number; dy: number; dt?: number; velocityPxPerMs?: number }> = [];
  const wheels: Array<{ dx: number; dy: number; phase?: string }> = [];
  const feedbacks: Array<string | null> = [];
  const surface: {
    mode: "touch" | "trackpad";
    longPressAction?: "right_click" | "drag";
    enableLeftClick?: boolean;
    enableRightClick?: boolean;
    enableWheel?: boolean;
    rightLongPressMs?: number;
    disableBuiltinLongPress?: boolean;
    readOnly: boolean;
    mainButton: number;
    shortSide: number;
    held: () => number;
    cursor: () => { x: number; y: number };
    project: (p: { x: number; y: number }) => { x: number; y: number };
    offset: (dx: number, dy: number, dt?: number, velocityPxPerMs?: number) => { x: number; y: number };
    pointer: (p: { x: number; y: number }, buttons: number, dragging: boolean) => void;
    wheel: (dx: number, dy: number, phase?: string) => void;
    canPan: boolean;
    pan: () => void;
    pinch: () => void;
    reveal: () => void;
    commit: () => void;
    feedback: (s: "drag" | "scroll" | "right" | null) => void;
    beforeRightClick: () => void;
  } = {
    mode,
    longPressAction,
    readOnly: false,
    mainButton: 1,
    shortSide: 390,
    held: () => 0,
    cursor: () => cursor,
    project: (p: { x: number; y: number }) => ({ x: p.x / 1000, y: p.y / 1000 }),
    offset: (dx: number, dy: number, dt?: number, velocityPxPerMs?: number) => {
      offsetCalls.push({ dx, dy, dt, velocityPxPerMs });
      cursor = { x: cursor.x + dx / 1000, y: cursor.y + dy / 1000 };
      return cursor;
    },
    pointer: (p: { x: number; y: number }, buttons: number, dragging: boolean) => {
      cursor = p;
      events.push({ x: p.x, y: p.y, buttons, dragging });
    },
    wheel: (dx: number, dy: number, phase?: string) => {
      wheels.push({ dx, dy, phase });
    },
    canPan: false,
    pan: () => {},
    pinch: () => {},
    reveal: () => {},
    commit: () => {},
    feedback: (s: "drag" | "scroll" | "right" | null) => {
      feedbacks.push(s);
    },
    beforeRightClick: () => {},
  };
  return { surface, events, offsetCalls, wheels, feedbacks };
}

describe("mobileMouseGestures long-press configurability & handoff", () => {
  it("defaults mobileLongPressAction preference to right_click and normalizes values", () => {
    assert.equal(loadStageShortcutPreferences().mobileLongPressAction, "right_click");
    assert.equal(normalizeMobileLongPressAction(undefined), "right_click");
    assert.equal(normalizeMobileLongPressAction("bogus"), "right_click");
    assert.equal(normalizeMobileLongPressAction("drag"), "drag");
  });

  it("triggers right-click on long press by default without emitting a left click on lift", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, events, feedbacks } = makeHarness("touch", "right_click");

    gestures.handle("down", { id: 1, x: 200, y: 300, time: 0 }, surface);
    advanceTimersTo(400);
    assert.ok(events.some((e) => e.buttons === 2));
    assert.ok(feedbacks.includes("right"));

    const countAtHold = events.length;
    gestures.handle("up", { id: 1, x: 200, y: 300, time: 420 }, surface);
    assert.equal(
      events.slice(countAtHold).some((e) => e.buttons === 1),
      false,
      "lifting after long-press right-click must not emit a left click"
    );
  });

  it("supports double-tap-and-drag when longPressAction is right_click", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, events } = makeHarness("trackpad", "right_click");

    // Quick first tap
    gestures.handle("down", { id: 1, x: 300, y: 300, time: 0 }, surface);
    gestures.handle("up", { id: 1, x: 300, y: 300, time: 50 }, surface);
    advanceTimersTo(130);

    // Quick second tap followed by drag movement
    gestures.handle("down", { id: 2, x: 302, y: 302, time: 140 }, surface);
    gestures.handle("move", { id: 2, x: 340, y: 310, time: 180 }, surface);
    assert.ok(events.some((e) => e.buttons === 1 && e.dragging));

    gestures.handle("up", { id: 2, x: 360, y: 310, time: 230 }, surface);
    assert.equal(events[events.length - 1]?.buttons, 0);
  });

  it("keeps double-tap-and-drag anchored on narrow resize borders without pre-drag drift", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, events } = makeHarness("trackpad", "right_click");

    gestures.handle("down", { id: 1, x: 300, y: 300, time: 0 }, surface);
    gestures.handle("up", { id: 1, x: 300, y: 300, time: 40 }, surface);
    advanceTimersTo(130);
    const afterTapCount = events.length;
    const tapPoint = events[0] ? { x: events[0].x, y: events[0].y } : undefined;
    assert.ok(tapPoint);

    // Small initial movement on Tap #2 (inside slop): must NOT emit buttons=0 hover drift
    gestures.handle("down", { id: 2, x: 300, y: 300, time: 140 }, surface);
    gestures.handle("move", { id: 2, x: 306, y: 300, time: 155 }, surface);
    const midEvents = events.slice(afterTapCount);
    assert.equal(
      midEvents.some((e) => e.buttons === 0),
      false,
      "double-tap-and-drag must not drift cursor with buttons=0 before drag starts"
    );

    // Crossing halfSlop starts drag anchored at the exact Tap #1 point
    gestures.handle("move", { id: 2, x: 312, y: 300, time: 170 }, surface);
    const dragStart = events.slice(afterTapCount).find((e) => e.buttons === 1 && e.dragging);
    assert.ok(dragStart, "drag must begin after moving past halfSlop");
    assert.deepEqual({ x: dragStart.x, y: dragStart.y }, tapPoint);

    gestures.handle("up", { id: 2, x: 340, y: 300, time: 220 }, surface);
    assert.equal(events[events.length - 1]?.buttons, 0);
  });

  it("triggers hold-to-drag on long press when longPressAction is set to drag", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, events, feedbacks } = makeHarness("touch", "drag");

    gestures.handle("down", { id: 1, x: 400, y: 400, time: 0 }, surface);
    advanceTimersTo(310);
    assert.ok(events.some((e) => e.buttons === 1 && e.dragging));
    assert.ok(feedbacks.includes("drag"));

    gestures.handle("move", { id: 1, x: 520, y: 420, time: 350 }, surface);
    assert.equal(events[events.length - 1]?.buttons, 1);

    gestures.handle("up", { id: 1, x: 520, y: 420, time: 400 }, surface);
    assert.equal(events[events.length - 1]?.buttons, 0);
  });

  it("keeps two-finger scrolling active across single-finger lift and landing", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, wheels } = makeHarness("touch", "right_click");

    gestures.handle("down", { id: 1, x: 200, y: 500, time: 0 }, surface);
    gestures.handle("down", { id: 2, x: 240, y: 500, time: 10 }, surface);
    gestures.handle("move", { id: 1, x: 200, y: 440, time: 80 }, surface);
    gestures.handle("move", { id: 2, x: 240, y: 440, time: 80 }, surface);
    assert.ok(wheels.length > 0);

    // Lift finger 2 while keeping finger 1 parked, land finger 3, keep sliding
    gestures.handle("up", { id: 2, x: 240, y: 440, time: 120 }, surface);
    const countBeforeHandoff = wheels.length;
    gestures.handle("down", { id: 3, x: 240, y: 520, time: 150 }, surface);
    gestures.handle("move", { id: 3, x: 240, y: 460, time: 190 }, surface);
    assert.ok(wheels.length > countBeforeHandoff);
  });

  it("emits began, changed, and ended wheel phases for two-finger scroll", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, wheels } = makeHarness("touch", "right_click");

    gestures.handle("down", { id: 1, x: 200, y: 500, time: 0 }, surface);
    gestures.handle("down", { id: 2, x: 240, y: 500, time: 10 }, surface);
    assert.equal(gestures.contactCount, 2);
    gestures.handle("move", { id: 1, x: 200, y: 440, time: 80 }, surface);
    gestures.handle("move", { id: 2, x: 240, y: 440, time: 80 }, surface);
    gestures.handle("move", { id: 1, x: 200, y: 390, time: 120 }, surface);
    gestures.handle("move", { id: 2, x: 240, y: 390, time: 120 }, surface);
    gestures.handle("up", { id: 2, x: 240, y: 390, time: 150 }, surface);
    gestures.handle("move", { id: 1, x: 200, y: 340, time: 190 }, surface);
    gestures.handle("up", { id: 1, x: 200, y: 340, time: 220 }, surface);
    gestures.handle("up", { id: 1, x: 200, y: 340, time: 240 }, surface);

    assert.equal(wheels[0]?.phase, "began");
    for (let i = 1; i < wheels.length - 1; i += 1) {
      assert.equal(wheels[i]?.phase, "changed");
    }
    const last = wheels[wheels.length - 1];
    assert.deepEqual(last, { dx: 0, dy: 0, phase: "ended" });
    assert.equal(
      wheels.filter((w) => w.phase === "ended").length,
      1,
      "ended phase must emit exactly once"
    );
  });

  it("emits cancelled wheel phase exactly once on cancel or third-finger abort", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, wheels } = makeHarness("trackpad", "right_click");

    gestures.handle("down", { id: 1, x: 200, y: 500, time: 0 }, surface);
    gestures.handle("down", { id: 2, x: 240, y: 500, time: 10 }, surface);
    gestures.handle("move", { id: 1, x: 200, y: 440, time: 60 }, surface);
    gestures.handle("move", { id: 2, x: 240, y: 440, time: 60 }, surface);
    assert.equal(wheels[0]?.phase, "began");

    // Third finger down cancels active gesture and must emit cancelled exactly once.
    gestures.handle("down", { id: 3, x: 280, y: 500, time: 90 }, surface);
    gestures.cancel();

    assert.deepEqual(wheels[wheels.length - 1], { dx: 0, dy: 0, phase: "cancelled" });
    assert.equal(
      wheels.filter((w) => w.phase === "cancelled").length,
      1,
      "cancelled phase must emit exactly once"
    );
  });

  it("encodes wheel phase flags for trackpad hosts and resolves rotated tap notches", () => {
    assert.equal(encodeWheelGesturePhaseFlags("began", true), 1);
    assert.equal(encodeWheelGesturePhaseFlags("changed", true), 2);
    assert.equal(encodeWheelGesturePhaseFlags("ended", true), 3);
    assert.equal(encodeWheelGesturePhaseFlags("cancelled", true), 4);
    assert.equal(encodeWheelGesturePhaseFlags("began", false), 0);
    assert.equal(encodeWheelGesturePhaseFlags("ended", false), 0);
    assert.equal(encodeWheelGesturePhaseFlags(undefined, true), 0);

    assert.equal(shouldSendRemoteWheelPacket(0, 0, 0), false);
    assert.equal(shouldSendRemoteWheelPacket(0, 0, 3), true);
    assert.equal(shouldSendRemoteWheelPacket(0, -12, 0), true);
    assert.equal(shouldSendRemoteWheelPacket(8, 0, 0), true);

    const rect = { left: 100, top: 200, width: 40, height: 120 };
    // 0 deg: visual upper half has smaller clientY
    assert.equal(resolveFloatingWheelStripTapDy(120, 220, rect, 0), 48);
    assert.equal(resolveFloatingWheelStripTapDy(120, 300, rect, 0), -48);
    // +90 deg: visual upper half has larger clientX (-clientX is smaller)
    assert.equal(resolveFloatingWheelStripTapDy(135, 260, rect, 90), 48);
    assert.equal(resolveFloatingWheelStripTapDy(105, 260, rect, 90), -48);
    // -90 deg: visual upper half has smaller clientX
    assert.equal(resolveFloatingWheelStripTapDy(105, 260, rect, -90), 48);
    assert.equal(resolveFloatingWheelStripTapDy(135, 260, rect, -90), -48);
    // 180 deg: visual upper half has larger clientY (-clientY is smaller)
    assert.equal(resolveFloatingWheelStripTapDy(120, 300, rect, 180), 48);
    assert.equal(resolveFloatingWheelStripTapDy(120, 220, rect, 180), -48);
  });

  it("forwards dt and velocityPxPerMs to surface.offset for single move, coalesced dt=0, and hold-drag pairs", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, offsetCalls } = makeHarness("trackpad", "drag");

    // Regular single-finger move forwards elapsed dt & rolling velocity
    gestures.handle("down", { id: 1, x: 200, y: 200, time: 10 }, surface);
    gestures.handle("move", { id: 1, x: 230, y: 200, time: 26 }, surface);
    const first = offsetCalls[offsetCalls.length - 1];
    assert.equal(first?.dx, 30);
    assert.equal(first?.dy, 0);
    assert.equal(first?.dt, 16);
    assert.equal(first?.velocityPxPerMs, 30 / 16);

    // Coalesced burst event with identical timestamp forwards dt=0 & accumulated rolling velocity
    gestures.handle("move", { id: 1, x: 242, y: 200, time: 26 }, surface);
    const second = offsetCalls[offsetCalls.length - 1];
    assert.equal(second?.dx, 12);
    assert.equal(second?.dy, 0);
    assert.equal(second?.dt, 0);
    assert.equal(second?.velocityPxPerMs, 42 / 16);
    gestures.handle("up", { id: 1, x: 242, y: 200, time: 40 }, surface);

    // Hold-drag with a second finger present forwards real dt instead of hardcoded 0
    gestures.handle("down", { id: 2, x: 300, y: 300, time: 100 }, surface);
    advanceTimersTo(410);
    gestures.handle("down", { id: 3, x: 360, y: 300, time: 420 }, surface);
    gestures.handle("move", { id: 2, x: 340, y: 310, time: 444 }, surface);
    const holdFirst = offsetCalls[offsetCalls.length - 1];
    assert.equal(holdFirst?.dx, 40);
    assert.equal(holdFirst?.dy, 10);
    assert.equal(holdFirst?.dt, 344);
    assert.ok((holdFirst?.velocityPxPerMs ?? 0) > 0);
    gestures.handle("move", { id: 2, x: 360, y: 310, time: 460 }, surface);
    const holdSecond = offsetCalls[offsetCalls.length - 1];
    assert.equal(holdSecond?.dx, 20);
    assert.equal(holdSecond?.dy, 0);
    assert.equal(holdSecond?.dt, 16);
    assert.ok((holdSecond?.velocityPxPerMs ?? 0) > 0);
  });

  it("computes accurate rolling 24ms velocity for coalesced bursts, high-Hz digitizers, and slow drags (#81)", () => {
    // 1. Coalesced 4x6px (time = 100, 116, 116, 116, 116) yields fast-swipe acceleration (> 2.0x), NOT 1.05x
    {
      const gestures = new MobileMouseGestures();
      const { surface, offsetCalls } = makeHarness("trackpad", "right_click");
      gestures.handle("down", { id: 1, x: 200, y: 200, time: 100 }, surface);
      gestures.handle("move", { id: 1, x: 206, y: 200, time: 116 }, surface);
      gestures.handle("move", { id: 1, x: 212, y: 200, time: 116 }, surface);
      gestures.handle("move", { id: 1, x: 218, y: 200, time: 116 }, surface);
      gestures.handle("move", { id: 1, x: 224, y: 200, time: 116 }, surface);
      const last = offsetCalls[offsetCalls.length - 1];
      assert.ok(last && last.velocityPxPerMs !== undefined);
      const gain = computePointerAccelerationGain(last.dx, last.dy, last.dt, last.velocityPxPerMs);
      assert.ok(gain > 2.0, `expected coalesced 4x6px gain > 2.0x, got ${gain}`);
      gestures.handle("up", { id: 1, x: 224, y: 200, time: 132 }, surface);
    }

    // 2. Coalesced 6x1.5px (dt = 16, 0, 0, 0, 0, 0) NEVER falsely decelerates below 1.0x
    {
      const gestures = new MobileMouseGestures();
      const { surface, offsetCalls } = makeHarness("trackpad", "right_click");
      gestures.handle("down", { id: 1, x: 200, y: 200, time: 100 }, surface);
      for (let i = 1; i <= 6; i += 1) {
        gestures.handle("move", { id: 1, x: 200 + i * 1.5, y: 200, time: 116 }, surface);
      }
      assert.ok(offsetCalls.length > 0);
      for (const call of offsetCalls) {
        const gain = computePointerAccelerationGain(call.dx, call.dy, call.dt, call.velocityPxPerMs);
        assert.ok(gain >= 1.0, `expected coalesced 6x1.5px gain >= 1.0x, got ${gain}`);
      }
      gestures.handle("up", { id: 1, x: 209, y: 200, time: 132 }, surface);
    }

    // 3. High-Hz 400Hz (2.5px / 2.5ms = 1.0 px/ms) yields full ~1.8x boost
    {
      const gestures = new MobileMouseGestures();
      const { surface, offsetCalls } = makeHarness("trackpad", "right_click");
      gestures.handle("down", { id: 1, x: 200, y: 200, time: 100 }, surface);
      for (let i = 1; i <= 10; i += 1) {
        gestures.handle("move", { id: 1, x: 200 + i * 2.5, y: 200, time: 100 + i * 2.5 }, surface);
      }
      const last = offsetCalls[offsetCalls.length - 1];
      assert.ok(last && last.velocityPxPerMs !== undefined);
      const gain = computePointerAccelerationGain(last.dx, last.dy, last.dt, last.velocityPxPerMs);
      assert.ok(gain >= 1.75 && gain <= 2.1, `expected high-Hz gain ~1.8x, got ${gain}`);
      gestures.handle("up", { id: 1, x: 225, y: 200, time: 130 }, surface);
    }

    // 4. Slow micro-drag (0.5px / 16ms) still gives fine < 1.0x precision
    {
      const gestures = new MobileMouseGestures();
      const { surface, offsetCalls } = makeHarness("trackpad", "right_click");
      gestures.handle("down", { id: 1, x: 200, y: 200, time: 100 }, surface);
      gestures.handle("move", { id: 1, x: 206, y: 200, time: 116 }, surface);
      gestures.handle("move", { id: 1, x: 206.5, y: 200, time: 132 }, surface);
      gestures.handle("move", { id: 1, x: 207.0, y: 200, time: 148 }, surface);
      const last = offsetCalls[offsetCalls.length - 1];
      assert.ok(last && last.velocityPxPerMs !== undefined);
      const gain = computePointerAccelerationGain(last.dx, last.dy, last.dt, last.velocityPxPerMs);
      assert.ok(gain >= 0.65 && gain < 1.0, `expected slow micro-drag gain < 1.0x, got ${gain}`);
      gestures.handle("up", { id: 1, x: 207.0, y: 200, time: 164 }, surface);
    }

    // 5. Gap > 80ms resets rolling window and acceleration OFF stays 100% linear
    {
      const gestures = new MobileMouseGestures();
      const { surface, offsetCalls } = makeHarness("trackpad", "right_click");
      gestures.handle("down", { id: 1, x: 200, y: 200, time: 100 }, surface);
      gestures.handle("move", { id: 1, x: 250, y: 200, time: 116 }, surface);
      gestures.handle("move", { id: 1, x: 251, y: 200, time: 220 }, surface);
      const afterGap = offsetCalls[offsetCalls.length - 1];
      assert.equal(afterGap?.velocityPxPerMs, 1 / 16);

      const linear = computeTrackpadDelta(6, 0, 1000, 500, 1, 1, {
        enabled: false,
        dtMs: 0,
        velocityPxPerMs: 1.5,
      });
      assert.deepEqual(linear, computeTrackpadDelta(6, 0, 1000, 500, 1, 1));
    }
  });

  it("honors ABI v1.4 input.policy (enableLeftClick, enableRightClick, enableWheel, rightLongPressMs, disableBuiltinLongPress)", () => {
    // 1. Disabling left/right clicks suppresses tap clicks while keeping wheel enabled
    const g1 = new MobileMouseGestures();
    const h1 = makeHarness("trackpad", "right_click");
    h1.surface.enableLeftClick = false;
    h1.surface.enableRightClick = false;
    h1.surface.enableWheel = true;
    g1.handle("down", { id: 1, x: 100, y: 100, time: 0 }, h1.surface);
    g1.handle("up", { id: 1, x: 100, y: 100, time: 80 }, h1.surface);
    assert.equal(h1.events.filter((p) => p.buttons !== 0).length, 0);

    // 2. Two-finger scroll still emits wheel events
    g1.handle("down", { id: 1, x: 100, y: 100, time: 200 }, h1.surface);
    g1.handle("down", { id: 2, x: 140, y: 100, time: 210 }, h1.surface);
    g1.handle("move", { id: 1, x: 100, y: 140, time: 250 }, h1.surface);
    g1.handle("move", { id: 2, x: 140, y: 140, time: 250 }, h1.surface);
    assert.ok(h1.wheels.length > 0);
    g1.cancel();

    // 3. disableBuiltinLongPress prevents automatic right-click after 500ms
    const baseTime = nowMock;
    const g2 = new MobileMouseGestures();
    const h2 = makeHarness("trackpad", "right_click");
    h2.surface.disableBuiltinLongPress = true;
    g2.handle("down", { id: 1, x: 100, y: 100, time: baseTime }, h2.surface);
    advanceTimersTo(baseTime + 500);
    assert.equal(h2.events.filter((p) => p.buttons === 2).length, 0);
    g2.cancel();

    // 4. Custom rightLongPressMs=220 triggers at 220ms (before default 380ms)
    const t3 = nowMock;
    const g3 = new MobileMouseGestures();
    const h3 = makeHarness("trackpad", "right_click");
    h3.surface.rightLongPressMs = 220;
    g3.handle("down", { id: 1, x: 100, y: 100, time: t3 }, h3.surface);
    advanceTimersTo(t3 + 180);
    assert.equal(h3.events.filter((p) => p.buttons === 2).length, 0);
    advanceTimersTo(t3 + 230);
    assert.ok(h3.events.some((p) => p.buttons === 2));
    g3.cancel();
  });

  it("flushes in-flight tap pulse before double-tap drag starts within 40ms (#95)", () => {
    nowMock = 0;
    timers.clear();
    const gestures = new MobileMouseGestures();
    const { surface, events } = makeHarness("touch", "right_click");
    // Tap 1: press & lift at t=100..120 (arms 40ms click pulseTimer).
    nowMock = 100;
    gestures.handle("down", { id: 1, x: 200, y: 200, time: 100 }, surface);
    nowMock = 120;
    gestures.handle("up", { id: 1, x: 200, y: 200, time: 120 }, surface);
    assert.equal(events.length, 1);
    assert.equal(events[0].buttons, 1);
    assert.equal(events[0].dragging, false);

    // Tap 2 starts 15ms later (< CLICK_HOLD_MS=40ms) and drags past halfSlop, then continues moving.
    nowMock = 135;
    gestures.handle("down", { id: 2, x: 201, y: 200, time: 135 }, surface);
    nowMock = 145;
    gestures.handle("move", { id: 2, x: 225, y: 200, time: 145 }, surface);
    nowMock = 152;
    gestures.handle("move", { id: 2, x: 245, y: 200, time: 152 }, surface);
    // Expected order: [0] Tap 1 click pulse, [1] flushed Tap 1 release (buttons=0),
    //                 [2] drag press (buttons=1, dragging=true), [3] drag move (buttons=1, dragging=true).
    assert.ok(events.length >= 4, `expected >= 4 pointer events, got ${events.length}`);
    assert.equal(events[1].buttons, 0);
    assert.equal(events[1].dragging, false);
    assert.equal(events[2].buttons, 1);
    assert.equal(events[2].dragging, true);
    assert.equal(events[3].buttons, 1);
    assert.equal(events[3].dragging, true);

    // Firing timers past CLICK_HOLD_MS MUST NOT release the active drag.
    advanceTimersTo(200);
    assert.equal(gestures.buttons, 1);
    assert.equal(events[events.length - 1].buttons, 1);
    assert.equal(events[events.length - 1].dragging, true);

    gestures.handle("up", { id: 2, x: 225, y: 200, time: 210 }, surface);
    assert.equal(gestures.buttons, 0);
  });
});
