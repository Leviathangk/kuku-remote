import { Eye, EyeOff, Layers, Lock, Pencil } from "lucide-react";
import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
  type RefObject,
} from "react";
import {
  capturePointerSafe,
  setMobileGestureExclusionRect,
  triggerHapticSafe,
} from "../api/remote";
import type { TargetCapabilities } from "../types/remote";
import {
  formatKeyBindingDisplay,
  parseComboLabels,
  parseStickFourKeys,
  resolveTouchKeySpec,
  type TouchKeySpec,
} from "../utils/touchKeymapCatalog";
import {
  TouchKeymapInputArbitrator,
  TouchKeymapMacroRunner,
  clampControlCenter,
  computeControlRadiusPx,
  controlPercentToPx,
  hitTestTouchControls,
  projectStageBoxToOverlayLocal,
  solveEightWayStickMask,
  solveRadialSectorIndex,
  type TouchKeymapBounds,
  type TouchKeymapInputSink,
} from "../utils/touchKeymapRuntime";
import type {
  TouchKeymapControl,
  TouchKeymapPlan,
  TouchSubKeyItem,
} from "../utils/touchKeymapSchema";
import { computeToggleMoveDelta } from "../utils/touchVirtualMouseEngine";

export interface TouchKeymapOverlayProps {
  t: (key: string, params?: Record<string, string | number>) => string;
  plan: TouchKeymapPlan;
  visible: boolean;
  controlsVisible: boolean;
  globalOpacity: number;
  globalScale?: number;
  cameraSens?: number;
  hapticEnabled?: boolean;
  isMacTarget: boolean;
  capabilities?: TargetCapabilities["input"];
  cssRotated90: 0 | 90 | 180 | -90;
  stageWrapRef: RefObject<HTMLDivElement | null>;
  stageBoxRef?: RefObject<HTMLDivElement | null>;
  previewMode?: boolean;
  inputSuspended?: boolean;
  sessionResetKey?: string;
  onToggleControlsVisible?: () => void;
  onOpenEditor?: () => void;
  onOpenPlans?: () => void;
  onHidKey?: (usage: number, pressed: boolean, modifiers: number) => void;
  onCanvasPointer?: (
    phase: "down" | "move" | "up",
    e: ReactPointerEvent<HTMLDivElement>
  ) => void;
  onRelativePointer?: (buttonsMask: number, dx: number, dy: number) => void;
  onWheel?: (dx: number, dy: number) => void;
  onGamepad?: (
    buttons: number,
    lx: number,
    ly: number,
    rx: number,
    ry: number,
    lt: number,
    rt: number
  ) => void;
  onReleaseAll?: () => void;
}

interface ActivePointerBinding {
  control: TouchKeymapControl;
  lastX: number;
  lastY: number;
  startX: number;
  startY: number;
  stickMask: number;
  radialIndex: number;
  comboSpecs: TouchKeySpec[];
  stickSpecs: [TouchKeySpec, TouchKeySpec, TouchKeySpec, TouchKeySpec] | null;
  sourceTag: string;
}

const DEFAULT_BOUNDS: TouchKeymapBounds = {
  width: 800,
  height: 450,
  safeLeft: 0,
  safeTop: 0,
  safeRight: 0,
  safeBottom: 0,
};

function getControlDisplayLabel(ctl: TouchKeymapControl, isMacTarget: boolean): string {
  if (ctl.displayName) return ctl.displayName;
  if (ctl.kind === "scroll_bidirectional") return "\u2195";
  if (ctl.kind === "scroll_oneway") {
    const dir = ctl.extra.scrollDirection ?? "down";
    if (dir === "up") return "\u2191";
    if (dir === "left") return "\u2190";
    if (dir === "right") return "\u2192";
    return "\u2193";
  }
  if (ctl.kind === "radial_menu") return "\u25ce";
  if (ctl.kind === "grid_menu") return "\u229e";
  if (ctl.kind === "macro") return "M";
  return formatKeyBindingDisplay(ctl.label, isMacTarget);
}

function getOneWayScrollVector(dir: string | undefined, amount: number): { dx: number; dy: number } {
  if (dir === "up") return { dx: 0, dy: amount };
  if (dir === "left") return { dx: amount, dy: 0 };
  if (dir === "right") return { dx: -amount, dy: 0 };
  return { dx: 0, dy: -amount };
}

/**
 * Shared WYSIWYG visual renderer used by both live `TouchKeymapOverlay` and `TouchKeymapEditor`
 * so mouse buttons (`LMB`/`MMB`/`RMB`) and scroll wheels match the matte crisp SVG look.
 */
export function renderTouchControlVisual(
  ctl: TouchKeymapControl,
  isMacTarget: boolean
): ReactNode {
  if (!ctl.displayName && ctl.kind === "single_key") {
    const upper = ctl.label.trim().toUpperCase();
    if (upper === "MOUSE_LEFT" || upper === "MOUSE_RIGHT" || upper === "MOUSE_MIDDLE") {
      return (
        <svg
          className="kr-tkm-mouse-svg"
          viewBox="0 0 28 34"
          fill="none"
          aria-hidden="true"
        >
          <rect
            x="4"
            y="2"
            width="20"
            height="30"
            rx="10"
            fill="rgba(226, 232, 240, 0.92)"
            stroke="rgba(255, 255, 255, 0.85)"
            strokeWidth="1.2"
          />
          {upper === "MOUSE_LEFT" && (
            <path
              d="M4 12C4 6.48 8.48 2 14 2V15H4V12Z"
              fill="var(--accent, #3b82f6)"
            />
          )}
          {upper === "MOUSE_RIGHT" && (
            <path
              d="M24 12C24 6.48 19.52 2 14 2V15H24V12Z"
              fill="var(--accent, #3b82f6)"
            />
          )}
          {upper === "MOUSE_MIDDLE" && (
            <rect x="12" y="5.5" width="4" height="8" rx="2" fill="var(--accent, #3b82f6)" />
          )}
          <line x1="4" y1="15" x2="24" y2="15" stroke="rgba(71, 85, 105, 0.45)" strokeWidth="1" />
          <line x1="14" y1="2" x2="14" y2="15" stroke="rgba(71, 85, 105, 0.45)" strokeWidth="1" />
          {upper !== "MOUSE_MIDDLE" && (
            <rect x="12.5" y="6.5" width="3" height="5.5" rx="1.5" fill="rgba(71, 85, 105, 0.55)" />
          )}
        </svg>
      );
    }
  }

  if (
    !ctl.displayName &&
    (ctl.kind === "scroll_bidirectional" || ctl.kind === "scroll_oneway")
  ) {
    return (
      <svg
        className="kr-tkm-scroll-svg"
        viewBox="0 0 22 36"
        fill="none"
        aria-hidden="true"
      >
        <rect
          x="3"
          y="2"
          width="16"
          height="32"
          rx="8"
          fill="rgba(226, 232, 240, 0.25)"
          stroke="rgba(255, 255, 255, 0.92)"
          strokeWidth="1.6"
        />
        <path
          d="M8.5 11.5L11 8.5L13.5 11.5"
          stroke="#ffffff"
          strokeWidth="1.8"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <rect x="9.5" y="14" width="3" height="8" rx="1.5" fill="#ffffff" />
        <path
          d="M8.5 24.5L11 27.5L13.5 24.5"
          stroke="#ffffff"
          strokeWidth="1.8"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    );
  }

  return (
    <span className="kr-tkm-btn-label">
      {getControlDisplayLabel(ctl, isMacTarget)}
    </span>
  );
}

export function TouchKeymapOverlay({
  t,
  plan,
  visible,
  controlsVisible,
  globalOpacity,
  globalScale = 1,
  cameraSens = 1,
  hapticEnabled = true,
  isMacTarget,
  cssRotated90,
  stageWrapRef,
  stageBoxRef,
  previewMode = false,
  inputSuspended = false,
  sessionResetKey = "",
  onToggleControlsVisible,
  onOpenEditor,
  onOpenPlans,
  onHidKey,
  onCanvasPointer,
  onRelativePointer,
  onWheel,
  onGamepad,
  onReleaseAll,
}: TouchKeymapOverlayProps) {
  const [bounds, setBounds] = useState<TouchKeymapBounds>(DEFAULT_BOUNDS);
  const [viewportZoneBounds, setViewportZoneBounds] = useState({
    left: 0,
    top: 0,
    width: 0,
    height: 0,
  });
  const [activeIds, setActiveIds] = useState<Record<string, boolean>>({});
  const [lockedIds, setLockedIds] = useState<Record<string, boolean>>({});
  const [stickMasks, setStickMasks] = useState<Record<string, number>>({});
  const [radialState, setRadialState] = useState<{
    controlId: string;
    activeIndex: number;
  } | null>(null);
  const [openGridId, setOpenGridId] = useState<string | null>(null);
  const [macroProgress, setMacroProgress] = useState<Record<string, number>>({});
  const [previewEventLog, setPreviewEventLog] = useState<string>("");
  const [pillPos, setPillPos] = useState<{ x: number; y: number }>({ x: 0.34, y: 0.08 });
  const overlayRootRef = useRef<HTMLDivElement | null>(null);
  const stickThumbRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const pulseTimersRef = useRef<Set<ReturnType<typeof setTimeout>>>(new Set());
  const suppressPillClickUntilRef = useRef<number>(0);

  const callbacksRef = useRef({
    onHidKey,
    onCanvasPointer,
    onRelativePointer,
    onWheel,
    onGamepad,
    onReleaseAll,
    previewMode,
    inputSuspended,
    hapticEnabled,
    globalScale,
    cameraSens,
  });
  callbacksRef.current = {
    onHidKey,
    onCanvasPointer,
    onRelativePointer,
    onWheel,
    onGamepad,
    onReleaseAll,
    previewMode,
    inputSuspended,
    hapticEnabled,
    globalScale,
    cameraSens,
  };

  const boundsRef = useRef<TouchKeymapBounds>(bounds);
  boundsRef.current = bounds;
  const planRef = useRef<TouchKeymapPlan>(plan);
  planRef.current = plan;
  const cssRotRef = useRef<0 | 90 | 180 | -90>(cssRotated90);
  cssRotRef.current = cssRotated90;

  const syncViewportZoneBounds = useCallback(() => {
    const root = overlayRootRef.current;
    if (!root) return;
    const rootRect = root.getBoundingClientRect();
    const stageRect = stageBoxRef?.current?.getBoundingClientRect();
    const next = projectStageBoxToOverlayLocal(rootRect, stageRect, cssRotRef.current);
    setViewportZoneBounds((prev) =>
      prev.left === next.left &&
      prev.top === next.top &&
      prev.width === next.width &&
      prev.height === next.height
        ? prev
        : next
    );
  }, [stageBoxRef]);

  useLayoutEffect(() => {
    syncViewportZoneBounds();
  }, [
    syncViewportZoneBounds,
    visible,
    controlsVisible,
    cssRotated90,
    plan.id,
    plan.viewportControl.enabled,
    plan.viewportControl.zone,
    plan.viewportControl.forbidDirectTouch,
  ]);

  const lockedControlsRef = useRef<Set<string>>(new Set());
  const activePointersRef = useRef<Map<number, ActivePointerBinding>>(new Map());
  const halfCapturePointersRef = useRef<Map<number, ActivePointerBinding>>(new Map());
  const viewportPointersRef = useRef<
    Map<
      number,
      {
        lastX: number;
        lastY: number;
        allowCameraDrag: boolean;
        forwardDirectTouch: boolean;
      }
    >
  >(new Map());
  const handleControlUpRef = useRef<((pointerId: number) => void) | null>(null);
  const pillDragRef = useRef<{
    pointerId: number;
    startX: number;
    startY: number;
    originX: number;
    originY: number;
    moved: boolean;
  } | null>(null);
  const scrollTimerRef = useRef<Map<string, ReturnType<typeof setInterval>>>(new Map());

  const inputSink = useMemo<TouchKeymapInputSink>(
    () => ({
      sendHidKey(usage, pressed, modifiers) {
        const cb = callbacksRef.current;
        if (cb.previewMode) {
          setPreviewEventLog(`HID 0x${usage.toString(16)} ${pressed ? "DOWN" : "UP"} (m:${modifiers})`);
          return;
        }
        cb.onHidKey?.(usage, pressed, modifiers);
      },
      sendMouseRelative(buttonsMask, dx, dy) {
        const cb = callbacksRef.current;
        if (cb.previewMode) {
          setPreviewEventLog(`MOUSE btn=${buttonsMask} dx=${Math.round(dx)} dy=${Math.round(dy)}`);
          return;
        }
        cb.onRelativePointer?.(buttonsMask, dx, dy);
      },
      sendWheel(dx, dy) {
        const cb = callbacksRef.current;
        if (cb.previewMode) {
          setPreviewEventLog(`WHEEL dx=${Math.round(dx)} dy=${Math.round(dy)}`);
          return;
        }
        cb.onWheel?.(dx, dy);
      },
      sendGamepad(buttons, lx, ly, rx, ry, lt, rt) {
        const cb = callbacksRef.current;
        if (cb.previewMode) {
          setPreviewEventLog(`PAD 0x${buttons.toString(16)} LT=${lt} RT=${rt}`);
          return;
        }
        cb.onGamepad?.(buttons, lx, ly, rx, ry, lt, rt);
      },
      releaseAllRemote() {
        const cb = callbacksRef.current;
        if (cb.previewMode) {
          setPreviewEventLog("RELEASE ALL");
          return;
        }
        cb.onReleaseAll?.();
      },
    }),
    []
  );

  const arbitratorRef = useRef<TouchKeymapInputArbitrator | null>(null);
  if (!arbitratorRef.current) {
    arbitratorRef.current = new TouchKeymapInputArbitrator(inputSink);
  }

  const macroRunnerRef = useRef<TouchKeymapMacroRunner | null>(null);
  if (!macroRunnerRef.current) {
    macroRunnerRef.current = new TouchKeymapMacroRunner(arbitratorRef.current, {
      onProgress(controlId, progress) {
        setMacroProgress((prev) => {
          if (progress === null) {
            if (!(controlId in prev)) return prev;
            const next = { ...prev };
            delete next[controlId];
            return next;
          }
          return { ...prev, [controlId]: progress };
        });
      },
    });
  }

  const releaseAllSafe = useCallback((notifyRemote = true) => {
    scrollTimerRef.current.forEach((timer) => clearInterval(timer));
    scrollTimerRef.current.clear();
    pulseTimersRef.current.forEach((timer) => clearTimeout(timer));
    pulseTimersRef.current.clear();
    stickThumbRefs.current.forEach((el) => {
      el.style.transform = "translate(0px, 0px)";
    });
    macroRunnerRef.current?.cancelAll();
    arbitratorRef.current?.releaseAll(notifyRemote && !callbacksRef.current.previewMode);
    activePointersRef.current.clear();
    halfCapturePointersRef.current.clear();
    viewportPointersRef.current.clear();
    lockedControlsRef.current.clear();
    setActiveIds({});
    setLockedIds({});
    setStickMasks({});
    setRadialState(null);
    setOpenGridId(null);
    setMobileGestureExclusionRect(null);
  }, []);

  const schedulePulseRelease = useCallback((tag: string, delayMs: number) => {
    const arb = arbitratorRef.current;
    if (!arb) return;
    const handle = setTimeout(() => {
      pulseTimersRef.current.delete(handle);
      arb.releaseSource(tag);
    }, delayMs);
    pulseTimersRef.current.add(handle);
  }, []);

  // Measure container bounds and real hardware safe-area insets continuously via ResizeObserver.
  useEffect(() => {
    const el = stageWrapRef.current;
    if (!el) return;
    const readPxVar = (styles: CSSStyleDeclaration | null, name: string): number => {
      if (!styles) return 0;
      const val = Number.parseFloat(styles.getPropertyValue(name));
      return Number.isFinite(val) && val > 0 ? Math.round(val) : 0;
    };
    const update = () => {
      const rect = el.getBoundingClientRect();
      const rot = cssRotRef.current;
      const fallbackW = rot === 90 || rot === -90 ? rect.height : rect.width;
      const fallbackH = rot === 90 || rot === -90 ? rect.width : rect.height;
      const w = el.clientWidth > 0 ? el.clientWidth : fallbackW;
      const h = el.clientHeight > 0 ? el.clientHeight : fallbackH;
      const rootEl = overlayRootRef.current;
      const cs =
        rootEl && typeof window !== "undefined" && typeof window.getComputedStyle === "function"
          ? window.getComputedStyle(rootEl)
          : null;
      const sat = readPxVar(cs, "--tkm-sat");
      const sar = readPxVar(cs, "--tkm-sar");
      const sab = readPxVar(cs, "--tkm-sab");
      const sal = readPxVar(cs, "--tkm-sal");
      setBounds({
        width: Math.max(200, Math.round(w)),
        height: Math.max(160, Math.round(h)),
        safeLeft: sal,
        safeTop: sat,
        safeRight: sar,
        safeBottom: sab,
      });
      syncViewportZoneBounds();
    };
    update();
    if (typeof ResizeObserver !== "undefined") {
      const ro = new ResizeObserver(update);
      ro.observe(el);
      const stageBoxEl = stageBoxRef?.current;
      if (stageBoxEl && stageBoxEl !== el) {
        ro.observe(stageBoxEl);
      }
      return () => ro.disconnect();
    }
    window.addEventListener("resize", update);
    return () => window.removeEventListener("resize", update);
  }, [stageWrapRef, stageBoxRef, cssRotated90, syncViewportZoneBounds]);

  // Safety cleanup on plan/session/visibility/suspend transitions or unmount.
  useEffect(() => {
    if (!visible || !controlsVisible || inputSuspended) {
      releaseAllSafe(true);
    }
    return () => releaseAllSafe(true);
  }, [plan.id, visible, controlsVisible, inputSuspended, sessionResetKey, previewMode, releaseAllSafe]);

  useEffect(() => {
    if (!visible) return;
    const onBlur = () => releaseAllSafe(true);
    const onPageHide = () => releaseAllSafe(true);
    const onVis = () => {
      if (document.visibilityState === "hidden") {
        releaseAllSafe(true);
      }
    };
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        setOpenGridId(null);
      }
    };
    window.addEventListener("blur", onBlur);
    window.addEventListener("pagehide", onPageHide);
    window.addEventListener("keydown", onKey);
    document.addEventListener("visibilitychange", onVis);
    return () => {
      window.removeEventListener("blur", onBlur);
      window.removeEventListener("pagehide", onPageHide);
      window.removeEventListener("keydown", onKey);
      document.removeEventListener("visibilitychange", onVis);
    };
  }, [visible, releaseAllSafe]);

  const setControlActiveFlag = useCallback((id: string, isActive: boolean) => {
    setActiveIds((prev) => {
      if (Boolean(prev[id]) === isActive) return prev;
      if (!isActive) {
        const next = { ...prev };
        delete next[id];
        return next;
      }
      return { ...prev, [id]: true };
    });
  }, []);

  const activateControlPointerDown = useCallback(
    (pointerId: number, clientX: number, clientY: number, ctl: TouchKeymapControl, isHalfZone: boolean) => {
      const arb = arbitratorRef.current;
      if (!arb || callbacksRef.current.inputSuspended) return;
      if (
        activePointersRef.current.has(pointerId) ||
        halfCapturePointersRef.current.has(pointerId)
      ) {
        handleControlUpRef.current?.(pointerId);
      }
      const sourceTag = `${isHalfZone ? "half" : "ctl"}:${ctl.id}:${pointerId}`;
      const binding: ActivePointerBinding = {
        control: ctl,
        lastX: clientX,
        lastY: clientY,
        startX: clientX,
        startY: clientY,
        stickMask: 0,
        radialIndex: -1,
        comboSpecs: [],
        stickSpecs: null,
        sourceTag,
      };

      if (callbacksRef.current.hapticEnabled) {
        triggerHapticSafe("light");
      }

      if (ctl.kind === "single_key" || ctl.kind === "combo_key") {
        const specs = parseComboLabels(ctl.label, ctl.kind === "single_key" ? 1 : 4);
        binding.comboSpecs = specs;

        if (ctl.extra.pressAndLock) {
          const alreadyLocked = lockedControlsRef.current.has(ctl.id);
          if (alreadyLocked) {
            lockedControlsRef.current.delete(ctl.id);
            arb.releaseSource(`lock:${ctl.id}`);
            setLockedIds((prev) => {
              const next = { ...prev };
              delete next[ctl.id];
              return next;
            });
            setControlActiveFlag(ctl.id, false);
          } else {
            lockedControlsRef.current.add(ctl.id);
            arb.pressSpecsOrdered(specs, `lock:${ctl.id}`);
            setLockedIds((prev) => ({ ...prev, [ctl.id]: true }));
            setControlActiveFlag(ctl.id, true);
          }
          // Track for optional drag-while-locked without auto-releasing on up.
          binding.sourceTag = `lock_drag:${ctl.id}:${pointerId}`;
        } else {
          arb.pressSpecsOrdered(specs, sourceTag);
          setControlActiveFlag(ctl.id, true);
        }
      } else if (ctl.kind === "dpad_stick") {
        binding.stickSpecs = parseStickFourKeys(ctl.label);
        setControlActiveFlag(ctl.id, true);
        const thumb = stickThumbRefs.current.get(ctl.id);
        if (thumb) thumb.style.transform = "translate(0px, 0px)";
        setStickMasks((prev) => ({ ...prev, [ctl.id]: 0 }));
      } else if (ctl.kind === "scroll_bidirectional") {
        setControlActiveFlag(ctl.id, true);
      } else if (ctl.kind === "scroll_oneway") {
        setControlActiveFlag(ctl.id, true);
        const sens = (ctl.extra.sensitivity ?? 50) / 50;
        const step = Math.round(14 * sens);
        const vec = getOneWayScrollVector(ctl.extra.scrollDirection, step);
        arb.emitScroll(vec.dx, vec.dy);
        const old = scrollTimerRef.current.get(ctl.id);
        if (old) clearInterval(old);
        const timer = setInterval(() => {
          arb.emitScroll(vec.dx, vec.dy);
        }, 70);
        scrollTimerRef.current.set(ctl.id, timer);
      } else if (ctl.kind === "radial_menu") {
        setControlActiveFlag(ctl.id, true);
        setRadialState({ controlId: ctl.id, activeIndex: -1 });
      } else if (ctl.kind === "grid_menu") {
        setOpenGridId((prev) => (prev === ctl.id ? null : ctl.id));
        return;
      } else if (ctl.kind === "macro") {
        macroRunnerRef.current?.trigger(ctl.id, ctl.macroSteps ?? []);
        return;
      }

      if (isHalfZone) {
        halfCapturePointersRef.current.set(pointerId, binding);
      } else {
        activePointersRef.current.set(pointerId, binding);
      }
    },
    [setControlActiveFlag]
  );

  const handleControlMove = useCallback((pointerId: number, clientX: number, clientY: number) => {
    const arb = arbitratorRef.current;
    if (!arb) return;
    const binding =
      activePointersRef.current.get(pointerId) ?? halfCapturePointersRef.current.get(pointerId);
    if (!binding) return;
    const rawDx = clientX - binding.lastX;
    const rawDy = clientY - binding.lastY;
    binding.lastX = clientX;
    binding.lastY = clientY;
    const { dx, dy } = computeToggleMoveDelta(rawDx, rawDy, cssRotRef.current);
    const ctl = binding.control;

    if ((ctl.kind === "single_key" || ctl.kind === "combo_key") && ctl.extra.pressCanBeDragged) {
      const cam = callbacksRef.current.cameraSens;
      const sx = (ctl.extra.dragSensX ?? 1.2) * cam;
      const sy = (ctl.extra.dragSensY ?? 1.2) * cam;
      if (Math.abs(dx) > 0.05 || Math.abs(dy) > 0.05) {
        arb.emitRelativeMouseDrag(dx * sx, dy * sy);
      }
      return;
    }

    if (ctl.kind === "dpad_stick" && binding.stickSpecs) {
      const total = computeToggleMoveDelta(
        clientX - binding.startX,
        clientY - binding.startY,
        cssRotRef.current
      );
      const maxR =
        computeControlRadiusPx(ctl.kind, ctl.rate, callbacksRef.current.globalScale) * 0.72;
      const res = solveEightWayStickMask(
        total.dx,
        total.dy,
        maxR,
        ctl.extra.deadzonePercent ?? 16
      );
      const thumb = stickThumbRefs.current.get(ctl.id);
      if (thumb) {
        thumb.style.transform = `translate(${res.clampedDx}px, ${res.clampedDy}px)`;
      }
      if (res.mask !== binding.stickMask) {
        arb.applyComboMask(binding.stickSpecs, binding.stickMask, res.mask, `stick:${ctl.id}`);
        binding.stickMask = res.mask;
        setStickMasks((prev) => ({ ...prev, [ctl.id]: res.mask }));
      }
      return;
    }

    if (ctl.kind === "scroll_bidirectional") {
      const sens = (ctl.extra.sensitivity ?? 50) / 50;
      if (Math.abs(dx) > 0.1 || Math.abs(dy) > 0.1) {
        arb.emitScroll(-dx * 2.1 * sens, -dy * 2.1 * sens);
      }
      return;
    }

    if (ctl.kind === "radial_menu") {
      const total = computeToggleMoveDelta(
        clientX - binding.startX,
        clientY - binding.startY,
        cssRotRef.current
      );
      const items = ctl.subItems ?? [];
      const count = Math.max(2, Math.min(8, ctl.extra.sectorCount ?? Math.max(2, items.length)));
      const idx = solveRadialSectorIndex(total.dx, total.dy, 18, count);
      if (idx !== binding.radialIndex) {
        binding.radialIndex = idx;
        setRadialState({ controlId: ctl.id, activeIndex: idx });
      }
    }
  }, []);

  const handleControlUp = useCallback(
    (pointerId: number) => {
      const arb = arbitratorRef.current;
      if (!arb) return;
      const isHalf = halfCapturePointersRef.current.has(pointerId);
      const binding = isHalf
        ? halfCapturePointersRef.current.get(pointerId)
        : activePointersRef.current.get(pointerId);
      if (!binding) return;

      if (isHalf) {
        halfCapturePointersRef.current.delete(pointerId);
      } else {
        activePointersRef.current.delete(pointerId);
      }
      const ctl = binding.control;

      if (ctl.kind === "single_key" || ctl.kind === "combo_key") {
        if (!ctl.extra.pressAndLock) {
          arb.releaseSource(binding.sourceTag);
          setControlActiveFlag(ctl.id, false);
        }
        return;
      }

      if (ctl.kind === "dpad_stick" && binding.stickSpecs) {
        if (binding.stickMask !== 0) {
          arb.applyComboMask(binding.stickSpecs, binding.stickMask, 0, `stick:${ctl.id}`);
        }
        const thumb = stickThumbRefs.current.get(ctl.id);
        if (thumb) thumb.style.transform = "translate(0px, 0px)";
        setStickMasks((prev) => {
          const next = { ...prev };
          delete next[ctl.id];
          return next;
        });
        setControlActiveFlag(ctl.id, false);
        return;
      }

      if (ctl.kind === "scroll_oneway") {
        const timer = scrollTimerRef.current.get(ctl.id);
        if (timer) {
          clearInterval(timer);
          scrollTimerRef.current.delete(ctl.id);
        }
        setControlActiveFlag(ctl.id, false);
        return;
      }

      if (ctl.kind === "scroll_bidirectional") {
        setControlActiveFlag(ctl.id, false);
        return;
      }

      if (ctl.kind === "radial_menu") {
        const items = ctl.subItems ?? [];
        if (binding.radialIndex >= 0 && binding.radialIndex < items.length) {
          const picked = items[binding.radialIndex];
          const specs = parseComboLabels(picked.label, 4);
          const tag = `radial:${ctl.id}`;
          arb.pressSpecsOrdered(specs, tag);
          schedulePulseRelease(tag, 42);
        }
        setRadialState(null);
        setControlActiveFlag(ctl.id, false);
      }
    },
    [schedulePulseRelease, setControlActiveFlag]
  );
  handleControlUpRef.current = handleControlUp;

  const handleControlPointerDown = (
    e: ReactPointerEvent<HTMLDivElement>,
    ctl: TouchKeymapControl
  ) => {
    e.stopPropagation();
    e.preventDefault();
    capturePointerSafe(e.currentTarget, e.pointerId);
    const rect = e.currentTarget.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0 && (rect.left < 28 || rect.right > window.innerWidth - 28)) {
      setMobileGestureExclusionRect({
        left: Math.max(0, Math.round(rect.left - 8)),
        top: Math.max(0, Math.round(rect.top - 8)),
        width: Math.round(rect.width + 16),
        height: Math.round(rect.height + 16),
      });
    }
    activateControlPointerDown(e.pointerId, e.clientX, e.clientY, ctl, false);
  };

  const handleViewportZonePointerDown = (
    e: ReactPointerEvent<HTMLDivElement>,
    allowCameraDrag: boolean
  ) => {
    e.stopPropagation();
    e.preventDefault();
    capturePointerSafe(e.currentTarget, e.pointerId);

    // Check if any visible control owns this half-screen exclusively before starting camera drag.
    const stageEl = stageWrapRef.current;
    if (stageEl) {
      const sRect = stageEl.getBoundingClientRect();
      const rot = cssRotRef.current;
      const localX =
        rot === 90
          ? e.clientY - sRect.top
          : rot === -90
            ? sRect.bottom - e.clientY
            : rot === 180
              ? sRect.right - e.clientX
              : e.clientX - sRect.left;
      const localY =
        rot === 90
          ? sRect.right - e.clientX
          : rot === -90
            ? e.clientX - sRect.left
            : rot === 180
              ? sRect.bottom - e.clientY
              : e.clientY - sRect.top;
      const hit = hitTestTouchControls(
        localX,
        localY,
        planRef.current.controls,
        boundsRef.current,
        callbacksRef.current.globalScale
      );
      if (hit && hit.extra.captureHalf && hit.extra.captureHalf !== "none") {
        activateControlPointerDown(e.pointerId, e.clientX, e.clientY, hit, true);
        return;
      }
    }

    const forwardDirectTouch =
      !planRef.current.viewportControl.forbidDirectTouch &&
      !callbacksRef.current.inputSuspended;
    viewportPointersRef.current.set(e.pointerId, {
      lastX: e.clientX,
      lastY: e.clientY,
      allowCameraDrag,
      forwardDirectTouch,
    });
    if (forwardDirectTouch) {
      callbacksRef.current.onCanvasPointer?.("down", e);
    }
  };

  const handleViewportZonePointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    e.stopPropagation();
    if (halfCapturePointersRef.current.has(e.pointerId)) {
      handleControlMove(e.pointerId, e.clientX, e.clientY);
      return;
    }
    const vp = viewportPointersRef.current.get(e.pointerId);
    if (!vp) return;
    if (vp.forwardDirectTouch) {
      callbacksRef.current.onCanvasPointer?.("move", e);
    }
    if (!vp.allowCameraDrag) return;
    const rawDx = e.clientX - vp.lastX;
    const rawDy = e.clientY - vp.lastY;
    vp.lastX = e.clientX;
    vp.lastY = e.clientY;
    const { dx, dy } = computeToggleMoveDelta(rawDx, rawDy, cssRotRef.current);
    const vc = planRef.current.viewportControl;
    const cam = callbacksRef.current.cameraSens;
    arbitratorRef.current?.emitRelativeMouseDrag(dx * vc.sensX * cam, dy * vc.sensY * cam);
  };

  const handleViewportZonePointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    e.stopPropagation();
    if (halfCapturePointersRef.current.has(e.pointerId)) {
      handleControlUp(e.pointerId);
      return;
    }
    const vp = viewportPointersRef.current.get(e.pointerId);
    viewportPointersRef.current.delete(e.pointerId);
    if (vp?.forwardDirectTouch) {
      callbacksRef.current.onCanvasPointer?.("up", e);
    }
  };

  const handleGridItemTap = (item: TouchSubKeyItem, ctl: TouchKeymapControl) => {
    const arb = arbitratorRef.current;
    if (!arb) return;
    if (callbacksRef.current.hapticEnabled) {
      triggerHapticSafe("light");
    }
    const specs = parseComboLabels(item.label, 4);
    const fallback = specs.length > 0 ? specs : [resolveTouchKeySpec(item.label)].filter(Boolean) as TouchKeySpec[];
    const tag = `grid:${ctl.id}:${item.id}`;
    arb.pressSpecsOrdered(fallback, tag);
    schedulePulseRelease(tag, 45);
    if (ctl.extra.autoHide !== false) {
      setOpenGridId(null);
    }
  };

  const handlePillPointerDown = (e: ReactPointerEvent<HTMLDivElement>) => {
    e.stopPropagation();
    pillDragRef.current = {
      pointerId: e.pointerId,
      startX: e.clientX,
      startY: e.clientY,
      originX: pillPos.x,
      originY: pillPos.y,
      moved: false,
    };
  };

  const handlePillPointerMove = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = pillDragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    const rawDx = e.clientX - d.startX;
    const rawDy = e.clientY - d.startY;
    if (!d.moved && Math.hypot(rawDx, rawDy) > 6) {
      d.moved = true;
      capturePointerSafe(e.currentTarget, e.pointerId);
    }
    if (!d.moved) return;
    const { dx, dy } = computeToggleMoveDelta(rawDx, rawDy, cssRotRef.current);
    const nx = Math.min(0.92, Math.max(0.08, d.originX + dx / Math.max(1, bounds.width)));
    const ny = Math.min(0.9, Math.max(0.06, d.originY + dy / Math.max(1, bounds.height)));
    setPillPos({ x: nx, y: ny });
  };

  const handlePillPointerUp = (e: ReactPointerEvent<HTMLDivElement>) => {
    const d = pillDragRef.current;
    if (!d || d.pointerId !== e.pointerId) return;
    if (d.moved) {
      suppressPillClickUntilRef.current = performance.now() + 240;
    }
    pillDragRef.current = null;
  };

  if (!visible) return null;

  const vc = plan.viewportControl;
  const hasLeftHalfCapture = plan.controls.some(
    (c) => c.visible && c.extra.captureHalf === "left"
  );
  const hasRightHalfCapture = plan.controls.some(
    (c) => c.visible && c.extra.captureHalf === "right"
  );
  const vcFullActive = vc.enabled && vc.zone === "full";
  const leftZoneCameraDrag = vc.enabled && vc.zone === "left_half";
  const rightZoneCameraDrag = vc.enabled && vc.zone === "right_half";
  const mountLeftZone =
    !vcFullActive && (leftZoneCameraDrag || hasLeftHalfCapture || (vc.enabled && vc.forbidDirectTouch));
  const mountRightZone =
    !vcFullActive && (rightZoneCameraDrag || hasRightHalfCapture || (vc.enabled && vc.forbidDirectTouch));
  const viewportZoneStyle = (zone: "full" | "left_half" | "right_half") => ({
    top: viewportZoneBounds.top,
    left:
      viewportZoneBounds.left +
      (zone === "right_half" ? viewportZoneBounds.width / 2 : 0),
    width: zone === "full" ? viewportZoneBounds.width : viewportZoneBounds.width / 2,
    height: viewportZoneBounds.height,
    right: "auto" as const,
    bottom: "auto" as const,
  });
  const openGridControl = openGridId
    ? plan.controls.find((c) => c.id === openGridId && c.visible) ?? null
    : null;

  return (
    <div ref={overlayRootRef} className="kr-tkm-overlay-root" data-touch-keymap-overlay="1">
      {/* Camera / Half-Screen Capture / Direct-Touch-Shield backing layers */}
      {controlsVisible && vcFullActive && (
        <div
          className="kr-tkm-viewport-zone kr-kuku-floating-ctl zone-full"
          style={viewportZoneStyle("full")}
          onPointerDown={(e) => handleViewportZonePointerDown(e, true)}
          onPointerMove={handleViewportZonePointerMove}
          onPointerUp={handleViewportZonePointerUp}
          onPointerCancel={handleViewportZonePointerUp}
          onLostPointerCapture={handleViewportZonePointerUp}
          onContextMenu={(e) => e.preventDefault()}
        />
      )}
      {controlsVisible && mountLeftZone && (
        <div
          className="kr-tkm-viewport-zone kr-kuku-floating-ctl zone-left_half"
          style={viewportZoneStyle("left_half")}
          onPointerDown={(e) => handleViewportZonePointerDown(e, leftZoneCameraDrag)}
          onPointerMove={handleViewportZonePointerMove}
          onPointerUp={handleViewportZonePointerUp}
          onPointerCancel={handleViewportZonePointerUp}
          onLostPointerCapture={handleViewportZonePointerUp}
          onContextMenu={(e) => e.preventDefault()}
        />
      )}
      {controlsVisible && mountRightZone && (
        <div
          className="kr-tkm-viewport-zone kr-kuku-floating-ctl zone-right_half"
          style={viewportZoneStyle("right_half")}
          onPointerDown={(e) => handleViewportZonePointerDown(e, rightZoneCameraDrag)}
          onPointerMove={handleViewportZonePointerMove}
          onPointerUp={handleViewportZonePointerUp}
          onPointerCancel={handleViewportZonePointerUp}
          onLostPointerCapture={handleViewportZonePointerUp}
          onContextMenu={(e) => e.preventDefault()}
        />
      )}

      {/* Virtual Controls Layer */}
      {controlsVisible &&
        plan.controls.map((ctl) => {
          if (!ctl.visible) return null;
          const r = computeControlRadiusPx(ctl.kind, ctl.rate, globalScale);
          const rawPos = controlPercentToPx(ctl.position, bounds);
          const clamped = clampControlCenter(rawPos.x, rawPos.y, r, bounds);
          const opacity = ctl.alpha ?? globalOpacity;
          const isActive = Boolean(activeIds[ctl.id]);
          const isLocked = Boolean(lockedIds[ctl.id]);
          const fontSize = Math.max(10, Math.min(18, Math.round(r * 0.38)));

          if (ctl.kind === "dpad_stick") {
            const deadPct = ctl.extra.deadzonePercent ?? 16;
            const mask = stickMasks[ctl.id] ?? 0;
            const stickLabels = parseStickFourKeys(ctl.label);
            return (
              <div
                key={ctl.id}
                className={`kr-tkm-control kr-tkm-stick kr-kuku-floating-ctl${isActive ? " active" : ""}`}
                style={{
                  left: clamped.x,
                  top: clamped.y,
                  width: r * 2,
                  height: r * 2,
                  opacity,
                }}
                onPointerDown={(e) => handleControlPointerDown(e, ctl)}
                onPointerMove={(e) => {
                  e.stopPropagation();
                  handleControlMove(e.pointerId, e.clientX, e.clientY);
                }}
                onPointerUp={(e) => {
                  e.stopPropagation();
                  handleControlUp(e.pointerId);
                }}
                onPointerCancel={(e) => {
                  e.stopPropagation();
                  handleControlUp(e.pointerId);
                }}
                onLostPointerCapture={(e) => {
                  e.stopPropagation();
                  handleControlUp(e.pointerId);
                }}
                onContextMenu={(e) => e.preventDefault()}
              >
                <div
                  className="kr-tkm-stick-deadzone"
                  style={{ width: `${deadPct * 2}%`, height: `${deadPct * 2}%` }}
                />
                <span className={`kr-tkm-stick-dir up${(mask & 0b0001) !== 0 ? " active" : ""}`}>
                  {stickLabels[0].shortLabel}
                </span>
                <span className={`kr-tkm-stick-dir left${(mask & 0b0010) !== 0 ? " active" : ""}`}>
                  {stickLabels[1].shortLabel}
                </span>
                <span className={`kr-tkm-stick-dir down${(mask & 0b0100) !== 0 ? " active" : ""}`}>
                  {stickLabels[2].shortLabel}
                </span>
                <span className={`kr-tkm-stick-dir right${(mask & 0b1000) !== 0 ? " active" : ""}`}>
                  {stickLabels[3].shortLabel}
                </span>
                <div
                  ref={(el) => {
                    if (el) {
                      stickThumbRefs.current.set(ctl.id, el);
                    } else {
                      stickThumbRefs.current.delete(ctl.id);
                    }
                  }}
                  className="kr-tkm-stick-thumb"
                />
              </div>
            );
          }

          const progress = macroProgress[ctl.id];
          const ringR = r + 2;
          const circumference = 2 * Math.PI * ringR;
          const radialOpen = radialState?.controlId === ctl.id;
          const radialItems = ctl.subItems ?? [];
          const radialCount = Math.max(
            2,
            Math.min(8, ctl.extra.sectorCount ?? Math.max(2, radialItems.length))
          );

          return (
            <div key={ctl.id}>
              <div
                className={`kr-tkm-control kr-tkm-btn kr-tkm-btn-kind-${ctl.kind} kr-kuku-floating-ctl${isActive ? " active" : ""}${isLocked ? " locked" : ""}`}
                style={{
                  left: clamped.x,
                  top: clamped.y,
                  width: r * 2,
                  height: r * 2,
                  opacity,
                  fontSize,
                }}
                onPointerDown={(e) => handleControlPointerDown(e, ctl)}
                onPointerMove={(e) => {
                  e.stopPropagation();
                  handleControlMove(e.pointerId, e.clientX, e.clientY);
                }}
                onPointerUp={(e) => {
                  e.stopPropagation();
                  handleControlUp(e.pointerId);
                }}
                onPointerCancel={(e) => {
                  e.stopPropagation();
                  handleControlUp(e.pointerId);
                }}
                onLostPointerCapture={(e) => {
                  e.stopPropagation();
                  handleControlUp(e.pointerId);
                }}
                onContextMenu={(e) => e.preventDefault()}
              >
                {renderTouchControlVisual(ctl, isMacTarget)}
                {ctl.extra.pressAndLock && isLocked && (
                  <span className="kr-tkm-btn-subbadge" aria-hidden="true">
                    <Lock size={9} />
                  </span>
                )}
                {ctl.extra.pressCanBeDragged && (
                  <span className="kr-tkm-btn-dragbadge" aria-hidden="true" />
                )}
                {progress !== undefined && (
                  <svg
                    className="kr-tkm-macro-ring"
                    viewBox={`0 0 ${(ringR + 4) * 2} ${(ringR + 4) * 2}`}
                    aria-hidden="true"
                  >
                    <circle
                      cx={ringR + 4}
                      cy={ringR + 4}
                      r={ringR}
                      fill="none"
                      stroke="var(--accent-bright, #60a5fa)"
                      strokeWidth="3"
                      strokeDasharray={circumference}
                      strokeDashoffset={circumference * (1 - progress)}
                    />
                  </svg>
                )}
              </div>

              {/* Radial Menu Sector Fan */}
              {ctl.kind === "radial_menu" && radialOpen && radialItems.length > 0 && (
                <div
                  className="kr-tkm-radial-fan"
                  style={{ left: clamped.x, top: clamped.y }}
                >
                  {radialItems.slice(0, radialCount).map((item, idx) => {
                    const angleRad = ((idx * 360) / radialCount - 90) * (Math.PI / 180);
                    const orbit = r + 44;
                    const ix = Math.cos(angleRad) * orbit;
                    const iy = Math.sin(angleRad) * orbit;
                    return (
                      <div
                        key={item.id}
                        className={`kr-tkm-radial-item${radialState?.activeIndex === idx ? " active" : ""}`}
                        style={{ left: ix, top: iy }}
                      >
                        {item.displayName || formatKeyBindingDisplay(item.label, isMacTarget)}
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          );
        })}

      {/* Expanded Grid Menu Panel + Click-Away Backdrop */}
      {controlsVisible && openGridControl && (() => {
        const anchor = controlPercentToPx(openGridControl.position, bounds);
        const minL = bounds.safeLeft + 12;
        const maxL = Math.max(minL, bounds.width - bounds.safeRight - 180);
        const minT = bounds.safeTop + 12;
        const maxT = Math.max(minT, bounds.height - bounds.safeBottom - 130);
        const left = Math.min(Math.max(minL, anchor.x - 84), maxL);
        const top = Math.min(Math.max(minT, anchor.y - 110), maxT);
        return (
          <>
            <div
              className="kr-tkm-grid-backdrop"
              onPointerDown={(e) => {
                e.stopPropagation();
                setOpenGridId(null);
              }}
            />
            <div
              className="kr-tkm-grid-panel kr-kuku-floating-ctl"
              style={{ left, top }}
              onPointerDown={(e) => e.stopPropagation()}
            >
              {(openGridControl.subItems ?? []).map((item) => (
                <button
                  key={item.id}
                  type="button"
                  className="kr-tkm-grid-cell"
                  onClick={() => handleGridItemTap(item, openGridControl)}
                >
                  {item.displayName || formatKeyBindingDisplay(item.label, isMacTarget)}
                </button>
              ))}
            </div>
          </>
        );
      })()}

      {/* Preview Mode Live Telemetry Pill */}
      {previewMode && (
        <div className="kr-tkm-preview-hud">
          <span>{t("touchKeymap.previewActive")}</span>
          {previewEventLog && (
            <span style={{ color: "#93c5fd", fontFamily: "monospace" }}>{previewEventLog}</span>
          )}
        </div>
      )}

      {/* Draggable Quick-Control Floating Pill */}
      {!previewMode && !inputSuspended && (
        <div
          className="kr-tkm-hud-pill kr-kuku-floating-ctl"
          style={{
            left: `${pillPos.x * 100}%`,
            top: `${pillPos.y * 100}%`,
            transform: "translate(-50%, -50%)",
          }}
          onPointerDown={handlePillPointerDown}
          onPointerMove={handlePillPointerMove}
          onPointerUp={handlePillPointerUp}
          onPointerCancel={handlePillPointerUp}
        >
          {onToggleControlsVisible && (
            <button
              type="button"
              className={`kr-tkm-hud-pill-btn${controlsVisible ? " active" : ""}`}
              title={t("touchKeymap.toggleVisibility")}
              aria-label={t("touchKeymap.toggleVisibility")}
              onClick={(e) => {
                e.stopPropagation();
                if (performance.now() < suppressPillClickUntilRef.current) return;
                onToggleControlsVisible();
              }}
            >
              {controlsVisible ? <Eye size={14} /> : <EyeOff size={14} />}
            </button>
          )}
          {onOpenEditor && (
            <button
              type="button"
              className="kr-tkm-hud-pill-btn"
              title={t("touchKeymap.editLayout")}
              aria-label={t("touchKeymap.editLayout")}
              onClick={(e) => {
                e.stopPropagation();
                if (performance.now() < suppressPillClickUntilRef.current) return;
                onOpenEditor();
              }}
            >
              <Pencil size={13} />
            </button>
          )}
          {onOpenPlans && (
            <button
              type="button"
              className="kr-tkm-hud-pill-btn"
              title={t("touchKeymap.plansAndShare")}
              aria-label={t("touchKeymap.plansAndShare")}
              onClick={(e) => {
                e.stopPropagation();
                if (performance.now() < suppressPillClickUntilRef.current) return;
                onOpenPlans();
              }}
            >
              <Layers size={13} />
            </button>
          )}
        </div>
      )}
    </div>
  );
}
