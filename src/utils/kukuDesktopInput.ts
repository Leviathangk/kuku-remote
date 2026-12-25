/** Geometry shared by direct touch, the mobile pointer and external mice. */

export type DesktopTouchMode = "trackpad" | "touch" | "multitouch";

export const DESKTOP_TOUCH_MODE_KEY = "kuku.remote.desktopTouchMode.v1";

function getStorageSafe(): Storage | null {
  if (typeof window !== "undefined") {
    try {
      return window.localStorage ?? null;
    } catch {
      return null;
    }
  }
  if (typeof globalThis !== "undefined") {
    const desc = Object.getOwnPropertyDescriptor(globalThis, "localStorage");
    if (desc && "value" in desc && desc.value) {
      return desc.value as Storage;
    }
  }
  return null;
}

function normalizeZero(v: number): number {
  return Object.is(v, -0) ? 0 : v;
}

export function loadDesktopTouchMode(
  fallback: DesktopTouchMode = "touch"
): DesktopTouchMode {
  try {
    const storage = getStorageSafe();
    if (!storage) return fallback;
    const raw = storage.getItem(DESKTOP_TOUCH_MODE_KEY);
    if (raw === null) return fallback;
    const trimmed = raw.trim();
    if (trimmed === "trackpad" || trimmed === "touch" || trimmed === "multitouch") {
      return trimmed;
    }
    return fallback;
  } catch {
    return fallback;
  }
}

export function saveDesktopTouchMode(mode: DesktopTouchMode): void {
  if (mode !== "trackpad" && mode !== "touch" && mode !== "multitouch") return;
  try {
    const storage = getStorageSafe();
    if (!storage) return;
    storage.setItem(DESKTOP_TOUCH_MODE_KEY, mode);
  } catch {
    // Ignore storage quota or private-mode security errors.
  }
}

export const MAX_MOBILE_VIEWPORT_ZOOM = 8;

export interface ViewportTransform {
  zoom: number; // 1.0 .. 8.0
  panX: number; // -maxPan .. +maxPan in normalized stageBox width units
  panY: number; // -maxPan .. +maxPan in normalized stageBox height units
}

export const DEFAULT_VIEWPORT: ViewportTransform = {
  zoom: 1,
  panX: 0,
  panY: 0,
};

export interface LayoutBoxZoomStyle {
  position: "relative" | "absolute";
  width: string;
  height: string;
  left: string;
  top: string;
  transform?: string;
}

/**
 * Computes layout-box CSS resizing + pure `translate3d` pan (zero CSS `scale()`) so mobile WebKit
 * (`WKWebView` on iOS) composites zoomed `<canvas>` elements at full zoomed physical resolution
 * instead of rasterizing at the small unzoomed `fitW x fitH` layout box.
 */
export function computeLayoutBoxZoomStyle(vp: ViewportTransform): LayoutBoxZoomStyle {
  const hasZoom = vp.zoom > 1.005;
  const hasPan = Math.abs(vp.panX) > 0.0005 || Math.abs(vp.panY) > 0.0005;
  if (!hasZoom && !hasPan) {
    return {
      position: "relative",
      width: "100%",
      height: "100%",
      left: "0",
      top: "0",
      transform: undefined,
    };
  }
  const zoom = Math.max(1, vp.zoom);
  return {
    position: "absolute",
    width: `${zoom * 100}%`,
    height: `${zoom * 100}%`,
    left: `${-(zoom - 1) * 50}%`,
    top: `${-(zoom - 1) * 50}%`,
    transform: hasPan ? `translate3d(${vp.panX * 100}%, ${vp.panY * 100}%, 0)` : undefined,
  };
}

/**
 * Imperatively applies {@link computeLayoutBoxZoomStyle} to a stage transform wrapper element
 * during high-frequency mobile pinch/pan gestures without triggering React re-renders.
 */
export function applyLayoutBoxZoomToElement(
  el: HTMLElement | null | undefined,
  vp: ViewportTransform
): void {
  if (!el) return;
  const css = computeLayoutBoxZoomStyle(vp);
  el.style.position = css.position;
  el.style.width = css.width;
  el.style.height = css.height;
  el.style.left = css.left;
  el.style.top = css.top;
  el.style.transform = css.transform ?? "";
}

/**
 * Determines whether mobile desktop-stage rendering should switch to nearest-neighbor (`pixelated`)
 * sampling based on effective physical device pixels per remote pixel and pinch zoom level.
 */
export function isMobileCrispPixelated(mobilePhysScale: number, zoom = 1): boolean {
  void zoom;
  if (!Number.isFinite(mobilePhysScale) || mobilePhysScale <= 0) return false;
  const nearest = Math.round(mobilePhysScale);
  return nearest >= 1 && Math.abs(mobilePhysScale - nearest) <= 0.04;
}

interface ViewportPanBounds {
  zoom: number;
  normZoom: number;
  minPanX: number;
  maxPanX: number;
  minPanY: number;
  maxPanY: number;
  hasObstacle: boolean;
}

function computeViewportPanBounds(
  rawZoomInput: number,
  boxWidth = 0,
  boxHeight = 0,
  wrapWidth = 0,
  wrapHeight = 0,
  bottomObstaclePx = 0,
  rightObstaclePx = 0
): ViewportPanBounds {
  const zoom = Math.min(
    MAX_MOBILE_VIEWPORT_ZOOM,
    Math.max(1, Number.isFinite(rawZoomInput) ? rawZoomInput : 1)
  );
  const safeBottomObs =
    Number.isFinite(bottomObstaclePx) && bottomObstaclePx > 0 ? bottomObstaclePx : 0;
  const safeRightObs =
    Number.isFinite(rightObstaclePx) && rightObstaclePx > 0 ? rightObstaclePx : 0;
  const effWrapW = wrapWidth > 0 ? wrapWidth : boxWidth;
  const effWrapH = wrapHeight > 0 ? wrapHeight : boxHeight;

  // Reserve generous 4-side blank margin when zoomed (> 1.01x) so mobile users can pull any
  // edge/corner clear of notch, bottom toolbar, and floating virtual mouse controls.
  const edgeBlankX =
    zoom > 1.01
      ? boxWidth > 0
        ? Math.max(120, effWrapW * 0.42) / (boxWidth * zoom)
        : 0.25
      : 0;
  const edgeBlankY =
    zoom > 1.01
      ? boxHeight > 0
        ? Math.max(120, effWrapH * 0.42) / (boxHeight * zoom)
        : 0.25
      : 0;
  const zoomBoundX = (zoom - 1) / (2 * zoom) + edgeBlankX;
  const zoomBoundY = (zoom - 1) / (2 * zoom) + edgeBlankY;
  const containerBoundX =
    boxWidth > 0 && wrapWidth > boxWidth
      ? Math.max(0, (wrapWidth - boxWidth * 0.35) / (2 * boxWidth * zoom))
      : 0;
  const containerBoundY =
    boxHeight > 0 && wrapHeight > boxHeight
      ? Math.max(0, (wrapHeight - boxHeight * 0.35) / (2 * boxHeight * zoom))
      : 0;
  const overflowX =
    boxWidth > 0 && wrapWidth > 0 && boxWidth * zoom > wrapWidth
      ? Math.max(0, (boxWidth * zoom - wrapWidth) / (2 * boxWidth * zoom))
      : 0;
  const overflowY =
    boxHeight > 0 && wrapHeight > 0 && boxHeight * zoom > wrapHeight
      ? Math.max(0, (boxHeight * zoom - wrapHeight) / (2 * boxHeight * zoom))
      : 0;
  const maxCapX =
    boxWidth > 0 && wrapWidth > boxWidth ? Math.min(2.5, Math.max(0.88, containerBoundX)) : 0.88;
  const maxCapY =
    boxHeight > 0 && wrapHeight > boxHeight ? Math.min(2.5, Math.max(0.88, containerBoundY)) : 0.88;
  const maxPanXBase = Math.min(
    maxCapX,
    Math.max(zoomBoundX, containerBoundX, overflowX + edgeBlankX)
  );
  const maxPanYBase = Math.min(
    maxCapY,
    Math.max(zoomBoundY, containerBoundY, overflowY + edgeBlankY)
  );

  let minPanX = -maxPanXBase;
  let maxPanX = maxPanXBase;
  if (safeRightObs > 0 && boxWidth > 0) {
    const leftObstacleAllowanceX = Math.min(0.12, 28 / (boxWidth * zoom));
    minPanX = Math.max(-0.95, -maxPanXBase - (safeRightObs + 18) / (boxWidth * zoom));
    maxPanX = Math.min(maxCapX, maxPanXBase + leftObstacleAllowanceX);
  }

  let minPanY = -maxPanYBase;
  let maxPanY = maxPanYBase;
  if (safeBottomObs > 0 && boxHeight > 0) {
    const topObstacleAllowanceY = Math.min(0.12, 28 / (boxHeight * zoom));
    minPanY = Math.max(-0.95, -maxPanYBase - (safeBottomObs + 18) / (boxHeight * zoom));
    maxPanY = Math.min(maxCapY, maxPanYBase + topObstacleAllowanceY);
  }

  return {
    zoom,
    normZoom: zoom <= 1.005 ? 1 : zoom,
    minPanX,
    maxPanX,
    minPanY,
    maxPanY,
    hasObstacle: safeBottomObs > 0 || safeRightObs > 0,
  };
}

export function clampViewport(
  v: ViewportTransform,
  boxWidth = 0,
  boxHeight = 0,
  wrapWidth = 0,
  wrapHeight = 0,
  bottomObstaclePx = 0,
  rightObstaclePx = 0
): ViewportTransform {
  const bounds = computeViewportPanBounds(
    v.zoom,
    boxWidth,
    boxHeight,
    wrapWidth,
    wrapHeight,
    bottomObstaclePx,
    rightObstaclePx
  );
  const rawPanX = Number.isFinite(v.panX) ? v.panX : 0;
  const rawPanY = Number.isFinite(v.panY) ? v.panY : 0;
  const hasOverflow = bounds.maxPanX > 0.002 || bounds.maxPanY > 0.002;
  const snapEps = bounds.hasObstacle || hasOverflow ? 0.002 : 0.008;
  if (
    bounds.zoom <= 1.005 &&
    Math.abs(rawPanX) < snapEps &&
    Math.abs(rawPanY) < snapEps
  ) {
    return { zoom: 1, panX: 0, panY: 0 };
  }
  return {
    zoom: bounds.normZoom,
    panX: normalizeZero(Math.min(bounds.maxPanX, Math.max(bounds.minPanX, rawPanX))),
    panY: normalizeZero(Math.min(bounds.maxPanY, Math.max(bounds.minPanY, rawPanY))),
  };
}

/**
 * Returns `true` whenever the remote desktop stage is zoomed, actively panned, or partially
 * occluded by a bottom/right obstacle (such as a landscape soft keyboard + IME dock) so
 * 1-finger drag can pan the canvas smoothly.
 */
export function isViewportPannable(
  vp: ViewportTransform,
  boxWidth = 0,
  boxHeight = 0,
  wrapWidth = 0,
  wrapHeight = 0,
  bottomObstaclePx = 0,
  rightObstaclePx = 0
): boolean {
  if (vp.zoom > 1.01) return true;
  if (Math.abs(vp.panX) > 0.005 || Math.abs(vp.panY) > 0.005) return true;
  if (boxWidth > 0 && wrapWidth > 0 && boxWidth * vp.zoom > wrapWidth + 2) return true;
  if (boxHeight > 0 && wrapHeight > 0 && boxHeight * vp.zoom > wrapHeight + 2) return true;
  const safeBottomObs =
    Number.isFinite(bottomObstaclePx) && bottomObstaclePx > 0 ? bottomObstaclePx : 0;
  if (
    safeBottomObs > 4 &&
    boxHeight > 0 &&
    boxHeight * vp.zoom > Math.max(40, (wrapHeight || boxHeight) - safeBottomObs) + 2
  ) {
    return true;
  }
  const safeRightObs =
    Number.isFinite(rightObstaclePx) && rightObstaclePx > 0 ? rightObstaclePx : 0;
  if (
    safeRightObs > 4 &&
    boxWidth > 0 &&
    boxWidth * vp.zoom > Math.max(40, (wrapWidth || boxWidth) - safeRightObs) + 2
  ) {
    return true;
  }
  return false;
}

/**
 * Pans the viewport 1:1 with physical finger movement `(dxPx, dyPx)` across portrait,
 * native landscape, and `cssRotated90` orientations, using smooth ratchet clamping so
 * over-panned states from `computeVirtualMouseEdgePan` never jump on the first drag frame.
 */
export function panViewportByPixels(
  prev: ViewportTransform,
  dxPx: number,
  dyPx: number,
  boxWidth: number,
  boxHeight: number,
  wrapWidth = 0,
  wrapHeight = 0,
  rotated90: boolean | 0 | 90 | 180 | -90 = false,
  bottomObstaclePx = 0,
  rightObstaclePx = 0
): ViewportTransform {
  const bounds = computeViewportPanBounds(
    prev.zoom,
    boxWidth,
    boxHeight,
    wrapWidth,
    wrapHeight,
    bottomObstaclePx,
    rightObstaclePx
  );
  const zoom = bounds.normZoom;
  const safeDx = Number.isFinite(dxPx) ? dxPx : 0;
  const safeDy = Number.isFinite(dyPx) ? dyPx : 0;
  const rotDeg =
    rotated90 === -90 ? -90 : rotated90 === 180 ? 180 : rotated90 === 90 || rotated90 === true ? 90 : 0;
  const localDx =
    rotDeg === 90 ? safeDy : rotDeg === -90 ? -safeDy : rotDeg === 180 ? -safeDx : safeDx;
  const localDy =
    rotDeg === 90 ? -safeDx : rotDeg === -90 ? safeDx : rotDeg === 180 ? -safeDy : safeDy;

  const prevPanX = Number.isFinite(prev.panX) ? prev.panX : 0;
  const prevPanY = Number.isFinite(prev.panY) ? prev.panY : 0;
  const rawPanX = prevPanX + localDx / Math.max(1, boxWidth * zoom);
  const rawPanY = prevPanY + localDy / Math.max(1, boxHeight * zoom);

  // Compute standard clamped reference and apply ratchet clamping so if `prev` was over-panned
  // beyond standard bounds (e.g. via `computeVirtualMouseEdgePan`), the first 1-finger drag frame
  // never jumps abruptly: outward drift is blocked while inward drag ratchets smoothly.
  const stdClamped = clampViewport(
    { zoom, panX: rawPanX, panY: rawPanY },
    boxWidth,
    boxHeight,
    wrapWidth,
    wrapHeight,
    bottomObstaclePx,
    rightObstaclePx
  );
  const targetMinX = Math.min(bounds.minPanX, stdClamped.panX, prevPanX);
  const targetMaxX = Math.max(bounds.maxPanX, stdClamped.panX, prevPanX);
  const targetMinY = Math.min(bounds.minPanY, stdClamped.panY, prevPanY);
  const targetMaxY = Math.max(bounds.maxPanY, stdClamped.panY, prevPanY);

  return {
    zoom,
    panX: normalizeZero(Math.min(targetMaxX, Math.max(targetMinX, rawPanX))),
    panY: normalizeZero(Math.min(targetMaxY, Math.max(targetMinY, rawPanY))),
  };
}

/**
 * Pans the viewport so a tapped/focused remote normalized point `(targetNx, targetNy)` is placed
 * comfortably inside the clear visible band above any bottom/right soft-keyboard obstacle.
 */
export function panViewportToRevealPoint(
  targetNx: number,
  targetNy: number,
  vp: ViewportTransform,
  boxWidth: number,
  boxHeight: number,
  wrapWidth = 0,
  wrapHeight = 0,
  bottomObstaclePx = 0,
  rightObstaclePx = 0,
  stageOffsetTop = 0,
  stageOffsetLeft = 0
): ViewportTransform {
  if (boxWidth <= 0 || boxHeight <= 0) return vp;
  const zoom = Math.min(
    MAX_MOBILE_VIEWPORT_ZOOM,
    Math.max(1, Number.isFinite(vp.zoom) ? vp.zoom : 1)
  );
  const clampedNx = Math.min(1, Math.max(0, Number.isFinite(targetNx) ? targetNx : 0.5));
  const clampedNy = Math.min(1, Math.max(0, Number.isFinite(targetNy) ? targetNy : 0.5));
  const safeBottomObs =
    Number.isFinite(bottomObstaclePx) && bottomObstaclePx > 0 ? bottomObstaclePx : 0;
  const safeRightObs =
    Number.isFinite(rightObstaclePx) && rightObstaclePx > 0 ? rightObstaclePx : 0;
  const effOffsetTop = Number.isFinite(stageOffsetTop) ? stageOffsetTop : 0;
  const effOffsetLeft = Number.isFinite(stageOffsetLeft) ? stageOffsetLeft : 0;

  const effWrapH = wrapHeight > 0 ? wrapHeight : boxHeight;
  const visibleWrapH = Math.max(48, effWrapH - safeBottomObs);
  const topMargin = Math.min(34, visibleWrapH * 0.22);
  const bottomMargin = Math.min(24, visibleWrapH * 0.18);
  const clearWrapTop = topMargin;
  const clearWrapBottom = Math.max(clearWrapTop + 16, visibleWrapH - bottomMargin);

  let nextPanX = Number.isFinite(vp.panX) ? vp.panX : 0;
  let nextPanY = Number.isFinite(vp.panY) ? vp.panY : 0;

  const wrapY = effOffsetTop + boxHeight * (0.5 + zoom * (clampedNy - 0.5 + nextPanY));
  if (wrapY < clearWrapTop || wrapY > clearWrapBottom) {
    const idealWrapY = clearWrapTop + (clearWrapBottom - clearWrapTop) * 0.58;
    const idealBoxFracY = (idealWrapY - effOffsetTop) / Math.max(1, boxHeight);
    nextPanY = (idealBoxFracY - 0.5) / zoom - (clampedNy - 0.5);
  }

  const effWrapW = wrapWidth > 0 ? wrapWidth : boxWidth;
  const visibleWrapW = Math.max(48, effWrapW - safeRightObs);
  if (
    safeRightObs > 0 ||
    boxWidth * zoom > visibleWrapW + 0.5 ||
    Math.abs(nextPanX) > 0.005
  ) {
    const marginX = Math.min(34, visibleWrapW * 0.18);
    const clearWrapLeft = marginX;
    const clearWrapRight = Math.max(clearWrapLeft + 16, visibleWrapW - marginX);
    const wrapX = effOffsetLeft + boxWidth * (0.5 + zoom * (clampedNx - 0.5 + nextPanX));
    if (wrapX < clearWrapLeft || wrapX > clearWrapRight) {
      const idealWrapX =
        safeRightObs > 0
          ? clearWrapLeft + (clearWrapRight - clearWrapLeft) * 0.58
          : clearWrapLeft + (clearWrapRight - clearWrapLeft) * 0.5;
      const idealBoxFracX = (idealWrapX - effOffsetLeft) / Math.max(1, boxWidth);
      nextPanX = (idealBoxFracX - 0.5) / zoom - (clampedNx - 0.5);
    }
  }

  const clamped = clampViewport(
    { zoom, panX: nextPanX, panY: nextPanY },
    boxWidth,
    boxHeight,
    wrapWidth,
    wrapHeight,
    safeBottomObs,
    safeRightObs
  );
  if (
    Math.abs(clamped.zoom - vp.zoom) < 0.002 &&
    Math.abs(clamped.panX - vp.panX) < 0.002 &&
    Math.abs(clamped.panY - vp.panY) < 0.002
  ) {
    return vp;
  }
  return clamped;
}

/**
 * Zooms smoothly around a normalized `[0..1, 0..1]` anchor point on the remote desktop
 * while simultaneously applying free 2D canvas pan `(midDxPx, midDyPx)` across the viewport.
 */
export function pinchZoomAround(
  prev: ViewportTransform,
  nextRawZoom: number,
  anchorNx: number,
  anchorNy: number,
  midDxPx: number,
  midDyPx: number,
  boxWidth: number,
  boxHeight: number,
  wrapWidth = 0,
  wrapHeight = 0,
  bottomObstaclePx = 0,
  rightObstaclePx = 0
): ViewportTransform {
  const z0 = Math.max(1, prev.zoom);
  const z1 = Math.min(MAX_MOBILE_VIEWPORT_ZOOM, Math.max(1, nextRawZoom));
  const ax = Math.min(1, Math.max(0, anchorNx)) - 0.5;
  const ay = Math.min(1, Math.max(0, anchorNy)) - 0.5;
  const dSx = midDxPx / Math.max(1, boxWidth);
  const dSy = midDyPx / Math.max(1, boxHeight);
  const panX1 = (z0 / z1) * (ax + prev.panX) + dSx / z1 - ax;
  const panY1 = (z0 / z1) * (ay + prev.panY) + dSy / z1 - ay;
  return clampViewport(
    { zoom: z1, panX: panX1, panY: panY1 },
    boxWidth,
    boxHeight,
    wrapWidth,
    wrapHeight,
    bottomObstaclePx,
    rightObstaclePx
  );
}

/**
 * Converts client screen coordinates over the un-transformed 16:9 stageBox into normalized
 * `[0..1, 0..1]` coordinates on the remote desktop, accurately inverting current zoom & pan.
 */
export function clientToRemoteNorm(
  clientX: number,
  clientY: number,
  stageRect: DOMRect,
  vp: ViewportTransform,
  rotated90: boolean | 0 | 90 | 180 | -90 = false
): { nx: number; ny: number } {
  const rotDeg =
    rotated90 === -90 ? -90 : rotated90 === 180 ? 180 : rotated90 === 90 || rotated90 === true ? 90 : 0;
  let sx: number;
  let sy: number;
  if (rotDeg === 90) {
    // Under CSS `rotate(90deg)`, visual +X maps along screen +Y and visual +Y maps along screen -X (right-to-left)
    sx = (clientY - stageRect.top) / Math.max(1, stageRect.height);
    sy = (stageRect.right - clientX) / Math.max(1, stageRect.width);
  } else if (rotDeg === -90) {
    // Under CSS `rotate(-90deg)`, visual +X maps along screen -Y (bottom-to-top) and visual +Y maps along screen +X
    sx = (stageRect.bottom - clientY) / Math.max(1, stageRect.height);
    sy = (clientX - stageRect.left) / Math.max(1, stageRect.width);
  } else if (rotDeg === 180) {
    // Under CSS `rotate(180deg)`, visual +X maps along screen -X and visual +Y maps along screen -Y
    sx = (stageRect.right - clientX) / Math.max(1, stageRect.width);
    sy = (stageRect.bottom - clientY) / Math.max(1, stageRect.height);
  } else {
    sx = (clientX - stageRect.left) / Math.max(1, stageRect.width);
    sy = (clientY - stageRect.top) / Math.max(1, stageRect.height);
  }
  const nx = 0.5 + (sx - 0.5) / vp.zoom - vp.panX;
  const ny = 0.5 + (sy - 0.5) / vp.zoom - vp.panY;
  return {
    nx: Math.min(1, Math.max(0, nx)),
    ny: Math.min(1, Math.max(0, ny)),
  };
}

/**
 * Computes a smooth RDP-inspired pointer acceleration gain for mobile trackpad/mouse
 * mode. Uses `velocityPxPerMs` directly when supplied by the gesture rolling window;
 * otherwise clamps `dtMs` into `[6, 80]` ms (defaulting to `16` ms when omitted or invalid)
 * so Android `getCoalescedEvents()` bursts (`dt === 0` or `< 1ms`) never spike.
 */
export function computePointerAccelerationGain(
  dx: number,
  dy: number,
  dtMs?: number,
  velocityPxPerMs?: number
): number {
  if (!Number.isFinite(dx) || !Number.isFinite(dy)) return 1;
  const dist = Math.hypot(dx, dy);
  if (dist === 0) return 1;
  let speed: number;
  if (velocityPxPerMs !== undefined && Number.isFinite(velocityPxPerMs) && velocityPxPerMs >= 0) {
    speed = velocityPxPerMs;
  } else {
    const rawDt = dtMs !== undefined && Number.isFinite(dtMs) && dtMs > 0 ? dtMs : 16;
    const effectiveDt = Math.min(80, Math.max(6, rawDt));
    speed = dist / effectiveDt;
  }
  if (speed <= 0.12) {
    return 0.65 + 0.35 * (speed / 0.12);
  }
  if (speed <= 0.35) {
    return 1.0;
  }
  return Math.min(3.2, 1.0 + 1.15 * Math.pow(speed - 0.35, 0.85));
}

/** Input and the unzoomed video rectangle use the same local CSS coordinate system. */
export function computeTrackpadDelta(
  dx: number,
  dy: number,
  width: number,
  height: number,
  zoom: number,
  sensitivity = 1,
  acceleration?: { enabled: boolean; dtMs?: number; velocityPxPerMs?: number }
): { dnx: number; dny: number } {
  const baseScale = (Number.isFinite(sensitivity) ? sensitivity : 1) / Math.max(1, zoom);
  const scale = acceleration?.enabled
    ? baseScale *
      computePointerAccelerationGain(dx, dy, acceleration.dtMs, acceleration.velocityPxPerMs)
    : baseScale;
  return { dnx: dx * scale / Math.max(1, width), dny: dy * scale / Math.max(1, height) };
}

interface PointerBounds {
  left: number;
  top: number;
  right: number;
  bottom: number;
  centerX: number;
  centerY: number;
  previousX: number;
  previousY: number;
}

/** Preserve user-positioned letterbox and blank-margin pan without snapping back on lift. */
export function settleTouchViewport(
  vp: ViewportTransform, width: number, height: number,
  wrapWidth: number, wrapHeight: number, centerX: number, centerY: number,
  insets: { left: number; top: number; right: number; bottom: number }
): ViewportTransform {
  void centerX;
  void centerY;
  void insets;
  return clampViewport(vp, width, height, wrapWidth, wrapHeight);
}

// Keep the hotspot on glass. Once the actual content boundary is visible, allow
// the pointer into the last 8px. No timer: a stationary finger never moves the view.
function followAxis(
  pos: number, previous: number, pan: number, size: number, center: number,
  low: number, high: number
): number {
  if (size <= 0 || high <= low) return pan;
  const start = center + (pan - 0.5) * size;
  const end = start + size;
  const current = start + pos * size;
  const old = start + previous * size;
  const inset = Math.min(8, (high - low) / 2);
  // An IME opening over the old hotspot must reveal it inside the new edge.
  const left = start < low - 0.5 && (old < low || old >= low + inset) ? low + inset : low;
  const right = end > high + 0.5 && (old > high || old <= high - inset) ? high - inset : high;
  if (current < left && start < low) return pan + Math.min(low - start, left - current) / size;
  if (current > right && end > high) return pan - Math.min(end - high, current - right) / size;
  return pan;
}

export function autoPanForCursor(
  cursorNx: number, cursorNy: number, vp: ViewportTransform,
  boxWidth: number, boxHeight: number, wrapWidth: number, wrapHeight: number,
  bottomObstaclePx = 0, rightObstaclePx = 0, bounds?: PointerBounds
): ViewportTransform {
  const panX = followAxis(
    cursorNx, bounds?.previousX ?? 0.5, vp.panX, boxWidth * vp.zoom,
    bounds?.centerX ?? wrapWidth / 2, bounds?.left ?? 0,
    Math.min(bounds?.right ?? wrapWidth, wrapWidth - rightObstaclePx)
  );
  const panY = followAxis(
    cursorNy, bounds?.previousY ?? 0.5, vp.panY, boxHeight * vp.zoom,
    bounds?.centerY ?? wrapHeight / 2, bounds?.top ?? 0,
    Math.min(bounds?.bottom ?? wrapHeight, wrapHeight - bottomObstaclePx)
  );
  return panX === vp.panX && panY === vp.panY ? vp : { zoom: vp.zoom, panX, panY };
}

export function projectStagePointToRemoteNorm(
  p: { x: number; y: number },
  width: number,
  height: number,
  vp: ViewportTransform,
  clamp: boolean,
  edgeSnapPx = 14
): { x: number; y: number } | null {
  const safeW = Math.max(1, width);
  const safeH = Math.max(1, height);
  const zoom = Math.max(0.01, vp.zoom);
  const rawX = 0.5 + (p.x / safeW - 0.5) / zoom - vp.panX;
  const rawY = 0.5 + (p.y / safeH - 0.5) / zoom - vp.panY;
  if (!clamp) {
    const overX =
      rawX < 0 ? -rawX * safeW * zoom : rawX > 1 ? (rawX - 1) * safeW * zoom : 0;
    const overY =
      rawY < 0 ? -rawY * safeH * zoom : rawY > 1 ? (rawY - 1) * safeH * zoom : 0;
    if (overX > edgeSnapPx + 1e-6 || overY > edgeSnapPx + 1e-6) {
      return null;
    }
  }
  return {
    x: Math.min(1, Math.max(0, rawX)),
    y: Math.min(1, Math.max(0, rawY)),
  };
}

/**
 * Normalizes browser `WheelEvent` deltas across macOS trackpads (`deltaMode=0`),
 * Windows discrete mouse wheels (`deltaMode=0` 100/120px ticks or `deltaMode=1` lines),
 * and high-DPI scroll wheels so scrolling feels natural without sluggishness or overshooting.
 */
export function normalizeDesktopWheel(e: {
  deltaMode: number;
  deltaX: number;
  deltaY: number;
}): { lineUnits: boolean; dx: number; dy: number } {
  const rawDx = Number.isFinite(e.deltaX) ? e.deltaX : 0;
  const rawDy = Number.isFinite(e.deltaY) ? e.deltaY : 0;
  if (e.deltaMode === 1) {
    return {
      lineUnits: true,
      dx: normalizeZero(-rawDx * 2.5),
      dy: normalizeZero(-rawDy * 2.5),
    };
  }
  if (e.deltaMode === 2) {
    return {
      lineUnits: true,
      dx: normalizeZero(-rawDx * 10),
      dy: normalizeZero(-rawDy * 10),
    };
  }
  // Scale Chromium/WebView2 standard 100px discrete physical wheel notches (`deltaMode === 0`)
  // by 1.2x to 120 so 1 notch equals 1 exact Win32 `WHEEL_DELTA` (120) without sub-120 integer
  // truncation in Win32 games and Android emulators.
  const scale = 1.2;
  const roundAxis = (v: number) => normalizeZero(Math.round(Math.max(-420, Math.min(420, v)) * 1000) / 1000);
  return {
    lineUnits: false,
    dx: roundAxis(-rawDx * scale),
    dy: roundAxis(-rawDy * scale),
  };
}

/**
 * Normalizes desktop mouse button bitmasks for platform-specific quirks.
 * On Android TV, USB/Bluetooth mice often report right-click as `0x08` (`BUTTON_BACK`),
 * so remap `0x08` to right-click (`0x02`) while keeping non-TV side buttons untouched.
 */
export function normalizeDesktopMouseButtons(
  rawButtons: number,
  isAndroidTv: boolean
): number {
  const mask = rawButtons & 0x1f;
  if (isAndroidTv && (mask & 0x08) !== 0) {
    return (mask & ~0x08) | 0x02;
  }
  return mask;
}

/**
 * Resolves the effective desktop pointer button bitmask.
 * Real mouse events (`pointerType === "mouse"`) ignore `externalTrackpadButtons` so stale
 * async native bridge masks never pollute mouse clicks or hover.
 * Non-mouse events (e.g. `"touch"` / `"pen"`) merge `eventButtons | externalTrackpadButtons`.
 */
export function resolveDesktopMouseButtonMask(
  pointerType: string,
  eventButtons: number,
  externalTrackpadButtons: number,
  isAndroidTv: boolean
): number {
  const merged =
    pointerType === "mouse"
      ? eventButtons & 0x1f
      : (eventButtons | externalTrackpadButtons) & 0x1f;
  return normalizeDesktopMouseButtons(merged, isAndroidTv);
}
