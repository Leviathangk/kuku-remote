/**
 * Pure runtime geometry, hit-testing, collision detection, 8-way joystick math,
 * bitmask-diff arbitration, reference-counted input state, and deterministic macro runner
 * for KuKu Remote Touch Virtual Key Mapping.
 */

import { resolveTouchKeySpec, type TouchKeySpec } from "./touchKeymapCatalog.ts";
import type {
  TouchControlKind,
  TouchControlPosition,
  TouchKeymapControl,
  TouchMacroStep,
} from "./touchKeymapSchema.ts";

export interface TouchKeymapBounds {
  width: number;
  height: number;
  safeLeft: number;
  safeTop: number;
  safeRight: number;
  safeBottom: number;
}

const RADIUS_RANGES: Record<TouchControlKind, readonly [number, number]> = {
  dpad_stick: [46, 96],
  radial_menu: [24, 52],
  scroll_bidirectional: [20, 46],
  scroll_oneway: [20, 46],
  single_key: [18, 54],
  combo_key: [18, 54],
  grid_menu: [18, 54],
  macro: [18, 54],
};

function clamp(v: number, min: number, max: number): number {
  if (!Number.isFinite(v)) return min;
  return Math.min(max, Math.max(min, v));
}

/**
 * DPI-independent radius scaling from `rate` `[1, 20]` multiplied by optional global scale `[0.7, 1.5]`.
 */
export function computeControlRadiusPx(
  kind: TouchControlKind,
  rate: number,
  globalScale = 1
): number {
  const [minR, maxR] = RADIUS_RANGES[kind];
  const r = clamp(rate, 1, 20);
  const scale = clamp(globalScale, 0.7, 1.5);
  return Math.round((minR + ((maxR - minR) * (r - 1)) / 19) * scale * 10) / 10;
}

export function controlPercentToPx(
  pos: TouchControlPosition,
  bounds: TouchKeymapBounds
): { x: number; y: number } {
  const w = Math.max(1, bounds.width);
  const h = Math.max(1, bounds.height);
  return {
    x: (clamp(pos.relX, 0, 100) / 100) * w,
    y: (clamp(pos.relY, 0, 100) / 100) * h,
  };
}

export function controlPxToPercent(
  x: number,
  y: number,
  bounds: TouchKeymapBounds
): TouchControlPosition {
  const w = Math.max(1, bounds.width);
  const h = Math.max(1, bounds.height);
  return {
    relX: Math.round(clamp((x / w) * 100, 0, 100) * 100) / 100,
    relY: Math.round(clamp((y / h) * 100, 0, 100) * 100) / 100,
  };
}

export function clampControlCenter(
  x: number,
  y: number,
  radiusPx: number,
  bounds: TouchKeymapBounds
): { x: number; y: number } {
  const minX = Math.max(0, bounds.safeLeft) + radiusPx;
  const maxX = Math.max(minX, bounds.width - Math.max(0, bounds.safeRight) - radiusPx);
  const minY = Math.max(0, bounds.safeTop) + radiusPx;
  const maxY = Math.max(minY, bounds.height - Math.max(0, bounds.safeBottom) - radiusPx);
  return {
    x: clamp(x, minX, maxX),
    y: clamp(y, minY, maxY),
  };
}

/**
 * Circular hit-testing in reverse render order (top-most control wins), with fallback to
 * half-screen exclusive capture controls (`extra.captureHalf === "left" | "right"`).
 */
export function hitTestTouchControls(
  localX: number,
  localY: number,
  controls: readonly TouchKeymapControl[],
  bounds: TouchKeymapBounds,
  globalScale = 1
): TouchKeymapControl | null {
  for (let i = controls.length - 1; i >= 0; i -= 1) {
    const ctl = controls[i];
    if (!ctl.visible) continue;
    const center = controlPercentToPx(ctl.position, bounds);
    const r = computeControlRadiusPx(ctl.kind, ctl.rate, globalScale);
    const dx = localX - center.x;
    const dy = localY - center.y;
    if (dx * dx + dy * dy <= r * r) {
      return ctl;
    }
  }
  const half: "left" | "right" = localX < bounds.width / 2 ? "left" : "right";
  for (let i = controls.length - 1; i >= 0; i -= 1) {
    const ctl = controls[i];
    if (!ctl.visible) continue;
    if (ctl.extra.captureHalf === half) {
      return ctl;
    }
  }
  return null;
}

/**
 * Detects all overlapping visible control pairs where center distance `< r1 + r2 + 2`.
 */
export function detectControlCollisions(
  controls: readonly TouchKeymapControl[],
  bounds: TouchKeymapBounds,
  minGapPx = 2,
  globalScale = 1
): Map<string, string[]> {
  const collisions = new Map<string, string[]>();
  const items = controls
    .filter((c) => c.visible)
    .map((c) => ({
      id: c.id,
      center: controlPercentToPx(c.position, bounds),
      r: computeControlRadiusPx(c.kind, c.rate, globalScale),
    }));

  for (let i = 0; i < items.length; i += 1) {
    for (let j = i + 1; j < items.length; j += 1) {
      const a = items[i];
      const b = items[j];
      const dx = a.center.x - b.center.x;
      const dy = a.center.y - b.center.y;
      const dist = Math.hypot(dx, dy);
      if (dist < a.r + b.r + minGapPx) {
        const listA = collisions.get(a.id) ?? [];
        listA.push(b.id);
        collisions.set(a.id, listA);
        const listB = collisions.get(b.id) ?? [];
        listB.push(a.id);
        collisions.set(b.id, listB);
      }
    }
  }
  return collisions;
}

/**
 * Iteratively nudges a candidate control center away from existing circles so newly placed
 * or auto-separated controls never overlap invisibly.
 */
export function resolveNonOverlappingPosition(
  candidateX: number,
  candidateY: number,
  candidateR: number,
  others: readonly TouchKeymapControl[],
  bounds: TouchKeymapBounds,
  minGapPx = 6,
  globalScale = 1
): { x: number; y: number } {
  let pos = clampControlCenter(candidateX, candidateY, candidateR, bounds);
  const obstacles = others
    .filter((c) => c.visible)
    .map((c) => ({
      center: controlPercentToPx(c.position, bounds),
      r: computeControlRadiusPx(c.kind, c.rate, globalScale),
    }));

  for (let iter = 0; iter < 12; iter += 1) {
    let moved = false;
    for (let i = 0; i < obstacles.length; i += 1) {
      const obs = obstacles[i];
      let dx = pos.x - obs.center.x;
      let dy = pos.y - obs.center.y;
      let dist = Math.hypot(dx, dy);
      const minDist = candidateR + obs.r + minGapPx;
      if (dist < minDist) {
        if (dist < 0.01) {
          dx = Math.cos(iter * 0.9 + i * 1.1);
          dy = Math.sin(iter * 0.9 + i * 1.1);
          dist = 1;
        }
        const push = minDist - dist + 0.5;
        pos = clampControlCenter(
          pos.x + (dx / dist) * push,
          pos.y + (dy / dist) * push,
          candidateR,
          bounds
        );
        moved = true;
      }
    }
    if (!moved) break;
  }
  return pos;
}

/**
 * Computes changed bit transitions between `prevMask` and `nextMask` so adjacent combo or
 * joystick updates only press newly active bits and release cleared bits.
 */
export function computeBitmaskDiff(
  prevMask: number,
  nextMask: number,
  maxBits = 8
): Array<{ bit: number; pressed: boolean }> {
  const changed = (prevMask ^ nextMask) >>> 0;
  const transitions: Array<{ bit: number; pressed: boolean }> = [];
  for (let bit = 0; bit < maxBits; bit += 1) {
    const flag = 1 << bit;
    if ((changed & flag) !== 0) {
      transitions.push({ bit, pressed: (nextMask & flag) !== 0 });
    }
  }
  return transitions;
}

export interface EightWayStickResult {
  /** Bitmask: bit 0 = UP, bit 1 = LEFT, bit 2 = DOWN, bit 3 = RIGHT. */
  mask: number;
  clampedDx: number;
  clampedDy: number;
  sectors: string[];
}

/**
 * Solves 8-direction virtual joystick output with radial deadzone.
 * Angle convention: `0deg = right`, `90deg = down`, `180deg = left`, `270deg = up`.
 */
export function solveEightWayStickMask(
  dx: number,
  dy: number,
  maxRadiusPx: number,
  deadzonePercent: number
): EightWayStickResult {
  const maxR = Math.max(8, maxRadiusPx);
  const deadzonePx = (clamp(deadzonePercent, 0, 45) / 100) * maxR;
  const dist = Math.hypot(dx, dy);
  const scale = dist > maxR ? maxR / dist : 1;
  const clampedDx = dx * scale;
  const clampedDy = dy * scale;

  if (!Number.isFinite(dist) || dist <= deadzonePx) {
    return { mask: 0, clampedDx, clampedDy, sectors: [] };
  }

  const deg = ((Math.atan2(dy, dx) * 180) / Math.PI + 360) % 360;
  let mask = 0;
  const sectors: string[] = [];

  if (deg >= 337.5 || deg < 22.5) {
    mask = 0b1000;
    sectors.push("RIGHT");
  } else if (deg < 67.5) {
    mask = 0b1100;
    sectors.push("DOWN", "RIGHT");
  } else if (deg < 112.5) {
    mask = 0b0100;
    sectors.push("DOWN");
  } else if (deg < 157.5) {
    mask = 0b0110;
    sectors.push("DOWN", "LEFT");
  } else if (deg < 202.5) {
    mask = 0b0010;
    sectors.push("LEFT");
  } else if (deg < 247.5) {
    mask = 0b0011;
    sectors.push("UP", "LEFT");
  } else if (deg < 292.5) {
    mask = 0b0001;
    sectors.push("UP");
  } else {
    mask = 0b1001;
    sectors.push("UP", "RIGHT");
  }

  return { mask, clampedDx, clampedDy, sectors };
}

/**
 * Resolves a radial menu sector index clockwise starting from top (`-90deg`).
 * Returns `-1` inside the central deadzone.
 */
export function solveRadialSectorIndex(
  dx: number,
  dy: number,
  deadzonePx: number,
  sectorCount: number
): number {
  const count = Math.max(2, Math.min(8, Math.floor(sectorCount)));
  if (!Number.isFinite(dx) || !Number.isFinite(dy)) return -1;
  if (Math.hypot(dx, dy) <= Math.max(0, deadzonePx)) return -1;
  // Rotate so 0deg points straight up (-Y axis) and increases clockwise.
  const cwFromTop = ((Math.atan2(dx, -dy) * 180) / Math.PI + 360) % 360;
  const slice = 360 / count;
  return Math.floor(((cwFromTop + slice / 2) % 360) / slice);
}

// ---------------------------------------------------------------------------
// Reference-counted idempotent input arbitrator
// ---------------------------------------------------------------------------

export interface TouchKeymapInputSink {
  sendHidKey: (usage: number, pressed: boolean, modifiers: number) => void;
  sendMouseRelative: (buttonsMask: number, dx: number, dy: number) => void;
  sendWheel: (dx: number, dy: number) => void;
  sendGamepad: (
    buttons: number,
    lx: number,
    ly: number,
    rx: number,
    ry: number,
    lt: number,
    rt: number
  ) => void;
  releaseAllRemote: () => void;
}

export class TouchKeymapInputArbitrator {
  private readonly sink: TouchKeymapInputSink;
  private readonly hidCounts = new Map<number, number>();
  private readonly mouseCounts = new Map<number, number>();
  private readonly gamepadCounts = new Map<number, number>();
  private readonly sourceSpecs = new Map<string, Map<string, TouchKeySpec>>();
  private activeModifierMask = 0;
  private activeMouseMask = 0;
  private activeGamepadMask = 0;
  private activeLt = 0;
  private activeRt = 0;

  constructor(sink: TouchKeymapInputSink) {
    this.sink = sink;
  }

  getActiveLabelsSummary(): {
    hidUsages: number[];
    mouseMask: number;
    gamepadMask: number;
    modifierMask: number;
  } {
    return {
      hidUsages: Array.from(this.hidCounts.keys()),
      mouseMask: this.activeMouseMask,
      gamepadMask: this.activeGamepadMask,
      modifierMask: this.activeModifierMask,
    };
  }

  pressSpec(spec: TouchKeySpec, sourceTag?: string): boolean {
    if (sourceTag) {
      let held = this.sourceSpecs.get(sourceTag);
      if (!held) {
        held = new Map<string, TouchKeySpec>();
        this.sourceSpecs.set(sourceTag, held);
      }
      if (held.has(spec.label)) {
        return false;
      }
      held.set(spec.label, spec);
    }

    if (spec.device === "keyboard" && spec.hidUsage !== undefined) {
      const prev = this.hidCounts.get(spec.hidUsage) ?? 0;
      this.hidCounts.set(spec.hidUsage, prev + 1);
      if (spec.modifierBit) {
        this.activeModifierMask |= spec.modifierBit;
      }
      if (prev === 0) {
        this.sink.sendHidKey(spec.hidUsage, true, this.activeModifierMask);
        return true;
      }
      return false;
    }

    if (spec.device === "mouse" && spec.mouseButtonMask !== undefined) {
      const mask = spec.mouseButtonMask;
      const prev = this.mouseCounts.get(mask) ?? 0;
      this.mouseCounts.set(mask, prev + 1);
      if (prev === 0) {
        this.activeMouseMask |= mask;
        this.sink.sendMouseRelative(this.activeMouseMask, 0, 0);
        return true;
      }
      return false;
    }

    if (spec.device === "gamepad" && spec.gamepadBit !== undefined) {
      const bit = spec.gamepadBit;
      const prev = this.gamepadCounts.get(bit) ?? 0;
      this.gamepadCounts.set(bit, prev + 1);
      if (prev === 0) {
        this.activeGamepadMask |= bit;
        if (spec.gamepadTrigger === "lt") this.activeLt = 65535;
        if (spec.gamepadTrigger === "rt") this.activeRt = 65535;
        this.sink.sendGamepad(
          this.activeGamepadMask,
          0,
          0,
          0,
          0,
          this.activeLt,
          this.activeRt
        );
        return true;
      }
      return false;
    }

    return false;
  }

  releaseSpec(spec: TouchKeySpec, sourceTag?: string): boolean {
    if (sourceTag) {
      const held = this.sourceSpecs.get(sourceTag);
      if (!held || !held.has(spec.label)) {
        return false;
      }
      held.delete(spec.label);
      if (held.size === 0) {
        this.sourceSpecs.delete(sourceTag);
      }
    }

    if (spec.device === "keyboard" && spec.hidUsage !== undefined) {
      const prev = this.hidCounts.get(spec.hidUsage) ?? 0;
      if (prev <= 0) return false;
      if (prev === 1) {
        this.hidCounts.delete(spec.hidUsage);
        if (spec.modifierBit) {
          this.activeModifierMask &= ~spec.modifierBit;
        }
        this.sink.sendHidKey(spec.hidUsage, false, this.activeModifierMask);
        return true;
      }
      this.hidCounts.set(spec.hidUsage, prev - 1);
      return false;
    }

    if (spec.device === "mouse" && spec.mouseButtonMask !== undefined) {
      const mask = spec.mouseButtonMask;
      const prev = this.mouseCounts.get(mask) ?? 0;
      if (prev <= 0) return false;
      if (prev === 1) {
        this.mouseCounts.delete(mask);
        this.activeMouseMask &= ~mask;
        this.sink.sendMouseRelative(this.activeMouseMask, 0, 0);
        return true;
      }
      this.mouseCounts.set(mask, prev - 1);
      return false;
    }

    if (spec.device === "gamepad" && spec.gamepadBit !== undefined) {
      const bit = spec.gamepadBit;
      const prev = this.gamepadCounts.get(bit) ?? 0;
      if (prev <= 0) return false;
      if (prev === 1) {
        this.gamepadCounts.delete(bit);
        this.activeGamepadMask &= ~bit;
        if (spec.gamepadTrigger === "lt") this.activeLt = 0;
        if (spec.gamepadTrigger === "rt") this.activeRt = 0;
        this.sink.sendGamepad(
          this.activeGamepadMask,
          0,
          0,
          0,
          0,
          this.activeLt,
          this.activeRt
        );
        return true;
      }
      this.gamepadCounts.set(bit, prev - 1);
      return false;
    }

    return false;
  }

  /**
   * Presses a slice of specs in canonical modifier-first order so remote OSes observe
   * modifier keys down before primary action keys (e.g. `CTRL_LEFT` before `C`).
   */
  pressSpecsOrdered(specs: readonly TouchKeySpec[], sourceTag?: string): number {
    let pressed = 0;
    for (let i = 0; i < specs.length; i += 1) {
      if (specs[i].modifierBit !== undefined && this.pressSpec(specs[i], sourceTag)) {
        pressed += 1;
      }
    }
    for (let i = 0; i < specs.length; i += 1) {
      if (specs[i].modifierBit === undefined && this.pressSpec(specs[i], sourceTag)) {
        pressed += 1;
      }
    }
    return pressed;
  }

  releaseSource(sourceTag: string): void {
    const held = this.sourceSpecs.get(sourceTag);
    if (!held) return;
    const specs = Array.from(held.values());
    // Release non-modifier keys first, then modifier keys last.
    for (let i = 0; i < specs.length; i += 1) {
      if (specs[i].modifierBit === undefined) {
        this.releaseSpec(specs[i], sourceTag);
      }
    }
    for (let i = 0; i < specs.length; i += 1) {
      if (specs[i].modifierBit !== undefined) {
        this.releaseSpec(specs[i], sourceTag);
      }
    }
  }

  applyComboMask(
    specs: readonly TouchKeySpec[],
    prevMask: number,
    nextMask: number,
    sourcePrefix?: string
  ): void {
    const diffs = computeBitmaskDiff(prevMask, nextMask, Math.min(8, specs.length));
    for (let i = 0; i < diffs.length; i += 1) {
      const { bit, pressed } = diffs[i];
      const spec = specs[bit];
      if (!spec) continue;
      const tag = sourcePrefix ? `${sourcePrefix}:b${bit}` : undefined;
      if (pressed) {
        this.pressSpec(spec, tag);
      } else {
        this.releaseSpec(spec, tag);
      }
    }
  }

  emitRelativeMouseDrag(dx: number, dy: number): void {
    if (!Number.isFinite(dx) || !Number.isFinite(dy)) return;
    if (dx === 0 && dy === 0) return;
    this.sink.sendMouseRelative(this.activeMouseMask, dx, dy);
  }

  emitScroll(dx: number, dy: number): void {
    if (!Number.isFinite(dx) || !Number.isFinite(dy)) return;
    if (dx === 0 && dy === 0) return;
    this.sink.sendWheel(dx, dy);
  }

  releaseAll(notifyRemote = false): void {
    const hidKeys = Array.from(this.hidCounts.keys());
    this.hidCounts.clear();
    this.activeModifierMask = 0;
    for (let i = 0; i < hidKeys.length; i += 1) {
      this.sink.sendHidKey(hidKeys[i], false, 0);
    }

    const hadMouse = this.activeMouseMask !== 0 || this.mouseCounts.size > 0;
    this.mouseCounts.clear();
    this.activeMouseMask = 0;
    if (hadMouse) {
      this.sink.sendMouseRelative(0, 0, 0);
    }

    const hadGamepad = this.activeGamepadMask !== 0 || this.gamepadCounts.size > 0;
    this.gamepadCounts.clear();
    this.activeGamepadMask = 0;
    this.activeLt = 0;
    this.activeRt = 0;
    if (hadGamepad) {
      this.sink.sendGamepad(0, 0, 0, 0, 0, 0, 0);
    }

    this.sourceSpecs.clear();
    if (notifyRemote) {
      this.sink.releaseAllRemote();
    }
  }
}

// ---------------------------------------------------------------------------
// Deterministic interruptible macro runner
// ---------------------------------------------------------------------------

export interface MacroScheduler {
  setTimeout: (fn: () => void, ms: number) => number;
  clearTimeout: (handle: number) => void;
}

const DEFAULT_MACRO_SCHEDULER: MacroScheduler = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms) as unknown as number,
  clearTimeout: (handle) => globalThis.clearTimeout(handle as unknown as ReturnType<typeof setTimeout>),
};

const MACRO_TAP_HOLD_MS = 32;

interface RunningMacroState {
  timerHandle: number | null;
  cancelled: boolean;
  sourceTag: string;
}

export class TouchKeymapMacroRunner {
  private readonly arbitrator: TouchKeymapInputArbitrator;
  private readonly scheduler: MacroScheduler;
  private readonly onProgress?: (controlId: string, progress: number | null) => void;
  private readonly active = new Map<string, RunningMacroState>();

  constructor(
    arbitrator: TouchKeymapInputArbitrator,
    opts?: {
      scheduler?: MacroScheduler;
      onProgress?: (controlId: string, progress: number | null) => void;
    }
  ) {
    this.arbitrator = arbitrator;
    this.scheduler = opts?.scheduler ?? DEFAULT_MACRO_SCHEDULER;
    this.onProgress = opts?.onProgress;
  }

  isRunning(controlId: string): boolean {
    return this.active.has(controlId);
  }

  /**
   * Starts executing `steps`. If `controlId` is already running, cancels it cleanly and releases
   * all keys held by that macro (preventing duplicate concurrent playback or stuck keys).
   */
  trigger(controlId: string, steps: readonly TouchMacroStep[]): boolean {
    if (this.active.has(controlId)) {
      this.cancel(controlId);
      return false;
    }
    if (steps.length === 0) return false;

    const state: RunningMacroState = {
      timerHandle: null,
      cancelled: false,
      sourceTag: `macro:${controlId}`,
    };
    this.active.set(controlId, state);
    this.onProgress?.(controlId, 0);

    const runStep = (idx: number) => {
      if (state.cancelled) return;
      if (idx >= steps.length) {
        this.active.delete(controlId);
        this.arbitrator.releaseSource(state.sourceTag);
        this.onProgress?.(controlId, null);
        return;
      }

      const step = steps[idx];
      const nextProgress = Math.min(1, (idx + 1) / steps.length);
      this.onProgress?.(controlId, nextProgress);

      if (step.action === "delay") {
        const wait = Math.max(0, Math.min(10000, step.delayMs));
        state.timerHandle = this.scheduler.setTimeout(() => runStep(idx + 1), wait);
        return;
      }

      const spec = resolveTouchKeySpec(step.label);
      if (!spec) {
        runStep(idx + 1);
        return;
      }

      if (step.action === "press") {
        this.arbitrator.pressSpec(spec, state.sourceTag);
        const wait = Math.max(0, Math.min(10000, step.delayMs));
        if (wait > 0) {
          state.timerHandle = this.scheduler.setTimeout(() => runStep(idx + 1), wait);
        } else {
          runStep(idx + 1);
        }
        return;
      }

      if (step.action === "release") {
        this.arbitrator.releaseSpec(spec, state.sourceTag);
        const wait = Math.max(0, Math.min(10000, step.delayMs));
        if (wait > 0) {
          state.timerHandle = this.scheduler.setTimeout(() => runStep(idx + 1), wait);
        } else {
          runStep(idx + 1);
        }
        return;
      }

      // action === "tap"
      this.arbitrator.pressSpec(spec, state.sourceTag);
      state.timerHandle = this.scheduler.setTimeout(() => {
        if (state.cancelled) return;
        this.arbitrator.releaseSpec(spec, state.sourceTag);
        const afterDelay = Math.max(0, Math.min(10000, step.delayMs));
        if (afterDelay > 0) {
          state.timerHandle = this.scheduler.setTimeout(() => runStep(idx + 1), afterDelay);
        } else {
          runStep(idx + 1);
        }
      }, MACRO_TAP_HOLD_MS);
    };

    runStep(0);
    return true;
  }

  cancel(controlId: string): void {
    const state = this.active.get(controlId);
    if (!state) return;
    state.cancelled = true;
    if (state.timerHandle !== null) {
      this.scheduler.clearTimeout(state.timerHandle);
      state.timerHandle = null;
    }
    this.active.delete(controlId);
    this.arbitrator.releaseSource(state.sourceTag);
    this.onProgress?.(controlId, null);
  }

  cancelAll(): void {
    const ids = Array.from(this.active.keys());
    for (let i = 0; i < ids.length; i += 1) {
      this.cancel(ids[i]);
    }
  }
}

export interface RectEdges {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

export interface LocalBoxRect {
  left: number;
  top: number;
  width: number;
  height: number;
}

/**
 * Projects a screen-space `stageBoxRef.getBoundingClientRect()` into the local unrotated CSS
 * coordinate frame of `overlayRoot` across `0` / `90` / `-90` / `180` forced-rotation states.
 */
export function projectStageBoxToOverlayLocal(
  rootRect: RectEdges,
  stageRect: RectEdges | null | undefined,
  cssRotated90: 0 | 90 | 180 | -90
): LocalBoxRect {
  const target = stageRect ?? rootRect;
  if (cssRotated90 === 90) {
    return {
      left: target.top - rootRect.top,
      top: rootRect.right - target.right,
      width: target.height,
      height: target.width,
    };
  }
  if (cssRotated90 === -90) {
    return {
      left: rootRect.bottom - target.bottom,
      top: target.left - rootRect.left,
      width: target.height,
      height: target.width,
    };
  }
  if (cssRotated90 === 180) {
    return {
      left: rootRect.right - target.right,
      top: rootRect.bottom - target.bottom,
      width: target.width,
      height: target.height,
    };
  }
  return {
    left: target.left - rootRect.left,
    top: target.top - rootRect.top,
    width: target.width,
    height: target.height,
  };
}
