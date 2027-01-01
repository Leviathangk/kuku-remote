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
  CROSS_DEADZONE_PX,
  CROSS_PAD_SIZE_PX,
  CROSS_PUCK_MAX_RADIUS_PX,
  CURSOR_TIP_OFFSET_X_PX,
  CURSOR_TIP_OFFSET_Y_PX,
  DEFAULT_TOUCH_VMOUSE_LAYOUT,
  DIRECT_WHEEL_DRAG_SLOP_PX,
  MOUSE_BODY_HEIGHT_PX,
  MOUSE_BODY_WIDTH_PX,
  SILENT_FAB_SIZE_PX,
  TOUCH_VMOUSE_ENABLED_KEY,
  TOUCH_VMOUSE_LAYOUT_KEY,
  VIRTUAL_MOUSE_DPI_PRESETS,
  WHEEL_CROSS_DRAG_SLOP_PX,
  WHEEL_CROSS_TICK_MS,
  clampExpandedMousePos,
  clampMousePanelPos,
  clampMouseToVideo,
  clampSilentButtonPos,
  computeDirectWheelDragDelta,
  computePalmQuickDragDelta,
  computeToggleMoveDelta,
  computeVirtualMouseEdgePan,
  computeWheelCrossFrameStep,
  computeWheelCrossPadOffset,
  computeWheelCrossVector,
  cycleVirtualMouseDpi,
  expandedMousePosToRatio,
  formatVirtualMouseDpiLabel,
  loadTouchVirtualMouseEnabled,
  loadTouchVirtualMouseLayout,
  ratioToExpandedMousePos,
  ratioToSilentButtonPos,
  resetZoom1EdgePan,
  resolveCursorTipClientPoint,
  resolveCursorTipRemoteNorm,
  resolveSilentFabBounds,
  resolveWheelCrossLocalPoint,
  saveTouchVirtualMouseEnabled,
  saveTouchVirtualMouseLayout,
  silentButtonPosToRatio,
  type TouchVirtualMouseSavedLayout,
  type VirtualMouseContainerBounds,
  type VirtualMouseRect,
} from "./touchVirtualMouseEngine.ts";
import {
  DESKTOP_TOUCH_MODE_KEY,
  autoPanForCursor,
  clampViewport,
  clientToRemoteNorm,
  computePointerAccelerationGain,
  computeTrackpadDelta,
  isViewportPannable,
  loadDesktopTouchMode,
  normalizeDesktopWheel,
  panViewportByPixels,
  panViewportToRevealPoint,
  projectStagePointToRemoteNorm,
  saveDesktopTouchMode,
  settleTouchViewport,
  type ViewportTransform,
} from "./kukuDesktopInput.ts";
import {
  DEFAULT_STAGE_SHORTCUT_PREFS,
  STAGE_PREFS_STORAGE_KEY,
  loadStageShortcutPreferences,
  normalizeImeShortcutBarMode,
  normalizeMobileStageOrientationMode,
  resolveDesiredMobileStageOrientation,
  saveStageShortcutPreferences,
  shouldShowMobileImeShortcutBar,
} from "./stageViewportPreferences.ts";

function makeRect(left: number, top: number, width: number, height: number): VirtualMouseRect {
  return {
    left,
    top,
    width,
    height,
    right: left + width,
    bottom: top + height,
  };
}

function assertApprox(actual: number, expected: number, eps = 1e-4, msg?: string): void {
  assert.ok(
    Math.abs(actual - expected) <= eps,
    `${msg ?? "assertApprox"}: expected ${actual} to be within ${eps} of ${expected}`
  );
}

describe("touchVirtualMouseEngine - clamping & safe areas", () => {
  it("clamps silent FAB clear of safe areas, portrait bottom bar, and landscape right rail", () => {
    const portraitBounds: VirtualMouseContainerBounds = {
      wrapWidth: 390,
      wrapHeight: 844,
      safeLeft: 0,
      safeTop: 47,
      safeRight: 0,
      safeBottom: 34,
      rightRailWidth: 0,
      bottomBarHeight: 54,
    };
    const topLeft = clampSilentButtonPos(-50, -20, portraitBounds);
    assert.equal(topLeft.leftPx, 6);
    assert.equal(topLeft.topPx, 47 + 6);

    const bottomRight = clampSilentButtonPos(999, 999, portraitBounds);
    assert.equal(bottomRight.leftPx, 390 - SILENT_FAB_SIZE_PX - 6);
    assert.equal(bottomRight.topPx, 844 - 34 - 54 - SILENT_FAB_SIZE_PX - 6);

    const landscapeBounds: VirtualMouseContainerBounds = {
      wrapWidth: 844,
      wrapHeight: 390,
      safeLeft: 44,
      safeTop: 0,
      safeRight: 44,
      safeBottom: 21,
      rightRailWidth: 68,
      bottomBarHeight: 0,
    };
    const lsMin = clampSilentButtonPos(0, 0, landscapeBounds);
    assert.equal(lsMin.leftPx, 44 + 6);
    assert.equal(lsMin.topPx, 6);

    const lsMax = clampSilentButtonPos(2000, 2000, landscapeBounds);
    assert.equal(lsMax.leftPx, 844 - 44 - 68 - SILENT_FAB_SIZE_PX - 6);
    assert.equal(lsMax.topPx, 390 - 21 - SILENT_FAB_SIZE_PX - 6);
  });

  it("clamps expanded mouse tip inside safe edges while allowing body overhang to reach right/bottom", () => {
    const zeroSafeBounds: VirtualMouseContainerBounds = {
      wrapWidth: 390,
      wrapHeight: 844,
      safeLeft: 0,
      safeTop: 0,
      safeRight: 0,
      safeBottom: 0,
      rightRailWidth: 0,
      bottomBarHeight: 54,
    };
    const minClamped = clampExpandedMousePos(-100, -100, zeroSafeBounds);
    // Body stays >= 26px from left and >= 2px from top (100% inside glass),
    // while cursor tip (left - 26, top - 2) reaches exact (0, 0).
    assert.equal(minClamped.leftPx, Math.abs(CURSOR_TIP_OFFSET_X_PX));
    assert.equal(minClamped.topPx, Math.abs(CURSOR_TIP_OFFSET_Y_PX));
    assert.equal(minClamped.leftPx + CURSOR_TIP_OFFSET_X_PX, 0);
    assert.equal(minClamped.topPx + CURSOR_TIP_OFFSET_Y_PX, 0);

    const maxClamped = clampExpandedMousePos(999, 999, zeroSafeBounds);
    assert.equal(maxClamped.leftPx + CURSOR_TIP_OFFSET_X_PX, zeroSafeBounds.wrapWidth);
    assert.equal(maxClamped.topPx + CURSOR_TIP_OFFSET_Y_PX, zeroSafeBounds.wrapHeight);

    const cutoutLandscapeBounds: VirtualMouseContainerBounds = {
      wrapWidth: 844,
      wrapHeight: 390,
      safeLeft: 47,
      safeTop: 0,
      safeRight: 47,
      safeBottom: 21,
      rightRailWidth: 68,
      bottomBarHeight: 0,
    };
    const cutoutMin = clampExpandedMousePos(0, 0, cutoutLandscapeBounds);
    assert.ok(cutoutMin.leftPx >= cutoutLandscapeBounds.safeLeft);
    assert.equal(cutoutMin.leftPx + CURSOR_TIP_OFFSET_X_PX, 47);

    const cutoutMax = clampExpandedMousePos(2000, 2000, cutoutLandscapeBounds);
    assert.equal(
      cutoutMax.leftPx + CURSOR_TIP_OFFSET_X_PX,
      cutoutLandscapeBounds.wrapWidth - cutoutLandscapeBounds.safeRight
    );
    assert.equal(
      cutoutMax.topPx + CURSOR_TIP_OFFSET_Y_PX,
      cutoutLandscapeBounds.wrapHeight - cutoutLandscapeBounds.safeBottom
    );
  });
});

describe("touchVirtualMouseEngine - cursor tip projection (1x, 3x, and cssRotated90)", () => {
  it("projects cursor tip accurately at 1.0x and 3.0x zoom when cssRotated90 = false", () => {
    const wrapRect = makeRect(0, 0, 800, 450);
    const stageRect = makeRect(0, 0, 800, 450);
    const vp1: ViewportTransform = { zoom: 1, panX: 0, panY: 0 };

    // Tip at (400, 225) => body at (426, 227)
    const centerNorm = resolveCursorTipRemoteNorm(
      400 - CURSOR_TIP_OFFSET_X_PX,
      225 - CURSOR_TIP_OFFSET_Y_PX,
      wrapRect,
      stageRect,
      vp1,
      false
    );
    assertApprox(centerNorm.nx, 0.5);
    assertApprox(centerNorm.ny, 0.5);

    // At 3.0x zoom with panX = -0.1, panY = 0.05:
    // Tip at sx = 0.25 (200px), sy = 0.75 (337.5px)
    // nx = 0.5 + (0.25 - 0.5)/3 - (-0.1) = 0.5 - 0.083333 + 0.1 = 0.516667
    // ny = 0.5 + (0.75 - 0.5)/3 - 0.05 = 0.5 + 0.083333 - 0.05 = 0.533333
    const vp3: ViewportTransform = { zoom: 3, panX: -0.1, panY: 0.05 };
    const zoomedNorm = resolveCursorTipRemoteNorm(
      200 - CURSOR_TIP_OFFSET_X_PX,
      337.5 - CURSOR_TIP_OFFSET_Y_PX,
      wrapRect,
      stageRect,
      vp3,
      false
    );
    assertApprox(zoomedNorm.nx, 0.5 + (0.25 - 0.5) / 3 + 0.1);
    assertApprox(zoomedNorm.ny, 0.5 + (0.75 - 0.5) / 3 - 0.05);
  });

  it("projects cursor tip identically under cssRotated90 = true clockwise stage rotation", () => {
    // Physical portrait screen 390x844 rotated 90deg clockwise so local stageWrap is 844x390.
    // Under rotate(90deg), wrapRect in client coords has width=390, height=844!
    // Suppose local stageBox is 692x390 centered horizontally in local 844x390 (localStageLeft = 76, localStageTop = 0).
    // In rotated client coords: stageRect.top = wrapRect.top + 76 = 76, stageRect.height = 692,
    // stageRect.right = wrapRect.right - 0 = 390, stageRect.width = 390.
    const wrapRect = makeRect(0, 0, 390, 844);
    const stageRect = makeRect(0, 76, 390, 692);

    // Pick local tip at 25% of localStageWidth (76 + 0.25 * 692 = 249) and 80% of localStageHeight (0.8 * 390 = 312).
    const bodyLeft = 249 - CURSOR_TIP_OFFSET_X_PX;
    const bodyTop = 312 - CURSOR_TIP_OFFSET_Y_PX;

    const tipClient = resolveCursorTipClientPoint(bodyLeft, bodyTop, wrapRect, true);
    assertApprox(tipClient.clientX, 390 - 312);
    assertApprox(tipClient.clientY, 249);

    const vp1: ViewportTransform = { zoom: 1, panX: 0, panY: 0 };
    const norm1 = resolveCursorTipRemoteNorm(bodyLeft, bodyTop, wrapRect, stageRect, vp1, true);
    assertApprox(norm1.nx, 0.25);
    assertApprox(norm1.ny, 0.8);

    const vp3: ViewportTransform = { zoom: 3, panX: 0.12, panY: -0.08 };
    const norm3 = resolveCursorTipRemoteNorm(bodyLeft, bodyTop, wrapRect, stageRect, vp3, true);
    assertApprox(norm3.nx, 0.5 + (0.25 - 0.5) / 3 - 0.12);
    assertApprox(norm3.ny, 0.5 + (0.8 - 0.5) / 3 + 0.08);
  });

  it("projects cursor tip identically under cssRotated90 = -90 counter-clockwise stage rotation", () => {
    // Physical portrait screen 390x844 rotated -90deg CCW so local stageWrap is 844x390.
    // Under rotate(-90deg), localX maps along screen -Y from wrapRect.bottom (844),
    // and localY maps along screen +X from wrapRect.left (0).
    // Local stageBox 692x390 centered horizontally in local 844x390 (localStageLeft = 76, localStageTop = 0):
    // stageRect.bottom = wrapRect.bottom - 76 = 768, stageRect.top = 768 - 692 = 76,
    // stageRect.left = 0, stageRect.width = 390, stageRect.height = 692.
    const wrapRect = makeRect(0, 0, 390, 844);
    const stageRect = makeRect(0, 76, 390, 692);

    const bodyLeft = 249 - CURSOR_TIP_OFFSET_X_PX;
    const bodyTop = 312 - CURSOR_TIP_OFFSET_Y_PX;

    const tipClient = resolveCursorTipClientPoint(bodyLeft, bodyTop, wrapRect, -90);
    assertApprox(tipClient.clientX, 312);
    assertApprox(tipClient.clientY, 844 - 249);

    const vp1: ViewportTransform = { zoom: 1, panX: 0, panY: 0 };
    const norm1 = resolveCursorTipRemoteNorm(bodyLeft, bodyTop, wrapRect, stageRect, vp1, -90);
    assertApprox(norm1.nx, 0.25);
    assertApprox(norm1.ny, 0.8);

    const vp3: ViewportTransform = { zoom: 3, panX: 0.12, panY: -0.08 };
    const norm3 = resolveCursorTipRemoteNorm(bodyLeft, bodyTop, wrapRect, stageRect, vp3, -90);
    assertApprox(norm3.nx, 0.5 + (0.25 - 0.5) / 3 - 0.12);
    assertApprox(norm3.ny, 0.5 + (0.8 - 0.5) / 3 + 0.08);
  });

  it("projects cursor tip and drag deltas cleanly under 180deg upside-down rotation", () => {
    const wrapRect = makeRect(0, 0, 800, 450);
    const stageRect = makeRect(0, 0, 800, 450);
    const bodyLeft = 200 - CURSOR_TIP_OFFSET_X_PX;
    const bodyTop = 90 - CURSOR_TIP_OFFSET_Y_PX;

    const tipClient = resolveCursorTipClientPoint(bodyLeft, bodyTop, wrapRect, 180);
    assertApprox(tipClient.clientX, 600);
    assertApprox(tipClient.clientY, 360);

    const vp1: ViewportTransform = { zoom: 1, panX: 0, panY: 0 };
    const norm1 = resolveCursorTipRemoteNorm(bodyLeft, bodyTop, wrapRect, stageRect, vp1, 180);
    assertApprox(norm1.nx, 0.25);
    assertApprox(norm1.ny, 0.2);

    assert.deepEqual(computeToggleMoveDelta(14, -9, 180), { dx: -14, dy: 9 });
    const panned180 = panViewportByPixels({ zoom: 2, panX: 0, panY: 0 }, 80, -45, 800, 450, 800, 450, 180);
    assertApprox(panned180.panX, -0.05);
    assertApprox(panned180.panY, 0.05);
  });
});

describe("touchVirtualMouseEngine - full [0..1]x[0..1] corner reachability via computeVirtualMouseEdgePan", () => {
  function verifyAllFourCornersReachable(
    bounds: VirtualMouseContainerBounds,
    wrapRect: VirtualMouseRect,
    stageRect: VirtualMouseRect,
    initialZoom: number,
    cssRotated90: boolean | 0 | 90 | -90
  ): void {
    const targets: Array<{ label: string; tx: 0 | 1; ty: 0 | 1; pushX: number; pushY: number }> = [
      { label: "top-left (0,0)", tx: 0, ty: 0, pushX: -4800, pushY: -4800 },
      { label: "top-right (1,0)", tx: 1, ty: 0, pushX: 4800, pushY: -4800 },
      { label: "bottom-left (0,1)", tx: 0, ty: 1, pushX: -4800, pushY: 4800 },
      { label: "bottom-right (1,1)", tx: 1, ty: 1, pushX: 4800, pushY: 4800 },
    ];

    let vp: ViewportTransform = { zoom: initialZoom, panX: 0, panY: 0 };
    let pos = clampExpandedMousePos(bounds.wrapWidth * 0.5, bounds.wrapHeight * 0.5, bounds);

    for (const corner of targets) {
      const rawLeft = pos.leftPx + corner.pushX;
      const rawTop = pos.topPx + corner.pushY;
      const clamped = clampExpandedMousePos(rawLeft, rawTop, bounds);

      assert.ok(
        clamped.leftPx + CURSOR_TIP_OFFSET_X_PX >= bounds.safeLeft,
        `${corner.label}: tip X < safeLeft`
      );
      assert.ok(
        clamped.topPx + CURSOR_TIP_OFFSET_Y_PX >= bounds.safeTop,
        `${corner.label}: tip Y < safeTop`
      );
      assert.ok(
        clamped.leftPx + CURSOR_TIP_OFFSET_X_PX <= bounds.wrapWidth - bounds.safeRight,
        `${corner.label}: tip X > wrapWidth - safeRight`
      );
      assert.ok(
        clamped.topPx + CURSOR_TIP_OFFSET_Y_PX <= bounds.wrapHeight - bounds.safeBottom,
        `${corner.label}: tip Y > wrapHeight - safeBottom`
      );

      vp = computeVirtualMouseEdgePan({
        bodyLeftPx: clamped.leftPx,
        bodyTopPx: clamped.topPx,
        overflowDxPx: rawLeft - clamped.leftPx,
        overflowDyPx: rawTop - clamped.topPx,
        viewport: vp,
        bounds,
        wrapRect,
        stageRect,
        cssRotated90,
      });
      pos = clamped;

      if (initialZoom <= 1.005) {
        assert.equal(vp.zoom, 1, `${corner.label}: zoom=1 stays 1`);
        assert.equal(vp.panX, 0, `${corner.label}: zoom=1 panX stays 0`);
        assert.equal(vp.panY, 0, `${corner.label}: zoom=1 panY stays 0`);
      } else {
        const zoomBound = (initialZoom - 1) / (2 * initialZoom);
        assert.ok(
          Math.abs(vp.panX) <= zoomBound + 1e-6,
          `${corner.label}: panX ${vp.panX} exceeds zoomBound ${zoomBound}`
        );
        assert.ok(
          Math.abs(vp.panY) <= zoomBound + 1e-6,
          `${corner.label}: panY ${vp.panY} exceeds zoomBound ${zoomBound}`
        );
      }

      const norm = resolveCursorTipRemoteNorm(
        pos.leftPx,
        pos.topPx,
        wrapRect,
        stageRect,
        vp,
        cssRotated90
      );
      assertApprox(norm.nx, corner.tx, 1e-4, `${corner.label} nx`);
      assertApprox(norm.ny, corner.ty, 1e-4, `${corner.label} ny`);
    }
  }

  it("reaches all 4 corners (0,0), (1,0), (0,1), (1,1) in landscape with panX===0,panY===0 at 1.0x and no black-void overpan at 3.0x", () => {
    const bounds: VirtualMouseContainerBounds = {
      wrapWidth: 844,
      wrapHeight: 390,
      safeLeft: 47,
      safeTop: 0,
      safeRight: 47,
      safeBottom: 21,
      rightRailWidth: 68,
      bottomBarHeight: 0,
    };
    const wrapRect = makeRect(0, 0, 844, 390);
    // Stage fits inside safe-area insets [47..797] x [0..369]
    const stageRect = makeRect(47, 0, 750, 369);

    verifyAllFourCornersReachable(bounds, wrapRect, stageRect, 1.0, false);
    verifyAllFourCornersReachable(bounds, wrapRect, stageRect, 3.0, false);
  });

  it("prevents panX/panY divergence at all 4 edges when zoomed (regression for sign-inversion bug)", () => {
    const bounds: VirtualMouseContainerBounds = {
      wrapWidth: 800,
      wrapHeight: 450,
      safeLeft: 0,
      safeTop: 0,
      safeRight: 0,
      safeBottom: 0,
      rightRailWidth: 0,
      bottomBarHeight: 0,
    };
    const wrapRect = makeRect(0, 0, 800, 450);
    const stageRect = makeRect(0, 0, 800, 450);
    const zoom = 3.0;
    const zoomBound = (zoom - 1) / (2 * zoom);

    // Seed an over-panned state beyond right/bottom and verify edge pan pulls back to [-zoomBound, +zoomBound]
    const pullFromRightBottom = computeVirtualMouseEdgePan({
      bodyLeftPx: 800 + Math.abs(CURSOR_TIP_OFFSET_X_PX),
      bodyTopPx: 450 + Math.abs(CURSOR_TIP_OFFSET_Y_PX),
      overflowDxPx: 10,
      overflowDyPx: 10,
      viewport: { zoom, panX: -0.45, panY: -0.45 },
      bounds,
      wrapRect,
      stageRect,
      cssRotated90: false,
    });
    assertApprox(pullFromRightBottom.panX, -zoomBound, 1e-6, "right edge clamped without divergence");
    assertApprox(pullFromRightBottom.panY, -zoomBound, 1e-6, "bottom edge clamped without divergence");

    // Seed an over-panned state beyond top/left and verify edge pan pulls back to +zoomBound
    const pullFromLeftTop = computeVirtualMouseEdgePan({
      bodyLeftPx: Math.abs(CURSOR_TIP_OFFSET_X_PX),
      bodyTopPx: Math.abs(CURSOR_TIP_OFFSET_Y_PX),
      overflowDxPx: -10,
      overflowDyPx: -10,
      viewport: { zoom, panX: 0.45, panY: 0.45 },
      bounds,
      wrapRect,
      stageRect,
      cssRotated90: false,
    });
    assertApprox(pullFromLeftTop.panX, zoomBound, 1e-6, "left edge clamped without divergence");
    assertApprox(pullFromLeftTop.panY, zoomBound, 1e-6, "top edge clamped without divergence");
  });

  it("reaches all 4 corners in portrait letterboxed 16:9 stage and cssRotated90 = true mode", () => {
    const portraitBounds: VirtualMouseContainerBounds = {
      wrapWidth: 390,
      wrapHeight: 844,
      safeLeft: 0,
      safeTop: 47,
      safeRight: 0,
      safeBottom: 34,
      rightRailWidth: 0,
      bottomBarHeight: 54,
    };
    const portraitWrap = makeRect(0, 0, 390, 844);
    const portraitStage = makeRect(0, 312, 390, 220);
    verifyAllFourCornersReachable(portraitBounds, portraitWrap, portraitStage, 1.0, false);

    // Rotated 90deg clockwise landscape on 390x844 physical glass
    const rotatedBounds: VirtualMouseContainerBounds = {
      wrapWidth: 844,
      wrapHeight: 390,
      safeLeft: 34,
      safeTop: 0,
      safeRight: 47,
      safeBottom: 0,
      rightRailWidth: 68,
      bottomBarHeight: 0,
    };
    const rotatedWrap = makeRect(0, 0, 390, 844);
    const rotatedStage = makeRect(0, 76, 390, 692);
    verifyAllFourCornersReachable(rotatedBounds, rotatedWrap, rotatedStage, 1.0, true);
    verifyAllFourCornersReachable(rotatedBounds, rotatedWrap, rotatedStage, 3.0, true);
    verifyAllFourCornersReachable(rotatedBounds, rotatedWrap, rotatedStage, 1.0, -90);
    verifyAllFourCornersReachable(rotatedBounds, rotatedWrap, rotatedStage, 3.0, -90);
  });

  it("resets zoom=1 edge pan upon collapsing while preserving user pinch-zoom > 1.005", () => {
    assert.deepEqual(resetZoom1EdgePan({ zoom: 1, panX: -0.28, panY: -0.22 }), {
      zoom: 1,
      panX: 0,
      panY: 0,
    });
    const zoomed: ViewportTransform = { zoom: 2.4, panX: -0.31, panY: 0.18 };
    assert.deepEqual(resetZoom1EdgePan(zoomed), zoomed);

    // Cover-mode 1.0x overflow preserves pan within overflow bounds on reset and edge pan
    const coverWrap = makeRect(0, 0, 390, 844);
    const coverStage = makeRect(-555, 0, 1500, 844);
    const coverBounds: VirtualMouseContainerBounds = {
      wrapWidth: 390,
      wrapHeight: 844,
      safeLeft: 0,
      safeTop: 0,
      safeRight: 0,
      safeBottom: 0,
      rightRailWidth: 0,
      bottomBarHeight: 0,
    };
    assert.equal(isViewportPannable({ zoom: 1, panX: 0, panY: 0 }, 1500, 844, 390, 844), true);

    const pannedCover = panViewportByPixels(
      { zoom: 1, panX: 0, panY: 0 },
      300,
      0,
      1500,
      844,
      390,
      844
    );
    assertApprox(pannedCover.panX, 0.2, 1e-4, "cover 1x finger pan");
    assert.equal(pannedCover.panY, 0);

    const settledCover = settleTouchViewport(
      { zoom: 1, panX: 0.6, panY: 0.2 },
      1500,
      844,
      390,
      844,
      195,
      422,
      { left: 0, top: 0, right: 0, bottom: 0 }
    );
    assertApprox(settledCover.panX, (1500 - 390) / (2 * 1500), 1e-4, "cover settle clamps panX");
    assert.equal(settledCover.panY, 0);

    const edgePannedCover = computeVirtualMouseEdgePan({
      bodyLeftPx: Math.abs(CURSOR_TIP_OFFSET_X_PX),
      bodyTopPx: 422,
      overflowDxPx: -1200,
      overflowDyPx: 0,
      viewport: { zoom: 1, panX: 0, panY: 0 },
      bounds: coverBounds,
      wrapRect: coverWrap,
      stageRect: coverStage,
      cssRotated90: false,
    });
    assertApprox(edgePannedCover.panX, (1500 - 390) / (2 * 1500), 1e-4, "cover edge pan reaches left edge");

    const resetPreservedCover = resetZoom1EdgePan(
      { zoom: 1, panX: 0.25, panY: 0.1 },
      1500,
      844,
      390,
      844
    );
    assertApprox(resetPreservedCover.panX, 0.25, 1e-4, "resetZoom1EdgePan keeps cover overflow panX");
    assert.equal(resetPreservedCover.panY, 0);
  });
});

describe("touchVirtualMouseEngine - movement curves", () => {
  it("keeps computeToggleMoveDelta and computePalmQuickDragDelta strictly linear (no acceleration curve)", () => {
    assert.deepEqual(computeToggleMoveDelta(14, -9, false), { dx: 14, dy: -9 });
    assert.deepEqual(computeToggleMoveDelta(14, -9, true), { dx: -9, dy: -14 });
    assert.deepEqual(computeToggleMoveDelta(14, -9, -90), { dx: 9, dy: 14 });

    // Micro slow drag stays exact 1:1 at pointerSpeed = 1.0
    const micro = computePalmQuickDragDelta(0.6, 0.8, 1.0, false);
    assertApprox(micro.dx, 0.6);
    assertApprox(micro.dy, 0.8);

    // Strict linearity: f(2*d) === 2 * f(d) at any speed (no 1.85x non-linear boost)
    const d1 = computePalmQuickDragDelta(8, 6, 1.0, false);
    const d2 = computePalmQuickDragDelta(16, 12, 1.0, false);
    assertApprox(d1.dx, 8);
    assertApprox(d1.dy, 6);
    assertApprox(d2.dx, 2 * d1.dx);
    assertApprox(d2.dy, 2 * d1.dy);

    // Respects pointerSpeed clamping [0.4 .. 3.0] and cssRotated90 while preserving linearity
    const scaled1 = computePalmQuickDragDelta(5, -3, 1.5, false);
    const scaled2 = computePalmQuickDragDelta(10, -6, 1.5, false);
    assertApprox(scaled2.dx, 2 * scaled1.dx);
    assertApprox(scaled2.dy, 2 * scaled1.dy);

    const clampedHigh = computePalmQuickDragDelta(0, 25, 9.0, true);
    assertApprox(clampedHigh.dx, 25 * 3.0);
    assert.equal(clampedHigh.dy, 0);
  });
});

describe("touchVirtualMouseEngine - 4-way scroll cross D-pad physics", () => {
  it("enforces the wheel deadzone, dominant axis and wheelDx/wheelDy signs", () => {
    // Inside 5px deadzone -> zero scroll
    const dead = computeWheelCrossVector(3, -4, false);
    assert.equal(Math.hypot(dead.puckX, dead.puckY), CROSS_DEADZONE_PX);
    assert.equal(dead.wheelDx, 0);
    assert.equal(dead.wheelDy, 0);
    assert.equal(dead.activeDir, null);

    // Cardinal UP (puckY < 0) with 15deg horizontal wobble -> snaps pure vertical, wheelDy > 0, wheelDx === 0
    const upDegRad = (15 * Math.PI) / 180;
    const up = computeWheelCrossVector(Math.sin(upDegRad) * 28, -Math.cos(upDegRad) * 28, false);
    assert.equal(up.activeDir, "up");
    assert.equal(up.puckX, 0);
    assertApprox(up.puckY, -Math.cos(upDegRad) * 28);
    assert.equal(up.wheelDx, 0);
    assert.ok(up.wheelDy > 0, `expected up wheelDy ${up.wheelDy} > 0`);

    // Cardinal DOWN (puckY > 0) -> wheelDy < 0
    const down = computeWheelCrossVector(-4, 36, false);
    assert.equal(down.activeDir, "down");
    assert.equal(down.wheelDx, 0);
    assert.ok(down.wheelDy < 0, `expected down wheelDy ${down.wheelDy} < 0`);

    // Cardinal LEFT (puckX < 0) within 21deg -> snaps pure horizontal, wheelDx > 0, wheelDy === 0
    const leftRad = (21 * Math.PI) / 180;
    const left = computeWheelCrossVector(-Math.cos(leftRad) * 30, Math.sin(leftRad) * 30, false);
    assert.equal(left.activeDir, "left");
    assert.equal(left.puckY, 0);
    assert.ok(left.wheelDx > 0, `expected left wheelDx ${left.wheelDx} > 0`);
    assert.equal(left.wheelDy, 0);

    // Cardinal RIGHT (puckX > 0) -> wheelDx < 0, clamps radius to 36px
    const right = computeWheelCrossVector(80, 2, false);
    assert.equal(right.activeDir, "right");
    assert.equal(right.puckX, CROSS_PUCK_MAX_RADIUS_PX);
    assert.equal(right.puckY, 0);
    assertApprox(right.wheelDx, -120);
    assert.equal(right.wheelDy, 0);

    // An ambiguous first sample cannot choose a scroll axis.
    const diag = computeWheelCrossVector(24, -24, false);
    assert.equal(diag.activeDir, null);
    assert.equal(diag.wheelDx, 0);
    assert.equal(diag.wheelDy, 0);
    assert.ok(Math.hypot(diag.puckX, diag.puckY) <= CROSS_PUCK_MAX_RADIUS_PX + 1e-6);

    // Rotated +90deg: raw screen +X maps to local -Y (UP -> wheelDy > 0)
    const rotatedUp = computeWheelCrossVector(30, 0, true);
    assert.equal(rotatedUp.activeDir, "up");
    assert.ok(rotatedUp.wheelDy > 0);
    assert.equal(rotatedUp.wheelDx, 0);

    // Rotated -90deg: raw screen -X maps to local -Y (UP -> wheelDy > 0)
    const rotatedNeg90Up = computeWheelCrossVector(-30, 0, -90);
    assert.equal(rotatedNeg90Up.activeDir, "up");
    assert.ok(rotatedNeg90Up.wheelDy > 0);
    assert.equal(rotatedNeg90Up.wheelDx, 0);

    // Hysteresis preserves vertical axis when slight horizontal wobble crosses 45deg while |dy| > 8
    const lockedUp = computeWheelCrossVector(20, -18, false, up);
    assert.equal(lockedUp.activeDir, "up");
    assert.equal(lockedUp.puckX, 0);
    assert.equal(lockedUp.wheelDx, 0);
    assert.ok(lockedUp.wheelDy > 0);

    // Returning |dy| <= 8 allows switching to horizontal axis
    const switchedRight = computeWheelCrossVector(20, -6, false, up);
    assert.equal(switchedRight.activeDir, "right");
    assert.equal(switchedRight.puckY, 0);
    assert.ok(switchedRight.wheelDx < 0);
  });

  it("anchors cross pad offset on visible clamped panel and respects safe areas & right rail", () => {
    assert.equal(WHEEL_CROSS_DRAG_SLOP_PX, 4);
    assert.equal(WHEEL_CROSS_TICK_MS, 200);

    const portraitBounds: VirtualMouseContainerBounds = {
      wrapWidth: 390,
      wrapHeight: 844,
      safeLeft: 0,
      safeTop: 47,
      safeRight: 0,
      safeBottom: 34,
      rightRailWidth: 0,
      bottomBarHeight: 54,
    };
    // Centered mouse in open area: pad centers directly over 104x120 panel
    const centered = computeWheelCrossPadOffset(150, 300, portraitBounds);
    assert.equal(centered.left, (MOUSE_BODY_WIDTH_PX - CROSS_PAD_SIZE_PX) / 2);
    assert.equal(centered.top, (MOUSE_BODY_HEIGHT_PX - CROSS_PAD_SIZE_PX) / 2);

    // Overhanging logical mousePos at bottom-right tip (1, 1): pad stays clamped on visible panel
    const overhangMouseLeft = 390 + Math.abs(CURSOR_TIP_OFFSET_X_PX);
    const overhangMouseTop = 844 + Math.abs(CURSOR_TIP_OFFSET_Y_PX);
    const overhangOffset = computeWheelCrossPadOffset(
      overhangMouseLeft,
      overhangMouseTop,
      portraitBounds
    );
    const absLeft = overhangMouseLeft + overhangOffset.left;
    const absTop = overhangMouseTop + overhangOffset.top;
    assert.equal(absLeft, 390 - CROSS_PAD_SIZE_PX - 4);
    assert.equal(absTop, 844 - 34 - 54 - CROSS_PAD_SIZE_PX - 4);

    // Landscape with safe insets & right rail
    const landscapeBounds: VirtualMouseContainerBounds = {
      wrapWidth: 844,
      wrapHeight: 390,
      safeLeft: 44,
      safeTop: 0,
      safeRight: 44,
      safeBottom: 21,
      rightRailWidth: 68,
      bottomBarHeight: 0,
    };
    // Panel clamps to minLeft = 44 + 26 = 70, so idealLeft = 70 - 14 = 56 (>= minLeft 48);
    // idealTop = 2 - 6 = -4 clamps up to minTop = 4.
    const lsTopLeft = computeWheelCrossPadOffset(26, 2, landscapeBounds);
    assert.equal(26 + lsTopLeft.left, 56);
    assert.equal(2 + lsTopLeft.top, 4);

    const lsRight = computeWheelCrossPadOffset(800, 120, landscapeBounds);
    assert.equal(800 + lsRight.left, 844 - 44 - 68 - CROSS_PAD_SIZE_PX - 4);
  });

  it("accumulates refresh-rate-independent integer deltas identically at 60Hz and 120Hz", () => {
    const idleVec = computeWheelCrossVector(2, 2, false);
    assert.deepEqual(computeWheelCrossFrameStep(idleVec, 16.67, 0.5, -0.5), {
      emitDx: 0,
      emitDy: 0,
      nextCarryX: 0,
      nextCarryY: 0,
    });
    assert.deepEqual(computeWheelCrossFrameStep(computeWheelCrossVector(0, 36, false), Number.NaN, 0, 0), {
      emitDx: 0,
      emitDy: 0,
      nextCarryX: 0,
      nextCarryY: 0,
    });

    // Compare 1 second of steady gentle deflection (~12px down) across 60Hz, 120Hz, and dtMs clamping
    const gentleDown = computeWheelCrossVector(0, 12, false);
    let total60 = 0;
    let carry60 = 0;
    for (let i = 0; i < 60; i++) {
      const s = computeWheelCrossFrameStep(gentleDown, 1000 / 60, 0, carry60);
      assert.equal(s.emitDx, 0);
      assert.equal(Math.trunc(s.emitDy), s.emitDy);
      total60 += s.emitDy;
      carry60 = s.nextCarryY;
    }

    let total120 = 0;
    let carry120 = 0;
    for (let i = 0; i < 120; i++) {
      const s = computeWheelCrossFrameStep(gentleDown, 1000 / 120, 0, carry120);
      assert.equal(s.emitDx, 0);
      assert.equal(Math.trunc(s.emitDy), s.emitDy);
      total120 += s.emitDy;
      carry120 = s.nextCarryY;
    }
    assert.ok(Math.abs(total60 - total120) <= 1, `60Hz (${total60}) vs 120Hz (${total120}) should match`);
    assert.ok(total60 < -150, `expected negative cumulative scroll for down, got ${total60}`);

    // dtMs clamping to [4, 48]
    const fullRight = computeWheelCrossVector(36, 0, false);
    const clampedHigh = computeWheelCrossFrameStep(fullRight, 500, 0, 0);
    const exact48 = computeWheelCrossFrameStep(fullRight, 48, 0, 0);
    assert.deepEqual(clampedHigh, exact48);
    const clampedLow = computeWheelCrossFrameStep(fullRight, 0.5, 0, 0);
    const exact4 = computeWheelCrossFrameStep(fullRight, 4, 0, 0);
    assert.deepEqual(clampedLow, exact4);
  });

  it("resolves cross-pad pointer offsets cleanly across 0, 90, -90, and 180 CSS rotations", () => {
    const padRect = makeRect(100, 200, 132, 132); // center = (166, 266)
    assert.deepEqual(resolveWheelCrossLocalPoint(166 + 20, 266 - 10, padRect, 0), {
      localX: 20,
      localY: -10,
    });
    assert.deepEqual(resolveWheelCrossLocalPoint(166 + 20, 266 - 10, padRect, 90), {
      localX: -10,
      localY: -20,
    });
    assert.deepEqual(resolveWheelCrossLocalPoint(166 + 20, 266 - 10, padRect, true), {
      localX: -10,
      localY: -20,
    });
    assert.deepEqual(resolveWheelCrossLocalPoint(166 + 20, 266 - 10, padRect, -90), {
      localX: 10,
      localY: 20,
    });
    assert.deepEqual(resolveWheelCrossLocalPoint(166 + 20, 266 - 10, padRect, 180), {
      localX: -20,
      localY: 10,
    });
  });
});

describe("touchVirtualMouseEngine - persistence & normalized ratio round-trip", () => {
  it("persists enabled flag and portrait/landscape layout ratios safely", () => {
    const backing = new Map<string, string>();
    const mockStorage: Storage = {
      get length() {
        return backing.size;
      },
      clear() {
        backing.clear();
      },
      getItem(key: string) {
        return backing.has(key) ? (backing.get(key) ?? null) : null;
      },
      key(index: number) {
        return Array.from(backing.keys())[index] ?? null;
      },
      removeItem(key: string) {
        backing.delete(key);
      },
      setItem(key: string, value: string) {
        backing.set(key, value);
      },
    };
    const prevDescriptor = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    const winObj = (globalThis as unknown as { window?: Record<string, unknown> }).window;
    const prevWinDescriptor = winObj ? Object.getOwnPropertyDescriptor(winObj, "localStorage") : undefined;
    Object.defineProperty(globalThis, "localStorage", {
      value: mockStorage,
      configurable: true,
      writable: true,
    });
    if (winObj && winObj !== globalThis) {
      Object.defineProperty(winObj, "localStorage", {
        value: mockStorage,
        configurable: true,
        writable: true,
      });
    }

    try {
      assert.equal(loadTouchVirtualMouseEnabled(), true);
      saveTouchVirtualMouseEnabled(false);
      assert.equal(backing.get(TOUCH_VMOUSE_ENABLED_KEY), "false");
      assert.equal(loadTouchVirtualMouseEnabled(), false);
      saveTouchVirtualMouseEnabled(true);
      assert.equal(loadTouchVirtualMouseEnabled(), true);

      assert.deepEqual(loadTouchVirtualMouseLayout(), DEFAULT_TOUCH_VMOUSE_LAYOUT);

      const customLayout: TouchVirtualMouseSavedLayout = {
        portrait: {
          silent: { xRatio: 0.12, yRatio: 0.65 },
          expanded: { xRatio: 0.54, yRatio: 0.38 },
        },
        landscape: {
          silent: { xRatio: 0.94, yRatio: 0.22 },
          expanded: { xRatio: 0.81, yRatio: 0.61 },
        },
      };
      saveTouchVirtualMouseLayout(customLayout);
      assert.ok(backing.has(TOUCH_VMOUSE_LAYOUT_KEY));
      assert.deepEqual(loadTouchVirtualMouseLayout(), customLayout);

      // Corrupt JSON falls back cleanly without throwing
      backing.set(TOUCH_VMOUSE_LAYOUT_KEY, "{broken-json");
      assert.deepEqual(loadTouchVirtualMouseLayout(), DEFAULT_TOUCH_VMOUSE_LAYOUT);

      // Pixel <-> Ratio round-trip
      const bounds: VirtualMouseContainerBounds = {
        wrapWidth: 390,
        wrapHeight: 844,
        safeLeft: 0,
        safeTop: 47,
        safeRight: 0,
        safeBottom: 34,
        rightRailWidth: 0,
        bottomBarHeight: 54,
      };
      const silentPos = ratioToSilentButtonPos({ xRatio: 0.35, yRatio: 0.72 }, bounds);
      const silentRatio = silentButtonPosToRatio(silentPos.leftPx, silentPos.topPx, bounds);
      assertApprox(silentRatio.xRatio, 0.35);
      assertApprox(silentRatio.yRatio, 0.72);

      const expPos = ratioToExpandedMousePos({ xRatio: 0.64, yRatio: 0.41 }, bounds);
      const expRatio = expandedMousePosToRatio(expPos.leftPx, expPos.topPx, bounds);
      assertApprox(expRatio.xRatio, 0.64);
      assertApprox(expRatio.yRatio, 0.41);
    } finally {
      if (winObj && winObj !== globalThis) {
        if (prevWinDescriptor) {
          Object.defineProperty(winObj, "localStorage", prevWinDescriptor);
        } else {
          Reflect.deleteProperty(winObj, "localStorage");
        }
      }
      if (prevDescriptor) {
        Object.defineProperty(globalThis, "localStorage", prevDescriptor);
      } else {
        Reflect.deleteProperty(globalThis, "localStorage");
      }
    }
  });
});

describe("kukuDesktopInput - panViewportByPixels 1:1 finger lock & ratchet clamping", () => {
  it("locks remote point 1:1 under the moving finger at 3.03x across portrait, landscape, and cssRotated90", () => {
    const zoom = 3.03;

    // 1. Portrait (wrap 390x844, letterboxed 16:9 stageBox 390x220 at top=312)
    {
      const stageRect = makeRect(0, 312, 390, 220);
      let vp: ViewportTransform = { zoom, panX: 0.04, panY: -0.05 };
      let fingerX = 195;
      let fingerY = 422;
      const anchor = clientToRemoteNorm(fingerX, fingerY, stageRect as DOMRect, vp, false);
      const steps: Array<[number, number]> = [
        [24, -18],
        [-41, 27],
        [16, 19],
        [-13, -22],
      ];
      for (const [dx, dy] of steps) {
        vp = panViewportByPixels(vp, dx, dy, 390, 220, 390, 844, false);
        fingerX += dx;
        fingerY += dy;
        const current = clientToRemoteNorm(fingerX, fingerY, stageRect as DOMRect, vp, false);
        assertApprox(current.nx, anchor.nx, 1e-6, "portrait 3.03x 1:1 finger lock nx");
        assertApprox(current.ny, anchor.ny, 1e-6, "portrait 3.03x 1:1 finger lock ny");
      }
    }

    // 2. Native landscape (wrap 844x390, pillarboxed 16:9 stageBox 693x390 at left=75.5)
    {
      const stageRect = makeRect(75.5, 0, 693, 390);
      let vp: ViewportTransform = { zoom, panX: -0.06, panY: 0.07 };
      let fingerX = 420;
      let fingerY = 195;
      const anchor = clientToRemoteNorm(fingerX, fingerY, stageRect as DOMRect, vp, false);
      const steps: Array<[number, number]> = [
        [-36, 22],
        [52, -31],
        [-19, -15],
        [25, 28],
      ];
      for (const [dx, dy] of steps) {
        vp = panViewportByPixels(vp, dx, dy, 693, 390, 844, 390, false);
        fingerX += dx;
        fingerY += dy;
        const current = clientToRemoteNorm(fingerX, fingerY, stageRect as DOMRect, vp, false);
        assertApprox(current.nx, anchor.nx, 1e-6, "landscape 3.03x 1:1 finger lock nx");
        assertApprox(current.ny, anchor.ny, 1e-6, "landscape 3.03x 1:1 finger lock ny");
      }
    }

    // 3. Software landscape cssRotated90 = true (physical 390x844 rotated 90deg -> local wrap 844x390, local box 692x390)
    {
      const stageRect = makeRect(0, 76, 390, 692);
      let vp: ViewportTransform = { zoom, panX: 0.05, panY: -0.04 };
      let fingerX = 195;
      let fingerY = 422;
      const anchor = clientToRemoteNorm(fingerX, fingerY, stageRect as DOMRect, vp, true);
      const steps: Array<[number, number]> = [
        [18, 34],
        [-29, -44],
        [21, -17],
        [-12, 26],
      ];
      for (const [dx, dy] of steps) {
        vp = panViewportByPixels(vp, dx, dy, 692, 390, 844, 390, true);
        fingerX += dx;
        fingerY += dy;
        const current = clientToRemoteNorm(fingerX, fingerY, stageRect as DOMRect, vp, true);
        assertApprox(current.nx, anchor.nx, 1e-6, "cssRotated90 3.03x 1:1 finger lock nx");
        assertApprox(current.ny, anchor.ny, 1e-6, "cssRotated90 3.03x 1:1 finger lock ny");
      }
    }
  });

  it("ratchets smoothly without jump when starting 1-finger pan from an over-panned state", () => {
    const stdClamped = clampViewport({ zoom: 3.03, panX: -0.9, panY: -0.9 }, 844, 390, 844, 390);
    const overPanned: ViewportTransform = {
      zoom: 3.03,
      panX: stdClamped.panX - 0.06,
      panY: stdClamped.panY - 0.06,
    };

    // 1px further outward (-1, -1) must block outward drift with zero jump:
    const blockedOutward = panViewportByPixels(overPanned, -1, -1, 844, 390, 844, 390, false);
    assertApprox(blockedOutward.panX, overPanned.panX, 1e-7, "outward X drift blocked");
    assertApprox(blockedOutward.panY, overPanned.panY, 1e-7, "outward Y drift blocked");

    // 1px inward on X (+1, 0) must move by exact 1 / (844 * 3.03) with zero jump on X or Y:
    const stepInwardX = panViewportByPixels(overPanned, 1, 0, 844, 390, 844, 390, false);
    assertApprox(
      stepInwardX.panX - overPanned.panX,
      1 / (844 * 3.03),
      1e-7,
      "1px inward X smooth step"
    );
    assertApprox(stepInwardX.panY, overPanned.panY, 1e-7, "orthogonal Y preserved without jump");

    // Once ratcheted inward by 1px, trying to push -1px outward again is blocked at the ratcheted position:
    const ratchetHold = panViewportByPixels(stepInwardX, -1, 0, 844, 390, 844, 390, false);
    assertApprox(ratchetHold.panX, stepInwardX.panX, 1e-7, "ratchet prevents drifting back out");
  });
});

describe("kukuDesktopInput - landscape soft-keyboard occlusion pan & reveal at 1.0x and 3.03x", () => {
  const wrapW = 844;
  const wrapH = 390;
  const boxW = 693;
  const boxH = 390;
  const stageLeft = (wrapW - boxW) / 2; // 75.5
  const stageTop = 0;
  const bottomObstaclePx = 252; // leaves 138px visible height at top

  function renderWrapY(ny: number, vp: ViewportTransform): number {
    return stageTop + boxH * (0.5 + vp.zoom * (ny - 0.5 + vp.panY));
  }

  it("enables 1.0x panning above landscape keyboard, reveals ny=0.88 into [28..116px], and 1:1 drags to ny=1.0", () => {
    const baseVp: ViewportTransform = { zoom: 1, panX: 0, panY: 0 };
    assert.equal(isViewportPannable(baseVp, boxW, boxH, wrapW, wrapH, 0, 0), false);
    assert.equal(
      isViewportPannable(baseVp, boxW, boxH, wrapW, wrapH, bottomObstaclePx, 0),
      true
    );

    // Tapping/focusing a bottom chat box (ny = 0.88, initially at 343.2px behind the 252px keyboard)
    // automatically reveals it into the clear [28..116px] window above the keyboard:
    const revealed = panViewportToRevealPoint(
      0.5,
      0.88,
      baseVp,
      boxW,
      boxH,
      wrapW,
      wrapH,
      bottomObstaclePx,
      0,
      stageTop,
      stageLeft
    );
    assert.equal(revealed.zoom, 1);
    const revealedY = renderWrapY(0.88, revealed);
    assert.ok(
      revealedY >= 28 && revealedY <= 116,
      `expected ny=0.88 at zoom=1.0 to render inside [28..116px], got ${revealedY}`
    );

    // Calling panViewportToRevealPoint again when already inside the clear window is idempotent:
    const idempotent = panViewportToRevealPoint(
      0.5,
      0.88,
      revealed,
      boxW,
      boxH,
      wrapW,
      wrapH,
      bottomObstaclePx,
      0,
      stageTop,
      stageLeft
    );
    assert.equal(idempotent, revealed);

    // Incremental 1px-per-frame finger drag upward from { zoom: 1, panX: 0, panY: 0 } accumulates
    // smoothly without deadzone lock and reaches ny = 1.0 clear above the 138px keyboard top:
    let dragVp: ViewportTransform = { zoom: 1, panX: 0, panY: 0 };
    const firstPx = panViewportByPixels(
      dragVp,
      0,
      -1,
      boxW,
      boxH,
      wrapW,
      wrapH,
      false,
      bottomObstaclePx,
      0
    );
    assertApprox(firstPx.panY, -1 / boxH, 1e-7, "first 1px drag at zoom=1 moves immediately");

    for (let i = 0; i < 320; i++) {
      dragVp = panViewportByPixels(
        dragVp,
        0,
        -1,
        boxW,
        boxH,
        wrapW,
        wrapH,
        false,
        bottomObstaclePx,
        0
      );
    }
    const bottomEdgeWrapY = renderWrapY(1.0, dragVp);
    assert.ok(
      bottomEdgeWrapY <= wrapH - bottomObstaclePx - 16,
      `expected ny=1.0 to pan clear above 138px keyboard top, got ${bottomEdgeWrapY}`
    );

    // Trackpad cursor auto-follow at zoom=1.0 also lifts bottom cursor positions above the keyboard:
    const followed = autoPanForCursor(
      0.5,
      0.92,
      baseVp,
      boxW,
      boxH,
      wrapW,
      wrapH,
      bottomObstaclePx,
      0
    );
    const followedY = renderWrapY(0.92, followed);
    assert.ok(
      followedY < wrapH - bottomObstaclePx,
      `expected autoPanForCursor at zoom=1.0 to lift ny=0.92 above 138px, got ${followedY}`
    );
  });

  it("reveals ny=0.88 into [28..116px] at 3.03x zoom and grants 72px horizontal HUD rail clearance", () => {
    const zoomedVp: ViewportTransform = { zoom: 3.03, panX: 0, panY: 0 };
    const revealed = panViewportToRevealPoint(
      0.5,
      0.88,
      zoomedVp,
      boxW,
      boxH,
      wrapW,
      wrapH,
      bottomObstaclePx,
      0,
      stageTop,
      stageLeft
    );
    assertApprox(revealed.zoom, 3.03);
    const revealedY = renderWrapY(0.88, revealed);
    assert.ok(
      revealedY >= 28 && revealedY <= 116,
      `expected ny=0.88 at zoom=3.03 to render inside [28..116px], got ${revealedY}`
    );

    // Verify generous edge blank allowance lets nx=1.0 clear the 68px landscape right toolbar rail:
    const fullBleedClamped = clampViewport({ zoom: 3.03, panX: -0.9, panY: 0 }, 844, 390, 844, 390);
    const rightEdgeX = 844 * (0.5 + 3.03 * (1.0 - 0.5 + fullBleedClamped.panX));
    assert.ok(
      rightEdgeX <= 844 - 72 && rightEdgeX >= 844 * 0.5,
      `expected nx=1.0 to clear 68px right rail with generous margin while staying visible, got ${rightEdgeX}`
    );
  });
});

describe("kukuDesktopInput & stageViewportPreferences - touch mode & mobile IME shortcut bar prefs", () => {
  it("persists DesktopTouchMode (default 'touch') and evaluates shouldShowMobileImeShortcutBar modes", () => {
    const backing = new Map<string, string>();
    const mockStorage: Storage = {
      get length() {
        return backing.size;
      },
      clear() {
        backing.clear();
      },
      getItem(key: string) {
        return backing.has(key) ? (backing.get(key) ?? null) : null;
      },
      key(index: number) {
        return Array.from(backing.keys())[index] ?? null;
      },
      removeItem(key: string) {
        backing.delete(key);
      },
      setItem(key: string, value: string) {
        backing.set(key, value);
      },
    };
    const prevDescriptor = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    const winObj = (globalThis as unknown as { window?: Record<string, unknown> }).window;
    const prevWinDescriptor = winObj ? Object.getOwnPropertyDescriptor(winObj, "localStorage") : undefined;
    Object.defineProperty(globalThis, "localStorage", {
      value: mockStorage,
      configurable: true,
      writable: true,
    });
    if (winObj && winObj !== globalThis) {
      Object.defineProperty(winObj, "localStorage", {
        value: mockStorage,
        configurable: true,
        writable: true,
      });
    }

    try {
      // DesktopTouchMode defaults to "touch" and round-trips "trackpad" & "touch"
      assert.equal(loadDesktopTouchMode(), "touch");
      saveDesktopTouchMode("trackpad");
      assert.equal(backing.get(DESKTOP_TOUCH_MODE_KEY), "trackpad");
      assert.equal(loadDesktopTouchMode(), "trackpad");
      saveDesktopTouchMode("touch");
      assert.equal(loadDesktopTouchMode(), "touch");
      backing.set(DESKTOP_TOUCH_MODE_KEY, "invalid-mode");
      assert.equal(loadDesktopTouchMode(), "touch");
      assert.equal(loadDesktopTouchMode("trackpad"), "trackpad");

      // shouldShowMobileImeShortcutBar pure visibility truth table
      assert.equal(shouldShowMobileImeShortcutBar(undefined, false), true);
      assert.equal(shouldShowMobileImeShortcutBar(undefined, true), false);
      assert.equal(shouldShowMobileImeShortcutBar("landscape_auto", false), true);
      assert.equal(shouldShowMobileImeShortcutBar("landscape_auto", true), false);
      assert.equal(shouldShowMobileImeShortcutBar("always", false), true);
      assert.equal(shouldShowMobileImeShortcutBar("always", true), true);
      assert.equal(shouldShowMobileImeShortcutBar("never", false), false);
      assert.equal(shouldShowMobileImeShortcutBar("never", true), false);

      // StageShortcutPreferences mobileImeShortcutBarMode normalization & persistence
      assert.equal(DEFAULT_STAGE_SHORTCUT_PREFS.mobileImeShortcutBarMode, "landscape_auto");
      assert.equal(normalizeImeShortcutBarMode("always", "landscape_auto"), "always");
      assert.equal(normalizeImeShortcutBarMode("never", "landscape_auto"), "never");
      assert.equal(normalizeImeShortcutBarMode("bogus", "landscape_auto"), "landscape_auto");

      assert.equal(loadStageShortcutPreferences().mobileImeShortcutBarMode, "landscape_auto");
      const savedAlways = saveStageShortcutPreferences({ mobileImeShortcutBarMode: "always" });
      assert.equal(savedAlways.mobileImeShortcutBarMode, "always");
      assert.equal(loadStageShortcutPreferences().mobileImeShortcutBarMode, "always");

      // StageShortcutPreferences mobileDefaultOrientation normalization & persistence
      assert.equal(DEFAULT_STAGE_SHORTCUT_PREFS.mobileDefaultOrientation, "auto_landscape");
      assert.equal(
        normalizeMobileStageOrientationMode("auto_landscape", "auto_landscape"),
        "auto_landscape"
      );
      assert.equal(
        normalizeMobileStageOrientationMode("always_landscape", "auto_landscape"),
        "always_landscape"
      );
      assert.equal(
        normalizeMobileStageOrientationMode("always_portrait", "auto_landscape"),
        "always_portrait"
      );
      assert.equal(
        normalizeMobileStageOrientationMode("keep_portrait", "auto_landscape"),
        "keep_portrait"
      );
      assert.equal(
        normalizeMobileStageOrientationMode("invalid", "auto_landscape"),
        "auto_landscape"
      );
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "auto_landscape");

      const savedAutoLandscape = saveStageShortcutPreferences({
        mobileDefaultOrientation: "auto_landscape",
      });
      assert.equal(savedAutoLandscape.mobileDefaultOrientation, "auto_landscape");
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "auto_landscape");

      const savedLandscape = saveStageShortcutPreferences({
        mobileDefaultOrientation: "always_landscape",
      });
      assert.equal(savedLandscape.mobileDefaultOrientation, "always_landscape");
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "always_landscape");

      const savedLockPortrait = saveStageShortcutPreferences({
        mobileDefaultOrientation: "always_portrait",
      });
      assert.equal(savedLockPortrait.mobileDefaultOrientation, "always_portrait");
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "always_portrait");

      const savedKeepPortrait = saveStageShortcutPreferences({
        mobileDefaultOrientation: "keep_portrait",
      });
      assert.equal(savedKeepPortrait.mobileDefaultOrientation, "keep_portrait");
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "keep_portrait");

      // Missing mobileDefaultOrientation in localStorage defaults to "auto_landscape", while explicit "keep_portrait" is preserved
      backing.set(STAGE_PREFS_STORAGE_KEY, JSON.stringify({ mobileImeShortcutBarMode: "never" }));
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "auto_landscape");
      backing.set(
        STAGE_PREFS_STORAGE_KEY,
        JSON.stringify({ mobileDefaultOrientation: "keep_portrait" })
      );
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "keep_portrait");
      backing.set(
        STAGE_PREFS_STORAGE_KEY,
        JSON.stringify({ mobileDefaultOrientation: "always_portrait" })
      );
      assert.equal(loadStageShortcutPreferences().mobileDefaultOrientation, "always_portrait");
    } finally {
      if (winObj && winObj !== globalThis) {
        if (prevWinDescriptor) {
          Object.defineProperty(winObj, "localStorage", prevWinDescriptor);
        } else {
          Reflect.deleteProperty(winObj, "localStorage");
        }
      }
      if (prevDescriptor) {
        Object.defineProperty(globalThis, "localStorage", prevDescriptor);
      } else {
        Reflect.deleteProperty(globalThis, "localStorage");
      }
    }
  });

  it("resolves follow-device, smart-landscape, and explicitly locked mobile stage orientations", () => {
    // Explicit landscape and portrait modes lock to their requested orientation.
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "always_landscape",
        isDesktopTarget: false,
        frameWidth: 1080,
        frameHeight: 2400,
        launchOrientation: "portrait",
      }),
      "landscape"
    );
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "always_portrait",
        isDesktopTarget: true,
        frameWidth: 1920,
        frameHeight: 1080,
        launchOrientation: "landscape",
      }),
      "portrait"
    );
    // Preserved optional keep_portrait uses unlocked OS auto-rotate ("auto")
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "keep_portrait",
        isDesktopTarget: true,
        frameWidth: 1920,
        frameHeight: 1080,
        launchOrientation: "landscape",
      }),
      "auto"
    );
    // Default mode is auto_landscape: desktop/wide streams start landscape
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: DEFAULT_STAGE_SHORTCUT_PREFS.mobileDefaultOrientation,
        isDesktopTarget: true,
        frameWidth: 1920,
        frameHeight: 1080,
      }),
      "auto_landscape"
    );

    // Smart auto_landscape honors explicit launchOrientation first, using auto_landscape (sensor-unlockable) or auto
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: false,
        frameWidth: 1080,
        frameHeight: 1920,
        launchOrientation: "landscape",
      }),
      "auto_landscape"
    );
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: true,
        frameWidth: 1920,
        frameHeight: 1080,
        launchOrientation: "portrait",
      }),
      "auto"
    );

    // Smart auto_landscape rotates desktop and wide streams, while respecting portrait content.
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: true,
        frameWidth: 1920,
        frameHeight: 1080,
      }),
      "auto_landscape"
    );
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: false,
        frameWidth: 2400,
        frameHeight: 1080,
      }),
      "auto_landscape"
    );
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: true,
        frameWidth: 1080,
        frameHeight: 1080,
      }),
      "auto_landscape"
    );
    // Vertical 1080x1920 desktop monitor & portrait phone stay unlocked "auto" so physical +90/-90 rotation works!
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: true,
        frameWidth: 1080,
        frameHeight: 1920,
      }),
      "auto"
    );
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: false,
        frameWidth: 1080,
        frameHeight: 2340,
      }),
      "auto"
    );

    // 0x0 pre-frame fallback falls back to isDesktopTarget without hard-locking portrait
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: true,
        frameWidth: 0,
        frameHeight: 0,
      }),
      "auto_landscape"
    );
    assert.equal(
      resolveDesiredMobileStageOrientation({
        mode: "auto_landscape",
        isDesktopTarget: false,
        frameWidth: 0,
        frameHeight: 0,
      }),
      "auto"
    );
  });
});

describe("fb_afe10faa regressions - 4-edge blank margins, zero bounce & 104x120 ergonomic mouse", () => {
  it("allows 4-edge blank margins when zoomed and preserves them in settleTouchViewport", () => {
    for (const zoom of [2.0, 3.03]) {
      const boxW = 390;
      const boxH = 220;
      const wrapW = 390;
      const wrapH = 844;
      const maxLeft = clampViewport({ zoom, panX: 0.9, panY: 0 }, boxW, boxH, wrapW, wrapH);
      const maxRight = clampViewport({ zoom, panX: -0.9, panY: 0 }, boxW, boxH, wrapW, wrapH);
      const maxTop = clampViewport({ zoom, panX: 0, panY: 1.5 }, boxW, boxH, wrapW, wrapH);
      const maxBottom = clampViewport({ zoom, panX: 0, panY: -1.5 }, boxW, boxH, wrapW, wrapH);

      const leftEdgeX = boxW * (0.5 + zoom * (0 - 0.5 + maxLeft.panX));
      const rightEdgeX = boxW * (0.5 + zoom * (1 - 0.5 + maxRight.panX));
      const topEdgeY = (wrapH - boxH) / 2 + boxH * (0.5 + zoom * (0 - 0.5 + maxTop.panY));
      const bottomEdgeY = (wrapH - boxH) / 2 + boxH * (0.5 + zoom * (1 - 0.5 + maxBottom.panY));

      assert.ok(leftEdgeX >= 100, `zoom=${zoom}: left edge should leave >=100px blank margin, got ${leftEdgeX}`);
      assert.ok(rightEdgeX <= wrapW - 100, `zoom=${zoom}: right edge should leave >=100px blank margin, got ${rightEdgeX}`);
      assert.ok(topEdgeY >= 100, `zoom=${zoom}: top edge should leave >=100px blank margin, got ${topEdgeY}`);
      assert.ok(bottomEdgeY <= wrapH - 100, `zoom=${zoom}: bottom edge should leave >=100px blank margin, got ${bottomEdgeY}`);

      // Releasing finger must NOT snap any side back toward the edges!
      const settledLeft = settleTouchViewport(maxLeft, boxW, boxH, wrapW, wrapH, wrapW / 2, wrapH / 2, {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
      });
      const settledTop = settleTouchViewport(maxTop, boxW, boxH, wrapW, wrapH, wrapW / 2, wrapH / 2, {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
      });
      assert.deepEqual(settledLeft, maxLeft);
      assert.deepEqual(settledTop, maxTop);
    }
  });

  it("allows portrait 1x letterboxed canvas panY up/down and preserves it across settle & vmouse open/move", () => {
    const wrapW = 390;
    const wrapH = 844;
    const boxW = 390;
    const boxH = 220;
    const pannedUp = panViewportByPixels(
      { zoom: 1, panX: 0, panY: 0 },
      0,
      -260,
      boxW,
      boxH,
      wrapW,
      wrapH,
      false
    );
    const pannedDown = panViewportByPixels(
      { zoom: 1, panX: 0, panY: 0 },
      0,
      260,
      boxW,
      boxH,
      wrapW,
      wrapH,
      false
    );
    assert.ok(pannedUp.panY < -0.9, `expected portrait 1x upward pan < -0.9, got ${pannedUp.panY}`);
    assert.ok(pannedDown.panY > 0.9, `expected portrait 1x downward pan > 0.9, got ${pannedDown.panY}`);

    const settledUp = settleTouchViewport(pannedUp, boxW, boxH, wrapW, wrapH, 195, 422, {
      left: 0,
      top: 0,
      right: 0,
      bottom: 0,
    });
    assert.deepEqual(settledUp, pannedUp);

    const bounds: VirtualMouseContainerBounds = {
      wrapWidth: wrapW,
      wrapHeight: wrapH,
      safeLeft: 0,
      safeTop: 47,
      safeRight: 0,
      safeBottom: 34,
      rightRailWidth: 0,
      bottomBarHeight: 54,
    };
    const wrapRect = makeRect(0, 0, wrapW, wrapH);
    const stageRect = makeRect(0, 312, boxW, boxH);
    const edgeCheck = computeVirtualMouseEdgePan({
      bodyLeftPx: 180,
      bodyTopPx: 180,
      overflowDxPx: 0,
      overflowDyPx: 0,
      viewport: pannedUp,
      bounds,
      wrapRect,
      stageRect,
      cssRotated90: false,
    });
    assert.deepEqual(edgeCheck, pannedUp);

    // Expanding/moving virtual mouse without overflow also preserves zoomed blank-margin pan!
    const zoomedBlank = { zoom: 2.0, panX: 0.32, panY: 0.72 };
    const zoomedEdgeZero = computeVirtualMouseEdgePan({
      bodyLeftPx: 180,
      bodyTopPx: 280,
      overflowDxPx: 0,
      overflowDyPx: 0,
      viewport: zoomedBlank,
      bounds,
      wrapRect,
      stageRect,
      cssRotated90: false,
    });
    assert.deepEqual(zoomedEdgeZero, zoomedBlank);
  });

  it("restores 104x120 ergonomic mouse geometry and clamps shell inside glass", () => {
    assert.equal(MOUSE_BODY_WIDTH_PX, 104);
    assert.equal(MOUSE_BODY_HEIGHT_PX, 120);
    const bounds: VirtualMouseContainerBounds = {
      wrapWidth: 390,
      wrapHeight: 844,
      safeLeft: 0,
      safeTop: 47,
      safeRight: 0,
      safeBottom: 34,
      rightRailWidth: 0,
      bottomBarHeight: 54,
    };
    const clamped = clampMousePanelPos(999, 999, bounds);
    assert.equal(clamped.leftPx, 390 - 6 - 104);
    assert.equal(clamped.topPx, 844 - 34 - 54 - 6 - 120);
  });

  it("normalizes desktop wheel deltas safely across modes and non-finite inputs", () => {
    assert.deepEqual(normalizeDesktopWheel({ deltaMode: 0, deltaX: 0, deltaY: 100 }), {
      lineUnits: false,
      dx: 0,
      dy: -120,
    });
    assert.deepEqual(normalizeDesktopWheel({ deltaMode: 0, deltaX: 100, deltaY: -100 }), {
      lineUnits: false,
      dx: -120,
      dy: 120,
    });
    assert.deepEqual(normalizeDesktopWheel({ deltaMode: 1, deltaX: 0, deltaY: -3 }), {
      lineUnits: true,
      dx: 0,
      dy: 7.5,
    });
    assert.deepEqual(normalizeDesktopWheel({ deltaMode: 0, deltaX: Number.NaN, deltaY: Number.POSITIVE_INFINITY }), {
      lineUnits: false,
      dx: 0,
      dy: 0,
    });
  });

  it("computes direct wheel drag deltas immediately without press-in cross mode", () => {
    assert.equal(DIRECT_WHEEL_DRAG_SLOP_PX, 3);
    assert.deepEqual(computeDirectWheelDragDelta(0.2, 0.2, false), { wheelDx: 0, wheelDy: 0 });
    assert.deepEqual(computeDirectWheelDragDelta(1, 10, false), { wheelDx: 0, wheelDy: -26 });
    assert.deepEqual(computeDirectWheelDragDelta(0, -10, false), { wheelDx: 0, wheelDy: 26 });
    assert.deepEqual(computeDirectWheelDragDelta(10, 2, false), { wheelDx: -24, wheelDy: 0 });
    // +90deg rotation: screen +X -> local -Y -> wheelDy > 0
    assert.deepEqual(computeDirectWheelDragDelta(10, 0, 90), { wheelDx: 0, wheelDy: 26 });
    // -90deg rotation: screen +X -> local +Y -> wheelDy < 0
    assert.deepEqual(computeDirectWheelDragDelta(10, 0, -90), { wheelDx: 0, wheelDy: -26 });
  });

  it("snaps direct-touch taps within 14px of video edges and drops deep letterbox taps", () => {
    const vp: ViewportTransform = { zoom: 1, panX: 0, panY: 0 };
    assert.deepEqual(projectStagePointToRemoteNorm({ x: -1, y: 120 }, 1000, 600, vp, false), {
      x: 0,
      y: 0.2,
    });
    assert.deepEqual(projectStagePointToRemoteNorm({ x: -14, y: 0 }, 1000, 600, vp, false), {
      x: 0,
      y: 0,
    });
    assert.deepEqual(projectStagePointToRemoteNorm({ x: 1012, y: 608 }, 1000, 600, vp, false), {
      x: 1,
      y: 1,
    });
    assert.equal(projectStagePointToRemoteNorm({ x: -15, y: 120 }, 1000, 600, vp, false), null);
    assert.equal(projectStagePointToRemoteNorm({ x: 500, y: 640 }, 1000, 600, vp, false), null);
    // Zoomed viewport preserves edge-snap tolerance in rendered CSS pixels
    const zvp: ViewportTransform = { zoom: 2, panX: 0.25, panY: 0 };
    assert.deepEqual(projectStagePointToRemoteNorm({ x: -10, y: 300 }, 1000, 600, zvp, false), {
      x: 0,
      y: 0.5,
    });
    assert.equal(projectStagePointToRemoteNorm({ x: -24, y: 300 }, 1000, 600, zvp, false), null);
  });

  it("lets clampMouseToVideo tip reach full-bleed stage edges behind cutouts", () => {
    const wrapW = 900;
    const wrapH = 420;
    const bounds: VirtualMouseContainerBounds = {
      wrapWidth: wrapW,
      wrapHeight: wrapH,
      safeLeft: 47,
      safeTop: 0,
      safeRight: 47,
      safeBottom: 21,
      rightRailWidth: 0,
      bottomBarHeight: 0,
    };
    const fullRect = makeRect(0, 0, wrapW, wrapH);
    const leftClamped = clampMouseToVideo({
      bodyLeftPx: -40,
      bodyTopPx: 120,
      viewport: { zoom: 1, panX: 0, panY: 0 },
      bounds,
      wrapRect: fullRect,
      stageRect: fullRect,
      cssRotated90: false,
    });
    const tipLeft = resolveCursorTipRemoteNorm(
      leftClamped.leftPx,
      leftClamped.topPx,
      fullRect,
      fullRect,
      { zoom: 1, panX: 0, panY: 0 },
      false
    );
    assert.equal(tipLeft.nx, 0);
    const rightClamped = clampMouseToVideo({
      bodyLeftPx: wrapW + 100,
      bodyTopPx: 120,
      viewport: { zoom: 1, panX: 0, panY: 0 },
      bounds,
      wrapRect: fullRect,
      stageRect: fullRect,
      cssRotated90: false,
    });
    const tipRight = resolveCursorTipRemoteNorm(
      rightClamped.leftPx,
      rightClamped.topPx,
      fullRect,
      fullRect,
      { zoom: 1, panX: 0, panY: 0 },
      false
    );
    assert.equal(tipRight.nx, 1);
  });
});

describe("touchVirtualMouseEngine - center DPI cycle button", () => {
  it("cycles presets 1 -> 1.2 -> 1.5 -> 2 -> 0.7 -> 1 and handles custom/non-finite speeds", () => {
    assert.deepEqual([...VIRTUAL_MOUSE_DPI_PRESETS], [1, 1.2, 1.5, 2, 0.7]);
    assert.equal(cycleVirtualMouseDpi(1), 1.2);
    assert.equal(cycleVirtualMouseDpi(1.2), 1.5);
    assert.equal(cycleVirtualMouseDpi(1.5), 2);
    assert.equal(cycleVirtualMouseDpi(2), 0.7);
    assert.equal(cycleVirtualMouseDpi(0.7), 1);

    // Floating-point tolerance matches preset
    assert.equal(cycleVirtualMouseDpi(1.2000001), 1.5);

    // Custom slider values step to next higher ascending preset and wrap past 2.05
    assert.equal(cycleVirtualMouseDpi(0.6), 0.7);
    assert.equal(cycleVirtualMouseDpi(0.8), 1);
    assert.equal(cycleVirtualMouseDpi(1.3), 1.5);
    assert.equal(cycleVirtualMouseDpi(1.8), 2);
    assert.equal(cycleVirtualMouseDpi(2.2), 0.7);

    // Non-finite falls back to 1 -> 1.2
    assert.equal(cycleVirtualMouseDpi(Number.NaN), 1.2);
  });

  it("formats compact DPI labels cleanly without trailing .0", () => {
    assert.equal(formatVirtualMouseDpiLabel(1), "1");
    assert.equal(formatVirtualMouseDpiLabel(1.2), "1.2");
    assert.equal(formatVirtualMouseDpiLabel(1.5), "1.5");
    assert.equal(formatVirtualMouseDpiLabel(2.0), "2");
    assert.equal(formatVirtualMouseDpiLabel(0.7), "0.7");
    assert.equal(formatVirtualMouseDpiLabel(Number.NaN), "1");
  });
});

describe("kukuDesktopInput - pointer acceleration curve", () => {
  it("returns neutral gain for zero/non-finite inputs and smoothly shapes slow/normal/fast speeds", () => {
    assert.equal(computePointerAccelerationGain(0, 0, 16), 1);
    assert.equal(computePointerAccelerationGain(Number.NaN, 4, 16), 1);
    assert.equal(computePointerAccelerationGain(4, Number.POSITIVE_INFINITY, 16), 1);

    // Slow precision movement (speed < 0.12 px/ms) attenuates below 1.0
    const slowGain = computePointerAccelerationGain(0.8, 0, 16); // speed = 0.05
    assert.ok(slowGain >= 0.65 && slowGain < 1, `expected slow gain < 1, got ${slowGain}`);

    // Moderate movement (0.12 < speed <= 0.35 px/ms) stays exact 1.0
    assert.equal(computePointerAccelerationGain(4, 0, 16), 1); // speed = 0.25

    // Fast flick (speed > 0.35 px/ms) boosts above 1.5 and caps at <= 3.2
    const fastGain = computePointerAccelerationGain(20, 0, 16); // speed = 1.25
    assert.ok(fastGain > 1.5 && fastGain <= 3.2, `expected fast gain in (1.5, 3.2], got ${fastGain}`);

    const extremeGain = computePointerAccelerationGain(500, 500, 16);
    assert.equal(extremeGain, 3.2);

    // Coalesced bursts with dt = 0 or sub-6ms are clamped safely to effectiveDt = 6ms (default 16ms when dt = 0)
    assert.equal(
      computePointerAccelerationGain(12, 0, 0),
      computePointerAccelerationGain(12, 0, 16)
    );
    assert.equal(
      computePointerAccelerationGain(12, 0, 0.5),
      computePointerAccelerationGain(12, 0, 6)
    );
  });

  it("keeps computeTrackpadDelta strictly linear when OFF and accelerates when ON", () => {
    const base = computeTrackpadDelta(20, 0, 1000, 500, 1, 1);
    const offExplicit = computeTrackpadDelta(20, 0, 1000, 500, 1, 1, { enabled: false, dtMs: 16 });
    assert.deepEqual(offExplicit, base);
    assertApprox(base.dnx, 20 / 1000);

    const onFast = computeTrackpadDelta(20, 0, 1000, 500, 1, 1, { enabled: true, dtMs: 16 });
    assert.ok(onFast.dnx > base.dnx * 1.5, `expected accelerated dnx > 1.5x base, got ${onFast.dnx}`);

    const onSlow = computeTrackpadDelta(0.8, 0, 1000, 500, 1, 1, { enabled: true, dtMs: 16 });
    const baseSlow = computeTrackpadDelta(0.8, 0, 1000, 500, 1, 1);
    assert.ok(onSlow.dnx < baseSlow.dnx, `expected precision attenuation on slow move`);

    // Explicit velocityPxPerMs overrides raw dtMs (coalesced bursts & high-Hz digitizers)
    const coalescedBurstGain = computePointerAccelerationGain(6, 0, 0, 1.5);
    assert.ok(
      coalescedBurstGain > 2.0,
      `expected coalesced 4x6px velocity (1.5 px/ms) gain > 2.0x, got ${coalescedBurstGain}`
    );
    const highHzGain = computePointerAccelerationGain(2.5, 0, 2.5, 1.0);
    assert.ok(
      highHzGain >= 1.75 && highHzGain <= 1.85,
      `expected high-Hz (1.0 px/ms) gain ~1.8x, got ${highHzGain}`
    );
    const slowOverrideGain = computePointerAccelerationGain(20, 0, 16, 0.05);
    assert.ok(
      slowOverrideGain >= 0.65 && slowOverrideGain < 1.0,
      `expected slow velocityPxPerMs override < 1.0x, got ${slowOverrideGain}`
    );
    const offWithVelocity = computeTrackpadDelta(6, 0, 1000, 500, 1, 1, {
      enabled: false,
      dtMs: 0,
      velocityPxPerMs: 1.5,
    });
    assert.deepEqual(offWithVelocity, computeTrackpadDelta(6, 0, 1000, 500, 1, 1));
    const onWithVelocity = computeTrackpadDelta(6, 0, 1000, 500, 1, 1, {
      enabled: true,
      dtMs: 0,
      velocityPxPerMs: 1.5,
    });
    assert.ok(onWithVelocity.dnx > offWithVelocity.dnx * 2.0);
  });

  it("zeroes horizontal safe insets for silent FAB in landscape fullscreen while preserving portrait", () => {
    const bounds: VirtualMouseContainerBounds = {
      wrapWidth: 924,
      wrapHeight: 426,
      safeLeft: 44,
      safeTop: 0,
      safeRight: 44,
      safeBottom: 20,
      rightRailWidth: 46,
      bottomBarHeight: 0,
    };
    const landscapeFab = resolveSilentFabBounds(bounds, true);
    assert.deepEqual(landscapeFab, {
      wrapWidth: 924,
      wrapHeight: 426,
      safeLeft: 0,
      safeTop: 0,
      safeRight: 0,
      safeBottom: 20,
      rightRailWidth: 46,
      bottomBarHeight: 0,
    });
    const clampedMin = clampSilentButtonPos(0, 0, landscapeFab);
    assert.equal(clampedMin.leftPx, 6);
    const portraitFab = resolveSilentFabBounds(bounds, false);
    assert.deepEqual(portraitFab, bounds);
    assert.equal(DEFAULT_TOUCH_VMOUSE_LAYOUT.portrait.silent.xRatio, 0.96);
    assert.equal(DEFAULT_TOUCH_VMOUSE_LAYOUT.landscape.silent.xRatio, 0.98);
  });
});
